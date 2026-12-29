use crate::hash::{collect_tracked_hashes_for_crate, diff_hashes};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub const ENV_CAPTURE_OUT: &str = "REZE_HOT_CAPTURE_OUT";
pub const ENV_TARGET_CRATE: &str = "REZE_HOT_TARGET_CRATE";
pub const ENV_LINK_WRAPPER: &str = "REZE_HOT_LINK_WRAPPER";
pub const ENV_REAL_LINKER: &str = "REZE_HOT_REAL_LINKER";
pub const ENV_LINK_TIMING_OUT: &str = "REZE_HOT_LINK_TIMING_OUT";

/// A linker to use in place of the one that comes with Rust.
pub fn own_lld_link() -> Option<String> {
    env::var("REZE_LLD_LINK").ok().filter(|p| Path::new(p).is_file())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KernelBackend {
    Llvm,
    Cranelift,
}

impl KernelBackend {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Llvm => "llvm",
            Self::Cranelift => "cranelift",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "llvm" => Ok(Self::Llvm),
            "cranelift" => Ok(Self::Cranelift),
            other => Err(format!("unknown --backend '{other}' (expected llvm|cranelift)")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LinkerKind {
    LldLink,
    RustLld,
    Cc,
}

impl LinkerKind {
    pub fn native_default() -> Self {
        if cfg!(target_os = "linux") {
            Self::Cc
        } else {
            Self::LldLink
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::LldLink => "lld-link",
            Self::RustLld => "rust-lld",
            Self::Cc => "cc",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "lld-link" => Ok(Self::LldLink),
            "rust-lld" => Ok(Self::RustLld),
            "cc" => Ok(Self::Cc),
            other => Err(format!("unknown --linker '{other}' (expected lld-link|rust-lld|cc)")),
        }
    }
}

pub fn validate_crate_name(s: &str) -> Result<String, String> {
    match s {
        "reze-kernel-cdylib" | "reze-micro-kernel" => Ok(s.to_string()),
        other => Err(format!(
            "unknown --crate '{other}' (expected reze-kernel-cdylib|reze-micro-kernel)"
        )),
    }
}

pub fn rust_crate_ident(crate_name: &str) -> String {
    crate_name.replace('-', "_")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapturedInvoke {
    pub rustc_exe: String,
    pub cwd: String,
    pub args: Vec<String>,
    pub cargo_env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HotRecipe {
    pub schema_version: u32,
    pub crate_name: String,
    pub rust_crate_name: String,
    pub backend: String,
    pub sysroot: String,
    pub proto_dir: String,
    pub target_dir: String,
    pub profile: String,
    pub rustc_exe: String,
    pub cwd: String,
    pub args: Vec<String>,
    pub cargo_env: BTreeMap<String, String>,
    pub out_dir: String,
    pub out_dir_dll: String,
    pub final_dll: String,
    pub out_dir_pdb: Option<String>,
    pub final_pdb: Option<String>,
    pub extern_paths: Vec<String>,
    pub tracked_hashes: BTreeMap<String, String>,
    pub captured_at_unix_ms: u128,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RebuildReport {
    pub ok: bool,
    pub crate_name: String,
    pub backend: String,
    pub linker: String,
    pub no_std: bool,
    pub used_fallback: bool,
    pub fallback_reason: Option<String>,
    pub hash_check_ms: f64,
    pub rustc_ms: f64,
    pub codegen_ms: Option<f64>,
    pub link_ms: Option<f64>,
    pub copy_ms: f64,
    pub shadow_copy_ms: Option<f64>,
    pub load_ms: Option<f64>,
    pub validate_ms: Option<f64>,
    pub reload_ms: Option<f64>,
    pub kernel_run_ms: Option<f64>,
    pub total_ms: f64,
    pub dll_path: String,
    pub param_tag: Option<u64>,
    pub generation: Option<u64>,
    pub abi_version: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct HotConfig {
    pub proto_dir: PathBuf,
    pub target_dir: PathBuf,
    pub profile: String,
    pub reload_addr: Option<String>,
    pub crate_name: String,
    pub backend: KernelBackend,
    pub linker: LinkerKind,
    pub no_std: bool,
    pub opt_level: Option<u8>,
    pub mir_opt_level: Option<u8>,
    pub threads: Option<u8>,
    pub strip_symbols: bool,
    pub phase_split: bool,
    pub run_sculpt_mesh: Option<String>,
}

impl HotConfig {
    // Linux native std/LLVM is intentionally supported separately from the
    // Windows MSVC/no_std/Cranelift tuning paths. Reject unsupported requests
    // before a Cargo fallback can return a std artifact under a false label.
    pub fn validate_native_backend(&self) -> Result<(), String> {
        if cfg!(target_os = "linux") {
            if self.backend != KernelBackend::Llvm {
                return Err("Linux reze-hot currently supports only --backend llvm".into());
            }
            if self.no_std {
                return Err("Linux reze-hot does not support --no-std (micro-kernel uses Windows CRT)".into());
            }
            if self.linker != LinkerKind::Cc {
                return Err("Linux reze-hot requires --linker cc".into());
            }
        } else if self.linker == LinkerKind::Cc {
            return Err("--linker cc is currently supported only on Linux".into());
        }
        Ok(())
    }

    pub fn recipe_path(&self) -> PathBuf {
        self.target_dir.join("reze-hot").join(format!(
            "recipe_{}_{}.json",
            self.crate_name,
            self.backend.as_str()
        ))
    }

    pub fn profile_subdir(&self) -> &str {
        match self.profile.as_str() {
            "dev" | "" => "debug",
            other => other,
        }
    }

    pub fn dll_filename(&self) -> String {
        format!("{}{}{}", env::consts::DLL_PREFIX, rust_crate_ident(&self.crate_name), env::consts::DLL_SUFFIX)
    }

    pub fn pdb_filename(&self) -> String {
        format!("{}.pdb", rust_crate_ident(&self.crate_name))
    }

    pub fn final_dll_path(&self) -> PathBuf {
        self.target_dir
            .join(self.profile_subdir())
            .join(self.dll_filename())
    }

    pub fn final_pdb_path(&self) -> PathBuf {
        self.target_dir
            .join(self.profile_subdir())
            .join(self.pdb_filename())
    }
}

pub fn resolve_proto_dir(explicit: Option<&str>) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        let pb = PathBuf::from(p);
        let canon = fs::canonicalize(&pb).unwrap_or(pb);
        if canon.join("crates/reze-kernel-cdylib/Cargo.toml").exists() {
            return Ok(canon);
        }
        return Err(format!(
            "manifest-dir '{}' does not contain crates/reze-kernel-cdylib/Cargo.toml",
            canon.display()
        ));
    }

    let cwd = env::current_dir().map_err(|e| format!("current_dir failed: {e}"))?;
    let candidates = [
        cwd.clone(),
        cwd.join("prototype"),
        cwd.parent().map(Path::to_path_buf).unwrap_or_else(|| cwd.clone()),
        cwd.parent()
            .and_then(|p| p.parent())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| cwd.clone()),
    ];
    for c in candidates {
        if c.join("crates/reze-kernel-cdylib/Cargo.toml").exists() {
            return Ok(fs::canonicalize(&c).unwrap_or(c));
        }
    }
    Err("unable to locate REZE prototype workspace root; pass --manifest-dir".to_string())
}

pub fn strip_win_verbatim(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        p.to_path_buf()
    }
}

pub fn handle_linker_wrapper(args: &[String]) -> i32 {
    let real_linker = match env::var(ENV_REAL_LINKER) {
        Ok(p) if !p.is_empty() => p,
        _ => {
            eprintln!("reze-hot link wrapper missing {ENV_REAL_LINKER}");
            return 101;
        }
    };
    let timing_out = env::var(ENV_LINK_TIMING_OUT).ok();

    let t0 = Instant::now();
    let status = Command::new(&real_linker).args(args).status();
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

    if let Some(ref out_p) = timing_out {
        let _ = fs::write(out_p, format!("{elapsed_ms:.4}"));
    }

    match status {
        Ok(st) => st.code().unwrap_or(1),
        Err(e) => {
            eprintln!("reze-hot link wrapper failed spawning '{real_linker}': {e}");
            101
        }
    }
}

pub fn handle_rustc_wrapper(rustc_exe: &str, rustc_args: &[String]) -> i32 {
    if let Ok(capture_out) = env::var(ENV_CAPTURE_OUT) {
        let target_crate =
            env::var(ENV_TARGET_CRATE).unwrap_or_else(|_| "reze_kernel_cdylib".to_string());
        if is_target_cdylib_compile(rustc_args, &target_crate) {
            let cwd = env::current_dir()
                .map(|p| strip_win_verbatim(&p).display().to_string())
                .unwrap_or_default();
            let mut cargo_env = BTreeMap::new();
            for (k, v) in env::vars() {
                if (k.starts_with("CARGO_") || k == "OUT_DIR") && k != "CARGO_MAKEFLAGS" {
                    cargo_env.insert(k, v);
                }
            }
            let captured = CapturedInvoke {
                rustc_exe: rustc_exe.to_string(),
                cwd,
                args: rustc_args.to_vec(),
                cargo_env,
            };
            let out_path = Path::new(&capture_out);
            if let Some(parent) = out_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(json) = serde_json::to_string_pretty(&captured) {
                if let Err(e) = fs::write(out_path, json) {
                    eprintln!("reze-hot wrapper failed writing capture file: {e}");
                    return 101;
                }
            }
        }
    }

    let mut cmd = Command::new(rustc_exe);
    cmd.args(rustc_args);
    match cmd.status() {
        Ok(st) => st.code().unwrap_or(1),
        Err(e) => {
            eprintln!("reze-hot wrapper failed spawning '{rustc_exe}': {e}");
            101
        }
    }
}

fn is_target_cdylib_compile(args: &[String], target_crate: &str) -> bool {
    let mut crate_ok = false;
    let mut is_print_or_ver = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--crate-name" if i + 1 < args.len() => {
                if args[i + 1] == target_crate {
                    crate_ok = true;
                }
                i += 2;
            }
            "--print" | "-vV" | "--version" => {
                is_print_or_ver = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    crate_ok && !is_print_or_ver
}

fn extract_out_dir(args: &[String]) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--out-dir" && i + 1 < args.len() {
            return Some(args[i + 1].clone());
        }
        i += 1;
    }
    None
}

fn extract_extern_paths(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--extern" && i + 1 < args.len() {
            if let Some((_, p)) = args[i + 1].split_once('=') {
                out.push(p.to_string());
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

fn touch_mtime_no_edit(path: &Path) -> Result<(), String> {
    let file = OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|e| format!("failed opening '{}' to bump mtime: {e}", path.display()))?;
    let next_time = SystemTime::now() + std::time::Duration::from_secs(1);
    file.set_modified(next_time)
        .map_err(|e| format!("failed set_modified on '{}': {e}", path.display()))?;
    Ok(())
}

pub fn resolve_toolchain_sysroot(backend: KernelBackend, captured_rustc: Option<&str>) -> Result<(String, String), String> {
    if let Some(cap) = captured_rustc {
        let p = Path::new(cap);
        let lower = cap.to_ascii_lowercase();
        if lower.contains("toolchains") {
            if let Some(bin_dir) = p.parent() {
                if let Some(sysroot_dir) = bin_dir.parent() {
                    let direct_rustc = sysroot_dir.join("bin").join(format!("rustc{}", std::env::consts::EXE_SUFFIX));
                    if direct_rustc.exists() {
                        return Ok((
                            strip_win_verbatim(sysroot_dir).display().to_string(),
                            strip_win_verbatim(&direct_rustc).display().to_string(),
                        ));
                    }
                }
            }
        }
    }

    let toolchain = match backend {
        KernelBackend::Llvm => "stable",
        KernelBackend::Cranelift => "nightly",
    };
    let out = Command::new("rustup")
        .args(["run", toolchain, "rustc", "--print", "sysroot"])
        .output()
        .map_err(|e| format!("rustup run {toolchain} rustc --print sysroot failed: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "rustup run {toolchain} rustc --print sysroot failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let sysroot = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let direct_rustc = Path::new(&sysroot).join("bin").join(format!("rustc{}", std::env::consts::EXE_SUFFIX));
    if !direct_rustc.exists() {
        return Err(format!(
            "direct rustc executable missing at '{}'",
            direct_rustc.display()
        ));
    }
    Ok((sysroot, direct_rustc.display().to_string()))
}

fn run_cargo_probe_build(
    cfg: &HotConfig,
    capture_path: &Path,
    self_exe: &Path,
) -> Result<(), String> {
    let manifest_path = cfg.proto_dir.join("Cargo.toml");
    // `cargo +nightly` only works where cargo is rustup's own stand-in
    let mut cmd = if cfg.backend == KernelBackend::Cranelift {
        let mut cmd = Command::new("rustup");
        cmd.args(["run", "nightly", "cargo"]);
        cmd
    } else {
        Command::new("cargo")
    };
    cmd.current_dir(&cfg.proto_dir);
    cmd.arg("build")
        .arg("--manifest-path")
        .arg(&manifest_path)
        .arg("-p")
        .arg(&cfg.crate_name)
        .arg("--target-dir")
        .arg(&cfg.target_dir);

    if cfg.profile != "dev" && !cfg.profile.is_empty() {
        if cfg.profile == "release" {
            cmd.arg("--release");
        } else {
            cmd.arg("--profile").arg(&cfg.profile);
        }
    }

    cmd.env("RUSTC_WRAPPER", self_exe)
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .env(ENV_CAPTURE_OUT, capture_path)
        .env(ENV_TARGET_CRATE, rust_crate_ident(&cfg.crate_name));

    let output = cmd
        .output()
        .map_err(|e| format!("failed running cargo probe build: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "cargo build -p {} ({}) failed (exit {:?}):\n{stdout}\n{stderr}",
            cfg.crate_name,
            cfg.backend.as_str(),
            output.status.code()
        ));
    }
    Ok(())
}

pub fn probe(cfg: &HotConfig) -> Result<HotRecipe, String> {
    cfg.validate_native_backend()?;
    let hot_dir = cfg.target_dir.join("reze-hot");
    fs::create_dir_all(&hot_dir)
        .map_err(|e| format!("failed creating '{}': {e}", hot_dir.display()))?;

    let capture_path = hot_dir.join(format!(
        "captured_{}_{}.json",
        cfg.crate_name,
        cfg.backend.as_str()
    ));
    if capture_path.exists() {
        let _ = fs::remove_file(&capture_path);
    }

    let self_exe = strip_win_verbatim(
        &env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?,
    );

    run_cargo_probe_build(cfg, &capture_path, &self_exe)?;
    if !capture_path.exists() {
        let cdylib_lib = cfg
            .proto_dir
            .join("crates")
            .join(&cfg.crate_name)
            .join("src/lib.rs");
        touch_mtime_no_edit(&cdylib_lib)?;
        run_cargo_probe_build(cfg, &capture_path, &self_exe)?;
    }
    if !capture_path.exists() {
        return Err(format!(
            "cargo build did not invoke rustc for {} during probe",
            cfg.crate_name
        ));
    }

    let raw = fs::read_to_string(&capture_path)
        .map_err(|e| format!("failed reading capture file: {e}"))?;
    let _ = fs::remove_file(&capture_path);
    let cap: CapturedInvoke =
        serde_json::from_str(&raw).map_err(|e| format!("failed parsing capture JSON: {e}"))?;

    let (sysroot, direct_rustc) = resolve_toolchain_sysroot(cfg.backend, Some(&cap.rustc_exe))?;

    let out_dir = extract_out_dir(&cap.args)
        .ok_or_else(|| "captured rustc args missing --out-dir".to_string())?;
    let out_dir_dll_path = Path::new(&out_dir).join(cfg.dll_filename());
    let final_dll_path = cfg.final_dll_path();
    if !final_dll_path.exists() && !out_dir_dll_path.exists() {
        return Err(format!(
            "expected compiled DLL missing at '{}' and '{}'",
            out_dir_dll_path.display(),
            final_dll_path.display()
        ));
    }

    let out_dir_pdb_path = Path::new(&out_dir).join(cfg.pdb_filename());
    let out_dir_pdb = if out_dir_pdb_path.exists() {
        Some(out_dir_pdb_path.display().to_string())
    } else {
        None
    };
    let final_pdb = if out_dir_pdb.is_some() {
        Some(cfg.final_pdb_path().display().to_string())
    } else {
        None
    };

    let extern_paths = extract_extern_paths(&cap.args);
    let tracked_hashes = collect_tracked_hashes_for_crate(&cfg.proto_dir, &cfg.crate_name)?;
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);

    let recipe = HotRecipe {
        schema_version: 2,
        crate_name: cfg.crate_name.clone(),
        rust_crate_name: rust_crate_ident(&cfg.crate_name),
        backend: cfg.backend.as_str().to_string(),
        sysroot,
        proto_dir: strip_win_verbatim(&cfg.proto_dir).display().to_string(),
        target_dir: strip_win_verbatim(&cfg.target_dir).display().to_string(),
        profile: cfg.profile.clone(),
        rustc_exe: direct_rustc,
        cwd: cap.cwd,
        args: cap.args,
        cargo_env: cap.cargo_env,
        out_dir,
        out_dir_dll: out_dir_dll_path.display().to_string(),
        final_dll: final_dll_path.display().to_string(),
        out_dir_pdb,
        final_pdb,
        extern_paths,
        tracked_hashes,
        captured_at_unix_ms: now_ms,
    };

    let recipe_json = serde_json::to_string_pretty(&recipe)
        .map_err(|e| format!("failed serializing recipe: {e}"))?;
    let recipe_path = cfg.recipe_path();
    let tmp_path = hot_dir.join(format!(
        "recipe_{}_{}.json.tmp",
        cfg.crate_name,
        cfg.backend.as_str()
    ));
    fs::write(&tmp_path, recipe_json)
        .map_err(|e| format!("failed writing recipe tmp: {e}"))?;
    fs::rename(&tmp_path, &recipe_path)
        .map_err(|e| format!("failed committing recipe '{}': {e}", recipe_path.display()))?;

    Ok(recipe)
}

pub fn load_recipe(cfg: &HotConfig) -> Result<HotRecipe, String> {
    let path = cfg.recipe_path();
    let raw = fs::read_to_string(&path)
        .map_err(|e| format!("missing/unreadable recipe '{}': {e}", path.display()))?;
    serde_json::from_str(&raw).map_err(|e| format!("corrupt recipe JSON: {e}"))
}

pub fn check_recipe_freshness(cfg: &HotConfig, recipe: &HotRecipe) -> Result<(), String> {
    if recipe.schema_version != 2 {
        return Err(format!("schema_version_mismatch:{}", recipe.schema_version));
    }
    if recipe.crate_name != cfg.crate_name {
        return Err(format!("crate_mismatch:{}", recipe.crate_name));
    }
    if recipe.backend != cfg.backend.as_str() {
        return Err(format!("backend_mismatch:{}", recipe.backend));
    }
    if recipe.profile != cfg.profile {
        return Err(format!("profile_mismatch:{}", recipe.profile));
    }
    if !Path::new(&recipe.rustc_exe).exists() {
        return Err(format!("missing_rustc:{}", recipe.rustc_exe));
    }
    for ext in &recipe.extern_paths {
        if !Path::new(ext).exists() {
            return Err(format!("missing_extern_artifact:{ext}"));
        }
    }
    let current_hashes = collect_tracked_hashes_for_crate(&cfg.proto_dir, &cfg.crate_name)?;
    if let Some(reason) = diff_hashes(&recipe.tracked_hashes, &current_hashes) {
        return Err(reason);
    }
    Ok(())
}

pub struct ReloadTcpInfo {
    pub param_tag: Option<u64>,
    pub generation: Option<u64>,
    pub abi_version: Option<u32>,
    pub shadow_copy_ms: Option<f64>,
    pub load_ms: Option<f64>,
    pub validate_ms: Option<f64>,
    pub kernel_run_ms: Option<f64>,
}

pub fn send_reload_tcp(
    addr: &str,
    dll_path: &Path,
    sculpt_mesh: Option<&str>,
) -> Result<ReloadTcpInfo, String> {
    let mut stream = TcpStream::connect(addr)
        .map_err(|e| format!("TCP connect '{addr}' failed: {e}"))?;
    let payload = serde_json::json!({
        "op": "reload_kernel",
        "cdylib_path": strip_win_verbatim(dll_path).display().to_string(),
    });
    let line = format!("{payload}\n");
    stream
        .write_all(line.as_bytes())
        .map_err(|e| format!("TCP write failed: {e}"))?;
    stream.flush().map_err(|e| format!("TCP flush failed: {e}"))?;

    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let mut resp_line = String::new();
    reader
        .read_line(&mut resp_line)
        .map_err(|e| format!("TCP read response failed: {e}"))?;
    let val: serde_json::Value = serde_json::from_str(resp_line.trim())
        .map_err(|e| format!("invalid daemon JSON response '{resp_line}': {e}"))?;
    if val.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return Err(format!("reload_kernel failed: {resp_line}"));
    }
    let data = val.get("data");
    let param_tag = data.and_then(|d| d.get("param_tag")).and_then(|v| v.as_u64());
    let generation = data.and_then(|d| d.get("generation")).and_then(|v| v.as_u64());
    let abi_version = data
        .and_then(|d| d.get("abi_version"))
        .and_then(|v| v.as_u64())
        .map(|v| v as u32);
    let shadow_copy_ms = data
        .and_then(|d| d.get("shadow_copy_ms"))
        .and_then(|v| v.as_f64());
    let load_ms = data.and_then(|d| d.get("load_ms")).and_then(|v| v.as_f64());
    let validate_ms = data.and_then(|d| d.get("validate_ms")).and_then(|v| v.as_f64());

    let mut kernel_run_ms = None;
    if let Some(mesh_id) = sculpt_mesh {
        let t_sculpt = Instant::now();
        let sculpt_payload = serde_json::json!({
            "op": "apply_kernel_sculpt",
            "mesh_id": mesh_id,
        });
        writeln!(stream, "{sculpt_payload}").map_err(|e| format!("TCP write sculpt failed: {e}"))?;
        stream.flush().map_err(|e| format!("TCP flush sculpt failed: {e}"))?;
        let mut s_line = String::new();
        reader
            .read_line(&mut s_line)
            .map_err(|e| format!("TCP read sculpt failed: {e}"))?;
        let s_val: serde_json::Value = serde_json::from_str(s_line.trim())
            .map_err(|e| format!("invalid sculpt response '{s_line}': {e}"))?;
        if s_val.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            return Err(format!("apply_kernel_sculpt failed: {s_line}"));
        }
        kernel_run_ms = Some(t_sculpt.elapsed().as_secs_f64() * 1000.0);
    }

    Ok(ReloadTcpInfo {
        param_tag,
        generation,
        abi_version,
        shadow_copy_ms,
        load_ms,
        validate_ms,
        kernel_run_ms,
    })
}

pub struct PersistentDaemonClient {
    child: Option<std::process::Child>,
    pub pid: Option<u32>,
    pub addr: String,
    reader: BufReader<TcpStream>,
    writer: std::io::BufWriter<TcpStream>,
}

impl PersistentDaemonClient {
    pub fn connect(addr: &str) -> Result<Self, String> {
        let stream = TcpStream::connect(addr)
            .map_err(|e| format!("TCP connect '{addr}' failed: {e}"))?;
        let _ = stream.set_nodelay(true);
        let read_stream = stream.try_clone().map_err(|e| format!("TCP clone failed: {e}"))?;
        let _ = read_stream.set_nodelay(true);
        Ok(Self {
            child: None,
            pid: None,
            addr: addr.to_string(),
            reader: BufReader::new(read_stream),
            writer: std::io::BufWriter::new(stream),
        })
    }

    pub fn spawn_listen(reze_exe: &Path) -> Result<Self, String> {
        let mut child = Command::new(reze_exe)
            .args(["serve", "--listen", "127.0.0.1:0"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("failed spawning '{}': {e}", reze_exe.display()))?;

        let pid = child.id();
        let stdout = child.stdout.take().ok_or("missing child stdout")?;
        let mut out_reader = BufReader::new(stdout);
        let mut line = String::new();
        let n = out_reader
            .read_line(&mut line)
            .map_err(|e| format!("failed reading LISTENING port from reze serve: {e}"))?;
        if n == 0 {
            let _ = child.kill();
            let _ = child.wait();
            return Err("reze serve --listen exited before printing LISTENING port".to_string());
        }
        let port_str = line
            .trim()
            .strip_prefix("LISTENING ")
            .ok_or_else(|| format!("unexpected reze serve --listen banner: '{}'", line.trim()))?;
        let port: u16 = port_str
            .parse()
            .map_err(|e| format!("invalid LISTENING port '{port_str}': {e}"))?;
        let addr = format!("127.0.0.1:{port}");
        let mut client = Self::connect(&addr)?;
        client.child = Some(child);
        client.pid = Some(pid);
        Ok(client)
    }

    pub fn send_json_str(&mut self, json_line: &str) -> Result<serde_json::Value, String> {
        writeln!(self.writer, "{json_line}").map_err(|e| format!("TCP write failed: {e}"))?;
        self.writer
            .flush()
            .map_err(|e| format!("TCP flush failed: {e}"))?;
        let mut resp = String::new();
        let n = self
            .reader
            .read_line(&mut resp)
            .map_err(|e| format!("TCP read failed: {e}"))?;
        if n == 0 {
            return Err("reze serve TCP connection closed unexpectedly".to_string());
        }
        let val: serde_json::Value = serde_json::from_str(resp.trim())
            .map_err(|e| format!("invalid daemon JSON response '{resp}': {e}"))?;
        if val.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            return Err(format!("daemon op failed: {resp}"));
        }
        Ok(val)
    }

    pub fn send_reload(
        &mut self,
        dll_path_str: &str,
        sculpt_mesh: Option<&str>,
    ) -> Result<ReloadTcpInfo, String> {
        let payload = format!(
            "{{\"op\":\"reload_kernel\",\"cdylib_path\":{}}}",
            serde_json::to_string(dll_path_str).map_err(|e| e.to_string())?
        );
        let val = self.send_json_str(&payload)?;
        let data = val.get("data");
        let param_tag = data.and_then(|d| d.get("param_tag")).and_then(|v| v.as_u64());
        let generation = data.and_then(|d| d.get("generation")).and_then(|v| v.as_u64());
        let abi_version = data
            .and_then(|d| d.get("abi_version"))
            .and_then(|v| v.as_u64())
            .map(|v| v as u32);
        let shadow_copy_ms = data
            .and_then(|d| d.get("shadow_copy_ms"))
            .and_then(|v| v.as_f64());
        let load_ms = data.and_then(|d| d.get("load_ms")).and_then(|v| v.as_f64());
        let validate_ms = data.and_then(|d| d.get("validate_ms")).and_then(|v| v.as_f64());

        let mut kernel_run_ms = None;
        if let Some(mesh_id) = sculpt_mesh {
            let t_sculpt = Instant::now();
            let sculpt_payload = format!(
                "{{\"op\":\"apply_kernel_sculpt\",\"mesh_id\":{}}}",
                serde_json::to_string(mesh_id).map_err(|e| e.to_string())?
            );
            let _ = self.send_json_str(&sculpt_payload)?;
            kernel_run_ms = Some(t_sculpt.elapsed().as_secs_f64() * 1000.0);
        }

        Ok(ReloadTcpInfo {
            param_tag,
            generation,
            abi_version,
            shadow_copy_ms,
            load_ms,
            validate_ms,
            kernel_run_ms,
        })
    }

    pub fn shutdown(mut self) -> Result<Option<i32>, String> {
        let resp = self.send_json_str(r#"{"op":"shutdown"}"#);
        let _ = self.writer.flush();
        if let Some(mut child) = self.child.take() {
            match resp {
                Ok(_) => {
                    let status = child
                        .wait()
                        .map_err(|e| format!("failed waiting on reze serve exit: {e}"))?;
                    if !status.success() {
                        return Err(format!(
                            "reze serve exited non-zero after shutdown: {:?}",
                            status.code()
                        ));
                    }
                    Ok(status.code())
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    Err(format!("shutdown op failed: {e}"))
                }
            }
        } else {
            resp.map(|_| None)
        }
    }
}

impl Drop for PersistentDaemonClient {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = writeln!(self.writer, "{{\"op\":\"shutdown\"}}");
            let _ = self.writer.flush();
            let mut tmp = String::new();
            let _ = self.reader.read_line(&mut tmp);
            if let Ok(None) = child.try_wait() {
                std::thread::sleep(std::time::Duration::from_millis(50));
                if let Ok(None) = child.try_wait() {
                    let _ = child.kill();
                }
            }
            let _ = child.wait();
        }
    }
}

fn strip_verbatim_str(s: &str) -> String {
    s.strip_prefix(r"\\?\").unwrap_or(s).to_string()
}

pub fn resolve_linker_spec(
    sysroot: &str,
    backend: KernelBackend,
    linker: LinkerKind,
) -> Result<(Option<&'static str>, bool, String), String> {
    match linker {
        LinkerKind::Cc => {
            if !cfg!(target_os = "linux") || backend != KernelBackend::Llvm {
                return Err("--linker cc requires Linux LLVM".into());
            }
            // cc is a compiler driver, not a raw ld binary. Rust invokes
            // it with the CRT, libraries and ELF linker options for this target.
            Ok((Some("gcc"), false, "cc".to_string()))
        }
        LinkerKind::LldLink => {
            if let Some(own) = own_lld_link() {
                Ok((Some("msvc"), false, own))
            } else {
                let fallback = Path::new(sysroot)
                    .join("lib")
                    .join("rustlib")
                    .join("x86_64-pc-windows-msvc")
                    .join("bin")
                    .join("gcc-ld")
                    .join("lld-link.exe");
                if !fallback.exists() {
                    return Err(format!("lld-link missing at '{}'", fallback.display()));
                }
                Ok((Some("msvc"), false, fallback.display().to_string()))
            }
        }
        LinkerKind::RustLld => {
            if backend == KernelBackend::Cranelift {
                let direct = Path::new(sysroot)
                    .join("lib")
                    .join("rustlib")
                    .join("x86_64-pc-windows-msvc")
                    .join("bin")
                    .join("rust-lld.exe");
                if direct.exists() {
                    return Ok((Some("lld-link"), true, direct.display().to_string()));
                }
            }
            let gcc_ld = Path::new(sysroot)
                .join("lib")
                .join("rustlib")
                .join("x86_64-pc-windows-msvc")
                .join("bin")
                .join("gcc-ld")
                .join("lld-link.exe");
            if !gcc_ld.exists() {
                return Err(format!("rust-lld missing at '{}'", gcc_ld.display()));
            }
            Ok((Some("msvc"), false, gcc_ld.display().to_string()))
        }
    }
}

pub(crate) fn build_fast_rustc_args(
    cfg: &HotConfig,
    recipe: &HotRecipe,
    direct_out_dir: &Path,
    linker_override: Option<&Path>,
) -> Result<(Vec<String>, String), String> {
    cfg.validate_native_backend()?;
    let mut out = Vec::with_capacity(recipe.args.len() + 12);
    let mut i = 0;
    let args = &recipe.args;
    while i < args.len() {
        let a = &args[i];
        if a == "--out-dir" && i + 1 < args.len() {
            out.push("--out-dir".to_string());
            out.push(strip_verbatim_str(&direct_out_dir.display().to_string()));
            i += 2;
            continue;
        }
        if a.starts_with("--emit=") {
            out.push("--emit=link".to_string());
            i += 1;
            continue;
        }
        if a.starts_with("--error-format=") || a.starts_with("--json=") {
            i += 1;
            continue;
        }
        if a == "--check-cfg" && i + 1 < args.len() {
            i += 2;
            continue;
        }
        if a.starts_with("--force-warn=") {
            i += 1;
            continue;
        }
        if a.starts_with("-Zcodegen-backend=") {
            i += 1;
            continue;
        }
        if a == "-Z" && i + 1 < args.len() && args[i + 1].starts_with("codegen-backend=") {
            i += 2;
            continue;
        }
        if a == "--extern" && i + 1 < args.len() {
            out.push("--extern".to_string());
            if let Some((k, v)) = args[i + 1].split_once('=') {
                out.push(format!("{k}={}", strip_verbatim_str(v)));
            } else {
                out.push(args[i + 1].clone());
            }
            i += 2;
            continue;
        }
        if a == "-C" && i + 1 < args.len() {
            let next = &args[i + 1];
            if next.starts_with("codegen-units=") {
                out.push("-C".to_string());
                out.push("codegen-units=1".to_string());
                i += 2;
                continue;
            }
            if next.starts_with("debuginfo=") {
                out.push("-C".to_string());
                out.push("debuginfo=0".to_string());
                i += 2;
                continue;
            }
            if (cfg!(target_os = "linux") && next.starts_with("extra-filename="))
                || next.starts_with("incremental=")
                || next.starts_with("linker=")
                || next.starts_with("linker-flavor=")
                || next.starts_with("panic=")
                || (cfg.opt_level.is_some() && next.starts_with("opt-level="))
            {
                i += 2;
                continue;
            }
        }
        if (cfg!(target_os = "linux") && a.starts_with("-Cextra-filename="))
            || a.starts_with("-Clinker=")
            || a.starts_with("-Clinker-flavor=")
            || a.starts_with("-Cpanic=")
            || (cfg.opt_level.is_some() && a.starts_with("-Copt-level="))
        {
            i += 1;
            continue;
        }
        out.push(a.clone());
        i += 1;
    }

    if let Some(opt) = cfg.opt_level {
        out.push("-C".to_string());
        out.push(format!("opt-level={opt}"));
    }

    if cfg.backend == KernelBackend::Cranelift {
        out.push("-Zcodegen-backend=cranelift".to_string());
        if let Some(m) = cfg.mir_opt_level {
            out.push("-Z".to_string());
            out.push(format!("mir-opt-level={m}"));
        }
        if let Some(t) = cfg.threads {
            out.push("-Z".to_string());
            out.push(format!("threads={t}"));
        }
    }

    if cfg.strip_symbols {
        out.push("-C".to_string());
        out.push("strip=symbols".to_string());
    }

    if cfg.no_std && cfg.crate_name == "reze-micro-kernel" {
        out.push("--cfg".to_string());
        out.push("reze_no_std".to_string());
        out.push("-C".to_string());
        out.push("panic=abort".to_string());
    }

    let (flavor, needs_unstable, real_linker) =
        resolve_linker_spec(&recipe.sysroot, cfg.backend, cfg.linker)?;
    if needs_unstable {
        out.push("-Z".to_string());
        out.push("unstable-options".to_string());
    }
    if let Some(fl) = flavor {
        out.push("-C".to_string());
        out.push(format!("linker-flavor={fl}"));
    }
    let effective_linker = linker_override
        .map(|p| strip_verbatim_str(&p.display().to_string()))
        .unwrap_or_else(|| real_linker.clone());
    out.push("-C".to_string());
    out.push(format!("linker={effective_linker}"));
    if cfg!(windows) {
        out.push("-C".to_string());
        out.push("link-arg=/DEBUG:NONE".to_string());
        out.push("-C".to_string());
        out.push("link-arg=/THREADS:1".to_string());
    }

    Ok((out, real_linker))
}

pub fn rebuild(cfg: &HotConfig) -> Result<RebuildReport, String> {
    cfg.validate_native_backend()?;
    let t_total = Instant::now();

    let t_hash = Instant::now();
    let check_res = match load_recipe(cfg) {
        Ok(recipe) => match check_recipe_freshness(cfg, &recipe) {
            Ok(()) => Ok(recipe),
            Err(reason) => Err(reason),
        },
        Err(_) => Err("missing_recipe".to_string()),
    };
    let hash_check_ms = t_hash.elapsed().as_secs_f64() * 1000.0;

    match check_res {
        Ok(recipe) => {
            let dst_dll = Path::new(&recipe.final_dll);
            let direct_out_dir = dst_dll
                .parent()
                .unwrap_or_else(|| Path::new(&recipe.out_dir));
            let _ = fs::create_dir_all(direct_out_dir);

            let self_exe = strip_win_verbatim(
                &env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?,
            );
            let timing_file = cfg.target_dir.join("reze-hot").join("last_link_ms.txt");
            if cfg.phase_split && timing_file.exists() {
                let _ = fs::remove_file(&timing_file);
            }

            let wrapper_opt = if cfg.phase_split {
                Some(self_exe.as_path())
            } else {
                None
            };
            let (fast_args, real_linker) =
                build_fast_rustc_args(cfg, &recipe, direct_out_dir, wrapper_opt)?;

            let t_rustc = Instant::now();
            let mut cmd = Command::new(&recipe.rustc_exe);
            cmd.current_dir(&recipe.cwd)
                .args(&fast_args)
                .env_remove("RUSTC_WRAPPER")
                .env_remove("RUSTC_WORKSPACE_WRAPPER")
                .env_remove("CARGO_MAKEFLAGS")
                .env_remove(ENV_CAPTURE_OUT)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());

            if cfg.phase_split {
                cmd.env(ENV_LINK_WRAPPER, "1")
                    .env(ENV_REAL_LINKER, &real_linker)
                    .env(ENV_LINK_TIMING_OUT, &timing_file);
            } else {
                cmd.env_remove(ENV_LINK_WRAPPER)
                    .env_remove(ENV_REAL_LINKER)
                    .env_remove(ENV_LINK_TIMING_OUT);
            }

            for (k, v) in &recipe.cargo_env {
                if k != "CARGO_MAKEFLAGS" {
                    cmd.env(k, v);
                }
            }

            let output = cmd
                .output()
                .map_err(|e| format!("failed spawning direct rustc: {e}"))?;
            let rustc_ms = t_rustc.elapsed().as_secs_f64() * 1000.0;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(format!(
                    "direct rustc failed (exit {:?}):\n{stderr}",
                    output.status.code()
                ));
            }

            let link_ms = if cfg.phase_split {
                fs::read_to_string(&timing_file)
                    .ok()
                    .and_then(|s| s.trim().parse::<f64>().ok())
            } else {
                None
            };
            let codegen_ms = link_ms.map(|lm| (rustc_ms - lm).max(0.0));

            let mut reload_ms = None;
            let mut shadow_copy_ms = None;
            let mut load_ms = None;
            let mut validate_ms = None;
            let mut kernel_run_ms = None;
            let mut param_tag = None;
            let mut generation = None;
            let mut abi_version = None;
            if let Some(ref addr) = cfg.reload_addr {
                let t_rel = Instant::now();
                let info =
                    send_reload_tcp(addr, dst_dll, cfg.run_sculpt_mesh.as_deref())?;
                reload_ms = Some(t_rel.elapsed().as_secs_f64() * 1000.0);
                param_tag = info.param_tag;
                generation = info.generation;
                abi_version = info.abi_version;
                shadow_copy_ms = info.shadow_copy_ms;
                load_ms = info.load_ms;
                validate_ms = info.validate_ms;
                kernel_run_ms = info.kernel_run_ms;
            }

            let total_ms = t_total.elapsed().as_secs_f64() * 1000.0;
            Ok(RebuildReport {
                ok: true,
                crate_name: cfg.crate_name.clone(),
                backend: cfg.backend.as_str().to_string(),
                linker: cfg.linker.as_str().to_string(),
                no_std: cfg.no_std && cfg.crate_name == "reze-micro-kernel",
                used_fallback: false,
                fallback_reason: None,
                hash_check_ms,
                rustc_ms,
                codegen_ms,
                link_ms,
                copy_ms: 0.0,
                shadow_copy_ms,
                load_ms,
                validate_ms,
                reload_ms,
                kernel_run_ms,
                total_ms,
                dll_path: recipe.final_dll,
                param_tag,
                generation,
                abi_version,
            })
        }
        Err(reason) => {
            let t_cargo = Instant::now();
            let recipe = probe(cfg)?;
            let rustc_ms = t_cargo.elapsed().as_secs_f64() * 1000.0;

            let mut reload_ms = None;
            let mut shadow_copy_ms = None;
            let mut load_ms = None;
            let mut validate_ms = None;
            let mut kernel_run_ms = None;
            let mut param_tag = None;
            let mut generation = None;
            let mut abi_version = None;
            if let Some(ref addr) = cfg.reload_addr {
                let t_rel = Instant::now();
                let info = send_reload_tcp(
                    addr,
                    Path::new(&recipe.final_dll),
                    cfg.run_sculpt_mesh.as_deref(),
                )?;
                reload_ms = Some(t_rel.elapsed().as_secs_f64() * 1000.0);
                param_tag = info.param_tag;
                generation = info.generation;
                abi_version = info.abi_version;
                shadow_copy_ms = info.shadow_copy_ms;
                load_ms = info.load_ms;
                validate_ms = info.validate_ms;
                kernel_run_ms = info.kernel_run_ms;
            }

            let total_ms = t_total.elapsed().as_secs_f64() * 1000.0;
            Ok(RebuildReport {
                ok: true,
                crate_name: cfg.crate_name.clone(),
                backend: cfg.backend.as_str().to_string(),
                linker: cfg.linker.as_str().to_string(),
                no_std: cfg.no_std && cfg.crate_name == "reze-micro-kernel",
                used_fallback: true,
                fallback_reason: Some(reason),
                hash_check_ms,
                rustc_ms,
                codegen_ms: None,
                link_ms: None,
                copy_ms: 0.0,
                shadow_copy_ms,
                load_ms,
                validate_ms,
                reload_ms,
                kernel_run_ms,
                total_ms,
                dll_path: recipe.final_dll,
                param_tag,
                generation,
                abi_version,
            })
        }
    }
}

pub struct PersistentHotSession {
    pub cfg: HotConfig,
    self_exe: PathBuf,
    timing_file: PathBuf,
    cached_recipe: Option<HotRecipe>,
    cached_fast_args: Option<(Vec<String>, String, String)>,
}

fn run_direct_rustc_once(cmd: &mut Command) -> Result<Output, String> {
    cmd.output()
        .map_err(|e| format!("failed spawning direct rustc: {e}"))
}

fn direct_rustc_failure(output: &Output) -> String {
    format!(
        "direct rustc failed (exit {:?}):\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[cfg(test)]
mod flow_direct_rustc_tests {
    use super::*;

    const FIXTURE_COUNT_ENV: &str = "REZE_FLOW_RUSTC_COUNT_FILE";
    const FIXTURE_STATE_ENV: &str = "REZE_FLOW_RUSTC_STATE_FILE";

    struct FlowTempDir(PathBuf);

    impl FlowTempDir {
        fn new() -> Self {
            let path = env::temp_dir().join(format!(
                "reze-hot-flow-rustc-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            ));
            fs::create_dir_all(&path).expect("create flow test directory");
            Self(path)
        }
    }

    impl Drop for FlowTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_fixture_rustc(root: &Path) -> (String, Vec<String>) {
        let script = root.join(if cfg!(windows) {
            "fake-rustc.cmd"
        } else {
            "fake-rustc"
        });
        #[cfg(windows)]
        {
            fs::write(
                &script,
                "@echo off\r\nif exist \"%REZE_FLOW_RUSTC_COUNT_FILE%\" goto second\r\n>\"%REZE_FLOW_RUSTC_COUNT_FILE%\" echo first\r\necho first invocation diagnostic 1>&2\r\ngoto fixture_state\r\n:second\r\n>>\"%REZE_FLOW_RUSTC_COUNT_FILE%\" echo second\r\necho second invocation diagnostic 1>&2\r\n:fixture_state\r\n>>\"%REZE_FLOW_RUSTC_STATE_FILE%\" echo wrapper=%REZE_HOT_LINK_WRAPPER%\r\nif defined REZE_HOT_REAL_LINKER echo real-linker-set>>\"%REZE_FLOW_RUSTC_STATE_FILE%\"\r\nif not defined REZE_HOT_REAL_LINKER echo real-linker-unset>>\"%REZE_FLOW_RUSTC_STATE_FILE%\"\r\nif defined REZE_HOT_LINK_TIMING_OUT echo timing-set>>\"%REZE_FLOW_RUSTC_STATE_FILE%\"\r\nif not defined REZE_HOT_LINK_TIMING_OUT echo timing-unset>>\"%REZE_FLOW_RUSTC_STATE_FILE%\"\r\nexit /b 23\r\n",
            )
            .expect("write rustc fixture");
            let executable = env::var_os("COMSPEC")
                .map(PathBuf::from)
                .filter(|path| path.exists())
                .unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32\cmd.exe"));
            (
                executable.display().to_string(),
                vec![
                    "/D".to_string(),
                    "/C".to_string(),
                    "call".to_string(),
                    script.display().to_string(),
                ],
            )
        }
        #[cfg(unix)]
        {
            fs::write(
                &script,
                "#!/bin/sh\nif [ -e \"$REZE_FLOW_RUSTC_COUNT_FILE\" ]; then\n  printf 'second\\n' >> \"$REZE_FLOW_RUSTC_COUNT_FILE\"\n  printf 'second invocation diagnostic\\n' >&2\nelse\n  printf 'first\\n' > \"$REZE_FLOW_RUSTC_COUNT_FILE\"\n  printf 'first invocation diagnostic\\n' >&2\nfi\nprintf 'wrapper=%s\\n' \"${REZE_HOT_LINK_WRAPPER-unset}\" >> \"$REZE_FLOW_RUSTC_STATE_FILE\"\nif [ -n \"${REZE_HOT_REAL_LINKER-}\" ]; then printf 'real-linker-set\\n' >> \"$REZE_FLOW_RUSTC_STATE_FILE\"; else printf 'real-linker-unset\\n' >> \"$REZE_FLOW_RUSTC_STATE_FILE\"; fi\nif [ -n \"${REZE_HOT_LINK_TIMING_OUT-}\" ]; then printf 'timing-set\\n' >> \"$REZE_FLOW_RUSTC_STATE_FILE\"; else printf 'timing-unset\\n' >> \"$REZE_FLOW_RUSTC_STATE_FILE\"; fi\nexit 23\n",
            )
            .expect("write rustc fixture");
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = fs::metadata(&script)
                .expect("read rustc fixture metadata")
                .permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(&script, permissions).expect("make rustc fixture executable");
            (script.display().to_string(), Vec::new())
        }
    }

    fn fixture_env(temp: &Path) -> (BTreeMap<String, String>, PathBuf, PathBuf) {
        let counter = temp.join("invocations.txt");
        let state = temp.join("env-state.txt");
        let cargo_env = BTreeMap::from([
            (FIXTURE_COUNT_ENV.to_string(), counter.display().to_string()),
            (FIXTURE_STATE_ENV.to_string(), state.display().to_string()),
        ]);
        (cargo_env, counter, state)
    }

    fn fake_sysroot(temp: &Path) -> PathBuf {
        let sysroot = temp.join("sysroot");
        #[cfg(not(target_os = "linux"))]
        {
            for name in ["rust-lld.exe", "gcc-ld/lld-link.exe"] {
                let linker = sysroot.join("lib/rustlib/x86_64-pc-windows-msvc/bin").join(name);
                fs::create_dir_all(linker.parent().expect("fake linker parent"))
                    .expect("create fake linker directory");
                fs::write(linker, b"fixture only").expect("write fake linker marker");
            }
        }
        sysroot
    }

    #[test]
    fn flow_persistent_hot_rebuild_runs_once_and_preserves_first_diagnostic() {
        let temp = FlowTempDir::new();
        let proto_dir = temp.0.join("proto");
        fs::create_dir_all(&proto_dir).expect("create fixture proto directory");
        let cfg = HotConfig {
            proto_dir: proto_dir.clone(),
            target_dir: temp.0.join("target"),
            profile: "dev".to_string(),
            reload_addr: None,
            crate_name: "reze-kernel-cdylib".to_string(),
            backend: KernelBackend::Llvm,
            linker: LinkerKind::native_default(),
            no_std: false,
            opt_level: Some(1),
            mir_opt_level: None,
            threads: Some(4),
            strip_symbols: true,
            phase_split: true,
            run_sculpt_mesh: None,
        };
        let (rustc_exe, args) = write_fixture_rustc(&temp.0);
        let (cargo_env, counter, state) = fixture_env(&temp.0);
        let sysroot = fake_sysroot(&temp.0);
        let out_dir = cfg.target_dir.join(cfg.profile_subdir());
        let recipe = HotRecipe {
            schema_version: 2,
            crate_name: cfg.crate_name.clone(),
            rust_crate_name: rust_crate_ident(&cfg.crate_name),
            backend: cfg.backend.as_str().to_string(),
            sysroot: sysroot.display().to_string(),
            proto_dir: proto_dir.display().to_string(),
            target_dir: cfg.target_dir.display().to_string(),
            profile: cfg.profile.clone(),
            rustc_exe,
            cwd: proto_dir.display().to_string(),
            args,
            cargo_env,
            out_dir: out_dir.display().to_string(),
            out_dir_dll: out_dir.join("fixture.dll").display().to_string(),
            final_dll: cfg.final_dll_path().display().to_string(),
            out_dir_pdb: None,
            final_pdb: None,
            extern_paths: Vec::new(),
            tracked_hashes: collect_tracked_hashes_for_crate(&proto_dir, &cfg.crate_name)
                .expect("collect fixture hashes"),
            captured_at_unix_ms: 0,
        };
        let mut session = PersistentHotSession::new(cfg).expect("create hot session");
        session.cached_recipe = Some(recipe);

        let error = session
            .rebuild_persistent(None)
            .expect_err("fixture rustc should fail");
        assert!(error.contains("direct rustc failed (exit Some(23))"), "{error}");
        assert!(error.contains("first invocation diagnostic"), "{error}");
        assert!(!error.contains("second invocation diagnostic"), "{error}");
        assert_eq!(
            fs::read_to_string(counter)
                .expect("read invocation counter")
                .trim(),
            "first"
        );
        let state = fs::read_to_string(state).expect("read fixture environment state");
        assert!(state.contains("wrapper=1"), "{state}");
        assert!(state.contains("real-linker-set"), "{state}");
        assert!(state.contains("timing-set"), "{state}");
    }
}

impl PersistentHotSession {
    pub fn new(cfg: HotConfig) -> Result<Self, String> {
        cfg.validate_native_backend()?;
        let self_exe = strip_win_verbatim(
            &env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?,
        );
        let timing_file = cfg.target_dir.join("reze-hot").join("last_link_ms.txt");
        Ok(Self {
            cfg,
            self_exe,
            timing_file,
            cached_recipe: None,
            cached_fast_args: None,
        })
    }

    fn prepare_args(&mut self, recipe: &HotRecipe) -> Result<(Vec<String>, String, String), String> {
        if let Some(ref cached) = self.cached_fast_args {
            return Ok(cached.clone());
        }
        let dst_dll_clean = strip_verbatim_str(&recipe.final_dll);
        let dst_dll = Path::new(&dst_dll_clean);
        let direct_out_dir = dst_dll
            .parent()
            .unwrap_or_else(|| Path::new(&recipe.out_dir));
        let _ = fs::create_dir_all(direct_out_dir);

        let wrapper_opt = if self.cfg.phase_split {
            Some(self.self_exe.as_path())
        } else {
            None
        };
        let (fast_args, real_linker) =
            build_fast_rustc_args(&self.cfg, recipe, direct_out_dir, wrapper_opt)?;
        let tup = (fast_args, real_linker, dst_dll_clean);
        self.cached_fast_args = Some(tup.clone());
        Ok(tup)
    }

    pub fn invalidate_cache(&mut self) {
        self.cached_recipe = None;
        self.cached_fast_args = None;
    }

    pub fn rebuild_persistent(
        &mut self,
        daemon: Option<&mut PersistentDaemonClient>,
    ) -> Result<RebuildReport, String> {
        let t_total = Instant::now();

        let t_hash = Instant::now();
        if self.cached_recipe.is_none() {
            if let Ok(r) = load_recipe(&self.cfg) {
                self.cached_recipe = Some(r);
                self.cached_fast_args = None;
            }
        }
        let check_res = match self.cached_recipe.as_ref() {
            Some(recipe) => match check_recipe_freshness(&self.cfg, recipe) {
                Ok(()) => Ok(recipe.clone()),
                Err(reason) => Err(reason),
            },
            None => Err("missing_recipe".to_string()),
        };
        let hash_check_ms = t_hash.elapsed().as_secs_f64() * 1000.0;

        match check_res {
            Ok(recipe) => {
                if self.cfg.phase_split && self.timing_file.exists() {
                    let _ = fs::remove_file(&self.timing_file);
                }

                let (fast_args, real_linker, dst_dll_clean) = self.prepare_args(&recipe)?;

                let t_rustc = Instant::now();
                let mut cmd = Command::new(&recipe.rustc_exe);
                cmd.current_dir(&recipe.cwd)
                    .args(&fast_args)
                    .env_remove("RUSTC_WRAPPER")
                    .env_remove("RUSTC_WORKSPACE_WRAPPER")
                    .env_remove("CARGO_MAKEFLAGS")
                    .env_remove(ENV_CAPTURE_OUT)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped());

                if self.cfg.phase_split {
                    cmd.env(ENV_LINK_WRAPPER, "1")
                        .env(ENV_REAL_LINKER, &real_linker)
                        .env(ENV_LINK_TIMING_OUT, &self.timing_file);
                } else {
                    cmd.env_remove(ENV_LINK_WRAPPER)
                        .env_remove(ENV_REAL_LINKER)
                        .env_remove(ENV_LINK_TIMING_OUT);
                }

                for (k, v) in &recipe.cargo_env {
                    if k != "CARGO_MAKEFLAGS" {
                        cmd.env(k, v);
                    }
                }

                let output = run_direct_rustc_once(&mut cmd)?;
                let rustc_ms = t_rustc.elapsed().as_secs_f64() * 1000.0;
                if !output.status.success() {
                    return Err(direct_rustc_failure(&output));
                }

                let link_ms = if self.cfg.phase_split {
                    fs::read_to_string(&self.timing_file)
                        .ok()
                        .and_then(|s| s.trim().parse::<f64>().ok())
                } else {
                    None
                };
                let codegen_ms = link_ms.map(|lm| (rustc_ms - lm).max(0.0));

                let mut reload_ms = None;
                let mut shadow_copy_ms = None;
                let mut load_ms = None;
                let mut validate_ms = None;
                let mut kernel_run_ms = None;
                let mut param_tag = None;
                let mut generation = None;
                let mut abi_version = None;
                if let Some(client) = daemon {
                    let t_rel = Instant::now();
                    let info =
                        client.send_reload(&dst_dll_clean, self.cfg.run_sculpt_mesh.as_deref())?;
                    reload_ms = Some(t_rel.elapsed().as_secs_f64() * 1000.0);
                    param_tag = info.param_tag;
                    generation = info.generation;
                    abi_version = info.abi_version;
                    shadow_copy_ms = info.shadow_copy_ms;
                    load_ms = info.load_ms;
                    validate_ms = info.validate_ms;
                    kernel_run_ms = info.kernel_run_ms;
                }

                let total_ms = t_total.elapsed().as_secs_f64() * 1000.0;
                Ok(RebuildReport {
                    ok: true,
                    crate_name: self.cfg.crate_name.clone(),
                    backend: self.cfg.backend.as_str().to_string(),
                    linker: self.cfg.linker.as_str().to_string(),
                    no_std: self.cfg.no_std && self.cfg.crate_name == "reze-micro-kernel",
                    used_fallback: false,
                    fallback_reason: None,
                    hash_check_ms,
                    rustc_ms,
                    codegen_ms,
                    link_ms,
                    copy_ms: 0.0,
                    shadow_copy_ms,
                    load_ms,
                    validate_ms,
                    reload_ms,
                    kernel_run_ms,
                    total_ms,
                    dll_path: dst_dll_clean,
                    param_tag,
                    generation,
                    abi_version,
                })
            }
            Err(reason) => {
                self.invalidate_cache();
                let t_cargo = Instant::now();
                let recipe = probe(&self.cfg)?;
                let rustc_ms = t_cargo.elapsed().as_secs_f64() * 1000.0;
                let dst_dll_clean = strip_verbatim_str(&recipe.final_dll);
                self.cached_recipe = Some(recipe);

                let mut reload_ms = None;
                let mut shadow_copy_ms = None;
                let mut load_ms = None;
                let mut validate_ms = None;
                let mut kernel_run_ms = None;
                let mut param_tag = None;
                let mut generation = None;
                let mut abi_version = None;
                if let Some(client) = daemon {
                    let t_rel = Instant::now();
                    let info =
                        client.send_reload(&dst_dll_clean, self.cfg.run_sculpt_mesh.as_deref())?;
                    reload_ms = Some(t_rel.elapsed().as_secs_f64() * 1000.0);
                    param_tag = info.param_tag;
                    generation = info.generation;
                    abi_version = info.abi_version;
                    shadow_copy_ms = info.shadow_copy_ms;
                    load_ms = info.load_ms;
                    validate_ms = info.validate_ms;
                    kernel_run_ms = info.kernel_run_ms;
                }

                let total_ms = t_total.elapsed().as_secs_f64() * 1000.0;
                Ok(RebuildReport {
                    ok: true,
                    crate_name: self.cfg.crate_name.clone(),
                    backend: self.cfg.backend.as_str().to_string(),
                    linker: self.cfg.linker.as_str().to_string(),
                    no_std: self.cfg.no_std && self.cfg.crate_name == "reze-micro-kernel",
                    used_fallback: true,
                    fallback_reason: Some(reason),
                    hash_check_ms,
                    rustc_ms,
                    codegen_ms: None,
                    link_ms: None,
                    copy_ms: 0.0,
                    shadow_copy_ms,
                    load_ms,
                    validate_ms,
                    reload_ms,
                    kernel_run_ms,
                    total_ms,
                    dll_path: dst_dll_clean,
                    param_tag,
                    generation,
                    abi_version,
                })
            }
        }
    }
}
