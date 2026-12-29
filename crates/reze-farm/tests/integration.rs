use reze_farm::cas::CasStore;
use reze_farm::coordinator::{run_cluster_dag, FarmConfig, FarmMemoCache};
use reze_farm::dag::{build_100_task_production_dag, FarmTaskSpec};
use std::sync::Arc;

#[test]
fn tcp_cluster_cas_salsa_cutoff_crash_recovery_and_parity() {
    // Use a 20-task (4 assets x 5 stages) slice of the production DAG for fast integration test
    let full = build_100_task_production_dag(64, 160, 90);
    let mut sub: Vec<FarmTaskSpec> = Vec::new();
    let mut old_to_new = std::collections::HashMap::new();
    for a in 0..4 {
        for stage in 0..5 {
            let old_idx = stage * 20 + a;
            let new_idx = sub.len();
            old_to_new.insert(old_idx, new_idx);
            let mut spec = full[old_idx].clone();
            spec.id = new_idx;
            for (dep_id, _) in &mut spec.deps {
                *dep_id = *old_to_new.get(dep_id).expect("dep in subset");
            }
            sub.push(spec);
        }
    }
    assert_eq!(sub.len(), 20);

    // 1. Cold N=1 baseline
    let cas1 = Arc::new(CasStore::new());
    let mut memo1 = FarmMemoCache::new();
    let rep_n1 = run_cluster_dag(
        "test_n1",
        &sub,
        &FarmConfig {
            workers: 1,
            kill_worker_at_completed: None,
            speculative_threshold_ms: None,
        },
        &cas1,
        &mut memo1,
    )
    .expect("cold N=1");
    assert_eq!(rep_n1.executed_tasks, 20);
    assert_eq!(rep_n1.cache_hits, 0);
    assert!(rep_n1.total_net_bytes > 0);

    // 2. Cold N=4 + Warm 100% cache hit
    let cas4 = Arc::new(CasStore::new());
    let mut memo4 = FarmMemoCache::new();
    let rep_n4 = run_cluster_dag(
        "test_n4",
        &sub,
        &FarmConfig {
            workers: 4,
            kill_worker_at_completed: None,
            speculative_threshold_ms: None,
        },
        &cas4,
        &mut memo4,
    )
    .expect("cold N=4");
    assert_eq!(rep_n4.executed_tasks, 20);
    assert_eq!(rep_n4.dag_reassembly_sha256, rep_n1.dag_reassembly_sha256);
    assert_eq!(rep_n4.task_output_hashes, rep_n1.task_output_hashes);

    let rep_warm = run_cluster_dag(
        "test_warm",
        &sub,
        &FarmConfig {
            workers: 4,
            kill_worker_at_completed: None,
            speculative_threshold_ms: None,
        },
        &cas4,
        &mut memo4,
    )
    .expect("warm cache hit");
    assert_eq!(rep_warm.executed_tasks, 0);
    assert_eq!(rep_warm.cache_hits, 20);
    assert_eq!(rep_warm.dag_reassembly_sha256, rep_n1.dag_reassembly_sha256);

    // 3. Partial Salsa early cutoff: mutate metadata_tag on the 4 MeshGen roots (indices 0, 5, 10, 15)
    let mut sub_meta = sub.clone();
    for idx in [0usize, 5, 10, 15] {
        sub_meta[idx].params.metadata_tag = "v2_meta".to_string();
    }
    let rep_cutoff = run_cluster_dag(
        "test_salsa_cutoff",
        &sub_meta,
        &FarmConfig {
            workers: 4,
            kill_worker_at_completed: None,
            speculative_threshold_ms: None,
        },
        &cas4,
        &mut memo4,
    )
    .expect("partial salsa cutoff");
    assert_eq!(rep_cutoff.executed_tasks, 4);
    assert_eq!(rep_cutoff.cache_hits, 16);
    assert_eq!(rep_cutoff.early_cutoff_skips, 12);
    assert_eq!(rep_cutoff.dag_reassembly_sha256, rep_n1.dag_reassembly_sha256);

    // 4. Kill live worker OS process mid-DAG on N=4 (kill after 4 tasks complete)
    let cas_kill = Arc::new(CasStore::new());
    let mut memo_kill = FarmMemoCache::new();
    let rep_kill = run_cluster_dag(
        "test_kill_worker",
        &sub,
        &FarmConfig {
            workers: 4,
            kill_worker_at_completed: Some(4),
            speculative_threshold_ms: Some(1000),
        },
        &cas_kill,
        &mut memo_kill,
    )
    .expect("killed worker recovery");
    assert_eq!(rep_kill.workers_killed, 1);
    assert!(rep_kill.retries >= 1, "expected >= 1 retry on killed worker");
    assert_eq!(rep_kill.executed_tasks, 20);
    assert_eq!(rep_kill.dag_reassembly_sha256, rep_n1.dag_reassembly_sha256);
    assert_eq!(rep_kill.task_output_hashes, rep_n1.task_output_hashes);

    // 5. Cycle detection & bounded TaskFailed retries must return Err without hanging
    let mut cyclic = vec![sub[0].clone(), sub[1].clone()];
    cyclic[0].deps = vec![(1, "cycle".into())];
    cyclic[1].deps = vec![(0, "cycle".into())];
    assert!(
        run_cluster_dag(
            "test_cycle",
            &cyclic,
            &FarmConfig {
                workers: 1,
                kill_worker_at_completed: None,
                speculative_threshold_ms: None,
            },
            &cas1,
            &mut memo1,
        )
        .is_err()
    );

    let mut failing_task = sub[2].clone(); // PbrTexGen
    failing_task.id = 0;
    failing_task.deps.clear();
    failing_task.params.tex_size = 0; // invalid size -> TaskFailed
    assert!(
        run_cluster_dag(
            "test_bounded_fail",
            &[failing_task],
            &FarmConfig {
                workers: 1,
                kill_worker_at_completed: None,
                speculative_threshold_ms: None,
            },
            &cas1,
            &mut memo1,
        )
        .is_err()
    );
}

#[test]
fn qa_epoch_invalidates_only_qa_memo_and_rejects_stale_bundle() {
    use reze_farm::{cas::sha256_hex, dag::TaskKind};
    use serde_json::Value;
    let full = build_100_task_production_dag(64, 32, 32);
    let tasks: Vec<_> = [0, 20, 40, 60].into_iter().enumerate().map(|(i, old)| {
        let mut t = full[old].clone(); t.id = i;
        for (d, _) in &mut t.deps { *d /= 20; }
        t
    }).collect();
    assert_eq!(tasks[3].kind, TaskKind::ExportAndQa);
    let cas = Arc::new(CasStore::new());
    let mut memo = FarmMemoCache::new();
    let cfg = FarmConfig { workers: 1, kill_worker_at_completed: None, speculative_threshold_ms: None };
    let key = tasks[3].key.clone();
    let cold = run_cluster_dag("epoch_cold", &tasks, &cfg, &cas, &mut memo).unwrap();
    assert_eq!(cold.executed_tasks, 4);
    let current = memo.entries[&key].clone();
    let actual = cas.get(&current.output_hash).unwrap();
    let bundle: Value = serde_json::from_slice(&actual).unwrap();
    assert_eq!(bundle["qa_contract_version"], reze_qa::QA_CONTRACT_VERSION);
    assert_eq!(bundle["coverage_complete"], false);
    assert!(matches!(bundle["gate"].as_str(), Some("Review" | "Fail")));
    let warm = run_cluster_dag("epoch_warm", &tasks, &cfg, &cas, &mut memo).unwrap();
    assert_eq!((warm.executed_tasks, warm.cache_hits), (0, 4));
    let mut raw = Vec::new();
    raw.extend_from_slice(tasks[3].kind.as_str().as_bytes());
    raw.push(0);
    raw.extend_from_slice(&tasks[3].params.input_canonical_bytes());
    let mut prior=raw.clone();
    prior.extend_from_slice(b"\0qa-contract\0");
    prior.extend_from_slice(b"0.1.1");
    for (d, role) in &tasks[3].deps {
        for buf in [&mut raw,&mut prior] {
            buf.push(0); buf.extend_from_slice(role.as_bytes()); buf.push(b':');
            buf.extend_from_slice(memo.entries[&tasks[*d].key].semantic_digest.as_bytes());
        }
    }
    assert_eq!(reze_qa::QA_CONTRACT_VERSION,"0.1.3");
    for sig in [sha256_hex(&raw),sha256_hex(&prior)] {
        assert_ne!(sig,current.input_sig);
        memo.entries.get_mut(&key).unwrap().input_sig=sig;
        memo=serde_json::from_slice(&serde_json::to_vec(&memo).unwrap()).unwrap();
        let migrate=run_cluster_dag("epoch_migrate",&tasks,&cfg,&cas,&mut memo).unwrap();
        assert_eq!((migrate.executed_tasks,migrate.cache_hits),(1,3));
        assert_eq!(memo.entries[&key].output_hash,current.output_hash);
    }
    for bad in [0,1,2,3] {
        let mut stale = bundle.clone();
        match bad {
          0 => { stale.as_object_mut().unwrap().remove("qa_contract_version"); stale.as_object_mut().unwrap().remove("coverage_complete"); },
          1 => { stale["qa_contract_version"] = serde_json::json!("obsolete"); },
          2 => { stale["gate"] = serde_json::json!("PassScope"); },
          _ => { stale["qa_contract_version"] = serde_json::json!("0.1.1"); }
        }
        let (h, _) = cas.put(serde_json::to_vec(&stale).unwrap());
        let e = memo.entries.get_mut(&key).unwrap();
        e.output_hash = h.clone(); e.semantic_digest = h;
        let r = run_cluster_dag("epoch_bad_payload", &tasks, &cfg, &cas, &mut memo).unwrap();
        assert_eq!((r.executed_tasks, r.cache_hits), (1, 3));
        assert_eq!(memo.entries[&key].output_hash, current.output_hash);
    }
    assert_eq!(cold.dag_reassembly_sha256, warm.dag_reassembly_sha256);
}
