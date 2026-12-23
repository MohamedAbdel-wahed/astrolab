//! The console commands the provider registers.
mod compact;
mod doctor;
mod install;
mod make_report;

pub(crate) use compact::Compact;
pub(crate) use doctor::Doctor;
pub(crate) use install::Install;
pub(crate) use make_report::MakeReport;

use std::path::{Path, PathBuf};

/// `storage.dir_mode` as permission bits.
fn parse_mode(text: &str) -> Option<u32> {
    u32::from_str_radix(text.trim_start_matches("0o"), 8)
        .ok()
        .filter(|mode| *mode <= 0o777)
}

/// Whether `path` is `root` or inside it once links are resolved. Either missing means no.
fn resolves_under(root: &Path, path: &Path) -> bool {
    let resolve = |path: &Path| -> Option<PathBuf> { std::fs::canonicalize(path).ok() };
    match (resolve(root), resolve(path)) {
        (Some(root), Some(path)) => path.starts_with(root),
        _ => false,
    }
}
