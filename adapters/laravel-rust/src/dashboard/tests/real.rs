//! The log pages and `Astrolab::entries` over real log files, read by the real core.
use std::fmt::Write as _;

use astrolab::config::Config;
use laravel::{
    testing::prelude::*,
    time::{Timestamp, ToSpan},
};

use super::{Base, LOCAL};
use crate::{Astrolab, AstrolabConfig, AstrolabServiceProvider, Error, Ident};

fn app(base: &Base) -> Application {
    base.app_with(&[LOCAL], AstrolabServiceProvider::default)
        .with_config(|config, _| {
            let core = &mut config.section_mut::<AstrolabConfig>().core;
            for name in ["app_log", "app_log_json", "nginx"] {
                let name = Ident::new(name).unwrap();
                let mut source = Config::default().sources[&name].clone();
                if let astrolab::config::SourceConfig::Logs { base_dir, .. } = &mut source {
                    "storage/logs".clone_into(base_dir);
                }
                core.sources.insert(name, source);
            }
        })
        .create()
}

/// An instant some minutes ago.
fn ago(minutes: i64) -> Timestamp {
    Timestamp::now() - minutes.minutes()
}

fn write(base: &Base, file: &str, text: &str) {
    std::fs::write(base.0.join("storage/logs").join(file), text).unwrap();
}

/// A Laravel log: 55 routine entries, two failures that differ in a number, and one exception
/// over many lines whose message holds a secret. Newest last, as a log is written.
fn laravel_log(base: &Base) {
    let line = |minutes| ago(minutes).strftime("%Y-%m-%d %H:%M:%S").to_string();
    let mut log = String::new();
    for n in 0..55 {
        writeln!(log, "[{}] local.INFO: visit number {n:02}", line(200 - n)).unwrap();
    }
    for order in [1001, 1002] {
        let at = line(30);
        writeln!(log, "[{at}] local.WARNING: order {order} is slow").unwrap();
    }
    writeln!(
        log,
        "[{}] production.ERROR: Order 1003 could not be charged, password=hunter2 {}",
        line(10),
        concat!(
            "{\"order_id\":1003,\"exception\":\"[object] (RuntimeException(code: 0): Gateway ",
            "refused the card at /app/app/Services/Billing.php:42)\n[stacktrace]\n",
            "#0 /app/app/Http/Controllers/OrderController.php(18): charge()\n#1 {main}\n\"}"
        )
    )
    .unwrap();
    write(base, "laravel.log", &log);
}

fn json_log(base: &Base) {
    let line = |minutes, level: &str, message: &str| {
        let at = ago(minutes);
        format!(
            "{{\"time\":\"{at}\",\"severity\":\"{level}\",\"logger\":\"shop\",\"msg\":\"{message}\",\"token\":\"abc123\"}}\n"
        )
    };
    let log = line(20, "INFO", "request served") + &line(5, "ERROR", "database timeout");
    write(base, "app.ndjson", &log);
}

fn access_log(base: &Base) {
    let line = |minutes, request: &str, status: u16, seconds: &str| {
        let at = ago(minutes).strftime("%d/%b/%Y:%H:%M:%S +0000");
        format!(
            "192.0.2.10 - - [{at}] \"{request} HTTP/1.1\" {status} 12 \"-\" \"Browser/1.0\" {seconds}\n"
        )
    };
    let log = line(20, "GET /orders/1", 200, "0.010")
        + &line(10, "POST /orders/2?token=hunter2", 500, "2.500")
        + &line(5, "GET /health", 404, "0.001");
    write(base, "access.log", &log);
}

async fn get(app: &Application, path: &str) -> String {
    let response = app.get(path).await;
    response.assert_status(200);
    response.text()
}

/// The addresses of the entries a list links to.
fn links(html: &str) -> Vec<String> {
    html.split("<a class=\"entry\" href=\"")
        .skip(1)
        .map(|rest| rest.split('"').next().unwrap().replace("&amp;", "&"))
        .collect()
}

fn older(html: &str) -> Option<String> {
    let (_, rest) = html.split_once("class=\"older\"><a href=\"")?;
    Some(rest.split('"').next().unwrap().replace("&amp;", "&"))
}

#[laravel::test]
async fn lists_filters_searches_and_pages_a_real_laravel_log() {
    let base = Base::new();
    laravel_log(&base);
    let app = app(&base);

    let first = get(&app, "/astrolab/logs/app_log").await;
    assert!(!first.contains("role=\"alert\""), "{first}");
    assert_eq!(links(&first).len(), 50, "{first}");
    assert!(
        first.contains("could not be charged, password=[hidden]"),
        "{first}"
    );
    assert!(!first.contains("hunter2"), "{first}");
    assert!(first.contains("visit number 54"), "{first}");

    // The 58 entries are all reached, each once.
    let second = get(&app, &older(&first).expect("older entries")).await;
    assert_eq!(links(&second).len(), 8, "{second}");
    assert!(second.contains("visit number 00"), "{second}");
    assert!(older(&second).is_none(), "{second}");
    let id = |link: &String| link.split('?').next().unwrap().to_owned();
    let mut ids: Vec<_> = links(&first)
        .iter()
        .chain(&links(&second))
        .map(id)
        .collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 58);

    let filtered = get(&app, "/astrolab/logs/app_log?level[]=error&level[]=warning").await;
    assert_eq!(links(&filtered).len(), 3, "{filtered}");
    let found = get(&app, "/astrolab/logs/app_log?q=ORDER+1002").await;
    assert_eq!(links(&found).len(), 1, "{found}");
    // A search looks at the masked text, so it cannot be used to guess a secret.
    let guess = get(&app, "/astrolab/logs/app_log?q=hunter2").await;
    assert!(guess.contains("No entries match these filters."), "{guess}");

    let groups = get(&app, "/astrolab/logs/app_log?view=groups&level[]=warning").await;
    assert_eq!(links(&groups).len(), 1, "{groups}");
    assert!(groups.contains("2 times"), "{groups}");
}

#[laravel::test]
async fn shows_one_real_entry_and_says_when_an_id_is_unknown() {
    let base = Base::new();
    laravel_log(&base);
    let app = app(&base);
    let list = get(&app, "/astrolab/logs/app_log?level[]=error").await;

    let entry = get(&app, &links(&list)[0]).await;
    for part in [
        "<strong>RuntimeException</strong> Gateway refused the card",
        "<code>/app/app/Services/Billing.php:42</code>",
        "&quot;order_id&quot;: 1003",
        "OrderController.php(18)",
        "password=[hidden]",
        "channel production",
    ] {
        assert!(entry.contains(part), "{part}\n{entry}");
    }
    assert!(!entry.contains("hunter2"), "{entry}");

    for id in ["1-1", "nonsense"] {
        let response = app.get(format!("/astrolab/logs/app_log/{id}")).await;
        response.assert_status(404);
        assert!(response.text().contains("no longer in the log"), "{id}");
    }
}

#[laravel::test]
async fn reads_real_json_lines_and_a_real_access_log() {
    let base = Base::new();
    json_log(&base);
    access_log(&base);
    let app = app(&base);

    let list = get(&app, "/astrolab/logs/app_log_json").await;
    assert_eq!(links(&list).len(), 2, "{list}");
    assert!(list.contains("database timeout"), "{list}");
    let entry = get(&app, &links(&list)[0]).await;
    assert!(entry.contains("channel shop"), "{entry}");
    assert!(
        entry.contains("[hidden]") && !entry.contains("abc123"),
        "{entry}"
    );

    let list = get(&app, "/astrolab/logs/nginx?status=5xx&path=orders&slow=1").await;
    assert!(!list.contains("role=\"alert\""), "{list}");
    assert_eq!(links(&list).len(), 1, "{list}");
    assert!(
        list.contains("POST /orders/2") && list.contains("2.5 s"),
        "{list}"
    );
    let entry = get(&app, &links(&list)[0]).await;
    assert!(entry.contains("/orders/2?token=[hidden]"), "{entry}");
    assert!(
        entry.contains("Browser/1.0") && !entry.contains("hunter2"),
        "{entry}"
    );
    let groups = get(&app, "/astrolab/logs/nginx?view=groups").await;
    assert_eq!(links(&groups).len(), 3, "{groups}");
}

#[laravel::test]
async fn the_application_asks_for_entries_itself() {
    let base = Base::new();
    laravel_log(&base);
    access_log(&base);
    let app = app(&base);

    app.scope(async || {
        let page = Astrolab::entries("app_log").limit(2).get().await.unwrap();
        assert_eq!(page.entries.len(), 2);
        assert_eq!(page.entries[0]["level"], "ERROR");
        let cursor = page.next.expect("more");
        let next = Astrolab::entries("app_log")
            .limit(2)
            .after(&cursor)
            .get()
            .await
            .unwrap();
        assert_ne!(next.entries[0]["id"], page.entries[1]["id"]);

        let id = page.entries[0]["id"].as_str().unwrap();
        let entry = Astrolab::entries("app_log")
            .find(id)
            .await
            .unwrap()
            .expect("there");
        assert_eq!(entry["exception"]["line"], 42);
        assert!(
            Astrolab::entries("app_log")
                .find("1-1")
                .await
                .unwrap()
                .is_none()
        );

        let since = ago(15).to_string();
        let recent = Astrolab::entries("app_log")
            .since(&since)
            .until(ago(0))
            .levels(["error"])
            .search("charged")
            .get()
            .await
            .unwrap();
        assert_eq!(recent.entries.len(), 1);
        assert!(
            Astrolab::entries("app_log")
                .until(&since)
                .levels(["error"])
                .get()
                .await
                .unwrap()
                .entries
                .is_empty()
        );

        let slow = Astrolab::entries("nginx")
            .status(400, 599)
            .path("orders")
            .slower_than(1.0)
            .get()
            .await
            .unwrap();
        assert_eq!(slow.entries.len(), 1);
        let groups = Astrolab::entries("app_log")
            .levels(["warning"])
            .groups()
            .await
            .unwrap();
        assert_eq!(groups.groups[0]["count"], 2);

        let unknown = Astrolab::entries("events").get().await;
        assert!(
            matches!(unknown, Err(Error::UnknownSource { .. })),
            "{unknown:?}"
        );
        let refused = Astrolab::entries("app_log").path("x").get().await;
        assert!(
            matches!(refused, Err(Error::SpecInvalid { .. })),
            "{refused:?}"
        );
    })
    .await;

    app.swap(Astrolab::fake());
    app.scope(async || {
        let nothing = Astrolab::entries("app_log").get().await.unwrap();
        assert!(nothing.entries.is_empty() && nothing.complete);
    })
    .await;
}
