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
const RAW_CELLS: usize = (MAX_RECORD - TRAILER) / 10;
// Bound the decoded allocation independently of the packed byte count.
const MAX_CELLS: usize = 4096 * 4096;

// Large plain surfaces have constant color and ORM, but tangent rounding
// can give even a flat surface several distinct normals. Index whole RGB
// triplets together. Zero is uncovered, never a color or normal sentinel.
const COLORS: usize = 8;
const TABLE_BYTES: usize = 1 + COLORS * 9;
type Pixel = [[u8; 3]; 3];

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
    seeds: Vec<(PageKey, bool)>,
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
            let plain = s.bake.is_none() && s.look.as_ref().is_none_or(|m| m.texture_id.is_none());
            (key, plain)
        }).collect();
        Self { pages, seeds, counts: Default::default() }
    }

    pub fn chart(&self, source: usize, w: usize, h: usize, corners: &[[u32; 3]],
                 local: impl Iterator<Item = [DVec2; 3]>, turned: &[[[f32; 4]; 3]]) -> Option<Digest> {
        let (seed, plain) = &self.seeds[source];
        let count = w.checked_mul(h)?;
        if count > RAW_CELLS && !plain { return None; }
        bytes(count)?;
        self.counts.eligible.fetch_add(1, Relaxed);
        // Placement can alter both rounding and tangent averaging. Use the
        // actual local coordinates and final corner tangents, never a rounded
        // density or a mesh id. The sheet number and global origin can change.
        let mut key = seed.clone();
        for n in [w, h, corners.len()] { key.add((n as u64).to_le_bytes()); }
        for v in corners.iter().flatten() { key.add(v.to_le_bytes()); }
        for v in local.flatten() { key.add(v.x.to_le_bytes()); key.add(v.y.to_le_bytes()); }
        for f in turned.iter().flatten().flatten() { key.add(f.to_le_bytes()); }
        Some(key.finish())
    }

    pub fn read(&self, key: &Digest, x0: usize, y0: usize, w: usize, h: usize) -> Option<Patch> {
        let data = self.pages.read(key)?;
        let count = w.checked_mul(h)?;
        if data.len() != bytes(count)? { return None; }
        let (payload, check) = data.split_at(data.len() - TRAILER);
        if checksum(key, payload) != check { return None; }
        let mask_bytes = if count > RAW_CELLS { count.div_ceil(2) } else { count };
        let (mask, pixels) = payload.split_at(mask_bytes);
        let palette = if count > RAW_CELLS {
            Some(table(mask, pixels, count)?)
        } else {
            if mask.iter().any(|&v| v > 1) { return None; }
            None
        };
        let channel = |i: usize| {
            if let Some(colors) = &palette {
                return unpack(mask, count, |v| colors[v][i]);
            }
            let mut rgb = vec![[0; 3]; count];
            rgb.as_flattened_mut().copy_from_slice(&pixels[i * count * 3..(i + 1) * count * 3]);
            rgb
        };
        let used = if palette.is_some() {
            unpack(mask, count, |v| v != 0)
        } else {
            mask.iter().map(|&v| v != 0).collect()
        };
        self.counts.reused.fetch_add(1, Relaxed);
        Some(Patch {
            x0, y0, w, used,
            color: channel(0), normal: channel(1), orm: channel(2),
        })
    }

    pub fn write(&self, key: Digest, patch: &Patch) {
        let Some(len) = bytes(patch.used.len()) else { return; };
        let Some(_space) = self.pages.reserve(len) else { return; };
        let mut data = Vec::new();
        if data.try_reserve_exact(len).is_err() { return; }
        if patch.used.len() > RAW_CELLS {
            if indexed(patch, &mut data).is_none() { return; }
        } else {
            data.extend(patch.used.iter().map(|&v| v as u8));
            for rgb in [&patch.color, &patch.normal, &patch.orm] { data.extend_from_slice(rgb.as_flattened()); }
        }
        data.extend_from_slice(&checksum(&key, &data));
        self.pages.write(key, &data);
    }
}

fn bytes(count: usize) -> Option<usize> {
    if count > MAX_CELLS { return None; }
    let payload = if count <= RAW_CELLS { count * 10 } else { count.div_ceil(2) + TABLE_BYTES };
    Some(payload + TRAILER)
}

fn indexed(patch: &Patch, data: &mut Vec<u8>) -> Option<()> {
    let mut colors = [Pixel::default(); COLORS];
    let mut n = 0;
    let mut index = |i: usize| -> Option<u8> {
        if !patch.used[i] { return Some(0); }
        let pixel = [patch.color[i], patch.normal[i], patch.orm[i]];
        let slot = colors[..n].iter().position(|&rgb| rgb == pixel).unwrap_or(n);
        if slot == n {
            // No quantization. Skip the optional record when the table is full.
            *colors.get_mut(slot)? = pixel;
            n += 1;
        }
        Some((slot + 1) as u8)
    };
    // Two indices per byte, earlier cell first. An odd tail leaves zero
    // in the high half so there is exactly one valid representation.
    let count = patch.used.len();
    for i in 0..count / 2 {
        data.push(index(2 * i)? | (index(2 * i + 1)? << 4));
    }
    if count % 2 != 0 { data.push(index(count - 1)?); }
    data.push(n as u8);
    data.extend_from_slice(colors.as_flattened().as_flattened());
    Some(())
}

fn table(mask: &[u8], pixels: &[u8], count: usize) -> Option<[Pixel; COLORS + 1]> {
    let (&n, rgb) = pixels.split_first()?;
    let rgb: &[u8; COLORS * 9] = rgb.try_into().ok()?;
    if n as usize > COLORS || mask.len() != count.div_ceil(2) { return None; }
    if count % 2 != 0 && *mask.last()? > 15 { return None; }
    if mask.iter().any(|&v| v & 15 > n || v >> 4 > n) { return None; }
    let mut colors = [Pixel::default(); COLORS + 1];
    colors[1..].as_flattened_mut().as_flattened_mut().copy_from_slice(rgb);
    Some(colors)
}

// Decode directly into the destination channel, without a full-size index buffer.
fn unpack<T>(mask: &[u8], count: usize, value: impl Fn(usize) -> T) -> Vec<T> {
    let mut cells = mask.iter().map(|&v| [value((v & 15) as usize), value((v >> 4) as usize)])
        .collect::<Vec<_>>().into_flattened();
    cells.truncate(count);
    cells
}

fn checksum(key: &Digest, payload: &[u8]) -> Digest {
    let mut check = PageKey::new(b"painted-chart-payload-1");
    check.add(key);
    check.add(payload);
    check.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_chart_sizes_stay_within_one_record() {
        assert_eq!(bytes(RAW_CELLS), Some(RAW_CELLS * 10 + TRAILER));
        assert_eq!(bytes(RAW_CELLS + 1), Some((RAW_CELLS + 1).div_ceil(2) + TABLE_BYTES + TRAILER));
        assert_eq!(bytes(MAX_CELLS), Some(MAX_CELLS / 2 + TABLE_BYTES + TRAILER));
        assert_eq!(bytes(MAX_CELLS + 1), None);
        assert_eq!(bytes(usize::MAX), None);
    }

    #[test]
    fn indexed_coverage_and_all_channels_are_exact_or_skipped() {
        for len in [COLORS + 2, COLORS + 3] { check_table(len); }
    }

    fn check_table(len: usize) {
        let mut patch = Patch {
            x0: 0, y0: 0, w: len, used: vec![true; len],
            color: vec![[0; 3]; len], normal: vec![[128, 128, 255]; len], orm: vec![[255, 180, 0]; len],
        };
        patch.used[0] = false;
        patch.normal[2][0] = 127;
        patch.orm[3][1] = 179;
        for i in 4..=COLORS { patch.color[i][0] = i as u8; }
        let mut data = Vec::new();
        indexed(&patch, &mut data).unwrap();
        let (mask, rgb) = data.split_at(len.div_ceil(2));
        assert_eq!(rgb.len(), TABLE_BYTES);
        let colors = table(mask, rgb, len).unwrap();
        assert_eq!(unpack(mask, len, |v| v != 0), patch.used);
        for (i, pixel) in unpack(mask, len, |v| colors[v]).into_iter().enumerate() {
            if patch.used[i] {
                assert_eq!(pixel, [patch.color[i], patch.normal[i], patch.orm[i]]);
            }
        }
        assert!(table(mask, &rgb[1..], len).is_none());
        assert!(table(&mask[1..], rgb, len).is_none());
        assert!(table(&[0x09], rgb, 2).is_none());
        assert!(table(&[0x90], rgb, 2).is_none());
        assert!(table(&[0x11], rgb, 1).is_none());
        let mut invalid = rgb.to_vec();
        invalid[0] = 255;
        assert!(table(mask, &invalid, len).is_none());
        patch.orm[len - 1][2] = 255;
        assert!(indexed(&patch, &mut Vec::new()).is_none());
    }
}
