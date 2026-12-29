use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::env;
use std::path::PathBuf;
use std::time::Instant;

pub const COMPACT_SCHEMA_MD: &str = include_str!("../../../REZE_SCHEMA.md");

pub fn schema_json_value() -> Value {
    json!({
        "schema": "reze-jsonl/v4",
        "conventions": {
            "handedness": "right-handed",
            "up_axis": "+Y",
            "forward_axis": "+Z",
            "units": "meters",
            "quaternion_order": "[x, y, z, w]",
            "scalar_units": ["m", "cm", "mm", "in", "ft", "deg", "rad"]
        },
        "envelope": {
            "concurrency": ["expected_rev", "base_rev"],
            "upsert_ops": ["create_material", "create_mesh", "create_mesh_ex", "create_clip", "update_clip"],
            "control_ops": [
                "ping", "stats", "begin_batch", "commit", "rollback", "batch",
                "undo", "redo", "set_config", "save_scene", "load_scene",
                "replay_log", "export_glb", "import_glb", "inspect",
                "inspect_part", "diff_scene", "budget_audit", "shutdown"
            ],
            "cli_tools": ["reze validate-script <script.jsonl> [--strict-refs] [--json]"],
            "param_ops": ["set_param", "set_params"],
            "param_syntax": "$name with + - * / () min max sin cos sqrt abs pi"
        },
        "geom_ops": [
            "box", "box_pro", "cylinder", "cylinder_pro", "cone", "cone_pro",
            "sphere", "torus", "text", "extrude_profile", "extrude_profile_pro",
            "lathe", "loft", "tube", "subdiv_cage", "subdiv", "boolean",
            "bevel", "twist", "taper", "bend", "warp", "merge", "transform",
            "mirror", "linear_array", "polar_array", "crease_normals",
            "project_uv", "unwrap_uv", "surface_cards", "raw_mesh"
        ],
        "pbrcheck_warning": "pbr_preset creates untextured constant-roughness mats that fail a strict check of the maps. Always use create_texture + create_material with texture_id.",
        "texture_recipes": [
            "brushed_metal", "weathered_paint", "molded_rubber", "anodized_titanium",
            "cast_bronze_patina", "diamond_plate", "woven_fabric", "tinted_glass",
            "emissive_lens", "perforated_heat_shield", "interior_upholstery", "machined_rim",
            "surface"
        ],
        "joinery_macros": [
            "hinge_assembly", "trunnion_mount", "recessed_bezel",
            "bolted_flange", "coiled_hose", "wheel_assembly", "clevis_linkage"
        ],
        "skeletal_clip_lod_ops": [
            "create_skeleton", "bind_skin", "create_clip", "update_clip", "delete_clip", "attach_light", "attach_camera",
            "solve_2bone_ik", "generate_lod_chain", "export_lod_chain", "generate_collision_proxy"
        ],
        "spatial_preview_ops": [
            "query_bbox", "query_clearance", "query_raycast", "snap_contact", "render_preview"
        ],
        "oracles": {
            "reze_qa": "reze-qa --glb M.glb [--intent I.json] [--out r.json] [--verify-receipt r.json]",
            "check": "reze check M.glb",
            "look_check": "reze look-check M.glb",
            "shot": "reze shot M.glb -o P.png"
        }
    })
}

pub fn cmd_schema(args: &[String]) -> i32 {
    let as_json = args.iter().any(|a| a == "--json");
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(&schema_json_value()).unwrap_or_default()
        );
    } else {
        print!("{COMPACT_SCHEMA_MD}");
    }
    0
}

fn host_exe_name(exe_name: &str) -> &str {
    if cfg!(windows) {
        exe_name
    } else {
        exe_name.strip_suffix(".exe").unwrap_or(exe_name)
    }
}

fn find_in_path(exe_name: &str) -> Option<PathBuf> {
    // the folders of PATH that exist, each once: asking every one for every tool is slow
    static DIRS: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();
    let dirs = DIRS.get_or_init(|| {
        let mut seen = std::collections::HashSet::new();
        let path = env::var_os("PATH").unwrap_or_default();
        env::split_paths(&path)
            .filter(|d| seen.insert(d.to_string_lossy().to_lowercase()) && d.is_dir())
            .collect()
    });
    for dir in dirs {
        let cand = dir.join(host_exe_name(exe_name));
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

fn resolve_sibling_or_path(exe_dirs: &[PathBuf], exe_name: &str) -> Option<PathBuf> {
    for dir in exe_dirs {
        let cand = dir.join(host_exe_name(exe_name));
        if cand.is_file() {
            return Some(cand);
        }
    }
    find_in_path(exe_name)
}

fn resolve_rust_lld() -> Option<PathBuf> {
    if let Some(p) = find_in_path("rust-lld.exe") {
        return Some(p);
    }
    let rustup_home = env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("USERPROFILE").map(|u| PathBuf::from(u).join(".rustup")));
    if let Some(rh) = rustup_home {
        for tc in [
            "stable-x86_64-pc-windows-msvc",
            "nightly-x86_64-pc-windows-msvc",
        ] {
            let cand = rh
                .join("toolchains")
                .join(tc)
                .join("lib")
                .join("rustlib")
                .join("x86_64-pc-windows-msvc")
                .join("bin")
                .join("rust-lld.exe");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

pub fn collect_doctor_report() -> Value {
    let t0 = Instant::now();
    let mut exe_dirs = Vec::new();
    if let Ok(cur) = env::current_exe() {
        if let Some(dir) = cur.parent() {
            exe_dirs.push(dir.to_path_buf());
            if dir.file_name().and_then(|n| n.to_str()) == Some("deps") {
                if let Some(parent) = dir.parent() {
                    exe_dirs.push(parent.to_path_buf());
                }
            }
        }
    }

    let checks: [(&str, Option<PathBuf>); 8] = [
        ("reze", resolve_sibling_or_path(&exe_dirs, "reze.exe")),
        ("reze_qa", resolve_sibling_or_path(&exe_dirs, "reze-qa.exe")),
        ("reze_hot", resolve_sibling_or_path(&exe_dirs, "reze-hot.exe")),
        (
            "reze_batch",
            resolve_sibling_or_path(&exe_dirs, "reze-batch.exe"),
        ),
        ("lld_link", find_in_path("lld-link.exe")),
        ("rust_lld", resolve_rust_lld()),
        ("clangxx", find_in_path("clang++.exe")),
        ("odin", find_in_path("odin.exe")),
    ];

    let mut all_found = true;
    let mut tools = BTreeMap::new();
    for (name, opt_path) in checks {
        let found = opt_path.is_some();
        if !found {
            all_found = false;
        }
        tools.insert(
            name,
            json!({
                "found": found,
                "path": opt_path.map(|p| p.to_string_lossy().into_owned()),
            }),
        );
    }

    let latency_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 1000.0).round() / 1000.0;
    json!({
        "ok": all_found,
        "latency_ms": latency_ms,
        "tools": tools,
    })
}

pub fn cmd_doctor(_args: &[String]) -> i32 {
    let report = collect_doctor_report();
    println!(
        "{}",
        serde_json::to_string_pretty(&report).unwrap_or_default()
    );
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_is_under_8kb_and_has_pbr_warning() {
        assert!(
            COMPACT_SCHEMA_MD.len() <= 8192,
            "REZE_SCHEMA.md is {} bytes (> 8192)",
            COMPACT_SCHEMA_MD.len()
        );
        assert!(COMPACT_SCHEMA_MD.contains("pbr_preset"));
        assert!(COMPACT_SCHEMA_MD.contains("create_texture"));
        assert!(COMPACT_SCHEMA_MD.contains("hinge_assembly"));
        assert!(COMPACT_SCHEMA_MD.contains("wheel_assembly"));
        assert!(COMPACT_SCHEMA_MD.contains("clevis_linkage"));
        assert!(COMPACT_SCHEMA_MD.contains("solve_2bone_ik"));
        assert!(COMPACT_SCHEMA_MD.contains("validate-script"));
        assert!(COMPACT_SCHEMA_MD.contains("shutdown"));
    }

    #[test]
    fn doctor_is_fast_and_reports_exact_tools() {
        // best of five: other programs using the disk are not what this measures
        let mut elapsed_ms = f64::MAX;
        let mut report = json!(null);
        for _ in 0..5 {
            let t0 = Instant::now();
            report = collect_doctor_report();
            elapsed_ms = elapsed_ms.min(t0.elapsed().as_secs_f64() * 1000.0);
        }
        assert!(elapsed_ms < 50.0, "doctor took {elapsed_ms:.2} ms (>= 50 ms)");
        let tools = report["tools"].as_object().expect("tools object");
        for key in [
            "reze",
            "reze_qa",
            "reze_hot",
            "reze_batch",
            "lld_link",
            "rust_lld",
            "clangxx",
            "odin",
        ] {
            assert!(tools.contains_key(key), "missing doctor tool key {key}");
        }
    }
}
