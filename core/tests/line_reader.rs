//! `LineReader` over a reader that fails part of the way.
use astrolab::parsers::{Line, LineReader};
use std::io::{Error, ErrorKind, Read};

/// One result per `read`, then end of input.
struct Script(Vec<Result<&'static [u8], ErrorKind>>);
impl Read for Script {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.0.is_empty() {
            return Ok(0);
        }
        let bytes = self.0.remove(0).map_err(Error::from)?;
        buf[..bytes.len()].copy_from_slice(bytes);
        Ok(bytes.len())
    }
}

#[test]
fn an_interrupted_read_is_tried_again() {
    let script = Script(vec![Err(ErrorKind::Interrupted), Ok(b"one\n")]);
    let mut lines = LineReader::new(script, 100);
    assert_eq!(lines.next_line().unwrap(), Some(Line::Text(b"one")));
    assert_eq!(lines.next_line().unwrap(), None);
}

#[test]
fn any_other_read_error_is_returned() {
    let script = Script(vec![Err(ErrorKind::PermissionDenied), Ok(b"one\n")]);
    let mut lines = LineReader::new(script, 100);
    let error = lines.next_line().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);
}
