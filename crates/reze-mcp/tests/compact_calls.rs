//! A client can request short text on one call without changing other calls.
use reze_mcp::Server;
use serde_json::{json, Value};
use std::path::PathBuf;

struct Output(PathBuf);

impl Output {
    fn new(label: &str) -> Self {
        Self(std::env::temp_dir().join(format!("reze-compact-{label}-{}.glb", std::process::id())))
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn request(server: &mut Server, method: &str, params: Value) -> Value {
    let input = json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params});
    serde_json::from_str(&server.handle_line(&input.to_string()).unwrap()).unwrap()
}

fn call(server: &mut Server, name: &str, arguments: Value, compact: bool) -> String {
    let mut params = json!({"name":name, "arguments":arguments});
    if compact {
        params["_meta"] = json!({"reze.dev/compact":true});
    }
    let answer = request(server, "tools/call", params);
    let result = &answer["result"];
    assert_eq!(result["isError"], false, "{answer}");
    assert_eq!(result["content"].as_array().unwrap().len(), 1);
    result["content"][0]["text"].as_str().unwrap().into()
}

#[test]
fn compact_is_per_request_and_bad_metadata_cannot_start_a_build() {
    let mut server = Server::default();
    let out = Output::new("metadata");
    let bad = json!({"name":"make","_meta":{"reze.dev/compact":"yes"},
        "arguments":{"script":"show box(1m,1m,1m)", "out":out.0,"picture":false}});
    let response = request(&mut server, "tools/call", bad);
    assert_eq!(response["error"]["code"], -32602, "{response}");
    assert!(!out.0.exists());
    for method in ["initialize", "server/discover"] {
        let first = request(&mut server, method, json!({}));
        let short = request(&mut server, method, json!({"_meta":{"reze.dev/compact":true}}));
        let compact = short["result"]["instructions"].as_str().unwrap();
        assert!(compact.contains("meters") && compact.len() < first["result"]["instructions"].as_str().unwrap().len()/2);
        assert!(short["result"].get("cacheScope").is_none());
        assert_eq!(request(&mut server, method, json!({})), first);
    }
}

#[test]
fn compact_builds_keep_the_same_export_history_and_bounds() {
    let mut server = Server::default();
    let out = Output::new("history");
    let script = "let depth = 24mm\npart panel = box(30cm,20cm,depth)\n";
    let made = call(&mut server, "make", json!({"script":script,"out":out.0,"picture":false}), true);
    assert_eq!(made.trim(), format!("wrote {}", out.0.display()));
    let original = std::fs::read(&out.0).unwrap();
    assert_eq!(&original[..4], b"glTF");
    let unchanged = call(&mut server, "make", json!({}), true);
    assert_eq!(unchanged.trim(), format!("unchanged {}", out.0.display()));
    let long = call(&mut server, "make", json!({"picture":false}), false);
    assert!(long.contains("triangles: 12; parts: panel") && long.contains("problems: none"), "{long}");
    let part = json!({"part":"panel"});
    assert_eq!(call(&mut server, "measure", part.clone(), true), "panel: 0.3 0.2 0.024 m");
    let normal = call(&mut server, "measure", part.clone(), false);
    assert!(normal.contains("pivot") && normal.contains("12 triangles"), "{normal}");
    let txt = call(&mut server, "edit", json!({"name":"depth","code":"32mm"}), true);
    assert_eq!(txt.trim(), format!("wrote {}", out.0.display()));
    assert_ne!(std::fs::read(&out.0).unwrap(), original);
    assert_eq!(call(&mut server, "measure", json!({}), true), "whole: 0.3 0.2 0.032 m");
    let undo = call(&mut server, "edit", json!({"undo":1}), true);
    assert!(undo.starts_with("went back 1\n"), "{undo}");
    assert_eq!(std::fs::read(&out.0).unwrap(), original);
    assert_eq!(call(&mut server, "measure", part, false), normal);
}

#[test]
fn compact_reports_keep_validation_counts_and_exact_diagnostics_are_available() {
    let mut server = Server::default();
    let out = Output::new("checks");
    let script = "# expect panel_0: size x 1m\nfor i in 0..64 {\n part \"panel_$(i)\" = box(30cm,20cm,24mm) |> move(i*36cm,0m,0m)\n}\n";
    let made = call(&mut server, "make", json!({"script":script,"out":out.0,"picture":false}), true);
    assert!(made.len() < out.0.as_os_str().len()+120 && made.contains("crossing or loose 63"), "{made}");
    assert!(made.contains("1/1 expectations failed") && made.contains("call check"), "{made}");
    let full = call(&mut server, "check", json!({}), false);
    assert!(full.contains("panel_0") && full.contains("warning loose"), "{full}");
    for query in [json!({"gap":["panel_0","panel_1"]}), json!({"at":[0,0,0]})] {
        let long = call(&mut server, "measure", query.clone(), false);
        assert_eq!(call(&mut server, "measure", query, true), long);
    }
    let failed = request(&mut server, "tools/call", json!({"name":"edit","_meta":{"reze.dev/compact":true},
        "arguments":{"name":"not_a_part","code":"bad()"}}));
    assert_eq!(failed["result"]["isError"], true);
    assert!(failed["result"]["content"][0]["text"].as_str().unwrap().contains("not_a_part"));
}

#[test]
fn compact_counts_every_near_gap_and_fixed_cluster_in_aggregate_rows() {
    for (label, total, script) in [
        ("near", 15, "show for i in 0..16: box(30cm,20cm,24mm) |> move(i*301mm,0m,0m)"),
        ("fixed", 16, "show box(30cm,20cm,24mm)\nfor i in 1..17 {\n part \"panel_$(i)\" on body = box(30cm,20cm,24mm) |> move(i*36cm,0m,0m)\n}"),
    ] {
        let mut server = Server::default();
        let out = Output::new(label);
        let made = call(&mut server, "make", json!({"script":script,"out":out.0}), true);
        let same = call(&mut server, "make", json!({}), true);
        let bytes = std::fs::read(&out.0).unwrap();
        let (report, count) = reze_check::check_counted(&bytes, &Default::default()).unwrap();
        assert_eq!(count, total);
        assert!(report.findings.len() < total);
        for text in [made, same] {
            assert!(text.contains(&format!("crossing or loose {total}")), "{text}");
        }
    }
}

fn author(server: &mut Server, arguments: Value) -> Value {
    request(server, "tools/call", json!({
        "_meta":{"reze.dev/author":true}, "name":"model", "arguments":arguments,
    }))
}

fn author_ok(server: &mut Server, arguments: Value) -> String {
    let answer = author(server, arguments);
    assert_eq!(answer["result"]["isError"], false, "{answer}");
    let parts = answer["result"]["content"].as_array().unwrap();
    assert_eq!(parts.len(), 1);
    parts[0]["text"].as_str().unwrap().to_owned()
}

#[test]
fn author_has_one_private_schema_and_never_changes_another_request() {
    let mut server = Server::default();
    let first = request(&mut server, "tools/list", json!({}));
    let params = json!({"_meta":{"reze.dev/author":true}});
    let answer = request(&mut server, "tools/list", params.clone());
    let tools = answer["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], "model");
    let args = &tools[0]["inputSchema"]["properties"];
    assert_eq!(args["set"]["type"], "object");
    assert_eq!(args["check"]["type"], "boolean");
    for key in ["script", "out", "size"] {
        assert_eq!(args[key]["type"], "string");
    }
    assert!(answer["result"].get("cacheScope").is_none());
    for method in ["initialize", "server/discover"] {
        let short = request(&mut server, method, params.clone());
        assert!(short["result"].get("cacheScope").is_none());
        assert!(short["result"]["instructions"].as_str().unwrap().contains("XYZ meters"));
    }
    assert_eq!(request(&mut server, "tools/list", json!({})), first);
    let ordinary = request(&mut server, "tools/call", json!({"name":"model","arguments":{}}));
    assert_eq!(ordinary["error"]["code"], -32602);
}

#[test]
fn author_rejects_ambiguous_requests_before_a_write() {
    let mut server = Server::default();
    let output = Output::new("ambiguous");
    let build = json!({"script":"show box(1m,1m,1m)", "out":output.0});
    for invalid in [
        json!({"reze.dev/author":"yes"}),
        json!({"reze.dev/author":true,"reze.dev/tools":["make"]}),
        json!({"reze.dev/author":true,"reze.dev/compact":true}),
    ] {
        let args = json!({"_meta":invalid, "name":"make", "arguments":build});
        let answer = request(&mut server, "tools/call", args);
        assert_eq!(answer["error"]["code"], -32602, "{answer}");
        assert!(!output.0.exists());
    }
    for (name, value) in [
        ("size", json!("body")), ("size", Value::Null), ("check", json!(false)),
        ("check", json!(true)), ("sze", json!("body")), ("picture", json!(false)),
    ] {
        let mut args = build.clone();
        args[name] = value;
        let answer = author(&mut server, args);
        assert_eq!(answer["result"]["isError"], true, "{answer}");
        assert!(!output.0.exists());
    }
}

#[test]
fn author_retains_exact_bounds_edits_validation_and_undo() {
    let mut server = Server::default();
    let out = Output::new("author");
    let script = "let d=2mm\npart pin=box(1mm,1cm,d)";
    assert_eq!(author_ok(&mut server, json!({"script":script,"out":out.0})), "ok");
    let original = std::fs::read(&out.0).unwrap();
    assert_eq!(author_ok(&mut server, json!({"size":"pin"})), "0.001 0.01 0.002");
    assert_eq!(author_ok(&mut server, json!({"set":{"d":"5mm"}})), "ok");
    assert_ne!(std::fs::read(&out.0).unwrap(), original);
    assert_eq!(author_ok(&mut server, json!({"size":"pin"})), "0.001 0.01 0.005");
    assert!(author(&mut server, json!({"size":"missing"}))["result"]["isError"].as_bool().unwrap());
    call(&mut server, "edit", json!({"undo":1,"picture":false}), false);
    assert_eq!(std::fs::read(&out.0).unwrap(), original);

    let script = "# expect p_0: size x 3m\nfor i in 0..20 {\n part \"p_$(i)\"=box(1m,1m,1m)|>move(i*2m,0m,0m)\n}";
    let notes = author_ok(&mut server, json!({"script":script,"out":out.0}));
    assert!(notes.contains("19 findings") && notes.contains("1/1 expectations failed"), "{notes}");
    let details = author_ok(&mut server, json!({"check":true}));
    assert_eq!(details, call(&mut server, "check", json!({}), false));
    assert!(details.contains("warning loose") && details.contains("p_0"));
}

#[test]
fn author_accepts_six_hex_digits_without_an_extra_pair_of_quotes() {
    let mut server = Server::default();
    let out = Output::new("colors");
    let script = "let tint=\"#00ffff\"\npart panel=box(30cm,20cm,24mm)|>paint(tint)";
    author_ok(&mut server, json!({"script":script,"out":out.0}));
    let first = std::fs::read(&out.0).unwrap();
    assert_eq!(author_ok(&mut server, json!({"set":{"tint":"#Ff8800"}})), "ok");
    let other = std::fs::read(&out.0).unwrap();
    assert_ne!(first, other);
    for invalid in ["#fff", "#XYZ123", "#ff8800 extra"] {
        assert_eq!(author(&mut server, json!({"set":{"tint":invalid}}))["result"]["isError"], true);
        assert_eq!(std::fs::read(&out.0).unwrap(), other);
    }
    author_ok(&mut server, json!({"set":{"tint":"\"#00ffff\""}}));
    assert_eq!(std::fs::read(&out.0).unwrap(), first);
}
