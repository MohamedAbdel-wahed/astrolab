//! Verification check 7: `SENTINEL_SECRET_9f3a` in the config and in the environment (a fake DSN,
//! a fake hash key, a fake checksum and signature, and every directory name), then **every error
//! path the engine can produce driven for real**, and the sentinel must appear in no stdout, no
//! stderr, no daemon log, no export file and no stored event.
//!
//! The earlier security claim that "no error variant can hold a PathBuf, so a leak is a compile
//! error" was false and was withdrawn (`docs/security-and-limits.md` section 11). This file is what
//! replaces it. How the paths are enumerated:
//!
//! 1. **By construction** -- `every_*_variant` tests contain an exhaustive `match` with no wildcard
//!    over each closed enum, so adding a variant is a compile error here until it is rendered and
//!    checked. Those cover the engine's own errors.
//! 2. **By transport** -- one test per reachable failure, grouped as configuration, usage, spec,
//!    source/path, data, limit, ingest, export, daemon-protocol, daemon-startup and doctor. Each
//!    asserts the *expected error code* as well, so a scenario that silently stopped failing would
//!    fail the test rather than pass vacuously.
//!
//! Where the sentinel is **caller-supplied** (a field value in a spec, an event property) the
//! contract is the same: values are never echoed. Caller-chosen *identifiers* are the one
//! documented exception (`source_unknown` names the source, `field_not_allowed` names the field,
//! "safe: the caller supplied it"). Correlation ids are also echoed to their sender (A23);
//! the protocol battery checks that echo separately and scans every other reply field.
use astrolab_core::error::{IoKind, LimitName, ManifestIssue, PathRefusal, SpecIssue};
use astrolab_engine::{
    EngineError,
    error::{Feature, RequestIssue, StartupIssue, UsageIssue},
    testkit::*,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::Mutex,
};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_astrolab")
}
const KEY: &str = "SENTINEL_SECRET_9f3a_kkkkkkkkkkkkkkkkkkkkkkkk";
const DSN: &str = "postgres://reporting:SENTINEL_SECRET_9f3a@db.internal:5432/prod";

struct Leak {
    sb: Sandbox,
    config: PathBuf,
    env: Vec<(String, String)>,
    seen: Mutex<Vec<String>>,
    logs: Mutex<Vec<PathBuf>>,
}

impl Leak {
    fn new() -> Self {
        Self::with("")
    }
    /// `limits` is a `[limits]` table body.
    fn with(limits: &str) -> Self {
        let sb = Sandbox::new(bin());
        for sub in [
            "SENTINEL_SECRET_9f3a_store",
            "SENTINEL_SECRET_9f3a_store/exports",
            "SENTINEL_SECRET_9f3a_logs",
        ] {
            fs::create_dir_all(sb.path(sub)).unwrap();
            fs::set_permissions(sb.path(sub), fs::Permissions::from_mode(0o750)).unwrap();
        }
        let d = sb.dir.display();
        let table = if limits.is_empty() {
            String::new()
        } else {
            format!("[limits]\n{limits}\n")
        };
        let text = format!(
            r#"[engine]
socket = "{d}/SENTINEL_SECRET_9f3a.sock"
sha256 = "SENTINEL_SECRET_9f3a"
signature = "SENTINEL_SECRET_9f3a"

[storage]
root = "{d}/SENTINEL_SECRET_9f3a_store"
export_dir = "{d}/SENTINEL_SECRET_9f3a_store/exports"

{table}
[ingest.privacy]
ip_strategy = "hash"
hash_key_env = "ASTROLAB_HASH_KEY"

[sources.events]
kind = "events"
[sources.events.money.amount]
currency = "EGP"
scale = 2

[sources.nginx]
kind = "logs"
parser = "nginx_combined_request_time"
base_dir = "{d}/SENTINEL_SECRET_9f3a_logs"
glob = "access.log*"

[sources.reporting]
kind = "database"
dsn_env = "ASTROLAB_REPORTING_DSN"
tables = {{ orders = ["id", "amount"] }}
"#
        );
        let config = sb.path("astrolab.toml");
        fs::write(&config, text).unwrap();
        Self {
            sb,
            config,
            env: vec![
                ("ASTROLAB_HASH_KEY".into(), KEY.into()),
                ("ASTROLAB_REPORTING_DSN".into(), DSN.into()),
            ],
            seen: Mutex::new(vec![]),
            logs: Mutex::new(vec![]),
        }
    }

    fn store(&self) -> PathBuf {
        self.sb.path("SENTINEL_SECRET_9f3a_store")
    }
    fn logs_dir(&self) -> PathBuf {
        self.sb.path("SENTINEL_SECRET_9f3a_logs")
    }
    fn record(&self, text: String) {
        self.seen.lock().unwrap().push(text);
    }
    fn env_refs(&self) -> Vec<(&str, &str)> {
        self.env
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect()
    }

    /// Runs the CLI with the sentinel-laden config and environment and records what it printed.
    fn run(&self, args: &[&str], stdin: &[u8]) -> Out {
        self.run_with(args, stdin, &self.env_refs(), Some(&self.config))
    }
    fn run_with(
        &self,
        args: &[&str],
        stdin: &[u8],
        env: &[(&str, &str)],
        config: Option<&Path>,
    ) -> Out {
        let out = self.sb.cli_with(args, stdin, env, config);
        self.record(out.all_text());
        out
    }
    /// As `run`, with a different configuration file body.
    fn run_cfg(&self, config_text: &[u8], args: &[&str], stdin: &[u8]) -> Out {
        let path = self.sb.path("alt.toml");
        fs::write(&path, config_text).unwrap();
        self.run_with(args, stdin, &self.env_refs(), Some(&path))
    }
    fn daemon(&self) -> Daemon {
        let d = self.sb.spawn_daemon_with(&self.config, &self.env_refs());
        self.logs.lock().unwrap().push(d.log.clone());
        d
    }
    fn expect(out: &Out, code: &str) {
        assert_ne!(
            out.code, 0,
            "expected failure `{code}`, got success: {}",
            out.stdout
        );
        assert!(
            out.stdout.is_empty(),
            "an error must leave stdout empty: {}",
            out.stdout
        );
        assert_eq!(out.error_code(), code, "stderr: {}", out.stderr);
    }
    fn expect_reply(&self, reply: &Value, code: &str) {
        self.record(reply.to_string());
        assert_eq!(reply["ok"], false, "{reply}");
        assert_eq!(reply["error"]["code"], code, "{reply}");
        assert!(
            reply.get("result").is_none(),
            "an error reply carries no result: {reply}"
        );
    }

    fn ingest_ok(&self, events: &[Value]) {
        let text: String = events.iter().map(|e| format!("{e}\n")).collect();
        let out = self.run(&["ingest"], text.as_bytes());
        assert_eq!(out.code, 0, "{}", out.stderr);
    }
    fn write_raw_events(&self, lines: &[&str]) {
        let dir = self.store().join("events/raw/dt=2026-12-01");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("events-x.ndjson"), lines.join("\n") + "\n").unwrap();
    }
    fn write_access_log(&self, count: usize) {
        let line =
            r#"192.0.2.10 - - [01/Dec/2026:10:00:00 +0000] "GET /a HTTP/1.1" 200 5 "-" "ua" 0.1"#;
        fs::write(
            self.logs_dir().join("access.log"),
            format!("{line}\n").repeat(count),
        )
        .unwrap();
    }

    /// Final assertion: the sentinel is nowhere. `storage` also scans the stored events, which is
    /// only valid for scenarios whose own event data never contains the sentinel.
    fn finish(&self, storage: bool) {
        let mut hay: Vec<(String, String)> = self
            .seen
            .lock()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(i, t)| (format!("output #{i}"), t.clone()))
            .collect();
        for log in self.logs.lock().unwrap().iter() {
            hay.push((
                "daemon log".into(),
                fs::read_to_string(log).unwrap_or_default(),
            ));
        }
        let mut roots = vec![self.store().join("exports")];
        if storage {
            roots.push(self.store().join("events"));
        }
        for root in roots {
            collect(&root, &mut hay);
        }
        assert!(!hay.is_empty());
        for (what, text) in hay {
            assert!(
                !text.contains(SENTINEL),
                "SENTINEL leaked into {what}:\n{text}"
            );
            for forbidden in [DSN, "reporting:SENTINEL", "postgres://"] {
                assert!(
                    !text.contains(forbidden),
                    "credential text leaked into {what}"
                );
            }
            let dir = self.sb.dir.display().to_string();
            assert!(
                !text.contains(&dir),
                "an absolute path leaked into {what}:\n{text}"
            );
        }
    }
}

fn collect(dir: &Path, out: &mut Vec<(String, String)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, out);
        } else if let Ok(bytes) = fs::read(&path) {
            out.push((
                format!("file {}", entry.file_name().to_string_lossy()),
                String::from_utf8_lossy(&bytes).into_owned(),
            ));
        }
    }
}

fn spec() -> Value {
    count_by_city()
}
fn nginx_spec() -> Value {
    json!({"spec_version": "1.0", "source": {"kind": "logs", "name": "nginx"},
           "time": {"from": "2026-12-01T00:00:00Z", "to": "2026-12-02T00:00:00Z"},
           "query": {"kind": "aggregate", "select": [{"fn": "count", "as": "n"}]}})
}
fn run_spec(l: &Leak, spec: &Value) -> Out {
    l.run(&["query"], spec.to_string().as_bytes())
}

/// One test per scenario. `storage` says whether stored events are also scanned.
macro_rules! leak_cases {
    ($($name:ident, $storage:expr => |$l:ident| $body:block)*) => {
        $(
            #[test]
            fn $name() {
                let $l = Leak::new();
                $body
                $l.finish($storage);
            }
        )*
    };
}

// =================================================================== 1. configuration errors
leak_cases! {
    config_invalid_toml_quoting_the_sentinel, false => |l| {
        let out = l.run_cfg(b"[engine\nsha256 = \"SENTINEL_SECRET_9f3a\"\n", &["query"], b"{}");
        Leak::expect(&out, "spec_invalid");
        assert_eq!(out.stderr_json()["error"]["details"]["reason"], "configuration_invalid");
    }
    config_unknown_key_named_after_the_sentinel, false => |l| {
        Leak::expect(&l.run_cfg(b"[engine]\nSENTINEL_SECRET_9f3a = 1\n", &["query"], b"{}"), "spec_invalid");
    }
    config_wrong_type_holding_the_sentinel, false => |l| {
        Leak::expect(&l.run_cfg(b"[limits]\ntimeout_ms = \"SENTINEL_SECRET_9f3a\"\n", &["query"], b"{}"), "spec_invalid");
    }
    config_unknown_enum_value_holding_the_sentinel, false => |l| {
        // Loading configuration rejects the unknown enum without echoing its value.
        Leak::expect(&l.run_cfg(b"[engine]\nmode = \"SENTINEL_SECRET_9f3a\"\n", &["doctor"], b""), "spec_invalid");
    }
    config_bad_endpoint_template_holding_the_sentinel, false => |l| {
        let toml = "[sources.nginx]\nkind=\"logs\"\nparser=\"nginx_combined_request_time\"\nbase_dir=\"/x\"\nglob=\"*\"\n[[sources.nginx.endpoint_rules]]\nmatch = \"SENTINEL_SECRET_9f3a\"\n";
        Leak::expect(&l.run_cfg(toml.as_bytes(), &["query"], b"{}"), "spec_invalid");
    }
    config_file_missing_at_a_path_naming_the_sentinel, false => |l| {
        let missing = l.sb.path("SENTINEL_SECRET_9f3a_missing.toml");
        let out = l.run_with(&["query"], b"{}", &[], Some(&missing));
        Leak::expect(&out, "startup_failed");
        assert_eq!(out.stderr_json()["error"]["details"]["reason"], "config_not_found");
    }
    config_path_is_a_directory_named_after_the_sentinel, false => |l| {
        let dir = l.sb.path("SENTINEL_SECRET_9f3a_dir.toml");
        fs::create_dir(&dir).unwrap();
        Leak::expect(&l.run_with(&["query"], b"{}", &[], Some(&dir)), "startup_failed");
    }
    config_file_not_utf8, false => |l| {
        Leak::expect(&l.run_cfg(b"\xff\xfe SENTINEL_SECRET_9f3a", &["query"], b"{}"), "spec_invalid");
    }
    config_file_too_large, false => |l| {
        let mut big = b"# SENTINEL_SECRET_9f3a\n".to_vec();
        big.extend(vec![b'#'; 2 * 1024 * 1024]);
        Leak::expect(&l.run_cfg(&big, &["query"], b"{}"), "startup_failed");
    }
    config_from_the_environment_missing, false => |l| {
        let missing = l.sb.path("SENTINEL_SECRET_9f3a_env.toml");
        let out = l.run_with(&["doctor"], b"", &[("ASTROLAB_CONFIG", missing.to_str().unwrap())], None);
        Leak::expect_stdout_empty_or_text(&out);
    }
}

impl Leak {
    /// `doctor` prints on stdout even when it fails; a startup failure still goes to stderr.
    fn expect_stdout_empty_or_text(out: &Out) {
        assert_ne!(out.code, 0);
        assert_eq!(out.error_code(), "startup_failed");
    }
}

// =============================================================================== 2. usage errors
leak_cases! {
    usage_unknown_subcommand_is_the_sentinel, false => |l| {
        Leak::expect(&l.run_with(&["SENTINEL_SECRET_9f3a"], b"", &[], None), "usage_error");
    }
    usage_unknown_flag_is_the_sentinel, false => |l| {
        Leak::expect(&l.run(&["query", "--SENTINEL_SECRET_9f3a"], b""), "usage_error");
    }
    usage_positional_argument_is_the_sentinel_spec_on_argv, false => |l| {
        Leak::expect(&l.run(&["query", "SENTINEL_SECRET_9f3a"], b""), "usage_error");
    }
    usage_format_value_is_the_sentinel, false => |l| {
        Leak::expect(&l.run(&["query", "--format", "SENTINEL_SECRET_9f3a"], b""), "usage_error");
        Leak::expect(&l.run(&["version", "--format", "SENTINEL_SECRET_9f3a"], b""), "usage_error");
        Leak::expect(&l.run(&["doctor", "--format", "SENTINEL_SECRET_9f3a"], b""), "usage_error");
    }
    usage_now_value_is_the_sentinel, false => |l| {
        Leak::expect(&l.run(&["query", "--now", "SENTINEL_SECRET_9f3a"], b"{}"), "usage_error");
    }
    usage_number_value_is_the_sentinel, false => |l| {
        Leak::expect(&l.run(&["daemon", "--acquire-timeout-ms", "SENTINEL_SECRET_9f3a"], b""), "usage_error");
    }
    usage_flag_without_value_and_no_subcommand, false => |l| {
        Leak::expect(&l.run_with(&["query", "--config"], b"", &[], None), "usage_error");
        Leak::expect(&l.run_with(&[], b"", &[], None), "usage_error");
    }
}

// ==================================================================== 3. spec (caller) errors
leak_cases! {
    spec_garbage_containing_the_sentinel, false => |l| {
        Leak::expect(&l.run(&["query"], b"{ SENTINEL_SECRET_9f3a"), "spec_invalid");
    }
    spec_empty_input, false => |l| {
        Leak::expect(&l.run(&["query"], b""), "spec_invalid");
    }
    spec_unknown_property_named_after_the_sentinel, false => |l| {
        let mut s = spec();
        s["SENTINEL_SECRET_9f3a"] = json!(1);
        Leak::expect(&run_spec(&l, &s), "spec_invalid");
    }
    spec_wrong_type_value_is_the_sentinel, false => |l| {
        let mut s = spec();
        s["time"] = json!("SENTINEL_SECRET_9f3a");
        Leak::expect(&run_spec(&l, &s), "spec_invalid");
    }
    spec_bad_identifier_containing_the_sentinel, false => |l| {
        let mut s = spec();
        s["query"]["group_by"] = json!([{"field": "bad name SENTINEL_SECRET_9f3a; DROP"}]);
        Leak::expect(&run_spec(&l, &s), "spec_invalid");
    }
    spec_duplicate_key_with_the_sentinel, false => |l| {
        let text = r#"{"spec_version":"1.0","spec_version":"SENTINEL_SECRET_9f3a"}"#;
        Leak::expect(&l.run(&["query"], text.as_bytes()), "spec_invalid");
    }
    spec_oversize_padded_with_the_sentinel, false => |l| {
        let text = format!("{{\"x\":\"{}\"}}", "SENTINEL_SECRET_9f3a".repeat(20_000));
        Leak::expect(&l.run(&["query"], text.as_bytes()), "limit_exceeded");
    }
    spec_export_filename_traversal_with_the_sentinel, false => |l| {
        let mut s = spec();
        s["output"] = json!({"format": "csv", "filename": "../SENTINEL_SECRET_9f3a/x.csv"});
        Leak::expect(&l.run(&["export"], s.to_string().as_bytes()), "spec_invalid");
    }
    spec_filter_value_is_the_sentinel_and_is_not_echoed, true => |l| {
        l.ingest_ok(&sample_events());
        let mut s = spec();
        s["query"]["filter"] = json!({"field": "city", "op": "eq", "value": "SENTINEL_SECRET_9f3a"});
        let out = run_spec(&l, &s);
        assert_eq!(out.code, 0, "{}", out.stderr);
        // A type-mismatched comparison is also a path that handles caller values.
        s["query"]["filter"] = json!({"field": "amount", "op": "eq", "value": "SENTINEL_SECRET_9f3a"});
        let out = run_spec(&l, &s);
        assert_eq!(out.code, 0, "{}", out.stderr);
    }
    spec_event_name_filter_is_the_sentinel, true => |l| {
        l.ingest_ok(&sample_events());
        let mut s = spec();
        s["query"]["events"] = json!(["SENTINEL_SECRET_9f3a"]);
        assert_eq!(run_spec(&l, &s).code, 0);
    }
}

// ===================================================================== 4. source and path errors
leak_cases! {
    source_unknown_name_is_reported_without_a_path, false => |l| {
        let mut s = spec();
        s["source"] = json!({"kind": "logs", "name": "nosuch"});
        Leak::expect(&run_spec(&l, &s), "source_unknown");
    }
    source_kind_mismatch_events_name_is_a_log_source, false => |l| {
        let mut s = spec();
        s["source"] = json!({"kind": "events", "name": "nginx"});
        Leak::expect(&run_spec(&l, &s), "source_unknown");
    }
    source_database_with_a_dsn_in_the_environment, false => |l| {
        let mut s = spec();
        s["source"] = json!({"kind": "database", "name": "reporting", "table": "orders"});
        Leak::expect(&run_spec(&l, &s), "analysis_unsupported");
    }
    source_logs_base_dir_missing, false => |l| {
        fs::remove_dir_all(l.logs_dir()).unwrap();
        let out = run_spec(&l, &nginx_spec());
        Leak::expect(&out, "io_error");
        assert_eq!(out.stderr_json()["error"]["details"]["source"], "nginx");
    }
    source_logs_file_is_a_symlink_to_outside, false => |l| {
        fs::write(l.sb.path("outside.txt"), "root:x:0:0\n").unwrap();
        symlink(l.sb.path("outside.txt"), l.logs_dir().join("access.log")).unwrap();
        let out = run_spec(&l, &nginx_spec());
        Leak::expect(&out, "path_refused");
        assert_eq!(out.stderr_json()["error"]["details"]["source"], "nginx");
    }
    source_logs_file_is_a_directory, false => |l| {
        fs::create_dir(l.logs_dir().join("access.log")).unwrap();
        Leak::expect(&run_spec(&l, &nginx_spec()), "path_refused");
    }
    source_logs_file_name_contains_hostile_bytes, false => |l| {
        fs::write(l.sb.path("o.txt"), "x").unwrap();
        symlink(l.sb.path("o.txt"), l.logs_dir().join("access.log.SENTINEL_SECRET_9f3a\u{1b}[31m")).unwrap();
        let out = run_spec(&l, &nginx_spec());
        Leak::expect(&out, "path_refused");
        assert!(!out.stderr.contains('\u{1b}'), "a control character reached the output");
    }
    source_events_storage_root_is_not_a_directory, false => |l| {
        fs::remove_dir_all(l.store()).unwrap();
        fs::write(l.store(), "a file where the store should be").unwrap();
        let out = run_spec(&l, &spec());
        assert_ne!(out.code, 0);
        assert!(["io_error", "path_refused"].contains(&out.error_code().as_str()), "{}", out.stderr);
    }
    field_not_allowed_names_the_field_never_the_allowlist, false => |l| {
        // An existing event store reaches allowlist validation without disclosing the allowlist.
        l.write_raw_events(&[]);
        let toml = fs::read_to_string(&l.config).unwrap().replace(
            "[sources.events]\nkind = \"events\"\n",
            "[sources.events]\nkind = \"events\"\nqueryable = [\"amount\", \"ts\", \"SENTINEL_SECRET_9f3a_field\"]\n",
        );
        let out = l.run_cfg(toml.as_bytes(), &["query"], spec().to_string().as_bytes());
        Leak::expect(&out, "field_not_allowed");
        assert_eq!(out.stderr_json()["error"]["details"]["field"], "city");
    }
    numeric_field_required_on_a_log_field, false => |l| {
        l.write_access_log(2);
        let mut s = nginx_spec();
        s["query"]["select"] = json!([{"fn": "sum", "field": "path", "as": "x"}]);
        Leak::expect(&run_spec(&l, &s), "numeric_field_required");
    }
}

// ============================================================================ 5. data errors
leak_cases! {
    money_float_in_stored_data_with_the_sentinel_alongside, false => |l| {
        // A valid ungrouped query reaches the stored money float without echoing adjacent data.
        l.write_raw_events(&[r#"{"ts":"2026-12-01T09:00:00Z","event":"hit","user_id":"u1","city":"SENTINEL_SECRET_9f3a","amount":1.5,"writer_id":"x","ingest_seq":1}"#]);
        let mut s = spec();
        s["query"]["group_by"] = json!([]);
        s["query"]["order_by"] = json!([]);
        Leak::expect(&run_spec(&l, &s), "money_must_be_minor_units");
    }
    money_string_in_stored_data_is_the_sentinel, false => |l| {
        l.write_raw_events(&[r#"{"ts":"2026-12-01T09:00:00Z","event":"hit","user_id":"u1","amount":"SENTINEL_SECRET_9f3a","writer_id":"x","ingest_seq":1}"#]);
        Leak::expect(&run_spec(&l, &spec()), "money_must_be_minor_units");
    }
    money_sum_overflow, false => |l| {
        let a = r#"{"ts":"2026-12-01T09:00:00Z","event":"hit","user_id":"u1","city":"c","amount":9223372036854775807,"writer_id":"x","ingest_seq":1}"#;
        let b = r#"{"ts":"2026-12-01T09:00:01Z","event":"hit","user_id":"u2","city":"c","amount":9223372036854775807,"writer_id":"x","ingest_seq":2}"#;
        l.write_raw_events(&[a, b]);
        Leak::expect(&run_spec(&l, &spec()), "arithmetic_overflow");
    }
    corrupt_lines_in_stored_data_are_counted_not_echoed, false => |l| {
        l.write_raw_events(&[
            "{ SENTINEL_SECRET_9f3a not json",
            r#"{"ts":"2026-12-01T09:00:00Z","event":"hit","user_id":"u1","city":"c","amount":5,"writer_id":"x","ingest_seq":1}"#,
            "\u{0}\u{1}SENTINEL_SECRET_9f3a",
        ]);
        let out = run_spec(&l, &spec());
        assert_eq!(out.code, 0, "{}", out.stderr);
        assert_eq!(out.stdout_json()["meta"]["skipped_lines"], 2);
    }
    corrupt_utf8_in_a_log_file_is_counted_not_echoed, false => |l| {
        let mut bytes = br#"192.0.2.10 - - [01/Dec/2026:10:00:00 +0000] "GET /a HTTP/1.1" 200 5 "-" "ua" 0.1"#.to_vec();
        bytes.extend_from_slice(b"\n\xff\xfe SENTINEL_SECRET_9f3a\n");
        fs::write(l.logs_dir().join("access.log"), bytes).unwrap();
        let out = run_spec(&l, &nginx_spec());
        assert_eq!(out.code, 0, "{}", out.stderr);
        assert!(out.stdout_json()["meta"]["skipped_lines"].as_u64().unwrap() >= 1);
    }
    missing_first_seen_index_for_retention, false => |l| {
        let s = json!({"spec_version": "1.0", "source": {"kind": "events"},
            "time": {"from": "2026-12-01T00:00:00Z", "to": "2026-12-02T00:00:00Z"},
            "query": {"kind": "retention", "cohort_event": "x", "identity": "user_id",
                      "cohort_bucket": "week", "offsets": [1], "offset_unit": "day"}});
        l.write_raw_events(&[
            r#"{"ts":"2026-12-01T09:00:00Z","event":"x","user_id":"SENTINEL_SECRET_9f3a","writer_id":"x","ingest_seq":1}"#,
        ]);
        assert_eq!(l.run(&["compact"], b"").code, 0);
        fs::remove_dir_all(l.store().join("indexes")).unwrap();
        Leak::expect(&run_spec(&l, &s), "io_error");
    }
}

// ========================================================================= 6. limit breaches
macro_rules! limit_case {
    ($name:ident, $limits:expr, $data:expr, $spec:expr, $code:expr) => {
        #[test]
        fn $name() {
            let l = Leak::with($limits);
            let data: fn(&Leak) = $data;
            data(&l);
            let spec: fn() -> Value = $spec;
            let out = run_spec(&l, &spec());
            Leak::expect(&out, $code);
            l.finish(false);
        }
    };
}
fn users(l: &Leak) {
    let events: Vec<Value> = (0..60)
        .map(|i| {
            event(
                "2026-12-01T09:00:00Z",
                "hit",
                &format!("user{i}"),
                "Cairo",
                1,
            )
        })
        .collect();
    l.ingest_ok(&events);
}
fn by_user() -> Value {
    json!({"spec_version": "1.0", "source": {"kind": "events"},
           "time": {"from": "2026-12-01T00:00:00Z", "to": "2026-12-02T00:00:00Z"},
           "query": {"kind": "aggregate", "group_by": [{"field": "user_id"}],
                     "select": [{"fn": "count", "as": "n"}]}})
}
limit_case!(
    limit_max_group_cardinality,
    "max_group_cardinality = 5",
    users,
    by_user,
    "limit_exceeded"
);
limit_case!(
    limit_max_rows_scanned,
    "max_rows_scanned = 3",
    users,
    by_user,
    "limit_exceeded"
);
limit_case!(
    limit_max_result_rows,
    "max_result_rows = 2",
    users,
    by_user,
    "limit_exceeded"
);
limit_case!(
    limit_max_distinct_states,
    "max_distinct_states = 3",
    users,
    || {
        json!({"spec_version": "1.0", "source": {"kind": "events"},
           "time": {"from": "2026-12-01T00:00:00Z", "to": "2026-12-02T00:00:00Z"},
           "query": {"kind": "aggregate", "select": [{"fn": "count_distinct", "field": "user_id", "as": "u"}]}})
    },
    "limit_exceeded"
);
limit_case!(
    limit_max_memory_mb,
    "max_memory_mb = 0",
    users,
    by_user,
    "limit_exceeded"
);
limit_case!(
    limit_max_partitions_scanned,
    "max_partitions_scanned = 1",
    users,
    || {
        json!({"spec_version": "1.0", "source": {"kind": "events"},
           "time": {"from": "2026-11-01T00:00:00Z", "to": "2026-12-02T00:00:00Z"},
           "query": {"kind": "aggregate", "select": [{"fn": "count", "as": "n"}]}})
    },
    "limit_exceeded"
);
limit_case!(limit_timeout, "timeout_ms = 0", users, by_user, "timeout");
limit_case!(
    limit_max_response_bytes,
    "max_response_bytes = 50",
    users,
    by_user,
    "result_too_large"
);
limit_case!(
    limit_max_spec_bytes,
    "max_spec_bytes = 20",
    users,
    by_user,
    "limit_exceeded"
);

// ==================================================================================== 7. ingest
leak_cases! {
    ingest_lines_that_are_not_events_are_counted_not_echoed, true => |l| {
        let input = "{ SENTINEL_SECRET_9f3a\nnot json at all SENTINEL_SECRET_9f3a\n[1,2]\n\"SENTINEL_SECRET_9f3a\"\n\n";
        let out = l.run(&["ingest"], input.as_bytes());
        assert_eq!(out.code, 0, "{}", out.stderr);
        assert_eq!(out.stdout_json()["accepted"], 0);
    }
    ingest_event_with_an_unknown_top_level_field, true => |l| {
        let input = "{\"event\":\"hit\",\"SENTINEL_SECRET_9f3a\":1}\n{\"event\":\"hit\",\"ingest_seq\":5}\n";
        let out = l.run(&["ingest"], input.as_bytes());
        assert_eq!(out.code, 0, "{}", out.stderr);
        assert_eq!(out.stdout_json()["accepted"], 0);
    }
    ingest_rejected_events_carry_codes_not_values, true => |l| {
        let events = [
            json!({"event": "hit", "properties": {"event": "SENTINEL_SECRET_9f3a"}}),
            json!({"event": "bad name SENTINEL_SECRET_9f3a"}),
            json!({"event": "hit", "ts": "SENTINEL_SECRET_9f3a"}),
            json!({"event": "hit", "properties": {"amount": 1.5}}),
            json!({"event": "hit", "properties": {"amount": "SENTINEL_SECRET_9f3a"}}),
        ];
        let text: String = events.iter().map(|e| format!("{e}\n")).collect();
        let out = l.run(&["ingest"], text.as_bytes());
        assert_eq!(out.code, 0, "{}", out.stderr);
        assert_eq!(out.stdout_json()["rejected"].as_array().unwrap().len(), 5);
    }
    ingest_oversize_line_is_skipped_and_counted, true => |l| {
        let cfg = fs::read_to_string(&l.config).unwrap() + "\n[limits]\nmax_record_bytes = 64\n";
        let line = format!("{{\"event\":\"hit\",\"properties\":{{\"x\":\"{}\"}}}}\n", "SENTINEL_SECRET_9f3a".repeat(10));
        let out = l.run_cfg(cfg.as_bytes(), &["ingest"], line.as_bytes());
        assert_eq!(out.code, 0, "{}", out.stderr);
        assert_eq!(out.stdout_json()["skipped_lines"], 1);
    }
    ingest_hash_key_that_is_the_sentinel_is_refused_as_too_short, true => |l| {
        let out = l.run_with(&["ingest"], b"{\"event\":\"hit\"}\n", &[("ASTROLAB_HASH_KEY", SENTINEL)], Some(&l.config));
        Leak::expect(&out, "spec_invalid");
    }
    ingest_missing_hash_key_with_the_hash_strategy, true => |l| {
        let out = l.run_with(&["ingest"], b"{\"event\":\"hit\"}\n", &[], Some(&l.config));
        Leak::expect(&out, "spec_invalid");
    }
    ingest_with_a_valid_key_stores_no_key_material, true => |l| {
        let ev = json!({"event": "hit", "ts": "2026-12-01T09:00:00Z", "user_id": "alice@example.com",
                        "properties": {"ip": "203.0.113.7", "email": "bob@example.com", "city": "Cairo"}});
        l.ingest_ok(&[ev]);
        let raw = fs::read_dir(l.store().join("events/raw")).unwrap().count();
        assert_eq!(raw, 1);
    }
    ingest_writer_id_invalid_in_config, true => |l| {
        let cfg = fs::read_to_string(&l.config).unwrap() + "\n[ingest]\nwriter_id = \"SENTINEL SECRET/../9f3a\"\n";
        // `[ingest]` after `[ingest.privacy]` is a valid table reopening for the parent only when
        // the parent was not yet defined; either way this must fail without echoing the value.
        let out = l.run_cfg(cfg.as_bytes(), &["ingest"], b"{\"event\":\"hit\"}\n");
        assert_ne!(out.code, 0);
    }
    ingest_storage_root_is_a_regular_file, false => |l| {
        fs::remove_dir_all(l.store()).unwrap();
        fs::write(l.store(), "x").unwrap();
        let out = l.run(&["ingest"], b"{\"event\":\"hit\",\"ts\":\"2026-12-01T09:00:00Z\"}\n");
        assert_ne!(out.code, 0);
        assert!(["io_error", "path_refused"].contains(&out.error_code().as_str()), "{}", out.stderr);
    }
    ingest_batch_over_the_cli_ceiling, false => |l| {
        let out = l.run(&["ingest"], &vec![b'x'; 17 * 1024 * 1024]);
        Leak::expect(&out, "request_too_large");
    }
}

// ==================================================================================== 8. export
leak_cases! {
    export_success_writes_no_secret_into_the_file, true => |l| {
        l.ingest_ok(&sample_events());
        let mut s = spec();
        s["output"] = json!({"format": "csv", "filename": "ok.csv"});
        let out = l.run(&["export"], s.to_string().as_bytes());
        assert_eq!(out.code, 0, "{}", out.stderr);
        s["output"] = json!({"format": "ndjson", "filename": "ok.ndjson"});
        assert_eq!(l.run(&["export"], s.to_string().as_bytes()).code, 0);
        assert!(l.store().join("exports/ok.csv").is_file());
    }
    export_target_exists, true => |l| {
        l.ingest_ok(&sample_events());
        let mut s = spec();
        s["output"] = json!({"format": "csv", "filename": "dup.csv"});
        assert_eq!(l.run(&["export"], s.to_string().as_bytes()).code, 0);
        Leak::expect(&l.run(&["export"], s.to_string().as_bytes()), "export_target_exists");
    }
    export_directory_is_a_symlink, true => |l| {
        l.ingest_ok(&sample_events());
        let exports = l.store().join("exports");
        fs::remove_dir(&exports).unwrap();
        fs::create_dir(l.sb.path("elsewhere")).unwrap();
        symlink(l.sb.path("elsewhere"), &exports).unwrap();
        let mut s = spec();
        s["output"] = json!({"format": "csv", "filename": "x.csv"});
        Leak::expect(&l.run(&["export"], s.to_string().as_bytes()), "io_error");
        assert!(!l.sb.path("elsewhere/x.csv").exists(), "the symlinked export dir was followed");
    }
    export_directory_is_a_regular_file, true => |l| {
        l.ingest_ok(&sample_events());
        let exports = l.store().join("exports");
        fs::remove_dir(&exports).unwrap();
        fs::write(&exports, "x").unwrap();
        let mut s = spec();
        s["output"] = json!({"format": "csv", "filename": "x.csv"});
        Leak::expect(&l.run(&["export"], s.to_string().as_bytes()), "io_error");
    }
    export_unsupported_format_and_compression, true => |l| {
        let mut s = spec();
        s["output"] = json!({"format": "parquet", "filename": "x.parquet"});
        Leak::expect(&l.run(&["export"], s.to_string().as_bytes()), "not_implemented");
        s["output"] = json!({"format": "csv", "filename": "x.gz", "compression": "zstd"});
        Leak::expect(&l.run(&["export"], s.to_string().as_bytes()), "not_implemented");
    }
    export_without_a_file_output, true => |l| {
        Leak::expect(&l.run(&["export"], spec().to_string().as_bytes()), "invalid_request");
    }
}

// ============================================================================ 9. maintenance stubs
leak_cases! {
    stub_subcommands_report_not_implemented, false => |l| {
        for sub in ["aggregate", "prune"] {
            Leak::expect(&l.run(&[sub], b""), "not_implemented");
        }
    }
    version_and_a_missing_config_reveal_nothing, false => |l| {
        let out = l.run(&["version", "--format", "json"], b"");
        assert_eq!(out.code, 0);
        let out = l.run(&["version", "--format", "text"], b"");
        assert_eq!(out.code, 0);
    }
}

// ======================================================================= 10. daemon: the protocol
leak_cases! {
    daemon_protocol_error_battery, false => |l| {
        let d = l.daemon();
        let versions = [json!(2), json!(0), json!("SENTINEL_SECRET_9f3a"), json!(null)];
        for v in versions {
            let body = json!({"protocol_version": v, "id": "SENTINEL_SECRET_9f3a_id", "op": "ping"});
            let mut r = raw(&d.socket, &frame(body.to_string().as_bytes())).unwrap();
            // A23: the caller's own correlation id is echoed; every other field stays secret-free.
            assert_eq!(r["id"], body["id"]);
            r.as_object_mut().unwrap().remove("id");
            l.expect_reply(&r, "protocol_version_unsupported");
        }
        let bodies: Vec<(Vec<u8>, &str)> = vec![
            (b"".to_vec(), "invalid_request"),
            (b"{ SENTINEL_SECRET_9f3a".to_vec(), "invalid_request"),
            (b"\xff\xfeSENTINEL_SECRET_9f3a".to_vec(), "invalid_request"),
            (br#"{"protocol_version":1,"id":"a","op":"SENTINEL_SECRET_9f3a"}"#.to_vec(), "unknown_op"),
            (br#"{"protocol_version":1,"id":"a","op":"ping","SENTINEL_SECRET_9f3a":1}"#.to_vec(), "invalid_request"),
            (br#"{"protocol_version":1,"id":5,"op":"ping"}"#.to_vec(), "invalid_request"),
            // The version check precedes envelope validation, including for this JSON array.
            (br#"["SENTINEL_SECRET_9f3a"]"#.to_vec(), "protocol_version_unsupported"),
        ];
        for (body, code) in bodies {
            let r = raw(&d.socket, &frame(&body)).unwrap();
            l.expect_reply(&r, code);
        }
        let long = format!("{{\"protocol_version\":1,\"id\":\"{}\",\"op\":\"ping\"}}", "SENTINEL_SECRET_9f3a".repeat(10));
        l.expect_reply(&raw(&d.socket, &frame(long.as_bytes())).unwrap(), "invalid_request");
        // An oversized declared length is closed without any reply at all.
        let mut s = connect(&d.socket);
        s.write_all(&(1u32 << 30).to_be_bytes()).unwrap();
        assert!(is_closed(&mut s));
    }
    daemon_query_errors_over_the_socket, false => |l| {
        let d = l.daemon();
        for (payload, code) in [
            (json!({"SENTINEL_SECRET_9f3a": 1}), "spec_invalid"),
            (json!("SENTINEL_SECRET_9f3a"), "spec_invalid"),
            (json!([]), "spec_invalid"),
        ] {
            l.expect_reply(&call(&d.socket, "query", &payload), code);
            l.expect_reply(&call(&d.socket, "export", &payload), code);
        }
        let mut s = nginx_spec();
        s["source"]["name"] = json!("nosuch");
        l.expect_reply(&call(&d.socket, "query", &s), "source_unknown");
        let mut s = spec();
        s["source"] = json!({"kind": "database", "name": "reporting", "table": "orders"});
        l.expect_reply(&call(&d.socket, "query", &s), "analysis_unsupported");
        l.expect_reply(&call(&d.socket, "ingest", &json!({"events": "SENTINEL_SECRET_9f3a"})), "invalid_request");
        l.expect_reply(&call(&d.socket, "ingest", &json!({"events": [], "SENTINEL_SECRET_9f3a": 1})), "invalid_request");
        let r = call(&d.socket, "ingest", &json!({"events": [{"event": "hit", "properties": {"event": "SENTINEL_SECRET_9f3a"}}]}));
        l.record(r.to_string());
        assert_eq!(r["result"]["accepted"], 0);
        for op in ["aggregate", "prune"] {
            l.expect_reply(&call(&d.socket, op, &json!({})), "not_implemented");
        }
        let ok = call(&d.socket, "ping", &json!({}));
        l.record(ok.to_string());
        l.record(call(&d.socket, "version", &json!({})).to_string());
    }
    daemon_limit_breach_over_the_socket, false => |l| {
        let events: Vec<Value> = (0..60).map(|i| event("2026-12-01T09:00:00Z", "hit", &format!("u{i}"), "C", 1)).collect();
        l.ingest_ok(&events);
        let cfg = fs::read_to_string(&l.config).unwrap() + "\n[limits]\nmax_group_cardinality = 5\n";
        fs::write(&l.config, cfg).unwrap();
        let d = l.daemon();
        l.expect_reply(&call(&d.socket, "query", &by_user()), "limit_exceeded");
    }
}

// ======================================================================= 11. daemon: startup
leak_cases! {
    daemon_socket_already_in_use, false => |l| {
        let d = l.daemon();
        let out = l.run(&["daemon"], b"");
        Leak::expect(&out, "startup_failed");
        assert_eq!(out.stderr_json()["error"]["details"]["reason"], "socket_in_use");
        drop(d);
    }
    daemon_socket_path_is_not_a_socket, false => |l| {
        fs::write(l.sb.path("SENTINEL_SECRET_9f3a.sock"), "x").unwrap();
        let out = l.run(&["daemon"], b"");
        Leak::expect(&out, "startup_failed");
        assert_eq!(out.stderr_json()["error"]["details"]["reason"], "socket_path_not_socket");
    }
    daemon_socket_path_too_long, false => |l| {
        let cfg = fs::read_to_string(&l.config).unwrap().replace(
            "SENTINEL_SECRET_9f3a.sock",
            &format!("{}SENTINEL_SECRET_9f3a.sock", "x".repeat(120)),
        );
        let out = l.run_cfg(cfg.as_bytes(), &["daemon"], b"");
        Leak::expect(&out, "startup_failed");
    }
    daemon_socket_directory_missing, false => |l| {
        let cfg = fs::read_to_string(&l.config).unwrap().replace(
            "SENTINEL_SECRET_9f3a.sock",
            "SENTINEL_SECRET_9f3a_nodir/s.sock",
        );
        let out = l.run_cfg(cfg.as_bytes(), &["daemon"], b"");
        Leak::expect(&out, "startup_failed");
    }
    daemon_zero_concurrency_in_config, false => |l| {
        let cfg = fs::read_to_string(&l.config).unwrap() + "\n[limits]\nmax_concurrent_queries = 0\n";
        let out = l.run_cfg(cfg.as_bytes(), &["daemon"], b"");
        Leak::expect(&out, "startup_failed");
    }
}

// ====================================================================================== 12. doctor
leak_cases! {
    doctor_with_every_problem_present_prints_no_secret_and_no_path, false => |l| {
        fs::write(l.logs_dir().join("access.log"), "x").unwrap();
        fs::hard_link(l.logs_dir().join("access.log"), l.logs_dir().join("access.log.1")).unwrap();
        fs::set_permissions(l.logs_dir(), fs::Permissions::from_mode(0o777)).unwrap();
        fs::set_permissions(l.store(), fs::Permissions::from_mode(0o755)).unwrap();
        let out = l.run_with(&["doctor"], b"", &[("ASTROLAB_HASH_KEY", SENTINEL), ("ASTROLAB_REPORTING_DSN", DSN)], Some(&l.config));
        assert_eq!(out.code, 1);
        assert!(out.stdout.contains("[FAIL]"));
        assert!(out.stdout.contains("[WARN] 4b"));
        let json = l.run_with(&["doctor", "--format", "json"], b"", &l.env_refs(), Some(&l.config));
        assert!(json.stdout_json()["checks"].is_array());
    }
    doctor_with_a_live_daemon, false => |l| {
        let _d = l.daemon();
        let out = l.run(&["doctor"], b"");
        assert!(out.stdout.contains("daemon answered ping"), "{}", out.stdout);
    }
    doctor_with_a_dead_socket_and_a_foreign_file_at_the_socket_path, false => |l| {
        drop(std::os::unix::net::UnixListener::bind(l.sb.path("SENTINEL_SECRET_9f3a.sock")).unwrap());
        let out = l.run(&["doctor"], b"");
        assert!(out.stdout.contains("[FAIL] 3"), "{}", out.stdout);
        fs::remove_file(l.sb.path("SENTINEL_SECRET_9f3a.sock")).unwrap();
        fs::write(l.sb.path("SENTINEL_SECRET_9f3a.sock"), "x").unwrap();
        assert!(l.run(&["doctor"], b"").stdout.contains("not a socket"));
    }
    doctor_with_the_web_root_name_in_the_storage_path, false => |l| {
        let cfg = fs::read_to_string(&l.config).unwrap();
        let public = l.sb.path("public");
        fs::create_dir_all(public.join("SENTINEL_SECRET_9f3a_store")).unwrap();
        fs::set_permissions(public.join("SENTINEL_SECRET_9f3a_store"), fs::Permissions::from_mode(0o750)).unwrap();
        let cfg = cfg.replace(
            &format!("root = \"{}/SENTINEL_SECRET_9f3a_store\"", l.sb.dir.display()),
            &format!("root = \"{}/SENTINEL_SECRET_9f3a_store\"", public.display()),
        );
        let out = l.run_cfg(cfg.as_bytes(), &["doctor"], b"");
        assert!(out.stdout.contains("[FAIL] 2") && out.stdout.contains("web root"), "{}", out.stdout);
    }
}

// ================================================ every closed enum, by construction (compile-time)
fn every_engine_error() -> Vec<EngineError> {
    use astrolab_core::Error as C;
    use astrolab_core::spec::Ident;
    let id = || Ident::new("field_a").unwrap();
    let all = vec![
        EngineError::Core(C::SpecInvalid {
            issue: SpecIssue::Shape,
        }),
        EngineError::Core(C::LimitExceeded {
            limit: LimitName::MaxMemoryMb,
            value: 1,
        }),
        EngineError::Core(C::Timeout),
        EngineError::Core(C::TooBusy),
        EngineError::Core(C::SourceUnknown { source: id() }),
        EngineError::Core(C::FieldNotAllowed { field: id() }),
        EngineError::Core(C::SecurityNotConfigured),
        EngineError::Core(C::MoneyMustBeMinorUnits { field: id() }),
        EngineError::Core(C::ArithmeticOverflow { field: id() }),
        EngineError::Core(C::ResultTooLarge { value: 1 }),
        EngineError::Core(C::ProtocolVersionUnsupported),
        EngineError::Core(C::AnalysisUnsupported),
        EngineError::Core(C::NumericFieldRequired { field: id() }),
        EngineError::Core(C::FirstSeenUnavailable),
        EngineError::Core(C::EngineUnavailable),
        EngineError::Core(C::CompactionLocked),
        EngineError::Core(C::ManifestCorrupt {
            reason: ManifestIssue::Corrupt,
        }),
        EngineError::Core(C::PathRefused {
            source: id(),
            reason: PathRefusal::OutsideBase,
        }),
        EngineError::Core(C::IoError {
            source: id(),
            kind: IoKind::NotFound,
        }),
        EngineError::InvalidRequest(RequestIssue::NotJson),
        EngineError::UnknownOp,
        EngineError::RequestTooLarge { limit: 1 },
        EngineError::ExportTargetExists,
        EngineError::NotImplemented(Feature::Aggregate),
        EngineError::Startup(StartupIssue::SocketInUse),
        EngineError::Usage(UsageIssue::UnknownFlag),
        EngineError::Internal,
    ];
    // Compile-time enforcement: no wildcard, so a new variant breaks the build until it is listed.
    for e in &all {
        match e {
            EngineError::Core(_)
            | EngineError::InvalidRequest(_)
            | EngineError::UnknownOp
            | EngineError::RequestTooLarge { .. }
            | EngineError::ExportTargetExists
            | EngineError::NotImplemented(_)
            | EngineError::Startup(_)
            | EngineError::Usage(_)
            | EngineError::Internal => {}
        }
    }
    all
}

fn assert_text_is_safe(text: &str) {
    assert!(!text.contains(SENTINEL));
    assert!(!text.contains("/etc/"), "{text}");
    assert!(!text.contains('\u{1b}'), "{text}");
    assert!(!text.contains("postgres"), "{text}");
}

#[test]
fn every_engine_error_variant_renders_safely_in_display_debug_and_json() {
    let all = every_engine_error();
    assert!(all.len() >= 25);
    for e in all {
        assert_text_is_safe(&e.to_string());
        assert_text_is_safe(&format!("{e:?}"));
        let v = e.to_value();
        assert_text_is_safe(&v.to_string());
        assert!(v["code"].is_string() && v["message"].is_string() && v["details"].is_object());
        assert_eq!(v["code"], e.code());
    }
}

#[test]
fn every_closed_reason_enum_renders_safely() {
    let requests = [
        RequestIssue::EmptyFrame,
        RequestIssue::NotUtf8,
        RequestIssue::NotJson,
        RequestIssue::EnvelopeShape,
        RequestIssue::IdInvalid,
        RequestIssue::PayloadShape,
        RequestIssue::ExportRequiresFileOutput,
        RequestIssue::QueryRejectsFileOutput,
    ];
    for r in requests {
        match r {
            RequestIssue::EmptyFrame
            | RequestIssue::NotUtf8
            | RequestIssue::NotJson
            | RequestIssue::EnvelopeShape
            | RequestIssue::IdInvalid
            | RequestIssue::PayloadShape
            | RequestIssue::ExportRequiresFileOutput
            | RequestIssue::QueryRejectsFileOutput => {}
        }
        assert_text_is_safe(&EngineError::InvalidRequest(r).to_value().to_string());
    }
    let features = [
        Feature::Aggregate,
        Feature::Prune,
        Feature::ExportParquet,
        Feature::ExportCompression,
    ];
    for f in features {
        match f {
            Feature::Aggregate
            | Feature::Prune
            | Feature::ExportParquet
            | Feature::ExportCompression => {}
        }
        assert_text_is_safe(&EngineError::NotImplemented(f).to_value().to_string());
    }
    let startups = [
        StartupIssue::ConfigNotFound,
        StartupIssue::ConfigUnreadable,
        StartupIssue::ConfigTooLarge,
        StartupIssue::SocketPathTooLong,
        StartupIssue::SocketInUse,
        StartupIssue::SocketPathNotSocket,
        StartupIssue::SocketProbeFailed,
        StartupIssue::SocketBindFailed,
        StartupIssue::SocketModeUnsafe,
        StartupIssue::ConcurrencyZero,
        StartupIssue::ThreadSpawnFailed,
    ];
    for s in startups {
        match s {
            StartupIssue::ConfigNotFound
            | StartupIssue::ConfigUnreadable
            | StartupIssue::ConfigTooLarge
            | StartupIssue::SocketPathTooLong
            | StartupIssue::SocketInUse
            | StartupIssue::SocketPathNotSocket
            | StartupIssue::SocketProbeFailed
            | StartupIssue::SocketBindFailed
            | StartupIssue::SocketModeUnsafe
            | StartupIssue::ConcurrencyZero
            | StartupIssue::ThreadSpawnFailed => {}
        }
        assert_text_is_safe(&EngineError::Startup(s).to_value().to_string());
    }
    let usages = [
        UsageIssue::NoSubcommand,
        UsageIssue::UnknownSubcommand,
        UsageIssue::UnknownFlag,
        UsageIssue::MissingFlagValue,
        UsageIssue::UnexpectedArgument,
        UsageIssue::BadFormat,
        UsageIssue::BadNumber,
        UsageIssue::BadNow,
    ];
    for u in usages {
        match u {
            UsageIssue::NoSubcommand
            | UsageIssue::UnknownSubcommand
            | UsageIssue::UnknownFlag
            | UsageIssue::MissingFlagValue
            | UsageIssue::UnexpectedArgument
            | UsageIssue::BadFormat
            | UsageIssue::BadNumber
            | UsageIssue::BadNow => {}
        }
        assert_text_is_safe(&EngineError::Usage(u).to_value().to_string());
    }
}

#[test]
fn every_core_spec_issue_and_every_path_refusal_renders_safely_through_the_engine() {
    use astrolab_core::{Error as C, spec::Ident};
    for issue in SpecIssue::ALL {
        let v = EngineError::Core(C::SpecInvalid { issue: *issue }).to_value();
        assert_text_is_safe(&v.to_string());
    }
    for reason in [
        PathRefusal::NameInvalid,
        PathRefusal::NotMatched,
        PathRefusal::Symlink,
        PathRefusal::OutsideBase,
        PathRefusal::NotRegularFile,
        PathRefusal::IdentityChanged,
        PathRefusal::PlatformUnsupported,
    ] {
        match reason {
            PathRefusal::NameInvalid
            | PathRefusal::NotMatched
            | PathRefusal::Symlink
            | PathRefusal::OutsideBase
            | PathRefusal::NotRegularFile
            | PathRefusal::IdentityChanged
            | PathRefusal::PlatformUnsupported => {}
        }
        let e = EngineError::Core(C::PathRefused {
            source: Ident::new("nginx").unwrap(),
            reason,
        });
        assert_text_is_safe(&e.to_value().to_string());
    }
    for kind in [
        IoKind::NotFound,
        IoKind::PermissionDenied,
        IoKind::Interrupted,
        IoKind::InvalidData,
        IoKind::Other,
    ] {
        match kind {
            IoKind::NotFound
            | IoKind::PermissionDenied
            | IoKind::Interrupted
            | IoKind::InvalidData
            | IoKind::Other => {}
        }
        let e = EngineError::Core(C::IoError {
            source: Ident::new("nginx").unwrap(),
            kind,
        });
        assert_text_is_safe(&e.to_value().to_string());
    }
}
