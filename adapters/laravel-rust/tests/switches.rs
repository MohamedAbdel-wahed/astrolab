//! `ASTROLAB_ENABLED` and what the environment can say about the dashboard.

mod common;

use astrolab_laravel::{Astrolab, AstrolabSwitches, props};
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};

/// Tracks one event, writes the buffer and counts what is stored.
async fn stored_after_tracking(enabled: &str) -> usize {
    let dir =
        std::env::temp_dir().join(format!("astrolab-switch-{}-{enabled}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let app = common::configure()
        .for_testing(dir.clone())
        .with_env("ASTROLAB_ENABLED", enabled)
        .create();
    let astrolab = app.resolve::<Astrolab>().await;
    astrolab.record("order_paid", props! { city: "Cairo" });
    app.tick("astrolab:flush").await.unwrap();
    let now = Timestamp::now();
    let at = |hours: i64| (now + hours.hours()).to_string();
    let spec = Astrolab::events()
        .count()
        .group_by("event")
        // Not a `last_*` window: that one ends at the last whole minute.
        .between(at(-1), at(1))
        .to_spec(astrolab.config())
        .unwrap();
    let query = app.scope(async || astrolab.execute(spec).await);
    let rows = query.await.unwrap().rows;
    std::fs::remove_dir_all(&dir).unwrap();
    rows.len()
}

#[laravel::test]
async fn track_does_nothing_when_switched_off() {
    for off in ["false", "0", "off", "no"] {
        assert_eq!(stored_after_tracking(off).await, 0, "{off}");
    }
    assert_eq!(stored_after_tracking("true").await, 1);
}

#[laravel::test]
async fn nothing_is_scheduled_when_switched_off() {
    for (enabled, expected) in [("true", true), ("false", false)] {
        let app = common::configure()
            .with_env("ASTROLAB_SCHEDULE", "true")
            .with_env("ASTROLAB_ENABLED", enabled)
            .create();
        let listed = app.command("schedule:list").await;
        assert_eq!(
            listed.output().contains("astrolab:prune"),
            expected,
            "{enabled}"
        );
    }
}

#[laravel::test]
async fn the_switches_come_from_the_environment() {
    let app = common::create();
    let defaults = app.config().section::<AstrolabSwitches>();
    assert!(defaults.enabled && defaults.dashboard && defaults.logs);
    assert_eq!(defaults.path, "astrolab");
    assert_eq!((&defaults.domain, &defaults.timezone), (&None, &None));

    let app = common::configure()
        .with_envs([
            ("ASTROLAB_DASHBOARD_ENABLED", "off"),
            ("ASTROLAB_DASHBOARD_PATH", "admin/stats"),
            ("ASTROLAB_DASHBOARD_DOMAIN", "stats.example.com"),
            ("ASTROLAB_DASHBOARD_TIMEZONE", "Africa/Cairo"),
            ("ASTROLAB_LOGS_ENABLED", "0"),
        ])
        .create();
    let set = app.config().section::<AstrolabSwitches>();
    assert!(set.enabled && !set.dashboard && !set.logs);
    assert_eq!(set.path, "admin/stats");
    assert_eq!(set.domain.as_deref(), Some("stats.example.com"));
    assert_eq!(set.timezone.as_deref(), Some("Africa/Cairo"));
}
