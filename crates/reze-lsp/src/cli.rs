//! The command: a language server on stdio, or `--check` for scripts.

use std::io::{self, BufReader, BufWriter, Read};
use std::path::Path;

fn usage() {
    eprintln!("usage: reze lsp   (language server for editors, on stdio)\n       reze lsp --check <file.rz|-> ... [--json]   (every mistake in a script with its fix, without building it)");
}

fn run_check(files: &[String], as_json: bool) -> i32 {
    if files.is_empty() {
        eprintln!("error: --check needs at least one .rz file (or '-' for stdin)");
        usage();
        return 2;
    }
    let mut reports = Vec::with_capacity(files.len());
    let mut any_error = false;
    let mut io_error = false;

    for file in files {
        let (text, base) = if file == "-" {
            let mut buf = String::new();
            if let Err(e) = io::stdin().read_to_string(&mut buf) {
                eprintln!("error: failed to read stdin: {e}");
                io_error = true;
                continue;
            }
            (buf, Path::new(".").to_path_buf())
        } else {
            let path = Path::new(file);
            match std::fs::read_to_string(path) {
                Ok(buf) => {
                    let parent = path
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or_else(|| Path::new("."))
                        .to_path_buf();
                    (buf, parent)
                }
                Err(e) => {
                    eprintln!("error: failed to read '{file}': {e}");
                    io_error = true;
                    continue;
                }
            }
        };
        let diags = crate::check::check_script_in(&base, &text);
        let report = crate::check::CheckReport::new(file.clone(), diags);
        if !report.ok {
            any_error = true;
        }
        reports.push(report);
    }

    if as_json {
        let payload = if files.len() == 1 && reports.len() == 1 {
            serde_json::to_string_pretty(&reports[0])
        } else {
            serde_json::to_string_pretty(&reports)
        };
        match payload {
            Ok(s) => println!("{s}"),
            Err(e) => {
                eprintln!("error: json serialization failed: {e}");
                return 2;
            }
        }
    } else {
        for (i, r) in reports.iter().enumerate() {
            if i > 0 {
                println!();
            }
            println!("{}", r.format_human());
        }
    }

    if io_error {
        2
    } else if any_error {
        1
    } else {
        0
    }
}

/// Runs the program with these arguments and gives its exit code. No arguments: the language server on stdio.
pub fn run(args: &[String]) -> i32 {
    if args.is_empty() {
        let stdin = io::stdin();
        let stdout = io::stdout();
        let mut reader = BufReader::new(stdin.lock());
        let mut writer = BufWriter::new(stdout.lock());
        let code = crate::run_stdio(&mut reader, &mut writer);
        return code;
    }

    let mut check_mode = false;
    let mut as_json = false;
    let mut files = Vec::new();
    for arg in args {
        match arg.as_str() {
            "--check" => check_mode = true,
            "--json" => as_json = true,
            "-h" | "--help" => {
                usage();
                return 0;
            }
            other if other.starts_with('-') && other != "-" => {
                eprintln!("error: unknown option '{other}'");
                usage();
                return 2;
            }
            _ => files.push(arg.clone()),
        }
    }

    if !check_mode && !files.is_empty() {
        eprintln!("error: unexpected arguments without --check");
        usage();
        return 2;
    }

    run_check(&files, as_json)
}
