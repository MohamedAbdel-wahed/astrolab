//! The compaction manifest: the single commit point. Crash points, corruption, rotation,
//! exclusivity, containment and permissions.
#![cfg(unix)]
use astrolab::{
    compact::manifest::{
        Compaction, FirstSeen, MAX_MANIFEST_BYTES, Manifest, ManifestError, Part, RawCheckpoint,
        RawId, RawScan, Step,
    },
    error::{IoKind, PathRefusal},
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Cursor, Read, Seek, SeekFrom},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

static COUNTER: AtomicU32 = AtomicU32::new(0);
struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let raw = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("manifest-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&raw);
        fs::create_dir_all(&raw).unwrap();
        Self(fs::canonicalize(raw).unwrap())
    }
    fn root(&self) -> PathBuf {
        self.0.join("storage")
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const DT: &str = "2026-12-04";

fn file(root: &Path) -> PathBuf {
    root.join("checkpoints/compact.json")
}
fn part(name: &str, rows: u64) -> Part {
    Part {
        dt: DT.into(),
        name: name.into(),
        writer_id: "w1".into(),
        rows,
        skipped_lines: 0,
        oversize_lines: 0,
    }
}
fn checkpoint(data: &[u8], offset: u64) -> RawCheckpoint {
    RawCheckpoint::compute("w1", DT, &mut Cursor::new(data), offset).unwrap()
}
fn sample(rows: u64) -> Manifest {
    let mut m = Manifest::default();
    m.parts.push(part("part-w1-0-4.parquet", rows));
    m.set_raw(checkpoint(b"abc\n", 4));
    m
}
/// A root holding `text` as its manifest, written behind the module's back.
fn planted(tag: &str, text: &str) -> Tmp {
    let tmp = Tmp::new(tag);
    fs::create_dir_all(tmp.root().join("checkpoints")).unwrap();
    fs::write(file(&tmp.root()), text).unwrap();
    tmp
}

#[test]
fn a_missing_manifest_is_empty() {
    let tmp = Tmp::new("missing");
    // No root at all, then a root without `checkpoints`, then `checkpoints` without the file.
    assert_eq!(Manifest::load(&tmp.root()).unwrap(), Manifest::default());
    fs::create_dir_all(tmp.root()).unwrap();
    assert_eq!(Manifest::load(&tmp.root()).unwrap(), Manifest::default());
    fs::create_dir_all(tmp.root().join("checkpoints")).unwrap();
    assert_eq!(Manifest::load(&tmp.root()).unwrap(), Manifest::default());
}

#[test]
fn commit_then_load_round_trips() {
    let tmp = Tmp::new("roundtrip");
    let lock = Compaction::begin(&tmp.root()).unwrap();
    lock.commit(&sample(1)).unwrap();
    assert_eq!(Manifest::load(&tmp.root()).unwrap(), sample(1));
    lock.commit(&sample(2)).unwrap();
    assert_eq!(lock.load().unwrap(), sample(2));
    assert!(!tmp.root().join("checkpoints/compact.json.tmp").exists());
}

#[test]
fn modes_are_fixed_and_an_old_temp_file_is_not_reused() {
    let tmp = Tmp::new("modes");
    fs::create_dir_all(tmp.root().join("checkpoints")).unwrap();
    let stale = tmp.root().join("checkpoints/compact.json.tmp");
    fs::write(&stale, "half a manif").unwrap();
    fs::set_permissions(&stale, fs::Permissions::from_mode(0o666)).unwrap();
    let lock = Compaction::begin(&tmp.root()).unwrap();
    lock.commit(&sample(1)).unwrap();
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode(&file(&tmp.root())), 0o640);
    assert_eq!(mode(&tmp.root().join("checkpoints/compact.lock")), 0o640);
    assert_eq!(Manifest::load(&tmp.root()).unwrap(), sample(1));

    let fresh = Tmp::new("modes-fresh");
    let _lock = Compaction::begin(&fresh.root()).unwrap();
    assert_eq!(mode(&fresh.root()), 0o750);
    assert_eq!(mode(&fresh.root().join("checkpoints")), 0o750);
}

#[test]
fn a_crash_before_each_step_leaves_one_whole_manifest() {
    let steps = [
        (Step::CreateTemp, 1),
        (Step::WriteTemp, 1),
        (Step::SyncTemp, 1),
        (Step::Rename, 1),
        // The rename already happened: the new manifest is visible, only its durability is open.
        (Step::SyncDir, 2),
    ];
    for (crash_at, visible) in steps {
        let tmp = Tmp::new("crash");
        let lock = Compaction::begin(&tmp.root()).unwrap();
        lock.commit(&sample(1)).unwrap();
        let mut seen = Vec::new();
        let result = lock.commit_with_hook(&sample(2), &mut |step| {
            seen.push(step);
            if step == crash_at {
                Err(io::Error::from(io::ErrorKind::Interrupted))
            } else {
                Ok(())
            }
        });
        assert_eq!(
            result,
            Err(ManifestError::Io(IoKind::Interrupted)),
            "{crash_at:?}"
        );
        assert_eq!(seen.last(), Some(&crash_at));
        assert_eq!(
            Manifest::load(&tmp.root()).unwrap(),
            sample(visible),
            "{crash_at:?}"
        );
        // The next run is not wedged by what the crash left behind.
        drop(lock);
        let lock = Compaction::begin(&tmp.root()).unwrap();
        lock.commit(&sample(3)).unwrap();
        assert_eq!(lock.load().unwrap(), sample(3));
    }
}

#[test]
fn steps_run_in_commit_order() {
    let tmp = Tmp::new("order");
    let lock = Compaction::begin(&tmp.root()).unwrap();
    let mut seen = Vec::new();
    lock.commit_with_hook(&sample(1), &mut |step| {
        seen.push(step);
        Ok(())
    })
    .unwrap();
    assert_eq!(
        seen,
        [
            Step::CreateTemp,
            Step::WriteTemp,
            Step::SyncTemp,
            Step::Rename,
            Step::SyncDir
        ]
    );
}

#[test]
fn a_second_compactor_is_refused_until_the_first_is_gone() {
    let tmp = Tmp::new("lock");
    let first = Compaction::begin(&tmp.root()).unwrap();
    assert_eq!(
        Compaction::begin(&tmp.root()).unwrap_err(),
        ManifestError::Locked
    );
    // Readers never take the lock.
    Manifest::load(&tmp.root()).unwrap();
    drop(first);
    Compaction::begin(&tmp.root()).unwrap();
}

#[test]
fn a_corrupt_manifest_is_an_error_never_empty() {
    let hash = "0".repeat(64);
    let raw = |w: &str, dt: &str, offset: u64, h: &str| {
        format!(
            r#"{{"writer_id":"{w}","dt":"{dt}","offset":{offset},"sha256":"{h}","edges_sha256":"{h}"}}"#
        )
    };
    let part = |dt: &str, name: &str| {
        format!(
            r#"{{"dt":"{dt}","name":"{name}","writer_id":"w1","rows":1,"skipped_lines":0,"oversize_lines":0}}"#
        )
    };
    let doc = |parts: &str, raw: &str| {
        format!(r#"{{"version":1,"parts":[{parts}],"raw":[{raw}],"first_seen":null}}"#)
    };
    let good_raw = raw("w1", DT, 4, &hash);
    let good_part = part(DT, "a.parquet");
    // The control: the builder itself produces a loadable manifest.
    let tmp = planted("control", &doc(&good_part, &good_raw));
    assert_eq!(Manifest::load(&tmp.root()).unwrap().parts.len(), 1);

    let cases = [
        String::new(),
        "{".into(),
        "{}".into(),
        "null".into(),
        r#"{"version":1,"parts":[]}"#.into(),
        r#"{"version":1,"parts":[],"raw":[],"first_seen":null,"extra":0}"#.into(),
        r#"{"version":1,"version":1,"parts":[],"raw":[],"first_seen":null}"#.into(),
        // `first_seen` is required: `null` or a whole entry.
        r#"{"version":1,"parts":[],"raw":[]}"#.into(),
        format!("{}x", doc("", "")),
        doc(&good_part.replace("}", r#","x":1}"#), ""),
        doc(&good_part.replace(r#""rows":1"#, r#""rows":-1"#), ""),
        doc(
            &good_part.replace(r#""skipped_lines":0"#, r#""skipped_lines":-1"#),
            "",
        ),
        doc(&good_part.replace(r#","skipped_lines":0"#, ""), ""),
        doc(&good_part.replace(r#""writer_id":"w1","#, ""), ""),
        doc(&good_part.replace("w1", "../w"), ""),
        // `oversize_lines` counts some of the skipped lines, and is required.
        doc(
            &good_part.replace(r#""oversize_lines":0"#, r#""oversize_lines":1"#),
            "",
        ),
        doc(&good_part.replace(r#","oversize_lines":0"#, ""), ""),
        doc(&part(DT, "a.parquet").replace("w1", ""), ""),
        // `edges_sha256` is held to the same rule as `sha256`, and is required.
        doc(
            "",
            &good_raw.replace(
                &format!(r#""edges_sha256":"{hash}""#),
                r#""edges_sha256":"ab""#,
            ),
        ),
        doc(
            "",
            &good_raw.replace(&format!(r#","edges_sha256":"{hash}""#), ""),
        ),
        doc(&part("2026-13-04", "a.parquet"), ""),
        doc(&part("2026-1-4", "a.parquet"), ""),
        doc(&part("..", "a.parquet"), ""),
        doc(&part(DT, "../a.parquet"), ""),
        doc(&part(DT, "a/b.parquet"), ""),
        doc(&part(DT, ".a.parquet"), ""),
        doc(&part(DT, "a.json"), ""),
        doc(&format!("{good_part},{good_part}"), ""),
        doc("", &raw("../w", DT, 4, &hash)),
        doc("", &raw("w1", "nope", 4, &hash)),
        doc("", &raw("w1", DT, 0, &hash)),
        doc("", &raw("w1", DT, 4, "ab")),
        doc("", &raw("w1", DT, 4, &"A".repeat(64))),
        doc("", &raw("w1", DT, 4, &"g".repeat(64))),
        doc("", &format!("{good_raw},{good_raw}")),
    ];
    for text in cases {
        let tmp = planted("corrupt", &text);
        assert_eq!(
            Manifest::load(&tmp.root()),
            Err(ManifestError::Corrupt),
            "{text}"
        );
    }
}

#[test]
fn an_unknown_version_is_named_as_such() {
    let tmp = planted("version", r#"{"version":2,"parts":[],"future":true}"#);
    assert_eq!(
        Manifest::load(&tmp.root()),
        Err(ManifestError::VersionUnsupported)
    );
}

#[test]
fn an_oversized_manifest_is_refused() {
    let tmp = planted("huge", "");
    fs::File::options()
        .write(true)
        .open(file(&tmp.root()))
        .unwrap()
        .set_len(MAX_MANIFEST_BYTES + 1)
        .unwrap();
    assert_eq!(Manifest::load(&tmp.root()), Err(ManifestError::TooLarge));
}

#[test]
fn an_invalid_manifest_is_never_committed() {
    let tmp = Tmp::new("invalid");
    let lock = Compaction::begin(&tmp.root()).unwrap();
    lock.commit(&sample(1)).unwrap();
    let mut bad = sample(2);
    bad.parts.push(bad.parts[0].clone());
    assert_eq!(lock.commit(&bad), Err(ManifestError::Invalid));
    assert_eq!(lock.load().unwrap(), sample(1));
}

#[test]
fn a_consumed_prefix_that_still_matches_resumes_after_appends() {
    let m = sample(1);
    let resume = |data: &[u8]| m.resume_offset("w1", DT, &mut Cursor::new(data)).unwrap();
    assert_eq!(resume(b"abc\n"), 4);
    assert_eq!(resume(b"abc\nmore\n"), 4);
    // Rewritten, truncated (copytruncate) and emptied files are new files.
    assert_eq!(resume(b"abd\nmore\n"), 0);
    assert_eq!(resume(b"ab"), 0);
    assert_eq!(resume(b""), 0);
    // No checkpoint for another writer or day.
    let data = &mut Cursor::new(b"abc\n");
    assert_eq!(m.resume_offset("w2", DT, data).unwrap(), 0);
    assert_eq!(m.resume_offset("w1", "2026-12-05", data).unwrap(), 0);
}

#[test]
fn the_fingerprint_is_sha256_of_the_whole_prefix() {
    // `printf 'abc\n' | sha256sum`
    assert_eq!(
        checkpoint(b"abc\nignored", 4).sha256,
        "edeaaff3f1774ad2888673770c6d64097e391bc362d7d6fb34982ddf0efd18cb"
    );
    // A change far into a prefix longer than any one read buffer is still seen.
    let mut data = vec![b'x'; 300_000];
    data.push(b'\n');
    let c = checkpoint(&data, 300_001);
    assert!(c.matches(&mut Cursor::new(&data)).unwrap());
    data[250_000] = b'y';
    assert!(!c.matches(&mut Cursor::new(&data)).unwrap());
}

#[test]
fn a_checkpoint_offset_is_always_just_after_a_newline() {
    let at = |offset| RawCheckpoint::compute("w1", DT, &mut Cursor::new(b"ab\ncd"), offset);
    assert_eq!(at(3).unwrap().offset, 3);
    for offset in [0, 2, 5, 6] {
        assert_eq!(at(offset), Err(ManifestError::NotLineBoundary), "{offset}");
    }
}

#[test]
fn a_rotated_file_replaces_its_checkpoint_and_keeps_committed_parts() {
    let tmp = Tmp::new("rotate");
    let lock = Compaction::begin(&tmp.root()).unwrap();
    lock.commit(&sample(1)).unwrap();
    let mut m = lock.load().unwrap();
    let new = b"new\n";
    assert_eq!(m.resume_offset("w1", DT, &mut Cursor::new(new)).unwrap(), 0);
    m.parts.push(part("part-second.parquet", 1));
    m.set_raw(checkpoint(new, 4));
    lock.commit(&m).unwrap();
    let after = lock.load().unwrap();
    assert_eq!(after.raw.len(), 1);
    assert_eq!(after.raw[0], checkpoint(new, 4));
    assert_eq!(after.parts.len(), 2);
}

#[test]
fn symlinks_are_refused_and_their_targets_untouched() {
    let outside = Tmp::new("outside");
    let target = outside.0.join("target");
    fs::write(&target, "keep").unwrap();
    let refused = ManifestError::Refused(PathRefusal::OutsideBase);

    let tmp = Tmp::new("link-manifest");
    let lock = Compaction::begin(&tmp.root()).unwrap();
    symlink(&target, file(&tmp.root())).unwrap();
    assert_eq!(Manifest::load(&tmp.root()), Err(refused.clone()));
    drop(lock);

    let tmp = Tmp::new("link-temp");
    let lock = Compaction::begin(&tmp.root()).unwrap();
    symlink(&target, tmp.root().join("checkpoints/compact.json.tmp")).unwrap();
    lock.commit(&sample(1)).unwrap();
    assert_eq!(lock.load().unwrap(), sample(1));

    let tmp = Tmp::new("link-lock");
    fs::create_dir_all(tmp.root().join("checkpoints")).unwrap();
    symlink(&target, tmp.root().join("checkpoints/compact.lock")).unwrap();
    assert!(Compaction::begin(&tmp.root()).is_err());

    let tmp = Tmp::new("link-dir");
    fs::create_dir_all(tmp.root()).unwrap();
    symlink(&outside.0, tmp.root().join("checkpoints")).unwrap();
    assert_eq!(Compaction::begin(&tmp.root()).unwrap_err(), refused);
    assert_eq!(Manifest::load(&tmp.root()), Err(refused));

    assert_eq!(fs::read_to_string(&target).unwrap(), "keep");
    assert_eq!(fs::read_dir(&outside.0).unwrap().count(), 1);
}

#[test]
fn a_reader_racing_a_commit_sees_the_new_manifest() {
    let tmp = Tmp::new("race");
    let lock = Compaction::begin(&tmp.root()).unwrap();
    lock.commit(&sample(1)).unwrap();
    let mut committed = false;
    // The hook runs after containment has identified the file and before it opens it.
    let seen = Manifest::load_with_hook(&tmp.root(), &mut || {
        if !committed {
            committed = true;
            lock.commit(&sample(2)).unwrap();
        }
    });
    assert_eq!(seen.unwrap(), sample(2));
}

#[test]
fn errors_carry_stable_codes_and_no_paths() {
    let tmp = planted("codes", "{ secret-row-data");
    let e = Manifest::load(&tmp.root()).unwrap_err();
    assert_eq!(e.code(), "manifest_corrupt");
    let text = format!("{e} {e:?}");
    assert!(!text.contains("secret"), "{text}");
    assert!(!text.contains(tmp.0.to_str().unwrap()), "{text}");
    for (error, code) in [
        (ManifestError::Locked, "compaction_locked"),
        (ManifestError::Corrupt, "manifest_corrupt"),
        (
            ManifestError::VersionUnsupported,
            "manifest_version_unsupported",
        ),
        (ManifestError::TooLarge, "manifest_too_large"),
        (ManifestError::Invalid, "manifest_invalid"),
        (ManifestError::NotLineBoundary, "offset_not_line_boundary"),
        (ManifestError::Refused(PathRefusal::Symlink), "path_refused"),
        (ManifestError::Io(IoKind::Other), "io_error"),
    ] {
        assert_eq!(error.code(), code);
    }
}

#[test]
fn part_order_is_the_commit_order_and_a_part_may_hold_no_rows() {
    let tmp = Tmp::new("part-order");
    let lock = Compaction::begin(&tmp.root()).unwrap();
    let mut m = Manifest::default();
    for name in ["c.parquet", "a.parquet", "b.parquet"] {
        m.parts.push(Part {
            skipped_lines: 3,
            ..part(name, 0)
        });
    }
    lock.commit(&m).unwrap();
    assert_eq!(lock.load().unwrap(), m);
}

/// Deterministic bytes in which every 100th byte is a newline, ending with one.
fn lines(seed: u8, len: usize) -> Vec<u8> {
    let mut data: Vec<u8> = (0..len)
        .map(|i| {
            if i % 100 == 99 {
                b'\n'
            } else {
                b'a' + ((i / 7 + seed as usize) % 23) as u8
            }
        })
        .collect();
    *data.last_mut().unwrap() = b'\n';
    data
}

/// Counts the bytes handed out, and remembers the furthest one.
struct Counting<'a> {
    inner: Cursor<&'a [u8]>,
    read: u64,
}
impl Read for Counting<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read += n as u64;
        Ok(n)
    }
}
impl Seek for Counting<'_> {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        self.inner.seek(from)
    }
}

#[test]
fn the_edge_fingerprint_is_sha256_of_offset_first_and_last_64_kib() {
    const EDGE: usize = 64 * 1024;
    for len in [
        4,
        EDGE - 1,
        EDGE,
        EDGE + 1,
        2 * EDGE,
        2 * EDGE + 1,
        5 * EDGE + 17,
    ] {
        let data = lines(1, len);
        let c = checkpoint(&data, len as u64);
        let first = len.min(EDGE);
        let mut input = (len as u64).to_be_bytes().to_vec();
        input.extend_from_slice(&data[..first]);
        input.extend_from_slice(&data[first.max(len.saturating_sub(EDGE))..]);
        let want: String = Sha256::digest(&input)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(c.edges_sha256, want, "len {len}");
    }
}

#[test]
fn the_reader_check_finds_rotation_truncation_and_edge_changes_within_128_kib() {
    const LEN: usize = 400_000;
    let data = lines(1, LEN);
    let mut m = Manifest::default();
    m.set_raw(checkpoint(&data, LEN as u64));
    let resume = |bytes: &[u8]| {
        let mut reader = Counting {
            inner: Cursor::new(bytes),
            read: 0,
        };
        let offset = m.resume_offset_edges("w1", DT, &mut reader).unwrap();
        assert!(reader.read <= 128 * 1024, "read {}", reader.read);
        offset
    };
    let mut appended = data.clone();
    appended.extend_from_slice(&lines(2, 5_000));
    assert_eq!(resume(&data), LEN as u64);
    assert_eq!(resume(&appended), LEN as u64);
    // Rotation: a different file, longer than the old one.
    assert_eq!(resume(&lines(2, LEN + 1_000)), 0);
    // copytruncate, then regrown past the offset with new lines.
    let mut regrown = lines(3, 1_000);
    regrown.extend_from_slice(&lines(4, LEN));
    assert_eq!(resume(&regrown), 0);
    for at in [0, 10, LEN - 10, LEN - 2] {
        let mut changed = appended.clone();
        changed[at] ^= 1;
        assert_eq!(resume(&changed), 0, "change at {at}");
    }
    assert_eq!(resume(&data[..LEN - 1]), 0);
    assert_eq!(resume(&data[..100]), 0);
    assert_eq!(resume(b""), 0);
    // No checkpoint for this writer or day.
    let other = &mut Cursor::new(&data);
    assert_eq!(m.resume_offset_edges("w2", DT, other).unwrap(), 0);
    assert_eq!(m.resume_offset_edges("w1", "2026-12-05", other).unwrap(), 0);
}

#[test]
fn a_change_in_the_middle_is_seen_by_the_full_check_only() {
    const LEN: usize = 400_000;
    let mut data = lines(1, LEN);
    let mut m = Manifest::default();
    m.set_raw(checkpoint(&data, LEN as u64));
    data[LEN / 2] ^= 1;
    // The reader check is deliberately blind here (R5); the compactor's check is not.
    let reader = &mut Cursor::new(&data);
    assert_eq!(m.resume_offset_edges("w1", DT, reader).unwrap(), LEN as u64);
    assert_eq!(m.resume_offset("w1", DT, reader).unwrap(), 0);
}

fn drain<R: Read + Seek>(scan: &mut RawScan<R>) -> Vec<u8> {
    let mut all = Vec::new();
    loop {
        let window = scan.fill(1000).unwrap().to_vec();
        if window.is_empty() {
            return all;
        }
        scan.consume(window.len());
        all.extend_from_slice(&window);
    }
}

#[test]
fn a_scan_resumes_after_the_committed_prefix_without_reading_it_twice() {
    let data = lines(1, 500_000);
    let previous = checkpoint(&data, 200_000);
    let mut reader = Counting {
        inner: Cursor::new(&data),
        read: 0,
    };
    let mut scan = RawScan::open("w1", DT, Some(&previous), &mut reader).unwrap();
    assert_eq!((scan.position(), scan.restarted()), (200_000, false));
    // Before anything new is consumed the checkpoint is the old one.
    assert_eq!(scan.checkpoint().unwrap(), previous);
    assert_eq!(drain(&mut scan), data[200_000..]);
    assert_eq!(scan.checkpoint().unwrap(), checkpoint(&data, 500_000));
    drop(scan);
    assert_eq!(reader.read, 500_000);
}

#[test]
fn a_scan_checkpoints_at_the_newline_the_caller_chooses() {
    let data = lines(1, 300_000);
    let mut scan = RawScan::open("w1", DT, None, Cursor::new(&data)).unwrap();
    assert_eq!((scan.position(), scan.restarted()), (0, false));
    // A window holds at least what was asked for and keeps what is not consumed.
    let window = scan.fill(70_000).unwrap();
    assert!(window.len() >= 70_000);
    assert_eq!(window[..], data[..window.len()]);
    scan.consume(150);
    assert_eq!(scan.checkpoint(), Err(ManifestError::NotLineBoundary));
    scan.consume(50);
    assert_eq!(scan.position(), 200);
    assert_eq!(scan.checkpoint().unwrap(), checkpoint(&data, 200));
    let window = scan.fill(140_000).unwrap();
    assert!(window.len() >= 140_000);
    assert_eq!(window[..], data[200..200 + window.len()]);
    // Larger than 128 KiB in one step, then in small steps.
    scan.consume(139_900);
    assert_eq!(scan.checkpoint().unwrap(), checkpoint(&data, 140_100));
    scan.fill(100).unwrap();
    scan.consume(100);
    assert_eq!(scan.checkpoint().unwrap(), checkpoint(&data, 140_200));
    // Consuming more than is buffered consumes what is buffered.
    let buffered = scan.fill(1).unwrap().len() as u64;
    scan.consume(usize::MAX);
    assert_eq!(scan.position(), 140_200 + buffered);
}

#[test]
fn a_scan_restarts_at_zero_when_the_prefix_no_longer_matches_and_says_so() {
    let old = lines(1, 200_000);
    let previous = checkpoint(&old, 200_000);
    let mut middle = old.clone();
    middle[100_000] ^= 1;
    // Changed in the middle, rotated, and truncated.
    for new in [middle, lines(2, 300_000), lines(1, 1_000)] {
        let mut scan = RawScan::open("w1", DT, Some(&previous), Cursor::new(&new)).unwrap();
        assert_eq!((scan.position(), scan.restarted()), (0, true));
        assert_eq!(drain(&mut scan), new);
        assert_eq!(
            scan.checkpoint().unwrap(),
            checkpoint(&new, new.len() as u64)
        );
    }
}

#[test]
fn manifest_errors_become_the_core_codes() {
    use astrolab::Error;
    let cases = [
        (ManifestError::Locked, "compaction_locked", None),
        (ManifestError::Corrupt, "manifest_corrupt", Some("corrupt")),
        (
            ManifestError::VersionUnsupported,
            "manifest_corrupt",
            Some("version_unsupported"),
        ),
        (
            ManifestError::TooLarge,
            "manifest_corrupt",
            Some("too_large"),
        ),
        (ManifestError::Invalid, "io_error", None),
        (ManifestError::NotLineBoundary, "io_error", None),
        (
            ManifestError::Refused(PathRefusal::Symlink),
            "path_refused",
            Some("symlink"),
        ),
        (
            ManifestError::Io(IoKind::PermissionDenied),
            "io_error",
            None,
        ),
    ];
    for (from, code, reason) in cases {
        let error = Error::from(from.clone());
        assert_eq!(error.code(), code, "{from:?}");
        let value = serde_json::to_value(&error).unwrap();
        assert_eq!(value["code"], code);
        if let Some(reason) = reason {
            assert_eq!(value["details"]["reason"], reason);
        }
        if matches!(code, "io_error" | "path_refused") {
            assert_eq!(value["details"]["source"], "events", "{from:?}");
        }
    }
    assert_eq!(
        serde_json::to_value(Error::from(ManifestError::Io(IoKind::PermissionDenied))).unwrap()["details"]
            ["kind"],
        "permission_denied"
    );
}

#[test]
fn oversize_lines_are_never_more_than_the_skipped_lines() {
    let with = |skipped_lines, oversize_lines| {
        let mut m = Manifest::default();
        m.parts.push(Part {
            skipped_lines,
            oversize_lines,
            ..part("a.parquet", 1)
        });
        m
    };
    let tmp = Tmp::new("oversize");
    let lock = Compaction::begin(&tmp.root()).unwrap();
    // All of them oversize is allowed; so is none, and some.
    for (skipped, oversize) in [(3, 3), (3, 0), (3, 2), (0, 0)] {
        lock.commit(&with(skipped, oversize)).unwrap();
        assert_eq!(lock.load().unwrap(), with(skipped, oversize));
    }
    for (skipped, oversize) in [(0, 1), (3, 4)] {
        assert_eq!(
            lock.commit(&with(skipped, oversize)),
            Err(ManifestError::Invalid),
            "{skipped} {oversize}"
        );
    }
    assert_eq!(lock.load().unwrap(), with(0, 0));

    let text = fs::read_to_string(file(&tmp.root())).unwrap();
    let bad = text.replace(r#""oversize_lines":0"#, r#""oversize_lines":1"#);
    assert_ne!(bad, text);
    fs::write(file(&tmp.root()), bad).unwrap();
    assert_eq!(Manifest::load(&tmp.root()), Err(ManifestError::Corrupt));
}

#[test]
fn the_first_seen_entry_is_committed_and_validated_like_a_part_name() {
    let with = |name: &str| {
        let mut m = sample(1);
        m.first_seen = Some(FirstSeen {
            name: name.into(),
            rows: 3,
        });
        m
    };
    let tmp = Tmp::new("first-seen");
    let lock = Compaction::begin(&tmp.root()).unwrap();
    let good = with("first_seen-0123.parquet");
    lock.commit(&good).unwrap();
    assert_eq!(lock.load().unwrap(), good);
    let long = format!("{}.parquet", "a".repeat(248));
    for bad in [
        "",
        "a",
        ".a.parquet",
        "../a.parquet",
        "a/b.parquet",
        "a b.parquet",
        "é.parquet",
        long.as_str(),
    ] {
        assert_eq!(
            lock.commit(&with(bad)),
            Err(ManifestError::Invalid),
            "{bad}"
        );
    }
    assert_eq!(lock.load().unwrap(), good);

    let text = fs::read_to_string(file(&tmp.root())).unwrap();
    let entry = r#""first_seen":{"name":"first_seen-0123.parquet","rows":3}"#;
    assert!(text.contains(entry), "{text}");
    for bad in [
        r#""first_seen":{"name":"../a.parquet","rows":3}"#,
        r#""first_seen":{"name":"a.parquet"}"#,
        r#""first_seen":{"rows":3}"#,
        r#""first_seen":{"name":"a.parquet","rows":-1}"#,
        r#""first_seen":{"name":"a.parquet","rows":3,"x":1}"#,
        r#""first_seen":"a.parquet""#,
    ] {
        fs::write(file(&tmp.root()), text.replace(entry, bad)).unwrap();
        assert_eq!(
            Manifest::load(&tmp.root()),
            Err(ManifestError::Corrupt),
            "{bad}"
        );
    }
    fs::write(
        file(&tmp.root()),
        text.replace(entry, r#""first_seen":null"#),
    )
    .unwrap();
    assert_eq!(Manifest::load(&tmp.root()).unwrap(), sample(1));
}

#[test]
fn a_manifest_of_megabytes_is_committed_and_read_back() {
    let tmp = Tmp::new("large");
    let mut manifest = Manifest::default();
    for i in 0..20_000 {
        manifest
            .parts
            .push(part(&format!("part-w1-{i}-{}.parquet", i + 1), 1));
    }
    let lock = Compaction::begin(&tmp.root()).unwrap();
    lock.commit(&manifest).unwrap();
    assert!(fs::metadata(file(&tmp.root())).unwrap().len() > 2 << 20);
    assert_eq!(Manifest::load(&tmp.root()).unwrap(), manifest);
}

#[test]
fn what_prune_has_not_written_is_absent_from_the_file() {
    let tmp = Tmp::new("unpruned");
    let lock = Compaction::begin(&tmp.root()).unwrap();
    lock.commit(&sample(1)).unwrap();
    let text = fs::read_to_string(file(&tmp.root())).unwrap();
    for key in ["deletions", "deleted", "pruned_before"] {
        assert!(!text.contains(key), "{key}: {text}");
    }
}

#[test]
fn a_record_of_a_deletion_is_about_one_writer_and_one_day() {
    let id = |writer: &str, dt: &str| RawId {
        writer_id: writer.into(),
        dt: dt.into(),
    };
    let other = "2026-12-05";
    let mut manifest = Manifest::default();
    manifest.deleted = vec![id("w1", DT), id("w1", other), id("w2", DT), id("w2", other)];
    assert!(manifest.was_deleted("w1", DT));
    manifest.deleted.remove(0);
    for (writer, dt, expected) in [("w1", DT, false), ("w1", other, true), ("w2", DT, true)] {
        assert_eq!(manifest.was_deleted(writer, dt), expected, "{writer} {dt}");
    }
    // The file exists again: its record goes, and no other.
    manifest.deleted.insert(0, id("w1", DT));
    manifest.set_raw(checkpoint(b"abc\n", 4));
    assert_eq!(
        manifest.deleted,
        [id("w1", other), id("w2", DT), id("w2", other)]
    );
}

#[test]
fn a_consume_past_the_window_takes_what_is_there() {
    let data = b"ab\ncd\n";
    let mut scan = RawScan::open("w1", DT, None, Cursor::new(data.as_slice())).unwrap();
    assert_eq!(scan.fill(data.len()).unwrap(), data);
    scan.consume(3);
    scan.consume(100);
    assert_eq!(scan.position(), 6);
}

#[test]
fn each_error_says_what_it_is_and_an_io_kind_survives_conversion() {
    let all = [
        ManifestError::Locked,
        ManifestError::Corrupt,
        ManifestError::VersionUnsupported,
        ManifestError::TooLarge,
        ManifestError::Invalid,
        ManifestError::NotLineBoundary,
        ManifestError::Refused(PathRefusal::Symlink),
        ManifestError::Io(IoKind::NotFound),
    ];
    let said: std::collections::BTreeSet<String> = all.iter().map(ToString::to_string).collect();
    assert_eq!(said.len(), all.len());
    assert!(!said.contains(""));
    let core = astrolab::Error::IoError {
        source: astrolab::spec::Ident::new("events").unwrap(),
        kind: IoKind::NotFound,
    };
    assert_eq!(
        ManifestError::from(core),
        ManifestError::Io(IoKind::NotFound)
    );
}

#[test]
fn a_reader_gives_up_after_sixteen_looks_at_a_file_that_keeps_changing() {
    let tmp = Tmp::new("churn");
    let lock = Compaction::begin(&tmp.root()).unwrap();
    lock.commit(&sample(1)).unwrap();
    let mut looks = 0;
    let seen = Manifest::load_with_hook(&tmp.root(), &mut || {
        looks += 1;
        // Stops at last, so that a reader without a bound ends too.
        if looks < 100 {
            lock.commit(&sample(looks)).unwrap();
        }
    });
    assert_eq!(
        seen,
        Err(ManifestError::Refused(PathRefusal::IdentityChanged))
    );
    assert_eq!(looks, 16);
}

#[test]
fn a_deletion_record_needs_both_a_real_day_and_a_real_writer() {
    let tmp = Tmp::new("bad-deletion");
    let lock = Compaction::begin(&tmp.root()).unwrap();
    for (writer_id, dt) in [("w1", "2026-13-04"), ("../w1", DT)] {
        let mut bad = sample(1);
        bad.deleted.push(RawId {
            writer_id: writer_id.into(),
            dt: dt.into(),
        });
        assert_eq!(
            lock.commit(&bad),
            Err(ManifestError::Invalid),
            "{writer_id} {dt}"
        );
    }
}

/// A valid manifest that is written as exactly `bytes` bytes.
fn of_size(bytes: u64) -> Manifest {
    let entry = |i: usize, len: usize| part(&format!("{i:0width$}.parquet", width = len - 8), 1);
    let size = |m: &Manifest| serde_json::to_vec(m).unwrap().len() as u64;
    let mut manifest = Manifest::default();
    let empty = size(&manifest);
    manifest.parts.push(entry(0, 255));
    let one = size(&manifest);
    manifest.parts.push(entry(1, 255));
    let each = size(&manifest) - one;
    assert!(one > empty);
    let more = (bytes - one) / each - 2;
    manifest
        .parts
        .extend((1..more as usize).map(|i| entry(i + 1, 255)));
    // Two or three shorter names make up the rest.
    let overhead = each - 255;
    let mut left = bytes - size(&manifest);
    let mut i = manifest.parts.len();
    while left > 0 {
        let len = if left <= overhead + 255 {
            left - overhead
        } else {
            (left - 2 * overhead - 20).min(255)
        };
        manifest.parts.push(entry(i, len as usize));
        left -= overhead + len;
        i += 1;
    }
    assert_eq!(size(&manifest), bytes);
    manifest
}

#[test]
fn a_manifest_of_exactly_the_size_limit_is_committed_and_read() {
    let tmp = Tmp::new("limit");
    let lock = Compaction::begin(&tmp.root()).unwrap();
    let mut manifest = of_size(MAX_MANIFEST_BYTES);
    lock.commit(&manifest).unwrap();
    assert_eq!(
        fs::metadata(file(&tmp.root())).unwrap().len(),
        MAX_MANIFEST_BYTES
    );
    assert_eq!(Manifest::load(&tmp.root()).unwrap(), manifest);
    manifest.parts[0].rows = 10;
    assert_eq!(lock.commit(&manifest), Err(ManifestError::TooLarge));
}

#[test]
fn a_missing_root_is_made_with_its_parents() {
    let tmp = Tmp::new("nested");
    let root = tmp.0.join("a/b/storage");
    let _lock = Compaction::begin(&root).unwrap();
    for dir in ["a", "a/b", "a/b/storage"] {
        let mode = fs::metadata(tmp.0.join(dir)).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o750, "{dir}");
    }
}

#[test]
fn a_root_that_cannot_be_made_says_why() {
    // Something already there, here a link to nothing, is for containment to report.
    let tmp = Tmp::new("root-is-a-link");
    symlink(tmp.0.join("nowhere"), tmp.root()).unwrap();
    let error = Compaction::begin(&tmp.root()).unwrap_err();
    assert_eq!(error, ManifestError::Io(IoKind::NotFound));

    let tmp = Tmp::new("root-denied");
    let closed = tmp.0.join("closed");
    fs::create_dir(&closed).unwrap();
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o500)).unwrap();
    let error = Compaction::begin(&closed.join("storage")).unwrap_err();
    assert_eq!(error, ManifestError::Io(IoKind::PermissionDenied));
}
