//! `astrolab:compact` and its schedule entry, run by a real application.

use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

use astrolab_laravel::{
    Astrolab, AstrolabConfig, AstrolabServiceProvider, core::compact::manifest::Compaction, props,
};
use laravel::console::Signal;
use laravel::testing::MakesConsoleRequests;
use laravel::testing::prelude::*;

fn application(configure: impl Fn(&mut AstrolabConfig) + Send + Sync + 'static) -> Application {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let base = std::env::temp_dir().join(format!(
        "astrolab-laravel-compact-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    Application::configure()
        .for_testing(base)
        .with_providers(|providers| {
            providers.add(AstrolabServiceProvider::default());
        })
        .with_config(move |config, _| {
            let astrolab = config.section_mut::<AstrolabConfig>();
            // Relative windows end at the current second, so an event tracked just now is inside.
            astrolab.core.cache.resolution = 0;
            configure(astrolab);
        })
        .create()
}

fn create() -> Application {
    application(|_| {})
}

fn root(app: &Application) -> PathBuf {
    app.config().app.base_path.join("storage/astrolab")
}

async fn run(app: &Application, command: &str) -> (u8, String) {
    let result = app.command(command).await;
    let text = format!("{}{}", result.output(), result.error_output());
    (result.exit_code(), text)
}

async fn two_hits(app: &Application) {
    Astrolab::track("hit", props! {}).await;
    Astrolab::track("hit", props! {}).await;
    app.tick("astrolab:flush").await.unwrap();
}

async fn hits() -> usize {
    let result = Astrolab::events().count().last_days(1).get().await.unwrap();
    serde_json::to_value(&result.rows).unwrap()[0]["count"]
        .as_u64()
        .unwrap() as usize
}

fn has_parts(app: &Application) -> bool {
    root(app).join("events/parquet").exists()
}

fn clean(app: Application) {
    let _ = fs::remove_dir_all(&app.config().app.base_path);
}

#[laravel::test(app = create)]
async fn compact_moves_raw_events_into_parts_once(app: Application) {
    two_hits(&app).await;

    let (code, text) = run(&app, "astrolab:compact").await;

    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("Compacted 2 rows from 1 raw file(s) into 1 Parquet part(s)."),
        "{text}"
    );
    assert!(has_parts(&app));
    assert_eq!(hits().await, 2);

    let (code, text) = run(&app, "astrolab:compact").await;
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("Nothing to compact."), "{text}");
    clean(app);
}

#[laravel::test(app = create)]
async fn compact_succeeds_when_nothing_was_ever_tracked(app: Application) {
    let (code, text) = run(&app, "astrolab:compact").await;

    assert_eq!(code, 0, "{text}");
    assert!(text.contains("Nothing to compact."), "{text}");
    clean(app);
}

#[laravel::test(app = create)]
async fn a_second_compaction_is_told_that_one_is_running(app: Application) {
    two_hits(&app).await;
    let held = Compaction::begin(&root(&app)).unwrap();

    let (code, text) = run(&app, "astrolab:compact").await;

    assert_eq!(code, 1, "{text}");
    assert!(text.contains("another compaction is running"), "{text}");
    assert!(!has_parts(&app));
    drop(held);
    clean(app);
}

#[laravel::test(app = create)]
async fn a_requested_stop_ends_the_run_at_a_safe_point(app: Application) {
    two_hits(&app).await;

    let result = app
        .command("astrolab:compact")
        .sends_signal(Signal::Terminate)
        .await;

    let text = format!("{}{}", result.output(), result.error_output());
    assert_eq!(result.exit_code(), 130, "{text}");
    assert!(text.contains("Compaction was stopped"), "{text}");
    assert!(!has_parts(&app));
    assert_eq!(hits().await, 2);
    clean(app);
}

#[laravel::test(app = create)]
async fn a_failure_shows_its_code_and_no_path(app: Application) {
    let root = root(&app);
    fs::create_dir_all(root.parent().unwrap()).unwrap();
    fs::write(&root, "a file where the directory should be").unwrap();

    let (code, text) = run(&app, "astrolab:compact").await;

    assert_eq!(code, 1, "{text}");
    assert!(text.contains("compact failed ["), "{text}");
    assert!(
        !text.contains(app.config().app.base_path.to_str().unwrap()),
        "{text}"
    );
    clean(app);
}

#[laravel::test(app = create)]
async fn nothing_is_scheduled_unless_asked(app: Application) {
    let (code, text) = run(&app, "schedule:list").await;

    assert_eq!(code, 0, "{text}");
    assert!(!text.contains("astrolab:"), "{text}");
    clean(app);
}

fn scheduled() -> Application {
    application(|config| config.schedule = true)
}

#[laravel::test(app = scheduled)]
async fn the_schedule_runs_compact_daily_without_overlapping(app: Application) {
    let (code, text) = run(&app, "schedule:list --json").await;

    assert_eq!(code, 0, "{text}");
    assert!(text.contains("astrolab:compact"), "{text}");
    assert!(text.contains("0 3 * * *"), "{text}");
    // The scheduler warns about a per-process lock store only for a task that takes a lock.
    assert!(text.contains("without_overlapping"), "{text}");
    for later in ["astrolab:aggregate", "astrolab:prune"] {
        assert!(!text.contains(later), "{text}");
    }
    clean(app);
}
