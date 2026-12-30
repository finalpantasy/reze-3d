//! `reze ship`: a .rz or .glb in, a finished game asset out.
use std::{fs, io::Write, path::{Path, PathBuf}, time::SystemTime};

use reze_mcp::expect;
use reze_ship::{profile, ship, Options};
use serde_json::json;

const USAGE: &str = "reze ship FILE.rz|FILE.glb --for PROFILE -o DIR [--kind vehicle|prop|building|creature|plant] [--name N] [--set name=value] [--preview] [--watch]\n  reze ship --print-profile engine-a -o my-game.toml   every setting with a note, to change and use as --for my-game.toml";

struct Args {
    input: String,
    profile: String,
    out: String,
    options: Options,
    settings: Vec<(String, String)>,
    watch: bool,
    protected: Vec<String>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let (mut input, mut profile, mut out, mut name) = (None, None, None, None);
    let (mut kind, mut preview, mut watch, mut settings) = ("prop".to_string(), false, false, Vec::new());
    let mut protected = Vec::new();
    let mut args = args.iter();
    while let Some(a) = args.next() {
        let mut value = || args.next().cloned().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--for" => profile = Some(value()?),
            "-o" | "--out" => out = Some(value()?),
            "--kind" => kind = value()?,
            "--name" => name = Some(value()?),
            "--protect" => protected.push(value()?),
            "--protect-stdin" => {
                let paths: Vec<String> = serde_json::from_reader(std::io::stdin().lock())
                    .map_err(|e| format!("cannot read protected files: {e}"))?;
                protected.extend(paths);
            }
            "--preview" => preview = true,
            "--watch" => watch = true,
            "--set" => {
                let v = value()?;
                let (n, v) = v.split_once('=').ok_or(format!("--set needs name=value, not '{v}'"))?;
                settings.push((n.to_string(), v.to_string()));
            }
            _ if a.starts_with('-') => return Err(format!("unknown ship option: {a}\n{USAGE}")),
            _ if input.is_none() => input = Some(a.clone()),
            _ => return Err(USAGE.into()),
        }
    }
    let input: String = input.ok_or(USAGE)?;
    if !settings.is_empty() && !input.to_ascii_lowercase().ends_with(".rz") {
        return Err("--set needs a .rz script. Use the source script to change parameters before shipping.".into());
    }
    let stem = Path::new(&input).file_stem().and_then(|s| s.to_str()).unwrap_or("asset").to_string();
    Ok(Args {
        profile: profile.ok_or(format!("--for PROFILE is needed (engine-a, engine-b, the name of one of your own, or a .toml file)\n{USAGE}"))?,
        out: out.ok_or(format!("-o DIR is needed\n{USAGE}"))?,
        options: Options { name: name.unwrap_or(stem), kind, preview },
        input,
        settings,
        watch,
        protected,
    })
}

/// Ship replaces directory entries, including links. Reserve each scratch
/// path exclusively so a previous file or link survives a reused PID.
struct Scratch {
    path: PathBuf,
    published: bool,
}

impl Scratch {
    fn create(dir: &Path) -> Result<(Self, fs::File), String> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!(".reze-ship-{}-{id}.tmp", std::process::id()));
            match fs::File::create_new(&path) {
                Ok(file) => return Ok((Self { path, published: false }, file)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("creating {}: {e}", path.display())),
            }
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if !self.published {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Run a .rz script and return the .glb it makes.
fn build_rz(a: &Args) -> Result<(Vec<u8>, Option<expect::Report>), String> {
    let script = &a.input;
    let source = fs::read_to_string(script).map_err(|e| format!("failed reading '{script}': {e}"))?;
    let dir = Path::new(script).parent().unwrap_or(Path::new("."));
    let (mut store, _) = crate::make::built(&source, &a.settings, dir).map_err(|e| format!("{script}: {e}"))?;
    let (glb, _) = Scratch::create(Path::new(&a.out))?;
    let save = json!({"op": "export_glb", "path": glb.path.to_string_lossy()}).to_string();
    let r = crate::execute_wire_line(&mut store, &mut None, &save, None);
    if !r.ok {
        return Err(format!("{script}: {}", r.message.unwrap_or_else(|| "the model can't be written".into())));
    }
    let bytes = fs::read(&glb.path).map_err(|e| format!("the script made no model: {e}"))?;
    Ok((bytes, expect::report(&source, &store)))
}

/// Write every file beside its target first, then rename them in, manifest last.
fn replace(dir: &Path, files: &[(String, Vec<u8>)]) -> Result<(), String> {
    for (name, _) in files {
        let target = dir.join(name);
        // Ship renames over links, but cannot replace a directory. Check
        // later files such as the manifest before replacing the first LOD.
        if target.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return Err(format!("'{}' is a directory. Choose another output folder", target.display()));
        }
        reze_files::check(target).map_err(|e| e.to_string())?;
    }
    let mut destinations = std::collections::BTreeSet::new();
    let staged: Vec<_> = files
        .iter()
        .map(|(name, bytes)| {
            let target = dir.join(name);
            let leaf = Path::new(name).file_name().and_then(|n| n.to_str()).filter(|n| name.ends_with(*n))
                .ok_or_else(|| format!("'{name}' needs a file name in the profile"))?;
            let parent = target.parent().unwrap_or(dir);
            // Resolve the directory, not the last link which rename replaces.
            // A nested profile can spell the same destination in several ways.
            let real = parent.canonicalize().map_err(|e| format!("opening {}: {e}", parent.display()))?;
            if !destinations.insert(real.join(leaf.to_lowercase())) {
                return Err(format!("two ship outputs use '{name}'. Choose distinct file names in the profile"));
            }
            let (tmp, mut file) = Scratch::create(parent)?;
            file.write_all(bytes).map_err(|e| format!("writing {}: {e}", tmp.path.display()))?;
            Ok((tmp, target))
        })
        .collect::<Result<_, String>>()?;
    for (mut tmp, target) in staged {
        // a game reading the old file can block the rename for a moment
        let mut tries = 0;
        while let Err(e) = fs::rename(&tmp.path, &target) {
            tries += 1;
            if tries > 100 {
                return Err(format!("could not replace {}: {e}; close whatever holds it", target.display()));
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        tmp.published = true;
    }
    Ok(())
}

fn once(a: &Args) -> Result<(reze_ship::Shipped, Option<expect::Report>), String> {
    let profile = profile::load(&a.profile)?;
    fs::create_dir_all(&a.out).map_err(|e| format!("cannot make {}: {e}", a.out))?;
    reze_files::used(&a.input);
    let (input, measured) = if a.input.to_lowercase().ends_with(".rz") {
        build_rz(a)?
    } else {
        (fs::read(&a.input).map_err(|e| format!("failed reading '{}': {e}", a.input))?, None)
    };
    let done = ship(&input, &profile, &a.options).map_err(|e| format!("{}: {e}", a.input))?;
    let out = Path::new(&a.out);
    reze_mcp::check_ship_outputs(&a.protected, done.files.iter().map(|(name, _)| out.join(name)))?;
    replace(out, &done.files)?;
    Ok((done, measured))
}

pub(super) fn report(args: &[String]) -> Result<(i32, serde_json::Value), String> {
    let a = parse(args)?;
    if a.watch {
        return Err("one JSON result needs one run. Remove --watch".into());
    }
    let (done, measured) = once(&a)?;
    let failed: Vec<_> = done.rules.iter().filter(|r| !r.pass).collect();
    let files: Vec<_> = done.files.iter().map(|(name, _)| name).collect();
    let mut result = json!({"out":a.out, "files":files, "profile_pass":done.pass, "failed":failed.len(), "first":failed.first()});
    crate::brief::expectations(&mut result, measured.as_ref(), crate::brief::Details::First);
    Ok((!done.pass as i32, result))
}

/// Exit code: 0 all rules pass, 1 a rule fails (files are written), 2 nothing made.
pub fn cmd_ship(args: &[String]) -> i32 {
    // The MCP parent needs the exact products, including any nested files.
    let list = args.first().is_some_and(|a| a == "--mcp-files");
    let args = if list { &args[1..] } else { args };
    if args.first().is_some_and(|a| a == "--print-profile") {
        let done = match &args[1..] {
            [which] => profile::text(which).map(|text| print!("{text}")),
            // a file of its own: some shells change the text they save with >
            [which, o, to] if o == "-o" || o == "--out" => profile::text(which).and_then(|text| {
                if Path::new(to).exists() {
                    return Err(format!("'{to}' is there already; give the new profile another name"));
                }
                fs::write(to, text).map_err(|e| format!("cannot write {to}: {e}"))
            }),
            _ => Err(USAGE.into()),
        };
        return done.map_or_else(|e| { eprintln!("{e}"); 2 }, |()| 0);
    }
    let a = match parse(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let mut seen: Option<Vec<Option<SystemTime>>> = None;
    loop {
        let stamp: Vec<Option<SystemTime>> = [Some(a.input.clone().into()), profile::file(&a.profile)].into_iter().map(|p| p.and_then(|p| fs::metadata(p).and_then(|m| m.modified()).ok())).collect();
        if seen.as_ref() != Some(&stamp) {
            seen = Some(stamp);
            let start = std::time::Instant::now();
            let code = match once(&a) {
                Ok((done, measured)) => {
                    if list {
                        let files: Vec<_> = done.files.iter().map(|(file, _)| file).collect();
                        println!("{}", json!(files));
                    }
                    println!("{}", expect::notice(measured.as_ref()));
                    println!("{}\n  total {:.2} s -> {}", done.text, start.elapsed().as_secs_f64(), a.out);
                    !done.pass as i32
                }
                Err(e) => {
                    // old files stay in place
                    eprintln!("{e}");
                    2
                }
            };
            if !a.watch {
                return code;
            }
            println!("watching {} (Ctrl+C stops)", a.input);
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}
