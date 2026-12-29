#[path = "startup.rs"]
mod startup;

use crate::cas::{sha256_hex, CasStore};
use crate::dag::{current_qa_bundle, FarmTaskSpec, TaskKind};
use crate::protocol::{
    read_frame, require_qa_contract, write_frame, AssignTaskMsg, BlobDataMsg, CheckOutputBlobMsg, HelloMsg,
    InputBlobSpec, MsgType, OutputBlobAckMsg, RequestBlobMsg, ShutdownMsg, TaskFailedMsg,
    TaskOutputBlobMsg, WelcomeMsg,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::env;
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
#[cfg(windows)]
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoEntry {
    pub input_sig: String,
    pub output_hash: String,
    pub semantic_digest: String,
}

/// Salsa-style persistent DAG memoization cache.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct FarmMemoCache {
    pub entries: HashMap<String, MemoEntry>,
}

impl FarmMemoCache {
    pub fn new() -> Self {
        Self::default()
    }
}

#[derive(Debug, Clone)]
pub struct FarmConfig {
    pub workers: usize,
    /// If `Some(k)`, kills live worker 0 OS process via `child.kill()` once `k` tasks complete.
    pub kill_worker_at_completed: Option<usize>,
    /// If `Some(ms)`, dispatches a speculative duplicate attempt on an idle worker when an in-flight task exceeds `ms`.
    pub speculative_threshold_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FarmRunReport {
    pub label: String,
    pub workers: usize,
    pub total_tasks: usize,
    pub executed_tasks: usize,
    pub cache_hits: usize,
    pub early_cutoff_skips: usize,
    pub retries: usize,
    pub speculative_dispatches: usize,
    pub workers_killed: usize,
    pub wall_ms: f64,
    pub net_tx_bytes: u64,
    pub net_rx_bytes: u64,
    pub total_net_bytes: u64,
    pub cas_blobs: usize,
    pub cas_bytes: u64,
    pub cas_dedup_saved_bytes: u64,
    pub dag_reassembly_sha256: String,
    pub task_output_hashes: Vec<(String, String)>,
}

pub fn resolve_farm_exe() -> Result<PathBuf, String> {
    let exe_name = format!("reze-farm{}", std::env::consts::EXE_SUFFIX);
    if let Ok(cur) = env::current_exe() {
        let stem = cur
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if stem == "reze-farm" {
            return Ok(cur);
        }
        // In `cargo test`, test exe sits in `target/<profile>/deps` or `target/<profile>/build/...`
        for anc in cur.ancestors().skip(1) {
            for candidate in [
                anc.join(&exe_name),
                anc.join("release").join(&exe_name),
                anc.join("debug").join(&exe_name),
            ] {
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }
    }
    Err("unable to locate reze-farm worker binary".to_string())
}

enum CoordToWorker {
    Assign(AssignTaskMsg),
    Shutdown,
}

enum WorkerEvent {
    Completed {
        worker_id: usize,
        task_id: usize,
        output_hash: String,
        semantic_digest: String,
    },
    Failed {
        worker_id: usize,
        task_id: usize,
        attempt: u32,
        error: String,
    },
    Disconnected {
        worker_id: usize,
    },
}

struct NetCounters {
    tx_bytes: AtomicU64,
    rx_bytes: AtomicU64,
    dedup_saved_bytes: AtomicU64,
}

struct WorkerHandle {
    worker_id: usize,
    child: Child,
    tx_cmd: Sender<CoordToWorker>,
    io_threads: Vec<JoinHandle<()>>,
    alive: bool,
    busy_with: Option<(usize, u32)>,
}

fn spawn_worker_connection_threads(
    worker_id: usize,
    stream: TcpStream,
    cas: Arc<CasStore>,
    counters: Arc<NetCounters>,
    ev_tx: Sender<WorkerEvent>,
) -> Result<(Sender<CoordToWorker>, Vec<JoinHandle<()>>), String> {
    let _ = stream.set_nodelay(true);
    let mut reader_stream = stream
        .try_clone()
        .map_err(|e| format!("TCP clone failed: {e}"))?;
    let _ = reader_stream.set_nodelay(true);

    let (cmd_tx, cmd_rx): (Sender<CoordToWorker>, Receiver<CoordToWorker>) = mpsc::channel();
    let writer_stream = Arc::new(Mutex::new(stream));

    // Reader thread: handles RequestBlob, CheckOutputBlob, TaskOutputBlob, TaskFailed, EOF
    let writer_for_reader = Arc::clone(&writer_stream);
    let cas_c = Arc::clone(&cas);
    let cnt_r = Arc::clone(&counters);
    let ev_r = ev_tx.clone();
    let reader_join = thread::spawn(move || {
        loop {
            let (mt, jb, _, rbytes) = match read_frame(&mut reader_stream) {
                Ok(f) => f,
                Err(_) => {
                    let _ = ev_r.send(WorkerEvent::Disconnected { worker_id });
                    break;
                }
            };
            cnt_r.rx_bytes.fetch_add(rbytes, Ordering::Relaxed);

            match mt {
                MsgType::RequestBlob => {
                    let Ok(req) = serde_json::from_slice::<RequestBlobMsg>(&jb) else {
                        let _ = ev_r.send(WorkerEvent::Disconnected { worker_id });
                        break;
                    };
                    let blob_opt = cas_c.get(&req.hash);
                    let hdr = BlobDataMsg {
                        hash: req.hash,
                        found: blob_opt.is_some(),
                    };
                    let bytes = blob_opt.unwrap_or_default();
                    let wres = {
                        let mut ws = writer_for_reader.lock().expect("writer lock");
                        write_frame(&mut ws, MsgType::BlobData, &hdr, &bytes)
                    };
                    match wres {
                        Ok(wb) => {
                            cnt_r.tx_bytes.fetch_add(wb, Ordering::Relaxed);
                        }
                        Err(_) => {
                            let _ = ev_r.send(WorkerEvent::Disconnected { worker_id });
                            break;
                        }
                    }
                }
                MsgType::CheckOutputBlob => {
                    let Ok(chk) = serde_json::from_slice::<CheckOutputBlobMsg>(&jb) else {
                        let _ = ev_r.send(WorkerEvent::Disconnected { worker_id });
                        break;
                    };
                    let need_blob = !cas_c.contains(&chk.output_hash);
                    if !need_blob {
                        cnt_r
                            .dedup_saved_bytes
                            .fetch_add(chk.output_len, Ordering::Relaxed);
                    }
                    let ack = OutputBlobAckMsg { need_blob };
                    let wres = {
                        let mut ws = writer_for_reader.lock().expect("writer lock");
                        write_frame(&mut ws, MsgType::OutputBlobAck, &ack, &[])
                    };
                    match wres {
                        Ok(wb) => {
                            cnt_r.tx_bytes.fetch_add(wb, Ordering::Relaxed);
                        }
                        Err(_) => {
                            let _ = ev_r.send(WorkerEvent::Disconnected { worker_id });
                            break;
                        }
                    }
                    if !need_blob {
                        let _ = ev_r.send(WorkerEvent::Completed {
                            worker_id,
                            task_id: chk.task_id,
                            output_hash: chk.output_hash,
                            semantic_digest: chk.semantic_digest,
                        });
                        continue;
                    }
                    // Wait for TaskOutputBlob frame immediately following
                    let (mt2, jb2, blob2, rbytes2) = match read_frame(&mut reader_stream) {
                        Ok(f) => f,
                        Err(_) => {
                            let _ = ev_r.send(WorkerEvent::Disconnected { worker_id });
                            break;
                        }
                    };
                    cnt_r.rx_bytes.fetch_add(rbytes2, Ordering::Relaxed);
                    if mt2 != MsgType::TaskOutputBlob {
                        let _ = ev_r.send(WorkerEvent::Disconnected { worker_id });
                        break;
                    }
                    let Ok(push) = serde_json::from_slice::<TaskOutputBlobMsg>(&jb2) else {
                        let _ = ev_r.send(WorkerEvent::Disconnected { worker_id });
                        break;
                    };
                    if let Err(e) = cas_c.put_with_expected_hash(&push.output_hash, blob2) {
                        let _ = ev_r.send(WorkerEvent::Failed {
                            worker_id,
                            task_id: push.task_id,
                            attempt: push.attempt,
                            error: e,
                        });
                    } else {
                        let _ = ev_r.send(WorkerEvent::Completed {
                            worker_id,
                            task_id: push.task_id,
                            output_hash: chk.output_hash,
                            semantic_digest: chk.semantic_digest,
                        });
                    }
                }
                MsgType::TaskFailed => {
                    if let Ok(fail) = serde_json::from_slice::<TaskFailedMsg>(&jb) {
                        let _ = ev_r.send(WorkerEvent::Failed {
                            worker_id,
                            task_id: fail.task_id,
                            attempt: fail.attempt,
                            error: fail.error,
                        });
                    } else {
                        let _ = ev_r.send(WorkerEvent::Disconnected { worker_id });
                        break;
                    }
                }
                _ => {
                    let _ = ev_r.send(WorkerEvent::Disconnected { worker_id });
                    break;
                }
            }
        }
    });

    // Writer thread: dispatches AssignTask and Shutdown commands
    let cnt_w = Arc::clone(&counters);
    let writer_join = thread::spawn(move || {
        while let Ok(cmd) = cmd_rx.recv() {
            match cmd {
                CoordToWorker::Assign(task_msg) => {
                    let wres = {
                        let mut ws = writer_stream.lock().expect("writer lock");
                        write_frame(&mut ws, MsgType::AssignTask, &task_msg, &[])
                    };
                    match wres {
                        Ok(wb) => {
                            cnt_w.tx_bytes.fetch_add(wb, Ordering::Relaxed);
                        }
                        Err(_) => break,
                    }
                }
                CoordToWorker::Shutdown => {
                    let msg = ShutdownMsg {
                        reason: "dag_complete".to_string(),
                    };
                    let wres = {
                        let mut ws = writer_stream.lock().expect("writer lock");
                        write_frame(&mut ws, MsgType::Shutdown, &msg, &[])
                    };
                    if let Ok(wb) = wres {
                        cnt_w.tx_bytes.fetch_add(wb, Ordering::Relaxed);
                    }
                    break;
                }
            }
        }
    });

    Ok((cmd_tx, vec![reader_join, writer_join]))
}

#[derive(Debug, Clone)]
struct CompletedInfo {
    output_hash: String,
    semantic_digest: String,
}

fn compute_task_input_sig(
    task: &FarmTaskSpec,
    completed: &[Option<CompletedInfo>],
) -> String {
    let mut buf = Vec::with_capacity(256);
    buf.extend_from_slice(task.kind.as_str().as_bytes());
    buf.push(0);
    buf.extend_from_slice(&task.params.input_canonical_bytes());
    if task.kind == TaskKind::ExportAndQa {
        buf.extend_from_slice(b"\0qa-contract\0");
        buf.extend_from_slice(reze_qa::QA_CONTRACT_VERSION.as_bytes());
    }
    for (dep_id, role) in &task.deps {
        buf.push(0);
        buf.extend_from_slice(role.as_bytes());
        buf.push(b':');
        if let Some(ref c) = completed[*dep_id] {
            buf.extend_from_slice(c.semantic_digest.as_bytes());
        }
    }
    sha256_hex(&buf)
}

fn current_task_output(task: &FarmTaskSpec, cas: &CasStore, output_hash: &str, semantic_digest: &str) -> bool {
    if task.kind != TaskKind::ExportAndQa {
        return cas.contains(output_hash);
    }
    semantic_digest == output_hash && cas.get(output_hash).is_some_and(|bytes| {
        sha256_hex(&bytes) == output_hash && current_qa_bundle(&bytes)
    })
}

fn try_memo_or_enqueue(
    tid: usize,
    tasks: &[FarmTaskSpec],
    cas: &CasStore,
    memo: &FarmMemoCache,
    completed: &mut [Option<CompletedInfo>],
    completed_count: &mut usize,
    cache_hits: &mut usize,
    early_cutoff_skips: &mut usize,
    ready_queue: &mut VecDeque<usize>,
    dependents: &[Vec<usize>],
    remaining_deps: &mut [usize],
) {
    let mut stack = vec![tid];
    while let Some(cur) = stack.pop() {
        if completed[cur].is_some() {
            continue;
        }
        let t = &tasks[cur];
        let sig = compute_task_input_sig(t, completed);
        if let Some(entry) = memo.entries.get(&t.key) {
            if entry.input_sig == sig && current_task_output(t, cas, &entry.output_hash, &entry.semantic_digest) {
                *cache_hits += 1;
                if !t.deps.is_empty() {
                    *early_cutoff_skips += 1;
                }
                completed[cur] = Some(CompletedInfo {
                    output_hash: entry.output_hash.clone(),
                    semantic_digest: entry.semantic_digest.clone(),
                });
                *completed_count += 1;
                for &dep_child in &dependents[cur] {
                    remaining_deps[dep_child] -= 1;
                    if remaining_deps[dep_child] == 0 {
                        stack.push(dep_child);
                    }
                }
                continue;
            }
        }
        ready_queue.push_back(cur);
    }
}

pub fn run_cluster_dag(
    label: &str,
    tasks: &[FarmTaskSpec],
    cfg: &FarmConfig,
    cas: &Arc<CasStore>,
    memo: &mut FarmMemoCache,
) -> Result<FarmRunReport, String> {
    if cfg.workers == 0 {
        return Err("workers must be >= 1".to_string());
    }
    if tasks.is_empty() {
        return Err("DAG cannot be empty".to_string());
    }

    let n = tasks.len();
    let mut dependents = vec![Vec::<usize>::new(); n];
    let mut remaining_deps = vec![0usize; n];
    for (idx, t) in tasks.iter().enumerate() {
        let mut seen_deps = std::collections::HashSet::with_capacity(t.deps.len());
        for (d, _) in &t.deps {
            if *d >= n {
                return Err(format!(
                    "task {} ('{}') references out-of-bounds dependency index {} (len={})",
                    idx, t.key, d, n
                ));
            }
            if *d == idx {
                return Err(format!(
                    "task {} ('{}') depends on itself (cycle)",
                    idx, t.key
                ));
            }
            if seen_deps.insert(*d) {
                dependents[*d].push(idx);
                remaining_deps[idx] += 1;
            }
        }
    }

    // Validate acyclicity via Kahn's topological sort before spawning worker processes
    {
        let mut indeg = remaining_deps.clone();
        let mut q: VecDeque<usize> = (0..n).filter(|&i| indeg[i] == 0).collect();
        let mut visited = 0usize;
        while let Some(u) = q.pop_front() {
            visited += 1;
            for &v in &dependents[u] {
                indeg[v] -= 1;
                if indeg[v] == 0 {
                    q.push_back(v);
                }
            }
        }
        if visited != n {
            let cyclic: Vec<&str> = indeg
                .iter()
                .enumerate()
                .filter_map(|(i, &d)| (d > 0).then_some(tasks[i].key.as_str()))
                .collect();
            return Err(format!(
                "dependency cycle detected in farm DAG involving tasks: {}",
                cyclic.join(", ")
            ));
        }
    }

    let farm_exe = resolve_farm_exe()?;
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("coordinator TcpListener::bind failed: {e}"))?;
    listener.set_nonblocking(true).map_err(|e| format!("listener mode: {e}"))?;
    let listen_addr = listener
        .local_addr()
        .map_err(|e| format!("local_addr failed: {e}"))?
        .to_string();

    let counters = Arc::new(NetCounters {
        tx_bytes: AtomicU64::new(0),
        rx_bytes: AtomicU64::new(0),
        dedup_saved_bytes: AtomicU64::new(0),
    });
    let (ev_tx, ev_rx) = mpsc::channel::<WorkerEvent>();

    // Spawn N real OS worker daemon processes
    let mut spawned_children: HashMap<usize, Child> = HashMap::with_capacity(cfg.workers);
    for wid in 0..cfg.workers {
        let child = match Command::new(&farm_exe)
            .args(["worker", "--connect", &listen_addr, "--worker-id", &wid.to_string()])
            .env("RAYON_NUM_THREADS", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                for (_, mut ch) in spawned_children.drain() {
                    let _ = ch.kill();
                    let _ = ch.wait();
                }
                return Err(format!(
                    "failed spawning worker {wid} '{}': {e}",
                    farm_exe.display()
                ));
            }
        };
        spawned_children.insert(wid, child);
    }

    let mut workers: Vec<Option<WorkerHandle>> = (0..cfg.workers).map(|_| None).collect();
    let handshake_res: Result<(), String> = (|| {
        // One budget across the entire pool. No timeout on actual render traffic.
        let deadline = Instant::now() + Duration::from_secs(120);
        for _ in 0..cfg.workers {
            let mut stream = startup::accept(&listener, &mut spawned_children, deadline)?;
            let _ = stream.set_nodelay(true);
            let (mt, jb, _, rbytes) =
                read_frame(&mut startup::Greeting(&mut stream, deadline)).map_err(|e| format!("worker Hello read failed: {e}"))?;
            counters.rx_bytes.fetch_add(rbytes, Ordering::Relaxed);
            if mt != MsgType::Hello {
                return Err(format!("expected Hello from worker, got {:?}", mt));
            }
            let hello: HelloMsg =
                serde_json::from_slice(&jb).map_err(|e| format!("Hello JSON: {e}"))?;
            require_qa_contract(hello.qa_contract_version.as_deref())?;
            let wid = hello.worker_id;
            if wid >= cfg.workers || workers[wid].is_some() {
                return Err(format!("invalid or duplicate worker_id {wid}"));
            }
            let welcome = WelcomeMsg { worker_id: wid, qa_contract_version: Some(reze_qa::QA_CONTRACT_VERSION.into()) };
            stream.set_read_timeout(None).map_err(|e| e.to_string())?;
            stream.set_write_timeout(Some(startup::welcome_timeout(deadline)?)).map_err(|e| e.to_string())?;
            let wb = write_frame(&mut stream, MsgType::Welcome, &welcome, &[])
                .map_err(|e| format!("Welcome write failed: {e}"))?;
            counters.tx_bytes.fetch_add(wb, Ordering::Relaxed);

            stream.set_write_timeout(None).map_err(|e| e.to_string())?;
            let (tx_cmd, io_threads) = spawn_worker_connection_threads(
                wid,
                stream,
                Arc::clone(cas),
                Arc::clone(&counters),
                ev_tx.clone(),
            )?;
            let child = spawned_children
                .remove(&wid)
                .ok_or_else(|| format!("unexpected worker_id {wid}"))?;
            workers[wid] = Some(WorkerHandle {
                worker_id: wid,
                child,
                tx_cmd,
                io_threads,
                alive: true,
                busy_with: None,
            });
        }
        Ok(())
    })();
    drop(listener);
    if let Err(e) = handshake_res {
        for (_, mut ch) in spawned_children.drain() {
            let _ = ch.kill();
            let _ = ch.wait();
        }
        for mut w in workers.into_iter().flatten() {
            let _ = w.tx_cmd.send(CoordToWorker::Shutdown);
            drop(w.tx_cmd);
            let _ = w.child.kill();
            let _ = w.child.wait();
            for j in w.io_threads {
                let _ = j.join();
            }
        }
        return Err(e);
    }
    let mut workers: Vec<WorkerHandle> = workers.into_iter().map(|w| w.unwrap()).collect();

    // Start timed DAG execution
    let t_wall = Instant::now();
    let mut completed: Vec<Option<CompletedInfo>> = vec![None; n];
    let mut completed_count = 0usize;
    let mut executed_tasks = 0usize;
    let mut cache_hits = 0usize;
    let mut early_cutoff_skips = 0usize;
    let mut retries = 0usize;
    let mut speculative_dispatches = 0usize;
    let mut workers_killed = 0usize;
    let mut kill_triggered = false;

    let mut ready_queue: VecDeque<usize> = VecDeque::new();
    let mut next_attempt = vec![1u32; n];
    let mut task_failures = vec![0u32; n];
    const MAX_TASK_FAILURES: u32 = 3;
    // task_id -> Vec<(worker_id, attempt, started_at)>
    let mut in_flight: HashMap<usize, Vec<(usize, u32, Instant)>> = HashMap::new();

    let initial_roots: Vec<usize> = (0..n).filter(|&idx| remaining_deps[idx] == 0).collect();
    for idx in initial_roots {
        try_memo_or_enqueue(
            idx,
            tasks,
            cas,
            memo,
            &mut completed,
            &mut completed_count,
            &mut cache_hits,
            &mut early_cutoff_skips,
            &mut ready_queue,
            &dependents,
            &mut remaining_deps,
        );
    }

    let make_assign_msg = |tid: usize, attempt: u32, completed: &[Option<CompletedInfo>]| {
        let t = &tasks[tid];
        let input_blobs = t
            .deps
            .iter()
            .map(|(dep_id, role)| InputBlobSpec {
                role: role.clone(),
                hash: completed[*dep_id].as_ref().unwrap().output_hash.clone(),
            })
            .collect();
        AssignTaskMsg {
            task_id: tid,
            task_key: t.key.clone(),
            attempt,
            kind: t.kind.as_str().to_string(),
            params_json: serde_json::to_string(&t.params).unwrap_or_default(),
            input_blobs,
        }
    };

    let shutdown_workers = |workers: Vec<WorkerHandle>, force_kill: bool| {
        for mut w in workers {
            let _ = w.tx_cmd.send(CoordToWorker::Shutdown);
            drop(w.tx_cmd);
            if force_kill && w.alive {
                let _ = w.child.kill();
            }
            let _ = w.child.wait();
            for j in w.io_threads {
                let _ = j.join();
            }
        }
    };

    while completed_count < n {
        // Assign ready tasks to idle alive workers
        for w in &mut workers {
            if w.alive && w.busy_with.is_none() {
                if let Some(tid) = ready_queue.pop_front() {
                    let att = next_attempt[tid];
                    next_attempt[tid] += 1;
                    let msg = make_assign_msg(tid, att, &completed);
                    if w.tx_cmd.send(CoordToWorker::Assign(msg)).is_ok() {
                        w.busy_with = Some((tid, att));
                        in_flight
                            .entry(tid)
                            .or_default()
                            .push((w.worker_id, att, Instant::now()));
                    } else {
                        w.alive = false;
                        ready_queue.push_front(tid);
                    }
                }
            }
        }

        // Speculative duplicate dispatch for stragglers if enabled
        if let Some(thresh_ms) = cfg.speculative_threshold_ms {
            let now = Instant::now();
            let mut straggler: Option<usize> = None;
            for (&tid, attempts) in &in_flight {
                if completed[tid].is_none() && attempts.len() == 1 {
                    if now.duration_since(attempts[0].2).as_secs_f64() * 1000.0 >= thresh_ms as f64 {
                        straggler = Some(tid);
                        break;
                    }
                }
            }
            if let Some(tid) = straggler {
                if let Some(idle_w) = workers.iter_mut().find(|w| w.alive && w.busy_with.is_none()) {
                    let att = next_attempt[tid];
                    next_attempt[tid] += 1;
                    let msg = make_assign_msg(tid, att, &completed);
                    if idle_w.tx_cmd.send(CoordToWorker::Assign(msg)).is_ok() {
                        idle_w.busy_with = Some((tid, att));
                        in_flight
                            .entry(tid)
                            .or_default()
                            .push((idle_w.worker_id, att, Instant::now()));
                        speculative_dispatches += 1;
                    }
                }
            }
        }

    // Kill live worker 0 mid-DAG while it has an active in-flight task
        if !kill_triggered {
            if let Some(kill_at) = cfg.kill_worker_at_completed {
                if completed_count >= kill_at
                    && workers.len() > 1
                    && workers[0].alive
                    && workers[0].busy_with.is_some()
                {
                    kill_triggered = true;
                    let _ = workers[0].child.kill();
                    workers_killed += 1;
                }
            }
        }

        let timeout = if cfg.speculative_threshold_ms.is_some() {
            Duration::from_millis(10)
        } else {
            Duration::from_secs(30)
        };
        let ev = match ev_rx.recv_timeout(timeout) {
            Ok(ev) => ev,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if cfg.speculative_threshold_ms.is_some() {
                    continue;
                }
                shutdown_workers(workers, true);
                return Err("coordinator timed out waiting for worker event".to_string());
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                shutdown_workers(workers, true);
                return Err("all worker event channels disconnected".to_string());
            }
        };

        match ev {
            WorkerEvent::Completed {
                worker_id,
                task_id,
                output_hash,
                semantic_digest,
            } => {
                workers[worker_id].busy_with = None;
                if completed[task_id].is_none() {
                    if !current_task_output(&tasks[task_id], cas, &output_hash, &semantic_digest) {
                        shutdown_workers(workers, true);
                        return Err(format!("task {task_id} returned missing or incompatible output"));
                    }
                    executed_tasks += 1;
                    let sig = compute_task_input_sig(&tasks[task_id], &completed);
                    memo.entries.insert(
                        tasks[task_id].key.clone(),
                        MemoEntry {
                            input_sig: sig,
                            output_hash: output_hash.clone(),
                            semantic_digest: semantic_digest.clone(),
                        },
                    );
                    completed[task_id] = Some(CompletedInfo {
                        output_hash,
                        semantic_digest,
                    });
                    completed_count += 1;
                    in_flight.remove(&task_id);

                    for &dep_child in &dependents[task_id] {
                        remaining_deps[dep_child] -= 1;
                        if remaining_deps[dep_child] == 0 {
                            try_memo_or_enqueue(
                                dep_child,
                                tasks,
                                cas,
                                memo,
                                &mut completed,
                                &mut completed_count,
                                &mut cache_hits,
                                &mut early_cutoff_skips,
                                &mut ready_queue,
                                &dependents,
                                &mut remaining_deps,
                            );
                        }
                    }
                }
            }
            WorkerEvent::Failed {
                worker_id,
                task_id,
                attempt,
                error,
            } => {
                workers[worker_id].busy_with = None;
                task_failures[task_id] += 1;
                if let Some(atts) = in_flight.get_mut(&task_id) {
                    atts.retain(|&(wid, att, _)| !(wid == worker_id && att == attempt));
                    if task_failures[task_id] > MAX_TASK_FAILURES {
                        shutdown_workers(workers, true);
                        return Err(format!(
                            "task {} ('{}') exceeded max retries ({}): {error}",
                            task_id, tasks[task_id].key, MAX_TASK_FAILURES
                        ));
                    }
                    if atts.is_empty() && completed[task_id].is_none() {
                        retries += 1;
                        ready_queue.push_front(task_id);
                    }
                }
                if workers.iter().filter(|w| w.alive).count() == 0 {
                    shutdown_workers(workers, true);
                    return Err(format!("task {task_id} failed with no surviving workers: {error}"));
                }
            }
            WorkerEvent::Disconnected { worker_id } => {
                workers[worker_id].alive = false;
                if let Some((tid, att)) = workers[worker_id].busy_with.take() {
                    if let Some(atts) = in_flight.get_mut(&tid) {
                        atts.retain(|&(wid, a, _)| !(wid == worker_id && a == att));
                        if atts.is_empty() && completed[tid].is_none() {
                            retries += 1;
                            ready_queue.push_front(tid);
                        }
                    }
                }
                if workers.iter().filter(|w| w.alive).count() == 0 && completed_count < n {
                    shutdown_workers(workers, true);
                    return Err("all worker processes disconnected before DAG completed".to_string());
                }
            }
        }
    }

    let wall_ms = t_wall.elapsed().as_secs_f64() * 1000.0;

    // Cleanly shut down all worker OS processes and close command channels before joining I/O threads
    shutdown_workers(workers, false);

    // Deterministic SHA-256 reassembly sorted by task key
    let mut task_output_hashes: Vec<(String, String)> = tasks
        .iter()
        .enumerate()
        .map(|(i, t)| (t.key.clone(), completed[i].as_ref().unwrap().output_hash.clone()))
        .collect();
    task_output_hashes.sort_by(|a, b| a.0.cmp(&b.0));

    let mut reassembly_buf = Vec::with_capacity(n * 96);
    for (k, h) in &task_output_hashes {
        reassembly_buf.extend_from_slice(k.as_bytes());
        reassembly_buf.push(b':');
        reassembly_buf.extend_from_slice(h.as_bytes());
        reassembly_buf.push(b'\n');
    }
    let dag_reassembly_sha256 = sha256_hex(&reassembly_buf);

    let net_tx_bytes = counters.tx_bytes.load(Ordering::Relaxed);
    let net_rx_bytes = counters.rx_bytes.load(Ordering::Relaxed);
    let cas_dedup_saved_bytes = counters.dedup_saved_bytes.load(Ordering::Relaxed);
    let cas_stats = cas.stats();

    Ok(FarmRunReport {
        label: label.to_string(),
        workers: cfg.workers,
        total_tasks: n,
        executed_tasks,
        cache_hits,
        early_cutoff_skips,
        retries,
        speculative_dispatches,
        workers_killed,
        wall_ms,
        net_tx_bytes,
        net_rx_bytes,
        total_net_bytes: net_tx_bytes + net_rx_bytes,
        cas_blobs: cas_stats.blob_count,
        cas_bytes: cas_stats.total_bytes,
        cas_dedup_saved_bytes,
        dag_reassembly_sha256,
        task_output_hashes,
    })
}

#[cfg(test)]
mod qa_epoch_output_tests {
    use super::*;
    #[test]
    fn prior_epoch_task_output_rejected_even_with_matching_cas_hash(){
        let tasks=crate::dag::build_100_task_production_dag(64,32,32);
        let qa=tasks.iter().find(|t|t.kind==TaskKind::ExportAndQa).unwrap();
        let ordinary=tasks.iter().find(|t|t.kind!=TaskKind::ExportAndQa).unwrap();
        let cas=CasStore::new();
        let mut bundle=serde_json::json!({
            "glb_sha256":"a".repeat(64),"glb_len":12,"gate":"Review",
            "total_triangles":1,"receipt_digest":"b".repeat(64),
            "qa_contract_version":"0.1.1","coverage_complete":false
        });
        let (old,_)=cas.put(serde_json::to_vec(&bundle).unwrap());
        // The predicate is shared by live TaskOutputBlob and memo hits.
        assert!(!current_task_output(qa,&cas,&old,&old));
        assert!(current_task_output(ordinary,&cas,&old,&old));
        bundle["qa_contract_version"]=serde_json::json!(reze_qa::QA_CONTRACT_VERSION);
        let (current,_)=cas.put(serde_json::to_vec(&bundle).unwrap());
        assert_eq!(reze_qa::QA_CONTRACT_VERSION,"0.1.3");
        assert!(current_task_output(qa,&cas,&current,&current));
        assert!(!current_task_output(qa,&cas,&current,&old));
    }
}
