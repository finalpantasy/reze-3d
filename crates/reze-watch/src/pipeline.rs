use crate::compiler::{PersistentCompilerSession, WatchCompilerConfig};
use crate::salsa::{
    pe_deterministic_abi_sha256, sha256_file_opt, EarlyCutoffStage, SalsaStats, SalsaWatchMemo,
    SourceCheckResult,
};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Instant;

pub struct PersistentDaemonClient {
    child: Option<Child>,
    pub pid: Option<u32>,
    pub addr: String,
    reader: BufReader<TcpStream>,
    writer: BufWriter<TcpStream>,
}

impl PersistentDaemonClient {
    pub fn connect(addr: &str) -> Result<Self, String> {
        let stream =
            TcpStream::connect(addr).map_err(|e| format!("TCP connect '{addr}' failed: {e}"))?;
        let _ = stream.set_nodelay(true);
        let read_stream = stream
            .try_clone()
            .map_err(|e| format!("TCP clone failed: {e}"))?;
        let _ = read_stream.set_nodelay(true);
        Ok(Self {
            child: None,
            pid: None,
            addr: addr.to_string(),
            reader: BufReader::new(read_stream),
            writer: BufWriter::new(stream),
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

pub fn resolve_reze_exe(cfg: &WatchCompilerConfig, explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        if p.is_file() {
            return Ok(p.to_path_buf());
        }
        return Err(format!("explicit --reze-exe '{}' does not exist", p.display()));
    }
    // The one built or shipped together with this program, wherever the build folder is.
    let name = format!("reze{}", std::env::consts::EXE_SUFFIX);
    if let Some(p) = crate::compiler::beside_this_program("reze") {
        return Ok(p);
    }
    let rel_exe = cfg.target_dir.join("release").join(&name);
    if rel_exe.is_file() {
        return Ok(rel_exe);
    }
    let debug_exe = cfg.target_dir.join("debug").join(&name);
    if debug_exe.is_file() {
        return Ok(debug_exe);
    }
    Err(format!(
        "reze executable not found beside this program, at '{}' or '{}'",
        rel_exe.display(),
        debug_exe.display()
    ))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchRoundReport {
    pub ok: bool,
    pub early_cutoff: Option<String>,
    pub used_fallback: bool,
    pub watch_detect_ms: f64,
    pub salsa_check_ms: f64,
    pub hash_check_ms: f64,
    pub compile_ms: f64,
    pub shadow_copy_ms: f64,
    pub load_library_w_ms: f64,
    pub validate_ms: f64,
    pub reload_total_ms: f64,
    pub deform_100k_ms: f64,
    pub render_pbr_ms: f64,
    pub total_save_to_frame_ms: f64,
    pub param_tag: Option<u64>,
    pub tri_count: u64,
    pub png_bytes: u64,
    pub frame_sha256: Option<String>,
    pub frame_path: String,
    pub salsa_revision: u64,
}

pub struct WatchPipeline {
    pub compiler: PersistentCompilerSession,
    pub daemon: PersistentDaemonClient,
    pub memo: SalsaWatchMemo,
    pub frame_path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub tri_count: u64,
    render_cmd: String,
    sculpt_cmd: String,
}

impl WatchPipeline {
    pub fn start(
        cfg: WatchCompilerConfig,
        reze_exe: Option<&Path>,
        frame_path: PathBuf,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        if let Some(parent) = frame_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed creating '{}': {e}", parent.display()))?;
        }
        let exe = resolve_reze_exe(&cfg, reze_exe)?;
        let mut compiler = PersistentCompilerSession::new(cfg.clone());
        compiler.ensure_warm()?;

        let mut daemon = PersistentDaemonClient::spawn_listen(&exe)?;
        let _ = daemon.send_json_str(
            r#"{"op":"create_material","id":"sculpt_mat","base_color":[0.72,0.75,0.80,1.0],"metallic":0.82,"roughness":0.28}"#,
        )?;
        let _ = daemon.send_json_str(
            r#"{"op":"create_mesh","id":"sculpt_mesh","closed":true,"recipe":{"op":"sphere","r":1.0,"segs":320}}"#,
        )?;
        let _ = daemon.send_json_str(
            r#"{"op":"create_node","id":"sculpt_node","mesh_id":"sculpt_mesh","material_override":"sculpt_mat"}"#,
        )?;
        let info =
            daemon.send_json_str(r#"{"op":"inspect_ex","target":"sculpt_mesh","mode":"default"}"#)?;
        let tri_count = info["data"]["triangles"].as_u64().unwrap_or(0);
        if tri_count < 100_000 {
            return Err(format!(
                "expected >= 100k tris for sculpt_mesh, got {tri_count}"
            ));
        }

        let frame_str = serde_json::to_string(&frame_path.display().to_string())
            .map_err(|e| e.to_string())?;
        let render_cmd = format!(
            "{{\"op\":\"render_preview\",\"path\":{frame_str},\"width\":{width},\"height\":{height},\"mode\":\"pbr\"}}"
        );
        let sculpt_cmd = r#"{"op":"apply_kernel_sculpt","mesh_id":"sculpt_mesh"}"#.to_string();

        Ok(Self {
            compiler,
            daemon,
            memo: SalsaWatchMemo::new(),
            frame_path,
            width,
            height,
            tri_count,
            render_cmd,
            sculpt_cmd,
        })
    }

    /// Resets `sculpt_mesh` to the pristine 101,760-tri base sphere before a new live edit round.
    pub fn reset_sculpt_mesh(&mut self) -> Result<(), String> {
        let _ = self.daemon.send_json_str(
            r#"{"op":"create_mesh","id":"sculpt_mesh","upsert":true,"closed":true,"recipe":{"op":"sphere","r":1.0,"segs":320}}"#,
        )?;
        Ok(())
    }

    /// Seeds Salsa memoization from the current on-disk kernel source (without compiling/rendering).
    pub fn seed_source_from_disk(&mut self) -> Result<(), String> {
        let src_path = self.compiler.cfg.kernel_src_path();
        let bytes = fs::read(&src_path)
            .map_err(|e| format!("failed reading '{}': {e}", src_path.display()))?;
        if let SourceCheckResult::Changed {
            raw_sha256,
            normalized_sha256,
        } = self.memo.check_source(&bytes)
        {
            self.memo.commit_source(raw_sha256, normalized_sha256);
        }
        Ok(())
    }

    /// Runs one live cycle triggered by a file save at `save_started_at` and detected at `detected_at`.
    pub fn process_save(
        &mut self,
        save_started_at: Instant,
        detected_at: Instant,
    ) -> Result<WatchRoundReport, String> {
        let watch_detect_ms = detected_at
            .saturating_duration_since(save_started_at)
            .as_secs_f64()
            * 1000.0;

        let t_salsa = Instant::now();
        let src_path = self.compiler.cfg.kernel_src_path();
        let src_bytes = fs::read(&src_path)
            .map_err(|e| format!("failed reading '{}': {e}", src_path.display()))?;
        let src_check = self.memo.check_source(&src_bytes);
        let salsa_check_ms = t_salsa.elapsed().as_secs_f64() * 1000.0;

        let (raw_sha, norm_sha) = match src_check {
            SourceCheckResult::EarlyCutoff(stage) => {
                let total_ms = save_started_at.elapsed().as_secs_f64() * 1000.0;
                return Ok(WatchRoundReport {
                    ok: true,
                    early_cutoff: Some(stage.as_str().to_string()),
                    used_fallback: false,
                    watch_detect_ms,
                    salsa_check_ms,
                    hash_check_ms: 0.0,
                    compile_ms: 0.0,
                    shadow_copy_ms: 0.0,
                    load_library_w_ms: 0.0,
                    validate_ms: 0.0,
                    reload_total_ms: 0.0,
                    deform_100k_ms: 0.0,
                    render_pbr_ms: 0.0,
                    total_save_to_frame_ms: total_ms,
                    param_tag: self.memo.param_tag,
                    tri_count: self.tri_count,
                    png_bytes: fs::metadata(&self.frame_path).map(|m| m.len()).unwrap_or(0),
                    frame_sha256: self.memo.frame_sha256.clone(),
                    frame_path: self.frame_path.display().to_string(),
                    salsa_revision: self.memo.stats.revision,
                });
            }
            SourceCheckResult::Changed {
                raw_sha256,
                normalized_sha256,
            } => (raw_sha256, normalized_sha256),
        };
        // Compile native cdylib BEFORE committing Salsa source revision so
        // failed builds never poison memoization.
        let comp = self.compiler.compile()?;
        self.memo.commit_source(raw_sha, norm_sha);
        let dll_bytes = fs::read(&comp.dll_path)
            .map_err(|e| format!("failed reading compiled DLL '{}': {e}", comp.dll_path))?;
        let abi_sha = pe_deterministic_abi_sha256(&dll_bytes);

        // Check compiled artifact early cutoff (unless param_tag changed; extract param_tag after load or via quick check)
        // Reload into persistent reze daemon (shadow-copy + platform loader + ABI validate)
        let t_reload = Instant::now();
        let reload_req = format!(
            "{{\"op\":\"reload_kernel\",\"cdylib_path\":{}}}",
            serde_json::to_string(&comp.dll_path).map_err(|e| e.to_string())?
        );
        let reload_resp = self.daemon.send_json_str(&reload_req)?;
        let reload_total_ms = t_reload.elapsed().as_secs_f64() * 1000.0;

        let data = &reload_resp["data"];
        let param_tag = data["param_tag"].as_u64();
        let shadow_copy_ms = data["shadow_copy_ms"].as_f64().unwrap_or(0.0);
        let load_library_w_ms = data["load_ms"].as_f64().unwrap_or(0.0);
        let validate_ms = data["validate_ms"].as_f64().unwrap_or(0.0);

        if self.memo.check_compiled(&abi_sha, param_tag) {
            let total_ms = save_started_at.elapsed().as_secs_f64() * 1000.0;
            return Ok(WatchRoundReport {
                ok: true,
                early_cutoff: Some(EarlyCutoffStage::CompiledArtifactUnchanged.as_str().to_string()),
                used_fallback: comp.used_fallback,
                watch_detect_ms,
                salsa_check_ms,
                hash_check_ms: comp.hash_check_ms,
                compile_ms: comp.compile_ms,
                shadow_copy_ms,
                load_library_w_ms,
                validate_ms,
                reload_total_ms,
                deform_100k_ms: 0.0,
                render_pbr_ms: 0.0,
                total_save_to_frame_ms: total_ms,
                param_tag,
                tri_count: self.tri_count,
                png_bytes: fs::metadata(&self.frame_path).map(|m| m.len()).unwrap_or(0),
                frame_sha256: self.memo.frame_sha256.clone(),
                frame_path: self.frame_path.display().to_string(),
                salsa_revision: self.memo.stats.revision,
            });
        }
        self.memo.commit_compiled(abi_sha, param_tag);

        // 101k-tri deform
        let t_deform = Instant::now();
        let _ = self.daemon.send_json_str(&self.sculpt_cmd)?;
        let deform_100k_ms = t_deform.elapsed().as_secs_f64() * 1000.0;

        // CPU PBR PNG render
        let t_render = Instant::now();
        let render_resp = self.daemon.send_json_str(&self.render_cmd)?;
        let render_wall_ms = t_render.elapsed().as_secs_f64() * 1000.0;
        let render_pbr_ms = render_resp["data"]["render_ms"]
            .as_f64()
            .unwrap_or(render_wall_ms);

        let total_save_to_frame_ms = save_started_at.elapsed().as_secs_f64() * 1000.0;
        let png_bytes = fs::metadata(&self.frame_path).map(|m| m.len()).unwrap_or(0);
        let frame_sha256 = sha256_file_opt(&self.frame_path)?;
        let mesh_digest = format!("{}:{}", param_tag.unwrap_or(0), self.tri_count);
        self.memo.commit_frame(mesh_digest, frame_sha256.clone());

        Ok(WatchRoundReport {
            ok: true,
            early_cutoff: None,
            used_fallback: comp.used_fallback,
            watch_detect_ms,
            salsa_check_ms,
            hash_check_ms: comp.hash_check_ms,
            compile_ms: comp.compile_ms,
            shadow_copy_ms,
            load_library_w_ms,
            validate_ms,
            reload_total_ms,
            deform_100k_ms,
            render_pbr_ms,
            total_save_to_frame_ms,
            param_tag,
            tri_count: self.tri_count,
            png_bytes,
            frame_sha256: Some(frame_sha256),
            frame_path: self.frame_path.display().to_string(),
            salsa_revision: self.memo.stats.revision,
        })
    }

    pub fn salsa_stats(&self) -> &SalsaStats {
        &self.memo.stats
    }

    pub fn shutdown(self) -> Result<Option<i32>, String> {
        let daemon_pid = self.daemon.pid;
        let code = self.daemon.shutdown()?;
        if let Some(pid) = daemon_pid {
            let shadow_dir = std::env::temp_dir().join(format!("reze_kernel_shadow_{pid}"));
            if shadow_dir.exists() {
                return Err(format!(
                    "shadow directory '{}' still exists after shutdown",
                    shadow_dir.display()
                ));
            }
        }
        Ok(code)
    }
}
