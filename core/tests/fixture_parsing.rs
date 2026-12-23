//! The parsers must reproduce the `rows_scanned` / `skipped_lines` that every conformance fixture
//! pins in its `expected.json` (semantics section 2). This does not run queries; it checks that
//! the input layer agrees with the hand-derived counts, so the planner built on it later starts
//! from the right numbers. Every fixture with an `events.ndjson` or `nginx.log` is covered.
use astrolab::{
    config::Config,
    parsers::{MoneyPolicy, ndjson::NdjsonParser, nginx::NginxParser, parse_reader},
    spec::Ident,
};
use std::{fs, path::PathBuf};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../spec/conformance/fixtures")
}

#[test]
fn every_fixture_input_yields_the_pinned_counts() {
    let config = Config::default();
    let mut checked = 0;
    for entry in fs::read_dir(fixtures()).unwrap() {
        let dir = entry.unwrap().path();
        let Ok(expected) = fs::read_to_string(dir.join("expected.json")) else {
            continue; // json-profile is a rejection corpus
        };
        let meta = serde_json::from_str::<serde_json::Value>(&expected).unwrap()["meta"].clone();
        let (want_rows, want_skipped) = (
            meta["rows_scanned"].as_u64().unwrap(),
            meta["skipped_lines"].as_u64().unwrap(),
        );
        let source = Ident::new("fixture").unwrap();
        let stats = if let Ok(mut text) = fs::read_to_string(dir.join("input/events.ndjson")) {
            let parser = NdjsonParser::new(MoneyPolicy::none());
            // Stored by day (tag `day_partitions`), only the days the query reads are scanned.
            let settings = fs::read_to_string(dir.join("fixture.toml")).unwrap();
            if settings.contains("\"day_partitions\"") {
                let window = &meta["effective_window"];
                let (from, to) = (
                    window["from"].as_str().unwrap(),
                    window["to"].as_str().unwrap(),
                );
                text = text
                    .lines()
                    .filter(|line| {
                        let event: serde_json::Value = serde_json::from_str(line).unwrap();
                        let day = &event["ts"].as_str().unwrap()[..10];
                        day >= &from[..10]
                            && (day < &to[..10] || day == &to[..10] && !to.ends_with("T00:00:00Z"))
                    })
                    .map(|line| format!("{line}\n"))
                    .collect();
            }
            parse_reader(&source, text.as_bytes(), &parser, 1 << 20, |_| {}).unwrap()
        } else if let Ok(file) = fs::File::open(dir.join("input/nginx.log")) {
            let parser =
                NginxParser::from_source(&config.sources[&Ident::new("nginx").unwrap()]).unwrap();
            parse_reader(&source, file, &parser, 1 << 20, |_| {}).unwrap()
        } else {
            continue;
        };
        assert_eq!(
            (stats.rows_scanned, stats.skipped_lines),
            (want_rows, want_skipped),
            "{}",
            dir.display()
        );
        checked += 1;
    }
    assert_eq!(
        checked, 14,
        "a fixture was added or removed; update this check deliberately"
    );
}

#[test]
fn the_nginx_fixture_fields_match_the_hand_computed_readme() {
    let config = Config::default();
    let parser = NginxParser::from_source(&config.sources[&Ident::new("nginx").unwrap()]).unwrap();
    let file = fs::File::open(fixtures().join("nginx-p95-slowest/input/nginx.log")).unwrap();
    let mut rows = Vec::new();
    parse_reader(&Ident::new("n").unwrap(), file, &parser, 1 << 20, |r| {
        rows.push(r)
    })
    .unwrap();
    let search: Vec<_> = rows.iter().filter(|r| r.path == "/api/search").collect();
    assert_eq!(search.len(), 5);
    assert!(search.iter().any(|r| r.target == "/api/search?q=shoes"));
    let mut times: Vec<f64> = search.iter().map(|r| r.request_time.unwrap()).collect();
    times.sort_by(f64::total_cmp);
    assert_eq!(times, vec![0.3, 0.45, 0.6, 0.9, 1.4]);
    let health = rows.iter().filter(|r| r.path == "/health").count();
    let orders = rows.iter().filter(|r| r.path == "/api/orders").count();
    assert_eq!((health, orders), (3, 11));
}
