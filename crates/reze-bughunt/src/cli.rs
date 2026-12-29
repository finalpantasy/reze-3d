//! End-to-end CLI fuzzer driving `reze.exe` (`make`, `check`, `ship`).
//!
//! Detects crashes/panics, hangs (per-command timeout), NaN/Inf, open/non-manifold
//! or inverted meshes, analytical wrong sizes (highest priority!), report-vs-GLB
//! mismatches, silent `check` misses, `ship` failures, and nondeterminism.
//! Automatically retries Windows `0xc0000142` DLL-init failures.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::corpus::{self, CaseKind, CorpusCase, SizeExpect};
use crate::fixtures::{self, FixtureSet};
use crate::glb::{self, GlbSummary};
use crate::minimize;

const STATUS_DLL_INIT_FAILED: i32 = 0xC000_0142u32 as i32; // -1073741502

#[derive(Debug, Clone)]
pub struct CliConfig {
    pub reze: PathBuf,
    pub seed: u64,
    pub count: u64,
    pub out_dir: PathBuf,
    pub jobs: usize,
    pub timeout: Duration,
    pub ship_every: u64,
    pub shrink: bool,
}

#[derive(Debug, Clone)]
struct CmdResult {
    exit_code: Option<i32>,
    timed_out: bool,
    stdout: String,
    stderr: String,
    dll_retries: u32,
}

impl CmdResult {
    fn is_panic_or_crash(&self) -> Option<String> {
        if self.timed_out {
            return None;
        }
        if self.stderr.contains("panicked at")
            || self.stderr.contains("fatal runtime error")
            || self.stderr.contains("stack overflow")
            || self.stderr.contains("abort()")
        {
            let line = self
                .stderr
                .lines()
                .find(|l| l.contains("panicked at") || l.contains("fatal runtime error"))
                .unwrap_or("runtime panic")
                .trim();
            return Some(format!("panic: {}", general(line)));
        }
        match self.exit_code {
            Some(0 | 1 | 2 | 3) => None,
            Some(code) => Some(format!("abnormal_exit_{code:#x}")),
            None => Some("terminated_no_exit_code".to_string()),
        }
    }
}

fn general(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars().take(180) {
        let c = if c.is_ascii_digit() { '#' } else { c };
        if !(c == '#' && out.ends_with('#')) {
            out.push(c);
        }
    }
    out.replace("#.#", "#").replace("-#", "#").replace("#e#", "#")
}

fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn normalize_json(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut sorted = serde_json::Map::new();
            for (k, val) in map {
                if k == "ms" || k == "out" || k == "elapsed_ms" || k == "wall_ms" || k == "path" {
                    continue;
                }
                sorted.insert(k.clone(), normalize_json(val));
            }
            Value::Object(sorted)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(normalize_json).collect()),
        _ => v.clone(),
    }
}

fn run_reze(reze: &Path, args: &[String], timeout: Duration) -> CmdResult {
    let mut dll_retries = 0u32;
    loop {
        let start = Instant::now();
        let mut child = match Command::new(reze)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                return CmdResult {
                    exit_code: None,
                    timed_out: false,
                    stdout: String::new(),
                    stderr: format!("spawn failed: {e}"),
                    dll_retries,
                };
            }
        };

        let mut stdout_pipe = child.stdout.take();
        let mut stderr_pipe = child.stderr.take();
        let out_handle = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(ref mut p) = stdout_pipe {
                let _ = p.read_to_end(&mut buf);
            }
            buf
        });
        let err_handle = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(ref mut p) = stderr_pipe {
                let _ = p.read_to_end(&mut buf);
            }
            buf
        });

        let mut timed_out = false;
        let exit_code = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) => {
                    if start.elapsed() >= timeout {
                        timed_out = true;
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
            }
        };

        let stdout = String::from_utf8_lossy(&out_handle.join().unwrap_or_default()).into_owned();
        let stderr = String::from_utf8_lossy(&err_handle.join().unwrap_or_default()).into_owned();

        if !timed_out && exit_code == Some(STATUS_DLL_INIT_FAILED) && dll_retries < 3 {
            dll_retries += 1;
            std::thread::sleep(Duration::from_millis(150 * u64::from(dll_retries)));
            continue;
        }
        return CmdResult {
            exit_code,
            timed_out,
            stdout,
            stderr,
            dll_retries,
        };
    }
}

fn parse_last_json(stdout: &str) -> Option<Value> {
    stdout
        .lines()
        .rev()
        .find_map(|l| {
            let t = l.trim();
            if t.starts_with('{') {
                serde_json::from_str::<Value>(t).ok()
            } else {
                None
            }
        })
}

fn parse_vec3(s: &str) -> Option<[f64; 3]> {
    let vals: Vec<f64> = s
        .split_whitespace()
        .filter_map(|t| t.parse::<f64>().ok())
        .collect();
    if vals.len() == 3 {
        Some([vals[0], vals[1], vals[2]])
    } else {
        None
    }
}

/// Worst-first severity ranking:
/// 0 = silent wrong answer (wrong size/bounds, report mismatch, silent `check` miss)
/// 1 = self-fold / open / non-manifold / flipped / NaN / corrupt GLB / empty output
/// 2 = nondeterminism (two identical runs differ)
/// 3 = stale cache (cached run disagrees with fresh `--no-cache` build)
/// 4 = crash / panic / abnormal exit
/// 5 = hang / timeout
/// 6 = `ship` / `check` failure
/// 7 = error message / docs / valid script refused
fn priority(sig: &str) -> u8 {
    if sig.starts_with("wrong_size")
        || sig.starts_with("wrong_bounds")
        || sig.starts_with("report_size_mismatch")
        || sig.starts_with("silent_check_miss")
    {
        0
    } else if sig.starts_with("self_intersect")
        || sig.starts_with("nan_inf")
        || sig.starts_with("open_mesh")
        || sig.starts_with("non_manifold")
        || sig.starts_with("negative_volume")
        || sig.starts_with("flipped_normal")
        || sig.starts_with("zero_normal")
        || sig.starts_with("bad_tangent")
        || sig.starts_with("invalid_glb")
        || sig.starts_with("empty_output")
    {
        1
    } else if sig.starts_with("nondeterminism") {
        2
    } else if sig.starts_with("stale_cache") {
        3
    } else if sig.starts_with("crash") || sig.starts_with("panic") || sig.contains("abnormal_exit") {
        4
    } else if sig.starts_with("hang") {
        5
    } else if sig.starts_with("ship_") || sig.starts_with("check_") {
        6
    } else {
        7
    }
}

#[derive(Debug, Default)]
struct Stats {
    total: u64,
    valid: u64,
    analytical: u64,
    nearly_valid: u64,
    adversarial: u64,
    make_runs: u64,
    check_runs: u64,
    ship_runs: u64,
    cache_checks: u64,
    dll_retries: u64,
    faulty_cases: u64,
    wrong_sizes: u64,
    crashes: u64,
    hangs: u64,
    nan_inf: u64,
    open_or_corrupt: u64,
    self_intersections: u64,
    nondet: u64,
    stale_cache: u64,
    ship_faults: u64,
    check_faults: u64,
    make_errors_valid: u64,
}

#[derive(Debug, Clone)]
struct Finding {
    sig: String,
    detail: String,
    family: &'static str,
    kind: CaseKind,
    script: String,
    expect_size: Option<SizeExpect>,
    expect_closed: bool,
    expect_nonempty: bool,
    expect_ship: bool,
    count: u64,
}

#[derive(Debug)]
struct CaseEval {
    faults: Vec<(String, String)>,
    make_runs: u64,
    check_runs: u64,
    ship_runs: u64,
    dll_retries: u64,
}

fn eval_case(
    reze: &Path,
    work_dir: &Path,
    case: &CorpusCase,
    timeout: Duration,
    do_ship: bool,
    check_determinism: bool,
) -> CaseEval {
    let mut ev = CaseEval {
        faults: Vec::new(),
        make_runs: 0,
        check_runs: 0,
        ship_runs: 0,
        dll_retries: 0,
    };
    let _ = std::fs::create_dir_all(work_dir);
    let script_path = work_dir.join("case.rz");
    let glb1_path = work_dir.join("out1.glb");
    let glb2_path = work_dir.join("out2.glb");
    let ship_dir = work_dir.join("ship");
    let _ = std::fs::remove_file(&glb1_path);
    let _ = std::fs::remove_file(&glb2_path);
    let _ = std::fs::remove_dir_all(&ship_dir);
    let _ = std::fs::write(&script_path, &case.script);

    // 1. First `make` (isolated with --no-cache so twin determinism checks actually rebuild)
    let make1_args = vec![
        "--json".into(),
        "make".into(),
        script_path.to_string_lossy().into_owned(),
        "-o".into(),
        glb1_path.to_string_lossy().into_owned(),
        "--no-check".into(),
        "--no-cache".into(),
    ];
    let r1 = run_reze(reze, &make1_args, timeout);
    ev.make_runs += 1;
    ev.dll_retries += u64::from(r1.dll_retries);

    if r1.timed_out {
        ev.faults.push((format!("hang_make [{}]", case.family), format!("timeout {:?}", timeout)));
        return ev;
    }
    if let Some(crash) = r1.is_panic_or_crash() {
        ev.faults.push((format!("crash_make_{crash} [{}]", case.family), r1.stderr.lines().next().unwrap_or("").to_string()));
        return ev;
    }

    let j1 = parse_last_json(&r1.stdout);
    let make_ok = j1.as_ref().and_then(|v| v["ok"].as_bool()).unwrap_or(false) && r1.exit_code == Some(0);
    if !make_ok {
        if matches!(case.kind, CaseKind::AnalyticalSize | CaseKind::Valid) {
            let cause = j1
                .as_ref()
                .and_then(|v| v["error"]["cause"].as_str())
                .unwrap_or_else(|| r1.stderr.lines().next().unwrap_or("make failed"))
                .to_string();
            // Refusals for expected impossible geometry on random_tree are tracked separately
            ev.faults.push((format!("make_error [{}]: {}", case.family, general(&cause)), cause));
        }
        return ev;
    }

    let glb1 = match std::fs::read(&glb1_path) {
        Ok(b) => b,
        Err(e) => {
            ev.faults.push((format!("empty_output_missing_glb [{}]", case.family), e.to_string()));
            return ev;
        }
    };

    // 2. Audit GLB geometry directly
    let (summary_opt, glb_faults) = glb::audit_glb(&glb1, case.expect_closed);
    let mut mesh_is_corrupt = false;
    for (sig, detail) in glb_faults {
        if matches!(
            sig.as_str(),
            "nan_inf"
                | "open_mesh"
                | "non_manifold"
                | "negative_volume"
                | "flipped_normal"
                | "self_intersect"
                | "invalid_glb"
        ) {
            mesh_is_corrupt = true;
        }
        ev.faults.push((format!("{sig} [{}]", case.family), detail));
    }

    if let Some(sum) = &summary_opt {
        if case.expect_nonempty && sum.triangle_count == 0 {
            ev.faults.push((format!("empty_output [{}]", case.family), "0 triangles for non-empty script".into()));
        }
        // Check analytical expected size (SILENT WRONG ANSWER = PRIORITY 0)
        if let Some(exp) = &case.expect_size {
            check_size(sum, exp, case.family, &mut ev.faults);
        }
        // Cross-check `reze make` reported `size` against actual GLB bbox
        if let Some(rep_size) = j1
            .as_ref()
            .and_then(|v| v["result"]["size"].as_str())
            .and_then(parse_vec3)
        {
            if sum.triangle_count > 0 {
                let mut bad = false;
                for k in 0..3 {
                    let tol = (exp_tol(rep_size[k], sum.size[k])).max(2e-3);
                    if (rep_size[k] - sum.size[k]).abs() > tol {
                        bad = true;
                    }
                }
                if bad {
                    ev.faults.push((
                        format!("report_size_mismatch [{}]", case.family),
                        format!("make reported {:?}, glb bbox {:?}", rep_size, sum.size),
                    ));
                }
            }
        }
    }

    // 3. Determinism check: second `make` run (--no-cache so it genuinely rebuilds)
    if check_determinism {
        let make2_args = vec![
            "--json".into(),
            "make".into(),
            script_path.to_string_lossy().into_owned(),
            "-o".into(),
            glb2_path.to_string_lossy().into_owned(),
            "--no-check".into(),
            "--no-cache".into(),
        ];
        let r2 = run_reze(reze, &make2_args, timeout);
        ev.make_runs += 1;
        ev.dll_retries += u64::from(r2.dll_retries);
        if r2.timed_out {
            ev.faults.push((format!("hang_make2 [{}]", case.family), "timeout on repeat run".into()));
        } else if let Some(crash) = r2.is_panic_or_crash() {
            ev.faults.push((format!("crash_make2_{crash} [{}]", case.family), String::new()));
        } else if let Ok(glb2) = std::fs::read(&glb2_path) {
            if glb1 != glb2 {
                let h1 = fnv1a_hex(&glb1);
                let h2 = fnv1a_hex(&glb2);
                ev.faults.push((
                    format!("nondeterminism_glb [{}]", case.family),
                    format!("fnv1={h1} len1={} vs fnv2={h2} len2={}", glb1.len(), glb2.len()),
                ));
            }
            if let (Some(v1), Some(v2)) = (&j1, parse_last_json(&r2.stdout)) {
                let n1 = normalize_json(v1);
                let n2 = normalize_json(&v2);
                if n1 != n2 {
                    ev.faults.push((
                        format!("nondeterminism_json [{}]", case.family),
                        format!("make JSON differed across identical runs"),
                    ));
                }
            }
        } else {
            ev.faults.push((format!("nondeterminism_missing_glb2 [{}]", case.family), "second run produced no GLB".into()));
        }
    }

    // 4. `check` subcommand on GLB
    let chk_args = vec![
        "--json".into(),
        "check".into(),
        glb1_path.to_string_lossy().into_owned(),
    ];
    let rc = run_reze(reze, &chk_args, timeout);
    ev.check_runs += 1;
    ev.dll_retries += u64::from(rc.dll_retries);
    if rc.timed_out {
        ev.faults.push((format!("hang_check [{}]", case.family), format!("timeout {:?}", timeout)));
    } else if let Some(crash) = rc.is_panic_or_crash() {
        ev.faults.push((format!("crash_check_{crash} [{}]", case.family), rc.stderr.lines().next().unwrap_or("").to_string()));
    } else if let Some(jc) = parse_last_json(&rc.stdout) {
        let chk_ok = jc["ok"].as_bool().unwrap_or(false);
        let chk_warnings = jc["result"]["warnings"].as_u64().unwrap_or(0);
        if mesh_is_corrupt && chk_ok && chk_warnings == 0 {
            ev.faults.push((
                format!("silent_check_miss [{}]", case.family),
                "reze check reported ok=true, errors=0, warnings=0 on a corrupt/open/NaN/inverted/folded GLB".into(),
            ));
        }
    }

    // 5. `ship` subcommand (for engine-a)
    if do_ship && summary_opt.as_ref().is_some_and(|s| s.triangle_count > 0) {
        let ship_args = vec![
            "--json".into(),
            "ship".into(),
            glb1_path.to_string_lossy().into_owned(),
            "--for".into(),
            "engine-a".into(),
            "-o".into(),
            ship_dir.to_string_lossy().into_owned(),
        ];
        let rs = run_reze(reze, &ship_args, timeout);
        ev.ship_runs += 1;
        ev.dll_retries += u64::from(rs.dll_retries);
        if rs.timed_out {
            ev.faults.push((format!("hang_ship [{}]", case.family), format!("timeout {:?}", timeout)));
        } else if let Some(crash) = rs.is_panic_or_crash() {
            ev.faults.push((format!("crash_ship_{crash} [{}]", case.family), rs.stderr.lines().next().unwrap_or("").to_string()));
        } else if let Some(js) = parse_last_json(&rs.stdout) {
            let ship_ok = js["ok"].as_bool().unwrap_or(false);
            if !ship_ok && case.expect_ship && !mesh_is_corrupt {
                let cause = js["error"]["cause"].as_str().unwrap_or("ship failed");
                ev.faults.push((
                    format!("ship_fail [{}]: {}", case.family, general(cause)),
                    cause.to_string(),
                ));
            }
            // Audit emitted ship GLBs for NaN/Inf or invalid framing
            if let Ok(entries) = std::fs::read_dir(&ship_dir) {
                for ent in entries.flatten() {
                    let p = ent.path();
                    if p.extension().and_then(|e| e.to_str()) == Some("glb") {
                        if let Ok(bytes) = std::fs::read(&p) {
                            let (_, sf) = glb::audit_glb(&bytes, false);
                            for (sig, det) in sf {
                                if matches!(sig.as_str(), "nan_inf" | "invalid_glb") {
                                    ev.faults.push((format!("ship_{sig} [{}]", case.family), det));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let _ = std::fs::remove_file(&glb1_path);
    let _ = std::fs::remove_file(&glb2_path);
    let _ = std::fs::remove_dir_all(&ship_dir);
    ev
}

fn exp_tol(a: f64, b: f64) -> f64 {
    a.abs().max(b.abs()) * 2e-3
}

fn check_size(sum: &GlbSummary, exp: &SizeExpect, family: &str, faults: &mut Vec<(String, String)>) {
    for (axis, k) in [('x', 0), ('y', 1), ('z', 2)] {
        let tol = exp.abs_tol.max(exp.size[k].abs() * exp.rel_tol);
        let diff = (sum.size[k] - exp.size[k]).abs();
        if diff > tol {
            faults.push((
                format!("wrong_size [{family}]"),
                format!(
                    "axis {axis}: expected {:.6}m, got {:.6}m (diff {:.6}m, tol {:.6}m); full expected {:?} got {:?}",
                    exp.size[k], sum.size[k], diff, tol, exp.size, sum.size
                ),
            ));
            return;
        }
    }
    if let (Some(emin), Some(emax)) = (exp.min, exp.max) {
        for (axis, k) in [('x', 0), ('y', 1), ('z', 2)] {
            let tol = exp.abs_tol.max(exp.size[k].abs() * exp.rel_tol);
            if (sum.bbox_min[k] - emin[k]).abs() > tol || (sum.bbox_max[k] - emax[k]).abs() > tol {
                faults.push((
                    format!("wrong_bounds [{family}]"),
                    format!(
                        "axis {axis}: expected [{:.6}, {:.6}], got [{:.6}, {:.6}] (tol {:.6})",
                        emin[k], emax[k], sum.bbox_min[k], sum.bbox_max[k], tol
                    ),
                ));
                return;
            }
        }
    }
}

pub fn run_cli_fuzz(cfg: CliConfig) -> Result<(), String> {
    if !cfg.reze.exists() {
        return Err(format!("reze binary not found: {}", cfg.reze.display()));
    }
    let repro_dir = cfg.out_dir.join("repros");
    let scratch_root = cfg.out_dir.join("scratch");
    let fixture_root = cfg.out_dir.join("fixtures");
    std::fs::create_dir_all(&repro_dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&scratch_root).map_err(|e| e.to_string())?;
    let fixtures = fixtures::create_fixtures(&cfg.reze, &fixture_root)?;

    let start = Instant::now();
    let next = AtomicU64::new(0);
    let stats = Mutex::new(Stats::default());
    let findings: Mutex<BTreeMap<String, Finding>> = Mutex::new(BTreeMap::new());
    let seen_families: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());

    std::thread::scope(|scope| {
        for tid in 0..cfg.jobs.max(1) {
            let cfg = &cfg;
            let fixtures = &fixtures;
            let next = &next;
            let stats = &stats;
            let findings = &findings;
            let seen_families = &seen_families;
            let work_dir = scratch_root.join(format!("w{tid}"));
            scope.spawn(move || {
                loop {
                    let i = next.fetch_add(1, Relaxed);
                    if i >= cfg.count {
                        break;
                    }
                    let c = corpus::case_with_fixtures(cfg.seed, i, Some(fixtures));
                    seen_families.lock().unwrap().insert(c.family);
                    let do_ship = cfg.ship_every > 0 && (i % cfg.ship_every == 0) && c.expect_ship;
                    let ev = eval_case(&cfg.reze, &work_dir, &c, cfg.timeout, do_ship, true);

                    {
                        let mut st = stats.lock().unwrap();
                        st.total += 1;
                        match c.kind {
                            CaseKind::Valid => st.valid += 1,
                            CaseKind::AnalyticalSize => st.analytical += 1,
                            CaseKind::NearlyValid => st.nearly_valid += 1,
                            CaseKind::Adversarial => st.adversarial += 1,
                        }
                        st.make_runs += ev.make_runs;
                        st.check_runs += ev.check_runs;
                        st.ship_runs += ev.ship_runs;
                        st.dll_retries += ev.dll_retries;
                        if !ev.faults.is_empty() {
                            st.faulty_cases += 1;
                        }
                        for (sig, _) in &ev.faults {
                            match priority(sig) {
                                0 => st.wrong_sizes += 1,
                                1 => {
                                    if sig.starts_with("self_intersect") {
                                        st.self_intersections += 1;
                                    } else if sig.starts_with("nan_inf") {
                                        st.nan_inf += 1;
                                    } else {
                                        st.open_or_corrupt += 1;
                                    }
                                }
                                2 => st.nondet += 1,
                                3 => st.stale_cache += 1,
                                4 => st.crashes += 1,
                                5 => st.hangs += 1,
                                6 => {
                                    if sig.starts_with("ship_") {
                                        st.ship_faults += 1;
                                    } else {
                                        st.check_faults += 1;
                                    }
                                }
                                _ => st.make_errors_valid += 1,
                            }
                        }
                    }

                    if !ev.faults.is_empty() {
                        let mut map = findings.lock().unwrap();
                        for (sig, detail) in ev.faults {
                            let e = map.entry(sig.clone()).or_insert_with(|| Finding {
                                sig,
                                detail,
                                family: c.family,
                                kind: c.kind,
                                script: c.script.clone(),
                                expect_size: c.expect_size.clone(),
                                expect_closed: c.expect_closed,
                                expect_nonempty: c.expect_nonempty,
                                expect_ship: c.expect_ship,
                                count: 0,
                            });
                            e.count += 1;
                            if c.script.len() < e.script.len() {
                                e.script = c.script.clone();
                                e.expect_size = c.expect_size.clone();
                            }
                        }
                    }

                    if (i + 1) % 250 == 0 || i + 1 == cfg.count {
                        let st = stats.lock().unwrap();
                        let kinds = findings.lock().unwrap().len();
                        eprintln!(
                            "[{}/{}] make={} check={} ship={} faulty={} kinds={} dll_retry={} {}s",
                            st.total,
                            cfg.count,
                            st.make_runs,
                            st.check_runs,
                            st.ship_runs,
                            st.faulty_cases,
                            kinds,
                            st.dll_retries,
                            start.elapsed().as_secs()
                        );
                    }
                }
                let _ = std::fs::remove_dir_all(&work_dir);
            });
        }
    });

    let _ = std::fs::remove_dir_all(&scratch_root);

    // Run targeted stale-cache mutation checks using isolated `--cache <dir>`
    let cache_root = cfg.out_dir.join("cache_checks");
    let cache_results = run_cache_checks(&cfg.reze, &cache_root, cfg.timeout);
    {
        let mut st = stats.lock().unwrap();
        let mut map = findings.lock().unwrap();
        st.cache_checks = cache_results.checks_run;
        st.make_runs += cache_results.make_runs;
        st.dll_retries += cache_results.dll_retries;
        for (sig, detail, script) in cache_results.faults {
            st.stale_cache += 1;
            let e = map.entry(sig.clone()).or_insert_with(|| Finding {
                sig,
                detail,
                family: "stale_cache",
                kind: CaseKind::Valid,
                script,
                expect_size: None,
                expect_closed: false,
                expect_nonempty: false,
                expect_ship: false,
                count: 0,
            });
            e.count += 1;
        }
    }
    let _ = std::fs::remove_dir_all(&cache_root);

    let mut ranked: Vec<Finding> = findings.into_inner().unwrap().into_values().collect();
    ranked.sort_by(|a, b| {
        priority(&a.sig)
            .cmp(&priority(&b.sig))
            .then_with(|| b.count.cmp(&a.count))
            .then_with(|| a.sig.cmp(&b.sig))
    });

    // Minimize top defects across every priority class (skipping low-value syntax-only dupes)
    let mut repro_entries = Vec::new();
    let min_work = cfg.out_dir.join("min_work");
    let _ = std::fs::create_dir_all(&min_work);
    for (idx, f) in ranked.iter().enumerate() {
        let pri = priority(&f.sig);
        let should_shrink = cfg.shrink && f.family != "stale_cache" && (pri <= 6 || idx < 40);
        let final_script = if should_shrink && f.expect_size.is_none() {
            let max_tries = if pri == 5 { 15 } else { 60 };
            let target_sig = f.sig.clone();
            minimize::minimize(&f.script, max_tries, Duration::from_secs(15), |cand| {
                let probe = CorpusCase {
                    family: f.family,
                    kind: f.kind,
                    script: cand.to_string(),
                    expect_closed: f.expect_closed,
                    expect_nonempty: f.expect_nonempty,
                    expect_size: None,
                    expect_ship: f.expect_ship,
                };
                let ev = eval_case(&cfg.reze, &min_work, &probe, cfg.timeout, f.expect_ship && pri == 6, pri == 2);
                ev.faults.iter().any(|(s, _)| s == &target_sig)
            })
        } else {
            f.script.clone()
        };

        // Re-verify reproduction (cache faults are verified during run_cache_checks)
        let reproduced = if f.family == "stale_cache" {
            true
        } else {
            let verify_case = CorpusCase {
                family: f.family,
                kind: f.kind,
                script: final_script.clone(),
                expect_closed: f.expect_closed,
                expect_nonempty: f.expect_nonempty,
                expect_size: f.expect_size.clone(),
                expect_ship: f.expect_ship,
            };
            let vev = eval_case(
                &cfg.reze,
                &min_work,
                &verify_case,
                cfg.timeout,
                f.expect_ship && pri == 6,
                pri == 2,
            );
            vev.faults.iter().any(|(s, _)| s == &f.sig)
        };

        let slug: String = f
            .sig
            .chars()
            .take(40)
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let fname = format!("{idx:02}_p{pri}_{slug}.rz");
        let fpath = repro_dir.join(&fname);
        let _ = std::fs::write(
            &fpath,
            format!("# priority={pri} count={} reproduced={reproduced}\n# {}\n# {}\n{final_script}", f.count, f.sig, f.detail),
        );
        repro_entries.push(json!({
            "rank": idx,
            "priority": pri,
            "sig": f.sig,
            "family": f.family,
            "count": f.count,
            "reproduced": reproduced,
            "orig_bytes": f.script.len(),
            "min_bytes": final_script.len(),
            "detail": f.detail,
            "file": fname,
        }));
    }
    let _ = std::fs::remove_dir_all(&min_work);
    let _ = std::fs::remove_dir_all(&fixture_root);

    let st = stats.into_inner().unwrap();
    let wall_s = start.elapsed().as_secs_f64();
    let summary = json!({
        "seed": cfg.seed,
        "count": st.total,
        "valid": st.valid,
        "analytical_size": st.analytical,
        "nearly_valid": st.nearly_valid,
        "adversarial": st.adversarial,
        "make_runs": st.make_runs,
        "check_runs": st.check_runs,
        "ship_runs": st.ship_runs,
        "cache_checks": st.cache_checks,
        "dll_init_retries_0xc0000142": st.dll_retries,
        "faulty_cases": st.faulty_cases,
        "unique_defects": ranked.len(),
        "counts_by_class": {
            "wrong_size_or_silent_miss": st.wrong_sizes,
            "self_intersections": st.self_intersections,
            "open_or_corrupt_mesh": st.open_or_corrupt,
            "nan_inf": st.nan_inf,
            "nondeterminism": st.nondet,
            "stale_cache": st.stale_cache,
            "crashes_panics": st.crashes,
            "hangs": st.hangs,
            "ship_faults": st.ship_faults,
            "check_faults": st.check_faults,
            "make_errors_on_valid": st.make_errors_valid,
        },
        "families_covered": seen_families.into_inner().unwrap().len(),
        "wall_seconds": (wall_s * 100.0).round() / 100.0,
        "timeout_ms": cfg.timeout.as_millis() as u64,
        "repros": repro_entries,
    });
    std::fs::write(
        cfg.out_dir.join("summary.json"),
        serde_json::to_string_pretty(&summary).unwrap(),
    )
    .map_err(|e| e.to_string())?;

    println!("=== BUGHUNT CLI SUMMARY ===");
    println!(
        "total={} (valid={} analytical={} nearly_valid={} adv={}) make={} check={} ship={} cache_checks={} dll_retry={} wall={:.1}s",
        st.total, st.valid, st.analytical, st.nearly_valid, st.adversarial, st.make_runs, st.check_runs, st.ship_runs, st.cache_checks, st.dll_retries, wall_s
    );
    println!(
        "unique_defects={} faulty_cases={} | wrong_size/silent={} self_fold={} open/corrupt={} nan={} nondet={} stale_cache={} crash={} hang={} ship={} make_err_valid={}",
        ranked.len(), st.faulty_cases, st.wrong_sizes, st.self_intersections, st.open_or_corrupt, st.nan_inf, st.nondet, st.stale_cache, st.crashes, st.hangs, st.ship_faults, st.make_errors_valid
    );
    for (i, f) in ranked.iter().take(25).enumerate() {
        println!(
            "  [{i:02}] p{} {:>4}x  {}  | {}",
            priority(&f.sig),
            f.count,
            f.sig,
            f.detail.chars().take(120).collect::<String>()
        );
    }
    Ok(())
}

pub fn run_minimize_file(reze: PathBuf, script_path: PathBuf, out_path: PathBuf, timeout: Duration) -> Result<(), String> {
    let text = std::fs::read_to_string(&script_path).map_err(|e| e.to_string())?;
    let work = out_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(".bh_min_tmp");
    let _ = std::fs::create_dir_all(&work);
    let base = CorpusCase {
        family: "custom",
        kind: CaseKind::Adversarial,
        script: text.clone(),
        expect_closed: true,
        expect_nonempty: false,
        expect_size: None,
        expect_ship: false,
    };
    let ev = eval_case(&reze, &work, &base, timeout, false, true);
    let Some((target_sig, _)) = ev.faults.first() else {
        let _ = std::fs::remove_dir_all(&work);
        return Err("script did not reproduce any fault".into());
    };
    let target_sig = target_sig.clone();
    let shrunk = minimize::minimize(&text, 120, Duration::from_secs(30), |cand| {
        let probe = CorpusCase {
            family: "custom",
            kind: CaseKind::Adversarial,
            script: cand.to_string(),
            expect_closed: true,
            expect_nonempty: false,
            expect_size: None,
            expect_ship: false,
        };
        let e = eval_case(&reze, &work, &probe, timeout, false, target_sig.starts_with("nondeterminism"));
        e.faults.iter().any(|(s, _)| s == &target_sig)
    });
    let _ = std::fs::remove_dir_all(&work);
    std::fs::write(&out_path, format!("# {target_sig}\n{shrunk}")).map_err(|e| e.to_string())?;
    println!("minimized {} -> {} bytes for {target_sig}", text.len(), shrunk.len());
    Ok(())
}

struct CacheCheckResult {
    checks_run: u64,
    make_runs: u64,
    dll_retries: u64,
    faults: Vec<(String, String, String)>,
}

/// Verifies `--cache <dir>` never returns stale results when inputs, imported `.rz`
/// helpers, imported mesh files, textures/colors, or `--set` params change.
fn run_cache_checks(reze: &Path, root: &Path, timeout: Duration) -> CacheCheckResult {
    let mut res = CacheCheckResult {
        checks_run: 0,
        make_runs: 0,
        dll_retries: 0,
        faults: Vec::new(),
    };
    let _ = std::fs::remove_dir_all(root);
    if std::fs::create_dir_all(root).is_err() {
        return res;
    }

    let mut run_pair = |name: &str,
                        setup_v1: &dyn Fn(&Path) -> PathBuf,
                        mutate_v2: &dyn Fn(&Path),
                        extra_v1: &[&str],
                        extra_v2: &[&str]| {
        let dir = root.join(name);
        let cache_dir = dir.join("cache");
        let _ = std::fs::create_dir_all(&cache_dir);
        let script_path = setup_v1(&dir);
        let glb_v1 = dir.join("v1.glb");
        let glb_v2_cached = dir.join("v2_cached.glb");
        let glb_v2_fresh = dir.join("v2_fresh.glb");

        let mut make_cmd = |out: &Path, use_cache: bool, extra: &[&str]| {
            let mut args = vec![
                "--json".to_string(),
                "make".to_string(),
                script_path.to_string_lossy().into_owned(),
                "-o".to_string(),
                out.to_string_lossy().into_owned(),
                "--no-check".to_string(),
            ];
            if use_cache {
                args.push("--cache".into());
                args.push(cache_dir.to_string_lossy().into_owned());
            } else {
                args.push("--no-cache".into());
            }
            for e in extra {
                args.push((*e).to_string());
            }
            let r = run_reze(reze, &args, timeout);
            res.make_runs += 1;
            res.dll_retries += u64::from(r.dll_retries);
            r
        };

        res.checks_run += 1;
        let r1 = make_cmd(&glb_v1, true, extra_v1);
        if r1.timed_out || r1.exit_code != Some(0) {
            return;
        }
        let b1 = match std::fs::read(&glb_v1) {
            Ok(b) => b,
            Err(_) => return,
        };

        mutate_v2(&dir);
        let r2 = make_cmd(&glb_v2_cached, true, extra_v2);
        if r2.timed_out || r2.exit_code != Some(0) {
            res.faults.push((
                format!("stale_cache_build_fail_{name}"),
                format!("mutated cached build failed: exit={:?} stderr={}", r2.exit_code, r2.stderr.lines().next().unwrap_or("")),
                std::fs::read_to_string(&script_path).unwrap_or_default(),
            ));
            return;
        }
        let r3 = make_cmd(&glb_v2_fresh, false, extra_v2);
        if r3.timed_out || r3.exit_code != Some(0) {
            return;
        }
        let (Ok(bc), Ok(bf)) = (std::fs::read(&glb_v2_cached), std::fs::read(&glb_v2_fresh)) else {
            return;
        };
        let script_txt = std::fs::read_to_string(&script_path).unwrap_or_default();
        if bc == b1 {
            res.faults.push((
                format!("stale_cache_unchanged_{name}"),
                format!("mutated cached output stayed byte-identical to v1 (fnv={})", fnv1a_hex(&b1)),
                script_txt,
            ));
        } else if bc != bf {
            res.faults.push((
                format!("stale_cache_mismatch_{name}"),
                format!(
                    "cached v2 (fnv={} len={}) != fresh --no-cache v2 (fnv={} len={})",
                    fnv1a_hex(&bc), bc.len(), fnv1a_hex(&bf), bf.len()
                ),
                script_txt,
            ));
        }
    };

    // 1. Direct script dimension mutation
    run_pair(
        "box_dim",
        &|d| {
            let p = d.join("model.rz");
            let _ = std::fs::write(&p, "show box(1m, 1m, 1m)\n");
            p
        },
        &|d| {
            let _ = std::fs::write(d.join("model.rz"), "show box(1.5m, 1m, 1m)\n");
        },
        &[],
        &[],
    );

    // 2. Boolean cut mutation
    run_pair(
        "csg_cut",
        &|d| {
            let p = d.join("model.rz");
            let _ = std::fs::write(&p, "show box(1m, 1m, 1m) - cylinder(0.2m, 1.5m, 16)\n");
            p
        },
        &|d| {
            let _ = std::fs::write(d.join("model.rz"), "show box(1m, 1m, 1m) - cylinder(0.35m, 1.5m, 16)\n");
        },
        &[],
        &[],
    );

    // 3. Paint color mutation
    run_pair(
        "paint_color",
        &|d| {
            let p = d.join("model.rz");
            let _ = std::fs::write(&p, "show box(60cm, 60cm, 60cm) |> paint(\"#cc3322\", 0.5) |> res(128)\n");
            p
        },
        &|d| {
            let _ = std::fs::write(d.join("model.rz"), "show box(60cm, 60cm, 60cm) |> paint(\"#2255cc\", 0.5) |> res(128)\n");
        },
        &[],
        &[],
    );

    // 4. Imported .rz helper via `use`
    run_pair(
        "use_helper",
        &|d| {
            let _ = std::fs::write(d.join("helper.rz"), "fn block() = box(0.4m, 0.4m, 0.4m)\n");
            let p = d.join("model.rz");
            let _ = std::fs::write(&p, "use \"helper\"\nshow block() + (box(0.2m, 0.2m, 0.2m) |> move(0.5m, 0m, 0m))\n");
            p
        },
        &|d| {
            let _ = std::fs::write(d.join("helper.rz"), "fn block() = box(0.7m, 0.4m, 0.4m)\n");
        },
        &[],
        &[],
    );

    // 5. Imported .obj file mutated in place
    run_pair(
        "import_obj",
        &|d| {
            let obj = d.join("part.obj");
            let _ = std::fs::write(&obj, "v 0 0 0\nv 0.4 0 0\nv 0 0.4 0\nv 0 0 0.4\nf 1 3 2\nf 1 2 4\nf 1 4 3\nf 2 3 4\n");
            let p = d.join("model.rz");
            let op = FixtureSet::rz_path(&obj);
            let _ = std::fs::write(&p, format!("show import(\"{op}\")\n"));
            p
        },
        &|d| {
            let obj = d.join("part.obj");
            let _ = std::fs::write(&obj, "v 0 0 0\nv 0.8 0 0\nv 0 0.4 0\nv 0 0 0.4\nf 1 3 2\nf 1 2 4\nf 1 4 3\nf 2 3 4\n");
        },
        &[],
        &[],
    );

    // 6. Same-size script param tweak (`0.40m` -> `0.60m`, exact byte length!)
    run_pair(
        "same_len_param",
        &|d| {
            let p = d.join("model.rz");
            let _ = std::fs::write(&p, "show box(0.40m, 0.50m, 0.50m) |> bevel(0.03m, 2)\n");
            p
        },
        &|d| {
            let _ = std::fs::write(d.join("model.rz"), "show box(0.60m, 0.50m, 0.50m) |> bevel(0.03m, 2)\n");
        },
        &[],
        &[],
    );

    // 7. `--set` parameter mutation on same script
    run_pair(
        "set_param",
        &|d| {
            let p = d.join("model.rz");
            let _ = std::fs::write(&p, "let w = 0.5m\nshow box(w, 0.5m, 0.5m)\n");
            p
        },
        &|_d| {},
        &["--set", "w=0.5m"],
        &["--set", "w=1.2m"],
    );

    // 8. Weathering / coat mutation with baked texture
    run_pair(
        "coat_mutation",
        &|d| {
            let p = d.join("model.rz");
            let _ = std::fs::write(&p, "show box(0.8m, 0.8m, 0.8m) |> paint(\"#d0cfc8\", 0.5) |> coat(stripe(15cm, \"up\", 0m), rust(0.3)) |> res(128)\n");
            p
        },
        &|d| {
            let _ = std::fs::write(d.join("model.rz"), "show box(0.8m, 0.8m, 0.8m) |> paint(\"#d0cfc8\", 0.5) |> coat(stripe(25cm, \"up\", 0m), rust(0.7)) |> res(128)\n");
        },
        &[],
        &[],
    );

    // 9. Nested `use` helper + imported `.obj` combined
    run_pair(
        "lod_change",
        &|d| {
            let p = d.join("model.rz");
            let _ = std::fs::write(&p, "show sphere(0.5m, 24) |> paint(\"#4477aa\", 0.4) |> res(128)\n");
            p
        },
        &|d| {
            let _ = std::fs::write(d.join("model.rz"), "show sphere(0.5m, 24) |> paint(\"#aa7744\", 0.4) |> res(128)\n");
        },
        &["--lods", "2"],
        &["--lods", "2"],
    );

    // 10. Modifier chain order change
    run_pair(
        "op_order",
        &|d| {
            let p = d.join("model.rz");
            let _ = std::fs::write(&p, "show box(0.4m, 1.0m, 0.4m) |> twist(45deg/1m) |> taper(0.2/1m)\n");
            p
        },
        &|d| {
            let _ = std::fs::write(d.join("model.rz"), "show box(0.4m, 1.0m, 0.4m) |> taper(0.2/1m) |> twist(45deg/1m)\n");
        },
        &[],
        &[],
    );

    // 11. Same-length `use` helper mutation
    run_pair(
        "use_helper_same_len",
        &|d| {
            let _ = std::fs::write(d.join("helper.rz"), "fn block() = box(0.40m, 0.40m, 0.40m)\n");
            let p = d.join("model.rz");
            let _ = std::fs::write(&p, "use \"helper\"\nshow block()\n");
            p
        },
        &|d| {
            let _ = std::fs::write(d.join("helper.rz"), "fn block() = box(0.60m, 0.40m, 0.40m)\n");
        },
        &[],
        &[],
    );

    // 12. Imported `.glb` file mutated in place
    run_pair(
        "import_glb",
        &|d| {
            let src = d.join("src.rz");
            let glb = d.join("part.glb");
            let _ = std::fs::write(&src, "show box(0.40m, 0.40m, 0.40m)\n");
            let _ = run_reze(reze, &["make".into(), src.to_string_lossy().into_owned(), "-o".into(), glb.to_string_lossy().into_owned(), "--no-check".into(), "--no-cache".into()], timeout);
            let p = d.join("model.rz");
            let gp = FixtureSet::rz_path(&glb);
            let _ = std::fs::write(&p, format!("show import(\"{gp}\")\n"));
            p
        },
        &|d| {
            let src = d.join("src.rz");
            let glb = d.join("part.glb");
            let _ = std::fs::write(&src, "show box(0.75m, 0.40m, 0.40m)\n");
            let _ = run_reze(reze, &["make".into(), src.to_string_lossy().into_owned(), "-o".into(), glb.to_string_lossy().into_owned(), "--no-check".into(), "--no-cache".into()], timeout);
        },
        &[],
        &[],
    );

    // 13. Imported `.usda` file mutated in place
    run_pair(
        "import_usda",
        &|d| {
            let usd = d.join("part.usda");
            let _ = std::fs::write(
                &usd,
                "#usda 1.0\n(\n    upAxis = \"Y\"\n    metersPerUnit = 1\n)\ndef Mesh \"Tet\" {\n    int[] faceVertexCounts = [3, 3, 3, 3]\n    int[] faceVertexIndices = [0, 2, 1, 0, 1, 3, 0, 3, 2, 1, 2, 3]\n    point3f[] points = [(0, 0, 0), (0.4, 0, 0), (0, 0.4, 0), (0, 0, 0.4)]\n}\n",
            );
            let p = d.join("model.rz");
            let up = FixtureSet::rz_path(&usd);
            let _ = std::fs::write(&p, format!("show import(\"{up}\")\n"));
            p
        },
        &|d| {
            let usd = d.join("part.usda");
            let _ = std::fs::write(
                &usd,
                "#usda 1.0\n(\n    upAxis = \"Y\"\n    metersPerUnit = 1\n)\ndef Mesh \"Tet\" {\n    int[] faceVertexCounts = [3, 3, 3, 3]\n    int[] faceVertexIndices = [0, 2, 1, 0, 1, 3, 0, 3, 2, 1, 2, 3]\n    point3f[] points = [(0, 0, 0), (0.8, 0, 0), (0, 0.4, 0), (0, 0, 0.4)]\n}\n",
            );
        },
        &[],
        &[],
    );

    res
}
