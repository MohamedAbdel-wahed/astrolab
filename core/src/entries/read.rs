//! Reading a log file from its end, in blocks, without ever holding a whole line or record.
use crate::{Error, error::IoKind, limits::runtime::Budget, spec::Ident};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
};

pub(super) const BLOCK: u64 = 64 * 1024;

/// Why a read did not happen.
pub(super) enum Stop {
    /// The request has read its share of bytes.
    Share,
    Fail(Error),
}
impl From<Error> for Stop {
    fn from(error: Error) -> Self {
        Self::Fail(error)
    }
}

/// What one request has read, and what it may.
pub(super) struct Meter {
    pub budget: Budget,
    used: u64,
    share: u64,
    source: Ident,
}
impl Meter {
    pub fn new(budget: Budget, share: u64, source: Ident) -> Self {
        Self {
            budget,
            used: 0,
            share,
            source,
        }
    }
    /// From here on, at most `bytes` more are read, and no more than the share had left.
    pub fn share_from_here(&mut self, bytes: u64) {
        self.share = self.share.min(self.used.saturating_add(bytes));
    }
    pub fn io(&self, error: &std::io::Error) -> Error {
        Error::IoError {
            source: self.source.clone(),
            kind: IoKind::from(error.kind()),
        }
    }
}

/// One file, with the block of it that was read last.
pub(super) struct Blocks {
    file: File,
    pub len: u64,
    base: u64,
    buf: Vec<u8>,
}
impl Blocks {
    pub fn new(file: File, len: u64) -> Self {
        Self {
            file,
            len,
            base: 0,
            buf: Vec::new(),
        }
    }

    /// Exactly `n` bytes from `from`. A file cut while it is read is an error, not a short line.
    fn fill(&mut self, from: u64, n: u64, out: &mut Vec<u8>, meter: &Meter) -> Result<(), Error> {
        out.clear();
        self.file
            .seek(SeekFrom::Start(from))
            .and_then(|_| (&self.file).take(n).read_to_end(out))
            .map_err(|e| meter.io(&e))?;
        if out.len() as u64 != n {
            return Err(meter.io(&std::io::ErrorKind::Interrupted.into()));
        }
        Ok(())
    }

    /// Makes the block the one that ends at `upto`, unless `upto - 1` is in it already.
    fn load(&mut self, upto: u64, meter: &mut Meter) -> Result<(), Stop> {
        if upto > self.base && upto <= self.base + self.buf.len() as u64 {
            return Ok(());
        }
        // The first block of a file is always read, so that every request gets somewhere.
        meter.budget.check()?;
        // A slow machine stops as at its share, with what it has, before the time is up.
        let late = meter.budget.elapsed_ms() >= meter.budget.limits.timeout_ms / 4 * 3;
        if (late || meter.used >= meter.share) && !self.buf.is_empty() {
            return Err(Stop::Share);
        }
        let base = upto.saturating_sub(BLOCK);
        let mut buf = std::mem::take(&mut self.buf);
        self.fill(base, upto - base, &mut buf, meter)?;
        meter.used = meter.used.saturating_add(upto - base);
        (self.base, self.buf) = (base, buf);
        Ok(())
    }

    /// The last line start before `*low`, which must not be 0. `*low` follows the search, so a
    /// search that is stopped goes on from where it was: no line starts from `*low` up to the
    /// position it had at the call.
    pub fn line_start_before(&mut self, low: &mut u64, meter: &mut Meter) -> Result<u64, Stop> {
        loop {
            // A line starts after a newline, so the newline is before `low - 1`.
            let upto = *low - 1;
            if upto == 0 {
                *low = 0;
                return Ok(0);
            }
            self.load(upto, meter)?;
            let end = usize::try_from(upto - self.base).unwrap_or(0);
            let block = self.buf.get(..end).unwrap_or(&[]);
            if let Some(at) = memchr::memrchr(b'\n', block) {
                *low = self.base + at as u64 + 1;
                return Ok(*low);
            }
            if self.base == 0 {
                *low = 0;
                return Ok(0);
            }
            *low = self.base + 1;
        }
    }

    /// Up to `n` bytes from `from`. They were looked at already, or are few: not metered.
    pub fn bytes(&mut self, from: u64, n: u64, meter: &Meter) -> Result<Vec<u8>, Error> {
        let n = n.min(self.len.saturating_sub(from));
        let end = self.base + self.buf.len() as u64;
        if from >= self.base && from + n <= end {
            let at = usize::try_from(from - self.base).unwrap_or(0);
            let len = usize::try_from(n).unwrap_or(0);
            return Ok(self.buf.get(at..at + len).unwrap_or(&[]).to_vec());
        }
        let mut out = Vec::new();
        self.fill(from, n, &mut out, meter)?;
        Ok(out)
    }
}
