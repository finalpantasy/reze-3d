use reze_farm::cas::CasStore;
use reze_farm::coordinator::{run_cluster_dag, FarmConfig, FarmMemoCache};
use reze_farm::dag::{execute_task, FarmTaskSpec, TaskKind, TaskParams};
use reze_farm::protocol::{read_frame, write_frame, BlobDataMsg, MsgType};
use std::collections::HashMap;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;

#[test]
fn probe_farm_coordinator_validation_cas_protocol_and_execute_task_edges() {
    let cas = Arc::new(CasStore::new());
    let mut memo = FarmMemoCache::new();

    // 1. 0 workers and empty DAG must return Err cleanly
    let one_task = vec![FarmTaskSpec {
        id: 0,
        key: "t0".into(),
        kind: TaskKind::MeshGen,
        deps: vec![],
        params: TaskParams {
            asset_idx: 0,
            tex_size: 64,
            render_w: 64,
            render_h: 64,
            metadata_tag: "v1".into(),
        },
    }];
    assert!(
        run_cluster_dag(
            "zero_workers",
            &one_task,
            &FarmConfig {
                workers: 0,
                kill_worker_at_completed: None,
                speculative_threshold_ms: None,
            },
            &cas,
            &mut memo,
        )
        .is_err()
    );
    assert!(
        run_cluster_dag(
            "empty_dag",
            &[],
            &FarmConfig {
                workers: 1,
                kill_worker_at_completed: None,
                speculative_threshold_ms: None,
            },
            &cas,
            &mut memo,
        )
        .is_err()
    );

    // 2. CAS concurrent puts & corrupt hash rejection
    let mut handles = Vec::new();
    for i in 0..8usize {
        let cas_c = Arc::clone(&cas);
        handles.push(thread::spawn(move || {
            let payload = format!("blob-{i}").into_bytes();
            let (h, _) = cas_c.put(payload.clone());
            assert_eq!(cas_c.get(&h), Some(payload));
            assert!(cas_c.put_with_expected_hash("deadbeef", vec![1, 2, 3]).is_err());
        }));
    }
    for h in handles {
        h.join().unwrap();
    }

    // 3. Protocol frame corruption: invalid lengths & unknown msg_type & truncated json_len
    let bad_frames: Vec<Vec<u8>> = vec![
        vec![0, 0, 0, 0],                                     // total_len = 0 (< 5)
        vec![4, 0, 0, 0, 1, 0, 0, 0],                         // total_len = 4 (< 5)
        vec![0xFF, 0xFF, 0xFF, 0x7F],                         // total_len > 256MB
        vec![5, 0, 0, 0, 250, 0, 0, 0, 0],                    // unknown MsgType 250
        vec![6, 0, 0, 0, 5, 99, 0, 0, 0, 0],                  // json_len=99 > total_len=6
    ];
    for frame in bad_frames {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let t = thread::spawn(move || {
            let mut s = TcpStream::connect(addr).unwrap();
            let _ = s.write_all(&frame);
        });
        let (mut srv, _) = listener.accept().unwrap();
        assert!(read_frame(&mut srv).is_err(), "malformed frame should return Err");
        t.join().unwrap();
    }

    // Valid roundtrip still works
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let t = thread::spawn(move || {
        let mut s = TcpStream::connect(addr).unwrap();
        write_frame(
            &mut s,
            MsgType::BlobData,
            &BlobDataMsg {
                hash: "h".into(),
                found: false,
            },
            &[],
        )
        .unwrap();
    });
    let (mut srv, _) = listener.accept().unwrap();
    assert!(read_frame(&mut srv).is_ok());
    t.join().unwrap();

    // 4. execute_task error paths: missing inputs, invalid JSON, tex_size=0, render 0x0
    let empty_inputs = HashMap::new();
    assert!(execute_task(TaskKind::LodGen, &one_task[0].params, &empty_inputs).is_err());
    assert!(execute_task(TaskKind::ExportAndQa, &one_task[0].params, &empty_inputs).is_err());
    assert!(execute_task(TaskKind::CpuPbrRender, &one_task[0].params, &empty_inputs).is_err());
    let mut bad_tex = one_task[0].params.clone();
    bad_tex.tex_size = 0;
    assert!(execute_task(TaskKind::PbrTexGen, &bad_tex, &empty_inputs).is_err());
    assert!(TaskKind::parse("nonexistent_kind").is_err());
}

#[test]
fn bug_repro_farm_oob_dependency_index_panics_instead_of_returning_err() {
    let cas = Arc::new(CasStore::new());
    let mut memo = FarmMemoCache::new();
    let bad_tasks = vec![FarmTaskSpec {
        id: 0,
        key: "bad_dep".into(),
        kind: TaskKind::LodGen,
        deps: vec![(99, "mesh".into())],
        params: TaskParams {
            asset_idx: 0,
            tex_size: 64,
            render_w: 64,
            render_h: 64,
            metadata_tag: "v1".into(),
        },
    }];
    let res = run_cluster_dag(
        "oob_dep",
        &bad_tasks,
        &FarmConfig {
            workers: 1,
            kill_worker_at_completed: None,
            speculative_threshold_ms: None,
        },
        &cas,
        &mut memo,
    );
    assert!(
        res.is_err(),
        "BUG BH-FARM-1: out-of-bounds task dependency index must return Err, not panic"
    );
}
