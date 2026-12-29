//! Live file-watcher -> Cranelift compile -> shadow-copy reload -> 101k-tri deform -> CPU PBR PNG frame (Wave 5 Track 9).

pub mod bench;
pub mod compiler;
pub mod pipeline;
pub mod salsa;
pub mod watcher;

use reze_types::TextureFormat;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchStatus {
    pub ready: bool,
    pub watcher_backend: String,
}

pub fn crate_ready() -> bool {
    let _ = TextureFormat::Png;
    let _ = serde_json::json!({ "ready": true });
    let _ = Sha256::new();
    true
}
