use reze_judge::{judge, sheet, spec};
use std::path::Path;
use std::process::ExitCode;

const HELP: &str = "reze-judge TASK.toml MODEL.glb [--json] [--pictures DIR]
    Judge one model. TASK may be a file or a built-in name such as task01 or truck.
    Exit 0 pass, 1 fail, 2 could not run.
reze-judge compare DIR_A DIR_B --blind [--out DIR] [--seed N] [--views 35:25,...]
    Contact sheets of same-named .glb files (else the only one in each folder), sides shuffled.
    Sheets go to OUT (default ./blind); the key goes to OUT.key.json beside it.";

fn opt(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn run(args: &[String]) -> Result<bool, String> {
    if args.first().map(String::as_str) == Some("compare") {
        let (Some(a), Some(b)) = (args.get(1), args.get(2)) else { return Err(HELP.into()) };
        if !args.iter().any(|x| x == "--blind") {
            return Err("compare needs --blind (sides are always shuffled)".into());
        }
        let out = opt(args, "--out").unwrap_or_else(|| "blind".into());
        let seed = opt(args, "--seed").and_then(|s| s.parse().ok());
        let views = opt(args, "--views").unwrap_or_else(|| sheet::VIEWS.into());
        for f in sheet::compare(Path::new(a), Path::new(b), Path::new(&out), seed, &views)? {
            println!("{}", f.display());
        }
        return Ok(true);
    }
    let (Some(task), Some(model)) = (args.first(), args.get(1)) else { return Err(HELP.into()) };
    let task = spec::find(task)?;
    let bytes = std::fs::read(model).map_err(|e| format!("cannot read {model}: {e}"))?;
    let started = std::time::Instant::now();
    let report = judge(&bytes, &task);
    let pass = report.fails.is_empty();
    if args.iter().any(|x| x == "--json") {
        let v = serde_json::json!({"task": task.task, "name": task.name, "pass": pass,
            "seconds": started.elapsed().as_secs_f64(), "fails": report.fails});
        println!("{}", serde_json::to_string_pretty(&v).unwrap());
    } else {
        report.fails.iter().for_each(|f| println!("{f}"));
        println!("{} task {} {}: {} failure(s) in {:.2} s", if pass { "PASS" } else { "FAIL" }, task.task, task.name, report.fails.len(), started.elapsed().as_secs_f64());
    }
    if let Some(dir) = opt(args, "--pictures") {
        let out = sheet::pictures(Path::new(model), Path::new(&dir), sheet::VIEWS)?;
        eprintln!("picture {}", out.display());
    }
    Ok(pass)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    match run(&args) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(2)
        }
    }
}
