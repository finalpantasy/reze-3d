use crate::hash::FileRestoreGuard;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScalingRow {
    pub scenario: String,
    pub iteration: usize,
    pub exit_code: i32,
    pub wall_ms: f64,
    pub crates_rebuilt_count: usize,
    pub crates_rebuilt: String,
    pub targets_rebuilt_count: usize,
    pub cmd: String,
}

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn replace_once(orig: &str, needle: &str, replacement: &str, label: &str) -> Result<String, String> {
    let idx = orig
        .find(needle)
        .ok_or_else(|| format!("mutation needle '{needle}' not found in {label}"))?;
    let mut out = String::with_capacity(orig.len() + replacement.len());
    out.push_str(&orig[..idx]);
    out.push_str(replacement);
    out.push_str(&orig[idx + needle.len()..]);
    Ok(out)
}

fn extract_crate_name_from_pkg_id(pkg_id: &str) -> Option<String> {
    // Handles both `path+file:///.../prototype/crates/reze-ops#0.1.0`
    // and legacy `reze-ops 0.1.0 (path+file:///...)`
    if !pkg_id.contains("/prototype/crates/") && !pkg_id.contains("\\prototype\\crates\\") {
        return None;
    }
    if let Some(idx) = pkg_id.rfind("/crates/") {
        let rest = &pkg_id[idx + "/crates/".len()..];
        let name = rest.split(['#', '/', ' ']).next().unwrap_or("").trim();
        if !name.is_empty() {
            return Some(name.to_string());
        }
    }
    None
}

fn run_cargo_json(
    proto_dir: &Path,
    args: &[String],
) -> Result<(i32, f64, Vec<String>, usize), String> {
    let t0 = Instant::now();
    let out = Command::new("cargo")
        .current_dir(proto_dir)
        .args(args)
        .env("SCCACHE_ALLOW_INCREMENTAL", "1")
        .env("CARGO_INCREMENTAL", "1")
        .output()
        .map_err(|e| format!("failed spawning cargo: {e}"))?;
    let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let code = out.status.code().unwrap_or(-1);

    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut crates_rebuilt = BTreeSet::new();
    let mut targets_rebuilt = 0usize;

    for line in stdout.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        if val.get("reason").and_then(|v| v.as_str()) != Some("compiler-artifact") {
            continue;
        }
        if val.get("fresh").and_then(|v| v.as_bool()) != Some(false) {
            continue;
        }
        let Some(pkg_id) = val.get("package_id").and_then(|v| v.as_str()) else {
            continue;
        };
        if let Some(cname) = extract_crate_name_from_pkg_id(pkg_id) {
            crates_rebuilt.insert(cname);
            targets_rebuilt += 1;
        }
    }

    if code != 0 {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "cargo {:?} failed (exit {code}):\n{stderr}",
            args
        ));
    }

    Ok((
        code,
        wall_ms,
        crates_rebuilt.into_iter().collect(),
        targets_rebuilt,
    ))
}

pub fn run_scaling_suite(
    proto_dir: &Path,
    csv_out: &Path,
    rounds: usize,
) -> Result<(), String> {
    if let Some(parent) = csv_out.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating '{}': {e}", parent.display()))?;
    }

    let mut rows: Vec<ScalingRow> = Vec::new();
    let mut seq: u32 = 300;

    // 1. Cold cached deps (isolated temp target dir, cleaned up right after)
    let cold_target = csv_out
        .parent()
        .unwrap_or(proto_dir)
        .join("tmp_w2_cold_target");
    if cold_target.exists() {
        let _ = fs::remove_dir_all(&cold_target);
    }
    {
        let _cold_guard = TempDirGuard(cold_target.clone());
        let args = vec![
            "test".into(),
            "--workspace".into(),
            "--no-run".into(),
            "--offline".into(),
            "--target-dir".into(),
            cold_target.display().to_string(),
            "--message-format=json".into(),
        ];
        let (code, wall_ms, crates, targets) = run_cargo_json(proto_dir, &args)?;
        rows.push(ScalingRow {
            scenario: "cold_cached_deps".into(),
            iteration: 1,
            exit_code: code,
            wall_ms,
            crates_rebuilt_count: crates.len(),
            crates_rebuilt: crates.join(";"),
            targets_rebuilt_count: targets,
            cmd: "cargo test --workspace --no-run --offline".into(),
        });
    }

    // Ensure main prototype/target is warm across all workspace tests before timed incremental runs
    let warm_args = vec![
        "test".into(),
        "--workspace".into(),
        "--no-run".into(),
        "--offline".into(),
    ];
    let _ = run_cargo_json(proto_dir, &warm_args)?;

    // 2. Warm no-op (3 rounds)
    for i in 1..=rounds {
        let args = vec![
            "test".into(),
            "--workspace".into(),
            "--no-run".into(),
            "--offline".into(),
            "--message-format=json".into(),
        ];
        let (code, wall_ms, crates, targets) = run_cargo_json(proto_dir, &args)?;
        rows.push(ScalingRow {
            scenario: "warm_noop".into(),
            iteration: i,
            exit_code: code,
            wall_ms,
            crates_rebuilt_count: crates.len(),
            crates_rebuilt: crates.join(";"),
            targets_rebuilt_count: targets,
            cmd: "cargo test --workspace --no-run".into(),
        });
    }

    // Prime check cache once, then measure warm check after leaf edit
    let _ = run_cargo_json(
        proto_dir,
        &["check".into(), "--workspace".into(), "--offline".into()],
    )?;
    let prim_path = proto_dir.join("crates/reze-geom/src/primitives.rs");
    let ktest_path = proto_dir.join("crates/reze-geom/tests/kernel_tests.rs");
    let ops_path = proto_dir.join("crates/reze-ops/src/geom_op.rs");
    let stest_path = proto_dir.join("crates/reze-scene/tests/scene_tests.rs");
    let proto_path = proto_dir.join("crates/reze-protocol/src/protocol.rs");
    let id_path = proto_dir.join("crates/reze-id/src/units.rs");
    let types_path = proto_dir.join("crates/reze-types/src/mesh.rs");
    let daemon_path = proto_dir.join("crates/reze-daemon/src/main.rs");
    let dtest_path = proto_dir.join("crates/reze-daemon/tests/daemon_tests.rs");

    // 3. cargo check --workspace after leaf edit (reze-geom)
    for i in 1..=rounds {
        seq += 1;
        let g = FileRestoreGuard::new(prim_path.clone())?;
        let orig = g.orig_text()?;
        let mutated = replace_once(
            &orig,
            "let segs = segs.max(3);",
            &format!("let segs = segs.max({seq});"),
            "primitives.rs",
        )?;
        g.write_str(&mutated)?;
        let args = vec![
            "check".into(),
            "--workspace".into(),
            "--offline".into(),
            "--message-format=json".into(),
        ];
        let (code, wall_ms, crates, targets) = run_cargo_json(proto_dir, &args)?;
        g.restore()?;
        rows.push(ScalingRow {
            scenario: "check_leaf_edit".into(),
            iteration: i,
            exit_code: code,
            wall_ms,
            crates_rebuilt_count: crates.len(),
            crates_rebuilt: crates.join(";"),
            targets_rebuilt_count: targets,
            cmd: "cargo check --workspace (leaf edit reze-geom)".into(),
        });
    }

    // Re-warm kernel_tests before leaf edit test runs
    let _ = run_cargo_json(
        proto_dir,
        &[
            "test".into(),
            "-p".into(),
            "reze-geom".into(),
            "--test".into(),
            "kernel_tests".into(),
            "test_cone_min_segs".into(),
            "--offline".into(),
        ],
    )?;

    // 4. Leaf edit (reze-geom) -> focused kernel_tests
    for i in 1..=rounds {
        seq += 1;
        let g_src = FileRestoreGuard::new(prim_path.clone())?;
        let g_tst = FileRestoreGuard::new(ktest_path.clone())?;
        let m_src = replace_once(
            &g_src.orig_text()?,
            "let segs = segs.max(3);",
            &format!("let segs = segs.max({seq});"),
            "primitives.rs",
        )?;
        let m_tst = replace_once(
            &g_tst.orig_text()?,
            "assert_eq!(mesh.indices.len(), 12);",
            &format!("assert_eq!(mesh.indices.len(), 4 * {seq});"),
            "kernel_tests.rs",
        )?;
        g_src.write_str(&m_src)?;
        g_tst.write_str(&m_tst)?;
        let args = vec![
            "test".into(),
            "-p".into(),
            "reze-geom".into(),
            "--test".into(),
            "kernel_tests".into(),
            "test_cone_min_segs".into(),
            "--offline".into(),
            "--message-format=json".into(),
        ];
        let (code, wall_ms, crates, targets) = run_cargo_json(proto_dir, &args)?;
        g_src.restore()?;
        g_tst.restore()?;
        rows.push(ScalingRow {
            scenario: "leaf_edit_focused_test".into(),
            iteration: i,
            exit_code: code,
            wall_ms,
            crates_rebuilt_count: crates.len(),
            crates_rebuilt: crates.join(";"),
            targets_rebuilt_count: targets,
            cmd: "cargo test -p reze-geom --test kernel_tests test_cone_min_segs".into(),
        });
    }

    // 5. Split Proof A: edit reze-ops -> cargo test -p reze-scene --test scene_tests
    let _ = run_cargo_json(
        proto_dir,
        &[
            "test".into(),
            "-p".into(),
            "reze-scene".into(),
            "--test".into(),
            "scene_tests".into(),
            "test_default_segs_radial_via_json".into(),
            "--offline".into(),
        ],
    )?;
    for i in 1..=rounds {
        seq += 1;
        let g_src = FileRestoreGuard::new(ops_path.clone())?;
        let g_tst = FileRestoreGuard::new(stest_path.clone())?;
        let m_src = replace_once(
            &g_src.orig_text()?,
            "fn default_segs_radial() -> u32 {\n    24\n}",
            &format!("fn default_segs_radial() -> u32 {{\n    {seq}\n}}"),
            "geom_op.rs",
        ).or_else(|_| replace_once(
            &g_src.orig_text()?,
            "fn default_segs_radial() -> u32 {\r\n    24\r\n}",
            &format!("fn default_segs_radial() -> u32 {{\r\n    {seq}\r\n}}"),
            "geom_op.rs",
        ))?;
        let m_tst = replace_once(
            &g_tst.orig_text()?,
            "assert_eq!(tris, 96);",
            &format!("assert_eq!(tris, 4 * {seq});"),
            "scene_tests.rs",
        )?;
        g_src.write_str(&m_src)?;
        g_tst.write_str(&m_tst)?;
        let args = vec![
            "test".into(),
            "-p".into(),
            "reze-scene".into(),
            "--test".into(),
            "scene_tests".into(),
            "test_default_segs_radial_via_json".into(),
            "--offline".into(),
            "--message-format=json".into(),
        ];
        let (code, wall_ms, crates, targets) = run_cargo_json(proto_dir, &args)?;
        g_src.restore()?;
        g_tst.restore()?;
        rows.push(ScalingRow {
            scenario: "ops_edit_scene_tests".into(),
            iteration: i,
            exit_code: code,
            wall_ms,
            crates_rebuilt_count: crates.len(),
            crates_rebuilt: crates.join(";"),
            targets_rebuilt_count: targets,
            cmd: "cargo test -p reze-scene --test scene_tests test_default_segs_radial_via_json".into(),
        });
    }

    // 6. Split Proof B: edit reze-protocol -> cargo test -p reze-daemon --test daemon_tests (expect ONLY 3 crates!)
    let _ = run_cargo_json(
        proto_dir,
        &[
            "test".into(),
            "-p".into(),
            "reze-daemon".into(),
            "--test".into(),
            "daemon_tests".into(),
            "--offline".into(),
        ],
    )?;
    for i in 1..=rounds {
        seq += 1;
        let g_src = FileRestoreGuard::new(proto_path.clone())?;
        let m_src = replace_once(
            &g_src.orig_text()?,
            r#"RezeError::parse(format!("malformed JSON: {e}"))"#,
            &format!(r#"RezeError::parse(format!("malformed JSON (r{seq}): {{e}}"))"#),
            "protocol.rs",
        )?;
        g_src.write_str(&m_src)?;
        let args = vec![
            "test".into(),
            "-p".into(),
            "reze-daemon".into(),
            "--test".into(),
            "daemon_tests".into(),
            "--offline".into(),
            "--message-format=json".into(),
        ];
        let (code, wall_ms, crates, targets) = run_cargo_json(proto_dir, &args)?;
        g_src.restore()?;
        rows.push(ScalingRow {
            scenario: "protocol_edit_daemon_tests".into(),
            iteration: i,
            exit_code: code,
            wall_ms,
            crates_rebuilt_count: crates.len(),
            crates_rebuilt: crates.join(";"),
            targets_rebuilt_count: targets,
            cmd: "cargo test -p reze-daemon --test daemon_tests".into(),
        });
    }

    // 7. Split Proof C: edit reze-types (mesh.rs) -> workspace check & scene_tests (reze-uv & reze-batch untouched!)
    let _ = run_cargo_json(
        proto_dir,
        &[
            "test".into(),
            "-p".into(),
            "reze-scene".into(),
            "--test".into(),
            "scene_tests".into(),
            "test_default_segs_radial_via_json".into(),
            "--offline".into(),
        ],
    )?;
    for i in 1..=rounds {
        seq += 1;
        let g_src = FileRestoreGuard::new(types_path.clone())?;
        let m_src = replace_once(
            &g_src.orig_text()?,
            r#"RezeError::geom(format!(
                "closed mesh must have positive signed volume, got {}","#,
            &format!(
                r#"RezeError::geom(format!(
                "closed mesh must have positive signed volume (r{seq}), got {{}}","#
            ),
            "reze-types/src/mesh.rs",
        )
        .or_else(|_| {
            replace_once(
                &g_src.orig_text()?,
                "\"closed mesh must have positive signed volume, got {}\"",
                &format!("\"closed mesh must have positive signed volume (r{seq}), got {{}}\""),
                "reze-types/src/mesh.rs",
            )
        })?;
        g_src.write_str(&m_src)?;
        let args = vec![
            "check".into(),
            "--workspace".into(),
            "--offline".into(),
            "--message-format=json".into(),
        ];
        let (code, wall_ms, crates, targets) = run_cargo_json(proto_dir, &args)?;
        g_src.restore()?;
        rows.push(ScalingRow {
            scenario: "types_edit_workspace_check".into(),
            iteration: i,
            exit_code: code,
            wall_ms,
            crates_rebuilt_count: crates.len(),
            crates_rebuilt: crates.join(";"),
            targets_rebuilt_count: targets,
            cmd: "cargo check --workspace (edit reze-types)".into(),
        });
    }

    // 7b. Full-fanout control: edit reze-id (units.rs) -> cargo check --workspace
    let _ = run_cargo_json(proto_dir, &["check".into(), "--workspace".into(), "--offline".into()])?;
    for i in 1..=rounds {
        seq += 1;
        let g_src = FileRestoreGuard::new(id_path.clone())?;
        let m_src = replace_once(
            &g_src.orig_text()?,
            r#"RezeError::parse("empty unit value")"#,
            &format!(r#"RezeError::parse("empty unit value r{seq}")"#),
            "reze-id/src/units.rs",
        )?;
        g_src.write_str(&m_src)?;
        let args = vec![
            "check".into(),
            "--workspace".into(),
            "--offline".into(),
            "--message-format=json".into(),
        ];
        let (code, wall_ms, crates, targets) = run_cargo_json(proto_dir, &args)?;
        g_src.restore()?;
        rows.push(ScalingRow {
            scenario: "id_edit_workspace_check".into(),
            iteration: i,
            exit_code: code,
            wall_ms,
            crates_rebuilt_count: crates.len(),
            crates_rebuilt: crates.join(";"),
            targets_rebuilt_count: targets,
            cmd: "cargo check --workspace (edit reze-id)".into(),
        });
    }

    // 7c. Split Proof D: edit reze-ops -> cargo check --workspace
    let _ = run_cargo_json(proto_dir, &["check".into(), "--workspace".into(), "--offline".into()])?;
    for i in 1..=rounds {
        seq += 1;
        let g_src = FileRestoreGuard::new(ops_path.clone())?;
        let m_src = replace_once(
            &g_src.orig_text()?,
            "fn default_segs_radial() -> u32 {\n    24\n}",
            &format!("fn default_segs_radial() -> u32 {{\n    {seq}\n}}"),
            "geom_op.rs",
        ).or_else(|_| replace_once(
            &g_src.orig_text()?,
            "fn default_segs_radial() -> u32 {\r\n    24\r\n}",
            &format!("fn default_segs_radial() -> u32 {{\r\n    {seq}\r\n}}"),
            "geom_op.rs",
        ))?;
        g_src.write_str(&m_src)?;
        let args = vec![
            "check".into(),
            "--workspace".into(),
            "--offline".into(),
            "--message-format=json".into(),
        ];
        let (code, wall_ms, crates, targets) = run_cargo_json(proto_dir, &args)?;
        g_src.restore()?;
        rows.push(ScalingRow {
            scenario: "ops_edit_workspace_check".into(),
            iteration: i,
            exit_code: code,
            wall_ms,
            crates_rebuilt_count: crates.len(),
            crates_rebuilt: crates.join(";"),
            targets_rebuilt_count: targets,
            cmd: "cargo check --workspace (edit reze-ops)".into(),
        });
    }

    // 7d. Split Proof E: edit reze-protocol -> cargo check --workspace
    let _ = run_cargo_json(proto_dir, &["check".into(), "--workspace".into(), "--offline".into()])?;
    for i in 1..=rounds {
        seq += 1;
        let g_src = FileRestoreGuard::new(proto_path.clone())?;
        let m_src = replace_once(
            &g_src.orig_text()?,
            r#"RezeError::parse(format!("malformed JSON: {e}"))"#,
            &format!(r#"RezeError::parse(format!("malformed JSON (r{seq}): {{e}}"))"#),
            "protocol.rs",
        )?;
        g_src.write_str(&m_src)?;
        let args = vec![
            "check".into(),
            "--workspace".into(),
            "--offline".into(),
            "--message-format=json".into(),
        ];
        let (code, wall_ms, crates, targets) = run_cargo_json(proto_dir, &args)?;
        g_src.restore()?;
        rows.push(ScalingRow {
            scenario: "protocol_edit_workspace_check".into(),
            iteration: i,
            exit_code: code,
            wall_ms,
            crates_rebuilt_count: crates.len(),
            crates_rebuilt: crates.join(";"),
            targets_rebuilt_count: targets,
            cmd: "cargo check --workspace (edit reze-protocol)".into(),
        });
    }

    // 8. Relink-only edit (reze-daemon/src/main.rs -> daemon_tests)
    let _ = run_cargo_json(
        proto_dir,
        &[
            "test".into(),
            "-p".into(),
            "reze-daemon".into(),
            "--test".into(),
            "daemon_tests".into(),
            "test_cli_help_and_unknown_subcommand".into(),
            "--offline".into(),
        ],
    )?;
    for i in 1..=rounds {
        seq += 1;
        let g_src = FileRestoreGuard::new(daemon_path.clone())?;
        let g_tst = FileRestoreGuard::new(dtest_path.clone())?;
        let m_src = replace_once(
            &g_src.orig_text()?,
            r#""reze CLI / headless JSONL daemon\n\"#,
            &format!(r#""reze CLI / headless JSONL daemon v{seq}\n\"#),
            "reze-daemon/src/main.rs",
        )?;
        let m_tst = replace_once(
            &g_tst.orig_text()?,
            "assert!(help.status.success());",
            &format!(r#"assert!(help.status.success() && String::from_utf8_lossy(&help.stderr).contains("v{seq}"));"#),
            "daemon_tests.rs",
        )?;
        g_src.write_str(&m_src)?;
        g_tst.write_str(&m_tst)?;
        let args = vec![
            "test".into(),
            "-p".into(),
            "reze-daemon".into(),
            "--test".into(),
            "daemon_tests".into(),
            "test_cli_help_and_unknown_subcommand".into(),
            "--offline".into(),
            "--message-format=json".into(),
        ];
        let (code, wall_ms, crates, targets) = run_cargo_json(proto_dir, &args)?;
        g_src.restore()?;
        g_tst.restore()?;
        rows.push(ScalingRow {
            scenario: "relink_only_edit".into(),
            iteration: i,
            exit_code: code,
            wall_ms,
            crates_rebuilt_count: crates.len(),
            crates_rebuilt: crates.join(";"),
            targets_rebuilt_count: targets,
            cmd: "cargo test -p reze-daemon --test daemon_tests test_cli_help_and_unknown_subcommand".into(),
        });
    }

    // Re-warm target cleanly after mutations are reverted
    let _ = run_cargo_json(proto_dir, &warm_args)?;

    let mut f = File::create(csv_out)
        .map_err(|e| format!("failed creating '{}': {e}", csv_out.display()))?;
    writeln!(
        f,
        "scenario,iteration,exit_code,wall_ms,crates_rebuilt_count,crates_rebuilt,targets_rebuilt_count,cmd"
    )
    .map_err(|e| e.to_string())?;
    for r in &rows {
        writeln!(
            f,
            "{},{},{},{:.2},{},\"{}\",{},\"{}\"",
            r.scenario,
            r.iteration,
            r.exit_code,
            r.wall_ms,
            r.crates_rebuilt_count,
            r.crates_rebuilt,
            r.targets_rebuilt_count,
            r.cmd.replace('"', "'")
        )
        .map_err(|e| e.to_string())?;
    }

    println!(
        "{}",
        serde_json::json!({
            "ok": true,
            "rows": rows.len(),
            "csv": csv_out.display().to_string(),
        })
    );
    Ok(())
}
