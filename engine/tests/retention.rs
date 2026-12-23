//! Retention through the binary: the CLI, the daemon and an export, before and after compaction.
use astrolab_engine::testkit::*;
use serde_json::{Value, json};
use std::fs;

#[test]
fn every_way_in_gives_the_same_retention_rows() {
    let sb = Sandbox::new(env!("CARGO_BIN_EXE_astrolab"));
    sb.default_config();
    let ingested = sb.ingest(&[
        event("2026-12-01T09:00:00Z", "signup", "old", "c", 1),
        event("2026-12-03T10:00:00Z", "signup", "old", "c", 1),
        event("2026-12-03T10:00:00Z", "signup", "new", "c", 1),
        event("2026-12-04T10:00:00Z", "return", "new", "c", 1),
    ]);
    assert_eq!(ingested.code, 0, "{}", ingested.stderr);
    let spec = json!({"spec_version": "1.0", "source": {"kind": "events"},
        "time": {"from": "2026-12-03T00:00:00Z", "to": "2026-12-04T00:00:00Z"},
        "query": {"kind": "retention", "cohort_event": "signup", "return_event": "return",
                  "identity": "user_id", "cohort_bucket": "day", "offsets": [1]}});
    let expected = json!([{"cohort": "2026-12-03T00:00:00Z", "offset": 1, "cohort_size": 1,
                           "returned": 1, "rate": 1.0, "censored": false}]);
    let rows = |out: Out| -> Value {
        assert_eq!(out.code, 0, "{}", out.stderr);
        out.stdout_json()["rows"].clone()
    };
    let body = spec.to_string();
    let daemon = sb.spawn_daemon(&[]);
    for stage in ["raw", "compacted"] {
        assert_eq!(
            rows(sb.cli(&["query"], body.as_bytes())),
            expected,
            "{stage} cli"
        );
        let reply = call(&sb.socket(), "query", &spec);
        assert_eq!(reply["result"]["rows"], expected, "{stage} daemon: {reply}");
        let mut filed = spec.clone();
        filed["output"] = json!({"format": "ndjson", "filename": format!("{stage}.ndjson")});
        assert_eq!(
            rows(sb.cli(&["export"], filed.to_string().as_bytes())),
            expected,
            "{stage} export"
        );
        let file = fs::read_to_string(sb.path(&format!("storage/exports/{stage}.ndjson"))).unwrap();
        let line: Value = serde_json::from_str(file.trim()).unwrap();
        assert_eq!(json!([line]), expected, "{stage} exported file");
        if stage == "raw" {
            let out = sb.cli(&["compact"], b"");
            assert_eq!(out.code, 0, "{}", out.stderr);
        }
    }
    drop(daemon);
}
