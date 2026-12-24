//! `astrolab:doctor`: the core's checks of the configuration, plus what only the application knows
//! (its public directory, log sources, hash key, reports). Nothing is written, and no line holds an
//! absolute path or a secret.
use std::{fs, path::Path};

use astrolab::{
    config::{Config, IpStrategy, SourceConfig},
    doctor::{self, Status},
    error::SafeName,
    paths::SourceDir,
    redact::Redactor,
};
use laravel::{console::Console, console::clap, container::Inject};

use super::resolves_under;
use crate::{Astrolab, Reports};

pub(crate) enum Check {
    Pass(String),
    Warn(String),
    Fail(String),
    Skip(String),
}

/// Check Astrolab's storage, sources, hash key and reports
#[derive(clap::Parser)]
#[command(name = "astrolab:doctor")]
pub(crate) struct Doctor;

#[laravel::console::command]
impl Doctor {
    async fn handle(
        self,
        console: &mut Console,
        astrolab: Inject<Astrolab>,
        reports: Inject<Reports>,
    ) -> u8 {
        let public = laravel::config().app.public_path("");
        let checks = checks(astrolab.config(), &public, &reports.names());
        match print(console, checks) {
            0 => {
                console.info("doctor: no failures.");
                0
            }
            failures => {
                console.error(format!("doctor: {failures} failure(s)."));
                1
            }
        }
    }
}

/// Writes each check and counts the failures.
pub(crate) fn print(console: &mut Console, checks: Vec<Check>) -> usize {
    let mut failures = 0;
    for check in checks {
        match check {
            Check::Pass(line) => console.info(line),
            Check::Warn(line) => console.warn(line),
            Check::Skip(line) => console.line(line),
            Check::Fail(line) => {
                failures += 1;
                console.error(line);
            }
        }
    }
    failures
}

/// Every check, for this command and for the dashboard's health page. Blocking.
pub(crate) fn checks(config: &Config, public: &Path, reports: &[&str]) -> Vec<Check> {
    let mut checks = Vec::new();
    storage(config, public, &mut checks);
    sources(config, &mut checks);
    core(
        config,
        &mut checks,
        &[doctor::check_databases, doctor::check_limits],
    );
    hash_key(config, &mut checks);
    money(config, &mut checks);
    checks.push(match reports.is_empty() {
        true => Check::Warn("reports: none registered".to_owned()),
        false => Check::Pass(format!("reports: {}", reports.join(", "))),
    });
    checks
}

type CoreCheck = fn(&Config, &mut doctor::Report);

/// Runs checks the engine's doctor runs too, in its words.
fn core(config: &Config, checks: &mut Vec<Check>, run: &[CoreCheck]) {
    let mut report = doctor::Report::default();
    for check in run {
        check(config, &mut report);
    }
    checks.extend(report.checks.into_iter().map(|check| match check.status {
        Status::Pass => Check::Pass(check.detail),
        Status::Warn => Check::Warn(check.detail),
        Status::Fail => Check::Fail(check.detail),
        Status::Skip => Check::Skip(check.detail),
    }));
}

fn storage(config: &Config, public: &Path, checks: &mut Vec<Check>) {
    let root = Path::new(&config.storage.root);
    if !fs::metadata(root).is_ok_and(|metadata| metadata.is_dir()) {
        checks.push(Check::Fail(
            "storage root: does not exist; run astrolab:install".to_owned(),
        ));
        return;
    }
    core(
        config,
        checks,
        &[
            doctor::check_storage,
            doctor::check_ownership_and_links,
            doctor::check_containment,
        ],
    );
    // The application may serve a directory that the core cannot know by its name.
    checks.push(match resolves_under(public, root) {
        true => Check::Fail(
            "storage placement: storage.root resolves under the web-served public directory"
                .to_owned(),
        ),
        false => Check::Pass("storage placement: outside the public directory".to_owned()),
    });
}

/// The core opens and lists each log directory, as a query would.
fn sources(config: &Config, checks: &mut Vec<Check>) {
    for (name, source) in &config.sources {
        if !matches!(source, SourceConfig::Logs { .. }) {
            continue;
        }
        let name = name.as_str();
        let listed = SourceDir::open(config, name).and_then(|directory| directory.list());
        checks.push(match listed {
            Ok(_) => Check::Pass(format!("source {name}: base_dir readable")),
            Err(_) => Check::Fail(format!(
                "source {name}: base_dir does not exist or is not readable"
            )),
        });
    }
}

/// Whether the key is usable is the core's decision.
fn hash_key(config: &Config, checks: &mut Vec<Check>) {
    let privacy = &config.ingest.privacy;
    if privacy.ip_strategy != IpStrategy::Hash {
        checks.push(Check::Pass(
            "hash key: not needed (ip_strategy is not \"hash\")".to_owned(),
        ));
        return;
    }
    let variable = SafeName::from_bytes(privacy.hash_key_env.as_bytes());
    let variable = variable.as_str();
    if std::env::var_os(&privacy.hash_key_env).is_none_or(|value| value.is_empty()) {
        checks.push(Check::Fail(format!(
            "hash key: ip_strategy = \"hash\" but {variable} is not set; a bare hash of an IPv4 is trivially reversible"
        )));
        return;
    }
    let events = config
        .sources
        .iter()
        .find(|(_, source)| matches!(source, SourceConfig::Events { .. }));
    let refused = events.and_then(|(name, _)| Redactor::from_config(config, name.as_str()).err());
    checks.push(match refused {
        None => Check::Pass(format!("hash key: {variable} is set")),
        Some(error) => Check::Fail(format!(
            "hash key: {variable} is refused ({})",
            error.code()
        )),
    });
}

fn money(config: &Config, checks: &mut Vec<Check>) {
    for (name, source) in &config.sources {
        let (SourceConfig::Events { money, .. }
        | SourceConfig::Logs { money, .. }
        | SourceConfig::Database { money, .. }) = source;
        for (field, declared) in money {
            checks.push(Check::Pass(format!(
                "money {}.{}: {}, scale {} (integer minor units)",
                name.as_str(),
                field.as_str(),
                SafeName::from_bytes(declared.currency.as_bytes()).as_str(),
                declared.scale
            )));
        }
    }
}
