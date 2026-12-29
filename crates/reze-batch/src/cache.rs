use crate::dag::ResolvedTask;
use reze_id::{RezeError, RezeResult};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct CompletedOutputHashes {
    pub cache_key: String,
    pub glb_sha256: Option<String>,
    pub scene_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheEntryFile {
    role: String,
    name: String,
    sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CompleteMarker {
    key: String,
    files: Vec<CacheEntryFile>,
}

pub fn sha256_file(path: &Path) -> RezeResult<String> {
    let mut f = File::open(path).map_err(|e| {
        RezeError::io(format!(
            "failed to open '{}' for sha256: {e}",
            path.display()
        ))
    })?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| RezeError::io(format!("read error on '{}': {e}", path.display())))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Copy a private input snapshot and hash precisely the bytes written. Never
/// cache the digest by source path, mtime, size, or inode: all can be reused.
pub(crate) fn copy_and_sha256(src: &Path, dst: &Path) -> RezeResult<String> {
    let mut input = File::open(src).map_err(|e| RezeError::io(format!(
        "failed opening snapshot input '{}': {e}", src.display()
    )))?;
    if !input.metadata().map_err(|e| RezeError::io(format!(
        "failed reading snapshot input metadata '{}': {e}", src.display()
    )))?.is_file() {
        return Err(RezeError::invalid(format!("snapshot input '{}' is not a file", src.display())));
    }
    let mut output = fs::OpenOptions::new().create_new(true).write(true).open(dst)
        .map_err(|e| RezeError::io(format!("failed creating snapshot '{}': {e}", dst.display())))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = input.read(&mut buf).map_err(|e| RezeError::io(format!(
            "failed reading snapshot input '{}': {e}", src.display()
        )))?;
        if n == 0 { break; }
        output.write_all(&buf[..n]).map_err(|e| RezeError::io(format!(
            "failed writing snapshot '{}': {e}", dst.display()
        )))?;
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub(crate) fn sha256_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[derive(Debug)]
pub(crate) struct TaskContentHashes {
    pub script: String,
    pub intent: Option<String>,
    // In declaration order, including duplicates; each digest describes the
    // actual staged file, not an earlier observation of a source path.
    pub inputs: Vec<(std::path::PathBuf, String)>,
}

// V4 invalidates old receipts that could describe bytes other than those used
// in an execution. Preserve the v3 framed logical path identity as well as the
// actual input locations in the sandbox.
pub(crate) fn compute_task_cache_key_from_hashes(
    task: &ResolvedTask,
    reze_exe_sha256: &str,
    reze_qa_exe_sha256: Option<&str>,
    dep_outputs: &[&CompletedOutputHashes],
    content: &TaskContentHashes,
) -> RezeResult<String> {
    if content.inputs.len() != task.input_pairs.len()
        || content.intent.is_some() != (task.spec.run_qa && task.intent_abs.is_some())
    {
        return Err(RezeError::invalid(format!(
            "task '{}' content hashes do not match declared inputs/intent", task.spec.id
        )));
    }
    fn field(h: &mut Sha256, bytes: &[u8]) {
        h.update((bytes.len() as u64).to_le_bytes());
        h.update(bytes);
    }
    fn optional(h: &mut Sha256, bytes: Option<&[u8]>) {
        h.update([u8::from(bytes.is_some())]);
        if let Some(bytes) = bytes { field(h, bytes); }
    }
    fn path(h: &mut Sha256, p: Option<&Path>) {
        optional(h, p.map(|p| p.as_os_str().as_encoded_bytes()));
    }
    let mut h = Sha256::new();
    h.update(b"reze-batch-cache-v4");
    field(&mut h, task.spec.id.as_bytes());
    field(&mut h, reze_exe_sha256.as_bytes());
    h.update([u8::from(task.spec.run_qa)]);
    if task.spec.run_qa {
        field(&mut h, b"bound-passscope-policy-v1");
        field(&mut h, reze_qa::QA_CONTRACT_VERSION.as_bytes());
        optional(&mut h, reze_qa_exe_sha256.map(str::as_bytes));
        path(&mut h, task.intent_abs.as_deref());
        if let Some(ref digest) = content.intent {
            field(&mut h, digest.as_bytes());
        }
    }

    // Output strings and resolved locations affect placeholder expansion and
    // absolute path replacement in prepare_sandbox_for_task.
    optional(&mut h, task.spec.output_glb.as_deref().map(str::as_bytes));
    path(&mut h, task.output_glb_abs.as_deref());
    path(&mut h, task.output_glb_rel.as_deref());
    optional(&mut h, task.spec.output_scene.as_deref().map(str::as_bytes));
    path(&mut h, task.output_scene_abs.as_deref());
    path(&mut h, task.output_scene_rel.as_deref());

    path(&mut h, Some(&task.script_abs));
    field(&mut h, content.script.as_bytes());
    h.update((task.input_pairs.len() as u64).to_le_bytes());
    for ((raw, abs), (staged_rel, digest)) in task.input_pairs.iter().zip(&content.inputs) {
        field(&mut h, raw.as_bytes());
        path(&mut h, Some(abs));
        path(&mut h, Some(staged_rel));
        field(&mut h, digest.as_bytes());
    }

    // The DAG scheduler deduplicates dependency IDs in first-seen order.
    // Match that order rather than zipping raw duplicate IDs with results.
    let mut seen = std::collections::HashSet::new();
    let deps: Vec<_> = task.spec.deps.iter().filter(|id| seen.insert(id.as_str())).collect();
    if deps.len() != dep_outputs.len() {
        return Err(RezeError::invalid(format!(
            "task '{}' expected {} dependency receipts, got {}",
            task.spec.id, deps.len(), dep_outputs.len()
        )));
    }
    h.update((deps.len() as u64).to_le_bytes());
    for (dep_id, dep_out) in deps.into_iter().zip(dep_outputs) {
        field(&mut h, dep_id.as_bytes());
        field(&mut h, dep_out.cache_key.as_bytes());
        optional(&mut h, dep_out.glb_sha256.as_deref().map(str::as_bytes));
        optional(&mut h, dep_out.scene_sha256.as_deref().map(str::as_bytes));
    }

    Ok(format!("{:x}", h.finalize()))
}

#[cfg(test)]
pub fn compute_task_cache_key(
    task: &ResolvedTask,
    reze_exe_sha256: &str,
    reze_qa_exe_sha256: Option<&str>,
    dep_outputs: &[&CompletedOutputHashes],
) -> RezeResult<String> {
    // Existing identity tests use scripts rooted at their fixture manifest.
    let manifest_dir = task.script_abs.parent().unwrap_or_else(|| Path::new("."));
    let content = TaskContentHashes {
        script: sha256_file(&task.script_abs)?,
        intent: if task.spec.run_qa {
            task.intent_abs.as_deref().map(sha256_file).transpose()?
        } else { None },
        inputs: task.input_pairs.iter().map(|(raw, abs)| Ok((
            crate::dag::relative_sandbox_subpath(manifest_dir, raw, abs),
            sha256_file(abs)?,
        ))).collect::<RezeResult<_>>()?,
    };
    compute_task_cache_key_from_hashes(task, reze_exe_sha256, reze_qa_exe_sha256, dep_outputs, &content)
}

pub fn atomic_promote_file(src: &Path, dst: &Path) -> RezeResult<()> {
    atomic_promote_inner(src, dst, false)
}

pub fn atomic_promote_move(src: &Path, dst: &Path) -> RezeResult<()> {
    atomic_promote_inner(src, dst, true)
}

fn atomic_promote_inner(src: &Path, dst: &Path, allow_move: bool) -> RezeResult<()> {
    if let Some(parent) = dst.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                RezeError::io(format!(
                    "failed to create output directory '{}': {e}",
                    parent.display()
                ))
            })?;
        }
    }
    // On the same filesystem, rename can publish the move in one operation.
    // If that fails (including cross-device moves), keep the source intact
    // until a staged copy has been published successfully.
    if allow_move && fs::rename(src, dst).is_ok() {
        return Ok(());
    }

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".tmp_promote_{}_{}_{}",
        dst.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("artifact"),
        std::process::id(),
        seq
    );
    let tmp_dst = dst
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .join(tmp_name);

    if let Err(e) = fs::copy(src, &tmp_dst) {
        let _ = fs::remove_file(&tmp_dst);
        return Err(RezeError::io(format!(
            "failed staging promoted file '{}' -> '{}': {e}",
            src.display(),
            tmp_dst.display()
        )));
    }

    // Replace in place. Removing dst first creates a gap and can discard the
    // old output on a failed rename. The source remains intact on failure.
    if let Err(e) = fs::rename(&tmp_dst, dst) {
        let _ = fs::remove_file(&tmp_dst);
        return Err(RezeError::io(format!(
            "failed renaming '{}' -> '{}': {e}",
            tmp_dst.display(),
            dst.display()
        )));
    }
    Ok(())
}

/// A process exit code or marker hash is not a QA pass. Parse the full receipt
/// and use the independent QA binding verifier for the exact GLB/intent bytes.
pub fn require_bound_pass_scope(glb: &Path, receipt: &Path, intent_raw: Option<&[u8]>) -> RezeResult<()> {
    use reze_qa::{GateStatus, IntentSpec, QaReceipt, verify_receipt_binding_reader};
    let Some(intent_raw) = intent_raw else {
        return Err(RezeError::invalid("strict run_qa requires an explicit intent_json"));
    };
    fn read(path: &Path, role: &str) -> RezeResult<Vec<u8>> {
        fs::read(path).map_err(|e| RezeError::io(format!("QA {role} '{}' unavailable: {e}", path.display())))
    }
    for path in [glb, receipt] {
        if !fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file()) {
            return Err(RezeError::invalid(format!("QA artifact '{}' is missing or not a regular file", path.display())));
        }
    }
    let glb_file = File::open(glb).map_err(|e| RezeError::io(format!("QA GLB '{}' unavailable: {e}", glb.display())))?;
    if !glb_file.metadata().map_err(|e| RezeError::io(format!("QA GLB metadata: {e}")))?.is_file() {
        return Err(RezeError::invalid("QA GLB is not a regular file"));
    }
    let intent_bytes = intent_raw.strip_prefix(&[0xEF,0xBB,0xBF]).unwrap_or(intent_raw);
    let spec: IntentSpec = serde_json::from_slice(intent_bytes)
        .map_err(|e| RezeError::invalid(format!("QA intent invalid: {e}")))?;
    if spec == IntentSpec::default() {
        return Err(RezeError::invalid("strict run_qa requires nonempty intent scope"));
    }
    let raw = read(receipt, "receipt")?;
    let parsed: QaReceipt = serde_json::from_slice(raw.strip_prefix(&[0xEF,0xBB,0xBF]).unwrap_or(&raw))
        .map_err(|e| RezeError::invalid(format!("QA receipt malformed: {e}")))?;
    let verified = verify_receipt_binding_reader(Some(&parsed), glb_file, Some(intent_bytes))
        .map_err(|e| RezeError::io(format!("QA GLB read failed: {e}")))?;
    if verified != GateStatus::PassScope {
        return Err(RezeError::geom(format!(
            "strict QA requires bound PassScope; receipt gate={:?}, verified gate={:?}, coverage_complete={}",
            parsed.gate, verified, parsed.coverage_complete
        )));
    }
    Ok(())
}

#[cfg(test)]
fn try_restore_from_cache(cache_dir: &Path, key: &str, task: &ResolvedTask) -> Option<CompletedOutputHashes> {
    let intent = task.intent_abs.as_deref().and_then(|p| fs::read(p).ok());
    try_restore_from_cache_strict(cache_dir, key, task, intent.as_deref())
}

pub fn try_restore_from_cache_strict(
    cache_dir: &Path,
    key: &str,
    task: &ResolvedTask,
    qa_intent: Option<&[u8]>,
) -> Option<CompletedOutputHashes> {
    let entry_dir = cache_dir.join(key);
    let marker_path = entry_dir.join(".complete.sha256");
    // Do not treat linked entries or special files as cached artifacts.
    if !fs::symlink_metadata(&entry_dir).ok()?.is_dir()
        || !fs::symlink_metadata(&marker_path).ok()?.is_file()
    {
        return None;
    }
    let marker_text = fs::read_to_string(&marker_path).ok()?;
    let marker: CompleteMarker = serde_json::from_str(&marker_text).ok()?;
    if marker.key != key {
        return None;
    }

    let needs_glb = task.output_glb_abs.is_some();
    let needs_scene = task.output_scene_abs.is_some();
    let needs_qa = task.spec.run_qa;
    // The execution path cannot produce a successful QA receipt without GLB.
    if needs_qa && !needs_glb {
        return None;
    }
    let mut glb_entry: Option<&CacheEntryFile> = None;
    let mut scene_entry: Option<&CacheEntryFile> = None;
    let mut qa_entry: Option<&CacheEntryFile> = None;

    // Validate the complete marker shape before opening any listed path.
    // The writer only emits these exact role/name pairs.
    for f in &marker.files {
        let slot = match (f.role.as_str(), f.name.as_str()) {
            ("glb", "output.glb") if needs_glb => &mut glb_entry,
            ("scene", "output.scene.json") if needs_scene => &mut scene_entry,
            ("qa", "qa_receipt.json") if needs_qa => &mut qa_entry,
            _ => return None,
        };
        if slot.replace(f).is_some() {
            return None;
        }
    }
    if needs_glb != glb_entry.is_some()
        || needs_scene != scene_entry.is_some()
        || needs_qa != qa_entry.is_some()
    {
        return None;
    }

    // Verify every required payload before replacing even the first output.
    for f in &marker.files {
        let fpath = entry_dir.join(&f.name);
        if !fs::symlink_metadata(&fpath).ok()?.is_file()
            || sha256_file(&fpath).ok()? != f.sha256
        {
            return None;
        }
    }

    if needs_qa {
        require_bound_pass_scope(&entry_dir.join(&glb_entry?.name), &entry_dir.join(&qa_entry?.name), qa_intent).ok()?;
    }

    if let (Some(ref dst), Some(ge)) = (&task.output_glb_abs, glb_entry) {
        atomic_promote_file(&entry_dir.join(&ge.name), dst).ok()?;
    }
    if let (Some(ref dst), Some(se)) = (&task.output_scene_abs, scene_entry) {
        atomic_promote_file(&entry_dir.join(&se.name), dst).ok()?;
    }

    Some(CompletedOutputHashes {
        cache_key: key.to_string(),
        glb_sha256: glb_entry.map(|e| e.sha256.clone()),
        scene_sha256: scene_entry.map(|e| e.sha256.clone()),
    })
}

// A marker is only a receipt for complete, matching payloads.
fn cache_entry_is_valid(
    entry: &Path,
    key: &str,
    expected: &[(&str, &str)],
) -> bool {
    let marker_path = entry.join(".complete.sha256");
    if !fs::symlink_metadata(entry).is_ok_and(|m| m.file_type().is_dir())
        || !fs::symlink_metadata(&marker_path).is_ok_and(|m| m.file_type().is_file())
    {
        return false;
    }
    let Ok(text) = fs::read_to_string(&marker_path) else {
        return false;
    };
    let Ok(marker) = serde_json::from_str::<CompleteMarker>(&text) else {
        return false;
    };
    if marker.key != key || marker.files.len() != expected.len() {
        return false;
    }
    expected.iter().all(|(role, name)| {
        let mut matching = marker.files.iter().filter(|f| f.role == *role && f.name == *name);
        let Some(file) = matching.next() else { return false; };
        let path = entry.join(name);
        matching.next().is_none()
            && fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file())
            && sha256_file(&path).is_ok_and(|sha| sha == file.sha256)
    })
}

#[cfg(test)]
fn store_in_cache_atomic(cache_dir: &Path, key: &str, staged_glb: Option<(&Path, &str)>, staged_scene: Option<(&Path, &str)>, staged_qa: Option<(&Path, &str)>) -> RezeResult<()> {
    store_in_cache_inner(cache_dir, key, staged_glb, staged_scene, staged_qa, None)
}

pub fn store_in_cache_atomic_strict(cache_dir: &Path, key: &str, staged_glb: Option<(&Path, &str)>, staged_scene: Option<(&Path, &str)>, staged_qa: Option<(&Path, &str)>, qa_intent: Option<&[u8]>) -> RezeResult<()> {
    if staged_qa.is_some() != qa_intent.is_some() {
        return Err(RezeError::invalid("strict QA cache requires both receipt and intent"));
    }
    if let Some((qa, _)) = staged_qa {
        let Some((glb, _)) = staged_glb else { return Err(RezeError::invalid("QA cache write without GLB")); };
        require_bound_pass_scope(glb, qa, qa_intent)?;
    }
    store_in_cache_inner(cache_dir, key, staged_glb, staged_scene, staged_qa, qa_intent)
}

fn store_in_cache_inner(
    cache_dir: &Path,
    key: &str,
    staged_glb: Option<(&Path, &str)>,
    staged_scene: Option<(&Path, &str)>,
    staged_qa: Option<(&Path, &str)>,
    qa_intent: Option<&[u8]>,
) -> RezeResult<()> {
    fs::create_dir_all(cache_dir).map_err(|e| {
        RezeError::io(format!(
            "failed to create cache dir '{}': {e}",
            cache_dir.display()
        ))
    })?;
    // Serialize writers for this key, including independent reze-batch
    // processes. Keep the lock file: unlinking a held lock could split owners.
    let lock_path = cache_dir.join(format!(".lock_{key}"));
    let lock = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(&lock_path)
        .map_err(|e| RezeError::io(format!("failed opening cache lock '{}': {e}", lock_path.display())))?;
    lock.lock()
        .map_err(|e| RezeError::io(format!("failed locking cache '{}': {e}", lock_path.display())))?;

    let final_dir = cache_dir.join(key);
    let mut expected = Vec::new();
    if staged_glb.is_some() { expected.push(("glb", "output.glb")); }
    if staged_scene.is_some() { expected.push(("scene", "output.scene.json")); }
    if staged_qa.is_some() { expected.push(("qa", "qa_receipt.json")); }
    if cache_entry_is_valid(&final_dir, key, &expected)
        && qa_intent.is_none_or(|intent| require_bound_pass_scope(&final_dir.join("output.glb"), &final_dir.join("qa_receipt.json"), Some(intent)).is_ok())
    {
        return Ok(());
    }

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_dir = cache_dir.join(format!(".tmp_{}_{}_{}", key, std::process::id(), seq));
    fs::create_dir_all(&tmp_dir).map_err(|e| {
        RezeError::io(format!(
            "failed to create cache staging dir '{}': {e}",
            tmp_dir.display()
        ))
    })?;

    let mut files = Vec::new();
    let res = (|| -> RezeResult<()> {
        if let Some((src, sha)) = staged_glb {
            let name = "output.glb".to_string();
            fs::copy(src, tmp_dir.join(&name)).map_err(|e| {
                RezeError::io(format!("failed copying glb to cache staging: {e}"))
            })?;
            files.push(CacheEntryFile {
                role: "glb".into(),
                name,
                sha256: sha.to_string(),
            });
        }
        if let Some((src, sha)) = staged_scene {
            let name = "output.scene.json".to_string();
            fs::copy(src, tmp_dir.join(&name)).map_err(|e| {
                RezeError::io(format!("failed copying scene to cache staging: {e}"))
            })?;
            files.push(CacheEntryFile {
                role: "scene".into(),
                name,
                sha256: sha.to_string(),
            });
        }
        if let Some((src, sha)) = staged_qa {
            let name = "qa_receipt.json".to_string();
            fs::copy(src, tmp_dir.join(&name)).map_err(|e| {
                RezeError::io(format!("failed copying qa receipt to cache staging: {e}"))
            })?;
            files.push(CacheEntryFile {
                role: "qa".into(),
                name,
                sha256: sha.to_string(),
            });
        }

        let marker = CompleteMarker {
            key: key.to_string(),
            files,
        };
        let marker_json = serde_json::to_string_pretty(&marker)
            .map_err(|e| RezeError::io(format!("serialize marker failed: {e}")))?;
        fs::write(tmp_dir.join(".complete.sha256"), marker_json).map_err(|e| {
            RezeError::io(format!("failed writing .complete.sha256 marker: {e}"))
        })?;

        if let Some(intent) = qa_intent {
            if !cache_entry_is_valid(&tmp_dir, key, &expected) {
                return Err(RezeError::invalid("staged QA cache marker/payload hash mismatch"));
            }
            require_bound_pass_scope(&tmp_dir.join("output.glb"), &tmp_dir.join("qa_receipt.json"), Some(intent))?;
        }
        // Keep a broken entry recoverable until its replacement is staged.
        // Readers may observe a miss during repair, never a partly copied entry.
        let retired = cache_dir.join(format!(".bad_{}_{}_{}", key, std::process::id(), seq));
        let prior_kind = match fs::symlink_metadata(&final_dir) {
            Ok(meta) => Some(meta.file_type()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(RezeError::io(format!("failed inspecting cache entry '{}': {e}", final_dir.display()))),
        };
        let had_entry = prior_kind.is_some();
        if had_entry {
            fs::rename(&final_dir, &retired).map_err(|e| RezeError::io(format!(
                "failed retiring invalid cache entry '{}': {e}", final_dir.display()
            )))?;
        }
        if let Err(e) = fs::rename(&tmp_dir, &final_dir) {
            if had_entry {
                if let Err(restore) = fs::rename(&retired, &final_dir) {
                    return Err(RezeError::io(format!(
                        "failed publishing cache '{}': {e}; original retained at '{}': {restore}",
                        final_dir.display(), retired.display()
                    )));
                }
            }
            return Err(RezeError::io(format!(
                "failed atomically committing cache entry '{}': {e}", final_dir.display()
            )));
        }
        if let Some(kind) = prior_kind {
            // Never follow a link to remove its target. If a platform cannot
            // remove the retired link, leave the quarantined link in place.
            if kind.is_dir() {
                let _ = fs::remove_dir_all(&retired);
            } else {
                let _ = fs::remove_file(&retired);
            }
        }
        Ok(())
    })();

    if res.is_err() {
        let _ = fs::remove_dir_all(&tmp_dir);
    }
    res
}

#[cfg(test)]
mod cache_reader_tests {
    use super::*;
    use crate::dag::{BatchTaskSpec, ResolvedTask};
    use std::path::PathBuf;

    struct Fixture {
        root: PathBuf,
        cache: PathBuf,
        entry: PathBuf,
        task: ResolvedTask,
    }

    impl Fixture {
        fn new(glb: bool, scene: bool, qa: bool) -> Self {
            let root = std::env::temp_dir().join(format!(
                "reze-reader-{}-{}",
                std::process::id(),
                TMP_SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let cache = root.join("cache");
            let entry = cache.join("key");
            fs::create_dir_all(&entry).unwrap();
            let intent_path = root.join("intent.json");
            if qa { fs::write(&intent_path, include_bytes!("../tests/fixtures/strict-qa/intent.json")).unwrap(); }
            let task = ResolvedTask {
                spec: BatchTaskSpec {
                    id: "p1".into(), deps: vec![], inputs: vec![],
                    script_jsonl: "s.jsonl".into(),
                    output_glb: glb.then(|| "out.glb".into()),
                    output_scene: scene.then(|| "out.scene.json".into()),
                    run_qa: qa, intent_json: qa.then(|| "intent.json".into()), max_retries: 0,
                },
                dep_indices: vec![], dependents: vec![],
                script_abs: root.join("s.jsonl"), intent_abs: qa.then_some(intent_path), input_pairs: vec![],
                output_glb_abs: glb.then(|| root.join("out.glb")),
                output_glb_rel: glb.then(|| PathBuf::from("out.glb")),
                output_scene_abs: scene.then(|| root.join("out.scene.json")),
                output_scene_rel: scene.then(|| PathBuf::from("out.scene.json")),
            };
            for path in [&task.output_glb_abs, &task.output_scene_abs].into_iter().flatten() {
                fs::write(path, b"old").unwrap();
            }
            Self {root, cache, entry, task}
        }
        fn file(&self, role: &str, name: &str, bytes: &[u8]) -> CacheEntryFile {
            let path = self.entry.join(name);
            fs::write(&path, bytes).unwrap();
            CacheEntryFile {role: role.into(), name: name.into(), sha256: sha256_file(&path).unwrap()}
        }
        fn marker(&self, files: Vec<CacheEntryFile>) {
            fs::write(self.entry.join(".complete.sha256"),
                serde_json::to_vec(&CompleteMarker {key: "key".into(), files}).unwrap()).unwrap();
        }
        fn assert_miss_preserves_outputs(&self) {
            assert!(try_restore_from_cache(&self.cache, "key", &self.task).is_none());
            for path in [&self.task.output_glb_abs, &self.task.output_scene_abs].into_iter().flatten() {
                assert_eq!(fs::read(path).unwrap(), b"old");
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn rejects_duplicate_roles() {
        let f = Fixture::new(true, false, false);
        f.marker(vec![f.file("glb", "output.glb", b"new"),
                      f.file("glb", "other.glb", b"wrong")]);
        f.assert_miss_preserves_outputs();
    }

    #[test]
    fn rejects_noncanonical_names_including_parent_paths() {
        for name in ["other.glb", "../sentinel.glb"] {
            let f = Fixture::new(true, false, false);
            f.marker(vec![f.file("glb", name, b"fixture only")]);
            f.assert_miss_preserves_outputs();
        }
    }

    #[test]
    fn rejects_unexpected_roles_and_outputs() {
        for role in ["unknown", "scene", "qa"] {
            let f = Fixture::new(true, false, false);
            let name = match role {
                "scene" => "output.scene.json",
                "qa" => "qa_receipt.json",
                _ => "unknown",
            };
            f.marker(vec![f.file("glb", "output.glb", b"new"),
                          f.file(role, name, b"extra")]);
            f.assert_miss_preserves_outputs();
        }
    }

    #[test]
    fn rejects_qa_without_glb_and_unavailable_qa_receipt() {
        let f = Fixture::new(false, true, true);
        f.marker(vec![f.file("scene", "output.scene.json", b"new")]);
        f.assert_miss_preserves_outputs();
        let f = Fixture::new(true, false, true);
        f.marker(vec![f.file("glb", "output.glb", b"new")]);
        f.assert_miss_preserves_outputs();
    }

    #[test]
    fn all_payloads_verified_before_any_output_is_replaced() {
        let f = Fixture::new(true, true, true);
        f.marker(vec![f.file("glb", "output.glb", b"new glb"),
                      f.file("scene", "output.scene.json", b"new scene"),
                      f.file("qa", "qa_receipt.json", b"qa")]);
        fs::write(f.entry.join("qa_receipt.json"), b"bad").unwrap();
        f.assert_miss_preserves_outputs();
    }

    #[test]
    fn complete_canonical_entry_hits_in_any_order() {
        let f = Fixture::new(true, true, true);
        let glb_bytes = include_bytes!("../tests/fixtures/strict-qa/pass.glb");
        let intent = include_bytes!("../tests/fixtures/strict-qa/intent.json");
        let spec = serde_json::from_slice(intent).unwrap();
        let qa = reze_qa::verify_glb(glb_bytes, Some(&spec), Some(intent));
        assert_eq!(qa.gate, reze_qa::GateStatus::PassScope);
        let glb = f.file("glb", "output.glb", glb_bytes);
        let scene = f.file("scene", "output.scene.json", b"new scene");
        let (g, s) = (glb.sha256.clone(), scene.sha256.clone());
        f.marker(vec![scene, f.file("qa", "qa_receipt.json", &serde_json::to_vec(&qa).unwrap()), glb]);
        let hit = try_restore_from_cache(&f.cache, "key", &f.task).unwrap();
        assert_eq!(hit.glb_sha256.as_deref(), Some(g.as_str()));
        assert_eq!(hit.scene_sha256.as_deref(), Some(s.as_str()));
        assert_eq!(fs::read(f.task.output_glb_abs.as_ref().unwrap()).unwrap().as_slice(), glb_bytes.as_slice());
        assert_eq!(fs::read(f.task.output_scene_abs.as_ref().unwrap()).unwrap(), b"new scene");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_payload_symlink_to_fixture_file() {
        let f = Fixture::new(true, false, false);
        let sentinel = f.root.join("sentinel");
        fs::write(&sentinel, b"fixture only").unwrap();
        std::os::unix::fs::symlink(&sentinel, f.entry.join("output.glb")).unwrap();
        f.marker(vec![CacheEntryFile { role: "glb".into(), name: "output.glb".into(),
            sha256: sha256_file(&sentinel).unwrap() }]);
        f.assert_miss_preserves_outputs();
    }
    #[test]
    fn empty_entry_for_task_without_artifacts_is_valid() {
        let f = Fixture::new(false, false, false);
        f.marker(vec![]);
        let hit = try_restore_from_cache(&f.cache, "key", &f.task).unwrap();
        assert!(hit.glb_sha256.is_none() && hit.scene_sha256.is_none());
    }

    #[test]
    fn wrong_key_and_malformed_marker_are_misses() {
        let f = Fixture::new(true, false, false);
        let marker = f.entry.join(".complete.sha256");
        fs::write(&marker, b"not valid json").unwrap();
        f.assert_miss_preserves_outputs();
        let files = vec![f.file("glb", "output.glb", b"new")];
        fs::write(marker, serde_json::to_vec(&CompleteMarker {
            key: "wrong".into(), files,
        }).unwrap()).unwrap();
        f.assert_miss_preserves_outputs();
    }

    #[cfg(unix)]
    #[test]
    fn rejects_linked_marker_and_entry() {
        let f = Fixture::new(true, false, false);
        f.marker(vec![f.file("glb", "output.glb", b"new")]);
        let marker = f.entry.join(".complete.sha256");
        let linked_marker = f.root.join("marker.json");
        fs::rename(&marker, &linked_marker).unwrap();
        std::os::unix::fs::symlink(&linked_marker, &marker).unwrap();
        f.assert_miss_preserves_outputs();
        fs::remove_file(&marker).unwrap();
        fs::rename(&linked_marker, &marker).unwrap();

        let actual_entry = f.root.join("actual-entry");
        fs::rename(&f.entry, &actual_entry).unwrap();
        std::os::unix::fs::symlink(&actual_entry, &f.entry).unwrap();
        f.assert_miss_preserves_outputs();
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dag::{BatchTaskSpec, ResolvedTask};
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!(
            "reze_batch_cache_{tag}_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn failed_move_promotion_preserves_source() {
        let root = temp_dir("move_failure");
        let src = root.join("source.glb");
        let dst = root.join("dest.glb");
        fs::write(&src, b"new").unwrap();
        fs::create_dir(&dst).unwrap();
        fs::write(dst.join("keep.txt"), b"keep").unwrap();

        assert!(atomic_promote_move(&src, &dst).is_err());
        assert_eq!(fs::read(&src).unwrap(), b"new");
        assert_eq!(fs::read(dst.join("keep.txt")).unwrap(), b"keep");
        assert!(!fs::read_dir(&root).unwrap().any(|e| {
            e.unwrap().file_name().to_string_lossy().starts_with(".tmp_promote_")
        }));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn copy_and_move_promotion_replace_existing_files() {
        let root = temp_dir("replace");
        let src = root.join("source.glb");
        let copy_dst = root.join("copy.glb");
        let move_dst = root.join("move.glb");
        fs::write(&src, b"new").unwrap();
        fs::write(&copy_dst, b"old").unwrap();
        fs::write(&move_dst, b"old").unwrap();

        atomic_promote_file(&src, &copy_dst).unwrap();
        assert_eq!(fs::read(&src).unwrap(), b"new");
        assert_eq!(fs::read(&copy_dst).unwrap(), b"new");
        atomic_promote_move(&src, &move_dst).unwrap();
        assert!(!src.exists());
        assert_eq!(fs::read(&move_dst).unwrap(), b"new");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn atomic_cache_rejects_corrupted_entry_and_restores_valid() {
        let root = temp_dir("atomic");
        let cache_dir = root.join("cache");
        let src_dir = root.join("src");
        fs::create_dir_all(&src_dir).unwrap();

        let script = src_dir.join("s.jsonl");
        let glb = src_dir.join("p.glb");
        let out_glb = root.join("out/p.glb");
        fs::write(&script, "{\"op\":\"ping\"}\n").unwrap();
        fs::write(&glb, b"glTF-deterministic-payload").unwrap();

        let task = ResolvedTask {
            spec: BatchTaskSpec {
                id: "p1".into(),
                deps: vec![],
                inputs: vec![],
                script_jsonl: "s.jsonl".into(),
                output_glb: Some("out/p.glb".into()),
                output_scene: None,
                run_qa: false,
                intent_json: None,
                max_retries: 0,
            },
            dep_indices: vec![],
            dependents: vec![],
            script_abs: script,
            intent_abs: None,
            input_pairs: vec![],
            output_glb_abs: Some(out_glb.clone()),
            output_glb_rel: Some(PathBuf::from("out/p.glb")),
            output_scene_abs: None,
            output_scene_rel: None,
        };

        let key = compute_task_cache_key(&task, "deadbeef", None, &[]).unwrap();
        let glb_sha = sha256_file(&glb).unwrap();
        store_in_cache_atomic(&cache_dir, &key, Some((&glb, &glb_sha)), None, None).unwrap();

        // Valid cache hit restores output cleanly
        let hit = try_restore_from_cache(&cache_dir, &key, &task).unwrap();
        assert_eq!(hit.glb_sha256.as_deref(), Some(glb_sha.as_str()));
        assert_eq!(fs::read(&out_glb).unwrap(), b"glTF-deterministic-payload");

        // Corrupt cached output -> fails verification cleanly (treated as cache miss)
        fs::write(cache_dir.join(&key).join("output.glb"), b"corrupted").unwrap();
        assert!(try_restore_from_cache(&cache_dir, &key, &task).is_none());

        // A cache miss followed by successful regeneration must repair the key.
        store_in_cache_atomic(&cache_dir, &key, Some((&glb, &glb_sha)), None, None).unwrap();
        let repaired = try_restore_from_cache(&cache_dir, &key, &task).expect("regenerated cache must hit");
        assert_eq!(repaired.glb_sha256.as_deref(), Some(glb_sha.as_str()));
        assert_eq!(fs::read(&out_glb).unwrap(), b"glTF-deterministic-payload");

        // Staging dir without .complete.sha256 is ignored
        let _ = fs::remove_file(cache_dir.join(&key).join(".complete.sha256"));
        assert!(try_restore_from_cache(&cache_dir, &key, &task).is_none());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_cache_repair_validates_all_roles_and_preserves_first_valid_entry() {
        let root = temp_dir("repair_roles");
        let cache = root.join("cache");
        let glb = root.join("input.glb");
        let scene = root.join("input.scene.json");
        let qa = root.join("input.qa.json");
        fs::write(&glb, b"glb").unwrap();
        fs::write(&scene, b"scene").unwrap();
        fs::write(&qa, b"qa").unwrap();
        let hashes = [sha256_file(&glb).unwrap(), sha256_file(&scene).unwrap(), sha256_file(&qa).unwrap()];
        let key = "repair_roles";
        let dir = cache.join(key);
        let expected = [("glb", "output.glb"), ("scene", "output.scene.json"), ("qa", "qa_receipt.json")];
        let write = || store_in_cache_atomic(&cache, key, Some((&glb, &hashes[0])),
            Some((&scene, &hashes[1])), Some((&qa, &hashes[2])));
        write().unwrap();

        for role in ["output.glb", "output.scene.json", "qa_receipt.json"] {
            fs::write(dir.join(role), b"bad").unwrap();
            assert!(!cache_entry_is_valid(&dir, key, &expected));
            write().unwrap();
            assert!(cache_entry_is_valid(&dir, key, &expected));
        }
        for marker in [
            "invalid json",
            r#"{"key":"wrong","files":[]}"#,
            r#"{"key":"repair_roles","files":[]}"#,
        ] {
            fs::write(dir.join(".complete.sha256"), marker).unwrap();
            write().unwrap();
            assert!(cache_entry_is_valid(&dir, key, &expected));
        }
        // Unavailable staged input cannot discard the old entry before a full replacement exists.
        fs::write(dir.join("output.glb"), b"bad").unwrap();
        let missing = root.join("missing.glb");
        assert!(store_in_cache_atomic(&cache, key, Some((&missing, &hashes[0])),
            Some((&scene, &hashes[1])), Some((&qa, &hashes[2]))).is_err());
        assert_eq!(fs::read(dir.join("output.glb")).unwrap(), b"bad");
        write().unwrap();
        // An already valid entry for a deterministic key must not be evicted.
        fs::write(&glb, b"different").unwrap();
        let altered = sha256_file(&glb).unwrap();
        store_in_cache_atomic(&cache, key, Some((&glb, &altered)),
            Some((&scene, &hashes[1])), Some((&qa, &hashes[2]))).unwrap();
        assert_eq!(fs::read(dir.join("output.glb")).unwrap(), b"glb");
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn repair_cache_rejects_links_without_touching_link_targets() {
        use std::os::unix::fs::symlink;
        let root = temp_dir("repair_links");
        let cache = root.join("cache");
        let src = root.join("input.glb");
        fs::write(&src, b"correct").unwrap();
        let sha = sha256_file(&src).unwrap();
        let key = "repair_links";
        let final_dir = cache.join(key);
        let write = || store_in_cache_atomic(&cache, key, Some((&src, &sha)), None, None);
        write().unwrap();
        let output = final_dir.join("output.glb");
        fs::remove_file(&output).unwrap();
        symlink(&src, &output).unwrap();
        write().unwrap();
        assert!(fs::symlink_metadata(&output).unwrap().file_type().is_file());
        let receipt = final_dir.join(".complete.sha256");
        let outside_receipt = root.join("outside-receipt");
        fs::rename(&receipt, &outside_receipt).unwrap();
        symlink(&outside_receipt, &receipt).unwrap();
        write().unwrap();
        assert!(outside_receipt.is_file());
        assert!(fs::symlink_metadata(&receipt).unwrap().file_type().is_file());
        let outside_entry = root.join("outside-entry");
        fs::rename(&final_dir, &outside_entry).unwrap();
        symlink(&outside_entry, &final_dir).unwrap();
        write().unwrap();
        assert!(fs::symlink_metadata(&final_dir).unwrap().file_type().is_dir());
        assert_eq!(fs::read(outside_entry.join("output.glb")).unwrap(), b"correct");
        fs::remove_dir_all(&final_dir).unwrap();
        symlink(root.join("missing"), &final_dir).unwrap();
        write().unwrap();
        assert!(fs::symlink_metadata(&final_dir).unwrap().file_type().is_dir());
        assert_eq!(fs::read(final_dir.join("output.glb")).unwrap(), b"correct");
        assert_eq!(fs::read(&src).unwrap(), b"correct");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn concurrent_writers_repair_one_key_without_partial_outputs() {
        let root = temp_dir("repair_race");
        let cache = root.join("cache");
        let glb = root.join("input.glb");
        fs::write(&glb, b"correct").unwrap();
        let sha = sha256_file(&glb).unwrap();
        let key = "repair_race";
        store_in_cache_atomic(&cache, key, Some((&glb, &sha)), None, None).unwrap();
        fs::write(cache.join(key).join("output.glb"), b"corrupt").unwrap();

        let gate = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    gate.wait();
                    store_in_cache_atomic(&cache, key, Some((&glb, &sha)), None, None).unwrap();
                });
            }
        });
        assert!(cache_entry_is_valid(&cache.join(key), key, &[("glb", "output.glb")]));
        assert_eq!(fs::read(cache.join(key).join("output.glb")).unwrap(), b"correct");
        assert!(fs::read_dir(&cache).unwrap().all(|e| {
            let name = e.unwrap().file_name();
            !name.to_string_lossy().starts_with(".tmp_") && !name.to_string_lossy().starts_with(".bad_")
        }));
        let _ = fs::remove_dir_all(&root);
    }
}
