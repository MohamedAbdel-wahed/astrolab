//! Path containment for named log sources (`docs/security-and-limits.md` section 3).
//!
//! A caller never passes a path. A spec names a source; configuration maps that name to a base
//! directory and a glob; this module turns `(source, file name)` into an open, read-only
//! [`std::fs::File`] that is **guaranteed to be a regular file directly inside that directory**,
//! or a typed refusal.
//!
//! # What is enforced, and by what
//!
//! Every defence is listed with the mechanism that actually provides it, because several of them
//! overlap and it matters which one is the boundary.
//!
//! 1. **Names are single plain components.** A name containing `/` or NUL, `.`/`..`, an empty
//!    name, or one longer than 255 bytes is refused before any filesystem call
//!    ([`PathRefusal::NameInvalid`]). Traversal (`../../etc/passwd`) therefore never reaches the
//!    kernel. This holds on every platform.
//! 2. **The directory is held as a file descriptor.** The base directory is canonicalised and
//!    opened once, and every later lookup is `openat`-style relative to that descriptor, so
//!    replacing the *directory's path* (or any parent of it) after [`SourceDir::open`] cannot
//!    redirect an open. Because names are single components there is no intermediate component to
//!    swap. (Unix only.)
//! 3. **Kernel-enforced containment, where the kernel has it.** On Linux the open is
//!    `openat2(dirfd, name, RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS | RESOLVE_NO_MAGICLINKS)`, which
//!    the kernel itself refuses to resolve outside the directory or through any symlink, with no
//!    race. This needs Linux 5.6 or later and a syscall filter that does not block `openat2`
//!    (some container seccomp profiles return `EPERM`). When it is unavailable the open falls back
//!    to plain `openat` with `O_NOFOLLOW`; [`SourceDir::containment`] and
//!    [`OpenedFile::containment`] say which one is in force, so it is never a silent guess.
//! 4. **Symlinks are refused outright**, including ones pointing back inside the directory, so the
//!    outcome is identical with and without `openat2`. A symlink whose canonical target lies
//!    outside the base is reported as [`PathRefusal::OutsideBase`]; any other as
//!    [`PathRefusal::Symlink`].
//! 5. **Identity is captured before the open and compared after it.** The entry is `fstatat`-ed
//!    (without following) first, giving `(device, inode)`; after the open the *opened descriptor*
//!    is `fstat`-ed and must match. A fresh `stat` of the pathname would observe whatever was
//!    swapped in and agree with itself, so it is not used. A mismatch is
//!    [`PathRefusal::IdentityChanged`].
//! 6. **Only regular files are opened.** The pre-open `fstatat` refuses a FIFO, socket, device or
//!    directory without opening it, and the open itself uses `O_NONBLOCK` so that an entry swapped
//!    for a FIFO after that check cannot block the reader; the post-open `fstat` then refuses it.
//! 7. **A userspace canonicalise-and-prefix check** (`std::fs::canonicalize`, then a *component*
//!    prefix match, so `/var/log/nginx-evil` does not pass against `/var/log/nginx`) runs on every
//!    open. It is **defence in depth and the source of the error classification, not the security
//!    boundary**: it is a pathname walk and is inherently racy. The boundary is items 2, 3, 5, 6.
//!
//! # What is *not* defended
//!
//! * A **hard link** inside the directory to a file outside it, and a **bind mount** of an outside
//!   directory onto a path inside it. Both are indistinguishable from a regular file by identity;
//!   they need privileges the modelled attacker lacks (the spec says so too). Not claimed.
//! * The **base directory path in configuration is trusted** (it is operator-controlled). It is
//!   canonicalised and then opened `O_NOFOLLOW`, with its identity compared, but an attacker who can
//!   rewrite the operator's parent directories is outside the threat model.
//! * A [`SourceDir`] is a long-lived handle: if the directory is renamed or replaced *after* it was
//!   opened, the handle keeps referring to the original directory. That is deliberate (it is what
//!   defeats a swapped parent) but means a stale handle reads stale data.
//! * `(device, inode)` can be **reused** by a different file after deletion on some filesystems, so
//!   the identity check detects a swap, not provenance.
//! * Directory listings are not bounded in count.
//!
//! # Platforms
//!
//! Unix: items 1 to 7, with item 3 Linux-only. Non-Unix: the crate builds, and every
//! [`SourceDir::open`] fails closed with [`PathRefusal::PlatformUnsupported`]; nothing is opened.
//! Unix platforms other than Linux use the `O_NOFOLLOW` fallback and have not been exercised.
//!
//! # Error messages
//!
//! Failures carry only the source name and a closed reason. Discovered names are sent separately
//! to an optional operator-log observer, never retained in the error.
use crate::{
    Error,
    config::{Config, SourceConfig},
    error::PathRefusal,
    spec::Ident,
};
use std::{cell::RefCell, fmt, fs::File, path::Path, sync::Arc};

/// Receives refused names in the filesystem's trust domain, separately from caller errors.
pub type RefusalObserver = Arc<dyn Fn(&Ident, &str, PathRefusal) + Send + Sync>;

thread_local! {
    static REFUSAL_OBSERVER: RefCell<Option<RefusalObserver>> = const { RefCell::new(None) };
}

/// Observes path refusals during `run` on this thread. Restores the previous observer on return
/// or panic; other threads and callers without an observer receive only the safe typed error.
pub fn with_refusal_observer<T>(observer: RefusalObserver, run: impl FnOnce() -> T) -> T {
    struct Restore(Option<RefusalObserver>);
    impl Drop for Restore {
        fn drop(&mut self) {
            REFUSAL_OBSERVER.with(|slot| slot.replace(self.0.take()));
        }
    }
    let _restore = Restore(REFUSAL_OBSERVER.with(|slot| slot.replace(Some(observer))));
    run()
}

/// This thread's observer, for threads that open files on its behalf.
pub(crate) fn refusal_observer() -> Option<RefusalObserver> {
    REFUSAL_OBSERVER.with(|slot| slot.borrow().clone())
}

fn refused(source: &Ident, name: &str, reason: PathRefusal) -> Error {
    let observer = REFUSAL_OBSERVER.with(|slot| slot.borrow().clone());
    if let Some(observer) = observer {
        observer(source, name, reason);
    }
    Error::PathRefused {
        source: source.clone(),
        reason,
    }
}

/// Which mechanism contained an open. Reported so a deployment can tell a kernel guarantee from a
/// userspace fallback instead of assuming.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Containment {
    /// `openat2` with `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS | RESOLVE_NO_MAGICLINKS`: the kernel
    /// enforces containment.
    KernelBeneath,
    /// `openat` relative to the held directory descriptor with `O_NOFOLLOW`, plus the identity
    /// check. Equivalent for a single-component name, but not a kernel containment primitive.
    Userspace,
}
impl fmt::Display for Containment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::KernelBeneath => "openat2(RESOLVE_BENEATH|RESOLVE_NO_SYMLINKS)",
            Self::Userspace => "openat(O_NOFOLLOW) + identity check",
        })
    }
}

/// Whether a log file is a compressed one, by its name. Those are not read: a rotation leaves them
/// beside the others, and a glob such as `laravel*.log*` matches them all.
pub(crate) fn is_compressed(name: &str) -> bool {
    [".gz", ".bz2", ".xz", ".zst"]
        .iter()
        .any(|end| name.ends_with(end))
}

/// A single-component glob: `*` matches any run of bytes, `?` any one byte. No `/`, no classes,
/// no `**`. A leading `*` or `?` does not match a leading `.` (shell behaviour), so editor
/// swap files and dotfiles are not picked up by `*`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Glob(Vec<u8>);
impl Glob {
    /// Validates a configured glob: non-empty, at most 255 bytes, no `/`, no NUL.
    pub fn new(pattern: &str) -> Result<Self, Error> {
        let bytes = pattern.as_bytes();
        if bytes.is_empty() || bytes.len() > 255 || bytes.iter().any(|&b| b == b'/' || b == 0) {
            return Err(Error::SpecInvalid {
                issue: crate::error::SpecIssue::Configuration,
            });
        }
        Ok(Self(bytes.to_vec()))
    }
    /// Whether `name` matches. Iterative with a single backtrack point, so it is `O(n * m)` at
    /// worst and cannot recurse.
    pub fn is_match(&self, name: &str) -> bool {
        let (p, n) = (self.0.as_slice(), name.as_bytes());
        if n.first() == Some(&b'.') && matches!(p.first(), Some(b'*' | b'?')) {
            return false;
        }
        let (mut pi, mut ni) = (0usize, 0usize);
        let mut star: Option<(usize, usize)> = None;
        while ni < n.len() {
            match p.get(pi) {
                Some(b'*') => {
                    star = Some((pi, ni));
                    pi += 1;
                }
                Some(&c) if c == b'?' || c == n[ni] => {
                    pi += 1;
                    ni += 1;
                }
                _ => match star {
                    Some((sp, sn)) => {
                        pi = sp + 1;
                        ni = sn + 1;
                        star = Some((sp, sn + 1));
                    }
                    None => return false,
                },
            }
        }
        p[pi..].iter().all(|&c| c == b'*')
    }
}

/// Whether `candidate` is `base` itself or lies beneath it, compared **by path component**.
///
/// `Path::starts_with` is already component-wise; this wrapper exists so the property the docs
/// require (`/var/log/nginx-evil` is not inside `/var/log/nginx`) has a name and a unit test, and
/// so nobody "simplifies" it into a string prefix. Both paths must already be canonical.
pub fn is_within(base: &Path, candidate: &Path) -> bool {
    candidate.starts_with(base)
}

/// Validates a requested file name as a single plain component.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name.bytes().any(|b| b == b'/' || b == 0)
}

#[cfg(unix)]
mod imp {
    use super::{Containment, Glob, PathRefusal, is_within, plain_name, refused};
    use crate::{Error, error::IoKind, spec::Ident};
    use rustix::{
        fs::{
            AtFlags, Dir, FileType, Mode, OFlags, ResolveFlags, Stat, fstat, openat, openat2,
            statat,
        },
        io::Errno,
    };
    use std::{
        fs::File,
        os::fd::OwnedFd,
        path::{Path, PathBuf},
    };

    /// Device and inode numbers are different integer types on different Unixes; both are
    /// non-negative, so widen without a platform-specific cast.
    fn widen<T: TryInto<u64>>(value: T) -> u64 {
        value.try_into().unwrap_or(u64::MAX)
    }

    /// `(device, inode)` of an object, captured before an open and compared after it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Identity {
        dev: u64,
        ino: u64,
    }
    impl Identity {
        fn of(stat: &Stat) -> Self {
            // The field types differ by platform; both are non-negative device/inode numbers.
            Self {
                dev: widen(stat.st_dev),
                ino: widen(stat.st_ino),
            }
        }
    }

    #[derive(Debug)]
    pub struct Handle {
        source: Ident,
        glob: Glob,
        base: PathBuf,
        dir: OwnedFd,
        kernel_beneath: bool,
    }

    #[derive(Debug)]
    pub struct Opened {
        pub file: File,
        pub containment: Containment,
    }

    impl Handle {
        pub fn open(source: Ident, base_dir: &Path, glob: Glob) -> Result<Self, Error> {
            let io = |e: std::io::Error| Error::IoError {
                source: source.clone(),
                kind: IoKind::from(e.kind()),
            };
            // Full symlink resolution of the operator's own path, then the identity of the
            // result *before* it is opened.
            let base = std::fs::canonicalize(base_dir).map_err(io)?;
            let before = {
                use std::os::unix::fs::MetadataExt;
                let meta = std::fs::metadata(&base).map_err(io)?;
                Identity {
                    dev: meta.dev(),
                    ino: meta.ino(),
                }
            };
            let dir = rustix::fs::open(
                &base,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|e| Error::IoError {
                source: source.clone(),
                kind: IoKind::from(std::io::Error::from(e).kind()),
            })?;
            let stat = fstat(&dir).map_err(|e| Error::IoError {
                source: source.clone(),
                kind: IoKind::from(std::io::Error::from(e).kind()),
            })?;
            if Identity::of(&stat) != before
                || FileType::from_raw_mode(stat.st_mode) != FileType::Directory
            {
                return Err(refused(
                    &source,
                    &base.to_string_lossy(),
                    PathRefusal::IdentityChanged,
                ));
            }
            let kernel_beneath = probe_beneath(&dir);
            Ok(Self {
                source,
                glob,
                base,
                dir,
                kernel_beneath,
            })
        }

        pub fn child(&self, name: &str, glob: Glob) -> Result<Self, Error> {
            if !plain_name(name) {
                return Err(self.refuse(name, PathRefusal::NameInvalid));
            }
            let pre = statat(&self.dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(|e| self.io(e))?;
            if FileType::from_raw_mode(pre.st_mode) == FileType::Symlink {
                return Err(self.refuse(name, self.classify_symlink(name)));
            }
            if FileType::from_raw_mode(pre.st_mode) != FileType::Directory {
                return Err(self.refuse(name, PathRefusal::NotRegularFile));
            }
            // Open from the held parent descriptor; never resolve a caller's joined path.
            let (dir, _) = self.open_beneath(name)?;
            let post = fstat(&dir).map_err(|e| self.io(e))?;
            if Identity::of(&pre) != Identity::of(&post)
                || FileType::from_raw_mode(post.st_mode) != FileType::Directory
            {
                return Err(self.refuse(name, PathRefusal::IdentityChanged));
            }
            Ok(Self {
                source: self.source.clone(),
                glob,
                base: self.base.join(name),
                dir,
                kernel_beneath: self.kernel_beneath,
            })
        }

        pub fn containment(&self) -> Containment {
            if self.kernel_beneath {
                Containment::KernelBeneath
            } else {
                Containment::Userspace
            }
        }

        pub fn force_userspace(&mut self) {
            self.kernel_beneath = false;
        }

        fn refuse(&self, name: &str, reason: PathRefusal) -> Error {
            refused(&self.source, name, reason)
        }
        fn io(&self, e: Errno) -> Error {
            Error::IoError {
                source: self.source.clone(),
                kind: IoKind::from(std::io::Error::from(e).kind()),
            }
        }

        pub fn list(&self) -> Result<Vec<String>, Error> {
            // `read_from` re-opens "." relative to the held descriptor, so each listing has its
            // own offset and the held descriptor is never consumed.
            let dir = Dir::read_from(&self.dir).map_err(|e| self.io(e))?;
            let mut names = Vec::new();
            for entry in dir {
                let entry = entry.map_err(|e| self.io(e))?;
                let raw = entry.file_name().to_bytes();
                if raw == b"." || raw == b".." {
                    continue;
                }
                // A name that is not UTF-8 cannot be matched by a UTF-8 glob or named in a spec.
                if let Ok(text) = std::str::from_utf8(raw)
                    && self.glob.is_match(text)
                {
                    names.push(text.to_owned());
                }
            }
            names.sort();
            Ok(names)
        }

        /// Classifies a symlink entry for the error code. This follows the link, so it is only
        /// ever used to *name* a refusal that has already been decided.
        fn classify_symlink(&self, name: &str) -> PathRefusal {
            match std::fs::canonicalize(self.base.join(name)) {
                Ok(target) if !is_within(&self.base, &target) => PathRefusal::OutsideBase,
                Ok(_) | Err(_) => PathRefusal::Symlink,
            }
        }

        pub fn open_file(&self, name: &str, between: &mut dyn FnMut()) -> Result<Opened, Error> {
            if !plain_name(name) {
                return Err(self.refuse(name, PathRefusal::NameInvalid));
            }
            if !self.glob.is_match(name) {
                return Err(self.refuse(name, PathRefusal::NotMatched));
            }
            // 1. Identity and type of the *entry itself*, before it is opened and without
            //    following a symlink. A FIFO is refused here without ever being opened.
            let pre = statat(&self.dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(|e| self.io(e))?;
            match FileType::from_raw_mode(pre.st_mode) {
                FileType::RegularFile => {}
                FileType::Symlink => return Err(self.refuse(name, self.classify_symlink(name))),
                _ => return Err(self.refuse(name, PathRefusal::NotRegularFile)),
            }
            let before = Identity::of(&pre);
            // 2. Userspace canonicalise-and-prefix. Defence in depth; see the module docs.
            match std::fs::canonicalize(self.base.join(name)) {
                Ok(real) if is_within(&self.base, &real) => {}
                Ok(_) => return Err(self.refuse(name, PathRefusal::OutsideBase)),
                Err(e) => {
                    return Err(Error::IoError {
                        source: self.source.clone(),
                        kind: IoKind::from(e.kind()),
                    });
                }
            }
            // The window the identity check exists for. Tests swap the entry here.
            between();
            // 3. Open relative to the held directory.
            let (fd, containment) = self.open_beneath(name)?;
            // 4. Compare the OPENED descriptor with what was captured before the open.
            let post = fstat(&fd).map_err(|e| self.io(e))?;
            if FileType::from_raw_mode(post.st_mode) != FileType::RegularFile {
                return Err(self.refuse(name, PathRefusal::NotRegularFile));
            }
            if Identity::of(&post) != before {
                return Err(self.refuse(name, PathRefusal::IdentityChanged));
            }
            Ok(Opened {
                file: File::from(fd),
                containment,
            })
        }

        fn open_beneath(&self, name: &str) -> Result<(OwnedFd, Containment), Error> {
            // `NONBLOCK` so an entry swapped for a FIFO cannot hang the open; `NOCTTY` so a
            // swapped-in terminal device cannot become the controlling terminal.
            let flags = OFlags::RDONLY
                | OFlags::CLOEXEC
                | OFlags::NONBLOCK
                | OFlags::NOCTTY
                | OFlags::NOFOLLOW;
            if self.kernel_beneath {
                let resolve =
                    ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS;
                match openat2(&self.dir, name, flags, Mode::empty(), resolve) {
                    Ok(fd) => return Ok((fd, Containment::KernelBeneath)),
                    Err(Errno::LOOP) => return Err(self.refuse(name, self.classify_symlink(name))),
                    Err(Errno::XDEV) => return Err(self.refuse(name, PathRefusal::OutsideBase)),
                    // Kernel older than 5.6, or a seccomp profile that blocks the syscall: use
                    // the fallback below. Any other errno is a real failure.
                    Err(Errno::NOSYS | Errno::PERM) => {}
                    Err(e) => return Err(self.io(e)),
                }
            }
            match openat(&self.dir, name, flags, Mode::empty()) {
                Ok(fd) => Ok((fd, Containment::Userspace)),
                Err(Errno::LOOP) => Err(self.refuse(name, self.classify_symlink(name))),
                Err(e) => Err(self.io(e)),
            }
        }
    }

    /// Whether this process can use `openat2` with the containment flags.
    fn probe_beneath(dir: &OwnedFd) -> bool {
        let resolve =
            ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS;
        openat2(
            dir,
            ".",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            resolve,
        )
        .is_ok()
    }
}

#[cfg(not(unix))]
mod imp {
    use super::{Containment, Glob, PathRefusal, refused};
    use crate::{Error, spec::Ident};
    use std::{fs::File, path::Path};

    #[derive(Debug)]
    pub struct Handle {
        source: Ident,
    }
    #[derive(Debug)]
    pub struct Opened {
        pub file: File,
        pub containment: Containment,
    }
    impl Handle {
        pub fn open(source: Ident, base_dir: &Path, _glob: Glob) -> Result<Self, Error> {
            // Fail closed: without descriptor-relative opens there is no containment to offer.
            Err(refused(
                &source,
                &base_dir.to_string_lossy(),
                PathRefusal::PlatformUnsupported,
            ))
        }
        pub fn child(&self, _name: &str, _glob: Glob) -> Result<Self, Error> {
            Err(Error::EngineUnavailable)
        }
        pub fn containment(&self) -> Containment {
            let _ = &self.source;
            Containment::Userspace
        }
        pub fn force_userspace(&mut self) {}
        pub fn list(&self) -> Result<Vec<String>, Error> {
            Ok(Vec::new())
        }
        pub fn open_file(&self, name: &str, _between: &mut dyn FnMut()) -> Result<Opened, Error> {
            Err(refused(
                &self.source,
                name,
                PathRefusal::PlatformUnsupported,
            ))
        }
    }
}

/// A resolved, contained source directory. Cheap to keep and share by reference; it owns one
/// directory descriptor.
#[derive(Debug)]
pub struct SourceDir {
    handle: imp::Handle,
}

/// A regular file that passed containment, with the mechanism that contained it.
#[derive(Debug)]
pub struct OpenedFile {
    file: File,
    containment: Containment,
}
impl OpenedFile {
    /// The open, read-only file.
    pub fn into_file(self) -> File {
        self.file
    }
    /// Which mechanism contained this open.
    pub fn containment(&self) -> Containment {
        self.containment
    }
}

impl SourceDir {
    /// Resolves a **configured** source name to its directory: an unknown name is
    /// `source_unknown`, as is a source that is not a log source. Nothing is guessed.
    pub fn open(config: &Config, name: &str) -> Result<Self, Error> {
        let source = Ident::new(name)?;
        match config.sources.get(&source) {
            Some(SourceConfig::Logs { base_dir, glob, .. }) => {
                Self::open_dir(source, Path::new(base_dir), glob)
            }
            _ => Err(Error::SourceUnknown { source }),
        }
    }
    /// Opens an explicit directory under a source name. Used by [`SourceDir::open`] and by
    /// callers that already hold a validated configuration.
    pub fn open_dir(source: Ident, base_dir: &Path, glob: &str) -> Result<Self, Error> {
        let glob = Glob::new(glob)?;
        Ok(Self {
            handle: imp::Handle::open(source, base_dir, glob)?,
        })
    }
    /// Opens one child directory relative to this held directory, refusing symlinks and races.
    /// The child's glob selects files within it; the parent's glob does not restrict directories.
    pub fn child(&self, name: &str, glob: &str) -> Result<Self, Error> {
        Ok(Self {
            handle: self.handle.child(name, Glob::new(glob)?)?,
        })
    }
    /// The mechanism an open will use right now.
    pub fn containment(&self) -> Containment {
        self.handle.containment()
    }
    /// File names in the directory matching the configured glob, sorted. Names that are not
    /// UTF-8 are skipped. A listing is a hint: every file is still checked when opened.
    pub fn list(&self) -> Result<Vec<String>, Error> {
        self.handle.list()
    }
    /// Opens `name` (a single file name from [`SourceDir::list`]) read-only, or refuses.
    pub fn open_file(&self, name: &str) -> Result<OpenedFile, Error> {
        self.open_file_with_hook(name, &mut || {})
    }
    /// Test seam: runs `between` after the identity of the entry has been captured and before it
    /// is opened, which is exactly the window a check-then-open race lives in.
    #[doc(hidden)]
    pub fn open_file_with_hook(
        &self,
        name: &str,
        between: &mut dyn FnMut(),
    ) -> Result<OpenedFile, Error> {
        self.handle.open_file(name, between).map(|o| OpenedFile {
            file: o.file,
            containment: o.containment,
        })
    }
    /// Test seam: disables the `openat2` path so the portable fallback can be exercised on a
    /// kernel that has it. It only ever weakens containment to the fallback.
    #[doc(hidden)]
    pub fn force_userspace_fallback(mut self) -> Self {
        self.handle.force_userspace();
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_prefix_not_string_prefix() {
        let base = Path::new("/var/log/nginx");
        assert!(is_within(base, Path::new("/var/log/nginx")));
        assert!(is_within(base, Path::new("/var/log/nginx/access.log")));
        assert!(!is_within(base, Path::new("/var/log/nginx-evil")));
        assert!(!is_within(
            base,
            Path::new("/var/log/nginx-evil/access.log")
        ));
        assert!(!is_within(base, Path::new("/var/log")));
    }

    #[test]
    fn glob_semantics() {
        let g = Glob::new("access.log*").unwrap();
        assert!(g.is_match("access.log"));
        assert!(g.is_match("access.log.3"));
        assert!(!g.is_match("error.log"));
        assert!(!g.is_match("xaccess.log"));
        let star = Glob::new("*").unwrap();
        assert!(star.is_match("a"));
        assert!(!star.is_match(".hidden"));
        let q = Glob::new("laravel-????-??-??.log").unwrap();
        assert!(q.is_match("laravel-2026-12-04.log"));
        assert!(!q.is_match("laravel-2026-12-04.logx"));
        assert!(Glob::new("").is_err());
        assert!(Glob::new("a/b").is_err());
        assert!(Glob::new("a\0b").is_err());
        // Pathological pattern stays quick.
        let nasty = Glob::new("*a*a*a*a*a*a*a*a*a*b").unwrap();
        assert!(!nasty.is_match(&"a".repeat(200)));
    }

    #[test]
    fn plain_names() {
        for bad in ["", ".", "..", "a/b", "../x", "/etc/passwd", "a\0b"] {
            assert!(!plain_name(bad), "{bad:?}");
        }
        assert!(!plain_name(&"a".repeat(256)));
        assert!(plain_name("access.log.3"));
    }
}
