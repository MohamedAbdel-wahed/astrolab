//! The bytes `doctor` and `export` answer with, captured before their rules moved into the core.
//! `UPDATE_GOLDEN=1` rewrites the files; a plain run only compares.
use astrolab_engine::testkit::*;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

fn golden(name: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, actual).unwrap();
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), actual, "{name}");
}

fn sandbox(tail: &str) -> Sandbox {
    let sb = Sandbox::new(env!("CARGO_BIN_EXE_astrolab"));
    sb.write_config("", tail);
    sb
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// Host RAM and the kernel's containment mechanism are the only parts a host decides.
fn neutral(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("this host's ") {
        let start = at + "this host's ".len();
        out.push_str(&rest[..start]);
        out.push('N');
        rest = rest[start..].trim_start_matches(|c: char| c.is_ascii_digit());
    }
    out.push_str(rest);
    for mechanism in ["openat2 (RESOLVE_BENEATH)", "openat2"] {
        out = out.replace(&format!("containment is {mechanism}"), "containment is M");
    }
    out
}

fn doctor(sb: &Sandbox, name: &str, env: &[(&str, &str)]) {
    for (format, extension) in [("text", "txt"), ("json", "json")] {
        let config = sb.path("astrolab.toml");
        let out = sb.cli_with(&["doctor", "--format", format], b"", env, Some(&config));
        let text = format!("exit {}\n{}{}", out.code, out.stdout, out.stderr);
        golden(&format!("doctor-{name}.{extension}"), &neutral(&text));
    }
}

#[test]
fn doctor_healthy_before_and_after_ingest() {
    let sb = sandbox("");
    doctor(&sb, "empty", &[]);
    sb.ingest(&sample_events());
    doctor(&sb, "ingested", &[]);
}

#[test]
fn doctor_permissions_links_and_the_hash_key() {
    let sb = sandbox("");
    sb.ingest(&sample_events());
    fs::write(sb.path("logs/access.log"), "x\n").unwrap();
    fs::hard_link(sb.path("logs/access.log"), sb.path("logs/access.log.1")).unwrap();
    fs::hard_link(sb.path("logs/access.log"), sb.path("storage/linked")).unwrap();
    set_mode(&sb.path("logs"), 0o777);
    set_mode(&sb.path("storage"), 0o755);
    fs::remove_dir(sb.path("storage/exports")).unwrap();
    doctor(&sb, "unsafe", &[("ASTROLAB_HASH_KEY", "short")]);
}

#[test]
fn doctor_summarises_many_warnings() {
    let sb = sandbox("");
    fs::write(sb.path("logs/access.log"), "x\n").unwrap();
    for n in 0..25 {
        fs::hard_link(
            sb.path("logs/access.log"),
            sb.path(&format!("logs/access.log.{n:02}")),
        )
        .unwrap();
    }
    fs::write(sb.path("storage/exports-mode"), "").unwrap();
    set_mode(&sb.path("storage/exports"), 0o700);
    doctor(&sb, "many", &[]);
}

#[test]
fn doctor_bad_limits_a_database_and_missing_directories() {
    let tail = r#"
[limits]
max_result_rows = 20
max_rows_scanned = 10
max_group_cardinality = 20
max_distinct_states = 10
max_record_bytes = 9000000
max_concurrent_queries = 0
timeout_ms = 0
max_spec_bytes = 300000

[sources.warehouse]
kind = "database"
dsn_env = "DSN"
tables = { orders = ["id"] }

[sources.gone]
kind = "logs"
parser = "laravel"
base_dir = "/nonexistent-astrolab"
glob = "*.log"

[ingest.privacy]
ip_strategy = "hash"
"#;
    let sb = sandbox(tail);
    doctor(&sb, "limits", &[]);
    fs::remove_dir_all(sb.path("storage")).unwrap();
    doctor(&sb, "no-storage", &[]);
    fs::write(sb.path("storage"), "").unwrap();
    doctor(&sb, "storage-is-a-file", &[]);
}

#[test]
fn doctor_huge_memory_budget_and_a_web_root() {
    let sb = sandbox("\n[limits]\nmax_concurrent_queries = 1000\nmax_memory_mb = 100000000\n");
    let text = fs::read_to_string(sb.path("astrolab.toml")).unwrap();
    let served = format!("{}/public/astrolab", sb.dir.display());
    fs::create_dir_all(&served).unwrap();
    set_mode(Path::new(&served), 0o750);
    let text = text.replacen(
        &format!("root = \"{}/storage\"", sb.dir.display()),
        &format!("root = \"{served}\""),
        1,
    );
    fs::write(sb.path("astrolab.toml"), text).unwrap();
    doctor(&sb, "web-root", &[]);
}

fn exported() -> Sandbox {
    let sb = sandbox("");
    sb.ingest(&[
        event("2026-12-01T09:00:00Z", "hit", "u1", "Cairo", 1000),
        event("2026-12-01T09:30:00Z", "hit", "u2", "Cairo", 2501),
        event("2026-12-01T10:00:00Z", "hit", "u3", "=1+1, \"x\"", -5),
        event("2026-12-01T11:00:00Z", "hit", "u4", " padded ", 7),
        json!({"event": "hit", "ts": "2026-12-01T12:00:00Z", "user_id": "u5", "properties": {}}),
    ]);
    sb
}

fn spec(output: Value) -> Value {
    json!({
        "spec_version": "1.0",
        "source": {"kind": "events"},
        "time": {"from": "2026-12-01T00:00:00Z", "to": "2026-12-02T00:00:00Z", "bucket": "hour"},
        "query": {"kind": "aggregate", "group_by": [{"field": "city"}],
                  "select": [{"fn": "count", "as": "n"},
                             {"fn": "sum", "field": "amount", "as": "revenue"},
                             {"fn": "avg", "field": "amount", "as": "mean"}],
                  "order_by": [{"key": "city"}]},
        "output": output
    })
}

/// One `export` call: the exit code, then the answer with its only timing zeroed.
fn answer(sb: &Sandbox, output: Value) -> String {
    let out = sb.cli(&["export"], spec(output).to_string().as_bytes());
    let mut text = format!("{}{}", out.stdout, out.stderr);
    if let Some(at) = text.find("\"duration_ms\":") {
        let start = at + "\"duration_ms\":".len();
        let digits = text[start..]
            .chars()
            .take_while(char::is_ascii_digit)
            .count();
        text.replace_range(start..start + digits, "0");
    }
    format!("exit {}\n{text}", out.code)
}

#[test]
fn export_files_answers_and_refusals() {
    let sb = exported();
    fs::remove_dir(sb.path("storage/exports")).unwrap();
    for format in ["csv", "ndjson"] {
        let name = format!("out.{format}");
        let text = answer(&sb, json!({"format": format, "filename": name}));
        golden(&format!("export-{format}.answer"), &text);
        let file = sb.path(&format!("storage/exports/{name}"));
        golden(
            &format!("export-{format}.file"),
            &fs::read_to_string(&file).unwrap(),
        );
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }
    let created = fs::metadata(sb.path("storage/exports")).unwrap();
    assert_eq!(created.permissions().mode() & 0o777, 0o750);
    let mut refusals = String::new();
    for output in [
        json!({"format": "csv", "filename": "out.csv"}),
        json!({"format": "parquet", "filename": "x.parquet"}),
        json!({"format": "parquet", "filename": "x.parquet", "compression": "zstd"}),
        json!({"format": "csv", "filename": "x.csv.gz", "compression": "gzip"}),
        json!({"format": "ndjson", "filename": "x.zst", "compression": "zstd"}),
    ] {
        refusals.push_str(&answer(&sb, output));
    }
    fs::remove_dir_all(sb.path("storage/exports")).unwrap();
    fs::write(sb.path("storage/exports"), "").unwrap();
    refusals.push_str(&answer(&sb, json!({"format": "csv", "filename": "x.csv"})));
    golden("export-refusals.answer", &refusals);
}
