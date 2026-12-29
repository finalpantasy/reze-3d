//! Reuse the costly surface search and the 40 visibility rays. Keep the
//! two barycentric weights at their original precision. UVs, tangents,
//! pigment and source images are all sampled again from the current model.
use super::{Mesh, MeshData};
use reze_tex::pages::{BakePages, PageKey, Reservation};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

pub(super) const RAYS: u32 = 40;
const STRIDE: usize = 4 + 2 * 8 + 1;

fn geometry(key: &mut PageKey, mesh: &MeshData) {
    for a in [&mesh.positions, &mesh.normals] {
        key.add((a.len() as u64).to_le_bytes());
        for x in a.iter().flatten() { key.add(x.to_le_bytes()); }
    }
    key.add((mesh.indices.len() as u64).to_le_bytes());
    for x in mesh.indices.iter().flatten() { key.add(x.to_le_bytes()); }
}

pub(super) fn high(meshes: &[&Mesh], cage: f64) -> PageKey {
    let mut key = PageKey::new(b"atlas-projection-1");
    key.add(cage.to_le_bytes());
    key.add(reach(cage).to_le_bytes());
    key.add(RAYS.to_le_bytes());
    key.add((meshes.len() as u64).to_le_bytes());
    for mesh in meshes { geometry(&mut key, &mesh.data); }
    key
}

pub(super) fn reach(cage: f64) -> f64 { (cage * 4.0).clamp(0.05, 0.3) }

pub(super) fn low(high: &PageKey, mesh: &MeshData) -> PageKey {
    // Even a vertex outside the chart can change soft normals and hard edges.
    let mut key = high.clone();
    geometry(&mut key, mesh);
    key
}

pub(super) fn chart(low: &PageKey, size: u32, w: usize, h: usize, corners: &[[u32; 3]]) -> PageKey {
    let mut key = low.clone();
    for v in [size as usize, w, h, corners.len()] { key.add((v as u64).to_le_bytes()); }
    for v in corners.iter().flatten() { key.add(v.to_le_bytes()); }
    key
}

#[derive(Clone, Copy)]
pub(super) struct Surface {
    pub tri: u32,
    pub u: f64,
    pub v: f64,
    pub blocked: u8,
}

impl Surface {
    pub fn weights(self) -> [f64; 3] { [1.0 - self.u - self.v, self.u, self.v] }

    fn decode(bytes: &[u8]) -> Option<Self> {
        Some(Self {
            tri: u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?),
            u: f64::from_le_bytes(bytes.get(4..12)?.try_into().ok()?),
            v: f64::from_le_bytes(bytes.get(12..20)?.try_into().ok()?),
            blocked: *bytes.get(20)?,
        })
    }

    fn valid(self, triangles: usize) -> bool {
        (self.tri as usize) < triangles && u32::from(self.blocked) <= RAYS
            && self.weights().iter().all(|x| (-1e-6..=1.000001).contains(x))
    }
}

#[derive(Default)]
pub(super) struct Counts {
    pub eligible: AtomicUsize,
    pub reused: AtomicUsize,
}

#[derive(Default)]
pub(super) enum Page<'a> {
    #[default]
    Off,
    Read(std::vec::IntoIter<Surface>),
    Write { store: &'a dyn BakePages, key: [u8; 32], data: Vec<u8>, expected: usize, _space: Reservation<'a> },
}

impl<'a> Page<'a> {
    pub fn open(store: &'a dyn BakePages, chart: &PageKey, first: usize, count: usize, triangles: usize, counts: &Counts) -> Self {
        if count == 0 { return Self::Off; }
        let mut key = chart.clone();
        key.add((first as u64).to_le_bytes());
        key.add((count as u64).to_le_bytes());
        let key = key.finish();
        let expected = count * STRIDE;
        counts.eligible.fetch_add(count, Relaxed);
        if let Some(data) = store.read(&key).filter(|data| data.len() == expected) {
            let decoded: Option<Vec<_>> = data.chunks_exact(STRIDE)
                .map(|b| Surface::decode(b).filter(|p| p.valid(triangles))).collect();
            if let Some(points) = decoded {
                counts.reused.fetch_add(count, Relaxed);
                return Self::Read(points.into_iter());
            }
        }
        let Some(_space) = store.reserve(expected) else { return Self::Off };
        let mut data = Vec::new();
        if data.try_reserve_exact(expected).is_err() { return Self::Off; }
        Self::Write { store, key, data, expected, _space }
    }

    pub fn next(&mut self) -> Option<Surface> {
        if let Self::Read(iter) = self { return iter.next(); }
        None
    }

    pub fn record(&mut self, point: Surface) {
        if let Self::Write { data, .. } = self {
            data.extend_from_slice(&point.tri.to_le_bytes());
            data.extend_from_slice(&point.u.to_le_bytes());
            data.extend_from_slice(&point.v.to_le_bytes());
            data.push(point.blocked);
        }
    }

    pub fn finish(self) {
        if let Self::Write { store, key, data, expected, _space } = self {
            // A point with no projection cannot be reused.
            if data.len() == expected { store.write(key, &data); }
        }
    }
}
