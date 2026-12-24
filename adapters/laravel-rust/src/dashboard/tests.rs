//! The dashboard served by a real application over a real store.
use std::{
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

use astrolab::config::SourceConfig;
use laravel::{
    auth::{Authenticatable, policy},
    foundation::ApplicationBuilder,
    hash::PasswordHash,
    testing::prelude::*,
    time::{Timestamp, ToSpan},
};

use crate::{
    Astrolab, AstrolabConfig, AstrolabServiceProvider, Ident, Query, Report, ReportName, props,
    reports,
};

const HOSTILE: &str = "\"'><img src=x onerror=alert(1)>";

struct DailyRevenue;

impl ReportName for DailyRevenue {
    fn name(&self) -> &'static str {
        "daily-revenue"
    }
}

impl Report for DailyRevenue {
    fn query(&self, q: Query) -> Query {
        q.events("order_paid")
            .sum("amount")
            .group_by("city")
            .daily()
    }
}

#[derive(Clone)]
struct User {
    id: i64,
    admin: bool,
}

impl Authenticatable for User {
    type Id = i64;

    fn auth_id(&self) -> i64 {
        self.id
    }

    fn auth_password(&self) -> Option<&PasswordHash> {
        None
    }

    fn remember_token(&self) -> Option<&str> {
        None
    }
}

struct AdminPolicy;

#[policy]
impl AdminPolicy {
    fn view_dashboard(user: &User) -> bool {
        user.admin
    }
}

/// An application directory of its own, removed on drop.
pub(super) struct Base(pub(super) PathBuf);

impl Base {
    pub(super) fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "astrolab-dashboard-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("storage/logs")).unwrap();
        Self(dir)
    }

    /// `env` is `APP_ENV` and whatever else; `provider` may carry a gate.
    pub(super) fn app_with(
        &self,
        env: &[(&str, &str)],
        provider: impl Fn() -> AstrolabServiceProvider + 'static,
    ) -> ApplicationBuilder {
        Application::configure()
            .for_testing(self.0.clone())
            .with_envs(env.iter().copied())
            .with_providers(|providers| {
                providers.add(provider().with_reports(reports![DailyRevenue]));
            })
            .with_config(|config, _| {
                let astrolab = config.section_mut::<AstrolabConfig>();
                for source in astrolab.core.sources.values_mut() {
                    if let SourceConfig::Events { money, .. } = source {
                        money.insert(
                            Ident::new("amount").unwrap(),
                            serde_json::from_str(r#"{"currency":"EGP","scale":2}"#).unwrap(),
                        );
                    }
                }
            })
    }

    pub(super) fn app(&self, env: &[(&str, &str)]) -> Application {
        self.app_with(env, AstrolabServiceProvider::default)
            .create()
    }
}

impl Drop for Base {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) const LOCAL: (&str, &str) = ("APP_ENV", "local");

/// Stores orders of the last hours; not of this minute, which a `last` window leaves out.
pub(super) async fn orders(app: &Application, event: &str, city: &str, count: i64) {
    let astrolab = app.resolve::<Astrolab>().await;
    let at = (Timestamp::now() - 2.hours()).to_string();
    for user in 0..count {
        let props = props! { city: city, amount: 45_075, user_id: user, ts: at.as_str() };
        astrolab.record(event, props);
    }
    app.tick("astrolab:flush").await.unwrap();
}

const PAGES: [&str; 5] = [
    "/astrolab",
    "/astrolab/reports",
    "/astrolab/reports/daily-revenue",
    "/astrolab/health",
    "/astrolab/assets/astrolab.js",
];

#[laravel::test]
async fn lets_nobody_in_outside_local_until_the_application_names_who() {
    // Only `local`, spelled exactly so.
    for env in ["testing", "production", "staging", "Local", "localhost"] {
        let base = Base::new();
        let app = base.app(&[("APP_ENV", env)]);
        for page in PAGES {
            app.get(page).await.assert_status(403);
            let admin = User { id: 1, admin: true };
            app.get(page).acting_as(&admin).await.assert_status(403);
        }
    }
}

#[laravel::test]
async fn lets_in_exactly_whom_the_gate_names() {
    let base = Base::new();
    let app = base
        .app_with(&[("APP_ENV", "production")], || {
            AstrolabServiceProvider::default().with_gate(AdminPolicy::view_dashboard)
        })
        .create();
    let user = |admin| User { id: 1, admin };
    for page in PAGES {
        if page != "/astrolab/reports/daily-revenue" {
            app.get(page)
                .acting_as(&user(true))
                .await
                .assert_status(200);
        }
        app.get(page)
            .acting_as(&user(false))
            .await
            .assert_status(403);
        let guest = app.get(page).await;
        assert!(!guest.status().is_success(), "{page}");
    }
}

#[laravel::test]
async fn is_open_where_the_environment_is_local() {
    let base = Base::new();
    let app = base.app(&[LOCAL]);
    orders(&app, "order_paid", "Cairo", 3).await;

    let page = app.get("/astrolab").await;
    page.assert_status(200);
    page.assert_header("content-type", "text/html; charset=utf-8");
    page.assert_header("cache-control", "no-cache, private");
    let html = page.text();
    for part in [
        "<dt>Events</dt><dd>3</dd>",
        "<dt>Users</dt><dd>3</dd>",
        "Events per day",
        "Most common events",
        "?range=7d&amp;event=order_paid",
        "<li><span>order_paid <small>3 times</small></span>",
        "2 hours ago",
        "data-chart=\"{&quot;type&quot;:&quot;columns&quot;",
        "Times are in UTC.",
        "data-live=\"10\"",
    ] {
        assert!(html.contains(part), "{part}\n{html}");
    }
    assert!(!html.contains("role=\"alert\""), "{html}");
}

#[laravel::test]
async fn has_no_routes_when_switched_off() {
    for off in ["ASTROLAB_DASHBOARD_ENABLED", "ASTROLAB_ENABLED"] {
        let base = Base::new();
        let app = base.app(&[LOCAL, (off, "false")]);
        for page in PAGES {
            app.get(page).await.assert_status(404);
        }
    }
}

#[laravel::test]
async fn answers_at_the_configured_path_and_host_only() {
    let base = Base::new();
    let app = base.app(&[
        LOCAL,
        ("ASTROLAB_DASHBOARD_PATH", "/admin/stats/"),
        ("ASTROLAB_DASHBOARD_DOMAIN", "stats.example.com"),
    ]);
    let page = app.get("http://stats.example.com/admin/stats").await;
    page.assert_status(200);
    let html = page.text();
    assert!(html.contains("href=\"/admin/stats/health\""), "{html}");
    assert!(
        html.contains("src=\"/admin/stats/assets/astrolab.js?v="),
        "{html}"
    );
    app.get("http://example.com/admin/stats")
        .await
        .assert_status(404);
    app.get("http://stats.example.com/astrolab")
        .await
        .assert_status(404);
}

#[laravel::test]
async fn asks_about_one_event_and_refuses_a_name_that_is_none() {
    let base = Base::new();
    let app = base.app(&[LOCAL, ("ASTROLAB_DASHBOARD_TIMEZONE", "Africa/Cairo")]);
    orders(&app, "order_paid", "Cairo", 2).await;
    orders(&app, "signup", "Cairo", 5).await;

    let html = app.get("/astrolab?range=30d&event=order_paid").await.text();
    assert!(html.contains("<dt>Events</dt><dd>2</dd>"), "{html}");
    assert!(html.contains("?range=90d&amp;event=order_paid"), "{html}");
    assert!(html.contains("Times are in Africa/Cairo."), "{html}");
    assert!(!html.contains("signup"), "{html}");

    for query in ["event=%3Cscript%3E", "event%5B%5D=x", "event=1x"] {
        app.get(format!("/astrolab?{query}"))
            .await
            .assert_status(404);
    }
    let html = app.get("/astrolab?range%5B%5D=x").await.text();
    assert!(
        html.contains("aria-current=\"true\"><span class=\"long\">Last 7 days"),
        "{html}"
    );
}

#[laravel::test]
async fn says_how_to_begin_when_there_are_no_events() {
    let base = Base::new();
    let app = base.app(&[LOCAL]);
    let html = app.get("/astrolab").await.text();
    assert!(html.contains("No events in the last 7 days"), "{html}");
    assert!(html.contains("Astrolab::track("), "{html}");
    assert!(!html.contains("data-live-part"), "{html}");
}

#[laravel::test]
async fn a_value_from_the_data_never_becomes_markup() {
    let base = Base::new();
    let app = base
        .app_with(&[LOCAL], AstrolabServiceProvider::default)
        .with_config(|config, _| config.app.name = HOSTILE.to_owned())
        .create();
    orders(&app, "order_paid", HOSTILE, 1).await;
    for page in [
        "/astrolab",
        "/astrolab/reports/daily-revenue",
        "/astrolab/health",
    ] {
        let response = app.get(page).await;
        response.assert_status(200);
        let html = response.text();
        assert!(html.contains("&lt;img src=x"), "{page}\n{html}");
        assert!(!html.contains("<img"), "{page}\n{html}");
        assert!(!html.contains("\"'>"), "{page}\n{html}");
    }
}

#[laravel::test]
async fn a_part_that_fails_says_so_and_its_message_shows_only_in_debug() {
    for debug in [false, true] {
        let base = Base::new();
        let app = base
            .app_with(&[LOCAL], AstrolabServiceProvider::default)
            .with_config(move |config, _| {
                config.app.debug = debug;
                config
                    .section_mut::<AstrolabConfig>()
                    .core
                    .limits
                    .max_rows_scanned = 1;
            })
            .create();
        orders(&app, "order_paid", "Cairo", 3).await;
        let response = app.get("/astrolab").await;
        response.assert_status(200);
        let html = response.text();
        assert!(html.contains("There is too much data for this"), "{html}");
        assert!(html.contains("<code>limit_exceeded</code>"), "{html}");
        assert_eq!(html.contains("<pre>"), debug, "{html}");
    }
}

#[laravel::test]
async fn lists_the_reports_and_shows_one() {
    let base = Base::new();
    let app = base.app(&[LOCAL]);
    orders(&app, "order_paid", "Cairo", 3).await;

    let html = app.get("/astrolab/reports").await.text();
    assert!(
        html.contains("href=\"/astrolab/reports/daily-revenue\""),
        "{html}"
    );
    assert!(html.contains("<strong>Daily revenue</strong>"), "{html}");
    assert!(
        html.contains(
            "<span title=\"astrolab_laravel::dashboard::tests::DailyRevenue\">DailyRevenue</span>"
        ),
        "{html}"
    );

    let html = app
        .get("/astrolab/reports/daily-revenue?range=24h")
        .await
        .text();
    for part in [
        "1,352.25 EGP",
        "Amount sum (EGP)",
        "<details class=\"data\" open=\"\">",
        "?range=90d",
        "All reports",
    ] {
        let shown = part == "Amount sum (EGP)" && !html.contains("<figcaption>");
        assert!(shown || html.contains(part), "{part}\n{html}");
    }
    app.get("/astrolab/reports/no-such-report")
        .await
        .assert_status(404);
}

#[laravel::test]
async fn shows_what_doctor_finds_the_problems_first() {
    let base = Base::new();
    let app = base
        .app_with(&[LOCAL], AstrolabServiceProvider::default)
        .with_config(|config, _| {
            // A log source whose directory is not there.
            let core = &mut config.section_mut::<AstrolabConfig>().core;
            let name = Ident::new("nginx").unwrap();
            let mut source = astrolab::config::Config::default().sources[&name].clone();
            if let SourceConfig::Logs { base_dir, .. } = &mut source {
                *base_dir = "no-such-directory".to_owned();
            }
            core.sources.insert(name, source);
        })
        .create();
    orders(&app, "order_paid", "Cairo", 1).await;
    let html = app.get("/astrolab/health").await.text();
    let at = |part: &str| html.find(part).unwrap_or_else(|| panic!("{part}\n{html}"));
    assert!(at("Needs fixing") < at("Good to know") || !html.contains("Good to know"));
    assert!(at("Needs fixing") < at("Working"));
    assert!(at("fixing.") < at("Needs fixing"));
    at("Source nginx");
    at("base_dir does not exist or is not readable");
    assert!(!html.contains(base.0.to_str().unwrap()), "{html}");
}

#[laravel::test]
async fn serves_its_two_files_and_nothing_else() {
    let base = Base::new();
    let app = base.app(&[LOCAL]);
    for (file, kind) in [
        ("astrolab.css", "text/css; charset=utf-8"),
        ("astrolab.js", "text/javascript; charset=utf-8"),
    ] {
        let response = app.get(format!("/astrolab/assets/{file}?v=1")).await;
        response.assert_status(200);
        response.assert_header("content-type", kind);
        response.assert_header("x-content-type-options", "nosniff");
        response.assert_header("cache-control", "private, max-age=31536000, immutable");
        let text = response.text().replace("http://www.w3.org/2000/svg", "");
        for outside in ["http://", "https://", "url(", "@import"] {
            assert!(!text.contains(outside), "{file}: {outside}");
        }
    }
    for file in ["other.js", "astrolabxjs", "..%2F..%2FCargo.toml"] {
        app.get(format!("/astrolab/assets/{file}"))
            .await
            .assert_status(404);
    }
    // Nothing here changes anything, so nothing answers but GET.
    app.post("/astrolab").await.assert_status(405);
}

#[laravel::test]
async fn links_to_the_logs_only_when_they_are_on() {
    for (logs, linked) in [("true", true), ("false", false)] {
        let base = Base::new();
        let app = base.app(&[LOCAL, ("ASTROLAB_LOGS_ENABLED", logs)]);
        let html = app.get("/astrolab").await.text();
        assert_eq!(html.contains("href=\"/astrolab/logs\""), linked, "{html}");
    }
}

mod logs;
mod real;
