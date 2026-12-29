//! Bounded Content-Length framed JSON-RPC 2.0 stdio transport.

use std::fmt;
use std::io::{self, BufRead, Write};

use serde_json::{json, Value};

/// Maximum accepted LSP frame body size (16 MiB).
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const MAX_HEADER_LINE_BYTES: usize = 8 * 1024;
const MAX_HEADER_COUNT: usize = 64;

#[derive(Debug)]
pub enum ReadFrameError {
    Eof,
    TruncatedBody,
    MissingContentLength,
    InvalidContentLength(String),
    DuplicateContentLength,
    OversizedFrame(usize),
    InvalidHeaderLine,
    InvalidUtf8,
    InvalidJson(String),
    Io(io::Error),
}

impl ReadFrameError {
    /// Returns the JSON-RPC error code to emit, or `None` for clean EOF / I/O drop.
    pub fn jsonrpc_code(&self) -> Option<i64> {
        match self {
            Self::Eof | Self::Io(_) => None,
            Self::InvalidUtf8 | Self::InvalidJson(_) | Self::TruncatedBody => Some(-32700),
            Self::MissingContentLength
            | Self::InvalidContentLength(_)
            | Self::DuplicateContentLength
            | Self::OversizedFrame(_)
            | Self::InvalidHeaderLine => Some(-32600),
        }
    }

    /// True when stream framing can no longer be trusted and the read loop must stop.
    pub fn is_fatal(&self) -> bool {
        matches!(
            self,
            Self::Eof | Self::TruncatedBody | Self::OversizedFrame(_) | Self::InvalidHeaderLine | Self::Io(_)
        )
    }
}

impl fmt::Display for ReadFrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Eof => write!(f, "end of stream"),
            Self::TruncatedBody => write!(f, "truncated frame body"),
            Self::MissingContentLength => write!(f, "missing Content-Length header"),
            Self::InvalidContentLength(v) => write!(f, "invalid Content-Length header: {v}"),
            Self::DuplicateContentLength => write!(f, "conflicting duplicate Content-Length headers"),
            Self::OversizedFrame(n) => {
                write!(f, "frame length {n} exceeds limit {MAX_FRAME_BYTES} bytes")
            }
            Self::InvalidHeaderLine => write!(f, "invalid header line"),
            Self::InvalidUtf8 => write!(f, "frame body is not valid UTF-8"),
            Self::InvalidJson(e) => write!(f, "malformed JSON: {e}"),
            Self::Io(e) => write!(f, "I/O error: {e}"),
        }
    }
}

/// Reads a single `\n`-terminated line without allocating beyond `max_bytes`.
/// Returns `Ok(None)` only at clean EOF with zero bytes read.
fn read_line_bounded<R: BufRead>(reader: &mut R, max_bytes: usize) -> Result<Option<Vec<u8>>, ReadFrameError> {
    let mut line = Vec::new();
    loop {
        let buf = reader.fill_buf().map_err(ReadFrameError::Io)?;
        if buf.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                Err(ReadFrameError::TruncatedBody)
            };
        }
        let pos = buf.iter().position(|&b| b == b'\n');
        let take = pos.map_or(buf.len(), |i| i + 1);
        if line.len() + take > max_bytes {
            reader.consume(take);
            return Err(ReadFrameError::InvalidHeaderLine);
        }
        line.extend_from_slice(&buf[..take]);
        reader.consume(take);
        if pos.is_some() {
            return Ok(Some(line));
        }
    }
}

fn parse_content_length(raw: &str) -> Result<usize, ReadFrameError> {
    let trimmed = raw.trim_matches(|c| c == ' ' || c == '\t');
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ReadFrameError::InvalidContentLength(trimmed.to_string()));
    }
    trimmed
        .parse::<usize>()
        .map_err(|_| ReadFrameError::InvalidContentLength(trimmed.to_string()))
}

/// Reads one Content-Length framed JSON-RPC message from `reader`.
pub fn read_frame<R: BufRead>(reader: &mut R) -> Result<Value, ReadFrameError> {
    let mut content_length: Option<usize> = None;
    let mut header_err: Option<ReadFrameError> = None;
    let mut headers_seen = 0usize;

    loop {
        let line_bytes = match read_line_bounded(reader, MAX_HEADER_LINE_BYTES)? {
            Some(bytes) => bytes,
            None if headers_seen == 0 => return Err(ReadFrameError::Eof),
            None => return Err(ReadFrameError::TruncatedBody),
        };
        let trimmed = line_bytes
            .strip_suffix(b"\n")
            .unwrap_or(&line_bytes);
        let trimmed = trimmed.strip_suffix(b"\r").unwrap_or(trimmed);
        if trimmed.is_empty() {
            break;
        }
        headers_seen += 1;
        if headers_seen > MAX_HEADER_COUNT {
            return Err(ReadFrameError::InvalidHeaderLine);
        }
        let line = match std::str::from_utf8(trimmed) {
            Ok(s) => s,
            Err(_) => {
                if header_err.is_none() {
                    header_err = Some(ReadFrameError::InvalidUtf8);
                }
                continue;
            }
        };
        let Some((name, value)) = line.split_once(':') else {
            if header_err.is_none() {
                header_err = Some(ReadFrameError::InvalidHeaderLine);
            }
            continue;
        };
        if name.trim_matches(|c| c == ' ' || c == '\t').eq_ignore_ascii_case("content-length") {
            match parse_content_length(value) {
                Ok(len) => match content_length {
                    None => content_length = Some(len),
                    Some(prev) if prev == len => {}
                    Some(_) => {
                        if header_err.is_none() {
                            header_err = Some(ReadFrameError::DuplicateContentLength);
                        }
                    }
                },
                Err(e) => {
                    if header_err.is_none() {
                        header_err = Some(e);
                    }
                }
            }
        }
    }

    if let Some(err) = header_err {
        return Err(err);
    }
    let len = content_length.ok_or(ReadFrameError::MissingContentLength)?;
    if len > MAX_FRAME_BYTES {
        return Err(ReadFrameError::OversizedFrame(len));
    }

    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).map_err(|e| {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            ReadFrameError::TruncatedBody
        } else {
            ReadFrameError::Io(e)
        }
    })?;
    let text = std::str::from_utf8(&body).map_err(|_| ReadFrameError::InvalidUtf8)?;
    serde_json::from_str(text).map_err(|e| ReadFrameError::InvalidJson(e.to_string()))
}

/// Writes one JSON-RPC message with a `Content-Length` header and flushes `writer`.
pub fn write_message<W: Write>(writer: &mut W, value: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(value)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(&body)?;
    writer.flush()
}

/// Builds a JSON-RPC 2.0 success response.
pub fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

/// Builds a JSON-RPC 2.0 error response.
pub fn jsonrpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        },
    })
}

/// Builds a JSON-RPC 2.0 notification.
pub fn jsonrpc_notification(method: &str, params: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": params,
    })
}
