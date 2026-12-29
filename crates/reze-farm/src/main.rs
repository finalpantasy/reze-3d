use reze_farm::bench::run_farm_benchmark;
use reze_farm::worker::run_worker_daemon;
use std::env;
use std::path::PathBuf;
use std::process;

fn print_usage() {
    eprintln!(
        "reze-farm: Pure-Rust Multi-Worker TCP Cluster (CAS + Salsa Early-Cutoff + Crash Recovery)\n\
         Usage:\n\
           reze-farm worker --connect <host:port> --worker-id <id>\n\
           reze-farm bench [--out <csv>] [--tex-size 128] [--render-w 320] [--render-h 180]"
    );
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "--help" | "-h" | "help") {
        print_usage();
        process::exit(if args.is_empty() { 2 } else { 0 });
    }

    let sub = args[0].as_str();
    match sub {
        "worker" => {
            let mut connect_addr: Option<String> = None;
            let mut worker_id: Option<usize> = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--connect" if i + 1 < args.len() => {
                        connect_addr = Some(args[i + 1].clone());
                        i += 2;
                    }
                    "--worker-id" if i + 1 < args.len() => {
                        worker_id = args[i + 1].parse().ok();
                        i += 2;
                    }
                    other => {
                        eprintln!("unknown worker flag: {other}");
                        process::exit(2);
                    }
                }
            }
            let addr = connect_addr.unwrap_or_else(|| {
                eprintln!("worker requires --connect <addr>");
                process::exit(2);
            });
            let wid = worker_id.unwrap_or(0);
            if let Err(e) = run_worker_daemon(&addr, wid) {
                eprintln!("worker {wid} error: {e}");
                process::exit(1);
            }
        }
        "bench" => {
            let mut out_path = PathBuf::from("reze_farm_results.csv");
            let mut tex_size = 128u32;
            let mut render_w = 320u32;
            let mut render_h = 180u32;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--out" if i + 1 < args.len() => {
                        out_path = PathBuf::from(&args[i + 1]);
                        i += 2;
                    }
                    "--tex-size" if i + 1 < args.len() => {
                        tex_size = args[i + 1].parse().unwrap_or(128);
                        i += 2;
                    }
                    "--render-w" if i + 1 < args.len() => {
                        render_w = args[i + 1].parse().unwrap_or(320);
                        i += 2;
                    }
                    "--render-h" if i + 1 < args.len() => {
                        render_h = args[i + 1].parse().unwrap_or(180);
                        i += 2;
                    }
                    other => {
                        eprintln!("unknown bench flag: {other}");
                        process::exit(2);
                    }
                }
            }
            if let Err(e) = run_farm_benchmark(&out_path, tex_size, render_w, render_h) {
                eprintln!("farm bench error: {e}");
                process::exit(1);
            }
        }
        other => {
            eprintln!("unknown subcommand: {other}");
            print_usage();
            process::exit(2);
        }
    }
}
