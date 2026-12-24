//! `astrolab:update` with a cargo that is a script: nothing is fetched or built.
use std::{
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

use astrolab_laravel::AstrolabServiceProvider;
use laravel::testing::prelude::*;
use serde_json::json;

const MANIFEST: &str = "[dependencies]\nlaravel-astrolab = \"0.1\" # keep\n";
const LOCK: &str = "# locked at 0.1.0\n";
const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";

/// An application's directory with a fake `cargo` and the program it "builds". What they do is
/// set by the files beside them.
struct Shop(PathBuf);

impl Drop for Shop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Shop {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "astrolab-update-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("storage/logs")).unwrap();
        std::fs::create_dir_all(dir.join("storage/astrolab")).unwrap();
        let shop = Self(std::fs::canonicalize(&dir).unwrap());
        // As `astrolab:install` leaves it, so that doctor has no failure.
        for made in ["storage", "storage/astrolab"] {
            let mode = std::fs::Permissions::from_mode(0o750);
            std::fs::set_permissions(shop.0.join(made), mode).unwrap();
        }
        shop.write("Cargo.toml", MANIFEST);
        shop.write("Cargo.lock", LOCK);
        shop.source(Some(CRATES_IO));
        shop.write("info", "version: 0.1.0 (latest 0.2.0)\n");
        let script = r#"#!/bin/sh
cd "$(dirname "$0")"
echo "$*" >> calls
case "$1 $2" in
  metadata*) cat metadata ;;
  info*) cat info ;;
  "update --dry-run")
    if [ -f excluded ]; then
      echo 'error: failed to select a version for the requirement `laravel-astrolab = "^0.1"`' >&2; exit 101
    fi
    if [ -f conflict ]; then echo 'error: something else is wrong' >&2; exit 101; fi ;;
  add*) echo 'laravel-astrolab = "0.2.0" # keep' > Cargo.toml; echo '# added' > Cargo.lock ;;
  update*)
    echo '# updated' > Cargo.lock
    if [ -f no-update ]; then echo 'error: no network' >&2; exit 101; fi ;;
  build*)
    if [ -f no-build ]; then echo 'error[E0001]: it does not build' >&2; exit 101; fi
    printf '{"reason":"compiler-artifact","manifest_path":"%s/Cargo.toml","executable":"%s/shop"}\n' "$PWD" "$PWD" ;;
esac
"#;
        shop.program("cargo", script);
        shop.program(
            "shop",
            "#!/bin/sh\ncd \"$(dirname \"$0\")\"\necho \"shop $*\" >> calls\necho 'said by the new build'\nexit $(cat status 2>/dev/null || echo 0)\n",
        );
        shop
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.0.join(name)).unwrap_or_default()
    }

    fn program(&self, name: &str, script: &str) {
        self.write(name, script);
        let path = self.0.join(name);
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// What `cargo metadata` says of where the crate comes from.
    fn source(&self, source: Option<&str>) {
        let manifest = self.0.join("Cargo.toml");
        let metadata = json!({
            "workspace_root": self.0,
            "packages": [
                {"id": "shop", "name": "shop", "manifest_path": manifest, "dependencies": [
                    {"name": "laravel-astrolab", "kind": null, "rename": null, "target": null}]},
                {"id": "astrolab", "name": "laravel-astrolab", "version": "0.1.0", "source": source},
            ],
            "resolve": {"nodes": [{"id": "shop", "deps": [{"pkg": "astrolab"}]}]},
        });
        self.write("metadata", &metadata.to_string());
    }

    fn app(&self, cargo: &str) -> Application {
        Application::configure()
            .for_testing(self.0.clone())
            .with_env("CARGO", self.0.join(cargo).to_str().unwrap())
            .with_env("APP_URL", "https://shop.test")
            .with_providers(|providers| {
                providers.add(AstrolabServiceProvider::default());
            })
            .create()
    }

    /// The calls that would change something.
    fn changes(&self) -> Vec<String> {
        self.read("calls")
            .lines()
            .filter(|call| {
                !["metadata", "info", "update --dry-run"]
                    .iter()
                    .any(|looking| call.starts_with(looking))
            })
            .map(str::to_owned)
            .collect()
    }

    fn untouched(&self) {
        assert_eq!(self.read("Cargo.toml"), MANIFEST);
        assert_eq!(self.read("Cargo.lock"), LOCK);
    }
}

const BUILD: &str = "build --message-format json-render-diagnostics";

#[laravel::test]
async fn updates_after_a_yes() {
    let shop = Shop::new();
    shop.app("cargo")
        .command("astrolab:update")
        .expects_confirmation("Update now?", true)
        .await
        .assert_successful()
        .assert_output_contains("Installed: 0.1.0    Newest: 0.2.0")
        .assert_output_contains("said by the new build")
        .assert_output_missing("cargo add");
    assert_eq!(
        shop.changes(),
        [
            "update -p laravel-astrolab@0.1.0 --precise 0.2.0",
            BUILD,
            "shop astrolab:update --after=0.1.0",
        ]
    );
    assert_eq!(shop.read("Cargo.toml"), MANIFEST);
    assert_eq!(shop.read("Cargo.lock"), "# updated\n");
}

#[laravel::test]
async fn raises_the_requirement_when_it_excludes_the_newest() {
    let shop = Shop::new();
    shop.write("excluded", "");
    shop.app("cargo")
        .command("astrolab:update --yes")
        .await
        .assert_successful()
        .assert_output_contains("cargo add laravel-astrolab@0.2.0");
    assert_eq!(
        shop.changes(),
        [
            "add laravel-astrolab@0.2.0",
            "update -p laravel-astrolab --precise 0.2.0",
            BUILD,
            "shop astrolab:update --after=0.1.0",
        ]
    );
}

#[laravel::test]
async fn changes_nothing_without_a_yes() {
    for command in [
        "astrolab:update --dry-run",
        "astrolab:update --dry-run --yes",
        "astrolab:update --no-interaction",
    ] {
        let shop = Shop::new();
        shop.write("excluded", "");
        let result = shop.app("cargo").command(command).await;
        result.assert_output_contains("This will:");
        assert_eq!(shop.changes(), [] as [&str; 0], "{command}");
        shop.untouched();
    }
    let shop = Shop::new();
    shop.app("cargo")
        .command("astrolab:update")
        .expects_confirmation("Update now?", false)
        .await
        .assert_exit_code(1)
        .assert_output_contains("Nothing was changed.");
    assert_eq!(shop.changes(), [] as [&str; 0]);
    shop.untouched();
}

#[laravel::test]
async fn puts_both_files_back_after_a_failure() {
    // Each thing that can fail, and what is said of it.
    for (marker, content, words) in [
        ("no-update", "", ("no network", "cargo update failed.")),
        ("no-build", "", ("it does not build", "does not build.")),
        ("status", "1", ("said by the new build", "did not finish.")),
        (
            "status",
            "101",
            ("said by the new build", "did not finish."),
        ),
    ] {
        let shop = Shop::new();
        shop.write("excluded", "");
        shop.write(marker, content);
        shop.app("cargo")
            .command("astrolab:update --yes")
            .await
            .assert_exit_code(1)
            .assert_output_contains(words.0)
            .assert_error_output_contains(words.1)
            .assert_error_output_contains("Cargo.toml and Cargo.lock are as they were");
        shop.untouched();
    }
}

#[laravel::test]
async fn keeps_an_update_that_only_needs_attention() {
    let shop = Shop::new();
    shop.write("status", "3");
    shop.app("cargo")
        .command("astrolab:update --yes")
        .await
        .assert_exit_code(1)
        .assert_error_output_missing("as they were");
    assert_eq!(shop.read("Cargo.lock"), "# updated\n");
}

#[laravel::test]
async fn leaves_a_requirement_of_the_workspace_to_the_person() {
    let shop = Shop::new();
    let inherited = "[dependencies]\nlaravel-astrolab.workspace = true\n";
    shop.write("Cargo.toml", inherited);
    shop.write("excluded", "");
    shop.app("cargo")
        .command("astrolab:update --yes")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("[workspace.dependencies]");
    assert_eq!(shop.read("Cargo.toml"), inherited);
    assert_eq!(shop.read("Cargo.lock"), LOCK);
}

#[laravel::test]
async fn does_not_take_another_failure_for_an_old_requirement() {
    let shop = Shop::new();
    shop.write("conflict", "");
    shop.app("cargo")
        .command("astrolab:update --yes")
        .await
        .assert_exit_code(1)
        .assert_output_contains("something else is wrong");
    assert_eq!(shop.changes(), [] as [&str; 0]);
    shop.untouched();
}

#[laravel::test]
async fn changes_nothing_where_it_cannot_update_and_says_why() {
    for source in [None, Some("git+https://example.com/fork?branch=x#abc")] {
        let shop = Shop::new();
        shop.source(source);
        shop.app("cargo")
            .command("astrolab:update --yes")
            .await
            .assert_exit_code(1)
            .assert_error_output_contains("not from crates.io");
        assert_eq!(shop.changes(), [] as [&str; 0]);
        shop.untouched();
    }

    // A server with the program and no cargo, or no source.
    let shop = Shop::new();
    shop.app("no-such-cargo")
        .command("astrolab:update --yes")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("built somewhere else");
    shop.untouched();
    std::fs::remove_file(shop.0.join("Cargo.toml")).unwrap();
    shop.app("cargo")
        .command("astrolab:update --yes")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("built somewhere else");
    assert_eq!(shop.read("calls"), "");
}

#[laravel::test]
async fn only_checks_when_nothing_is_newer() {
    let shop = Shop::new();
    shop.write("info", "version: 0.1.0\n");
    shop.app("cargo")
        .command("astrolab:update --yes")
        .await
        .assert_successful()
        .assert_error_output_contains("Astrolab is up to date.")
        .assert_error_output_contains("reports: none registered");
    assert_eq!(shop.changes(), [] as [&str; 0]);
}

#[laravel::test]
async fn the_new_build_says_what_changed_and_what_is_left() {
    let shop = Shop::new();
    let now = env!("CARGO_PKG_VERSION");
    shop.app("cargo")
        .command("astrolab:update --after=0.0.9")
        .await
        .assert_successful()
        .assert_error_output_contains("reports: none registered")
        .assert_output_contains(&format!("Astrolab is at {now}."))
        .assert_output_contains(&format!("laravel-astrolab 0.0.9 → {now}"))
        .assert_output_contains("restart it")
        .assert_output_contains("Dashboard: https://shop.test/astrolab");
    // Nothing of cargo: that was done by the old one.
    assert_eq!(shop.read("calls"), "");

    // A directory that doctor fails on.
    shop.write("not-a-directory", "");
    let app = Application::configure()
        .for_testing(shop.0.clone())
        .with_env(
            "ASTROLAB_STORAGE_ROOT",
            shop.0.join("not-a-directory").to_str().unwrap(),
        )
        .with_providers(|providers| {
            providers.add(AstrolabServiceProvider::default());
        })
        .create();
    app.command("astrolab:update --after=0.0.9")
        .await
        .assert_exit_code(3)
        .assert_output_contains("not everything is well");
}
