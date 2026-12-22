//! `astrolab doctor`: the checklist in `docs/configuration.md`, "What `astrolab:doctor` checks".
//!
//! Every check inspects something real. Output is built only from fixed text, config key names,
//! source names (validated identifiers), numbers and [`SafeName`]-sanitised file names relative to
//! a source's directory -- **never an absolute path** -- so the report is safe to show.
//!
//! Checks 1, 8 and 9 partly or wholly belong to the host adapter (binary distribution, the report
//! registry, the scheduler); those are reported as `skip` with the reason rather than faked.
use crate::{
    ENGINE_VERSION,
    cli::Loaded,
    protocol::{PROTOCOL_VERSION, read_frame, write_frame},
};
use astrolab_core::{
    config::{Config, IpStrategy, SourceConfig},
    error::SafeName,
    paths::SourceDir,
    spec::Ident,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs,
    io::Read,
    os::unix::{
        fs::{FileTypeExt, MetadataExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    time::Duration,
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
    fn add(&mut self, id: &'static str, status: Status, detail: impl Into<String>) {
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

/// Runs every check.
pub fn run(loaded: &Loaded, env: &dyn Fn(&str) -> Option<OsString>) -> Report {
    let config = &loaded.config;
    let mut report = Report::default();
    report.add(
        "0",
        Status::Pass,
        format!("configuration: {}", loaded.origin.describe()),
    );
    check_binary(config, &mut report);
    check_storage(config, &mut report);
    check_socket(config, &mut report);
    check_sources(config, &mut report);
    check_ownership_and_links(config, &mut report);
    check_containment(config, &mut report);
    check_databases(config, &mut report);
    check_limits(config, &mut report);
    check_hash_key(config, env, &mut report);
    check_money(config, &mut report);
    report.add(
        "8",
        Status::Skip,
        "report registry is discovered by the host adapter (astrolab:doctor)",
    );
    report.add(
        "9",
        Status::Skip,
        "scheduler entries are registered by the host adapter (astrolab:doctor)",
    );
    report
}

// ------------------------------------------------------------------------------------ 1. binary

fn check_binary(config: &Config, report: &mut Report) {
    if config.engine.version == ENGINE_VERSION {
        report.add(
            "1",
            Status::Pass,
            format!("engine version {ENGINE_VERSION} matches engine.version"),
        );
    } else {
        report.add(
            "1",
            Status::Fail,
            format!(
                "this binary is {ENGINE_VERSION} but engine.version pins {}",
                SafeName::from_bytes(config.engine.version.as_bytes()).as_str()
            ),
        );
    }
    match &config.engine.sha256 {
        None => report.add(
            "1",
            Status::Warn,
            "engine.sha256 is not set; integrity is unverified",
        ),
        Some(expected) => match own_sha256() {
            Some(actual) if actual.eq_ignore_ascii_case(expected.trim()) => {
                report.add("1", Status::Pass, "engine.sha256 matches this binary");
            }
            Some(_) => report.add(
                "1",
                Status::Fail,
                "engine.sha256 does not match this binary",
            ),
            None => report.add(
                "1",
                Status::Fail,
                "could not read this binary to verify engine.sha256",
            ),
        },
    }
    // The engine cannot verify a cosign/minisign signature of itself without a shell-out, which
    // is forbidden; the installer verifies it before the binary is made executable.
    let detail = if config.engine.signature.is_some() {
        "engine.signature is set; the signature is verified by the installer, not by the engine"
    } else {
        "engine.signature is not set; the signature cannot be checked"
    };
    report.add("1", Status::Warn, detail);
}

fn own_sha256() -> Option<String> {
    let mut file = fs::File::open(std::env::current_exe().ok()?).ok()?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buffer).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Some(
        hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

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

fn check_storage(config: &Config, report: &mut Report) {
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

// ------------------------------------------------------------------------------------ 3. socket

fn check_socket(config: &Config, report: &mut Report) {
    let path = Path::new(&config.engine.socket);
    let Ok(md) = fs::symlink_metadata(path) else {
        let (status, detail) = match config.engine.mode {
            astrolab_core::config::EngineMode::Daemon => {
                (Status::Fail, "engine.mode is daemon but no socket exists")
            }
            astrolab_core::config::EngineMode::Cli => {
                (Status::Skip, "engine.mode is cli; no daemon expected")
            }
            astrolab_core::config::EngineMode::Auto => (
                Status::Warn,
                "no daemon socket exists; engine.mode auto will use the CLI",
            ),
        };
        report.add("3", status, detail);
        return;
    };
    if !md.file_type().is_socket() {
        report.add(
            "3",
            Status::Fail,
            "engine.socket exists but is not a socket",
        );
        return;
    }
    let mode = md.mode() & 0o777;
    if mode == 0o600 {
        report.add("3", Status::Pass, "socket mode is 0600");
    } else {
        report.add(
            "3",
            Status::Fail,
            format!("socket mode is {mode:04o}, must be 0600"),
        );
    }
    if md.uid() == rustix::process::getuid().as_raw() {
        report.add("3", Status::Pass, "socket is owned by the running user");
    } else {
        report.add("3", Status::Fail, "socket is not owned by the running user");
    }
    match ping(path) {
        Some(true) => report.add(
            "3",
            Status::Pass,
            "daemon answered ping with protocol_version 1",
        ),
        Some(false) => report.add(
            "3",
            Status::Fail,
            "daemon answered but not with a compatible protocol_version",
        ),
        None => report.add(
            "3",
            Status::Fail,
            "socket exists but the daemon did not answer ping",
        ),
    }
}

fn ping(path: &Path) -> Option<bool> {
    let mut stream = UnixStream::connect(path).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .ok()?;
    let request =
        json!({"protocol_version": PROTOCOL_VERSION, "id": "doctor", "op": "ping", "payload": {}});
    write_frame(&mut stream, request.to_string().as_bytes()).ok()?;
    let crate::protocol::Frame::Body(body) = read_frame(&mut stream, 65_536).ok()? else {
        return None;
    };
    let reply: Value = serde_json::from_slice(&body).ok()?;
    Some(
        reply["ok"] == Value::Bool(true)
            && reply["result"]["protocol_version"].as_u64() == Some(PROTOCOL_VERSION),
    )
}

// ----------------------------------------------------------------------------------- 4. sources

fn storage_events(config: &Config) -> Result<SourceDir, astrolab_core::Error> {
    SourceDir::open_dir(Ident::new("events")?, Path::new(&config.storage.root), "*")
}

fn check_sources(config: &Config, report: &mut Report) {
    for (name, source) in &config.sources {
        let name = name.as_str();
        match source {
            SourceConfig::Logs { .. } => match SourceDir::open(config, name) {
                Ok(dir) => match dir.list() {
                    Ok(files) => report.add(
                        "4",
                        Status::Pass,
                        format!(
                            "source {name}: base_dir is readable ({} matching files)",
                            files.len()
                        ),
                    ),
                    Err(e) => report.add("4", Status::Fail, format!("source {name}: {e}")),
                },
                Err(e) => report.add("4", Status::Fail, format!("source {name}: {e}")),
            },
            SourceConfig::Events { .. } => match storage_events(config) {
                Ok(root) => match root
                    .child("events", "*")
                    .and_then(|d| d.child("raw", "dt=*"))
                {
                    Ok(_) => report.add(
                        "4",
                        Status::Pass,
                        format!("source {name}: raw event store is readable"),
                    ),
                    Err(_) => report.add(
                        "4",
                        Status::Warn,
                        format!("source {name}: no raw event directory yet (nothing ingested)"),
                    ),
                },
                Err(e) => report.add("4", Status::Fail, format!("source {name}: {e}")),
            },
            SourceConfig::Database { .. } => {}
        }
    }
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

fn check_ownership_and_links(config: &Config, report: &mut Report) {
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

fn check_containment(config: &Config, report: &mut Report) {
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
    if let Ok(dir) = storage_events(config) {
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

fn check_databases(config: &Config, report: &mut Report) {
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

fn check_limits(config: &Config, report: &mut Report) {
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

// ----------------------------------------------------------------------------- 7. hash key

fn check_hash_key(config: &Config, env: &dyn Fn(&str) -> Option<OsString>, report: &mut Report) {
    let name = &config.ingest.privacy.hash_key_env;
    let value = env(name);
    let needs_key = config.ingest.privacy.ip_strategy == IpStrategy::Hash;
    let key_label = SafeName::from_bytes(name.as_bytes());
    match value {
        Some(v) if v.len() < 32 => report.add(
            "7",
            Status::Fail,
            format!(
                "${} is set but shorter than 32 bytes; it will be refused",
                key_label.as_str()
            ),
        ),
        Some(_) => report.add(
            "7",
            Status::Pass,
            format!("${} is set (32 bytes or more)", key_label.as_str()),
        ),
        None if needs_key => report.add(
            "7",
            Status::Fail,
            format!("ip_strategy is hash but ${} is not set", key_label.as_str()),
        ),
        None => report.add("7", Status::Pass, "ip_strategy does not need a hash key"),
    }
}

// ------------------------------------------------------------------------------------- money

fn check_money(config: &Config, report: &mut Report) {
    for (name, source) in &config.sources {
        let name = name.as_str();
        let money = match source {
            SourceConfig::Events { money, .. }
            | SourceConfig::Logs { money, .. }
            | SourceConfig::Database { money, .. } => money,
        };
        for (field, declared) in money {
            let field = field.as_str();
            report.add(
                "0",
                Status::Pass,
                format!(
                    "money field {name}.{field}: currency {}, scale {} (integer minor units)",
                    SafeName::from_bytes(declared.currency.as_bytes()).as_str(),
                    declared.scale
                ),
            );
        }
    }
}
