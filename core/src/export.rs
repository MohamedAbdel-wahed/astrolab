//! Writing exports (`docs/security-and-limits.md`, "Exports"): the one place for the rules.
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
use crate::{
    Error,
    error::{IoKind, SpecIssue},
    result::{Column, ColumnType, QueryResult, Value},
    spec::{Compression, Ident, Output, Spec},
};
use serde::Serialize;
use std::{fmt, path::Path};

#[cfg(unix)]
static NEXT_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(unix)]
const FILE_MODE: u32 = 0o640;
#[cfg(unix)]
const DIR_MODE: u32 = 0o750;

/// A capability this build does not have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unsupported {
    /// Parquet export.
    Parquet,
    /// gzip / zstd compression.
    Compression,
}

/// Why an export was refused or failed. Kept apart from [`Error`], whose variants every adapter
/// checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportError {
    /// A core error.
    Core(Error),
    /// The target already exists and `output.overwrite` was false.
    TargetExists,
    /// Refused because this build cannot write it.
    Unsupported(Unsupported),
}
impl From<Error> for ExportError {
    fn from(error: Error) -> Self {
        Self::Core(error)
    }
}
impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Core(error) => error.fmt(f),
            Self::TargetExists => f.write_str(
                "an export with that file name already exists; set output.overwrite to replace it",
            ),
            Self::Unsupported(Unsupported::Parquet) => {
                f.write_str("parquet export is not available in this build")
            }
            Self::Unsupported(Unsupported::Compression) => {
                f.write_str("export compression is not available in this build")
            }
        }
    }
}
impl std::error::Error for ExportError {}

/// The export format named by a spec's `output`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// RFC 4180 CSV.
    Csv,
    /// One JSON object per line.
    Ndjson,
    /// Parquet.
    Parquet,
}
impl Format {
    /// The spec's name for the format.
    pub fn name(self) -> &'static str {
        match self {
            Format::Csv => "csv",
            Format::Ndjson => "ndjson",
            Format::Parquet => "parquet",
        }
    }
}

/// A spec's file `output`.
#[derive(Debug, Clone, Copy)]
pub struct FileOutput<'a> {
    /// The format.
    pub format: Format,
    /// One plain path component under the export directory.
    pub filename: &'a str,
    /// Requested compression.
    pub compression: Compression,
    /// Whether an existing file may be replaced.
    pub overwrite: bool,
}

/// The `output` that `filename` asks for: the extension (`csv`, `ndjson`, `parquet`) picks the
/// format. Any other name is refused.
pub fn output_for(
    filename: &str,
    compression: Compression,
    overwrite: bool,
) -> Result<Output, ExportError> {
    let extension = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    let filename = filename.to_owned();
    match extension.as_deref() {
        Some("csv") => Ok(Output::Csv {
            filename,
            compression,
            overwrite,
        }),
        Some("ndjson") => Ok(Output::Ndjson {
            filename,
            compression,
            overwrite,
        }),
        Some("parquet") => Ok(Output::Parquet {
            filename,
            compression,
            overwrite,
        }),
        _ => Err(shape()),
    }
}

fn shape() -> ExportError {
    ExportError::Core(Error::SpecInvalid {
        issue: SpecIssue::Shape,
    })
}

/// What was written: the answer's `export` object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Export {
    /// `csv` or `ndjson`.
    pub format: &'static str,
    /// The file's name under the export directory.
    pub filename: String,
    /// Data rows written.
    pub rows_written: usize,
    /// Size of the file.
    pub bytes_written: usize,
}

/// The spec's file output, or `None` for `rows`/absent.
pub fn file_output(spec: &Spec) -> Option<FileOutput<'_>> {
    let (format, filename, compression, overwrite) = match spec.output.as_ref()? {
        Output::Rows {} => return None,
        Output::Csv {
            filename,
            compression,
            overwrite,
        } => (Format::Csv, filename, compression, overwrite),
        Output::Parquet {
            filename,
            compression,
            overwrite,
        } => (Format::Parquet, filename, compression, overwrite),
        Output::Ndjson {
            filename,
            compression,
            overwrite,
        } => (Format::Ndjson, filename, compression, overwrite),
    };
    Some(FileOutput {
        format,
        filename,
        compression: *compression,
        overwrite: *overwrite,
    })
}

impl FileOutput<'_> {
    /// Refuses a file name the spec does not allow and what this build cannot write. Call it
    /// before spending a scan on the query.
    pub fn supported(&self) -> Result<(), ExportError> {
        // The rule is the spec parser's, so that a spec built in code meets it too.
        let named = serde_json::json!({ "format": "csv", "filename": self.filename });
        serde_json::from_value::<Output>(named).map_err(|_| shape())?;
        if self.format == Format::Parquet {
            return Err(ExportError::Unsupported(Unsupported::Parquet));
        }
        if self.compression != Compression::None {
            return Err(ExportError::Unsupported(Unsupported::Compression));
        }
        Ok(())
    }

    /// Renders `result` and publishes it under `export_dir`.
    pub fn write(&self, result: &QueryResult, export_dir: &Path) -> Result<Export, ExportError> {
        self.supported()?;
        let bytes = match self.format {
            Format::Csv => render_csv(result),
            _ => render_ndjson(result),
        };
        publish(export_dir, self.filename, self.overwrite, &bytes)?;
        Ok(Export {
            format: self.format.name(),
            filename: self.filename.to_owned(),
            rows_written: result.rows.len(),
            bytes_written: bytes.len(),
        })
    }
}

fn io_error(kind: std::io::ErrorKind) -> ExportError {
    // The source label is a fixed identifier; the OS error and its path text are dropped here.
    match Ident::new("exports") {
        Ok(source) => ExportError::Core(Error::IoError {
            source,
            kind: IoKind::from(kind),
        }),
        Err(e) => ExportError::Core(e),
    }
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
#[cfg(unix)]
pub fn publish(
    dir: &Path,
    filename: &str,
    overwrite: bool,
    bytes: &[u8],
) -> Result<(), ExportError> {
    if !plain(filename) {
        return Err(shape());
    }
    use rustix::fs::{self, AtFlags, Mode, OFlags, RenameFlags};
    use std::{fs::File, io::Write, os::unix::fs::PermissionsExt};

    let errno = |e: rustix::io::Errno| io_error(std::io::Error::from(e).kind());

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
        NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let fd = fs::openat(
        &dirfd,
        temp.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_bits_truncate(FILE_MODE),
    )
    .map_err(errno)?;
    let published = (|| -> Result<(), ExportError> {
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
                Err(rustix::io::Errno::EXIST) => Err(ExportError::TargetExists),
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

/// Publishing needs descriptor-relative operations that only the Unix builds have.
#[cfg(not(unix))]
pub fn publish(_: &Path, _: &str, _: bool, _: &[u8]) -> Result<(), ExportError> {
    Err(io_error(std::io::ErrorKind::Unsupported))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal(filename: &str, compression: Compression) -> Option<ExportError> {
        let format = if filename.ends_with(".parquet") {
            Format::Parquet
        } else {
            Format::Csv
        };
        let output = FileOutput {
            format,
            filename,
            compression,
            overwrite: false,
        };
        output.supported().err()
    }

    #[test]
    fn a_cell_with_a_space_at_either_end_is_quoted() {
        for (text, written) in [(" a", "\" a\""), ("a ", "\"a \""), ("a b", "a b")] {
            assert_eq!(quote(text), written);
        }
    }

    #[test]
    fn the_extension_picks_the_format() {
        assert!(matches!(
            output_for("a.CSV", Compression::None, false),
            Ok(Output::Csv { .. })
        ));
        assert!(matches!(
            output_for("a.ndjson", Compression::None, true),
            Ok(Output::Ndjson {
                overwrite: true,
                ..
            })
        ));
    }

    #[test]
    fn a_name_built_in_code_meets_the_spec_rule() {
        assert_eq!(refusal("a.csv", Compression::None), None);
        for name in ["../a.csv", "/tmp/a.csv", ".a.csv", "a b.csv"] {
            assert_eq!(refusal(name, Compression::None), Some(shape()), "{name}");
        }
        for name in ["a", "a.xlsx"] {
            let named = output_for(name, Compression::None, false);
            assert!(named.is_err(), "{name}");
        }
    }

    #[test]
    fn parquet_and_compression_are_refused() {
        assert_eq!(
            refusal("a.parquet", Compression::None),
            Some(ExportError::Unsupported(Unsupported::Parquet))
        );
        assert_eq!(
            refusal("a.csv", Compression::Gzip),
            Some(ExportError::Unsupported(Unsupported::Compression))
        );
    }
}
