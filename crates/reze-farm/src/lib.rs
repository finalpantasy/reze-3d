//! Pure-Rust TCP worker-pool with CAS + Salsa early-cutoff + speculative retry (Wave 5 Track 9).

pub mod bench;
pub mod cas;
pub mod coordinator;
pub mod dag;
pub mod protocol;
pub mod worker;

use reze_types::TextureFormat;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FarmStatus {
    pub ready: bool,
}

pub fn crate_ready() -> bool {
    let _ = TextureFormat::Png;
    let _ = serde_json::json!({ "ready": true });
    let _ = Sha256::new();
    true
}
