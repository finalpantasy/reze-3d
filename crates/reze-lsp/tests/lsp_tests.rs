use std::io::{BufReader, Cursor, Read, Write};
use std::process::{Command, Stdio};
use std::time::Instant;

use reze_lsp::analysis::{byte_to_utf16, utf16_to_byte};
use reze_lsp::handlers::Server;
use reze_lsp::transport::{read_frame, write_message, ReadFrameError, MAX_FRAME_BYTES};
use serde_json::{json, Value};

fn init_server() -> Server {
    let mut s = Server::new();
    let (replies, exit) = s.handle_message(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "capabilities": {} }
    }));
    assert!(exit.is_none());
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0]["result"]["capabilities"]["textDocumentSync"], 1);
    let (n, _) = s.handle_message(json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }));
    assert!(n.is_empty());
    s
}

fn did_open(s: &mut Server, uri: &str, version: i64, text: &str) -> Vec<Value> {
    let (out, exit) = s.handle_message(json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {
            "textDocument": { "uri": uri, "languageId": "reze", "version": version, "text": text }
        }
    }));
    assert!(exit.is_none());
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["method"], "textDocument/publishDiagnostics");
    out[0]["params"]["diagnostics"].as_array().cloned().unwrap()
}

fn did_change(s: &mut Server, uri: &str, version: i64, text: &str) -> Vec<Value> {
    let (out, exit) = s.handle_message(json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didChange",
        "params": {
            "textDocument": { "uri": uri, "version": version },
            "contentChanges": [{ "text": text }]
        }
    }));
    assert!(exit.is_none());
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["method"], "textDocument/publishDiagnostics");
    out[0]["params"]["diagnostics"].as_array().cloned().unwrap()
}

fn did_close(s: &mut Server, uri: &str) -> Vec<Value> {
    let (out, exit) = s.handle_message(json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didClose",
        "params": { "textDocument": { "uri": uri } }
    }));
    assert!(exit.is_none());
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["method"], "textDocument/publishDiagnostics");
    out[0]["params"]["diagnostics"].as_array().cloned().unwrap()
}

fn request(s: &mut Server, id: i64, method: &str, params: Value) -> Value {
    let (out, exit) = s.handle_message(json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params
    }));
    assert!(exit.is_none());
    assert_eq!(out.len(), 1);
    out[0].clone()
}

fn frame_bytes(body: &str) -> Vec<u8> {
    format!("Content-Length: {}\r\n\r\n{}", body.len(), body).into_bytes()
}

#[test]
fn valid_script_produces_zero_diagnostics() {
    let mut s = init_server();
    let src = "let w = 90cm\nlet h = 1.2m\nshow box(w, h, 40cm) |> paint(\"#3a5f7d\", 0.4)\n";
    let diags = did_open(&mut s, "untitled:valid.rz", 1, src);
    assert!(diags.is_empty(), "expected 0 diagnostics, got {diags:?}");
}

#[test]
fn syntax_error_reports_accurate_line_and_column() {
    let mut s = init_server();
    let src = "let w = 1m\nshow box(w, 1m, 1m\n";
    let diags = did_open(&mut s, "untitled:syntax.rz", 1, src);
    assert!(!diags.is_empty(), "expected diagnostic for unclosed paren");
    assert_eq!(diags[0]["severity"], 1);
    assert_eq!(diags[0]["source"], "reze-lsp");
    assert_eq!(diags[0]["range"]["start"]["line"], 1);
    let msg = diags[0]["message"].as_str().unwrap();
    assert!(msg.contains("')'") || msg.contains("missing"), "unexpected message: {msg}");
}

#[test]
fn unit_mistake_and_unknown_keyword_emit_suggestions() {
    let mut s = init_server();
    let bad_unit = "show box(10px, 1m, 1m)\n";
    let unit_diags = did_open(&mut s, "untitled:unit.rz", 1, bad_unit);
    assert!(!unit_diags.is_empty(), "expected bad unit diagnostic");
    assert_eq!(unit_diags[0]["range"]["start"]["line"], 0);
    assert_eq!(unit_diags[0]["range"]["start"]["character"], 11);
    assert_eq!(unit_diags[0]["range"]["end"]["character"], 13);
    assert!(unit_diags[0]["message"].as_str().unwrap().contains("unknown unit"));

    let missing_unit = "show box(1, 2, 3)\n";
    let missing_diags = did_open(&mut s, "untitled:nounit.rz", 1, missing_unit);
    assert!(!missing_diags.is_empty(), "expected missing unit diagnostic");
    assert!(missing_diags[0]["message"].as_str().unwrap().contains("length"));

    let typo = "show bxo(1m, 1m, 1m)\n";
    let typo_diags = did_open(&mut s, "untitled:typo.rz", 1, typo);
    assert!(!typo_diags.is_empty(), "expected unknown keyword diagnostic");
    assert_eq!(typo_diags[0]["range"]["start"]["character"], 5);
    assert_eq!(typo_diags[0]["range"]["end"]["character"], 8);
    let msg = typo_diags[0]["message"].as_str().unwrap();
    assert!(msg.contains("did you mean 'box'"), "expected suggestion in: {msg}");
}

#[test]
fn did_change_fix_and_did_close_clear_diagnostics() {
    let mut s = init_server();
    let uri = "untitled:edit.rz";
    let broken = did_open(&mut s, uri, 1, "show bxo(1m, 1m, 1m)\n");
    assert!(!broken.is_empty());

    let fixed = did_change(&mut s, uri, 2, "show box(1m, 1m, 1m)\n");
    assert!(fixed.is_empty(), "expected cleared diagnostics, got {fixed:?}");

    let still_bad = did_change(&mut s, uri, 3, "show unknown_thing(1m)\n");
    assert!(!still_bad.is_empty());

    let closed = did_close(&mut s, uri);
    assert!(closed.is_empty(), "didClose must clear diagnostics");
}

#[test]
fn completion_returns_builtins_materials_units_and_user_symbols() {
    let mut s = init_server();
    let uri = "untitled:comp.rz";
    let src = "\
let cabinet_width = 80cm
fn leg_part(height) = cylinder(3cm, height)
show box(cabinet_width, 1m, 40cm) |> 
let m = texture(\"w\")
let u = 12c
let g = 
";
    did_open(&mut s, uri, 1, src);

    // Pipe completion after `|>` prioritizes step functions.
    let pipe = request(
        &mut s,
        10,
        "textDocument/completion",
        json!({ "textDocument": { "uri": uri }, "position": { "line": 2, "character": 37 } }),
    );
    let pipe_items: Vec<&str> = pipe["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap())
        .collect();
    assert!(pipe_items.contains(&"paint"), "pipe missing paint: {pipe_items:?}");
    assert!(pipe_items.contains(&"move"), "pipe missing move: {pipe_items:?}");
    assert!(pipe_items.contains(&"leg_part"), "pipe missing user fn");

    // Material completion inside `texture("w")`.
    let mat = request(
        &mut s,
        11,
        "textDocument/completion",
        json!({ "textDocument": { "uri": uri }, "position": { "line": 3, "character": 18 } }),
    );
    let mat_items: Vec<&str> = mat["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap())
        .collect();
    assert!(mat_items.contains(&"wood"), "material missing wood: {mat_items:?}");
    assert!(mat_items.contains(&"weathered_paint"));

    // Unit completion after `12c`.
    let unit = request(
        &mut s,
        12,
        "textDocument/completion",
        json!({ "textDocument": { "uri": uri }, "position": { "line": 4, "character": 11 } }),
    );
    let unit_items: Vec<&str> = unit["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap())
        .collect();
    assert_eq!(unit_items, vec!["cm"]);

    // General completion includes primitives, keywords, and user bindings.
    let gen = request(
        &mut s,
        13,
        "textDocument/completion",
        json!({ "textDocument": { "uri": uri }, "position": { "line": 5, "character": 8 } }),
    );
    let gen_items: Vec<&str> = gen["result"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap())
        .collect();
    assert!(gen_items.contains(&"box"));
    assert!(gen_items.contains(&"cabinet_width"));
    assert!(gen_items.contains(&"leg_part"));
    assert!(gen_items.contains(&"wood"));
    assert!(gen_items.contains(&"let"));
    assert!(gen_items.contains(&"mm"));
}

#[test]
fn hover_documents_builtins_units_materials_foreign_and_user_symbols() {
    let mut s = init_server();
    let uri = "untitled:hover.rz";
    let src = "\
# Main frame width
let frame_w = 1.2m
let turn_a = 45deg
show box(frame_w, 50cm, 40cm) |> texture(\"wood\", 40cm, \"#8a5a35\")
";
    did_open(&mut s, uri, 1, src);

    let user = request(
        &mut s,
        20,
        "textDocument/hover",
        json!({ "textDocument": { "uri": uri }, "position": { "line": 3, "character": 10 } }),
    );
    let uval = user["result"]["contents"]["value"].as_str().unwrap();
    assert!(uval.contains("frame_w") && uval.contains("Main frame width"), "hover: {uval}");

    let builtin = request(
        &mut s,
        21,
        "textDocument/hover",
        json!({ "textDocument": { "uri": uri }, "position": { "line": 3, "character": 6 } }),
    );
    let bval = builtin["result"]["contents"]["value"].as_str().unwrap();
    assert!(bval.contains("box(width, height, depth"), "hover: {bval}");

    let unit = request(
        &mut s,
        22,
        "textDocument/hover",
        json!({ "textDocument": { "uri": uri }, "position": { "line": 2, "character": 16 } }),
    );
    let unit_val = unit["result"]["contents"]["value"].as_str().unwrap();
    assert!(unit_val.contains("deg") && unit_val.contains("angle"), "hover: {unit_val}");

    let mat = request(
        &mut s,
        23,
        "textDocument/hover",
        json!({ "textDocument": { "uri": uri }, "position": { "line": 3, "character": 43 } }),
    );
    let mat_val = mat["result"]["contents"]["value"].as_str().unwrap();
    assert!(mat_val.contains("wood") && mat_val.contains("material"), "hover: {mat_val}");

    did_change(&mut s, uri, 2, "show intersect(a, b)\n");
    let foreign = request(
        &mut s,
        24,
        "textDocument/hover",
        json!({ "textDocument": { "uri": uri }, "position": { "line": 0, "character": 8 } }),
    );
    let fval = foreign["result"]["contents"]["value"].as_str().unwrap();
    assert!(fval.contains("common"), "foreign hover: {fval}");
}

#[test]
fn definition_jumps_to_local_declaration_and_returns_null_for_undefined() {
    let mut s = init_server();
    let uri = "untitled:def.rz";
    let src = "\
let radius = 12cm
fn post(radius) = cylinder(radius, 80cm)
show sphere(radius, 24) + post(5cm)
show missing_sym
";
    did_open(&mut s, uri, 1, src);

    // Parameter shadows top-level `radius` inside `post`.
    let param_def = request(
        &mut s,
        30,
        "textDocument/definition",
        json!({ "textDocument": { "uri": uri }, "position": { "line": 1, "character": 28 } }),
    );
    assert_eq!(param_def["result"]["uri"], uri);
    assert_eq!(param_def["result"]["range"]["start"]["line"], 1);
    assert_eq!(param_def["result"]["range"]["start"]["character"], 8);
    assert_eq!(param_def["result"]["range"]["end"]["character"], 14);

    // Top-level reference resolves to `let radius`.
    let top_def = request(
        &mut s,
        31,
        "textDocument/definition",
        json!({ "textDocument": { "uri": uri }, "position": { "line": 2, "character": 13 } }),
    );
    assert_eq!(top_def["result"]["range"]["start"]["line"], 0);
    assert_eq!(top_def["result"]["range"]["start"]["character"], 4);
    assert_eq!(top_def["result"]["range"]["end"]["character"], 10);

    // Function call resolves to `fn post`.
    let fn_def = request(
        &mut s,
        32,
        "textDocument/definition",
        json!({ "textDocument": { "uri": uri }, "position": { "line": 2, "character": 27 } }),
    );
    assert_eq!(fn_def["result"]["range"]["start"]["line"], 1);
    assert_eq!(fn_def["result"]["range"]["start"]["character"], 3);

    // Undefined symbol returns null.
    let undef = request(
        &mut s,
        33,
        "textDocument/definition",
        json!({ "textDocument": { "uri": uri }, "position": { "line": 3, "character": 7 } }),
    );
    assert!(undef["result"].is_null(), "expected null for undefined symbol");

    // Built-in returns null.
    let builtin = request(
        &mut s,
        34,
        "textDocument/definition",
        json!({ "textDocument": { "uri": uri }, "position": { "line": 2, "character": 7 } }),
    );
    assert!(builtin["result"].is_null(), "expected null for builtin");
}

#[test]
fn utf16_positions_handle_multibyte_unicode_and_crlf() {
    let text = "# 🚀 café\r\nlet ancho = 1m\r\nshow box(ancho, 1m, 1m)\r\n";
    // Line 0: `# ` (2) + 🚀 (2 UTF-16) + ` café` (5) = 9 UTF-16 units
    let end_l0 = utf16_to_byte(text, 0, 9);
    assert_eq!(&text[..end_l0], "# 🚀 café");
    let pos_after_rocket = byte_to_utf16(text, 2 + "🚀".len());
    assert_eq!((pos_after_rocket.line, pos_after_rocket.character), (0, 4));

    // Out-of-bounds clamps safely without panicking.
    assert_eq!(utf16_to_byte(text, 99, 99), text.len());
    assert_eq!(utf16_to_byte(text, 0, 999), "# 🚀 café".len());
    assert_eq!(byte_to_utf16(text, 4).character, 2); // mid-surrogate clamps down

    // Verify LSP definition works with CRLF + emoji comment above declaration.
    let mut s = init_server();
    let uri = "untitled:unicode.rz";
    did_open(&mut s, uri, 1, text);
    let def = request(
        &mut s,
        40,
        "textDocument/definition",
        json!({ "textDocument": { "uri": uri }, "position": { "line": 2, "character": 10 } }),
    );
    assert_eq!(def["result"]["range"]["start"]["line"], 1);
    assert_eq!(def["result"]["range"]["start"]["character"], 4);
    assert_eq!(def["result"]["range"]["end"]["character"], 9);

    let hover = request(
        &mut s,
        41,
        "textDocument/hover",
        json!({ "textDocument": { "uri": uri }, "position": { "line": 2, "character": 10 } }),
    );
    assert!(hover["result"]["contents"]["value"].as_str().unwrap().contains("🚀 café"));
}

#[test]
fn transport_accepts_case_insensitive_headers_and_extra_content_type() {
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let raw = format!(
        "content-type: application/vscode-jsonrpc; charset=utf-8\ncontent-length: {}\n\n{}",
        body.len(),
        body
    );
    let mut reader = BufReader::new(Cursor::new(raw.into_bytes()));
    let msg = read_frame(&mut reader).expect("frame should parse");
    assert_eq!(msg["method"], "ping");

    // Duplicate identical Content-Length is tolerated.
    let dup_ok = format!(
        "Content-Length: {}\r\nCONTENT-LENGTH: {}\r\n\r\n{}",
        body.len(),
        body.len(),
        body
    );
    let mut reader2 = BufReader::new(Cursor::new(dup_ok.into_bytes()));
    assert_eq!(read_frame(&mut reader2).unwrap()["id"], 1);
}

#[test]
fn transport_rejects_malformed_and_oversized_frames() {
    // Missing Content-Length.
    let mut r = BufReader::new(Cursor::new(b"Content-Type: text/plain\r\n\r\n{}".to_vec()));
    let e = read_frame(&mut r).unwrap_err();
    assert!(matches!(e, ReadFrameError::MissingContentLength));
    assert_eq!(e.jsonrpc_code(), Some(-32600));

    // Negative / invalid Content-Length.
    let mut r = BufReader::new(Cursor::new(b"Content-Length: -5\r\n\r\n".to_vec()));
    let e = read_frame(&mut r).unwrap_err();
    assert!(matches!(e, ReadFrameError::InvalidContentLength(_)));
    assert_eq!(e.jsonrpc_code(), Some(-32600));

    // Conflicting duplicate Content-Length.
    let mut r = BufReader::new(Cursor::new(b"Content-Length: 2\r\nContent-Length: 4\r\n\r\n{}".to_vec()));
    let e = read_frame(&mut r).unwrap_err();
    assert!(matches!(e, ReadFrameError::DuplicateContentLength));
    assert_eq!(e.jsonrpc_code(), Some(-32600));

    // Oversized frame refused before allocation.
    let huge = format!("Content-Length: {}\r\n\r\n", MAX_FRAME_BYTES + 1);
    let mut r = BufReader::new(Cursor::new(huge.into_bytes()));
    let e = read_frame(&mut r).unwrap_err();
    assert!(matches!(e, ReadFrameError::OversizedFrame(_)));
    assert_eq!(e.jsonrpc_code(), Some(-32600));
    assert!(e.is_fatal());

    // Truncated body.
    let mut r = BufReader::new(Cursor::new(b"Content-Length: 20\r\n\r\n{\"a\":1}".to_vec()));
    let e = read_frame(&mut r).unwrap_err();
    assert!(matches!(e, ReadFrameError::TruncatedBody));
    assert_eq!(e.jsonrpc_code(), Some(-32700));

    // Invalid UTF-8.
    let mut bad_utf8 = b"Content-Length: 2\r\n\r\n".to_vec();
    bad_utf8.extend_from_slice(&[0xff, 0xfe]);
    let mut r = BufReader::new(Cursor::new(bad_utf8));
    let e = read_frame(&mut r).unwrap_err();
    assert!(matches!(e, ReadFrameError::InvalidUtf8));
    assert_eq!(e.jsonrpc_code(), Some(-32700));
    assert!(!e.is_fatal());

    // Malformed JSON.
    let mut r = BufReader::new(Cursor::new(frame_bytes("{not json")));
    let e = read_frame(&mut r).unwrap_err();
    assert!(matches!(e, ReadFrameError::InvalidJson(_)));
    assert_eq!(e.jsonrpc_code(), Some(-32700));
    assert!(!e.is_fatal());
}

#[test]
fn server_enforces_lifecycle_and_unknown_methods() {
    let mut s = Server::new();
    // Pre-init request returns -32002.
    let pre = request(&mut s, 1, "textDocument/hover", json!({}));
    assert_eq!(pre["error"]["code"], -32002);

    // Pre-init notification ignored silently.
    let (n, exit) = s.handle_message(json!({ "jsonrpc": "2.0", "method": "initialized" }));
    assert!(n.is_empty() && exit.is_none());

    // Initialize succeeds.
    let init = request(&mut s, 2, "initialize", json!({}));
    assert!(init["result"]["capabilities"]["hoverProvider"].as_bool().unwrap());

    // Double initialize returns -32600.
    let dup = request(&mut s, 3, "initialize", json!({}));
    assert_eq!(dup["error"]["code"], -32600);

    // Unknown request returns -32601; unknown notification ignored.
    let unk = request(&mut s, 4, "workspace/nonExistent", json!({}));
    assert_eq!(unk["error"]["code"], -32601);
    let (n2, _) = s.handle_message(json!({ "jsonrpc": "2.0", "method": "$/unknownNotice" }));
    assert!(n2.is_empty());

    // Shutdown returns null; later requests return -32600.
    let shut = request(&mut s, 5, "shutdown", Value::Null);
    assert!(shut["result"].is_null());
    let post = request(&mut s, 6, "textDocument/hover", json!({}));
    assert_eq!(post["error"]["code"], -32600);

    let (out, exit) = s.handle_message(json!({ "jsonrpc": "2.0", "method": "exit" }));
    assert!(out.is_empty());
    assert_eq!(exit, Some(0));

    // Exit without shutdown returns 1.
    let mut s2 = Server::new();
    let (_, exit2) = s2.handle_message(json!({ "jsonrpc": "2.0", "method": "exit" }));
    assert_eq!(exit2, Some(1));
}

#[test]
fn stdio_loop_recovers_after_invalid_json_frame() {
    let mut input = Vec::new();
    input.extend_from_slice(&frame_bytes("{bad"));
    input.extend_from_slice(&frame_bytes(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#));
    input.extend_from_slice(&frame_bytes(r#"{"jsonrpc":"2.0","id":2,"method":"shutdown"}"#));
    input.extend_from_slice(&frame_bytes(r#"{"jsonrpc":"2.0","method":"exit"}"#));

    let mut reader = BufReader::new(Cursor::new(input));
    let mut output = Vec::new();
    let code = reze_lsp::run_stdio(&mut reader, &mut output);
    assert_eq!(code, 0);

    let mut out_reader = BufReader::new(Cursor::new(output));
    let m1 = read_frame(&mut out_reader).unwrap();
    assert_eq!(m1["error"]["code"], -32700);
    let m2 = read_frame(&mut out_reader).unwrap();
    assert_eq!(m2["id"], 1);
    let m3 = read_frame(&mut out_reader).unwrap();
    assert_eq!(m3["id"], 2);
}

#[test]
fn spawned_binary_full_lsp_session_exits_zero() {
    let bin = env!("CARGO_BIN_EXE_reze-lsp");
    let mut child = Command::new(bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn reze-lsp");

    let mut stdin = child.stdin.take().unwrap();
    let uri = "untitled:e2e.rz";
    let src = "let beam_w = 12cm\nshow box(beam_w, 20cm, 1m) |> paint(\"#884422\", 0.5)\n";

    write_message(&mut stdin, &json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "capabilities": {} }
    })).unwrap();
    write_message(&mut stdin, &json!({
        "jsonrpc": "2.0", "method": "initialized", "params": {}
    })).unwrap();
    write_message(&mut stdin, &json!({
        "jsonrpc": "2.0", "method": "textDocument/didOpen",
        "params": { "textDocument": { "uri": uri, "languageId": "reze", "version": 1, "text": src } }
    })).unwrap();
    write_message(&mut stdin, &json!({
        "jsonrpc": "2.0", "id": 2, "method": "textDocument/completion",
        "params": { "textDocument": { "uri": uri }, "position": { "line": 1, "character": 9 } }
    })).unwrap();
    write_message(&mut stdin, &json!({
        "jsonrpc": "2.0", "id": 3, "method": "textDocument/hover",
        "params": { "textDocument": { "uri": uri }, "position": { "line": 1, "character": 10 } }
    })).unwrap();
    write_message(&mut stdin, &json!({
        "jsonrpc": "2.0", "id": 4, "method": "textDocument/definition",
        "params": { "textDocument": { "uri": uri }, "position": { "line": 1, "character": 10 } }
    })).unwrap();
    write_message(&mut stdin, &json!({
        "jsonrpc": "2.0", "method": "textDocument/didChange",
        "params": { "textDocument": { "uri": uri, "version": 2 }, "contentChanges": [{ "text": "show bxo(1m,1m,1m)\n" }] }
    })).unwrap();
    write_message(&mut stdin, &json!({
        "jsonrpc": "2.0", "method": "textDocument/didClose",
        "params": { "textDocument": { "uri": uri } }
    })).unwrap();
    write_message(&mut stdin, &json!({
        "jsonrpc": "2.0", "id": 5, "method": "shutdown", "params": null
    })).unwrap();
    write_message(&mut stdin, &json!({
        "jsonrpc": "2.0", "method": "exit"
    })).unwrap();
    drop(stdin);

    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut frames = Vec::new();
    while let Ok(frame) = read_frame(&mut stdout) {
        frames.push(frame);
    }
    let mut stderr = String::new();
    child.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(0), "stderr: {stderr}");

    assert!(frames.iter().any(|f| f["id"] == 1 && f["result"]["serverInfo"]["name"] == "reze-lsp"));
    assert!(frames.iter().any(|f| f["method"] == "textDocument/publishDiagnostics" && f["params"]["version"] == 1 && f["params"]["diagnostics"].as_array().unwrap().is_empty()));
    assert!(frames.iter().any(|f| f["id"] == 2 && f["result"]["items"].as_array().unwrap().iter().any(|i| i["label"] == "beam_w")));
    assert!(frames.iter().any(|f| f["id"] == 3 && f["result"]["contents"]["value"].as_str().unwrap().contains("beam_w")));
    assert!(frames.iter().any(|f| f["id"] == 4 && f["result"]["range"]["start"]["line"] == 0 && f["result"]["range"]["start"]["character"] == 4));
    assert!(frames.iter().any(|f| f["method"] == "textDocument/publishDiagnostics" && f["params"]["version"] == 2 && !f["params"]["diagnostics"].as_array().unwrap().is_empty()));
    assert!(frames.iter().any(|f| f["method"] == "textDocument/publishDiagnostics" && f["params"]["version"].is_null() && f["params"]["diagnostics"].as_array().unwrap().is_empty()));
    assert!(frames.iter().any(|f| f["id"] == 5 && f["result"].is_null()));
}

#[test]
fn spawned_binary_exit_without_shutdown_exits_one() {
    let bin = env!("CARGO_BIN_EXE_reze-lsp");
    let mut child = Command::new(bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn reze-lsp");
    let mut stdin = child.stdin.take().unwrap();
    stdin
        .write_all(&frame_bytes(r#"{"jsonrpc":"2.0","method":"exit"}"#))
        .unwrap();
    drop(stdin);
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(1));
}

#[test]
fn diagnostic_latency_100_line_script() {
    let mut lines = Vec::new();
    lines.push("let bay_w = 1.2m".to_string());
    lines.push("let bay_h = 2.1m".to_string());
    lines.push("let bay_d = 0.45m".to_string());
    lines.push("let plank_t = 2.5cm".to_string());
    lines.push("fn upright(x) = box(plank_t, bay_h, bay_d) |> move(x, bay_h/2, 0m)".to_string());
    lines.push("fn shelf(y) = box(bay_w - 2*plank_t, plank_t, bay_d - 1cm) |> move(0m, y, 0m)".to_string());
    lines.push("fn brace(y, z) = box(bay_w, 4cm, 2cm) |> move(0m, y, z)".to_string());
    lines.push("fn knob(x, y) = cylinder(1.2cm, 2cm, 16) |> rotate_x(90deg) |> move(x, y, bay_d/2 + 1cm)".to_string());
    for i in 0..88 {
        let y = 12 + i * 2;
        lines.push(format!("let rib_{i} = box(8cm, 1.4cm, 3cm) |> move({}cm, {y}cm, 0m) |> paint(\"#6d4c3d\", 0.7)", (i % 5) * 18 - 36));
    }
    lines.push("let frame = upright(-bay_w/2 + plank_t/2) + upright(bay_w/2 - plank_t/2)".to_string());
    lines.push("let shelves = shelf(20cm) + shelf(70cm) + shelf(120cm) + shelf(170cm)".to_string());
    lines.push("let trim = brace(bay_h - 2cm, bay_d/2 - 1cm) + knob(-20cm, 95cm) + knob(20cm, 95cm)".to_string());
    lines.push("let ribs = rib_0 + rib_1 + rib_2 + rib_3 + rib_4 + rib_5 + rib_6 + rib_7".to_string());
    lines.push("show (frame + shelves + trim + ribs) |> texture(\"wood\", 60cm, \"#a67c52\", \"#7b5532\")".to_string());
    assert!(lines.len() >= 100, "lines={}", lines.len());
    let src = lines.join("\n");

    // Warm-up run.
    let warmup = reze_lsp::analysis::check_document("untitled:bench.rz", &src);
    assert!(warmup.is_empty(), "expected valid 100-line script, got {warmup:?}");

    let mut samples_ms = Vec::new();
    for _ in 0..15 {
        let t0 = Instant::now();
        let diags = reze_lsp::analysis::check_document("untitled:bench.rz", &src);
        let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
        assert!(diags.is_empty());
        samples_ms.push(elapsed);
    }
    samples_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let median = samples_ms[samples_ms.len() / 2];
    let max = *samples_ms.last().unwrap();
    eprintln!(
        "DIAG_LATENCY lines={} runs={} median_ms={:.3} max_ms={:.3}",
        lines.len(),
        samples_ms.len(),
        median,
        max
    );
    assert!(median < 50.0, "diagnostic check surprisingly slow: median={median:.3}ms max={max:.3}ms");
}
