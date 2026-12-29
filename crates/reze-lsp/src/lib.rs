//! LSP 3.17 / JSON-RPC 2.0 stdio language server for `.rz` REZE scripts.

pub mod analysis;
pub mod check;
pub mod cli;
pub mod handlers;
pub mod transport;

use std::io::{BufRead, Write};

/// Runs the framed JSON-RPC loop until `exit` or fatal stream end. Returns the process exit code.
pub fn run_stdio<R: BufRead, W: Write>(reader: &mut R, writer: &mut W) -> i32 {
    let mut server = handlers::Server::new();
    loop {
        match transport::read_frame(reader) {
            Ok(msg) => {
                let (replies, exit) = server.handle_message(msg);
                for reply in replies {
                    if transport::write_message(writer, &reply).is_err() {
                        return 1;
                    }
                }
                if let Some(code) = exit {
                    return code;
                }
            }
            Err(transport::ReadFrameError::Eof) => {
                return if server.shutdown_seen() { 0 } else { 1 };
            }
            Err(err) => {
                let fatal = err.is_fatal();
                if let Some(code) = err.jsonrpc_code() {
                    let reply = transport::jsonrpc_error(serde_json::Value::Null, code, err.to_string());
                    if transport::write_message(writer, &reply).is_err() {
                        return 1;
                    }
                }
                if fatal {
                    return 1;
                }
            }
        }
    }
}
