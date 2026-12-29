use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::RwLock;

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

#[derive(Debug, Clone, Default)]
pub struct CasStats {
    pub blob_count: usize,
    pub total_bytes: u64,
}

/// Thread-safe in-memory Content-Addressed Storage (keyed by SHA-256 hex).
#[derive(Debug, Default)]
pub struct CasStore {
    blobs: RwLock<HashMap<String, Vec<u8>>>,
}

impl CasStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn put(&self, bytes: Vec<u8>) -> (String, bool) {
        let hash = sha256_hex(&bytes);
        let mut guard = self.blobs.write().expect("cas write lock");
        if guard.contains_key(&hash) {
            (hash, false)
        } else {
            guard.insert(hash.clone(), bytes);
            (hash, true)
        }
    }

    pub fn put_with_expected_hash(&self, expected_hash: &str, bytes: Vec<u8>) -> Result<bool, String> {
        let actual = sha256_hex(&bytes);
        if actual != expected_hash {
            return Err(format!(
                "CAS hash mismatch: expected {expected_hash}, got {actual}"
            ));
        }
        let mut guard = self.blobs.write().expect("cas write lock");
        if guard.contains_key(expected_hash) {
            Ok(false)
        } else {
            guard.insert(expected_hash.to_string(), bytes);
            Ok(true)
        }
    }

    pub fn get(&self, hash: &str) -> Option<Vec<u8>> {
        let guard = self.blobs.read().expect("cas read lock");
        guard.get(hash).cloned()
    }

    pub fn contains(&self, hash: &str) -> bool {
        let guard = self.blobs.read().expect("cas read lock");
        guard.contains_key(hash)
    }

    pub fn stats(&self) -> CasStats {
        let guard = self.blobs.read().expect("cas read lock");
        let total_bytes = guard.values().map(|v| v.len() as u64).sum();
        CasStats {
            blob_count: guard.len(),
            total_bytes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cas_put_get_dedup_and_rejects_corrupt_hash() {
        let cas = CasStore::new();
        let data = b"hello-reze-cas".to_vec();
        let (h1, is_new1) = cas.put(data.clone());
        assert!(is_new1);
        let (h2, is_new2) = cas.put(data.clone());
        assert!(!is_new2);
        assert_eq!(h1, h2);
        assert_eq!(cas.get(&h1).as_deref(), Some(data.as_slice()));
        assert!(cas.put_with_expected_hash("0000", b"bad".to_vec()).is_err());
        assert_eq!(cas.stats().blob_count, 1);
    }
}
