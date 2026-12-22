//! Writing exports (`docs/security-and-limits.md`, "Exports").
//!
//! The export directory is opened **once** with `O_DIRECTORY | O_NOFOLLOW` and every later step is
//! relative to that descriptor, so a swapped parent component cannot redirect the write. The data
//! goes to a temp file created `O_EXCL | O_NOFOLLOW` and is published by `renameat`, so:
//!
//! * a reader sees nothing or the complete file, never a partial one;
//! * with `overwrite: false` the publish is `RENAME_NOREPLACE`, so an existing file (or a symlink
//!   planted at the target) is refused, not followed;
//! * with `overwrite: true` a symlink at the target is *replaced*, never written through.
//!
//! Modes are set with an explicit mode plus `fchmod`, never `umask` (decision A14).
use crate::error::EngineError;
use astrolab_core::{
    Error as CoreError,
    error::IoKind,
    result::{Column, ColumnType, QueryResult, Value},
    spec::Ident,
};
use rustix::fs::{self, AtFlags, Mode, OFlags, RenameFlags};
use std::{
    fs::File,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

const FILE_MODE: u32 = 0o640;
const DIR_MODE: u32 = 0o750;

fn io_error(kind: std::io::ErrorKind) -> EngineError {
    // The source label is a fixed identifier; the OS error and its path text are dropped here.
    match Ident::new("exports") {
        Ok(source) => EngineError::Core(CoreError::IoError {
            source,
            kind: IoKind::from(kind),
        }),
        Err(e) => EngineError::Core(e),
    }
}
fn errno(e: rustix::io::Errno) -> EngineError {
    io_error(std::io::Error::from(e).kind())
}

/// A name that is exactly one plain path component. The spec validator already guarantees this;
/// it is checked again here because this is the function that touches the filesystem.
fn plain(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && !name.bytes().any(|b| b == b'/' || b == 0)
}

/// Publishes `bytes` as `dir/filename` atomically.
pub fn publish(
    dir: &Path,
    filename: &str,
    overwrite: bool,
    bytes: &[u8],
) -> Result<(), EngineError> {
    if !plain(filename) {
        return Err(EngineError::Core(CoreError::SpecInvalid {
            issue: astrolab_core::error::SpecIssue::Shape,
        }));
    }
    if !dir.exists() {
        std::fs::create_dir_all(dir).map_err(|e| io_error(e.kind()))?;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(DIR_MODE));
    }
    let dirfd = fs::open(
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(errno)?;
    let temp = format!(
        ".astrolab-export-{}-{}.tmp",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    );
    let fd = fs::openat(
        &dirfd,
        temp.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_bits_truncate(FILE_MODE),
    )
    .map_err(errno)?;
    let published = (|| -> Result<(), EngineError> {
        fs::fchmod(&fd, Mode::from_bits_truncate(FILE_MODE)).map_err(errno)?;
        let mut file = File::from(fd);
        file.write_all(bytes).map_err(|e| io_error(e.kind()))?;
        file.sync_all().map_err(|e| io_error(e.kind()))?;
        drop(file);
        if overwrite {
            fs::renameat(&dirfd, temp.as_str(), &dirfd, filename).map_err(errno)
        } else {
            match fs::renameat_with(
                &dirfd,
                temp.as_str(),
                &dirfd,
                filename,
                RenameFlags::NOREPLACE,
            ) {
                Err(rustix::io::Errno::EXIST) => Err(EngineError::ExportTargetExists),
                other => other.map_err(errno),
            }
        }
    })();
    if published.is_err() {
        // Nothing was published; the temp name never becomes visible under the final name.
        let _ = fs::unlinkat(&dirfd, temp.as_str(), AtFlags::empty());
    }
    published
}

/// RFC 4180 CSV: a header of the declared columns, then one line per row. A text cell that begins
/// with `=`, `+`, `-`, `@`, tab or CR is prefixed with `'` so a spreadsheet will not evaluate it
/// as a formula (event properties are attacker-controlled). Money is written as exact integer
/// minor units, the same value the JSON carries, with no implicit scaling.
pub fn render_csv(result: &QueryResult) -> Vec<u8> {
    let columns = &result.meta.columns;
    let mut out = String::new();
    push_line(&mut out, columns.iter().map(|c| c.name.as_str().to_owned()));
    for row in &result.rows {
        push_line(
            &mut out,
            columns
                .iter()
                .map(|c| row.get(&c.name).map_or_else(String::new, |v| cell(c, v))),
        );
    }
    out.into_bytes()
}

/// One JSON object per line, in the declared column order.
pub fn render_ndjson(result: &QueryResult) -> Vec<u8> {
    let mut out = Vec::new();
    for row in &result.rows {
        let mut object = serde_json::Map::new();
        for column in &result.meta.columns {
            let value = row
                .get(&column.name)
                .and_then(|v| serde_json::to_value(v).ok())
                .unwrap_or(serde_json::Value::Null);
            object.insert(column.name.as_str().to_owned(), value);
        }
        if serde_json::to_writer(&mut out, &serde_json::Value::Object(object)).is_ok() {
            out.push(b'\n');
        }
    }
    out
}

fn push_line(out: &mut String, cells: impl Iterator<Item = String>) {
    for (i, text) in cells.enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&quote(&text));
    }
    out.push('\n');
}

fn quote(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) || text.starts_with(' ') || text.ends_with(' ') {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_owned()
    }
}

fn cell(column: &Column, value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::I64(n) => n.to_string(),
        Value::F64(f) => {
            serde_json::Number::from_f64(*f).map_or_else(String::new, |n| n.to_string())
        }
        Value::Timestamp(t) => t.to_string(),
        Value::Money { minor, .. } => minor.to_string(),
        Value::Str(s) => {
            let text_column = matches!(column.column_type, ColumnType::String {});
            if text_column && s.starts_with(['=', '+', '-', '@', '\t', '\r']) {
                format!("'{s}")
            } else {
                s.clone()
            }
        }
    }
}
