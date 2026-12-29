//! Exercise the public check formats and the local MCP transport.
use serde_json::{json, Value};
use std::{fs, io::Write, path::PathBuf, process::{Command, Stdio}};

const DOOR: &str = "show box(10cm, 1m, 10cm) + (box(3m, 5cm, 3m) |> move(0m, -52cm, 0m)) + (box(10cm, 1m, 10cm) |> move(10cm, 0m, 60cm))
part door at (12cm, 0m, 0m) on body hinge y 0deg..80deg = box(1m, 90cm, 4cm) |> move(64cm, 0m, 0m)
clip open(1s) { door 0s: 0deg, 1s: -90deg }";
const ALLOWED: &str = "show box(20cm,20cm,20cm)
part arm at (0m, 0m, 0m) on body spin x within 4cm = cylinder(3cm, 1m) |> rotate_z(-90deg)";
const OVERLAP: &str = "let cube = box(1m,1m,1m)
part A at (0m,0m,0m) = cube
part B at (0m,0m,0m) = cube |> move(75cm,17cm,14cm)";
const EXPECTATION_MISMATCH: &str = "# expect seat: pieces 2
part seat = box(10cm, 10cm, 10cm)
show seat";

struct Trial(PathBuf);

impl Trial {
    fn new(name: &str) -> Self {
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("flow-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let t = Self(path);
        fs::write(t.0.join("door.rz"), DOOR).unwrap();
        fs::write(t.0.join("part.rz"), "let w = 1m\nshow box(w,1m,1m)\n").unwrap();
        fs::write(t.0.join("allowed.rz"), ALLOWED).unwrap();
        fs::write(t.0.join("overlap.rz"), OVERLAP).unwrap();
        fs::write(t.0.join("expectation.rz"), EXPECTATION_MISMATCH).unwrap();
        t
    }
    fn command(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_reze"));
        c.current_dir(&self.0).env("REZE_CACHE_DIR", self.0.join("cache"));
        c
    }
    fn json(&self, args: &[&str], code: i32) -> Value {
        let out = self.command().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        let text = String::from_utf8(out.stdout).unwrap();
        assert_eq!(text.lines().count(), 1, "{args:?} {text} {:?}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_str(&text).unwrap()
    }
}

impl Drop for Trial {
    fn drop(&mut self) { fs::remove_dir_all(&self.0).unwrap(); }
}

#[test]
fn flow_cli_full_and_paged_results_agree_and_html_contains_every_finding() {
    let t = Trial::new("formats");
    let full = t.json(&["check", "door.rz", "--json"], 1);
    let page = t.json(&["check", "door.rz", "--compact", "--limit", "1", "--html", "door.html"], 1);
    assert_eq!(page["errors"], full["errors"]);
    assert_eq!(page["warnings"], full["warnings"]);
    assert_eq!(page["next"], 1);
    assert_eq!(page["total"], full["findings"].as_array().unwrap().len());
    assert_eq!(page["findings"][0]["fix"], full["findings"][0]["fix"]);
    let rest = t.json(&["check", "door.rz", "--compact", "--offset", "1"], 1);
    assert_eq!(rest["findings"][0]["message"], full["findings"][1]["message"]);
    assert!(rest["next"].is_null());
    let html = fs::read_to_string(t.0.join("door.html")).unwrap();
    let data = html.split_once("id=\"data\">").unwrap().1.split_once("</script>").unwrap().0;
    let payload: Value = serde_json::from_str(data).unwrap();
    assert_eq!(payload["report"]["findings"], full["findings"]);
    let same = t.json(&["check", "door.rz", "--compact"], 1);
    let totals = t.json(&["check", "door.rz", "--totals-only", "--html", "totals.html"], 1);
    let sidecar = fs::read_to_string(t.0.join("totals.html")).unwrap();
    let report = sidecar.split_once("id=\"data\">").unwrap().1.split_once("</script>").unwrap().0;
    assert_eq!(serde_json::from_str::<Value>(report).unwrap()["report"]["findings"], full["findings"]);
    for field in ["errors", "warnings", "brief", "allowed_count", "allowed_overlap_count", "skipped_count", "total"] {
        assert_eq!(totals[field], same[field], "{field}");
    }
    assert_eq!(totals["geometry_status"], "error");
    assert_eq!(totals["ok"], false);
    assert!(totals.get("findings").is_none());
    assert!(totals.get("offset").is_none() && totals.get("next").is_none());
    eprintln!("door totals bytes={}", totals.to_string().len());
    assert!(totals.to_string().len() < page.to_string().len());
    eprintln!("door JSON bytes: full={} compact={} first={}", full.to_string().len(), same.to_string().len(), page.to_string().len());
    assert!(same.to_string().len() < full.to_string().len());
    assert_eq!(t.json(&["check", "part.rz", "--compact", "--html", "part.html"], 0)["total"], 0);
    assert_eq!(t.json(&["--json", "check", "part.rz"], 0)["result"]["triangles"], 12);
    let clean = t.json(&["check", "part.rz", "--totals-only"], 0);
    assert_eq!(clean["geometry_status"], "clean");
    assert_eq!(clean["total"], 0);
}

#[test]
fn flow_totals_only_preserves_allowances_status_and_failed_expect_brief() {
    let t = Trial::new("totals-details");
    let allowed = t.json(&["check", "allowed.rz", "--totals-only"], 0);
    let allowed_full = t.json(&["check", "allowed.rz", "--compact"], 0);
    assert_eq!(allowed["geometry_status"], "clean");
    assert_eq!(allowed["allowed_count"], allowed_full["allowed_count"]);
    assert_eq!(allowed["allowed_overlap_count"], allowed_full["allowed_overlap_count"]);
    assert_eq!(allowed["skipped_count"], allowed_full["skipped_count"]);
    assert!(allowed["allowed_count"].as_u64().unwrap() + allowed["allowed_overlap_count"].as_u64().unwrap() > 0);

    let warning = t.json(&["check", "overlap.rz", "--totals-only"], 0);
    assert_eq!(warning["geometry_status"], "warning");
    assert_eq!(warning["errors"], 0);
    assert!(warning["warnings"].as_u64().unwrap() > 0);

    let expected = t.json(&["check", "expectation.rz", "--totals-only"], 0);
    assert_eq!(expected["geometry_status"], "clean");
    assert_eq!(expected["errors"], 0);
    assert_eq!(expected["brief"], "0/1 expect pass");
}

#[test]
fn flow_cli_errors_and_input_protection() {
    let t = Trial::new("errors");
    for args in [
        &["check", "part.rz", "--compact", "--limit", "0"][..],
        &["--json", "check", "part.rz", "--compact"],
        &["check", "part.rz", "--compact", "--set", "broken"],
        &["check", "part.rz", "--compact", "--html", "part.rz"],
        &["check", "part.rz", "--totals-only", "--compact"],
        &["check", "part.rz", "--totals-only", "--json"],
        &["--json", "check", "part.rz", "--totals-only"],
        &["check", "part.rz", "--totals-only", "--totals-only"],
        &["check", "part.rz", "--totals-only", "--limit", "1"],
    ] {
        assert_eq!(t.json(args, 2)["ok"], false);
    }
    assert_eq!(t.json(&["check", "missing.rz", "--totals-only"], 2)["ok"], false);
    fs::hard_link(t.0.join("door.rz"), t.0.join("alias.html")).unwrap();
    assert_eq!(t.json(&["check", "door.rz", "--compact", "--html", "alias.html"], 2)["ok"], false);
    assert_eq!(fs::read_to_string(t.0.join("alias.html")).unwrap(), DOOR);
    let help = t.command().args(["check", "--help"]).output().unwrap();
    let text = String::from_utf8(help.stdout).unwrap();
    assert!(text.contains("--compact") && text.contains("--html") && text.contains("--totals-only"));
}

#[test]
fn flow_mcp_wire_discovery_named_excerpt_and_check() {
    let t = Trial::new("wire");
    let requests = [
        ("tools/list", json!({})),
        ("tools/list", json!({"_meta":{"reze.dev/tools":["check"]}})),
        ("tools/call", json!({"name":"make","arguments":{"model":"part","file":"part.rz","picture":false}})),
        ("tools/call", json!({"name":"excerpt","arguments":{"model":"part","start":2,"limit":1}})),
        ("tools/call", json!({"name":"check","arguments":{"model":"part","limit":1}})),
        ("tools/list", json!({"_meta":{"reze.dev/tools":["check"],"reze.dev/compact":true}})),
        ("tools/call", json!({"name":"excerpt","arguments":{"model":"part","start":2,"column":6,"limit":1}})),
    ];
    let mut child = t.command().arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    for (id, (method, params)) in requests.iter().enumerate() {
        writeln!(input, "{}", json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})).unwrap();
    }
    drop(input);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let lines = String::from_utf8(out.stdout).unwrap();
    let replies: Vec<Value> = lines.lines().map(|s| serde_json::from_str(s).unwrap()).collect();
    assert_eq!(replies.len(), requests.len(), "{lines}");
    let tools = &replies[1]["result"]["tools"];
    assert_eq!(tools.as_array().unwrap().len(), 1);
    assert_eq!(tools[0]["name"], "check");
    let bytes = |i: usize| lines.lines().nth(i).unwrap().len();
    eprintln!("MCP response bytes: tools/list={} check-only={}", bytes(0), bytes(1));
    assert!(bytes(1) < bytes(0));
    assert!(bytes(5) < bytes(1));
    assert_eq!(replies[5]["result"]["tools"][0]["name"], "check");
    for reply in replies[2..5].iter().chain(&replies[6..]) {
        assert_eq!(reply["result"]["isError"], false, "{reply}");
    }
    let text = |i: usize| replies[i]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text(3).contains("2 | show box") && !text(3).contains("let w"), "{}", text(3));
    assert!(text(4).contains("next="), "{}", text(4));
    assert!(text(6).contains("box(w,1m,1m)") && !text(6).contains("show box"), "{}", text(6));
}
