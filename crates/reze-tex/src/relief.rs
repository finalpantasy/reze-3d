//! Clean-room pure-Rust physically embossed & debossed 1024px relief stickers and stamped plates
//! (`relief_serial`, `relief_badge`, `relief_stencil`, `relief_rubber`).
//!
//! Pipeline: 4x-supersampled outline + SDF mask -> beveled continuous height field ->
//! 3x3 Scharr tangent-space normal map + multi-radius cavity AO + calibrated binary-metal ORM.

use crate::glyphs::eval_text_sdf;
use crate::noise::tile_fbm;
use crate::recipes::{compute_stats, RawMaps};
use rayon::prelude::*;

#[inline]
fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

#[inline]
fn sm(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn sd_rounded_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - bx + r;
    let qy = py.abs() - by + r;
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

/// 4x-supersampled TrueType scanline text rasterizer (aspect-corrected, with SDF fallback).
#[allow(clippy::too_many_arguments)]
fn rasterize_text_mask(
    size: usize,
    text: &str,
    cx: f32,
    cy: f32,
    h_uv: f32,
    max_w_uv: f32,
    aspect: f32,
    out_mask: &mut [f32],
) {
    let trimmed = text.trim();
    if trimmed.is_empty() || size == 0 {
        return;
    }
    let asp = aspect.clamp(0.25, 8.0);

    if let Ok(line) = reze_text::line(trimmed, 1.0, 4) {
        let natural_w = (line.width / asp).max(0.05);
        let scale_y = h_uv.min(max_w_uv / natural_w);
        let scale_x = scale_y / asp;
        let s = size as f32;

        struct Edge {
            x0: f32,
            y0: f32,
            x1: f32,
            y1: f32,
        }
        let mut edges = Vec::new();
        let (mut min_y, mut max_y) = (s, 0.0f32);
        let (mut min_x, mut max_x) = (s, 0.0f32);
        for g in &line.glyphs {
            for c in &g.contours {
                if c.len() < 3 {
                    continue;
                }
                for i in 0..c.len() {
                    let a = c[i];
                    let b = c[(i + 1) % c.len()];
                    let x0 = (cx + a[0] * scale_x) * s;
                    let y0 = (cy - a[1] * scale_y) * s;
                    let x1 = (cx + b[0] * scale_x) * s;
                    let y1 = (cy - b[1] * scale_y) * s;
                    min_x = min_x.min(x0).min(x1);
                    max_x = max_x.max(x0).max(x1);
                    min_y = min_y.min(y0).min(y1);
                    max_y = max_y.max(y0).max(y1);
                    if (y0 - y1).abs() > 1e-6 {
                        edges.push(Edge { x0, y0, x1, y1 });
                    }
                }
            }
        }
        if !edges.is_empty() {
            let iy0 = (min_y.floor() as isize - 1).clamp(0, size as isize) as usize;
            let iy1 = (max_y.ceil() as isize + 1).clamp(0, size as isize) as usize;
            let ix0 = (min_x.floor() as isize - 1).clamp(0, size as isize) as usize;
            let ix1 = (max_x.ceil() as isize + 1).clamp(0, size as isize) as usize;

            const SUB: usize = 4;
            let mut xs = Vec::with_capacity(64);
            let mut row_cov = vec![0.0f32; ix1.saturating_sub(ix0)];

            for y in iy0..iy1 {
                row_cov.fill(0.0);
                for sy in 0..SUB {
                    let py = y as f32 + (sy as f32 + 0.5) / SUB as f32;
                    xs.clear();
                    for e in &edges {
                        if (e.y0 <= py && e.y1 > py) || (e.y1 <= py && e.y0 > py) {
                            let t = (py - e.y0) / (e.y1 - e.y0);
                            xs.push(e.x0 + t * (e.x1 - e.x0));
                        }
                    }
                    if xs.len() < 2 {
                        continue;
                    }
                    xs.sort_by(|a, b| a.total_cmp(b));
                    for pair in xs.chunks_exact(2) {
                        let (xa, xb) = (pair[0], pair[1]);
                        let px0 = (xa.floor() as isize).max(ix0 as isize) as usize;
                        let px1 = (xb.ceil() as isize).min(ix1 as isize) as usize;
                        for px in px0..px1 {
                            let cov = ((px as f32 + 1.0).min(xb) - (px as f32).max(xa)).clamp(0.0, 1.0);
                            row_cov[px - ix0] += cov / SUB as f32;
                        }
                    }
                }
                let row_off = y * size;
                for (dx, &c) in row_cov.iter().enumerate() {
                    if c > 0.0 {
                        let idx = row_off + ix0 + dx;
                        out_mask[idx] = out_mask[idx].max(c.clamp(0.0, 1.0));
                    }
                }
            }
            return;
        }
    }

    let rect = [cx - max_w_uv * 0.5, cy - h_uv * 0.5, cx + max_w_uv * 0.5, cy + h_uv * 0.5];
    let s = size as f32;
    let px_uv = 1.0 / s.max(1.0);
    let iy0 = ((rect[1] - 0.02) * s).floor().clamp(0.0, s) as usize;
    let iy1 = ((rect[3] + 0.02) * s).ceil().clamp(0.0, s) as usize;
    let ix0 = ((rect[0] - 0.02) * s).floor().clamp(0.0, s) as usize;
    let ix1 = ((rect[2] + 0.02) * s).ceil().clamp(0.0, s) as usize;
    for y in iy0..iy1 {
        let v = (y as f32 + 0.5) / s;
        for x in ix0..ix1 {
            let u = (x as f32 + 0.5) / s;
            let (dist, _) = eval_text_sdf(trimmed, [u, v], rect, 0.11);
            let cov = 1.0 - sm(-px_uv, px_uv, dist);
            if cov > 0.0 {
                let idx = y * size + x;
                out_mask[idx] = out_mask[idx].max(cov);
            }
        }
    }
}

/// Fast separable box blur (2 passes) to turn hard glyph/icon masks into smooth 45-degree
/// physical bevels that catch raking light cleanly without stair-step aliasing.
fn bevel_blur(src: &[f32], size: usize, radius: usize) -> Vec<f32> {
    let r = radius.max(1);
    let mut tmp = vec![0.0f32; size * size];
    let mut dst = src.to_vec();
    let inv = 1.0 / (2 * r + 1) as f32;
    for _ in 0..2 {
        // Horizontal pass
        tmp.par_chunks_mut(size).enumerate().for_each(|(y, row)| {
            let base = y * size;
            for x in 0..size {
                let mut sum = 0.0f32;
                let lo = x.saturating_sub(r);
                let hi = (x + r).min(size - 1);
                for k in lo..=hi {
                    sum += dst[base + k];
                }
                // Pad edges cleanly
                let pad_l = r.saturating_sub(x) as f32 * dst[base];
                let pad_r = (x + r).saturating_sub(size - 1) as f32 * dst[base + size - 1];
                row[x] = (sum + pad_l + pad_r) * inv;
            }
        });
        // Vertical pass
        dst.par_chunks_mut(size).enumerate().for_each(|(y, row)| {
            let lo = y.saturating_sub(r);
            let hi = (y + r).min(size - 1);
            let pad_t = r.saturating_sub(y) as f32;
            let pad_b = (y + r).saturating_sub(size - 1) as f32;
            for x in 0..size {
                let mut sum = 0.0f32;
                for k in lo..=hi {
                    sum += tmp[k * size + x];
                }
                sum += pad_t * tmp[x] + pad_b * tmp[(size - 1) * size + x];
                row[x] = sum * inv;
            }
        });
    }
    dst
}

/// Compute crisp 3x3 Scharr tangent-space normal map from continuous height field `[0..1]`.
fn height_to_scharr_normals(height: &[f32], size: usize, strength: f32) -> Vec<u8> {
    // Scharr differentiates per texel, but the relief is defined in normalized
    // image coordinates. Retain the original 1024px calibration (and legacy
    // smaller textures); restore the same slope when sampling more densely.
    let strength = if size > 1024 { strength * (size as f32 / 1024.0) } else { strength };
    let mut out = vec![0u8; size * size * 3];
    let s = size as isize;
    let at = |x: isize, y: isize| -> f32 {
        let cx = x.clamp(0, s - 1) as usize;
        let cy = y.clamp(0, s - 1) as usize;
        height[cy * size + cx]
    };

    out.par_chunks_mut(size * 3).enumerate().for_each(|(y, row)| {
        let yi = y as isize;
        for x in 0..size {
            let xi = x as isize;
            let tl = at(xi - 1, yi - 1);
            let t = at(xi, yi - 1);
            let tr = at(xi + 1, yi - 1);
            let l = at(xi - 1, yi);
            let r = at(xi + 1, yi);
            let bl = at(xi - 1, yi + 1);
            let b = at(xi, yi + 1);
            let br = at(xi + 1, yi + 1);

            // Scharr 3x3 kernel (rotational symmetry, minimal diagonal error)
            let dx = ((tr - tl) * 3.0 + (r - l) * 10.0 + (br - bl) * 3.0) / 32.0;
            let dy = ((bl - tl) * 3.0 + (b - t) * 10.0 + (br - tr) * 3.0) / 32.0;

            let nx = -dx * strength;
            // rows run down the picture and the green channel points up it
            let ny = dy * strength;
            let nz = 1.0f32;
            let inv_l = 1.0 / (nx * nx + ny * ny + nz * nz).sqrt();
            let base = x * 3;
            row[base] = to_u8(nx * inv_l * 0.5 + 0.5);
            row[base + 1] = to_u8(ny * inv_l * 0.5 + 0.5);
            row[base + 2] = to_u8(nz * inv_l * 0.5 + 0.5);
        }
    });
    out
}

/// Aspect-corrected circular embossed corner rivet helper.
#[inline]
fn corner_rivet(u: f32, v: f32, inset_v: f32, r_v: f32, aspect: f32) -> (f32, f32) {
    let asp = aspect.clamp(0.25, 8.0);
    let inset_u = (inset_v / asp).clamp(0.015, 0.25);
    let mut best_m = 0.0f32;
    let mut best_h = 0.0f32;
    for &(rx, ry) in &[
        (inset_u, inset_v),
        (1.0 - inset_u, inset_v),
        (inset_u, 1.0 - inset_v),
        (1.0 - inset_u, 1.0 - inset_v),
    ] {
        let dx = (u - rx) * asp;
        let dy = v - ry;
        let d = dx.hypot(dy);
        let m = 1.0 - sm(r_v * 0.85, r_v, d);
        if m > best_m {
            best_m = m;
            let dome = (1.0 - (d / r_v).min(1.0).powi(2)).sqrt();
            let slot = 1.0 - sm(r_v * 0.14, r_v * 0.22, (dx * 0.707 + dy * 0.707).abs());
            best_h = (dome * 0.36 - slot * 0.14).max(0.0);
        }
    }
    (best_m, best_h)
}

/// Ensure metallic albedo stays bright enough (`>= 0.56` per channel floor) for physical shaders.
#[inline]
fn bright_metal_rgb(c: [f32; 3]) -> [f32; 3] {
    let lum = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    if lum < 0.58 {
        let lift = 0.58 / lum.max(0.08);
        [
            (c[0] * lift).clamp(0.50, 0.96),
            (c[1] * lift).clamp(0.50, 0.96),
            (c[2] * lift).clamp(0.50, 0.96),
        ]
    } else {
        [c[0].clamp(0.50, 0.96), c[1].clamp(0.50, 0.96), c[2].clamp(0.50, 0.96)]
    }
}

/// Dispatch `relief_serial`, `relief_badge`, `relief_stencil`, `relief_rubber` into calibrated PBR maps.
/// `params` format: `"text|depth_mm|aspect|metal_flag"` (e.g. `"SERIAL 0492-A|2.4|2.500|1"`).
pub fn generate_relief_maps(
    size: u32,
    name: &str,
    params: &str,
    colors: &[[f32; 3]],
    seed: u64,
) -> RawMaps {
    let s = size.clamp(128, crate::MAX_TEXTURE_SIZE) as usize;
    let parts: Vec<&str> = params.split('|').collect();
    let text = parts.first().copied().filter(|t| !t.is_empty()).unwrap_or(match name {
        "relief_badge" => "HARBOR",
        "relief_stencil" => "ACCESS",
        "relief_rubber" => "HEAVY DUTY",
        _ => "SERIAL 0492-A",
    });
    let depth_mm = parts
        .get(1)
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(2.2)
        .clamp(0.2, 12.0);
    let aspect = parts
        .get(2)
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v > 0.1)
        .unwrap_or(2.0)
        .clamp(0.25, 8.0);
    let metal_flag = parts
        .get(3)
        .and_then(|v| v.parse::<u8>().ok())
        .unwrap_or(match name {
            "relief_serial" | "relief_badge" | "relief_stencil" => 1,
            _ => 0,
        });

    let n = s * s;
    let mut text_raw = vec![0.0f32; n];
    let lines: Vec<&str> = text
        .split(['/', '\n'])
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() >= 2 {
        rasterize_text_mask(s, lines[0], 0.50, 0.36, 0.22, 0.74, aspect, &mut text_raw);
        rasterize_text_mask(s, lines[1], 0.50, 0.66, 0.19, 0.74, aspect, &mut text_raw);
    } else if let Some(l1) = lines.first() {
        let h_uv = if name == "relief_badge" { 0.24 } else { 0.30 };
        rasterize_text_mask(s, l1, 0.50, 0.50, h_uv, 0.74, aspect, &mut text_raw);
    }

    // Beveled text height field (radius scales cleanly with texture resolution)
    let bevel_r = ((s as f32) * 0.0055).round().max(2.0) as usize;
    let text_bevel = bevel_blur(&text_raw, s, bevel_r);

    let mut albedo_f = vec![[0.5f32; 3]; n];
    let mut height = vec![0.5f32; n];
    let mut rough = vec![0.35f32; n];
    let mut metal_bin = vec![0u8; n];

    let default_col = match name {
        "relief_serial" => [0.76, 0.78, 0.80],
        "relief_badge" => [0.76, 0.18, 0.16],
        "relief_stencil" => [0.68, 0.70, 0.73],
        _ => [0.16, 0.17, 0.18],
    };
    let user_col = colors.first().copied().unwrap_or(default_col);

    albedo_f
        .par_chunks_mut(s)
        .zip(height.par_chunks_mut(s))
        .zip(rough.par_chunks_mut(s))
        .zip(metal_bin.par_chunks_mut(s))
        .enumerate()
        .for_each(|(y, (((arow, hrow), rrow), mrow))| {
            let v = (y as f32 + 0.5) / s as f32;
            for x in 0..s {
                let u = (x as f32 + 0.5) / s as f32;
                let idx = y * s + x;
                let tb = text_bevel[idx];
                let tm = text_raw[idx];
                let cloud = tile_fbm(u, v, 6, 4, seed.wrapping_add(13)) - 0.5;
                let micro = tile_fbm(u, v, 32, 3, seed.wrapping_add(29)) - 0.5;
                let brush = tile_fbm(u * 0.25, v * 8.0, 12, 3, seed.wrapping_add(41)) - 0.5;

                match name {
                    "relief_badge" => {
                        // Brushed bright steel backing + raised domed glossy enamel crest + embossed text
                        let back_m = bright_metal_rgb([0.76, 0.78, 0.81]);
                        let crest_d = sd_rounded_box((u - 0.5) * aspect, v - 0.5, 0.40 * aspect, 0.36, 0.12);
                        let crest_m = 1.0 - sm(-0.025, 0.015, crest_d);
                        let dome = (1.0 - sm(-0.18, 0.015, crest_d)).powf(0.65);

                        let mut col = [
                            (back_m[0] * (1.0 + brush * 0.08 + cloud * 0.05)).clamp(0.50, 0.98),
                            (back_m[1] * (1.0 + brush * 0.08 + cloud * 0.05)).clamp(0.50, 0.98),
                            (back_m[2] * (1.0 + brush * 0.08 + cloud * 0.05)).clamp(0.50, 0.98),
                        ];
                        let mut h = 0.34 + brush * 0.025;
                        let mut rg = (0.38 + cloud * 0.32 + brush * 0.16).clamp(0.18, 0.62);
                        let mut met = 255u8;

                        if crest_m > 0.5 {
                            let enamel = [
                                (user_col[0] * (1.0 + cloud * 0.06)).clamp(0.05, 0.96),
                                (user_col[1] * (1.0 + cloud * 0.06)).clamp(0.05, 0.96),
                                (user_col[2] * (1.0 + cloud * 0.06)).clamp(0.05, 0.96),
                            ];
                            col = enamel;
                            h = 0.42 + dome * 0.34 + tb * 0.22;
                            rg = (0.20 + cloud * 0.26 + micro * 0.12).clamp(0.08, 0.44);
                            met = 0;
                            if tm > 0.5 {
                                col = bright_metal_rgb([0.88, 0.89, 0.92]);
                                rg = (0.24 + cloud * 0.20).clamp(0.10, 0.42);
                                met = 255;
                            }
                        } else {
                            // Outer raised silver chrome lip around badge
                            let lip = 1.0 - sm(0.01, 0.045, (crest_d - 0.02).abs());
                            h += lip * 0.22;
                        }
                        let (rm, rh) = corner_rivet(u, v, 0.08, 0.032, aspect);
                        if rm > 0.0 {
                            h = lerp(h, 0.52 + rh, rm);
                        }
                        arow[x] = col;
                        hrow[x] = h.clamp(0.0, 1.0);
                        rrow[x] = rg;
                        mrow[x] = met;
                    }
                    "relief_stencil" => {
                        // Debossed (recessed inward!) industrial plate with carved grip ribs + text
                        let is_met = metal_flag != 0;
                        let base = if is_met { bright_metal_rgb(user_col) } else { user_col };
                        let mut col = [
                            (base[0] * (1.0 + cloud * 0.08 + brush * 0.05)).clamp(0.06, 0.96),
                            (base[1] * (1.0 + cloud * 0.08 + brush * 0.05)).clamp(0.06, 0.96),
                            (base[2] * (1.0 + cloud * 0.08 + brush * 0.05)).clamp(0.06, 0.96),
                        ];
                        // Recessed border channel + top/bottom grip louvers + debossed text
                        let bd = sd_rounded_box((u - 0.5) * aspect, v - 0.5, 0.43 * aspect, 0.41, 0.04);
                        let groove = 1.0 - sm(0.008, 0.024, bd.abs());
                        let rib_zone = if (v < 0.20 || v > 0.80) && (u > 0.12 && u < 0.88) {
                            sm(0.35, 0.65, (u * aspect * 10.0).sin() * 0.5 + 0.5)
                        } else {
                            0.0
                        };
                        let carve = (tb * 0.52 + groove * 0.34 + rib_zone * 0.22).min(0.60);
                        let h = (0.78 - carve + micro * 0.02).clamp(0.0, 1.0);
                        // Darken grime slightly inside carved grooves (keep >= 0.50 if metallic!)
                        let floor_c = if is_met { 0.50 } else { 0.05 };
                        col = col.map(|c| (c * (1.0 - carve * 0.28)).clamp(floor_c, 0.96));
                        let rg = (0.38 + carve * 0.28 + cloud * 0.34 + micro * 0.14).clamp(0.18, 0.82);

                        arow[x] = col;
                        hrow[x] = h;
                        rrow[x] = rg;
                        mrow[x] = if is_met { 255 } else { 0 };
                    }
                    "relief_rubber" => {
                        // Molded matte vulcanized rubber sidewall/tread decal with raised lugs & lettering
                        let base = user_col;
                        let chevron_x = ((u - 0.5).abs() * aspect * 9.0 + v * 4.0).fract();
                        let lug_band = if v < 0.20 || v > 0.80 {
                            1.0 - sm(0.28, 0.42, (chevron_x - 0.5).abs())
                        } else {
                            0.0
                        };
                        let rail = 1.0 - sm(0.012, 0.026, (v - 0.23).abs().min((v - 0.77).abs()));
                        let raise = (tb * 0.48 + lug_band * 0.36 + rail * 0.24).min(0.56);
                        let h = (0.34 + raise + micro * 0.035).clamp(0.0, 1.0);
                        let shade = 1.0 + raise * 0.18 + cloud * 0.10 + micro * 0.06;
                        let col = base.map(|c| (c * shade).clamp(0.04, 0.90));
                        let rg = (0.74 - raise * 0.14 + cloud * 0.44 + micro * 0.18).clamp(0.42, 0.94);

                        arow[x] = col;
                        hrow[x] = h;
                        rrow[x] = rg;
                        mrow[x] = 0;
                    }
                    _ => {
                        // "relief_serial": Raised stamped industrial serial plate + beveled border + corner rivets
                        let is_met = metal_flag != 0;
                        let base = if is_met { bright_metal_rgb(user_col) } else { user_col };
                        let mut col = [
                            (base[0] * (1.0 + brush * 0.09 + cloud * 0.06)).clamp(0.06, 0.98),
                            (base[1] * (1.0 + brush * 0.09 + cloud * 0.06)).clamp(0.06, 0.98),
                            (base[2] * (1.0 + brush * 0.09 + cloud * 0.06)).clamp(0.06, 0.98),
                        ];
                        let bd = sd_rounded_box((u - 0.5) * aspect, v - 0.5, 0.43 * aspect, 0.40, 0.04);
                        let ridge = 1.0 - sm(0.010, 0.028, bd.abs());
                        let (rm, rh) = corner_rivet(u, v, 0.09, 0.036, aspect);
                        let raise = (tb * 0.52 + ridge * 0.34).min(0.56);
                        let mut h = (0.32 + raise + brush * 0.02).clamp(0.0, 1.0);
                        if rm > 0.0 {
                            h = lerp(h, 0.52 + rh, rm);
                        }
                        // Raised stamped crests polish slightly brighter & smoother than recessed field
                        let polish = (raise * 1.4).clamp(0.0, 1.0);
                        col = col.map(|c| (c * (0.92 + 0.14 * polish)).clamp(if is_met { 0.50 } else { 0.05 }, 0.98));
                        let rg = (0.44 - polish * 0.16 + cloud * 0.32 + brush * 0.14).clamp(0.16, 0.72);

                        arow[x] = col;
                        hrow[x] = h;
                        rrow[x] = rg;
                        mrow[x] = if is_met { 255 } else { 0 };
                    }
                }
            }
        });

    // Multi-radius cavity AO + Scharr normal map scaled cleanly by physical `depth_mm`
    let step1 = (s / 192).max(1) as isize;
    let step2 = (s / 48).max(2) as isize;
    let si = s as isize;
    let at_h = |x: isize, y: isize| height[(y.clamp(0, si - 1) as usize) * s + x.clamp(0, si - 1) as usize];

    let mut albedo_rgb = vec![0u8; n * 3];
    let mut orm_rgb = vec![0u8; n * 3];
    albedo_rgb
        .par_chunks_mut(3)
        .zip(orm_rgb.par_chunks_mut(3))
        .enumerate()
        .for_each(|(i, (a, o))| {
            let x = (i % s) as isize;
            let y = (i / s) as isize;
            let h0 = height[i];
            let mut avg1 = 0.0f32;
            let mut avg2 = 0.0f32;
            for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, 1), (-1, 1), (1, -1)] {
                avg1 += at_h(x + dx * step1, y + dy * step1);
                avg2 += at_h(x + dx * step2, y + dy * step2);
            }
            let cav1 = (avg1 / 8.0 - h0).max(0.0);
            let cav2 = (avg2 / 8.0 - h0).max(0.0);
            let ao = (0.98 - cav1 * 1.8 - cav2 * 1.1).clamp(0.38, 1.0);
            a.copy_from_slice(&albedo_f[i].map(to_u8));
            o.copy_from_slice(&[to_u8(ao), to_u8(rough[i].clamp(0.08, 0.94)), metal_bin[i]]);
        });

    let normal_strength = (depth_mm * 3.8).clamp(1.2, 24.0);
    let normal_rgb = height_to_scharr_normals(&height, s, normal_strength);
    let stats = compute_stats(&albedo_rgb, &normal_rgb, &orm_rgb);
    RawMaps { albedo_rgb, normal_rgb, orm_rgb, stats }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A raised letter catches light from above on its upper edge.
    #[test]
    fn a_raised_bar_leans_out_on_every_side() {
        let s = 16;
        let height: Vec<f32> = (0..s * s).map(|i| if (5..11).contains(&(i % s)) && (5..11).contains(&(i / s)) { 1.0 } else { 0.0 }).collect();
        let n = height_to_scharr_normals(&height, s, 4.0);
        let at = |x: usize, y: usize, k: usize| n[(y * s + x) * 3 + k];
        assert!(at(4, 8, 0) < 100 && at(11, 8, 0) > 156, "left leans left, right leans right");
        assert!(at(8, 4, 1) > 156 && at(8, 11, 1) < 100, "the upper edge leans up, the lower one down");
    }

    #[test]
    fn all_four_relief_styles_have_normal_energy_cavity_ao_and_binary_metal() {
        for (name, params) in [
            ("relief_serial", "SERIAL 0492-A|2.4|2.400|1"),
            ("relief_badge", "HARBOR|2.8|1.600|1"),
            ("relief_stencil", "ACCESS/HIGH TEMP|2.6|1.800|1"),
            ("relief_rubber", "HEAVY DUTY 24R|2.2|2.600|0"),
        ] {
            let raw = generate_relief_maps(256, name, params, &[], 42);
            let n = raw.orm_rgb.len() / 3;
            let mut ao_min = 255u8;
            let mut ao_max = 0u8;
            let mut r_sum = 0.0f64;
            let mut mid_metal = 0usize;
            for px in raw.orm_rgb.chunks_exact(3) {
                ao_min = ao_min.min(px[0]);
                ao_max = ao_max.max(px[0]);
                r_sum += px[1] as f64 / 255.0;
                if px[2] > 50 && px[2] < 205 {
                    mid_metal += 1;
                }
            }
            let r_mean = r_sum / n as f64;
            let r_std = (raw
                .orm_rgb
                .chunks_exact(3)
                .map(|px| {
                    let d = px[1] as f64 / 255.0 - r_mean;
                    d * d
                })
                .sum::<f64>()
                / n as f64)
                .sqrt();
            // Normal tilt energy: verify real beveled normal perturbation (not flat 128,128,255!)
            let tilted = raw
                .normal_rgb
                .chunks_exact(3)
                .filter(|nrm| (nrm[0] as i32 - 128).abs() > 14 || (nrm[1] as i32 - 128).abs() > 14)
                .count();

            assert_eq!(mid_metal, 0, "{name} must have strictly binary metalness");
            assert!(r_std >= 0.05, "{name} rough std {r_std:.4} must be >= 0.05 for pbrcheck");
            assert!(
                ao_max.saturating_sub(ao_min) >= 18,
                "{name} must have real cavity AO contrast, got {ao_min}..{ao_max}"
            );
            assert!(
                tilted >= 250,
                "{name} must have crisp beveled Scharr normal relief, got only {tilted} tilted px"
            );
        }
    }

    fn decoded_slope(normal: &[u8], axis: usize) -> f32 {
        (normal[axis] as f32 - 127.5) / (normal[2] as f32 - 127.5)
    }

    /// The same smooth height ramp in normalized image coordinates needs the
    /// same calibrated tangent slope, not one quarter of it at 4K.
    #[test]
    fn smooth_relief_slope_survives_higher_resolution() {
        let strength = 2.4_f32 * 3.8;
        let sample = |s: usize, axis: usize, sign: f32| {
            let height: Vec<f32> = (0..s*s).map(|i| {
                let v = if axis == 0 { i % s } else { i / s };
                (0.5 + sign * 64.0 * ((v as f32 + 0.5) / s as f32 - 0.5)).clamp(0.0, 1.0)
            }).collect();
            let normals = height_to_scharr_normals(&height, s, strength);
            let i = ((s/2)*s + s/2)*3;
            decoded_slope(&normals[i..i+3], axis)
        };
        for axis in [0, 1] {
            for sign in [-1.0, 1.0] {
                let reference = sample(1024, axis, sign);
                assert!((reference.abs() - 0.57).abs() < 0.02);
                assert_eq!(reference.signum(), if axis == 0 { -sign } else { sign });
                for size in [2048, 4096] {
                    let actual = sample(size, axis, sign);
                    eprintln!("ramp axis={axis} sign={sign} size={size}: 1024={reference:.5} actual={actual:.5}");
                    assert!((actual-reference).abs() < 0.02, "resolution {size} changed the calibrated slope");
                }
            }
        }
    }

    fn median_border_y_slope(raw: &RawMaps, s: usize) -> f32 {
        let mut slopes = Vec::new();
        for y in (0.078*s as f32).ceil() as usize..(0.083*s as f32).floor() as usize {
            for x in (0.40*s as f32).ceil() as usize..(0.60*s as f32).floor() as usize {
                let at = (y*s+x)*3;
                slopes.push(decoded_slope(&raw.normal_rgb[at..at+3], 1));
            }
        }
        slopes.sort_by(f32::total_cmp);
        slopes[slopes.len()/2]
    }

    fn text_slope_p95(raw: &RawMaps, s: usize) -> f32 {
        let mut slopes = Vec::new();
        for y in (0.35*s as f32) as usize..(0.65*s as f32) as usize {
            for x in (0.25*s as f32) as usize..(0.75*s as f32) as usize {
                let at = (y*s+x)*3;
                let px = &raw.normal_rgb[at..at+3];
                slopes.push(decoded_slope(px,0).hypot(decoded_slope(px,1)));
            }
        }
        slopes.sort_by(f32::total_cmp);
        slopes[slopes.len()*95/100]
    }

    #[test]
    fn relief_stickers_render_at_the_full_4096_they_were_asked_for() {
        use sha2::{Digest,Sha256};
        let generate = |size| generate_relief_maps(size, "relief_serial", "SN 1|2.4|2.400|1", &[], 7);
        let raw = generate(4096);
        for map in [&raw.albedo_rgb, &raw.normal_rgb, &raw.orm_rgb] {
            assert_eq!(map.len(), 4096 * 4096 * 3);
        }
        let low = generate(1024);
        let small = generate(256);
        for (size,maps) in [(256,&small),(1024,&low),(4096,&raw)] {
            eprintln!("serial {size}: albedo={:x} normal={:x} orm={:x}", Sha256::digest(&maps.albedo_rgb), Sha256::digest(&maps.normal_rgb), Sha256::digest(&maps.orm_rgb));
        }
        let a = median_border_y_slope(&low,1024);
        let b = median_border_y_slope(&raw,4096);
        let text_a = text_slope_p95(&low,1024);
        let text_b = text_slope_p95(&raw,4096);
        eprintln!("actual border signed slope: 1024={a:.5} 4096={b:.5}; text p95: 1024={text_a:.5} 4096={text_b:.5}");
        assert!(a.abs()>0.1 && text_a>0.05, "reference must have visible relief");
        assert!(b.signum()==a.signum() && (b/a - 1.0).abs()<0.20, "4K bevel should keep the reference normal slope");
        assert!((text_b/text_a - 1.0).abs()<0.30, "4K lettering should keep comparable normal tilt");
    }
}
