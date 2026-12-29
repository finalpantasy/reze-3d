//! Opt-in Windows process-kill candidate. OS and local fixed NTFS remain running.
//! No power-loss, machine-crash, network or hostile filesystem claims.
use super::{BlobKind, BlobRef, MAX_BLOB_BYTES, TEMP_ID, TempFile, hash, is_digest, named};
use reze_types::{RezeError, RezeResult};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    ffi::{OsStr, c_void},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Component, Path, PathBuf, Prefix},
    sync::{Arc, atomic::Ordering},
};

const LIST_DIRECTORY: u32 = 1;
const SHARE_READ: u32 = 1;
const SHARE_WRITE: u32 = 2;
const BACKUP_SEMANTICS: u32 = 0x02000000;
const OPEN_REPARSE_POINT: u32 = 0x00200000;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x40000;
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x400000;
const FILE_TYPE_DISK: u32 = 1;
const DRIVE_FIXED: u32 = 3;
const MOVEFILE_WRITE_THROUGH: u32 = 8;

// BY_HANDLE_FILE_INFORMATION consists of DWORDs and three FILETIME pairs.
#[repr(C)]
#[derive(Default)]
struct HandleInfo {
    attrs: u32,
    creation: [u32; 2],
    access: [u32; 2],
    write: [u32; 2],
    volume: u32,
    len_high: u32,
    len_low: u32,
    links: u32,
    id_high: u32,
    id_low: u32,
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetFileInformationByHandle(handle: *mut c_void, info: *mut HandleInfo) -> i32;
    fn GetFileType(handle: *mut c_void) -> u32;
    fn GetVolumeInformationByHandleW(handle: *mut c_void, volume_name: *mut u16,
        volume_name_len: u32, serial: *mut u32, max_component: *mut u32,
        fs_flags: *mut u32, fs_name: *mut u16, fs_name_len: u32) -> i32;
    fn GetVolumePathNameW(path: *const u16, volume_path: *mut u16, len: u32) -> i32;
    fn GetDriveTypeW(root: *const u16) -> u32;
    fn MoveFileExW(source: *const u16, dest: *const u16, flags: u32) -> i32;
}

impl HandleInfo {
    fn id(&self) -> (u32,u32,u32) { (self.volume,self.id_high,self.id_low) }
    fn len(&self) -> u64 { ((self.len_high as u64)<<32) | self.len_low as u64 }
    fn safe_kind(&self, dir: bool) -> bool {
        (self.attrs & FILE_ATTRIBUTE_DIRECTORY != 0)==dir &&
            self.attrs & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_OFFLINE |
            FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)==0
    }
}
fn info(file: &File, path: &Path, dir: bool) -> RezeResult<HandleInfo> {
    let mut m=HandleInfo::default();
    // SAFETY: borrowed live handle, correctly sized C output structure.
    let ok=unsafe { GetFileType(file.as_raw_handle())==FILE_TYPE_DISK &&
        GetFileInformationByHandle(file.as_raw_handle(),&mut m)!=0 };
    if !ok {return Err(named("Windows file information",path,io::Error::last_os_error()));}
    if !m.safe_kind(dir) {return Err(named("Windows path",path,"wrong file type, reparse or offline entry"));}
    Ok(m)
}
fn native_path(path: &Path) -> RezeResult<Vec<u16>> {
    let mut wide:Vec<u16>=path.as_os_str().encode_wide().collect();
    if wide.contains(&0) || wide.len()>=32767 {
        return Err(named("Windows path",path,"embedded NUL or path exceeds supported length"));
    }
    wide.push(0); Ok(wide)
}
fn validated_basename(wal: &Path) -> RezeResult<&OsStr> {
    let name=wal.file_name().ok_or_else(||named("invalid WAL path",wal,"missing basename"))?;
    let w:Vec<u16>=name.encode_wide().collect();
    if w.iter().any(|c|matches!(*c,0|58|47|92)) || matches!(w.last(),Some(32|46)) {
        return Err(named("invalid Windows WAL basename",wal,"alternate data stream or unsafe basename"));
    }
    Ok(name)
}
fn fixed_ntfs(file: &File, path: &Path) -> RezeResult<()> {
    match path.components().next() {
        Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)|Prefix::VerbatimDisk(_))=>{},
        _=>return Err(named("Windows process-kill unsupported",path,"local drive-letter NTFS required")),
    }
    let mut fs_name=[0u16; 261];
    // SAFETY: borrowed handle and output buffer, count in UTF16 units, other optional fields null.
    let got=unsafe {GetVolumeInformationByHandleW(file.as_raw_handle(),std::ptr::null_mut(),
        0,std::ptr::null_mut(),std::ptr::null_mut(),std::ptr::null_mut(),
        fs_name.as_mut_ptr(),fs_name.len() as u32)};
    let end=fs_name.iter().position(|&c|c==0).unwrap_or(fs_name.len());
    if got==0 || String::from_utf16_lossy(&fs_name[..end])!="NTFS" {
        return Err(named("Windows process-kill unsupported",path,"local NTFS required"));
    }
    let name=native_path(path)?;
    let mut mount=vec![0u16;32768];
    // SAFETY: NUL-terminated input and writable counted output buffer.
    let got=unsafe {GetVolumePathNameW(name.as_ptr(),mount.as_mut_ptr(),mount.len() as u32)};
    if got==0 || !mount.contains(&0) || unsafe{GetDriveTypeW(mount.as_ptr())}!=DRIVE_FIXED {
        return Err(named("Windows process-kill unsupported",path,"fixed local NTFS volume required"));
    }
    Ok(())
}
fn directory(path: &Path) -> RezeResult<File> {
    // No DELETE sharing: root cannot normally be renamed or removed while held. Windows only
    // enforces sharing for a handle that asks for real access, so ask to list the directory.
    let f=OpenOptions::new().access_mode(LIST_DIRECTORY).share_mode(SHARE_READ|SHARE_WRITE)
        .custom_flags(BACKUP_SEMANTICS|OPEN_REPARSE_POINT).open(path)
        .map_err(|e|named("Windows directory",path,e))?;
    info(&f,path,true)?;
    Ok(f)
}
fn same_path(path: &Path) -> RezeResult<()> {
    if fs::canonicalize(path).map_err(|e|named("Windows canonical path",path,e))?!=path {
        return Err(named("Windows path",path,"canonical containment mismatch"));
    }
    Ok(())
}
fn move_no_replace(from: &Path,to: &Path) -> io::Result<()> {
    // Input paths already validated canonical absolute, no NUL; no replace/copy flags.
    let from=native_path(from).map_err(|e|io::Error::other(e.to_string()))?;
    let to=native_path(to).map_err(|e|io::Error::other(e.to_string()))?;
    // SAFETY: two NUL-terminated UTF16 strings, valid for duration of call.
    if unsafe {MoveFileExW(from.as_ptr(),to.as_ptr(),MOVEFILE_WRITE_THROUGH)}==0 {
        Err(io::Error::last_os_error())
    }else{Ok(())}
}
#[derive(Debug, Clone)]
pub struct BlobStore {
    pub(super) root: PathBuf,
    held: Arc<File>,
    id: (u32,u32,u32),
}
impl BlobStore {
    fn root_path(wal:&Path)->RezeResult<PathBuf>{
        let basename=validated_basename(wal)?;
        let parent=wal.parent().filter(|p|!p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let parent=fs::canonicalize(parent).map_err(|e|named("WAL parent",parent,e))?;
        let mut n=basename.to_os_string();n.push(".blobs");
        Ok(parent.join(n))
    }
    pub fn beside_wal(wal:&Path)->RezeResult<Self>{
        let root=Self::root_path(wal)?;
        let parent=root.parent().ok_or_else(||named("WAL parent",wal,"missing parent"))?;
        let held_parent=directory(parent)?;
        fixed_ntfs(&held_parent,parent)?;
        match fs::create_dir(&root){
            Ok(())=>{},
            Err(e) if e.kind()==io::ErrorKind::AlreadyExists=>{},
            Err(e)=>return Err(named("create Windows blob directory",&root,e)),
        }
        Self::open_root(root)
    }
    fn open_root(root:PathBuf)->RezeResult<Self>{
        let held=directory(&root)?;
        fixed_ntfs(&held,&root)?;
        same_path(&root)?;
        let id=info(&held,&root,true)?.id();
        Ok(Self{root,held:Arc::new(held),id})
    }
    pub(super) fn check_root(&self)->RezeResult<()>{
        let current=directory(&self.root)?;
        if info(&current,&self.root,true)?.id()!=self.id || info(&self.held,&self.root,true)?.id()!=self.id {
            return Err(named("Windows directory",&self.root,"root identity changed"));
        }
        same_path(&self.root)
    }
    fn path(&self,r:&BlobRef)->RezeResult<PathBuf>{
        if !is_digest(&r.sha256)||r.len==0||r.len>MAX_BLOB_BYTES{
            return Err(RezeError::io(format!("WAL blob reference '{}' invalid SHA-256 or length {}",r.sha256,r.len)));
        }
        self.check_root()?;
        Ok(self.root.join(&r.sha256))
    }
    fn open_file(&self,p:&Path,write:bool)->RezeResult<(File,HandleInfo)>{
        self.check_root()?;
        let f=OpenOptions::new().read(true).write(write).share_mode(SHARE_READ|SHARE_WRITE)
            .custom_flags(OPEN_REPARSE_POINT).open(p)
            .map_err(|e|named("Windows blob open",p,e))?;
        let m=info(&f,p,false)?;
        if m.volume!=self.id.0{return Err(named("Windows blob containment",p,"different volume"));}
        same_path(p)?;
        Ok((f,m))
    }
    fn verify_end(&self,p:&Path,f:&File,initial:&HandleInfo,len:u64)->RezeResult<()>{
        let final_meta=info(f,p,false)?;
        self.check_root()?;
        same_path(p)?;
        if final_meta.id()!=initial.id()||final_meta.len()!=len {
            return Err(named("Windows blob integrity",p,"file identity or length changed"));
        }
        Ok(())
    }
    pub fn load(&self,r:&BlobRef)->RezeResult<Vec<u8>>{
        let p=self.path(r)?;
        let (mut f,m)=self.open_file(&p,false)?;
        if m.len()!=r.len{return Err(named("Windows blob integrity",&p,"length mismatch"));}
        let mut bytes=Vec::new();
        bytes.try_reserve_exact(r.len as usize).map_err(|e|named("blob allocation",&p,e))?;
        bytes.resize(r.len as usize,0);
        f.read_exact(&mut bytes).map_err(|e|named("blob read",&p,e))?;
        let mut extra=[0u8;1];
        if f.read(&mut extra).map_err(|e|named("blob read",&p,e))?!=0 || hash(&bytes)!=r.sha256{
            return Err(named("Windows blob integrity",&p,"SHA-256 or length mismatch"));
        }
        self.verify_end(&p,&f,&m,r.len)?;
        Ok(bytes)
    }
    fn verify_stream(&self,p:&Path,sha:&str,len:u64,flush:bool)->RezeResult<()>{
        if len==0||len>MAX_BLOB_BYTES{return Err(named("blob integrity",p,"length out of bounds"));}
        let (mut f,m)=self.open_file(p,flush)?;
        if m.len()!=len{return Err(named("Windows blob integrity",p,"length mismatch"));}
        let mut h=Sha256::new();let mut n=0u64;let mut buf=[0u8;64*1024];
        loop {
            let got=f.read(&mut buf).map_err(|e|named("blob read",p,e))?;
            if got==0{break;}
            n+=got as u64;
            if n>len{return Err(named("Windows blob integrity",p,"length increased"));}
            h.update(&buf[..got]);
        }
        if n!=len||format!("{:x}",h.finalize())!=sha{return Err(named("Windows blob integrity",p,"SHA-256 or length mismatch"));}
        self.verify_end(p,&f,&m,len)?;
        if flush{
            // FlushFileBuffers requires GENERIC_WRITE. This handle was opened read+write.
            f.sync_all().map_err(|e|named("Windows blob flush",p,e))?;
        }
        Ok(())
    }
    pub fn put(&self,kind:BlobKind,bytes:&[u8])->RezeResult<BlobRef>{
        if bytes.is_empty()||bytes.len() as u64>MAX_BLOB_BYTES{return Err(RezeError::io("WAL blob empty or exceeds 512 MiB"));}
        let r=BlobRef{sha256:hash(bytes),len:bytes.len() as u64,kind};
        let p=self.path(&r)?;
        match fs::symlink_metadata(&p){
            Ok(_)=>{self.verify_stream(&p,&r.sha256,r.len,true)?;return Ok(r);}
            Err(e) if e.kind()==io::ErrorKind::NotFound=>{},
            Err(e)=>return Err(named("blob metadata",&p,e)),
        }
        let mut created=None;
        for _ in 0..1024 {
            let n=TEMP_ID.fetch_add(1,Ordering::Relaxed);
            let temp=self.root.join(format!(".tmp-{}-{n}",std::process::id()));
            match OpenOptions::new().write(true).create_new(true).share_mode(0)
                .custom_flags(OPEN_REPARSE_POINT).open(&temp){
                Ok(f)=>{created=Some((f,TempFile(temp)));break;}
                Err(e) if e.kind()==io::ErrorKind::AlreadyExists=>continue,
                Err(e)=>return Err(named("create Windows temporary",&temp,e)),
            }
        }
        let (mut f,temp)=created.ok_or_else(||named("create Windows temporary",&self.root,"temporary name retries exhausted"))?;
        let m=info(&f,&temp.0,false)?;
        if m.volume!=self.id.0{return Err(named("Windows blob containment",&temp.0,"different volume"));}
        f.write_all(bytes).and_then(|_|f.flush()).and_then(|_|f.sync_all()).map_err(|e|named("Windows blob write/sync",&temp.0,e))?;
        // Exclusive temp handle must close before rename.
        drop(f);
        self.check_root()?;
        #[cfg(feature="wal-test-barrier")]
        super::wal_blob_test_boundary("before_blob_publish");
        if let Err(move_error)=move_no_replace(&temp.0,&p){
            // Another writer may have won. Never replace; accept only an exact verified digest.
            match fs::symlink_metadata(&p){
                Ok(_)=>self.verify_stream(&p,&r.sha256,r.len,true)?,
                Err(_)=>return Err(named("publish Windows blob no-clobber",&p,move_error)),
            }
        }else{
            // Do not rely on rename or flush alone; verify actual destination bytes.
            self.verify_stream(&p,&r.sha256,r.len,true)?;
        }
        #[cfg(feature="wal-test-barrier")]
        super::wal_blob_test_boundary("after_blob_publish");
        drop(temp);
        // Windows process-kill contract only; no claimed directory fsync.
        Ok(r)
    }
    /// Caller has already verified complete replay and holds exclusive WAL writer lock.
    /// Only own directory, exact digest bytes or precise owned temporary patterns.
    pub fn cleanup_existing(wal:&Path,live:&BTreeSet<String>)->RezeResult<()>{
        let root=Self::root_path(wal)?;
        match fs::symlink_metadata(&root){
            Err(e) if e.kind()==io::ErrorKind::NotFound=>return Ok(()),
            Err(e)=>return Err(named("Windows blob cleanup",&root,e)),
            Ok(_)=>{},
        }
        let store=Self::open_root(root)?;
        for item in fs::read_dir(&store.root).map_err(|e|named("Windows blob cleanup",&store.root,e))?{
            let item=item.map_err(|e|named("Windows blob cleanup",&store.root,e))?;
            let name=item.file_name();let Some(name)=name.to_str() else{continue;};
            let digest=is_digest(name);
            if digest && live.contains(name){continue;}
            if !digest && !owned_temp(name){continue;}
            let p=item.path();
            let Ok((file,m))=store.open_file(&p,false) else{continue;};
            if m.links!=1{continue;}
            if digest && store.verify_stream(&p,name,m.len(),false).is_err(){continue;}
            // Stop holding file (no delete share) before removal. Caller-exclusive and trusted dir.
            drop(file);
            store.check_root()?;
            // Recheck path immediately before removal, again reject reparse/hardlinks.
            let Ok((file_now,current))=store.open_file(&p,false) else{continue;};
            if current.id()!=m.id()||current.links!=1||current.len()!=m.len(){continue;}
            drop(file_now);
            fs::remove_file(&p).map_err(|e|named("Windows blob cleanup remove",&p,e))?;
        }
        Ok(())
    }
}
fn owned_temp(name:&str)->bool{
    let Some(rest)=name.strip_prefix(".tmp-") else{return false;};
    let Some((pid,id))=rest.split_once('-') else{return false;};
    pid.parse::<u32>().is_ok() && id.parse::<u64>().is_ok() &&
        pid.bytes().all(|b|b.is_ascii_digit()) && id.bytes().all(|b|b.is_ascii_digit())
}
#[cfg(test)]
#[path="wal_blob_windows_tests.rs"]
mod tests;
