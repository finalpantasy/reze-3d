//! Periodic multi-scale height, OpenGL `+Y` tangent normal, cavity AO, and ORM synthesis.
//!
//! All spatial operators (Scharr derivatives, box blurs, Poisson solver,
//! 8-direction horizon AO) wrap indices strictly modulo `(W, H)` so every
//! output map is mathematically seamless across tile edges.

use rayon::prelude::*;

use crate::delight::luminance;
use crate::{MaterialProfile, RgbImage};

#[derive(Clone, Debug)]
pub struct PbrMaps {
    pub width: usize,
    pub height: usize,
    /// Seamless normalized heightfield in `[0, 1]`.
    pub height_map: Vec<f32>,
    /// Seamless OpenGL `+Y` tangent-space unit normals (`n.z > 0`, `|n| ~= 1`).
    pub normals: Vec<[f32; 3]>,
    /// Seamless periodic cavity AO in `[0, 1]`.
    pub ao: Vec<f32>,
    /// Seamless linear roughness in `[0, 1]`.
    pub roughness: Vec<f32>,
    /// Seamless linear metallic in `[0, 1]`.
    pub metallic: Vec<f32>,
}

/// Synthesize seamless height, normal, AO, roughness, and metallic maps.
pub fn synthesize_maps(albedo: &RgbImage, profile: &MaterialProfile) -> PbrMaps {
    let w = albedo.width;
    let h = albedo.height;
    let n = w * h;

    let lum: Vec<f32> = albedo.pixels.iter().map(|&p| luminance(p)).collect();
    let sat: Vec<f32> = albedo
        .pixels
        .iter()
        .map(|&p| {
            let hi = p[0].max(p[1]).max(p[2]);
            let lo = p[0].min(p[1]).min(p[2]);
            if hi > 1e-4 { (hi - lo) / hi } else { 0.0 }
        })
        .collect();

    // Base relief combines luminance with optional chromatic saturation cues
    // (helps separate mortar joints or rust patches from base substrate).
    let mut raw_cue = vec![0.0_f32; n];
    let mean_lum = lum.iter().sum::<f32>() / n.max(1) as f32;
    let mean_sat = sat.iter().sum::<f32>() / n.max(1) as f32;
    for i in 0..n {
        raw_cue[i] = (lum[i] - mean_lum) * profile.lum_to_height
            + (sat[i] - mean_sat) * profile.sat_to_height;
    }

    // Periodic multi-scale Scharr gradients -> periodic Poisson integration.
    let r_fine = 1usize;
    let r_mid = (w.min(h) / 48).max(3);
    let r_broad = (w.min(h) / 14).max(8);

    let b_fine = blur_periodic(&raw_cue, w, h, r_fine);
    let b_mid = blur_periodic(&raw_cue, w, h, r_mid);
    let b_broad = blur_periodic(&raw_cue, w, h, r_broad);

    let mut bandpass = vec![0.0_f32; n];
    for i in 0..n {
        let fine = raw_cue[i] - b_fine[i];
        let mid = b_fine[i] - b_mid[i];
        let broad = b_mid[i] - b_broad[i];
        bandpass[i] = fine * profile.hf_detail_weight + mid * 0.85 + broad * 0.45;
    }

    let (gx, gy) = scharr_periodic(&bandpass, w, h);
    let div = periodic_divergence(&gx, &gy, w, h);
    let solved = solve_periodic_poisson(&div, w, h);

    let height_map = normalize_height(&solved, &bandpass, profile.height_contrast);
    // Lightly suppress 1-pixel albedo/JPEG grain before computing tangent normals.
    let height_for_normal = blur_periodic_single(&height_map, w, h);
    let (hdx, hdy) = scharr_periodic(&height_for_normal, w, h);

    // OpenGL +Y tangent-space normal: image +y points down, tangent +Y points up.
    let n_scale = profile.normal_strength;
    let normals: Vec<[f32; 3]> = (0..n)
        .map(|i| {
            let nx = -hdx[i] * n_scale;
            let ny = hdy[i] * n_scale;
            let nz = 1.0_f32;
            let inv = 1.0 / (nx * nx + ny * ny + nz * nz).sqrt();
            [nx * inv, ny * inv, nz * inv]
        })
        .collect();

    let ao_radius = ((w.min(h) as f32) * profile.ao_radius_frac).round().clamp(4.0, 24.0) as usize;
    let ao_raw = compute_periodic_cavity_ao(&height_map, w, h, ao_radius, profile.ao_strength);
    let ao = blur_periodic_single(&ao_raw, w, h);

    let micro_grad: Vec<f32> = (0..n)
        .map(|i| (hdx[i] * hdx[i] + hdy[i] * hdy[i]).sqrt())
        .collect();
    let max_grad = micro_grad
        .iter()
        .copied()
        .fold(0.0_f32, f32::max)
        .max(1e-4);

    let mut roughness = Vec::with_capacity(n);
    let mut metallic = Vec::with_capacity(n);
    for i in 0..n {
        let cav = 1.0 - ao[i];
        let low_h = 1.0 - height_map[i];
        let mg = (micro_grad[i] / max_grad).clamp(0.0, 1.0);
        let r = profile.roughness_base
            + profile.roughness_range * (0.45 * (low_h - 0.5) + 0.40 * cav + 0.15 * mg);
        roughness.push(r.clamp(profile.roughness_min, profile.roughness_max));

        let m = if profile.metallic_max <= 0.0 {
            0.0
        } else if profile.metallic_base >= 0.8 {
            // Bare metal loses subtle metallicity only in oxidized crevices.
            (profile.metallic_base - cav * 0.10).clamp(profile.metallic_min, profile.metallic_max)
        } else {
            // Painted metal exposes slight bare-metal sheen along raised worn ridges.
            let wear = (height_map[i] - 0.55).max(0.0) * 0.45 + mg * 0.15;
            (profile.metallic_base + wear).clamp(profile.metallic_min, profile.metallic_max)
        };
        metallic.push(m);
    }

    PbrMaps {
        width: w,
        height: h,
        height_map,
        normals,
        ao,
        roughness,
        metallic,
    }
}

/// 8-direction periodic horizon-based cavity Ambient Occlusion.
fn compute_periodic_cavity_ao(
    height: &[f32],
    w: usize,
    h: usize,
    radius: usize,
    strength: f32,
) -> Vec<f32> {
    const DIRS: [(f32, f32); 8] = [
        (1.0, 0.0),
        (-1.0, 0.0),
        (0.0, 1.0),
        (0.0, -1.0),
        (0.707_106_77, 0.707_106_77),
        (-0.707_106_77, 0.707_106_77),
        (0.707_106_77, -0.707_106_77),
        (-0.707_106_77, -0.707_106_77),
    ];
    let steps = radius.min(12).max(4);
    let step_len = radius as f32 / steps as f32;
    let wi = w as isize;
    let hi = h as isize;
    let h_world = radius as f32 * 0.42;

    let mut out = vec![1.0_f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let row_off = y * w;
        for x in 0..w {
            let h0 = height[row_off + x];
            let mut occ = 0.0_f32;
            for &(dx, dy) in &DIRS {
                let mut max_sin = 0.0_f32;
                for s in 1..=steps {
                    let dist = s as f32 * step_len;
                    let sx = (x as f32 + dx * dist).round() as isize;
                    let sy = (y as f32 + dy * dist).round() as isize;
                    let wx = sx.rem_euclid(wi) as usize;
                    let wy = sy.rem_euclid(hi) as usize;
                    let dh = (height[wy * w + wx] - h0) * h_world;
                    if dh > 0.0 {
                        let sin_elev = dh / (dist * dist + dh * dh).sqrt();
                        let atten = 1.0 - (s as f32 / (steps as f32 + 1.0)).powi(2);
                        let val = sin_elev * atten;
                        if val > max_sin {
                            max_sin = val;
                        }
                    }
                }
                occ += max_sin;
            }
            let mean_occ = (occ / 8.0) * strength;
            row[x] = (1.0 - mean_occ).clamp(0.18, 1.0);
        }
    });
    out
}

/// Periodic Scharr derivative pair `(dh/dx, dh/dy)`.
pub fn scharr_periodic(field: &[f32], w: usize, h: usize) -> (Vec<f32>, Vec<f32>) {
    let mut gx = vec![0.0_f32; w * h];
    let mut gy = vec![0.0_f32; w * h];
    let inv = 1.0 / 32.0;
    for y in 0..h {
        let ym = if y > 0 { y - 1 } else { h - 1 };
        let yp = if y + 1 < h { y + 1 } else { 0 };
        for x in 0..w {
            let xm = if x > 0 { x - 1 } else { w - 1 };
            let xp = if x + 1 < w { x + 1 } else { 0 };

            let tl = field[ym * w + xm];
            let tc = field[ym * w + x];
            let tr = field[ym * w + xp];
            let ml = field[y * w + xm];
            let mr = field[y * w + xp];
            let bl = field[yp * w + xm];
            let bc = field[yp * w + x];
            let br = field[yp * w + xp];

            gx[y * w + x] = (3.0 * (tr + br - tl - bl) + 10.0 * (mr - ml)) * inv;
            gy[y * w + x] = (3.0 * (bl + br - tl - tr) + 10.0 * (bc - tc)) * inv;
        }
    }
    (gx, gy)
}

fn periodic_divergence(gx: &[f32], gy: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut div = vec![0.0_f32; w * h];
    for y in 0..h {
        let ym = if y > 0 { y - 1 } else { h - 1 };
        let yp = if y + 1 < h { y + 1 } else { 0 };
        for x in 0..w {
            let xm = if x > 0 { x - 1 } else { w - 1 };
            let xp = if x + 1 < w { x + 1 } else { 0 };
            div[y * w + x] =
                0.5 * (gx[y * w + xp] - gx[y * w + xm]) + 0.5 * (gy[yp * w + x] - gy[ym * w + x]);
        }
    }
    let mean = div.iter().sum::<f32>() / (w * h).max(1) as f32;
    for v in &mut div {
        *v -= mean;
    }
    div
}

/// FFT-free coarse-to-fine periodic Poisson solver (`Laplacian(h) = div` on torus).
fn solve_periodic_poisson(div: &[f32], w: usize, h: usize) -> Vec<f32> {
    if w < 8 || h < 8 {
        return vec![0.0; w * h];
    }
    let mut grid = if w >= 32 && h >= 32 {
        let cw = w / 2;
        let ch = h / 2;
        let mut cdiv = vec![0.0_f32; cw * ch];
        for y in 0..ch {
            let sy = y * 2;
            for x in 0..cw {
                let sx = x * 2;
                let avg = 0.25
                    * (div[sy * w + sx]
                        + div[sy * w + (sx + 1) % w]
                        + div[((sy + 1) % h) * w + sx]
                        + div[((sy + 1) % h) * w + (sx + 1) % w]);
                // Scale divergence by h_coarse^2 / h_fine^2 = 4.0.
                cdiv[y * cw + x] = avg * 4.0;
            }
        }
        let coarse = solve_periodic_poisson_rbgs(&cdiv, cw, ch, 28, None);
        upsample_periodic_bilinear(&coarse, cw, ch, w, h)
    } else {
        vec![0.0; w * h]
    };
    grid = solve_periodic_poisson_rbgs(div, w, h, 24, Some(grid));
    grid
}

fn solve_periodic_poisson_rbgs(
    div: &[f32],
    w: usize,
    h: usize,
    iters: usize,
    init: Option<Vec<f32>>,
) -> Vec<f32> {
    let mut u = init.unwrap_or_else(|| vec![0.0_f32; w * h]);
    for _ in 0..iters {
        for parity in 0..2 {
            for y in 0..h {
                let ym = if y > 0 { y - 1 } else { h - 1 };
                let yp = if y + 1 < h { y + 1 } else { 0 };
                let row = y * w;
                let start = (y + parity) & 1;
                let mut x = start;
                while x < w {
                    let xm = if x > 0 { x - 1 } else { w - 1 };
                    let xp = if x + 1 < w { x + 1 } else { 0 };
                    let sum_n = u[row + xm] + u[row + xp] + u[ym * w + x] + u[yp * w + x];
                    u[row + x] = 0.25 * (sum_n - div[row + x]);
                    x += 2;
                }
            }
        }
    }
    let mean = u.iter().sum::<f32>() / u.len().max(1) as f32;
    for v in &mut u {
        *v -= mean;
    }
    u
}

fn upsample_periodic_bilinear(src: &[f32], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<f32> {
    let mut out = vec![0.0_f32; dw * dh];
    let sx = sw as f32 / dw as f32;
    let sy = sh as f32 / dh as f32;
    for y in 0..dh {
        let fy = (y as f32 + 0.5) * sy - 0.5;
        let iy = fy.floor() as isize;
        let ty = fy - iy as f32;
        let y0 = iy.rem_euclid(sh as isize) as usize;
        let y1 = (y0 + 1) % sh;
        for x in 0..dw {
            let fx = (x as f32 + 0.5) * sx - 0.5;
            let ix = fx.floor() as isize;
            let tx = fx - ix as f32;
            let x0 = ix.rem_euclid(sw as isize) as usize;
            let x1 = (x0 + 1) % sw;
            let top = src[y0 * sw + x0] * (1.0 - tx) + src[y0 * sw + x1] * tx;
            let bot = src[y1 * sw + x0] * (1.0 - tx) + src[y1 * sw + x1] * tx;
            out[y * dw + x] = top * (1.0 - ty) + bot * ty;
        }
    }
    out
}

fn normalize_height(solved: &[f32], bandpass: &[f32], contrast: f32) -> Vec<f32> {
    let mut combined: Vec<f32> = solved
        .iter()
        .zip(bandpass.iter())
        .map(|(&s, &b)| s * 0.72 + b * 0.28)
        .collect();
    let max_abs = combined.iter().fold(0.0_f32, |m, &v| m.max(v.abs()));
    if max_abs < 1e-5 {
        return vec![0.5; combined.len()];
    }
    let step = (combined.len() / 8192).max(1);
    let mut sample: Vec<f32> = combined.iter().step_by(step).copied().collect();
    sample.sort_by(|a, b| a.total_cmp(b));
    let last = sample.len().saturating_sub(1);
    let lo = sample[((last as f32) * 0.02).round() as usize];
    let hi = sample[((last as f32) * 0.98).round() as usize];
    let span = (hi - lo).max(1e-4);
    for v in &mut combined {
        let t = ((*v - lo) / span - 0.5) * contrast + 0.5;
        *v = t.clamp(0.0, 1.0);
    }
    combined
}

fn blur_periodic(src: &[f32], w: usize, h: usize, radius: usize) -> Vec<f32> {
    let mut cur = src.to_vec();
    let mut tmp = vec![0.0_f32; w * h];
    let r = radius.min(w / 2).min(h / 2);
    if r == 0 {
        return cur;
    }
    let inv = 1.0 / (2 * r + 1) as f32;
    let wi = w as isize;
    let hi = h as isize;
    let ri = r as isize;
    for _ in 0..2 {
        for y in 0..h {
            let row = y * w;
            let mut acc = 0.0_f32;
            for k in -ri..=ri {
                acc += cur[row + k.rem_euclid(wi) as usize];
            }
            tmp[row] = acc * inv;
            for x in 1..w {
                let x_out = (x as isize - ri - 1).rem_euclid(wi) as usize;
                let x_in = (x as isize + ri).rem_euclid(wi) as usize;
                acc += cur[row + x_in] - cur[row + x_out];
                tmp[row + x] = acc * inv;
            }
        }
        for x in 0..w {
            let mut acc = 0.0_f32;
            for k in -ri..=ri {
                acc += tmp[k.rem_euclid(hi) as usize * w + x];
            }
            cur[x] = acc * inv;
            for y in 1..h {
                let y_out = (y as isize - ri - 1).rem_euclid(hi) as usize;
                let y_in = (y as isize + ri).rem_euclid(hi) as usize;
                acc += tmp[y_in * w + x] - tmp[y_out * w + x];
                cur[y * w + x] = acc * inv;
            }
        }
    }
    cur
}

fn blur_periodic_single(src: &[f32], w: usize, h: usize) -> Vec<f32> {
    let mut out = vec![0.0_f32; w * h];
    for y in 0..h {
        let ym = if y > 0 { y - 1 } else { h - 1 };
        let yp = if y + 1 < h { y + 1 } else { 0 };
        for x in 0..w {
            let xm = if x > 0 { x - 1 } else { w - 1 };
            let xp = if x + 1 < w { x + 1 } else { 0 };
            out[y * w + x] = (src[y * w + x] * 4.0
                + src[y * w + xm]
                + src[y * w + xp]
                + src[ym * w + x]
                + src[yp * w + x])
                * 0.125;
        }
    }
    out
}
