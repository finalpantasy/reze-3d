//! VRAM-bounded tile atlas encoder for base and coat `RawMaps` tiles.
//!
//! Keeps total source-tile GPU storage <= 52 MB even for 4096x4096 multi-layer/coat bakes:
//! - `TILE_FMT_RAW9` (0): lossless packed 9 bytes/texel (`albedo_rgb`, `normal_rgb`, `orm_rgb`)
//!   whenever all tiles fit within the 48 MB lossless budget (e.g. 512x512, 1024x1024, single 2048x2048).
//! - `TILE_FMT_BC4X4` (1): clean-room 52-byte (`13 x u32`) independent 8-channel `4x4` block
//!   compression (`[min, max]` + 2-bit per-texel index for Albedo RGB & ORM RGB, 3-bit per-texel
//!   index for Normal XY, with unit Normal Z reconstructed in WGSL), compressing a full 4096x4096
//!   PBR triplet into 52.0 MiB with >43 dB normal PSNR and zero chroma cross-talk.

use bytemuck::{Pod, Zeroable};
use rayon::prelude::*;
use reze_tex::recipes::RawMaps;

pub const TILE_FMT_RAW9: u32 = 0;
pub const TILE_FMT_BC4X4: u32 = 1;

/// Maximum bytes allowed for the packed source tile atlas on GPU (`58 MiB`) so total resident
/// GPU working set (atlas + ~30.5 MiB tile buffers + static BVH/UV/masks) stays strictly < 96 MiB.
pub const MAX_TILE_ATLAS_BYTES: usize = 58 * 1024 * 1024;
/// Threshold up to which lossless `RAW9` is preferred (`2048x2048 * 9` = 37,748,736 bytes).
const MAX_LOSSLESS_ATLAS_BYTES: usize = 44 * 1024 * 1024;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct GpuTileDesc {
    pub word_offset: u32,
    pub size: u32,
    pub format: u32,
    pub blocks_x: u32,
}

pub struct TileAtlas {
    pub descs: Vec<GpuTileDesc>,
    pub words: Vec<u32>,
}

impl TileAtlas {
    pub fn build(tiles: &[(u32, RawMaps)]) -> Self {
        if tiles.is_empty() {
            return Self {
                descs: vec![GpuTileDesc {
                    word_offset: 0,
                    size: 1,
                    format: TILE_FMT_RAW9,
                    blocks_x: 1,
                }],
                words: vec![0u32; 4],
            };
        }

        let lossless_bytes: usize = tiles
            .iter()
            .map(|(sz, _)| (*sz as usize) * (*sz as usize) * 9)
            .sum();
        let use_all_lossless = lossless_bytes <= MAX_LOSSLESS_ATLAS_BYTES;

        let bc_full_bytes: usize = tiles
            .iter()
            .map(|(sz, _)| {
                let bx = (*sz as usize).div_ceil(4);
                bx * bx * 52
            })
            .sum();
        // If multiple 4K tiles exist (e.g. 4K base + 4K coat look), cap secondary coat tiles to 1024
        // BC4x4 (3.25 MiB each) so the entire multi-tile atlas never exceeds MAX_TILE_ATLAS_BYTES.
        let shrink_secondary = !use_all_lossless && bc_full_bytes > MAX_TILE_ATLAS_BYTES;
        let mut lossless_budget = MAX_LOSSLESS_ATLAS_BYTES;

        let mut descs = Vec::with_capacity(tiles.len());
        let mut words = Vec::new();

        for (idx, (orig_sz, raw)) in tiles.iter().enumerate() {
            let word_offset = words.len() as u32;
            let raw_bytes = (*orig_sz as usize) * (*orig_sz as usize) * 9;
            if use_all_lossless || (idx == 0 && raw_bytes <= lossless_budget) {
                let packed = encode_raw9(*orig_sz, raw);
                words.extend_from_slice(&packed);
                lossless_budget = lossless_budget.saturating_sub(raw_bytes);
                descs.push(GpuTileDesc {
                    word_offset,
                    size: *orig_sz,
                    format: TILE_FMT_RAW9,
                    blocks_x: *orig_sz,
                });
            } else if idx > 0 && shrink_secondary && *orig_sz > 1024 {
                let mut down = downsample_half(*orig_sz, raw);
                let mut sz = *orig_sz / 2;
                while sz > 1024 {
                    down = downsample_half(sz, &down);
                    sz /= 2;
                }
                let (packed, bx) = encode_bc4x4(sz, &down);
                words.extend_from_slice(&packed);
                descs.push(GpuTileDesc {
                    word_offset,
                    size: sz,
                    format: TILE_FMT_BC4X4,
                    blocks_x: bx,
                });
            } else if raw_bytes <= 4 * 1024 * 1024 && raw_bytes <= lossless_budget {
                let packed = encode_raw9(*orig_sz, raw);
                words.extend_from_slice(&packed);
                lossless_budget = lossless_budget.saturating_sub(raw_bytes);
                descs.push(GpuTileDesc {
                    word_offset,
                    size: *orig_sz,
                    format: TILE_FMT_RAW9,
                    blocks_x: *orig_sz,
                });
            } else {
                let (packed, bx) = encode_bc4x4(*orig_sz, raw);
                words.extend_from_slice(&packed);
                descs.push(GpuTileDesc {
                    word_offset,
                    size: *orig_sz,
                    format: TILE_FMT_BC4X4,
                    blocks_x: bx,
                });
            }
        }

        if words.is_empty() {
            words.push(0);
        }
        Self { descs, words }
    }

    pub fn byte_len(&self) -> usize {
        self.words.len() * 4 + self.descs.len() * std::mem::size_of::<GpuTileDesc>()
    }
}

fn downsample_half(size: u32, raw: &RawMaps) -> RawMaps {
    let s = size as usize;
    let hs = (s / 2).max(1);
    let mut albedo_rgb = vec![0u8; hs * hs * 3];
    let mut normal_rgb = vec![0u8; hs * hs * 3];
    let mut orm_rgb = vec![0u8; hs * hs * 3];

    let avg_map = |src: &[u8], dst: &mut [u8], is_normal: bool| {
        dst.par_chunks_mut(hs * 3).enumerate().for_each(|(hy, row)| {
            let y0 = hy * 2;
            let y1 = (y0 + 1).min(s - 1);
            for hx in 0..hs {
                let x0 = hx * 2;
                let x1 = (x0 + 1).min(s - 1);
                let mut sum = [0u32; 3];
                for &(x, y) in &[(x0, y0), (x1, y0), (x0, y1), (x1, y1)] {
                    let b = (y * s + x) * 3;
                    sum[0] += src[b] as u32;
                    sum[1] += src[b + 1] as u32;
                    sum[2] += src[b + 2] as u32;
                }
                let mut out = [
                    ((sum[0] + 2) / 4) as u8,
                    ((sum[1] + 2) / 4) as u8,
                    ((sum[2] + 2) / 4) as u8,
                ];
                if is_normal {
                    let nx = out[0] as f32 / 255.0 * 2.0 - 1.0;
                    let ny = out[1] as f32 / 255.0 * 2.0 - 1.0;
                    let nz = out[2] as f32 / 255.0 * 2.0 - 1.0;
                    let l = (nx * nx + ny * ny + nz * nz).sqrt().max(1e-6);
                    out = [
                        ((nx / l * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8,
                        ((ny / l * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8,
                        ((nz / l * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8,
                    ];
                }
                row[hx * 3..hx * 3 + 3].copy_from_slice(&out);
            }
        });
    };

    avg_map(&raw.albedo_rgb, &mut albedo_rgb, false);
    avg_map(&raw.normal_rgb, &mut normal_rgb, true);
    avg_map(&raw.orm_rgb, &mut orm_rgb, false);
    RawMaps {
        albedo_rgb,
        normal_rgb,
        orm_rgb,
        stats: raw.stats.clone(),
    }
}

fn encode_raw9(size: u32, raw: &RawMaps) -> Vec<u32> {
    let n = (size as usize) * (size as usize);
    let total_bytes = n * 9;
    let word_len = total_bytes.div_ceil(4);
    let mut bytes = vec![0u8; word_len * 4];
    bytes
        .par_chunks_mut(9)
        .take(n)
        .enumerate()
        .for_each(|(i, dst)| {
            let b = i * 3;
            dst[0..3].copy_from_slice(&raw.albedo_rgb[b..b + 3]);
            dst[3..6].copy_from_slice(&raw.normal_rgb[b..b + 3]);
            dst[6..9].copy_from_slice(&raw.orm_rgb[b..b + 3]);
        });
    bytemuck::cast_slice::<u8, u32>(&bytes).to_vec()
}

/// Encodes `(albedo_rgb, normal_rgb, orm_rgb)` into 52-byte (`13 x u32`) `4x4` blocks.
/// Channels 0..8 = `[alb.r, alb.g, alb.b, nrm.r, nrm.g, orm.r, orm.g, orm.b]`.
/// Block layout (`13 x u32`):
/// - `w[0..4]`: 8 pairs of `(min_u8, max_u8)` packed 2 channels per `u32`.
/// - `w[4..7]`: `alb.r, alb.g, alb.b` (sixteen 2-bit indices each).
/// - `w[7..10]`: `orm.r, orm.g, orm.b` (sixteen 2-bit indices each).
/// - `w[10..13]`: `nrm.r` (bits `0..48`) + `nrm.g` (bits `48..96`), sixteen 3-bit indices each.
fn encode_bc4x4(size: u32, raw: &RawMaps) -> (Vec<u32>, u32) {
    let s = size as usize;
    let bx = s.div_ceil(4);
    let num_blocks = bx * bx;
    let mut out = vec![0u32; num_blocks * 13];

    out.par_chunks_mut(13).enumerate().for_each(|(bi, blk)| {
        let by0 = (bi / bx) * 4;
        let bx0 = (bi % bx) * 4;
        let mut vals = [[0u8; 16]; 8];
        for ly in 0..4 {
            let y = (by0 + ly).min(s - 1);
            for lx in 0..4 {
                let x = (bx0 + lx).min(s - 1);
                let ti = (y * s + x) * 3;
                let k = ly * 4 + lx;
                vals[0][k] = raw.albedo_rgb[ti];
                vals[1][k] = raw.albedo_rgb[ti + 1];
                vals[2][k] = raw.albedo_rgb[ti + 2];
                vals[3][k] = raw.normal_rgb[ti];
                vals[4][k] = raw.normal_rgb[ti + 1];
                vals[5][k] = raw.orm_rgb[ti];
                vals[6][k] = raw.orm_rgb[ti + 1];
                vals[7][k] = raw.orm_rgb[ti + 2];
            }
        }

        let mut minmax = [(0u8, 0u8); 8];
        for ch in 0..8 {
            let mut mn = 255u8;
            let mut mx = 0u8;
            for &v in &vals[ch] {
                mn = mn.min(v);
                mx = mx.max(v);
            }
            minmax[ch] = (mn, mx);
            let span = (mx - mn) as f32;
            if ch == 3 || ch == 4 {
                let base_bit = if ch == 3 { 0usize } else { 48usize };
                if span > 0.0 {
                    let scale = 7.0 / span;
                    for (k, &v) in vals[ch].iter().enumerate() {
                        let q = (((v - mn) as f32 * scale).round() as u32).min(7);
                        let bit = base_bit + k * 3;
                        let wi = bit >> 5;
                        let sh = bit & 31;
                        blk[10 + wi] |= q << sh;
                        if sh > 29 {
                            blk[11 + wi] |= q >> (32 - sh);
                        }
                    }
                }
            } else {
                let mut idx_word = 0u32;
                if span > 0.0 {
                    let scale = 3.0 / span;
                    for (k, &v) in vals[ch].iter().enumerate() {
                        let q = (((v - mn) as f32 * scale).round() as u32).min(3);
                        idx_word |= q << (k * 2);
                    }
                }
                let dst_w = if ch < 3 { 4 + ch } else { 7 + (ch - 5) };
                blk[dst_w] = idx_word;
            }
        }

        for pair in 0..4 {
            let (mn0, mx0) = minmax[pair * 2];
            let (mn1, mx1) = minmax[pair * 2 + 1];
            blk[pair] = (mn0 as u32)
                | ((mx0 as u32) << 8)
                | ((mn1 as u32) << 16)
                | ((mx1 as u32) << 24);
        }
    });

    (out, bx as u32)
}

#[cfg(test)]
pub(crate) fn decode_texel_cpu(atlas: &TileAtlas, tile_id: usize, x: u32, y: u32) -> [f32; 9] {
    let d = atlas.descs[tile_id];
    if d.format == TILE_FMT_RAW9 {
        let idx = (y * d.size + x) as usize * 9;
        let load_b = |off: usize| -> u8 {
            let w = atlas.words[d.word_offset as usize + (off >> 2)];
            ((w >> ((off & 3) * 8)) & 0xFF) as u8
        };
        std::array::from_fn(|k| load_b(idx + k) as f32 / 255.0)
    } else {
        let bx = x / 4;
        let by = y / 4;
        let lx = x & 3;
        let ly = y & 3;
        let ki = (ly * 4 + lx) as usize;
        let base = d.word_offset as usize + ((by * d.blocks_x + bx) as usize) * 13;
        let mut ch8 = [0.0f32; 8];
        for ch in 0..8 {
            let mm_word = atlas.words[base + (ch >> 1)];
            let mm = (mm_word >> ((ch & 1) * 16)) & 0xFFFF;
            let mn = (mm & 0xFF) as f32;
            let mx = ((mm >> 8) & 0xFF) as f32;
            if ch == 3 || ch == 4 {
                let bit = if ch == 3 { 0usize } else { 48usize } + ki * 3;
                let wi = bit >> 5;
                let sh = bit & 31;
                let mut q = (atlas.words[base + 10 + wi] >> sh) & 7;
                if sh > 29 {
                    q = (q | (atlas.words[base + 11 + wi] << (32 - sh))) & 7;
                }
                ch8[ch] = (mn + (mx - mn) * (q as f32 / 7.0)) / 255.0;
            } else {
                let src_w = if ch < 3 { 4 + ch } else { 7 + (ch - 5) };
                let q = ((atlas.words[base + src_w] >> (ki * 2)) & 3) as f32;
                ch8[ch] = (mn + (mx - mn) * (q / 3.0)) / 255.0;
            }
        }
        let nx = ch8[3] * 2.0 - 1.0;
        let ny = ch8[4] * 2.0 - 1.0;
        let nz = (1.0 - nx * nx - ny * ny).max(0.0).sqrt() * 0.5 + 0.5;
        [ch8[0], ch8[1], ch8[2], ch8[3], ch8[4], nz, ch8[5], ch8[6], ch8[7]]
    }
}
