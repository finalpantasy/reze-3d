use crate::hash::FileRestoreGuard;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SweepRow {
    pub group: String,
    pub experiment: String,
    pub iteration: usize,
    pub toolchain: String,
    pub linker: String,
    pub flags: String,
    pub target_crate: String,
    pub exit_code: i32,
    pub wall_ms: f64,
    pub notes: String,
}

fn find_rust_lld() -> Result<PathBuf, String> {
    let out = Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        .map_err(|e| format!("rustc --print sysroot failed: {e}"))?;
    if !out.status.success() {
        return Err("rustc --print sysroot exited non-zero".to_string());
    }
    let sysroot = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let p = PathBuf::from(sysroot)
        .join("lib")
        .join("rustlib")
        .join("x86_64-pc-windows-msvc")
        .join("bin")
        .join("gcc-ld")
        .join("lld-link.exe");
    if !p.exists() {
        return Err(format!("rust-lld not found at '{}'", p.display()));
    }
    Ok(p)
}

fn replace_cdylib_twist(orig: &str, new_val: &str) -> Result<String, String> {
    let marker = "const LIVE_TWIST_RATE: f32 = ";
    let start = orig
        .find(marker)
        .ok_or_else(|| "LIVE_TWIST_RATE marker not found".to_string())?;
    let val_start = start + marker.len();
    let semi = orig[val_start..]
        .find(';')
        .ok_or_else(|| "LIVE_TWIST_RATE semicolon not found".to_string())?;
    let mut s = String::with_capacity(orig.len() + 16);
    s.push_str(&orig[..val_start]);
    s.push_str(new_val);
    s.push_str(&orig[val_start + semi..]);
    Ok(s)
}

fn replace_hot_sweep_tag(orig: &str, val: u64) -> Result<String, String> {
    let marker = "const SWEEP_MUTATION_TAG: u64 = ";
    let start = orig
        .find(marker)
        .ok_or_else(|| "SWEEP_MUTATION_TAG marker not found".to_string())?;
    let val_start = start + marker.len();
    let semi = orig[val_start..]
        .find(';')
        .ok_or_else(|| "SWEEP_MUTATION_TAG semicolon not found".to_string())?;
    let mut s = String::with_capacity(orig.len() + 16);
    s.push_str(&orig[..val_start]);
    s.push_str(&format!("{val}"));
    s.push_str(&orig[val_start + semi..]);
    Ok(s)
}

fn run_timed_cmd(
    program: &str,
    args: &[String],
    cwd: &Path,
    envs: &[(&str, &str)],
) -> Result<(i32, f64, String), String> {
    let t0 = Instant::now();
    let mut cmd = Command::new(program);
    cmd.current_dir(cwd).args(args);
    cmd.env("SCCACHE_ALLOW_INCREMENTAL", "1");
    cmd.env("CARGO_INCREMENTAL", "1");
    for (k, v) in envs {
        if v.is_empty() {
            cmd.env_remove(k);
        } else {
            cmd.env(k, v);
        }
    }
    let out = cmd
        .output()
        .map_err(|e| format!("failed running '{program}': {e}"))?;
    let wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let code = out.status.code().unwrap_or(-1);
    let mut notes = String::new();
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: String = err.lines().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ");
        notes = tail.replace(',', ";").replace('\r', "").replace('\n', " ");
    }
    Ok((code, wall_ms, notes))
}

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn run_linker_nightly_sweep(
    proto_dir: &Path,
    csv_out: &Path,
    rounds: usize,
) -> Result<(), String> {
    if let Some(parent) = csv_out.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed creating '{}': {e}", parent.display()))?;
    }

    let sweep_root = csv_out
        .parent()
        .unwrap_or(proto_dir)
        .join("tmp_reze_hot_sweep");
    if sweep_root.exists() {
        let _ = fs::remove_dir_all(&sweep_root);
    }
    fs::create_dir_all(&sweep_root)
        .map_err(|e| format!("failed creating '{}': {e}", sweep_root.display()))?;
    let _cleanup = TempDirGuard(sweep_root.clone());

    let ext_lld = crate::recipe::own_lld_link().unwrap_or_else(|| "lld-link".into());
    let rust_lld = find_rust_lld()?;
    let rust_lld_str = rust_lld.display().to_string();

    let hot_main = proto_dir.join("crates/reze-hot/src/main.rs");
    let cdylib_lib = proto_dir.join("crates/reze-kernel-cdylib/src/lib.rs");

    let hot_guard = FileRestoreGuard::new(hot_main)?;
    let cdylib_guard = FileRestoreGuard::new(cdylib_lib)?;
    let orig_hot = hot_guard.orig_text()?;
    let orig_cdylib = cdylib_guard.orig_text()?;

    let mut rows = Vec::new();
    let mut seq: u64 = 1000;

    struct ExpSpec<'a> {
        group: &'a str,
        name: &'a str,
        toolchain: &'a str,
        linker_label: &'a str,
        rustflags: String,
        target_crate: &'a str,
        use_cdylib: bool,
    }

    let specs = vec![
        // 1. lld-link flags on reze-hot binary (real multi-crate static-linked Windows exe)
        ExpSpec {
            group: "lld_flags_exe",
            name: "lld_baseline",
            toolchain: "stable-1.100.1",
            linker_label: "lld-link-22.1.8",
            rustflags: format!("-C linker={ext_lld}"),
            target_crate: "reze-hot",
            use_cdylib: false,
        },
        ExpSpec {
            group: "lld_flags_exe",
            name: "lld_debug_none",
            toolchain: "stable-1.100.1",
            linker_label: "lld-link-22.1.8",
            rustflags: format!("-C linker={ext_lld} -C link-arg=/DEBUG:NONE"),
            target_crate: "reze-hot",
            use_cdylib: false,
        },
        ExpSpec {
            group: "lld_flags_exe",
            name: "lld_debug_fastlink",
            toolchain: "stable-1.100.1",
            linker_label: "lld-link-22.1.8",
            rustflags: format!("-C linker={ext_lld} -C link-arg=/DEBUG:FASTLINK"),
            target_crate: "reze-hot",
            use_cdylib: false,
        },
        ExpSpec {
            group: "lld_flags_exe",
            name: "lld_debug_ghash",
            toolchain: "stable-1.100.1",
            linker_label: "lld-link-22.1.8",
            rustflags: format!("-C linker={ext_lld} -C link-arg=/debug:ghash"),
            target_crate: "reze-hot",
            use_cdylib: false,
        },
        ExpSpec {
            group: "lld_flags_exe",
            name: "lld_opt_noref",
            toolchain: "stable-1.100.1",
            linker_label: "lld-link-22.1.8",
            rustflags: format!("-C linker={ext_lld} -C link-arg=/opt:noref"),
            target_crate: "reze-hot",
            use_cdylib: false,
        },
        ExpSpec {
            group: "lld_flags_exe",
            name: "lld_incremental_no",
            toolchain: "stable-1.100.1",
            linker_label: "lld-link-22.1.8",
            rustflags: format!("-C linker={ext_lld} -C link-arg=/incremental:no"),
            target_crate: "reze-hot",
            use_cdylib: false,
        },
        // 2. rust-lld (LLD 23.1.5) vs external lld-link (LLD 22.1.8)
        ExpSpec {
            group: "linker_impl",
            name: "rust_lld_23_1_5_exe",
            toolchain: "stable-1.100.1",
            linker_label: "rust-lld-23.1.5",
            rustflags: format!("-C linker-flavor=msvc -C linker={rust_lld_str}"),
            target_crate: "reze-hot",
            use_cdylib: false,
        },
        ExpSpec {
            group: "linker_impl",
            name: "ext_lld_22_1_8_cdylib",
            toolchain: "stable-1.100.1",
            linker_label: "lld-link-22.1.8",
            rustflags: format!("-C linker={ext_lld}"),
            target_crate: "reze-kernel-cdylib",
            use_cdylib: true,
        },
        ExpSpec {
            group: "linker_impl",
            name: "rust_lld_23_1_5_cdylib",
            toolchain: "stable-1.100.1",
            linker_label: "rust-lld-23.1.5",
            rustflags: format!("-C linker-flavor=msvc -C linker={rust_lld_str}"),
            target_crate: "reze-kernel-cdylib",
            use_cdylib: true,
        },
        // 3. Nightly 1.102.0-nightly
        ExpSpec {
            group: "nightly",
            name: "nightly_baseline",
            toolchain: "+nightly",
            linker_label: "lld-link-22.1.8",
            rustflags: format!("-C linker={ext_lld}"),
            target_crate: "reze-hot",
            use_cdylib: false,
        },
        ExpSpec {
            group: "nightly",
            name: "nightly_z_threads_4",
            toolchain: "+nightly",
            linker_label: "lld-link-22.1.8",
            rustflags: format!("-C linker={ext_lld} -Z threads=4"),
            target_crate: "reze-hot",
            use_cdylib: false,
        },
        ExpSpec {
            group: "nightly",
            name: "nightly_z_threads_8",
            toolchain: "+nightly",
            linker_label: "lld-link-22.1.8",
            rustflags: format!("-C linker={ext_lld} -Z threads=8"),
            target_crate: "reze-hot",
            use_cdylib: false,
        },
        ExpSpec {
            group: "nightly",
            name: "nightly_z_share_generics",
            toolchain: "+nightly",
            linker_label: "lld-link-22.1.8",
            rustflags: format!("-C linker={ext_lld} -Z share-generics=yes"),
            target_crate: "reze-hot",
            use_cdylib: false,
        },
    ];

    for spec in &specs {
        let tdir = sweep_root.join(spec.name);
        fs::create_dir_all(&tdir).map_err(|e| e.to_string())?;
        let tdir_str = tdir.display().to_string();

        let mut base_args = Vec::new();
        if spec.toolchain.starts_with('+') {
            base_args.push(spec.toolchain.to_string());
        }
        base_args.extend([
            "build".to_string(),
            "-p".to_string(),
            spec.target_crate.to_string(),
            "--target-dir".to_string(),
            tdir_str.clone(),
        ]);

        // Warm target dir once
        let (w_code, _, w_notes) = run_timed_cmd(
            "cargo",
            &base_args,
            proto_dir,
            &[("RUSTFLAGS", &spec.rustflags)],
        )?;
        if w_code != 0 {
            rows.push(SweepRow {
                group: spec.group.to_string(),
                experiment: spec.name.to_string(),
                iteration: 0,
                toolchain: spec.toolchain.to_string(),
                linker: spec.linker_label.to_string(),
                flags: spec.rustflags.clone(),
                target_crate: spec.target_crate.to_string(),
                exit_code: w_code,
                wall_ms: 0.0,
                notes: format!("warmup_failed:{w_notes}"),
            });
            let _ = fs::remove_dir_all(&tdir);
            continue;
        }

        for iter in 1..=rounds {
            seq += 1;
            if spec.use_cdylib {
                let val = format!("{:.3}", 0.100 + (seq as f64) * 0.001);
                cdylib_guard.write_str(&replace_cdylib_twist(&orig_cdylib, &val)?)?;
            } else {
                hot_guard.write_str(&replace_hot_sweep_tag(&orig_hot, seq)?)?;
            }

            let (code, wall_ms, notes) = run_timed_cmd(
                "cargo",
                &base_args,
                proto_dir,
                &[("RUSTFLAGS", &spec.rustflags)],
            )?;
            rows.push(SweepRow {
                group: spec.group.to_string(),
                experiment: spec.name.to_string(),
                iteration: iter,
                toolchain: spec.toolchain.to_string(),
                linker: spec.linker_label.to_string(),
                flags: spec.rustflags.clone(),
                target_crate: spec.target_crate.to_string(),
                exit_code: code,
                wall_ms,
                notes,
            });
        }

        // Restore immediately after each experiment and delete its temp target dir
        if spec.use_cdylib {
            cdylib_guard.write_str(&orig_cdylib)?;
        } else {
            hot_guard.write_str(&orig_hot)?;
        }
        let _ = fs::remove_dir_all(&tdir);
    }

    // 4. Test runner startup overhead: cargo test vs cargo nextest run (on reze-hot unit tests)
    let runner_tdir = sweep_root.join("test_runner_overhead");
    fs::create_dir_all(&runner_tdir).map_err(|e| e.to_string())?;
    let runner_tdir_str = runner_tdir.display().to_string();

    // Pre-compile test binary once for both
    let _ = run_timed_cmd(
        "cargo",
        &[
            "test".to_string(),
            "-p".to_string(),
            "reze-hot".to_string(),
            "--no-run".to_string(),
            "--target-dir".to_string(),
            runner_tdir_str.clone(),
        ],
        proto_dir,
        &[],
    )?;
    let _ = run_timed_cmd(
        "cargo",
        &[
            "nextest".to_string(),
            "run".to_string(),
            "-p".to_string(),
            "reze-hot".to_string(),
            "--no-run".to_string(),
            "--target-dir".to_string(),
            runner_tdir_str.clone(),
        ],
        proto_dir,
        &[],
    )?;

    for iter in 1..=rounds {
        let (c_code, c_ms, c_notes) = run_timed_cmd(
            "cargo",
            &[
                "test".to_string(),
                "-p".to_string(),
                "reze-hot".to_string(),
                "--target-dir".to_string(),
                runner_tdir_str.clone(),
            ],
            proto_dir,
            &[],
        )?;
        rows.push(SweepRow {
            group: "test_runner".to_string(),
            experiment: "cargo_test_noop".to_string(),
            iteration: iter,
            toolchain: "stable-1.100.1".to_string(),
            linker: "lld-link-22.1.8".to_string(),
            flags: "cargo test -p reze-hot".to_string(),
            target_crate: "reze-hot".to_string(),
            exit_code: c_code,
            wall_ms: c_ms,
            notes: c_notes,
        });

        let (n_code, n_ms, n_notes) = run_timed_cmd(
            "cargo",
            &[
                "nextest".to_string(),
                "run".to_string(),
                "-p".to_string(),
                "reze-hot".to_string(),
                "--target-dir".to_string(),
                runner_tdir_str.clone(),
            ],
            proto_dir,
            &[],
        )?;
        rows.push(SweepRow {
            group: "test_runner".to_string(),
            experiment: "cargo_nextest_noop".to_string(),
            iteration: iter,
            toolchain: "stable-1.100.1".to_string(),
            linker: "lld-link-22.1.8".to_string(),
            flags: "cargo nextest run -p reze-hot".to_string(),
            target_crate: "reze-hot".to_string(),
            exit_code: n_code,
            wall_ms: n_ms,
            notes: n_notes,
        });
    }

    // Mutated leaf edit -> test runner overhead
    for iter in 1..=rounds {
        seq += 1;
        hot_guard.write_str(&replace_hot_sweep_tag(&orig_hot, seq)?)?;
        let (c_code, c_ms, c_notes) = run_timed_cmd(
            "cargo",
            &[
                "test".to_string(),
                "-p".to_string(),
                "reze-hot".to_string(),
                "--target-dir".to_string(),
                runner_tdir_str.clone(),
            ],
            proto_dir,
            &[],
        )?;
        rows.push(SweepRow {
            group: "test_runner".to_string(),
            experiment: "cargo_test_leaf_edit".to_string(),
            iteration: iter,
            toolchain: "stable-1.100.1".to_string(),
            linker: "lld-link-22.1.8".to_string(),
            flags: "cargo test -p reze-hot".to_string(),
            target_crate: "reze-hot".to_string(),
            exit_code: c_code,
            wall_ms: c_ms,
            notes: c_notes,
        });

        seq += 1;
        hot_guard.write_str(&replace_hot_sweep_tag(&orig_hot, seq)?)?;
        let (n_code, n_ms, n_notes) = run_timed_cmd(
            "cargo",
            &[
                "nextest".to_string(),
                "run".to_string(),
                "-p".to_string(),
                "reze-hot".to_string(),
                "--target-dir".to_string(),
                runner_tdir_str.clone(),
            ],
            proto_dir,
            &[],
        )?;
        rows.push(SweepRow {
            group: "test_runner".to_string(),
            experiment: "cargo_nextest_leaf_edit".to_string(),
            iteration: iter,
            toolchain: "stable-1.100.1".to_string(),
            linker: "lld-link-22.1.8".to_string(),
            flags: "cargo nextest run -p reze-hot".to_string(),
            target_crate: "reze-hot".to_string(),
            exit_code: n_code,
            wall_ms: n_ms,
            notes: n_notes,
        });
    }

    hot_guard.restore()?;
    cdylib_guard.restore()?;

    let mut f = File::create(csv_out)
        .map_err(|e| format!("failed creating '{}': {e}", csv_out.display()))?;
    writeln!(
        f,
        "group,experiment,iteration,toolchain,linker,flags,target_crate,exit_code,wall_ms,notes"
    )
    .map_err(|e| e.to_string())?;
    for r in &rows {
        writeln!(
            f,
            "{},{},{},{},{},\"{}\",{},{},{:.2},\"{}\"",
            r.group,
            r.experiment,
            r.iteration,
            r.toolchain,
            r.linker,
            r.flags.replace('"', "'"),
            r.target_crate,
            r.exit_code,
            r.wall_ms,
            r.notes.replace('"', "'")
        )
        .map_err(|e| e.to_string())?;
    }
    println!(
        "{}",
        serde_json::json!({
            "ok": true,
            "rows": rows.len(),
            "csv": csv_out.display().to_string(),
        })
    );
    Ok(())
}
