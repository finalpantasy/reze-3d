use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::net::TcpStream;

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MsgType {
    Hello = 1,
    Welcome = 2,
    AssignTask = 3,
    RequestBlob = 4,
    BlobData = 5,
    CheckOutputBlob = 6,
    OutputBlobAck = 7,
    TaskOutputBlob = 8,
    TaskFailed = 9,
    Shutdown = 10,
}

impl MsgType {
    pub fn from_u8(v: u8) -> io::Result<Self> {
        match v {
            1 => Ok(Self::Hello),
            2 => Ok(Self::Welcome),
            3 => Ok(Self::AssignTask),
            4 => Ok(Self::RequestBlob),
            5 => Ok(Self::BlobData),
            6 => Ok(Self::CheckOutputBlob),
            7 => Ok(Self::OutputBlobAck),
            8 => Ok(Self::TaskOutputBlob),
            9 => Ok(Self::TaskFailed),
            10 => Ok(Self::Shutdown),
            other => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unknown wire msg_type {other}"),
            )),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloMsg {
    pub worker_id: usize,
    pub pid: u32,
    #[serde(default)]
    pub qa_contract_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WelcomeMsg {
    pub worker_id: usize,
    #[serde(default)]
    pub qa_contract_version: Option<String>,
}

pub(crate) fn require_qa_contract(version: Option<&str>) -> Result<(), String> {
    if version == Some(reze_qa::QA_CONTRACT_VERSION) {
        Ok(())
    } else {
        Err(format!("incompatible worker QA contract: {:?}; expected {}", version, reze_qa::QA_CONTRACT_VERSION))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputBlobSpec {
    pub role: String,
    pub hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssignTaskMsg {
    pub task_id: usize,
    pub task_key: String,
    pub attempt: u32,
    pub kind: String,
    pub params_json: String,
    pub input_blobs: Vec<InputBlobSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestBlobMsg {
    pub hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlobDataMsg {
    pub hash: String,
    pub found: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckOutputBlobMsg {
    pub task_id: usize,
    pub attempt: u32,
    pub output_hash: String,
    pub semantic_digest: String,
    pub output_len: u64,
    pub compute_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OutputBlobAckMsg {
    pub need_blob: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskOutputBlobMsg {
    pub task_id: usize,
    pub attempt: u32,
    pub output_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskFailedMsg {
    pub task_id: usize,
    pub attempt: u32,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShutdownMsg {
    pub reason: String,
}

/// Writes a length-prefixed frame: `[u32 total_len][u8 msg_type][u32 json_len][json][blob]`.
/// Returns total wire bytes written.
pub fn write_frame<T: Serialize>(
    stream: &mut TcpStream,
    msg_type: MsgType,
    header: &T,
    blob: &[u8],
) -> io::Result<u64> {
    let json_bytes = serde_json::to_vec(header)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    let json_len = json_bytes.len() as u32;
    let total_len = (1 + 4 + json_bytes.len() + blob.len()) as u32;

    let mut prefix = [0u8; 9];
    prefix[0..4].copy_from_slice(&total_len.to_le_bytes());
    prefix[4] = msg_type as u8;
    prefix[5..9].copy_from_slice(&json_len.to_le_bytes());

    stream.write_all(&prefix)?;
    stream.write_all(&json_bytes)?;
    if !blob.is_empty() {
        stream.write_all(blob)?;
    }
    stream.flush()?;
    Ok(4 + total_len as u64)
}

/// Reads a length-prefixed frame and returns `(msg_type, json_bytes, blob_bytes, wire_bytes)`.
pub fn read_frame(stream: &mut impl Read) -> io::Result<(MsgType, Vec<u8>, Vec<u8>, u64)> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf)?;
    let total_len = u32::from_le_bytes(len_buf) as usize;
    if total_len < 5 || total_len > 256 * 1024 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid frame length {total_len}"),
        ));
    }
    let mut payload = vec![0u8; total_len];
    stream.read_exact(&mut payload)?;

    let msg_type = MsgType::from_u8(payload[0])?;
    let json_len = u32::from_le_bytes([payload[1], payload[2], payload[3], payload[4]]) as usize;
    if 5 + json_len > total_len {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "json_len exceeds frame payload",
        ));
    }
    let json_bytes = payload[5..5 + json_len].to_vec();
    let blob_bytes = payload[5 + json_len..].to_vec();
    Ok((msg_type, json_bytes, blob_bytes, 4 + total_len as u64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn tcp_binary_frame_roundtrips_json_and_raw_blob() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let (mt, jb, blob, wire_n) = read_frame(&mut s).unwrap();
            assert_eq!(mt, MsgType::BlobData);
            let hdr: BlobDataMsg = serde_json::from_slice(&jb).unwrap();
            assert_eq!(hdr.hash, "abc123");
            assert!(hdr.found);
            assert_eq!(blob, vec![1u8, 2, 3, 4, 5]);
            assert!(wire_n > 10);
        });
        let mut client = TcpStream::connect(addr).unwrap();
        let hdr = BlobDataMsg {
            hash: "abc123".to_string(),
            found: true,
        };
        let written = write_frame(&mut client, MsgType::BlobData, &hdr, &[1u8, 2, 3, 4, 5]).unwrap();
        assert!(written > 10);
        handle.join().unwrap();
    }
}

#[cfg(test)]
mod epoch_tests {
    use super::*;
    use std::{net::TcpListener, thread};
    #[test]
    fn legacy_hello_is_readable_but_not_current() {
        let old: HelloMsg = serde_json::from_str(r#"{"worker_id":0,"pid":77}"#).unwrap();
        assert!(require_qa_contract(old.qa_contract_version.as_deref()).is_err());
        assert_eq!(reze_qa::QA_CONTRACT_VERSION,"0.1.3");
        assert!(require_qa_contract(Some("obsolete")).is_err());
        let prior:HelloMsg=serde_json::from_str(r#"{"worker_id":0,"pid":77,"qa_contract_version":"0.1.1"}"#).unwrap();
        assert!(require_qa_contract(prior.qa_contract_version.as_deref()).is_err());
        assert!(require_qa_contract(Some(reze_qa::QA_CONTRACT_VERSION)).is_ok());
    }
    #[test]
    fn real_worker_refuses_old_or_wrong_welcome() {
        for version in [None, Some("obsolete".to_owned()), Some("0.1.1".to_owned()), Some(reze_qa::QA_CONTRACT_VERSION.to_owned())] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap().to_string();
            let worker = thread::spawn(move || crate::worker::run_worker_daemon(&addr, 0));
            let (mut s, _) = listener.accept().unwrap();
            let (mt, jb, _, _) = read_frame(&mut s).unwrap();
            assert_eq!(mt, MsgType::Hello);
            let h: HelloMsg = serde_json::from_slice(&jb).unwrap();
            assert!(require_qa_contract(h.qa_contract_version.as_deref()).is_ok());
            let accepted = version.as_deref() == Some(reze_qa::QA_CONTRACT_VERSION);
            let wire = if let Some(v) = version { serde_json::json!({"worker_id":0,"qa_contract_version":v}) } else { serde_json::json!({"worker_id":0}) };
            write_frame(&mut s, MsgType::Welcome, &wire, &[]).unwrap();
            if accepted { write_frame(&mut s, MsgType::Shutdown, &ShutdownMsg { reason: "test".into() }, &[]).unwrap(); }
            drop(s);
            let res = worker.join().unwrap();
            if accepted { assert!(res.is_ok()); } else { assert!(res.unwrap_err().contains("incompatible worker QA contract")); }
        }
    }
}
