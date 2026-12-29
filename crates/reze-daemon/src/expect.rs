//! `reze expect model.rz`: measure the `# expect` comments of a script, without writing a .glb.

use std::{fs, path::Path};

const USE: &str = "usage: reze expect <model.rz> [--set name=value]...\nMeasures the script's `# expect PART: CHECK` comments, such as `# expect tire*: size z 2.18m +-9cm`. Exits 1 when one does not hold. `reze guide expect` lists the checks.";

fn run(args: &[String]) -> Result<(String, bool), String> {
    let mut script = None;
    let mut settings = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--set" => {
                let (k, v) = it.next().and_then(|s| s.split_once('=')).ok_or(USE)?;
                settings.push((k.to_string(), v.to_string()));
            }
            _ if script.is_none() && !a.starts_with('-') => script = Some(a),
            _ => return Err(format!("didn't expect '{a}'\n{USE}")),
        }
    }
    let script = script.ok_or(USE)?;
    let source = fs::read_to_string(script).map_err(|e| format!("failed reading '{script}': {e}"))?;
    let dir = Path::new(script).parent().unwrap_or(Path::new("."));
    let (store, _) = crate::make::built(&source, &settings, dir).map_err(|e| format!("{script}: {e}"))?;
    let r = reze_mcp::expect::report(&source, &store)
        .ok_or_else(|| format!("{script} has no `# expect PART: CHECK` comment, such as `# expect all: bottom 0`"))?;
    Ok((r.text, r.failed == 0))
}

pub fn cmd_expect(args: &[String]) -> i32 {
    match run(args) {
        Ok((text, held)) => {
            println!("{text}");
            i32::from(!held)
        }
        Err(e) => {
            eprintln!("{e}");
            2
        }
    }
}
