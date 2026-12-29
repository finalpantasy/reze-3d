//! A build answers for the files it read itself, on any of its threads, and for no others.
//! One test: the list of files is one for the whole process.
use rayon::prelude::*;
use reze_mcp::Server;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

fn make(s: &mut Server, args: Value) -> String {
    let line = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"make","arguments":args}}).to_string();
    let r: Value = serde_json::from_str(&s.handle_line(&line).unwrap()).unwrap();
    assert_eq!(r["result"]["isError"], false, "{r}");
    r["result"]["content"][0]["text"].as_str().unwrap().to_string()
}

#[test]
fn a_build_keeps_its_own_reads_on_every_thread_and_no_others() {
    let dir = std::env::temp_dir().join(format!("reze-own-reads-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let file = |name: &str| {
        let path = dir.join(name);
        fs::write(&path, name).unwrap();
        path
    };

    // reads of another caller, who has built a model of its own, all through this build
    let foreign = file("foreign.txt");
    let (go, stop, reads) = (AtomicBool::new(false), AtomicBool::new(false), AtomicUsize::new(0));
    let mut s = Server::default();
    let built = json!({"script":"show box(1m,1m,1m) |> paint(\"#a04030\") |> wear(0.4)", "out":dir.join("mine.glb"), "picture":false});
    std::thread::scope(|t| {
        t.spawn(|| {
            make(&mut Server::default(), json!({"script":"show box(2m,1m,1m)", "out":dir.join("other.glb"), "picture":false}));
            go.store(true, SeqCst);
            while !stop.load(SeqCst) {
                reze_files::used(&foreign);
                reads.fetch_add(1, SeqCst);
            }
        });
        while !go.load(SeqCst) {
            std::thread::yield_now();
        }
        let before = reads.load(SeqCst);
        make(&mut s, built);
        stop.store(true, SeqCst);
        assert!(reads.load(SeqCst) > before + 1, "nothing was read beside the build");
    });
    fs::write(&foreign, "something else").unwrap();
    let again = make(&mut s, json!({"picture":false}));
    assert!(again.starts_with("unchanged"), "another caller's file made it build again: {again}");

    // the helpers: the shared pool, plain threads, and a pool thread that made a build before
    let pooled: Vec<PathBuf> = (0..64).map(|i| file(&format!("pool{i}"))).collect();
    let (plain, own) = (file("plain"), file("own"));
    let lent = file("lent");
    let pool = rayon::ThreadPoolBuilder::new().num_threads(1).build().unwrap();
    pool.install(|| make(&mut Server::default(), json!({"script":"show box(1m,1m,1m)", "out":dir.join("pooled.glb"), "picture":false})));
    reze_files::start_log();
    reze_files::used(&own);
    pooled.par_iter().for_each(reze_files::used);
    pool.install(|| reze_files::used(&lent));
    std::thread::scope(|t| {
        t.spawn(|| reze_files::used(&plain));
    });
    let read = reze_files::take_log();
    for path in pooled.iter().chain([&plain, &own, &lent]) {
        assert!(read.contains_key(path), "missed {}", path.display());
    }

    // and in a real build: a picture is read by the threads that paint
    let art = dir.join("art.png");
    let draw = |c: [u8; 3]| fs::write(&art, reze_tex::png_enc::encode_rgb8_png(4, &c.repeat(16)).unwrap()).unwrap();
    draw([200, 30, 30]);
    let mut s = Server::default();
    let script = format!("show box(1m,1m,1m) |> texture(\"image\", 60cm, \"{}\") |> wear(0.4)", art.display().to_string().replace('\\', "/"));
    let out = dir.join("pictured.glb");
    make(&mut s, json!({"script":script, "out":out, "picture":false}));
    let red = fs::read(&out).unwrap();
    assert!(make(&mut s, json!({"picture":false})).starts_with("unchanged"));
    draw([30, 30, 200]);
    assert!(!make(&mut s, json!({"picture":false})).starts_with("unchanged"), "a new picture was not seen");
    assert!(fs::read(&out).unwrap() != red);
    fs::remove_dir_all(dir).unwrap();
}
