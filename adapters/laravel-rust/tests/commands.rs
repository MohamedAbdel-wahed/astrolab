//! `astrolab:install`, `astrolab:doctor` and `astrolab:make-report`, run by a real application.

use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use astrolab_laravel::{
    AstrolabConfig, AstrolabServiceProvider, Ident, Query, Report, core::config::IpStrategy,
    report, reports,
};
use laravel::testing::MakesConsoleRequests;
use laravel::testing::prelude::*;

// Compiled here, never built: without `auto-discover` nothing constructs it.
#[allow(dead_code)]
#[path = "fixtures/signups_by_day.rs"]
mod signups_by_day;

#[report("revenue-by-city")]
struct RevenueByCity;

impl Report for RevenueByCity {
    fn query(&self, q: Query) -> Query {
        q.count()
    }
}

/// A fresh application directory, removed on drop.
struct Base(PathBuf);

impl Base {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "astrolab-laravel-cmd-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("public")).unwrap();
        Self(fs::canonicalize(dir).unwrap())
    }

    fn app(&self, configure: impl Fn(&mut AstrolabConfig) + Send + Sync + 'static) -> Application {
        Application::configure()
            .for_testing(self.0.clone())
            .with_providers(|providers| {
                providers
                    .add(AstrolabServiceProvider::default().with_reports(reports![RevenueByCity]));
            })
            .with_config(move |config, _| configure(config.section_mut::<AstrolabConfig>()))
            .create()
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.0.join(relative)
    }
}

impl Drop for Base {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

async fn run(app: &Application, command: &str) -> (u8, String) {
    let result = app.command(command).await;
    let text = format!("{}{}", result.output(), result.error_output());
    (result.exit_code(), text)
}

/// The two sources under `storage/logs`, which the test can create.
fn local_sources(config: &mut AstrolabConfig) {
    let documented = astrolab_laravel::core::config::Config::default().sources;
    for name in ["app_log", "app_log_json"] {
        let name = Ident::new(name).unwrap();
        let source = documented[&name].clone();
        config.core.sources.insert(name, source);
    }
}

fn files_under(dir: &Path) -> Vec<(PathBuf, u32)> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        found.push((path.clone(), mode(&path)));
        if path.is_dir() {
            found.extend(files_under(&path));
        }
    }
    found.sort();
    found
}

#[laravel::test]
async fn install_creates_the_directories_with_the_configured_mode() {
    let base = Base::new();
    // 0770 cannot come out of the usual umask: the mode has to be set explicitly.
    let app = base.app(|config| config.core.storage.dir_mode = "0770".into());

    let (code, text) = run(&app, "astrolab:install").await;

    assert_eq!(code, 0, "{text}");
    for dir in ["storage", "storage/astrolab", "storage/astrolab/exports"] {
        assert_eq!(mode(&base.path(dir)), 0o770, "{dir}");
    }
    // Nothing is published.
    assert!(!base.path("config").exists());
    assert!(!base.path(".env").exists());
    for wanted in [
        "ASTROLAB_STORAGE_ROOT",
        "ASTROLAB_WRITER_ID",
        "ASTROLAB_HASH_KEY",
        "ASTROLAB_TIMEOUT_MS",
        "ASTROLAB_MAX_MEMORY_MB",
        "ASTROLAB_MAX_ROWS_SCANNED",
        "ASTROLAB_MAX_RESULT_ROWS",
        "config.section_mut::<AstrolabConfig>()",
    ] {
        assert!(text.contains(wanted), "{wanted}: {text}");
    }
    assert!(!text.contains(base.0.to_str().unwrap()), "{text}");

    // Running it again is harmless and repairs Astrolab's own directories.
    set_mode(&base.path("storage/astrolab"), 0o700);
    assert_eq!(run(&app, "astrolab:install").await.0, 0);
    assert_eq!(mode(&base.path("storage/astrolab")), 0o770);
}

#[laravel::test]
async fn install_keeps_storage_out_of_git_and_never_overwrites_the_gitignore() {
    let base = Base::new();
    let app = base.app(local_sources);
    let ignore = base.path("storage/astrolab/.gitignore");

    assert_eq!(run(&app, "astrolab:install").await.0, 0);
    assert_eq!(fs::read_to_string(&ignore).unwrap(), "*\n!.gitignore\n");

    fs::write(&ignore, "mine\n").unwrap();
    assert_eq!(run(&app, "astrolab:install").await.0, 0);
    assert_eq!(fs::read_to_string(&ignore).unwrap(), "mine\n");

    // The file changes nothing for the commands that read or delete under the storage root.
    fs::create_dir_all(base.path("storage/logs")).unwrap();
    for command in ["astrolab:compact", "astrolab:prune", "astrolab:doctor"] {
        let (code, text) = run(&app, command).await;
        assert_eq!(code, 0, "{command}: {text}");
    }
    assert_eq!(fs::read_to_string(&ignore).unwrap(), "mine\n");
}

#[laravel::test]
async fn install_writes_no_gitignore_for_data_elsewhere() {
    let base = Base::new();
    let elsewhere = base.path("data");
    let root = elsewhere.to_string_lossy().into_owned();
    fs::create_dir_all(base.path("storage/astrolab")).unwrap();
    let app = base.app(move |config| {
        config.core.storage.root = root.clone();
        config.core.storage.export_dir = format!("{root}/exports");
    });

    assert_eq!(run(&app, "astrolab:install").await.0, 0);
    assert!(!base.path("storage/astrolab/.gitignore").exists());
}

#[laravel::test]
async fn install_leaves_other_directories_alone() {
    let base = Base::new();
    let shared = base.path("shared");
    fs::create_dir_all(&shared).unwrap();
    set_mode(&shared, 0o777);
    fs::create_dir_all(base.path("storage")).unwrap();
    set_mode(&base.path("storage"), 0o755);

    let app = base.app(|config| config.core.storage.export_dir = "shared".into());
    let (code, text) = run(&app, "astrolab:install").await;

    assert_eq!(code, 0, "{text}");
    assert_eq!(mode(&shared), 0o777, "an export directory outside the root");
    assert_eq!(mode(&base.path("storage")), 0o755, "an existing parent");
    assert_eq!(mode(&base.path("storage/astrolab")), 0o750);
    assert!(text.contains("left as they are"), "{text}");
}

#[laravel::test]
async fn install_never_changes_an_application_directory_or_a_linked_one() {
    let base = Base::new();
    set_mode(&base.0, 0o755);
    let app = base.app(|config| config.core.storage.root = ".".into());
    let (code, text) = run(&app, "astrolab:install").await;
    assert_eq!(code, 0, "{text}");
    assert_eq!(mode(&base.0), 0o755);

    let elsewhere = base.path("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    set_mode(&elsewhere, 0o755);
    symlink(&elsewhere, base.path("linked")).unwrap();
    let app = base.app(|config| config.core.storage.root = "linked".into());
    let (code, text) = run(&app, "astrolab:install").await;
    assert_eq!(code, 0, "{text}");
    assert_eq!(mode(&elsewhere), 0o755);
}

#[laravel::test]
async fn install_fails_for_storage_under_the_public_directory() {
    let base = Base::new();
    let app = base.app(|config| config.core.storage.root = "public/astrolab".into());

    let (code, text) = run(&app, "astrolab:install").await;

    assert_eq!(code, 1, "{text}");
    assert!(text.contains("public directory"), "{text}");
}

#[laravel::test]
async fn doctor_passes_an_installed_application_and_writes_nothing() {
    let base = Base::new();
    fs::create_dir_all(base.path("storage/logs")).unwrap();
    let app = base.app(local_sources);
    assert_eq!(run(&app, "astrolab:install").await.0, 0);
    let before = files_under(&base.0);

    let (code, text) = run(&app, "astrolab:doctor").await;

    assert_eq!(code, 0, "{text}");
    for wanted in [
        "storage.root exists with mode 0750",
        "limits are internally consistent",
        "storage placement: outside the public directory",
        "source app_log: base_dir readable",
        "hash key: not needed (ip_strategy is not \"hash\")",
        "money events.amount: EGP, scale 2 (integer minor units)",
        "reports: revenue-by-city",
        "doctor: no failures.",
    ] {
        assert!(text.contains(wanted), "{wanted}: {text}");
    }
    assert!(!text.contains(base.0.to_str().unwrap()), "{text}");
    assert_eq!(files_under(&base.0), before);
}

#[laravel::test]
async fn doctor_fails_without_storage_or_a_source_directory() {
    let base = Base::new();
    let app = base.app(local_sources);

    let (code, text) = run(&app, "astrolab:doctor").await;

    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("storage root: does not exist; run astrolab:install"),
        "{text}"
    );
    assert!(
        text.contains("source app_log: base_dir does not exist or is not readable"),
        "{text}"
    );
    assert!(text.contains("doctor: 3 failure(s)."), "{text}");
    assert!(!text.contains(base.0.to_str().unwrap()), "{text}");
    assert!(!base.path("storage").exists());
}

#[laravel::test]
async fn doctor_fails_on_a_wrong_mode_and_a_served_root() {
    let base = Base::new();
    fs::create_dir_all(base.path("public/astrolab")).unwrap();
    set_mode(&base.path("public/astrolab"), 0o777);
    let app = base.app(|config| {
        local_sources(config);
        config
            .core
            .sources
            .retain(|name, _| name.as_str() == "events");
        config.core.storage.root = "public/astrolab".into();
    });

    let (code, text) = run(&app, "astrolab:doctor").await;

    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("storage.root has mode 0777, configured 0750"),
        "{text}"
    );
    assert!(
        text.contains("storage placement: storage.root resolves under the web-served public"),
        "{text}"
    );
}

#[laravel::test]
async fn doctor_checks_the_hash_key_without_printing_it() {
    let base = Base::new();
    // Cargo sets these for a test process: one long enough to be a key, one far too short.
    let secret = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    assert!(secret.len() >= 32);
    let cases = [
        (
            "ASTROLAB_TEST_NO_SUCH_KEY",
            1,
            "but ASTROLAB_TEST_NO_SUCH_KEY is not set",
        ),
        (
            "CARGO_PKG_VERSION_MAJOR",
            1,
            "CARGO_PKG_VERSION_MAJOR is refused",
        ),
        (
            "CARGO_MANIFEST_DIR",
            0,
            "hash key: CARGO_MANIFEST_DIR is set",
        ),
    ];
    for (variable, expected, wanted) in cases {
        let app = base.app(move |config| {
            config
                .core
                .sources
                .retain(|name, _| name.as_str() == "events");
            config.core.ingest.privacy.ip_strategy = IpStrategy::Hash;
            config.core.ingest.privacy.hash_key_env = variable.into();
        });
        assert_eq!(run(&app, "astrolab:install").await.0, 0);

        let (code, text) = run(&app, "astrolab:doctor").await;

        assert_eq!(code, expected, "{variable}: {text}");
        assert!(text.contains(wanted), "{wanted}: {text}");
        assert!(!text.contains(&secret), "{text}");
    }
}

#[laravel::test]
async fn make_report_creates_one_file_and_never_overwrites_it() {
    let base = Base::new();
    let app = base.app(|_| {});
    let file = base.path("src/reports/signups_by_day.rs");

    let (code, text) = run(&app, "astrolab:make-report SignupsByDay").await;

    assert_eq!(code, 0, "{text}");
    // The fixture is compiled by this test file, so the generated report compiles.
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        include_str!("fixtures/signups_by_day.rs")
    );
    assert_eq!(files_under(&base.path("src")).len(), 2);
    assert!(text.contains("src/reports/signups_by_day.rs"), "{text}");
    assert!(!text.contains(base.0.to_str().unwrap()), "{text}");

    fs::write(&file, "mine").unwrap();
    let (code, text) = run(&app, "astrolab:make-report SignupsByDay").await;
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("already exists"), "{text}");
    assert_eq!(fs::read_to_string(&file).unwrap(), "mine");
}

#[laravel::test]
async fn make_report_refuses_anything_but_a_type_name() {
    let base = Base::new();
    let app = base.app(|_| {});
    for name in ["../Escape", "daily_revenue", "lower", "A/B", "Sélection"] {
        let (code, text) = run(&app, &format!("astrolab:make-report {name}")).await;
        assert_eq!(code, 1, "{name}: {text}");
        assert!(text.contains("StudlyCase"), "{name}: {text}");
    }
    assert!(!base.path("src").exists());
}

#[laravel::test]
async fn doctor_runs_the_checks_it_shares_with_the_engine() {
    let base = Base::new();
    fs::create_dir_all(base.path("storage/logs")).unwrap();
    fs::write(base.path("storage/logs/laravel.log"), "").unwrap();
    fs::hard_link(
        base.path("storage/logs/laravel.log"),
        base.path("storage/linked.log"),
    )
    .unwrap();
    let app = base.app(|config| {
        local_sources(config);
        config.core.limits.max_concurrent_queries = 0;
    });
    assert_eq!(run(&app, "astrolab:install").await.0, 0);

    let (code, text) = run(&app, "astrolab:doctor").await;

    assert_eq!(code, 1, "{text}");
    for wanted in [
        "app_log/laravel.log: link count is 2 (hard-linked)",
        "path containment is",
        "max_concurrent_queries is 0, which would refuse every query",
        "doctor: 1 failure(s).",
    ] {
        assert!(text.contains(wanted), "{wanted}: {text}");
    }
    assert!(!text.contains(base.0.to_str().unwrap()), "{text}");
}

#[laravel::test]
async fn a_fresh_application_passes_its_own_doctor() {
    let base = Base::new();
    let app = base.app(|_| {});
    assert_eq!(run(&app, "astrolab:install").await.0, 0);

    let (code, text) = run(&app, "astrolab:doctor").await;

    assert_eq!(code, 0, "{text}");
    assert!(!text.contains("source "), "{text}");
}
