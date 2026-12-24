//! `astrolab:update`: brings the crate up to date in the application's own source, builds it, and
//! has the new build finish. There is no engine binary to replace. Cargo does the work; a failure
//! puts `Cargo.toml` and `Cargo.lock` back.
use std::{
    io::IsTerminal,
    path::{Path, PathBuf},
    process::Command,
};

use astrolab::limits::CancellationToken;
use laravel::{config::Section, console::Console, console::clap, container::Inject};
use serde_json::Value;

use super::{checks, print, stop_on_signals};
use crate::{Astrolab, AstrolabSwitches, Reports};

const CRATE: &str = "laravel-astrolab";

/// The new build's exit status for "updated, but something needs attention". The update stands.
const ATTENTION: u8 = 3;

/// Which cargo to run; `cargo run` sets `CARGO` itself.
#[derive(Debug, Clone, Section)]
pub(crate) struct UpdateSettings {
    #[env("CARGO", default = "cargo".to_owned())]
    cargo: String,
}

/// Update Astrolab: the crate in Cargo.toml and Cargo.lock, then build and check
#[derive(clap::Parser)]
#[command(name = "astrolab:update")]
pub(crate) struct Update {
    /// Do not ask
    #[arg(long)]
    yes: bool,
    /// Show what would be done and change nothing
    #[arg(long = "dry-run")]
    dry_run: bool,
    /// The version before the update; set by the command itself
    #[arg(long, hide = true)]
    after: Option<String>,
}

/// What the application's source says of this crate.
struct Installed {
    version: String,
    /// The key in Cargo.toml where it is not the crate's name, and the target table it is in.
    rename: Option<String>,
    target: Option<String>,
    /// Where `Cargo.lock` is.
    workspace: PathBuf,
}

/// The files cargo may write, as they were.
struct Saved(Vec<(PathBuf, Option<Vec<u8>>)>);

impl Saved {
    fn of(base: &Path, workspace: &Path) -> std::io::Result<Self> {
        let mut paths = vec![base.join("Cargo.toml"), workspace.join("Cargo.lock")];
        if workspace != base {
            paths.push(workspace.join("Cargo.toml"));
        }
        let read = |path: PathBuf| match std::fs::read(&path) {
            Ok(body) => Ok((path, Some(body))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok((path, None)),
            Err(error) => Err(error),
        };
        paths
            .into_iter()
            .map(read)
            .collect::<Result<_, _>>()
            .map(Self)
    }

    fn restore(&self, console: &mut Console) {
        for (path, body) in &self.0 {
            let done = match body {
                None => std::fs::remove_file(path),
                Some(body) if std::fs::read(path).ok().as_ref() == Some(body) => Ok(()),
                Some(body) => std::fs::write(path, body),
            };
            if done.is_err_and(|error| error.kind() != std::io::ErrorKind::NotFound) {
                let name = path.display();
                console.error(format!(
                    "Could not put back {name}: restore it from version control."
                ));
            }
        }
    }
}

struct Said {
    /// `None`: stopped by a signal.
    code: Option<i32>,
    out: String,
    err: String,
}

impl Said {
    fn ok(&self) -> bool {
        self.code == Some(0)
    }

    fn all(&self) -> String {
        format!("{}{}", self.out, self.err).trim().to_owned()
    }
}

/// Runs a program with its arguments as given: no shell reads them.
async fn run(program: &str, arguments: &[&str], directory: &Path) -> std::io::Result<Said> {
    let mut command = Command::new(program);
    command.args(arguments).current_dir(directory);
    let output = laravel::task::spawn_blocking(move || command.output())
        .await
        .map_err(std::io::Error::other)??;
    Ok(Said {
        code: output.status.code(),
        out: String::from_utf8_lossy(&output.stdout).into_owned(),
        err: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

#[laravel::console::command]
impl Update {
    async fn handle(
        self,
        console: &mut Console,
        astrolab: Inject<Astrolab>,
        reports: Inject<Reports>,
    ) -> laravel::Result<u8> {
        let config = laravel::config();
        let cargo = config.section::<UpdateSettings>().cargo.clone();
        if let Some(before) = &self.after {
            return Ok(finish(console, &astrolab, &reports, before));
        }
        let base = std::fs::canonicalize(&config.app.base_path)
            .unwrap_or_else(|_| PathBuf::from(&config.app.base_path));
        let installed = match look(console, &cargo, &base).await {
            Ok(installed) => installed,
            Err(status) => return Ok(status),
        };
        let current = &installed.version;
        let Some(newest) = newest(console, &cargo, &base).await else {
            return Ok(1);
        };
        console.line(format!(
            "Installed: {current}    Newest: {}",
            newer_of(&newest, current)
        ));
        if newer_of(&newest, current) == current {
            console.info("Astrolab is up to date.");
            let found = diagnose(&astrolab, &reports);
            return Ok(u8::from(print(console, found) > 0));
        }

        // Cargo itself says whether Cargo.toml's requirement lets the newest in.
        let spec = format!("{CRATE}@{current}");
        let trial = ["update", "--dry-run", "-p", &spec, "--precise", &newest];
        let trial = run(&cargo, &trial, &base).await?;
        let excluded = !trial.ok();
        let requirement = format!("failed to select a version for the requirement `{CRATE} ");
        if excluded && !trial.err.contains(&requirement) {
            console.error("Cargo cannot update to it. Nothing was changed. This is what it said:");
            console.line(trial.all());
            return Ok(1);
        }

        console.line("This will:");
        if excluded {
            console.line(format!(
                "  - cargo add {CRATE}@{newest} (your Cargo.toml asks for an older one)"
            ));
        }
        console.line(format!("  - cargo update -p {CRATE} --precise {newest}"));
        console.line("  - cargo build, then the new build runs the checks of astrolab:doctor");

        if self.dry_run {
            console.info("Dry run: nothing was changed.");
            return Ok(0);
        }
        // The answer is no where there is no one to ask.
        if !self.yes && !console.confirm("Update now?").default(false).await? {
            console.line("Nothing was changed.");
            if !std::io::stdin().is_terminal() {
                console.line("There is no terminal to ask on: run it again with --yes.");
            }
            return Ok(1);
        }

        let token = stop_on_signals(console).await;
        let saved = Saved::of(&base, &installed.workspace)?;
        let done = apply(
            console, &cargo, &base, &installed, &newest, excluded, &token,
        )
        .await;
        // Anything but success, and "the update stands", puts the files back.
        match done {
            Ok(status @ (0 | 1)) => Ok(status),
            other => {
                saved.restore(console);
                console
                    .error("Astrolab was not updated: Cargo.toml and Cargo.lock are as they were.");
                other.map(|_| 1).map_err(Into::into)
            }
        }
    }
}

/// `Ok(0)`: updated. `Ok(1)`: updated, and something needs attention. `Ok(2)`: failed, to be
/// put back.
async fn apply(
    console: &mut Console,
    cargo: &str,
    base: &Path,
    installed: &Installed,
    newest: &str,
    excluded: bool,
    token: &CancellationToken,
) -> std::io::Result<u8> {
    let manifest = base.join("Cargo.toml");
    let mut spec = format!("{CRATE}@{}", installed.version);
    if excluded {
        let workspaces = |text: &str| text.matches("workspace").count();
        let before = std::fs::read_to_string(&manifest)?;
        let wanted = format!("{CRATE}@{newest}");
        let mut add = vec!["add", &wanted];
        if let Some(rename) = &installed.rename {
            add.extend(["--rename", rename]);
        }
        if let Some(target) = &installed.target {
            add.extend(["--target", target]);
        }
        let said = run(cargo, &add, base).await?;
        if !said.ok() || token.is_cancelled() {
            return Ok(failed(console, "cargo add failed.", &said));
        }
        // cargo add writes over `workspace = true` and leaves the workspace's own line behind.
        if workspaces(&std::fs::read_to_string(&manifest)?) < workspaces(&before) {
            console.error(format!(
                "The requirement is in [workspace.dependencies]. Set {CRATE} to {newest} there, then run astrolab:update again."
            ));
            return Ok(2);
        }
        // cargo add may have moved the lock already.
        CRATE.clone_into(&mut spec);
    }
    let said = run(cargo, &["update", "-p", &spec, "--precise", newest], base).await?;
    if !said.ok() || token.is_cancelled() {
        return Ok(failed(console, "cargo update failed.", &said));
    }

    console.line("Building the application; this can take a few minutes.");
    let mut build = vec!["build", "--message-format", "json-render-diagnostics"];
    if !cfg!(debug_assertions) {
        build.push("--release");
    }
    let said = run(cargo, &build, base).await?;
    if !said.ok() || token.is_cancelled() {
        let words = Said {
            out: String::new(),
            ..said
        };
        return Ok(failed(console, "The application does not build.", &words));
    }
    let Some(program) = built(&said.out, &base.join("Cargo.toml")) else {
        console.error("cargo built no program of this package that could be told apart.");
        return Ok(2);
    };

    let after = format!("--after={}", installed.version);
    let said = run(&program, &["astrolab:update", &after], base).await?;
    console.line(said.all());
    Ok(match said.code {
        Some(0) => 0,
        Some(code) if code == i32::from(ATTENTION) => 1,
        _ => {
            console.error("The new build did not finish.");
            2
        }
    })
}

fn failed(console: &mut Console, what: &str, said: &Said) -> u8 {
    console.error(format!("{what} This is what cargo said:"));
    console.line(said.all());
    2
}

/// The program `cargo build` made of the package at `manifest`: the one with the running
/// program's name, or else the only one.
fn built(messages: &str, manifest: &Path) -> Option<String> {
    let programs: Vec<String> = messages
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|message| {
            message["reason"] == "compiler-artifact"
                && message["manifest_path"].as_str().map(Path::new) == Some(manifest)
        })
        .filter_map(|message| message["executable"].as_str().map(str::to_owned))
        .collect();
    let running = std::env::current_exe().ok();
    let name = running.as_deref().and_then(Path::file_name);
    let mut same = programs.iter().filter(|p| Path::new(p).file_name() == name);
    match (same.next(), programs.as_slice()) {
        (Some(program), _) | (None, [program]) => Some(program.clone()),
        _ => None,
    }
}

/// The crate as the application's source has it; `Err` is the status to leave with, after
/// saying why nothing can be done.
async fn look(console: &mut Console, cargo: &str, base: &Path) -> Result<Installed, u8> {
    let elsewhere = |console: &mut Console| {
        console.warn("There is no Cargo.toml or no cargo here, so this application was built somewhere else.");
        console.line(
            "Run astrolab:update where its source is, then build and deploy. Nothing was changed.",
        );
        Err(1)
    };
    if !base.join("Cargo.toml").is_file() {
        return elsewhere(console);
    }
    let asked = ["metadata", "--format-version", "1", "--locked"];
    let Ok(said) = run(cargo, &asked, base).await else {
        return elsewhere(console);
    };
    let Some(metadata) = said
        .ok()
        .then(|| serde_json::from_str::<Value>(&said.out).ok())
        .flatten()
    else {
        console.error(
            "cargo could not read this application. Nothing was changed. This is what it said:",
        );
        console.line(said.err.trim());
        return Err(1);
    };
    match installed(&metadata, &base.join("Cargo.toml")) {
        Ok(installed) => Ok(installed),
        Err(why) => {
            console.error(format!("{why} Nothing was changed."));
            Err(1)
        }
    }
}

fn installed(metadata: &Value, manifest: &Path) -> Result<Installed, String> {
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let packages = list(&metadata["packages"]);
    let root = packages
        .iter()
        .find(|p| p["manifest_path"].as_str().map(Path::new) == Some(manifest))
        .ok_or("This Cargo.toml has no package of its own.")?;
    // The line in Cargo.toml.
    let line = list(&root["dependencies"])
        .into_iter()
        .find(|d| d["name"] == CRATE && d["kind"].is_null())
        .ok_or_else(|| format!("This package does not depend on {CRATE}."))?;
    // What the lock file resolved it to.
    let node = list(&metadata["resolve"]["nodes"])
        .into_iter()
        .find(|n| n["id"] == root["id"])
        .unwrap_or_default();
    let ids: Vec<Value> = list(&node["deps"])
        .iter()
        .map(|d| d["pkg"].clone())
        .collect();
    let package = packages
        .iter()
        .find(|p| p["name"] == CRATE && ids.contains(&p["id"]))
        .ok_or_else(|| format!("Cargo.lock has no {CRATE}."))?;
    let source = package["source"].as_str().unwrap_or("a path");
    let from_crates_io = source.ends_with("github.com/rust-lang/crates.io-index")
        || source == "sparse+https://index.crates.io/";
    if !from_crates_io {
        return Err(format!(
            "{CRATE} comes from {source}, not from crates.io, so there is nothing to update it to."
        ));
    }
    let text = |value: &Value| value.as_str().map(str::to_owned);
    Ok(Installed {
        version: text(&package["version"]).unwrap_or_default(),
        rename: text(&line["rename"]),
        target: text(&line["target"]),
        workspace: text(&metadata["workspace_root"])
            .map(PathBuf::from)
            .unwrap_or_default(),
    })
}

/// `cargo info` in the application writes `version: 0.1.0 (latest 0.2.0)`, or the version alone
/// when the locked one is the newest.
async fn newest(console: &mut Console, cargo: &str, base: &Path) -> Option<String> {
    let said = run(cargo, &["info", CRATE, "--color", "never"], base).await;
    let found = said
        .as_ref()
        .ok()
        .filter(|said| said.ok())
        .and_then(|said| {
            let line = said.out.lines().find_map(|l| l.strip_prefix("version:"))?;
            let version = match line.split_once("(latest ") {
                Some((_, latest)) => latest.split(')').next()?,
                None => line.split_whitespace().next()?,
            };
            parts(version).map(|_| version.to_owned())
        });
    if found.is_none() {
        console.error("cargo could not say which version is the newest. Nothing was changed.");
        if let Ok(said) = said {
            console.line(said.err.trim());
        }
    }
    found
}

/// Orders versions: the numbers, then a release above its pre-releases.
fn parts(version: &str) -> Option<(u64, u64, u64, bool)> {
    let plain = |c: char| c.is_ascii_alphanumeric() || ".-+".contains(c);
    let release = version.split('+').next()?;
    let (numbers, pre) = match release.split_once('-') {
        Some((numbers, _)) => (numbers, true),
        None => (release, false),
    };
    let mut numbers = numbers.split('.').map(|n| n.parse().ok());
    let found = (numbers.next()??, numbers.next()??, numbers.next()??, !pre);
    (numbers.next().is_none() && version.chars().all(plain)).then_some(found)
}

fn newer_of<'a>(newest: &'a str, current: &'a str) -> &'a str {
    if parts(newest) > parts(current) {
        newest
    } else {
        current
    }
}

fn diagnose(astrolab: &Astrolab, reports: &Reports) -> Vec<super::Check> {
    let public = laravel::config().app.public_path("");
    checks(astrolab.config(), &public, &reports.names())
}

/// Runs in the new build: doctor, what changed, what is left.
fn finish(console: &mut Console, astrolab: &Astrolab, reports: &Reports, before: &str) -> u8 {
    let found = diagnose(astrolab, reports);
    let failures = print(console, found);
    let now = env!("CARGO_PKG_VERSION");
    let trouble = if failures > 0 {
        ", but not everything is well"
    } else {
        ""
    };
    console.line(format!("Astrolab is at {now}{trouble}."));
    let mut left = Vec::new();
    if before == now {
        console.line("Changed: nothing");
    } else {
        console.line("Changed:");
        console.line(format!("  - {CRATE} {before} → {now}"));
        left.push("Build the application the way you deploy it, and restart it: the one that is running is still the old one.");
        left.push("Commit Cargo.toml and Cargo.lock.");
    }
    if failures > 0 {
        left.push("Fix what astrolab:doctor reports above, then run it again.");
    }
    if !left.is_empty() {
        console.line("Left for you:");
        for line in left {
            console.line(format!("  - {line}"));
        }
    }
    console.line(dashboard());
    if failures > 0 { ATTENTION } else { 0 }
}

/// Where the pages are.
fn dashboard() -> String {
    let config = laravel::config();
    let switches = config.section::<AstrolabSwitches>();
    if !(switches.enabled && switches.dashboard) {
        return "The dashboard is off.".to_owned();
    }
    let mut root = config.app.url.to_string();
    if let Some(domain) = switches.domain.as_deref().filter(|d| !d.is_empty()) {
        let scheme = root.split_once("://").map_or("https", |(scheme, _)| scheme);
        root = format!("{scheme}://{domain}");
    }
    let path = switches.path.trim_matches('/');
    format!("Dashboard: {}/{path}", root.trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_versions() {
        for (older, newer) in [
            ("0.1.0", "0.2.0"),
            ("0.2.0", "0.10.0"),
            ("0.2.0-rc.1", "0.2.0"),
            ("1.9.9", "2.0.0+build"),
        ] {
            assert_eq!(newer_of(newer, older), newer);
            assert_eq!(newer_of(older, newer), newer);
        }
        for bad in ["", "1.2", "1.2.3.4", "--yes", "1.2.x", "1.2.3 4"] {
            assert_eq!(parts(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn picks_the_program_of_this_package() {
        let line = |manifest: &str, program: &str| {
            format!(
                "{{\"reason\":\"compiler-artifact\",\"manifest_path\":\"{manifest}\",\"executable\":\"{program}\"}}\n"
            )
        };
        let manifest = Path::new("/app/Cargo.toml");
        let one =
            line("/app/Cargo.toml", "/app/target/debug/shop") + &line("/dep/Cargo.toml", "/x");
        assert_eq!(
            built(&one, manifest).as_deref(),
            Some("/app/target/debug/shop")
        );
        // Two, and neither has the running program's name: no guess.
        let two = one + &line("/app/Cargo.toml", "/app/target/debug/worker");
        assert_eq!(built(&two, manifest), None);
    }
}
