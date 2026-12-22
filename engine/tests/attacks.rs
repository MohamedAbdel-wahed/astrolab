//! The engine rows of the attack-refused matrix (`docs/security-and-limits.md`), driven against
//! the real binary. The matrix rows that live in the core (traversal, symlink escape, nesting
//! depth) are in `core/tests/refusals.rs`; the protocol rows are in `tests/daemon.rs`.
use astrolab_engine::testkit::*;
use serde_json::{Value, json};
use std::{io::Write, sync::Arc, time::Duration};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_astrolab")
}

/// A 1 MiB spec document: valid JSON padded with whitespace, so size is the only thing wrong.
fn one_mib_spec() -> Vec<u8> {
    let mut text = count_by_city().to_string();
    text.push_str(&" ".repeat(1_048_576 - text.len()));
    assert_eq!(text.len(), 1_048_576);
    text.into_bytes()
}

#[test]
fn attack_a_1_mib_spec_is_rejected_on_size_before_any_parsing() {
    let sb = Sandbox::new(bin());
    sb.default_config();
    let out = sb.cli(&["query", "--format", "json"], &one_mib_spec());
    assert_eq!(out.code, 1);
    assert!(out.stdout.is_empty());
    let e = out.stderr_json();
    assert_eq!(e["error"]["code"], "limit_exceeded");
    assert_eq!(e["error"]["details"]["limit"], "max_spec_bytes");
    assert_eq!(e["error"]["details"]["value"], 262_144);
    // Unparsed: garbage of the same size gets the *same* answer, so no parser ever saw it.
    let garbage = vec![b'{'; 1_048_576];
    let out = sb.cli(&["query"], &garbage);
    assert_eq!(out.stderr_json()["error"]["code"], "limit_exceeded");
    // Even a deeply nested bomb is refused on size, not by a parser's recursion limit.
    let bomb = format!("{}{}", "[".repeat(600_000), "]".repeat(600_000));
    assert_eq!(
        sb.cli(&["export"], bomb.as_bytes()).stderr_json()["error"]["code"],
        "limit_exceeded"
    );
}

#[test]
fn a_configured_lower_max_spec_bytes_is_enforced_too() {
    let sb = Sandbox::new(bin());
    sb.write_config("", "[limits]\nmax_spec_bytes = 100\n");
    let out = sb.cli(&["query"], count_by_city().to_string().as_bytes());
    let e = out.stderr_json();
    assert_eq!(e["error"]["code"], "limit_exceeded");
    assert_eq!(e["error"]["details"]["value"], 100);
}

fn many_users(n: usize) -> Vec<Value> {
    (0..n)
        .map(|i| {
            event(
                "2026-12-01T09:00:00Z",
                "hit",
                &format!("user{i}"),
                "Cairo",
                1,
            )
        })
        .collect()
}
fn group_by_user() -> Value {
    json!({
        "spec_version": "1.0", "source": {"kind": "events"},
        "time": {"from": "2026-12-01T00:00:00Z", "to": "2026-12-02T00:00:00Z"},
        "query": {"kind": "aggregate", "group_by": [{"field": "user_id"}],
                  "select": [{"fn": "count", "as": "n"}]}
    })
}

#[test]
fn attack_group_by_past_max_group_cardinality_is_a_typed_error_with_no_partial_rows() {
    let sb = Sandbox::new(bin());
    sb.write_config("", "[limits]\nmax_group_cardinality = 50\n");
    assert_eq!(sb.ingest(&many_users(200)).code, 0);
    let out = sb.cli(&["query"], group_by_user().to_string().as_bytes());
    assert_eq!(out.code, 1);
    assert!(
        out.stdout.is_empty(),
        "no rows may accompany a limit error: {}",
        out.stdout
    );
    let e = out.stderr_json();
    assert_eq!(e["error"]["code"], "limit_exceeded");
    assert_eq!(e["error"]["details"]["limit"], "max_group_cardinality");
    assert_eq!(e["error"]["details"]["value"], 50);
    assert!(!out.stderr.contains("rows"));

    // A caller may lower a limit through the spec, and the ceiling still applies.
    let sb = Sandbox::new(bin());
    sb.default_config();
    sb.ingest(&many_users(200));
    let mut spec = group_by_user();
    spec["limits"] = json!({"max_group_cardinality": 10});
    let out = sb.cli(&["query"], spec.to_string().as_bytes());
    assert_eq!(out.stderr_json()["error"]["details"]["value"], 10);
    // ...but raising above the configured ceiling is clamped, not honoured.
    spec["limits"] = json!({"max_group_cardinality": 40_000_000u64});
    let ok = sb.cli(&["query"], spec.to_string().as_bytes());
    assert_eq!(ok.code, 0, "{}", ok.stderr);
    assert_eq!(
        ok.stdout_json()["meta"]["effective_limits"]["max_group_cardinality"],
        100_000
    );
}

#[test]
fn the_same_cardinality_breach_over_the_socket_carries_an_error_and_no_result() {
    let sb = Sandbox::new(bin());
    sb.write_config("", "[limits]\nmax_group_cardinality = 50\n");
    sb.ingest(&many_users(200));
    let d = sb.spawn_daemon(&[]);
    let r = call(&d.socket, "query", &group_by_user());
    assert_eq!(r["ok"], false);
    assert_eq!(r["error"]["code"], "limit_exceeded");
    assert!(r.get("result").is_none(), "{r}");
}

#[test]
fn attack_64_concurrent_real_queries_against_max_concurrent_queries_4() {
    let sb = Sandbox::new(bin());
    sb.write_config("", "[limits]\nmax_concurrent_queries = 4\n");
    // Enough data that a debug-build query takes real time.
    let events: Vec<Value> = (0..60_000)
        .map(|i| {
            event(
                "2026-12-01T09:00:00Z",
                "hit",
                &format!("u{}", i % 997),
                if i % 2 == 0 { "Cairo" } else { "Alex" },
                i,
            )
        })
        .collect();
    for chunk in events.chunks(5_000) {
        assert_eq!(sb.ingest(chunk).code, 0);
    }
    let d = sb.spawn_daemon(&["--acquire-timeout-ms", "0"]);
    let barrier = Arc::new(std::sync::Barrier::new(64));
    let threads: Vec<_> = (0..64)
        .map(|_| {
            let (socket, barrier) = (d.socket.clone(), barrier.clone());
            std::thread::spawn(move || {
                let mut s = connect(&socket);
                s.set_write_timeout(Some(Duration::from_secs(30))).unwrap();
                barrier.wait();
                s.write_all(&frame(&envelope("query", &count_by_city())))
                    .unwrap();
                read_reply(&mut s).unwrap()
            })
        })
        .collect();
    let replies: Vec<Value> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    let ok = replies.iter().filter(|r| r["ok"] == true).count();
    let busy = replies
        .iter()
        .filter(|r| r["error"]["code"] == "too_busy")
        .count();
    // A third outcome is correct here and the test used to call it a failure: a caller that WON a
    // slot can still run out of its timeout_ms while 64 threads contend for two vCPUs. That is a
    // typed `timeout` (security-and-limits.md section 5), the same closed error any slow query
    // gets — not a dropped reply and not an untyped one.
    let timed_out = replies
        .iter()
        .filter(|r| r["error"]["code"] == "timeout")
        .count();
    // The set stays CLOSED: every one of the 64 callers is accounted for by exactly one of the
    // three, so a new code (or a missing reply) still fails this test.
    assert_eq!(
        ok + busy + timed_out,
        64,
        "every caller gets a result, too_busy or timeout: {replies:?}"
    );
    assert!(ok >= 1, "some queries must run");
    assert!(
        busy >= 1,
        "with 4 slots and 64 callers some must be refused"
    );
    // No herd, no crash: the daemon is healthy and answers afterwards.
    assert_eq!(call(&d.socket, "ping", &json!({}))["ok"], true);
}

#[test]
fn attack_unknown_top_level_spec_property_and_injection_field_names_are_refused() {
    let sb = Sandbox::new(bin());
    sb.default_config();
    let mut spec = count_by_city();
    spec["sql"] = json!("SELECT 1");
    assert_eq!(
        sb.cli(&["query"], spec.to_string().as_bytes()).error_code(),
        "spec_invalid"
    );
    let mut spec = count_by_city();
    spec["query"]["group_by"] = json!([{"field": "amount; DROP TABLE users--"}]);
    let out = sb.cli(&["query"], spec.to_string().as_bytes());
    assert_eq!(out.error_code(), "spec_invalid");
    assert!(
        !out.stderr.contains("DROP"),
        "the offending text must not be echoed"
    );
    let mut spec = count_by_city();
    spec["output"] = json!({"format": "csv", "filename": "../../etc/passwd"});
    assert_eq!(
        sb.cli(&["export"], spec.to_string().as_bytes())
            .error_code(),
        "spec_invalid"
    );
    assert!(!sb.dir.join("../../etc/passwd.x").exists());
}

#[test]
fn a_query_refused_for_a_limit_does_not_publish_an_export_file() {
    let sb = Sandbox::new(bin());
    sb.write_config("", "[limits]\nmax_group_cardinality = 5\n");
    sb.ingest(&many_users(50));
    let mut spec = group_by_user();
    spec["output"] = json!({"format": "csv", "filename": "partial.csv"});
    let out = sb.cli(&["export"], spec.to_string().as_bytes());
    assert_eq!(out.error_code(), "limit_exceeded");
    let entries: Vec<_> = std::fs::read_dir(sb.path("storage/exports"))
        .unwrap()
        .collect();
    assert!(
        entries.is_empty(),
        "no partial export, and no temp file, may remain"
    );
}
