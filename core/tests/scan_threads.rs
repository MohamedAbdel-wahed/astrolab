//! The scan where the system refuses it threads, all of them or some.
//!
//! Each case runs in a child of this test binary whose threads want a stack of 1 GiB and whose
//! address space has room for only so many more.
#![cfg(target_os = "linux")]
use astrolab::{clock::FixedClock, config::Config, exec, limits::CancellationToken, plan, spec};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use serde_json::{Value, json};
use std::{fmt::Write as _, fs, path::Path, process::Command, sync::mpsc};

const CHILD: &str = "ASTROLAB_THREADS_CHILD";
const STACK: u64 = 1 << 30;
const ROWS: u64 = 40_000;

fn answer(root: &Path, workers: usize) -> Value {
    let mut config = Config::default();
    config.storage.root = root.to_str().unwrap().to_owned();
    config.limits.timeout_ms = 600_000;
    let wire = json!({"spec_version":"1.0","source":{"kind":"events"},
        "time":{"from":"2026-03-01T00:00:00Z","to":"2026-03-02T00:00:00Z"},
        "query":{"kind":"aggregate","select":[{"fn":"count","as":"n"},
            {"fn":"sum","field":"v","as":"s"}]}});
    let spec = spec::from_slice(wire.to_string().as_bytes()).unwrap();
    let mut plan = plan::build(
        &spec,
        &config,
        &FixedClock::parse("2026-03-02T00:00:00Z").unwrap(),
    )
    .unwrap();
    plan.set_scan(workers, 1 << 16);
    let result = exec::execute(&plan, CancellationToken::default(), None).unwrap();
    serde_json::to_value(result.rows).unwrap()
}

/// How many threads can be started and held at once, up to `most`.
fn startable(most: usize) -> usize {
    let (stop, stopped) = mpsc::channel::<()>();
    let stopped = std::sync::Mutex::new(stopped);
    std::thread::scope(|scope| {
        let started = (0..most)
            .take_while(|_| {
                std::thread::Builder::new()
                    .spawn_scoped(scope, || {
                        let _ = stopped.lock().unwrap().recv();
                    })
                    .is_ok()
            })
            .count();
        drop(stop);
        started
    })
}

/// Lets the address space grow by room for `threads` stacks and no more.
fn leave_room_for(threads: u64) {
    let used: u64 = fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix("VmSize:"))
        .and_then(|v| v.split_whitespace().next()?.parse().ok())
        .unwrap();
    setrlimit(
        Resource::As,
        Rlimit {
            current: Some(used * 1024 + threads * STACK + STACK / 2),
            maximum: getrlimit(Resource::As).maximum,
        },
    )
    .unwrap();
}

#[test]
fn a_scan_refused_its_threads_answers_on_the_query_thread() {
    const NAME: &str = "a_scan_refused_its_threads_answers_on_the_query_thread";
    if let Ok(case) = std::env::var(CHILD) {
        let mut words = case.splitn(3, ' ');
        let workers: usize = words.next().unwrap().parse().unwrap();
        let room: u64 = words.next().unwrap().parse().unwrap();
        let root = Path::new(words.next().unwrap());
        leave_room_for(room);
        assert_eq!(startable(8) as u64, room, "the fault did not take");
        let got = answer(root, workers);
        assert_eq!(got, json!([{"n": ROWS, "s": ROWS * (ROWS - 1) / 2}]));
        println!("ANSWERED");
        return;
    }
    let dir = std::env::temp_dir().join(format!("astrolab-threads-{}", std::process::id()));
    let path = dir.join("events/raw/dt=2026-03-01/events-a.ndjson");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut text = String::new();
    for i in 0..ROWS {
        writeln!(
            text,
            r#"{{"ts":"2026-03-01T00:00:00Z","event":"x","v":{i}}}"#
        )
        .unwrap();
    }
    fs::write(path, text).unwrap();
    for workers in [2, 4] {
        // None; some of those that make chunks; all of them but not the reading thread.
        for room in [0, 1, workers] {
            let out = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
                .env(CHILD, format!("{workers} {room} {}", dir.display()))
                .env("RUST_MIN_STACK", STACK.to_string())
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && text.contains("ANSWERED"),
                "{workers} workers, room for {room}: {} {text} {}",
                out.status,
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
    fs::remove_dir_all(dir).unwrap();
}
