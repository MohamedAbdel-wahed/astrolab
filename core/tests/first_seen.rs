//! The first-seen index: the earliest timestamp per (event, identity field, value), built in
//! bounded memory, immutable, read row group by row group.
#![cfg(unix)]
use astrolab::{
    Error,
    compact::{
        first_seen::{IdentityField, IndexBuilder, Step, lookup, orphans},
        manifest::{FirstSeen, Manifest},
    },
    error::{IoKind, PathRefusal},
    parsers::ndjson::EventRecord,
    timestamp::Timestamp,
};
use proptest::prelude::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Seek, SeekFrom, Write},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU32, Ordering},
};

static COUNTER: AtomicU32 = AtomicU32::new(0);
struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let raw = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("first-seen-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&raw);
        fs::create_dir_all(&raw).unwrap();
        Self(fs::canonicalize(raw).unwrap())
    }
    fn root(&self) -> &Path {
        &self.0
    }
    fn index(&self, entry: &FirstSeen) -> PathBuf {
        self.0.join("indexes").join(&entry.name)
    }
    fn files(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.0.join("indexes"))
            .map(|dir| {
                dir.map(|e| e.unwrap().file_name().into_string().unwrap())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn at(micros: i64) -> Timestamp {
    let text = chrono::DateTime::from_timestamp_micros(micros)
        .unwrap()
        .format("%Y-%m-%dT%H:%M:%S%.6fZ")
        .to_string();
    Timestamp::parse(&text).unwrap()
}

fn record(event: &str, field: IdentityField, value: &str, micros: i64) -> EventRecord {
    let mut r = EventRecord {
        ts: at(micros),
        event: event.into(),
        user_id: None,
        session_id: None,
        anon_id: None,
        writer_id: None,
        ingest_seq: None,
        props: Default::default(),
    };
    let slot = match field {
        IdentityField::UserId => &mut r.user_id,
        IdentityField::SessionId => &mut r.session_id,
        IdentityField::AnonId => &mut r.anon_id,
    };
    *slot = Some(value.into());
    r
}

fn user(value: &str, micros: i64) -> EventRecord {
    record("signup", IdentityField::UserId, value, micros)
}

fn build(
    root: &Path,
    previous: Option<&FirstSeen>,
    limit: usize,
    records: &[EventRecord],
) -> Result<Option<FirstSeen>, Error> {
    let mut builder = IndexBuilder::new(root, previous, limit);
    for r in records {
        builder.add(r)?;
    }
    builder.finish()
}

fn set(values: &[&str]) -> BTreeSet<String> {
    values.iter().map(|v| (*v).to_owned()).collect()
}

/// The found values with their microseconds.
fn get(
    root: &Path,
    index: &FirstSeen,
    event: &str,
    field: IdentityField,
    values: &[&str],
) -> Result<BTreeMap<String, i64>, Error> {
    let values = set(values);
    let found = lookup(root, index, event, field, &values, &mut || Ok(()))?.found;
    Ok(found
        .into_iter()
        .map(|(v, ts)| (v.to_owned(), ts.micros()))
        .collect())
}

fn map(entries: &[(&str, i64)]) -> BTreeMap<String, i64> {
    entries.iter().map(|(v, t)| ((*v).to_owned(), *t)).collect()
}

fn io_error(kind: IoKind) -> Error {
    Error::IoError {
        source: astrolab::spec::Ident::new("events").unwrap(),
        kind,
    }
}

const UID: IdentityField = IdentityField::UserId;

#[test]
fn the_identity_fields_are_the_three_reserved_columns() {
    for name in ["user_id", "session_id", "anon_id"] {
        assert_eq!(IdentityField::from_name(name).unwrap().name(), name);
    }
    assert_eq!(IdentityField::from_name("account_id"), None);
}

#[test]
fn the_minimum_wins_in_any_order_and_across_builds() {
    for limit in [0, 1 << 20] {
        let tmp = Tmp::new("minimum");
        let first = build(
            tmp.root(),
            None,
            limit,
            &[user("a", 50), user("a", 10), user("a", 30), user("b", 7)],
        )
        .unwrap()
        .unwrap();
        assert_eq!(first.rows, 2);
        let second = build(
            tmp.root(),
            Some(&first),
            limit,
            &[user("a", 20), user("b", 5), user("c", 90)],
        )
        .unwrap()
        .unwrap();
        assert_eq!(second.rows, 3);
        assert_ne!(first.name, second.name);
        assert_eq!(
            get(tmp.root(), &second, "signup", UID, &["a", "b", "c", "d"]).unwrap(),
            map(&[("a", 10), ("b", 5), ("c", 90)])
        );
        // The previous file is untouched and the runs are gone.
        assert_eq!(
            get(tmp.root(), &first, "signup", UID, &["a", "b"]).unwrap(),
            map(&[("a", 10), ("b", 7)])
        );
        let mut expected = vec![first.name.clone(), second.name.clone()];
        expected.sort();
        assert_eq!(tmp.files(), expected);
    }
}

#[test]
fn nothing_new_returns_the_previous_entry_and_writes_nothing() {
    let tmp = Tmp::new("nothing");
    assert_eq!(build(tmp.root(), None, 1 << 20, &[]).unwrap(), None);
    // Records without any identity are nothing new either.
    let mut anonymous = user("a", 1);
    anonymous.user_id = None;
    assert_eq!(
        build(tmp.root(), None, 0, std::slice::from_ref(&anonymous)).unwrap(),
        None
    );
    assert!(!tmp.root().join("indexes").exists());

    let first = build(tmp.root(), None, 1 << 20, &[user("a", 1)])
        .unwrap()
        .unwrap();
    let modified = |p: &Path| fs::metadata(p).unwrap().modified().unwrap();
    let before = modified(&tmp.index(&first));
    for records in [vec![], vec![anonymous], vec![user("a", 9)]] {
        for limit in [0, 1 << 20] {
            assert_eq!(
                build(tmp.root(), Some(&first), limit, &records).unwrap(),
                Some(first.clone())
            );
            assert_eq!(tmp.files(), std::slice::from_ref(&first.name));
            assert_eq!(modified(&tmp.index(&first)), before);
        }
    }
}

#[test]
fn odd_values_stay_exact_and_apart() {
    let long = "x".repeat(3 * 1024 * 1024);
    let long_too = format!("{long}y");
    let values = ["", "é", "e\u{301}", "😀", "a\0b", "a\nb", &long, &long_too];
    let mut records: Vec<_> = values
        .iter()
        .enumerate()
        .map(|(i, v)| user(v, i as i64))
        .collect();
    // The same value under another field and under another event.
    records.push(record("signup", IdentityField::SessionId, "é", 100));
    records.push(record("signup", IdentityField::AnonId, "é", 200));
    records.push(record("login", UID, "é", 300));
    // Before 1970, and a null identity next to a set one.
    records.push(user("old", -1_000_000_000_000_001));
    let mut two = user("two", 4);
    two.anon_id = Some("two-anon".into());
    records.push(two);
    for limit in [0, 1 << 30] {
        let tmp = Tmp::new("odd");
        let index = build(tmp.root(), None, limit, &records).unwrap().unwrap();
        assert_eq!(index.rows, values.len() as u64 + 6);
        let mut expected: BTreeMap<String, i64> = values
            .iter()
            .enumerate()
            .map(|(i, v)| ((*v).to_owned(), i as i64))
            .collect();
        expected.insert("old".into(), -1_000_000_000_000_001);
        let mut asked: Vec<&str> = values.to_vec();
        asked.extend(["old", "two-anon", "x"]);
        assert_eq!(
            get(tmp.root(), &index, "signup", UID, &asked).unwrap(),
            expected
        );
        for (event, field, ts) in [
            ("signup", IdentityField::SessionId, 100),
            ("signup", IdentityField::AnonId, 200),
            ("login", UID, 300),
        ] {
            assert_eq!(
                get(tmp.root(), &index, event, field, &["é"]).unwrap(),
                map(&[("é", ts)])
            );
        }
        assert_eq!(
            get(
                tmp.root(),
                &index,
                "signup",
                IdentityField::AnonId,
                &["two-anon", "two"]
            )
            .unwrap(),
            map(&[("two-anon", 4)])
        );
        assert_eq!(
            get(tmp.root(), &index, "logout", UID, &["é"]).unwrap(),
            map(&[])
        );
        // A long value fills a row group by itself, so the file has several.
        let asked = set(&[""]);
        let found = lookup(tmp.root(), &index, "signup", UID, &asked, &mut || Ok(())).unwrap();
        assert!(found.row_groups >= 3, "{}", found.row_groups);
        assert_eq!(found.row_groups_read, 1);
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 32,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]
    #[test]
    fn it_agrees_with_a_btreemap(
        generations in prop::collection::vec(
            prop::collection::vec(
                ("[ab]", 0usize..3, "[a-cé😀]{0,3}", -5_000_000i64..5_000_000),
                0..120,
            ),
            1..5,
        ),
        limit in 0usize..1500,
    ) {
        let fields = [UID, IdentityField::SessionId, IdentityField::AnonId];
        let tmp = Tmp::new("property");
        let mut model: BTreeMap<(String, IdentityField), BTreeMap<String, i64>> = BTreeMap::new();
        let mut index = None;
        for generation in generations {
            let records: Vec<_> = generation
                .iter()
                .map(|(event, f, value, ts)| record(event, fields[*f], value, *ts))
                .collect();
            for (event, f, value, ts) in generation {
                let held = model
                    .entry((event, fields[f]))
                    .or_default()
                    .entry(value)
                    .or_insert(ts);
                *held = (*held).min(ts);
            }
            index = build(tmp.root(), index.as_ref(), limit, &records).unwrap();
            let Some(index) = &index else {
                prop_assert!(model.is_empty());
                continue;
            };
            prop_assert_eq!(index.rows, model.values().map(|m| m.len() as u64).sum::<u64>());
            for ((event, field), expected) in &model {
                let mut asked: Vec<&str> = expected.keys().map(String::as_str).collect();
                asked.push("zz");
                prop_assert_eq!(&get(tmp.root(), index, event, *field, &asked).unwrap(), expected);
            }
        }
        // No run or temporary file is left behind.
        prop_assert!(tmp.files().iter().all(|n| n.ends_with(".parquet")));
    }
}

#[test]
fn an_interruption_at_any_step_leaves_the_previous_index_and_only_orphans() {
    let steps = [
        Step::Spill,
        Step::CreateTemp,
        Step::WriteTemp,
        Step::SyncTemp,
        Step::Rename,
        Step::SyncDir,
    ];
    for crash_at in steps {
        let tmp = Tmp::new("interrupt");
        let first = build(tmp.root(), None, 1 << 20, &[user("a", 10)])
            .unwrap()
            .unwrap();
        let mut manifest = Manifest::default();
        manifest.first_seen = Some(first.clone());
        let mut seen = false;
        let mut hook = |step: Step| {
            if step == crash_at {
                seen = true;
                Err(io::Error::from(io::ErrorKind::Interrupted))
            } else {
                Ok(())
            }
        };
        let result = (|| -> Result<Option<FirstSeen>, Error> {
            let mut builder = IndexBuilder::new(tmp.root(), Some(&first), 200);
            for r in [user("a", 1), user("b", 2), user("c", 3)] {
                builder.add_with_hook(&r, &mut hook)?;
            }
            builder.finish_with_hook(&mut hook)
        })();
        assert!(seen, "{crash_at:?}");
        assert_eq!(result, Err(io_error(IoKind::Interrupted)), "{crash_at:?}");
        assert_eq!(
            get(tmp.root(), &first, "signup", UID, &["a", "b"]).unwrap(),
            map(&[("a", 10)]),
            "{crash_at:?}"
        );
        // Everything but the listed file is an orphan of ours.
        let left = orphans(tmp.root(), &manifest).unwrap();
        let mut others = tmp.files();
        others.retain(|n| *n != first.name);
        assert_eq!(left, others, "{crash_at:?}");
        assert_eq!(left.is_empty(), crash_at == Step::Spill, "{crash_at:?}");
        for name in left {
            fs::remove_file(tmp.root().join("indexes").join(name)).unwrap();
        }
        let next = build(tmp.root(), Some(&first), 200, &[user("a", 1), user("b", 2)])
            .unwrap()
            .unwrap();
        assert_eq!(
            get(tmp.root(), &next, "signup", UID, &["a", "b"]).unwrap(),
            map(&[("a", 1), ("b", 2)])
        );
    }
}

#[test]
fn a_crash_between_runs_leaves_them_as_orphans() {
    let tmp = Tmp::new("runs");
    let mut builder = IndexBuilder::new(tmp.root(), None, 0);
    builder.add(&user("a", 1)).unwrap();
    builder.add(&user("b", 2)).unwrap();
    assert_eq!(
        builder.add_with_hook(&user("c", 3), &mut |_| Err(
            io::ErrorKind::Interrupted.into()
        )),
        Err(io_error(IoKind::Interrupted))
    );
    drop(builder);
    let left = orphans(tmp.root(), &Manifest::default()).unwrap();
    assert_eq!(left.len(), 2);
    assert_eq!(left, tmp.files());
}

#[test]
fn a_builder_that_failed_to_spill_cannot_finish() {
    // Its keys may be gone, so an index built from the rest would silently miss identities.
    let tmp = Tmp::new("failed");
    let mut builder = IndexBuilder::new(tmp.root(), None, 0);
    builder.add(&user("a", 1)).unwrap();
    let failed = io_error(IoKind::Interrupted);
    assert_eq!(
        builder.add_with_hook(&user("b", 2), &mut |_| Err(
            io::ErrorKind::Interrupted.into()
        )),
        Err(failed.clone())
    );
    assert_eq!(builder.add(&user("c", 3)), Err(failed.clone()));
    assert_eq!(builder.finish(), Err(failed));
}

#[test]
fn a_dropped_builder_removes_its_runs() {
    let tmp = Tmp::new("dropped");
    let mut builder = IndexBuilder::new(tmp.root(), None, 0);
    builder.add(&user("a", 1)).unwrap();
    assert_eq!(tmp.files().len(), 1);
    drop(builder);
    assert_eq!(tmp.files(), [""; 0]);
}

#[test]
fn many_runs_are_folded_together() {
    let tmp = Tmp::new("fold");
    let mut builder = IndexBuilder::new(tmp.root(), None, 0);
    for i in 0..200 {
        builder
            .add(&user(&format!("u{:03}", i % 150), 1000 - i))
            .unwrap();
        assert!(tmp.files().len() < 32, "{}", tmp.files().len());
    }
    let index = builder.finish().unwrap().unwrap();
    assert_eq!(index.rows, 150);
    assert_eq!(tmp.files(), std::slice::from_ref(&index.name));
    assert_eq!(
        get(tmp.root(), &index, "signup", UID, &["u000", "u149"]).unwrap(),
        map(&[("u000", 850), ("u149", 851)])
    );
}

#[test]
fn orphans_are_our_unlisted_files_only() {
    let tmp = Tmp::new("orphans");
    assert_eq!(orphans(tmp.root(), &Manifest::default()).unwrap(), [""; 0]);
    let dir = tmp.root().join("indexes");
    fs::create_dir_all(&dir).unwrap();
    for name in [
        "first_seen-aa.parquet",
        "first_seen-bb.parquet",
        "first_seen-1-2.tmp",
        "first_seen-notes.txt",
        "other.parquet",
    ] {
        fs::write(dir.join(name), "x").unwrap();
    }
    let mut manifest = Manifest::default();
    manifest.first_seen = Some(FirstSeen {
        name: "first_seen-aa.parquet".into(),
        rows: 1,
    });
    assert_eq!(
        orphans(tmp.root(), &manifest).unwrap(),
        ["first_seen-1-2.tmp", "first_seen-bb.parquet"]
    );
}

/// Both readers of an index, the lookup and the next build, must refuse it.
fn refuses(tmp: &Tmp, entry: &FirstSeen, expected: &Error, what: &str) {
    assert_eq!(
        get(tmp.root(), entry, "signup", UID, &["a", "b", "c"]),
        Err(expected.clone()),
        "lookup: {what}"
    );
    assert_eq!(
        build(tmp.root(), Some(entry), 1 << 20, &[user("z", 1)]),
        Err(expected.clone()),
        "build: {what}"
    );
}

#[test]
fn a_missing_or_damaged_index_is_an_error_never_an_absent_identity() {
    let tmp = Tmp::new("damage");
    let records = [user("a", 1), user("b", 2), user("c", 3)];
    let index = build(tmp.root(), None, 1 << 20, &records).unwrap().unwrap();
    let file = tmp.index(&index);
    let good = fs::read(&file).unwrap();
    let damaged = io_error(IoKind::InvalidData);
    // The control: untouched, it reads.
    assert_eq!(
        get(tmp.root(), &index, "signup", UID, &["a", "b", "c"]).unwrap(),
        map(&[("a", 1), ("b", 2), ("c", 3)])
    );

    for at in 0..good.len() {
        let mut bad = good.clone();
        bad[at] ^= 1;
        fs::write(&file, &bad).unwrap();
        assert_eq!(
            get(tmp.root(), &index, "signup", UID, &["a", "b", "c"]),
            Err(damaged.clone()),
            "byte {at} of {}",
            good.len()
        );
    }
    for len in 0..good.len() {
        fs::write(&file, &good[..len]).unwrap();
        assert_eq!(
            get(tmp.root(), &index, "signup", UID, &["a"]),
            Err(damaged.clone()),
            "length {len}"
        );
    }
    fs::write(&file, [&good[..], b"x"].concat()).unwrap();
    refuses(&tmp, &index, &damaged, "appended to");

    // Another valid index under this one's name, and a wrong row count.
    let other = build(tmp.root(), None, 1 << 20, &[user("a", 9)])
        .unwrap()
        .unwrap();
    fs::copy(tmp.index(&other), &file).unwrap();
    refuses(&tmp, &index, &damaged, "swapped");
    fs::write(&file, &good).unwrap();
    let wrong = FirstSeen {
        rows: index.rows + 1,
        ..index.clone()
    };
    refuses(&tmp, &wrong, &damaged, "row count");

    fs::remove_file(&file).unwrap();
    refuses(&tmp, &index, &io_error(IoKind::NotFound), "removed");
    fs::remove_dir_all(tmp.root().join("indexes")).unwrap();
    assert_eq!(
        get(tmp.root(), &index, "signup", UID, &["a"]),
        Err(io_error(IoKind::NotFound))
    );
}

#[test]
fn symlinks_are_refused_and_their_targets_untouched() {
    let refused = |reason| Error::PathRefused {
        source: astrolab::spec::Ident::new("events").unwrap(),
        reason,
    };
    let tmp = Tmp::new("symlink");
    let index = build(tmp.root(), None, 1 << 20, &[user("a", 1)])
        .unwrap()
        .unwrap();
    let file = tmp.index(&index);
    let moved = tmp.root().join("indexes/moved");
    fs::rename(&file, &moved).unwrap();
    symlink(&moved, &file).unwrap();
    refuses(&tmp, &index, &refused(PathRefusal::Symlink), "file");

    // The directory itself.
    let outside = Tmp::new("symlink-target");
    let tmp = Tmp::new("symlink-dir");
    symlink(outside.root(), tmp.root().join("indexes")).unwrap();
    for limit in [0, 1 << 20] {
        assert_eq!(
            build(tmp.root(), None, limit, &[user("a", 1)]),
            Err(refused(PathRefusal::OutsideBase))
        );
    }
    assert_eq!(
        orphans(tmp.root(), &Manifest::default()),
        Err(refused(PathRefusal::OutsideBase))
    );
    assert_eq!(fs::read_dir(outside.root()).unwrap().count(), 0);
}

#[test]
fn the_check_runs_between_row_groups_and_its_error_stops_the_lookup() {
    let tmp = Tmp::new("cancel");
    let records: Vec<_> = (0..20_000).map(|i| user(&format!("u{i:05}"), i)).collect();
    let index = build(tmp.root(), None, 1 << 30, &records).unwrap().unwrap();
    let values = set(&["u00000", "u10000", "u19999"]);
    let mut calls = 0;
    let all = lookup(tmp.root(), &index, "signup", UID, &values, &mut || {
        calls += 1;
        Ok(())
    })
    .unwrap();
    assert_eq!((all.row_groups, all.row_groups_read), (3, 3));
    assert!(calls >= 3, "{calls}");
    for stop_at in 1..=calls {
        let mut n = 0;
        let result = lookup(tmp.root(), &index, "signup", UID, &values, &mut || {
            n += 1;
            if n == stop_at {
                Err(Error::Timeout)
            } else {
                Ok(())
            }
        });
        assert_eq!(result, Err(Error::Timeout), "{stop_at}");
        assert_eq!(n, stop_at);
    }
}

#[test]
fn a_million_keys_are_read_a_few_row_groups_at_a_time() {
    const KEYS: i64 = 1_000_000;
    let tmp = Tmp::new("million");
    let mut builder = IndexBuilder::new(tmp.root(), None, 32 << 20);
    let mut r = user("", 0);
    for i in 0..KEYS {
        r.user_id = Some(format!("user-{i:07}"));
        builder.add(&r).unwrap();
    }
    let index = builder.finish().unwrap().unwrap();
    assert_eq!(index.rows, KEYS as u64);

    let values = set(&["user-0000000", "user-0500000", "user-0999999", "nobody"]);
    let mut result = None;
    let memory = allocation_counter::measure(|| {
        result = Some(lookup(
            tmp.root(),
            &index,
            "signup",
            UID,
            &values,
            &mut || Ok(()),
        ));
    });
    let result = result.unwrap().unwrap();
    assert_eq!(result.found.len(), 3);
    assert!(result.row_groups >= 100, "{}", result.row_groups);
    assert_eq!(result.row_groups_read, 3);
    // Decoding happens on this thread, so it is counted; the whole index is over 30 MB decoded.
    assert!(
        (100_000..6_000_000).contains(&memory.bytes_max),
        "{}",
        memory.bytes_max
    );
}

/// Run by `modes_hold_under_a_strict_umask` in a child process with `umask 077`.
#[test]
#[ignore = "needs the umask its caller sets"]
fn child_builds_under_the_umask() {
    let Ok(root) = std::env::var("ASTROLAB_UMASK_ROOT") else {
        return;
    };
    let root = Path::new(&root);
    let index = build(root, None, 0, &[user("a", 1)]).unwrap().unwrap();
    let mode = |p: PathBuf| fs::metadata(p).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode(root.join("indexes")), 0o750);
    assert_eq!(mode(root.join("indexes").join(index.name)), 0o640);
    let mut builder = IndexBuilder::new(root, None, 0);
    builder.add(&user("b", 1)).unwrap();
    let run = orphans(root, &Manifest::default()).unwrap();
    let run = run.iter().find(|n| n.ends_with(".tmp")).unwrap();
    assert_eq!(mode(root.join("indexes").join(run)), 0o640);
}

#[test]
fn modes_hold_under_a_strict_umask() {
    let tmp = Tmp::new("umask");
    let status = Command::new("sh")
        .args(["-c", r#"umask 077 && exec "$0" "$@""#])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", "child_builds_under_the_umask", "--ignored"])
        .env("ASTROLAB_UMASK_ROOT", tmp.root())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&status.stdout).into_owned();
    assert!(status.status.success(), "{text}");
    assert!(text.contains("1 passed"), "{text}");
}

#[test]
fn a_few_keys_are_one_row_group_and_only_a_group_that_may_hold_them_is_read() {
    let tmp = Tmp::new("one-group");
    let index = build(
        tmp.root(),
        None,
        1 << 20,
        &[user("a", 1), user("b", 2), user("c", 3)],
    )
    .unwrap()
    .unwrap();
    let read = |event: &str| {
        let values = set(&["b"]);
        let found = lookup(tmp.root(), &index, event, UID, &values, &mut || Ok(())).unwrap();
        (found.row_groups, found.row_groups_read, found.found.len())
    };
    assert_eq!(read("signup"), (1, 1, 1));
    // Before and after every key the group holds.
    assert_eq!(read("aaa"), (1, 0, 0));
    assert_eq!(read("zzz"), (1, 0, 0));
}

#[test]
fn a_row_group_is_sized_by_the_bytes_of_its_event_names_and_values() {
    let tmp = Tmp::new("bytes");
    // 500 keys of 1,030 bytes are under the 1 MiB at which a group closes.
    let records: Vec<_> = (0..500).map(|i| user(&format!("{i:01024}"), i)).collect();
    let index = build(tmp.root(), None, 1 << 30, &records).unwrap().unwrap();
    let values = set(&["x"]);
    let found = lookup(tmp.root(), &index, "signup", UID, &values, &mut || Ok(())).unwrap();
    assert_eq!(found.row_groups, 1);
}

#[test]
fn keys_within_the_memory_limit_are_not_spilled_and_debug_shows_counts_only() {
    let tmp = Tmp::new("unspilled");
    // Each costs its 10 bytes of strings and 112.
    let mut builder = IndexBuilder::new(tmp.root(), None, 20_000);
    for i in 0..100 {
        builder.add(&user(&format!("u{i:03}"), i)).unwrap();
    }
    assert_eq!(tmp.files(), Vec::<String>::new());
    let shown = format!("{builder:?}");
    assert!(shown.contains("keys: 100"), "{shown}");
    assert!(shown.contains("runs: 0"), "{shown}");
    assert!(!shown.contains("u000"), "{shown}");
}

#[test]
fn a_build_that_fails_leaves_no_file_of_its_own() {
    let tmp = Tmp::new("failed-build");
    let index = build(tmp.root(), None, 1 << 20, &[user("a", 1)])
        .unwrap()
        .unwrap();
    let mut builder = IndexBuilder::new(tmp.root(), Some(&index), 1 << 20);
    builder.add(&user("b", 2)).unwrap();
    // Damaged once the previous index is open, so that the error is met while writing.
    let result = builder.finish_with_hook(&mut |step| {
        if step == Step::CreateTemp {
            let mut bytes = fs::read(tmp.index(&index))?;
            bytes[10] ^= 1;
            fs::write(tmp.index(&index), bytes)?;
        }
        Ok(())
    });
    assert!(result.is_err());
    assert_eq!(tmp.files(), std::slice::from_ref(&index.name));
}

#[test]
fn a_footer_marker_with_no_room_for_its_value_is_damage_and_not_a_panic() {
    let tmp = Tmp::new("short-footer");
    let index = build(tmp.root(), None, 1 << 20, &[user("a", 1)])
        .unwrap()
        .unwrap();
    // Enough before the markers that only the room after each one is short.
    let mut footer = vec![b' '; 200];
    footer.extend_from_slice(b"astrolab-fs1-sum:astrolab-fs1-dir:");
    let mut bytes = b"PAR1".to_vec();
    bytes.extend_from_slice(&footer);
    bytes.extend_from_slice(&u32::try_from(footer.len()).unwrap().to_le_bytes());
    bytes.extend_from_slice(b"PAR1");
    fs::write(tmp.index(&index), bytes).unwrap();
    assert!(get(tmp.root(), &index, "signup", UID, &["a"]).is_err());
}

#[test]
fn a_footer_longer_than_64_mib_is_refused_without_being_read() {
    let tmp = Tmp::new("huge-footer");
    let index = build(tmp.root(), None, 1 << 20, &[user("a", 1)])
        .unwrap()
        .unwrap();
    let size: u32 = (64 << 20) + 1;
    let mut file = fs::File::create(tmp.index(&index)).unwrap();
    // A sparse file: only its last eight bytes are written.
    file.seek(SeekFrom::Start(u64::from(size))).unwrap();
    file.write_all(&size.to_le_bytes()).unwrap();
    file.write_all(b"PAR1").unwrap();
    drop(file);
    let mut result = None;
    let memory = allocation_counter::measure(|| {
        result = Some(get(tmp.root(), &index, "signup", UID, &["a"]));
    });
    assert!(result.unwrap().is_err());
    assert!(memory.bytes_max < 1 << 20, "{}", memory.bytes_max);
}

#[cfg(target_os = "linux")]
#[test]
fn what_a_build_holds_open_in_indexes_is_not_inherited_and_follows_no_symlink() {
    let tmp = Tmp::new("flags");
    let dir = tmp.root().join("indexes");
    let wanted = (rustix::fs::OFlags::CLOEXEC | rustix::fs::OFlags::NOFOLLOW).bits();
    let mut seen = Vec::new();
    let mut builder = IndexBuilder::new(tmp.root(), None, 1 << 20);
    builder.add(&user("a", 1)).unwrap();
    builder
        .finish_with_hook(&mut |step| {
            if step == Step::SyncTemp {
                for entry in fs::read_dir("/proc/self/fd")? {
                    let entry = entry?;
                    if fs::read_link(entry.path()).is_ok_and(|target| target == dir) {
                        let info = Path::new("/proc/self/fdinfo").join(entry.file_name());
                        let info = fs::read_to_string(info)?;
                        let flags = info.lines().find_map(|l| l.strip_prefix("flags:")).unwrap();
                        seen.push(u32::from_str_radix(flags.trim(), 8).unwrap());
                    }
                }
            }
            Ok(())
        })
        .unwrap();
    assert!(!seen.is_empty());
    for flags in seen {
        assert_eq!(flags & wanted, wanted, "{flags:o}");
    }
}
