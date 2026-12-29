//! Refresh or verify the small workspace map without compiling a graph tool.
use serde_json::Value;
use std::{collections::BTreeMap, env, error::Error, fs, process::Command};

const FILE: &str = "docs/crates.md";
const UPDATE: &str =
    "cargo run --offline --locked --profile fast -p reze-daemon --example crate_map -- --write";

fn main() -> Result<(), Box<dyn Error>> {
    let write = match env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [flag] if flag == "--write" => true,
        _ => {
            return Err(
                "run from the workspace root with no arguments to check, or --write to update"
                    .into(),
            )
        }
    };
    let output = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args([
            "metadata",
            "--offline",
            "--locked",
            "--no-deps",
            "--format-version",
            "1",
        ])
        .output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
    }
    let metadata: Value = serde_json::from_slice(&output.stdout)?;
    // With --no-deps Cargo returns just the workspace packages.
    let packages = metadata["packages"].as_array().ok_or("missing packages")?;
    let members: BTreeMap<_, _> = packages
        .iter()
        .map(|p| (p["name"].as_str().unwrap(), p))
        .collect();
    let mut doc = format!(
        "# Workspace dependencies\n\nGenerated from Cargo manifests. From the workspace root, run\n\n    {UPDATE}\n\n\
         Omit `-- --write` to check for drift. Each row lists direct normal dependencies\n\
         within the workspace. External, build and test dependencies are excluded.\n\
         Names omit the common `reze-` prefix. A dash means no local dependencies.\n\n```text\n"
    );
    let short = |name: &str| name.trim_start_matches("reze-").to_owned();
    let mut edges = 0;
    for (&name, pkg) in &members {
        let mut deps: Vec<_> = pkg["dependencies"]
            .as_array()
            .ok_or("missing dependencies")?
            .iter()
            .filter(|d| d["kind"].is_null() && d["path"].is_string())
            .filter_map(|d| d["name"].as_str())
            .filter(|n| members.contains_key(n))
            .map(short)
            .collect();
        deps.sort_unstable();
        deps.dedup();
        edges += deps.len();
        if deps.is_empty() {
            deps.push("-".into());
        }
        doc.push_str(&format!("{:14} -> {}\n", short(name), deps.join(" ")));
    }
    doc.push_str("```\n");
    if write {
        fs::write(FILE, &doc)?;
    } else if fs::read_to_string(FILE)?.replace("\r\n", "\n") != doc {
        return Err(format!("{FILE} is stale. Run {UPDATE}").into());
    }
    println!(
        "{FILE} {} ({} crates, {edges} edges)",
        if write { "updated" } else { "verified" },
        members.len()
    );
    Ok(())
}
