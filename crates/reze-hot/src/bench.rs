use crate::hash::{sha256_file_opt, FileRestoreGuard};
use crate::recipe::{
    probe, HotConfig, KernelBackend, LinkerKind, PersistentDaemonClient, PersistentHotSession,
    RebuildReport,
};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchRow {
    pub round: usize,
    pub twist_rate_cargo: String,
    pub cargo_build_ms: f64,
    pub cargo_reload_ms: f64,
    pub cargo_sculpt_ms: f64,
    pub cargo_e2e_ms: f64,
    pub cargo_param_tag: u64,
    pub twist_rate_hot: String,
    pub hot_rebuild_ms: f64,
    pub hot_hash_ms: f64,
    pub hot_rustc_ms: f64,
    pub hot_shadow_copy_ms: f64,
    pub hot_load_ms: f64,
    pub hot_validate_ms: f64,
    pub hot_reload_ms: f64,
    pub hot_sculpt_ms: f64,
    pub hot_e2e_ms: f64,
    pub hot_param_tag: u64,
    pub hot_used_fallback: bool,
    pub speedup_e2e: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct V3FloorRow {
    pub arm: String,
    pub round: usize,
    pub twist_rate: String,
    pub hash_check_ms: f64,
    pub compile_ms: f64,
    pub shadow_copy_ms: f64,
    pub load_ms: f64,
    pub validate_ms: f64,
    pub reload_total_ms: f64,
    pub kernel_run_ms: f64,
    pub e2e_ms: f64,
    pub param_tag: u64,
    pub dll_bytes: u64,
    pub used_fallback: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FallbackStep {
    pub step: String,
    pub used_fallback: bool,
    pub fallback_reason: Option<String>,
    pub total_ms: f64,
    pub param_tag: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FallbackProof {
    pub ok: bool,
    pub crate_name: String,
    pub backend: String,
    pub cargo_toml_orig_sha256: String,
    pub cargo_toml_restored_sha256: String,
    pub steps: Vec<FallbackStep>,
}

fn expected_param_tag(twist_rate: f32) -> u64 {
    let a = twist_rate.to_bits() as u64;
    let b = 0.045_f32.to_bits() as u64;
    let c = 3.00_f32.to_bits() as u64;
    a ^ b.rotate_left(21) ^ c.rotate_left(42)
}

fn replace_twist_rate(orig: &str, new_val: &str, suffix: &str) -> Result<String, String> {
    let marker_rust = "const LIVE_TWIST_RATE: f32 = ";
    let marker_cpp = "static const float LIVE_TWIST_RATE = ";
    let marker_odin = "LIVE_TWIST_RATE : f32 : ";
    let (m_start, m_len, end_char) = if let Some(idx) = orig.find(marker_rust) {
        (idx, marker_rust.len(), ';')
    } else if let Some(idx) = orig.find(marker_cpp) {
        (idx, marker_cpp.len(), ';')
    } else if let Some(idx) = orig.find(marker_odin) {
        (idx, marker_odin.len(), '\n')
    } else {
        return Err("LIVE_TWIST_RATE marker not found".to_string());
    };
    let val_start = m_start + m_len;
    let end_rel = orig[val_start..]
        .find(end_char)
        .ok_or_else(|| "LIVE_TWIST_RATE terminator not found".to_string())?;
    let mut out = String::with_capacity(orig.len() + 16);
    out.push_str(&orig[..val_start]);
    out.push_str(new_val);
    out.push_str(suffix);
    out.push_str(&orig[val_start + end_rel..]);
    Ok(out)
}

struct DaemonProc {
    child: std::process::Child,
    stdin: BufWriter<std::process::ChildStdin>,
    stdout: BufReader<std::process::ChildStdout>,
}

impl DaemonProc {
    fn spawn(reze_exe: &Path) -> Result<Self, String> {
        let mut child = Command::new(reze_exe)
            .arg("serve")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("failed spawning '{}': {e}", reze_exe.display()))?;
        let stdin = BufWriter::new(child.stdin.take().ok_or("missing child stdin")?);
        let stdout = BufReader::new(child.stdout.take().ok_or("missing child stdout")?);
        Ok(Self {
            child,
            stdin,
            stdout,
        })
    }

    fn send_op(&mut self, json_line: &str) -> Result<serde_json::Value, String> {
        writeln!(self.stdin, "{json_line}").map_err(|e| format!("daemon write error: {e}"))?;
        self.stdin
            .flush()
            .map_err(|e| format!("daemon flush error: {e}"))?;
        let mut resp = String::new();
        let n = self
            .stdout
            .read_line(&mut resp)
            .map_err(|e| format!("daemon read error: {e}"))?;
        if n == 0 {
            return Err("reze serve unexpected EOF".to_string());
        }
        let val: serde_json::Value = serde_json::from_str(resp.trim())
            .map_err(|e| format!("daemon JSON parse error '{resp}': {e}"))?;
        if val.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            return Err(format!("reze serve op failed: {resp}"));
        }
        Ok(val)
    }
}

impl Drop for DaemonProc {
    fn drop(&mut self) {
        let _ = self.stdin.flush();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn run_cargo_cdylib_build(cfg: &HotConfig) -> Result<(), String> {
    // `cargo +nightly` only works where cargo is rustup's own stand-in
    let mut cmd = if cfg.backend == KernelBackend::Cranelift {
        let mut cmd = Command::new("rustup");
        cmd.args(["run", "nightly", "cargo"]);
        cmd
    } else {
        Command::new("cargo")
    };
    cmd.current_dir(&cfg.proto_dir);
    cmd.arg("build")
        .arg("--manifest-path")
        .arg(cfg.proto_dir.join("Cargo.toml"))
        .arg("-p")
        .arg(&cfg.crate_name)
        .arg("--target-dir")
        .arg(&cfg.target_dir);
    if cfg.profile != "dev" && !cfg.profile.is_empty() {
        if cfg.profile == "release" {
            cmd.arg("--release");
        } else {
            cmd.arg("--profile").arg(&cfg.profile);
        }
    }
    cmd.env("SCCACHE_ALLOW_INCREMENTAL", "1")
        .env("CARGO_INCREMENTAL", "1");
    let out = cmd
        .output()
        .map_err(|e| format!("cargo build spawn error: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("cargo build -p {} failed:\n{stderr}", cfg.crate_name));
    }
    Ok(())
}

fn run_reze_hot_cli_rebuild(
    self_exe: &Path,
    cfg: &HotConfig,
) -> Result<RebuildReport, String> {
    let mut cmd = Command::new(self_exe);
    cmd.arg("rebuild")
        .arg("--manifest-dir")
        .arg(&cfg.proto_dir)
        .arg("--target-dir")
        .arg(&cfg.target_dir)
        .arg("--profile")
        .arg(&cfg.profile)
        .arg("--crate")
        .arg(&cfg.crate_name)
        .arg("--backend")
        .arg(cfg.backend.as_str())
        .arg("--linker")
        .arg(cfg.linker.as_str())
        .arg("--json");
    if cfg.no_std {
        cmd.arg("--no-std");
    }
    if cfg.phase_split {
        cmd.arg("--phase-split");
    }
    let out = cmd
        .output()
        .map_err(|e| format!("failed spawning reze-hot rebuild: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        return Err(format!(
            "reze-hot rebuild failed (exit {:?}):\n{stdout}\n{stderr}",
            out.status.code()
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str(stdout.trim())
        .map_err(|e| format!("failed parsing reze-hot rebuild JSON '{stdout}': {e}"))
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

pub fn run_paired_bench(
    cfg: &HotConfig,
    rounds: usize,
    csv_out: &Path,
) -> Result<(), String> {
    if rounds == 0 {
        return Err("rounds must be >= 1".to_string());
    }
    if let Some(parent) = csv_out.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating '{}': {e}", parent.display()))?;
    }

    let reze_exe = cfg.target_dir.join("debug").join(format!("reze{}", std::env::consts::EXE_SUFFIX));
    let mut init_args = vec!["build", "-p", &cfg.crate_name];
    if !reze_exe.exists() {
        init_args.extend(["-p", "reze-daemon"]);
    }
    init_args.push("--target-dir");
    let init_out = Command::new("cargo")
        .current_dir(&cfg.proto_dir)
        .args(&init_args)
        .arg(&cfg.target_dir)
        .env("SCCACHE_ALLOW_INCREMENTAL", "1")
        .env("CARGO_INCREMENTAL", "1")
        .output()
        .map_err(|e| format!("initial cargo build failed: {e}"))?;
    if !init_out.status.success() {
        return Err(format!(
            "initial cargo build failed:\n{}",
            String::from_utf8_lossy(&init_out.stderr)
        ));
    }

    let _ = probe(cfg)?;

    let dll_path = cfg.final_dll_path();
    let self_exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;

    let cdylib_lib = cfg
        .proto_dir
        .join("crates")
        .join(&cfg.crate_name)
        .join("src/lib.rs");
    let guard = FileRestoreGuard::new(cdylib_lib)?;
    let orig_src = guard.orig_text()?;

    let mut daemon = DaemonProc::spawn(&reze_exe)?;
    let _ = daemon.send_op(
        r#"{"op":"create_mesh","id":"sculpt_mesh","closed":true,"recipe":{"op":"sphere","r":1.0,"segs":320}}"#,
    )?;
    let _ = daemon.send_op(
        r#"{"op":"create_node","id":"sculpt_node","mesh_id":"sculpt_mesh"}"#,
    )?;
    let reload_req = serde_json::json!({
        "op": "reload_kernel",
        "cdylib_path": dll_path.display().to_string(),
    })
    .to_string();
    let _ = daemon.send_op(&reload_req)?;

    // Warmup 1 cargo + 1 reze-hot
    guard.write_str(&replace_twist_rate(&orig_src, "0.41", "")?)?;
    run_cargo_cdylib_build(cfg)?;
    let _ = daemon.send_op(&reload_req)?;
    let _ = daemon.send_op(r#"{"op":"apply_kernel_sculpt","mesh_id":"sculpt_mesh"}"#)?;

    guard.write_str(&replace_twist_rate(&orig_src, "0.42", "")?)?;
    let warm_rep = run_reze_hot_cli_rebuild(&self_exe, cfg)?;
    if warm_rep.used_fallback {
        return Err(format!(
            "warmup reze-hot unexpectedly fell back: {:?}",
            warm_rep.fallback_reason
        ));
    }
    let _ = daemon.send_op(&reload_req)?;
    let _ = daemon.send_op(r#"{"op":"apply_kernel_sculpt","mesh_id":"sculpt_mesh"}"#)?;

    let mut rows = Vec::with_capacity(rounds);
    for i in 1..=rounds {
        let cargo_rate_f: f32 = 0.50 + (i as f32) * 0.01;
        let cargo_rate_s = format!("{cargo_rate_f:.2}");
        let parsed_cargo_rate: f32 = cargo_rate_s.parse().map_err(|e| format!("{e}"))?;
        let expected_cargo_tag = expected_param_tag(parsed_cargo_rate);
        guard.write_str(&replace_twist_rate(&orig_src, &cargo_rate_s, "")?)?;

        let t_ce2e = Instant::now();
        let t_cbuild = Instant::now();
        run_cargo_cdylib_build(cfg)?;
        let cargo_build_ms = t_cbuild.elapsed().as_secs_f64() * 1000.0;

        let t_creload = Instant::now();
        let r_cload = daemon.send_op(&reload_req)?;
        let cargo_reload_ms = t_creload.elapsed().as_secs_f64() * 1000.0;
        let cargo_tag = r_cload["data"]["param_tag"]
            .as_u64()
            .ok_or("missing cargo param_tag")?;
        if cargo_tag != expected_cargo_tag {
            return Err(format!(
                "round {i} cargo param_tag mismatch: expected {expected_cargo_tag}, got {cargo_tag}"
            ));
        }

        let t_csculpt = Instant::now();
        let _ = daemon.send_op(r#"{"op":"apply_kernel_sculpt","mesh_id":"sculpt_mesh"}"#)?;
        let cargo_sculpt_ms = t_csculpt.elapsed().as_secs_f64() * 1000.0;
        let cargo_e2e_ms = t_ce2e.elapsed().as_secs_f64() * 1000.0;

        let hot_rate_f: f32 = 1.50 + (i as f32) * 0.01;
        let hot_rate_s = format!("{hot_rate_f:.2}");
        let parsed_hot_rate: f32 = hot_rate_s.parse().map_err(|e| format!("{e}"))?;
        let expected_hot_tag = expected_param_tag(parsed_hot_rate);
        guard.write_str(&replace_twist_rate(&orig_src, &hot_rate_s, "")?)?;

        let t_he2e = Instant::now();
        let rep = run_reze_hot_cli_rebuild(&self_exe, cfg)?;
        if rep.used_fallback {
            return Err(format!(
                "round {i} reze-hot fell back unexpectedly: {:?}",
                rep.fallback_reason
            ));
        }

        let t_hreload = Instant::now();
        let r_hload = daemon.send_op(&reload_req)?;
        let hot_reload_ms = t_hreload.elapsed().as_secs_f64() * 1000.0;
        let hot_tag = r_hload["data"]["param_tag"]
            .as_u64()
            .ok_or("missing hot param_tag")?;
        if hot_tag != expected_hot_tag {
            return Err(format!(
                "round {i} reze-hot param_tag mismatch: expected {expected_hot_tag}, got {hot_tag}"
            ));
        }

        let t_hsculpt = Instant::now();
        let _ = daemon.send_op(r#"{"op":"apply_kernel_sculpt","mesh_id":"sculpt_mesh"}"#)?;
        let hot_sculpt_ms = t_hsculpt.elapsed().as_secs_f64() * 1000.0;
        let hot_e2e_ms = t_he2e.elapsed().as_secs_f64() * 1000.0;

        rows.push(BenchRow {
            round: i,
            twist_rate_cargo: cargo_rate_s,
            cargo_build_ms,
            cargo_reload_ms,
            cargo_sculpt_ms,
            cargo_e2e_ms,
            cargo_param_tag: cargo_tag,
            twist_rate_hot: hot_rate_s,
            hot_rebuild_ms: rep.total_ms,
            hot_hash_ms: rep.hash_check_ms,
            hot_rustc_ms: rep.rustc_ms,
            hot_shadow_copy_ms: r_hload["data"]["shadow_copy_ms"].as_f64().unwrap_or(0.0),
            hot_load_ms: r_hload["data"]["load_ms"].as_f64().unwrap_or(0.0),
            hot_validate_ms: r_hload["data"]["validate_ms"].as_f64().unwrap_or(0.0),
            hot_reload_ms,
            hot_sculpt_ms,
            hot_e2e_ms,
            hot_param_tag: hot_tag,
            hot_used_fallback: rep.used_fallback,
            speedup_e2e: cargo_e2e_ms / hot_e2e_ms.max(0.001),
        });
    }

    drop(daemon);
    guard.restore()?;

    let mut f = File::create(csv_out)
        .map_err(|e| format!("failed creating '{}': {e}", csv_out.display()))?;
    writeln!(
        f,
        "round,twist_rate_cargo,cargo_build_ms,cargo_reload_ms,cargo_sculpt_ms,cargo_e2e_ms,cargo_param_tag,twist_rate_hot,hot_rebuild_ms,hot_hash_ms,hot_rustc_ms,hot_shadow_copy_ms,hot_load_ms,hot_validate_ms,hot_reload_ms,hot_sculpt_ms,hot_e2e_ms,hot_param_tag,hot_used_fallback,speedup_e2e"
    )
    .map_err(|e| e.to_string())?;
    for r in &rows {
        writeln!(
            f,
            "{},{},{:.2},{:.2},{:.2},{:.2},{},{},{:.2},{:.3},{:.2},{:.3},{:.3},{:.3},{:.2},{:.2},{:.2},{},{},{:.2}",
            r.round,
            r.twist_rate_cargo,
            r.cargo_build_ms,
            r.cargo_reload_ms,
            r.cargo_sculpt_ms,
            r.cargo_e2e_ms,
            r.cargo_param_tag,
            r.twist_rate_hot,
            r.hot_rebuild_ms,
            r.hot_hash_ms,
            r.hot_rustc_ms,
            r.hot_shadow_copy_ms,
            r.hot_load_ms,
            r.hot_validate_ms,
            r.hot_reload_ms,
            r.hot_sculpt_ms,
            r.hot_e2e_ms,
            r.hot_param_tag,
            r.hot_used_fallback,
            r.speedup_e2e
        )
        .map_err(|e| e.to_string())?;
    }

    let mut cargo_e2e: Vec<f64> = rows.iter().map(|r| r.cargo_e2e_ms).collect();
    let mut hot_e2e: Vec<f64> = rows.iter().map(|r| r.hot_e2e_ms).collect();
    let mut hot_rustc: Vec<f64> = rows.iter().map(|r| r.hot_rustc_ms).collect();
    cargo_e2e.sort_by(|a, b| a.total_cmp(b));
    hot_e2e.sort_by(|a, b| a.total_cmp(b));
    hot_rustc.sort_by(|a, b| a.total_cmp(b));

    let summary = serde_json::json!({
        "rounds": rounds,
        "crate": cfg.crate_name,
        "backend": cfg.backend.as_str(),
        "linker": cfg.linker.as_str(),
        "no_std": cfg.no_std,
        "csv": csv_out.display().to_string(),
        "cargo_e2e_median_ms": percentile(&cargo_e2e, 0.50),
        "cargo_e2e_p95_ms": percentile(&cargo_e2e, 0.95),
        "hot_rustc_median_ms": percentile(&hot_rustc, 0.50),
        "hot_e2e_median_ms": percentile(&hot_e2e, 0.50),
        "hot_e2e_p95_ms": percentile(&hot_e2e, 0.95),
        "hot_e2e_min_ms": hot_e2e.first().copied().unwrap_or(0.0),
        "hot_e2e_max_ms": hot_e2e.last().copied().unwrap_or(0.0),
        "median_speedup": percentile(&cargo_e2e, 0.50) / percentile(&hot_e2e, 0.50).max(0.001),
    });
    println!("{}", serde_json::to_string_pretty(&summary).unwrap_or_default());
    Ok(())
}

const CPP_KERNEL_TEMPLATE: &str = r#"#include <cstdint>
#include <cmath>
#include <cstring>

static const uint64_t ABI_MAGIC = 0x4C4E524B455A4552ULL;
static const uint32_t ABI_VERSION = 1;

struct RezeKernelVTable {
    uint64_t abi_magic;
    uint32_t abi_version;
    uint32_t struct_size;
    int32_t (*twist_warp)(float*, size_t, float);
    int32_t (*recompute_normals)(const float*, size_t, const uint32_t*, size_t, float*);
    int32_t (*eval_sdf_displace)(float*, const float*, size_t, float, float);
    int32_t (*apply_live_sculpt_step)(float*, float*, size_t, const uint32_t*, size_t);
    uint64_t (*kernel_param_tag)();
};

static const float LIVE_TWIST_RATE = 0.35f;
static const float LIVE_DISPLACE_AMP = 0.045f;
static const float LIVE_DISPLACE_FREQ = 3.00f;

static int32_t twist_warp_impl(float* pos, size_t vcount, float rate) {
    if (!pos) return -1;
    if (!std::isfinite(rate)) return -4;
    if (vcount == 0) return -2;
    for (size_t i = 0; i < vcount; ++i) {
        float* p = pos + i * 3;
        float x = p[0], y = p[1], z = p[2];
        float th = y * rate;
        float s = std::sin(th), c = std::cos(th);
        p[0] = x * c - z * s;
        p[2] = x * s + z * c;
    }
    return 0;
}

static int32_t recompute_normals_impl(const float* pos, size_t vcount, const uint32_t* idx, size_t icount, float* norm) {
    if (!pos || !idx || !norm) return -1;
    if (vcount == 0 || icount == 0 || icount % 3 != 0) return -2;
    std::memset(norm, 0, vcount * 3 * sizeof(float));
    for (size_t i = 0; i < icount; i += 3) {
        uint32_t i0 = idx[i], i1 = idx[i+1], i2 = idx[i+2];
        if (i0 >= vcount || i1 >= vcount || i2 >= vcount) return -5;
        const float* p0 = pos + i0 * 3;
        const float* p1 = pos + i1 * 3;
        const float* p2 = pos + i2 * 3;
        float e1x = p1[0]-p0[0], e1y = p1[1]-p0[1], e1z = p1[2]-p0[2];
        float e2x = p2[0]-p0[0], e2y = p2[1]-p0[1], e2z = p2[2]-p0[2];
        float fnx = e1y*e2z - e1z*e2y;
        float fny = e1z*e2x - e1x*e2z;
        float fnz = e1x*e2y - e1y*e2x;
        norm[i0*3+0]+=fnx; norm[i0*3+1]+=fny; norm[i0*3+2]+=fnz;
        norm[i1*3+0]+=fnx; norm[i1*3+1]+=fny; norm[i1*3+2]+=fnz;
        norm[i2*3+0]+=fnx; norm[i2*3+1]+=fny; norm[i2*3+2]+=fnz;
    }
    for (size_t i = 0; i < vcount; ++i) {
        float* n = norm + i * 3;
        float l2 = n[0]*n[0] + n[1]*n[1] + n[2]*n[2];
        if (l2 > 1.0e-20f) {
            float inv = 1.0f / std::sqrt(l2);
            n[0]*=inv; n[1]*=inv; n[2]*=inv;
        } else {
            n[0]=0.0f; n[1]=1.0f; n[2]=0.0f;
        }
    }
    return 0;
}

static int32_t eval_sdf_displace_impl(float* pos, const float* norm, size_t vcount, float amp, float freq) {
    if (!pos || !norm) return -1;
    if (!std::isfinite(amp) || !std::isfinite(freq)) return -4;
    if (vcount == 0) return -2;
    for (size_t i = 0; i < vcount; ++i) {
        float* p = pos + i * 3;
        const float* n = norm + i * 3;
        float sdf = std::sin(p[0]*freq) * std::cos(p[1]*freq) + 0.5f * std::sin(p[2]*freq);
        float d = amp * sdf;
        p[0] += n[0]*d; p[1] += n[1]*d; p[2] += n[2]*d;
    }
    return 0;
}

static int32_t apply_live_sculpt_step_impl(float* pos, float* norm, size_t vcount, const uint32_t* idx, size_t icount) {
    int32_t rc = twist_warp_impl(pos, vcount, LIVE_TWIST_RATE);
    if (rc != 0) return rc;
    rc = recompute_normals_impl(pos, vcount, idx, icount, norm);
    if (rc != 0) return rc;
    rc = eval_sdf_displace_impl(pos, norm, vcount, LIVE_DISPLACE_AMP, LIVE_DISPLACE_FREQ);
    if (rc != 0) return rc;
    return recompute_normals_impl(pos, vcount, idx, icount, norm);
}

static uint32_t f32_bits(float v) { uint32_t u; std::memcpy(&u, &v, 4); return u; }
static uint64_t rotl64(uint64_t x, int r) { return (x << r) | (x >> (64 - r)); }
static uint64_t kernel_param_tag_impl() {
    uint64_t a = f32_bits(LIVE_TWIST_RATE);
    uint64_t b = f32_bits(LIVE_DISPLACE_AMP);
    uint64_t c = f32_bits(LIVE_DISPLACE_FREQ);
    return a ^ rotl64(b, 21) ^ rotl64(c, 42);
}

static const RezeKernelVTable VTABLE = {
    ABI_MAGIC, ABI_VERSION, sizeof(RezeKernelVTable),
    twist_warp_impl, recompute_normals_impl, eval_sdf_displace_impl,
    apply_live_sculpt_step_impl, kernel_param_tag_impl
};

extern "C" __declspec(dllexport) const RezeKernelVTable* reze_kernel_vtable() {
    return &VTABLE;
}
"#;

const ODIN_KERNEL_TEMPLATE: &str = r#"package kernel

import "core:math"
import "core:mem"

ABI_MAGIC :: u64(0x4C4E_524B_455A_4552)
ABI_VERSION :: u32(1)

RezeKernelVTable :: struct {
    abi_magic: u64,
    abi_version: u32,
    struct_size: u32,
    twist_warp: proc "c" (positions_xyz: [^]f32, vertex_count: uint, twist_rate: f32) -> i32,
    recompute_normals: proc "c" (positions_xyz: [^]f32, vertex_count: uint, indices: [^]u32, index_count: uint, out_normals_xyz: [^]f32) -> i32,
    eval_sdf_displace: proc "c" (positions_xyz: [^]f32, normals_xyz: [^]f32, vertex_count: uint, amplitude: f32, frequency: f32) -> i32,
    apply_live_sculpt_step: proc "c" (positions_xyz: [^]f32, normals_xyz: [^]f32, vertex_count: uint, indices: [^]u32, index_count: uint) -> i32,
    kernel_param_tag: proc "c" () -> u64,
}

LIVE_TWIST_RATE : f32 : 0.35
LIVE_DISPLACE_AMP : f32 : 0.045
LIVE_DISPLACE_FREQ : f32 : 3.00

twist_warp_impl :: proc "c" (positions_xyz: [^]f32, vertex_count: uint, twist_rate: f32) -> i32 {
    if positions_xyz == nil { return -1 }
    if math.is_nan(twist_rate) || math.is_inf(twist_rate) { return -4 }
    if vertex_count == 0 { return -2 }
    for i: uint = 0; i < vertex_count; i += 1 {
        b := i * 3
        x := positions_xyz[b]
        y := positions_xyz[b + 1]
        z := positions_xyz[b + 2]
        th := y * twist_rate
        s := math.sin(th)
        c := math.cos(th)
        positions_xyz[b] = x * c - z * s
        positions_xyz[b + 2] = x * s + z * c
    }
    return 0
}

recompute_normals_impl :: proc "c" (positions_xyz: [^]f32, vertex_count: uint, indices: [^]u32, index_count: uint, out_normals_xyz: [^]f32) -> i32 {
    if positions_xyz == nil || indices == nil || out_normals_xyz == nil { return -1 }
    if vertex_count == 0 || index_count == 0 || index_count % 3 != 0 { return -2 }
    mem.zero(out_normals_xyz, int(vertex_count * 3 * size_of(f32)))
    for i: uint = 0; i < index_count; i += 3 {
        i0 := uint(indices[i])
        i1 := uint(indices[i + 1])
        i2 := uint(indices[i + 2])
        if i0 >= vertex_count || i1 >= vertex_count || i2 >= vertex_count { return -5 }
        b0 := i0 * 3
        b1 := i1 * 3
        b2 := i2 * 3
        e1x := positions_xyz[b1] - positions_xyz[b0]
        e1y := positions_xyz[b1 + 1] - positions_xyz[b0 + 1]
        e1z := positions_xyz[b1 + 2] - positions_xyz[b0 + 2]
        e2x := positions_xyz[b2] - positions_xyz[b0]
        e2y := positions_xyz[b2 + 1] - positions_xyz[b0 + 1]
        e2z := positions_xyz[b2 + 2] - positions_xyz[b0 + 2]
        fnx := e1y * e2z - e1z * e2y
        fny := e1z * e2x - e1x * e2z
        fnz := e1x * e2y - e1y * e2x
        out_normals_xyz[b0] += fnx; out_normals_xyz[b0 + 1] += fny; out_normals_xyz[b0 + 2] += fnz
        out_normals_xyz[b1] += fnx; out_normals_xyz[b1 + 1] += fny; out_normals_xyz[b1 + 2] += fnz
        out_normals_xyz[b2] += fnx; out_normals_xyz[b2 + 1] += fny; out_normals_xyz[b2 + 2] += fnz
    }
    for i: uint = 0; i < vertex_count; i += 1 {
        b := i * 3
        nx := out_normals_xyz[b]; ny := out_normals_xyz[b + 1]; nz := out_normals_xyz[b + 2]
        l2 := nx*nx + ny*ny + nz*nz
        if l2 > 1.0e-20 {
            inv := 1.0 / math.sqrt(l2)
            out_normals_xyz[b] = nx * inv; out_normals_xyz[b + 1] = ny * inv; out_normals_xyz[b + 2] = nz * inv
        } else {
            out_normals_xyz[b] = 0.0; out_normals_xyz[b + 1] = 1.0; out_normals_xyz[b + 2] = 0.0
        }
    }
    return 0
}

eval_sdf_displace_impl :: proc "c" (positions_xyz: [^]f32, normals_xyz: [^]f32, vertex_count: uint, amplitude: f32, frequency: f32) -> i32 {
    if positions_xyz == nil || normals_xyz == nil { return -1 }
    if math.is_nan(amplitude) || math.is_inf(amplitude) || math.is_nan(frequency) || math.is_inf(frequency) { return -4 }
    if vertex_count == 0 { return -2 }
    for i: uint = 0; i < vertex_count; i += 1 {
        b := i * 3
        sdf := math.sin(positions_xyz[b] * frequency) * math.cos(positions_xyz[b + 1] * frequency) + 0.5 * math.sin(positions_xyz[b + 2] * frequency)
        d := amplitude * sdf
        positions_xyz[b] += normals_xyz[b] * d
        positions_xyz[b + 1] += normals_xyz[b + 1] * d
        positions_xyz[b + 2] += normals_xyz[b + 2] * d
    }
    return 0
}

apply_live_sculpt_step_impl :: proc "c" (positions_xyz: [^]f32, normals_xyz: [^]f32, vertex_count: uint, indices: [^]u32, index_count: uint) -> i32 {
    rc := twist_warp_impl(positions_xyz, vertex_count, LIVE_TWIST_RATE)
    if rc != 0 { return rc }
    rc = recompute_normals_impl(positions_xyz, vertex_count, indices, index_count, normals_xyz)
    if rc != 0 { return rc }
    rc = eval_sdf_displace_impl(positions_xyz, normals_xyz, vertex_count, LIVE_DISPLACE_AMP, LIVE_DISPLACE_FREQ)
    if rc != 0 { return rc }
    return recompute_normals_impl(positions_xyz, vertex_count, indices, index_count, normals_xyz)
}

rotl64 :: proc "c" (x: u64, r: uint) -> u64 {
    return (x << r) | (x >> (64 - r))
}

kernel_param_tag_impl :: proc "c" () -> u64 {
    a := u64(transmute(u32)LIVE_TWIST_RATE)
    b := u64(transmute(u32)LIVE_DISPLACE_AMP)
    c := u64(transmute(u32)LIVE_DISPLACE_FREQ)
    return a ~ rotl64(b, 21) ~ rotl64(c, 42)
}

VTABLE := RezeKernelVTable{
    abi_magic = ABI_MAGIC,
    abi_version = ABI_VERSION,
    struct_size = size_of(RezeKernelVTable),
    twist_warp = twist_warp_impl,
    recompute_normals = recompute_normals_impl,
    eval_sdf_displace = eval_sdf_displace_impl,
    apply_live_sculpt_step = apply_live_sculpt_step_impl,
    kernel_param_tag = kernel_param_tag_impl,
}

@(export)
reze_kernel_vtable :: proc "c" () -> ^RezeKernelVTable {
    return &VTABLE
}
"#;

struct TempCleanup(PathBuf);
impl Drop for TempCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn run_v3_4way_bench(
    base_cfg: &HotConfig,
    rounds: usize,
    csv_out: &Path,
) -> Result<(), String> {
    if rounds == 0 {
        return Err("rounds must be >= 1".to_string());
    }
    if let Some(parent) = csv_out.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating '{}': {e}", parent.display()))?;
    }

    let reze_exe = base_cfg.target_dir.join("debug").join(format!("reze{}", std::env::consts::EXE_SUFFIX));
    let init_out = Command::new("cargo")
        .current_dir(&base_cfg.proto_dir)
        .args([
            "build",
            "-p",
            "reze-daemon",
            "-p",
            "reze-kernel-cdylib",
            "-p",
            "reze-micro-kernel",
            "--target-dir",
        ])
        .arg(&base_cfg.target_dir)
        .env("SCCACHE_ALLOW_INCREMENTAL", "1")
        .env("CARGO_INCREMENTAL", "1")
        .output()
        .map_err(|e| format!("initial cargo build failed: {e}"))?;
    if !init_out.status.success() {
        return Err(format!(
            "initial cargo build failed:\n{}",
            String::from_utf8_lossy(&init_out.stderr)
        ));
    }

    let self_exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;

    // Define REZE arms
    let mut cfg_llvm_cdylib = base_cfg.clone();
    cfg_llvm_cdylib.crate_name = "reze-kernel-cdylib".into();
    cfg_llvm_cdylib.backend = KernelBackend::Llvm;
    cfg_llvm_cdylib.linker = LinkerKind::LldLink;
    cfg_llvm_cdylib.no_std = false;

    let mut cfg_cl_cdylib = base_cfg.clone();
    cfg_cl_cdylib.crate_name = "reze-kernel-cdylib".into();
    cfg_cl_cdylib.backend = KernelBackend::Cranelift;
    cfg_cl_cdylib.linker = LinkerKind::RustLld;
    cfg_cl_cdylib.no_std = false;

    let mut cfg_cl_micro_std = base_cfg.clone();
    cfg_cl_micro_std.crate_name = "reze-micro-kernel".into();
    cfg_cl_micro_std.backend = KernelBackend::Cranelift;
    cfg_cl_micro_std.linker = LinkerKind::RustLld;
    cfg_cl_micro_std.no_std = false;

    let mut cfg_cl_micro_nostd = base_cfg.clone();
    cfg_cl_micro_nostd.crate_name = "reze-micro-kernel".into();
    cfg_cl_micro_nostd.backend = KernelBackend::Cranelift;
    cfg_cl_micro_nostd.linker = LinkerKind::RustLld;
    cfg_cl_micro_nostd.no_std = true;

    let mut cfg_llvm_micro_nostd = base_cfg.clone();
    cfg_llvm_micro_nostd.crate_name = "reze-micro-kernel".into();
    cfg_llvm_micro_nostd.backend = KernelBackend::Llvm;
    cfg_llvm_micro_nostd.linker = LinkerKind::LldLink;
    cfg_llvm_micro_nostd.no_std = true;

    // Probe all REZE recipes upfront
    let _ = probe(&cfg_llvm_cdylib)?;
    let _ = probe(&cfg_cl_cdylib)?;
    let _ = probe(&cfg_cl_micro_std)?;
    let _ = probe(&cfg_cl_micro_nostd)?;
    let _ = probe(&cfg_llvm_micro_nostd)?;

    // Setup C++20 and Odin temp workspace
    let ext_dir = csv_out
        .parent()
        .unwrap_or(&base_cfg.proto_dir)
        .join("tmp_4way_ext");
    if ext_dir.exists() {
        let _ = fs::remove_dir_all(&ext_dir);
    }
    let odin_pkg_dir = ext_dir.join("odin_kernel");
    fs::create_dir_all(&odin_pkg_dir).map_err(|e| e.to_string())?;
    let _ext_guard = TempCleanup(ext_dir.clone());

    let cpp_src_path = ext_dir.join("cpp_kernel.cpp");
    let cpp_dll_path = ext_dir.join("cpp_kernel.dll");
    let odin_src_path = odin_pkg_dir.join("kernel.odin");
    let odin_dll_path = ext_dir.join("odin_kernel.dll");
    fs::write(&cpp_src_path, CPP_KERNEL_TEMPLATE).map_err(|e| e.to_string())?;
    fs::write(&odin_src_path, ODIN_KERNEL_TEMPLATE).map_err(|e| e.to_string())?;

    let mut daemon = DaemonProc::spawn(&reze_exe)?;
    let _ = daemon.send_op(
        r#"{"op":"create_mesh","id":"sculpt_mesh","closed":true,"recipe":{"op":"sphere","r":1.0,"segs":320}}"#,
    )?;
    let _ = daemon.send_op(
        r#"{"op":"create_node","id":"sculpt_node","mesh_id":"sculpt_mesh"}"#,
    )?;
    let info_resp = daemon.send_op(r#"{"op":"inspect_ex","target":"sculpt_mesh","mode":"default"}"#)?;
    let tri_count = info_resp["data"]["triangles"].as_u64().unwrap_or(0);
    if tri_count < 100_000 {
        return Err(format!("expected >= 100k tris for sculpt_mesh, got {tri_count}"));
    }

    let mut rows: Vec<V3FloorRow> = Vec::new();
    let mut parity_hashes: Vec<(String, String)> = Vec::new();

    fn verify_arm_checksum(
        daemon: &mut DaemonProc,
        arm_name: &str,
        dll_path: &Path,
        parity_hashes: &mut Vec<(String, String)>,
    ) -> Result<(), String> {
        let mid = format!("verify_{arm_name}");
        let nid = format!("vnode_{arm_name}");
        let _ = daemon.send_op(&format!(
            r#"{{"op":"create_mesh","id":"{mid}","closed":true,"recipe":{{"op":"sphere","r":1.0,"segs":320}}}}"#
        ))?;
        let _ = daemon.send_op(&format!(
            r#"{{"op":"create_node","id":"{nid}","mesh_id":"{mid}"}}"#
        ))?;
        let rel = serde_json::json!({"op": "reload_kernel", "cdylib_path": dll_path.display().to_string()}).to_string();
        let r = daemon.send_op(&rel)?;
        let tag = r["data"]["param_tag"].as_u64().unwrap_or(0);
        let exp = expected_param_tag(0.35);
        if tag != exp {
            return Err(format!("parity check {arm_name}: expected param_tag {exp}, got {tag}"));
        }
        let _ = daemon.send_op(&format!(r#"{{"op":"apply_kernel_sculpt","mesh_id":"{mid}"}}"#))?;
        let bbox = daemon.send_op(&format!(r#"{{"op":"query_bbox","target":"{nid}","space":"world"}}"#))?;
        parity_hashes.push((arm_name.to_string(), bbox["data"].to_string()));
        Ok(())
    }

    // Run REZE arms
    let reze_arms: Vec<(&str, HotConfig, f32)> = vec![
        ("arm1_reze_llvm_cdylib", cfg_llvm_cdylib, 0.50),
        ("arm2a_reze_cranelift_cdylib", cfg_cl_cdylib, 1.10),
        ("arm2b_reze_cranelift_micro_std", cfg_cl_micro_std, 1.70),
        ("arm2c_reze_cranelift_micro_nostd", cfg_cl_micro_nostd, 2.30),
        ("arm2d_reze_llvm_micro_nostd", cfg_llvm_micro_nostd, 2.90),
    ];

    for (arm_name, arm_cfg, base_rate) in &reze_arms {
        let src_path = arm_cfg
            .proto_dir
            .join("crates")
            .join(&arm_cfg.crate_name)
            .join("src/lib.rs");
        let guard = FileRestoreGuard::new(src_path)?;
        let orig_src = guard.orig_text()?;

        // Parity check at LIVE_TWIST_RATE = 0.35
        guard.write_str(&replace_twist_rate(&orig_src, "0.35", "")?)?;
        let prep = run_reze_hot_cli_rebuild(&self_exe, arm_cfg)?;
        if prep.used_fallback {
            return Err(format!("{arm_name} parity prep fell back: {:?}", prep.fallback_reason));
        }
        verify_arm_checksum(&mut daemon, arm_name, Path::new(&prep.dll_path), &mut parity_hashes)?;

        // 1 warmup round
        guard.write_str(&replace_twist_rate(&orig_src, "0.36", "")?)?;
        let _ = run_reze_hot_cli_rebuild(&self_exe, arm_cfg)?;
        let rel_req = serde_json::json!({
            "op": "reload_kernel",
            "cdylib_path": arm_cfg.final_dll_path().display().to_string(),
        })
        .to_string();
        let _ = daemon.send_op(&rel_req)?;
        let _ = daemon.send_op(r#"{"op":"apply_kernel_sculpt","mesh_id":"sculpt_mesh"}"#)?;

        for i in 1..=rounds {
            let rate_f: f32 = base_rate + (i as f32) * 0.01;
            let rate_s = format!("{rate_f:.2}");
            let parsed: f32 = rate_s.parse().map_err(|e| format!("{e}"))?;
            let exp_tag = expected_param_tag(parsed);
            guard.write_str(&replace_twist_rate(&orig_src, &rate_s, "")?)?;

            let t_e2e = Instant::now();
            let rep = run_reze_hot_cli_rebuild(&self_exe, arm_cfg)?;
            if rep.used_fallback {
                return Err(format!(
                    "{arm_name} round {i} unexpectedly fell back: {:?}",
                    rep.fallback_reason
                ));
            }
            let t_rel = Instant::now();
            let r_load = daemon.send_op(&rel_req)?;
            let reload_total_ms = t_rel.elapsed().as_secs_f64() * 1000.0;
            let got_tag = r_load["data"]["param_tag"].as_u64().ok_or("missing param_tag")?;
            if got_tag != exp_tag {
                return Err(format!("{arm_name} round {i} param_tag mismatch: expected {exp_tag}, got {got_tag}"));
            }
            let t_sc = Instant::now();
            let _ = daemon.send_op(r#"{"op":"apply_kernel_sculpt","mesh_id":"sculpt_mesh"}"#)?;
            let kernel_run_ms = t_sc.elapsed().as_secs_f64() * 1000.0;
            let e2e_ms = t_e2e.elapsed().as_secs_f64() * 1000.0;

            let dll_bytes = fs::metadata(&rep.dll_path).map(|m| m.len()).unwrap_or(0);
            rows.push(V3FloorRow {
                arm: (*arm_name).to_string(),
                round: i,
                twist_rate: rate_s,
                hash_check_ms: rep.hash_check_ms,
                compile_ms: rep.rustc_ms,
                shadow_copy_ms: r_load["data"]["shadow_copy_ms"].as_f64().unwrap_or(0.0),
                load_ms: r_load["data"]["load_ms"].as_f64().unwrap_or(0.0),
                validate_ms: r_load["data"]["validate_ms"].as_f64().unwrap_or(0.0),
                reload_total_ms,
                kernel_run_ms,
                e2e_ms,
                param_tag: got_tag,
                dll_bytes,
                used_fallback: rep.used_fallback,
            });
        }
        guard.restore()?;
    }

    // Arm 3: clang++ C++20 DLL
    {
        let compile_cpp = || -> Result<f64, String> {
            let t0 = Instant::now();
            let out = Command::new("clang++")
                .args(["-std=c++20", "-shared", "-O2", "-static"])
                .arg(&cpp_src_path)
                .arg("-o")
                .arg(&cpp_dll_path)
                .output()
                .map_err(|e| format!("clang++ spawn failed: {e}"))?;
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            if !out.status.success() {
                return Err(format!("clang++ failed:\n{}", String::from_utf8_lossy(&out.stderr)));
            }
            Ok(ms)
        };

        let _ = compile_cpp()?;
        verify_arm_checksum(&mut daemon, "arm3_clang_cpp20", &cpp_dll_path, &mut parity_hashes)?;

        let rel_req = serde_json::json!({
            "op": "reload_kernel",
            "cdylib_path": cpp_dll_path.display().to_string(),
        })
        .to_string();
        let _ = daemon.send_op(&rel_req)?;
        let _ = daemon.send_op(r#"{"op":"apply_kernel_sculpt","mesh_id":"sculpt_mesh"}"#)?;

        for i in 1..=rounds {
            let rate_f: f32 = 3.50 + (i as f32) * 0.01;
            let rate_s = format!("{rate_f:.2}");
            let parsed: f32 = rate_s.parse().map_err(|e| format!("{e}"))?;
            let exp_tag = expected_param_tag(parsed);
            let mutated = replace_twist_rate(CPP_KERNEL_TEMPLATE, &rate_s, "f")?;
            fs::write(&cpp_src_path, mutated).map_err(|e| e.to_string())?;

            let t_e2e = Instant::now();
            let compile_ms = compile_cpp()?;
            let t_rel = Instant::now();
            let r_load = daemon.send_op(&rel_req)?;
            let reload_total_ms = t_rel.elapsed().as_secs_f64() * 1000.0;
            let got_tag = r_load["data"]["param_tag"].as_u64().ok_or("missing param_tag")?;
            if got_tag != exp_tag {
                return Err(format!("arm3_clang_cpp20 round {i} param_tag mismatch: expected {exp_tag}, got {got_tag}"));
            }
            let t_sc = Instant::now();
            let _ = daemon.send_op(r#"{"op":"apply_kernel_sculpt","mesh_id":"sculpt_mesh"}"#)?;
            let kernel_run_ms = t_sc.elapsed().as_secs_f64() * 1000.0;
            let e2e_ms = t_e2e.elapsed().as_secs_f64() * 1000.0;
            let dll_bytes = fs::metadata(&cpp_dll_path).map(|m| m.len()).unwrap_or(0);

            rows.push(V3FloorRow {
                arm: "arm3_clang_cpp20".to_string(),
                round: i,
                twist_rate: rate_s,
                hash_check_ms: 0.0,
                compile_ms,
                shadow_copy_ms: r_load["data"]["shadow_copy_ms"].as_f64().unwrap_or(0.0),
                load_ms: r_load["data"]["load_ms"].as_f64().unwrap_or(0.0),
                validate_ms: r_load["data"]["validate_ms"].as_f64().unwrap_or(0.0),
                reload_total_ms,
                kernel_run_ms,
                e2e_ms,
                param_tag: got_tag,
                dll_bytes,
                used_fallback: false,
            });
        }
    }

    // Arm 4: Odin DLL
    {
        let odin_exe = "odin";
        let compile_odin = || -> Result<f64, String> {
            let t0 = Instant::now();
            let out = Command::new(odin_exe)
                .arg("build")
                .arg(&odin_pkg_dir)
                .arg("-build-mode:dll")
                .arg("-o:speed")
                .arg(format!("-out:{}", odin_dll_path.display()))
                .output()
                .map_err(|e| format!("odin.exe spawn failed: {e}"))?;
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            if !out.status.success() {
                return Err(format!("odin build failed:\n{}", String::from_utf8_lossy(&out.stderr)));
            }
            Ok(ms)
        };

        let _ = compile_odin()?;
        verify_arm_checksum(&mut daemon, "arm4_odin_dll", &odin_dll_path, &mut parity_hashes)?;

        let rel_req = serde_json::json!({
            "op": "reload_kernel",
            "cdylib_path": odin_dll_path.display().to_string(),
        })
        .to_string();
        let _ = daemon.send_op(&rel_req)?;
        let _ = daemon.send_op(r#"{"op":"apply_kernel_sculpt","mesh_id":"sculpt_mesh"}"#)?;

        for i in 1..=rounds {
            let rate_f: f32 = 4.50 + (i as f32) * 0.01;
            let rate_s = format!("{rate_f:.2}");
            let parsed: f32 = rate_s.parse().map_err(|e| format!("{e}"))?;
            let exp_tag = expected_param_tag(parsed);
            let mutated = replace_twist_rate(ODIN_KERNEL_TEMPLATE, &rate_s, "")?;
            fs::write(&odin_src_path, mutated).map_err(|e| e.to_string())?;

            let t_e2e = Instant::now();
            let compile_ms = compile_odin()?;
            let t_rel = Instant::now();
            let r_load = daemon.send_op(&rel_req)?;
            let reload_total_ms = t_rel.elapsed().as_secs_f64() * 1000.0;
            let got_tag = r_load["data"]["param_tag"].as_u64().ok_or("missing param_tag")?;
            if got_tag != exp_tag {
                return Err(format!("arm4_odin_dll round {i} param_tag mismatch: expected {exp_tag}, got {got_tag}"));
            }
            let t_sc = Instant::now();
            let _ = daemon.send_op(r#"{"op":"apply_kernel_sculpt","mesh_id":"sculpt_mesh"}"#)?;
            let kernel_run_ms = t_sc.elapsed().as_secs_f64() * 1000.0;
            let e2e_ms = t_e2e.elapsed().as_secs_f64() * 1000.0;
            let dll_bytes = fs::metadata(&odin_dll_path).map(|m| m.len()).unwrap_or(0);

            rows.push(V3FloorRow {
                arm: "arm4_odin_dll".to_string(),
                round: i,
                twist_rate: rate_s,
                hash_check_ms: 0.0,
                compile_ms,
                shadow_copy_ms: r_load["data"]["shadow_copy_ms"].as_f64().unwrap_or(0.0),
                load_ms: r_load["data"]["load_ms"].as_f64().unwrap_or(0.0),
                validate_ms: r_load["data"]["validate_ms"].as_f64().unwrap_or(0.0),
                reload_total_ms,
                kernel_run_ms,
                e2e_ms,
                param_tag: got_tag,
                dll_bytes,
                used_fallback: false,
            });
        }
    }

    drop(daemon);

    // Phase-split diagnostic (5 rounds per REZE arm)
    let phase_csv = csv_out
        .parent()
        .unwrap_or(&base_cfg.proto_dir)
        .join("phase_split_v3.csv");
    let mut pf = File::create(&phase_csv).map_err(|e| e.to_string())?;
    writeln!(
        pf,
        "arm,round,hash_check_ms,rustc_ms,codegen_ms,link_ms,shadow_copy_ms,load_ms,validate_ms,kernel_run_ms,total_ms"
    )
    .map_err(|e| e.to_string())?;

    let mut d2 = DaemonProc::spawn(&reze_exe)?;
    let _ = d2.send_op(
        r#"{"op":"create_mesh","id":"sculpt_mesh","closed":true,"recipe":{"op":"sphere","r":1.0,"segs":320}}"#,
    )?;
    let _ = d2.send_op(
        r#"{"op":"create_node","id":"sculpt_node","mesh_id":"sculpt_mesh"}"#,
    )?;

    for (arm_name, mut arm_cfg, base_rate) in reze_arms {
        arm_cfg.phase_split = true;
        let src_path = arm_cfg
            .proto_dir
            .join("crates")
            .join(&arm_cfg.crate_name)
            .join("src/lib.rs");
        let guard = FileRestoreGuard::new(src_path)?;
        let orig_src = guard.orig_text()?;
        let rel_req = serde_json::json!({
            "op": "reload_kernel",
            "cdylib_path": arm_cfg.final_dll_path().display().to_string(),
        })
        .to_string();

        for i in 1..=5 {
            let rate_s = format!("{:.2}", base_rate + 0.5 + (i as f32) * 0.01);
            guard.write_str(&replace_twist_rate(&orig_src, &rate_s, "")?)?;
            let rep = run_reze_hot_cli_rebuild(&self_exe, &arm_cfg)?;
            let r_load = d2.send_op(&rel_req)?;
            let t_sc = Instant::now();
            let _ = d2.send_op(r#"{"op":"apply_kernel_sculpt","mesh_id":"sculpt_mesh"}"#)?;
            let kr_ms = t_sc.elapsed().as_secs_f64() * 1000.0;
            let sc_ms = r_load["data"]["shadow_copy_ms"].as_f64().unwrap_or(0.0);
            let ld_ms = r_load["data"]["load_ms"].as_f64().unwrap_or(0.0);
            let vl_ms = r_load["data"]["validate_ms"].as_f64().unwrap_or(0.0);
            writeln!(
                pf,
                "{},{},{:.3},{:.2},{:.2},{:.2},{:.3},{:.3},{:.3},{:.2},{:.2}",
                arm_name,
                i,
                rep.hash_check_ms,
                rep.rustc_ms,
                rep.codegen_ms.unwrap_or(0.0),
                rep.link_ms.unwrap_or(0.0),
                sc_ms,
                ld_ms,
                vl_ms,
                kr_ms,
                rep.total_ms + sc_ms + ld_ms + vl_ms + kr_ms
            )
            .map_err(|e| e.to_string())?;
        }
        guard.restore()?;
    }
    drop(d2);

    // Write main 30-round CSV
    let mut f = File::create(csv_out)
        .map_err(|e| format!("failed creating '{}': {e}", csv_out.display()))?;
    writeln!(
        f,
        "arm,round,twist_rate,hash_check_ms,compile_ms,shadow_copy_ms,load_ms,validate_ms,reload_total_ms,kernel_run_ms,e2e_ms,param_tag,dll_bytes,used_fallback"
    )
    .map_err(|e| e.to_string())?;
    for r in &rows {
        writeln!(
            f,
            "{},{},{},{:.3},{:.2},{:.3},{:.3},{:.3},{:.2},{:.2},{:.2},{},{},{}",
            r.arm,
            r.round,
            r.twist_rate,
            r.hash_check_ms,
            r.compile_ms,
            r.shadow_copy_ms,
            r.load_ms,
            r.validate_ms,
            r.reload_total_ms,
            r.kernel_run_ms,
            r.e2e_ms,
            r.param_tag,
            r.dll_bytes,
            r.used_fallback
        )
        .map_err(|e| e.to_string())?;
    }

    // Aggregate per arm
    let mut arm_names: Vec<String> = Vec::new();
    for r in &rows {
        if !arm_names.contains(&r.arm) {
            arm_names.push(r.arm.clone());
        }
    }
    let mut arm_summaries = serde_json::Map::new();
    for a in &arm_names {
        let mut comp: Vec<f64> = rows.iter().filter(|r| &r.arm == a).map(|r| r.compile_ms).collect();
        let mut e2e: Vec<f64> = rows.iter().filter(|r| &r.arm == a).map(|r| r.e2e_ms).collect();
        let mut krun: Vec<f64> = rows.iter().filter(|r| &r.arm == a).map(|r| r.kernel_run_ms).collect();
        comp.sort_by(|x, y| x.total_cmp(y));
        e2e.sort_by(|x, y| x.total_cmp(y));
        krun.sort_by(|x, y| x.total_cmp(y));
        let dll_b = rows.iter().find(|r| &r.arm == a).map(|r| r.dll_bytes).unwrap_or(0);
        arm_summaries.insert(
            a.clone(),
            serde_json::json!({
                "compile_median_ms": percentile(&comp, 0.50),
                "compile_min_ms": comp.first().copied().unwrap_or(0.0),
                "compile_p95_ms": percentile(&comp, 0.95),
                "e2e_median_ms": percentile(&e2e, 0.50),
                "e2e_min_ms": e2e.first().copied().unwrap_or(0.0),
                "e2e_p95_ms": percentile(&e2e, 0.95),
                "kernel_run_median_ms": percentile(&krun, 0.50),
                "dll_bytes": dll_b,
            }),
        );
    }

    let summary = serde_json::json!({
        "ok": true,
        "rounds_per_arm": rounds,
        "tri_count": tri_count,
        "csv": csv_out.display().to_string(),
        "phase_split_csv": phase_csv.display().to_string(),
        "parity_bboxes": parity_hashes,
        "arms": arm_summaries,
    });
    println!("{}", serde_json::to_string_pretty(&summary).unwrap_or_default());
    Ok(())
}

pub fn run_fallback_proof(cfg: &HotConfig, json_out: &Path) -> Result<(), String> {
    if let Some(parent) = json_out.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating '{}': {e}", parent.display()))?;
    }
    let self_exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
    let _ = probe(cfg)?;

    let cargo_toml = cfg
        .proto_dir
        .join("crates")
        .join(&cfg.crate_name)
        .join("Cargo.toml");
    let guard = FileRestoreGuard::new(cargo_toml.clone())?;
    let orig_text = guard.orig_text()?;
    let orig_sha = guard.orig_sha256.clone();

    let mut steps = Vec::new();

    let s1 = run_reze_hot_cli_rebuild(&self_exe, cfg)?;
    if s1.used_fallback {
        return Err(format!("step 1 expected fast hit, got fallback: {:?}", s1.fallback_reason));
    }
    steps.push(FallbackStep {
        step: "1_clean_fast_hit".to_string(),
        used_fallback: s1.used_fallback,
        fallback_reason: s1.fallback_reason,
        total_ms: s1.total_ms,
        param_tag: s1.param_tag,
    });

    let mutated = format!("{orig_text}\n# reze-hot fallback safety proof\n");
    guard.write_str(&mutated)?;
    let s2 = run_reze_hot_cli_rebuild(&self_exe, cfg)?;
    if !s2.used_fallback {
        return Err("step 2 expected fallback on Cargo.toml edit, got used_fallback=false".to_string());
    }
    steps.push(FallbackStep {
        step: "2_mutated_cargo_toml_fallback".to_string(),
        used_fallback: s2.used_fallback,
        fallback_reason: s2.fallback_reason,
        total_ms: s2.total_ms,
        param_tag: s2.param_tag,
    });

    let s3 = run_reze_hot_cli_rebuild(&self_exe, cfg)?;
    if s3.used_fallback {
        return Err(format!("step 3 expected fast hit after refresh, got fallback: {:?}", s3.fallback_reason));
    }
    steps.push(FallbackStep {
        step: "3_refreshed_fast_hit".to_string(),
        used_fallback: s3.used_fallback,
        fallback_reason: s3.fallback_reason,
        total_ms: s3.total_ms,
        param_tag: s3.param_tag,
    });

    guard.restore()?;
    let restored_sha = sha256_file_opt(&cargo_toml)?;
    if restored_sha != orig_sha {
        return Err("restored Cargo.toml SHA-256 mismatch".to_string());
    }

    let s4 = run_reze_hot_cli_rebuild(&self_exe, cfg)?;
    if !s4.used_fallback {
        return Err("step 4 expected fallback on Cargo.toml revert, got used_fallback=false".to_string());
    }
    steps.push(FallbackStep {
        step: "4_reverted_cargo_toml_fallback".to_string(),
        used_fallback: s4.used_fallback,
        fallback_reason: s4.fallback_reason,
        total_ms: s4.total_ms,
        param_tag: s4.param_tag,
    });

    let s5 = run_reze_hot_cli_rebuild(&self_exe, cfg)?;
    if s5.used_fallback {
        return Err(format!("step 5 expected fast hit on restored recipe, got fallback: {:?}", s5.fallback_reason));
    }
    steps.push(FallbackStep {
        step: "5_restored_clean_fast_hit".to_string(),
        used_fallback: s5.used_fallback,
        fallback_reason: s5.fallback_reason,
        total_ms: s5.total_ms,
        param_tag: s5.param_tag,
    });

    let proof = FallbackProof {
        ok: true,
        crate_name: cfg.crate_name.clone(),
        backend: cfg.backend.as_str().to_string(),
        cargo_toml_orig_sha256: orig_sha,
        cargo_toml_restored_sha256: restored_sha,
        steps,
    };
    let json = serde_json::to_string_pretty(&proof).map_err(|e| e.to_string())?;
    fs::write(json_out, &json)
        .map_err(|e| format!("failed writing '{}': {e}", json_out.display()))?;
    println!("{json}");
    Ok(())
}

pub fn default_out_path(proto_dir: &Path, filename: &str) -> PathBuf {
    proto_dir
        .parent()
        .unwrap_or(proto_dir)
        .join("benchmarks")
        .join("wave3_compile")
        .join(filename)
}

pub fn default_wave4_out_path(proto_dir: &Path, filename: &str) -> PathBuf {
    proto_dir
        .parent()
        .unwrap_or(proto_dir)
        .join("benchmarks")
        .join("wave4_compile")
        .join(filename)
}

fn resolve_reze_exe(cfg: &HotConfig, explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        if p.exists() {
            return Ok(p.to_path_buf());
        }
        return Err(format!("explicit --reze-exe '{}' does not exist", p.display()));
    }
    let debug_exe = cfg.target_dir.join("debug").join(format!("reze{}", std::env::consts::EXE_SUFFIX));
    if debug_exe.exists() {
        return Ok(debug_exe);
    }
    let rel_exe = cfg.target_dir.join("release").join(format!("reze{}", std::env::consts::EXE_SUFFIX));
    if rel_exe.exists() {
        return Ok(rel_exe);
    }
    Err(format!(
        "reze.exe not found at '{}' or '{}'; build reze-daemon first",
        debug_exe.display(),
        rel_exe.display()
    ))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct V4Sub100Row {
    pub arm: String,
    pub round: usize,
    pub twist_rate: String,
    pub hash_check_ms: f64,
    pub rustc_ms: f64,
    pub lld_link_ms: f64,
    pub shadow_copy_ms: f64,
    pub load_library_w_ms: f64,
    pub validate_ms: f64,
    pub exec_100k_tris_ms: f64,
    pub total_e2e_ms: f64,
    pub param_tag: u64,
    pub dll_bytes: u64,
    pub used_fallback: bool,
}

fn arm_label(cfg: &HotConfig) -> String {
    let std_tag = if cfg.no_std && cfg.crate_name == "reze-micro-kernel" {
        "nostd"
    } else {
        "std"
    };
    let opt_tag = match cfg.opt_level {
        Some(o) => format!("o{o}"),
        None => "odefault".to_string(),
    };
    format!(
        "{}_{}_{}_{}_{}",
        cfg.crate_name,
        cfg.backend.as_str(),
        cfg.linker.as_str(),
        std_tag,
        opt_tag
    )
}

pub fn run_live_mode(
    cfg: &HotConfig,
    watch: bool,
    poll_ms: u64,
    max_rounds: Option<usize>,
    reze_exe_opt: Option<&Path>,
) -> Result<(), String> {
    let spawned_by_us = cfg.reload_addr.is_none();
    let mut daemon = if let Some(ref addr) = cfg.reload_addr {
        PersistentDaemonClient::connect(addr)?
    } else {
        let reze_exe = resolve_reze_exe(cfg, reze_exe_opt)?;
        PersistentDaemonClient::spawn_listen(&reze_exe)?
    };
    let daemon_pid = daemon.pid;

    let _ = probe(cfg)?;
    let mut session = PersistentHotSession::new(cfg.clone())?;

    if watch {
        let src_path = cfg
            .proto_dir
            .join("crates")
            .join(&cfg.crate_name)
            .join("src/lib.rs");
        let mut last_sha = sha256_file_opt(&src_path)?;
        let mut completed = 0usize;
        eprintln!(
            "reze-hot live --watch active on {} (daemon {})",
            src_path.display(),
            daemon.addr
        );
        loop {
            if let Some(limit) = max_rounds {
                if completed >= limit {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(poll_ms.max(5)));
            let cur_sha = sha256_file_opt(&src_path)?;
            if cur_sha != last_sha && cur_sha != "MISSING" {
                last_sha = cur_sha;
                let rep = session.rebuild_persistent(Some(&mut daemon))?;
                completed += 1;
                println!("{}", serde_json::to_string(&rep).unwrap_or_default());
            }
        }
    } else {
        eprintln!(
            "reze-hot live stdin loop ready (daemon {}): send empty line or 'rebuild', 'quit' to exit",
            daemon.addr
        );
        let stdin = std::io::stdin();
        let mut line = String::new();
        let mut completed = 0usize;
        loop {
            if let Some(limit) = max_rounds {
                if completed >= limit {
                    break;
                }
            }
            line.clear();
            let n = stdin
                .read_line(&mut line)
                .map_err(|e| format!("stdin read failed: {e}"))?;
            if n == 0 {
                break;
            }
            let trimmed = line.trim();
            if matches!(trimmed, "quit" | "exit") {
                break;
            }
            if trimmed.is_empty() || trimmed == "rebuild" {
                let rep = session.rebuild_persistent(Some(&mut daemon))?;
                completed += 1;
                println!("{}", serde_json::to_string(&rep).unwrap_or_default());
            } else {
                let resp = daemon.send_json_str(trimmed)?;
                println!("{}", serde_json::to_string(&resp).unwrap_or_default());
            }
        }
    }

    if spawned_by_us {
        let _ = daemon.shutdown()?;
        if let Some(pid) = daemon_pid {
            let shadow_dir = std::env::temp_dir().join(format!("reze_kernel_shadow_{pid}"));
            if shadow_dir.exists() {
                return Err(format!(
                    "shadow dir '{}' still exists after shutdown",
                    shadow_dir.display()
                ));
            }
        }
    }
    Ok(())
}

pub fn run_v4_sub100_bench(
    base_cfg: &HotConfig,
    rounds: usize,
    csv_out: &Path,
    reze_exe_opt: Option<&Path>,
) -> Result<(), String> {
    if rounds == 0 {
        return Err("rounds must be >= 1".to_string());
    }
    if let Some(parent) = csv_out.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating '{}': {e}", parent.display()))?;
    }

    let mut cfg = base_cfg.clone();
    cfg.run_sculpt_mesh = Some("sculpt_mesh".to_string());

    let reze_exe = resolve_reze_exe(&cfg, reze_exe_opt)?;
    let _ = probe(&cfg)?;

    let src_path = cfg
        .proto_dir
        .join("crates")
        .join(&cfg.crate_name)
        .join("src/lib.rs");
    let guard = FileRestoreGuard::new(src_path)?;
    let orig_src = guard.orig_text()?;

    let mut daemon = PersistentDaemonClient::spawn_listen(&reze_exe)?;
    let daemon_pid = daemon.pid;

    let _ = daemon.send_json_str(
        r#"{"op":"create_mesh","id":"sculpt_mesh","closed":true,"recipe":{"op":"sphere","r":1.0,"segs":320}}"#,
    )?;
    let _ = daemon.send_json_str(
        r#"{"op":"create_node","id":"sculpt_node","mesh_id":"sculpt_mesh"}"#,
    )?;
    let info_resp =
        daemon.send_json_str(r#"{"op":"inspect_ex","target":"sculpt_mesh","mode":"default"}"#)?;
    let tri_count = info_resp["data"]["triangles"].as_u64().unwrap_or(0);
    if tri_count < 100_000 {
        return Err(format!("expected >= 100k tris for sculpt_mesh, got {tri_count}"));
    }

    let mut session = PersistentHotSession::new(cfg.clone())?;

    // Parity verification at LIVE_TWIST_RATE = 0.35 on a fresh sphere
    guard.write_str(&replace_twist_rate(&orig_src, "0.35", "")?)?;
    let _ = daemon.send_json_str(
        r#"{"op":"create_mesh","id":"verify_mesh","closed":true,"recipe":{"op":"sphere","r":1.0,"segs":320}}"#,
    )?;
    let _ = daemon.send_json_str(
        r#"{"op":"create_node","id":"verify_node","mesh_id":"verify_mesh"}"#,
    )?;
    session.cfg.run_sculpt_mesh = Some("verify_mesh".to_string());
    let parity_rep = session.rebuild_persistent(Some(&mut daemon))?;
    if parity_rep.used_fallback {
        return Err(format!(
            "parity check unexpectedly fell back: {:?}",
            parity_rep.fallback_reason
        ));
    }
    let exp_035 = expected_param_tag(0.35);
    if parity_rep.param_tag != Some(exp_035) {
        return Err(format!(
            "parity param_tag mismatch: expected {exp_035}, got {:?}",
            parity_rep.param_tag
        ));
    }
    let parity_bbox =
        daemon.send_json_str(r#"{"op":"query_bbox","target":"verify_node","space":"world"}"#)?;

    // Switch target back to sculpt_mesh and run 1 warmup round
    session.cfg.run_sculpt_mesh = Some("sculpt_mesh".to_string());
    guard.write_str(&replace_twist_rate(&orig_src, "0.36", "")?)?;
    let warm_rep = session.rebuild_persistent(Some(&mut daemon))?;
    if warm_rep.used_fallback {
        return Err(format!(
            "warmup unexpectedly fell back: {:?}",
            warm_rep.fallback_reason
        ));
    }

    let arm = arm_label(&cfg);
    let mut rows = Vec::with_capacity(rounds);
    for i in 1..=rounds {
        let rate_f: f32 = 0.50 + (i as f32) * 0.01;
        let rate_s = format!("{rate_f:.2}");
        let parsed: f32 = rate_s.parse().map_err(|e| format!("{e}"))?;
        let exp_tag = expected_param_tag(parsed);
        guard.write_str(&replace_twist_rate(&orig_src, &rate_s, "")?)?;

        let t_e2e = Instant::now();
        let rep = session.rebuild_persistent(Some(&mut daemon))?;
        let total_e2e_ms = t_e2e.elapsed().as_secs_f64() * 1000.0;

        if rep.used_fallback {
            return Err(format!(
                "round {i} fell back unexpectedly: {:?}",
                rep.fallback_reason
            ));
        }
        let got_tag = rep.param_tag.ok_or("missing param_tag")?;
        if got_tag != exp_tag {
            return Err(format!(
                "round {i} param_tag mismatch: expected {exp_tag}, got {got_tag}"
            ));
        }

        let dll_bytes = fs::metadata(&rep.dll_path).map(|m| m.len()).unwrap_or(0);
        let lld_link_ms = rep.link_ms.unwrap_or(0.0);
        let rustc_ms = if cfg.phase_split {
            rep.codegen_ms.unwrap_or(rep.rustc_ms)
        } else {
            rep.rustc_ms
        };

        rows.push(V4Sub100Row {
            arm: arm.clone(),
            round: i,
            twist_rate: rate_s,
            hash_check_ms: rep.hash_check_ms,
            rustc_ms,
            lld_link_ms,
            shadow_copy_ms: rep.shadow_copy_ms.unwrap_or(0.0),
            load_library_w_ms: rep.load_ms.unwrap_or(0.0),
            validate_ms: rep.validate_ms.unwrap_or(0.0),
            exec_100k_tris_ms: rep.kernel_run_ms.unwrap_or(0.0),
            total_e2e_ms,
            param_tag: got_tag,
            dll_bytes,
            used_fallback: rep.used_fallback,
        });
    }

    guard.restore()?;
    let exit_code = daemon.shutdown()?;
    let shadow_dir_cleaned = if let Some(pid) = daemon_pid {
        !std::env::temp_dir()
            .join(format!("reze_kernel_shadow_{pid}"))
            .exists()
    } else {
        true
    };
    if !shadow_dir_cleaned {
        return Err("shadow directory remained in %TEMP% after shutdown".to_string());
    }

    let mut f = File::create(csv_out)
        .map_err(|e| format!("failed creating '{}': {e}", csv_out.display()))?;
    writeln!(
        f,
        "arm,round,twist_rate,hash_check_ms,rustc_ms,lld_link_ms,shadow_copy_ms,load_library_w_ms,validate_ms,exec_100k_tris_ms,total_e2e_ms,param_tag,dll_bytes,used_fallback"
    )
    .map_err(|e| e.to_string())?;
    for r in &rows {
        writeln!(
            f,
            "{},{},{},{:.3},{:.3},{:.3},{:.3},{:.3},{:.4},{:.3},{:.3},{},{},{}",
            r.arm,
            r.round,
            r.twist_rate,
            r.hash_check_ms,
            r.rustc_ms,
            r.lld_link_ms,
            r.shadow_copy_ms,
            r.load_library_w_ms,
            r.validate_ms,
            r.exec_100k_tris_ms,
            r.total_e2e_ms,
            r.param_tag,
            r.dll_bytes,
            r.used_fallback
        )
        .map_err(|e| e.to_string())?;
    }

    let mut rustc_v: Vec<f64> = rows.iter().map(|r| r.rustc_ms).collect();
    let mut link_v: Vec<f64> = rows.iter().map(|r| r.lld_link_ms).collect();
    let mut compile_v: Vec<f64> = rows
        .iter()
        .map(|r| r.rustc_ms + r.lld_link_ms)
        .collect();
    let mut exec_v: Vec<f64> = rows.iter().map(|r| r.exec_100k_tris_ms).collect();
    let mut e2e_v: Vec<f64> = rows.iter().map(|r| r.total_e2e_ms).collect();
    for v in [&mut rustc_v, &mut link_v, &mut compile_v, &mut exec_v, &mut e2e_v] {
        v.sort_by(|a, b| a.total_cmp(b));
    }

    let under_100_e2e = rows.iter().filter(|r| r.total_e2e_ms < 100.0).count();
    let under_100_compile = rows
        .iter()
        .filter(|r| (r.rustc_ms + r.lld_link_ms) < 100.0)
        .count();

    let summary = serde_json::json!({
        "ok": true,
        "arm": arm,
        "rounds": rounds,
        "phase_split": cfg.phase_split,
        "tri_count": tri_count,
        "dll_bytes": rows.first().map(|r| r.dll_bytes).unwrap_or(0),
        "csv": csv_out.display().to_string(),
        "daemon_exit_code": exit_code,
        "shadow_dir_cleaned": shadow_dir_cleaned,
        "parity_bbox": parity_bbox["data"],
        "rustc_median_ms": percentile(&rustc_v, 0.50),
        "lld_link_median_ms": percentile(&link_v, 0.50),
        "compile_median_ms": percentile(&compile_v, 0.50),
        "compile_min_ms": compile_v.first().copied().unwrap_or(0.0),
        "exec_100k_tris_median_ms": percentile(&exec_v, 0.50),
        "total_e2e_min_ms": e2e_v.first().copied().unwrap_or(0.0),
        "total_e2e_median_ms": percentile(&e2e_v, 0.50),
        "total_e2e_p95_ms": percentile(&e2e_v, 0.95),
        "total_e2e_max_ms": e2e_v.last().copied().unwrap_or(0.0),
        "rounds_under_100ms_e2e": under_100_e2e,
        "rounds_under_100ms_compile": under_100_compile,
    });
    println!("{}", serde_json::to_string_pretty(&summary).unwrap_or_default());
    Ok(())
}

pub fn run_v4_fallback_proof(
    base_cfg: &HotConfig,
    json_out: &Path,
    reze_exe_opt: Option<&Path>,
) -> Result<(), String> {
    if let Some(parent) = json_out.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating '{}': {e}", parent.display()))?;
    }

    let mut cfg = base_cfg.clone();
    cfg.run_sculpt_mesh = Some("sculpt_mesh".to_string());
    let reze_exe = resolve_reze_exe(&cfg, reze_exe_opt)?;
    let _ = probe(&cfg)?;

    let mut daemon = PersistentDaemonClient::spawn_listen(&reze_exe)?;
    let daemon_pid = daemon.pid;
    let _ = daemon.send_json_str(
        r#"{"op":"create_mesh","id":"sculpt_mesh","closed":true,"recipe":{"op":"sphere","r":1.0,"segs":320}}"#,
    )?;
    let _ = daemon.send_json_str(
        r#"{"op":"create_node","id":"sculpt_node","mesh_id":"sculpt_mesh"}"#,
    )?;

    let cargo_toml = cfg
        .proto_dir
        .join("crates")
        .join(&cfg.crate_name)
        .join("Cargo.toml");
    let cargo_guard = FileRestoreGuard::new(cargo_toml.clone())?;
    let orig_cargo = cargo_guard.orig_text()?;
    let orig_sha = cargo_guard.orig_sha256.clone();

    let src_path = cfg
        .proto_dir
        .join("crates")
        .join(&cfg.crate_name)
        .join("src/lib.rs");
    let src_guard = FileRestoreGuard::new(src_path)?;
    let orig_src = src_guard.orig_text()?;

    let mut session = PersistentHotSession::new(cfg.clone())?;
    // Warm once
    let _ = session.rebuild_persistent(Some(&mut daemon))?;

    let mut steps = Vec::new();

    src_guard.write_str(&replace_twist_rate(&orig_src, "0.61", "")?)?;
    let s1 = session.rebuild_persistent(Some(&mut daemon))?;
    if s1.used_fallback || s1.param_tag != Some(expected_param_tag(0.61)) {
        return Err(format!("step 1 failed: used_fallback={}, tag={:?}", s1.used_fallback, s1.param_tag));
    }
    steps.push(FallbackStep {
        step: "1_clean_fast_hit".to_string(),
        used_fallback: s1.used_fallback,
        fallback_reason: s1.fallback_reason,
        total_ms: s1.total_ms,
        param_tag: s1.param_tag,
    });

    cargo_guard.write_str(&format!("{orig_cargo}\n# reze-hot persistent fallback proof\n"))?;
    src_guard.write_str(&replace_twist_rate(&orig_src, "0.62", "")?)?;
    let s2 = session.rebuild_persistent(Some(&mut daemon))?;
    if !s2.used_fallback || s2.param_tag != Some(expected_param_tag(0.62)) {
        return Err(format!("step 2 expected fallback + tag 0.62: used_fallback={}, tag={:?}", s2.used_fallback, s2.param_tag));
    }
    steps.push(FallbackStep {
        step: "2_mutated_cargo_toml_fallback".to_string(),
        used_fallback: s2.used_fallback,
        fallback_reason: s2.fallback_reason,
        total_ms: s2.total_ms,
        param_tag: s2.param_tag,
    });

    src_guard.write_str(&replace_twist_rate(&orig_src, "0.63", "")?)?;
    let s3 = session.rebuild_persistent(Some(&mut daemon))?;
    if s3.used_fallback || s3.param_tag != Some(expected_param_tag(0.63)) {
        return Err(format!("step 3 expected refreshed fast hit + tag 0.63: used_fallback={}, tag={:?}", s3.used_fallback, s3.param_tag));
    }
    steps.push(FallbackStep {
        step: "3_refreshed_fast_hit".to_string(),
        used_fallback: s3.used_fallback,
        fallback_reason: s3.fallback_reason,
        total_ms: s3.total_ms,
        param_tag: s3.param_tag,
    });

    cargo_guard.restore()?;
    let restored_sha = sha256_file_opt(&cargo_toml)?;
    if restored_sha != orig_sha {
        return Err("restored Cargo.toml SHA-256 mismatch".to_string());
    }

    src_guard.write_str(&replace_twist_rate(&orig_src, "0.64", "")?)?;
    let s4 = session.rebuild_persistent(Some(&mut daemon))?;
    if !s4.used_fallback || s4.param_tag != Some(expected_param_tag(0.64)) {
        return Err(format!("step 4 expected fallback on revert + tag 0.64: used_fallback={}, tag={:?}", s4.used_fallback, s4.param_tag));
    }
    steps.push(FallbackStep {
        step: "4_reverted_cargo_toml_fallback".to_string(),
        used_fallback: s4.used_fallback,
        fallback_reason: s4.fallback_reason,
        total_ms: s4.total_ms,
        param_tag: s4.param_tag,
    });

    src_guard.write_str(&replace_twist_rate(&orig_src, "0.65", "")?)?;
    let s5 = session.rebuild_persistent(Some(&mut daemon))?;
    if s5.used_fallback || s5.param_tag != Some(expected_param_tag(0.65)) {
        return Err(format!("step 5 expected restored fast hit + tag 0.65: used_fallback={}, tag={:?}", s5.used_fallback, s5.param_tag));
    }
    steps.push(FallbackStep {
        step: "5_restored_clean_fast_hit".to_string(),
        used_fallback: s5.used_fallback,
        fallback_reason: s5.fallback_reason,
        total_ms: s5.total_ms,
        param_tag: s5.param_tag,
    });

    src_guard.restore()?;
    let _ = daemon.shutdown()?;
    if let Some(pid) = daemon_pid {
        let shadow_dir = std::env::temp_dir().join(format!("reze_kernel_shadow_{pid}"));
        if shadow_dir.exists() {
            return Err(format!(
                "shadow dir '{}' still exists after shutdown",
                shadow_dir.display()
            ));
        }
    }

    let proof = FallbackProof {
        ok: true,
        crate_name: cfg.crate_name.clone(),
        backend: cfg.backend.as_str().to_string(),
        cargo_toml_orig_sha256: orig_sha,
        cargo_toml_restored_sha256: restored_sha,
        steps,
    };
    let json = serde_json::to_string_pretty(&proof).map_err(|e| e.to_string())?;
    fs::write(json_out, &json)
        .map_err(|e| format!("failed writing '{}': {e}", json_out.display()))?;
    println!("{json}");
    Ok(())
}
