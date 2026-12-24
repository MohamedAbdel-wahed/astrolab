//! The log pages: the cases of the PHP package's `LogViewerTest`. The core's answers about
//! entries are stood in for; the chart reads real files.
use std::fmt::Write as _;

use astrolab::{config::Config, timestamp::Timestamp as Instant};
use laravel::{
    testing::prelude::*,
    time::{Timestamp, ToSpan},
};
use serde_json::{Value, json};

use super::{Base, LOCAL};
use crate::{
    AstrolabConfig, AstrolabServiceProvider, Ident,
    dashboard::entries::{Failed, tests as core},
};

fn micros(text: &str) -> i64 {
    Instant::parse(text).unwrap().micros()
}

const EVIL: &str = "\"><script>alert(1)</script>";

fn entry() -> Value {
    json!({"id": "81-4096", "ts": "2026-12-24T09:00:05Z", "level": "ERROR", "channel": "production",
        "message": "Payment failed", "truncated": false})
}

fn request_entry() -> Value {
    json!({"id": "7-12", "ts": "2026-12-24T09:00:05Z", "method": "GET", "path": "/orders/9",
        "endpoint": "/orders/:id", "status": 502, "bytes": 12, "seconds": 1.5, "ip": "203.0.113.9"})
}

/// `base` with the members of `with` over it.
fn with(mut base: Value, with: &Value) -> Value {
    for (name, value) in with.as_object().unwrap() {
        base[name] = value.clone();
    }
    base
}

fn answer(more: &Value) -> Value {
    with(
        json!({"source": "app_log", "parser": "laravel", "entries": [entry()], "groups": [],
            "next": null, "complete": true, "reached": "2026-12-17T12:00:00Z", "unreadable_lines": 0}),
        more,
    )
}

fn answers(value: Value) {
    core::stub(move |_| Ok(value.clone()));
}

fn refuses(code: &'static str) {
    core::stub(move |_| {
        Err(Failed {
            code,
            message: "no".to_owned(),
        })
    });
}

/// The core's documented Laravel log source.
fn add_app_log(core: &mut Config) {
    let name = Ident::new("app_log").unwrap();
    let documented = Config::default().sources[&name].clone();
    core.sources.insert(name, documented);
}

/// An application with a Laravel log and an access log.
fn app(base: &Base, env: &[(&str, &str)]) -> Application {
    base.app_with(env, AstrolabServiceProvider::default)
        .with_config(|config, _| {
            let core = &mut config.section_mut::<AstrolabConfig>().core;
            let nginx = serde_json::from_value(json!({"kind": "logs",
                "parser": "nginx_combined_request_time", "base_dir": "storage/logs",
                "glob": "access.log*"}));
            core.sources
                .insert(Ident::new("nginx").unwrap(), nginx.unwrap());
            add_app_log(core);
        })
        .create()
}

/// Lines of the last hours, one for each level named.
fn write_log(base: &Base, levels: &[&str]) {
    let at = (Timestamp::now() - 3.hours()).to_string();
    let at = at.split(['.', 'Z']).next().unwrap().replace('T', " ");
    let mut text = String::new();
    for level in levels {
        writeln!(text, "[{at}] local.{level}: something happened").unwrap();
    }
    std::fs::write(base.0.join("storage/logs/laravel.log"), text).unwrap();
}

/// The first question about entries, without the start of its window.
fn question() -> Value {
    let mut asked = core::asked()[0].clone();
    asked.as_object_mut().unwrap().remove("from");
    asked
}

async fn get(app: &Application, path: &str) -> String {
    let response = app.get(path).await;
    response.assert_status(200);
    response.text()
}

fn has(html: &str, parts: &[&str]) {
    for part in parts {
        assert!(html.contains(part), "{part}\n{html}");
    }
}

fn lacks(html: &str, parts: &[&str]) {
    for part in parts {
        let around = html.find(part).map(|at| {
            let start = (at.saturating_sub(200)..=at).find(|i| html.is_char_boundary(*i));
            &html[start.unwrap_or(at)..]
        });
        assert!(
            around.is_none(),
            "FOUND {part} AT {:.400}",
            around.unwrap_or_default()
        );
    }
}

/// The value of the first attribute that starts with `before`.
fn attribute(html: &str, before: &str) -> String {
    let (_, rest) = html
        .split_once(before)
        .unwrap_or_else(|| panic!("{before}\n{html}"));
    let value = rest.split('"').next().unwrap();
    value.replace("&quot;", "\"").replace("&amp;", "&")
}

#[laravel::test]
async fn turns_the_address_into_the_question() {
    let base = Base::new();
    let app = app(&base, &[LOCAL]);
    answers(answer(&json!({})));
    let before = micros(&Timestamp::now().to_string()) - 86_400_000_000;

    get(
        &app,
        "/astrolab/logs?range=24h&level[]=Error&level[1]=warning&q=card",
    )
    .await;

    assert_eq!(
        question(),
        json!({"source": "app_log", "levels": ["error", "warning"], "search": "card", "limit": 50})
    );
    let from = micros(core::asked()[0]["from"].as_str().unwrap());
    assert!((from - before).abs() < 60_000_000);
}

#[laravel::test]
async fn asks_an_access_log_with_its_own_filters_and_no_other_source() {
    let base = Base::new();
    let app = app(&base, &[LOCAL]);
    answers(answer(
        &json!({"entries": [request_entry()], "parser": "nginx"}),
    ));

    let html = get(
        &app,
        "/astrolab/logs/nginx?status=5xx&path=/orders&slow=1.5&level[]=error",
    )
    .await;

    has(
        &html,
        &[
            "GET /orders/9",
            "502",
            "1.5 s",
            "203.0.113.9",
            "Slowest pages",
            "level bad",
        ],
    );
    assert_eq!(
        question(),
        json!({"source": "nginx", "status_min": 500, "status_max": 599, "path": "/orders",
            "min_seconds": 1.5, "limit": 50})
    );

    answers(answer(&json!({})));
    let html = get(&app, "/astrolab/logs/app_log?status=5xx&path=/x&slow=1").await;
    lacks(&html, &["Slowest pages"]);
    assert_eq!(question(), json!({"source": "app_log", "limit": 50}));
}

#[laravel::test]
async fn ignores_what_is_not_a_value() {
    let base = Base::new();
    let app = app(&base, &[LOCAL]);
    let long = format!("q={}", "a".repeat(201));
    for query in [
        "range=1y",
        "range[]=24h",
        "level=%3Cb%3E",
        "level[]=a%20b",
        "level[][]=x",
        "q[]=x",
        "q=",
        "q=%ff",
        "cursor[]=x",
        "from=2026-12-01T00:00:00Z",
        "from=yesterday&to=2026-12-02T00:00:00Z",
        "from=2026-12-01&to=2026-12-02",
        "from=2026-12-02T00:00:00Z&to=2026-12-01T00:00:00Z",
        "status=9xx&slow=-1&path[]=x",
        "slow=abc",
        "at=-5",
        "at=99999999999",
        "view=pie",
        &long,
    ] {
        answers(answer(&json!({})));
        get(&app, &format!("/astrolab/logs/app_log?{query}")).await;
        assert_eq!(
            question(),
            json!({"source": "app_log", "limit": 50}),
            "{query}"
        );
        let from = micros(core::asked()[0]["from"].as_str().unwrap());
        let week = micros(&Timestamp::now().to_string()) - 7 * 86_400_000_000;
        assert!((from - week).abs() < 60_000_000, "{query}");
        get(&app, &format!("/astrolab/logs/nginx?{query}")).await;
    }
}

#[laravel::test]
async fn takes_a_column_of_the_chart_as_the_time_and_offers_each_column_as_one() {
    let base = Base::new();
    let app = app(
        &base,
        &[LOCAL, ("ASTROLAB_DASHBOARD_TIMEZONE", "Africa/Cairo")],
    );
    write_log(&base, &["ERROR"]);
    answers(answer(&json!({})));

    let html = get(
        &app,
        "/astrolab/logs?from=2026-12-22T00:00:00Z&to=2026-12-23T00:00:00Z&q=x",
    )
    .await;

    assert_eq!(
        core::asked()[0],
        json!({"source": "app_log", "from": "2026-12-22T00:00:00Z",
            "to": "2026-12-23T00:00:00Z", "search": "x", "limit": 50})
    );
    has(
        &html,
        &[
            "Show the whole range",
            "22 Dec, 02:00 to 23 Dec, 02:00",
            "Entries by level",
        ],
    );
    // The chart keeps the whole range, and a day of it starts where the dashboard's days start.
    let chart: Value = serde_json::from_str(&attribute(&html, "data-chart=\"")).unwrap();
    assert_eq!(chart["height"], 160);
    let links = chart["links"].as_array().unwrap();
    assert!(links.len() >= 7, "{links:?}");
    let link = links.last().unwrap().as_str().unwrap();
    assert!(link.starts_with("/astrolab/logs/app_log?from="), "{link}");
    assert!(link.ends_with("%3A00%3A00Z&range=7d&q=x"), "{link}");
    assert!(link.contains("T22%3A00%3A00Z&to="), "{link}");
    // The rows of the table lead to the same places.
    assert!(
        html.contains("<td class=\"\"><a href=\"/astrolab/logs/app_log?from="),
        "{html}"
    );
}

#[laravel::test]
async fn gives_each_level_its_own_colour_and_place() {
    let base = Base::new();
    let app = app(&base, &[LOCAL]);
    answers(answer(&json!({})));
    let mut levels = vec!["DEBUG"; 9];
    levels.extend([
        "INFO",
        "NOTICE",
        "WARNING",
        "ERROR",
        "CRITICAL",
        "ALERT",
        "EMERGENCY",
    ]);
    write_log(&base, &levels);

    let html = get(&app, "/astrolab/logs").await;

    let chart: Value = serde_json::from_str(&attribute(&html, "data-chart=\"")).unwrap();
    let series: Vec<(&str, &str)> = chart["series"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| (one["name"].as_str().unwrap(), one["slot"].as_str().unwrap()))
        .collect();
    assert_eq!(
        series,
        [
            ("EMERGENCY", "severe"),
            ("ALERT", "severe"),
            ("CRITICAL", "severe"),
            ("ERROR", "error"),
            ("WARNING", "warning"),
            ("NOTICE", "notice"),
            ("INFO", "info"),
            ("DEBUG", "debug"),
        ]
    );
}

#[laravel::test]
async fn goes_to_older_entries_with_the_same_filters_and_the_same_start() {
    let base = Base::new();
    let app = app(&base, &[LOCAL]);
    answers(answer(&json!({"next": "n/1+2"})));

    let html = get(&app, "/astrolab/logs?level[]=error&q=a%26b").await;
    let first = core::asked()[0].clone();
    let older = attribute(&html, "class=\"older\"><a href=\"");
    assert!(older.contains("&at="), "{older}");

    // Later, the start is still the one of the first page.
    let earlier = older.replace("&at=", "&at=1&was=");
    get(&app, &earlier).await;
    assert_eq!(core::asked()[1]["from"], "1969-12-25T00:00:01Z");

    answers(answer(&json!({})));
    get(&app, &older).await;
    assert_eq!(core::asked()[0], with(first, &json!({"cursor": "n/1+2"})));
}

#[laravel::test]
async fn starts_again_at_the_newest_entries_when_the_cursor_is_refused() {
    let base = Base::new();
    let app = app(&base, &[LOCAL]);
    core::stub(|asked| match asked.get("cursor") {
        Some(_) => Err(Failed {
            code: "spec_invalid",
            message: "bad cursor".to_owned(),
        }),
        None => Ok(answer(&json!({}))),
    });

    let html = get(&app, "/astrolab/logs?cursor=old").await;

    has(&html, &["Payment failed"]);
    assert_eq!(core::asked().len(), 2);
}

#[laravel::test]
async fn keeps_looking_and_says_when_nothing_matches() {
    let base = Base::new();
    let app = app(&base, &[LOCAL]);
    answers(answer(
        &json!({"entries": [], "complete": false, "next": "n2",
        "reached": "2026-12-20T08:00:00Z"}),
    ));
    let html = get(&app, "/astrolab/logs?q=x").await;
    has(
        &html,
        &[
            "Nothing found back to 20 Dec, 08:00:00.",
            "Keep looking",
            "cursor=n2",
        ],
    );
    lacks(&html, &["No entries"]);

    answers(answer(&json!({"entries": [], "unreadable_lines": 1234})));
    let html = get(&app, "/astrolab/logs?q=x").await;
    has(
        &html,
        &[
            "No entries match these filters.",
            "1,234 lines belong to no entry",
        ],
    );
    lacks(&html, &["Older entries"]);
    has(
        &get(&app, "/astrolab/logs").await,
        &["No entries in this time range."],
    );
}

#[laravel::test]
async fn shows_what_repeats_one_click_away() {
    let base = Base::new();
    let app = app(&base, &[LOCAL]);
    answers(answer(
        &json!({"entries": [], "groups": [{"id": "81-9", "level": "warning",
        "channel": "local", "message": "Queue is slow", "count": 1200,
        "first": "2026-12-20T01:00:00Z", "last": "2026-12-24T09:00:00Z"}]}),
    ));
    has(&get(&app, "/astrolab/logs").await, &["view=groups"]);

    let html = get(&app, "/astrolab/logs?view=groups&level[]=warning").await;

    has(
        &html,
        &[
            "Queue is slow",
            "1,200 times",
            "first 20 Dec, 01:00:00",
            "24 Dec, 09:00:00",
            "/astrolab/logs/app_log/81-9?",
        ],
    );
    assert_eq!(core::asked()[1]["mode"], "groups");
}

#[laravel::test]
async fn updates_itself_only_on_the_newest_page_of_the_list() {
    let base = Base::new();
    let app = app(&base, &[LOCAL]);
    answers(answer(&json!({})));
    has(
        &get(&app, "/astrolab/logs").await,
        &["data-live=\"10\"", "data-live-toggle"],
    );
    for query in ["cursor=c", "view=groups"] {
        let html = get(&app, &format!("/astrolab/logs?{query}")).await;
        lacks(&html, &["data-live=\"10\"", "data-live-toggle"]);
    }
}

#[laravel::test]
async fn works_with_entries_that_have_left_fields_out() {
    let base = Base::new();
    let app = app(&base, &[LOCAL]);
    answers(answer(
        &json!({"entries": [{"id": "1-1", "ts": "2026-12-24T09:00:00Z"}]}),
    ));
    has(
        &get(&app, "/astrolab/logs").await,
        &["/astrolab/logs/app_log/1-1"],
    );
    get(&app, "/astrolab/logs/app_log/1-1").await;
}

#[laravel::test]
async fn names_no_time_where_the_source_does_not_let_its_time_out() {
    for (queryable, timed) in [
        (vec![], true),
        (vec!["ts", "level"], true),
        (vec!["level", "message"], false),
    ] {
        let base = Base::new();
        let app = base
            .app_with(&[LOCAL], AstrolabServiceProvider::default)
            .with_config(move |config, _| {
                let core = &mut config.section_mut::<AstrolabConfig>().core;
                add_app_log(core);
                if let Some(astrolab::config::SourceConfig::Logs {
                    queryable: list, ..
                }) = core.sources.get_mut(&Ident::new("app_log").unwrap())
                {
                    *list = queryable.iter().map(|f| Ident::new(*f).unwrap()).collect();
                }
            })
            .create();
        answers(answer(&json!({})));
        get(&app, "/astrolab/logs").await;
        assert_eq!(core::asked()[0].get("from").is_some(), timed);
    }
}

#[laravel::test]
async fn passes_on_a_cursor_as_long_as_the_core_may_make_one() {
    let base = Base::new();
    let app = app(&base, &[LOCAL]);
    answers(answer(&json!({})));
    get(
        &app,
        &format!("/astrolab/logs?cursor=1_{}", "9".repeat(4000)),
    )
    .await;
    assert_eq!(core::asked()[0]["cursor"].as_str().unwrap().len(), 4002);
}

#[laravel::test]
async fn shows_one_entry_in_full_the_frameworks_lines_folded() {
    let base = Base::new();
    let app = app(&base, &[LOCAL]);
    answers(answer(&json!({"entries": [with(entry(), &json!({
        "message": "Payment failed\nsecond line",
        "context": {"order": 7, "url": "https://shop.example/pay"},
        "exception": {"class": "CardDeclined", "message": "declined", "file": "/srv/app/pay.rs", "line": 41},
        "trace": ["#0 /srv/app/pay.rs(41): charge()", "#1 /srv/vendor/a.php(2): a()",
            "#2 /srv/vendor/b.php(3): b()", "#3 {main}"]}))]})));

    let html = get(&app, "/astrolab/logs/app_log/81-4096?level%5B%5D=error").await;

    let mut at = 0;
    for part in [
        "channel production",
        "Payment failed",
        "second line",
        "CardDeclined",
        "/srv/app/pay.rs:41",
        "&quot;order&quot;: 7",
        "&quot;url&quot;: &quot;https://shop.example/pay&quot;",
        "<div>#0 /srv/app/pay.rs(41)",
        "3 framework lines",
        "<div class=\"vendor\">#1 /srv/vendor/a.php",
    ] {
        at += html[at..]
            .find(part)
            .unwrap_or_else(|| panic!("{part}\n{html}"));
    }
    has(
        &html,
        &[
            "/astrolab/logs/app_log?level%5B%5D=error",
            "Back to App log",
        ],
    );
    assert_eq!(
        core::asked(),
        [json!({"source": "app_log", "mode": "entry", "id": "81-4096"})]
    );
}

#[laravel::test]
async fn shows_the_fields_of_a_request() {
    let base = Base::new();
    let app = app(&base, &[LOCAL]);
    answers(answer(
        &json!({"parser": "nginx", "entries": [with(request_entry(), &json!({
        "target": "/orders/9?page=2", "protocol": "HTTP/1.1", "referer": "https://shop.example/",
        "user_agent": "curl/8", "user": "sam"}))]}),
    ));
    let html = get(&app, "/astrolab/logs/nginx/7-12").await;
    has(
        &html,
        &[
            "<dt>Target</dt><dd>/orders/9?page=2</dd>",
            "HTTP/1.1",
            "<dt>Referrer</dt>",
            "curl/8",
        ],
    );
}

#[laravel::test]
async fn answers_404_for_what_is_not_there() {
    let base = Base::new();
    let app = app(&base, &[LOCAL]);
    for gone in [true, false] {
        match gone {
            true => answers(answer(&json!({"entries": []}))),
            false => refuses("spec_invalid"),
        }
        let response = app.get("/astrolab/logs/app_log/81-1").await;
        response.assert_status(404);
        has(&response.text(), &["no longer in the log"]);
    }
    answers(answer(&json!({})));
    let long = format!("/astrolab/logs/app_log/{}", "1".repeat(1025));
    app.get(long).await.assert_status(404);
    assert!(core::asked().is_empty());
    for path in [
        "/astrolab/logs/nowhere/81-1",
        "/astrolab/logs/events/81-1",
        "/astrolab/logs/events",
    ] {
        let response = app.get(path).await;
        response.assert_status(404);
        lacks(&response.text(), &["no longer in the log"]);
    }
}

#[laravel::test]
async fn never_lets_text_from_a_log_become_html() {
    let base = Base::new();
    let app = app(&base, &[LOCAL]);
    let hostile = with(
        entry(),
        &json!({"id": EVIL, "level": EVIL, "channel": EVIL, "message": EVIL,
            "context": {EVIL: EVIL, "url": "javascript:alert(1)"},
            "exception": {"class": EVIL, "message": EVIL, "file": EVIL, "line": 1},
            "trace": [EVIL, format!("/vendor/{EVIL}"), format!("/vendor/{EVIL}")]}),
    );
    let group = with(
        hostile.clone(),
        &json!({"count": 2, "first": EVIL, "last": EVIL}),
    );
    answers(answer(
        &json!({"entries": [hostile], "groups": [group], "next": EVIL, "reached": EVIL,
        "complete": false}),
    ));
    for url in [
        "/astrolab/logs?level[]=error&from=%22%3E%3Cscript%3E&to=1",
        "/astrolab/logs?q=%22%3E%3Cscript%3Ealert(1)%3C/script%3E",
        "/astrolab/logs?view=groups",
        "/astrolab/logs/app_log/x?a=%22%3E%3Cscript%3E",
    ] {
        let html = get(&app, url).await;
        lacks(
            &html,
            &["<script>alert", "href=\"javascript:", "\"><script>"],
        );
    }
    has(&get(&app, "/astrolab/logs").await, &["&lt;script&gt;"]);

    answers(answer(
        &json!({"parser": "nginx", "entries": [with(request_entry(), &json!({
        "method": EVIL, "path": EVIL, "ip": EVIL, "target": EVIL,
        "referer": "javascript:alert(1)", "user_agent": EVIL}))]}),
    ));
    for url in [
        "/astrolab/logs/nginx?path=%22%3E%3Cscript%3Ealert(1)%3C/script%3E",
        "/astrolab/logs/nginx/x",
    ] {
        let html = get(&app, url).await;
        has(&html, &["&lt;script&gt;"]);
        lacks(
            &html,
            &["<script>alert", "href=\"javascript:", "\"><script>"],
        );
    }
}

#[laravel::test]
async fn says_that_it_needs_a_newer_engine_and_still_draws_the_chart() {
    let base = Base::new();
    let app = app(&base, &[LOCAL]);
    write_log(&base, &["ERROR"]);
    // Nothing stands in: this is what the adapter says until the core has the operation.
    let html = get(&app, "/astrolab/logs").await;
    has(
        &html,
        &[
            "This needs a newer engine",
            "Entries by level",
            "data-chart",
        ],
    );
    has(
        &get(&app, "/astrolab/logs/app_log/1-1").await,
        &["This needs a newer engine"],
    );
}

#[laravel::test]
async fn keeps_the_log_pages_behind_the_gate_and_the_switch() {
    let base = Base::new();
    let closed = app(&base, &[("APP_ENV", "production")]);
    answers(answer(&json!({})));
    for path in ["/astrolab/logs", "/astrolab/logs/app_log/1-1"] {
        closed.get(path).await.assert_status(403);
    }
    assert!(core::asked().is_empty());

    let base = Base::new();
    let off = app(&base, &[LOCAL, ("ASTROLAB_LOGS_ENABLED", "false")]);
    for path in [
        "/astrolab/logs",
        "/astrolab/logs/app_log",
        "/astrolab/logs/app_log/1-1",
    ] {
        off.get(path).await.assert_status(404);
    }
    lacks(&get(&off, "/astrolab/health").await, &["/astrolab/logs"]);
}

#[laravel::test]
async fn says_how_to_add_a_source_where_there_is_none() {
    let base = Base::new();
    let app = base.app(&[LOCAL]);
    let html = get(&app, "/astrolab/logs").await;
    has(&html, &["No log sources", "src/app.rs"]);
    app.get("/astrolab/logs/app_log").await.assert_status(404);
}
