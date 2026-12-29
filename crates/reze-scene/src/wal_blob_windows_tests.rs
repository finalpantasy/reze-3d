use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
static ID: AtomicU64=AtomicU64::new(0);
struct Temp(PathBuf);
impl Temp {
    fn new()->Self{
        let base=std::env::var_os("REZE_WAL_WINDOWS_TEST_ROOT").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let p=base.join(format!("reze-wal-ntfs-{}-{}-日本語",std::process::id(),ID.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&p).unwrap();Self(p)
    }
    fn wal(&self)->PathBuf{self.0.join("scene.wal")}
    fn store(&self)->BlobStore{BlobStore::beside_wal(&self.wal()).unwrap()}
}
impl Drop for Temp{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
#[test] fn native_windows_roundtrip_and_no_replace(){
    let t=Temp::new();let s=t.store();
    let r=s.put(BlobKind::ImportedPng,b"encoded original").unwrap();
    let again=s.put(BlobKind::RawGlb,b"encoded original").unwrap();
    assert_eq!(r.sha256,again.sha256);assert_eq!(s.load(&r).unwrap(),b"encoded original");
    let p=s.root.join(&r.sha256);fs::write(&p,b"encoded tampered").unwrap();
    assert!(s.load(&r).unwrap_err().to_string().contains(&r.sha256));
    assert!(s.put(BlobKind::ImportedPng,b"encoded original").is_err());
    assert_eq!(fs::read(&p).unwrap(),b"encoded tampered");
    fs::remove_file(&p).unwrap();assert!(s.load(&r).unwrap_err().to_string().contains(&r.sha256));
}
#[test] fn native_windows_parallel_dedup(){
    let t=Temp::new();let s=t.store();
    let hs:Vec<_>=(0..8).map(|_|{let s=s.clone();std::thread::spawn(move||s.put(BlobKind::RawGlb,b"same").unwrap())}).collect();
    let rs:Vec<_>=hs.into_iter().map(|h|h.join().unwrap()).collect();
    assert!(rs.iter().all(|r|r==&rs[0]));assert_eq!(fs::read_dir(&s.root).unwrap().count(),1);
}
#[test] fn native_windows_root_cannot_be_replaced(){
    let t=Temp::new();let s=t.store();let r=s.put(BlobKind::RawGlb,b"same").unwrap();
    assert!(fs::rename(&s.root,t.0.join("other")).is_err());
    assert_eq!(s.load(&r).unwrap(),b"same");
}
#[test] fn native_windows_junction_and_stream_refusal(){
    let t=Temp::new();let outside=t.0.join("outside");fs::create_dir(&outside).unwrap();
    let p=t.0.join("scene.wal.blobs");
    let status=std::process::Command::new("cmd.exe").args(["/d","/c","mklink","/J"]).arg(&p).arg(&outside).status().unwrap();
    assert!(status.success(),"owner Windows test requires local junction creation");
    assert!(BlobStore::beside_wal(&t.wal()).is_err());fs::remove_dir(&p).unwrap();
    assert!(BlobStore::beside_wal(&t.0.join("scene.wal:bad")).is_err());
}
#[test] fn native_windows_cleanup_only_own_verified_orphans(){
    let t=Temp::new();let s=t.store();
    let live=s.put(BlobKind::RawGlb,b"live").unwrap();let orphan=s.put(BlobKind::RawGlb,b"orphan").unwrap();
    let corrupt=s.put(BlobKind::RawGlb,b"corrupt").unwrap();fs::write(s.root.join(&corrupt.sha256),b"changed").unwrap();
    let hardlink=s.put(BlobKind::RawGlb,b"hardlink").unwrap();fs::hard_link(s.root.join(&hardlink.sha256),t.0.join("external")).unwrap();
    fs::write(s.root.join(".tmp-123-456"),b"interrupted").unwrap();fs::write(s.root.join(".tmp-not-owned"),b"unknown").unwrap();
    fs::create_dir(s.root.join(".tmp-1-2")).unwrap();
    BlobStore::cleanup_existing(&t.wal(),&BTreeSet::from([live.sha256.clone()])).unwrap();
    assert!(s.root.join(&live.sha256).exists());assert!(!s.root.join(&orphan.sha256).exists());assert!(s.root.join(&corrupt.sha256).exists());assert!(s.root.join(&hardlink.sha256).exists());
    assert!(!s.root.join(".tmp-123-456").exists());assert!(s.root.join(".tmp-not-owned").exists());assert!(s.root.join(".tmp-1-2").is_dir());
}
#[test] #[ignore] fn native_windows_real_4k(){
    let b=fs::read(std::env::var_os("REZE_WAL_BLOB_4K").unwrap()).unwrap();let t=Temp::new();let s=t.store();
    let r=s.put(BlobKind::RawGlb,&b).unwrap();assert_eq!(s.load(&r).unwrap(),b);println!("actual owner input {} {}",r.len,r.sha256);
}
