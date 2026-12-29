use super::*;
use std::sync::atomic::{AtomicU64,Ordering};
static TEST_ID: AtomicU64 = AtomicU64::new(0);
struct TestDir(PathBuf);
impl TestDir {
 fn new() -> Self {
  let p=std::env::temp_dir().join(format!("reze-wal-blob-test-{}-{}",std::process::id(),TEST_ID.fetch_add(1,Ordering::Relaxed)));
  fs::create_dir(&p).unwrap();Self(p)
 }
 fn store(&self)->BlobStore{ BlobStore::beside_wal(&self.0.join("scene.wal")).unwrap() }
}
impl Drop for TestDir { fn drop(&mut self){let _=fs::remove_dir_all(&self.0);} }
#[test] fn exact_roundtrip_and_cross_kind_dedup(){
 let t=TestDir::new();let s=t.store();let a=s.put(BlobKind::ImportedPng,b"actual original encoded bytes").unwrap();
 let b=s.put(BlobKind::ImportedJpeg,b"actual original encoded bytes").unwrap();
 assert_eq!(a.sha256,b.sha256);assert_ne!(a.kind,b.kind);assert_eq!(a.len,29);
 assert_eq!(s.load(&a).unwrap(),b"actual original encoded bytes");
 assert_eq!(fs::read_dir(t.0.join("scene.wal.blobs")).unwrap().count(),1);
 assert_eq!(serde_json::to_value(&a).unwrap()["kind"],"imported_png");
}
#[test] fn missing_tampered_and_no_overwrite(){
 let t=TestDir::new();let s=t.store();let r=s.put(BlobKind::RawGlb,b"original").unwrap();let p=t.0.join("scene.wal.blobs").join(&r.sha256);
 fs::write(&p,b"tampered").unwrap();assert!(s.load(&r).unwrap_err().to_string().contains(&r.sha256));
 assert!(s.put(BlobKind::RawGlb,b"original").is_err());assert_eq!(fs::read(&p).unwrap(),b"tampered");
 fs::remove_file(&p).unwrap();assert!(s.load(&r).unwrap_err().to_string().contains(&r.sha256));
}
#[test] fn forged_length_and_paths(){
 let t=TestDir::new();let s=t.store();let r=s.put(BlobKind::RawGlb,b"okay").unwrap();
 let mut bad=r.clone();bad.len=512*1024*1024+1;assert!(s.load(&bad).is_err());bad.len=3;assert!(s.load(&bad).is_err());bad.sha256="../scene.wal".into();assert!(s.load(&bad).is_err());bad.sha256=r.sha256.to_uppercase();assert!(s.load(&bad).is_err());
}
#[cfg(unix)]
#[test] fn symlinks_never_followed(){
 use std::os::unix::fs::symlink;
 let t=TestDir::new();let s=t.store();let r=s.put(BlobKind::RawGlb,b"okay").unwrap();let p=t.0.join("scene.wal.blobs").join(&r.sha256);let outside=t.0.join("outside");fs::write(&outside,b"okay").unwrap();fs::remove_file(&p).unwrap();symlink(&outside,&p).unwrap();assert!(s.load(&r).is_err());assert!(s.put(BlobKind::RawGlb,b"okay").is_err());
 let q=t.0.join("foreign.wal.blobs");symlink(&outside,&q).unwrap();assert!(BlobStore::beside_wal(&t.0.join("foreign.wal")).is_err());
}
#[test] fn concurrent_publish_same_digest(){
 let t=TestDir::new();let s=t.store();let mut hs=vec![];for _ in 0..8{let s=s.clone();hs.push(std::thread::spawn(move||s.put(BlobKind::RawGlb,b"same captured bytes").unwrap()));}
 let refs:Vec<_>=hs.into_iter().map(|h|h.join().unwrap()).collect();assert!(refs.iter().all(|r|r==&refs[0]));assert_eq!(fs::read_dir(t.0.join("scene.wal.blobs")).unwrap().count(),1);
}
#[test] #[ignore] fn real_4k_original_blob(){
 let p=std::env::var("REZE_WAL_BLOB_4K").unwrap();let b=fs::read(p).unwrap();let t=TestDir::new();let s=t.store();let r=s.put(BlobKind::RawGlb,&b).unwrap();assert_eq!(s.load(&r).unwrap(),b);println!("actual bytes={} SHA={}",r.len,r.sha256);
 let jlen=u32::from_le_bytes(b[12..16].try_into().unwrap()) as usize;
 let j:serde_json::Value=serde_json::from_slice(&b[20..20+jlen]).unwrap();
 let binary=&b[28+jlen..];
 for image in j["images"].as_array().unwrap() {
  let view=&j["bufferViews"][image["bufferView"].as_u64().unwrap() as usize];
  let start=view["byteOffset"].as_u64().unwrap_or(0) as usize;
  let len=view["byteLength"].as_u64().unwrap() as usize;
  let bytes=&binary[start..start+len];
  assert_eq!(&bytes[16..24],&[0,0,16,0,0,0,16,0]);
  let a=s.put(BlobKind::ImportedPng,bytes).unwrap();
  let again=s.put(BlobKind::ImportedPng,bytes).unwrap();assert_eq!(a,again);
  assert_eq!(s.load(&a).unwrap(),bytes);
  println!("original PNG bytes={} SHA={}",a.len,a.sha256);
 }
 assert_eq!(fs::read_dir(t.0.join("scene.wal.blobs")).unwrap().count(),1+j["images"].as_array().unwrap().len());
}

#[test] fn replaced_root_fails_closed(){
 let t=TestDir::new(); let s=t.store(); let r=s.put(BlobKind::RawGlb,b"okay").unwrap();
 let p=t.0.join("scene.wal.blobs");
 fs::rename(&p,t.0.join("old.blobs")).unwrap();fs::create_dir(&p).unwrap();
 fs::write(p.join(&r.sha256),b"okay").unwrap();
 assert!(s.load(&r).is_err());assert!(s.put(BlobKind::RawGlb,b"okay").is_err());
}
#[test] fn stale_temp_does_not_block_or_change_blob(){
 let t=TestDir::new(); let s=t.store();let p=t.0.join("scene.wal.blobs");
 fs::write(p.join(".tmp-stale"),b"uncommitted").unwrap();
 let r=s.put(BlobKind::RawGlb,b"okay").unwrap();assert_eq!(s.load(&r).unwrap(),b"okay");
 assert_eq!(fs::read(p.join(".tmp-stale")).unwrap(),b"uncommitted");
}

#[test]
fn cleanup_only_verified_unreferenced_blob_and_own_temp() {
    use std::collections::BTreeSet;
    use std::os::unix::fs::symlink;
    let t = TestDir::new();
    let s = t.store();
    let live = s.put(BlobKind::RawGlb, b"live").unwrap();
    let dead = s.put(BlobKind::RawGlb, b"orphan").unwrap();
    let bad = s.put(BlobKind::RawGlb, b"original").unwrap();
    let root = t.0.join("scene.wal.blobs");
    fs::write(root.join(&bad.sha256), b"tampered").unwrap();
    fs::write(root.join(".tmp-123-456"), b"pending").unwrap();
    fs::write(root.join(".tmp-unknown"), b"unknown").unwrap();
    fs::create_dir(root.join(".tmp-123-457")).unwrap();
    let other = BlobStore::beside_wal(&t.0.join("other.wal")).unwrap();
    let other_ref = other.put(BlobKind::RawGlb, b"other log").unwrap();
    symlink(t.0.join("other.wal.blobs").join(&other_ref.sha256), root.join(".tmp-123-458")).unwrap();
    BlobStore::cleanup_existing(&t.0.join("scene.wal"), &BTreeSet::from([live.sha256.clone()])).unwrap();
    assert_eq!(s.load(&live).unwrap(), b"live");
    assert!(!root.join(&dead.sha256).exists());
    assert!(!root.join(".tmp-123-456").exists());
    assert_eq!(fs::read(root.join(&bad.sha256)).unwrap(), b"tampered");
    assert_eq!(fs::read(root.join(".tmp-unknown")).unwrap(), b"unknown");
    assert!(root.join(".tmp-123-457").is_dir());
    assert!(fs::symlink_metadata(root.join(".tmp-123-458")).unwrap().file_type().is_symlink());
    assert_eq!(other.load(&other_ref).unwrap(), b"other log");
    BlobStore::cleanup_existing(&t.0.join("absent.wal"), &BTreeSet::new()).unwrap();
    assert!(!t.0.join("absent.wal.blobs").exists());
}
