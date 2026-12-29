use reze_watch::bench::{default_wave5_dir, run_live_watch_loop, run_watch_bench};
use reze_watch::compiler::{
    handle_rustc_wrapper, resolve_proto_dir, validate_crate_name, KernelBackend, LinkerKind,
    WatchCompilerConfig, ENV_CAPTURE_OUT,
};
use std::env;
use std::path::PathBuf;
use std::process;

fn print_usage() {
    eprintln!(
        "reze-watch: Live OS File-Save-to-Frame Pipeline (native file watcher + Salsa + Rust + reze-render)\n\
         Usage:\n\
           reze-watch watch [--manifest-dir <prototype>] [--target-dir <dir>] [--crate <reze-micro-kernel>] [--backend <llvm|cranelift>] [--linker <cc|lld-link|rust-lld>] [--width 640] [--height 360] [--frame-out <png>] [--max-events <n>] [--reze-exe <path>]\n\
           reze-watch bench [--manifest-dir <prototype>] [--target-dir <dir>] [--rounds 30] [--cutoff-rounds 10] [--width 640] [--height 360] [--out <csv>] [--reze-exe <path>]"
    );
}

fn is_known_subcommand(s: &str) -> bool {
    matches!(s, "watch" | "bench" | "--help" | "-h" | "help")
}

fn looks_like_rustc(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.ends_with("rustc.exe") || lower.ends_with("rustc") || lower.ends_with(r"\rustc.exe")
}

struct Flags {
    manifest_dir: Option<String>,
    target_dir: Option<String>,
    crate_name: String,
    backend: KernelBackend,
    linker: LinkerKind,
    no_std: bool,
    opt_level: Option<u8>,
    threads: Option<u8>,
    strip_symbols: bool,
    rounds: usize,
    cutoff_rounds: usize,
    width: u32,
    height: u32,
    out_path: Option<String>,
    frame_out: Option<String>,
    max_events: Option<usize>,
    reze_exe: Option<String>,
}

fn parse_flags(args: &[String]) -> Result<Flags, String> {
    let mut f = Flags {
        manifest_dir: None,
        target_dir: None,
        crate_name: "reze-micro-kernel".to_string(),
        backend: KernelBackend::native_default(),
        linker: LinkerKind::native_default(),
        no_std: cfg!(windows),
        opt_level: Some(1),
        threads: Some(4),
        strip_symbols: true,
        rounds: 30,
        cutoff_rounds: 10,
        width: 640,
        height: 360,
        out_path: None,
        frame_out: None,
        max_events: None,
        reze_exe: None,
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
            "--crate" if i + 1 < args.len() => {
                f.crate_name = validate_crate_name(&args[i + 1])?;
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
            "--no-std" => {
                f.no_std = true;
                i += 1;
            }
            "--std" => {
                f.no_std = false;
                i += 1;
            }
            "--opt-level" if i + 1 < args.len() => {
                f.opt_level = Some(args[i + 1].parse().map_err(|e| format!("{e}"))?);
                i += 2;
            }
            "--threads" if i + 1 < args.len() => {
                f.threads = Some(args[i + 1].parse().map_err(|e| format!("{e}"))?);
                i += 2;
            }
            "--rounds" if i + 1 < args.len() => {
                f.rounds = args[i + 1].parse().map_err(|e| format!("{e}"))?;
                i += 2;
            }
            "--cutoff-rounds" if i + 1 < args.len() => {
                f.cutoff_rounds = args[i + 1].parse().map_err(|e| format!("{e}"))?;
                i += 2;
            }
            "--width" if i + 1 < args.len() => {
                f.width = args[i + 1].parse().map_err(|e| format!("{e}"))?;
                i += 2;
            }
            "--height" if i + 1 < args.len() => {
                f.height = args[i + 1].parse().map_err(|e| format!("{e}"))?;
                i += 2;
            }
            "--out" if i + 1 < args.len() => {
                f.out_path = Some(args[i + 1].clone());
                i += 2;
            }
            "--frame-out" if i + 1 < args.len() => {
                f.frame_out = Some(args[i + 1].clone());
                i += 2;
            }
            "--max-events" if i + 1 < args.len() => {
                f.max_events = Some(args[i + 1].parse().map_err(|e| format!("{e}"))?);
                i += 2;
            }
            "--reze-exe" if i + 1 < args.len() => {
                f.reze_exe = Some(args[i + 1].clone());
                i += 2;
            }
            other => return Err(format!("unknown option: {other}")),
        }
    }
    Ok(f)
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        print_usage();
        process::exit(2);
    }

    if !is_known_subcommand(&args[0])
        && (env::var_os(ENV_CAPTURE_OUT).is_some() || looks_like_rustc(&args[0]))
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

    let proto_dir = match resolve_proto_dir(flags.manifest_dir.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: {e}");
            process::exit(1);
        }
    };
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

    let cfg = WatchCompilerConfig {
        proto_dir: proto_dir.clone(),
        target_dir,
        profile: "dev".to_string(),
        crate_name: flags.crate_name,
        backend: flags.backend,
        linker: flags.linker,
        no_std: flags.no_std,
        opt_level: flags.opt_level,
        threads: flags.threads,
        strip_symbols: flags.strip_symbols,
    };
    if let Err(e) = cfg.validate_native_backend() {
        eprintln!("error: {e}");
        process::exit(1);
    }
    let reze_exe = flags.reze_exe.map(PathBuf::from);

    let res = match sub {
        "bench" => {
            let out = flags
                .out_path
                .map(PathBuf::from)
                .unwrap_or_else(|| default_wave5_dir(&proto_dir).join("reze_watch_results.csv"));
            run_watch_bench(
                &cfg,
                flags.rounds,
                flags.cutoff_rounds,
                flags.width,
                flags.height,
                &out,
                reze_exe.as_deref(),
            )
        }
        "watch" => {
            let frame_out = flags
                .frame_out
                .map(PathBuf::from)
                .unwrap_or_else(|| default_wave5_dir(&proto_dir).join("reze_watch_live.png"));
            run_live_watch_loop(
                &cfg,
                flags.width,
                flags.height,
                &frame_out,
                flags.max_events,
                reze_exe.as_deref(),
            )
        }
        other => Err(format!("unknown subcommand: {other}")),
    };

    if let Err(e) = res {
        eprintln!("error: {e}");
        process::exit(1);
    }
}
