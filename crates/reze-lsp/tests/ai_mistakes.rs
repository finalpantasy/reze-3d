//! Benchmark and regression suite: 30 real AI `.rz` mistakes, 554d074 regressions,
//! table sync checks, and whole-repo `.rz` false-alarm audit.

use std::path::{Path, PathBuf};

use reze_lsp::analysis::{KEYWORDS, MATERIALS, MATERIAL_FNS, UNITS};
use reze_lsp::check::{apply_fix, check_script_in, CheckDiagnostic};
use reze_lsp::handlers::Server;
use serde_json::json;

struct MistakeCase {
    id: usize,
    name: &'static str,
    category: &'static str,
    broken: &'static str,
    expected_line: usize,
    /// Substring expected in the patched script after applying the first fix.
    expected_fix_contains: &'static str,
    /// Optional substring that must NOT appear in the patched script.
    must_not_contain: Option<&'static str>,
}

/// 30 real mistakes AI helpers actually made in `.rz` scripts (anonymized, self-contained).
const AI_MISTAKES: &[MistakeCase] = &[
    MistakeCase {
        id: 1,
        name: "unquoted_texture_wood",
        category: "unquoted_material",
        broken: "show box(40cm, 4cm, 20cm) |> texture(wood, 20cm)\n",
        expected_line: 1,
        expected_fix_contains: "texture(\"wood\"",
        must_not_contain: None,
    },
    MistakeCase {
        id: 2,
        name: "unquoted_texture_woven_fabric",
        category: "unquoted_material",
        broken: "let body = box(10cm, 5cm, 5cm)\nshow body |> texture(woven_fabric, 10cm)\n",
        expected_line: 2,
        expected_fix_contains: "texture(\"woven_fabric\"",
        must_not_contain: None,
    },
    MistakeCase {
        id: 3,
        name: "infix_common_missing_pipe",
        category: "syntax",
        broken: "let a = box(10cm, 10cm, 10cm)\nlet b = sphere(6cm, 24)\nshow a common(b)\n",
        expected_line: 3,
        expected_fix_contains: "a |> common(b)",
        must_not_contain: None,
    },
    MistakeCase {
        id: 4,
        name: "unit_on_metal_in_paint_after_lathe",
        category: "unit_error",
        broken: "show lathe(32, 0m,0m, 8cm,0m, 6cm,10cm, 0m,10cm) |> paint(\"#e8dac7\", 0.2, 0m)\n",
        expected_line: 1,
        expected_fix_contains: "paint(\"#e8dac7\", 0.2, 0)",
        must_not_contain: Some("lathe(32m"),
    },
    MistakeCase {
        id: 5,
        name: "unknown_unit_px",
        category: "unit_error",
        broken: "show box(10px, 1m, 1m)\n",
        expected_line: 1,
        expected_fix_contains: "10mm",
        must_not_contain: Some("10px"),
    },
    MistakeCase {
        id: 6,
        name: "unknown_unit_degrees",
        category: "unit_error",
        broken: "show box(1m, 1m, 1m) |> rotate_y(45degrees)\n",
        expected_line: 1,
        expected_fix_contains: "45deg",
        must_not_contain: Some("45degrees"),
    },
    MistakeCase {
        id: 7,
        name: "unknown_unit_centimeters",
        category: "unit_error",
        broken: "show cylinder(10centimeters, 50cm, 24)\n",
        expected_line: 1,
        expected_fix_contains: "10cm",
        must_not_contain: Some("centimeters"),
    },
    MistakeCase {
        id: 8,
        name: "missing_length_units_box",
        category: "unit_error",
        broken: "show box(1, 2, 3)\n",
        expected_line: 1,
        expected_fix_contains: "box(1m, 2m, 3m)",
        must_not_contain: None,
    },
    MistakeCase {
        id: 9,
        name: "typo_bxo",
        category: "unknown_name",
        broken: "show bxo(1m, 1m, 1m)\n",
        expected_line: 1,
        expected_fix_contains: "box(1m, 1m, 1m)",
        must_not_contain: Some("bxo("),
    },
    MistakeCase {
        id: 10,
        name: "typo_rign",
        category: "unknown_name",
        broken: "show box(1m, 1m, 1m) |> rign(6, 2m)\n",
        expected_line: 1,
        expected_fix_contains: "ring(6, 2m)",
        must_not_contain: Some("rign("),
    },
    MistakeCase {
        id: 11,
        name: "typo_remseh",
        category: "unknown_name",
        broken: "show box(1m, 1m, 1m) |> remseh(20cm)\n",
        expected_line: 1,
        expected_fix_contains: "remesh(20cm)",
        must_not_contain: Some("remseh("),
    },
    MistakeCase {
        id: 12,
        name: "typo_plcae",
        category: "unknown_name",
        broken: "let a = box(1m, 1m, 1m)\nshow a + plcae(a, on: a)\n",
        expected_line: 2,
        expected_fix_contains: "place(a, on: a)",
        must_not_contain: Some("plcae("),
    },
    MistakeCase {
        id: 13,
        name: "foreign_cube",
        category: "foreign_word",
        broken: "show cube(1m, 50cm, 20cm)\n",
        expected_line: 1,
        expected_fix_contains: "box(1m, 50cm, 20cm)",
        must_not_contain: Some("cube("),
    },
    MistakeCase {
        id: 14,
        name: "foreign_donut",
        category: "foreign_word",
        broken: "show donut(30cm, 6cm)\n",
        expected_line: 1,
        expected_fix_contains: "torus(30cm, 6cm)",
        must_not_contain: Some("donut("),
    },
    MistakeCase {
        id: 15,
        name: "foreign_color",
        category: "foreign_word",
        broken: "show box(1m, 1m, 1m) |> color(\"#ff0000\")\n",
        expected_line: 1,
        expected_fix_contains: "paint(\"#ff0000\")",
        must_not_contain: Some("color("),
    },
    MistakeCase {
        id: 16,
        name: "foreign_intersection_pipe",
        category: "foreign_word",
        broken: "show box(1m, 1m, 1m) |> intersection(sphere(60cm, 24))\n",
        expected_line: 1,
        expected_fix_contains: "common(sphere(60cm, 24))",
        must_not_contain: Some("intersection("),
    },
    MistakeCase {
        id: 17,
        name: "foreign_intersect_call",
        category: "foreign_word",
        broken: "show intersect(box(1m, 1m, 1m), sphere(60cm, 24))\n",
        expected_line: 1,
        expected_fix_contains: "box(1m, 1m, 1m) |> common(sphere(60cm, 24))",
        must_not_contain: Some("intersect("),
    },
    MistakeCase {
        id: 18,
        name: "foreign_union_pipe",
        category: "foreign_word",
        broken: "show box(1m, 1m, 1m) |> union(sphere(30cm, 16))\n",
        expected_line: 1,
        expected_fix_contains: "box(1m, 1m, 1m) + (sphere(30cm, 16))",
        must_not_contain: Some("union("),
    },
    MistakeCase {
        id: 19,
        name: "foreign_fillet",
        category: "foreign_word",
        broken: "show box(40cm, 20cm, 30cm) |> fillet(1cm, 2)\n",
        expected_line: 1,
        expected_fix_contains: "bevel(1cm, 2)",
        must_not_contain: Some("fillet("),
    },
    MistakeCase {
        id: 20,
        name: "missing_use_parts_for_bolt",
        category: "missing_use",
        broken: "show bolt(10mm, 40mm)\n",
        expected_line: 1,
        expected_fix_contains: "use \"parts\"",
        must_not_contain: None,
    },
    MistakeCase {
        id: 21,
        name: "part_on_body_without_show",
        category: "missing_body",
        broken: "part lid on body = box(10cm, 10cm, 10cm)\n",
        expected_line: 1,
        expected_fix_contains: "part lid = box(10cm, 10cm, 10cm)",
        must_not_contain: Some("on body"),
    },
    MistakeCase {
        id: 22,
        name: "let_for_look_step",
        category: "let_vs_fn",
        broken: "let brass = paint(\"#b08d57\", 0.3, 1)\nshow box(1m, 1m, 1m) |> brass\n",
        expected_line: 1,
        expected_fix_contains: "fn brass(s) = s |> paint(",
        must_not_contain: None,
    },
    MistakeCase {
        id: 23,
        name: "let_for_function",
        category: "let_vs_fn",
        broken: "let arm(x) = box(1m, 1m, 1m) |> move(x, 0m, 0m)\nshow arm(1m)\n",
        expected_line: 1,
        expected_fix_contains: "fn arm(x) = box(",
        must_not_contain: None,
    },
    MistakeCase {
        id: 24,
        name: "pipe_precedence_in_sum",
        category: "pipe_precedence",
        broken: "show box(1m, 1m, 1m) |> move(1m, 0m, 0m) + box(1m, 1m, 1m)\n",
        expected_line: 1,
        expected_fix_contains: "(box(1m, 1m, 1m) |> move(1m, 0m, 0m)) + box(1m, 1m, 1m)",
        must_not_contain: None,
    },
    MistakeCase {
        id: 25,
        name: "lengths_given_to_scale",
        category: "unit_error",
        broken: "show sphere(1m, 24) |> scale(11.5cm, 6.6cm, 7cm)\n",
        expected_line: 1,
        expected_fix_contains: "/width(",
        must_not_contain: None,
    },
    MistakeCase {
        id: 26,
        name: "named_arg_roughness_instead_of_rough",
        category: "named_arg",
        broken: "show box(1m, 1m, 1m) |> paint(\"#888888\", roughness: 0.4)\n",
        expected_line: 1,
        expected_fix_contains: "rough: 0.4",
        must_not_contain: Some("roughness:"),
    },
    MistakeCase {
        id: 27,
        name: "named_color_word_red",
        category: "color_error",
        broken: "show box(1m, 1m, 1m) |> paint(\"red\", 0.5)\n",
        expected_line: 1,
        expected_fix_contains: "\"#cc3333\"",
        must_not_contain: Some("\"red\""),
    },
    MistakeCase {
        id: 28,
        name: "python_def_syntax",
        category: "syntax",
        broken: "def leg(h): box(4cm, h, 4cm)\nshow leg(50cm)\n",
        expected_line: 1,
        expected_fix_contains: "fn leg(h) = box(4cm, h, 4cm)",
        must_not_contain: Some("def "),
    },
    MistakeCase {
        id: 29,
        name: "python_for_range_syntax",
        category: "syntax",
        broken: "show for i in range(4): box(10cm, 10cm, 10cm) |> move(i*20cm, 0m, 0m)\n",
        expected_line: 1,
        expected_fix_contains: "0..4",
        must_not_contain: Some("range(4)"),
    },
    MistakeCase {
        id: 30,
        name: "missing_closing_paren_eof",
        category: "syntax",
        broken: "let w = 1m\nshow box(w, 1m, 1m\n",
        expected_line: 2,
        expected_fix_contains: "box(w, 1m, 1m)",
        must_not_contain: None,
    },
];

fn first_error(diags: &[CheckDiagnostic]) -> Option<&CheckDiagnostic> {
    diags.iter().find(|d| d.severity == "error")
}

#[test]
fn benchmark_30_real_ai_mistakes() {
    assert_eq!(AI_MISTAKES.len(), 30);
    let mut caught = 0usize;
    let mut line_ok = 0usize;
    let mut fix_ok = 0usize;
    let mut failures = Vec::new();

    for case in AI_MISTAKES {
        let diags = check_script_in(Path::new("."), case.broken);
        let Some(first) = first_error(&diags) else {
            failures.push(format!("#{} {}: NOT CAUGHT", case.id, case.name));
            continue;
        };
        caught += 1;
        if first.line == case.expected_line {
            line_ok += 1;
        } else {
            failures.push(format!(
                "#{} {}: line {} != expected {}",
                case.id, case.name, first.line, case.expected_line
            ));
        }

        let Some(ref fix) = first.fix else {
            failures.push(format!(
                "#{} {}: NO FIX SUGGESTED (msg: {})",
                case.id, case.name, first.message
            ));
            continue;
        };

        let patched = apply_fix(case.broken, fix);
        let after = check_script_in(Path::new("."), &patched);
        let after_errs: Vec<&CheckDiagnostic> =
            after.iter().filter(|d| d.severity == "error").collect();
        let contains_ok = patched.contains(case.expected_fix_contains);
        let absent_ok = case
            .must_not_contain
            .is_none_or(|bad| !patched.contains(bad));
        if after_errs.is_empty() && contains_ok && absent_ok {
            fix_ok += 1;
        } else {
            failures.push(format!(
                "#{} {}: FIX FAILED (cat={}, verified={}, contains_ok={contains_ok}, absent_ok={absent_ok})\n  broken:  {}\n  patched: {}\n  after:   {:?}",
                case.id,
                case.name,
                first.category,
                fix.verified,
                case.broken.trim().replace('\n', " | "),
                patched.trim().replace('\n', " | "),
                after_errs.iter().map(|d| format!("L{}: {}", d.line, d.message)).collect::<Vec<_>>()
            ));
        }
        let _ = case.category;
    }

    println!(
        "AI_MISTAKES benchmark: caught={caught}/30 line_ok={line_ok}/30 first_fix_ok={fix_ok}/30"
    );
    assert!(
        failures.is_empty(),
        "AI_MISTAKES failures ({}):\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!(caught, 30);
    assert_eq!(line_ok, 30);
    assert_eq!(fix_ok, 30);
}

/// Regression tests that FAIL on old `554d074`.
#[test]
fn regressions_from_554d074() {
    // 1. Synced 1dd2b00 materials, material fns, and keywords (missing in 554d074).
    for m in ["brushed_metal", "molded_rubber"] {
        assert!(MATERIALS.contains(&m), "missing material {m}");
    }
    for f in ["grime", "res", "seamless", "text", "decal", "bake_from"] {
        assert!(MATERIAL_FNS.contains(&f), "missing material fn {f}");
    }
    for k in ["flex", "print", "refuse"] {
        assert!(KEYWORDS.iter().any(|&(kw, _)| kw == k), "missing keyword {k}");
    }
    for u in ["m", "cm", "mm", "ft", "in", "deg", "rad", "turn", "turns", "s", "ms"] {
        assert!(UNITS.iter().any(|&(unit, _)| unit == u), "missing unit {u}");
    }

    // 2. codeActionProvider advertised and LSP diagnostic carries structured data.fix.
    let mut server = Server::new();
    let (init_replies, _) = server.handle_message(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "capabilities": {} }
    }));
    assert_eq!(
        init_replies[0]["result"]["capabilities"]["codeActionProvider"],
        true
    );
    server.handle_message(json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }));

    let uri = "untitled:fix_test.rz";
    let (open_out, _) = server.handle_message(json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {
            "textDocument": {
                "uri": uri,
                "languageId": "reze",
                "version": 1,
                "text": "show box(40cm, 4cm, 20cm) |> texture(wood, 20cm)\n"
            }
        }
    }));
    let diags = open_out[0]["params"]["diagnostics"].as_array().unwrap();
    assert_eq!(diags.len(), 1);
    assert!(diags[0]["data"]["fix"]["replacement"]
        .as_str()
        .unwrap()
        .contains("texture(\"wood\""));
    assert_eq!(diags[0]["data"]["fix"]["verified"], true);

    let (ca_out, _) = server.handle_message(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "textDocument/codeAction",
        "params": {
            "textDocument": { "uri": uri },
            "range": {
                "start": { "line": 0, "character": 0 },
                "end": { "line": 0, "character": 48 }
            },
            "context": { "diagnostics": diags }
        }
    }));
    let actions = ca_out[0]["result"].as_array().unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["kind"], "quickfix");
    let edit_text = actions[0]["edit"]["changes"][uri][0]["newText"]
        .as_str()
        .unwrap();
    assert!(edit_text.contains("texture(\"wood\""));

    // 3. Reze's lathe/paint relocation bug does NOT happen.
    let diags = check_script_in(
        Path::new("."),
        "show lathe(64, 0m,0m, 8cm,0m, 6cm,10cm, 0m,10cm) |> paint(\"#e8dac7\", 0.2, 0m)\n",
    );
    assert_eq!(diags.len(), 1);
    let repl = &diags[0].fix.as_ref().unwrap().replacement_line;
    assert!(
        repl.contains("lathe(64,") && repl.contains("paint(\"#e8dac7\", 0.2, 0)"),
        "bad relocation fix: {repl}"
    );

    // 4. Unknown `capsule` next to `cap`/`cop` does not ping-pong.
    let diags = check_script_in(
        Path::new("."),
        "let cap = box(1m, 1m, 1m)\nlet cop = box(1m, 1m, 1m)\nshow capsule(2cm, 10cm)\n",
    );
    let line3: Vec<_> = diags.iter().filter(|d| d.line == 3).collect();
    assert_eq!(line3.len(), 1, "expected 1 diagnostic on line 3, got {line3:?}");
}

#[test]
fn extra_python_and_blender_habits_get_clean_fixes() {
    for (broken, expect) in [
        ("import \"parts\"\nshow box(1m, 1m, 1m)\n", "use \"parts\""),
        ("let flag = True\nshow box(1m, 1m, 1m)\n", "let flag = 1"),
        ("w = 1m\nshow box(w, 1m, 1m)\n", "let w = 1m"),
        ("show box(1m, 1m, 1m) |> paint(\"ff0000\", 0.5)\n", "\"#ff0000\""),
        ("show box(1m, 1m, 1m) |> paint('red', 0.5)\n", "paint(\"red\""),
        ("let a = 1\nlet b = 2\nshow if a == 1 && b == 2 then box(1m,1m,1m) else nothing()\n", "and"),
    ] {
        let diags = check_script_in(Path::new("."), broken);
        let first = first_error(&diags).unwrap_or_else(|| panic!("not caught: {broken}"));
        let fix = first
            .fix
            .as_ref()
            .unwrap_or_else(|| panic!("no fix for: {broken} ({})", first.message));
        assert!(
            fix.replacement_line.contains(expect),
            "expected '{expect}' in '{}' for '{broken}'",
            fix.replacement_line
        );
    }
}

fn collect_rz_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n == "target" || n == ".git") {
                continue;
            }
            collect_rz_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rz") {
            out.push(path);
        }
    }
}

/// Stands in for the model builder that the reze program installs before `reze lsp`: a scene that
/// places other scripts gets an empty model for each. Those scripts are checked as files of their own.
fn tiny_model(_: &Path) -> Result<PathBuf, String> {
    // one triangle: three corners, no index list
    let mut json = br#"{"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,0,1]}],"bufferViews":[{"buffer":0,"byteLength":36}],"buffers":[{"byteLength":36}]}"#.to_vec();
    json.resize(json.len().next_multiple_of(4), b' ');
    let corners: Vec<u8> = [0f32, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0].iter().flat_map(|v| v.to_le_bytes()).collect();
    let mut glb = b"glTF".to_vec();
    for n in [2, (28 + json.len() + corners.len()) as u32, json.len() as u32] {
        glb.extend(n.to_le_bytes());
    }
    glb.extend(b"JSON");
    glb.extend(json);
    glb.extend((corners.len() as u32).to_le_bytes());
    glb.extend(b"BIN\0");
    glb.extend(corners);
    let path = std::env::temp_dir().join(format!("reze-lsp-tiny-{}.glb", std::process::id()));
    std::fs::write(&path, glb).map_err(|e| e.to_string())?;
    Ok(path)
}

#[test]
fn all_repo_rz_scripts_have_zero_false_alarms() {
    let _ = reze_script::MODEL_BUILDER.set(tiny_model);
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir.parent().unwrap().parent().unwrap();
    let mut files = Vec::new();
    collect_rz_files(&repo_root.join("crates"), &mut files);
    collect_rz_files(&repo_root.join("docs"), &mut files);
    files.sort();
    assert!(!files.is_empty(), "expected .rz files in repo");

    let mut false_alarms = Vec::new();
    let mut neg_fixtures = Vec::new();
    let mut warnings_total = 0usize;

    for path in &files {
        let rel = path.strip_prefix(repo_root).unwrap_or(path);
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let text = std::fs::read_to_string(path).unwrap();
        let base = path.parent().unwrap_or(repo_root);
        let diags = check_script_in(base, &text);
        let errs: Vec<&CheckDiagnostic> = diags.iter().filter(|d| d.severity == "error").collect();
        warnings_total += diags.iter().filter(|d| d.severity == "warning").count();

        // Check whether reze-script itself rejects this file (e.g. negative bughunt fixture).
        if !errs.is_empty() {
            let given = (&[][..], base, (reze_script::Share::Off, false, false));
            let is_valid_in_reze = reze_script::compile_given(&text, given).is_ok();
            let is_known_external_or_neg = rel_str.starts_with("crates/reze-bughunt/tests/cases/")
                || rel_str == "crates/reze-script/src/prelude.rz"
                || rel_str == "crates/reze-daemon/bench/foot.rz"; // imports ungenerated pad.glb
            if !is_valid_in_reze && is_known_external_or_neg {
                neg_fixtures.push(format!("{rel_str} (L{}: {})", errs[0].line, errs[0].message));
            } else {
                false_alarms.push(format!(
                    "{rel_str}: {} error(s), first L{}: {} (is_valid_in_reze={is_valid_in_reze})",
                    errs.len(),
                    errs[0].line,
                    errs[0].message
                ));
            }
        }
    }

    println!(
        "Repo .rz audit: total={} warnings={} neg_fixtures={} false_alarms={}",
        files.len(),
        warnings_total,
        neg_fixtures.len(),
        false_alarms.len()
    );
    for n in &neg_fixtures {
        println!("  [negative/fragment fixture] {n}");
    }
    let _ = std::fs::remove_file(std::env::temp_dir().join(format!("reze-lsp-tiny-{}.glb", std::process::id())));
    assert!(
        false_alarms.is_empty(),
        "False alarms on repo .rz scripts:\n{}",
        false_alarms.join("\n")
    );
}

#[test]
fn scene_models_are_checked_in_memory_relative_to_each_parent() {
    let dir = std::env::temp_dir().join(format!("reze-lsp-scene-{}", std::process::id()));
    let parts = dir.join("parts");
    std::fs::create_dir_all(&parts).unwrap();
    let panel = parts.join("panel.rz");
    let assembly = dir.join("assembly.rz");
    std::fs::write(&panel, "show box(30cm, 1m, 10cm)\n").unwrap();
    std::fs::write(&assembly, "part a = model(\"parts/panel.rz\") |> move(1m, 0m, 0m)\n").unwrap();
    let text = r#"let post = model("assembly.rz")
let span = width(post)
let ok = if span < 299mm then refuse("too small") else post
show if span > 301mm then refuse("too large") else ok
show model("assembly.rz") |> move(2m, 0m, 0m)
"#;
    let errors = |s: &str| check_script_in(&dir, s).into_iter()
        .filter(|d| d.severity == "error").map(|d| (d.line, d.message)).collect::<Vec<_>>();
    assert_eq!(errors(text), vec![]);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    assert_eq!(std::fs::read_dir(&parts).unwrap().count(), 1);

    let bad = errors("show model(\"assembly.rz\") |> bevel(2mm, 2)\n");
    assert!(bad.iter().any(|(n, m)| *n == 1 && m.contains("whole")), "{bad:?}");
    let invalid = errors("show model(\"assembly.rz\")\nshow box(2m, 4m, 9ohm)\n");
    assert_eq!(invalid.first().map(|d| d.0), Some(2), "{invalid:?}");

    std::fs::write(&panel, "show box(4cm, 2cm, 1m)\n").unwrap();
    assert!(errors(text).iter().any(|(_, m)| m.contains("too small")));
    std::fs::write(&panel, "show missing_shape()\n").unwrap();
    let bad = errors(text);
    assert!(bad.iter().any(|(n, m)| *n == 1 && m.contains("panel.rz") && m.contains("missing_shape")), "{bad:?}");
    std::fs::write(&panel, "show model(\"../assembly.rz\")\n").unwrap();
    let cycle = errors(text);
    assert!(cycle.iter().any(|(_, m)| m.contains("circle")), "{cycle:?}");
    std::fs::remove_file(&panel).unwrap();
    let missing = errors(text);
    assert!(missing.iter().any(|(_, m)| m.contains("panel.rz") && m.contains("cannot open")), "{missing:?}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn fixes_after_a_placed_model_still_have_to_advance_the_first_error() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples/scenefile");
    let text = "part post = model(\"bollard.rz\")\nshow box(1m, 1m, 1m) |> texture(wood, 20cm)\n\
                show box(2m, 1m, 1m) |> texture(wood, 20cm)\n";
    let errors = |s: &str| check_script_in(&dir, s).into_iter()
        .filter(|d| d.severity == "error").collect::<Vec<_>>();
    let found = errors(text);
    assert_eq!(found.iter().map(|d| d.line).collect::<Vec<_>>(), [2, 3]);
    let first = found[0].fix.as_ref().unwrap();
    assert!(first.verified);
    assert!(!found[1].fix.as_ref().unwrap().verified);
    let fixed = apply_fix(text, first);
    let remaining = errors(&fixed);
    assert_eq!(remaining.len(), 1);
    let last = remaining[0].fix.as_ref().unwrap();
    assert!(last.verified);
    assert!(errors(&apply_fix(&fixed, last)).is_empty());
}
