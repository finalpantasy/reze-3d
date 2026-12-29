//! Build only the channels which changed. Identical color and data maps
//! occupy separate images in glTF, but share their compressed bytes.
use super::{ExportSceneView, Kind, Leaf};
use super::super::pictures;
use reze_tex::pages::{BakePages, PageKey};
use reze_tex::picture::{jpeg_frame, Picture};
use reze_types::{GeneratedTextureMaps, MaterialDef};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

type Key = [u8; 32];

pub(crate) fn dimensions(data: &[u8]) -> Option<[u32; 2]> {
    if let Some((w, h, _)) = jpeg_frame(data) { return Some([w, h]); }
    if !data.starts_with(b"\x89PNG\r\n\x1a\n") || data.get(12..16)? != b"IHDR" { return None; }
    Some([u32::from_be_bytes(data.get(16..20)?.try_into().ok()?),
        u32::from_be_bytes(data.get(20..24)?.try_into().ok()?)])
}

pub(crate) fn mip_cost([mut w, mut h]: [u32; 2]) -> [u64; 2] {
    let mut cost = [0; 2];
    loop {
        cost[0] += 4 * u64::from(w) * u64::from(h);
        cost[1] += 16 * u64::from(w.div_ceil(4)) * u64::from(h.div_ceil(4));
        if w <= 1 && h <= 1 { return cost; }
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
}

fn digest(domain: &[u8], bytes: &[u8]) -> Key {
    let mut key = PageKey::new(domain);
    key.add(bytes);
    key.finish()
}

#[derive(Default)]
pub(super) struct Sources {
    images: HashMap<String, [Key; 3]>,
    counts: HashMap<Key, [u32; 3]>,
}

impl Sources {
    pub fn new(model: &ExportSceneView<'_>) -> Self {
        let mut out = Self::default();
        for (name, tex) in model.textures.iter().filter(|(id, _)| !id.starts_with('~')) {
            let keys = pictures(tex).map(|bytes| digest(b"export-image-1", bytes));
            for (k, key) in keys.iter().enumerate() {
                out.counts.entry(*key).or_default()[k] += 1;
            }
            out.images.insert((*name).to_owned(), keys);
        }
        out
    }

    /// Count only images that will disappear. An outside use, even in
    /// another prospective sheet, conservatively keeps the old allocation.
    fn saved(&self, model: &ExportSceneView<'_>, leaves: &[Leaf]) -> Option<([u64; 2], usize)> {
        let mut images = HashMap::new();
        let mut bytes = 0usize;
        let mut cost = [0u64; 2];
        for leaf in leaves {
            let mat = &model.materials[leaf.material].1;
            let Some(name) = &mat.texture_id else { continue };
            let tex = model.textures[leaf.texture?].1;
            let maps = pictures(tex);
            // A uniform set can be written as numbers by the exporter.
            if maps.iter().all(|m| m.len() <= leaf.size as usize * leaf.size as usize / 40 + 1024) { return None; }
            for (k, key) in self.images.get(name)?.iter().enumerate() {
                if dimensions(maps[k])? != [leaf.size; 2] { return None; }
                let (count, len, size) = images.entry(key).or_insert(([0u32; 3], maps[k].len(), leaf.size));
                if *len != maps[k].len() || *size != leaf.size { return None; }
                count[k] += 1;
            }
        }
        for (key, (count, len, size)) in images {
            let all = self.counts.get(key)?;
            if &count == all { bytes += len; }
            for k in 0..3 {
                if count[k] == 0 || count[k] != all[k] { continue; }
                let entry = mip_cost([size; 2]);
                for i in 0..2 { cost[i] += entry[i]; }
            }
        }
        Some((cost, bytes))
    }
}

fn swatch(mat: &MaterialDef, role: usize) -> [u8; 3] {
    let code = |v: f32| (v * 255.0).round() as u8;
    match role {
        0 => [0, 1, 2].map(|i| code(reze_tex::noise::linear_to_srgb(mat.base_color[i]))),
        1 => [128, 128, 255],
        _ => [255, code(mat.roughness), code(mat.metallic)],
    }
}

fn key(model: &ExportSceneView<'_>, leaves: &[Leaf], kind: Kind, wh: [u32; 2], role: usize, src: &Sources) -> Key {
    let mut h = PageKey::new(b"export-channel-2");
    h.add([kind as u8, role as u8]);
    for d in wh { h.add(d.to_le_bytes()); }
    for l in leaves {
        h.add(l.size.to_le_bytes());
        let m = &model.materials[l.material].1;
        if let Some(name) = &m.texture_id {
            h.add(src.images[name][role]);
        } else {
            h.add(swatch(m, role));
        }
        h.add((l.tiles.len() as u32).to_le_bytes());
        for t in &l.tiles {
            for v in t.origin { h.add(v.to_le_bytes()); }
            for v in t.wh.into_iter().chain(t.at) { h.add(v.to_le_bytes()); }
        }
    }
    h.finish()
}

fn checksum(key: &Key, png: &[u8]) -> Key {
    let mut h = PageKey::new(b"export-channel-payload-1");
    h.add(key);
    h.add(png);
    h.finish()
}

fn read(pages: &dyn BakePages, key: &Key) -> Option<Vec<u8>> {
    let mut data = pages.read(key)?;
    let n = data.len().checked_sub(32)?;
    if checksum(key, &data[..n]) != data[n..] { return None; }
    data.truncate(n);
    Some(data)
}

fn write(pages: &dyn BakePages, key: Key, data: &mut Vec<u8>) {
    let n = data.len();
    let Some(_held) = pages.reserve(n + 32) else { return };
    data.extend_from_slice(&checksum(&key, data));
    pages.write(key, data);
    data.truncate(n);
}

fn render(model: &ExportSceneView<'_>, leaves: &[Leaf], [w, h]: [u32; 2], role: usize) -> Option<Vec<u8>> {
    let mut out = vec![0u8; w as usize * h as usize * 3];
    for l in leaves {
        let m = &model.materials[l.material].1;
        let flat = swatch(m, role);
        let src = if let Some(name) = &m.texture_id {
            let data = pictures(model.textures[l.texture?].1)[role];
            let p = Picture::decode(data, name).ok()?;
            if p.w != l.size as usize || p.h != p.w || p.rgba.iter().any(|c| c[3] != 255) { return None; }
            Some(p)
        } else { None };
        for t in &l.tiles {
            let [tw, th] = t.wh;
            for y in 0..th {
                let start = ((t.at[1] + y) * w + t.at[0]) as usize * 3;
                let mut dst = &mut out[start..start + tw as usize * 3];
                if let Some(ref p) = src {
                    let s = l.size as i32;
                    let row = (t.origin[1] + y as i32).rem_euclid(s) as usize * p.w;
                    let mut x = t.origin[0].rem_euclid(s) as usize;
                    while !dst.is_empty() {
                        let n = (dst.len() / 3).min(p.w - x);
                        for (rgb, c) in dst.chunks_exact_mut(3).zip(&p.rgba[row + x..row + x + n]) {
                            rgb.copy_from_slice(&c[..3]);
                        }
                        dst = &mut dst[n * 3..];
                        x = 0;
                    }
                } else {
                    for rgb in dst.chunks_exact_mut(3) { rgb.copy_from_slice(&flat); }
                }
            }
        }
    }
    Some(out)
}

// Never resize color, lettering relief or a metal mask. Test the actual
// samples in each candidate block before accepting a smaller auxiliary map.
pub(super) fn reduce(rgb: &[u8], [w, h]: [u32; 2], kind: Kind, role: usize) -> Option<(Vec<u8>, [u32; 2])> {
    let (f, peak, rms) = match (kind, role) {
        (Kind::Paint, 1) => (4usize, 4, 0.75),
        (Kind::Lettering, 2) => (2usize, 44, 1.5),
        _ => return None,
    };
    let mut sum = [0u64; 3];
    let mut small = Vec::with_capacity(rgb.len() / (f * f));
    let (w, h) = (w as usize, h as usize);
    for y in (0..h).step_by(f) {
        for x in (0..w).step_by(f) {
            let row = |j: usize| {
                let i = ((y + j) * w + x) * 3;
                rgb[i..i + f * 3].chunks_exact(3)
            };
            let mut total = [0usize; 3];
            for j in 0..f {
                for px in row(j) { for k in 0..3 { total[k] += usize::from(px[k]); } }
            }
            let avg = total.map(|n| ((n + f * f / 2) / (f * f)) as u8);
            for j in 0..f {
                for px in row(j) {
                    for k in 0..3 {
                        let diff = avg[k].abs_diff(px[k]);
                        if diff > peak || (role == 2 && k == 2 && diff != 0) { return None; }
                        sum[k] += u64::from(diff).pow(2);
                    }
                }
            }
            small.extend_from_slice(&avg);
        }
    }
    if sum.iter().any(|&s| s as f64 > rms * rms * (w * h) as f64) { return None; }
    Some((small, [(w / f) as u32, (h / f) as u32]))
}

pub(super) fn png(rgb: &[u8], [w, h]: [u32; 2]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut e = png::Encoder::new(&mut out, w, h);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        e.set_compression(png::Compression::Fast);
        e.set_filter(png::Filter::Adaptive);
        e.write_header().ok()?.write_image_data(rgb).ok()?;
    }
    Some(out)
}

pub(super) fn make(model: &ExportSceneView<'_>, leaves: &[Leaf], kind: Kind, wh: [u32; 2], pages: Option<&dyn BakePages>, src: &Sources)
    -> Option<(GeneratedTextureMaps, Value, i64)>
{
    let (before, bytes) = src.saved(model, leaves)?;
    let min_maps = if kind == Kind::Detail { 3 } else { 2 };
    if mip_cost(wh)[0] * min_maps >= before[0] { return None; }
    let channel = |role: usize| {
        let k = key(model, leaves, kind, wh, role, src);
        if let Some(data) = pages.and_then(|p| read(p, &k)) { return Some(data); }
        let mut data = if kind == Kind::Detail && role != 1 {
            super::jpeg::gather(model, leaves, wh, role)?
        } else {
            let rgb = render(model, leaves, wh, role)?;
            if let Some((small, size)) = reduce(&rgb, wh, kind, role) {
                png(&small, size)?
            } else {
                png(&rgb, wh)?
            }
        };
        if let Some(p) = pages { write(p, k, &mut data); }
        Some(data)
    };
    let (a, (n, o)) = rayon::join(|| channel(0), || rayon::join(|| channel(1), || channel(2)));
    let maps = GeneratedTextureMaps {
        size: wh[0].max(wh[1]), albedo_png: a?, normal_png: n?, orm_png: o?,
        content_hash: format!("compact_{}", leaves[0].mesh), stats: Default::default(),
    };
    let mut after = [0u64; 2];
    let mut dims = Vec::new();
    let mut stored = HashSet::new();
    for data in pictures(&maps) {
        let size = dimensions(data)?;
        let cost = mip_cost(size);
        dims.push(size);
        stored.insert(data);
        for k in 0..2 { after[k] += cost[k]; }
    }
    let encoded = stored.into_iter().map(<[u8]>::len).sum::<usize>();
    let added = leaves.iter().filter(|l| l.size == 0).map(|l| {
        let d = &model.meshes[l.mesh].data;
        d.positions.len() * (16 + if d.uvs.is_empty() { 8 } else { 0 })
    }).sum::<usize>();
    // Joining across the short-index limit can double the index payload.
    let vertices: usize = leaves.iter().map(|l| model.meshes[l.mesh].data.positions.len()).sum();
    let wider = if vertices > u16::MAX as usize {
        leaves.iter().map(|l| model.meshes[l.mesh].data.indices.len() * 6).sum()
    } else { 0 };
    if after[0] >= before[0] || after[1] >= before[1] { return None; }
    let saved = bytes as i64 - (encoded + added + wider) as i64;
    Some((maps, json!({"dimensions":dims, "before_rgba8":before[0], "after_rgba8":after[0],
        "before_bytes":bytes, "after_bytes":encoded, "extra_mesh_bytes":added + wider,
        "max_lod":1}), saved))
}
