//! The compaction manifest: the single commit point for compacted data.
//!
//! `<storage.root>/checkpoints/compact.json` lists every committed Parquet part and, per raw file,
//! how far it has been consumed. Readers use **only** the listed parts plus the raw bytes after
//! each consumed offset. A compactor that dies after writing a part and before committing leaves
//! an orphan nobody reads, so nothing is ever counted twice.
//!
//! # Stored form
//!
//! ```json
//! {"version":1,
//!  "parts":[{"dt":"2026-12-04","name":"<name>.parquet","rows":10}],
//!  "raw":[{"writer_id":"web-1","dt":"2026-12-04","offset":812,"sha256":"<64 hex>"}]}
//! ```
//!
//! A part's `name` is a single file name inside `events/parquet/dt=<dt>/`; `(dt, name)` is unique.
//! A raw entry stands for `events/raw/dt=<dt>/events-<writer_id>.ndjson`; `(writer_id, dt)` is
//! unique, `offset` is just after a newline, and `sha256` covers the bytes `[0, offset)`.
//!
//! # Rotation
//!
//! A raw file whose consumed prefix no longer has that fingerprint (rotation, `copytruncate`) is a
//! new file, read from offset 0 ([`Manifest::resume_offset`]). Parts already committed stay.
//!
//! # Commit
//!
//! Temp file, `fsync`, rename over the manifest, directory `fsync`; mode `0640`. A reader sees
//! the old manifest or the new one, never a mixture. An error from [`Compaction::commit`] does not
//! say which of the two is now visible (the rename may have happened): load it again.
//!
//! One compactor at a time holds [`Compaction`], an advisory lock on
//! `checkpoints/compact.lock`. Readers take no lock.
//!
//! A manifest that cannot be read or does not validate is an error. Only an absent one is empty.
use crate::{
    Error,
    error::{IoKind, PathRefusal},
    ingest::WriterId,
    paths::SourceDir,
    spec::Ident,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fmt,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
};

/// The largest manifest that is read or written.
pub const MAX_MANIFEST_BYTES: u64 = 64 * 1024 * 1024;
const VERSION: u64 = 1;
const DIR: &str = "checkpoints";
const FILE: &str = "compact.json";
/// Reads that lose a race with a committing compactor are repeated this many times.
const LOAD_ATTEMPTS: u32 = 16;

/// Why the manifest could not be read, locked or committed. No path, data or OS message is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    /// Another compactor holds the lock.
    Locked,
    /// The stored manifest is not a valid manifest.
    Corrupt,
    /// The stored manifest is of a version this build does not know.
    VersionUnsupported,
    /// The manifest exceeds [`MAX_MANIFEST_BYTES`].
    TooLarge,
    /// The manifest offered to [`Compaction::commit`] does not validate; nothing was written.
    Invalid,
    /// A checkpoint offset is not just after a newline inside the file.
    NotLineBoundary,
    /// Path containment refused a file or directory.
    Refused(PathRefusal),
    /// A filesystem operation failed.
    Io(IoKind),
}
impl ManifestError {
    /// The stable machine-readable code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Locked => "compaction_locked",
            Self::Corrupt => "manifest_corrupt",
            Self::VersionUnsupported => "manifest_version_unsupported",
            Self::TooLarge => "manifest_too_large",
            Self::Invalid => "manifest_invalid",
            Self::NotLineBoundary => "offset_not_line_boundary",
            Self::Refused(_) => "path_refused",
            Self::Io(_) => "io_error",
        }
    }
}
impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Locked => "another compaction is running",
            Self::Corrupt => "compaction manifest is corrupt",
            Self::VersionUnsupported => "compaction manifest version is unsupported",
            Self::TooLarge => "compaction manifest is too large",
            Self::Invalid => "refused to commit an invalid compaction manifest",
            Self::NotLineBoundary => "checkpoint offset is not at a line boundary",
            Self::Refused(_) => "compaction path refused",
            Self::Io(_) => "compaction IO failure",
        })
    }
}
impl std::error::Error for ManifestError {}
impl From<io::Error> for ManifestError {
    fn from(e: io::Error) -> Self {
        Self::Io(e.kind().into())
    }
}
impl From<Error> for ManifestError {
    fn from(e: Error) -> Self {
        match e {
            Error::PathRefused { reason, .. } => Self::Refused(reason),
            Error::IoError { kind, .. } => Self::Io(kind),
            _ => Self::Io(IoKind::Other),
        }
    }
}

/// One committed Parquet part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    /// The partition date, `YYYY-MM-DD`.
    pub dt: String,
    /// File name inside that partition: `[A-Za-z0-9._-]`, ending `.parquet`, not starting `.`.
    pub name: String,
    /// Rows in the part.
    pub rows: u64,
}

/// How far one raw file has been consumed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawCheckpoint {
    /// The writer whose file this is.
    pub writer_id: String,
    /// The partition date, `YYYY-MM-DD`.
    pub dt: String,
    /// Bytes consumed, always just after a newline.
    pub offset: u64,
    /// Lowercase hex SHA-256 of the consumed bytes.
    pub sha256: String,
}
impl RawCheckpoint {
    /// Fingerprints the first `offset` bytes of `raw`, which must end with a newline.
    pub fn compute<R: Read + Seek>(
        writer_id: &str,
        dt: &str,
        raw: &mut R,
        offset: u64,
    ) -> Result<Self, ManifestError> {
        match prefix(raw, offset)? {
            Some((sha256, Some(b'\n'))) => Ok(Self {
                writer_id: writer_id.to_owned(),
                dt: dt.to_owned(),
                offset,
                sha256,
            }),
            _ => Err(ManifestError::NotLineBoundary),
        }
    }
    /// Whether `raw` still begins with the consumed bytes.
    pub fn matches<R: Read + Seek>(&self, raw: &mut R) -> Result<bool, ManifestError> {
        Ok(prefix(raw, self.offset)?.is_some_and(|(sha256, _)| sha256 == self.sha256))
    }
    fn is_valid(&self) -> bool {
        WriterId::new(&self.writer_id).is_ok()
            && valid_dt(&self.dt)
            && self.offset > 0
            && self.sha256.len() == 64
            && self
                .sha256
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }
}

/// The SHA-256 and last byte of the first `len` bytes, or `None` if there are fewer.
fn prefix<R: Read + Seek>(raw: &mut R, len: u64) -> io::Result<Option<(String, Option<u8>)>> {
    raw.seek(SeekFrom::Start(0))?;
    let mut limited = raw.take(len);
    let mut hash = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    let (mut seen, mut last) = (0u64, None);
    loop {
        let n = match limited.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hash.update(&buffer[..n]);
        seen += n as u64;
        last = Some(buffer[n - 1]);
    }
    if seen != len {
        return Ok(None);
    }
    let hex = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok(Some((hex, last)))
}

fn valid_dt(dt: &str) -> bool {
    dt.len() == 10
        && dt.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        })
        && chrono::NaiveDate::parse_from_str(dt, "%Y-%m-%d").is_ok()
}

fn valid_part_name(name: &str) -> bool {
    name.len() <= 255
        && !name.starts_with('.')
        && name.ends_with(".parquet")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// The committed state. [`Manifest::default`] is the empty one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    version: u64,
    /// Every committed part.
    pub parts: Vec<Part>,
    /// One checkpoint per consumed raw file.
    pub raw: Vec<RawCheckpoint>,
}
impl Default for Manifest {
    fn default() -> Self {
        Self {
            version: VERSION,
            parts: Vec::new(),
            raw: Vec::new(),
        }
    }
}
impl Manifest {
    /// The checkpoint of one raw file.
    pub fn checkpoint(&self, writer_id: &str, dt: &str) -> Option<&RawCheckpoint> {
        self.raw
            .iter()
            .find(|c| c.writer_id == writer_id && c.dt == dt)
    }
    /// Adds a checkpoint, replacing any for the same raw file.
    pub fn set_raw(&mut self, checkpoint: RawCheckpoint) {
        self.raw
            .retain(|c| c.writer_id != checkpoint.writer_id || c.dt != checkpoint.dt);
        self.raw.push(checkpoint);
    }
    /// Where to start reading a raw file: the consumed offset if the file still begins with the
    /// consumed bytes, otherwise 0.
    pub fn resume_offset<R: Read + Seek>(
        &self,
        writer_id: &str,
        dt: &str,
        raw: &mut R,
    ) -> Result<u64, ManifestError> {
        match self.checkpoint(writer_id, dt) {
            Some(c) if c.matches(raw)? => Ok(c.offset),
            _ => Ok(0),
        }
    }

    /// Reads the committed manifest under `root`. Takes no lock; an absent manifest is empty.
    pub fn load(root: &Path) -> Result<Self, ManifestError> {
        Self::load_with_hook(root, &mut || {})
    }
    /// Test seam: runs `between` after containment has identified the file and before it opens it.
    #[doc(hidden)]
    pub fn load_with_hook(root: &Path, between: &mut dyn FnMut()) -> Result<Self, ManifestError> {
        let mut attempt = 1;
        loop {
            // A commit renames a new file over the old one, which containment rightly reports as
            // a changed identity. Look again.
            match read(root, between) {
                Err(ManifestError::Refused(PathRefusal::IdentityChanged))
                    if attempt < LOAD_ATTEMPTS =>
                {
                    attempt += 1;
                }
                other => return other,
            }
        }
    }

    fn is_valid(&self) -> bool {
        let mut parts = BTreeSet::new();
        let mut raw = BTreeSet::new();
        self.version == VERSION
            && self.parts.iter().all(|p| {
                valid_dt(&p.dt) && valid_part_name(&p.name) && parts.insert((&p.dt, &p.name))
            })
            && self
                .raw
                .iter()
                .all(|c| c.is_valid() && raw.insert((&c.writer_id, &c.dt)))
    }

    fn parse(bytes: &[u8]) -> Result<Self, ManifestError> {
        #[derive(Deserialize)]
        struct Version {
            version: u64,
        }
        // The version first, so that a newer format is not reported as damage.
        let probe: Version = serde_json::from_slice(bytes).map_err(|_| ManifestError::Corrupt)?;
        if probe.version != VERSION {
            return Err(ManifestError::VersionUnsupported);
        }
        let manifest: Self = serde_json::from_slice(bytes).map_err(|_| ManifestError::Corrupt)?;
        if manifest.is_valid() {
            Ok(manifest)
        } else {
            Err(ManifestError::Corrupt)
        }
    }
}

/// The storage root as a contained directory.
fn contained(root: &Path) -> Result<SourceDir, Error> {
    SourceDir::open_dir(Ident::new("compaction")?, root, "*")
}

fn read(root: &Path, between: &mut dyn FnMut()) -> Result<Manifest, ManifestError> {
    let opened = contained(root)
        .and_then(|dir| dir.child(DIR, "*"))
        .and_then(|dir| dir.open_file_with_hook(FILE, between));
    let file = match opened {
        Ok(file) => file.into_file(),
        Err(Error::IoError {
            kind: IoKind::NotFound,
            ..
        }) => return Ok(Manifest::default()),
        Err(e) => return Err(e.into()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(ManifestError::TooLarge);
    }
    Manifest::parse(&bytes)
}

/// A step of [`Compaction::commit`], in order. Named so tests can fail before any of them.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    CreateTemp,
    WriteTemp,
    SyncTemp,
    Rename,
    SyncDir,
}

/// The exclusive right to compact, held until dropped.
#[derive(Debug)]
pub struct Compaction {
    #[cfg(unix)]
    held: imp::Held,
    root: std::path::PathBuf,
}
impl Compaction {
    /// Takes the compaction lock under `root`, creating `checkpoints/` if needed. Does not wait:
    /// a second compactor gets [`ManifestError::Locked`].
    pub fn begin(root: &Path) -> Result<Self, ManifestError> {
        #[cfg(unix)]
        {
            Ok(Self {
                held: imp::Held::lock(root)?,
                root: root.to_owned(),
            })
        }
        #[cfg(not(unix))]
        {
            let _ = root;
            Err(ManifestError::Refused(PathRefusal::PlatformUnsupported))
        }
    }
    /// Reads the committed manifest.
    pub fn load(&self) -> Result<Manifest, ManifestError> {
        Manifest::load(&self.root)
    }
    /// Atomically replaces the manifest.
    pub fn commit(&self, manifest: &Manifest) -> Result<(), ManifestError> {
        self.commit_with_hook(manifest, &mut |_| Ok(()))
    }
    /// Test seam: `before` runs ahead of each step and its error abandons the commit there,
    /// leaving on disk what a crash at that point would leave.
    #[doc(hidden)]
    pub fn commit_with_hook(
        &self,
        manifest: &Manifest,
        before: &mut dyn FnMut(Step) -> io::Result<()>,
    ) -> Result<(), ManifestError> {
        if !manifest.is_valid() {
            return Err(ManifestError::Invalid);
        }
        let bytes = serde_json::to_vec(manifest).map_err(|_| ManifestError::Invalid)?;
        if bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(ManifestError::TooLarge);
        }
        #[cfg(unix)]
        {
            self.held.replace(&bytes, before)
        }
        #[cfg(not(unix))]
        {
            let _ = before;
            Err(ManifestError::Refused(PathRefusal::PlatformUnsupported))
        }
    }
}

#[cfg(unix)]
mod imp {
    use super::{DIR, FILE, ManifestError, Step, contained, io};
    use crate::error::PathRefusal;
    use rustix::{
        fs::{AtFlags, Mode, OFlags, chmodat, fchmod, fsync, mkdirat, openat, renameat, unlinkat},
        io::Errno,
    };
    use std::{
        fs::File,
        io::Write,
        os::{
            fd::OwnedFd,
            unix::fs::{DirBuilderExt, PermissionsExt},
        },
        path::Path,
    };

    const TEMP: &str = "compact.json.tmp";
    const LOCK: &str = "compact.lock";

    fn file_mode() -> Mode {
        Mode::from_raw_mode(0o640)
    }
    fn dir_mode() -> Mode {
        Mode::from_raw_mode(0o750)
    }
    fn os(e: Errno) -> ManifestError {
        match e {
            Errno::LOOP => ManifestError::Refused(PathRefusal::Symlink),
            e => io::Error::from(e).into(),
        }
    }

    /// The `checkpoints` directory, held by descriptor, and the lock inside it.
    #[derive(Debug)]
    pub struct Held {
        dir: OwnedFd,
        _lock: File,
    }
    impl Held {
        pub fn lock(root: &Path) -> Result<Self, ManifestError> {
            create_root(root)?;
            let checked = contained(root)?;
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let base = std::fs::canonicalize(root)?;
            let base = rustix::fs::open(&base, flags, Mode::empty()).map_err(os)?;
            match mkdirat(&base, DIR, dir_mode()) {
                Ok(()) => {
                    // The umask may have removed bits.
                    chmodat(&base, DIR, dir_mode(), AtFlags::empty()).map_err(os)?;
                    fsync(&base).map_err(os)?;
                }
                Err(Errno::EXIST) => {}
                Err(e) => return Err(os(e)),
            }
            // Containment names the refusal (a symlink, a non-directory) before we open it.
            checked.child(DIR, "*")?;
            let dir = openat(&base, DIR, flags, Mode::empty()).map_err(os)?;
            let lock = open_lock(&dir)?;
            match lock.try_lock() {
                Ok(()) => Ok(Self { dir, _lock: lock }),
                Err(std::fs::TryLockError::WouldBlock) => Err(ManifestError::Locked),
                Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
            }
        }

        pub fn replace(
            &self,
            bytes: &[u8],
            before: &mut dyn FnMut(Step) -> io::Result<()>,
        ) -> Result<(), ManifestError> {
            before(Step::CreateTemp)?;
            // Left by a crash, or planted: removed, never written through. The lock makes the
            // fixed name ours.
            match unlinkat(&self.dir, TEMP, AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => {}
                Err(e) => return Err(os(e)),
            }
            let flags =
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let mut temp = File::from(openat(&self.dir, TEMP, flags, file_mode()).map_err(os)?);
            fchmod(&temp, file_mode()).map_err(os)?;
            before(Step::WriteTemp)?;
            temp.write_all(bytes)?;
            before(Step::SyncTemp)?;
            temp.sync_all()?;
            before(Step::Rename)?;
            renameat(&self.dir, TEMP, &self.dir, FILE).map_err(os)?;
            before(Step::SyncDir)?;
            fsync(&self.dir).map_err(os)
        }
    }

    /// Creates the storage root (and parents) at `0750` if it is absent.
    fn create_root(path: &Path) -> io::Result<()> {
        if path.is_dir() {
            return Ok(());
        }
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            create_root(parent)?;
        }
        match std::fs::DirBuilder::new().mode(0o750).create(path) {
            Ok(()) => std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o750)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn open_lock(dir: &OwnedFd) -> Result<File, ManifestError> {
        // NONBLOCK: a FIFO planted here cannot hang the open.
        let flags = OFlags::RDWR | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let file = match openat(
            dir,
            LOCK,
            flags | OFlags::CREATE | OFlags::EXCL,
            file_mode(),
        ) {
            Ok(fd) => {
                fchmod(&fd, file_mode()).map_err(os)?;
                fd
            }
            Err(Errno::EXIST) => openat(dir, LOCK, flags, Mode::empty()).map_err(os)?,
            Err(e) => return Err(os(e)),
        };
        let file = File::from(file);
        if file.metadata()?.is_file() {
            Ok(file)
        } else {
            Err(ManifestError::Refused(PathRefusal::NotRegularFile))
        }
    }
}
