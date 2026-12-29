mod bench;
mod hash;
mod recipe;
mod scaling;
mod sweep;

use recipe::{
    handle_linker_wrapper, handle_rustc_wrapper, probe, rebuild, resolve_proto_dir,
    validate_crate_name, HotConfig, KernelBackend, LinkerKind,
};
use std::env;
use std::path::PathBuf;
use std::process;

#[allow(dead_code)]
const SWEEP_MUTATION_TAG: u64 = 1;

fn print_usage() {
    eprintln!(
        "reze-hot: direct-rustc sub-100ms cdylib hot-rebuilder\n\
         Usage:\n\
           reze-hot probe [--manifest-dir <prototype>] [--target-dir <dir>] [--profile <dev>] [--crate <reze-kernel-cdylib|reze-micro-kernel>] [--backend <llvm|cranelift>]\n\
           reze-hot rebuild [--manifest-dir <prototype>] [--target-dir <dir>] [--profile <dev>] [--crate <name>] [--backend <llvm|cranelift>] [--linker <lld-link|rust-lld|cc>] [--no-std] [--opt-level <0|1|2>] [--phase-split] [--reload-addr <host:port>] [--run-sculpt <mesh_id>] [--json]\n\
           reze-hot live [--manifest-dir <prototype>] [--target-dir <dir>] [--crate <name>] [--backend <llvm|cranelift>] [--linker <lld-link|rust-lld|cc>] [--no-std] [--opt-level <0|1|2>] [--phase-split] [--reload-addr <host:port>] [--run-sculpt <mesh_id>] [--reze-exe <path>] [--watch] [--poll-ms <ms>] [--max-rounds <n>]\n\
           reze-hot bench [--manifest-dir <prototype>] [--target-dir <dir>] [--crate <name>] [--backend <llvm|cranelift>] [--linker <lld-link|rust-lld|cc>] [--no-std] [--rounds 30] [--out <csv>]\n\
           reze-hot bench-v3 [--manifest-dir <prototype>] [--target-dir <dir>] [--rounds 30] [--out <csv>]\n\
           reze-hot bench-v4 [--manifest-dir <prototype>] [--target-dir <dir>] [--crate <name>] [--backend <llvm|cranelift>] [--linker <lld-link|rust-lld|cc>] [--no-std] [--opt-level <0|1|2>] [--phase-split] [--reze-exe <path>] [--rounds 30] [--out <csv>]\n\
           reze-hot fallback-proof [--manifest-dir <prototype>] [--target-dir <dir>] [--crate <name>] [--backend <llvm|cranelift>] [--out <json>]\n\
           reze-hot fallback-proof-v4 [--manifest-dir <prototype>] [--target-dir <dir>] [--crate <name>] [--backend <llvm|cranelift>] [--linker <lld-link|rust-lld|cc>] [--no-std] [--opt-level <0|1|2>] [--reze-exe <path>] [--out <json>]\n\
           reze-hot sweep [--manifest-dir <prototype>] [--rounds 3] [--out <csv>]\n\
           reze-hot scaling [--manifest-dir <prototype>] [--rounds 3] [--out <csv>]"
    );
}

fn is_known_subcommand(s: &str) -> bool {
    matches!(
        s,
        "probe"
            | "rebuild"
            | "live"
            | "bench"
            | "bench-v3"
            | "bench-v4"
            | "fallback-proof"
            | "fallback-proof-v4"
            | "sweep"
            | "scaling"
            | "--help"
            | "-h"
            | "help"
    )
}

fn looks_like_rustc(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.ends_with("rustc.exe") || lower.ends_with("rustc") || lower.ends_with(r"\rustc.exe")
}

struct CommonFlags {
    manifest_dir: Option<String>,
    target_dir: Option<String>,
    profile: String,
    reload_addr: Option<String>,
    out_path: Option<String>,
    reze_exe: Option<String>,
    rounds: Option<usize>,
    crate_name: String,
    crate_explicit: bool,
    backend: KernelBackend,
    linker: LinkerKind,
    no_std: bool,
    opt_level: Option<u8>,
    mir_opt_level: Option<u8>,
    threads: Option<u8>,
    strip_symbols: bool,
    phase_split: bool,
    run_sculpt_mesh: Option<String>,
    watch: bool,
    poll_ms: u64,
    max_rounds: Option<usize>,
    json: bool,
}

fn parse_flags(args: &[String]) -> Result<CommonFlags, String> {
    let mut f = CommonFlags {
        manifest_dir: None,
        target_dir: None,
        profile: "dev".to_string(),
        reload_addr: None,
        out_path: None,
        reze_exe: None,
        rounds: None,
        crate_name: "reze-kernel-cdylib".to_string(),
        crate_explicit: false,
        backend: KernelBackend::Llvm,
        linker: LinkerKind::native_default(),
        no_std: false,
        opt_level: None,
        mir_opt_level: None,
        threads: None,
        strip_symbols: false,
        phase_split: false,
        run_sculpt_mesh: None,
        watch: false,
        poll_ms: 20,
        max_rounds: None,
        json: false,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--manifest-dir" if i + 1 < args.len() => {
                f.manifest_dir = Some(args[i + 1].clone());
                i += 2;
            }
            "--target-dir" if i + 1 < args.len() => {
                f.target_dir = Some(args[i + 1].clone());
                i += 2;
            }
            "--profile" if i + 1 < args.len() => {
                f.profile = args[i + 1].clone();
                i += 2;
            }
            "--reload-addr" if i + 1 < args.len() => {
                f.reload_addr = Some(args[i + 1].clone());
                i += 2;
            }
            "--run-sculpt" if i + 1 < args.len() => {
                f.run_sculpt_mesh = Some(args[i + 1].clone());
                i += 2;
            }
            "--reze-exe" if i + 1 < args.len() => {
                f.reze_exe = Some(args[i + 1].clone());
                i += 2;
            }
            "--crate" if i + 1 < args.len() => {
                f.crate_name = validate_crate_name(&args[i + 1])?;
                f.crate_explicit = true;
                i += 2;
            }
            "--backend" if i + 1 < args.len() => {
                f.backend = KernelBackend::parse(&args[i + 1])?;
                i += 2;
            }
            "--linker" if i + 1 < args.len() => {
                f.linker = LinkerKind::parse(&args[i + 1])?;
                i += 2;
            }
            "--out" if i + 1 < args.len() => {
                f.out_path = Some(args[i + 1].clone());
                i += 2;
            }
            "--rounds" if i + 1 < args.len() => {
                let n = args[i + 1]
                    .parse::<usize>()
                    .map_err(|e| format!("invalid --rounds '{}': {e}", args[i + 1]))?;
                f.rounds = Some(n);
                i += 2;
            }
            "--opt-level" if i + 1 < args.len() => {
                let o = args[i + 1]
                    .parse::<u8>()
                    .map_err(|e| format!("invalid --opt-level '{}': {e}", args[i + 1]))?;
                if o > 3 {
                    return Err(format!("--opt-level must be 0..=3, got {o}"));
                }
                f.opt_level = Some(o);
                i += 2;
            }
            "--mir-opt-level" if i + 1 < args.len() => {
                let m = args[i + 1]
                    .parse::<u8>()
                    .map_err(|e| format!("invalid --mir-opt-level '{}': {e}", args[i + 1]))?;
                if m > 4 {
                    return Err(format!("--mir-opt-level must be 0..=4, got {m}"));
                }
                f.mir_opt_level = Some(m);
                i += 2;
            }
            "--threads" if i + 1 < args.len() => {
                let t = args[i + 1]
                    .parse::<u8>()
                    .map_err(|e| format!("invalid --threads '{}': {e}", args[i + 1]))?;
                if t == 0 {
                    return Err("--threads must be >= 1".to_string());
                }
                f.threads = Some(t);
                i += 2;
            }
            "--strip" => {
                f.strip_symbols = true;
                i += 1;
            }
            "--poll-ms" if i + 1 < args.len() => {
                let ms = args[i + 1]
                    .parse::<u64>()
                    .map_err(|e| format!("invalid --poll-ms '{}': {e}", args[i + 1]))?;
                f.poll_ms = ms;
                i += 2;
            }
            "--max-rounds" if i + 1 < args.len() => {
                let n = args[i + 1]
                    .parse::<usize>()
                    .map_err(|e| format!("invalid --max-rounds '{}': {e}", args[i + 1]))?;
                f.max_rounds = Some(n);
                i += 2;
            }
            "--no-std" => {
                f.no_std = true;
                i += 1;
            }
            "--phase-split" => {
                f.phase_split = true;
                i += 1;
            }
            "--watch" => {
                f.watch = true;
                i += 1;
            }
            "--json" => {
                f.json = true;
                i += 1;
            }
            other => return Err(format!("unknown option: {other}")),
        }
    }
    Ok(f)
}

fn build_config(flags: &CommonFlags) -> Result<HotConfig, String> {
    let proto_dir = resolve_proto_dir(flags.manifest_dir.as_deref())?;
    let target_dir = if let Some(ref td) = flags.target_dir {
        PathBuf::from(td)
    } else if let Ok(env_td) = env::var("CARGO_TARGET_DIR") {
        if !env_td.trim().is_empty() {
            PathBuf::from(env_td)
        } else {
            proto_dir.join("target")
        }
    } else {
        proto_dir.join("target")
    };
    Ok(HotConfig {
        proto_dir,
        target_dir,
        profile: flags.profile.clone(),
        reload_addr: flags.reload_addr.clone(),
        crate_name: flags.crate_name.clone(),
        backend: flags.backend,
        linker: flags.linker,
        no_std: flags.no_std,
        opt_level: flags.opt_level,
        mir_opt_level: flags.mir_opt_level,
        threads: flags.threads,
        strip_symbols: flags.strip_symbols,
        phase_split: flags.phase_split,
        run_sculpt_mesh: flags.run_sculpt_mesh.clone(),
    })
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();

    // Linker wrapper mode for --phase-split: forwards verbatim to REZE_HOT_REAL_LINKER
    if env::var_os(recipe::ENV_LINK_WRAPPER).is_some() {
        let code = handle_linker_wrapper(&args);
        process::exit(code);
    }

    if args.is_empty() {
        print_usage();
        process::exit(2);
    }

    // RUSTC_WRAPPER mode: `reze-hot <rustc.exe> <rustc args...>`
    if !is_known_subcommand(&args[0])
        && (env::var_os(recipe::ENV_CAPTURE_OUT).is_some() || looks_like_rustc(&args[0]))
    {
        let code = handle_rustc_wrapper(&args[0], &args[1..]);
        process::exit(code);
    }

    let sub = args[0].as_str();
    if matches!(sub, "--help" | "-h" | "help") {
        print_usage();
        process::exit(0);
    }

    let flags = match parse_flags(&args[1..]) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("error: {e}");
            print_usage();
            process::exit(2);
        }
    };
    let cfg = match build_config(&flags) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            process::exit(1);
        }
    };

    if cfg!(target_os = "linux") && matches!(sub, "bench-v3" | "sweep" | "scaling") {
        eprintln!("error: {sub} still requires the Windows benchmark toolchains");
        process::exit(1);
    }
    if let Err(e) = cfg.validate_native_backend() {
        eprintln!("error: {e}");
        process::exit(1);
    }
    let res: Result<(), String> = match sub {
        "probe" => match probe(&cfg) {
            Ok(rec) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "ok": true,
                        "crate": rec.crate_name,
                        "backend": rec.backend,
                        "sysroot": rec.sysroot,
                        "recipe_path": cfg.recipe_path().display().to_string(),
                        "rustc_exe": rec.rustc_exe,
                        "final_dll": rec.final_dll,
                        "tracked_files": rec.tracked_hashes.len(),
                        "args_count": rec.args.len(),
                    }))
                    .unwrap_or_default()
                );
                Ok(())
            }
            Err(e) => Err(e),
        },
        "rebuild" => match rebuild(&cfg) {
            Ok(rep) => {
                if flags.json {
                    println!("{}", serde_json::to_string(&rep).unwrap_or_default());
                } else {
                    println!("{}", serde_json::to_string_pretty(&rep).unwrap_or_default());
                }
                Ok(())
            }
            Err(e) => Err(e),
        },
        "live" => {
            let mut live_cfg = cfg.clone();
            if !flags.crate_explicit {
                live_cfg.crate_name = "reze-micro-kernel".to_string();
                live_cfg.no_std |= cfg!(windows);
            }
            let reze_exe_pb = flags.reze_exe.as_ref().map(PathBuf::from);
            bench::run_live_mode(
                &live_cfg,
                flags.watch,
                flags.poll_ms,
                flags.max_rounds,
                reze_exe_pb.as_deref(),
            )
        }
        "bench" => {
            let rounds = flags.rounds.unwrap_or(30);
            let out = flags
                .out_path
                .map(PathBuf::from)
                .unwrap_or_else(|| bench::default_out_path(&cfg.proto_dir, "hot_reload_v3_paired.csv"));
            bench::run_paired_bench(&cfg, rounds, &out)
        }
        "bench-v3" => {
            let rounds = flags.rounds.unwrap_or(30);
            let out = flags
                .out_path
                .map(PathBuf::from)
                .unwrap_or_else(|| bench::default_out_path(&cfg.proto_dir, "hot_reload_v3.csv"));
            bench::run_v3_4way_bench(&cfg, rounds, &out)
        }
        "bench-v4" => {
            let mut v4_cfg = cfg.clone();
            if !flags.crate_explicit {
                v4_cfg.crate_name = "reze-micro-kernel".to_string();
                v4_cfg.no_std |= cfg!(windows);
            }
            let rounds = flags.rounds.unwrap_or(30);
            let default_name = if v4_cfg.phase_split {
                "sub100_phase_split.csv"
            } else {
                "sub100_hot_reload.csv"
            };
            let out = flags
                .out_path
                .map(PathBuf::from)
                .unwrap_or_else(|| bench::default_wave4_out_path(&v4_cfg.proto_dir, default_name));
            let reze_exe_pb = flags.reze_exe.as_ref().map(PathBuf::from);
            bench::run_v4_sub100_bench(&v4_cfg, rounds, &out, reze_exe_pb.as_deref())
        }
        "fallback-proof" => {
            let out = flags.out_path.map(PathBuf::from).unwrap_or_else(|| {
                bench::default_out_path(&cfg.proto_dir, "hot_reload_fallback_proof_v3.json")
            });
            bench::run_fallback_proof(&cfg, &out)
        }
        "fallback-proof-v4" => {
            let mut v4_cfg = cfg.clone();
            if !flags.crate_explicit {
                v4_cfg.crate_name = "reze-micro-kernel".to_string();
                v4_cfg.no_std |= cfg!(windows);
            }
            let out = flags.out_path.map(PathBuf::from).unwrap_or_else(|| {
                bench::default_wave4_out_path(&v4_cfg.proto_dir, "hot_reload_v4_fallback_proof.json")
            });
            let reze_exe_pb = flags.reze_exe.as_ref().map(PathBuf::from);
            bench::run_v4_fallback_proof(&v4_cfg, &out, reze_exe_pb.as_deref())
        }
        "sweep" => {
            let rounds = flags.rounds.unwrap_or(3);
            let out = flags.out_path.map(PathBuf::from).unwrap_or_else(|| {
                bench::default_out_path(&cfg.proto_dir, "linker_nightly_sweep.csv")
            });
            sweep::run_linker_nightly_sweep(&cfg.proto_dir, &out, rounds)
        }
        "scaling" => {
            let rounds = flags.rounds.unwrap_or(3);
            let out = flags.out_path.map(PathBuf::from).unwrap_or_else(|| {
                bench::default_out_path(&cfg.proto_dir, "scaling_v3.csv")
            });
            scaling::run_scaling_suite(&cfg.proto_dir, &out, rounds)
        }
        other => Err(format!("unknown subcommand: {other}")),
    };

    if let Err(e) = res {
        eprintln!("reze-hot {sub} failed: {e}");
        process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::{collect_tracked_hashes, collect_tracked_hashes_for_crate, diff_hashes};

    #[test]
    fn test_tracked_hashes_and_diff() {
        let _ = SWEEP_MUTATION_TAG;
        let proto = resolve_proto_dir(None).expect("locate prototype");
        let h1 = collect_tracked_hashes(&proto).expect("hash1");
        let h2 = collect_tracked_hashes(&proto).expect("hash2");
        assert_eq!(diff_hashes(&h1, &h2), None);
        assert!(h1.contains_key("Cargo.toml"));
        assert!(h1.contains_key("Cargo.lock"));
        assert!(h1.contains_key(".cargo/config.toml"));
        assert!(h1.contains_key("crates/reze-kernel-cdylib/Cargo.toml"));
        assert!(h1.contains_key("crates/reze-kernel-abi/Cargo.toml"));
        assert!(h1.contains_key("crates/reze-kernel-abi/src/lib.rs"));

        let hm = collect_tracked_hashes_for_crate(&proto, "reze-micro-kernel").expect("micro hash");
        assert!(hm.contains_key("crates/reze-micro-kernel/Cargo.toml"));
        assert!(!hm.contains_key("crates/reze-kernel-abi/Cargo.toml"));

        let mut h3 = h2.clone();
        h3.insert(
            "crates/reze-kernel-cdylib/Cargo.toml".to_string(),
            "deadbeef".to_string(),
        );
        assert_eq!(
            diff_hashes(&h1, &h3),
            Some("hash_mismatch:crates/reze-kernel-cdylib/Cargo.toml".to_string())
        );
    }

    #[test]
    fn test_recipe_paths_per_crate_backend() {
        let proto = resolve_proto_dir(None).expect("locate prototype");
        let mk_cfg = |crate_name: &str, backend: KernelBackend| HotConfig {
            proto_dir: proto.clone(),
            target_dir: proto.join("target"),
            profile: "dev".to_string(),
            reload_addr: None,
            crate_name: crate_name.to_string(),
            backend,
            linker: LinkerKind::LldLink,
            no_std: false,
            opt_level: None,
            mir_opt_level: None,
            threads: None,
            strip_symbols: false,
            phase_split: false,
            run_sculpt_mesh: None,
        };
        let p1 = mk_cfg("reze-kernel-cdylib", KernelBackend::Llvm).recipe_path();
        let p2 = mk_cfg("reze-kernel-cdylib", KernelBackend::Cranelift).recipe_path();
        let p3 = mk_cfg("reze-micro-kernel", KernelBackend::Cranelift).recipe_path();
        assert!(p1.ends_with("recipe_reze-kernel-cdylib_llvm.json"));
        assert!(p2.ends_with("recipe_reze-kernel-cdylib_cranelift.json"));
        assert!(p3.ends_with("recipe_reze-micro-kernel_cranelift.json"));
    }

    #[test]
    fn test_parse_flags_v4_options_and_fast_args() {
        let args: Vec<String> = vec![
            "--crate",
            "reze-micro-kernel",
            "--backend",
            "llvm",
            "--linker",
            "lld-link",
            "--no-std",
            "--opt-level",
            "1",
            "--rounds",
            "30",
            "--watch",
            "--poll-ms",
            "15",
            "--max-rounds",
            "5",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let f = parse_flags(&args).expect("parse v4 flags");
        assert!(f.crate_explicit);
        assert_eq!(f.crate_name, "reze-micro-kernel");
        assert_eq!(f.backend, KernelBackend::Llvm);
        assert_eq!(f.linker, LinkerKind::LldLink);
        assert!(f.no_std);
        assert_eq!(f.opt_level, Some(1));
        assert_eq!(f.rounds, Some(30));
        assert!(f.watch);
        assert_eq!(f.poll_ms, 15);
        assert_eq!(f.max_rounds, Some(5));

        let proto = resolve_proto_dir(None).expect("locate prototype");
        #[allow(unused_mut)]
        let mut cfg = HotConfig {
            proto_dir: proto.clone(),
            target_dir: proto.join("target"),
            profile: "dev".to_string(),
            reload_addr: None,
            crate_name: "reze-micro-kernel".to_string(),
            backend: KernelBackend::Llvm,
            linker: LinkerKind::LldLink,
            no_std: true,
            opt_level: Some(1),
            mir_opt_level: Some(0),
            threads: Some(4),
            strip_symbols: true,
            phase_split: false,
            run_sculpt_mesh: None,
        };
        let (sysroot, rustc_exe) =
            recipe::resolve_toolchain_sysroot(KernelBackend::Llvm, None).expect("sysroot");
        let dummy_recipe = recipe::HotRecipe {
            schema_version: 2,
            crate_name: "reze-micro-kernel".to_string(),
            rust_crate_name: "reze_micro_kernel".to_string(),
            backend: "llvm".to_string(),
            sysroot,
            proto_dir: proto.display().to_string(),
            target_dir: proto.join("target").display().to_string(),
            profile: "dev".to_string(),
            rustc_exe,
            cwd: proto.display().to_string(),
            args: vec![
                "--crate-name".into(),
                "reze_micro_kernel".into(),
                "-C".into(),
                "opt-level=0".into(),
                "-C".into(),
                "debuginfo=line-tables-only".into(),
                "--out-dir".into(),
                "out".into(),
            ],
            cargo_env: std::collections::BTreeMap::new(),
            out_dir: "out".into(),
            out_dir_dll: "out/reze_micro_kernel.dll".into(),
            final_dll: "target/debug/reze_micro_kernel.dll".into(),
            out_dir_pdb: None,
            final_pdb: None,
            extern_paths: vec![],
            tracked_hashes: std::collections::BTreeMap::new(),
            captured_at_unix_ms: 0,
        };
        #[cfg(target_os = "linux")]
        {
            assert!(recipe::build_fast_rustc_args(&cfg, &dummy_recipe, &proto.join("target/debug"), None)
                .unwrap_err().contains("--no-std"));
            cfg.no_std = false;
            assert!(recipe::build_fast_rustc_args(&cfg, &dummy_recipe, &proto.join("target/debug"), None)
                .unwrap_err().contains("--linker cc"));
            cfg.linker = LinkerKind::native_default();
        }
        let (fast_args, _) =
            recipe::build_fast_rustc_args(&cfg, &dummy_recipe, &proto.join("target/debug"), None)
                .expect("fast args");
        assert!(fast_args.windows(2).any(|w| w == ["-C", "opt-level=1"]));
        assert!(!fast_args.windows(2).any(|w| w == ["-C", "opt-level=0"]));
        assert!(fast_args.windows(2).any(|w| w == ["-C", "debuginfo=0"]));
        #[cfg(windows)]
        {
            assert!(fast_args.windows(2).any(|w| w == ["--cfg", "reze_no_std"]));
            assert!(fast_args.windows(2).any(|w| w == ["-C", "panic=abort"]));
        }
        #[cfg(target_os = "linux")]
        {
            assert!(fast_args.windows(2).any(|w| w == ["-C", "linker-flavor=gcc"]));
            assert!(fast_args.windows(2).any(|w| w == ["-C", "linker=cc"]));
            assert!(!fast_args.iter().any(|w| w.contains("/DEBUG:") || w.contains("/THREADS:")));
            assert!(!fast_args.windows(2).any(|w| w == ["--cfg", "reze_no_std"]));
            assert!(!fast_args.windows(2).any(|w| w == ["-C", "panic=abort"]));
            assert_eq!(cfg.dll_filename(), "libreze_micro_kernel.so");
        }
    }
}
