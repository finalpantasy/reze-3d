mod cache;
mod dag;
mod runner;

use crate::dag::{load_and_validate_dag, ValidatedDag};
use crate::runner::{run_dag, RunOptions};
use reze_id::{RezeError, RezeResult};
use std::env;
use std::fs;
use std::io::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::path::{Path, PathBuf};
use std::process;

fn print_usage() {
    eprintln!(
        "reze-batch: multi-worker DAG execution & content-addressed cache CLI\n\
         Usage:\n\
           reze-batch run --manifest <dag.json> --workers <N> --cache-dir <dir> [--reze-exe <path>] [--reze-qa-exe <path>] [--inject-crash <task_id>] [--out-summary <json>]"
    );
}

fn find_sibling_exe(base_exe: &Path, name: &str) -> Option<PathBuf> {
    let exe_name = if cfg!(windows) && !name.ends_with(".exe") {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    if let Some(dir) = base_exe.parent() {
        let cand = dir.join(&exe_name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

fn resolve_default_reze_exe() -> RezeResult<PathBuf> {
    if let Ok(cur) = env::current_exe() {
        if let Some(p) = find_sibling_exe(&cur, "reze") {
            return Ok(p);
        }
    }
    let rel = PathBuf::from(if cfg!(windows) { "reze.exe" } else { "reze" });
    if rel.is_file() {
        return Ok(rel);
    }
    Err(RezeError::invalid(
        "could not locate reze executable; pass --reze-exe <path>",
    ))
}

fn resolve_default_reze_qa_exe(reze_exe: &Path) -> Option<PathBuf> {
    if let Some(p) = find_sibling_exe(reze_exe, "reze-qa") {
        return Some(p);
    }
    if let Ok(cur) = env::current_exe() {
        if let Some(p) = find_sibling_exe(&cur, "reze-qa") {
            return Some(p);
        }
    }
    let rel = PathBuf::from(if cfg!(windows) {
        "reze-qa.exe"
    } else {
        "reze-qa"
    });
    if rel.is_file() {
        Some(rel)
    } else {
        None
    }
}

// Canonicalize existing ancestors so aliases through symlinked directories
// and not-yet-created output files are compared before workers start.
fn path_identity(path: &Path) -> io::Result<PathBuf> {
    let absolute = if path.is_absolute() { path.to_path_buf() } else { env::current_dir()?.join(path) };
    let mut cursor = absolute.as_path();
    let mut missing = Vec::new();
    loop {
        match fs::canonicalize(cursor) {
            Ok(mut resolved) => {
                for name in missing.into_iter().rev() {
                    resolved.push(name);
                }
                return Ok(resolved);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let name = cursor.file_name().ok_or(e)?;
                missing.push(name);
                cursor = cursor.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unresolved path"))?;
            }
            Err(e) => return Err(e),
        }
    }
}

fn same_existing_file(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(a), Ok(b)) = (fs::metadata(a), fs::metadata(b)) {
            return a.dev() == b.dev() && a.ino() == b.ino();
        }
    }
    let _ = (a, b);
    false
}

fn same_resolved_path(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    { a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()) }
    #[cfg(not(windows))]
    { a == b }
}

fn validate_summary_path(
    summary: &Path,
    manifest: &Path,
    dag: &ValidatedDag,
    opts: &RunOptions,
) -> RezeResult<()> {
    let identity = |p: &Path| path_identity(p).map_err(|e| {
        RezeError::invalid(format!("cannot resolve summary-related path '{}': {e}", p.display()))
    });
    let destination = identity(summary)?;
    if summary.is_dir() || summary.file_name().is_none() {
        return Err(RezeError::invalid(format!("summary destination '{}' is not a file", summary.display())));
    }
    let mut protected = vec![manifest, opts.reze_exe.as_path(), opts.cache_dir.as_path()];
    if let Some(path) = opts.reze_qa_exe.as_deref() { protected.push(path); }
    for task in &dag.tasks {
        protected.push(&task.script_abs);
        protected.extend(task.intent_abs.as_deref());
        protected.extend(task.output_glb_abs.as_deref());
        protected.extend(task.output_scene_abs.as_deref());
        protected.extend(task.input_pairs.iter().map(|(_, p)| p.as_path()));
    }
    for path in protected {
        if same_resolved_path(&destination, &identity(path)?) || same_existing_file(summary, path) {
            return Err(RezeError::invalid(format!(
                "summary destination '{}' aliases batch input, output or executable '{}'",
                summary.display(), path.display()
            )));
        }
    }
    Ok(())
}

static SUMMARY_SEQ: AtomicU64 = AtomicU64::new(0);

fn write_summary(path: &Path, json: &str) -> io::Result<()> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    // Replace rather than truncate the destination; if a hard link was created
    // after preflight, this cannot mutate its linked file's contents.
    let (temp, mut file) = loop {
        let candidate = parent.join(format!(".reze-summary-{}-{}.tmp", process::id(), SUMMARY_SEQ.fetch_add(1, Ordering::Relaxed)));
        match fs::OpenOptions::new().write(true).create_new(true).open(&candidate) {
            Ok(file) => break (candidate, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let written = file.write_all(json.as_bytes());
    drop(file);
    let result = written.and_then(|_| fs::rename(&temp, path));
    if result.is_err() { let _ = fs::remove_file(&temp); }
    result
}

fn cmd_run(args: &[String]) -> RezeResult<()> {
    let mut manifest: Option<PathBuf> = None;
    let mut workers: Option<usize> = None;
    let mut cache_dir: Option<PathBuf> = None;
    let mut reze_exe: Option<PathBuf> = None;
    let mut reze_qa_exe: Option<PathBuf> = None;
    let mut inject_crash: Option<String> = None;
    let mut out_summary: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--manifest" => {
                i += 1;
                manifest = Some(PathBuf::from(args.get(i).ok_or_else(|| {
                    RezeError::invalid("--manifest requires a path")
                })?));
            }
            "--workers" => {
                i += 1;
                let s = args
                    .get(i)
                    .ok_or_else(|| RezeError::invalid("--workers requires a number"))?;
                let w: usize = s
                    .parse()
                    .map_err(|_| RezeError::invalid(format!("invalid --workers '{s}'")))?;
                if w == 0 {
                    return Err(RezeError::invalid("--workers must be >= 1"));
                }
                workers = Some(w);
            }
            "--cache-dir" => {
                i += 1;
                cache_dir = Some(PathBuf::from(args.get(i).ok_or_else(|| {
                    RezeError::invalid("--cache-dir requires a path")
                })?));
            }
            "--reze-exe" => {
                i += 1;
                reze_exe = Some(PathBuf::from(args.get(i).ok_or_else(|| {
                    RezeError::invalid("--reze-exe requires a path")
                })?));
            }
            "--reze-qa-exe" => {
                i += 1;
                reze_qa_exe = Some(PathBuf::from(args.get(i).ok_or_else(|| {
                    RezeError::invalid("--reze-qa-exe requires a path")
                })?));
            }
            "--inject-crash" => {
                i += 1;
                inject_crash = Some(
                    args.get(i)
                        .ok_or_else(|| RezeError::invalid("--inject-crash requires a task_id"))?
                        .clone(),
                );
            }
            "--out-summary" => {
                i += 1;
                out_summary = Some(PathBuf::from(args.get(i).ok_or_else(|| {
                    RezeError::invalid("--out-summary requires a path")
                })?));
            }
            "--help" | "-h" => {
                print_usage();
                return Ok(());
            }
            other => {
                return Err(RezeError::invalid(format!("unknown option '{other}'")));
            }
        }
        i += 1;
    }

    let manifest_path =
        manifest.ok_or_else(|| RezeError::invalid("--manifest <dag.json> is required"))?;
    let workers = workers.ok_or_else(|| RezeError::invalid("--workers <N> is required"))?;
    let cache_dir =
        cache_dir.ok_or_else(|| RezeError::invalid("--cache-dir <dir> is required"))?;

    let dag = load_and_validate_dag(&manifest_path, inject_crash.as_deref())?;
    let reze_exe = match reze_exe {
        Some(p) => p,
        None => resolve_default_reze_exe()?,
    };
    let reze_qa_exe = reze_qa_exe.or_else(|| resolve_default_reze_qa_exe(&reze_exe));

    let opts = RunOptions {
        workers,
        cache_dir,
        reze_exe,
        reze_qa_exe,
        inject_crash,
    };
    if let Some(ref sp) = out_summary {
        validate_summary_path(sp, &manifest_path, &dag, &opts)?;
    }
    let summary = run_dag(&dag, &opts)?;
    let json = serde_json::to_string_pretty(&summary)
        .map_err(|e| RezeError::io(format!("failed serializing summary: {e}")))?;

    if let Some(ref sp) = out_summary {
        validate_summary_path(sp, &manifest_path, &dag, &opts).map_err(|e| {
            RezeError::io(format!("batch finished, but summary destination is no longer valid: {e}"))
        })?;
        write_summary(sp, &json).map_err(|e| {
            RezeError::io(format!("batch finished, but failed writing summary '{}': {e}", sp.display()))
        })?;
    }
    println!("{json}");
    Ok(())
}

fn run_cli() -> RezeResult<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "--help" | "-h" | "help") {
        print_usage();
        return Ok(());
    }
    match args[0].as_str() {
        "run" => cmd_run(&args[1..]),
        other => Err(RezeError::invalid(format!("unknown subcommand '{other}'"))),
    }
}

fn main() {
    if let Err(err) = run_cli() {
        eprintln!("{err}");
        process::exit(1);
    }
}
