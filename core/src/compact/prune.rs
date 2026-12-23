//! Prune: the only operation that deletes data. When in doubt it keeps the file and counts it.
//!
//! A day `dt` has expired when `dt < today - retention_days`, `today` being the UTC date of the
//! injected clock. File times are never looked at.
//!
//! # Raw files, past `retention_days_raw`
//!
//! `events-<writer_id>.ndjson` is deleted only if **all** of these hold: the manifest has a
//! checkpoint for it; that checkpoint's offset is the file's length; the file's whole content has
//! the checkpoint's hash; and every listed part of that day and writer is on disk, decodes to its
//! listed rows, and one of them ends at the offset. Everything else is kept and counted in
//! `raw_kept`: data that was never compacted is never deleted, however old.
//!
//! A late event can be appended at any moment, so the writer's ingest lock is held while the file
//! is compared with what was verified (same inode, length and times) and unlinked. The lock is
//! not waited for: a busy writer is skipped and counted. The content is hashed before the lock is
//! taken, so that ingest is never held up by a long read.
//!
//! Order: the manifest is committed naming what is about to be removed ([`Manifest::deleted`]);
//! each file is unlinked and its directory `fsync`ed; **then** a second commit drops their
//! checkpoints. A checkpoint left behind by a crash is harmless.
//!
//! # Parts, past `retention_days_parquet`
//!
//! Only when no `*.ndjson` file is left in the day, every listed part of it is on disk with its
//! listed rows, and the committed first-seen index holds every identity in them. The parts leave
//! the manifest in one commit, which also records [`Manifest::pruned_before`]; then they are
//! unlinked. A crash in between leaves orphans, which the next run removes. The first-seen index
//! itself is never pruned.
//!
//! # What else it keeps to
//!
//! It holds the compaction lock, so parts, checkpoints and the index do not move under it. It
//! follows no symlink and deletes nothing it cannot name as ingest's or the compactor's own.
//! Directories stay. A dry run does all the reading and changes no byte, name or time.
use super::manifest::Step as CommitStep;
use super::manifest::{Compaction, Manifest, Part};
use crate::{Error, clock::Clock, config::Config, limits::CancellationToken};
use serde::Serialize;
use std::io;

/// What a run deleted, or with a dry run would delete. Counts and bytes only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct PruneReport {
    /// Raw files deleted.
    pub raw_deleted: u64,
    /// `*.ndjson` files of days past raw retention that were kept: not fully compacted, changed,
    /// unverifiable, not ingest's own, or their writer was busy.
    pub raw_kept: u64,
    /// Parts deleted, orphans of days past parquet retention included.
    pub parts_deleted: u64,
    /// Bytes of the files deleted.
    pub bytes_freed: u64,
    /// Days past parquet retention whose parts were removed: nothing of them is left.
    pub days_expired: u64,
}

/// A point at which a run changes the disk, in order of occurrence. Named so tests can fail or act
/// just before it.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Commit(CommitStep),
    LockWriter,
    RemoveRaw,
    SyncRawDir,
    RemovePart,
    SyncPartDir,
}

type Hook<'a> = dyn FnMut(Step) -> io::Result<()> + 'a;

/// Deletes what is past retention in `config.storage.root`; with `dry_run`, only reports it.
/// A second prune or a running compaction is `compaction_locked`. Cancelling `token` stops at the
/// next safe point with [`Error::Timeout`].
pub fn run(
    config: &Config,
    clock: &dyn Clock,
    token: &CancellationToken,
    dry_run: bool,
) -> Result<PruneReport, Error> {
    run_with_hook(config, clock, token, dry_run, &mut |_| Ok(()))
}

/// Test seam: `before` runs ahead of each [`Step`] and its error abandons the run there, leaving
/// on disk what a crash at that point would leave.
#[doc(hidden)]
pub fn run_with_hook(
    config: &Config,
    clock: &dyn Clock,
    token: &CancellationToken,
    dry_run: bool,
    before: &mut Hook<'_>,
) -> Result<PruneReport, Error> {
    #[cfg(unix)]
    {
        imp::prune(config, clock, token, dry_run, before)
    }
    #[cfg(not(unix))]
    {
        let _ = (config, clock, token, dry_run, before);
        Err(super::run::refused(
            crate::error::PathRefusal::PlatformUnsupported,
        ))
    }
}

#[cfg(unix)]
mod imp {
    use super::super::{
        first_seen::{IdentityField, Index},
        parquet,
        run::{
            check, date, events, io_error, is_ours,
            store::{Store, child, kind, names, os},
        },
    };
    use super::{Compaction, Config, Error, Hook, Manifest, Part, PruneReport, Step};
    use crate::{
        clock::Clock,
        error::SpecIssue,
        ingest::{self, WriterId},
        limits::CancellationToken,
        parsers::ndjson::EventRecord,
    };
    use chrono::{Days, NaiveDate};
    use rustix::fs::{
        AtFlags, FileType, Mode, OFlags, Stat, fstat, fsync, openat, statat, unlinkat,
    };
    use std::{
        collections::{BTreeMap, BTreeSet},
        fs::File,
        io::Read,
        os::fd::OwnedFd,
        path::Path,
    };

    /// A raw file that may be deleted, as it was when it was verified.
    struct Candidate {
        dt: String,
        writer: WriterId,
        name: String,
        seen: Stat,
    }

    /// Whether nothing has happened to a file between two looks at it.
    fn unchanged(a: &Stat, b: &Stat) -> bool {
        (a.st_dev, a.st_ino, a.st_size) == (b.st_dev, b.st_ino, b.st_size)
            && (a.st_mtime, a.st_mtime_nsec) == (b.st_mtime, b.st_mtime_nsec)
            && (a.st_ctime, a.st_ctime_nsec) == (b.st_ctime, b.st_ctime_nsec)
    }

    fn size(stat: &Stat) -> u64 {
        u64::try_from(stat.st_size).unwrap_or(0)
    }

    /// Opens a regular file without following a symlink; `None` if it is not one.
    fn open_regular(dir: &OwnedFd, name: &str) -> Result<Option<(File, Stat)>, Error> {
        if kind(dir, name)? != Some(FileType::RegularFile) {
            return Ok(None);
        }
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let fd = openat(dir, name, flags, Mode::empty()).map_err(os)?;
        let stat = fstat(&fd).map_err(os)?;
        Ok(
            (FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile)
                .then(|| (File::from(fd), stat)),
        )
    }

    /// The child `dt=<dt>` of a directory that may itself be absent.
    fn day(parent: Option<&OwnedFd>, dt: &str) -> Result<Option<OwnedFd>, Error> {
        parent.map_or(Ok(None), |dir| child(dir, &format!("dt={dt}")))
    }

    fn ndjson(dir: &OwnedFd) -> Result<Vec<String>, Error> {
        let mut all = names(dir)?;
        all.retain(|n| n.ends_with(".ndjson"));
        Ok(all)
    }

    /// The rows of a listed part, or `None` if it is missing, damaged or not as long as listed.
    fn rows(parquet_dir: Option<&OwnedFd>, part: &Part) -> Result<Option<Vec<EventRecord>>, Error> {
        let Some(dir) = day(parquet_dir, &part.dt)? else {
            return Ok(None);
        };
        let Some((mut file, _)) = open_regular(&dir, &part.name)? else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(io_error)?;
        Ok(parquet::decode(&events()?, &bytes)
            .ok()
            .filter(|rows| rows.len() as u64 == part.rows))
    }

    /// Where in its raw file a part ends, from its name.
    fn end_of(name: &str) -> Option<u64> {
        name.strip_suffix(".parquet")?
            .rsplit('-')
            .nth(1)?
            .parse()
            .ok()
    }

    struct Run<'a> {
        root: &'a Path,
        token: &'a CancellationToken,
        manifest: Manifest,
        parquet: Option<OwnedFd>,
        /// Whether each part looked at was whole.
        whole: BTreeMap<(String, String), bool>,
        index: Option<Index>,
    }

    impl Run<'_> {
        /// The file, if every condition for deleting it holds.
        fn candidate(
            &mut self,
            dir: &OwnedFd,
            dt: &str,
            name: &str,
        ) -> Result<Option<Candidate>, Error> {
            let Some(writer) = name
                .strip_prefix("events-")
                .and_then(|n| n.strip_suffix(".ndjson"))
                .and_then(|id| WriterId::new(id).ok())
            else {
                return Ok(None);
            };
            let Some(checkpoint) = self.manifest.checkpoint(writer.as_str(), dt) else {
                return Ok(None);
            };
            let Some((mut file, seen)) = open_regular(dir, name)? else {
                return Ok(None);
            };
            if size(&seen) != checkpoint.offset || !checkpoint.matches(&mut file)? {
                return Ok(None);
            }
            let mut reaches_the_end = false;
            for part in &self.manifest.parts {
                if part.dt != dt || part.writer_id != writer.as_str() {
                    continue;
                }
                check(self.token)?;
                let key = (part.dt.clone(), part.name.clone());
                let whole = match self.whole.get(&key) {
                    Some(&known) => known,
                    None => {
                        let whole = rows(self.parquet.as_ref(), part)?.is_some();
                        self.whole.insert(key, whole);
                        whole
                    }
                };
                if !whole {
                    return Ok(None);
                }
                reaches_the_end |= end_of(&part.name) == Some(checkpoint.offset);
            }
            Ok(reaches_the_end.then(|| Candidate {
                dt: dt.to_owned(),
                writer,
                name: name.to_owned(),
                seen,
            }))
        }

        /// Whether every listed part of `dt` is whole and every identity in it is in the
        /// committed first-seen index, no later than it occurs.
        fn expendable(&mut self, dt: &str) -> Result<bool, Error> {
            for part in self.manifest.parts.iter().filter(|p| p.dt == dt) {
                check(self.token)?;
                let Some(rows) = rows(self.parquet.as_ref(), part)? else {
                    return Ok(false);
                };
                let mut held = BTreeMap::<(&str, IdentityField), BTreeMap<String, i64>>::new();
                for row in &rows {
                    for (field, value) in [
                        (IdentityField::UserId, &row.user_id),
                        (IdentityField::SessionId, &row.session_id),
                        (IdentityField::AnonId, &row.anon_id),
                    ] {
                        let Some(value) = value else { continue };
                        let ts = row.ts.micros();
                        held.entry((row.event.as_str(), field))
                            .or_default()
                            .entry(value.clone())
                            .and_modify(|first| *first = (*first).min(ts))
                            .or_insert(ts);
                    }
                }
                if held.is_empty() {
                    continue;
                }
                let Some(entry) = &self.manifest.first_seen else {
                    return Ok(false);
                };
                if self.index.is_none() {
                    self.index = Some(Index::open(self.root, entry)?);
                }
                let Some(index) = &mut self.index else {
                    return Ok(false);
                };
                for ((event, field), first) in held {
                    let values: BTreeSet<String> = first.keys().cloned().collect();
                    let token = self.token;
                    let found = index.lookup(event, field, &values, &mut || check(token))?;
                    let covered = first.iter().all(|(v, ts)| {
                        found
                            .found
                            .get(v.as_str())
                            .is_some_and(|i| i.micros() <= *ts)
                    });
                    if !covered {
                        return Ok(false);
                    }
                }
            }
            Ok(true)
        }

        fn commit(&self, lock: Option<&Compaction>, before: &mut Hook<'_>) -> Result<(), Error> {
            if let Some(lock) = lock {
                lock.commit_with_hook(&self.manifest, &mut |step| before(Step::Commit(step)))?;
            }
            Ok(())
        }
    }

    pub fn prune(
        config: &Config,
        clock: &dyn Clock,
        token: &CancellationToken,
        dry_run: bool,
        before: &mut Hook<'_>,
    ) -> Result<PruneReport, Error> {
        check(token)?;
        let invalid = || Error::SpecInvalid {
            issue: SpecIssue::Configuration,
        };
        let storage = &config.storage;
        if !storage.retention_is_valid() {
            return Err(invalid());
        }
        let root = Path::new(&storage.root);
        let mut report = PruneReport::default();
        // Nothing has ever been stored.
        if std::fs::symlink_metadata(root).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            return Ok(report);
        }
        let lock = if dry_run {
            Compaction::peek(root)?
        } else {
            Some(Compaction::begin(root)?)
        };
        // A dry run holds the lock, if there is one, but commits nothing.
        let commits = lock.as_ref().filter(|_| !dry_run);

        let today = chrono::DateTime::from_timestamp_micros(clock.now_micros())
            .ok_or_else(invalid)?
            .date_naive();
        // `None`: the retention reaches back further than dates do, so nothing has expired.
        let cutoff = |days| today.checked_sub_days(Days::new(days));
        let raw_cutoff = cutoff(storage.retention_days_raw);
        let parquet_cutoff = cutoff(storage.retention_days_parquet);
        let past = |dt: &str, cutoff: Option<NaiveDate>| {
            date(dt)
                .zip(cutoff)
                .is_some_and(|(day, cutoff)| day < cutoff)
        };

        let store = Store::open(root)?;
        let events_dir = child(&store.root, "events")?;
        let sub = |name: &str| events_dir.as_ref().map_or(Ok(None), |dir| child(dir, name));
        let raw_dir = sub("raw")?;
        // Ingest follows a link here; a lock taken through one is not trusted.
        sub("writers")?;
        let mut run = Run {
            root,
            token,
            manifest: Manifest::load(root)?,
            parquet: sub("parquet")?,
            whole: BTreeMap::new(),
            index: None,
        };

        let mut days: BTreeSet<String> = run.manifest.parts.iter().map(|p| p.dt.clone()).collect();
        for dir in [&raw_dir, &run.parquet].into_iter().flatten() {
            days.extend(
                names(dir)?
                    .iter()
                    .filter_map(|n| n.strip_prefix("dt="))
                    .map(str::to_owned),
            );
        }
        days.retain(|dt| past(dt, raw_cutoff));

        // Look first: what may be deleted.
        let mut candidates = Vec::new();
        // Days whose parts may go, if their raw files do.
        let mut expiring = Vec::new();
        for dt in &days {
            check(token)?;
            let mut files = 0;
            let mut removable = 0;
            if let Some(dir) = day(raw_dir.as_ref(), dt)? {
                for name in ndjson(&dir)? {
                    check(token)?;
                    files += 1;
                    match run.candidate(&dir, dt, &name)? {
                        Some(candidate) => {
                            removable += 1;
                            candidates.push(candidate);
                        }
                        None => report.raw_kept += 1,
                    }
                }
            }
            if past(dt, parquet_cutoff) && files == removable && run.expendable(dt)? {
                expiring.push(dt.clone());
            }
        }

        // Raw files.
        let ids = |of: &[Candidate]| {
            of.iter()
                .map(|c| super::super::manifest::RawId {
                    writer_id: c.writer.as_str().to_owned(),
                    dt: c.dt.clone(),
                })
                .collect::<Vec<_>>()
        };
        if !candidates.is_empty() && commits.is_some() {
            run.manifest.deletions += 1;
            run.manifest.deleted = ids(&candidates);
            run.commit(commits, before)?;
        }
        let mut gone = Vec::new();
        for candidate in candidates {
            check(token)?;
            let Some(dir) = day(raw_dir.as_ref(), &candidate.dt)? else {
                report.raw_kept += 1;
                continue;
            };
            before(Step::LockWriter).map_err(io_error)?;
            // Held until the end of this turn.
            let Some(_held) =
                ingest::try_lock_writer(root, &candidate.writer, !dry_run).map_err(io_error)?
            else {
                report.raw_kept += 1;
                continue;
            };
            match statat(&dir, &candidate.name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(now) if unchanged(&now, &candidate.seen) => {}
                Ok(_) | Err(rustix::io::Errno::NOENT) => {
                    report.raw_kept += 1;
                    continue;
                }
                Err(e) => return Err(os(e)),
            }
            if !dry_run {
                before(Step::RemoveRaw).map_err(io_error)?;
                unlinkat(&dir, &candidate.name, AtFlags::empty()).map_err(os)?;
                before(Step::SyncRawDir).map_err(io_error)?;
                fsync(&dir).map_err(os)?;
            }
            report.raw_deleted += 1;
            report.bytes_freed += size(&candidate.seen);
            gone.push(candidate);
        }
        if !run.manifest.deleted.is_empty() && !gone.is_empty() && commits.is_some() {
            run.manifest.raw.retain(|c| {
                !gone
                    .iter()
                    .any(|g| g.dt == c.dt && g.writer.as_str() == c.writer_id)
            });
            run.manifest.deleted = ids(&gone);
            run.commit(commits, before)?;
        }

        // Parts.
        let mut remaining = Vec::new();
        for dt in expiring {
            // A writer was busy, or a late event has made a new file.
            let left = match day(raw_dir.as_ref(), &dt)? {
                Some(dir) => ndjson(&dir)?.len(),
                None => 0,
            };
            let taken = if dry_run {
                gone.iter().filter(|g| g.dt == dt).count()
            } else {
                0
            };
            if left == taken {
                remaining.push(dt);
            }
        }
        let listed: BTreeSet<(String, String)> = run
            .manifest
            .parts
            .iter()
            .map(|p| (p.dt.clone(), p.name.clone()))
            .collect();
        let dropped: BTreeSet<&str> = remaining
            .iter()
            .map(String::as_str)
            .filter(|dt| run.manifest.parts.iter().any(|p| p.dt == *dt))
            .collect();
        report.days_expired = dropped.len() as u64;
        if let Some(newest) = dropped.last().map(|dt| (*dt).to_owned())
            && commits.is_some()
        {
            run.manifest
                .parts
                .retain(|p| !dropped.contains(p.dt.as_str()));
            run.manifest
                .raw
                .retain(|c| !dropped.contains(c.dt.as_str()));
            run.manifest.pruned_before = run.manifest.pruned_before.take().max(Some(newest));
            run.manifest.deletions += 1;
            run.commit(commits, before)?;
        }
        // The dropped parts, and whatever an earlier crash left unlisted.
        for dt in days.iter().filter(|dt| past(dt, parquet_cutoff)) {
            check(token)?;
            let Some(dir) = day(run.parquet.as_ref(), dt)? else {
                continue;
            };
            let mut here = 0;
            for name in names(&dir)? {
                if !is_ours(&name, dt) {
                    continue;
                }
                if listed.contains(&(dt.clone(), name.clone())) && !dropped.contains(dt.as_str()) {
                    continue;
                }
                let stat = match statat(&dir, &name, AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(stat) => stat,
                    Err(e) => return Err(os(e)),
                };
                if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
                    continue;
                }
                check(token)?;
                if !dry_run {
                    before(Step::RemovePart).map_err(io_error)?;
                    unlinkat(&dir, &name, AtFlags::empty()).map_err(os)?;
                }
                here += 1;
                report.parts_deleted += 1;
                report.bytes_freed += size(&stat);
            }
            if here > 0 && !dry_run {
                before(Step::SyncPartDir).map_err(io_error)?;
                fsync(&dir).map_err(os)?;
            }
        }
        Ok(report)
    }
}
