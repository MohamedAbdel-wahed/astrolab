//! Relative storage and log directories are anchored at the application's base path.

use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

use astrolab_laravel::{
    Astrolab, AstrolabConfig, AstrolabServiceProvider, Ident, core::config::SourceConfig,
};
use laravel::testing::prelude::*;

/// An application whose base path is a fresh directory, unrelated to the working directory.
fn create() -> Application {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let base = std::env::temp_dir().join(format!(
        "astrolab-laravel-base-{}-{}",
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
        .with_config(|config, _| {
            let documented = astrolab_laravel::core::config::Config::default().sources;
            let astrolab = config.section_mut::<AstrolabConfig>();
            for name in ["app_log", "nginx"] {
                let name = Ident::new(name).unwrap();
                let source = documented[&name].clone();
                astrolab.core.sources.insert(name, source);
            }
        })
        .create()
}

fn base_dir(astrolab: &Astrolab, source: &str) -> PathBuf {
    let SourceConfig::Logs { base_dir, .. } =
        &astrolab.config().sources[&Ident::new(source).unwrap()]
    else {
        panic!("not a log source");
    };
    base_dir.into()
}

#[laravel::test(app = create)]
async fn relative_directories_are_under_the_base_path(app: Application) {
    let base = app.config().app.base_path.clone();
    let astrolab = laravel::resolve::<Astrolab>().await.unwrap();
    let storage = &astrolab.config().storage;

    assert_eq!(PathBuf::from(&storage.root), base.join("storage/astrolab"));
    assert_eq!(
        PathBuf::from(&storage.export_dir),
        base.join("storage/astrolab/exports")
    );
    assert_eq!(base_dir(&astrolab, "app_log"), base.join("storage/logs"));
    // An absolute directory stays as it is.
    assert_eq!(
        base_dir(&astrolab, "nginx"),
        PathBuf::from("/var/log/nginx")
    );
    fs::remove_dir_all(base).unwrap();
}

#[laravel::test(app = create)]
async fn a_query_reads_events_from_under_the_base_path(app: Application) {
    let base = app.config().app.base_path.clone();
    let partition = base.join("storage/astrolab/events/raw/dt=2026-11-10");
    fs::create_dir_all(&partition).unwrap();
    fs::write(
        partition.join("events.ndjson"),
        "{\"ts\":\"2026-11-10T08:00:00Z\",\"event\":\"hit\"}\n",
    )
    .unwrap();

    let result = Astrolab::events()
        .count()
        .between("2026-11-10T00:00:00Z", "2026-11-11T00:00:00Z")
        .get()
        .await
        .unwrap();

    assert_eq!(result.meta.rows_scanned, 1);
    fs::remove_dir_all(base).unwrap();
}
