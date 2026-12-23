//! The `astrolab doctor` checks that need nothing but a [`Config`]: storage modes and placement,
//! ownership and hard links, containment, database sources and limits. The engine and the
//! in-process adapter both run them.
//!
//! Output is built only from fixed text, config key names, source names, numbers and
//! [`SafeName`]-sanitised file names -- **never an absolute path**.
#![cfg(unix)]
use crate::{
    config::{Config, SourceConfig},
    error::SafeName,
    paths::SourceDir,
    spec::Ident,
};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

/// The outcome of one check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Fine.
    Pass,
    /// Worth attention, not a failure (decision A19 makes hard links and unsafe ownership this).
    Warn,
    /// The deployment is broken or unsafe.
    Fail,
    /// Not applicable here, with the reason.
    Skip,
}
impl Status {
    fn label(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Warn => "WARN",
            Self::Fail => "FAIL",
            Self::Skip => "SKIP",
        }
    }
}

/// One line of the report.
#[derive(Debug, Clone)]
pub struct Check {
    /// The checklist number from `docs/configuration.md` (`4b`, `4c` included).
    pub id: &'static str,
    /// Result.
    pub status: Status,
    /// What was checked and found; safe to display.
    pub detail: String,
}

/// The full report.
#[derive(Debug, Clone, Default)]
pub struct Report {
    /// Checks in checklist order.
    pub checks: Vec<Check>,
}
impl Report {
    /// Appends one line.
    pub fn add(&mut self, id: &'static str, status: Status, detail: impl Into<String>) {
        self.checks.push(Check {
            id,
            status,
            detail: detail.into(),
        });
    }
    /// Whether any check failed.
    pub fn failed(&self) -> bool {
        self.checks.iter().any(|c| c.status == Status::Fail)
    }
    /// Human-readable text, one line per check.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for check in &self.checks {
            out.push_str(&format!(
                "[{}] {:<3} {}\n",
                check.status.label(),
                check.id,
                check.detail
            ));
        }
        let fails = self
            .checks
            .iter()
            .filter(|c| c.status == Status::Fail)
            .count();
        let warns = self
            .checks
            .iter()
            .filter(|c| c.status == Status::Warn)
            .count();
        out.push_str(&format!("{fails} failed, {warns} warnings\n"));
        out
    }
    /// The same report as JSON.
    pub fn to_json(&self) -> Value {
        json!({
            "ok": !self.failed(),
            "checks": self.checks.iter().map(|c| json!({
                "id": c.id,
                "status": c.status.label().to_lowercase(),
                "detail": c.detail,
            })).collect::<Vec<_>>(),
        })
    }
}

/// Path components that mark a web-served root. A heuristic: the engine cannot know the host's
/// real document root, and the adapter performs the exact check against `public_path()`.
const WEB_ROOT_NAMES: &[&str] = &["public", "public_html", "htdocs", "wwwroot", "html"];
/// Warnings listed individually before the rest are summarised.
const MAX_LISTED: usize = 20;
/// Entries examined per directory scan.
const MAX_SCAN: usize = 100_000;

// ----------------------------------------------------------------------------------- 2. storage

fn parse_mode(text: &str) -> Option<u32> {
    u32::from_str_radix(text.trim_start_matches("0o"), 8).ok()
}

fn check_dir_mode(report: &mut Report, key: &'static str, dir: &Path, want: &str, required: bool) {
    let Ok(md) = fs::metadata(dir) else {
        let status = if required { Status::Fail } else { Status::Warn };
        report.add("2", status, format!("{key} does not exist"));
        return;
    };
    if !md.is_dir() {
        report.add("2", Status::Fail, format!("{key} is not a directory"));
        return;
    }
    let actual = md.mode() & 0o777;
    match parse_mode(want) {
        Some(expected) if expected == actual => {
            report.add(
                "2",
                Status::Pass,
                format!("{key} exists with mode {actual:04o}"),
            );
        }
        Some(expected) => report.add(
            "2",
            Status::Fail,
            format!("{key} has mode {actual:04o}, configured {expected:04o}"),
        ),
        None => report.add("2", Status::Fail, "storage.dir_mode is not an octal mode"),
    }
}

/// Check 2: the storage and export directories, their modes and a web-root name.
pub fn check_storage(config: &Config, report: &mut Report) {
    let root = Path::new(&config.storage.root);
    check_dir_mode(report, "storage.root", root, &config.storage.dir_mode, true);
    check_dir_mode(
        report,
        "storage.export_dir",
        Path::new(&config.storage.export_dir),
        &config.storage.dir_mode,
        false,
    );
    if let Ok(canonical) = fs::canonicalize(root) {
        let web = canonical.components().any(|c| {
            c.as_os_str()
                .to_str()
                .is_some_and(|name| WEB_ROOT_NAMES.contains(&name))
        });
        if web {
            report.add(
                "2",
                Status::Fail,
                "storage.root resolves under a directory named like a web root (public, public_html, htdocs, wwwroot, html)",
            );
        } else {
            report.add(
                "2",
                Status::Pass,
                "storage.root is not under a web-root-named directory",
            );
        }
    }
}

/// The event store, opened as a source directory.
pub fn event_store(config: &Config) -> Result<SourceDir, crate::Error> {
    SourceDir::open_dir(Ident::new("events")?, Path::new(&config.storage.root), "*")
}

// ------------------------------------------------------------------------------- 4b. ownership

struct Dir {
    label: String,
    path: PathBuf,
    recursive: bool,
}

fn watched_dirs(config: &Config) -> Vec<Dir> {
    let mut dirs: Vec<Dir> = config
        .sources
        .iter()
        .filter_map(|(name, source)| match source {
            SourceConfig::Logs { base_dir, .. } => Some(Dir {
                label: name.as_str().to_owned(),
                path: PathBuf::from(base_dir),
                recursive: false,
            }),
            _ => None,
        })
        .collect();
    dirs.push(Dir {
        label: "storage".to_owned(),
        path: PathBuf::from(&config.storage.root),
        recursive: true,
    });
    dirs
}

/// Check 4b: ownership, unsafe modes and hard links.
pub fn check_ownership_and_links(config: &Config, report: &mut Report) {
    let uid = rustix::process::getuid().as_raw();
    let mut warnings: Vec<String> = Vec::new();
    for dir in watched_dirs(config) {
        let Ok(md) = fs::metadata(&dir.path) else {
            continue;
        };
        if md.uid() != uid {
            warnings.push(format!(
                "{}: directory is not owned by the running user",
                dir.label
            ));
        }
        if md.mode() & 0o022 != 0 {
            warnings.push(format!(
                "{}: directory is group- or other-writable (mode {:04o})",
                dir.label,
                md.mode() & 0o777
            ));
        }
        let mut budget = MAX_SCAN;
        scan_links(
            &dir.path,
            &dir.label,
            dir.recursive,
            0,
            &mut budget,
            &mut warnings,
        );
        if budget == 0 {
            warnings.push(format!(
                "{}: scan stopped after {MAX_SCAN} entries",
                dir.label
            ));
        }
    }
    if warnings.is_empty() {
        report.add("4b", Status::Pass, "base directories are owned by the running user, not group/other-writable, with no hard-linked files");
        return;
    }
    let extra = warnings.len().saturating_sub(MAX_LISTED);
    for warning in warnings.into_iter().take(MAX_LISTED) {
        report.add("4b", Status::Warn, warning);
    }
    if extra > 0 {
        report.add("4b", Status::Warn, format!("and {extra} more warnings"));
    }
}

fn scan_links(
    dir: &Path,
    label: &str,
    recursive: bool,
    depth: usize,
    budget: &mut usize,
    warnings: &mut Vec<String>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        let name = format!(
            "{label}/{}",
            SafeName::from_bytes(entry.file_name().as_encoded_bytes()).as_str()
        );
        let Ok(md) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if md.is_file() && md.nlink() > 1 {
            warnings.push(format!(
                "{name}: link count is {} (hard-linked)",
                md.nlink()
            ));
        } else if md.is_dir() && recursive && depth < 6 {
            scan_links(&entry.path(), &name, true, depth + 1, budget, warnings);
        }
    }
}

// --------------------------------------------------------------------------- 4c. containment

/// Check 4c: the path containment mechanism in force.
pub fn check_containment(config: &Config, report: &mut Report) {
    let mut seen: Vec<String> = Vec::new();
    let mut note = |label: String, mechanism: String| {
        let line = format!("{label}: path containment is {mechanism}");
        if !seen.contains(&line) {
            seen.push(line);
        }
    };
    for (name, source) in &config.sources {
        if matches!(source, SourceConfig::Logs { .. })
            && let Ok(dir) = SourceDir::open(config, name.as_str())
        {
            note(
                format!("source {}", name.as_str()),
                dir.containment().to_string(),
            );
        }
    }
    if let Ok(dir) = event_store(config) {
        note("storage".to_owned(), dir.containment().to_string());
    }
    if seen.is_empty() {
        report.add(
            "4c",
            Status::Warn,
            "no source directory could be opened to report the containment mechanism",
        );
    }
    for line in seen {
        report.add("4c", Status::Pass, line);
    }
}

// -------------------------------------------------------------------------------- 5. databases

/// Check 5: database sources, which this build cannot query.
pub fn check_databases(config: &Config, report: &mut Report) {
    for (name, source) in &config.sources {
        let name = name.as_str();
        if matches!(source, SourceConfig::Database { .. }) {
            report.add(
                "5",
                Status::Skip,
                format!("source {name}: database sources need the sqlx feature, which this build does not include; queries against it return analysis_unsupported"),
            );
        }
    }
}

// ---------------------------------------------------------------------------------- 6. limits

fn mem_total_mb() -> Option<u64> {
    let text = fs::read_to_string("/proc/meminfo").ok()?;
    let line = text.lines().find(|l| l.starts_with("MemTotal:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb / 1024)
}

/// Check 6: limits that contradict each other, and the memory budget.
pub fn check_limits(config: &Config, report: &mut Report) {
    let l = &config.limits;
    let mut problems: Vec<&str> = Vec::new();
    if l.max_result_rows > l.max_rows_scanned {
        problems.push("max_result_rows exceeds max_rows_scanned");
    }
    if l.max_group_cardinality > l.max_distinct_states {
        problems.push("max_group_cardinality exceeds max_distinct_states");
    }
    if l.max_record_bytes > l.max_response_bytes {
        problems.push("max_record_bytes exceeds max_response_bytes");
    }
    if l.max_concurrent_queries == 0 {
        problems.push("max_concurrent_queries is 0, which would refuse every query");
    }
    if l.timeout_ms == 0 {
        problems.push("timeout_ms is 0, which would time out every query");
    }
    if l.max_spec_bytes > 262_144 {
        problems.push("max_spec_bytes exceeds the 256 KiB hard ceiling, which still applies");
    }
    for problem in &problems {
        report.add("6", Status::Fail, *problem);
    }
    if problems.is_empty() {
        report.add("6", Status::Pass, "limits are internally consistent");
    }
    let budget = l.max_concurrent_queries.saturating_mul(l.max_memory_mb);
    match mem_total_mb() {
        Some(total) if budget > total => report.add(
            "6",
            Status::Warn,
            format!(
                "max_concurrent_queries x max_memory_mb is {budget} MiB, more than this host's {total} MiB of RAM"
            ),
        ),
        Some(total) => report.add(
            "6",
            Status::Pass,
            format!("worst-case query memory {budget} MiB fits in this host's {total} MiB of RAM"),
        ),
        None => report.add("6", Status::Skip, "host RAM could not be read to size the memory budget"),
    }
}
