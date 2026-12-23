//! `track()`: a bounded buffer flushed through the core's ingest.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use astrolab_laravel::{
    Astrolab, AstrolabConfig, AstrolabServiceProvider, Ident, MAX_BUFFERED_EVENTS,
    core::clock::FixedClock, props,
};
use laravel::testing::prelude::*;
use serde_json::{Value, json};

fn create() -> Application {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let root = std::env::temp_dir().join(format!(
        "astrolab-laravel-track-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&root);
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_providers(|providers| {
            providers.add(AstrolabServiceProvider::default());
        })
        .with_config(move |config, _| {
            config.section_mut::<AstrolabConfig>().core.storage.root =
                root.to_str().unwrap().to_owned();
        })
        .create()
}

fn root(app: &Application) -> PathBuf {
    app.config()
        .section::<AstrolabConfig>()
        .core
        .storage
        .root
        .clone()
        .into()
}

/// Every stored event under `root`, in file order.
fn stored(root: &Path) -> Vec<Value> {
    let Ok(partitions) = fs::read_dir(root.join("events/raw")) else {
        return Vec::new();
    };
    let mut events = Vec::new();
    for partition in partitions {
        for file in fs::read_dir(partition.unwrap().path()).unwrap() {
            let text = fs::read_to_string(file.unwrap().path()).unwrap();
            events.extend(text.lines().map(|line| serde_json::from_str(line).unwrap()));
        }
    }
    events
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    /// Captures this thread's events until the guard drops. The test runtime has one thread.
    fn capture(&self) -> tracing::subscriber::DefaultGuard {
        let writer = self.clone();
        tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_ansi(false)
                .without_time()
                .with_writer(move || writer.clone())
                .finish(),
        )
    }

    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

#[laravel::test(app = create)]
async fn tracked_events_are_written_by_the_flush_tick(app: Application) {
    let root = root(&app);
    let config = app.config().section::<AstrolabConfig>().engine_config();
    let clock = FixedClock::parse("2026-11-10T08:00:00Z").unwrap();
    app.swap(Astrolab::new(config).with_clock(Arc::new(clock)));

    Astrolab::track(
        "order_paid",
        props! { amount: 45075, city: "Cairo", coupon: "SPRING", user_id: 7 },
    )
    .await;
    astrolab_laravel::track("app_opened", props! {}).await;
    assert!(stored(&root).is_empty(), "track() must only buffer");

    app.tick("astrolab:flush").await.unwrap();

    let events = stored(&root);
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0]["event"], "order_paid");
    assert_eq!(events[0]["amount"], json!(45075));
    assert_eq!(events[0]["city"], "Cairo");
    assert_eq!(events[0]["user_id"], "7");
    // The core's example allowlist for order_paid must not apply.
    assert_eq!(events[0]["coupon"], "SPRING");
    assert_eq!(events[0]["ts"], "2026-11-10T08:00:00Z");
    assert_eq!(events[1]["event"], "app_opened");

    let result = Astrolab::events()
        .events("order_paid")
        .sum("amount")
        .between("2026-11-10T00:00:00Z", "2026-11-11T00:00:00Z")
        .get()
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(&result.rows).unwrap(),
        json!([{"amount_sum": "45075"}])
    );
    fs::remove_dir_all(root).unwrap();
}

#[laravel::test(app = create)]
async fn a_configured_allowlist_is_applied(app: Application) {
    let root = root(&app);
    let mut config = app.config().section::<AstrolabConfig>().engine_config();
    config.ingest.allowlist.insert(
        Ident::new("order_paid").unwrap(),
        vec![Ident::new("city").unwrap()],
    );
    app.swap(Astrolab::new(config));

    Astrolab::track("order_paid", props! { city: "Cairo", coupon: "SPRING" }).await;
    app.tick("astrolab:flush").await.unwrap();

    let events = stored(&root);
    assert_eq!(events[0]["city"], "Cairo");
    assert!(events[0].get("coupon").is_none());
    fs::remove_dir_all(root).unwrap();
}

#[laravel::test(app = create)]
async fn rejected_events_are_logged_as_counts_and_codes_only(app: Application) {
    let root = root(&app);
    let log = Log::default();
    let _guard = log.capture();

    Astrolab::track("order_paid", props! { amount: 450.75, city: "secret-city" }).await;
    Astrolab::track("order_paid", props! { amount: "450", city: "secret-city" }).await;
    Astrolab::track("secret event name", props! {}).await;
    Astrolab::track("order_paid", props! { amount: 1 }).await;
    app.tick("astrolab:flush").await.unwrap();

    assert_eq!(stored(&root).len(), 1);
    let text = log.text();
    assert!(text.contains("events=3"), "{text}");
    assert!(text.contains("money_must_be_minor_units=2"), "{text}");
    assert!(text.contains("spec_invalid=1"), "{text}");
    for private in ["secret", "450", "city"] {
        assert!(!text.contains(private), "{private}: {text}");
    }
    fs::remove_dir_all(root).unwrap();
}

#[laravel::test(app = create)]
async fn a_full_buffer_drops_and_counts(app: Application) {
    let root = root(&app);
    let log = Log::default();
    let _guard = log.capture();

    for _ in 0..MAX_BUFFERED_EVENTS + 3 {
        Astrolab::track("hit", props! {}).await;
    }
    app.tick("astrolab:flush").await.unwrap();

    assert_eq!(stored(&root).len(), MAX_BUFFERED_EVENTS);
    let text = log.text();
    assert!(text.contains("events=3"), "{text}");
    assert!(text.contains("buffer_full=3"), "{text}");
    fs::remove_dir_all(root).unwrap();
}

#[laravel::test(app = create)]
async fn a_storage_failure_is_logged_and_never_reaches_the_caller(app: Application) {
    let root = root(&app);
    fs::write(&root, "a file where the directory should be").unwrap();
    let log = Log::default();
    let _guard = log.capture();

    Astrolab::track("hit", props! {}).await;
    app.tick("astrolab:flush").await.unwrap();

    let text = log.text();
    assert!(text.contains("io_error=1"), "{text}");
    assert!(!text.contains(root.to_str().unwrap()), "{text}");
    fs::remove_file(root).unwrap();
}

#[test]
fn shutting_the_application_down_flushes_what_is_left() {
    let app = create();
    let root = root(&app);
    laravel::testing::__run(async {
        app.boot().await.unwrap();
        let config = app.config().section::<AstrolabConfig>().engine_config();
        let astrolab = app.swap(Astrolab::new(config));
        astrolab.record("hit", props! {});
        assert!(stored(&root).is_empty());
    });
    drop(app);

    assert_eq!(stored(&root).len(), 1);
    fs::remove_dir_all(root).unwrap();
}

#[laravel::test(app = create)]
async fn the_fake_records_tracked_events_and_writes_nothing(app: Application) {
    let root = root(&app);
    let fake = app.swap(Astrolab::fake());
    fake.assert_nothing_tracked();

    Astrolab::track("order_paid", props! { city: "Cairo", "cart.size": 2 }).await;
    app.tick("astrolab:flush").await.unwrap();

    fake.assert_tracked("order_paid", |p| {
        p["city"] == "Cairo" && p["cart.size"] == 2
    });
    assert!(stored(&root).is_empty());
}

#[test]
#[should_panic(expected = "expected nothing tracked")]
fn assert_nothing_tracked_fails_after_a_track() {
    let fake = Astrolab::fake();
    fake.record("hit", props! {});
    fake.assert_nothing_tracked();
}

#[test]
#[should_panic(expected = "no tracked order_paid event matched")]
fn assert_tracked_fails_when_the_predicate_does() {
    let fake = Astrolab::fake();
    fake.record("order_paid", props! { city: "Giza" });
    fake.assert_tracked("order_paid", |p| p["city"] == "Cairo");
}
