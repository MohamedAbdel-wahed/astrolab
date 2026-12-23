//! The compaction manifest: the single commit point. Crash points, corruption, rotation,
//! exclusivity, containment and permissions.
#![cfg(unix)]
use astrolab::{
    compact::manifest::{
        Compaction, MAX_MANIFEST_BYTES, Manifest, ManifestError, Part, RawCheckpoint, Step,
    },
    error::{IoKind, PathRefusal},
};
use std::{
    fs,
    io::{self, Cursor},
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
        rows,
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
        format!(r#"{{"writer_id":"{w}","dt":"{dt}","offset":{offset},"sha256":"{h}"}}"#)
    };
    let part = |dt: &str, name: &str| format!(r#"{{"dt":"{dt}","name":"{name}","rows":1}}"#);
    let doc =
        |parts: &str, raw: &str| format!(r#"{{"version":1,"parts":[{parts}],"raw":[{raw}]}}"#);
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
        r#"{"version":1,"parts":[],"raw":[],"extra":0}"#.into(),
        r#"{"version":1,"version":1,"parts":[],"raw":[]}"#.into(),
        format!("{}x", doc("", "")),
        doc(
            r#"{"dt":"2026-12-04","name":"a.parquet","rows":1,"x":1}"#,
            "",
        ),
        doc(r#"{"dt":"2026-12-04","name":"a.parquet","rows":-1}"#, ""),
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
