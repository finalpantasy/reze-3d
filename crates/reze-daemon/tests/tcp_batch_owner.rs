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

fn assert_only_material(client: &mut Client, id: &str) {
    let inspect = client.ok(json!({"op":"inspect"}));
    assert_eq!(inspect["data"]["stats"]["materials"], 1, "{inspect}");
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let path = std::env::temp_dir().join(format!("reze-tcp-verify-{}-{stamp}.json", std::process::id()));
    client.ok(json!({"op":"save_scene","path":path}));
    let shot: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let _ = std::fs::remove_file(path);
    let mats = shot["materials"].as_array().unwrap();
    assert_eq!(mats.len(), 1, "{shot}");
    assert_eq!(mats[0][1]["id"], id, "{shot}");
}

#[test]
fn nonowner_commit_rollback_and_malformed_requests_cannot_interfere() {
    let server = Server::start();
    let mut owner = server.connect();
    let mut other = server.connect();
    owner.ok(json!({"op":"begin_batch"}));
    owner.ok(json!({"op":"create_material","id":"owned"}));
    for request in [
        r#"{"op":"commit"}"#, r#"{"op":"rollback"}"#,
        r#"{"op":"create_material","id":"intruder"}"#, "{bad-json",
        r#"{"op":"inspect"}"#, r#"{"op":"shutdown"}"#, r#"{"op":"begin_batch"}"#,
    ] {
        let r = other.raw(request);
        assert_eq!(r["ok"], false, "{request} interfered: {r}");
        assert_eq!(r["rolled_back"], false, "{request} interfered: {r}");
    }
    let nested = owner.request(json!({"op":"begin_batch"}));
    assert_eq!(nested["ok"], false);
    assert_eq!(nested["rolled_back"], false);
    let committed = owner.ok(json!({"op":"commit"}));
    assert_eq!(committed["rev"], 1);
    assert_only_material(&mut other, "owned");
    other.ok(json!({"op":"begin_batch"}));
    other.ok(json!({"op":"rollback"}));
}

#[test]
fn disconnect_only_rolls_back_owner() {
    let server = Server::start();
    let mut owner = server.connect();
    let mut other = server.connect();
    owner.ok(json!({"op":"begin_batch"}));
    owner.ok(json!({"op":"create_material","id":"owned"}));
    let _ = other.request(json!({"op":"ping"}));
    drop(other);
    std::thread::sleep(Duration::from_millis(120));
    owner.ok(json!({"op":"commit"}));
    owner.ok(json!({"op":"begin_batch"}));
    owner.ok(json!({"op":"create_material","id":"abandoned"}));
    drop(owner);
    let mut next = server.connect();
    let start = Instant::now();
    loop {
        let r = next.request(json!({"op":"begin_batch"}));
        if r["ok"] == true { break; }
        assert!(start.elapsed() < Duration::from_secs(3), "owner disconnect did not release: {r}");
        std::thread::sleep(Duration::from_millis(20));
    }
    next.ok(json!({"op":"rollback"}));
    assert_only_material(&mut next, "owned");
}

#[test]
fn empty_commit_and_owner_error_release_connection_without_wal_revision_drift() {
    let root = std::env::temp_dir().join(format!("reze-tcp-owner-wal-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let wal = root.join("test.wal");
    let mut server = Server::start_wal(Some(&wal));
    let mut owner = server.connect();
    let mut other = server.connect();
    owner.ok(json!({"op":"begin_batch"}));
    let empty = owner.ok(json!({"op":"commit"}));
    assert_eq!(empty["rev"], 0);
    other.ok(json!({"op":"begin_batch"}));
    other.ok(json!({"op":"create_material","id":"discarded"}));
    let malformed = other.raw("{bad-json");
    assert_eq!(malformed["rolled_back"], true);
    owner.ok(json!({"op":"begin_batch"}));
    owner.ok(json!({"op":"create_material","id":"kept"}));
    let committed = owner.ok(json!({"op":"commit"}));
    assert_eq!(committed["rev"], 1);
    owner.ok(json!({"op":"shutdown"}));
    drop(owner);
    drop(other);
    assert!(server.child.wait().unwrap().success());
    drop(server);
    let recovered = Server::start_wal(Some(&wal));
    let mut client = recovered.connect();
    let ping = client.ok(json!({"op":"ping"}));
    assert_eq!(ping["rev"], 1);
    assert_only_material(&mut client, "kept");
    drop(client);
    drop(recovered);
    std::fs::remove_dir_all(root).unwrap();
}
