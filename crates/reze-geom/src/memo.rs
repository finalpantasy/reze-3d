//! Remembers finished shapes between runs. Off until a store is set; `reze make` sets one that
//! keeps them on disk, so changing one number rebuilds only the shapes that contain it.

use reze_ops::GeomOp;
use reze_types::{MeshData, RezeResult};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

pub type Key = [u8; 32];

pub trait Store: Send + Sync {
    /// Names a recipe by its content; None leaves it out of the store.
    fn key(&self, op: &GeomOp) -> Option<Key>;
    fn get(&self, key: &Key) -> Option<(MeshData, Vec<String>)>;
    /// `took`: the time it cost to make.
    fn put(&self, key: Key, mesh: &MeshData, notes: &[String], took: Duration);
}

static STORE: RwLock<Option<Arc<dyn Store>>> = RwLock::new(None);

pub fn set_store(store: Option<Arc<dyn Store>>) {
    *STORE.write().unwrap_or_else(|e| e.into_inner()) = store;
}

/// Shapes that are quicker to make, copy or join than to look up.
fn quick(op: &GeomOp) -> bool {
    matches!(
        op,
        GeomOp::Box { .. }
            | GeomOp::Cylinder { .. }
            | GeomOp::Cone { .. }
            | GeomOp::Sphere { .. }
            | GeomOp::Torus { .. }
            | GeomOp::Merge { .. }
            | GeomOp::Placed { .. }
            | GeomOp::Transform { .. }
            | GeomOp::Mirror { .. }
            | GeomOp::RawMesh { .. }
    )
}

pub(crate) fn through(
    op: &GeomOp,
    warnings: &mut Vec<String>,
    make: fn(&GeomOp, &mut Vec<String>) -> RezeResult<MeshData>,
) -> RezeResult<MeshData> {
    if quick(op) {
        return make(op, warnings);
    }
    let store = STORE.read().unwrap_or_else(|e| e.into_inner()).clone();
    let Some((store, key)) = store.and_then(|s| s.key(op).map(|k| (s, k))) else {
        return make(op, warnings);
    };
    if let Some((mesh, notes)) = store.get(&key) {
        warnings.extend(notes);
        return Ok(mesh);
    }
    let start = Instant::now();
    let mut notes = Vec::new();
    let mesh = make(op, &mut notes)?;
    store.put(key, &mesh, &notes, start.elapsed());
    warnings.append(&mut notes);
    Ok(mesh)
}

fn stored(op: &GeomOp) -> Option<(Arc<dyn Store>, Key)> {
    let store = STORE.read().unwrap_or_else(|e| e.into_inner()).clone()?;
    let key = store.key(op)?;
    Some((store, key))
}

/// The shape and its warnings, when it was made before.
pub(crate) fn recall(op: &GeomOp) -> Option<(MeshData, Vec<String>)> {
    let (store, key) = stored(op)?;
    store.get(&key)
}

/// Remembers a shape that was made without [`through`].
pub(crate) fn keep(op: &GeomOp, mesh: &MeshData, notes: &[String], took: Duration) {
    if let Some((store, key)) = stored(op) {
        store.put(key, mesh, notes, took);
    }
}
