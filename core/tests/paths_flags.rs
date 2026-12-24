//! Containment details of `paths`: what each open asks the kernel for, what a listing and an open
//! refuse, and that a directory swapped during an open is noticed.
#![cfg(target_os = "linux")]
use astrolab::{
    Error,
    error::PathRefusal,
    paths::{Containment, SourceDir, with_refusal_observer},
    spec::Ident,
};
use rustix::fs::{CWD, OFlags, RenameFlags, renameat_with};
use std::{
    fs,
    os::{fd::AsRawFd, unix::fs::symlink},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

static COUNTER: AtomicU32 = AtomicU32::new(0);
struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let raw = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("paths-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&raw);
        fs::create_dir_all(&raw).unwrap();
        Self(fs::canonicalize(raw).unwrap())
    }
    fn dir(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(&path).unwrap();
        path
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn source(base: &Path, glob: &str) -> Result<SourceDir, Error> {
    SourceDir::open_dir(Ident::new("app").unwrap(), base, glob)
}

/// The `flags:` line the kernel reports for one of this process's descriptors.
fn flags_of(fd: i32) -> u32 {
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{fd}")).unwrap();
    let line = info.lines().find_map(|l| l.strip_prefix("flags:")).unwrap();
    u32::from_str_radix(line.trim(), 8).unwrap()
}

fn assert_has(flags: u32, wanted: &[(&str, OFlags)]) {
    for (name, flag) in wanted {
        assert_eq!(
            flags & flag.bits(),
            flag.bits(),
            "{name} missing: {flags:o}"
        );
    }
}

#[test]
fn the_held_directory_is_opened_as_a_directory_without_following_or_inheriting() {
    let tmp = Tmp::new("dirflags");
    let base = tmp.dir("logs");
    let _held = source(&base, "*").unwrap();
    let held: Vec<u32> = fs::read_dir("/proc/self/fd")
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| fs::read_link(e.path()).is_ok_and(|to| to == base))
        .map(|e| flags_of(e.file_name().to_str().unwrap().parse().unwrap()))
        .collect();
    assert_eq!(held.len(), 1, "one descriptor for the directory");
    assert_has(
        held[0],
        &[
            ("O_DIRECTORY", OFlags::DIRECTORY),
            ("O_NOFOLLOW", OFlags::NOFOLLOW),
            ("O_CLOEXEC", OFlags::CLOEXEC),
        ],
    );
}

#[test]
fn a_file_is_opened_nonblocking_without_following_or_inheriting() {
    let tmp = Tmp::new("fileflags");
    let base = tmp.dir("logs");
    fs::write(base.join("a.log"), "x").unwrap();
    for held in [
        source(&base, "*").unwrap(),
        source(&base, "*").unwrap().force_userspace_fallback(),
    ] {
        let file = held.open_file("a.log").unwrap().into_file();
        assert_has(
            flags_of(file.as_raw_fd()),
            &[
                ("O_NONBLOCK", OFlags::NONBLOCK),
                ("O_NOFOLLOW", OFlags::NOFOLLOW),
                ("O_CLOEXEC", OFlags::CLOEXEC),
            ],
        );
    }
}

#[test]
fn a_base_that_is_a_file_is_an_io_error() {
    let tmp = Tmp::new("notdir");
    let file = tmp.0.join("plain");
    fs::write(&file, "x").unwrap();
    let error = source(&file, "*").unwrap_err();
    assert!(matches!(error, Error::IoError { .. }), "{error:?}");
}

#[test]
fn a_listing_never_names_the_directory_itself_or_its_parent() {
    let tmp = Tmp::new("dots");
    let base = tmp.dir("logs");
    fs::write(base.join(".hidden"), "x").unwrap();
    assert_eq!(source(&base, ".*").unwrap().list().unwrap(), [".hidden"]);
}

/// The held directory is moved aside and its path now leads elsewhere: the entry still looks like
/// a regular file through the held descriptor, and only the path check can tell.
#[test]
fn a_file_whose_path_now_leads_outside_the_base_is_refused() {
    let tmp = Tmp::new("moved");
    let base = tmp.dir("logs");
    let other = tmp.dir("elsewhere");
    fs::write(base.join("a.log"), "inside").unwrap();
    fs::write(other.join("a.log"), "outside").unwrap();
    let held = source(&base, "*").unwrap();
    fs::rename(&base, tmp.0.join("moved")).unwrap();
    symlink(&other, &base).unwrap();
    let error = held.open_file("a.log").unwrap_err();
    assert!(
        matches!(
            error,
            Error::PathRefused {
                reason: PathRefusal::OutsideBase,
                ..
            }
        ),
        "{error:?}"
    );
}

/// Exchanges `a` and `b` as fast as it can while `open` runs, until `open` reports that what it
/// opened is not what it looked at. Without that comparison it never does.
fn swaps_are_noticed(a: &Path, b: &Path, open: impl Fn() -> Result<(), Error>) {
    let stop = AtomicBool::new(false);
    let noticed = std::thread::scope(|scope| {
        scope.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                renameat_with(CWD, a, CWD, b, RenameFlags::EXCHANGE).unwrap();
            }
        });
        let deadline = Instant::now() + Duration::from_secs(30);
        let noticed = loop {
            match open() {
                Err(Error::PathRefused {
                    reason: PathRefusal::IdentityChanged,
                    ..
                }) => break true,
                _ if Instant::now() > deadline => break false,
                _ => {}
            }
        };
        stop.store(true, Ordering::Relaxed);
        noticed
    });
    assert!(noticed, "a directory swapped during the open was accepted");
}

#[test]
fn a_base_directory_swapped_while_it_is_opened_is_refused() {
    let tmp = Tmp::new("swapbase");
    let (a, b) = (tmp.dir("a"), tmp.dir("b"));
    swaps_are_noticed(&a, &b, || source(&a, "*").map(drop));
}

#[test]
fn a_child_directory_swapped_while_it_is_opened_is_refused() {
    let tmp = Tmp::new("swapchild");
    let base = tmp.dir("logs");
    let (a, b) = (tmp.dir("logs/a"), tmp.dir("logs/b"));
    let held = source(&base, "*").unwrap();
    swaps_are_noticed(&a, &b, || held.child("a", "*").map(drop));
}

#[test]
fn a_refusal_observer_is_put_back_when_its_scope_ends() {
    let tmp = Tmp::new("observer");
    let held = source(&tmp.0, "*").unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let observer = |tag: &'static str| {
        let seen = Arc::clone(&seen);
        Arc::new(move |_: &Ident, _: &str, _: PathRefusal| seen.lock().unwrap().push(tag))
    };
    let refuse = || assert!(held.open_file("..").is_err());
    with_refusal_observer(observer("outer"), || {
        with_refusal_observer(observer("inner"), refuse);
        refuse();
    });
    refuse();
    assert_eq!(*seen.lock().unwrap(), ["inner", "outer"]);
}

#[test]
fn containment_says_which_mechanism_it_is() {
    assert_eq!(
        Containment::KernelBeneath.to_string(),
        "openat2(RESOLVE_BENEATH|RESOLVE_NO_SYMLINKS)"
    );
    assert_eq!(
        Containment::Userspace.to_string(),
        "openat(O_NOFOLLOW) + identity check"
    );
}
