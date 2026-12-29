//! Real daemon process termination at four explicit test-only barriers.
//! cargo test -p reze-daemon --features wal-test-barrier --test wal_crash_boundaries -- --nocapture
//! For actual 4K input, set REZE_WAL_BOUNDARY_RAW_4K to a local embedded-image GLB,
//! then repeat with `-- --ignored --nocapture`. Optional REZE_WAL_TEST_ROOT selects
//! a private parent directory on the exact local volume to test (not the WAL dir).
#![cfg(feature = "wal-test-barrier")]
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs::{self, File}, io::{BufRead, BufReader, Write}, path::{Path, PathBuf}, process::{Child, ChildStdin, Command, Stdio}, sync::mpsc::{self, Receiver, TryRecvError}, thread, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};
const STAGES: [&str; 4] = ["before_blob_publish", "after_blob_publish", "after_durable_append", "after_scene_publish"];
const BOUNDARY: &str = "REZE_WAL_TEST_BOUNDARY";
const READY: &str = "REZE_WAL_TEST_BOUNDARY_READY";
const RELEASE: &str = "REZE_WAL_TEST_BOUNDARY_RELEASE";
const OCCURRENCE: &str = "REZE_WAL_TEST_BOUNDARY_N";
const DEADLINE: Duration = Duration::from_secs(300);
const PROBE: Duration = Duration::from_millis(10);

struct PrivateDir(PathBuf);
impl PrivateDir {
    fn new() -> Self {
        let root = std::env::var_os("REZE_WAL_TEST_ROOT").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let root = root.canonicalize().expect("test volume parent must exist");
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        for n in 0..1000 {
            let p = root.join(format!("reze-wal-crash-{}-{stamp}-{n}", std::process::id()));
            match fs::create_dir(&p) { Ok(()) => return Self(p), Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue, Err(e) => panic!("private test directory {p:?}: {e}") }
        }
        panic!("could not allocate exclusive private test directory")
    }
}
impl Drop for PrivateDir { fn drop(&mut self) { if !thread::panicking() { fs::remove_dir_all(&self.0).expect("remove only private test directory"); } else { eprintln!("retained private failure evidence at {:?}", self.0); } } }

struct Daemon { child: Child, input: Option<ChildStdin>, output: Receiver<String>, reader: Option<thread::JoinHandle<()>>, stderr: PathBuf }
impl Daemon {
    fn spawn(dir: &Path, tag: &str, wal: Option<&Path>, hook: Option<(&str,&Path,&Path)>) -> Self {
        let stderr = dir.join(format!("{tag}.stderr"));
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_reze"));
        cmd.current_dir(dir).args(["serve", "--max-undo", "1"]);
        for key in [BOUNDARY, READY, RELEASE, OCCURRENCE, "REZE_WAL_TEST_AFTER_DURABLE_APPEND_READY", "REZE_WAL_TEST_AFTER_DURABLE_APPEND_RELEASE", "REZE_WAL_TEST_AFTER_DURABLE_APPEND_N", "REZE_WAL_TEST_FAIL_APPEND_N"] { cmd.env_remove(key); }
        if let Some(wal) = wal { cmd.arg("--wal").arg(wal); }
        if let Some((stage, ready, release)) = hook { cmd.env(BOUNDARY, stage).env(READY, ready).env(RELEASE, release).env(OCCURRENCE, "1"); }
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(File::create(&stderr).unwrap()).spawn().unwrap();
        let input = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, output) = mpsc::channel();
        let reader = thread::spawn(move || { for line in BufReader::new(stdout).lines() { match line { Ok(line) => if sender.send(line).is_err() { break; }, Err(_) => break } } });
        Self { child, input: Some(input), output, reader: Some(reader), stderr }
    }
    fn diagnostics(&self) -> String { fs::read_to_string(&self.stderr).unwrap_or_default() }
    fn send(&mut self, op: Value) { let stdin = self.input.as_mut().unwrap(); writeln!(stdin, "{op}").unwrap(); stdin.flush().unwrap(); }
    fn ok(&mut self, op: Value) -> Value {
        self.send(op);
        let line = self.output.recv_timeout(DEADLINE).unwrap_or_else(|e| panic!("daemon response {e}: {}", self.diagnostics()));
        let r: Value = serde_json::from_str(&line).unwrap(); assert_eq!(r["ok"], true, "{r}"); r
    }
    fn assert_waiting(&mut self) {
        assert!(self.child.try_wait().unwrap().is_none(), "daemon terminated: {}",self.diagnostics());
        assert_eq!(self.output.try_recv(), Err(TryRecvError::Empty), "unexpected reply before barrier");
    }
    fn ready(&mut self, marker: &Path, stage: &str) {
        let start = Instant::now();
        loop {
            self.assert_waiting();
            match fs::read(marker) {
                Ok(bytes) => { let v: Value=serde_json::from_slice(&bytes).expect("readiness must be atomically published JSON"); assert_eq!(v["stage"],stage); assert_eq!(v["pid"].as_u64(),Some(self.child.id() as u64)); self.assert_waiting(); return; },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {},
                Err(e) => panic!("read marker {marker:?}: {e}"),
            }
            assert!(start.elapsed() < DEADLINE, "timed out waiting for {stage}: {}",self.diagnostics());
            thread::sleep(PROBE); // Deadline-bounded marker poll, never a timing-based kill.
        }
    }
    fn terminate(mut self) {
        self.assert_waiting();
        self.child.kill().expect("kill only this owned child");
        let status=self.child.wait().unwrap(); assert!(!status.success(), "unexpected successful child exit");
        #[cfg(unix)] { use std::os::unix::process::ExitStatusExt; assert_eq!(status.signal(),Some(9)); }
        self.input.take(); if let Some(reader)=self.reader.take(){reader.join().unwrap();}
        assert_eq!(self.output.try_recv(), Err(TryRecvError::Disconnected),"child replied despite barrier");
    }
    fn close(mut self) {
        self.input.take(); let start=Instant::now();
        let status=loop { if let Some(status)=self.child.try_wait().unwrap(){break status;} assert!(start.elapsed()<DEADLINE,"daemon close timeout: {}",self.diagnostics()); thread::sleep(PROBE); };
        assert!(status.success(),"daemon exit {status}: {}",self.diagnostics());
        if let Some(reader)=self.reader.take(){reader.join().unwrap();}
    }
}
impl Drop for Daemon { fn drop(&mut self){self.input.take(); if self.child.try_wait().ok().flatten().is_none(){let _=self.child.kill();let _=self.child.wait();} if let Some(reader)=self.reader.take(){let _=reader.join();}} }

fn put_u32(buf:&mut Vec<u8>,x:u32){buf.extend(x.to_le_bytes());}
fn small_glb(x:f32)->Vec<u8>{
    let xyz=[0.,0.,0.,x,0.,0.,0.,1.,0.]; let normal=[0f32,0.,1.,0.,0.,1.,0.,0.,1.]; let mut bin=Vec::new();
    for p in xyz.into_iter().chain(normal){bin.extend(p.to_le_bytes());} for i in [0u16,1,2]{bin.extend(i.to_le_bytes());} while bin.len()%4!=0{bin.push(0);}
    let doc=json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"name":"piece","mesh":0}],"materials":[{"name":"plain","pbrMetallicRoughness":{"baseColorFactor":[0.8,0.3,0.1,1.0],"metallicFactor":0.2,"roughnessFactor":0.7}}],"meshes":[{"primitives":[{"attributes":{"POSITION":0,"NORMAL":1},"indices":2,"material":0,"mode":4}]}],"buffers":[{"byteLength":bin.len()}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36,"target":34962},{"buffer":0,"byteOffset":36,"byteLength":36,"target":34962},{"buffer":0,"byteOffset":72,"byteLength":6,"target":34963}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0.,0.,0.],"max":[x,1.,0.]},{"bufferView":1,"componentType":5126,"count":3,"type":"VEC3"},{"bufferView":2,"componentType":5123,"count":3,"type":"SCALAR","min":[0],"max":[2]}]});
    let mut j=serde_json::to_vec(&doc).unwrap();while j.len()%4!=0{j.push(b' ');}
    let mut glb=b"glTF".to_vec();put_u32(&mut glb,2);put_u32(&mut glb,(28+j.len()+bin.len()) as u32);put_u32(&mut glb,j.len() as u32);glb.extend(b"JSON");glb.extend(j);put_u32(&mut glb,bin.len() as u32);glb.extend(b"BIN\0");glb.extend(bin);glb
}
fn u32le(b:&[u8])->usize{u32::from_le_bytes(b[..4].try_into().unwrap()) as usize}
fn crc32(data:&[u8])->u32 { let mut crc=!0u32; for &b in data {crc^=b as u32; for _ in 0..8 {crc=(crc>>1)^(0xedb88320u32 & 0u32.wrapping_sub(crc&1));}} !crc }
fn refs(wal:&[u8])->Vec<String>{
    let mut at=0;let mut result=Vec::new();
    while at<wal.len(){assert_eq!(&wal[at..at+4],b"RZW1");let len=u32le(&wal[at+4..]);let checksum=u32le(&wal[at+8..]) as u32;assert!(len>0&&len<=64*1024*1024);let body=&wal[at+12..at+12+len];assert_eq!(crc32(body),checksum);let j:Value=serde_json::from_slice(body).unwrap();assert_eq!(j["reze_wal_version"],1);let r=&j["command"]["path"]["$wal_blob_ref"];assert_eq!(r["kind"],"raw_glb");let h=r["sha256"].as_str().unwrap();assert!(digest_name(h));result.push(h.to_owned());at+=12+len;}
    result
}
fn digest_name(s:&str)->bool{s.len()==64&&s.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b))}
fn blob_files(wal:&Path)->BTreeMap<String,PathBuf>{let mut path=wal.as_os_str().to_owned();path.push(".blobs");fs::read_dir(PathBuf::from(path)).unwrap().map(|e|{let e=e.unwrap();assert!(e.file_type().unwrap().is_file(),"unexpected blob directory entry {:?}",e.path());(e.file_name().to_string_lossy().into_owned(),e.path())}).collect()}
fn raw(n:&mut Daemon,path:&Path,prefix:&str)->Value{n.ok(json!({"op":"import_glb","path":path,"prefix":prefix}))}
fn snapshot(n:&mut Daemon,dir:&Path,tag:&str)->(u64,Vec<u8>,Vec<u8>){
    let rev=n.ok(json!({"op":"ping"}))["rev"].as_u64().unwrap();let glb=dir.join(format!("{tag}.glb"));let scene=dir.join(format!("{tag}.scene.json"));
    n.ok(json!({"op":"export_glb","path":glb,"deterministic":true,"texture_format":"png"}));n.ok(json!({"op":"save_scene","path":scene}));(rev,fs::read(glb).unwrap(),fs::read(scene).unwrap())
}
fn check_bytes(a:&(u64,Vec<u8>,Vec<u8>),b:&(u64,Vec<u8>,Vec<u8>)) {assert_eq!(a.0,b.0,"revision mismatch");assert!(a.1==b.1,"GLB bytes mismatch ({} vs {})",a.1.len(),b.1.len());assert!(a.2==b.2,"scene bytes mismatch ({} vs {})",a.2.len(),b.2.len());}
fn test_boundary(root:&Path,stage:&str,target:&[u8]){
    let dir=root.join(stage);fs::create_dir(&dir).unwrap();let ref_dir=dir.join("reference");fs::create_dir(&ref_dir).unwrap();
    let seed=small_glb(1.);assert!(seed!=target);let seed_path=dir.join("seed.glb");let target_path=dir.join("source.glb");fs::write(&seed_path,&seed).unwrap();fs::write(&target_path,target).unwrap();
    let clean_wal=ref_dir.join("scene.wal");let mut reference=Daemon::spawn(&ref_dir,"clean",Some(&clean_wal),None);raw(&mut reference,&seed_path,"seed_");let baseline=snapshot(&mut reference,&ref_dir,"before");raw(&mut reference,&target_path,"target_");let committed=snapshot(&mut reference,&ref_dir,"after");reference.close();let full=fs::read(&clean_wal).unwrap();let prior=full[..12+u32le(&full[4..])].to_vec();assert_eq!(committed.0,baseline.0+1);assert!(full.starts_with(&prior)&&full.len()>prior.len());let base_refs=refs(&prior);let full_refs=refs(&full);assert_eq!(base_refs.len(),1);assert_eq!(full_refs.len(),2);assert_eq!(base_refs[0],full_refs[0]);assert_ne!(full_refs[0],full_refs[1]);
    let wal=dir.join("scene.wal");let mut initial=Daemon::spawn(&dir,"seed",Some(&wal),None);raw(&mut initial,&seed_path,"seed_");check_bytes(&snapshot(&mut initial,&dir,"before"),&baseline);initial.close();assert_eq!(fs::read(&wal).unwrap(),prior);fs::remove_file(&seed_path).unwrap();
    let marker=dir.join("ready.json");let release=dir.join("release");let mut crash=Daemon::spawn(&dir,"crash",Some(&wal),Some((stage,&marker,&release)));assert_eq!(crash.ok(json!({"op":"ping"}))["rev"],baseline.0);crash.send(json!({"op":"import_glb","path":target_path,"prefix":"target_"}));crash.ready(&marker,stage);
    // The log is locked while the daemon lives, and Windows refuses even reads of it: check what the crash left.
    crash.terminate();
    let appended=stage=="after_durable_append"||stage=="after_scene_publish";assert!(!release.exists());assert_eq!(fs::read(&wal).unwrap().as_slice(),if appended{full.as_slice()}else{prior.as_slice()});
    let files=blob_files(&wal);assert!(fs::read(&files[&base_refs[0]]).unwrap()==seed,"referenced seed changed");
    if stage=="before_blob_publish"{assert!(!files.contains_key(&full_refs[1]),"target published too early");let temps:Vec<_>=files.iter().filter(|(name,_)|!digest_name(name)).collect();assert_eq!(temps.len(),1,"expected one synced temporary blob");assert!(fs::read(temps[0].1).unwrap()==target,"temporary blob bytes differ");}else{assert!(fs::read(&files[&full_refs[1]]).unwrap()==target,"published target blob bytes differ");}
    assert!(!release.exists());fs::remove_file(&target_path).unwrap();assert!(!target_path.exists());
    for i in 0..2 {
        let mut recovered=Daemon::spawn(&dir,&format!("replay{i}"),Some(&wal),None);let actual=snapshot(&mut recovered,&dir,&format!("replay{i}"));check_bytes(&actual,if appended{&committed}else{&baseline});
        let files=blob_files(&wal);assert_eq!(files.len(),if appended{2}else{1},"unexpected orphan/temp after recovery: {:?}",files.keys().collect::<Vec<_>>());assert!(fs::read(&files[&base_refs[0]]).unwrap()==seed);if appended{assert!(fs::read(&files[&full_refs[1]]).unwrap()==target);}recovered.close();assert_eq!(fs::read(&wal).unwrap().as_slice(),if appended{full.as_slice()}else{prior.as_slice()});
    }
    eprintln!("PASS {stage}: child killed before reply; source deleted; WAL {} bytes; exact two replays; retained {} referenced blobs, no private orphan/temp",if appended{full.len()}else{prior.len()},if appended{2}else{1});
}
fn run(target:&[u8]){let private=PrivateDir::new();for stage in STAGES{test_boundary(&private.0,stage,target);}}
#[test]fn four_crash_boundaries_tiny(){run(&small_glb(2.));}

// The explicitly requested real source proof must not silently use a tiny or
// procedural replacement. Accept embedded PNG/JPEG with actual 4096 dimensions.
fn png_dimensions(b:&[u8])->Option<(usize,usize)>{if b.starts_with(b"\x89PNG\r\n\x1a\n")&&b.len()>=24&&&b[12..16]==b"IHDR"{Some((u32::from_be_bytes(b[16..20].try_into().ok()?) as usize,u32::from_be_bytes(b[20..24].try_into().ok()?) as usize))}else{None}}
fn jpeg_dimensions(b:&[u8])->Option<(usize,usize)>{if !b.starts_with(&[0xff,0xd8]){return None;}let mut at=2;while at+3<b.len(){if b[at]!=0xff{return None;}while b.get(at)==Some(&0xff){at+=1;}let code=*b.get(at)?;at+=1;if matches!(code,0xd8|0xd9|0xda){return None;}let len=u16::from_be_bytes(b.get(at..at+2)?.try_into().ok()?) as usize;if len<2||at+len>b.len(){return None;}if matches!(code,0xc0|0xc1|0xc2|0xc3|0xc5|0xc6|0xc7|0xc9|0xca|0xcb|0xcd|0xce|0xcf){if len<8{return None;}return Some((u16::from_be_bytes(b[at+5..at+7].try_into().ok()?) as usize,u16::from_be_bytes(b[at+3..at+5].try_into().ok()?) as usize));}at+=len;}None}
fn image_sizes(glb:&[u8])->Vec<(usize,usize)>{
    assert_eq!(&glb[..4],b"glTF");assert_eq!(u32le(&glb[4..]),2);assert_eq!(u32le(&glb[8..]),glb.len());let n=u32le(&glb[12..]);assert_eq!(&glb[16..20],b"JSON");let j:Value=serde_json::from_slice(&glb[20..20+n]).unwrap();let at=20+n;let len=u32le(&glb[at..]);assert_eq!(&glb[at+4..at+8],b"BIN\0");let bin=&glb[at+8..at+8+len];let mut sizes=Vec::new();
    for im in j["images"].as_array().expect("real 4K input must contain images"){let view=im["bufferView"].as_u64().expect("real proof needs embedded images") as usize;let v=&j["bufferViews"][view];assert_eq!(v["buffer"],0);let start=v["byteOffset"].as_u64().unwrap_or(0) as usize;let length=v["byteLength"].as_u64().unwrap() as usize;let data=&bin[start..start+length];let size=png_dimensions(data).or_else(||jpeg_dimensions(data)).expect("embedded PNG/JPEG dimensions");sizes.push(size);}sizes
}
#[test]#[ignore="requires explicitly supplied actual local embedded 4K GLB"]fn four_crash_boundaries_real_4k(){let path=PathBuf::from(std::env::var_os("REZE_WAL_BOUNDARY_RAW_4K").expect("set REZE_WAL_BOUNDARY_RAW_4K to actual source"));let bytes=fs::read(&path).unwrap();let sizes=image_sizes(&bytes);assert!(!sizes.is_empty()&&sizes.iter().all(|s|*s==(4096,4096)),"all supplied embedded images must actually be 4096x4096: {sizes:?}");eprintln!("actual 4K source: {} bytes, embedded image sizes {sizes:?}",bytes.len());run(&bytes);assert!(fs::read(&path).unwrap()==bytes,"original supplied input must never be changed");}
