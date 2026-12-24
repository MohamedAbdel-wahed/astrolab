//! The daemon wire protocol (`docs/architecture.md`, "Daemon protocol"): a `u32` big-endian byte
//! length, then that many bytes of UTF-8 JSON. One frame per message.
//!
//! Everything in here is pure parsing and formatting over bytes and `Read`/`Write`, so the framing
//! rules are testable without a socket.
use crate::error::{EngineError, RequestIssue};
use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};
use std::io::{self, Read, Write};

/// The only protocol version this engine speaks. It is independent of the spec version.
pub const PROTOCOL_VERSION: u64 = 1;
/// Versions listed in a `protocol_version_unsupported` reply.
pub const SUPPORTED_VERSIONS: &[u64] = &[PROTOCOL_VERSION];
/// Request frames above this many bytes close the connection without their body being read.
pub const MAX_REQUEST_FRAME: usize = 262_144;
/// The longest accepted request `id`.
pub const MAX_ID_BYTES: usize = 128;

/// The closed set of operations. An unknown name is an error, never a default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// Run a spec and return rows.
    Query,
    /// Read the entries of a log source (`docs/log-entries.md`).
    Entries,
    /// Run a spec and write the result to a file in the export directory.
    Export,
    /// Redact, sequence and append a batch of events.
    Ingest,
    /// Compact raw events into Parquet.
    Compact,
    /// Build rollups (phase 2e).
    Aggregate,
    /// Delete data past retention (phase 2e).
    Prune,
    /// Liveness and protocol check.
    Ping,
    /// Engine, protocol and spec versions.
    Version,
}
impl Op {
    /// Every op, in documentation order.
    pub const ALL: [Op; 9] = [
        Op::Query,
        Op::Entries,
        Op::Export,
        Op::Ingest,
        Op::Compact,
        Op::Aggregate,
        Op::Prune,
        Op::Ping,
        Op::Version,
    ];
    /// The wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Op::Query => "query",
            Op::Entries => "entries",
            Op::Export => "export",
            Op::Ingest => "ingest",
            Op::Compact => "compact",
            Op::Aggregate => "aggregate",
            Op::Prune => "prune",
            Op::Ping => "ping",
            Op::Version => "version",
        }
    }
    /// Looks an op up by its exact wire name.
    pub fn parse(name: &str) -> Option<Op> {
        Self::ALL.into_iter().find(|op| op.as_str() == name)
    }
    /// Ops that read data for a caller, and so are gated by the concurrency semaphore.
    pub const fn is_query_like(self) -> bool {
        matches!(self, Op::Query | Op::Entries | Op::Export)
    }
}

/// What reading one frame produced.
#[derive(Debug)]
pub enum Frame {
    /// The peer closed the connection cleanly between frames.
    Eof,
    /// One complete frame body.
    Body(Vec<u8>),
}

/// Why a frame could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    /// The declared length exceeds the cap. **The body has not been read.**
    TooLarge,
    /// The connection ended or timed out part-way through a frame.
    Incomplete,
}

/// Reads one frame. A declared length over `max` returns [`FrameError::TooLarge`] having consumed
/// only the four header bytes, so an attacker announcing a gigabyte costs nothing.
pub fn read_frame<R: Read>(reader: &mut R, max: usize) -> Result<Frame, FrameError> {
    let mut header = [0u8; 4];
    let mut filled = 0;
    while filled < header.len() {
        match reader.read(&mut header[filled..]) {
            Ok(0) if filled == 0 => return Ok(Frame::Eof),
            Ok(0) => return Err(FrameError::Incomplete),
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return Err(FrameError::Incomplete),
        }
    }
    let declared = u32::from_be_bytes(header) as usize;
    if declared > max {
        return Err(FrameError::TooLarge);
    }
    let mut body = vec![0u8; declared];
    reader
        .read_exact(&mut body)
        .map_err(|_| FrameError::Incomplete)?;
    Ok(Frame::Body(body))
}

/// Writes `body` with its length prefix as one write call's worth of bytes.
pub fn write_frame<W: Write>(writer: &mut W, body: &[u8]) -> io::Result<()> {
    let length = u32::try_from(body.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame too large"))?;
    let mut framed = Vec::with_capacity(body.len() + 4);
    framed.extend_from_slice(&length.to_be_bytes());
    framed.extend_from_slice(body);
    writer.write_all(&framed)?;
    writer.flush()
}

/// A validated request.
#[derive(Debug)]
pub struct Request {
    /// Caller-chosen correlation id, echoed in the reply.
    pub id: String,
    /// The operation.
    pub op: Op,
    /// The payload's exact JSON text; `{}` when the request carried none.
    pub payload: String,
}

/// The result of parsing one frame body.
#[derive(Debug)]
pub enum Parsed {
    /// A well-formed request.
    Request(Request),
    /// A refusal to send back.
    Reject {
        /// The caller's `id` when it could be recovered.
        id: Option<String>,
        /// What to tell the caller.
        error: EngineError,
        /// Whether the connection must close after the reply.
        close: bool,
    },
}

/// First pass: just enough to decide the protocol version before anything else is interpreted.
#[derive(Deserialize)]
struct Head {
    protocol_version: Value,
    #[serde(default)]
    id: Option<Value>,
}
/// Second pass: the closed request object.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire {
    protocol_version: u64,
    id: String,
    op: String,
    #[serde(default)]
    payload: Option<Box<RawValue>>,
}

fn reject(id: Option<String>, error: EngineError, close: bool) -> Parsed {
    Parsed::Reject { id, error, close }
}
fn id_of(value: &Option<Value>) -> Option<String> {
    match value {
        Some(Value::String(s)) if s.len() <= MAX_ID_BYTES => Some(s.clone()),
        _ => None,
    }
}
fn is_syntax(error: &serde_json::Error) -> bool {
    use serde_json::error::Category;
    matches!(error.classify(), Category::Syntax | Category::Eof)
}

/// Parses one request frame. The order is the contract:
///
/// 1. UTF-8, then JSON syntax;
/// 2. `protocol_version` must be exactly the integer `1` -- anything else is
///    `protocol_version_unsupported` and the connection closes. There is no negotiation;
/// 3. the strict envelope (`deny_unknown_fields`, duplicate keys rejected by serde);
/// 4. the `op` against the closed enum.
pub fn parse_request(body: &[u8]) -> Parsed {
    if body.is_empty() {
        return reject(
            None,
            EngineError::InvalidRequest(RequestIssue::EmptyFrame),
            true,
        );
    }
    let Ok(text) = std::str::from_utf8(body) else {
        return reject(
            None,
            EngineError::InvalidRequest(RequestIssue::NotUtf8),
            true,
        );
    };
    let head: Head = match serde_json::from_str(text) {
        Ok(head) => head,
        Err(e) if is_syntax(&e) => {
            return reject(
                None,
                EngineError::InvalidRequest(RequestIssue::NotJson),
                true,
            );
        }
        Err(_) => {
            return reject(
                None,
                EngineError::InvalidRequest(RequestIssue::EnvelopeShape),
                true,
            );
        }
    };
    let id = id_of(&head.id);
    if head.protocol_version.as_u64() != Some(PROTOCOL_VERSION) {
        return reject(
            id,
            EngineError::Core(astrolab_core::Error::ProtocolVersionUnsupported),
            true,
        );
    }
    let wire: Wire = match serde_json::from_str(text) {
        Ok(wire) => wire,
        Err(_) => {
            return reject(
                id,
                EngineError::InvalidRequest(RequestIssue::EnvelopeShape),
                true,
            );
        }
    };
    if wire.protocol_version != PROTOCOL_VERSION {
        return reject(
            id,
            EngineError::Core(astrolab_core::Error::ProtocolVersionUnsupported),
            true,
        );
    }
    if wire.id.len() > MAX_ID_BYTES {
        return reject(
            None,
            EngineError::InvalidRequest(RequestIssue::IdInvalid),
            true,
        );
    }
    let Some(op) = Op::parse(&wire.op) else {
        return reject(Some(wire.id), EngineError::UnknownOp, false);
    };
    let payload = wire
        .payload
        .map_or_else(|| "{}".to_owned(), |raw| raw.get().to_owned());
    Parsed::Request(Request {
        id: wire.id,
        op,
        payload,
    })
}

/// A success reply body.
pub fn ok_body(id: &str, result: &Value) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "protocol_version": PROTOCOL_VERSION,
        "id": id,
        "ok": true,
        "result": result,
    }))
    .unwrap_or_else(|_| error_body(Some(id), &EngineError::Internal))
}

/// A failure reply body. Never carries a `result`, so a limit error cannot arrive with rows.
pub fn error_body(id: Option<&str>, error: &EngineError) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "protocol_version": PROTOCOL_VERSION,
        "id": id,
        "ok": false,
        "error": error.to_value(),
    }))
    .unwrap_or_else(|_| br#"{"protocol_version":1,"id":null,"ok":false,"error":{"code":"internal_error","message":"internal error","details":{}}}"#.to_vec())
}
