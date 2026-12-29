use reze_protocol::Request;
use reze_types::{RezeError, RezeResult};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const WAL_MAGIC: &[u8; 4] = b"RZW1";
pub const MAX_FRAME_LEN: usize = 64 * 1024 * 1024; // 64 MiB safety cap

pub fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
        }
    }
    !crc
}

#[derive(Debug)]
pub struct WalWriter {
    pub path: PathBuf,
    file: File,
    pub recovered_frames: usize,
    pub truncated_tail_bytes: u64,
    /// Where the bytes cut off the end of the log on opening were kept.
    pub dropped_tail: Option<PathBuf>,
    poisoned: bool,
    #[cfg(feature="wal-test-barrier")]
    append_attempts: usize,
    #[cfg(feature="wal-test-barrier")]
    successful_appends: usize,
}

impl WalWriter {
    pub fn open(path: impl Into<PathBuf>) -> RezeResult<Self> {
        let (writer, _) = Self::open_and_recover(path)?;
        Ok(writer)
    }

    pub fn open_and_recover(path: impl Into<PathBuf>) -> RezeResult<(Self, Vec<String>)> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| RezeError::io(e.to_string()))?;
            }
        }

        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .open(&path)
            .map_err(|e| RezeError::io(format!("failed opening WAL '{}': {e}", path.display())))?;

        // A failed append may truncate only its own tail; never admit another writer.
        file.try_lock().map_err(|e| RezeError::io(format!("WAL already locked or cannot take exclusive writer lock: {e}")))?;
        let total_len = file
            .metadata()
            .map_err(|e| RezeError::io(e.to_string()))?
            .len();
        file.seek(SeekFrom::Start(0))
            .map_err(|e| RezeError::io(e.to_string()))?;

        let mut buf = Vec::with_capacity(total_len as usize);
        file.read_to_end(&mut buf)
            .map_err(|e| RezeError::io(e.to_string()))?;

        let (frames, pos) = parse_wal_buffer(&buf).map_err(|e| unchanged(&path, e))?;

        let truncated_tail_bytes = total_len.saturating_sub(pos as u64);
        let mut dropped_tail = None;
        if truncated_tail_bytes > 0 {
            // Safe on disk before the log is made shorter.
            dropped_tail = Some(keep_dropped_tail(&path, pos, &buf[pos..]).map_err(|e| unchanged(&path, e))?);
            file.set_len(pos as u64)
                .map_err(|e| RezeError::io(format!("failed truncating torn WAL tail: {e}")))?;
            file.sync_all().map_err(|e| RezeError::io(e.to_string()))?;
        }
        file.seek(SeekFrom::End(0))
            .map_err(|e| RezeError::io(e.to_string()))?;

        let recovered_frames = frames.len();
        Ok((
            Self {
                path,
                file,
                recovered_frames,
                truncated_tail_bytes,
                dropped_tail,
                poisoned: false,
                #[cfg(feature="wal-test-barrier")]
                append_attempts: 0,
                #[cfg(feature="wal-test-barrier")]
                successful_appends: 0,
            },
            frames,
        ))
    }

    /// What opening the log cost, in words for a person or an agent. None when nothing was dropped.
    pub fn dropped_tail_note(&self) -> Option<String> {
        let kept = self.dropped_tail.as_ref()?;
        Some(format!(
            "the last change in WAL '{}' was unfinished or damaged and was dropped: {} bytes, kept in '{}'",
            self.path.display(), self.truncated_tail_bytes, kept.display()
        ))
    }

    /// A valid encoded frame is admitted before any scene mutation.
    pub fn validate_payload(json_payload:&str)->RezeResult<()> {
        if json_payload.is_empty() || json_payload.len() > MAX_FRAME_LEN {
            return Err(RezeError::io("WAL frame payload empty or exceeds 64 MiB"));
        }
        Ok(())
    }

    pub fn append_frame(&mut self, json_payload: &str) -> RezeResult<()> {
        Self::validate_payload(json_payload)?;
        if self.poisoned {return Err(RezeError::io("WAL writer poisoned after failed tail rollback; close and recover"));}
        #[cfg(feature="wal-test-barrier")]
        let inject = {
            self.append_attempts += 1;
            std::env::var("REZE_WAL_TEST_FAIL_APPEND_N").ok().and_then(|v|v.parse::<usize>().ok())==Some(self.append_attempts)
        };
        #[cfg(not(feature="wal-test-barrier"))]
        let inject = false;
        let result=self.append_frame_inner(json_payload,inject);
        #[cfg(feature="wal-test-barrier")]
        if result.is_ok(){self.successful_appends+=1;}
        result
    }

    #[cfg(feature="wal-test-barrier")]
    pub fn successful_appends(&self)->usize{self.successful_appends}

    fn append_frame_inner(&mut self,json_payload:&str,inject:bool)->RezeResult<()> {
        Self::validate_payload(json_payload)?;
        if self.poisoned {return Err(RezeError::io("WAL writer poisoned after failed tail rollback; close and recover"));}
        let bytes=json_payload.as_bytes();
        let len=bytes.len() as u32;
        let crc=crc32_ieee(bytes);
        let mut frame=Vec::new();
        frame.try_reserve_exact(12+bytes.len()).map_err(|_|RezeError::io("WAL frame allocation failed"))?;
        frame.extend_from_slice(WAL_MAGIC);
        frame.extend_from_slice(&len.to_le_bytes());
        frame.extend_from_slice(&crc.to_le_bytes());
        frame.extend_from_slice(bytes);
        let start=self.file.seek(SeekFrom::End(0)).map_err(|e|RezeError::io(format!("WAL seek failed: {e}")))?;
        let attempt=(||->io::Result<()>{
            if inject {
                self.file.write_all(&frame[..frame.len()/2])?;
                return Err(io::Error::other("injected WAL partial-write failure"));
            }
            self.file.write_all(&frame)?;
            self.file.flush()?;
            self.file.sync_data()?;
            Ok(())
        })();
        if let Err(e)=attempt {
            // Roll back the exclusive writer's appended tail and durably sync
            // the truncation. An uncertain rollback poisons this writer.
            let rollback=(||->io::Result<()>{
                self.file.set_len(start)?;
                self.file.seek(SeekFrom::Start(start))?;
                self.file.flush()?;
                self.file.sync_data()?;
                Ok(())
            })();
            if let Err(r)=rollback {
                self.poisoned=true;
                return Err(RezeError::io(format!("WAL append failed: {e}; tail rollback failed: {r}; outcome uncertain, writer poisoned, close and recover")));
            }
            return Err(RezeError::io(format!("WAL append failed: {e}; original tail restored and synced")));
        }
        Ok(())
    }

    pub fn is_mutating_op(req: &Request) -> bool {
        !matches!(
            req,
            Request::Ping
                | Request::Stats
                | Request::BeginBatch
                | Request::Rollback
                | Request::Inspect { .. }
                | Request::InspectEx { .. }
                | Request::ExportGlb { .. }
                | Request::ExportLodChain { .. }
                | Request::SaveScene { .. }
                | Request::BudgetAudit { .. }
                | Request::RenderPreview { .. }
                | Request::QueryBbox { .. }
                | Request::QueryClearance { .. }
                | Request::QueryRaycast { .. }
                | Request::InspectPart { .. }
                | Request::DiffScene { .. }
                | Request::Shutdown
                | Request::CreateMeshEx {
                    validate_only: true,
                    ..
                }
                | Request::CreateMeshUpsert {
                    validate_only: true,
                    ..
                }
                | Request::BatchEx {
                    validate_only: true,
                    ..
                }
        )
    }
}

/// Encode the final stored JSON frame with a checked bound, without allocating
/// an unbounded String. A smaller limit is useful for exercising boundary cases.
pub fn encode_frame_bounded<T:serde::Serialize>(value:&T,max_bytes:usize)->RezeResult<String>{
    struct Limited { bytes:Vec<u8>, max:usize }
    impl Write for Limited {
        fn write(&mut self,b:&[u8])->io::Result<usize>{
            if self.bytes.len().checked_add(b.len()).is_none_or(|n|n>self.max){return Err(io::Error::other("WAL frame payload exceeds configured bound"));}
            self.bytes.try_reserve(b.len()).map_err(|_|io::Error::other("WAL frame allocation failed"))?;
            self.bytes.extend_from_slice(b);Ok(b.len())
        }
        fn flush(&mut self)->io::Result<()>{Ok(())}
    }
    let mut w=Limited{bytes:Vec::new(),max:max_bytes.min(MAX_FRAME_LEN)};
    serde_json::to_writer(&mut w,value).map_err(|e|RezeError::io(format!("WAL frame encode failed: {e}")))?;
    if w.bytes.is_empty(){return Err(RezeError::io("WAL frame is empty"));}
    String::from_utf8(w.bytes).map_err(|e|RezeError::io(format!("WAL JSON encoding failed: {e}")))
}

/// Conservative ambiguity check: a complete valid later JSON frame cannot
/// appear verbatim inside an interrupted JSON append (binary length header).
/// Bound checksum work by the tail size; excess candidates are also ambiguous.
fn has_suspicious_later_frame(tail: &[u8]) -> bool {
    let mut budget = tail.len();
    for (offset, magic) in tail.windows(WAL_MAGIC.len()).enumerate().skip(1) {
        if magic != WAL_MAGIC {
            continue;
        }
        let candidate = &tail[offset..];
        if candidate.len() < 12 {
            continue;
        }
        let len = u32::from_le_bytes(candidate[4..8].try_into().unwrap()) as usize;
        if len == 0 || len > MAX_FRAME_LEN || len > candidate.len() - 12 {
            continue;
        }
        let Some(remaining) = budget.checked_sub(len) else {
            return true;
        };
        budget = remaining;
        let expected_crc = u32::from_le_bytes(candidate[8..12].try_into().unwrap());
        let payload = &candidate[12..12+len];
        if crc32_ieee(payload) == expected_crc
            && serde_json::from_slice::<serde_json::Value>(payload).is_ok()
        {
            return true;
        }
    }
    false
}

/// Distinguish an append prefix cut short by EOF from detected corruption.
/// RZW1 does not authenticate the header: an in-range corrupted length that
/// extends past EOF is intrinsically indistinguishable from a torn append.
fn parse_wal_buffer(buf: &[u8]) -> RezeResult<(Vec<String>, usize)> {
    let mut frames = Vec::new();
    let mut pos = 0usize;
    while pos < buf.len() {
        let tail = &buf[pos..];
        let corrupt = |reason: &str| {
            RezeError::io(format!(
                "WAL corruption at byte {pos} (frame {}): {reason}; refusing recovery",
                frames.len() + 1
            ))
        };
        // Space given to a last append whose bytes never reached the disk.
        if tail.iter().all(|b| *b == 0) {
            break;
        }
        let magic_len = tail.len().min(WAL_MAGIC.len());
        if tail[..magic_len] != WAL_MAGIC[..magic_len] {
            return Err(corrupt("bad magic"));
        }
        if tail.len() < 8 {
            // EOF before the complete length field: valid append prefix.
            break;
        }
        let len = u32::from_le_bytes(tail[4..8].try_into().unwrap()) as usize;
        if len == 0 || len > MAX_FRAME_LEN {
            return Err(corrupt("invalid frame length"));
        }
        let frame_len = 12usize.checked_add(len)
            .ok_or_else(|| corrupt("frame length overflow"))?;
        if tail.len() < frame_len {
            // EOF in CRC field or payload: no complete frame to validate.
            // Do not truncate an apparent tail containing a later valid frame.
            if has_suspicious_later_frame(tail) {
                return Err(corrupt("ambiguous incomplete frame length with later frame evidence"));
            }
            break;
        }
        let expected_crc = u32::from_le_bytes(tail[8..12].try_into().unwrap());
        let payload = &tail[12..frame_len];
        if crc32_ieee(payload) != expected_crc {
            // The last record, up to the very end of the file: an append cut short by a crash, as only part of it was written.
            if frame_len == tail.len() {
                break;
            }
            return Err(corrupt("CRC mismatch in complete frame"));
        }
        let text = std::str::from_utf8(payload)
            .map_err(|_| corrupt("invalid UTF-8 in complete frame"))?;
        frames.push(text.to_string());
        pos += frame_len;
    }
    Ok((frames, pos))
}

fn dropped_prefix(wal: &Path) -> std::ffi::OsString {
    let mut name = wal.file_name().unwrap_or_default().to_os_string();
    name.push(".dropped-");
    name
}

/// Copy the bytes about to be cut to `<log>.dropped-<position>-<checksum>`. The same bytes
/// get the same name, so opening again after a crash here cannot pile up copies.
fn keep_dropped_tail(wal: &Path, pos: usize, tail: &[u8]) -> RezeResult<PathBuf> {
    let mut name = dropped_prefix(wal);
    name.push(format!("{pos}-{:08x}", crc32_ieee(tail)));
    let kept = wal.with_file_name(&name);
    name.push(".tmp");
    let temp = wal.with_file_name(name);
    let write = || -> io::Result<()> {
        let mut f = File::create(&temp)?;
        f.write_all(tail)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&temp, &kept)
    };
    write().map_err(|e| {
        let _ = fs::remove_file(&temp);
        RezeError::io(format!("cannot keep the {} damaged bytes at its end in '{}': {e}", tail.len(), kept.display()))
    })?;
    Ok(kept)
}

/// True while a dropped end of this log is still beside it.
pub fn has_dropped_tail(wal: &Path) -> RezeResult<bool> {
    let prefix = dropped_prefix(wal);
    let prefix = prefix.to_string_lossy();
    let parent = wal.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    for entry in fs::read_dir(parent).map_err(|e| RezeError::io(e.to_string()))? {
        let entry = entry.map_err(|e| RezeError::io(e.to_string()))?;
        if entry.file_name().to_string_lossy().starts_with(&*prefix) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn unchanged(path: &Path, e: RezeError) -> RezeError {
    RezeError::io(format!("WAL '{}': {}. Nothing was changed; restore a copy, or move the file away to start a new log", path.display(), e.message))
}

pub fn read_wal_frames(path: &Path) -> RezeResult<(Vec<String>, u64)> {
    let buf = fs::read(path)
        .map_err(|e| RezeError::io(format!("failed reading WAL '{}': {e}", path.display())))?;
    let total_len = buf.len() as u64;
    let (frames, pos) = parse_wal_buffer(&buf).map_err(|e| unchanged(path, e))?;
    let truncated_tail_bytes = total_len.saturating_sub(pos as u64);
    Ok((frames, truncated_tail_bytes))
}


#[cfg(test)]
mod transaction_tests {
    use super::*;
    /// The log through its writer's own handle: the lock keeps every other handle out on Windows, reads included.
    fn held(w: &mut WalWriter) -> Vec<u8> {
        let mut bytes = Vec::new();
        w.file.seek(SeekFrom::Start(0)).unwrap();
        w.file.read_to_end(&mut bytes).unwrap();
        bytes
    }
    #[test]
    fn partial_append_rollback_and_exclusive_writer() {
        let d=std::env::temp_dir().join(format!("reze-wal-atomic-{}",std::process::id()));
        let _=fs::remove_dir_all(&d);fs::create_dir_all(&d).unwrap();let p=d.join("a.wal");
        let mut w=WalWriter::open(&p).unwrap();w.append_frame(r#"{"op":"one"}"#).unwrap();
        let before=held(&mut w);
        assert!(WalWriter::open(&p).err().unwrap().message.contains("exclusive writer lock"));
        assert_eq!(parse_wal_buffer(&before).unwrap().0,vec![r#"{"op":"one"}"#]);
        assert!(w.append_frame_inner(r#"{"op":"two"}"#,true).unwrap_err().message.contains("tail restored"));
        assert_eq!(held(&mut w),before);
        w.append_frame(r#"{"op":"three"}"#).unwrap();drop(w);
        assert!(fs::read(&p).unwrap().starts_with(&before));
        assert_eq!(read_wal_frames(&p).unwrap().0,vec![r#"{"op":"one"}"#,r#"{"op":"three"}"#]);
        let (w,frames)=WalWriter::open_and_recover(&p).unwrap();
        assert_eq!(frames,vec![r#"{"op":"one"}"#,r#"{"op":"three"}"#]);assert_eq!(w.truncated_tail_bytes,0);drop(w);let _=fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod recovery_integrity_tests {
    use super::*;
    fn frame(payload: &[u8]) -> Vec<u8> {
        let mut f = WAL_MAGIC.to_vec();
        f.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        f.extend_from_slice(&crc32_ieee(payload).to_le_bytes());
        f.extend_from_slice(payload);
        f
    }
    fn test_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("reze-wal-integrity-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir.join("model.wal")
    }
    #[test]
    fn complete_corruption_refused_preserving_later_frames_and_sidecars() {
        let p = test_path("corrupt");
        let first = frame(br#"{"op":"first"}"#);
        let middle = frame(br#"{"op":"middle"}"#);
        let later = frame(br#"{"op":"later"}"#);
        let sidecar = p.with_extension("wal.blobs");
        fs::create_dir_all(&sidecar).unwrap();
        let blob = sidecar.join("preserved");
        fs::write(&blob,b"later frame blob").unwrap();
        let mut cases = Vec::new();
        let mut bad = middle.clone(); bad[0] ^= 1; cases.push(("magic",bad));
        let mut bad = middle.clone(); bad[4..8].copy_from_slice(&0u32.to_le_bytes()); cases.push(("length",bad));
        let mut bad = middle.clone(); bad[4..8].copy_from_slice(&((MAX_FRAME_LEN+1) as u32).to_le_bytes()); cases.push(("length",bad));
        let mut bad = middle.clone(); bad[8] ^= 1; cases.push(("CRC",bad));
        cases.push(("UTF-8",frame(&[0xff])));
        let mut bad = middle.clone();
        bad[4..8].copy_from_slice(&1024u32.to_le_bytes());
        cases.push(("later frame evidence",bad));
        for (reason,bad) in cases {
            let original = [first.as_slice(),bad.as_slice(),later.as_slice()].concat();
            fs::write(&p,&original).unwrap();
            let read = read_wal_frames(&p).unwrap_err().message;
            assert!(read.contains(reason),"{read}");
            let open = WalWriter::open_and_recover(&p).unwrap_err().message;
            assert!(open.contains(reason),"{open}");
            assert_eq!(fs::read(&p).unwrap(),original);
            assert_eq!(fs::read(&blob).unwrap(),b"later frame blob");
        }
        fs::remove_dir_all(p.parent().unwrap()).unwrap();
    }
    #[test]
    fn only_valid_incomplete_frame_prefixes_truncate() {
        let p = test_path("prefix");
        let first = frame(br#"{"op":"first"}"#);
        let next = frame(br#"{"op":"next"}"#);
        for n in 0..next.len() {
            let original = [first.as_slice(),&next[..n]].concat();
            fs::write(&p,&original).unwrap();
            let (read,torn) = read_wal_frames(&p).unwrap();
            assert_eq!(read,vec![r#"{"op":"first"}"#]);
            assert_eq!(torn,n as u64);
            assert_eq!(fs::read(&p).unwrap(),original);
            let (writer,recovered) = WalWriter::open_and_recover(&p).unwrap();
            assert_eq!(recovered,read);
            assert_eq!(writer.truncated_tail_bytes,n as u64);
            drop(writer);
            assert_eq!(fs::read(&p).unwrap(),first);
        }
        for bad in [b"Q".as_slice(),b"RZW0",b"RZW1\x00\x00\x00\x00",b"RZW1\xff\xff\xff\xff"] {
            let original = [first.as_slice(),bad].concat();
            fs::write(&p,&original).unwrap();
            assert!(read_wal_frames(&p).is_err());
            assert!(WalWriter::open_and_recover(&p).is_err());
            assert_eq!(fs::read(&p).unwrap(),original);
        }
        fs::remove_dir_all(p.parent().unwrap()).unwrap();
    }
}
