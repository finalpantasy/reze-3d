use crate::compiler::WatchCompilerConfig;
use crate::pipeline::{WatchPipeline, WatchRoundReport};
use crate::watcher::{FileRestoreGuard, FileWatcher};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchBenchRow {
    pub round: usize,
    pub kind: String,
    pub twist_rate: String,
    pub early_cutoff: String,
    pub watch_detect_ms: f64,
    pub salsa_check_ms: f64,
    pub hash_check_ms: f64,
    pub compile_ms: f64,
    pub shadow_copy_ms: f64,
    pub load_library_w_ms: f64,
    pub validate_ms: f64,
    pub reload_total_ms: f64,
    pub deform_100k_ms: f64,
    pub render_pbr_ms: f64,
    pub total_save_to_frame_ms: f64,
    pub param_tag: u64,
    pub png_bytes: u64,
    pub frame_sha256: String,
}

fn expected_param_tag(twist_rate: f32) -> u64 {
    let a = twist_rate.to_bits() as u64;
    let b = 0.045_f32.to_bits() as u64;
    let c = 3.00_f32.to_bits() as u64;
    a ^ b.rotate_left(21) ^ c.rotate_left(42)
}

fn replace_twist_rate(orig: &str, new_val: &str) -> Result<String, String> {
    let marker = "const LIVE_TWIST_RATE: f32 = ";
    let idx = orig
        .find(marker)
        .ok_or_else(|| "LIVE_TWIST_RATE marker not found".to_string())?;
    let val_start = idx + marker.len();
    let end_rel = orig[val_start..]
        .find(';')
        .ok_or_else(|| "LIVE_TWIST_RATE terminator not found".to_string())?;
    let mut out = String::with_capacity(orig.len() + 16);
    out.push_str(&orig[..val_start]);
    out.push_str(new_val);
    out.push_str(&orig[val_start + end_rel..]);
    Ok(out)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

pub fn default_wave5_dir(proto_dir: &Path) -> PathBuf {
    proto_dir
        .parent()
        .unwrap_or(proto_dir)
        .join("benchmarks")
        .join("wave5_compile")
}

pub fn run_watch_bench(
    cfg: &WatchCompilerConfig,
    rounds: usize,
    cutoff_rounds: usize,
    width: u32,
    height: u32,
    csv_out: &Path,
    reze_exe: Option<&Path>,
) -> Result<(), String> {
    if rounds == 0 {
        return Err("rounds must be >= 1".to_string());
    }
    if let Some(parent) = csv_out.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating '{}': {e}", parent.display()))?;
    }

    let frame_path = csv_out
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("reze_watch_latest_frame.png");

    let src_path = cfg.kernel_src_path();
    let guard = FileRestoreGuard::new(src_path.clone())?;
    let orig_src = guard.orig_text()?;

    let mut pipeline = WatchPipeline::start(cfg.clone(), reze_exe, frame_path.clone(), width, height)?;
    let watcher = FileWatcher::start(&src_path)?;

    // Warmup 1 round through real watcher -> compile -> reload -> deform -> render
    guard.write_str(&replace_twist_rate(&orig_src, "0.40")?)?;
    let warm_save = Instant::now();
    let warm_ev = watcher
        .wait_event(Duration::from_secs(5), Duration::from_millis(0))
        .ok_or("timed out waiting for warmup watch event")?;
    let warm_rep = pipeline.process_save(warm_save, warm_ev.detected_at)?;
    if warm_rep.used_fallback {
        return Err("warmup unexpectedly triggered Cargo fallback".to_string());
    }

    let mut rows = Vec::with_capacity(rounds + cutoff_rounds);

    for i in 1..=rounds {
        pipeline.reset_sculpt_mesh()?;
        let rate_f: f32 = 0.50 + (i as f32) * 0.01;
        let rate_s = format!("{rate_f:.2}");
        let parsed: f32 = rate_s.parse().map_err(|e| format!("{e}"))?;
        let exp_tag = expected_param_tag(parsed);
        let mutated = replace_twist_rate(&orig_src, &rate_s)?;

        let t_save = Instant::now();
        guard.write_str(&mutated)?;
        let ev = watcher
            .wait_event(Duration::from_secs(5), Duration::from_millis(0))
            .ok_or_else(|| format!("round {i}: timed out waiting for OS watch event"))?;
        let rep = pipeline.process_save(t_save, ev.detected_at)?;

        if rep.used_fallback {
            return Err(format!("round {i}: unexpected Cargo fallback"));
        }
        if rep.early_cutoff.is_some() {
            return Err(format!("round {i}: unexpected early cutoff: {:?}", rep.early_cutoff));
        }
        if rep.param_tag != Some(exp_tag) {
            return Err(format!(
                "round {i}: param_tag mismatch: expected {exp_tag}, got {:?}",
                rep.param_tag
            ));
        }
        if rep.png_bytes < 1024 {
            return Err(format!("round {i}: rendered PNG too small ({} B)", rep.png_bytes));
        }

        rows.push(WatchBenchRow {
            round: i,
            kind: "live_edit".to_string(),
            twist_rate: rate_s,
            early_cutoff: "none".to_string(),
            watch_detect_ms: rep.watch_detect_ms,
            salsa_check_ms: rep.salsa_check_ms,
            hash_check_ms: rep.hash_check_ms,
            compile_ms: rep.compile_ms,
            shadow_copy_ms: rep.shadow_copy_ms,
            load_library_w_ms: rep.load_library_w_ms,
            validate_ms: rep.validate_ms,
            reload_total_ms: rep.reload_total_ms,
            deform_100k_ms: rep.deform_100k_ms,
            render_pbr_ms: rep.render_pbr_ms,
            total_save_to_frame_ms: rep.total_save_to_frame_ms,
            param_tag: rep.param_tag.unwrap_or(0),
            png_bytes: rep.png_bytes,
            frame_sha256: rep.frame_sha256.unwrap_or_default(),
        });
    }

    // Salsa early-cutoff rounds (alternating comment-only & whitespace-only saves on last rate)
    let base_rate = format!("{:.2}", 0.50 + (rounds as f32) * 0.01);
    let base_mut = replace_twist_rate(&orig_src, &base_rate)?;
    for j in 1..=cutoff_rounds {
        let edited = if j % 2 == 1 {
            format!("// Salsa early-cutoff comment save round {j}\n{base_mut}")
        } else {
            let spaces = " ".repeat((j % 4) + 2);
            base_mut.replace(
                "const LIVE_TWIST_RATE: f32 =",
                &format!("const{spaces}LIVE_TWIST_RATE : f32 ="),
            )
        };
        let t_save = Instant::now();
        guard.write_str(&edited)?;
        let ev = watcher
            .wait_event(Duration::from_secs(5), Duration::from_millis(0))
            .ok_or_else(|| format!("cutoff round {j}: timed out waiting for OS watch event"))?;
        let rep = pipeline.process_save(t_save, ev.detected_at)?;
        if rep.early_cutoff.as_deref() != Some("comment_or_whitespace_only") {
            return Err(format!(
                "cutoff round {j}: expected comment_or_whitespace_only, got {:?}",
                rep.early_cutoff
            ));
        }
        rows.push(WatchBenchRow {
            round: rounds + j,
            kind: "salsa_early_cutoff".to_string(),
            twist_rate: base_rate.clone(),
            early_cutoff: rep.early_cutoff.unwrap_or_default(),
            watch_detect_ms: rep.watch_detect_ms,
            salsa_check_ms: rep.salsa_check_ms,
            hash_check_ms: rep.hash_check_ms,
            compile_ms: rep.compile_ms,
            shadow_copy_ms: rep.shadow_copy_ms,
            load_library_w_ms: rep.load_library_w_ms,
            validate_ms: rep.validate_ms,
            reload_total_ms: rep.reload_total_ms,
            deform_100k_ms: rep.deform_100k_ms,
            render_pbr_ms: rep.render_pbr_ms,
            total_save_to_frame_ms: rep.total_save_to_frame_ms,
            param_tag: rep.param_tag.unwrap_or(0),
            png_bytes: rep.png_bytes,
            frame_sha256: rep.frame_sha256.unwrap_or_default(),
        });
    }

    drop(watcher);
    guard.restore()?;
    let tri_count = pipeline.tri_count;
    let salsa_stats = pipeline.salsa_stats().clone();
    let exit_code = pipeline.shutdown()?;

    let mut f = File::create(csv_out)
        .map_err(|e| format!("failed creating '{}': {e}", csv_out.display()))?;
    writeln!(
        f,
        "round,kind,twist_rate,early_cutoff,watch_detect_ms,salsa_check_ms,hash_check_ms,compile_ms,shadow_copy_ms,load_library_w_ms,validate_ms,reload_total_ms,deform_100k_ms,render_pbr_ms,total_save_to_frame_ms,param_tag,png_bytes,frame_sha256"
    )
    .map_err(|e| e.to_string())?;
    for r in &rows {
        writeln!(
            f,
            "{},{},{},{},{:.3},{:.3},{:.3},{:.3},{:.3},{:.3},{:.4},{:.3},{:.3},{:.3},{:.3},{},{},{}",
            r.round,
            r.kind,
            r.twist_rate,
            r.early_cutoff,
            r.watch_detect_ms,
            r.salsa_check_ms,
            r.hash_check_ms,
            r.compile_ms,
            r.shadow_copy_ms,
            r.load_library_w_ms,
            r.validate_ms,
            r.reload_total_ms,
            r.deform_100k_ms,
            r.render_pbr_ms,
            r.total_save_to_frame_ms,
            r.param_tag,
            r.png_bytes,
            r.frame_sha256
        )
        .map_err(|e| e.to_string())?;
    }

    let live_rows: Vec<&WatchBenchRow> = rows.iter().filter(|r| r.kind == "live_edit").collect();
    let cutoff_rows: Vec<&WatchBenchRow> =
        rows.iter().filter(|r| r.kind == "salsa_early_cutoff").collect();

    let mut live_tot: Vec<f64> = live_rows.iter().map(|r| r.total_save_to_frame_ms).collect();
    let mut live_comp: Vec<f64> = live_rows.iter().map(|r| r.compile_ms).collect();
    let mut live_def: Vec<f64> = live_rows.iter().map(|r| r.deform_100k_ms).collect();
    let mut live_ren: Vec<f64> = live_rows.iter().map(|r| r.render_pbr_ms).collect();
    let mut live_det: Vec<f64> = live_rows.iter().map(|r| r.watch_detect_ms).collect();
    let mut cut_tot: Vec<f64> = cutoff_rows.iter().map(|r| r.total_save_to_frame_ms).collect();
    for v in [
        &mut live_tot,
        &mut live_comp,
        &mut live_def,
        &mut live_ren,
        &mut live_det,
        &mut cut_tot,
    ] {
        v.sort_by(|a, b| a.total_cmp(b));
    }

    let under_110 = live_rows
        .iter()
        .filter(|r| r.total_save_to_frame_ms < 110.0)
        .count();

    let summary = serde_json::json!({
        "ok": true,
        "watcher_backend": FileWatcher::backend_name(),
        "rounds": rounds,
        "cutoff_rounds": cutoff_rounds,
        "resolution": format!("{width}x{height}"),
        "tri_count": tri_count,
        "csv": csv_out.display().to_string(),
        "latest_frame": frame_path.display().to_string(),
        "daemon_exit_code": exit_code,
        "watch_detect_median_ms": percentile(&live_det, 0.50),
        "compile_median_ms": percentile(&live_comp, 0.50),
        "deform_100k_median_ms": percentile(&live_def, 0.50),
        "render_pbr_median_ms": percentile(&live_ren, 0.50),
        "total_save_to_frame_min_ms": live_tot.first().copied().unwrap_or(0.0),
        "total_save_to_frame_median_ms": percentile(&live_tot, 0.50),
        "total_save_to_frame_p95_ms": percentile(&live_tot, 0.95),
        "total_save_to_frame_max_ms": live_tot.last().copied().unwrap_or(0.0),
        "rounds_under_110ms": under_110,
        "early_cutoff_median_ms": percentile(&cut_tot, 0.50),
        "early_cutoff_p95_ms": percentile(&cut_tot, 0.95),
        "salsa_stats": salsa_stats,
    });
    println!("{}", serde_json::to_string_pretty(&summary).unwrap_or_default());
    Ok(())
}

pub fn run_live_watch_loop(
    cfg: &WatchCompilerConfig,
    width: u32,
    height: u32,
    frame_out: &Path,
    max_events: Option<usize>,
    reze_exe: Option<&Path>,
) -> Result<(), String> {
    let src_path = cfg.kernel_src_path();
    let mut pipeline = WatchPipeline::start(cfg.clone(), reze_exe, frame_out.to_path_buf(), width, height)?;
    pipeline.seed_source_from_disk()?;
    let watcher = FileWatcher::start(&src_path)?;

    eprintln!(
        "reze-watch active ({}) on {} -> {}x{} PBR {}",
        FileWatcher::backend_name(),
        src_path.display(),
        width,
        height,
        frame_out.display()
    );

    let mut count = 0usize;
    loop {
        if let Some(limit) = max_events {
            if count >= limit {
                break;
            }
        }
        let Some(ev) = watcher.wait_event(Duration::from_secs(60), Duration::from_millis(2)) else {
            continue;
        };
        let rep: WatchRoundReport = pipeline.process_save(ev.detected_at, ev.detected_at)?;
        count += 1;
        println!("{}", serde_json::to_string(&rep).unwrap_or_default());
    }

    drop(watcher);
    let _ = pipeline.shutdown()?;
    Ok(())
}
