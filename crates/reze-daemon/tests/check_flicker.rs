//! Opt-in CLI visual warnings: same serious co-facing overlap as Eyes, with
//! no default output change and no physical findings/totals/exit changes.
use serde_json::{json, Value};
use std::{fs, path::PathBuf, process::{Command, Output}};

const COFACE: &str = "part wall = box(12cm, 12cm, 2cm) |> paint(\"#586b80\", 0.5, 0)\n\
    part inset at (0m, 0m, 0m) = box(4cm, 8.5cm, 1cm) |> move(0m, 0m, 5mm) |> paint(\"#d92628\", 0.5, 0)\n";
const MERGED: &str = "let plate = box(40cm, 20cm, 2cm)\n\
    let bosses = for x in [-1, 1]: cylinder(3cm, 2cm) |> rotate_x(90deg) |> move(x * 10cm, 5cm, -1cm) |> paint(\"#d8c020\")\n\
    let ribs = box(1cm, 15cm, 4cm)\n\
    part wing at (1m, 1m, 0m) = (plate + ribs |> paint(\"#606468\") |> wear(0.3)) + bosses |> rotate_y(30deg) |> move(1m, 1m, 0m)\n";

struct Trial(PathBuf);
impl Trial {
    fn new(name: &str) -> Self {
        let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("check-flicker-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn write(&self, name: &str, data: impl AsRef<[u8]>) {
        fs::write(self.0.join(name), data).unwrap();
    }
    fn call(&self, args: &[&str], code: i32) -> Output {
        let out = Command::new(env!("CARGO_BIN_EXE_reze"))
            .current_dir(&self.0).env("REZE_CACHE_DIR", self.0.join("cache"))
            .args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?} {out:?}");
        out
    }
    fn json(&self, args: &[&str], code: i32) -> Value {
        let out = self.call(args, code);
        let text = String::from_utf8(out.stdout).unwrap();
        assert_eq!(text.lines().count(), 1, "{args:?}: {text}");
        serde_json::from_str(&text).unwrap()
    }
    fn make(&self, source: &str, target: &str) {
        self.call(&["make", source, "-o", target, "--no-check", "--no-cache", "--share", "off"], 0);
    }
}
impl Drop for Trial {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

fn issue(report: &Value) -> &Value {
    let f = &report["flicker"];
    assert_eq!(f["status"], "warning", "{f}");
    assert_eq!(f["count"], 1, "{f}");
    assert_eq!(f["issues"][0]["kind"], "flicker");
    assert_eq!(f["issues"][0]["severity"], "warning");
    &f["issues"][0]
}

#[test]
fn thirty_four_square_cm_warning_names_both_lines_and_preserves_exit_and_formats() {
    let t = Trial::new("coface");
    t.write("coface.rz", COFACE);
    let r = t.json(&["check","coface.rz","--flicker", "--json"], 0);
    let i = issue(&r);
    assert!(i["message"].as_str().unwrap().contains("34 square cm"), "{i}");
    assert_eq!(i["source_status"], "traced", "{i}");
    let names = i["source_names"].as_array().unwrap();
    assert!(names.contains(&json!("wall (line 1)")) && names.contains(&json!("inset (line 2)")), "{i}");
    let parts = i["parts"].as_array().unwrap();
    assert_eq!(parts.len(),2);
    assert!(parts.contains(&json!("wall")) && parts.contains(&json!("inset")), "{i}");
    assert_eq!(r["errors"], 0);
    assert_eq!(r["triangles"], 24);
    assert!(r["findings"].as_array().unwrap().iter().all(|f| f["kind"] != "flicker"));

    // Both full JSON spellings expose the identical addition; bounded modes
    // keep their old counts and pagination, with only a short flicker summary.
    let brief = t.json(&["--json","check","coface.rz","--flicker"], 0);
    assert_eq!(brief["result"]["flicker"], r["flicker"]);
    let compact = t.json(&["check","coface.rz","--flicker","--compact","--limit","1"], 0);
    let totals = t.json(&["check","coface.rz","--flicker","--totals-only"], 0);
    let mut summary = r["flicker"].clone();
    summary.as_object_mut().unwrap().remove("issues");
    for value in [&compact,&totals] {
        assert_eq!(value["flicker"], summary);
        for field in ["errors", "warnings"] {
            assert_eq!(value[field], r[field]);
        }
        assert_eq!(value["total"], r["findings"].as_array().unwrap().len());
        assert!(value["flicker"].get("issues").is_none());
    }
    let text = String::from_utf8(t.call(&["check","coface.rz","--flicker"], 0).stdout).unwrap();
    assert!(text.contains("warning flicker:") && text.contains("34 square cm") && text.contains("wall (line 1)") && text.contains("inset (line 2)"), "{text}");

    let defaults = [
        t.json(&["check", "coface.rz", "--json"], 0),
        t.json(&["check", "coface.rz", "--compact", "--limit", "1"], 0),
        t.json(&["check", "coface.rz", "--totals-only"], 0),
        t.json(&["--json", "check", "coface.rz"], 0)["result"].clone(),
    ];
    for (mut legacy, with) in defaults.into_iter().zip([r, compact, totals, brief["result"].clone()]) {
        assert!(legacy.get("flicker").is_none(), "default must not even have the visual key: {legacy}");
        let mut opt_in = with;
        opt_in.as_object_mut().unwrap().remove("flicker");
        // The physical check's measured milliseconds naturally vary.
        for v in [&mut legacy, &mut opt_in] {
            v.as_object_mut().unwrap().remove("ms");
        }
        assert_eq!(legacy, opt_in);
    }
    let plain_text = String::from_utf8(t.call(&["check", "coface.rz"], 0).stdout).unwrap();
    assert!(!plain_text.contains("flicker:"), "default has a visual section: {plain_text}");
    let physical = text.split_once("\nflicker:").expect("requested visual section").0;
    fn without_time(text: &str) -> Vec<String> {
        text.lines().map(|line| {
            if line.starts_with("check:") && line.ends_with(" ms") {
                line.rsplit_once(", ").expect("timing suffix").0.to_string()
            } else { line.to_string() }
        }).collect()
    }
    assert_eq!(without_time(&plain_text), without_time(physical));
    let help = String::from_utf8(t.call(&["check", "--help"], 0).stdout).unwrap();
    assert!(help.contains("--flicker"), "{help}");
    let bad = t.json(&["check", "coface.rz", "--json", "--flicker", "--flicker"], 2);
    assert_eq!(bad["ok"], false);
}

#[test]
fn raw_glb_matches_the_existing_detector_and_physical_report_exactly() {
    let t = Trial::new("raw");
    t.write("coface.rz", COFACE);
    t.make("coface.rz", "surface.glb");
    let bytes = fs::read(t.0.join("surface.glb")).unwrap();
    let stock = reze_check::check(&bytes, &reze_check::Options { all: true, ..Default::default() }).unwrap();
    let m = reze_eyes::scene::from_bytes(&bytes).unwrap();
    let serious: Vec<_> = reze_eyes::look::same_place(&m).into_iter()
        .filter(|i| i.weight >= reze_eyes::look::SERIOUS).collect();
    assert_eq!(serious.len(), 1);
    let mut r = t.json(&["check","surface.glb","--flicker","--json"], 0);
    let i = issue(&r);
    assert_eq!(i["message"], serious[0].text);
    assert_eq!(i["at"], json!(serious[0].at.to_array()));
    // Eyes weights are f32. The CLI serializes the widened JSON number,
    // and the default serde_json parser may differ by one f64 ULP when
    // reading it back. Require the original f32 bits, not f64 parser bits.
    assert_eq!((i["weight"].as_f64().unwrap() as f32).to_bits(), serious[0].weight.to_bits());
    assert_eq!(i["source_status"], "no_source");
    assert_eq!(i["source_names"], json!([]));
    assert!(i["source_reason"].is_string());
    // All preexisting JSON fields remain identical to the direct physical
    // checker, except elapsed time which naturally varies by run.
    for k in ["flicker","brief","ms"] { r.as_object_mut().unwrap().remove(k); }
    let mut old = stock.json();
    old.as_object_mut().unwrap().remove("ms");
    assert_eq!(r, old);
}

#[test]
fn clean_mating_same_color_and_physical_error_keep_distinct_meanings() {
    let t = Trial::new("controls");
    t.write("clean.rz", "show box(12cm,12cm,2cm)\n");
    t.write("flush.rz", COFACE.replace("5mm)", "15mm)"));
    t.write("same.rz", COFACE.replace("#d92628","#586b80"));
    for file in ["clean.rz","flush.rz","same.rz"] {
        let r = t.json(&["check",file,"--flicker","--json"], 0);
        assert_eq!(r["flicker"],json!({"status":"clean","count":0,"reason":null,"issues":[]}), "{file}: {r}");
    }
    // Preserve a known hard limit error even while reporting flicker.
    let error = format!("{COFACE}\npart door at (12cm, 0m, 0m) on wall hinge y 0deg..80deg = box(10cm, 9cm, 4mm) |> move(7cm, 0m, 0m)\nclip open(1s) {{ door 0s: 0deg, 1s: -90deg }}\n");
    t.write("error.rz", error);
    let r = t.json(&["check","error.rz","--flicker","--json"], 1);
    assert!(r["errors"].as_u64().unwrap() > 0, "{r}");
    assert_eq!(r["flicker"]["status"], "warning", "{r}");
    t.write("bad.glb", b"not a glb");
    assert_eq!(t.json(&["check","bad.glb","--flicker","--json"], 2)["ok"], false);
}

#[test]
fn merged_transformed_part_and_nested_file_trace_actual_authored_shapes() {
    let t = Trial::new("merged");
    t.write("merged.rz", MERGED);
    let r = t.json(&["check","merged.rz","--flicker","--json"], 0);
    let all = r["flicker"]["issues"].as_array().unwrap();
    assert!(all.iter().any(|i| {
        let names = i["source_names"].as_array().unwrap();
        names.contains(&json!("plate (line 1)")) && names.contains(&json!("bosses (line 2)"))
            && !names.contains(&json!("ribs (line 3)"))
    }), "{r}");

    // Same tested construction as MCP: a boolean piece nested in a used
    // file, plus transformed caller geometry. The source file name matters.
    t.write("front.rz", "# the front\n\
        let grille = (box(40cm, 20cm, 2cm) + (box(1cm, 1cm, 1cm) |> move(9cm, 9cm, 0m)) - (box(4cm, 4cm, 9cm) |> move(9cm, 9cm, 0cm))) |> paint(\"#606468\") |> wear(0.3)\n\
        let badge = cylinder(3cm, 2cm) |> rotate_x(90deg) |> move(0cm, 5cm, -1cm) |> paint(\"#d8c020\")\n\
        show grille + badge\n");
    t.write("main.rz", "use \"front.rz\"\nlet plate = box(10cm, 10cm, 2cm) |> paint(\"#2040c0\") |> move(-15cm, 0cm, 0cm)\npart nose at (1m, 1m, 0m) = front + plate |> rotate_y(30deg) |> move(1m, 1m, 0m)\n");
    let r = t.json(&["check","main.rz","--flicker","--json"], 0);
    let all = r["flicker"]["issues"].as_array().unwrap();
    for other in ["badge (front.rz line 3)","plate (line 2)"] {
        assert!(all.iter().any(|i| {
            let names = i["source_names"].as_array().unwrap();
            names.contains(&json!("grille (front.rz line 2)")) && names.contains(&json!(other))
        }), "{r}");
    }
}

// Put a genuine alternate LOD node in an otherwise ordinary exported GLB.
// The physical checker knows how to skip the alternate; Eyes' scene walker
// does not implement that contract, so the separate check must say so.
#[test]
fn raw_lod_is_explicitly_not_checked_without_changing_physical_result() {
    let t = Trial::new("lod");
    t.write("plate.rz", "show box(12cm,12cm,2cm)\n");
    t.make("plate.rz","plate.glb");
    let bytes = fs::read(t.0.join("plate.glb")).unwrap();
    let n = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let mut root: Value = serde_json::from_slice(&bytes[20..20+n]).unwrap();
    let nodes = root["nodes"].as_array_mut().unwrap();
    let holder = nodes.iter().position(|n| n.get("mesh").is_some()).unwrap();
    let alt = nodes.len();
    let mut lower = nodes[holder].clone();
    lower["name"] = json!("lower_lod");
    nodes[holder]["extensions"] = json!({"MSFT_lod":{"ids":[alt]}});
    nodes.push(lower);
    root["extensionsUsed"] = json!(["MSFT_lod"]);
    let out = replace_json(&root, &bytes[20+n..]);
    t.write("lod.glb", &out);
    let old = reze_check::check(&out, &reze_check::Options { all: true, ..Default::default() }).unwrap();
    let r = t.json(&["check","lod.glb","--flicker","--json"], (old.errors()>0) as i32);
    assert_eq!(r["flicker"]["status"],"not_checked","{r}");
    assert_eq!(r["flicker"]["count"],0);
    assert!(r["flicker"]["reason"].as_str().unwrap().contains("MSFT_lod"),"{r}");
    assert_eq!(r["triangles"],old.triangles);
    assert_eq!(r["errors"],old.errors());
    let default = t.json(&["check","lod.glb","--json"], (old.errors()>0) as i32);
    assert!(default.get("flicker").is_none(), "{default}");
    let mut default = default;
    let mut direct = old.json();
    for v in [&mut default, &mut direct] {
        v.as_object_mut().unwrap().remove("ms");
        v.as_object_mut().unwrap().remove("brief");
    }
    assert_eq!(default,direct);
}


fn replace_json(root: &Value, bin_chunk: &[u8]) -> Vec<u8> {
    let mut payload = serde_json::to_vec(root).unwrap();
    while payload.len() % 4 != 0 { payload.push(b' '); }
    let mut out = b"glTF\x02\0\0\0".to_vec();
    out.extend_from_slice(&((20 + payload.len() + bin_chunk.len()) as u32).to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&payload);
    out.extend_from_slice(bin_chunk);
    out
}

#[test]
fn raw_instancing_and_eyes_loader_failure_are_not_a_clean_flicker_result() {
    let t = Trial::new("unsupported");
    t.write("plate.rz", "show box(12cm,12cm,2cm)\n");
    t.make("plate.rz","plate.glb");
    let bytes = fs::read(t.0.join("plate.glb")).unwrap();
    let n = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let original: Value = serde_json::from_slice(&bytes[20..20+n]).unwrap();
    let tail = &bytes[20+n..];
    // A raw GLB without declared scenes is valid for the physical loader
    // (parentless nodes are the fallback), but Eyes requires a scene.
    let mut root = original.clone();
    root.as_object_mut().unwrap().remove("scene");
    root.as_object_mut().unwrap().remove("scenes");
    let out = replace_json(&root, tail);
    t.write("no-scene.glb", &out);
    let old = reze_check::check(&out, &reze_check::Options { all: true, ..Default::default() }).unwrap();
    let r = t.json(&["check","no-scene.glb","--flicker","--json"], (old.errors()>0) as i32);
    assert_eq!(r["flicker"]["status"],"not_checked","{r}");
    assert!(r["flicker"]["reason"].as_str().unwrap().contains("no scene"),"{r}");
    assert_eq!(r["triangles"],old.triangles);

    let mut root = original;
    // Append two valid instance translations and a corresponding accessor.
    assert_eq!(&tail[4..8], b"BIN\0");
    let mut bin = tail[8..].to_vec();
    let offset = bin.len();
    for value in [0.0f32,0.0,0.0,1.0,0.0,0.0] {
        bin.extend_from_slice(&value.to_le_bytes());
    }
    root["buffers"][0]["byteLength"] = json!(bin.len());
    let views = root["bufferViews"].as_array_mut().unwrap();
    let view = views.len();
    views.push(json!({"buffer":0,"byteOffset":offset,"byteLength":24}));
    let accessors = root["accessors"].as_array_mut().unwrap();
    let accessor = accessors.len();
    accessors.push(json!({"bufferView":view,"componentType":5126,"count":2,"type":"VEC3","min":[0,0,0],"max":[1,0,0]}));
    let nodes = root["nodes"].as_array_mut().unwrap();
    let holder = nodes.iter_mut().find(|n| n.get("mesh").is_some()).unwrap();
    holder["extensions"] = json!({"EXT_mesh_gpu_instancing":{"attributes":{"TRANSLATION":accessor}}});
    root["extensionsUsed"] = json!(["EXT_mesh_gpu_instancing"]);
    let mut chunk = (bin.len() as u32).to_le_bytes().to_vec();
    chunk.extend_from_slice(b"BIN\0");
    chunk.extend_from_slice(&bin);
    let out = replace_json(&root, &chunk);
    t.write("instances.glb", &out);
    let old = reze_check::check(&out, &reze_check::Options { all: true, ..Default::default() }).unwrap();
    let r = t.json(&["check","instances.glb","--flicker","--json"], (old.errors()>0) as i32);
    assert_eq!(r["flicker"]["status"],"not_checked","{r}");
    assert!(r["flicker"]["reason"].as_str().unwrap().contains("EXT_mesh_gpu_instancing"),"{r}");
    assert_eq!(r["triangles"],24);
    assert_eq!(r["triangles"],old.triangles);
    assert_eq!(r["errors"],old.errors());
}
