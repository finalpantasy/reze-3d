use crate::cas::sha256_hex;
use crate::dag::{execute_task, TaskKind, TaskParams};
use crate::protocol::{
    read_frame, require_qa_contract, write_frame, AssignTaskMsg, BlobDataMsg, CheckOutputBlobMsg, HelloMsg, MsgType,
    OutputBlobAckMsg, RequestBlobMsg, TaskFailedMsg, TaskOutputBlobMsg, WelcomeMsg,
};
use std::collections::HashMap;
use std::net::TcpStream;
use std::time::Instant;

pub fn run_worker_daemon(connect_addr: &str, worker_id: usize) -> Result<(), String> {
    let mut stream = TcpStream::connect(connect_addr)
        .map_err(|e| format!("worker {worker_id} TCP connect '{connect_addr}' failed: {e}"))?;
    let _ = stream.set_nodelay(true);

    let hello = HelloMsg {
        worker_id,
        pid: std::process::id(),
        qa_contract_version: Some(reze_qa::QA_CONTRACT_VERSION.into()),
    };
    write_frame(&mut stream, MsgType::Hello, &hello, &[])
        .map_err(|e| format!("worker {worker_id} hello write failed: {e}"))?;

    let (msg_type, json_bytes, _, _) = read_frame(&mut stream)
        .map_err(|e| format!("worker {worker_id} welcome read failed: {e}"))?;
    if msg_type != MsgType::Welcome {
        return Err(format!(
            "worker {worker_id} expected Welcome, got {:?}",
            msg_type
        ));
    }
    let welcome: WelcomeMsg =
        serde_json::from_slice(&json_bytes).map_err(|e| format!("Welcome JSON: {e}"))?;
    require_qa_contract(welcome.qa_contract_version.as_deref())?;

    let mut local_cas: HashMap<String, Vec<u8>> = HashMap::new();

    loop {
        let (mt, jb, _, _) = match read_frame(&mut stream) {
            Ok(f) => f,
            Err(e) => {
                // Coordinator closed or dropped connection
                if e.kind() == std::io::ErrorKind::UnexpectedEof {
                    break;
                }
                return Err(format!("worker {worker_id} read error: {e}"));
            }
        };

        match mt {
            MsgType::Shutdown => break,
            MsgType::AssignTask => {
                let task: AssignTaskMsg =
                    serde_json::from_slice(&jb).map_err(|e| format!("AssignTask JSON: {e}"))?;

                let mut inputs = HashMap::with_capacity(task.input_blobs.len());
                let mut fetch_err = None;
                for spec in &task.input_blobs {
                    if let Some(blob) = local_cas.get(&spec.hash) {
                        inputs.insert(spec.role.clone(), blob.clone());
                        continue;
                    }
                    let req = RequestBlobMsg {
                        hash: spec.hash.clone(),
                    };
                    if let Err(e) = write_frame(&mut stream, MsgType::RequestBlob, &req, &[]) {
                        fetch_err = Some(format!("RequestBlob write failed: {e}"));
                        break;
                    }
                    match read_frame(&mut stream) {
                        Ok((MsgType::BlobData, bjson, bdata, _)) => {
                            let hdr: BlobDataMsg = match serde_json::from_slice(&bjson) {
                                Ok(h) => h,
                                Err(e) => {
                                    fetch_err = Some(format!("BlobData JSON: {e}"));
                                    break;
                                }
                            };
                            if !hdr.found || hdr.hash != spec.hash {
                                fetch_err = Some(format!("missing CAS blob {}", spec.hash));
                                break;
                            }
                            let actual = sha256_hex(&bdata);
                            if actual != spec.hash {
                                fetch_err = Some(format!(
                                    "CAS blob corrupt: expected {}, got {}",
                                    spec.hash, actual
                                ));
                                break;
                            }
                            local_cas.insert(spec.hash.clone(), bdata.clone());
                            inputs.insert(spec.role.clone(), bdata);
                        }
                        Ok((other, _, _, _)) => {
                            fetch_err = Some(format!("expected BlobData, got {:?}", other));
                            break;
                        }
                        Err(e) => {
                            fetch_err = Some(format!("BlobData read failed: {e}"));
                            break;
                        }
                    }
                }

                if let Some(err) = fetch_err {
                    let fail = TaskFailedMsg {
                        task_id: task.task_id,
                        attempt: task.attempt,
                        error: err,
                    };
                    write_frame(&mut stream, MsgType::TaskFailed, &fail, &[])
                        .map_err(|e| format!("TaskFailed write: {e}"))?;
                    continue;
                }

                let t_exec = Instant::now();
                let exec_res = (|| -> Result<(Vec<u8>, String), String> {
                    let kind = TaskKind::parse(&task.kind)?;
                    let params: TaskParams = serde_json::from_str(&task.params_json)
                        .map_err(|e| format!("TaskParams JSON: {e}"))?;
                    execute_task(kind, &params, &inputs)
                })();
                let compute_ms = t_exec.elapsed().as_secs_f64() * 1000.0;

                match exec_res {
                    Ok((out_bytes, semantic_digest)) => {
                        let out_hash = sha256_hex(&out_bytes);
                        let out_len = out_bytes.len() as u64;
                        local_cas.insert(out_hash.clone(), out_bytes.clone());

                        let check = CheckOutputBlobMsg {
                            task_id: task.task_id,
                            attempt: task.attempt,
                            output_hash: out_hash.clone(),
                            semantic_digest,
                            output_len: out_len,
                            compute_ms,
                        };
                        write_frame(&mut stream, MsgType::CheckOutputBlob, &check, &[])
                            .map_err(|e| format!("CheckOutputBlob write: {e}"))?;

                        let (ack_t, ack_jb, _, _) = read_frame(&mut stream)
                            .map_err(|e| format!("OutputBlobAck read: {e}"))?;
                        if ack_t != MsgType::OutputBlobAck {
                            return Err(format!("expected OutputBlobAck, got {:?}", ack_t));
                        }
                        let ack: OutputBlobAckMsg = serde_json::from_slice(&ack_jb)
                            .map_err(|e| format!("OutputBlobAck JSON: {e}"))?;
                        if ack.need_blob {
                            let push = TaskOutputBlobMsg {
                                task_id: task.task_id,
                                attempt: task.attempt,
                                output_hash: out_hash,
                            };
                            write_frame(&mut stream, MsgType::TaskOutputBlob, &push, &out_bytes)
                                .map_err(|e| format!("TaskOutputBlob write: {e}"))?;
                        }
                    }
                    Err(err) => {
                        let fail = TaskFailedMsg {
                            task_id: task.task_id,
                            attempt: task.attempt,
                            error: err,
                        };
                        write_frame(&mut stream, MsgType::TaskFailed, &fail, &[])
                            .map_err(|e| format!("TaskFailed write: {e}"))?;
                    }
                }
            }
            other => {
                return Err(format!(
                    "worker {worker_id} received unexpected msg {:?}",
                    other
                ));
            }
        }
    }

    Ok(())
}
