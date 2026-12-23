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
pub use astrolab_core::doctor::{Check, Report, Status};
use astrolab_core::{
    config::{Config, IpStrategy, SourceConfig},
    doctor::{
        check_containment, check_databases, check_limits, check_ownership_and_links, check_storage,
        event_store,
    },
    error::SafeName,
    paths::SourceDir,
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
    path::Path,
    time::Duration,
};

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
            SourceConfig::Events { .. } => match event_store(config) {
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
