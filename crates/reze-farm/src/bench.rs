use crate::cas::CasStore;
use crate::coordinator::{run_cluster_dag, FarmConfig, FarmMemoCache, FarmRunReport};
use crate::dag::build_100_task_production_dag;
use serde::Serialize;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, Serialize)]
pub struct FarmBenchSummary {
    pub ok: bool,
    pub parity_100_of_100: bool,
    pub baseline_reassembly_sha256: String,
    pub speedup_1_to_8: f64,
    pub speedup_1_to_4: f64,
    pub warm_cache_hit_wall_ms: f64,
    pub crash_recovery_overhead_ms: f64,
    pub runs: Vec<FarmRunReport>,
}

pub fn run_farm_benchmark(
    csv_out: &Path,
    tex_size: u32,
    render_w: u32,
    render_h: u32,
) -> Result<FarmBenchSummary, String> {
    if let Some(parent) = csv_out.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating '{}': {e}", parent.display()))?;
    }

    let dag_base = build_100_task_production_dag(tex_size, render_w, render_h);
    let mut reports = Vec::new();

    // 1..4: Cold cluster runs across N = 1, 2, 4, 8 workers
    for n in [1usize, 2, 4, 8] {
        let cas = Arc::new(CasStore::new());
        let mut memo = FarmMemoCache::new();
        let cfg = FarmConfig {
            workers: n,
            kill_worker_at_completed: None,
            speculative_threshold_ms: None,
        };
        let rep = run_cluster_dag(&format!("cold_n{n}"), &dag_base, &cfg, &cas, &mut memo)?;
        reports.push(rep);
    }

    // 5: Warm 100% cache-hit run on N=8 (retaining CAS + FarmMemoCache)
    let cas_warm = Arc::new(CasStore::new());
    let mut memo_warm = FarmMemoCache::new();
    let cfg_n8 = FarmConfig {
        workers: 8,
        kill_worker_at_completed: None,
        speculative_threshold_ms: None,
    };
    let _seed = run_cluster_dag("seed_for_warm", &dag_base, &cfg_n8, &cas_warm, &mut memo_warm)?;
    let warm_hit = run_cluster_dag("warm_cache_hit_n8", &dag_base, &cfg_n8, &cas_warm, &mut memo_warm)?;
    if warm_hit.cache_hits != 100 || warm_hit.executed_tasks != 0 {
        return Err(format!(
            "expected 100 cache hits and 0 executed tasks on warm run, got hits={}, exec={}",
            warm_hit.cache_hits, warm_hit.executed_tasks
        ));
    }
    reports.push(warm_hit.clone());

    // 6: Partial Salsa early-cutoff run (mutate non-semantic metadata_tag on all 20 MeshGen roots;
    //    20 MeshGen tasks re-run, produce identical semantic_digest -> all 60 downstream mesh-dependent
    //    tasks + 20 PbrTexGen roots = 80 tasks cut off early!)
    let mut dag_meta = dag_base.clone();
    for t in &mut dag_meta[0..20] {
        t.params.metadata_tag = "v2_comment_only".to_string();
    }
    let partial_cutoff = run_cluster_dag(
        "salsa_early_cutoff_n8",
        &dag_meta,
        &cfg_n8,
        &cas_warm,
        &mut memo_warm,
    )?;
    if partial_cutoff.executed_tasks != 20 || partial_cutoff.cache_hits != 80 {
        return Err(format!(
            "expected 20 root re-runs and 80 Salsa cutoffs, got exec={}, hits={}",
            partial_cutoff.executed_tasks, partial_cutoff.cache_hits
        ));
    }
    reports.push(partial_cutoff);

    // 7: Killed worker mid-DAG recovery on N=8 (kill live worker 0 after 25 tasks complete)
    let cas_kill = Arc::new(CasStore::new());
    let mut memo_kill = FarmMemoCache::new();
    let cfg_kill = FarmConfig {
        workers: 8,
        kill_worker_at_completed: Some(25),
        speculative_threshold_ms: Some(1500),
    };
    let killed_rep = run_cluster_dag("killed_worker_n8", &dag_base, &cfg_kill, &cas_kill, &mut memo_kill)?;
    if killed_rep.workers_killed != 1 || killed_rep.executed_tasks != 100 {
        return Err(format!(
            "expected 1 killed worker and 100 completed tasks, got killed={}, exec={}",
            killed_rep.workers_killed, killed_rep.executed_tasks
        ));
    }
    reports.push(killed_rep.clone());

    // Verify 100/100 byte-identical per-task SHA-256 parity across ALL runs
    let baseline_sha = reports[0].dag_reassembly_sha256.clone();
    let baseline_hashes = &reports[0].task_output_hashes;
    for rep in &reports {
        if rep.dag_reassembly_sha256 != baseline_sha || &rep.task_output_hashes != baseline_hashes {
            return Err(format!(
                "SHA-256 parity mismatch in run '{}': expected {}, got {}",
                rep.label, baseline_sha, rep.dag_reassembly_sha256
            ));
        }
    }
    let parity_100 = true;

    let n1_ms = reports[0].wall_ms;
    let n4_ms = reports[2].wall_ms;
    let n8_ms = reports[3].wall_ms;
    let speedup_1_to_8 = if n8_ms > 0.0 { n1_ms / n8_ms } else { 0.0 };
    let speedup_1_to_4 = if n4_ms > 0.0 { n1_ms / n4_ms } else { 0.0 };
    let crash_overhead_ms = (killed_rep.wall_ms - n8_ms).max(0.0);

    let mut f = File::create(csv_out)
        .map_err(|e| format!("failed creating '{}': {e}", csv_out.display()))?;
    writeln!(
        f,
        "label,workers,total_tasks,executed_tasks,cache_hits,early_cutoff_skips,retries,speculative_dispatches,workers_killed,wall_ms,net_tx_bytes,net_rx_bytes,total_net_bytes,cas_blobs,cas_bytes,cas_dedup_saved_bytes,dag_reassembly_sha256"
    )
    .map_err(|e| e.to_string())?;
    for r in &reports {
        writeln!(
            f,
            "{},{},{},{},{},{},{},{},{},{:.3},{},{},{},{},{},{},{}",
            r.label,
            r.workers,
            r.total_tasks,
            r.executed_tasks,
            r.cache_hits,
            r.early_cutoff_skips,
            r.retries,
            r.speculative_dispatches,
            r.workers_killed,
            r.wall_ms,
            r.net_tx_bytes,
            r.net_rx_bytes,
            r.total_net_bytes,
            r.cas_blobs,
            r.cas_bytes,
            r.cas_dedup_saved_bytes,
            r.dag_reassembly_sha256
        )
        .map_err(|e| e.to_string())?;
    }

    let summary = FarmBenchSummary {
        ok: true,
        parity_100_of_100: parity_100,
        baseline_reassembly_sha256: baseline_sha,
        speedup_1_to_8,
        speedup_1_to_4,
        warm_cache_hit_wall_ms: warm_hit.wall_ms,
        crash_recovery_overhead_ms: crash_overhead_ms,
        runs: reports,
    };
    println!("{}", serde_json::to_string_pretty(&summary).unwrap_or_default());
    Ok(summary)
}
