use reze_id::{RezeError, RezeResult};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchTaskSpec {
    pub id: String,
    #[serde(default)]
    pub deps: Vec<String>,
    #[serde(default)]
    pub inputs: Vec<String>,
    pub script_jsonl: String,
    #[serde(default)]
    pub output_glb: Option<String>,
    #[serde(default)]
    pub output_scene: Option<String>,
    #[serde(default)]
    pub run_qa: bool,
    #[serde(default)]
    pub intent_json: Option<String>,
    #[serde(default)]
    pub max_retries: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchManifest {
    #[serde(default)]
    pub name: Option<String>,
    pub tasks: Vec<BatchTaskSpec>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum ManifestFile {
    Object(BatchManifest),
    Array(Vec<BatchTaskSpec>),
}

#[derive(Debug, Clone)]
pub struct ResolvedTask {
    pub spec: BatchTaskSpec,
    pub dep_indices: Vec<usize>,
    pub dependents: Vec<usize>,
    pub script_abs: PathBuf,
    pub intent_abs: Option<PathBuf>,
    pub input_pairs: Vec<(String, PathBuf)>,
    pub output_glb_abs: Option<PathBuf>,
    pub output_glb_rel: Option<PathBuf>,
    pub output_scene_abs: Option<PathBuf>,
    pub output_scene_rel: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct ValidatedDag {
    pub name: String,
    pub manifest_dir: PathBuf,
    pub tasks: Vec<ResolvedTask>,
}

pub fn resolve_manifest_path(manifest_dir: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        manifest_dir.join(p)
    }
}

fn clean_relative(path: &Path) -> Option<PathBuf> {
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::Normal(s) => clean.push(s),
            std::path::Component::CurDir => {}
            _ => return None,
        }
    }
    (!clean.as_os_str().is_empty()).then_some(clean)
}

pub fn relative_sandbox_subpath(manifest_dir: &Path, raw: &str, resolved: &Path) -> PathBuf {
    clean_relative(Path::new(raw))
        .or_else(|| resolved.strip_prefix(manifest_dir).ok().and_then(clean_relative))
        .or_else(|| resolved.file_name().and_then(|s| clean_relative(Path::new(s))))
        .unwrap_or_else(|| PathBuf::from("artifact.bin"))
}

// Resolve existing ancestors (including symlinks), then normalize missing suffixes.
// Output files need not exist yet. Windows aliases differing only in case are
// conservatively treated as identical, including on case-sensitive volumes.
fn path_identity(path: &Path) -> RezeResult<PathBuf> {
    use std::path::Component;
    let absolute = std::path::absolute(path)
        .map_err(|e| RezeError::io(format!("cannot resolve '{}': {e}", path.display())))?;
    let mut resolved = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::ParentDir => { resolved.pop(); }
            Component::CurDir => {}
            Component::Normal(_) => {
                resolved.push(component.as_os_str());
                if let Ok(canonical) = std::fs::canonicalize(&resolved) {
                    resolved = canonical;
                }
            }
            _ => resolved.push(component.as_os_str()),
        }
    }
    Ok(comparison_path(resolved))
}

fn comparison_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    { PathBuf::from(path.to_string_lossy().to_lowercase()) }
    #[cfg(not(windows))]
    { path }
}

fn path_conflicts(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

fn validate_artifact_paths(
    manifest_path: &Path,
    manifest_dir: &Path,
    tasks: &[ResolvedTask],
) -> RezeResult<()> {
    let mut protected = std::collections::HashSet::new();
    protected.insert(path_identity(manifest_path)?);
    let mut outputs = std::collections::BTreeMap::<PathBuf, usize>::new();
    for (idx, task) in tasks.iter().enumerate() {
        protected.insert(path_identity(&task.script_abs)?);
        if let Some(intent) = &task.intent_abs {
            protected.insert(path_identity(intent)?);
        }
        let mut staged = vec![PathBuf::from("task_script.jsonl")];
        if task.spec.run_qa {
            staged.push(PathBuf::from("qa_receipt.json"));
        }
        let mut identical_inputs = std::collections::HashSet::new();
        for (raw, abs) in &task.input_pairs {
            // Repeating the exact same declared input is harmless; the stage
            // also copies it once. Distinct paths sharing a destination still fail.
            if !identical_inputs.insert((raw, abs)) {
                continue;
            }
            let path = comparison_path(relative_sandbox_subpath(manifest_dir, raw, abs));
            if staged.iter().any(|p| path_conflicts(p, &path)) {
                return Err(RezeError::invalid(format!(
                    "task '{}' sandbox input '{}' collides with another artifact",
                    task.spec.id, path.display()
                )));
            }
            staged.push(path);
        }
        for (abs, rel) in [
            (&task.output_glb_abs, &task.output_glb_rel),
            (&task.output_scene_abs, &task.output_scene_rel),
        ] {
            if let (Some(abs), Some(rel)) = (abs, rel) {
                let path = comparison_path(rel.clone());
                if staged.iter().any(|p| path_conflicts(p, &path)) {
                    return Err(RezeError::invalid(format!(
                        "task '{}' sandbox output '{}' collides with another artifact",
                        task.spec.id, path.display()
                    )));
                }
                staged.push(path);
                let identity = path_identity(abs)?;
                if let Some(owner) = outputs.insert(identity, idx) {
                    return Err(RezeError::invalid(format!(
                        "task '{}' output '{}' aliases output of task '{}'",
                        task.spec.id, abs.display(), tasks[owner].spec.id
                    )));
                }
            }
        }
    }
    let mut previous: Option<(&PathBuf, &str)> = None;
    for (path, &idx) in &outputs {
        let owner = tasks[idx].spec.id.as_str();
        if protected.contains(path) {
            return Err(RezeError::invalid(format!(
                "task '{}' output '{}' aliases a source script, intent or manifest",
                owner, path.display()
            )));
        }
        if let Some((prev, prev_owner)) = previous {
            if path_conflicts(prev, path) {
                return Err(RezeError::invalid(format!(
                    "task '{}' output '{}' conflicts with task '{}' output '{}'",
                    owner, path.display(), prev_owner, prev.display()
                )));
            }
        }
        previous = Some((path, owner));
    }
    // A generated input is valid only if its producer precedes this task
    // in the graph. An already-present output does not establish ordering.
    for (idx, task) in tasks.iter().enumerate() {
        let mut ancestors = None;
        for (_, input) in &task.input_pairs {
            let identity = path_identity(input)?;
            if let Some(&producer) = outputs.get(&identity) {
                let ancestors = ancestors.get_or_insert_with(|| {
                    let mut seen = std::collections::HashSet::new();
                    let mut pending = task.dep_indices.clone();
                    while let Some(dep) = pending.pop() {
                        if seen.insert(dep) {
                            pending.extend(&tasks[dep].dep_indices);
                        }
                    }
                    seen
                });
                if producer == idx || !ancestors.contains(&producer) {
                    return Err(RezeError::invalid(format!(
                        "task '{}' input '{}' requires an upstream dependency on producer '{}'",
                        task.spec.id, input.display(), tasks[producer].spec.id
                    )));
                }
            }
        }
    }
    Ok(())
}

pub fn load_and_validate_dag(
    manifest_path: &Path,
    inject_crash: Option<&str>,
) -> RezeResult<ValidatedDag> {
    let raw = std::fs::read_to_string(manifest_path).map_err(|e| {
        RezeError::io(format!(
            "failed to read manifest '{}': {e}",
            manifest_path.display()
        ))
    })?;
    let parsed: ManifestFile = serde_json::from_str(&raw).map_err(|e| {
        RezeError::parse(format!(
            "invalid manifest JSON '{}': {e}",
            manifest_path.display()
        ))
    })?;
    let manifest = match parsed {
        ManifestFile::Object(m) => m,
        ManifestFile::Array(tasks) => BatchManifest { name: None, tasks },
    };

    if manifest.tasks.is_empty() {
        return Err(RezeError::invalid("manifest contains no tasks"));
    }

    let manifest_dir = manifest_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();

    let mut id_to_idx: HashMap<String, usize> = HashMap::with_capacity(manifest.tasks.len());
    for (idx, task) in manifest.tasks.iter().enumerate() {
        if task.id.trim().is_empty() {
            return Err(RezeError::invalid(format!(
                "task at index {idx} has an empty id"
            )));
        }
        if id_to_idx.insert(task.id.clone(), idx).is_some() {
            return Err(RezeError::invalid(format!(
                "duplicate task id '{}' in manifest",
                task.id
            )));
        }
    }

    if let Some(crash_id) = inject_crash {
        if !id_to_idx.contains_key(crash_id) {
            return Err(RezeError::invalid(format!(
                "--inject-crash task '{}' does not exist in manifest",
                crash_id
            )));
        }
    }

    let n = manifest.tasks.len();
    let mut dep_lists = vec![Vec::new(); n];
    let mut dependents = vec![Vec::new(); n];
    let mut in_degree = vec![0usize; n];

    let mut seen_deps = std::collections::HashSet::new();
    for (idx, task) in manifest.tasks.iter().enumerate() {
        seen_deps.clear();
        for dep_id in &task.deps {
            if dep_id == &task.id {
                return Err(RezeError::invalid(format!(
                    "task '{}' depends on itself (cycle)",
                    task.id
                )));
            }
            let Some(&dep_idx) = id_to_idx.get(dep_id) else {
                return Err(RezeError::invalid(format!(
                    "task '{}' references missing dependency '{}'",
                    task.id, dep_id
                )));
            };
            if seen_deps.insert(dep_idx) {
                dep_lists[idx].push(dep_idx);
                dependents[dep_idx].push(idx);
                in_degree[idx] += 1;
            }
        }
    }

    // Kahn's topological sort to fail closed on cycles
    let mut q: VecDeque<usize> = VecDeque::new();
    for (idx, &deg) in in_degree.iter().enumerate() {
        if deg == 0 {
            q.push_back(idx);
        }
    }
    let mut topo_order = Vec::with_capacity(n);
    while let Some(u) = q.pop_front() {
        topo_order.push(u);
        for &v in &dependents[u] {
            in_degree[v] -= 1;
            if in_degree[v] == 0 {
                q.push_back(v);
            }
        }
    }
    if topo_order.len() != n {
        let cyclic: Vec<&str> = in_degree
            .iter()
            .enumerate()
            .filter_map(|(i, &d)| (d > 0).then_some(manifest.tasks[i].id.as_str()))
            .collect();
        return Err(RezeError::invalid(format!(
            "dependency cycle detected involving tasks: {}",
            cyclic.join(", ")
        )));
    }

    let mut resolved_tasks = Vec::with_capacity(n);
    for (idx, task) in manifest.tasks.into_iter().enumerate() {
        let script_abs = resolve_manifest_path(&manifest_dir, &task.script_jsonl);
        if !script_abs.is_file() {
            return Err(RezeError::invalid(format!(
                "task '{}' script_jsonl does not exist: '{}'",
                task.id,
                script_abs.display()
            )));
        }
        let intent_abs = if let Some(ref ip) = task.intent_json {
            let p = resolve_manifest_path(&manifest_dir, ip);
            if !p.is_file() {
                return Err(RezeError::invalid(format!(
                    "task '{}' intent_json does not exist: '{}'",
                    task.id,
                    p.display()
                )));
            }
            Some(p)
        } else {
            None
        };

        let input_pairs = task
            .inputs
            .iter()
            .map(|raw_in| {
                let abs = resolve_manifest_path(&manifest_dir, raw_in);
                (raw_in.clone(), abs)
            })
            .collect();

        let (output_glb_abs, output_glb_rel) = match task.output_glb {
            Some(ref p) => {
                let abs = resolve_manifest_path(&manifest_dir, p);
                let rel = relative_sandbox_subpath(&manifest_dir, p, &abs);
                (Some(abs), Some(rel))
            }
            None => (None, None),
        };
        let (output_scene_abs, output_scene_rel) = match task.output_scene {
            Some(ref p) => {
                let abs = resolve_manifest_path(&manifest_dir, p);
                let rel = relative_sandbox_subpath(&manifest_dir, p, &abs);
                (Some(abs), Some(rel))
            }
            None => (None, None),
        };

        resolved_tasks.push(ResolvedTask {
            spec: task,
            dep_indices: std::mem::take(&mut dep_lists[idx]),
            dependents: std::mem::take(&mut dependents[idx]),
            script_abs,
            intent_abs,
            input_pairs,
            output_glb_abs,
            output_glb_rel,
            output_scene_abs,
            output_scene_rel,
        });
    }

    validate_artifact_paths(manifest_path, &manifest_dir, &resolved_tasks)?;

    let name = manifest.name.unwrap_or_else(|| {
        manifest_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("batch_dag")
            .to_string()
    });

    Ok(ValidatedDag {
        name,
        manifest_dir,
        tasks: resolved_tasks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "reze_batch_dag_{tag}_{}_{}",
            std::process::id(),
            nanos
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn dag_rejects_output_aliases_and_sandbox_collisions() {
        let dir = make_temp_dir("aliases");
        std::fs::write(dir.join("s.jsonl"), "{}\n").unwrap();
        let manifest = dir.join("dag.json");
        let run = |tasks: serde_json::Value| {
            std::fs::write(&manifest, serde_json::to_vec(&tasks).unwrap()).unwrap();
            load_and_validate_dag(&manifest, None)
        };
        use serde_json::json;
        for tasks in [
            json!([{"id":"a","script_jsonl":"s.jsonl","output_glb":"a.glb"},
                   {"id":"b","script_jsonl":"s.jsonl","output_glb":dir.join("a.glb")}]),
            json!([{"id":"a","script_jsonl":"s.jsonl","output_glb":"nested/../same.glb","output_scene":"same.glb"}]),
            json!([{"id":"a","script_jsonl":"s.jsonl","inputs":["source.glb"],"output_glb":"source.glb"}]),
            json!([{"id":"a","script_jsonl":"s.jsonl","inputs":["../part.glb","part.glb"]}]),
            json!([{"id":"a","script_jsonl":"s.jsonl","output_glb":"task_script.jsonl"}]),
            json!([{"id":"a","script_jsonl":"s.jsonl","run_qa":true,"output_glb":"x.glb","output_scene":"qa_receipt.json"}]),
            json!([{"id":"a","script_jsonl":"s.jsonl","output_scene":"s.jsonl"}]),
            json!([{"id":"a","script_jsonl":"s.jsonl","output_glb":"part.glb"},
                   {"id":"b","script_jsonl":"s.jsonl","inputs":["part.glb"]}]),
            json!([{"id":"a","script_jsonl":"s.jsonl","output_glb":"out"},
                   {"id":"b","script_jsonl":"s.jsonl","output_glb":"out/child.glb"}]),
        ] {
            assert!(run(tasks.clone()).is_err(), "accepted collision: {tasks}");
        }
        assert!(run(json!([{"id":"a","script_jsonl":"s.jsonl","inputs":["part.glb","part.glb"]}])).is_ok());
        assert!(run(json!([{"id":"a","script_jsonl":"s.jsonl","output_glb":"a.glb"},
            {"id":"b","deps":["a"],"script_jsonl":"s.jsonl","inputs":["a.glb"],"output_glb":"b.glb"}])).is_ok());
        assert!(run(json!([{"id":"a","script_jsonl":"s.jsonl","output_glb":"a.glb"},
            {"id":"b","deps":["a"],"script_jsonl":"s.jsonl"},
            {"id":"c","deps":["b"],"script_jsonl":"s.jsonl","inputs":["a.glb"],"output_glb":"c.glb"}])).is_ok());
        #[cfg(unix)]
        {
            std::fs::create_dir(dir.join("real")).unwrap();
            std::os::unix::fs::symlink(dir.join("real"), dir.join("alias")).unwrap();
            assert!(run(json!([{"id":"a","script_jsonl":"s.jsonl","output_glb":"real/a.glb"},
                {"id":"b","script_jsonl":"s.jsonl","output_glb":"alias/a.glb"}])).is_err());
        }
        assert_eq!(relative_sandbox_subpath(&dir, "../outside.glb", &dir.join("../outside.glb")), Path::new("outside.glb"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dag_rejects_missing_dep_duplicate_id_and_cycle() {
        let dir = make_temp_dir("invalid");
        let script = dir.join("s.jsonl");
        std::fs::write(&script, "{\"op\":\"ping\"}\n").unwrap();

        // 1. Missing dependency
        let m_missing = dir.join("missing.json");
        std::fs::write(
            &m_missing,
            r#"{"tasks":[{"id":"a","deps":["ghost"],"script_jsonl":"s.jsonl"}]}"#,
        )
        .unwrap();
        assert!(load_and_validate_dag(&m_missing, None).is_err());

        // 2. Duplicate ID
        let m_dup = dir.join("dup.json");
        std::fs::write(
            &m_dup,
            r#"{"tasks":[{"id":"a","script_jsonl":"s.jsonl"},{"id":"a","script_jsonl":"s.jsonl"}]}"#,
        )
        .unwrap();
        assert!(load_and_validate_dag(&m_dup, None).is_err());

        // 3. Cycle
        let m_cyc = dir.join("cycle.json");
        std::fs::write(
            &m_cyc,
            r#"{"tasks":[{"id":"a","deps":["b"],"script_jsonl":"s.jsonl"},{"id":"b","deps":["a"],"script_jsonl":"s.jsonl"}]}"#,
        )
        .unwrap();
        let err = load_and_validate_dag(&m_cyc, None).unwrap_err();
        assert!(err.message.contains("cycle"), "got: {}", err.message);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
