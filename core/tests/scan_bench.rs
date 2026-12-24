//! Time per row of the two shapes the speed targets name. Not run by default:
//! `cargo test --release -p laravel-astrolab-core --test scan_bench -- --ignored --nocapture`.
//! `ASTROLAB_BENCH_ROWS` sets the size (default 1,000,000).
use astrolab::{
    clock::FixedClock,
    compact::run,
    config::{Config, SourceConfig},
    exec,
    limits::CancellationToken,
    plan,
    spec::{self, Ident},
};
use serde_json::{Value, json};
use std::{fmt::Write, fs, time::Instant};

const NOW: &str = "2026-03-20T00:00:00Z";

fn peak_mb() -> u64 {
    fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
        .unwrap_or(0)
        / 1024
}

fn time(label: &str, config: &Config, wire: &Value, rows: u64) {
    let spec = spec::from_slice(wire.to_string().as_bytes()).unwrap();
    let mut best = u128::MAX;
    let runs = std::env::var("ASTROLAB_BENCH_RUNS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3);
    for _ in 0..runs {
        let started = Instant::now();
        let plan = plan::build(&spec, config, &FixedClock::parse(NOW).unwrap()).unwrap();
        let result = exec::execute(&plan, CancellationToken::default(), None).unwrap();
        best = best.min(started.elapsed().as_nanos());
        assert_eq!(result.meta.rows_scanned, rows, "{label}");
    }
    println!(
        "BENCH {label}: {} ns per row, peak {} MB",
        best / u128::from(rows),
        peak_mb()
    );
}

#[test]
#[ignore = "a benchmark"]
fn time_per_row() {
    let rows: u64 = std::env::var("ASTROLAB_BENCH_ROWS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1_000_000);
    let dir = std::env::temp_dir().join(format!("astrolab-bench-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let mut config = Config::default();
    config.storage.root = dir.join("root").to_str().unwrap().to_owned();
    config.limits.timeout_ms = 600_000;
    config.limits.max_rows_scanned = 1_000_000_000;
    let mut log = String::new();
    for i in 0..rows {
        writeln!(
            log,
            "10.0.{}.{} - - [{:02}/Mar/2026:{:02}:{:02}:{:02} +0000] \"GET /users/{}?a=1 HTTP/1.1\" 200 {} \"-\" \"Mozilla/5.0 (X11; Linux x86_64)\" 0.{:03}",
            i % 7, i % 251, 1 + i % 5, i % 24, i % 60, i % 60, i % 977, i % 5000, i % 997
        )
        .unwrap();
    }
    fs::write(dir.join("access.log"), &log).unwrap();
    drop(log);
    match config
        .sources
        .get_mut(&Ident::new("nginx").unwrap())
        .unwrap()
    {
        SourceConfig::Logs { base_dir, .. } => *base_dir = dir.to_str().unwrap().to_owned(),
        _ => unreachable!(),
    }
    for day in 1..=5_u64 {
        let path = dir.join(format!("root/events/raw/dt=2026-03-0{day}/events-a.ndjson"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut text = String::new();
        for i in (day - 1..rows).step_by(5) {
            writeln!(
                text,
                r#"{{"ts":"2026-03-0{day}T{:02}:{:02}:{:02}Z","event":"order_paid","user_id":"u{}","session_id":"s{}","writer_id":"a","ingest_seq":{},"city":"Cairo","amount":{},"note":"a property nobody asks for"}}"#,
                i % 24, i % 60, i % 60, i % 5000, i % 9000, i + 1, i % 100_000
            )
            .unwrap();
        }
        fs::write(path, text).unwrap();
    }
    let window = json!({"from":"2026-03-01T00:00:00Z","to":"2026-03-06T00:00:00Z"});
    let nginx = json!({"spec_version":"1.0","source":{"kind":"logs","name":"nginx"},"time":window,
        "query":{"kind":"aggregate","group_by":[{"field":"endpoint"}],"select":[
            {"fn":"count","as":"n"},{"fn":"quantile","field":"request_time","q":0.95,"as":"p95"}]}});
    let mut daily = json!({"spec_version":"1.0","source":{"kind":"events"},"time":window,
        "query":{"kind":"aggregate","events":["order_paid"],
            "select":[{"fn":"sum","field":"amount","as":"revenue"}]}});
    daily["time"]["bucket"] = json!("day");
    daily["time"]["timezone"] = json!("Africa/Cairo");
    time("nginx p95+count by endpoint", &config, &nginx, rows);
    // For a profile of the first query alone.
    if std::env::var_os("ASTROLAB_BENCH_NGINX_ONLY").is_some() {
        fs::remove_dir_all(&dir).unwrap();
        return;
    }
    time("events raw daily revenue", &config, &daily, rows);
    run::run(&config, &CancellationToken::default()).unwrap();
    time("events parts daily revenue", &config, &daily, rows);
    cancel(&config, &daily);
    fs::remove_dir_all(&dir).unwrap();
}

/// The longest time from a cancel to the query's return, over several moments.
fn cancel(config: &Config, wire: &Value) {
    let spec = spec::from_slice(wire.to_string().as_bytes()).unwrap();
    let clock = FixedClock::parse(NOW).unwrap();
    let mut worst = 0;
    for after in (10..400).step_by(20) {
        let plan = plan::build(&spec, config, &clock).unwrap();
        let token = CancellationToken::default();
        let cancel = token.clone();
        let canceller = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(after));
            cancel.cancel();
            Instant::now()
        });
        let result = exec::execute(&plan, token, None);
        let returned = Instant::now();
        let cancelled = canceller.join().unwrap();
        if result.is_err() {
            worst = worst.max(returned.duration_since(cancelled).as_millis());
        }
    }
    println!("BENCH cancel to return, worst: {worst} ms");
}
