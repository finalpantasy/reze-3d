//! LSP 3.17 lifecycle and request/notification dispatch.

use serde_json::{json, Value};

use crate::analysis::{check_document, DocStore, LspDiagnostic, Position, Range};
use crate::transport::{jsonrpc_error, jsonrpc_notification, jsonrpc_result};

const ERR_INVALID_REQUEST: i64 = -32600;
const ERR_METHOD_NOT_FOUND: i64 = -32601;
const ERR_INVALID_PARAMS: i64 = -32602;
const ERR_NOT_INITIALIZED: i64 = -32002;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    BeforeInit,
    Running,
    Shutdown,
}

pub struct Server {
    state: State,
    docs: DocStore,
}

impl Default for Server {
    fn default() -> Self {
        Self::new()
    }
}

impl Server {
    pub fn new() -> Self {
        Self { state: State::BeforeInit, docs: DocStore::default() }
    }

    pub fn shutdown_seen(&self) -> bool {
        self.state == State::Shutdown
    }

    /// Processes one decoded JSON-RPC value, returning outgoing messages and optional exit code.
    pub fn handle_message(&mut self, msg: Value) -> (Vec<Value>, Option<i32>) {
        let Some(obj) = msg.as_object() else {
            return (vec![jsonrpc_error(Value::Null, ERR_INVALID_REQUEST, "request must be a JSON object")], None);
        };
        let id = obj.get("id").cloned();
        if let Some(ref raw_id) = id {
            if !matches!(raw_id, Value::String(_) | Value::Number(_) | Value::Null) {
                return (vec![jsonrpc_error(Value::Null, ERR_INVALID_REQUEST, "invalid request id type")], None);
            }
        }
        let reply_id = id.clone().unwrap_or(Value::Null);
        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return (vec![jsonrpc_error(reply_id, ERR_INVALID_REQUEST, "jsonrpc field must be \"2.0\"")], None);
        }
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            return (vec![jsonrpc_error(reply_id, ERR_INVALID_REQUEST, "missing or invalid method")], None);
        };
        let params = obj.get("params").unwrap_or(&Value::Null);

        if method == "exit" {
            let code = if self.state == State::Shutdown { 0 } else { 1 };
            return (Vec::new(), Some(code));
        }

        match self.state {
            State::BeforeInit => match method {
                "initialize" => {
                    let Some(req_id) = id else { return (Vec::new(), None); };
                    self.state = State::Running;
                    let result = json!({
                        "capabilities": {
                            "textDocumentSync": 1,
                            "completionProvider": {
                                "triggerCharacters": ["|", ">", "\"", "("]
                            },
                            "hoverProvider": true,
                            "definitionProvider": true,
                            "codeActionProvider": true
                        },
                        "serverInfo": {
                            "name": "reze-lsp",
                            "version": env!("CARGO_PKG_VERSION")
                        }
                    });
                    (vec![jsonrpc_result(req_id, result)], None)
                }
                _ => {
                    if let Some(req_id) = id {
                        (vec![jsonrpc_error(req_id, ERR_NOT_INITIALIZED, "server not initialized")], None)
                    } else {
                        (Vec::new(), None)
                    }
                }
            },
            State::Shutdown => {
                if let Some(req_id) = id {
                    (vec![jsonrpc_error(req_id, ERR_INVALID_REQUEST, "server is shutting down")], None)
                } else {
                    (Vec::new(), None)
                }
            }
            State::Running => self.dispatch_running(method, id, params),
        }
    }

    fn dispatch_running(&mut self, method: &str, id: Option<Value>, params: &Value) -> (Vec<Value>, Option<i32>) {
        match method {
            "initialize" => match id {
                Some(req_id) => (vec![jsonrpc_error(req_id, ERR_INVALID_REQUEST, "server already initialized")], None),
                None => (Vec::new(), None),
            },
            "initialized" => (Vec::new(), None),
            "shutdown" => {
                self.state = State::Shutdown;
                let out = id.into_iter().map(|req_id| jsonrpc_result(req_id, Value::Null)).collect();
                (out, None)
            }
            "textDocument/didOpen" => {
                let Some(doc) = params.get("textDocument") else { return (Vec::new(), None); };
                let (Some(uri), Some(text)) = (
                    doc.get("uri").and_then(Value::as_str),
                    doc.get("text").and_then(Value::as_str),
                ) else {
                    return (Vec::new(), None);
                };
                let version = doc.get("version").and_then(Value::as_i64).unwrap_or(0);
                let diags = self.docs.open(uri.to_string(), version, text.to_string());
                (vec![publish_diagnostics(uri, Some(version), diags)], None)
            }
            "textDocument/didChange" => {
                let Some(doc) = params.get("textDocument") else { return (Vec::new(), None); };
                let Some(uri) = doc.get("uri").and_then(Value::as_str) else { return (Vec::new(), None); };
                let version = doc.get("version").and_then(Value::as_i64).unwrap_or(0);
                let Some(changes) = params.get("contentChanges").and_then(Value::as_array) else {
                    return (Vec::new(), None);
                };
                let Some(text) = changes.last().and_then(|c| c.get("text")).and_then(Value::as_str) else {
                    return (Vec::new(), None);
                };
                let diags = self.docs.change(uri, version, text.to_string());
                (vec![publish_diagnostics(uri, Some(version), diags)], None)
            }
            "textDocument/didClose" => {
                let Some(uri) = params
                    .get("textDocument")
                    .and_then(|d| d.get("uri"))
                    .and_then(Value::as_str)
                else {
                    return (Vec::new(), None);
                };
                self.docs.close(uri);
                (vec![publish_diagnostics(uri, None, Vec::new())], None)
            }
            "textDocument/completion" => {
                let Some(req_id) = id else { return (Vec::new(), None); };
                let Some((uri, pos)) = parse_text_doc_pos(params) else {
                    return (vec![jsonrpc_error(req_id, ERR_INVALID_PARAMS, "invalid textDocument/position params")], None);
                };
                let items = self.docs.get(uri).map_or_else(Vec::new, |d| d.completion(pos));
                let result = json!({ "isIncomplete": false, "items": items });
                (vec![jsonrpc_result(req_id, result)], None)
            }
            "textDocument/hover" => {
                let Some(req_id) = id else { return (Vec::new(), None); };
                let Some((uri, pos)) = parse_text_doc_pos(params) else {
                    return (vec![jsonrpc_error(req_id, ERR_INVALID_PARAMS, "invalid textDocument/position params")], None);
                };
                let hover = self.docs.get(uri).and_then(|d| d.hover(pos));
                let result = hover.map_or(Value::Null, |h| serde_json::to_value(h).unwrap_or(Value::Null));
                (vec![jsonrpc_result(req_id, result)], None)
            }
            "textDocument/definition" => {
                let Some(req_id) = id else { return (Vec::new(), None); };
                let Some((uri, pos)) = parse_text_doc_pos(params) else {
                    return (vec![jsonrpc_error(req_id, ERR_INVALID_PARAMS, "invalid textDocument/position params")], None);
                };
                let loc = self.docs.get(uri).and_then(|d| d.definition(uri, pos));
                let result = loc.map_or(Value::Null, |l| serde_json::to_value(l).unwrap_or(Value::Null));
                (vec![jsonrpc_result(req_id, result)], None)
            }
            "textDocument/codeAction" => {
                let Some(req_id) = id else { return (Vec::new(), None); };
                let Some((uri, range)) = parse_text_doc_range(params) else {
                    return (vec![jsonrpc_error(req_id, ERR_INVALID_PARAMS, "invalid textDocument/codeAction params")], None);
                };
                let actions = self
                    .docs
                    .get(uri)
                    .map(|d| {
                        let diags = check_document(uri, &d.text);
                        crate::check::code_actions_for(uri, range, &diags)
                    })
                    .unwrap_or_default();
                (vec![jsonrpc_result(req_id, Value::Array(actions))], None)
            }
            _ => match id {
                Some(req_id) => (
                    vec![jsonrpc_error(req_id, ERR_METHOD_NOT_FOUND, format!("method not found: {method}"))],
                    None,
                ),
                None => (Vec::new(), None),
            },
        }
    }
}

fn parse_text_doc_pos(params: &Value) -> Option<(&str, Position)> {
    let uri = params.get("textDocument")?.get("uri")?.as_str()?;
    let pos = params.get("position")?;
    let line = u32::try_from(pos.get("line")?.as_u64()?).ok()?;
    let character = u32::try_from(pos.get("character")?.as_u64()?).ok()?;
    Some((uri, Position { line, character }))
}

fn parse_text_doc_range(params: &Value) -> Option<(&str, Range)> {
    let uri = params.get("textDocument")?.get("uri")?.as_str()?;
    let r = params.get("range")?;
    let start = r.get("start")?;
    let end = r.get("end")?;
    let sl = u32::try_from(start.get("line")?.as_u64()?).ok()?;
    let sc = u32::try_from(start.get("character")?.as_u64()?).ok()?;
    let el = u32::try_from(end.get("line")?.as_u64()?).ok()?;
    let ec = u32::try_from(end.get("character")?.as_u64()?).ok()?;
    Some((uri, Range { start: Position { line: sl, character: sc }, end: Position { line: el, character: ec } }))
}

fn publish_diagnostics(uri: &str, version: Option<i64>, diagnostics: Vec<LspDiagnostic>) -> Value {
    let mut params = json!({
        "uri": uri,
        "diagnostics": diagnostics,
    });
    if let Some(v) = version {
        params["version"] = json!(v);
    }
    jsonrpc_notification("textDocument/publishDiagnostics", params)
}
