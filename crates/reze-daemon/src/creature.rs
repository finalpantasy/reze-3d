//! `reze check-creature`: plays the clips of a .glb and measures the skin and the feet.

use reze_creature::check::Body;

pub fn cmd_check(args: &[String]) -> i32 {
    let files: Vec<&String> = args.iter().filter(|a| !a.starts_with('-')).collect();
    let [file] = files[..] else {
        eprintln!("usage: reze check-creature FILE.glb");
        return 2;
    };
    let report = std::fs::read(file)
        .map_err(|e| format!("failed reading '{file}': {e}"))
        .and_then(|b| Body::load(&b).map_err(|e| format!("{file}: {e}")))
        .map(|b| b.check());
    match report {
        Ok(r) => {
            println!("{}", serde_json::to_string_pretty(&r).unwrap_or_default());
            i32::from(r["ok"] != true)
        }
        Err(e) => {
            eprintln!("{e}");
            2
        }
    }
}
