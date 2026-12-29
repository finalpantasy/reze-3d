//! Optional, content-addressed storage for intermediate bake results.
//! An unreadable page is a miss. Decoders decide whether a page is usable.
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub trait BakePages: Sync {
    fn read(&self, key: &[u8; 32]) -> Option<Vec<u8>>;
    fn write(&self, key: [u8; 32], data: &[u8]);
    fn reserve(&self, _bytes: usize) -> Option<Reservation<'_>> { Some(Reservation::default()) }
}

/// Hold space while a worker shades a page. Dropping an incomplete page
/// also releases its space. In-memory stores need no reservation.
#[derive(Default)]
pub struct Reservation<'a>(Option<(&'a AtomicU64, u64)>);

impl<'a> Reservation<'a> {
    pub fn take(held: &'a AtomicU64, bytes: u64, available: u64) -> Option<Self> {
        // Keep compatibility with compilers predating AtomicU64::try_update.
        #[allow(deprecated)]
        held.fetch_update(Relaxed, Relaxed, |n| n.checked_add(bytes).filter(|&v| v <= available)).ok()?;
        Some(Self(Some((held, bytes))))
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        if let Some((held, bytes)) = self.0 { held.fetch_sub(bytes, Relaxed); }
    }
}

/// Hash a versioned, fixed-layout sequence. Prefix variable-length fields
/// with their counts and encode numbers in little-endian order.
#[derive(Clone)]
pub struct PageKey(Sha256);

impl PageKey {
    pub fn new(domain: &[u8]) -> Self {
        Self(Sha256::new().chain_update((domain.len() as u64).to_le_bytes()).chain_update(domain))
    }
    pub fn add(&mut self, bytes: impl AsRef<[u8]>) {
        self.0.update(bytes);
    }
    pub fn finish(self) -> [u8; 32] {
        self.0.finalize().into()
    }
}
