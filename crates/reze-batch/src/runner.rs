use crate::cache::{
    atomic_promote_move, copy_and_sha256, compute_task_cache_key_from_hashes,
    sha256_bytes, sha256_file, require_bound_pass_scope, store_in_cache_atomic_strict, try_restore_from_cache_strict,
    CompletedOutputHashes, TaskContentHashes,
};
use crate::dag::{relative_sandbox_subpath, ResolvedTask, ValidatedDag};
use reze_id::{RezeError, RezeResult};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

static SANDBOX_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRunRecord {
    pub id: String,
    pub worker_id: usize,
    pub status: String,
    pub cache_hit: bool,
    pub attempts: u32,
    pub retries: u32,
    pub retry_overhead_ms: f64,
    pub wall_ms: f64,
    pub peak_rss_bytes: u64,
    pub qa_passed: Option<bool>,
    pub cache_key: String,
    pub output_glb: Option<String>,
    pub output_glb_sha256: Option<String>,
    pub output_scene: Option<String>,
    pub output_scene_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchRunSummary {
    pub manifest_name: String,
    // Keep the requested count for existing consumers; report actual pool size separately.
    pub workers: usize,
    #[serde(default)]
    pub workers_spawned: usize,
    pub reze_exe: String,
    pub reze_qa_exe: Option<String>,
    pub inject_crash: Option<String>,
    pub total_wall_ms: f64,
    pub sum_task_wall_ms: f64,
    pub peak_worker_rss_bytes: u64,
    pub total_tasks: usize,
    pub cache_hits: usize,
    pub cache_misses: usize,
    pub total_retries: u32,
    pub retry_overhead_ms: f64,
    pub all_ok: bool,
    pub tasks: Vec<TaskRunRecord>,
}

pub struct RunOptions {
    pub workers: usize,
    pub cache_dir: PathBuf,
    pub reze_exe: PathBuf,
    pub reze_qa_exe: Option<PathBuf>,
    pub inject_crash: Option<String>,
}

#[cfg(windows)]
fn query_child_peak_rss_bytes(child: &Child) -> u64 {
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn K32GetProcessMemoryInfo(
            process: *mut core::ffi::c_void,
            ppsmemcounters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }

    let mut pmc = ProcessMemoryCounters {
        cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
        ..Default::default()
    };
    let ok = unsafe { K32GetProcessMemoryInfo(child.as_raw_handle(), &mut pmc, pmc.cb) };
    if ok != 0 {
        pmc.peak_working_set_size as u64
    } else {
        0
    }
}

#[cfg(not(windows))]
fn query_child_peak_rss_bytes(_child: &Child) -> u64 {
    0
}

// Compare a complete decoded JSON string, never a substring of a
// command or an unrelated field. Path comparison handles platform separators.
fn matches_declared_path(value: &str, target: &Path, raw_spec: Option<&str>) -> bool {
    let path = Path::new(value);
    path == target || raw_spec.is_some_and(|raw| path == Path::new(raw))
}

fn rewrite_script_paths(
    text: &str,
    manifest_dir: &Path,
    task: &ResolvedTask,
) -> RezeResult<Option<String>> {
    let mut expanded = String::with_capacity(text.len());
    let mut changed = false;
    for line in text.split_inclusive('\n') {
        // Leave non-JSON lines for the actual script parser to diagnose;
        // no speculative text replacement in comments or malformed data.
        let Ok(mut command) = serde_json::from_str::<serde_json::Value>(line) else {
            expanded.push_str(line);
            continue;
        };
        let Some(path) = command.get("path").and_then(|p| p.as_str()) else {
            expanded.push_str(line);
            continue;
        };
        let op = command.get("op").and_then(|p| p.as_str());
        // The import_glb/path and export_glb/path fields are evidenced by
        // the existing batch fixture. Other import operations are not inferred.
        let mut replacement = None;
        if op == Some("import_glb") {
            for (raw, abs) in &task.input_pairs {
                if matches_declared_path(path, abs, Some(raw)) {
                    replacement = Some(relative_sandbox_subpath(manifest_dir, raw, abs));
                    break;
                }
            }
        }
        if replacement.is_none() {
            // The older output contract already accepted explicit paths and
            // templates for both artifact types. Preserve that contract for
            // an exact top-level path field, without editing any other strings.
            for (abs, rel, raw, template, fallback) in [
                (&task.output_glb_abs, &task.output_glb_rel, task.spec.output_glb.as_deref(), "{{OUT_GLB}}", "output.glb"),
                (&task.output_scene_abs, &task.output_scene_rel, task.spec.output_scene.as_deref(), "{{OUT_SCENE}}", "output.scene.json"),
            ] {
                if path == template {
                    replacement = Some(rel.clone().unwrap_or_else(|| PathBuf::from(fallback)));
                    break;
                }
                if let (Some(abs), Some(rel)) = (abs, rel) {
                    if matches_declared_path(path, abs, raw) {
                        replacement = Some(rel.clone());
                        break;
                    }
                }
            }
        }
        if let Some(replacement) = replacement {
            let value = replacement.to_str().ok_or_else(|| RezeError::invalid(format!(
                "task '{}' sandbox path '{}' is not valid UTF-8", task.spec.id, replacement.display()
            )))?;
            command["path"] = serde_json::Value::String(value.to_owned());
            expanded.push_str(&serde_json::to_string(&command).map_err(|e| {
                RezeError::invalid(format!("failed encoding task '{}' path: {e}", task.spec.id))
            })?);
            if line.ends_with("\r\n") {
                expanded.push_str("\r\n");
            } else if line.ends_with('\n') {
                expanded.push('\n');
            }
            changed = true;
        } else {
            expanded.push_str(line);
        }
    }
    Ok(changed.then_some(expanded))
}

struct StagedTask {
    // Only this attempt owns the enclosing directory. QA intent is outside
    // the worker cwd so output discovery cannot confuse it with an artifact.
    root: PathBuf,
    sandbox_dir: PathBuf,
    script_to_run: PathBuf,
    intent_to_run: Option<PathBuf>,
    content: TaskContentHashes,
}

impl Drop for StagedTask {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn prepare_sandbox_for_task(
    manifest_dir: &Path,
    task: &ResolvedTask,
    sandbox_root: &Path,
    attempt: u32,
) -> RezeResult<StagedTask> {
    let seq = SANDBOX_SEQ.fetch_add(1, Ordering::Relaxed);
    let safe_id: String = task
        .spec
        .id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let attempt_root = sandbox_root.join(format!(
        "{}_pid{}_att{}_{}",
        safe_id,
        std::process::id(),
        attempt,
        seq
    ));
    // An input is not an output, nor may two different input files share
    // a sandbox destination. Check before creating or copying anything.
    let safe_rel = |path: &Path| {
        !path.as_os_str().is_empty()
            && path.components().all(|c| matches!(c, std::path::Component::Normal(_)))
    };
    let key = |path: &Path| -> PathBuf {
        #[cfg(windows)]
        { PathBuf::from(path.to_string_lossy().to_lowercase()) }
        #[cfg(not(windows))]
        { path.to_path_buf() }
    };
    let mut reserved = vec![key(Path::new("task_script.jsonl"))];
    for (rel, abs, fallback) in [
        (&task.output_glb_rel, &task.output_glb_abs, "output.glb"),
        (&task.output_scene_rel, &task.output_scene_abs, "output.scene.json"),
    ] {
        if let Some(rel) = rel {
            if !safe_rel(rel) {
                return Err(RezeError::invalid(format!(
                    "task '{}' unsafe sandbox output path '{}'", task.spec.id, rel.display()
                )));
            }
            reserved.push(key(rel));
        }
        if let Some(abs) = abs {
            if let Some(name) = abs.file_name() {
                reserved.push(key(Path::new(name)));
            }
            reserved.push(key(Path::new(fallback)));
        }
    }

    let mut inputs = Vec::new();
    let mut seen = HashMap::new();
    let mut input_indices = Vec::with_capacity(task.input_pairs.len());
    for (raw_in, abs_in) in &task.input_pairs {
        if !abs_in.is_file() {
            return Err(RezeError::io(format!(
                "task '{}' missing required input '{}'",
                task.spec.id,
                abs_in.display()
            )));
        }
        let rel = relative_sandbox_subpath(manifest_dir, raw_in, abs_in);
        if !safe_rel(&rel) {
            return Err(RezeError::invalid(format!(
                "task '{}' unsafe sandbox input path '{}'", task.spec.id, rel.display()
            )));
        }
        let rel_key = key(&rel);
        if reserved.iter().any(|r| rel_key.starts_with(r) || r.starts_with(&rel_key)) {
            return Err(RezeError::invalid(format!(
                "task '{}' input '{}' conflicts with sandbox output or script '{}'",
                task.spec.id, abs_in.display(), rel.display()
            )));
        }
        let source = fs::canonicalize(abs_in).map_err(|e| {
            RezeError::io(format!("failed resolving input '{}': {e}", abs_in.display()))
        })?;
        if let Some((previous, index)) = seen.get(&rel_key) {
            if previous == &source {
                input_indices.push(*index);
                continue;
            }
            return Err(RezeError::invalid(format!(
                "task '{}' different inputs map to sandbox path '{}'",
                task.spec.id, rel.display()
            )));
        }
        if seen.keys().any(|r: &PathBuf| rel_key.starts_with(r) || r.starts_with(&rel_key)) {
            return Err(RezeError::invalid(format!(
                "task '{}' conflicting sandbox input paths at '{}'",
                task.spec.id, rel.display()
            )));
        }
        let index = inputs.len();
        seen.insert(rel_key, (source, index));
        inputs.push((abs_in, rel));
        input_indices.push(index);
    }

    fs::create_dir_all(sandbox_root).map_err(|e| RezeError::io(format!(
        "failed creating sandbox root '{}': {e}", sandbox_root.display()
    )))?;
    fs::create_dir(&attempt_root).map_err(|e| RezeError::io(format!(
        "failed creating task snapshot '{}': {e}", attempt_root.display()
    )))?;
    let absolute_root = fs::canonicalize(&attempt_root).map_err(|e| {
        let _ = fs::remove_dir_all(&attempt_root);
        RezeError::io(format!("failed resolving snapshot '{}': {e}", attempt_root.display()))
    })?;
    let mut staged = StagedTask {
        root: absolute_root.clone(),
        sandbox_dir: absolute_root.join("work"),
        script_to_run: absolute_root.join("work").join("task_script.jsonl"),
        intent_to_run: None,
        content: TaskContentHashes {
            script: String::new(),
            intent: None,
            inputs: Vec::new(),
        },
    };
    let sandbox_dir = &staged.sandbox_dir;
    fs::create_dir(sandbox_dir).map_err(|e| RezeError::io(format!(
        "failed creating task sandbox '{}': {e}", sandbox_dir.display()
    )))?;
    let mut copied_hashes = Vec::with_capacity(inputs.len());
    for (abs_in, rel) in inputs {
        let dst = sandbox_dir.join(&rel);
        if let Some(p) = dst.parent() {
            fs::create_dir_all(p).map_err(|e| {
                RezeError::io(format!(
                    "failed creating input parent '{}': {e}",
                    p.display()
                ))
            })?;
        }
        // A hard link would let a write in the sandbox alter the original
        // file (or a dependent task's artifact). Copy instead.
        let digest = copy_and_sha256(abs_in, &dst)?;
        copied_hashes.push((rel, digest));
    }
    staged.content.inputs = input_indices.into_iter()
        .map(|i| copied_hashes[i].clone()).collect();

    if let Some(ref rel) = task.output_glb_rel {
        if let Some(p) = sandbox_dir.join(rel).parent() {
            fs::create_dir_all(p).map_err(|e| {
                RezeError::io(format!(
                    "failed creating sandbox output glb parent '{}': {e}",
                    p.display()
                ))
            })?;
        }
    }
    if let Some(ref rel) = task.output_scene_rel {
        if let Some(p) = sandbox_dir.join(rel).parent() {
            fs::create_dir_all(p).map_err(|e| {
                RezeError::io(format!(
                    "failed creating sandbox output scene parent '{}': {e}",
                    p.display()
                ))
            })?;
        }
    }

    // Read the raw script exactly once; the digest identifies these same
    // bytes, before deterministic path expansion. Always run a private copy,
    // including if there was no path rewrite.
    let script_text = fs::read_to_string(&task.script_abs).map_err(|e| {
        RezeError::io(format!("failed reading script '{}': {e}", task.script_abs.display()))
    })?;
    staged.content.script = sha256_bytes(script_text.as_bytes());
    let expanded = rewrite_script_paths(&script_text, manifest_dir, task)?;
    fs::write(&staged.script_to_run, expanded.as_deref().unwrap_or(&script_text)).map_err(|e| {
        RezeError::io(format!("failed staging script '{}': {e}", staged.script_to_run.display()))
    })?;

    if task.spec.run_qa {
        if let Some(intent) = task.intent_abs.as_deref() {
            let dst = staged.root.join("qa_intent.json");
            staged.content.intent = Some(copy_and_sha256(intent, &dst)?);
            staged.intent_to_run = Some(dst);
        }
    }

    Ok(staged)
}

fn locate_staged_output(
    sandbox_dir: &Path,
    rel: Option<&PathBuf>,
    abs_target: Option<&PathBuf>,
    fallback_name: &str,
) -> Option<PathBuf> {
    if let Some(r) = rel {
        let cand = sandbox_dir.join(r);
        if cand.is_file() {
            return Some(cand);
        }
    }
    if let Some(abs) = abs_target {
        if let Some(fname) = abs.file_name() {
            let cand = sandbox_dir.join(fname);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    let fb = sandbox_dir.join(fallback_name);
    if fb.is_file() {
        return Some(fb);
    }
    None
}

#[cfg(test)]
fn compute_task_cache_key_cached(
    task: &ResolvedTask,
    reze_exe_sha256: &str,
    reze_qa_exe_sha256: Option<&str>,
    dep_outputs: &[&CompletedOutputHashes],
    _sha_cache: &Mutex<HashMap<PathBuf, String>>,
) -> RezeResult<String> {
    // A path can be overwritten by another completed task, or disappear.
    // Never reuse a path-only memo across tasks. Hash current bytes.
    crate::cache::compute_task_cache_key(
        task, reze_exe_sha256, reze_qa_exe_sha256, dep_outputs,
    )
}

#[allow(clippy::too_many_arguments)]
// Child stderr is spooled outside the task sandbox rather than an undrained pipe.
fn stderr_log(sandbox_root: &Path, name: &str) -> RezeResult<(PathBuf, Stdio)> {
    let sequence = SANDBOX_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = sandbox_root.join(format!(".diagnostic_{sequence}_{name}"));
    let file = fs::OpenOptions::new().write(true).create_new(true).open(&path).map_err(|e| {
        RezeError::io(format!("failed creating child log '{}': {e}", path.display()))
    })?;
    Ok((path, Stdio::from(file)))
}

fn stderr_tail(path: &Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    const MAX_BYTES: u64 = 64 * 1024;
    let read = || -> std::io::Result<Vec<u8>> {
        let mut file = fs::File::open(path)?;
        let len = file.metadata()?.len();
        file.seek(SeekFrom::Start(len.saturating_sub(MAX_BYTES)))?;
        let mut bytes = Vec::new();
        file.take(MAX_BYTES).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    match read() {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) => format!("(unable to read child log: {e})"),
    }
}

fn execute_task(
    dag: &ValidatedDag,
    task: &ResolvedTask,
    dep_outputs: &[&CompletedOutputHashes],
    opts: &RunOptions,
    reze_exe_sha: &str,
    reze_qa_exe_sha: Option<&str>,
    sandbox_root: &Path,
    worker_id: usize,
) -> RezeResult<(TaskRunRecord, CompletedOutputHashes)> {
    let task_start = Instant::now();
    // Crash injection deliberately exercises real execution, including retries.
    let skip_cache_for_crash = opts.inject_crash.as_deref() == Some(task.spec.id.as_str());

    let max_attempts = task.spec.max_retries.saturating_add(1);
    let mut attempts = 0u32;
    let mut retries = 0u32;
    let mut retry_overhead_ms = 0.0f64;
    let mut peak_rss_bytes = 0u64;

    loop {
        let attempt_start = Instant::now();
        let attempt_idx = attempts;
        // Stage before lookup. The cache identity and the child always see
        // the same captured bytes. Retries recapture and get a fresh key.
        let staged = prepare_sandbox_for_task(&dag.manifest_dir, task, sandbox_root, attempt_idx)?;
        let qa_intent = if task.spec.run_qa {
            let p = staged.intent_to_run.as_deref().ok_or_else(|| RezeError::invalid("strict run_qa requires explicit intent_json"))?;
            let raw = fs::read(p).map_err(|e| RezeError::io(format!("cannot read captured QA intent: {e}")))?;
            if staged.content.intent.as_deref() != Some(sha256_bytes(&raw).as_str()) {
                return Err(RezeError::invalid("captured intent digest mismatch"));
            }
            if opts.reze_qa_exe.as_deref().and_then(|p| sha256_file(p).ok()).as_deref() != reze_qa_exe_sha {
                return Err(RezeError::invalid(format!("task '{}' QA executable changed before cache lookup", task.spec.id)));
            }
            Some(raw)
        } else { None };
        let cache_key = compute_task_cache_key_from_hashes(
            task, reze_exe_sha, reze_qa_exe_sha, dep_outputs, &staged.content,
        )?;
        if !skip_cache_for_crash {
            if let Some(hit) = try_restore_from_cache_strict(&opts.cache_dir, &cache_key, task, qa_intent.as_deref()) {
                let wall_ms = task_start.elapsed().as_secs_f64() * 1000.0;
                let rec = TaskRunRecord {
                    id: task.spec.id.clone(),
                    worker_id,
                    status: "cache_hit".into(),
                    cache_hit: true,
                    attempts,
                    retries,
                    retry_overhead_ms,
                    wall_ms,
                    peak_rss_bytes,
                    qa_passed: if task.spec.run_qa { Some(true) } else { None },
                    cache_key: cache_key.clone(),
                    output_glb: task.spec.output_glb.clone(),
                    output_glb_sha256: hit.glb_sha256.clone(),
                    output_scene: task.spec.output_scene.clone(),
                    output_scene_sha256: hit.scene_sha256.clone(),
                };
                return Ok((rec, hit));
            }
        }

        let sandbox_dir = &staged.sandbox_dir;
        let script_to_run = &staged.script_to_run;
        attempts += 1;

        let should_crash =
            attempt_idx == 0 && opts.inject_crash.as_deref() == Some(task.spec.id.as_str());

        let (stderr_path, stderr_stdio) = stderr_log(sandbox_root, "reze.stderr.log")?;
        let mut cmd = Command::new(&opts.reze_exe);
        cmd.arg("run-script")
            .arg(script_to_run)
            .arg("--quiet")
            .current_dir(sandbox_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(stderr_stdio);

        if should_crash {
            let mut child = cmd.spawn().map_err(|e| {
                RezeError::io(format!(
                    "failed spawning reze.exe '{}' for task '{}': {e}",
                    opts.reze_exe.display(),
                    task.spec.id
                ))
            })?;
            std::thread::sleep(Duration::from_millis(5));
            let _ = child.kill();
            let _ = child.wait();
            peak_rss_bytes = peak_rss_bytes.max(query_child_peak_rss_bytes(&child));
            let _ = fs::remove_file(&stderr_path);

            let crashed_ms = attempt_start.elapsed().as_secs_f64() * 1000.0;
            retry_overhead_ms += crashed_ms;
            if attempts >= max_attempts {
                return Err(RezeError::io(format!(
                    "task '{}' crashed on injected failure (attempt 0) with max_retries={}",
                    task.spec.id, task.spec.max_retries
                )));
            }
            retries += 1;
            continue;
        }

        let mut child = cmd.spawn().map_err(|e| {
            RezeError::io(format!(
                "failed spawning reze.exe '{}' for task '{}': {e}",
                opts.reze_exe.display(),
                task.spec.id
            ))
        })?;
        let status = child.wait().map_err(|e| {
            RezeError::io(format!(
                "failed waiting on reze.exe for task '{}': {e}",
                task.spec.id
            ))
        })?;
        peak_rss_bytes = peak_rss_bytes.max(query_child_peak_rss_bytes(&child));

        if !status.success() {
            let err_msg = stderr_tail(&stderr_path);
            let _ = fs::remove_file(&stderr_path);
            let failed_ms = attempt_start.elapsed().as_secs_f64() * 1000.0;
            if attempts < max_attempts {
                retry_overhead_ms += failed_ms;
                retries += 1;
                continue;
            }
            return Err(RezeError::io(format!(
                "task '{}' reze.exe exited with {:?}: {}",
                task.spec.id,
                status.code(),
                err_msg.trim()
            )));
        }

        let _ = fs::remove_file(&stderr_path);

        let staged_glb = if task.output_glb_abs.is_some() {
            let Some(p) = locate_staged_output(
                sandbox_dir,
                task.output_glb_rel.as_ref(),
                task.output_glb_abs.as_ref(),
                "output.glb",
            ) else {
                return Err(RezeError::io(format!(
                    "task '{}' finished exit 0 but expected output_glb was not produced in sandbox",
                    task.spec.id
                )));
            };
            Some(p)
        } else {
            None
        };

        let staged_scene = if task.output_scene_abs.is_some() {
            let Some(p) = locate_staged_output(
                sandbox_dir,
                task.output_scene_rel.as_ref(),
                task.output_scene_abs.as_ref(),
                "output.scene.json",
            ) else {
                return Err(RezeError::io(format!(
                    "task '{}' finished exit 0 but expected output_scene was not produced in sandbox",
                    task.spec.id
                )));
            };
            Some(p)
        } else {
            None
        };

        let mut staged_qa: Option<PathBuf> = None;
        let qa_passed = if task.spec.run_qa {
            let Some(ref qa_exe) = opts.reze_qa_exe else {
                return Err(RezeError::invalid(format!(
                    "task '{}' sets run_qa=true but reze-qa.exe was not found",
                    task.spec.id
                )));
            };
            let Some(ref glb_file) = staged_glb else {
                return Err(RezeError::invalid(format!(
                    "task '{}' sets run_qa=true without output_glb",
                    task.spec.id
                )));
            };
            if sha256_file(qa_exe).ok().as_deref() != reze_qa_exe_sha {
                return Err(RezeError::invalid(format!("task '{}' QA executable changed before checking", task.spec.id)));
            }
            // Like the private intent, place the receipt outside the model's
            // work directory. Nested-output basename fallbacks (including
            // case-insensitive Windows paths) cannot alias this receipt.
            let qa_out = staged.root.join("qa_receipt.json");
            if let Err(e) = fs::remove_file(&qa_out) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    return Err(RezeError::io(format!("cannot clear stale QA receipt: {e}")));
                }
            }
            let (qa_stderr_path, qa_stderr_stdio) = stderr_log(sandbox_root, "reze-qa.stderr.log")?;
            let mut qcmd = Command::new(qa_exe);
            qcmd.arg("--glb").arg(glb_file);
            if let Some(ref intent) = staged.intent_to_run {
                qcmd.arg("--intent").arg(intent);
            }
            qcmd.arg("--out")
                .arg(&qa_out)
                .current_dir(sandbox_dir)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(qa_stderr_stdio);

            let mut qchild = qcmd.spawn().map_err(|e| {
                RezeError::io(format!(
                    "failed spawning reze-qa.exe for task '{}': {e}",
                    task.spec.id
                ))
            })?;
            let qstatus = qchild.wait().map_err(|e| {
                RezeError::io(format!(
                    "failed waiting on reze-qa.exe for task '{}': {e}",
                    task.spec.id
                ))
            })?;
            peak_rss_bytes = peak_rss_bytes.max(query_child_peak_rss_bytes(&qchild));
            if !qstatus.success() {
                let err_msg = stderr_tail(&qa_stderr_path);
                let _ = fs::remove_file(&qa_stderr_path);
                return Err(RezeError::geom(format!(
                    "task '{}' failed reze-qa gate (exit {:?}): {}",
                    task.spec.id,
                    qstatus.code(),
                    err_msg.trim()
                )));
            }
            let _ = fs::remove_file(&qa_stderr_path);
            require_bound_pass_scope(glb_file, &qa_out, qa_intent.as_deref())
                .map_err(|e| RezeError::geom(format!("task '{}' failed reze-qa gate: {e}", task.spec.id)))?;
            if sha256_file(qa_exe).ok().as_deref() != reze_qa_exe_sha {
                return Err(RezeError::invalid(format!("task '{}' QA executable changed during checking", task.spec.id)));
            }
            staged_qa = Some(qa_out);
            Some(true)
        } else {
            None
        };

        let glb_sha = match staged_glb {
            Some(ref p) => Some(sha256_file(p)?),
            None => None,
        };
        let scene_sha = match staged_scene {
            Some(ref p) => Some(sha256_file(p)?),
            None => None,
        };
        let qa_sha = match staged_qa {
            Some(ref p) => Some(sha256_file(p)?),
            None => None,
        };

        store_in_cache_atomic_strict(
            &opts.cache_dir,
            &cache_key,
            staged_glb
                .as_deref()
                .zip(glb_sha.as_deref()),
            staged_scene
                .as_deref()
                .zip(scene_sha.as_deref()),
            staged_qa
                .as_deref()
                .zip(qa_sha.as_deref()),
            qa_intent.as_deref(),
        )?;

        if let (Some(ref src), Some(ref dst)) = (&staged_glb, &task.output_glb_abs) {
            atomic_promote_move(src, dst)?;
        }
        if let (Some(ref src), Some(ref dst)) = (&staged_scene, &task.output_scene_abs) {
            atomic_promote_move(src, dst)?;
        }


        let wall_ms = task_start.elapsed().as_secs_f64() * 1000.0;
        let rec = TaskRunRecord {
            id: task.spec.id.clone(),
            worker_id,
            status: "executed".into(),
            cache_hit: false,
            attempts,
            retries,
            retry_overhead_ms,
            wall_ms,
            peak_rss_bytes,
            qa_passed,
            cache_key: cache_key.clone(),
            output_glb: task.spec.output_glb.clone(),
            output_glb_sha256: glb_sha.clone(),
            output_scene: task.spec.output_scene.clone(),
            output_scene_sha256: scene_sha.clone(),
        };
        let hashes = CompletedOutputHashes {
            cache_key,
            glb_sha256: glb_sha,
            scene_sha256: scene_sha,
        };
        return Ok((rec, hashes));
    }
}

struct SchedulerState {
    // No worker may dispatch until all requested pool threads have been started.
    starting: bool,
    remaining_deps: Vec<usize>,
    ready: VecDeque<usize>,
    in_flight: usize,
    failed: Option<String>,
    completed_hashes: Vec<Option<Arc<CompletedOutputHashes>>>,
    records: Vec<Option<TaskRunRecord>>,
}

pub fn run_dag(dag: &ValidatedDag, opts: &RunOptions) -> RezeResult<BatchRunSummary> {
    if opts.workers == 0 {
        return Err(RezeError::invalid("--workers must be >= 1"));
    }
    if !opts.reze_exe.is_file() {
        return Err(RezeError::invalid(format!(
            "reze executable not found at '{}'",
            opts.reze_exe.display()
        )));
    }
    let needs_qa = dag.tasks.iter().any(|t| t.spec.run_qa);
    if needs_qa {
        for task in dag.tasks.iter().filter(|t| t.spec.run_qa) {
            if task.intent_abs.is_none() {
                return Err(RezeError::invalid(format!("task '{}' strict run_qa requires explicit intent_json", task.spec.id)));
            }
        }
        match opts.reze_qa_exe {
            Some(ref p) if p.is_file() => {}
            Some(ref p) => {
                return Err(RezeError::invalid(format!(
                    "reze-qa executable not found at '{}'",
                    p.display()
                )));
            }
            None => {
                return Err(RezeError::invalid(
                    "manifest includes run_qa=true tasks, but --reze-qa-exe was not found",
                ));
            }
        }
    }

    let reze_exe_sha = sha256_file(&opts.reze_exe)?;
    let reze_qa_exe_sha = match opts.reze_qa_exe {
        Some(ref p) if p.is_file() => Some(sha256_file(p)?),
        _ => None,
    };

    fs::create_dir_all(&opts.cache_dir).map_err(|e| {
        RezeError::io(format!(
            "failed to create cache dir '{}': {e}",
            opts.cache_dir.display()
        ))
    })?;

    let sandbox_root = opts.cache_dir.join(format!(
        ".work_{}_{}",
        std::process::id(),
        SANDBOX_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&sandbox_root).map_err(|e| {
        RezeError::io(format!(
            "failed creating sandbox root '{}': {e}",
            sandbox_root.display()
        ))
    })?;

    let n = dag.tasks.len();
    let worker_count = opts.workers.min(n);
    let mut remaining_deps = vec![0usize; n];
    let mut ready = VecDeque::new();
    for (idx, task) in dag.tasks.iter().enumerate() {
        remaining_deps[idx] = task.dep_indices.len();
        if remaining_deps[idx] == 0 {
            ready.push_back(idx);
        }
    }

    let state = Mutex::new(SchedulerState {
        starting: true,
        remaining_deps,
        ready,
        in_flight: 0,
        failed: None,
        completed_hashes: vec![None; n],
        records: vec![None; n],
    });
    let cvar = Condvar::new();

    let total_start = Instant::now();

    std::thread::scope(|s| {
        for worker_id in 0..worker_count {
            let state_ref = &state;
            let cvar_ref = &cvar;
            let reze_sha_ref = reze_exe_sha.as_str();
            let qa_sha_ref = reze_qa_exe_sha.as_deref();
            let sandbox_ref = sandbox_root.as_path();
            let spawned = std::thread::Builder::new().spawn_scoped(s, move || loop {
                let (task_idx, dep_hashes_owned) = {
                    let mut guard = state_ref.lock().unwrap();
                    loop {
                        if guard.failed.is_some() {
                            return;
                        }
                        if guard.starting {
                            guard = cvar_ref.wait(guard).unwrap();
                            continue;
                        }
                        if let Some(ti) = guard.ready.pop_front() {
                            guard.in_flight += 1;
                            let deps: Vec<Arc<CompletedOutputHashes>> = dag.tasks[ti]
                                .dep_indices
                                .iter()
                                .map(|&di| {
                                    guard.completed_hashes[di]
                                        .clone()
                                        .expect("dependency must be completed before dispatch")
                                })
                                .collect();
                            break (ti, deps);
                        }
                        if guard.in_flight == 0 {
                            return;
                        }
                        guard = cvar_ref.wait(guard).unwrap();
                    }
                };

                let dep_refs: Vec<&CompletedOutputHashes> =
                    dep_hashes_owned.iter().map(Arc::as_ref).collect();
                let res = execute_task(
                    dag,
                    &dag.tasks[task_idx],
                    &dep_refs,
                    opts,
                    reze_sha_ref,
                    qa_sha_ref,
                    sandbox_ref,
                    worker_id,
                );

                let mut guard = state_ref.lock().unwrap();
                guard.in_flight -= 1;
                match res {
                    Ok((rec, hashes)) => {
                        guard.records[task_idx] = Some(rec);
                        guard.completed_hashes[task_idx] = Some(Arc::new(hashes));
                        for &dep_of in &dag.tasks[task_idx].dependents {
                            guard.remaining_deps[dep_of] -= 1;
                            if guard.remaining_deps[dep_of] == 0 {
                                guard.ready.push_back(dep_of);
                            }
                        }
                    }
                    Err(e) => {
                        if guard.failed.is_none() {
                            guard.failed = Some(e.message);
                        }
                    }
                }
                cvar_ref.notify_all();
            });
            if let Err(e) = spawned {
                state.lock().unwrap().failed = Some(format!(
                    "failed starting batch worker {}/{}: {e}",
                    worker_id + 1, worker_count
                ));
                break;
            }
        }
        // Release the startup barrier on success or failure so any already-started
        // workers exit promptly on an OS spawn error instead of dispatching tasks.
        state.lock().unwrap().starting = false;
        cvar.notify_all();
    });

    let _ = fs::remove_dir_all(&sandbox_root);
    let total_wall_ms = total_start.elapsed().as_secs_f64() * 1000.0;

    let mut guard = state.into_inner().unwrap();
    if let Some(err_msg) = guard.failed.take() {
        return Err(RezeError::io(err_msg));
    }

    let mut records = Vec::with_capacity(n);
    let mut sum_task_wall_ms = 0.0;
    let mut peak_worker_rss_bytes = 0u64;
    let mut cache_hits = 0usize;
    let mut cache_misses = 0usize;
    let mut total_retries = 0u32;
    let mut retry_overhead_ms = 0.0;

    for slot in guard.records.drain(..) {
        let rec = slot.ok_or_else(|| RezeError::io("internal error: missing task record"))?;
        sum_task_wall_ms += rec.wall_ms;
        peak_worker_rss_bytes = peak_worker_rss_bytes.max(rec.peak_rss_bytes);
        if rec.cache_hit {
            cache_hits += 1;
        } else {
            cache_misses += 1;
        }
        total_retries += rec.retries;
        retry_overhead_ms += rec.retry_overhead_ms;
        records.push(rec);
    }

    Ok(BatchRunSummary {
        manifest_name: dag.name.clone(),
        workers: opts.workers,
        workers_spawned: worker_count,
        reze_exe: opts.reze_exe.display().to_string(),
        reze_qa_exe: opts.reze_qa_exe.as_ref().map(|p| p.display().to_string()),
        inject_crash: opts.inject_crash.clone(),
        total_wall_ms,
        sum_task_wall_ms,
        peak_worker_rss_bytes,
        total_tasks: n,
        cache_hits,
        cache_misses,
        total_retries,
        retry_overhead_ms,
        all_ok: true,
        tasks: records,
    })
}

#[cfg(test)]
mod cache_key_regressions {
    use super::*;
    use crate::dag::BatchTaskSpec;

    pub(super) fn fixture() -> (PathBuf, ResolvedTask) {
        let root = std::env::temp_dir().join(format!("reze-key-{}-{}", std::process::id(), SANDBOX_SEQ.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(&root).unwrap();
        let script = root.join("s.jsonl");
        fs::write(&script, b"{{OUT_GLB}}").unwrap();
        let input = root.join("input.bin");
        fs::write(&input, b"old").unwrap();
        let task = ResolvedTask {
            spec: BatchTaskSpec { id: "test".into(), deps: vec![], inputs: vec!["input.bin".into()], script_jsonl: "s.jsonl".into(), output_glb: Some("old.glb".into()), output_scene: None, run_qa: false, intent_json: None, max_retries: 0 },
            dep_indices: vec![], dependents: vec![], script_abs: script, intent_abs: None,
            input_pairs: vec![("input.bin".into(),input)], output_glb_abs: Some(root.join("old.glb")), output_glb_rel: Some("old.glb".into()), output_scene_abs: None, output_scene_rel: None,
        };
        (root, task)
    }

    #[test]
    fn path_change_changes_cache_key() {
        let (root,task) = fixture();
        let memo=Mutex::new(HashMap::new());
        let first=compute_task_cache_key_cached(&task,"exe",None,&[],&memo).unwrap();
        let mut second=task.clone();
        second.spec.output_glb=Some("new.glb".into());
        second.output_glb_abs=Some(root.join("new.glb"));
        second.output_glb_rel=Some("new.glb".into());
        let altered=compute_task_cache_key_cached(&second,"exe",None,&[],&memo).unwrap();
        assert_ne!(first,altered);
    }

    #[test]
    fn same_path_rewritten_between_tasks_changes_digest() {
        let (_root,task)=fixture();
        let memo=Mutex::new(HashMap::new());
        let first=compute_task_cache_key_cached(&task,"exe",None,&[],&memo).unwrap();
        assert_eq!(first,compute_task_cache_key_cached(&task,"exe",None,&[],&memo).unwrap());
        fs::write(&task.input_pairs[0].1,b"new").unwrap();
        let after=compute_task_cache_key_cached(&task,"exe",None,&[],&memo).unwrap();
        assert_ne!(first,after);
        fs::remove_file(&task.input_pairs[0].1).unwrap();
        assert!(compute_task_cache_key_cached(&task,"exe",None,&[],&memo).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn delimiter_inside_filename_cannot_alias_two_inputs() {
        // Actual Linux filenames can include newline, ':' and '='. The v1
        // serialization of two inputs is identical to that of this one.
        let (root, mut task) = fixture();
        let first_path = root.join("a");
        let second_path = root.join("b");
        fs::write(&first_path, b"A").unwrap();
        fs::write(&second_path, b"B").unwrap();
        let first_hash = sha256_file(&first_path).unwrap();
        let crafted = format!("a={first_hash}\nin:b");
        let crafted_path = root.join(&crafted);
        fs::write(&crafted_path, b"B").unwrap();
        task.input_pairs = vec![("a".into(), first_path), ("b".into(), second_path)];
        let memo = Mutex::new(HashMap::new());
        let first = compute_task_cache_key_cached(&task, "exe", None, &[], &memo).unwrap();
        task.input_pairs = vec![(crafted, crafted_path)];
        let second = compute_task_cache_key_cached(&task, "exe", None, &[], &memo).unwrap();
        assert_ne!(first, second);
    }

    #[test]
    fn duplicate_deps_normalized_and_count_checked() {
        let (_root,mut task)=fixture();
        let memo=Mutex::new(HashMap::new());
        let a=CompletedOutputHashes{cache_key:"a-key".into(),glb_sha256:Some("a-glb".into()),scene_sha256:None};
        let b=CompletedOutputHashes{cache_key:"b-key".into(),glb_sha256:Some("b-glb".into()),scene_sha256:None};
        task.spec.deps=vec!["a".into(),"b".into()];
        task.dep_indices=vec![1,2];
        let first=compute_task_cache_key_cached(&task,"exe",None,&[&a,&b],&memo).unwrap();
        task.spec.deps.insert(1,"a".into());
        assert_eq!(first,compute_task_cache_key_cached(&task,"exe",None,&[&a,&b],&memo).unwrap());
        assert!(compute_task_cache_key_cached(&task,"exe",None,&[&a],&memo).is_err());
    }
}

#[cfg(test)]
mod staged_hash_regressions {
    use super::*;

    #[test]
    fn staged_bytes_and_key_survive_source_rewrite_and_delete() {
        let (root, mut task) = super::cache_key_regressions::fixture();
        let intent = root.join("intent.json");
        fs::write(&intent, b"intent-before").unwrap();
        task.spec.run_qa = true;
        task.intent_abs = Some(intent.clone());
        // A duplicate declaration reads & hashes the same staged file once.
        task.input_pairs.push(task.input_pairs[0].clone());
        let key_before = crate::cache::compute_task_cache_key(&task,"exe",Some("qa"),&[]).unwrap();
        let staged = prepare_sandbox_for_task(&root,&task,&root.join("work"),0).unwrap();
        let key = compute_task_cache_key_from_hashes(&task,"exe",Some("qa"),&[],&staged.content).unwrap();
        assert_eq!(key, key_before);
        assert_eq!(staged.content.inputs[0], staged.content.inputs[1]);

        // Same-length source rewrite followed by deletion after stage.
        fs::write(&task.input_pairs[0].1,b"new").unwrap();
        fs::remove_file(&task.script_abs).unwrap();
        fs::remove_file(&intent).unwrap();
        assert_eq!(fs::read(&staged.script_to_run).unwrap(), b"{{OUT_GLB}}");
        assert_eq!(sha256_file(&staged.script_to_run).unwrap(), staged.content.script);
        assert_eq!(fs::read(staged.sandbox_dir.join("input.bin")).unwrap(), b"old");
        assert_eq!(sha256_file(&staged.sandbox_dir.join("input.bin")).unwrap(), staged.content.inputs[0].1);
        assert_eq!(fs::read(staged.intent_to_run.as_ref().unwrap()).unwrap(), b"intent-before");
        assert_eq!(sha256_file(staged.intent_to_run.as_ref().unwrap()).unwrap(), staged.content.intent.clone().unwrap());
        assert_eq!(compute_task_cache_key_from_hashes(&task,"exe",Some("qa"),&[],&staged.content).unwrap(), key);
        assert!(prepare_sandbox_for_task(&root,&task,&root.join("work"),1).is_err());
        assert_eq!(fs::read_dir(root.join("work")).unwrap().count(), 1, "failed attempt must clean partial snapshot");
        drop(staged);
        assert_eq!(fs::read_dir(root.join("work")).unwrap().count(), 0);
        fs::remove_dir_all(root).unwrap();
    }
}
