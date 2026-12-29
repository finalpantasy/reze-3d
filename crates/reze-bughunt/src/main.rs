//! `reze-bughunt run FROM COUNT OUTDIR` throws random scripts at the engine and shrinks what breaks.
//! `reze-bughunt cli --reze BIN --seed S --count N --out DIR` fuzzes `make`, `check`, and `ship`.
//! `reze-bughunt minimize --reze BIN --script IN.rz --out OUT.rz` shrinks one failing script.
//! `reze-bughunt check FILE.rz` checks one script. `reze-bughunt show SEED` prints one.

mod check;
mod cli;
mod corpus;
mod fixtures;
mod gen;
mod glb;
mod minimize;

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Mutex;
use std::time::Duration;

use check::Fault;
use serde_json::{json, Value};

static PANIC: Mutex<String> = Mutex::new(String::new());

fn checked(script: &str, reordered: Option<&str>, built: impl FnOnce()) -> Vec<Fault> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check::check(script, reordered, built)))
        .unwrap_or_else(|_| {
            let at = PANIC.lock().unwrap().clone();
            vec![(format!("panic {at}"), at.clone())]
        })
}

/// Reads `{"script":..,"other":..}` lines and answers each with `built` and a fault list.
fn work() {
    let out = std::io::stdout();
    for line in std::io::stdin().lock().lines() {
        let v: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let f = checked(v["script"].as_str().unwrap(), v["other"].as_str(), || {
            writeln!(out.lock(), "built").unwrap();
        });
        writeln!(out.lock(), "{}", json!(f)).unwrap();
    }
}

struct Worker {
    child: Child,
    input: ChildStdin,
    lines: Receiver<String>,
}

impl Worker {
    fn new() -> Worker {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .arg("work")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let (send, lines) = channel();
        std::thread::spawn(move || {
            for l in out.lines().map_while(Result::ok) {
                if send.send(l).is_err() {
                    break;
                }
            }
        });
        Worker { child, input, lines }
    }

    /// Five seconds for the engine (three builds at most share it), much longer for the checks.
    fn ask(&mut self, script: &str, other: Option<&str>) -> Vec<Fault> {
        let line = json!({"script": script, "other": other}).to_string();
        let mut wait = Duration::from_secs(10);
        if writeln!(self.input, "{line}").is_ok() {
            loop {
                match self.lines.recv_timeout(wait) {
                    Ok(l) if l == "built" => wait = Duration::from_secs(40),
                    Ok(l) => return serde_json::from_str(&l).unwrap(),
                    Err(e) => {
                        let gone = self.child.try_wait().ok().flatten().is_some();
                        let kind = match (e, gone, wait.as_secs()) {
                            (std::sync::mpsc::RecvTimeoutError::Disconnected, ..) | (_, true, _) => "crash",
                            (_, _, 10) => "hang",
                            _ => "slow check",
                        };
                        let _ = self.child.kill();
                        let _ = self.child.wait();
                        *self = Worker::new();
                        return vec![(kind.into(), String::new())];
                    }
                }
            }
        }
        *self = Worker::new();
        vec![("crash".into(), String::new())]
    }
}

fn shrink(w: &mut Worker, mut s: gen::Script, sig: &str) -> gen::Script {
    let start = std::time::Instant::now();
    let mut tries = 0;
    let limit = if sig == "hang" { 40 } else { 600 };
    'again: loop {
        for c in gen::smaller(&s) {
            if tries >= limit || start.elapsed().as_secs() > 30 {
                return s;
            }
            tries += 1;
            let other = if sig.starts_with("part order") { c.reordered() } else { None };
            if w.ask(&c.text(), other.as_deref()).iter().any(|f| f.0 == sig) {
                s = c;
                continue 'again;
            }
        }
        return s;
    }
}

struct Seen {
    count: u32,
    detail: String,
    script: gen::Script,
}

fn run(from: u64, count: u64, dir: &str, shrink_them: bool) {
    std::fs::create_dir_all(dir).unwrap();
    let jobs: u64 = std::env::var("BUGHUNT_JOBS").ok().and_then(|j| j.parse().ok()).unwrap_or(4);
    let seen: Mutex<BTreeMap<String, Seen>> = Mutex::new(BTreeMap::new());
    let start = std::time::Instant::now();
    let (next, faulty) = (AtomicU64::new(0), AtomicU64::new(0));
    std::thread::scope(|scope| {
        for _ in 0..jobs {
            scope.spawn(|| {
                let mut w = Worker::new();
                loop {
                    let k = next.fetch_add(1, Relaxed);
                    if k >= count {
                        break;
                    }
                    let s = gen::script(from + k);
                    let other = if s.reorder { s.reordered() } else { None };
                    let faults = w.ask(&s.text(), other.as_deref());
                    faulty.fetch_add(u64::from(!faults.is_empty()), Relaxed);
                    let mut seen = seen.lock().unwrap();
                    for (sig, detail) in faults {
                        let e = seen.entry(sig).or_insert(Seen { count: 0, detail, script: s.clone() });
                        e.count += 1;
                        if s.text().len() < e.script.text().len() {
                            e.script = s.clone();
                        }
                    }
                    if (k + 1) % 250 == 0 {
                        eprintln!("{} scripts, {} faulty, {} kinds, {} s", k + 1, faulty.load(Relaxed), seen.len(), start.elapsed().as_secs());
                    }
                }
                let _ = w.child.kill();
            });
        }
    });
    let mut all: Vec<_> = seen.into_inner().unwrap().into_iter().collect();
    all.sort_by_key(|x| std::cmp::Reverse(x.1.count));
    println!("{count} scripts from seed {from}: {} with a fault, {} kinds, {} s", faulty.load(Relaxed), all.len(), start.elapsed().as_secs());
    let next = AtomicU64::new(0);
    std::thread::scope(|scope| {
        for _ in 0..jobs {
            scope.spawn(|| {
                let mut w = Worker::new();
                while let Some((sig, e)) = all.get(next.fetch_add(1, Relaxed) as usize) {
                    let i = all.iter().position(|x| x.0 == *sig).unwrap();
                    let s = if shrink_them && i < 30 { shrink(&mut w, e.script.clone(), sig) } else { e.script.clone() };
                    std::fs::write(format!("{dir}/{i:02}.rz"), format!("# {sig}\n{}", s.text())).unwrap();
                }
                let _ = w.child.kill();
            });
        }
    });
    for (i, (sig, e)) in all.iter().enumerate() {
        let detail: String = e.detail.chars().take(160).collect();
        println!("{:7.1}/1000  {sig}  |  {detail}  |  {dir}/{i:02}.rz", f64::from(e.count) * 1000.0 / count as f64);
    }
}

fn main() {
    std::panic::set_hook(Box::new(|p| {
        let at = p.location().map_or(String::new(), |l| format!("{}:{}", l.file(), l.line()));
        *PANIC.lock().unwrap() = at;
    }));
    let a: Vec<String> = std::env::args().skip(1).collect();
    let number = |i: usize| a[i].parse::<u64>().expect("a number");
    match a.first().map(String::as_str) {
        Some("work") => work(),
        Some("show") => print!("{}", gen::script(number(1)).text()),
        Some("run") => run(number(1), number(2), &a[3], !a.iter().any(|x| x == "--no-shrink")),
        Some("cli") => {
            let mut reze = std::path::PathBuf::from("reze.exe");
            let mut seed = 1u64;
            let mut count = 2000u64;
            let mut out_dir = std::path::PathBuf::from("bughunt-out");
            let mut jobs = 4usize;
            let mut timeout_ms = 12_000u64;
            let mut ship_every = 4u64;
            let mut shrink = true;
            let mut i = 1usize;
            while i < a.len() {
                match a[i].as_str() {
                    "--reze" => { reze = a[i + 1].clone().into(); i += 2; }
                    "--seed" => { seed = a[i + 1].parse().expect("seed"); i += 2; }
                    "--count" => { count = a[i + 1].parse().expect("count"); i += 2; }
                    "--out" => { out_dir = a[i + 1].clone().into(); i += 2; }
                    "--jobs" => { jobs = a[i + 1].parse().expect("jobs"); i += 2; }
                    "--timeout-ms" => { timeout_ms = a[i + 1].parse().expect("timeout-ms"); i += 2; }
                    "--ship-every" => { ship_every = a[i + 1].parse().expect("ship-every"); i += 2; }
                    "--no-shrink" => { shrink = false; i += 1; }
                    other => panic!("unknown flag: {other}"),
                }
            }
            if let Err(e) = cli::run_cli_fuzz(cli::CliConfig {
                reze,
                seed,
                count,
                out_dir,
                jobs,
                timeout: Duration::from_millis(timeout_ms),
                ship_every,
                shrink,
            }) {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        Some("minimize") => {
            let mut reze = std::path::PathBuf::from("reze.exe");
            let mut script_path = std::path::PathBuf::new();
            let mut out_path = std::path::PathBuf::new();
            let mut timeout_ms = 12_000u64;
            let mut i = 1usize;
            while i < a.len() {
                match a[i].as_str() {
                    "--reze" => { reze = a[i + 1].clone().into(); i += 2; }
                    "--script" => { script_path = a[i + 1].clone().into(); i += 2; }
                    "--out" => { out_path = a[i + 1].clone().into(); i += 2; }
                    "--timeout-ms" => { timeout_ms = a[i + 1].parse().expect("timeout-ms"); i += 2; }
                    other => panic!("unknown flag: {other}"),
                }
            }
            if let Err(e) = cli::run_minimize_file(reze, script_path, out_path, Duration::from_millis(timeout_ms)) {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        Some("check") => {
            let s = std::fs::read_to_string(&a[1]).unwrap();
            let mut w = Worker::new();
            let f = w.ask(&s, None);
            println!("{}", if f.is_empty() { "ok".to_string() } else { format!("{f:?}") });
            let _ = w.child.kill();
        }
        _ => eprintln!("reze-bughunt run FROM COUNT OUTDIR | cli --reze BIN --seed S --count N --out DIR | minimize --reze BIN --script IN --out OUT | check FILE.rz | show SEED"),
    }
}
