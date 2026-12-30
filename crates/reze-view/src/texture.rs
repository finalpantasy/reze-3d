//! Pictures: decode, make smaller copies, and shrink or pack them when the card has little room.

use std::path::Path;

mod etc1s;

use rayon::prelude::*;

use crate::gltf::{Doc, Res};
use crate::model::Limits;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    Color,
    /// Color whose alpha counts. Clear pixels lend no color to smaller copies. With a cutoff above 0 (of 255)
    /// the alpha of a smaller copy is the share of the full picture's pixels there that pass it; the shader draws
    /// that share, so leaves neither vanish nor grow far away.
    Cutout(u8),
    Data,
    Normal,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Form {
    Rgba8,
    Bc1,
    Bc3,
    Bc5,
    Bc7,
}

pub struct Texture {
    pub width: u32,
    pub height: u32,
    pub form: Form,
    pub role: Role,
    /// Largest first.
    pub levels: Vec<Vec<u8>>,
}

impl Role {
    pub fn is_color(self) -> bool {
        matches!(self, Role::Color | Role::Cutout(_))
    }
}

impl Texture {
    pub fn bytes(&self) -> u64 {
        self.levels.iter().map(|l| l.len() as u64).sum()
    }
}

pub fn load_all(d: &Doc, dir: &Path, jobs: &[(usize, Role)], limits: Limits) -> Res<(Vec<Texture>, Vec<String>)> {
    if limits.texture_pixels == 0 { return Err("texture edge limit is zero".into()); }
    let data = jobs.par_iter().map(|(i, role)| d.image(*i, dir).map_err(|e| format!("picture {i} {role:?}: {e}"))).collect::<Res<Vec<_>>>()?;
    for (b,(i,role)) in data.iter().zip(jobs) {
        check_ktx_mip_count(b).map_err(|e|format!("picture {i} {role:?}: {e}"))?;
    }

    let sizes: Vec<Option<(u32, u32)>> = data.iter().map(|b| size(b)).collect();
    // Prefer the highest requested resolution, then uncompressed bytes at
    // that resolution. BC1 is an exact opaque lower bound; alpha may require
    // BC3 after decoding. Non-block-aligned top levels remain RGBA8.
    let total = |edge: u32, pack: bool| -> u64 {
        data.iter().zip(&sizes).zip(jobs).map(|((b, source), (_,role))| {
            if let Some(n)=ktx_budget_bytes(b,edge) { return n; }
            source.map_or(4,|(w,h)|planned_image_bytes(w,h,edge,*role,pack))
        }).fold(0u64,u64::saturating_add)
    };
    let minimum_edge=limits.texture_pixels.min(64);
    let mut edge=limits.texture_pixels;
    loop {
        let pack=total(edge,false)>limits.texture_bytes;
        let minimum=total(edge,pack);
        // Do not decode or allocate a high-resolution result that cannot fit
        // even its exact opaque/normal compressed lower bound.
        if minimum>limits.texture_bytes {
            if edge<=minimum_edge {
                return Err(format!("textures need at least {minimum} bytes at minimum texture edge {edge}; texture budget {} bytes",limits.texture_bytes));
            }
            edge=(edge/2).max(minimum_edge);
            continue;
        }
        for (b,(i,role)) in data.iter().zip(jobs) {
            if ktx_top_fits(b,edge)==Some(false) {
                let source=size(b).map_or("unknown".into(),|(w,h)|format!("{w}x{h}"));
                return Err(format!("picture {i} {role:?}: KTX2 source={source} has no valid mip fitting effective texture edge {edge}; requested max {}; choose a larger --texture-max or free card memory",limits.texture_pixels));
            }
        }
        let made: Vec<Result<Texture, String>> = data.par_iter().zip(jobs).map(|(b, (_, role))| one(b, *role, edge, pack)).collect();
        let mut notes = Vec::new();
        let mut textures = Vec::with_capacity(jobs.len());
        let mut bytes = 0u64;
        for (((made, (i, role)), source), encoded) in made.into_iter().zip(jobs).zip(sizes.iter().copied()).zip(&data) {
            let source_name = source.map_or("unknown".into(), |(w,h)| format!("{w}x{h}"));
            let mut causes = Vec::new();
            let (t, why) = match made {
                Ok(t) => {
                    if let Some((w,h))=source {
                        if t.width < w || t.height < h {
                            if w.max(h)>limits.texture_pixels { causes.push("cap-reduction"); }
                            if edge<limits.texture_pixels && w.max(h)>edge { causes.push("budget-shrink"); }
                            if causes.is_empty() { causes.push("source-mip-selection"); }
                        }
                    }
                    if encoded.starts_with(KTX2) {
                        causes.push("source-ktx");
                    } else if pack && t.form!=Form::Rgba8 {
                        causes.push("budget-pack-lossy");
                    } else if pack {
                        causes.push("budget-pack-unavailable-non-block-size");
                    }
                    if causes.is_empty() { causes.push("native-resolution"); }
                    (t, String::new())
                }
                Err(e) => {
                    causes.push("substitution");
                    (Texture { width:1, height:1, form:Form::Rgba8, role:Role::Data, levels:vec![vec![255,255,255,255]] }, format!("; error={e}"))
                }
            };
            if t.width.max(t.height)>limits.texture_pixels {
                return Err(format!("picture {i} {role:?} exceeds requested texture edge {}: {}x{}",limits.texture_pixels,t.width,t.height));
            }
            let n=t.bytes();
            bytes=bytes.checked_add(n).ok_or("texture bytes overflow")?;
            notes.push(format!("picture {i} {role:?}: source={source_name} loaded={}x{} form={:?} mips={} bytes={n} requested-max={} causes={}{}",t.width,t.height,t.form,t.levels.len(),limits.texture_pixels,causes.join(","),why));
            textures.push(t);
        }
        if bytes > limits.texture_bytes {
            if edge<=minimum_edge {
                return Err(format!("realized textures need {bytes} bytes at minimum edge {edge}; texture budget {} bytes (requested max {})",limits.texture_bytes,limits.texture_pixels));
            }
            // Decoded alpha can turn BC1 into BC3. Discard this over-budget
            // candidate, then try the next smaller cap with freshly evaluated
            // uncompressed/packed feasibility. No partial textures are returned.
            edge=(edge/2).max(minimum_edge);
            continue;
        }
        if !jobs.is_empty() { notes.push(format!("texture allocation: {bytes} bytes of {} budget, requested max {}, effective max {edge}",limits.texture_bytes,limits.texture_pixels)); }
        return Ok((textures, notes));
    }
}

/// Exact mip chain allocation for the dimensions actually reached.
/// Packing is only possible for a block-aligned top; Color/Cutout's BC1 plan
/// is a lower bound when the decoded image turns out to have alpha.
fn planned_image_bytes(mut w:u32,mut h:u32,edge:u32,role:Role,pack:bool)->u64{
    if w==0||h==0{return 4;}
    while w.max(h)>edge {w=(w/2).max(1);h=(h/2).max(1);}
    let pack=pack&&w%4==0&&h%4==0;
    let block=if role==Role::Normal{16}else{8};
    let mut n=0u64;
    loop{
        let level=if pack {(w.div_ceil(4) as u64).saturating_mul(h.div_ceil(4) as u64).saturating_mul(block)}
            else {(w as u64).saturating_mul(h as u64).saturating_mul(4)};
        n=n.saturating_add(level);
        if w.max(h)==1{break;}
        w=(w/2).max(1);h=(h/2).max(1);
    }
    n
}

const KTX2: &[u8] = b"\xABKTX 20\xBB\r\n\x1A\n";
/// Check the original KTX dimensions, not the selected display mip.
/// KTX permits partial chains, but not duplicate levels beyond 1×1.
fn check_ktx_mip_count(b: &[u8]) -> Res<()> {
    if !b.starts_with(KTX2) || b.len() < 44 { return Ok(()); }
    let word = |at: usize| u32::from_le_bytes(b[at..at+4].try_into().unwrap());
    let edge = word(20).max(word(24));
    if edge == 0 { return Ok(()); } // ordinary dimensional validation remains with Reader
    let count = word(40).max(1);
    let max = u32::BITS - edge.leading_zeros();
    if count > max {
        return Err(format!("KTX2 declares {count} mip levels for {}x{}; maximum is {max}", word(20),word(24)));
    }
    Ok(())
}


fn size(b: &[u8]) -> Option<(u32, u32)> {
    if b.starts_with(b"\x89PNG") && b.len() > 24 {
        let n = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        return Some((n(16), n(20)));
    }
    if b.starts_with(KTX2) && b.len() > 28 {
        let n = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        return Some((n(20), n(24)));
    }
    let mut d = zune_jpeg::JpegDecoder::new(zune_jpeg::zune_core::bytestream::ZCursor::new(b));
    d.decode_headers().ok()?;
    d.dimensions().map(|(w, h)| (w as u32, h as u32))
}

// With a binary 2x2 footprint the continuous and cutoff-filtered results
// are identical. Refilter just the exceptional footprints in one narrow
// image, preserving pixel order and the exact same rounding as half().
fn sparse_mask_changes(px: &[u8], w: u32, h: u32, cut: u8) -> Option<(Vec<usize>, Vec<u8>)> {
    // Odd axes have overlapping footprints. Keep their area weights.
    if w % 2 != 0 || h % 2 != 0 { return None; }
    let stride = w as usize * 4;
    let mut slots = Vec::new();
    let mut tiles = Vec::new();
    // Limit scratch storage. Dense masks use the ordinary full resize.
    let limit = px.len() / (16 * 32);
    for (y, rows) in px.chunks_exact(2 * stride).enumerate() {
        let (a, b) = rows.split_at(stride);
        for (x, (top, bottom)) in a.chunks_exact(8).zip(b.chunks_exact(8)).enumerate() {
            if [top[3], top[7], bottom[3], bottom[7]].iter().all(|&a| a == 0 || a == 255) {
                continue;
            }
            if slots.len() >= limit { return None; }
            slots.push((y * (w as usize / 2) + x) * 4);
            tiles.extend_from_slice(top);
            tiles.extend_from_slice(bottom);
        }
    }
    if slots.is_empty() { return None; }
    classify_mask(&mut tiles, cut);
    let changes = half(&tiles, 2, (slots.len() * 2) as u32, Role::Cutout(cut)).2;
    Some((slots, changes))
}

fn classify_mask(px: &mut [u8], cut: u8) {
    px.par_chunks_exact_mut(4).for_each(|p| p[3] = if p[3] >= cut { 255 } else { 0 });
}

fn one(b: &[u8], role: Role, edge: u32, pack: bool) -> Res<Texture> {
    if b.starts_with(KTX2) {
        return ktx(b, role, edge);
    }
    let (mut w, mut h, mut px) = if b.starts_with(b"\x89PNG") { png(b)? } else { jpeg(b)? };
    if w == 0 || h == 0 {
        return Err("it has no pixels".into());
    }
    let capped = w.max(h) > edge;
    let mut coverage = None;
    // The top level keeps continuous alpha for the near-view cutoff. Distant
    // levels need the fraction of source pixels passing that cutoff. For a
    // binary mask those are the same averages, so no second chain is needed.
    if let Role::Cutout(cut) = role {
        if capped && edge > 1 && cut > 0 && px.par_chunks_exact(4).any(|p| !matches!(p[3], 0 | 255)) {
            let top = half(&px, w, h, role);
            coverage = Some(if let Some((slots, changes)) = sparse_mask_changes(&px, w, h, cut) {
                drop(px);
                let mut mask = top.2.clone();
                for (offset, rgba) in slots.into_iter().zip(changes.chunks_exact(4)) {
                    mask[offset..offset + 4].copy_from_slice(rgba);
                }
                mask
            } else {
                classify_mask(&mut px, cut);
                half(&px, w, h, role).2
            });
            (w, h, px) = top;
        }
    }
    while w.max(h) > edge {
        if let Some(mask) = &mut coverage {
            *mask = half(mask, w, h, role).2;
        }
        (w, h, px) = half(&px, w, h, role);
    }
    // GPU block-compressed top levels must align to complete blocks. Never
    // enlarge a small/odd source just to make it compressible.
    let pack = pack && w % 4 == 0 && h % 4 == 0;
    // A capped top can round to opaque even though only part of the source
    // passed the cutoff. BC1 would discard the distant levels' coverage.
    let has_alpha = |rgba: &[u8]| rgba.chunks_exact(4).any(|p| p[3] < 255);
    let clear = pack && role.is_color() && (has_alpha(&px) || coverage.as_deref().is_some_and(has_alpha));
    let form = match (pack, role, clear) {
        (false, ..) => Form::Rgba8,
        (_, Role::Normal, _) => Form::Bc5,
        (_, _, true) => Form::Bc3,
        _ => Form::Bc1,
    };
    let (width, height) = (w, h);
    let mut levels = Vec::new();
    loop {
        let next = (w.max(h) > 1).then(|| match role {
            Role::Cutout(cut) if cut > 0 && !capped && levels.is_empty() => {
                let mut kept = px.clone();
                classify_mask(&mut kept, cut);
                half(&kept, w, h, role)
            }
            _ => half(coverage.take().as_deref().unwrap_or(&px), w, h, role),
        });
        levels.push((w, h, px));
        let Some(n) = next else { break };
        (w, h, px) = n;
    }
    if matches!(role, Role::Cutout(_)) {
        spread(&mut levels);
    }
    let levels = levels.into_iter().map(|(w, h, px)| if form == Form::Rgba8 { px } else { blocks(&px, w, h, form) }).collect();
    Ok(Texture { width, height, form, role, levels })
}

fn png(b: &[u8]) -> Res<(u32, u32, Vec<u8>)> {
    let mut d = png::Decoder::new(std::io::Cursor::new(b));
    d.set_transformations(png::Transformations::normalize_to_color8());
    let mut r = d.read_info().map_err(|e| e.to_string())?;
    let info = r.info();
    let (w, h) = info.size();
    let (kind, depth) = r.output_color_type();
    let mut px = Vec::new();

    // An 8K RGB map otherwise holds a 192 MiB decoded frame alongside
    // the 256 MiB upload image. Expand one complete scanline at a time.
    // Adam7 passes and animated subframes need the decoder's frame layout.
    if !info.interlaced && info.animation_control.is_none() && info.frame_control.is_none()
        && kind != png::ColorType::Rgba && depth == png::BitDepth::Eight
    {
        let len = (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(4)).ok_or("too large")?;
        px.try_reserve_exact(len).map_err(|_| "not enough memory for PNG pixels")?;
        while let Some(row) = r.next_row().map_err(|e| e.to_string())? {
            expand_png(&mut px, row.data(), kind);
        }
        if px.len() != len { return Err("unexpected PNG row count".into()); }
        return Ok((w, h, px));
    }

    let len = r.output_buffer_size().ok_or("too large")?;
    let mut raw = Vec::new();
    raw.try_reserve_exact(len).map_err(|_| "not enough memory for PNG frame")?;
    raw.resize(len, 0);
    let i = r.next_frame(&mut raw).map_err(|e| e.to_string())?;
    raw.truncate(i.buffer_size());
    if i.color_type == png::ColorType::Rgba {
        return Ok((i.width, i.height, raw));
    }
    expand_png(&mut px, &raw, i.color_type);
    Ok((i.width, i.height, px))
}

fn expand_png(out: &mut Vec<u8>, src: &[u8], kind: png::ColorType) {
    match kind {
        png::ColorType::Rgb => out.extend(src.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255])),
        png::ColorType::GrayscaleAlpha => out.extend(src.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]])),
        _ => out.extend(src.iter().flat_map(|p| [*p, *p, *p, 255])),
    }
}

fn jpeg(b: &[u8]) -> Res<(u32, u32, Vec<u8>)> {
    if !b.starts_with(&[0xFF, 0xD8]) {
        return Err("only PNG, JPEG and KTX2 are read".into());
    }
    use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
    let o = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
    let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(b), o);
    let px = d.decode().map_err(|e| e.to_string())?;
    let (w, h) = d.dimensions().ok_or("no size")?;
    if px.len() != w * h * 4 {
        return Err("unexpected color layout".into());
    }
    Ok((w as u32, h as u32, px))
}

/// Gives wholly clear pixels the color of what is around them, taken from the next smaller copy. Their own color would
/// show at the edges, where the card mixes neighbors.
fn spread(levels: &mut [(u32, u32, Vec<u8>)]) {
    for k in (1..levels.len()).rev() {
        let (large, small) = levels.split_at_mut(k);
        let ((w, _, to), (sw, sh, from)) = (&mut large[k - 1], &small[0]);
        to.par_chunks_mut(*w as usize * 4).enumerate().for_each(|(y, row)| {
            let y = (y / 2).min(*sh as usize - 1);
            for (x, p) in row.chunks_exact_mut(4).enumerate() {
                if p[3] == 0 {
                    let at = (y * *sw as usize + (x / 2).min(*sw as usize - 1)) * 4;
                    p[..3].copy_from_slice(&from[at..at + 3]);
                }
            }
        });
    }
}

// Measure a destination footprint in units of 1 / dst source pixels.
// For src = 2*dst + 1 the interval starts at 2*i + i/dst and ends at
// 2*i + 2 + (i+1)/dst, so it touches at most three source pixels.
fn mip_span(src: u32, dst: u32, i: u32) -> [u32; 3] {
    match src {
        1 => [1, 0, 0],
        n if n % 2 == 0 => [dst, dst, 0],
        _ => [dst - i, dst, i + 1],
    }
}

fn half_odd(px: &[u8], w: u32, h: u32, role: Role, to: &[f32; 256], from: &[u8]) -> (u32, u32, Vec<u8>) {
    let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
    let area = u64::from(w) * u64::from(h);
    let mut out = vec![0u8; nw as usize * nh as usize * 4];
    out.par_chunks_mut(nw as usize * 4).enumerate().for_each(|(y, row)| {
        let ys = mip_span(h, nh, y as u32);
        for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
            let xs = mip_span(w, nw, x as u32);
            let mut channels = [0u64; 4];
            let mut light = [0.0f64; 3];
            let mut covered = [0.0f64; 3];
            for (dy, wy) in ys.into_iter().enumerate() {
                if wy == 0 { break; }
                for (dx, wx) in xs.into_iter().enumerate() {
                    if wx == 0 { break; }
                    let weight = u64::from(wx) * u64::from(wy);
                    let start = ((2*y + dy) * w as usize + 2*x + dx) * 4;
                    let p = &px[start..start + 4];
                    channels[3] += weight * u64::from(p[3]);
                    for c in 0..3 {
                        if role.is_color() {
                            let value = weight as f64 * f64::from(to[p[c] as usize]);
                            light[c] += value;
                            if matches!(role, Role::Cutout(_)) {
                                covered[c] += value * f64::from(p[3]);
                            }
                        } else {
                            channels[c] += weight * u64::from(p[c]);
                        }
                    }
                }
            }
            for c in 0..4 {
                pixel[c] = if c < 3 && role.is_color() {
                    let value = if matches!(role, Role::Cutout(_)) && channels[3] > 0 {
                        covered[c] / channels[3] as f64
                    } else {
                        light[c] / area as f64
                    };
                    from[(value * 4095.0 + 0.5) as usize]
                } else {
                    ((channels[c] + area / 2) / area) as u8
                };
            }
        }
    });
    (nw, nh, out)
}

// Each even grid reduces to disjoint 2 × 2 blocks. Normal and data
// channels are stored values, so they need neither gamma nor alpha weighting.
fn half_channels(px: &[u8], w: u32, h: u32) -> (u32, u32, Vec<u8>) {
    let stride = 4 * w as usize;
    let mut out = vec![0; w as usize * h as usize];
    out.par_chunks_exact_mut(stride / 2)
        .zip(px.par_chunks_exact(stride * 2))
        .for_each(|(dst, src)| {
            let (top, bottom) = src.split_at(stride);
            let pairs = top.chunks_exact(8).zip(bottom.chunks_exact(8));
            for (out, (a, b)) in dst.chunks_exact_mut(4).zip(pairs) {
                for c in 0..4 {
                    let sum = u16::from(a[c]) + u16::from(a[c + 4])
                        + u16::from(b[c]) + u16::from(b[c + 4]);
                    out[c] = ((sum + 2) >> 2) as u8;
                }
            }
        });
    (w / 2, h / 2, out)
}

/// Half the size. Colors are averaged as light, not as stored numbers.
fn half(px: &[u8], w: u32, h: u32, role: Role) -> (u32, u32, Vec<u8>) {
    if !role.is_color() && w % 2 == 0 && h % 2 == 0 {
        return half_channels(px, w, h);
    }
    static LIGHT: std::sync::OnceLock<([f32; 256], Vec<u8>)> = std::sync::OnceLock::new();
    let (to, from) = LIGHT.get_or_init(|| {
        let to = std::array::from_fn(|i| {
            let v = i as f32 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        });
        let from = (0..4096).map(|i| {
            let v = i as f32 / 4095.0;
            ((if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }) * 255.0 + 0.5) as u8
        }).collect();
        (to, from)
    });
    // Keep the existing fast path for exact 2x2 reductions and singleton axes.
    if (w > 1 && w % 2 == 1) || (h > 1 && h % 2 == 1) {
        return half_odd(px, w, h, role, to, from);
    }
    let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
    let mut out = vec![0u8; (nw * nh * 4) as usize];
    out.par_chunks_mut(nw as usize * 4).enumerate().for_each(|(y, row)| {
        let (y0, y1) = ((y as u32 * 2).min(h - 1), (y as u32 * 2 + 1).min(h - 1));
        for x in 0..nw {
            let (x0, x1) = ((x * 2).min(w - 1), (x * 2 + 1).min(w - 1));
            let four = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| ((y * w + x) * 4) as usize);
            let alphas: f32 = four.iter().map(|i| px[i + 3] as f32).sum();
            let weigh = matches!(role, Role::Cutout(_)) && alphas > 0.0;
            let o = &mut row[x as usize * 4..x as usize * 4 + 4];
            for c in 0..4 {
                o[c] = if weigh && c < 3 {
                    let light: f32 = four.iter().map(|i| to[px[i + c] as usize] * px[i + 3] as f32).sum();
                    from[(light / alphas * 4095.0 + 0.5) as usize]
                } else if role.is_color() && c < 3 {
                    from[(four.iter().map(|i| to[px[i + c] as usize]).sum::<f32>() * 0.25 * 4095.0 + 0.5) as usize]
                } else {
                    ((four.iter().map(|i| px[i + c] as u32).sum::<u32>() + 2) / 4) as u8
                };
            }
        }
    });
    (nw, nh, out)
}

fn blocks(px: &[u8], w: u32, h: u32, form: Form) -> Vec<u8> {
    let (bw, bh) = (w.div_ceil(4), h.div_ceil(4));
    let size = if form == Form::Bc1 { 8 } else { 16 };
    let mut out = vec![0u8; (bw * bh) as usize * size];
    out.par_chunks_mut(bw as usize * size).enumerate().for_each(|(by, row)| {
        for (bx, o) in row.chunks_exact_mut(size).enumerate() {
            let b: [[u8; 4]; 16] = std::array::from_fn(|i| {
                let (x, y) = ((bx as u32 * 4 + i as u32 % 4).min(w - 1), (by as u32 * 4 + i as u32 / 4).min(h - 1));
                let at = ((y * w + x) * 4) as usize;
                [px[at], px[at + 1], px[at + 2], px[at + 3]]
            });
            match form {
                Form::Bc3 => {
                    o[..8].copy_from_slice(&single(&b, 3));
                    o[8..].copy_from_slice(&color(&b));
                }
                Form::Bc5 => {
                    o[..8].copy_from_slice(&single(&b, 0));
                    o[8..].copy_from_slice(&single(&b, 1));
                }
                _ => o.copy_from_slice(&color(&b)),
            }
        }
    });
    out
}

/// One channel of a block: the two ends and six steps between them.
fn single(b: &[[u8; 4]; 16], c: usize) -> [u8; 8] {
    let (lo, hi) = b.iter().fold((255, 0), |(a, z), p| (p[c].min(a), p[c].max(z)));
    let mut o = [0u8; 8];
    (o[0], o[1]) = (hi, lo);
    if hi > lo {
        let mut bits = 0u64;
        for (i, p) in b.iter().enumerate() {
            let k = ((hi - p[c]) as u32 * 14 + (hi - lo) as u32) / (2 * (hi - lo) as u32);
            bits |= (match k { 0 => 0, 7 => 1, k => k + 1 } as u64) << (i * 3);
        }
        o[2..].copy_from_slice(&bits.to_le_bytes()[..6]);
    }
    o
}

/// Color block: ends along the direction the colors spread in, two steps between them.
fn color(b: &[[u8; 4]; 16]) -> [u8; 8] {
    let v = |p: &[u8; 4]| glam::Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32);
    // Keep exactly the same reduction order and cache the RGB values.
    let vectors: [glam::Vec3;16] = b.map(|p| v(&p));
    let rgb = |i:usize| vectors[i];
    let (lo, hi) = (0..16).map(rgb).fold((glam::Vec3::MAX, glam::Vec3::MIN), |(a, z), p| (a.min(p), z.max(p)));
    let short = |p: glam::Vec3| {
        let q = |v: f32, n: f32| (v.clamp(0.0, 255.0) / 255.0 * n + 0.5) as u16;
        q(p.x, 31.0) << 11 | q(p.y, 63.0) << 5 | q(p.z, 31.0)
    };
    let mean = (0..16).map(rgb).sum::<glam::Vec3>() / 16.0;
    let centered: [glam::Vec3;16] = vectors.map(|p| p - mean);
    let delta = |i:usize| centered[i];

    // Start along the channel that changes most: the corner of the color box can stand square to the spread.
    let mut axis = glam::Vec3::ZERO;
    axis[(hi - lo).max_position()] = 1.0;
    for _ in 0..3 {
        let next: glam::Vec3 = (0..16).map(|i| { let d = delta(i); d * d.dot(axis) }).sum();
        axis = next.try_normalize().unwrap_or(axis);
    }
    let axis = axis.normalize_or_zero();
    let (a, z) = (0..16).map(|i| delta(i).dot(axis)).fold((f32::MAX, f32::MIN), |(a, z), t| (a.min(t), z.max(t)));
    let (mut c0, mut c1) = (short(mean + axis * z), short(mean + axis * a));
    if c0 < c1 {
        std::mem::swap(&mut c0, &mut c1);
    }
    let mut o = [0u8; 8];
    o[..2].copy_from_slice(&c0.to_le_bytes());
    o[2..4].copy_from_slice(&c1.to_le_bytes());
    if c0 > c1 {
        let long = |c: u16| glam::Vec3::new((c >> 11) as f32 / 31.0, (c >> 5 & 63) as f32 / 63.0, (c & 31) as f32 / 31.0) * 255.0;
        let (e, f) = (long(c0), long(c1));
        let four = [e, f, e.lerp(f, 1.0 / 3.0), e.lerp(f, 2.0 / 3.0)];
        let bits = (0..16).fold(0u32, |bits, i| {
            let best = (0..4).min_by(|x, y| four[*x].distance_squared(rgb(i)).total_cmp(&four[*y].distance_squared(rgb(i)))).unwrap_or(0);
            bits | (best as u32) << (i * 2)
        });
        o[4..].copy_from_slice(&bits.to_le_bytes());
    }
    o
}

fn ktx_layout(b:&[u8])->Option<(ktx2::Reader<&[u8]>,bool)> {
    if !b.starts_with(KTX2) { return None; }
    check_ktx_mip_count(b).ok()?;

    let r=ktx2::Reader::new(b).ok()?;
    let h=r.header();
    if h.face_count!=1 || h.pixel_depth>1 || h.layer_count>1 || h.pixel_width==0 || h.pixel_height==0 { return None; }
    let rgba=etc1s::matches(&r) || matches!(h.format,Some(ktx2::Format::R8G8B8A8_UNORM | ktx2::Format::R8G8B8A8_SRGB));
    let block=matches!(h.format,Some(ktx2::Format::BC7_UNORM_BLOCK | ktx2::Format::BC7_SRGB_BLOCK)) || (h.format.is_none() && r.color_model()==Some(ktx2::ColorModel::UASTC));
    (rgba||block).then_some((r,rgba))
}
fn ktx_top_fits(b:&[u8],edge:u32)->Option<bool>{
    let (r,rgba)=ktx_layout(b)?;
    let h=r.header();
    let fits=r.levels().enumerate().any(|(k,_)|{
        let (w,h)=(h.pixel_width.checked_shr(k as u32).unwrap_or(0).max(1),h.pixel_height.checked_shr(k as u32).unwrap_or(0).max(1));
        w.max(h)<=edge && (rgba || (w%4==0 && h%4==0))
    });
    Some(fits)
}
// Exact realized bytes for supported KTX level selection. Other images use
// the historical conservative planning estimate. A no-fit valid KTX refuses.
fn ktx_budget_bytes(b: &[u8], edge:u32) -> Option<u64> {
    let (r,rgba)=ktx_layout(b)?;
    let h=r.header();
    let mut sum=0u64;
    for (k,_) in r.levels().enumerate(){
        let (w,h)=(h.pixel_width.checked_shr(k as u32).unwrap_or(0).max(1),h.pixel_height.checked_shr(k as u32).unwrap_or(0).max(1));
        if w.max(h)>edge || (sum==0 && !rgba && (w%4!=0 || h%4!=0)) { continue; }
        let n=if rgba {(w as u64).saturating_mul(h as u64).saturating_mul(4)} else {(w.div_ceil(4) as u64).saturating_mul(h.div_ceil(4) as u64).saturating_mul(16)};
        sum=sum.saturating_add(n);
    }
    Some(sum.max(4))
}

fn ktx(b: &[u8], role: Role, edge: u32) -> Res<Texture> {
    check_ktx_mip_count(b)?;

    let r = ktx2::Reader::new(b).map_err(|e| format!("bad KTX2: {e:?}"))?;
    let h = r.header();
    if h.face_count != 1 || h.pixel_depth > 1 || h.layer_count > 1 || h.pixel_width==0 || h.pixel_height==0 {
        return Err("only flat KTX2 pictures are read".into());
    }
    if etc1s::matches(&r) { return etc1s::load(&r, role, edge); }
    let mixed = r.color_model() == Some(ktx2::ColorModel::UASTC);
    let form = match h.format {
        Some(ktx2::Format::BC7_UNORM_BLOCK | ktx2::Format::BC7_SRGB_BLOCK) => Form::Bc7,
        Some(ktx2::Format::R8G8B8A8_UNORM | ktx2::Format::R8G8B8A8_SRGB) => Form::Rgba8,
        None if mixed => Form::Bc7,
        _ => return Err("this KTX2 packing is not read (BC7, ETC1S, UASTC and RGBA8 are)".into()),
    };
    let (mut width, mut height) = (0, 0);
    let mut levels = Vec::new();
    for (k, l) in r.levels().enumerate() {
        let (w, hh) = (h.pixel_width.checked_shr(k as u32).unwrap_or(0).max(1), h.pixel_height.checked_shr(k as u32).unwrap_or(0).max(1));
        if w.max(hh) > edge || (levels.is_empty() && form!=Form::Rgba8 && (w%4!=0 || hh%4!=0)) { continue; }
        let want = if form == Form::Rgba8 { w as u64 * hh as u64 * 4 } else { w.div_ceil(4) as u64 * hh.div_ceil(4) as u64 * 16 };
        let want = usize::try_from(want).map_err(|_|"KTX2 level too large")?;
        // Native uncompressed, non-UASTC: only copy the used prefix once.
        // Keep identical short-level refusal and ignored oversized tail.
        if h.supercompression_scheme.is_none() && !mixed {
            if l.data.len() < want { return Err("a level is cut off".into()); }
            if levels.is_empty() { (width, height) = (w, hh); }
            levels.push(l.data[..want].to_vec());
            continue;
        }
        let data = match h.supercompression_scheme {
            None => l.data.to_vec(),
            Some(ktx2::SupercompressionScheme::Zstandard) => zstd::bulk::decompress(l.data, want).map_err(|e| e.to_string())?,
            _ => return Err("this KTX2 packing is not read (none and Zstandard are)".into()),
        };
        let data = if mixed {
            use basis_universal::transcoding::{DecodeFlags, LowLevelUastcTranscoder, SliceParametersUastc, TranscoderBlockFormat};
            let p = SliceParametersUastc { num_blocks_x: w.div_ceil(4), num_blocks_y: hh.div_ceil(4), has_alpha: true, original_width: w, original_height: hh };
            LowLevelUastcTranscoder::new().transcode_slice(&data, p, DecodeFlags::empty(), TranscoderBlockFormat::BC7).map_err(|e| format!("{e:?}"))?
        } else {
            data
        };
        if data.len() < want {
            return Err("a level is cut off".into());
        }
        if levels.is_empty() {
            (width, height) = (w, hh);
        }
        // Move normal exact-sized decoded/transcoded allocation. Keep the
        // old bounded prefix copy if the allocation carries excess capacity.
        if data.len()==want && data.capacity()==want { levels.push(data); }
        else { levels.push(data[..want].to_vec()); }
    }
    if form != Form::Rgba8 && (width % 4 != 0 || height % 4 != 0) {
        return Err("a packed picture whose sides are not multiples of 4".into());
    }
    if levels.is_empty() { Err(format!("no KTX2 mip fits requested edge {edge}")) } else { Ok(Texture { width, height, form, role, levels }) }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Original strict endpoint and index algorithm for exact byte regression.
    fn color_before_vector_reuse(b: &[[u8; 4]; 16]) -> [u8; 8] {
        let v = |p: &[u8; 4]| glam::Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32);
        let mean = b.iter().map(v).sum::<glam::Vec3>() / 16.0;
        let (lo, hi) = b.iter().map(v).fold((glam::Vec3::MAX, glam::Vec3::MIN), |(a, z), p| (a.min(p), z.max(p)));
        // Start along the channel that changes most: the corner of the color box can stand square to the spread.
        let mut axis = glam::Vec3::ZERO;
        axis[(hi - lo).max_position()] = 1.0;
        for _ in 0..3 {
            let next: glam::Vec3 = b.iter().map(|p| { let d = v(p) - mean; d * d.dot(axis) }).sum();
            axis = next.try_normalize().unwrap_or(axis);
        }
        let axis = axis.normalize_or_zero();
        let (a, z) = b.iter().map(|p| (v(p) - mean).dot(axis)).fold((f32::MAX, f32::MIN), |(a, z), t| (a.min(t), z.max(t)));
        let short = |p: glam::Vec3| {
            let q = |v: f32, n: f32| (v.clamp(0.0, 255.0) / 255.0 * n + 0.5) as u16;
            q(p.x, 31.0) << 11 | q(p.y, 63.0) << 5 | q(p.z, 31.0)
        };
        let (mut c0, mut c1) = (short(mean + axis * z), short(mean + axis * a));
        if c0 < c1 {
            std::mem::swap(&mut c0, &mut c1);
        }
        let mut o = [0u8; 8];
        o[..2].copy_from_slice(&c0.to_le_bytes());
        o[2..4].copy_from_slice(&c1.to_le_bytes());
        if c0 > c1 {
            let long = |c: u16| glam::Vec3::new((c >> 11) as f32 / 31.0, (c >> 5 & 63) as f32 / 63.0, (c & 31) as f32 / 31.0) * 255.0;
            let (e, f) = (long(c0), long(c1));
            let four = [e, f, e.lerp(f, 1.0 / 3.0), e.lerp(f, 2.0 / 3.0)];
            let bits = b.iter().enumerate().fold(0u32, |bits, (i, p)| {
                let best = (0..4).min_by(|x, y| four[*x].distance_squared(v(p)).total_cmp(&four[*y].distance_squared(v(p)))).unwrap_or(0);
                bits | (best as u32) << (i * 2)
            });
            o[4..].copy_from_slice(&bits.to_le_bytes());
        }
        o
    }

    #[test]
    fn bc_color_preserves_exact_old_endpoint_and_index_bytes(){
        let check=|b:&[[u8;4];16]|assert_eq!(color(b),color_before_vector_reuse(b),"block {b:?}");
        for i in 0..256u32 { for j in 0..256u32 {
            let b=std::array::from_fn(|k|[i as u8,j as u8,(i.wrapping_mul(37)^j.wrapping_mul(91))as u8,(k*17)as u8]);check(&b);
        }}
        let mut x=0x384ad9e5u32;for case in 0..16384 {
            let b=std::array::from_fn(|i|{let mut p=[0;4];for c in 0..4{x^=x<<13;x^=x>>17;x^=x<<5;p[c]=x as u8;}
                match case%4{0=>p,1=>[p[0],128,255,p[3]],2=>[if i%2==0{0}else{255},p[1]&1,0,p[3]],_=>[p[0]&3,p[1]&3,p[2]&3,p[3]]}});check(&b);
        }
    }
    #[test]
    fn png_rows_keep_the_high_byte_and_alpha_and_check_the_last_chunk() {
        use png::ColorType::{Grayscale, GrayscaleAlpha, Rgb, Rgba};
        for (kind, src, expected) in [
            (Grayscale, &[10, 70][..], [[10, 10, 10, 255], [70, 70, 70, 255]]),
            (GrayscaleAlpha, &[10, 0, 70, 21], [[10, 10, 10, 0], [70, 70, 70, 21]]),
            (Rgb, &[10, 20, 30, 40, 50, 60], [[10, 20, 30, 255], [40, 50, 60, 255]]),
            (Rgba, &[1, 2, 3, 4, 5, 6, 7, 8], [[1, 2, 3, 4], [5, 6, 7, 8]]),
        ] {
            let mut data = Vec::new();
            let mut enc = png::Encoder::new(&mut data, 1, 2);
            enc.set_color(kind);
            enc.set_depth(png::BitDepth::Sixteen);
            let words: Vec<u8> = src.iter().flat_map(|&v| [v, 239]).collect();
            enc.write_header().unwrap().write_image_data(&words).unwrap();
            assert_eq!(png(&data).unwrap(), (1, 2, expected.as_flattened().to_vec()));
            let pos = data.windows(4).position(|s| s == b"IDAT").unwrap();
            let len = u32::from_be_bytes(data[pos - 4..pos].try_into().unwrap()) as usize;
            let crc = pos + 4 + len;
            assert!(png(&data[..crc - 1]).is_err());
            data[crc] ^= 1;
            assert!(png(&data).is_err());
        }
    }

    #[test]
    fn interlaced_png_passes_still_form_complete_rows() {
        let mut info = png::Info::with_size(3, 3);
        info.interlaced = true;
        info.color_type = png::ColorType::Grayscale;
        info.bit_depth = png::BitDepth::Eight;
        let mut data = Vec::new();
        let mut writer = png::Encoder::with_info(&mut data, info).unwrap().write_header().unwrap();
        // One stored zlib block. Gray values 1 to 9 in Adam7 pass order
        // with filter 0 at the start of each nonempty scanline.
        let block = [120, 1, 1, 15, 0, 240, 255, 0, 1, 0, 3, 0, 7, 9, 0, 2, 0, 8, 0, 4, 5, 6, 1, 42, 0, 46];
        writer.write_chunk(png::chunk::IDAT, &block).unwrap();
        writer.finish().unwrap();
        let pixels: Vec<u8> = (1..=9).flat_map(|v| [v, v, v, 255]).collect();
        assert_eq!(png(&data).unwrap(), (3, 3, pixels));
    }

    #[test]
    fn animated_png_uses_the_default_frame() {
        let mut data = Vec::new();
        let mut enc = png::Encoder::new(&mut data, 2, 1);
        enc.set_color(png::ColorType::Rgb);
        enc.set_animated(2, 0).unwrap();
        let mut writer = enc.write_header().unwrap();
        writer.write_image_data(&[1, 2, 3, 4, 5, 6]).unwrap();
        writer.set_frame_dimension(1, 1).unwrap();
        writer.set_frame_position(1, 0).unwrap();
        writer.write_image_data(&[7, 8, 9]).unwrap();
        writer.finish().unwrap();
        assert_eq!(png(&data).unwrap(), (2, 1, vec![1, 2, 3, 255, 4, 5, 6, 255]));
    }

    fn png_fixture(w:u32,h:u32)->Vec<u8>{
        let mut data=Vec::new();
        let mut enc=png::Encoder::new(&mut data,w,h);
        enc.set_color(png::ColorType::Rgba);
        enc.write_header().unwrap().write_image_data(&vec![255;(w*h*4) as usize]).unwrap();
        data
    }
    #[test]
    fn sparse_mask_refilter_matches_full_source_chain() {
        let mut pixels: Vec<u8> = (0..64 * 64).flat_map(|i| {
            [i as u8, (i / 64) as u8, 192, if i % 3 == 0 { 255 } else { 0 }]
        }).collect();
        for (i, a) in [(0, 127), (1, 128), (65, 254), (2016, 5), (4095, 190)] {
            pixels[4 * i + 3] = a;
        }
        let (slots, _) = sparse_mask_changes(&pixels, 64, 64, 128).unwrap();
        assert_eq!(slots, [0, (15 * 32 + 16) * 4, 1023 * 4]);
        let mut file = Vec::new();
        let mut enc = png::Encoder::new(&mut file, 64, 64);
        enc.set_color(png::ColorType::Rgba);
        enc.write_header().unwrap().write_image_data(&pixels).unwrap();
        for role in [Role::Cutout(128), Role::Cutout(191)] {
            for pack in [false, true] {
                let full = one(&file, role, 64, pack).unwrap();
                for (edge, skip) in [(32, 2), (16, 3)] {
                    let capped = one(&file, role, edge, pack).unwrap();
                    assert_eq!(capped.form, full.form);
                    assert_eq!(capped.levels[1..], full.levels[skip..]);
                }
            }
        }
        assert!(sparse_mask_changes(&pixels[..63 * 64 * 4], 63, 64, 128).is_none());
        pixels.fill(127);
        assert!(sparse_mask_changes(&pixels, 64, 64, 128).is_none());
    }


    fn mask_tile(tile: [[u8; 4]; 4]) -> Vec<u8> {
        let pixels: Vec<u8> = (0..16).flat_map(|y| {
            (0..16).flat_map(move |x| tile[(y % 2) * 2 + x % 2])
        }).collect();
        let mut file = Vec::new();
        let mut enc = png::Encoder::new(&mut file, 16, 16);
        enc.set_color(png::ColorType::Rgba);
        enc.write_header().unwrap().write_image_data(&pixels).unwrap();
        file
    }

    #[test]
    fn capped_mask_does_not_threshold_coverage_twice() {
        for (count, expected) in [(1, 64), (2, 128), (3, 191)] {
            let file = mask_tile(std::array::from_fn(|i| {
                if i < count { [0, 255, 0, 255] } else { [255, 0, 255, 0] }
            }));
            let full = one(&file, Role::Cutout(128), 16, false).unwrap();
            for (edge, skip) in [(8, 1), (4, 2), (2, 3)] {
                let t = one(&file, Role::Cutout(128), edge, false).unwrap();
                assert_eq!(t.bytes(), full.levels[skip..].iter().map(|l| l.len() as u64).sum::<u64>());
                for (k, level) in t.levels.iter().enumerate() {
                    assert!(level.chunks_exact(4).all(|p| p == [0, 255, 0, expected]),
                        "edge {edge}, level {k}, expected alpha {expected}, got {:?}", &level[..4]);
                }
                assert_eq!(t.levels, full.levels[skip..]);
            }
            let packed = one(&file, Role::Cutout(128), 4, true).unwrap();
            assert_eq!(packed.form, Form::Bc3);
            assert_eq!(packed.levels[1][0], expected);
        }
    }

    #[test]
    fn capped_mask_tests_source_alpha_and_keeps_continuous_top() {
        for cut in [128, 192] {
            let pass = [0, 255, 0, cut];
            let fail = [255, 0, 255, cut - 1];
            let file = mask_tile([pass, fail, fail, fail]);
            let full = one(&file, Role::Cutout(cut), 16, false).unwrap();
            for (edge, skip) in [(8, 1), (4, 2)] {
                let mask = one(&file, Role::Cutout(cut), edge, false).unwrap();
                let blend = one(&file, Role::Cutout(0), edge, false).unwrap();
                assert_eq!(mask.levels[0], blend.levels[0]);
                assert_eq!(mask.levels[0][3], cut - 1);
                assert_eq!(&mask.levels[1][..4], &[0, 255, 0, 64]);
                assert_eq!(mask.levels[1..], full.levels[skip+1..]);
                assert!(blend.levels.iter().all(|l| l[3] == cut - 1));
            }
        }
    }

    #[test]
    fn capped_unmasked_levels_still_match_the_original_chain() {
        let file = mask_tile([[10, 20, 30, 255], [50, 70, 90, 0], [255; 4], [128; 4]]);
        for role in [Role::Color, Role::Normal, Role::Data, Role::Cutout(0)] {
            let full = one(&file, role, 16, false).unwrap();
            let small = one(&file, role, 4, false).unwrap();
            assert_eq!(small.levels, full.levels[2..]);
        }
    }

    #[test]
    fn capped_mask_keeps_alpha_when_only_the_distant_levels_need_it() {
        // 254,255,255,255 round to opaque at the top but only 3/4 pass cutoff 255.
        let file = mask_tile([[254; 4], [255; 4], [255; 4], [255; 4]]);
        let raw = one(&file, Role::Cutout(255), 8, false).unwrap();
        assert_eq!((raw.levels[0][3], raw.levels[1][3]), (255, 191));
        let packed = one(&file, Role::Cutout(255), 8, true).unwrap();
        assert_eq!(packed.form, Form::Bc3);
        assert_eq!(packed.levels[1][0], 191);
        let opaque = one(&file, Role::Cutout(128), 8, true).unwrap();
        assert_eq!(opaque.form, Form::Bc1);
    }

    fn image_document(bytes:Vec<u8>)->Doc{
        let mut json=serde_json::to_vec(&serde_json::json!({
            "asset":{"version":"2.0"},"buffers":[{"byteLength":bytes.len()}],
            "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":bytes.len()}],
            "images":[{"bufferView":0,"mimeType":"image/png"}]
        })).unwrap();
        while json.len()%4!=0{json.push(b' ');}
        let mut bin=bytes;while bin.len()%4!=0{bin.push(0);}
        let mut file=b"glTF".to_vec();
        file.extend(2u32.to_le_bytes());file.extend(((28+json.len()+bin.len()) as u32).to_le_bytes());
        file.extend((json.len() as u32).to_le_bytes());file.extend(0x4e4f534au32.to_le_bytes());file.extend(json);
        file.extend((bin.len() as u32).to_le_bytes());file.extend(0x004e4942u32.to_le_bytes());file.extend(bin);
        Doc::parse(file,Path::new("")).unwrap()
    }
    fn rgba_ktx_single_mip(w:u32,h:u32)->Vec<u8>{
        let dfd=104usize;let dfd_len=92usize;let data_off=208usize;
        let len=(w*h*4) as usize;
        let mut out=vec![0u8;data_off+len];out[..12].copy_from_slice(KTX2);
        for (at,v) in [(12,37),(16,1),(20,w),(24,h),(36,1),(40,1),(48,dfd as u32),(52,dfd_len as u32),(dfd,dfd_len as u32)] {out[at..at+4].copy_from_slice(&v.to_le_bytes());}
        out[80..88].copy_from_slice(&(data_off as u64).to_le_bytes());
        out[88..96].copy_from_slice(&(len as u64).to_le_bytes());
        out[96..104].copy_from_slice(&(len as u64).to_le_bytes());
        out[dfd+8..dfd+10].copy_from_slice(&2u16.to_le_bytes());
        out[dfd+10..dfd+12].copy_from_slice(&88u16.to_le_bytes());
        out[dfd+12]=1;out[dfd+13]=1;out[dfd+14]=1;out[dfd+20]=4;
        for (i,channel) in [0u8,1,2,15].into_iter().enumerate() {
            let sample=dfd+28+i*16;
            out[sample..sample+2].copy_from_slice(&((i*8) as u16).to_le_bytes());
            out[sample+2]=7;out[sample+3]=channel;
            out[sample+12..sample+16].copy_from_slice(&255u32.to_le_bytes());
        }
        out[data_off..].fill(255);out
    }
    #[test]
    fn ktx_exact_prefix_and_zstd_keep_payload_and_short_refusal() {
        let mut normal=rgba_ktx_single_mip(8,8);
        let expected=(0..256).map(|i| (i*37) as u8).collect::<Vec<_>>();
        normal[208..].copy_from_slice(&expected);
        assert_eq!(ktx(&normal,Role::Data,8).unwrap().levels,vec![expected.clone()]);
        // Legacy semantics intentionally accept overlong raw levels but do not
        // keep the malformed suffix in the uploaded payload or its allocation.
        let mut long=normal.clone();long.extend([0x35;1024]);
        long[88..96].copy_from_slice(&1280u64.to_le_bytes());long[96..104].copy_from_slice(&1280u64.to_le_bytes());
        let t=ktx(&long,Role::Data,8).unwrap();assert_eq!(t.levels[0],expected);assert_eq!(t.levels[0].capacity(),256);
        let mut short=normal.clone();short[88..96].copy_from_slice(&252u64.to_le_bytes());short[96..104].copy_from_slice(&252u64.to_le_bytes());
        assert_eq!(ktx(&short,Role::Data,8).err().unwrap(),"a level is cut off");
        let mut truncated=normal.clone();truncated.pop();assert!(ktx(&truncated,Role::Data,8).is_err());
        let compressed=zstd::bulk::compress(&normal[208..],1).unwrap();let mut z=normal[..208].to_vec();z.extend(&compressed);
        z[44..48].copy_from_slice(&2u32.to_le_bytes());z[88..96].copy_from_slice(&(compressed.len()as u64).to_le_bytes());
        assert_eq!(ktx(&z,Role::Data,8).unwrap().levels,vec![expected]);
        z[208]^=255;assert!(ktx(&z,Role::Data,8).is_err());
    }
    #[test]
    fn ktx_without_acceptable_mip_never_bypasses_edge(){
        let bytes=rgba_ktx_single_mip(8,8);
        assert_eq!(ktx(&bytes,Role::Data,8).unwrap().bytes(),256);
        assert_eq!(ktx_budget_bytes(&bytes,8),Some(256));
        assert!(ktx(&bytes,Role::Data,4).is_err());
        let doc=image_document(bytes);
        let err=load_all(&doc,Path::new(""),&[(0,Role::Data)],Limits{texture_pixels:4,texture_bytes:256,model_bytes:u64::MAX}).err().unwrap();
        assert!(err.contains("picture 0 Data")&&err.contains("no valid mip fitting effective texture edge 4"),"{err}");
    }
    #[test]
    #[ignore="actual uploaded 4K fixture, CPU decode only"]
    fn actual_4k_texture_caps_and_budget_causes(){
        let path=std::path::PathBuf::from(std::env::var_os("REZE_VIEW_4K_FIXTURE").unwrap());
        let input=std::fs::read(&path).unwrap();
        let root=path.parent().unwrap();
        for (edge,budget,expected,form,bytes,cause) in [
            (4096,837,4096,Form::Rgba8,268435452,"native-resolution"),
            (2048,837,2048,Form::Rgba8,67108860,"cap-reduction"),
            (4096,90,4096,Form::Bc1,44739296,"budget-pack-lossy"),
            (4096,64,4096,Form::Bc1,44739296,"budget-pack-lossy"),
            (4096,32,2048,Form::Bc1,11184864,"budget-shrink"),
        ] {
            let model=crate::model::Model::load(input.clone(),root,Limits{texture_pixels:edge,texture_bytes:budget<<20,model_bytes:u64::MAX}).unwrap();
            assert_eq!(model.textures.len(),3);
            assert!(model.textures.iter().all(|t|t.width==expected&&t.height==expected));
            assert_eq!(model.textures[0].form,form);
            assert_eq!(model.textures.iter().map(|t|t.bytes()).sum::<u64>(),bytes);
            assert!(model.notes.iter().any(|n|n.contains(cause)),"{}",model.notes.join("\n"));
            println!("edge={edge} budget_mib={budget} {}",model.notes.join("\n"));
        }
    }
    #[test]
    fn high_resolution_strips_keep_real_pixels_within_budget() {
        for width in [8192, 16384] {
            let doc = image_document(png_fixture(width, 8));
            let load = |edge, bytes| load_all(&doc, Path::new(""), &[(0, Role::Color)],
                Limits { texture_pixels: edge, texture_bytes: bytes, model_bytes: u64::MAX }).unwrap();
            let full = planned_image_bytes(width, 8, width, Role::Color, false);
            let (native, notes) = load(16384, full);
            assert_eq!((native[0].width, native[0].height), (width, 8));
            assert_eq!(native[0].bytes(), full);
            assert_eq!(native[0].form, Form::Rgba8);
            assert!(notes.iter().any(|n| n.contains("native-resolution")));
            let (capped, notes) = load(4096, full);
            assert_eq!(capped[0].width, 4096);
            assert!(notes.iter().any(|n| n.contains("cap-reduction")));
            let (small, notes) = load(width, 16 << 10);
            assert!(small[0].bytes() <= 16 << 10);
            assert!(small[0].width < width);
            assert!(notes.iter().any(|n| n.contains("budget-shrink")));
        }
    }
    #[test]
    fn real_cap_reduction_is_named_even_without_budget_pressure(){
        let doc=image_document(png_fixture(8,8));
        let (tex,notes)=load_all(&doc,Path::new(""),&[(0,Role::Color)],Limits{texture_pixels:4,texture_bytes:1<<20,model_bytes:u64::MAX}).unwrap();
        assert_eq!((tex[0].width,tex[0].height),(4,4));
        assert!(notes.iter().any(|n|n.contains("source=8x8")&&n.contains("loaded=4x4")&&n.contains("cap-reduction")), "{notes:?}");
    }
    #[test]
    fn packing_never_upscales_small_non_aligned_source(){
        let t=one(&png_fixture(3,5),Role::Color,4096,true).unwrap();
        assert_eq!((t.width,t.height),(3,5));
    }
    #[test]
    fn exact_block_budget_keeps_opaque_resolution(){
        let doc=image_document(png_fixture(128,128));
        let (tex,notes)=load_all(&doc,Path::new(""),&[(0,Role::Color)],Limits{texture_pixels:128,texture_bytes:12000,model_bytes:u64::MAX}).unwrap();
        assert_eq!((tex[0].width,tex[0].height),(128,128),"{notes:?}");
        assert_eq!(tex[0].form,Form::Bc1);assert!(tex[0].bytes()<=12000);
    }
    #[test]
    fn actual_alpha_budget_overrun_retries_smaller(){
        let mut data=Vec::new();
        let mut enc=png::Encoder::new(&mut data,128,128);
        enc.set_color(png::ColorType::Rgba);
        enc.write_header().unwrap().write_image_data(&[255,255,255,128].repeat(128*128)).unwrap();
        let doc=image_document(data);
        let (tex,notes)=load_all(&doc,Path::new(""),&[(0,Role::Color)],Limits{texture_pixels:128,texture_bytes:12000,model_bytes:u64::MAX}).unwrap();
        assert_eq!((tex[0].width,tex[0].height),(64,64),"{notes:?}");
        assert_eq!(tex[0].form,Form::Bc3);assert!(tex[0].bytes()<=12000);
        assert!(notes.iter().any(|n|n.contains("budget-shrink")&&n.contains("budget-pack-lossy")));
    }
    #[test]
    #[ignore="actual 4K source and synthetic odd 4095, CPU decode only"]
    fn real_4k_single_opaque_and_odd_budget(){
        let path=std::path::PathBuf::from(std::env::var_os("REZE_VIEW_4K_FIXTURE").unwrap());
        let root=path.parent().unwrap();
        let doc=Doc::parse(std::fs::read(&path).unwrap(),root).unwrap();
        let (tex,notes)=load_all(&doc,root,&[(0,Role::Color)],Limits{texture_pixels:4096,texture_bytes:16<<20,model_bytes:u64::MAX}).unwrap();
        assert_eq!((tex[0].width,tex[0].height,tex[0].form,tex[0].bytes()),(4096,4096,Form::Bc1,11184824));
        println!("single opaque4K 16MiB: {}",notes.join("\n"));
        let mut data=Vec::new();
        let mut enc=png::Encoder::new(&mut data,4095,4095);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_compression(png::Compression::Fast);
        enc.write_header().unwrap().write_image_data(&vec![128;4095*4095]).unwrap();
        let doc=image_document(data);
        let (tex,notes)=load_all(&doc,Path::new(""),&[(0,Role::Color)],Limits{texture_pixels:4096,texture_bytes:32<<20,model_bytes:u64::MAX}).unwrap();
        assert_eq!((tex[0].width,tex[0].height,tex[0].form),(2047,2047,Form::Rgba8));
        assert_eq!(tex[0].bytes(),planned_image_bytes(4095,4095,2048,Role::Color,false));
        assert!(tex[0].bytes()<=32<<20);
        println!("odd4095 32MiB: {}",notes.join("\n"));
    }
    #[test]
    fn odd_non_aligned_source_retries_smaller_rgba(){
        let doc=image_document(png_fixture(127,127));
        let (tex,notes)=load_all(&doc,Path::new(""),&[(0,Role::Color)],Limits{texture_pixels:128,texture_bytes:32768,model_bytes:u64::MAX}).unwrap();
        assert_eq!((tex[0].width,tex[0].height),(63,63),"{notes:?}");
        assert_eq!(tex[0].form,Form::Rgba8);assert!(tex[0].bytes()<=32768);
        assert!(notes.iter().any(|n|n.contains("budget-shrink")));
    }
    #[test]
    fn realized_texture_bytes_never_exceed_budget(){
        let doc=image_document(png_fixture(1,1));
        assert!(load_all(&doc,Path::new(""),&[(0,Role::Color)],Limits{texture_pixels:4096,texture_bytes:3,model_bytes:u64::MAX}).is_err());
    }
    #[test]
    fn packed_blocks_keep_their_colors() {
        let px: Vec<u8> = (0..16).flat_map(|i| if i % 2 == 0 { [250, 10, 10, 255] } else { [10, 10, 250, 0] }).collect();
        let c = blocks(&px, 4, 4, Form::Bc1);
        let ends = [u16::from_le_bytes([c[0], c[1]]), u16::from_le_bytes([c[2], c[3]])];
        assert!((ends[0] >> 11) >= 29 && (ends[1] & 31) >= 29, "{ends:?}");
        assert_eq!(c[4] & 3, 0);
        assert_eq!(c[4] >> 2 & 3, 1);
        let a = blocks(&px, 4, 4, Form::Bc3);
        assert_eq!((a[0], a[1]), (255, 0));
        assert_eq!(a[2] & 0b111111, 0b001000);
    }

    #[test]
    fn odd_edges_survive_capping_and_cutout_mips() {
        // Green right border on transparent magenta. One third coverage.
        let pixels: Vec<u8> = (0..9).flat_map(|i| if i % 3 == 2 {
            [0, 255, 0, 255]
        } else {
            [255, 0, 255, 0]
        }).collect();
        let mut file = Vec::new();
        let mut enc = png::Encoder::new(&mut file, 3, 3);
        enc.set_color(png::ColorType::Rgba);
        enc.write_header().unwrap().write_image_data(&pixels).unwrap();
        let masked = one(&file, Role::Cutout(128), 3, false).unwrap();
        assert_eq!(masked.levels[1], [0, 255, 0, 85]);
        let capped = one(&file, Role::Data, 1, false).unwrap();
        assert_eq!(capped.levels[0], [170, 85, 170, 85]);
        // In linear light, one third white maps to sRGB 156, two thirds to 213.
        let color = one(&file, Role::Color, 1, false).unwrap();
        assert_eq!(color.levels[0], [213, 156, 213, 85]);
    }

    #[test]
    fn mip_footprints_match_expanded_grid() {
        // Independent box oracle: repeat each source texel nw by nh times,
        // then average disjoint integer w by h tiles of that expanded image.
        for w in 1..=11u32 {
            for h in 1..=9u32 {
                let pixels: Vec<u8> = (0..w*h*4).map(|i| ((i*73 + i*i*13 + 29) % 256) as u8).collect();
                let (nw, nh, mip) = half(&pixels, w, h, Role::Data);
                assert_eq!((nw, nh), ((w/2).max(1), (h/2).max(1)));
                for y in 0..nh {
                    for x in 0..nw {
                        for c in 0..4 {
                            let mut sum = 0;
                            for j in y*h..(y+1)*h {
                                for i in x*w..(x+1)*w {
                                    sum += pixels[(((j/nh)*w + i/nw)*4 + c) as usize] as u32;
                                }
                            }
                            let expected = (sum + w*h/2) / (w*h);
                            assert_eq!(mip[((y*nw+x)*4+c) as usize] as u32, expected, "{w}x{h} at {x},{y} channel {c}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn data_mips_round_every_channel_sum_once() {
        // Both rows of every block contribute. Cover all sums 0..=4*255
        // in every channel, including ties and fully transparent pixels.
        let width: usize = 2 * 1021;
        let mut src = vec![0; width * 4 * 4];
        let mut expected = Vec::new();
        for y in 0..2 {
            for x in 0..1021 {
                for c in 0..4 {
                    let sum: usize = (x + c * 101 + y * 7) % 1021;
                    expected.push(((sum + 2) / 4) as u8);
                    for k in 0..4 {
                        let i = (2 * y + k / 2) * width + 2 * x + k % 2;
                        src[4 * i + c] = sum.saturating_sub(255 * k).min(255) as u8;
                    }
                }
            }
        }
        for role in [Role::Normal, Role::Data] {
            let (w, h, bytes) = half(&src, width as u32, 4, role);
            assert_eq!((w, h), (1021, 2));
            assert_eq!(bytes, expected);
        }
    }

    #[test]
    fn smaller_copies_average_light() {
        let (w, h, p) = half(&[255, 255, 255, 255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255, 255], 2, 2, Role::Color);
        assert_eq!((w, h, p[0]), (1, 1, 188));
    }

    #[test]
    fn clear_pixels_lend_no_color_and_thin_leaves_stay() {
        // Green blades 3 of 32 pixels wide on clear magenta.
        let n = 256u32;
        let px: Vec<u8> = (0..n * n).flat_map(|i| if i % n % 32 < 3 { [20, 160, 30, 255] } else { [255, 0, 255, 0] }).collect();
        let mut file = Vec::new();
        let mut e = png::Encoder::new(&mut file, n, n);
        e.set_color(png::ColorType::Rgba);
        e.write_header().unwrap().write_image_data(&px).unwrap();
        let t = one(&file, Role::Cutout(128), n, false).unwrap();
        for (k, l) in t.levels.iter().enumerate().take(6) {
            let part = l.chunks_exact(4).map(|p| p[3] as f64 / 255.0).sum::<f64>() / (l.len() / 4) as f64;
            assert!((part - 3.0 / 32.0).abs() < 0.01, "copy {k}: {part}");
            assert!(l.chunks_exact(4).all(|p| p[0] < 40 && p[1] > 140), "copy {k}");
        }
    }
    // Add one actual stored tail mip to the known-good RGBA8 single-mip fixture.
    // DFD section moves by 24 bytes; both nonoverlapping payloads remain in bounds.
    fn rgba_ktx_two_mips(w:u32,h:u32)->Vec<u8>{
        let old=rgba_ktx_single_mip(w,h);
        let dfd=128usize;
        let len0=(w*h*4) as usize;
        let len1=((w/2).max(1)*(h/2).max(1)*4) as usize;
        let data1=232usize;
        let data0=data1+len1; // small mip is stored first physically
        let mut v=vec![0u8;data0+len0];
        v[..80].copy_from_slice(&old[..80]);
        v[40..44].copy_from_slice(&2u32.to_le_bytes());
        v[48..52].copy_from_slice(&(dfd as u32).to_le_bytes());
        v[dfd..dfd+92].copy_from_slice(&old[104..196]);
        for (ix,off,len) in [(80,data0,len0),(104,data1,len1)] {
            v[ix..ix+8].copy_from_slice(&(off as u64).to_le_bytes());
            v[ix+8..ix+16].copy_from_slice(&(len as u64).to_le_bytes());
            v[ix+16..ix+24].copy_from_slice(&(len as u64).to_le_bytes());
        }
        v[data0..].fill(0xff);
        v[data1..data0].fill(0x79);
        v
    }
    #[test]
    fn excessive_ktx_mips_refuse_before_decode_or_budget_substitution(){
        let b=rgba_ktx_two_mips(1,1);
        assert_eq!(b.len(),240);
        // Independently show why the pinned third-party parser isn't enough.
        let r=ktx2::Reader::new(b.as_slice()).unwrap();
        assert_eq!(r.levels().map(|l|l.data.len()).collect::<Vec<_>>(),vec![4,4]);
        assert!(check_ktx_mip_count(&b).unwrap_err().contains("maximum is 1"));
        assert!(ktx_layout(&b).is_none());
        assert_eq!(ktx_budget_bytes(&b,4096),None);
        assert_eq!(ktx_top_fits(&b,4096),None);
        assert!(ktx(&b,Role::Data,4096).err().unwrap().contains("maximum is 1"));
        let doc=image_document(b);
        for (edge,budget) in [(4096,1<<20),(4096,3),(1,1<<20)] {
            let e=load_all(&doc,Path::new(""),&[(0,Role::Data)],Limits{texture_pixels:edge,texture_bytes:budget,model_bytes:u64::MAX}).err().unwrap();
            assert!(e.contains("picture 0 Data: KTX2 declares 2 mip levels for 1x1; maximum is 1"),"{e}");
        }
    }
    #[test]
    fn normal_and_partial_ktx_mips_remain_exact(){
        let single=rgba_ktx_single_mip(1,1);
        assert_eq!(ktx(&single,Role::Data,1).unwrap().levels,vec![vec![255;4]]);
        let two=rgba_ktx_two_mips(2,1);
        let full=ktx(&two,Role::Data,2).unwrap();
        assert_eq!(full.levels,vec![vec![255;8],vec![0x79;4]]);
        assert_eq!(ktx_budget_bytes(&two,1),Some(4));
        let cap=ktx(&two,Role::Data,1).unwrap();
        assert_eq!((cap.width,cap.height,cap.levels),(1,1,vec![vec![0x79;4]]));
        let partial=rgba_ktx_two_mips(8,3);
        let full=ktx(&partial,Role::Data,8).unwrap();
        assert_eq!((full.width,full.height,full.levels.len()),(8,3,2));
        assert_eq!(ktx_budget_bytes(&partial,8),Some(112));
        let capped=ktx(&partial,Role::Data,4).unwrap();
        assert_eq!((capped.width,capped.height,capped.levels.len()),(4,1,1));
        assert_eq!(capped.levels[0],vec![0x79;16]);
        // Header-only boundary; not a claim of full 4K decode.
        let mut h=rgba_ktx_single_mip(1,1);
        for (at,v) in [(20,4096u32),(24,4096),(40,13)] {
            h[at..at+4].copy_from_slice(&v.to_le_bytes());
        }
        assert!(check_ktx_mip_count(&h).is_ok());
        h[40..44].copy_from_slice(&14u32.to_le_bytes());
        assert!(check_ktx_mip_count(&h).unwrap_err().contains("maximum is 13"));
        h[40..44].copy_from_slice(&1u32.to_le_bytes());
        assert!(check_ktx_mip_count(&h).is_ok());
    }

    fn rgba_ktx_chain(w:u32,h:u32,n:usize)->Vec<u8>{
        assert!(n>0 && n<=32);
        let old=rgba_ktx_single_mip(1,1);
        let dfd=80+24*n;
        let start=(dfd+92).next_multiple_of(4);
        let bytes:Vec<usize>=(0..n).map(|k| {
            let a=w.checked_shr(k as u32).unwrap_or(0).max(1) as usize;
            let b=h.checked_shr(k as u32).unwrap_or(0).max(1) as usize;
            a.checked_mul(b).unwrap().checked_mul(4).unwrap()
        }).collect();
        let mut out=vec![0;start+bytes.iter().sum::<usize>()];
        out[..80].copy_from_slice(&old[..80]);
        for (at,word) in [(20,w),(24,h),(40,n as u32),(48,dfd as u32)] {
            out[at..at+4].copy_from_slice(&word.to_le_bytes());
        }
        out[dfd..dfd+92].copy_from_slice(&old[104..196]);
        let mut off=start;
        for k in (0..n).rev() {
            let ix=80+k*24;
            let len=bytes[k];
            out[ix..ix+8].copy_from_slice(&(off as u64).to_le_bytes());
            out[ix+8..ix+16].copy_from_slice(&(len as u64).to_le_bytes());
            out[ix+16..ix+24].copy_from_slice(&(len as u64).to_le_bytes());
            out[off..off+len].fill((k*17+3) as u8);
            off+=len;
        }
        out
    }
    #[test]
    fn rectangular_ktx_mip_limit_uses_longer_axis(){
        let full=rgba_ktx_chain(1,9,4);
        let t=ktx(&full,Role::Data,9).unwrap();
        assert_eq!(t.levels.iter().map(Vec::len).collect::<Vec<_>>(),vec![36,16,8,4]);
        assert_eq!(ktx_budget_bytes(&full,4),Some(28));
        let cap=ktx(&full,Role::Data,4).unwrap();
        assert_eq!((cap.width,cap.height,cap.levels.len()),(1,4,3));
        assert_eq!(cap.levels[0],vec![20;16]);
        let fail=rgba_ktx_chain(1,9,5);
        assert!(check_ktx_mip_count(&fail).unwrap_err().contains("maximum is 4"));
    }
    #[test]
    #[ignore="native full 4096 KTX pixel parity; CPU decode only, ~180–270 MiB peak"]
    fn valid_native4k_ktx_chain_and_partial_exact(){
        for n in [13,4] {
            let b=rgba_ktx_chain(4096,4096,n);
            let expected:usize=(0..n).map(|k|4*(4096usize>>k).pow(2)).sum();
            assert_eq!(ktx_budget_bytes(&b,4096),Some(expected as u64));
            let t=ktx(&b,Role::Data,4096).unwrap();
            assert_eq!((t.width,t.height,t.levels.len(),t.bytes()),(4096,4096,n,expected as u64));
            for (k,l) in t.levels.iter().enumerate(){
                assert_eq!(l.len(),4*(4096usize>>k).pow(2));
                assert!(l.iter().all(|&x|x==(k*17+3) as u8));
            }
            drop(t);
            let cap=ktx(&b,Role::Data,1024).unwrap();
            assert_eq!((cap.width,cap.height,cap.levels.len()),(1024,1024,n-2));
            for (k,l) in cap.levels.iter().enumerate(){
                assert_eq!(l.len(),4*(1024usize>>k).pow(2));
                assert!(l.iter().all(|&x|x==((k+2)*17+3) as u8));
            }
        }
    }

}
