//! A default must never be an example: what an operator did not configure restricts nothing.
use astrolab::config::{Config, Ingest};

#[test]
fn no_event_is_allowlisted_until_the_operator_names_one() {
    assert!(Ingest::default().allowlist.is_empty());
    assert!(Config::default().ingest.allowlist.is_empty());
}

#[test]
fn a_partial_ingest_table_does_not_bring_an_allowlist_with_it() {
    let config = Config::from_toml("[ingest]\nwriter_id = \"web-2\"\n").unwrap();
    assert!(config.ingest.allowlist.is_empty());
}

#[test]
fn a_named_event_is_the_only_one_allowlisted() {
    let config = Config::from_toml("[ingest.allowlist]\nsignup = [\"plan\"]\n").unwrap();
    let events: Vec<&str> = config.ingest.allowlist.keys().map(|k| k.as_str()).collect();
    assert_eq!(events, ["signup"]);
}

#[test]
fn rollups_cannot_be_kept_for_no_days() {
    let error = Config::from_toml("[storage]\nretention_days_rollup = 0\n").unwrap_err();
    assert_eq!(error.code(), "spec_invalid");
}
