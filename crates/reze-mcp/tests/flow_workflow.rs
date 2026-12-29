//! Manual end-to-end timing for loading, editing, and checking real `.rz` models.
//!
//! Run with `cargo test --locked --offline -p reze-mcp --test flow_workflow -- --ignored --nocapture`.
//! Each trial gets a copied input, a fresh process and a private disk cache under Cargo's test directory.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reze_mcp::Server;
use serde_json::{json, Value};

const MEASURED_RUNS: usize = 5;

struct Fixture {
    name: &'static str,
    file: &'static str,
    edit_name: &'static str,
    edit_code: &'static str,
}

const FIXTURES: [Fixture; 2] = [
    Fixture {
        name: "chair",
        file: "chair.rz",
        edit_name: "seat_h",
        edit_code: "48cm",
    },
    Fixture {
        name: "bottle",
        file: "bottle.rz",
        edit_name: "cork",
        edit_code: "cylinder(1.2cm, 2.5cm, 24) |> move(0m, 29.2cm, 0m)",
    },
];

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "reze-mcp-flow-workflow-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&path).expect("create owned benchmark scratch directory");
        Self(path)
    }

    fn run_dir(&self, label: &str) -> PathBuf {
        let path = self.0.join(label);
        fs::create_dir(&path).expect("create isolated benchmark run directory");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Copy)]
struct PhaseTimes {
    load: Duration,
    edit: Duration,
    check: Duration,
}

fn request(server: &mut Server, id: u64, method: &str, params: Value) -> (String, Value) {
    let line = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    })
    .to_string();
    let wire = server.handle_line(&line).expect("request has a response");
    assert!(!wire.contains('\n'), "one JSON-RPC response per line");
    let response: Value = serde_json::from_str(&wire).expect("response is valid JSON");
    assert!(response.get("error").is_none(), "request failed: {response}");
    (wire, response)
}

fn tool_call(server: &mut Server, id: u64, name: &str, arguments: Value) -> String {
    let (_, response) = request(
        server,
        id,
        "tools/call",
        json!({ "name": name, "arguments": arguments }),
    );
    let result = &response["result"];
    assert_eq!(result["resultType"], "complete", "{response}");
    assert_eq!(result["isError"], false, "{response}");
    result["content"][0]["text"]
        .as_str()
        .expect("tool returns text content")
        .to_owned()
}

fn run_fixture(scratch: &Scratch, fixture: &Fixture, label: &str) -> PhaseTimes {
    let run_dir = scratch.run_dir(label);
    // Packs can borrow geometry even from other scripts. Set the cache before
    // process startup, outside the timed phases, without mutating shared env.
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "real_models_load_edit_and_check_with_scoped_response_sizes",
               "--ignored", "--nocapture", "--test-threads=1"])
        .current_dir(&run_dir)
        .env("REZE_CACHE_DIR", run_dir.join("cache"))
        .env("REZE_FLOW_SAMPLE", fixture.name)
        .output().expect("start isolated sample");
    let stdout = String::from_utf8(result.stdout).unwrap();
    assert!(result.status.success(), "{label}: {stdout} {}", String::from_utf8_lossy(&result.stderr));
    let line = stdout.split_once("phase_ns=").expect("sample completed").1;
    let mut ns = line.split_whitespace().take(3).map(|s| Duration::from_nanos(s.parse().unwrap()));
    PhaseTimes { load: ns.next().unwrap(), edit: ns.next().unwrap(), check: ns.next().unwrap() }
}

fn measure(fixture: &Fixture, run_dir: &Path) -> PhaseTimes {
    let example = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("reze-script")
        .join("examples")
        .join(fixture.file);
    let input = run_dir.join(fixture.file);
    fs::copy(&example, &input).expect("copy existing model into isolated run directory");
    let original = fs::read(&input).expect("read copied input for write-safety assertion");
    let output = run_dir.join(format!("{}.glb", fixture.name));
    let mut server = Server::default();

    let started = Instant::now();
    let loaded = tool_call(
        &mut server,
        1,
        "make",
        json!({
            "file": input.to_string_lossy(),
            "out": output.to_string_lossy(),
            "picture": false,
        }),
    );
    let load = started.elapsed();
    assert!(loaded.contains("built in"), "load did not build the fixture: {loaded}");
    let before_edit = fs::read(&output).expect("load writes a GLB");

    let started = Instant::now();
    let edited = tool_call(
        &mut server,
        2,
        "edit",
        json!({
            "name": fixture.edit_name,
            "code": fixture.edit_code,
            "picture": false,
        }),
    );
    let edit = started.elapsed();
    assert!(edited.contains("changed ("), "edit did not report a geometry change: {edited}");
    let after_edit = fs::read(&output).expect("edit writes the changed GLB");
    assert!(
        before_edit != after_edit,
        "{} edit reported success but left the exported GLB unchanged",
        fixture.name
    );
    assert_eq!(
        fs::read(&input).expect("read copied input after edit"),
        original,
        "the server changed its input file instead of the in-memory session"
    );

    let started = Instant::now();
    let checked = tool_call(&mut server, 3, "check", json!({}));
    let check = started.elapsed();
    assert!(checked.contains("warnings") && checked.contains("problems"), "{checked}");

    PhaseTimes { load, edit, check }
}

fn median(mut values: Vec<Duration>) -> Duration {
    values.sort_unstable();
    values[values.len() / 2]
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.0
}

fn samples_ms(samples: &[PhaseTimes], phase: impl Fn(&PhaseTimes) -> Duration) -> String {
    samples
        .iter()
        .map(|sample| format!("{:.2}", ms(phase(sample))))
        .collect::<Vec<_>>()
        .join(",")
}

#[test]
#[ignore = "manual real-model MCP workflow benchmark; run with --ignored --nocapture"]
fn real_models_load_edit_and_check_with_scoped_response_sizes() {
    if let Ok(name) = std::env::var("REZE_FLOW_SAMPLE") {
        let fixture = FIXTURES.iter().find(|f| f.name == name).unwrap();
        let dir = std::env::current_dir().unwrap();
        assert!(dir.canonicalize().unwrap().starts_with(fs::canonicalize(env!("CARGO_TARGET_TMPDIR")).unwrap()));
        assert_eq!(PathBuf::from(std::env::var_os("REZE_CACHE_DIR").unwrap()), dir.join("cache"));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let t = measure(fixture, &dir);
        println!("phase_ns={} {} {}", t.load.as_nanos(), t.edit.as_nanos(), t.check.as_nanos());
        return;
    }
    let mut server = Server::default();
    let (full_wire, full) = request(&mut server, 10, "tools/list", json!({}));
    let (normal_wire, normal) = request(
        &mut server,
        11,
        "tools/list",
        json!({
            "_meta": {
                "reze.dev/tools": ["make", "edit", "check"],
            },
        }),
    );
    let (compact_wire, compact) = request(
        &mut server,
        12,
        "tools/list",
        json!({
            "_meta": {
                "reze.dev/compact": true,
                "reze.dev/tools": ["make", "edit", "check"],
            },
        }),
    );
    let full_tools = full["result"]["tools"].as_array().expect("full tool list");
    let normal_tools = normal["result"]["tools"].as_array().expect("scoped tool list");
    let compact_tools = compact["result"]["tools"].as_array().expect("compact tool list");
    assert!(full_tools.len() > normal_tools.len());
    assert_eq!(normal_tools.len(), 3);
    assert_eq!(compact_tools.len(), 3);
    assert!(normal_tools[0].get("description").is_some());
    assert!(compact_tools.iter().all(|tool| tool.get("description").is_none()));
    assert!(full_wire.len() > normal_wire.len());
    assert!(normal_wire.len() > compact_wire.len());

    let scratch = Scratch::new();
    println!(
        "tools/list response bytes: full={} scoped_normal={} scoped_compact={}",
        full_wire.len(),
        normal_wire.len(),
        compact_wire.len()
    );
    println!("workflow warmups=1 measured_runs={MEASURED_RUNS} (per fixture)");

    for fixture in &FIXTURES {
        let _warmup = run_fixture(&scratch, fixture, &format!("{}-warmup", fixture.name));
        let mut samples = Vec::with_capacity(MEASURED_RUNS);
        for run in 1..=MEASURED_RUNS {
            samples.push(run_fixture(
                &scratch,
                fixture,
                &format!("{}-sample-{run}", fixture.name),
            ));
        }

        let load = median(samples.iter().map(|sample| sample.load).collect());
        let edit = median(samples.iter().map(|sample| sample.edit).collect());
        let check = median(samples.iter().map(|sample| sample.check).collect());
        println!(
            "{} median_ms load={:.2} edit={:.2} check={:.2}",
            fixture.name,
            ms(load),
            ms(edit),
            ms(check)
        );
        println!(
            "{} samples_ms load=[{}] edit=[{}] check=[{}]",
            fixture.name,
            samples_ms(&samples, |sample| sample.load),
            samples_ms(&samples, |sample| sample.edit),
            samples_ms(&samples, |sample| sample.check)
        );
    }
}
