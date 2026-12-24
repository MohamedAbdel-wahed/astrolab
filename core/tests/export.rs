//! Publishing and naming exports: what the writer refuses on its own, whatever its caller checked.
#![cfg(unix)]
use astrolab::{
    Error,
    error::SpecIssue,
    export::{ExportError, Unsupported, output_for, publish},
    spec::{Compression, Output},
};
use rustix::fs::{FileType, Mode, mknodat};
use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::symlink,
    path::PathBuf,
    sync::{
        atomic::{AtomicU32, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

static COUNTER: AtomicU32 = AtomicU32::new(0);
struct Tmp(PathBuf);
impl Tmp {
    fn new(tag: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let raw = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("export-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&raw);
        fs::create_dir_all(&raw).unwrap();
        Self(raw)
    }
}
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_name_that_is_not_one_plain_component_is_refused_before_anything_is_made() {
    let tmp = Tmp::new("names");
    let dir = tmp.0.join("exports");
    let long = "a".repeat(256);
    let shape = ExportError::Core(Error::SpecInvalid {
        issue: SpecIssue::Shape,
    });
    for name in ["", ".", "..", "a/b", "../a", "a\0b", long.as_str()] {
        assert_eq!(
            publish(&dir, name, true, b"x"),
            Err(shape.clone()),
            "{name:?}"
        );
        assert!(!dir.exists(), "{name:?}");
    }
    publish(&dir, &long[..255], false, b"x").unwrap();
}

#[test]
fn an_export_directory_that_is_a_symlink_or_a_fifo_is_refused() {
    let tmp = Tmp::new("dir");
    let outside = tmp.0.join("outside");
    fs::create_dir(&outside).unwrap();
    let link = tmp.0.join("link");
    symlink(&outside, &link).unwrap();
    assert!(publish(&link, "a.csv", true, b"x").is_err());
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);

    // Opening a FIFO to read it would wait for a writer for ever.
    let fifo = tmp.0.join("fifo");
    mknodat(
        rustix::fs::CWD,
        &fifo,
        FileType::Fifo,
        Mode::from_raw_mode(0o600),
        0,
    )
    .unwrap();
    let (done, wait) = mpsc::channel();
    thread::spawn(move || done.send(publish(&fifo, "a.csv", true, b"x").is_err()));
    assert_eq!(wait.recv_timeout(Duration::from_secs(20)), Ok(true));
}

#[test]
fn a_file_planted_at_the_temporary_name_is_never_written_through() {
    let tmp = Tmp::new("temp");
    let victim = tmp.0.join("victim");
    fs::write(&victim, "keep").unwrap();
    // The names this process will use next: only this file's tests publish in it.
    for n in 0..64 {
        let name = format!(".astrolab-export-{}-{n}.tmp", std::process::id());
        symlink(&victim, tmp.0.join(name)).unwrap();
    }
    assert!(publish(&tmp.0, "a.csv", true, b"x").is_err());
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
}

#[test]
fn each_refusal_has_its_own_words_and_parquet_is_named_by_its_extension() {
    assert!(matches!(
        output_for("a.parquet", Compression::None, false),
        Ok(Output::Parquet { .. })
    ));
    let all = [
        ExportError::Core(Error::Timeout),
        ExportError::TargetExists,
        ExportError::Unsupported(Unsupported::Parquet),
        ExportError::Unsupported(Unsupported::Compression),
    ];
    let said: BTreeSet<String> = all.iter().map(ToString::to_string).collect();
    assert_eq!(said.len(), all.len());
    assert!(!said.contains(""));
}
