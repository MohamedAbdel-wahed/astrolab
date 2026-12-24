//! The compactor's writer: what it consumes, what it commits, and what survives a failure.
//! Query equality is tested with the reader.
#![cfg(unix)]
use astrolab::{
    clock::FixedClock,
    compact::{
        CompactReport,
        manifest::{Compaction, Manifest, Part},
        parquet,
        run::{
            BATCH_BYTES, MAX_PART_BYTES, MAX_PART_ROWS, Step, run, run_with_bounds, run_with_hook,
        },
    },
    config::Config,
    error::Error,
    ingest::{Ingestor, WriterId},
    limits::CancellationToken,
    parsers::{Line, LineParser, LineReader, MoneyPolicy, ParseStats, ndjson},
    redact::{IncomingEvent, Redactor},
    spec::Ident,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
};

static NEXT: AtomicU32 = AtomicU32::new(0);
struct Tmp(PathBuf);
impl Tmp {
    fn new() -> Self {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let raw = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("compact-run-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&raw);
        fs::create_dir_all(&raw).unwrap();
        Self(fs::canonicalize(raw).unwrap())
    }
    fn root(&self) -> PathBuf {
        self.0.join("storage")
    }
    fn raw(&self, dt: &str, writer: &str) -> PathBuf {
        self.root()
            .join(format!("events/raw/dt={dt}/events-{writer}.ndjson"))
    }
    fn parquet(&self) -> PathBuf {
        self.root().join("events/parquet")
    }
    fn manifest_file(&self) -> PathBuf {
        self.root().join("checkpoints/compact.json")
    }
    fn append(&self, dt: &str, writer: &str, bytes: &[u8]) {
        let path = self.raw(dt, writer);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const DAY: &str = "2026-12-04";
const NEXT_DAY: &str = "2026-12-05";

fn config_with(tmp: &Tmp, max_record_bytes: u64) -> Config {
    Config::from_toml(&format!(
        "[storage]\nroot = \"{}\"\n[limits]\nmax_record_bytes = {max_record_bytes}\n\
         [sources.events]\nkind = \"events\"\n\
         [sources.events.money.amount]\ncurrency = \"EGP\"\nscale = 2\n",
        tmp.root().display()
    ))
    .unwrap()
}
fn config(tmp: &Tmp) -> Config {
    config_with(tmp, 1 << 20)
}
fn compact(config: &Config) -> CompactReport {
    run(config, &CancellationToken::default()).unwrap()
}
fn compact_in(config: &Config, part_rows: usize) -> CompactReport {
    run_with_hook(
        config,
        &CancellationToken::default(),
        part_rows,
        &mut |_| Ok(()),
    )
    .unwrap()
}

/// One stored line.
fn line(writer: &str, seq: u64) -> String {
    format!(
        "{{\"amount\":{seq},\"event\":\"hit\",\"ingest_seq\":{seq},\"ts\":\"2026-12-04T09:30:17Z\",\"writer_id\":\"{writer}\"}}\n"
    )
}
fn lines(writer: &str, seqs: std::ops::Range<u64>) -> Vec<u8> {
    seqs.map(|s| line(writer, s))
        .collect::<String>()
        .into_bytes()
}
/// A valid event line of exactly `len` bytes, newline included.
fn padded(seq: u64, len: usize) -> Vec<u8> {
    let head = format!(
        "{{\"event\":\"hit\",\"ingest_seq\":{seq},\"ts\":\"2026-12-04T09:30:17Z\",\"pad\":\""
    );
    let mut out = head.into_bytes();
    out.resize(len - 3, b'x');
    out.extend_from_slice(b"\"}\n");
    out
}
fn too_long(len: usize) -> Vec<u8> {
    let mut out = vec![b'z'; len - 1];
    out.push(b'\n');
    out
}

/// What the raw reader makes of `bytes`.
#[derive(Debug, Default, PartialEq)]
struct Read {
    rows: Vec<ndjson::EventRecord>,
    skipped: u64,
    oversize: u64,
}
impl Read {
    fn add(&mut self, bytes: &[u8], max: u64) {
        let parser = ndjson::NdjsonParser::new(MoneyPolicy::none());
        let mut reader = LineReader::new(bytes, max);
        while let Some(next) = reader.next_line().unwrap() {
            match next {
                Line::TooLong => {
                    self.skipped += 1;
                    self.oversize += 1;
                }
                Line::Text(text) => {
                    match parser.parse_line(text, &mut ParseStats::default()).unwrap() {
                        Some(row) => self.rows.push(row),
                        None => self.skipped += 1,
                    }
                }
            }
        }
    }
}

fn manifest(tmp: &Tmp) -> Manifest {
    Manifest::load(&tmp.root()).unwrap()
}
fn part_path(tmp: &Tmp, part: &Part) -> PathBuf {
    tmp.parquet().join(format!("dt={}/{}", part.dt, part.name))
}
/// `(start, end)` of the raw bytes a part holds, from its name.
fn range(part: &Part) -> (u64, u64) {
    let fields: Vec<&str> = part.name.rsplitn(4, '-').collect();
    (fields[2].parse().unwrap(), fields[1].parse().unwrap())
}
fn raw_files(tmp: &Tmp) -> Vec<(String, String, PathBuf)> {
    let mut found = Vec::new();
    let Ok(days) = fs::read_dir(tmp.root().join("events/raw")) else {
        return found;
    };
    for day in days {
        let day = day.unwrap();
        let dt = day.file_name().to_str().unwrap()[3..].to_owned();
        for file in fs::read_dir(day.path()).unwrap() {
            let file = file.unwrap();
            let name = file.file_name().into_string().unwrap();
            let writer = name
                .strip_prefix("events-")
                .and_then(|n| n.strip_suffix(".ndjson"));
            if let Some(writer) = writer {
                found.push((dt.clone(), writer.to_owned(), file.path()));
            }
        }
    }
    found.sort();
    found
}
/// Every raw line is in exactly one listed part or in the tail, in order (files never rotated).
fn assert_accounted(tmp: &Tmp, max: u64) {
    let manifest = manifest(tmp);
    let source = Ident::new("events").unwrap();
    let files = raw_files(tmp);
    for part in &manifest.parts {
        assert!(
            files
                .iter()
                .any(|f| f.0 == part.dt && f.1 == part.writer_id),
            "a part without a raw file: {part:?}"
        );
    }
    for (dt, writer, path) in files {
        let bytes = fs::read(path).unwrap();
        let mut got = Read::default();
        let mut at = 0;
        for part in manifest
            .parts
            .iter()
            .filter(|p| p.dt == dt && p.writer_id == writer)
        {
            let (start, end) = range(part);
            assert_eq!(start, at, "parts of {dt}/{writer} are not contiguous");
            at = end;
            let rows = parquet::decode(&source, &fs::read(part_path(tmp, part)).unwrap()).unwrap();
            let mut expected = Read::default();
            expected.add(&bytes[start as usize..end as usize], max);
            assert_eq!(rows, expected.rows);
            assert_eq!(
                (part.rows, part.skipped_lines, part.oversize_lines),
                (rows.len() as u64, expected.skipped, expected.oversize)
            );
            got.rows.extend(rows);
            got.skipped += part.skipped_lines;
            got.oversize += part.oversize_lines;
        }
        let offset = manifest.checkpoint(&writer, &dt).map_or(0, |c| c.offset);
        assert_eq!(offset, at);
        got.add(&bytes[offset as usize..], max);
        let mut all = Read::default();
        all.add(&bytes, max);
        assert_eq!(got, all, "{dt}/{writer}");
    }
}
fn files_under(dir: &Path) -> BTreeSet<PathBuf> {
    let mut out = BTreeSet::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for entry in entries {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_dir() {
            out.extend(files_under(&entry.path()));
        } else {
            out.insert(entry.path());
        }
    }
    out
}
fn assert_no_stray_files(tmp: &Tmp) {
    let listed: BTreeSet<_> = manifest(tmp)
        .parts
        .iter()
        .map(|p| part_path(tmp, p))
        .collect();
    assert_eq!(files_under(&tmp.parquet()), listed);
}
fn manifest_identity(tmp: &Tmp) -> (u64, Vec<u8>) {
    let path = tmp.manifest_file();
    (fs::metadata(&path).unwrap().ino(), fs::read(path).unwrap())
}

#[test]
fn nothing_to_do_gives_an_empty_report_and_no_manifest() {
    let tmp = Tmp::new();
    let config = config(&tmp);
    assert_eq!(compact(&config), CompactReport::default());
    assert!(!tmp.manifest_file().exists());
    fs::create_dir_all(tmp.raw(DAY, "a").parent().unwrap()).unwrap();
    assert_eq!(compact(&config), CompactReport::default());
    tmp.append(DAY, "a", b"");
    tmp.append(DAY, "b", b"{\"torn");
    assert_eq!(compact(&config), CompactReport::default());
    assert!(!tmp.manifest_file().exists());
    assert!(files_under(&tmp.parquet()).is_empty());
}

#[test]
fn many_writers_and_days_are_compacted_and_a_second_run_changes_nothing() {
    let tmp = Tmp::new();
    let config = config(&tmp);
    let redactor = Redactor::new(&config, "events", None).unwrap();
    let clock = FixedClock::parse("2026-12-05T12:00:00Z").unwrap();
    for writer in ["web-2", "web-1", "job_9"] {
        let ingestor = Ingestor::open(
            &config,
            "events",
            WriterId::new(writer).unwrap(),
            redactor.clone(),
        )
        .unwrap();
        let events = (0..10)
            .map(|i| IncomingEvent {
                event: "hit".into(),
                ts: Some(format!("2026-12-0{}T09:30:17+02:00", 4 + i % 2)),
                ..IncomingEvent::default()
            })
            .collect();
        assert_eq!(ingestor.ingest(events, &clock).unwrap().accepted, 10);
    }
    let before: Vec<_> = raw_files(&tmp)
        .iter()
        .map(|f| fs::read(&f.2).unwrap())
        .collect();
    let bytes: usize = before.iter().map(Vec::len).sum();
    assert_eq!(
        compact(&config),
        CompactReport {
            raw_files: 6,
            parts_written: 6,
            rows: 30,
            bytes_read: bytes as u64,
            ..CompactReport::default()
        }
    );
    let order: Vec<_> = manifest(&tmp)
        .parts
        .iter()
        .map(|p| format!("{}/{}", p.dt, p.writer_id))
        .collect();
    assert_eq!(
        order,
        [
            "2026-12-04/job_9",
            "2026-12-04/web-1",
            "2026-12-04/web-2",
            "2026-12-05/job_9",
            "2026-12-05/web-1",
            "2026-12-05/web-2",
        ]
    );
    assert_accounted(&tmp, 1 << 20);
    assert_no_stray_files(&tmp);
    let after: Vec<_> = raw_files(&tmp)
        .iter()
        .map(|f| fs::read(&f.2).unwrap())
        .collect();
    assert_eq!(before, after, "raw files are never touched");

    let committed = manifest_identity(&tmp);
    assert_eq!(compact(&config), CompactReport::default());
    assert_eq!(manifest_identity(&tmp), committed);
}

#[test]
fn appended_lines_and_a_completed_torn_line_become_new_parts() {
    let tmp = Tmp::new();
    let config = config(&tmp);
    let torn = line("a", 3);
    let (head, tail) = torn.split_at(20);
    tmp.append(DAY, "a", &lines("a", 1..3));
    tmp.append(DAY, "a", head.as_bytes());
    let first = compact(&config);
    assert_eq!((first.rows, first.skipped_lines), (2, 0));
    assert_eq!(first.bytes_read, lines("a", 1..3).len() as u64);
    assert_accounted(&tmp, 1 << 20);
    assert_eq!(compact(&config), CompactReport::default());
    let part = manifest(&tmp).parts[0].clone();

    tmp.append(DAY, "a", tail.as_bytes());
    tmp.append(DAY, "a", &lines("a", 4..6));
    let second = compact(&config);
    assert_eq!(
        (second.raw_files, second.parts_written, second.rows),
        (1, 1, 3)
    );
    assert_eq!(manifest(&tmp).parts[0], part);
    assert_accounted(&tmp, 1 << 20);
}

#[test]
fn malformed_blank_and_over_long_lines_are_counted() {
    let tmp = Tmp::new();
    let config = config_with(&tmp, 200);
    tmp.append(DAY, "a", line("a", 1).as_bytes());
    tmp.append(DAY, "a", b"not json\n\n\r\n\0\n{\"event\":\"x\"}\n");
    tmp.append(DAY, "a", &padded(2, 201)); // 200 bytes before the newline: a row
    tmp.append(DAY, "a", &too_long(202));
    tmp.append(DAY, "a", &too_long(5 * 1024 * 1024)); // spans several windows
    tmp.append(DAY, "a", line("a", 3).replace('\n', "\r\n").as_bytes());
    // Only over-long lines: a part with no rows.
    tmp.append(DAY, "b", &too_long(3 * 1024 * 1024));
    let report = compact(&config);
    assert_eq!((report.rows, report.skipped_lines), (3, 8));
    let parts = manifest(&tmp).parts;
    assert_eq!(
        parts
            .iter()
            .map(|p| (p.rows, p.skipped_lines, p.oversize_lines))
            .collect::<Vec<_>>(),
        [(3, 7, 2), (0, 1, 1)]
    );
    assert_accounted(&tmp, 200);
}

#[test]
fn a_valid_line_longer_than_a_window_is_a_row() {
    let tmp = Tmp::new();
    let config = config_with(&tmp, 3 << 20);
    tmp.append(DAY, "a", &padded(1, (2 << 20) + 500));
    tmp.append(DAY, "a", &too_long(4 << 20));
    tmp.append(DAY, "a", line("a", 2).as_bytes());
    let report = compact(&config);
    assert_eq!((report.rows, report.skipped_lines), (2, 1));
    assert_accounted(&tmp, 3 << 20);
}

#[test]
fn a_torn_over_long_line_stays_raw_and_the_lines_before_it_are_committed() {
    let tmp = Tmp::new();
    let config = config(&tmp);
    tmp.append(DAY, "a", &lines("a", 1..3));
    tmp.append(DAY, "a", &vec![b'z'; 3 << 20]);
    // Nothing but the torn line.
    tmp.append(DAY, "b", &vec![b'z'; 3 << 20]);
    let report = compact(&config);
    assert_eq!(
        (report.parts_written, report.rows, report.skipped_lines),
        (1, 2, 0)
    );
    assert_eq!(report.bytes_read, lines("a", 1..3).len() as u64);
    assert_accounted(&tmp, 1 << 20);
    assert_eq!(compact(&config), CompactReport::default());

    tmp.append(DAY, "a", b"\n");
    tmp.append(DAY, "a", line("a", 3).as_bytes());
    let report = compact(&config);
    assert_eq!((report.rows, report.skipped_lines), (1, 1));
    assert_accounted(&tmp, 1 << 20);
}

#[test]
fn parts_hold_at_most_the_row_bound_even_at_an_over_long_line() {
    let tmp = Tmp::new();
    let config = config_with(&tmp, 200);
    let rows = MAX_PART_ROWS as u64;
    tmp.append(DAY, "a", &lines("a", 0..rows));
    tmp.append(DAY, "a", &too_long(3 << 20));
    tmp.append(DAY, "a", line("a", rows).as_bytes());
    let report = compact(&config);
    assert_eq!((report.parts_written, report.rows), (2, rows + 1));
    let parts = manifest(&tmp).parts;
    assert_eq!(
        parts
            .iter()
            .map(|p| (p.rows, p.skipped_lines, p.oversize_lines))
            .collect::<Vec<_>>(),
        [(rows, 0, 0), (1, 1, 1)]
    );
    assert_accounted(&tmp, 200);
}

#[test]
fn parts_hold_at_most_the_byte_bound_even_at_an_over_long_line() {
    let tmp = Tmp::new();
    let config = config(&tmp);
    let size = 512 * 1024;
    for seq in 0..31 {
        tmp.append(DAY, "a", &padded(seq, size));
    }
    // 15.5 MiB so far: this line straddles the 16 MiB mark, so it opens the second part.
    tmp.append(DAY, "a", &too_long(3 << 20));
    for seq in 31..90 {
        tmp.append(DAY, "a", &padded(seq, size));
    }
    let report = compact(&config);
    assert_eq!((report.rows, report.skipped_lines), (90, 1));
    let parts = manifest(&tmp).parts;
    assert!(parts.len() >= 3, "{}", parts.len());
    for part in &parts {
        let (start, end) = range(part);
        assert!(end - start <= MAX_PART_BYTES, "{}", end - start);
    }
    assert_eq!((parts[0].rows, parts[0].oversize_lines), (31, 0));
    assert_eq!(parts[1].oversize_lines, 1);
    assert_accounted(&tmp, 1 << 20);
}

#[test]
fn rotation_and_copytruncate_restart_and_keep_the_committed_parts() {
    for rotate in [false, true] {
        let tmp = Tmp::new();
        let config = config(&tmp);
        tmp.append(DAY, "a", &lines("a", 1..5));
        compact(&config);
        let old = manifest(&tmp).parts[0].clone();
        let path = tmp.raw(DAY, "a");
        if rotate {
            fs::rename(&path, path.with_extension("1")).unwrap();
        }
        fs::write(&path, lines("a", 5..12)).unwrap();
        let report = compact(&config);
        assert_eq!(
            (report.restarted_files, report.parts_written, report.rows),
            (1, 1, 7),
            "rotate={rotate}"
        );
        let after = manifest(&tmp);
        assert_eq!(after.parts[0], old);
        assert!(part_path(&tmp, &old).exists());
        assert_eq!(range(&after.parts[1]).0, 0);
        assert_eq!(
            after.checkpoint("a", DAY).unwrap().offset,
            lines("a", 5..12).len() as u64
        );
        assert_eq!(compact(&config), CompactReport::default());
    }
}

#[test]
fn a_file_cut_back_to_an_earlier_part_does_not_list_it_twice() {
    let tmp = Tmp::new();
    let config = config(&tmp);
    tmp.append(DAY, "a", &lines("a", 1..3));
    compact(&config);
    tmp.append(DAY, "a", &lines("a", 3..5));
    compact(&config);
    let parts = manifest(&tmp).parts;
    let written = fs::metadata(part_path(&tmp, &parts[0])).unwrap().ino();
    fs::write(tmp.raw(DAY, "a"), lines("a", 1..3)).unwrap();
    let report = compact(&config);
    assert_eq!((report.restarted_files, report.parts_written), (1, 0));
    assert_eq!(manifest(&tmp).parts, parts);
    assert_eq!(
        fs::metadata(part_path(&tmp, &parts[0])).unwrap().ino(),
        written
    );
    assert_eq!(compact(&config), CompactReport::default());

    fs::write(tmp.raw(DAY, "a"), b"").unwrap();
    let report = compact(&config);
    assert_eq!(
        report,
        CompactReport {
            restarted_files: 1,
            ..CompactReport::default()
        }
    );
    assert_eq!(manifest(&tmp).parts, parts);
}

/// Two days, one committed part, new lines, several parts per file and an orphan to remove.
fn crash_fixture() -> (Tmp, Config) {
    let tmp = Tmp::new();
    let config = config(&tmp);
    tmp.append(DAY, "a", &lines("a", 1..3));
    compact(&config);
    tmp.append(DAY, "a", &lines("a", 3..10));
    tmp.append(DAY, "b", &lines("b", 1..5));
    tmp.append(NEXT_DAY, "a", &lines("a", 10..12));
    tmp.append(NEXT_DAY, "a", b"junk\n{\"torn");
    let part = manifest(&tmp).parts[0].clone();
    let orphan = format!("{}.tmp", part.name);
    fs::write(tmp.parquet().join(format!("dt={DAY}/{orphan}")), "half").unwrap();
    (tmp, config)
}

#[test]
fn a_failure_at_every_step_loses_and_duplicates_nothing() {
    let mut seen = Vec::new();
    for fail_at in 0.. {
        let (tmp, config) = crash_fixture();
        let mut calls = 0;
        let outcome = run_with_hook(&config, &CancellationToken::default(), 3, &mut |step| {
            if calls == fail_at {
                seen.push(step);
                return Err(io::Error::other("injected"));
            }
            calls += 1;
            Ok(())
        });
        let done = outcome.is_ok();
        if let Err(error) = outcome {
            assert_eq!(error.code(), "io_error", "call {fail_at}");
        }
        assert_accounted(&tmp, 1 << 20);
        compact_in(&config, 3);
        assert_accounted(&tmp, 1 << 20);
        assert_no_stray_files(&tmp);
        let tail: Vec<u64> = manifest(&tmp).raw.iter().map(|c| c.offset).collect();
        assert_eq!(tail.len(), 3, "call {fail_at}");
        assert_eq!(compact(&config), CompactReport::default());
        if done {
            break;
        }
    }
    use astrolab::compact::manifest::Step as Commit;
    for step in [
        Step::RemoveOrphan,
        Step::RawFile,
        Step::CreateTemp,
        Step::WriteTemp,
        Step::SyncTemp,
        Step::Rename,
        Step::SyncDir,
        Step::Commit(Commit::CreateTemp),
        Step::Commit(Commit::WriteTemp),
        Step::Commit(Commit::SyncTemp),
        Step::Commit(Commit::Rename),
        Step::Commit(Commit::SyncDir),
        Step::Committed,
    ] {
        assert!(seen.contains(&step), "{step:?} was never failed");
    }
}

#[test]
fn only_our_unlisted_files_are_removed() {
    let tmp = Tmp::new();
    let config = config(&tmp);
    tmp.append(DAY, "a", &lines("a", 1..3));
    compact(&config);
    let listed = manifest(&tmp).parts[0].clone();
    let dir = tmp.parquet().join(format!("dt={DAY}"));
    let day = astrolab::compact::parquet::part_name;
    let other = day(
        DAY.parse().unwrap(),
        &WriterId::new("gone").unwrap(),
        0,
        9,
        &"0".repeat(64),
    )
    .unwrap();
    let orphans = [dir.join(&other), dir.join(format!("{}.tmp", listed.name))];
    let outside = tmp.0.join("outside");
    fs::write(&outside, "keep").unwrap();
    let kept = [
        dir.join("notes.txt"),
        dir.join("part-0000.parquet"),
        tmp.parquet().join(&other),
        tmp.parquet().join(format!("dt=junk/{other}")),
    ];
    fs::create_dir_all(tmp.parquet().join("dt=junk")).unwrap();
    for path in orphans.iter().chain(&kept) {
        fs::write(path, "x").unwrap();
    }
    let link = dir.join(other.replace("00000000000000000009", "00000000000000000008"));
    symlink(&outside, &link).unwrap();
    let report = compact(&config);
    assert_eq!(
        report,
        CompactReport {
            orphans_removed: 2,
            ..CompactReport::default()
        }
    );
    assert!(orphans.iter().all(|p| !p.exists()));
    assert!(kept.iter().all(|p| p.exists()));
    assert!(fs::symlink_metadata(&link).is_ok());
    assert_eq!(fs::read(&outside).unwrap(), b"keep");
    assert!(part_path(&tmp, &listed).exists());
}

fn refusal(config: &Config) -> String {
    let error = run(config, &CancellationToken::default()).unwrap_err();
    assert!(!error.to_string().contains('/'), "{error}");
    error.code().to_owned()
}

#[test]
fn symlinks_on_the_parquet_side_are_refused() {
    // The name the part will have.
    let name = {
        let tmp = Tmp::new();
        tmp.append(DAY, "a", &lines("a", 1..3));
        compact(&config(&tmp));
        manifest(&tmp).parts[0].name.clone()
    };
    let dt = format!("events/parquet/dt={DAY}");
    for link in [
        "events/parquet".to_owned(),
        dt.clone(),
        format!("{dt}/{name}"),
        format!("{dt}/{name}.tmp"),
    ] {
        let tmp = Tmp::new();
        tmp.append(DAY, "a", &lines("a", 1..3));
        let elsewhere = tmp.0.join("elsewhere");
        let link = tmp.root().join(link);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        fs::create_dir(&elsewhere).unwrap();
        symlink(&elsewhere, &link).unwrap();
        assert_eq!(refusal(&config(&tmp)), "path_refused", "{link:?}");
        assert!(files_under(&elsewhere).is_empty(), "{link:?}");
        assert!(!tmp.manifest_file().exists(), "{link:?}");
    }
}

#[test]
fn raw_entries_are_treated_as_a_query_treats_them() {
    // A symlinked or non-regular file is refused, as by the raw reader.
    for directory in [false, true] {
        let tmp = Tmp::new();
        tmp.append(DAY, "a", &lines("a", 1..3));
        let entry = tmp.raw(DAY, "b");
        if directory {
            fs::create_dir(&entry).unwrap();
        } else {
            symlink(tmp.raw(DAY, "a"), &entry).unwrap();
        }
        assert_eq!(refusal(&config(&tmp)), "path_refused");
    }
    let tmp = Tmp::new();
    fs::create_dir_all(tmp.root().join("events/raw")).unwrap();
    symlink(&tmp.0, tmp.root().join(format!("events/raw/dt={DAY}"))).unwrap();
    assert_eq!(refusal(&config(&tmp)), "path_refused");

    // Names the manifest cannot stand for stay raw.
    let tmp = Tmp::new();
    for name in [
        "dt=2026-12-04/other.ndjson",
        "dt=2026-12-04/events-a.b.ndjson",
        "dt=2026-12-04/events-.ndjson",
        "dt=2026-13-04/events-a.ndjson",
        "dt=2026-1-4/events-a.ndjson",
        "dt=junk/events-a.ndjson",
    ] {
        let path = tmp.root().join("events/raw").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, lines("a", 1..3)).unwrap();
    }
    assert_eq!(compact(&config(&tmp)), CompactReport::default());
}

/// Run by `modes_do_not_depend_on_the_umask` in a process of its own: the umask is process-wide.
#[test]
fn compact_under_the_inherited_umask() {
    let Ok(config) = std::env::var("COMPACT_UMASK_CONFIG") else {
        return;
    };
    compact(&Config::from_toml(&config).unwrap());
}

#[test]
fn modes_do_not_depend_on_the_umask() {
    let tmp = Tmp::new();
    tmp.append(DAY, "a", &lines("a", 1..3));
    let status = std::process::Command::new("sh")
        .args([
            "-c",
            "umask 077; exec \"$0\" --exact compact_under_the_inherited_umask",
        ])
        .arg(std::env::current_exe().unwrap())
        .env(
            "COMPACT_UMASK_CONFIG",
            format!(
                "[storage]\nroot = \"{}\"\n[sources.events]\nkind = \"events\"\n",
                tmp.root().display()
            ),
        )
        .status()
        .unwrap();
    assert!(status.success());
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let dt = tmp.parquet().join(format!("dt={DAY}"));
    assert_eq!(mode(&tmp.parquet()), 0o750);
    assert_eq!(mode(&dt), 0o750);
    assert_eq!(mode(&part_path(&tmp, &manifest(&tmp).parts[0])), 0o640);
    assert_eq!(mode(&tmp.manifest_file()), 0o640);
}

#[test]
fn memory_is_bounded_by_the_part_not_by_the_input() {
    let peak = |count: u64| {
        let tmp = Tmp::new();
        let config = config(&tmp);
        tmp.append(DAY, "a", &lines("a", 0..count));
        allocation_counter::measure(|| {
            compact_in(&config, 1000);
        })
        .bytes_max
    };
    let (small, large) = (peak(15_000), peak(90_000));
    assert!(large < small + small / 2, "{small} -> {large}");

    let tmp = Tmp::new();
    let config = config(&tmp);
    tmp.append(DAY, "a", &too_long(64 << 20));
    let peak = allocation_counter::measure(|| {
        compact(&config);
    })
    .bytes_max;
    assert!(peak < 8 << 20, "an over-long line was buffered: {peak}");
}

#[test]
fn a_money_value_that_is_invalid_is_stored_as_it_was() {
    let tmp = Tmp::new();
    // The default policy would fail a query over this value.
    let config = config(&tmp);
    tmp.append(
        DAY,
        "a",
        b"{\"ts\":\"2026-12-04T09:30:17Z\",\"event\":\"paid\",\"amount\":\"12.50\"}\n",
    );
    assert_eq!(compact(&config).rows, 1);
    let part = manifest(&tmp).parts[0].clone();
    let source = Ident::new("events").unwrap();
    let rows = parquet::decode(&source, &fs::read(part_path(&tmp, &part)).unwrap()).unwrap();
    assert_eq!(rows[0].props["amount"], serde_json::json!("12.50"));
}

#[test]
fn a_second_compactor_is_refused() {
    let tmp = Tmp::new();
    tmp.append(DAY, "a", &lines("a", 1..3));
    let held = Compaction::begin(&tmp.root()).unwrap();
    assert_eq!(refusal(&config(&tmp)), "compaction_locked");
    assert!(!tmp.manifest_file().exists());
    drop(held);
    assert_eq!(compact(&config(&tmp)).rows, 2);
}

#[test]
fn cancellation_stops_between_files_and_keeps_what_was_committed() {
    let tmp = Tmp::new();
    let config = config(&tmp);
    tmp.append(DAY, "a", &lines("a", 1..3));
    tmp.append(DAY, "b", &lines("b", 1..3));
    let token = CancellationToken::default();
    token.cancel();
    assert_eq!(run(&config, &token), Err(Error::Timeout));
    assert!(!tmp.manifest_file().exists());

    let token = CancellationToken::default();
    let mut files = 0;
    // A batch bound of one byte: every part is its own batch.
    let outcome = run_with_bounds(&config, &token, MAX_PART_ROWS, 1, &mut |step| {
        if step == Step::RawFile {
            files += 1;
            if files == 2 {
                token.cancel();
            }
        }
        Ok(())
    });
    assert_eq!(outcome, Err(Error::Timeout));
    assert_eq!(manifest(&tmp).parts.len(), 1);
    assert_accounted(&tmp, 1 << 20);
    assert_eq!(compact(&config).rows, 2);
    assert_accounted(&tmp, 1 << 20);
}

#[test]
fn a_batch_is_committed_at_the_bound_and_at_the_end() {
    let commits = |batch_bytes: u64| {
        let tmp = Tmp::new();
        let config = config(&tmp);
        tmp.append(DAY, "a", &lines("a", 1..7));
        tmp.append(DAY, "b", &lines("b", 1..7));
        let mut commits = 0;
        let report = run_with_bounds(
            &config,
            &CancellationToken::default(),
            3,
            batch_bytes,
            &mut |step| {
                commits += u64::from(step == Step::Committed);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            (report.raw_files, report.parts_written, report.rows),
            (2, 4, 12)
        );
        assert_accounted(&tmp, 1 << 20);
        assert_no_stray_files(&tmp);
        commits
    };
    assert_eq!(commits(BATCH_BYTES), 1, "one commit for the whole run");
    assert_eq!(commits(1), 4, "one commit per part");
}

#[test]
fn lines_appended_during_a_run_are_never_lost() {
    let tmp = Tmp::new();
    let config = config(&tmp);
    tmp.append(DAY, "a", &lines("a", 0..5));
    let mut seq = 5;
    let report = run_with_hook(&config, &CancellationToken::default(), 2, &mut |_| {
        tmp.append(DAY, "a", &lines("a", seq..seq + 1));
        seq += 1;
        Ok(())
    })
    .unwrap();
    // Five, and the one appended before the file was opened: the later ones are the next run's.
    assert_eq!(report.rows, 6);
    assert_accounted(&tmp, 1 << 20);
    compact(&config);
    assert_accounted(&tmp, 1 << 20);
}

#[test]
fn a_concurrent_ingester_is_neither_blocked_nor_lost() {
    let tmp = Tmp::new();
    let config = config(&tmp);
    let done = AtomicBool::new(false);
    let accepted = std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            let redactor = Redactor::new(&config, "events", None).unwrap();
            let ingestor =
                Ingestor::open(&config, "events", WriterId::new("w").unwrap(), redactor).unwrap();
            let clock = FixedClock::parse("2026-12-04T12:00:00Z").unwrap();
            let mut accepted = 0;
            for _ in 0..200 {
                let events = (0..5)
                    .map(|_| IncomingEvent {
                        event: "hit".into(),
                        ..IncomingEvent::default()
                    })
                    .collect();
                accepted += ingestor.ingest(events, &clock).unwrap().accepted;
            }
            done.store(true, Ordering::SeqCst);
            accepted
        });
        while !done.load(Ordering::SeqCst) {
            compact(&config);
            std::thread::yield_now();
        }
        writer.join().unwrap()
    });
    compact(&config);
    assert_accounted(&tmp, 1 << 20);
    let mut rows = BTreeMap::new();
    for part in manifest(&tmp).parts {
        *rows.entry(part.dt).or_insert(0) += part.rows;
    }
    assert_eq!(rows.values().sum::<u64>(), accepted);
    assert_eq!(accepted, 1000);
}

#[test]
fn the_report_is_counts_only() {
    let tmp = Tmp::new();
    tmp.append(DAY, "a", &lines("a", 1..3));
    let value = serde_json::to_value(compact(&config(&tmp))).unwrap();
    let object = value.as_object().unwrap();
    assert_eq!(
        object.keys().map(String::as_str).collect::<BTreeSet<_>>(),
        BTreeSet::from([
            "raw_files",
            "parts_written",
            "rows",
            "skipped_lines",
            "bytes_read",
            "orphans_removed",
            "restarted_files",
        ])
    );
    assert!(object.values().all(serde_json::Value::is_u64));
}

#[test]
fn a_part_takes_lines_up_to_exactly_its_byte_bound() {
    let tmp = Tmp::new();
    let config = config_with(&tmp, 2 << 20);
    for seq in 0..16 {
        tmp.append(DAY, "a", &padded(seq, 1 << 20));
    }
    tmp.append(DAY, "a", &lines("a", 16..17));
    let report = compact(&config);
    assert_eq!((report.parts_written, report.rows), (2, 17));
    let rows: Vec<u64> = manifest(&tmp).parts.iter().map(|p| p.rows).collect();
    assert_eq!(rows, [16, 1]);
}

#[test]
fn a_line_longer_than_the_part_bound_is_a_part_of_its_own() {
    let tmp = Tmp::new();
    let config = config_with(&tmp, 32 << 20);
    tmp.append(DAY, "a", &padded(0, 17 << 20));
    let report = compact(&config);
    assert_eq!((report.parts_written, report.rows), (1, 1));
    assert_accounted(&tmp, 32 << 20);
}

#[test]
fn replaced_and_orphaned_index_files_are_removed_and_counted() {
    let tmp = Tmp::new();
    let config = config(&tmp);
    let indexes = || -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(tmp.root().join("indexes"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    let identified = |seq: u64| {
        format!(
            "{{\"event\":\"hit\",\"ingest_seq\":{seq},\"ts\":\"2026-12-04T09:30:17Z\",\
             \"user_id\":\"u{seq}\",\"writer_id\":\"a\"}}\n"
        )
    };
    for seq in 0..2 {
        tmp.append(DAY, "a", identified(seq).as_bytes());
        compact(&config);
        let listed = manifest(&tmp).first_seen.unwrap().name;
        assert_eq!(indexes(), [listed], "after run {seq}");
    }
    let listed = indexes();
    for name in ["first_seen-00.parquet", "first_seen-01.parquet"] {
        fs::write(tmp.root().join("indexes").join(name), b"left by a crash").unwrap();
    }
    assert_eq!(compact(&config).orphans_removed, 2);
    assert_eq!(indexes(), listed);
}

#[test]
fn a_later_run_counts_and_batches_only_the_bytes_it_reads() {
    let tmp = Tmp::new();
    let config = config(&tmp);
    for writer in ["a", "b"] {
        tmp.append(DAY, writer, &lines(writer, 0..100));
    }
    compact(&config);
    let mut new = 0;
    for writer in ["a", "b"] {
        let appended = lines(writer, 100..102);
        new += appended.len() as u64;
        tmp.append(DAY, writer, &appended);
    }
    let mut commits = 0;
    // Room for both files' new lines, and not for what was consumed before.
    let report = run_with_bounds(
        &config,
        &CancellationToken::default(),
        MAX_PART_ROWS,
        new + 1,
        &mut |step| {
            commits += u64::from(step == Step::Committed);
            Ok(())
        },
    )
    .unwrap();
    assert_eq!((report.bytes_read, commits), (new, 1));
}

#[cfg(target_os = "linux")]
#[test]
fn a_part_being_written_is_not_inherited_and_follows_no_symlink() {
    let tmp = Tmp::new();
    let config = config(&tmp);
    tmp.append(DAY, "a", &lines("a", 1..3));
    let wanted = (rustix::fs::OFlags::CLOEXEC | rustix::fs::OFlags::NOFOLLOW).bits();
    let ours = fs::canonicalize(tmp.root()).unwrap();
    let mut seen = Vec::new();
    run_with_hook(
        &config,
        &CancellationToken::default(),
        MAX_PART_ROWS,
        &mut |step| {
            if step == Step::WriteTemp {
                for entry in fs::read_dir("/proc/self/fd")? {
                    let entry = entry?;
                    let Ok(target) = fs::read_link(entry.path()) else {
                        continue;
                    };
                    let name = target.to_string_lossy();
                    if target.starts_with(&ours) && name.ends_with(".parquet.tmp") {
                        let info = Path::new("/proc/self/fdinfo").join(entry.file_name());
                        let info = fs::read_to_string(info)?;
                        let flags = info.lines().find_map(|l| l.strip_prefix("flags:")).unwrap();
                        seen.push(u32::from_str_radix(flags.trim(), 8).unwrap());
                    }
                }
            }
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0] & wanted, wanted, "{:o}", seen[0]);
}
