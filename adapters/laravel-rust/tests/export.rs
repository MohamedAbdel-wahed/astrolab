//! `export(filename)`: the core's export rules, reached from the fluent builder.

mod common;

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

use astrolab_laravel::{
    Astrolab, AstrolabConfig, AstrolabServiceProvider, Error, Query,
    core::spec::{Compression, Output},
    props, reports,
};
use laravel::testing::prelude::*;
use laravel::time::ToSpan;

fn create() -> Application {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let base = std::env::temp_dir().join(format!(
        "astrolab-laravel-export-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    Application::configure()
        .for_testing(base)
        .with_providers(|providers| {
            providers.add(
                AstrolabServiceProvider::default().with_reports(reports![common::DailyRevenue]),
            );
        })
        // Relative windows end at the current second, so an event tracked just now is inside.
        .with_config(|config, _| {
            let astrolab = config.section_mut::<AstrolabConfig>();
            astrolab.core.cache.resolution = 0;
        })
        .create()
}

fn exports(app: &Application) -> PathBuf {
    app.config().app.base_path.join("storage/astrolab/exports")
}

async fn two_payments(app: &Application) {
    for (city, amount) in [("Alex", 100), ("Cairo", 250)] {
        Astrolab::track("order_paid", props! { city: city, amount: amount }).await;
    }
    app.tick("astrolab:flush").await.unwrap();
}

fn by_city() -> Query {
    Astrolab::events()
        .events("order_paid")
        .sum("amount")
        .group_by("city")
        .order_by("city")
        .last_days(1)
}

fn clean(app: Application) {
    let _ = fs::remove_dir_all(&app.config().app.base_path);
}

#[laravel::test(app = create)]
async fn export_writes_the_file_under_the_export_directory(app: Application) {
    two_payments(&app).await;

    let written = by_city().export("revenue.csv").await.unwrap();

    let text = "city,amount_sum\nAlex,100\nCairo,250\n";
    let file = exports(&app).join("revenue.csv");
    assert_eq!(fs::read_to_string(&file).unwrap(), text);
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(written.filename, "revenue.csv");
    assert_eq!(written.format, "csv");
    assert_eq!(written.rows_written, 2);
    assert_eq!(written.bytes_written, text.len());
    assert_eq!(written.meta.rows_scanned, 2);

    let again = by_city().export("revenue.csv").await.unwrap_err();
    assert_eq!(again, Error::ExportTargetExists);
    assert_eq!(again.code(), "export_target_exists");

    let replaced = by_city()
        .output(Output::Csv {
            filename: "unused.csv".into(),
            compression: Compression::None,
            overwrite: true,
        })
        .export("revenue.csv")
        .await;
    assert_eq!(replaced.unwrap().rows_written, 2);
    clean(app);
}

#[laravel::test(app = create)]
async fn a_report_exports_as_ndjson(app: Application) {
    two_payments(&app).await;

    let written = Astrolab::report("daily-revenue")
        .last_days(1)
        .export("revenue.ndjson")
        .await
        .unwrap();

    assert_eq!(written.format, "ndjson");
    let text = fs::read_to_string(exports(&app).join("revenue.ndjson")).unwrap();
    assert_eq!(text.lines().count(), 2, "{text}");
    clean(app);
}

#[laravel::test(app = create)]
async fn what_cannot_be_written_is_refused_and_writes_nothing(app: Application) {
    for (name, code) in [
        ("revenue.parquet", "export_unsupported"),
        ("revenue.xlsx", "spec_invalid"),
        ("revenue", "spec_invalid"),
        ("../revenue.csv", "spec_invalid"),
        ("/tmp/revenue.csv", "spec_invalid"),
    ] {
        let error = by_city().export(name).await.unwrap_err();
        assert_eq!(error.code(), code, "{name}");
    }
    let cached = by_city().cached(60.seconds()).export("revenue.csv").await;
    assert_eq!(cached.unwrap_err(), Error::CacheUnsupported);
    assert!(!exports(&app).exists());
    clean(app);
}

#[laravel::test(app = create)]
async fn an_unwritable_directory_is_an_io_error_without_a_path(app: Application) {
    let directory = exports(&app);
    fs::create_dir_all(directory.parent().unwrap()).unwrap();
    fs::write(&directory, "a file where the directory should be").unwrap();

    let error = by_city().export("revenue.csv").await.unwrap_err();

    assert_eq!(error.code(), "io_error");
    let base = app.config().app.base_path.to_str().unwrap().to_owned();
    assert!(!format!("{error} {error:?}").contains(&base), "{error:?}");
    clean(app);
}

#[laravel::test(app = create)]
async fn the_fake_records_an_export_and_writes_nothing(app: Application) {
    let fake = app.swap(Astrolab::fake());

    let written = by_city().export("revenue.csv").await.unwrap();

    assert_eq!(written.filename, "revenue.csv");
    assert_eq!(written.rows_written, 0);
    fake.assert_queried(|spec| matches!(spec.output, Some(Output::Csv { .. })));
    let refused = by_city().export("revenue.parquet").await.unwrap_err();
    assert!(
        matches!(refused, Error::ExportUnsupported { .. }),
        "{refused:?}"
    );
    fake.assert_queried_count(1);
    assert!(!exports(&app).exists());
    clean(app);
}

#[laravel::test(app = create)]
async fn get_refuses_a_file_output(app: Application) {
    let error = by_city()
        .output(Output::Ndjson {
            filename: "revenue.ndjson".into(),
            compression: Compression::None,
            overwrite: false,
        })
        .get()
        .await
        .unwrap_err();

    assert_eq!(error, Error::NotApplicable { method: "get" });
    clean(app);
}
