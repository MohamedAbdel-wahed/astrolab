//! Prune: what is deleted, what is never deleted, and that answers do not change.
#![cfg(unix)]
use astrolab::{
    clock::FixedClock,
    compact::{
        self,
        manifest::{Compaction, Manifest},
        prune::{self, PruneReport, Step},
    },
    config::Config,
    error::Error,
    exec,
    ingest::{Ingestor, WriterId},
    limits::CancellationToken,
    plan,
    redact::{IncomingEvent, Redactor},
    spec,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs, io,
    io::Write,
    os::unix::fs::{MetadataExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, SystemTime},
};

static NEXT: AtomicU32 = AtomicU32::new(0);
/// Prune's clock: raw files are kept 5 days (from the 15th) and parts 10 (from the 10th).
const NOW: &str = "2026-01-20T12:00:00Z";
/// A day past both retentions, one past only the raw retention, and one inside both.
const OLD: u32 = 5;
const MID: u32 = 12;
const NEW: u32 = 18;

struct Store {
    dir: PathBuf,
    config: Config,
    seq: u64,
}
fn config(root: &Path, raw: u64, parquet: u64) -> Config {
    Config::from_toml(&format!(
        "[storage]\nroot = \"{}\"\nretention_days_raw = {raw}\nretention_days_parquet = {parquet}\n\
         [sources.events]\nkind = \"events\"\n",
        root.display()
    ))
    .unwrap()
}
impl Store {
    fn new() -> Self {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("prune-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let dir = fs::canonicalize(dir).unwrap();
        let config = config(&dir, 5, 10);
        Self {
            dir,
            config,
            seq: 0,
        }
    }
    fn raw(&self, day: u32, writer: &str) -> PathBuf {
        self.dir.join(format!(
            "events/raw/dt=2026-01-{day:02}/events-{writer}.ndjson"
        ))
    }
    fn append(&self, path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }
    fn write(&mut self, day: u32, writer: &str, event: &str, user: &str) {
        self.seq += 1;
        let line = json!({"ts": ts(day, 10), "event": event, "user_id": user,
                          "writer_id": writer, "ingest_seq": self.seq});
        self.append(&self.raw(day, writer), format!("{line}\n").as_bytes());
    }
    fn compact(&self) {
        compact::run(&self.config, &CancellationToken::default()).unwrap();
    }
    fn prune(&self) -> PruneReport {
        self.prune_at(NOW, false)
    }
    fn prune_at(&self, now: &str, dry_run: bool) -> PruneReport {
        let clock = FixedClock::parse(now).unwrap();
        prune::run(&self.config, &clock, &CancellationToken::default(), dry_run).unwrap()
    }
    fn plan(&self, query: &Value) -> Result<plan::Plan, Error> {
        let spec = spec::from_slice(&serde_json::to_vec(query).unwrap()).unwrap();
        plan::build(&spec, &self.config, &FixedClock::parse(NOW).unwrap())
    }
    fn result(&self, query: &Value) -> Result<Value, Error> {
        answer(&self.plan(query)?)
    }
    fn rows(&self, query: &Value) -> Value {
        self.result(query).unwrap()
    }
    fn exists(&self, day: u32, writer: &str) -> bool {
        self.raw(day, writer).exists()
    }
    fn manifest(&self) -> Manifest {
        Manifest::load(&self.dir).unwrap()
    }
    fn parts(&self, day: u32) -> Vec<PathBuf> {
        let dir = self.dir.join(format!("events/parquet/dt=2026-01-{day:02}"));
        let mut all: Vec<PathBuf> = fs::read_dir(dir)
            .map(|d| d.map(|e| e.unwrap().path()).collect())
            .unwrap_or_default();
        all.sort();
        all
    }
}
impl Drop for Store {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}
fn answer(plan: &plan::Plan) -> Result<Value, Error> {
    let result = exec::execute(plan, CancellationToken::default(), None)?;
    Ok(serde_json::to_value(result).unwrap()["rows"].clone())
}

fn ts(day: u32, hour: u32) -> String {
    format!("2026-01-{day:02}T{hour:02}:00:00Z")
}
/// Events per name over `[from, 2026-01-20)`.
fn counts(from: u32) -> Value {
    json!({"spec_version": "1.0", "source": {"kind": "events"},
        "time": {"from": ts(from, 0), "to": ts(20, 0)},
        "query": {"kind": "aggregate", "select": [{"fn": "count", "as": "n"}],
                  "group_by": [{"field": "event"}]}})
}
fn count(rows: &Value, event: &str) -> u64 {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|r| r["event"] == event)
        .map_or(0, |r| r["n"].as_u64().unwrap())
}
/// Daily cohorts of `signup` from `from`, returns counted up to two days later.
fn retention(from: u32, identity: &str) -> Value {
    json!({"spec_version": "1.0", "source": {"kind": "events"},
        "time": {"from": ts(from, 0), "to": ts(19, 0)},
        "query": {"kind": "retention", "cohort_event": "signup", "return_event": "return",
                  "identity": identity, "cohort_bucket": "day", "offsets": [0, 2]}})
}

/// Signups and returns on the old, middle and new days, all compacted. `back` first signed up
/// on the old day and does so again on the new one.
fn fixture() -> Store {
    let mut store = Store::new();
    for (day, writer) in [(OLD, "a"), (OLD, "b"), (MID, "a"), (NEW, "a")] {
        store.write(day, writer, "signup", &format!("{writer}{day}"));
        store.write(day, writer, "return", &format!("{writer}{day}"));
    }
    store.write(OLD, "a", "signup", "back");
    store.write(NEW, "a", "signup", "back");
    store.compact();
    store
}

/// Every file and directory under the root: what it holds and when it was last changed.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, (Vec<u8>, SystemTime)> {
    let mut all = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let meta = fs::symlink_metadata(&path).unwrap();
        let bytes = if meta.is_file() {
            fs::read(&path).unwrap()
        } else {
            Vec::new()
        };
        all.insert(path.clone(), (bytes, meta.modified().unwrap()));
        if meta.is_dir() {
            all.extend(snapshot(&path));
        }
    }
    all
}

#[test]
fn expired_raw_files_and_parts_go_and_the_rest_stays() {
    let store = fixture();
    let old_size: u64 = ["a", "b"]
        .iter()
        .map(|w| fs::metadata(store.raw(OLD, w)).unwrap().len())
        .sum::<u64>()
        + fs::metadata(store.raw(MID, "a")).unwrap().len()
        + store
            .parts(OLD)
            .iter()
            .map(|p| fs::metadata(p).unwrap().len())
            .sum::<u64>();
    let index = store
        .dir
        .join("indexes")
        .join(store.manifest().first_seen.unwrap().name);
    assert_eq!(
        store.prune(),
        PruneReport {
            raw_deleted: 3,
            raw_kept: 0,
            parts_deleted: 2,
            bytes_freed: old_size,
            days_expired: 1,
        }
    );
    assert!(!store.exists(OLD, "a") && !store.exists(OLD, "b") && !store.exists(MID, "a"));
    assert!(store.exists(NEW, "a"));
    assert_eq!((store.parts(OLD).len(), store.parts(MID).len()), (0, 1));
    assert!(index.exists(), "the first-seen index is never pruned");
    let manifest = store.manifest();
    assert_eq!(manifest.pruned_before.as_deref(), Some("2026-01-05"));
    assert_eq!(manifest.raw.len(), 1);
    assert_eq!(manifest.parts.len(), 2);
    // Nothing is left to do, and nothing is written for it.
    let before = snapshot(&store.dir);
    assert_eq!(store.prune(), PruneReport::default());
    assert_eq!(snapshot(&store.dir), before);
}

#[test]
fn every_answer_inside_the_retention_is_the_same_after() {
    let mut store = fixture();
    store.write(NEW, "a", "signup", "tail");
    let queries = [
        counts(10),
        retention(10, "user_id"),
        retention(16, "user_id"),
    ];
    let before: Vec<Value> = queries.iter().map(|q| store.rows(q)).collect();
    store.prune();
    for (query, expected) in queries.iter().zip(&before) {
        assert_eq!(&store.rows(query), expected, "{query}");
    }
    // `back` was first seen on a pruned day: the index still knows.
    assert_eq!(before[2][0]["cohort_size"], 2, "{}", before[2]);
    assert_eq!(count(&store.rows(&counts(1)), "signup"), 4, "expired");
}

#[test]
fn a_day_expires_by_the_utc_date_of_the_clock_and_not_by_file_times() {
    let mut store = Store::new();
    store.config = config(&store.dir, 2, 100);
    store.write(7, "a", "x", "u");
    store.write(8, "a", "x", "u");
    store.compact();
    // Two days back from the 9th is the 7th, which is not yet older.
    assert_eq!(
        store
            .prune_at("2026-01-09T23:59:59.999999Z", false)
            .raw_deleted,
        0
    );
    assert_eq!(store.prune_at("2026-01-10T00:00:00Z", false).raw_deleted, 1);
    assert!(!store.exists(7, "a") && store.exists(8, "a"));
}

#[test]
fn raw_data_that_is_not_wholly_compacted_is_never_deleted() {
    let mut store = Store::new();
    store.write(OLD, "tail", "x", "u");
    store.write(OLD, "torn", "x", "u");
    store.write(OLD, "changed", "x", "u");
    store.write(MID, "done", "x", "u");
    store.compact();
    store.write(OLD, "tail", "x", "late");
    store.append(&store.raw(OLD, "torn"), b"{\"ts\":");
    let changed = store.raw(OLD, "changed");
    let mut bytes = fs::read(&changed).unwrap();
    bytes[10] ^= 1;
    fs::write(&changed, &bytes).unwrap();
    // Never compacted, however old; and a file ingest did not name.
    store.write(1, "never", "x", "u");
    let foreign = store.dir.join("events/raw/dt=2026-01-05/copy.ndjson");
    store.append(&foreign, b"{}\n");
    let report = store.prune();
    assert_eq!((report.raw_deleted, report.raw_kept), (1, 5), "{report:?}");
    for (day, writer) in [(OLD, "tail"), (OLD, "torn"), (OLD, "changed"), (1, "never")] {
        assert!(store.exists(day, writer), "{writer}");
    }
    assert!(foreign.exists());
    // Their days keep their parts.
    assert_eq!((report.parts_deleted, report.days_expired), (0, 0));
    assert_eq!(store.parts(OLD).len(), 3);
}

#[test]
fn a_missing_or_short_part_keeps_the_raw_file_and_the_parts() {
    for damage in [0, 1] {
        let mut store = Store::new();
        store.write(OLD, "a", "x", "u");
        store.write(OLD, "b", "x", "u");
        store.compact();
        let part = store.parts(OLD)[0].clone();
        if damage == 0 {
            fs::remove_file(&part).unwrap();
        } else {
            let bytes = fs::read(&part).unwrap();
            fs::write(&part, &bytes[..bytes.len() / 2]).unwrap();
        }
        let report = store.prune();
        assert_eq!((report.raw_deleted, report.raw_kept), (1, 1), "{damage}");
        assert!(store.exists(OLD, "a") && !store.exists(OLD, "b"));
        assert_eq!((report.parts_deleted, report.days_expired), (0, 0));
    }
}

#[test]
fn parts_the_first_seen_index_does_not_cover_are_kept() {
    let mut store = Store::new();
    store.write(OLD, "a", "signup", "u");
    store.compact();
    // As a manifest of a build that did not index would be.
    let path = store.dir.join("checkpoints/compact.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["first_seen"] = Value::Null;
    fs::write(&path, manifest.to_string()).unwrap();
    let report = store.prune();
    assert_eq!((report.raw_deleted, report.parts_deleted), (1, 0));
    assert_eq!(store.parts(OLD).len(), 1);
    assert_eq!(store.manifest().pruned_before, None);
}

#[test]
fn symlinks_and_foreign_files_are_left_alone() {
    let store = fixture();
    let outside = store.dir.join("outside");
    fs::write(&outside, "keep me\n").unwrap();
    let link = store.raw(OLD, "linked");
    symlink(&outside, &link).unwrap();
    let parquet = store.dir.join("events/parquet/dt=2026-01-05");
    fs::write(parquet.join("notes.txt"), "keep me").unwrap();
    fs::write(parquet.join("part-0000.parquet"), "keep me").unwrap();
    let report = store.prune();
    assert_eq!((report.raw_deleted, report.raw_kept), (3, 1));
    assert_eq!(report.parts_deleted, 0, "a kept raw entry keeps the day");
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    assert_eq!(fs::read(&outside).unwrap(), b"keep me\n");
    fs::remove_file(&link).unwrap();
    assert_eq!(store.prune().parts_deleted, 2);
    assert!(parquet.join("notes.txt").exists());
    assert!(parquet.join("part-0000.parquet").exists());
}

#[test]
fn a_symlinked_directory_is_refused_and_nothing_behind_it_is_touched() {
    let store = fixture();
    let day = store.dir.join("events/raw/dt=2026-01-05");
    let moved = store.dir.join("moved");
    fs::rename(&day, &moved).unwrap();
    symlink(&moved, &day).unwrap();
    let before = snapshot(&moved);
    let clock = FixedClock::parse(NOW).unwrap();
    let error =
        prune::run(&store.config, &clock, &CancellationToken::default(), false).unwrap_err();
    assert_eq!(error.code(), "path_refused");
    assert_eq!(snapshot(&moved), before);
}

#[test]
fn a_busy_writer_is_skipped_without_waiting() {
    let store = fixture();
    let seq = store.dir.join("events/writers/a.seq");
    fs::create_dir_all(seq.parent().unwrap()).unwrap();
    let held = fs::File::create(&seq).unwrap();
    held.lock().unwrap();
    let started = std::time::Instant::now();
    let report = store.prune();
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!((report.raw_deleted, report.raw_kept), (1, 2), "only b");
    assert!(store.exists(OLD, "a") && store.exists(MID, "a"));
    assert_eq!(report.days_expired, 0);
    drop(held);
    assert_eq!(store.prune().raw_deleted, 2);
}

/// Ingest of the same writer, started while prune is about to unlink, waits for it.
#[test]
fn a_late_event_between_the_check_and_the_unlink_is_not_lost() {
    let mut store = Store::new();
    store.write(OLD, "a", "x", "u");
    store.compact();
    let ingestor = Ingestor::open(
        &store.config,
        "events",
        WriterId::new("a").unwrap(),
        Redactor::new(&store.config, "events", None).unwrap(),
    )
    .unwrap();
    let mut late = Some(ingestor);
    let mut running = None;
    let clock = FixedClock::parse(NOW).unwrap();
    prune::run_with_hook(
        &store.config,
        &clock,
        &CancellationToken::default(),
        false,
        &mut |step| {
            if step == Step::RemoveRaw
                && let Some(ingestor) = late.take()
            {
                running = Some(std::thread::spawn(move || {
                    let event = IncomingEvent {
                        event: "x".into(),
                        ts: Some(ts(OLD, 11)),
                        ..IncomingEvent::default()
                    };
                    let clock = FixedClock::parse(NOW).unwrap();
                    ingestor.ingest(vec![event], &clock).unwrap().accepted
                }));
                // Time enough to append, if nothing held it off.
                std::thread::sleep(Duration::from_millis(200));
            }
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(running.unwrap().join().unwrap(), 1);
    assert!(store.exists(OLD, "a"), "the late event made a new file");
    // The pruned part is gone only if no new file kept the day.
    assert!(count(&store.rows(&counts(1)), "x") >= 1);
    let lines = fs::read_to_string(store.raw(OLD, "a")).unwrap();
    assert!(lines.contains("T11:00:00"), "{lines}");
}

#[test]
fn a_second_prune_or_a_compaction_is_refused_while_one_runs() {
    let store = fixture();
    let held = Compaction::begin(&store.dir).unwrap();
    let clock = FixedClock::parse(NOW).unwrap();
    for dry_run in [false, true] {
        let error = prune::run(
            &store.config,
            &clock,
            &CancellationToken::default(),
            dry_run,
        )
        .unwrap_err();
        assert_eq!(error, Error::CompactionLocked);
    }
    drop(held);
    let mut checked = false;
    prune::run_with_hook(
        &store.config,
        &clock,
        &CancellationToken::default(),
        false,
        &mut |_| {
            checked = true;
            assert_eq!(
                compact::run(&store.config, &CancellationToken::default()),
                Err(Error::CompactionLocked)
            );
            Ok(())
        },
    )
    .unwrap();
    assert!(checked);
}

#[test]
fn a_cancelled_prune_stops() {
    let store = fixture();
    let token = CancellationToken::default();
    token.cancel();
    let clock = FixedClock::parse(NOW).unwrap();
    assert_eq!(
        prune::run(&store.config, &clock, &token, false),
        Err(Error::Timeout)
    );
}

#[test]
fn a_dry_run_reports_the_same_and_changes_no_byte_name_or_time() {
    let mut store = fixture();
    store.write(OLD, "b", "x", "uncompacted");
    let before = snapshot(&store.dir);
    let dry = store.prune_at(NOW, true);
    assert_eq!(snapshot(&store.dir), before);
    assert_eq!(dry, store.prune());
    assert_eq!((dry.raw_deleted, dry.raw_kept), (2, 1));

    let store = fixture();
    let dry = store.prune_at(NOW, true);
    assert_eq!(dry, store.prune());
    assert_eq!(dry.days_expired, 1);

    // A store nothing was compacted in has no lock file, and a dry run makes none.
    let mut store = Store::new();
    store.write(OLD, "a", "x", "u");
    let before = snapshot(&store.dir);
    assert_eq!(store.prune_at(NOW, true).raw_kept, 1);
    assert_eq!(snapshot(&store.dir), before);
}

#[test]
fn a_retention_of_no_days_or_parts_kept_shorter_than_raw_is_refused() {
    for (raw, parquet) in [(0, 10), (10, 0), (0, 0), (10, 9)] {
        let text =
            format!("[storage]\nretention_days_raw = {raw}\nretention_days_parquet = {parquet}\n");
        assert_eq!(
            Config::from_toml(&text).map(|_| ()).unwrap_err().code(),
            "spec_invalid",
            "{text}"
        );
        let store = fixture();
        let mut config = store.config.clone();
        config.storage.retention_days_raw = raw;
        config.storage.retention_days_parquet = parquet;
        let before = snapshot(&store.dir);
        let clock = FixedClock::parse(NOW).unwrap();
        let error = prune::run(&config, &clock, &CancellationToken::default(), false).unwrap_err();
        assert_eq!(error.code(), "spec_invalid");
        assert_eq!(snapshot(&store.dir), before);
    }
    assert!(
        Config::from_toml("[storage]\nretention_days_raw = 10\nretention_days_parquet = 10\n")
            .is_ok()
    );
}

#[test]
fn a_retention_by_a_field_that_is_not_indexed_needs_the_history_that_was_pruned() {
    let mut store = Store::new();
    for day in [OLD, NEW] {
        store.seq += 1;
        let line = json!({"ts": ts(day, 10), "event": "signup", "account": "acme",
                          "writer_id": "a", "ingest_seq": store.seq});
        store.append(&store.raw(day, "a"), format!("{line}\n").as_bytes());
    }
    store.compact();
    let query = retention(16, "account");
    assert_eq!(store.rows(&query), json!([]), "seen on the old day");
    store.prune();
    assert_eq!(store.result(&query), Err(Error::FirstSeenUnavailable));
}

/// What queries answer at any moment: `all` while the old day is there, `left` once it is gone.
fn answers(store: &Store) -> (Value, Value) {
    (
        store.rows(&counts(1)),
        store.rows(&retention(10, "user_id")),
    )
}

#[test]
fn a_query_at_every_step_and_after_a_failure_at_every_step_sees_old_or_new() {
    let all = answers(&fixture());
    let done = {
        let store = fixture();
        store.prune();
        answers(&store)
    };
    assert_ne!(all.0, done.0);
    assert_eq!(all.1, done.1, "retention inside the window does not change");
    let either = |store: &Store, at: &str| {
        let now = answers(store);
        assert!(now.0 == all.0 || now.0 == done.0, "{at}: {}", now.0);
        assert_eq!(now.1, all.1, "{at}");
    };
    let mut failed = Vec::new();
    for fail_at in 0.. {
        let store = fixture();
        // Planned before anything happens, executed after: planned again inside.
        let planned = store.plan(&counts(1)).unwrap();
        let mut calls = 0;
        let clock = FixedClock::parse(NOW).unwrap();
        let outcome = prune::run_with_hook(
            &store.config,
            &clock,
            &CancellationToken::default(),
            false,
            &mut |step| {
                either(&store, &format!("running, before {step:?}"));
                if calls == fail_at {
                    failed.push(step);
                    return Err(io::Error::other("injected"));
                }
                calls += 1;
                Ok(())
            },
        );
        either(&store, &format!("after failing call {fail_at}"));
        let rows = answer(&planned).unwrap();
        assert!(rows == all.0 || rows == done.0, "{fail_at}: {rows}");
        store.compact();
        either(&store, "compacted after the failure");
        store.prune();
        assert_eq!(answers(&store), done, "rerun after call {fail_at}");
        assert!(store.parts(OLD).is_empty(), "orphans, call {fail_at}");
        if outcome.is_ok() {
            break;
        }
    }
    use astrolab::compact::manifest::Step as Commit;
    for step in [
        Step::Commit(Commit::Rename),
        Step::Commit(Commit::SyncDir),
        Step::LockWriter,
        Step::RemoveRaw,
        Step::SyncRawDir,
        Step::RemovePart,
        Step::SyncPartDir,
    ] {
        assert!(failed.contains(&step), "{step:?} was never failed");
    }
}

/// A plan made before a late event, a compaction and a prune holds offsets of a file that has
/// since been replaced: without planning again it would miss what was compacted out of it.
#[test]
fn a_plan_overtaken_by_compaction_prune_and_a_new_file_answers_with_every_row() {
    for identity in ["user_id", "account"] {
        let mut store = Store::new();
        store.write(MID, "a", "signup", "u1");
        store.compact();
        store.write(MID, "a", "signup", "u2");
        let queries = [counts(10), retention(10, identity)];
        let plans: Vec<_> = queries.iter().map(|q| store.plan(q).unwrap()).collect();
        store.compact();
        assert_eq!(store.prune().raw_deleted, 1);
        store.write(MID, "a", "signup", "u3");
        assert_eq!(count(&answer(&plans[0]).unwrap(), "signup"), 3);
        assert_eq!(answer(&plans[1]), store.result(&queries[1]), "{identity}");
    }
}

/// A file that is gone for any other reason is still an error, not a shorter answer.
#[test]
fn a_file_removed_by_something_else_is_an_error() {
    let mut store = fixture();
    store.write(NEW, "z", "x", "u");
    let planned = store.plan(&counts(1)).unwrap();
    fs::remove_file(store.raw(NEW, "z")).unwrap();
    assert_eq!(answer(&planned).unwrap_err().code(), "io_error");
}

#[test]
fn an_inode_that_is_not_the_one_verified_is_kept() {
    let store = fixture();
    let path = store.raw(OLD, "b");
    let ino = fs::metadata(&path).unwrap().ino();
    let clock = FixedClock::parse(NOW).unwrap();
    let mut swapped = false;
    prune::run_with_hook(
        &store.config,
        &clock,
        &CancellationToken::default(),
        false,
        &mut |step| {
            if step == Step::LockWriter && !swapped {
                swapped = true;
                // The same bytes in another file.
                for writer in ["a", "b"] {
                    let path = store.raw(OLD, writer);
                    let copy = path.with_extension("copy");
                    fs::copy(&path, &copy).unwrap();
                    fs::rename(&copy, &path).unwrap();
                }
            }
            Ok(())
        },
    )
    .unwrap();
    assert!(swapped && path.exists());
    assert_ne!(fs::metadata(&path).unwrap().ino(), ino);
}

/// Runs a prune of `store`, calling `before` ahead of each step.
fn prune_with(store: &Store, before: &mut dyn FnMut(Step)) -> PruneReport {
    let clock = FixedClock::parse(NOW).unwrap();
    prune::run_with_hook(
        &store.config,
        &clock,
        &CancellationToken::default(),
        false,
        &mut |step| {
            before(step);
            Ok(())
        },
    )
    .unwrap()
}

#[test]
fn a_file_changed_or_removed_after_it_was_looked_at_is_counted_as_kept() {
    let store = fixture();
    let mut done = false;
    let report = prune_with(&store, &mut |step| {
        if step == Step::LockWriter && !done {
            done = true;
            fs::remove_file(store.raw(OLD, "a")).unwrap();
            store.append(&store.raw(OLD, "b"), b"{}\n");
        }
    });
    assert_eq!((report.raw_deleted, report.raw_kept), (1, 2));
}

/// Same inode and same length, with the modification time put back: only the change time tells.
#[test]
fn a_file_rewritten_in_place_after_it_was_looked_at_is_kept() {
    let store = fixture();
    let path = store.raw(OLD, "a");
    let mut rewritten = Vec::new();
    let report = prune_with(&store, &mut |step| {
        if step == Step::LockWriter && rewritten.is_empty() {
            let modified = fs::metadata(&path).unwrap().modified().unwrap();
            rewritten = fs::read(&path).unwrap();
            rewritten.reverse();
            // Past the granularity of file times.
            std::thread::sleep(Duration::from_millis(50));
            let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
            file.write_all(&rewritten).unwrap();
            file.set_modified(modified).unwrap();
        }
    });
    assert_eq!((report.raw_deleted, report.raw_kept), (2, 1));
    assert_eq!(fs::read(&path).unwrap(), rewritten);
}

#[test]
fn a_day_that_disappears_after_it_was_looked_at_is_counted_as_kept() {
    let store = fixture();
    let day = store.raw(OLD, "a").parent().unwrap().to_owned();
    let moved = store.dir.join("moved");
    let report = prune_with(&store, &mut |step| {
        if matches!(step, Step::Commit(_)) && day.exists() {
            fs::rename(&day, &moved).unwrap();
        }
    });
    assert_eq!((report.raw_deleted, report.raw_kept), (1, 2));
}

#[test]
fn a_dry_run_and_a_day_with_nothing_to_remove_reach_no_step_that_writes() {
    let store = fixture();
    let clock = FixedClock::parse(NOW).unwrap();
    let mut steps = Vec::new();
    let dry = prune::run_with_hook(
        &store.config,
        &clock,
        &CancellationToken::default(),
        true,
        &mut |step| {
            steps.push(step);
            Ok(())
        },
    )
    .unwrap();
    assert!(dry.parts_deleted > 0);
    // It takes the writers' locks, and nothing else.
    assert!(steps.iter().all(|s| *s == Step::LockWriter), "{steps:?}");

    store.prune();
    // The old day's directory stays, with nothing in it.
    assert!(store.dir.join("events/parquet/dt=2026-01-05").is_dir());
    steps.clear();
    prune_with(&store, &mut |step| steps.push(step));
    assert_eq!(steps, []);
}

#[test]
fn each_commit_that_precedes_a_deletion_is_counted() {
    let store = fixture();
    assert_eq!(store.manifest().deletions, 0);
    assert_eq!(store.prune().days_expired, 1);
    // One before the raw files and one before the parts.
    assert_eq!(store.manifest().deletions, 2);
}

#[test]
fn a_root_that_does_not_exist_has_nothing_to_prune_and_is_not_made() {
    let store = Store::new();
    let root = store.dir.join("absent");
    let config = config(&root, 5, 10);
    let clock = FixedClock::parse(NOW).unwrap();
    for dry_run in [true, false] {
        let report = prune::run(&config, &clock, &CancellationToken::default(), dry_run);
        assert_eq!(report, Ok(PruneReport::default()));
        assert!(!root.exists());
    }
}

/// Listed before the unlink, planned on the manifest that announces it, read afterwards: there
/// is no newer state to plan against, and the file held nothing that is not in the parts.
#[test]
fn a_plan_made_while_a_file_is_being_removed_reads_it_as_empty() {
    let mut store = Store::new();
    store.write(MID, "a", "signup", "u");
    store.compact();
    let queries = [counts(10), retention(10, "user_id")];
    let expected: Vec<Value> = queries.iter().map(|q| store.rows(q)).collect();
    let mut planned = Vec::new();
    let clock = FixedClock::parse(NOW).unwrap();
    let report = prune::run_with_hook(
        &store.config,
        &clock,
        &CancellationToken::default(),
        false,
        &mut |step| {
            if step == Step::RemoveRaw {
                planned = queries.iter().map(|q| store.plan(q).unwrap()).collect();
            }
            Ok(())
        },
    )
    .unwrap();
    assert_eq!((report.raw_deleted, report.parts_deleted), (1, 0));
    assert_eq!(planned.len(), 2);
    for (plan, expected) in planned.iter().zip(&expected) {
        assert_eq!(&answer(plan).unwrap(), expected);
    }
}
