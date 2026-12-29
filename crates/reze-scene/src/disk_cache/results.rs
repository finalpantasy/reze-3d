//! Content-addressed results in the active script's pack. The same engine stamp,
//! checksum, locking, cross-script reads and eviction apply as for source maps.
use super::{current, mesh_bytes, mesh_from, DiskCache, Kept, Key};
use reze_types::{GeneratedTextureMaps, MeshData};
use serde::{de::DeserializeOwned, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub struct Fingerprint {
    cache: Arc<DiskCache>,
    hash: Sha256,
}

impl Fingerprint {
    pub fn new(domain: &'static str) -> Option<Self> {
        let mut this = Self {
            cache: current()?,
            hash: Sha256::new(),
        };
        this.bytes(domain.as_bytes());
        Some(this)
    }

    pub fn bytes(&mut self, bytes: &[u8]) {
        self.hash.update((bytes.len() as u64).to_le_bytes());
        self.hash.update(bytes);
    }

    pub fn json(&mut self, value: &impl Serialize) -> Option<()> {
        self.bytes(&serde_json::to_vec(value).ok()?);
        Some(())
    }

    pub fn mesh(&mut self, mesh: &MeshData) -> Option<()> {
        self.bytes(&mesh_bytes(mesh, &[])?);
        Some(())
    }

    pub fn finish(self) -> Record {
        Record {
            cache: self.cache,
            key: self.hash.finalize().into(),
        }
    }
}

pub struct Record {
    cache: Arc<DiskCache>,
    key: Key,
}

impl Record {
    pub fn read<T: DeserializeOwned>(&self) -> Option<T> {
        serde_json::from_slice(&self.cache.read(&self.key)?).ok()
    }

    pub fn write(&self, value: &impl Serialize) {
        if let Ok(bytes) = serde_json::to_vec(value) {
            self.cache.write(self.key, &bytes);
        }
    }

    // Store binary payloads separately. A missing or damaged piece invalidates
    // the entire result, without requiring a second copy of all the images.
    fn part(&self, kind: &[u8], index: usize) -> Key {
        Sha256::new()
            .chain_update(self.key)
            .chain_update(kind)
            .chain_update((index as u64).to_le_bytes())
            .finalize()
            .into()
    }

    pub fn read_mesh(&self, index: usize) -> Option<MeshData> {
        Some(mesh_from(&self.cache.read(&self.part(b"mesh", index))?)?.0)
    }

    pub fn write_mesh(&self, index: usize, mesh: &MeshData) -> Option<()> {
        let bytes = mesh_bytes(mesh, &[])?;
        (self.cache.write(self.part(b"mesh", index), &bytes) == Kept::Yes).then_some(())
    }

    pub fn read_maps(&self, index: usize) -> Option<GeneratedTextureMaps> {
        self.cache.maps(&self.part(b"maps", index))
    }

    pub fn write_maps(&self, index: usize, maps: &GeneratedTextureMaps) -> Option<()> {
        (self.cache.keep_maps(self.part(b"maps", index), maps) == Kept::Yes).then_some(())
    }
}
