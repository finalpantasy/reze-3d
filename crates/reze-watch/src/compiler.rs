use crate::salsa::sha256_file_opt;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::env;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub const ENV_CAPTURE_OUT: &str = "REZE_WATCH_CAPTURE_OUT";
pub const ENV_TARGET_CRATE: &str = "REZE_WATCH_TARGET_CRATE";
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
    pub fn native_default() -> Self {
        if cfg!(target_os = "linux") { Self::Llvm } else { Self::Cranelift }
    }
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

#[cfg(test)]
mod flow_direct_rustc_tests {
    use super::*;

    const FIXTURE_COUNT_ENV: &str = "REZE_FLOW_RUSTC_COUNT_FILE";
    const FIXTURE_STATE_ENV: &str = "REZE_FLOW_RUSTC_STATE_FILE";

    struct FlowTempDir(PathBuf);

    impl FlowTempDir {
        fn new() -> Self {
            let path = env::temp_dir().join(format!(
                "reze-watch-flow-rustc-{}-{}",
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
                "@echo off\r\nif exist \"%REZE_FLOW_RUSTC_COUNT_FILE%\" goto second\r\n>\"%REZE_FLOW_RUSTC_COUNT_FILE%\" echo first\r\necho first invocation diagnostic 1>&2\r\ngoto fixture_state\r\n:second\r\n>>\"%REZE_FLOW_RUSTC_COUNT_FILE%\" echo second\r\necho second invocation diagnostic 1>&2\r\n:fixture_state\r\necho wrapper=%REZE_HOT_LINK_WRAPPER%>>\"%REZE_FLOW_RUSTC_STATE_FILE%\"\r\nif defined REZE_HOT_REAL_LINKER echo real-linker-set>>\"%REZE_FLOW_RUSTC_STATE_FILE%\"\r\nif not defined REZE_HOT_REAL_LINKER echo real-linker-unset>>\"%REZE_FLOW_RUSTC_STATE_FILE%\"\r\nif defined REZE_HOT_LINK_TIMING_OUT echo timing-set>>\"%REZE_FLOW_RUSTC_STATE_FILE%\"\r\nif not defined REZE_HOT_LINK_TIMING_OUT echo timing-unset>>\"%REZE_FLOW_RUSTC_STATE_FILE%\"\r\nexit /b 23\r\n",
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
    fn flow_persistent_compile_runs_once_and_preserves_first_diagnostic() {
        let temp = FlowTempDir::new();
        let proto_dir = temp.0.join("proto");
        fs::create_dir_all(&proto_dir).expect("create fixture proto directory");
        let mut cfg = WatchCompilerConfig::default();
        cfg.backend = KernelBackend::Llvm; // any compiler will do: the other one takes only nightly
        cfg.proto_dir = proto_dir.clone();
        cfg.target_dir = temp.0.join("target");
        let (rustc_exe, args) = write_fixture_rustc(&temp.0);
        let (cargo_env, counter, _) = fixture_env(&temp.0);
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
            tracked_hashes: collect_tracked_hashes(&proto_dir, &cfg.crate_name)
                .expect("collect fixture hashes"),
            captured_at_unix_ms: 0,
        };
        let mut session = PersistentCompilerSession::new(cfg);
        session.cached_recipe = Some(recipe);

        let error = session.compile().expect_err("fixture rustc should fail");
        assert!(error.contains("direct rustc failed (exit Some(23))"), "{error}");
        assert!(error.contains("first invocation diagnostic"), "{error}");
        assert!(!error.contains("second invocation diagnostic"), "{error}");
        assert_eq!(
            fs::read_to_string(counter)
                .expect("read invocation counter")
                .trim(),
            "first"
        );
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
        if cfg!(target_os = "linux") { Self::Cc } else { Self::RustLld }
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

pub fn strip_win_verbatim(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        p.to_path_buf()
    }
}

fn strip_verbatim_str(s: &str) -> String {
    s.strip_prefix(r"\\?\").unwrap_or(s).to_string()
}

pub fn resolve_proto_dir(explicit: Option<&str>) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        let pb = PathBuf::from(p);
        let canon = fs::canonicalize(&pb).unwrap_or(pb);
        if canon.join("crates/reze-micro-kernel/Cargo.toml").exists() {
            return Ok(strip_win_verbatim(&canon));
        }
        return Err(format!(
            "manifest-dir '{}' does not contain crates/reze-micro-kernel/Cargo.toml",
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
        if c.join("crates/reze-micro-kernel/Cargo.toml").exists() {
            return Ok(strip_win_verbatim(&fs::canonicalize(&c).unwrap_or(c)));
        }
    }
    Err("unable to locate REZE prototype workspace root; pass --manifest-dir".to_string())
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

#[derive(Debug, Clone)]
pub struct WatchCompilerConfig {
    pub proto_dir: PathBuf,
    pub target_dir: PathBuf,
    pub profile: String,
    pub crate_name: String,
    pub backend: KernelBackend,
    pub linker: LinkerKind,
    pub no_std: bool,
    pub opt_level: Option<u8>,
    pub threads: Option<u8>,
    pub strip_symbols: bool,
}

impl Default for WatchCompilerConfig {
    fn default() -> Self {
        Self {
            proto_dir: PathBuf::from("."),
            target_dir: PathBuf::from("target"),
            profile: "dev".to_string(),
            crate_name: "reze-micro-kernel".to_string(),
            backend: KernelBackend::native_default(),
            linker: LinkerKind::native_default(),
            no_std: cfg!(windows),
            opt_level: Some(1),
            threads: Some(4),
            strip_symbols: true,
        }
    }
}

impl WatchCompilerConfig {
    // The Linux native path is LLVM/std via a compiler driver. The
    // Windows-specific no_std CRT and Cranelift tuning remain separate.
    pub fn validate_native_backend(&self) -> Result<(), String> {
        if cfg!(target_os = "linux") {
            if self.backend != KernelBackend::Llvm {
                return Err("Linux reze-watch currently supports only --backend llvm".into());
            }
            if self.no_std {
                return Err("Linux reze-watch does not support --no-std (micro-kernel uses Windows CRT)".into());
            }
            if self.linker != LinkerKind::Cc {
                return Err("Linux reze-watch requires --linker cc".into());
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

    pub fn final_dll_path(&self) -> PathBuf {
        self.target_dir
            .join(self.profile_subdir())
            .join(self.dll_filename())
    }

    pub fn kernel_src_path(&self) -> PathBuf {
        self.proto_dir
            .join("crates")
            .join(&self.crate_name)
            .join("src")
            .join("lib.rs")
    }
}

pub fn handle_rustc_wrapper(rustc_exe: &str, rustc_args: &[String]) -> i32 {
    if let Ok(capture_out) = env::var(ENV_CAPTURE_OUT) {
        let target_crate =
            env::var(ENV_TARGET_CRATE).unwrap_or_else(|_| "reze_micro_kernel".to_string());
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
                    eprintln!("reze-watch wrapper failed writing capture file: {e}");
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
            eprintln!("reze-watch wrapper failed spawning '{rustc_exe}': {e}");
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

fn collect_tracked_hashes(proto_dir: &Path, crate_name: &str) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    let crate_cargo = format!("crates/{crate_name}/Cargo.toml");
    let mut single_files = vec![
        "Cargo.toml".to_string(),
        "Cargo.lock".to_string(),
        ".cargo/config.toml".to_string(),
        crate_cargo,
    ];
    if crate_name == "reze-kernel-cdylib" {
        single_files.push("crates/reze-kernel-abi/Cargo.toml".to_string());
    }
    for rel in single_files {
        let p = proto_dir.join(&rel);
        map.insert(rel, sha256_file_opt(&p)?);
    }
    Ok(map)
}

fn diff_hashes(expected: &BTreeMap<String, String>, actual: &BTreeMap<String, String>) -> Option<String> {
    for (k, ev) in expected {
        match actual.get(k) {
            None => return Some(format!("tracked_file_removed:{k}")),
            Some(av) if av != ev => return Some(format!("hash_mismatch:{k}")),
            _ => {}
        }
    }
    for k in actual.keys() {
        if !expected.contains_key(k) {
            return Some(format!("tracked_file_added:{k}"));
        }
    }
    None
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

fn resolve_toolchain_sysroot(backend: KernelBackend, captured_rustc: Option<&str>) -> Result<(String, String), String> {
    if let Some(cap) = captured_rustc {
        let p = Path::new(cap);
        if cap.to_ascii_lowercase().contains("toolchains") {
            if let Some(sysroot_dir) = p.parent().and_then(|b| b.parent()) {
                let direct_rustc = sysroot_dir.join("bin").join(format!("rustc{}", env::consts::EXE_SUFFIX));
                if direct_rustc.exists() {
                    return Ok((
                        strip_win_verbatim(sysroot_dir).display().to_string(),
                        strip_win_verbatim(&direct_rustc).display().to_string(),
                    ));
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
        .map_err(|e| format!("rustup sysroot failed: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "rustup run {toolchain} rustc --print sysroot failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let sysroot = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let direct_rustc = Path::new(&sysroot).join("bin").join(format!("rustc{}", env::consts::EXE_SUFFIX));
    if !direct_rustc.exists() {
        return Err(format!("direct rustc missing at '{}'", direct_rustc.display()));
    }
    Ok((sysroot, direct_rustc.display().to_string()))
}

/// A program built or shipped together with this one, wherever the build folder is.
pub fn beside_this_program(name: &str) -> Option<PathBuf> {
    let file = format!("{name}{}", env::consts::EXE_SUFFIX);
    let me = env::current_exe().ok()?;
    me.ancestors().skip(1).take(6).map(|d| d.join(&file)).find(|p| p.is_file())
}

fn resolve_wrapper_exe(cfg: &WatchCompilerConfig) -> Result<(PathBuf, &'static str, &'static str), String> {
    if let Ok(cur) = env::current_exe() {
        let clean = strip_win_verbatim(&cur);
        let stem = clean
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if stem == "reze-watch" {
            return Ok((clean, ENV_CAPTURE_OUT, ENV_TARGET_CRATE));
        }
    }
    if let Some(p) = beside_this_program("reze-watch") {
        return Ok((strip_win_verbatim(&p), ENV_CAPTURE_OUT, ENV_TARGET_CRATE));
    }
    for sub in ["release", "debug"] {
        let p = cfg.target_dir.join(sub).join(format!("reze-watch{}", env::consts::EXE_SUFFIX));
        if p.is_file() {
            return Ok((strip_win_verbatim(&p), ENV_CAPTURE_OUT, ENV_TARGET_CRATE));
        }
    }
    for sub in ["release", "debug"] {
        let p = cfg.target_dir.join(sub).join(format!("reze-hot{}", env::consts::EXE_SUFFIX));
        if p.is_file() {
            return Ok((
                strip_win_verbatim(&p),
                "REZE_HOT_CAPTURE_OUT",
                "REZE_HOT_TARGET_CRATE",
            ));
        }
    }
    Err("unable to locate reze-watch or reze-hot executable for RUSTC_WRAPPER probe".to_string())
}

/// Where rustup keeps nightly's compiler, whatever the path and the environment say.
fn nightly_rustc() -> Result<String, String> {
    let out = Command::new("rustup")
        .args(["which", "--toolchain", "nightly", "rustc"])
        .output()
        .map_err(|e| format!("rustup which failed: {e}"))?;
    if !out.status.success() {
        return Err(format!("no nightly compiler: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn run_cargo_probe_build(
    cfg: &WatchCompilerConfig,
    capture_path: &Path,
    wrapper_exe: &Path,
    env_capture_out: &str,
    env_target_crate: &str,
) -> Result<(), String> {
    let manifest_path = cfg.proto_dir.join("Cargo.toml");
    // `cargo +nightly` only works where cargo is rustup's own stand-in
    let mut cmd = if cfg.backend == KernelBackend::Cranelift {
        let mut cmd = Command::new("rustup");
        cmd.args(["run", "nightly", "cargo"]);
        // a compiler set by hand, or another one earlier on the path, would win over nightly and refuse its options
        cmd.env("RUSTC", nightly_rustc()?);
        cmd
    } else {
        Command::new("cargo")
    };
    cmd.current_dir(&cfg.proto_dir);
    cmd.arg("build")
        .arg("--offline")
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
    cmd.env("RUSTC_WRAPPER", wrapper_exe)
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .env(env_capture_out, capture_path)
        .env(env_target_crate, rust_crate_ident(&cfg.crate_name));

    let output = cmd
        .output()
        .map_err(|e| format!("failed running cargo probe build: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo build -p {} failed:\n{}",
            cfg.crate_name,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}

pub fn probe_recipe(cfg: &WatchCompilerConfig) -> Result<HotRecipe, String> {
    cfg.validate_native_backend()?;
    let hot_dir = cfg.target_dir.join("reze-hot");
    fs::create_dir_all(&hot_dir)
        .map_err(|e| format!("failed creating '{}': {e}", hot_dir.display()))?;

    let capture_path = hot_dir.join(format!(
        "watch_captured_{}_{}.json",
        cfg.crate_name,
        cfg.backend.as_str()
    ));
    if capture_path.exists() {
        let _ = fs::remove_file(&capture_path);
    }
    let (wrapper_exe, env_cap, env_crate) = resolve_wrapper_exe(cfg)?;

    run_cargo_probe_build(cfg, &capture_path, &wrapper_exe, env_cap, env_crate)?;
    if !capture_path.exists() {
        touch_mtime_no_edit(&cfg.kernel_src_path())?;
        run_cargo_probe_build(cfg, &capture_path, &wrapper_exe, env_cap, env_crate)?;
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
    let out_dir_dll = Path::new(&out_dir).join(cfg.dll_filename()).display().to_string();
    let final_dll = cfg.final_dll_path().display().to_string();
    let extern_paths = extract_extern_paths(&cap.args);
    let tracked_hashes = collect_tracked_hashes(&cfg.proto_dir, &cfg.crate_name)?;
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
        out_dir_dll,
        final_dll,
        out_dir_pdb: None,
        final_pdb: None,
        extern_paths,
        tracked_hashes,
        captured_at_unix_ms: now_ms,
    };

    let json = serde_json::to_string_pretty(&recipe).map_err(|e| e.to_string())?;
    let recipe_path = cfg.recipe_path();
    let tmp = hot_dir.join(format!(
        "recipe_{}_{}.json.tmp",
        cfg.crate_name,
        cfg.backend.as_str()
    ));
    fs::write(&tmp, json).map_err(|e| format!("failed writing recipe tmp: {e}"))?;
    fs::rename(&tmp, &recipe_path)
        .map_err(|e| format!("failed committing recipe '{}': {e}", recipe_path.display()))?;
    Ok(recipe)
}

fn load_recipe(cfg: &WatchCompilerConfig) -> Result<HotRecipe, String> {
    let raw = fs::read_to_string(cfg.recipe_path())
        .map_err(|e| format!("missing recipe: {e}"))?;
    serde_json::from_str(&raw).map_err(|e| format!("corrupt recipe: {e}"))
}

fn check_recipe_freshness(cfg: &WatchCompilerConfig, recipe: &HotRecipe) -> Result<(), String> {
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
    // a recipe kept from a run with another compiler set by hand would refuse nightly options at every save
    if cfg.backend == KernelBackend::Cranelift && !recipe.rustc_exe.contains("nightly") {
        return Err(format!("not_nightly:{}", recipe.rustc_exe));
    }
    if !Path::new(&recipe.rustc_exe).exists() {
        return Err(format!("missing_rustc:{}", recipe.rustc_exe));
    }
    for ext in &recipe.extern_paths {
        if !Path::new(ext).exists() {
            return Err(format!("missing_extern:{ext}"));
        }
    }
    let current = collect_tracked_hashes(&cfg.proto_dir, &cfg.crate_name)?;
    if let Some(reason) = diff_hashes(&recipe.tracked_hashes, &current) {
        return Err(reason);
    }
    Ok(())
}

fn resolve_linker_spec(
    sysroot: &str,
    backend: KernelBackend,
    linker: LinkerKind,
) -> Result<(Option<&'static str>, bool, String), String> {
    match linker {
        LinkerKind::Cc => {
            if !cfg!(target_os = "linux") || backend != KernelBackend::Llvm {
                return Err("--linker cc requires Linux LLVM".into());
            }
            Ok((Some("gcc"), false, "cc".to_string()))
        }
        LinkerKind::LldLink => {
            if let Some(own) = own_lld_link() {
                Ok((Some("msvc"), false, own))
            } else {
                let fb = Path::new(sysroot)
                    .join("lib/rustlib/x86_64-pc-windows-msvc/bin/gcc-ld/lld-link.exe");
                if !fb.exists() {
                    return Err(format!("lld-link missing at '{}'", fb.display()));
                }
                Ok((Some("msvc"), false, fb.display().to_string()))
            }
        }
        LinkerKind::RustLld => {
            if backend == KernelBackend::Cranelift {
                let direct = Path::new(sysroot)
                    .join("lib/rustlib/x86_64-pc-windows-msvc/bin/rust-lld.exe");
                if direct.exists() {
                    return Ok((Some("lld-link"), true, direct.display().to_string()));
                }
            }
            let gcc_ld = Path::new(sysroot)
                .join("lib/rustlib/x86_64-pc-windows-msvc/bin/gcc-ld/lld-link.exe");
            if !gcc_ld.exists() {
                return Err(format!("rust-lld missing at '{}'", gcc_ld.display()));
            }
            Ok((Some("msvc"), false, gcc_ld.display().to_string()))
        }
    }
}

fn build_fast_rustc_args(
    cfg: &WatchCompilerConfig,
    recipe: &HotRecipe,
    direct_out_dir: &Path,
) -> Result<Vec<String>, String> {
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
        if a.starts_with("--error-format=") || a.starts_with("--json=") || a.starts_with("--force-warn=") {
            i += 1;
            continue;
        }
        if a == "--check-cfg" && i + 1 < args.len() {
            i += 2;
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
    out.push("-C".to_string());
    out.push(format!("linker={real_linker}"));
    if cfg!(windows) {
        out.push("-C".to_string());
        out.push("link-arg=/DEBUG:NONE".to_string());
        out.push("-C".to_string());
        out.push("link-arg=/THREADS:1".to_string());
    }

    Ok(out)
}

#[derive(Debug, Clone)]
pub struct CompileOutcome {
    pub dll_path: String,
    pub used_fallback: bool,
    pub fallback_reason: Option<String>,
    pub hash_check_ms: f64,
    pub compile_ms: f64,
}

pub struct PersistentCompilerSession {
    pub cfg: WatchCompilerConfig,
    cached_recipe: Option<HotRecipe>,
    cached_fast_args: Option<(Vec<String>, String)>,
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

impl PersistentCompilerSession {
    pub fn new(cfg: WatchCompilerConfig) -> Self {
        Self {
            cfg,
            cached_recipe: None,
            cached_fast_args: None,
        }
    }

    pub fn ensure_warm(&mut self) -> Result<(), String> {
        self.cfg.validate_native_backend()?;
        if self.cached_recipe.is_none() {
            if let Ok(r) = load_recipe(&self.cfg) {
                if check_recipe_freshness(&self.cfg, &r).is_ok() {
                    self.cached_recipe = Some(r);
                }
            }
        }
        if self.cached_recipe.is_none() {
            let r = probe_recipe(&self.cfg)?;
            self.cached_recipe = Some(r);
        }
        if let Some(ref r) = self.cached_recipe.clone() {
            let _ = self.prepare_args(r)?;
        }
        Ok(())
    }

    fn prepare_args(&mut self, recipe: &HotRecipe) -> Result<(Vec<String>, String), String> {
        if let Some(ref cached) = self.cached_fast_args {
            return Ok(cached.clone());
        }
        let dst_dll_clean = strip_verbatim_str(&recipe.final_dll);
        let dst_dll = Path::new(&dst_dll_clean);
        let direct_out_dir = dst_dll
            .parent()
            .unwrap_or_else(|| Path::new(&recipe.out_dir));
        let _ = fs::create_dir_all(direct_out_dir);
        let fast_args = build_fast_rustc_args(&self.cfg, recipe, direct_out_dir)?;
        let tup = (fast_args, dst_dll_clean);
        self.cached_fast_args = Some(tup.clone());
        Ok(tup)
    }

    pub fn compile(&mut self) -> Result<CompileOutcome, String> {
        self.cfg.validate_native_backend()?;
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
                let (fast_args, dst_dll_clean) = self.prepare_args(&recipe)?;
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
                for (k, v) in &recipe.cargo_env {
                    if k != "CARGO_MAKEFLAGS" {
                        cmd.env(k, v);
                    }
                }
                let output = run_direct_rustc_once(&mut cmd)?;
                let compile_ms = t_rustc.elapsed().as_secs_f64() * 1000.0;
                if !output.status.success() {
                    return Err(direct_rustc_failure(&output));
                }
                Ok(CompileOutcome {
                    dll_path: dst_dll_clean,
                    used_fallback: false,
                    fallback_reason: None,
                    hash_check_ms,
                    compile_ms,
                })
            }
            Err(reason) => {
                self.cached_recipe = None;
                self.cached_fast_args = None;
                let t_cargo = Instant::now();
                let recipe = probe_recipe(&self.cfg)?;
                let compile_ms = t_cargo.elapsed().as_secs_f64() * 1000.0;
                let dst_dll_clean = strip_verbatim_str(&recipe.final_dll);
                self.cached_recipe = Some(recipe);
                Ok(CompileOutcome {
                    dll_path: dst_dll_clean,
                    used_fallback: true,
                    fallback_reason: Some(reason),
                    hash_check_ms,
                    compile_ms,
                })
            }
        }
    }
}
