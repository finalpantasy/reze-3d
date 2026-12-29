//! Many clients on one server: no lost edit, no silent overwrite, and a hard kill loses nothing confirmed.
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Server { child: Child, addr: String }
impl Server {
    fn start() -> Self { Self::start_wal(None) }
    fn start_wal(wal: Option<&std::path::Path>) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_reze"));
        command.args(["serve", "--listen", "127.0.0.1:0"]);
        if let Some(wal) = wal { command.arg("--wal").arg(wal); }
        let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        Self { child, addr: format!("127.0.0.1:{}", line.trim().strip_prefix("LISTENING ").unwrap()) }
    }
    fn connect(&self) -> Client {
        let stream = TcpStream::connect(&self.addr).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        Client(BufReader::new(stream))
    }
}
impl Drop for Server {
    fn drop(&mut self) { let _ = self.child.kill(); let _ = self.child.wait(); }
}
struct Client(BufReader<TcpStream>);
impl Client {
    fn request(&mut self, op: Value) -> Value { self.raw(&op.to_string()) }
    fn raw(&mut self, line: &str) -> Value {
        writeln!(self.0.get_mut(), "{line}").unwrap();
        self.0.get_mut().flush().unwrap();
        let mut response = String::new();
        self.0.read_line(&mut response).unwrap();
        serde_json::from_str(&response).unwrap()
    }
    fn ok(&mut self, op: Value) -> Value {
        let r = self.request(op);
        assert_eq!(r["ok"], true, "{r}");
        r
    }
}

const CLIENTS: usize = 16;

fn setup(server: &Server) -> u64 {
    let mut c = server.connect();
    c.ok(json!({"op":"create_material","id":"m"}));
    c.ok(json!({"op":"create_mesh","id":"box","material_id":"m","closed":true,"recipe":{"op":"box","w":1,"h":1,"d":1}}));
    for i in 0..CLIENTS {
        c.ok(json!({"op":"create_node","id":format!("part{i}"),"mesh_id":"box"}));
    }
    c.ok(json!({"op":"ping"}))["rev"].as_u64().unwrap()
}

fn slide(part: usize, x: f64, base: u64) -> Value {
    json!({"op":"transform_node","id":format!("part{part}"),"translation":[x, 0.0, 0.0],"base_rev":base})
}

/// Every client sends one request at the same moment.
fn together(server: &Server, request: impl Fn(usize) -> Value + Sync) -> Vec<Value> {
    let gate = std::sync::Barrier::new(CLIENTS);
    std::thread::scope(|s| {
        let all: Vec<_> = (0..CLIENTS)
            .map(|i| {
                let (gate, request) = (&gate, &request);
                s.spawn(move || {
                    let mut c = server.connect();
                    gate.wait();
                    c.request(request(i))
                })
            })
            .collect();
        all.into_iter().map(|t| t.join().unwrap()).collect()
    })
}

/// Where every part is, from a saved scene.
fn places(server: &Server, file: &std::path::Path) -> Vec<f64> {
    server.connect().ok(json!({"op":"save_scene","path":file}));
    let scene: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    (0..CLIENTS)
        .map(|i| {
            let id = format!("part{i}");
            scene["nodes"].as_array().unwrap().iter().find(|n| n["id"] == id.as_str()).unwrap()["translation"][0].as_f64().unwrap()
        })
        .collect()
}

#[test]
fn edits_to_different_parts_all_land_and_to_one_part_only_the_first() {
    let server = Server::start();
    let base = setup(&server);
    let apart = together(&server, |i| slide(i, i as f64, base));
    assert!(apart.iter().all(|r| r["ok"] == true), "{apart:?}");
    let mut revs: Vec<u64> = apart.iter().map(|r| r["rev"].as_u64().unwrap()).collect();
    revs.sort_unstable();
    assert_eq!(revs, (base + 1..=base + CLIENTS as u64).collect::<Vec<_>>());

    let base = *revs.last().unwrap();
    let same = together(&server, |i| slide(0, 100.0 + i as f64, base));
    let won: Vec<usize> = (0..CLIENTS).filter(|&i| same[i]["ok"] == true).collect();
    assert_eq!(won.len(), 1, "{same:?}");
    let file = std::env::temp_dir().join(format!("reze-many-{}.json", std::process::id()));
    let mut want: Vec<f64> = (0..CLIENTS).map(|i| i as f64).collect();
    want[0] = 100.0 + won[0] as f64;
    assert_eq!(places(&server, &file), want);
    let _ = std::fs::remove_file(file);
}

#[test]
fn a_hard_kill_under_load_keeps_every_confirmed_edit() {
    let root = std::env::temp_dir().join(format!("reze-many-kill-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let wal = root.join("many.wal");
    let mut server = Server::start_wal(Some(&wal));
    let base = setup(&server);
    let confirmed = std::sync::atomic::AtomicUsize::new(0);
    let addr = server.addr.clone();
    let child = &mut server.child;
    // the last x each client heard was saved
    let last: Vec<f64> = std::thread::scope(|s| {
        let all: Vec<_> = (0..CLIENTS)
            .map(|i| {
                let (addr, confirmed) = (&addr, &confirmed);
                s.spawn(move || {
                    let mut stream = BufReader::new(TcpStream::connect(addr).unwrap());
                    let mut last = 0.0;
                    for x in 1..100_000 {
                        let mut line = String::new();
                        let sent = writeln!(stream.get_mut(), "{}", json!({"op":"transform_node","id":format!("part{i}"),"translation":[x as f64, 0.0, 0.0]}));
                        if sent.is_err() || stream.read_line(&mut line).unwrap_or(0) == 0 {
                            break;
                        }
                        let Ok(r) = serde_json::from_str::<Value>(&line) else { break };
                        assert_eq!(r["ok"], true, "{r}");
                        last = x as f64;
                        confirmed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    last
                })
            })
            .collect();
        let start = Instant::now();
        while confirmed.load(std::sync::atomic::Ordering::SeqCst) < 200 && start.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(1));
        }
        child.kill().unwrap();
        all.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let _ = server.child.wait();
    let count = confirmed.into_inner() as u64;
    assert!(count >= 200, "only {count} edits before the kill");

    // an append cut short by the crash
    std::fs::OpenOptions::new().append(true).open(&wal).unwrap().write_all(b"RZW1\x40").unwrap();
    let again = Server::start_wal(Some(&wal));
    let rev = again.connect().ok(json!({"op":"ping"}))["rev"].as_u64().unwrap();
    // each client may have had one saved edit whose answer it never got
    assert!((base + count..=base + count + CLIENTS as u64).contains(&rev), "revision {rev}, {count} confirmed after {base}");
    for (i, (got, sure)) in places(&again, &root.join("after.json")).iter().zip(&last).enumerate() {
        assert!(*got == *sure || *got == *sure + 1.0, "part{i} is at {got}, last confirmed {sure}");
    }
    let first = places(&again, &root.join("after.json"));
    drop(again);
    assert_eq!(places(&Server::start_wal(Some(&wal)), &root.join("twice.json")), first);
    let _ = std::fs::remove_dir_all(root);
}
