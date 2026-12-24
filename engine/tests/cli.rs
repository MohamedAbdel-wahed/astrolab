//! CLI-mode behaviour against the real binary.
use astrolab_engine::testkit::*;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt};

fn sandbox() -> Sandbox {
    let sb = Sandbox::new(env!("CARGO_BIN_EXE_astrolab"));
    sb.default_config();
    sb
}

/// The number in the answers is the one of the release files, which take it from `Cargo.toml`.
#[test]
fn the_engine_reports_the_version_of_its_package() {
    assert_eq!(astrolab_engine::ENGINE_VERSION, env!("CARGO_PKG_VERSION"));
}

#[test]
fn version_is_cheap_and_needs_no_configuration() {
    let sb = Sandbox::new(env!("CARGO_BIN_EXE_astrolab"));
    // No config file exists at all.
    let out = sb.cli_with(&["version", "--format", "json"], b"", &[], None);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let v = out.stdout_json();
    assert_eq!(v["version"], "0.3.0");
    assert_eq!(v["protocol_versions"], json!([1]));
    assert!(out.stderr.is_empty());
    let text = sb.cli_with(&["version", "--format", "text"], b"", &[], None);
    assert_eq!(text.stdout, "astrolab 0.3.0\n");
}

#[test]
fn ingest_then_query_returns_exact_rows_and_integer_money() {
    let sb = sandbox();
    let out = sb.ingest(&sample_events());
    assert_eq!(out.code, 0, "{}", out.stderr);
    let report = out.stdout_json();
    assert_eq!(report["accepted"], 6);
    assert_eq!(report["rejected"], json!([]));

    let out = sb.cli(
        &["query", "--format", "json"],
        count_by_city().to_string().as_bytes(),
    );
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stderr.is_empty());
    let v = out.stdout_json();
    let rows = v["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["city"], "Alex");
    assert_eq!(rows[0]["n"], 2);
    // 300 + 700 minor units, carried as a JSON string (semantics section 11).
    assert_eq!(rows[0]["revenue"], "1000");
    assert_eq!(rows[1]["city"], "Cairo");
    assert_eq!(rows[1]["revenue"], "8075");
    assert_eq!(v["meta"]["rows_scanned"], 6);
    let money = v["meta"]["columns"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "revenue")
        .unwrap();
    assert_eq!(money["type"], "money");
    assert_eq!(money["scale"], 2);
}

#[test]
fn a_relative_window_uses_the_injected_clock() {
    let sb = sandbox();
    sb.ingest(&sample_events());
    let mut spec = count_by_city();
    spec["time"] = json!({"last": {"days": 1}});
    let out = sb.cli(
        &["query", "--now", "2026-12-01T20:00:00Z"],
        spec.to_string().as_bytes(),
    );
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(out.stdout_json()["rows"].as_array().unwrap().len(), 2);
}

#[test]
fn errors_go_to_stderr_as_the_envelope_and_stdout_stays_empty() {
    let sb = sandbox();
    let out = sb.cli(&["query"], b"{not json");
    assert_eq!(out.code, 1);
    assert!(out.stdout.is_empty(), "no result alongside an error");
    let v = out.stderr_json();
    assert_eq!(v["ok"], false);
    assert_eq!(v["error"]["code"], "spec_invalid");
    assert!(v["error"]["message"].is_string());
    assert!(v["error"]["details"].is_object());
    assert!(v.get("result").is_none());
}

#[test]
fn usage_errors_exit_2_and_a_spec_on_argv_is_refused() {
    let sb = sandbox();
    let spec = count_by_city().to_string();
    let out = sb.cli(&["query", &spec], b"");
    assert_eq!(out.code, 2);
    assert_eq!(out.error_code(), "usage_error");
    assert_eq!(
        out.stderr_json()["error"]["details"]["reason"],
        "unexpected_argument"
    );
    for args in [
        &["bogus"][..],
        &[][..],
        &["query", "--nope"][..],
        &["query", "--format"][..],
    ] {
        let out = sb.cli(args, b"");
        assert_eq!(out.code, 2, "{args:?}");
        assert!(out.stdout.is_empty());
    }
    assert_eq!(sb.cli(&["query", "--format", "xml"], b"").code, 2);
    // `ping` is daemon-only: there is no CLI ping.
    assert_eq!(sb.cli(&["ping"], b"").code, 2);
}

#[test]
fn maintenance_subcommands_are_stubs_that_say_so_and_fail() {
    let sb = sandbox();
    let sub = "aggregate";
    let out = sb.cli(&[sub], b"");
    assert_eq!(out.code, 1, "{sub}");
    assert!(
        out.stdout.is_empty(),
        "a stub must not print a success result"
    );
    let e = out.stderr_json();
    assert_eq!(e["error"]["code"], "not_implemented");
    assert!(e["error"]["message"].as_str().unwrap().contains("phase 2e"));
}

#[test]
fn export_writes_csv_atomically_mode_0640_and_refuses_overwrite() {
    let sb = sandbox();
    sb.ingest(&sample_events());
    let mut spec = count_by_city();
    spec["output"] = json!({"format": "csv", "filename": "revenue.csv"});
    let body = spec.to_string();
    let out = sb.cli(&["export", "--format", "json"], body.as_bytes());
    assert_eq!(out.code, 0, "{}", out.stderr);
    let v = out.stdout_json();
    assert_eq!(v["export"]["filename"], "revenue.csv");
    assert_eq!(v["export"]["rows_written"], 2);
    assert!(v["rows"].is_array() && v["meta"].is_object());
    let file = sb.path("storage/exports/revenue.csv");
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "city,n,revenue\nAlex,2,1000\nCairo,4,8075\n"
    );
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o640
    );
    // No temp file is left behind.
    let leftovers: Vec<_> = fs::read_dir(sb.path("storage/exports"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(leftovers, ["revenue.csv"]);

    // overwrite defaults to false: a second export is refused and the file is untouched.
    let again = sb.cli(&["export"], body.as_bytes());
    assert_eq!(again.code, 1);
    assert_eq!(again.error_code(), "export_target_exists");

    // `query` on a spec with a file output is an export too (the PHP adapter relies on this).
    spec["output"]["overwrite"] = json!(true);
    spec["output"]["filename"] = json!("again.csv");
    let via_query = sb.cli(&["query", "--format", "json"], spec.to_string().as_bytes());
    assert_eq!(via_query.code, 0, "{}", via_query.stderr);
    assert!(sb.path("storage/exports/again.csv").is_file());
}

#[test]
fn export_ndjson_and_overwrite_replaces_a_symlink_instead_of_following_it() {
    let sb = sandbox();
    sb.ingest(&sample_events());
    let victim = sb.path("victim.txt");
    fs::write(&victim, "precious").unwrap();
    std::os::unix::fs::symlink(&victim, sb.path("storage/exports/out.ndjson")).unwrap();
    let mut spec = count_by_city();
    spec["output"] = json!({"format": "ndjson", "filename": "out.ndjson", "overwrite": true});
    let out = sb.cli(&["export"], spec.to_string().as_bytes());
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(fs::read_to_string(&victim).unwrap(), "precious");
    let written = fs::read_to_string(sb.path("storage/exports/out.ndjson")).unwrap();
    assert_eq!(written.lines().count(), 2);
    let first: Value = serde_json::from_str(written.lines().next().unwrap()).unwrap();
    assert_eq!(first["revenue"], "1000");

    // overwrite:false with a symlink planted at the target is refused, not followed.
    std::os::unix::fs::symlink(&victim, sb.path("storage/exports/planted.csv")).unwrap();
    spec["output"] = json!({"format": "csv", "filename": "planted.csv"});
    let out = sb.cli(&["export"], spec.to_string().as_bytes());
    assert_eq!(out.error_code(), "export_target_exists");
    assert_eq!(fs::read_to_string(&victim).unwrap(), "precious");
}

#[test]
fn csv_cells_that_look_like_formulas_are_neutralised() {
    let sb = sandbox();
    sb.ingest(&[event(
        "2026-12-01T09:00:00Z",
        "hit",
        "u1",
        "=HYPERLINK(\"x\")",
        100,
    )]);
    let mut spec = count_by_city();
    spec["output"] = json!({"format": "csv", "filename": "f.csv"});
    assert_eq!(sb.cli(&["export"], spec.to_string().as_bytes()).code, 0);
    let text = fs::read_to_string(sb.path("storage/exports/f.csv")).unwrap();
    assert!(text.contains("\"'=HYPERLINK(\"\"x\"\")\""), "{text}");
}

#[test]
fn export_needs_a_file_output_and_unsupported_formats_are_refused_not_faked() {
    let sb = sandbox();
    let out = sb.cli(&["export"], count_by_city().to_string().as_bytes());
    assert_eq!(out.error_code(), "invalid_request");
    let mut spec = count_by_city();
    spec["output"] = json!({"format": "parquet", "filename": "x.parquet"});
    let out = sb.cli(&["export"], spec.to_string().as_bytes());
    assert_eq!(out.error_code(), "not_implemented");
    spec["output"] = json!({"format": "csv", "filename": "x.csv.gz", "compression": "gzip"});
    assert_eq!(
        sb.cli(&["export"], spec.to_string().as_bytes())
            .error_code(),
        "not_implemented"
    );
    assert!(!sb.path("storage/exports/x.parquet").exists());
}

#[test]
fn config_search_order_and_explicit_paths_never_fall_through() {
    let sb = Sandbox::new(env!("CARGO_BIN_EXE_astrolab"));
    // 1. nothing found: defaults (the version op does not read a config; doctor does).
    let out = sb.cli_with(&["doctor"], b"", &[], None);
    assert!(out.stdout.contains("built-in defaults"), "{}", out.stdout);
    // 2. ./astrolab.toml
    sb.default_config();
    let out = sb.cli_with(&["doctor"], b"", &[], None);
    assert!(out.stdout.contains("./astrolab.toml"), "{}", out.stdout);
    // 3. $ASTROLAB_CONFIG beats ./astrolab.toml
    fs::write(sb.path("other.toml"), sb.config_text("", "")).unwrap();
    let other = sb.path("other.toml");
    let env = [("ASTROLAB_CONFIG", other.to_str().unwrap())];
    let out = sb.cli_with(&["doctor"], b"", &env, None);
    assert!(
        out.stdout.contains("$ASTROLAB_CONFIG (other.toml)"),
        "{}",
        out.stdout
    );
    // 4. --config beats the environment.
    let flag = sb.path("astrolab.toml");
    let out = sb.cli_with(&["doctor"], b"", &env, Some(&flag));
    assert!(
        out.stdout.contains("--config (astrolab.toml)"),
        "{}",
        out.stdout
    );
    // An explicit path that is missing is an error, not a fallback.
    let missing = sb.path("nope.toml");
    let out = sb.cli_with(&["doctor"], b"", &[], Some(&missing));
    assert_eq!(out.error_code(), "startup_failed");
    let env = [("ASTROLAB_CONFIG", missing.to_str().unwrap())];
    assert_eq!(
        sb.cli_with(&["doctor"], b"", &env, None).error_code(),
        "startup_failed"
    );
    // 5. storage/astrolab/astrolab.toml
    let fresh = Sandbox::new(env!("CARGO_BIN_EXE_astrolab"));
    fs::create_dir_all(fresh.path("storage/astrolab")).unwrap();
    fs::write(
        fresh.path("storage/astrolab/astrolab.toml"),
        fresh.config_text("", ""),
    )
    .unwrap();
    let out = fresh.cli_with(&["doctor"], b"", &[], None);
    assert!(
        out.stdout.contains("storage/astrolab/astrolab.toml"),
        "{}",
        out.stdout
    );
}

#[test]
fn doctor_reports_the_checklist_without_an_absolute_path() {
    let sb = sandbox();
    sb.ingest(&sample_events());
    let out = sb.cli(&["doctor"], b"");
    for id in ["1 ", "2 ", "3 ", "4 ", "4b", "4c", "6 ", "7 ", "8 ", "9 "] {
        assert!(
            out.stdout.contains(&format!("] {id}")),
            "check {id} missing:\n{}",
            out.stdout
        );
    }
    assert!(
        out.stdout.contains("path containment is openat2")
            || out.stdout.contains("path containment is openat(")
    );
    assert!(
        out.stdout
            .contains("money field events.amount: currency EGP, scale 2")
    );
    let dir = sb.dir.display().to_string();
    assert!(
        !out.all_text().contains(&dir),
        "doctor printed an absolute path:\n{}",
        out.stdout
    );
    let json = sb.cli(&["doctor", "--format", "json"], b"");
    assert!(json.stdout_json()["checks"].is_array());
}

#[test]
fn doctor_warns_on_hard_links_and_unsafe_directory_modes_but_does_not_fail() {
    let sb = sandbox();
    sb.ingest(&sample_events());
    fs::write(sb.path("logs/access.log"), "x\n").unwrap();
    fs::hard_link(sb.path("logs/access.log"), sb.path("logs/access.log.1")).unwrap();
    fs::set_permissions(sb.path("logs"), fs::Permissions::from_mode(0o777)).unwrap();
    let out = sb.cli(&["doctor"], b"");
    let warns: Vec<&str> = out
        .stdout
        .lines()
        .filter(|l| l.starts_with("[WARN] 4b"))
        .collect();
    assert!(
        warns
            .iter()
            .any(|l| l.contains("nginx/access.log") && l.contains("link count is 2")),
        "{warns:?}"
    );
    assert!(
        warns.iter().any(|l| l.contains("group- or other-writable")),
        "{warns:?}"
    );
    assert!(!out.stdout.lines().any(|l| l.starts_with("[FAIL] 4b")));
}

#[test]
fn doctor_fails_on_a_wrong_storage_mode_and_a_short_hash_key() {
    let sb = sandbox();
    fs::set_permissions(sb.path("storage"), fs::Permissions::from_mode(0o755)).unwrap();
    let cfg = sb.path("astrolab.toml");
    let out = sb.cli_with(
        &["doctor"],
        b"",
        &[("ASTROLAB_HASH_KEY", "short")],
        Some(&cfg),
    );
    assert_eq!(out.code, 1);
    assert!(out.stdout.contains("[FAIL] 2"), "{}", out.stdout);
    assert!(out.stdout.contains("[FAIL] 7"), "{}", out.stdout);
}
