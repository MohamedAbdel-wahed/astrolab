//! `astrolab:compact`, `astrolab:prune` and the schedule, run by a real application.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::SystemTime,
};

use astrolab_laravel::{
    Astrolab, AstrolabConfig, AstrolabServiceProvider,
    core::{clock::FixedClock, compact::manifest::Compaction},
    props,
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

/// Two events dated long before any retention window, on a day that has expired.
async fn two_old_hits() {
    let config = laravel::resolve::<Astrolab>()
        .await
        .unwrap()
        .config()
        .clone();
    let past = FixedClock::parse("2000-01-01T12:00:00Z").unwrap();
    let old = Astrolab::new(config).with_clock(Arc::new(past));
    old.record("hit", props! {});
    old.record("hit", props! {});
    old.flush().await;
}

/// Every file under `dir` with its content and modification time.
fn files(dir: &Path) -> BTreeMap<PathBuf, (Vec<u8>, SystemTime)> {
    let mut all = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            all.extend(files(&path));
        } else {
            let modified = fs::metadata(&path).unwrap().modified().unwrap();
            all.insert(path.clone(), (fs::read(&path).unwrap(), modified));
        }
    }
    all
}

fn events_with(app: &Application, extension: &str) -> usize {
    files(&root(app).join("events"))
        .keys()
        .filter(|path| path.extension().is_some_and(|found| found == extension))
        .count()
}

async fn two_old_compacted_hits(app: &Application) {
    two_old_hits().await;
    let (code, text) = run(app, "astrolab:compact").await;
    assert_eq!(code, 0, "{text}");
    assert_eq!(events_with(app, "ndjson"), 1);
    assert_eq!(events_with(app, "parquet"), 1);
}

#[laravel::test(app = create)]
async fn prune_deletes_what_is_past_retention_and_keeps_the_rest(app: Application) {
    two_old_compacted_hits(&app).await;
    two_hits(&app).await;

    let (code, text) = run(&app, "astrolab:prune").await;

    assert_eq!(code, 0, "{text}");
    assert!(
        text.contains("Deleted 1 raw file(s) and 1 Parquet part(s), freeing "),
        "{text}"
    );
    assert!(
        text.contains("1 day(s) are past Parquet retention"),
        "{text}"
    );
    assert!(!text.contains("Dry run"), "{text}");
    assert!(!text.contains("kept"), "{text}");
    assert_eq!(events_with(&app, "parquet"), 0);
    assert_eq!(events_with(&app, "ndjson"), 1);
    assert_eq!(hits().await, 2);

    let (code, text) = run(&app, "astrolab:prune").await;
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("Nothing to prune."), "{text}");
    clean(app);
}

#[laravel::test(app = create)]
async fn a_dry_run_says_what_it_would_delete_and_changes_nothing(app: Application) {
    two_old_compacted_hits(&app).await;
    let before = files(&root(&app));

    let (code, text) = run(&app, "astrolab:prune --dry-run").await;

    assert_eq!(code, 0, "{text}");
    assert!(text.contains("Dry run: nothing was deleted."), "{text}");
    assert!(
        text.contains("Would delete 1 raw file(s) and 1 Parquet part(s), which would free "),
        "{text}"
    );
    assert_eq!(files(&root(&app)), before);
    clean(app);
}

#[laravel::test(app = create)]
async fn prune_keeps_data_that_was_never_compacted(app: Application) {
    two_old_hits().await;
    let before = files(&root(&app).join("events"));

    let (code, text) = run(&app, "astrolab:prune").await;

    assert_eq!(code, 0, "{text}");
    assert!(text.contains("Nothing to prune."), "{text}");
    assert!(
        text.contains("1 raw file(s) past retention were kept"),
        "{text}"
    );
    assert_eq!(files(&root(&app).join("events")), before);
    clean(app);
}

#[laravel::test(app = create)]
async fn prune_is_refused_while_the_compaction_lock_is_held(app: Application) {
    two_old_compacted_hits(&app).await;
    let held = Compaction::begin(&root(&app)).unwrap();
    let before = files(&root(&app));

    let (code, text) = run(&app, "astrolab:prune").await;

    assert_eq!(code, 1, "{text}");
    assert!(text.contains("prune failed [compaction_locked]"), "{text}");
    assert_eq!(files(&root(&app)), before);
    drop(held);
    clean(app);
}

#[laravel::test(app = create)]
async fn a_requested_stop_ends_prune_before_it_deletes(app: Application) {
    two_old_compacted_hits(&app).await;
    let before = files(&root(&app));

    let result = app
        .command("astrolab:prune")
        .sends_signal(Signal::Terminate)
        .await;

    let text = format!("{}{}", result.output(), result.error_output());
    assert_eq!(result.exit_code(), 130, "{text}");
    assert!(text.contains("Prune was stopped"), "{text}");
    assert_eq!(files(&root(&app)), before);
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
async fn the_schedule_runs_compact_then_prune_daily_without_overlapping(app: Application) {
    let (code, text) = run(&app, "schedule:list --json").await;

    assert_eq!(code, 0, "{text}");
    // Warnings follow the list, so only the first JSON value is read.
    let list: serde_json::Value = serde_json::Deserializer::from_str(&text)
        .into_iter()
        .next()
        .unwrap()
        .unwrap();
    let scheduled: Vec<(&str, &str)> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|task| {
            let field = |name: &str| task[name].as_str().unwrap();
            (field("command"), field("expression"))
        })
        .collect();
    assert_eq!(
        scheduled,
        [
            ("app astrolab:compact", "0 3 * * *"),
            ("app astrolab:prune", "0 4 * * *"),
        ],
        "{text}"
    );
    // The scheduler warns about a per-process lock store only for a task that takes a lock. The
    // list does not say which, so the provider gives every task one in the same place.
    assert!(text.contains("without_overlapping"), "{text}");
    assert!(!text.contains("--dry-run"), "{text}");
    assert!(!text.contains("astrolab:aggregate"), "{text}");
    clean(app);
}
