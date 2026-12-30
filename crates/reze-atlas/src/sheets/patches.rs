//! Reuse the pixels of a chart, not its location in a particular atlas.
//! Always rebuild the current meshes, layout, page padding and report.
use super::{projection, says, DVec2, GeneratedTextureMaps, HashMap, High, MaterialDef, Model, Patch, Source};
use reze_tex::pages::{BakePages, PageKey};
use std::sync::atomic::Ordering::Relaxed;

pub(super) type Digest = [u8; 32];

// Same upper bound as one page in the secondary disk pack. The store may
// impose lower limits. Never reserve a whole large atlas for a single patch.
const MAX_RECORD: usize = 16 << 20;
const TRAILER: usize = 32;

pub(super) fn maps(pixels: &GeneratedTextureMaps) -> Digest {
    let mut key = PageKey::new(b"patch-maps-1");
    key.add([says(pixels, "flat") as u8, says(pixels, "tint") as u8]);
    for bytes in [&pixels.albedo_png, &pixels.normal_png, &pixels.orm_png] {
        key.add((bytes.len() as u64).to_le_bytes());
        key.add(bytes);
    }
    key.finish()
}

fn material(key: &mut PageKey, look: Option<&MaterialDef>, images: &HashMap<&str, Digest>) {
    let Some(m) = look else { key.add([0]); return; };
    key.add([1]);
    for f in m.base_color.into_iter().chain([m.roughness, m.metallic]) { key.add(f.to_le_bytes()); }
    if let Some(image) = m.texture_id.as_deref().and_then(|id| images.get(id)) {
        key.add([1]);
        key.add(image);
    } else {
        key.add([0]);
    }
}

fn detail(high: &High, images: &HashMap<&str, Digest>) -> Digest {
    let mut key = PageKey::new(b"patch-detail-1");
    // The projection key already has positions, indices, normals and cage.
    // Include the exact frames supplied to the shader, once per high model.
    key.add((high.looks.len() as u64).to_le_bytes());
    for look in &high.looks { material(&mut key, look.as_ref(), images); }
    key.add((high.tris.len() as u64).to_le_bytes());
    for (_, uv, frame, look) in &high.tris {
        key.add((*look as u64).to_le_bytes());
        for p in uv { for f in p.to_array() { key.add(f.to_le_bytes()); } }
        for (t, sign) in frame {
            for f in t.to_array() { key.add(f.to_le_bytes()); }
            key.add(sign.to_le_bytes());
        }
    }
    key.finish()
}

pub(super) struct Painted<'a> {
    pages: &'a dyn BakePages,
    seeds: Vec<PageKey>,
    pub counts: projection::Counts,
}

impl<'a> Painted<'a> {
    pub fn new(pages: &'a dyn BakePages, model: &Model, sources: &[Source], highs: &[High],
               shapes: &HashMap<usize, PageKey>, images: &HashMap<&str, Digest>,
               repeat: &HashMap<String, f64>, density: f64, pad: u32) -> Self {
        let details: Vec<_> = highs.iter().map(|h| detail(h, images)).collect();
        let seeds = sources.iter().map(|s| {
            let mut key = PageKey::new(b"painted-chart-1");
            key.add(pad.to_le_bytes());
            if let Some(bake) = s.bake {
                key.add([1]);
                key.add(shapes[&s.mesh].clone().finish());
                key.add(details[bake]);
            } else {
                key.add([0]);
                let mesh = &model.meshes[s.mesh].data;
                key = projection::low(&key, mesh);
                material(&mut key, s.look.as_ref(), images);
                if let Some(rep) = s.look.as_ref().and_then(|m| m.texture_id.as_ref()).and_then(|id| repeat.get(id)) {
                    key.add([1]);
                    key.add((density * s.want).to_le_bytes());
                    key.add(rep.to_le_bytes());
                    key.add((mesh.uvs.len() as u64).to_le_bytes());
                    for f in mesh.uvs.iter().flatten() { key.add(f.to_le_bytes()); }
                    let frame = super::source_frame(mesh, &s.old);
                    key.add((frame.len() as u64).to_le_bytes());
                    for f in frame.iter().flatten() { key.add(f.to_le_bytes()); }
                } else {
                    key.add([0]);
                }
            }
            key
        }).collect();
        Self { pages, seeds, counts: Default::default() }
    }

    pub fn chart(&self, source: usize, w: usize, h: usize, corners: &[[u32; 3]],
                 local: impl Iterator<Item = [DVec2; 3]>, turned: &[[[f32; 4]; 3]]) -> Option<Digest> {
        if bytes(w, h)? > MAX_RECORD { return None; }
        self.counts.eligible.fetch_add(1, Relaxed);
        // Placement can alter both rounding and tangent averaging. Use the
        // actual local coordinates and final corner tangents, never a rounded
        // density or a mesh id. The sheet number and global origin can change.
        let mut key = self.seeds[source].clone();
        for n in [w, h, corners.len()] { key.add((n as u64).to_le_bytes()); }
        for v in corners.iter().flatten() { key.add(v.to_le_bytes()); }
        for v in local.flatten() { key.add(v.x.to_le_bytes()); key.add(v.y.to_le_bytes()); }
        for f in turned.iter().flatten().flatten() { key.add(f.to_le_bytes()); }
        Some(key.finish())
    }

    pub fn read(&self, key: &Digest, x0: usize, y0: usize, w: usize, h: usize) -> Option<Patch> {
        let data = self.pages.read(key)?;
        if data.len() != bytes(w, h)? { return None; }
        let (payload, check) = data.split_at(data.len() - TRAILER);
        if checksum(key, payload) != check { return None; }
        let count = w * h;
        let (mask, pixels) = payload.split_at(count);
        if mask.iter().any(|&v| v > 1) { return None; }
        let channel = |i: usize| {
            let mut rgb = vec![[0; 3]; count];
            rgb.as_flattened_mut().copy_from_slice(&pixels[i * count * 3..(i + 1) * count * 3]);
            rgb
        };
        self.counts.reused.fetch_add(1, Relaxed);
        Some(Patch {
            x0, y0, w, used: mask.iter().map(|&v| v != 0).collect(),
            color: channel(0), normal: channel(1), orm: channel(2),
        })
    }

    pub fn write(&self, key: Digest, patch: &Patch) {
        let Some(len) = bytes(patch.used.len(), 1) else { return; };
        let Some(_space) = self.pages.reserve(len) else { return; };
        let mut data = Vec::new();
        if data.try_reserve_exact(len).is_err() { return; }
        data.extend(patch.used.iter().map(|&v| v as u8));
        for rgb in [&patch.color, &patch.normal, &patch.orm] { data.extend_from_slice(rgb.as_flattened()); }
        data.extend_from_slice(&checksum(&key, &data));
        self.pages.write(key, &data);
    }
}

fn bytes(w: usize, h: usize) -> Option<usize> {
    w.checked_mul(h)?.checked_mul(10)?.checked_add(TRAILER)
}

fn checksum(key: &Digest, payload: &[u8]) -> Digest {
    let mut check = PageKey::new(b"painted-chart-payload-1");
    check.add(key);
    check.add(payload);
    check.finish()
}
