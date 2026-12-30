//! Clean-room pure-Rust 2D UV decal, industrial warning placard, analog gauge dial, and
//! CJK-friendly sign panel PBR texture generator (`albedo_rgb`, `normal_rgb`, `orm_rgb`).

use crate::glyphs::eval_text_sdf;
use crate::noise::{height_to_normals, Fbm};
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
fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

#[inline]
fn sm(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let (pax, pay) = (px - ax, py - ay);
    let (bax, bay) = (bx - ax, by - ay);
    let d2 = bax * bax + bay * bay;
    let h = if d2 > 1e-10 {
        ((pax * bax + pay * bay) / d2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (pax - bax * h).hypot(pay - bay * h)
}

#[inline]
fn sd_rounded_box(px: f32, py: f32, bx: f32, by: f32, r: f32) -> f32 {
    let qx = px.abs() - bx + r;
    let qy = py.abs() - by + r;
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

/// Rasterize a line of UTF-8 / CJK text centered at `(cx, cy)` (in normalized `[0, 1]^2` UV space,
/// `v` down) with target height `h_uv` and maximum width `max_w_uv`, into a coverage mask `[0..1]`.
/// Uses `reze_text::line` (TrueType + CJK system font fallback) with 4x supersampled scanline
/// even-odd fill, falling back cleanly to `glyphs.rs` vector SDF if no font is present.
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

        // Collect all edges in pixel coordinates (u right, v down => flip glyph y!)
        struct Edge {
            x0: f32,
            y0: f32,
            x1: f32,
            y1: f32,
        }
        let mut edges: Vec<Edge> = Vec::new();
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
            let mut xs: Vec<f32> = Vec::with_capacity(64);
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
                        let xa = pair[0];
                        let xb = pair[1];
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

    // Fallback: clean-room ASCII vector SDF from `glyphs.rs`
    let rect = [
        cx - max_w_uv * 0.5,
        cy - h_uv * 0.5,
        cx + max_w_uv * 0.5,
        cy + h_uv * 0.5,
    ];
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

/// Draw 4 aspect-ratio-corrected circular embossed corner rivets onto `(albedo, height, rough)`.
#[inline]
fn corner_rivets(u: f32, v: f32, inset_v: f32, r_rivet_v: f32, aspect: f32) -> (f32, f32) {
    let asp = aspect.clamp(0.25, 8.0);
    let inset_u = (inset_v / asp).clamp(0.015, 0.25);
    let mut best_mask = 0.0f32;
    let mut best_h = 0.0f32;
    for &(rx, ry) in &[
        (inset_u, inset_v),
        (1.0 - inset_u, inset_v),
        (inset_u, 1.0 - inset_v),
        (1.0 - inset_u, 1.0 - inset_v),
    ] {
        let dx = (u - rx) * asp;
        let dy = v - ry;
        if dx.abs() >= r_rivet_v || dy.abs() >= r_rivet_v { continue; }
        let d = dx.hypot(dy);
        let mask = 1.0 - sm(r_rivet_v * 0.88, r_rivet_v, d);
        if mask > best_mask {
            best_mask = mask;
            let dome = (1.0 - (d / r_rivet_v).min(1.0).powi(2)).sqrt();
            // Subtle screw slot across dome in aspect-true space
            let slot = 1.0 - sm(r_rivet_v * 0.14, r_rivet_v * 0.22, (dx * 0.707 + dy * 0.707).abs());
            best_h = (dome * 0.32 - slot * 0.12).max(0.0);
        }
    }
    (best_mask, best_h)
}

/// Dispatch `decal_gauge`, `decal_warning`, and `decal_plate` recipes into calibrated PBR maps.
pub fn generate_decal_maps(
    size: u32,
    name: &str,
    params: &str,
    colors: &[[f32; 3]],
    seed: u64,
) -> RawMaps {
    let s = size.clamp(128, crate::MAX_TEXTURE_SIZE) as usize;
    match name {
        "decal_gauge" => render_gauge_dial(s, params, colors, seed),
        "decal_warning" => render_warning_placard(s, params, colors, seed),
        _ => render_decal_plate(s, params, colors, seed),
    }
}

// Periodic grids use integer sample coordinates. The odd samples on a
// double-size grid are exactly the original (x + 0.5) / size centers,
// including maps whose dimensions aren't powers of two.
struct Enamel {
    cloud: Fbm<4>,
    micro: Fbm<3>,
}

impl Enamel {
    fn new(size: usize, cloud: (usize, u64), micro: (usize, u64)) -> Self {
        Self {
            cloud: Fbm::new(2 * size, cloud.0, cloud.1),
            micro: Fbm::new(2 * size, micro.0, micro.1),
        }
    }

    #[inline]
    fn at(&self, x: usize, y: usize) -> (f32, f32) {
        let (i, j) = (2 * x + 1, 2 * y + 1);
        (self.cloud.at(i, j) - 0.5, self.micro.at(i, j) - 0.5)
    }
}

// Only height needs full precision for the second pass. Colors and
// roughness have already reached their final precision in the first.
fn finalize_decal(
    size: usize,
    albedo: Vec<[u8; 3]>,
    height: &[f32],
    mut orm: Vec<[u8; 3]>,
    normal_strength: f32,
) -> RawMaps {
    let step = (size / 128).max(1);
    let offsets: Vec<_> = (0..size).map(|x| [
        x.saturating_sub(2 * step), (x + 2 * step).min(size - 1),
        x.saturating_sub(step), (x + step).min(size - 1),
    ]).collect();
    let squared: Vec<_> = (0..size).map(|x| {
        let d = (x as f32 / size as f32 - 0.5) * 2.0;
        d * d
    }).collect();

    orm.par_chunks_mut(size).enumerate().for_each(|(y, row)| {
        let [top, bottom, up, down] = offsets[y].map(|v| v * size);
        let center = y * size;
        for (x, pixel) in row.iter_mut().enumerate() {
            let [left2, right2, left, right] = offsets[x];
            // Keep the eight additions in the original order at borders, too.
            let around = height[center + left2] + height[center + right2]
                + height[top + x] + height[bottom + x]
                + height[up + left] + height[down + right]
                + height[down + left] + height[up + right];
            let h = height[center + x];
            let edge_ao = (squared[x] + squared[y]).min(2.0) * 0.045;
            let ao = 0.98 - edge_ao - (around / 8.0 - h).max(0.0) * 1.25 + (h - 0.5) * 0.12;
            pixel[0] = to_u8(ao.clamp(0.45, 1.0));
        }
    });

    let albedo_rgb = albedo.into_flattened();
    let orm_rgb = orm.into_flattened();
    let normal_rgb = height_to_normals(height, size as u32, normal_strength);
    let stats = compute_stats(&albedo_rgb, &normal_rgb, &orm_rgb);
    RawMaps { albedo_rgb, normal_rgb, orm_rgb, stats }
}

// Gauge height features (bezel, needle and pivot) are defined in UV distances.
// Restore their original 1024px normal-map calibration at denser sampling;
// keep the lower-resolution recipes and pixel-sized placard lettering untouched.
fn gauge_normal_strength(size: usize) -> f32 {
    if size > 1024 { 1.4 * (size as f32 / 1024.0) } else { 1.4 }
}

/// Render a crisp circular analog pressure/voltage/temperature gauge dial face (`decal_gauge`).
/// `params` format: `"value|unit|max_val|label"` (e.g. `"0.68|kPa|100|PRESSURE"`).
fn render_gauge_dial(size: usize, params: &str, colors: &[[f32; 3]], seed: u64) -> RawMaps {
    let parts: Vec<&str> = params.split('|').collect();
    let value = parts
        .first()
        .and_then(|s| s.parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(0.65)
        .clamp(0.0, 1.0);
    let unit = parts.get(1).copied().filter(|s| !s.is_empty()).unwrap_or("kPa");
    let max_val = parts
        .get(2)
        .and_then(|s| s.parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(100.0);
    let label = parts.get(3).copied().filter(|s| !s.is_empty()).unwrap_or("PRESSURE");

    let face_col = colors.first().copied().unwrap_or([0.95, 0.93, 0.87]);
    let bezel_col = colors.get(1).copied().unwrap_or([0.16, 0.18, 0.20]);
    let ink_col = [0.08f32, 0.09, 0.10];
    let red_col = [0.78f32, 0.12, 0.10];

    let n = size * size;
    let mut text_mask = vec![0.0f32; n];

    // Rasterize scale numbers around the 270-degree dial (-135 deg to +135 deg from top)
    let major_labels = 6usize; // 0, 20, 40, 60, 80, 100
    for k in 0..major_labels {
        let frac = k as f32 / (major_labels - 1) as f32;
        let ang = (-135.0 + frac * 270.0).to_radians();
        let lx = 0.5 + ang.sin() * 0.295;
        let ly = 0.5 - ang.cos() * 0.295;
        let num_val = (frac * max_val).round() as i32;
        let txt = format!("{num_val}");
        rasterize_text_mask(size, &txt, lx, ly, 0.056, 0.13, 1.0, &mut text_mask);
    }
    // Center unit & lower label (placed cleanly above 0/100 scale numbers with zero overlap!)
    rasterize_text_mask(size, unit, 0.5, 0.36, 0.062, 0.22, 1.0, &mut text_mask);
    rasterize_text_mask(size, label, 0.5, 0.625, 0.036, 0.24, 1.0, &mut text_mask);

    let needle_ang = (-135.0 + value * 270.0).to_radians();
    let (nsin, ncos) = (needle_ang.sin(), needle_ang.cos());
    let (nx_tip, ny_tip) = (0.5 + nsin * 0.355, 0.5 - ncos * 0.355);
    let (nx_tail, ny_tail) = (0.5 - nsin * 0.095, 0.5 + ncos * 0.095);

    let grain = Enamel::new(size, (6, seed.wrapping_add(11)), (28, seed.wrapping_add(23)));
    let mut albedo = vec![[0u8; 3]; n];
    let mut height = vec![0.0f32; n];
    let mut orm = vec![[0u8; 3]; n];

    albedo
        .par_chunks_mut(size)
        .zip(height.par_chunks_mut(size))
        .zip(orm.par_chunks_mut(size))
        .enumerate()
        .for_each(|(y, ((arow, hrow), rrow))| {
            let v = (y as f32 + 0.5) / size as f32;
            let dy = v - 0.5;
            for x in 0..size {
                let u = (x as f32 + 0.5) / size as f32;
                let dx = u - 0.5;
                let r = dx.hypot(dy);
                // Only the scale, ticks and danger arc need the angle.
                let deg = if (0.35..=0.42).contains(&r) {
                    dx.atan2(-dy).to_degrees()
                } else { 180.0 };

                // Realistic micro-roughness variation across glass/enamel/bezel (std_dev >= 0.06)
                let (cloud, micro) = grain.at(x, y);

                // Start with warm ivory enamel dial face + subtle inner rim shading
                let rim_ao = 1.0 - sm(0.38, 0.435, r) * 0.22;
                let mut col = [
                    face_col[0] * rim_ao * (1.0 + cloud * 0.03),
                    face_col[1] * rim_ao * (1.0 + cloud * 0.03),
                    face_col[2] * rim_ao * (1.0 + cloud * 0.03),
                ];
                let mut h = 0.36 + micro * 0.02;
                let mut rg = (0.28 + cloud * 0.36 + micro * 0.20).clamp(0.14, 0.54);

                // Red danger zone arc (75%..100% of 270 deg => +67.5 deg to +135 deg)
                if (67.5..=135.0).contains(&deg) {
                    let arc_m = (1.0 - sm(0.012, 0.016, (r - 0.398).abs())) * 0.95;
                    col = lerp3(col, red_col, arc_m);
                }

                // Dial scale arc line + 50 minor ticks + 10 major ticks
                if (-136.5..=136.5).contains(&deg) {
                    let ring_m = 1.0 - sm(0.0025, 0.0045, (r - 0.408).abs());
                    col = lerp3(col, ink_col, ring_m * 0.85);

                    let frac = (deg + 135.0) / 270.0;
                    if (0.0..=1.0).contains(&frac) {
                        // Major ticks (11 ticks: 0, 10, 20, ..., 100)
                        let maj_pos = frac * 10.0;
                        let maj_dist = (maj_pos - maj_pos.round()).abs() * (270.0f32 / 10.0).to_radians() * r;
                        if (0.352..=0.412).contains(&r) {
                            let tm = 1.0 - sm(0.0042, 0.0062, maj_dist);
                            let tcol = if frac >= 0.74 { red_col } else { ink_col };
                            col = lerp3(col, tcol, tm);
                            rg = lerp(rg, 0.46, tm * 0.6);
                        }
                        // Minor ticks (50 ticks)
                        let min_pos = frac * 50.0;
                        let min_dist = (min_pos - min_pos.round()).abs() * (270.0f32 / 50.0).to_radians() * r;
                        if (0.376..=0.410).contains(&r) {
                            let tm = 1.0 - sm(0.0018, 0.0032, min_dist);
                            col = lerp3(col, ink_col, tm * 0.85);
                        }
                    }
                }

                // Crisp rasterized scale numbers, unit, and label
                let tm = text_mask[y * size + x];
                if tm > 0.0 {
                    col = lerp3(col, ink_col, tm);
                    rg = lerp(rg, 0.48, tm * 0.5);
                }

                // Needle soft drop shadow + tapered crimson indicator needle
                let sh_d = sd_segment(u - 0.010, v - 0.012, nx_tail, ny_tail, nx_tip, ny_tip);
                let sh_m = (1.0 - sm(0.006, 0.022, sh_d)) * 0.35;
                col = lerp3(col, [0.15, 0.14, 0.13], sh_m);

                let nd = sd_segment(u, v, nx_tail, ny_tail, nx_tip, ny_tip);
                let along = ((u - 0.5) * nsin + (0.5 - v) * ncos + 0.095) / 0.45;
                let half_w = lerp(0.014, 0.0035, along.clamp(0.0, 1.0));
                let nm = 1.0 - sm(half_w * 0.75, half_w, nd);
                if nm > 0.0 {
                    col = lerp3(col, red_col, nm);
                    h = lerp(h, 0.54, nm);
                    rg = lerp(rg, 0.30, nm);
                }

                // Central needle pivot cap
                let cap_m = 1.0 - sm(0.034, 0.040, r);
                if cap_m > 0.0 {
                    let cap_hl = 1.0 - sm(0.005, 0.024, (dx + 0.008).hypot(dy + 0.008));
                    let ccol = lerp3(bezel_col, [0.42, 0.45, 0.48], cap_hl * 0.5);
                    col = lerp3(col, ccol, cap_m);
                    h = lerp(h, 0.68, cap_m);
                    rg = lerp(rg, 0.36, cap_m);
                }

                // Outer raised satin-painted metal bezel ring (r >= 0.432)
                let bez_m = sm(0.430, 0.438, r);
                if bez_m > 0.0 {
                    let crown = 1.0 - ((r - 0.468) / 0.036).powi(2).min(1.0);
                    let bcol = [
                        bezel_col[0] * (0.85 + 0.25 * crown + cloud * 0.08),
                        bezel_col[1] * (0.85 + 0.25 * crown + cloud * 0.08),
                        bezel_col[2] * (0.85 + 0.25 * crown + cloud * 0.08),
                    ];
                    col = lerp3(col, bcol, bez_m);
                    h = lerp(h, 0.72 + crown * 0.24, bez_m);
                    rg = lerp(rg, (0.40 + cloud * 0.16 + micro * 0.10).clamp(0.24, 0.60), bez_m);
                }

                arow[x] = col.map(to_u8);
                hrow[x] = h;
                rrow[x][1] = to_u8(rg.clamp(0.08, 0.92));
            }
        });

    drop(text_mask);
    finalize_decal(size, albedo, &height, orm, gauge_normal_strength(size))
}

/// Render a high-contrast ANSI/JIS industrial safety warning placard (`decal_warning`).
/// `params` format: `"title|subtitle"` (e.g. `"CAUTION|HIGH VOLTAGE"` or `"高圧危険|HIGH VOLTAGE 240V"`).
fn render_warning_placard(size: usize, params: &str, colors: &[[f32; 3]], seed: u64) -> RawMaps {
    let parts: Vec<&str> = params.split('|').collect();
    let title = parts.first().copied().filter(|s| !s.is_empty()).unwrap_or("CAUTION");
    let subtitle = parts.get(1).copied().filter(|s| !s.is_empty()).unwrap_or("HIGH VOLTAGE");
    let aspect = parts
        .get(2)
        .and_then(|s| s.parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v > 0.1)
        .unwrap_or(1.6);

    let bg_col = colors.first().copied().unwrap_or([0.95, 0.77, 0.10]); // Safety yellow
    let fg_col = colors.get(1).copied().unwrap_or([0.08, 0.08, 0.09]); // Industrial charcoal black
    let rivet_col = [0.62f32, 0.64, 0.67];

    let n = size * size;
    let mut title_mask = vec![0.0f32; n];
    let mut sub_mask = vec![0.0f32; n];

    // Bold title inside top header bar (v in 0.11..0.37)
    rasterize_text_mask(size, title, 0.50, 0.24, 0.175, 0.76, aspect, &mut title_mask);

    // Subtitle on right half of lower body (supports 2 lines split on '/' or '\n')
    let sub_lines: Vec<&str> = subtitle
        .split(['\n', '/'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if sub_lines.len() >= 2 {
        rasterize_text_mask(size, sub_lines[0], 0.655, 0.56, 0.120, 0.43, aspect, &mut sub_mask);
        rasterize_text_mask(size, sub_lines[1], 0.655, 0.74, 0.110, 0.43, aspect, &mut sub_mask);
    } else if let Some(line1) = sub_lines.first() {
        rasterize_text_mask(size, line1, 0.655, 0.65, 0.130, 0.43, aspect, &mut sub_mask);
    }

    let grain = Enamel::new(size, (5, seed.wrapping_add(31)), (24, seed.wrapping_add(47)));
    let mut albedo = vec![[0u8; 3]; n];
    let mut height = vec![0.0f32; n];
    let mut orm = vec![[0u8; 3]; n];

    albedo
        .par_chunks_mut(size)
        .zip(height.par_chunks_mut(size))
        .zip(orm.par_chunks_mut(size))
        .enumerate()
        .for_each(|(y, ((arow, hrow), rrow))| {
            let v = (y as f32 + 0.5) / size as f32;
            for x in 0..size {
                let u = (x as f32 + 0.5) / size as f32;
                let (cloud, micro) = grain.at(x, y);

                // Subtle weathered laminate yellow background + realistic roughness breakup
                let mut col = [
                    (bg_col[0] * (1.0 + cloud * 0.05)).clamp(0.0, 1.0),
                    (bg_col[1] * (1.0 + cloud * 0.05)).clamp(0.0, 1.0),
                    (bg_col[2] * (1.0 + cloud * 0.05)).clamp(0.0, 1.0),
                ];
                let mut h = 0.50 + micro * 0.015;
                let mut rg = (0.34 + cloud * 0.40 + micro * 0.22).clamp(0.16, 0.58);

                // Diagonal yellow/black hazard stripe border (outer 7% frame)
                let inner_d = sd_rounded_box(u - 0.5, v - 0.5, 0.425, 0.425, 0.025);
                if inner_d > 0.0 {
                    let stripe = ((u + v) * 14.0).fract();
                    let is_blk = sm(0.46, 0.50, stripe) - sm(0.96, 1.00, stripe);
                    let border_m = sm(0.0, 0.006, inner_d);
                    col = lerp3(col, fg_col, is_blk * border_m);
                    h = lerp(h, 0.46, border_m);
                }

                // Crisp black inner hairline border around content area
                let frame_m = 1.0 - sm(0.005, 0.009, inner_d.abs());
                col = lerp3(col, fg_col, frame_m);

                // Solid black header bar at top of content area (u in 0.09..0.91, v in 0.11..0.37)
                let hdr_d = sd_rounded_box(u - 0.5, v - 0.24, 0.405, 0.125, 0.018);
                let hdr_m = 1.0 - sm(-0.002, 0.003, hdr_d);
                if hdr_m > 0.0 {
                    col = lerp3(col, fg_col, hdr_m);
                    rg = lerp(rg, (0.42 + cloud * 0.18).clamp(0.26, 0.60), hdr_m);
                }

                // Bold yellow title text inside header bar
                let tm = title_mask[y * size + x];
                if tm > 0.0 {
                    col = lerp3(col, bg_col, tm);
                    h = lerp(h, 0.54, tm);
                    rg = lerp(rg, 0.32, tm);
                }

                // Left warning triangle + high-voltage lightning bolt icon centered at (0.22, 0.67)
                let (tx, ty) = (u - 0.22, v - 0.67);
                // All strokes, including their antialiasing, fit inside this box.
                if tx.abs() < 0.16 && (-0.20..0.14).contains(&ty) {
                    let tri_top = (0.0f32, -0.175f32);
                    let tri_bl = (-0.135f32, 0.115f32);
                    let tri_br = (0.135f32, 0.115f32);
                    let d_e1 = sd_segment(tx, ty, tri_top.0, tri_top.1, tri_bl.0, tri_bl.1);
                    let d_e2 = sd_segment(tx, ty, tri_bl.0, tri_bl.1, tri_br.0, tri_br.1);
                    let d_e3 = sd_segment(tx, ty, tri_br.0, tri_br.1, tri_top.0, tri_top.1);
                    let tri_outline = 1.0 - sm(0.013, 0.018, d_e1.min(d_e2).min(d_e3));
                    // Lightning bolt inside triangle
                    let bolt_d = sd_segment(tx, ty, 0.018, -0.095, -0.028, 0.002)
                        .min(sd_segment(tx, ty, -0.028, 0.002, 0.024, 0.002))
                        .min(sd_segment(tx, ty, 0.024, 0.002, -0.016, 0.088));
                    let bolt_m = 1.0 - sm(0.012, 0.017, bolt_d);
                    let icon_m = tri_outline.max(bolt_m);
                    if icon_m > 0.0 {
                        col = lerp3(col, fg_col, icon_m);
                        h = lerp(h, 0.54, icon_m);
                        rg = lerp(rg, 0.46, icon_m);
                    }
                }

                // Crisp subtitle text on right side
                let smk = sub_mask[y * size + x];
                if smk > 0.0 {
                    col = lerp3(col, fg_col, smk);
                    h = lerp(h, 0.54, smk);
                    rg = lerp(rg, 0.46, smk);
                }

                // 4 aspect-true circular embossed corner mounting screws
                let (rmask, rh) = corner_rivets(u, v, 0.045, 0.026, aspect);
                if rmask > 0.0 {
                    col = lerp3(col, rivet_col, rmask);
                    h = lerp(h, 0.56 + rh, rmask);
                    rg = lerp(rg, 0.38, rmask);
                }

                arow[x] = col.map(to_u8);
                hrow[x] = h;
                rrow[x][1] = to_u8(rg.clamp(0.08, 0.92));
            }
        });

    drop((title_mask, sub_mask));
    finalize_decal(size, albedo, &height, orm, 1.2)
}

/// Render a crisp 2D UV nameplate / sign / CJK-friendly decal panel (`decal_plate`).
/// Separate lines with a pipe or newline. A trailing `@aspect` sets the glyph proportions.
fn render_decal_plate(size: usize, params: &str, colors: &[[f32; 3]], seed: u64) -> RawMaps {
    let (body, aspect) = match params.rsplit_once('@') {
        Some((b, a)) => (
            b,
            a.parse::<f32>()
                .ok()
                .filter(|v| v.is_finite() && *v > 0.1)
                .unwrap_or(2.0),
        ),
        None => (params, 2.0),
    };
    let parts: Vec<&str> = body
        .split(['|', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let line1 = parts.first().copied().unwrap_or("MAIN PANEL");
    let line2 = parts.get(1).copied();

    let bg_col = colors.first().copied().unwrap_or([0.13, 0.17, 0.21]);
    let fg_col = colors.get(1).copied().unwrap_or([0.94, 0.95, 0.96]);
    let rivet_col = [0.64f32, 0.66, 0.70];

    let n = size * size;
    let mut text_mask = vec![0.0f32; n];
    if parts.len() > 2 {
        // Share the space inside the frame. Keep the original one- and
        // two-line layouts for existing plates.
        let pitch = 0.75 / parts.len() as f32;
        for (i, line) in parts.iter().enumerate() {
            let cy = 0.125 + (i as f32 + 0.5) * pitch;
            rasterize_text_mask(size, line, 0.50, cy, pitch * 0.68, 0.78, aspect, &mut text_mask);
        }
    } else if let Some(l2) = line2 {
        rasterize_text_mask(size, line1, 0.50, 0.34, 0.24, 0.78, aspect, &mut text_mask);
        rasterize_text_mask(size, l2, 0.50, 0.68, 0.22, 0.78, aspect, &mut text_mask);
    } else {
        rasterize_text_mask(size, line1, 0.50, 0.50, 0.34, 0.80, aspect, &mut text_mask);
    }

    let grain = Enamel::new(size, (5, seed.wrapping_add(61)), (28, seed.wrapping_add(73)));
    let mut albedo = vec![[0u8; 3]; n];
    let mut height = vec![0.0f32; n];
    let mut orm = vec![[0u8; 3]; n];

    albedo
        .par_chunks_mut(size)
        .zip(height.par_chunks_mut(size))
        .zip(orm.par_chunks_mut(size))
        .enumerate()
        .for_each(|(y, ((arow, hrow), rrow))| {
            let v = (y as f32 + 0.5) / size as f32;
            for x in 0..size {
                let u = (x as f32 + 0.5) / size as f32;
                let (cloud, micro) = grain.at(x, y);

                let mut col = [
                    (bg_col[0] * (1.0 + cloud * 0.06)).clamp(0.0, 1.0),
                    (bg_col[1] * (1.0 + cloud * 0.06)).clamp(0.0, 1.0),
                    (bg_col[2] * (1.0 + cloud * 0.06)).clamp(0.0, 1.0),
                ];
                let mut h = 0.50 + micro * 0.015;
                let mut rg = (0.35 + cloud * 0.40 + micro * 0.22).clamp(0.16, 0.58);

                // Clean inset double border frame
                let d_frame = sd_rounded_box(u - 0.5, v - 0.5, 0.44, 0.42, 0.025);
                let frame_m = 1.0 - sm(0.005, 0.009, d_frame.abs());
                col = lerp3(col, fg_col, frame_m * 0.85);
                h = lerp(h, 0.56, frame_m);

                // Crisp centered text
                let tm = text_mask[y * size + x];
                if tm > 0.0 {
                    col = lerp3(col, fg_col, tm);
                    h = lerp(h, 0.57, tm);
                    rg = lerp(rg, 0.28, tm);
                }

                // 4 aspect-true circular corner rivets
                let (rmask, rh) = corner_rivets(u, v, 0.075, 0.032, aspect);
                if rmask > 0.0 {
                    col = lerp3(col, rivet_col, rmask);
                    h = lerp(h, 0.58 + rh, rmask);
                    rg = lerp(rg, 0.36, rmask);
                }

                arow[x] = col.map(to_u8);
                hrow[x] = h;
                rrow[x][1] = to_u8(rg.clamp(0.08, 0.92));
            }
        });

    drop(text_mask);
    finalize_decal(size, albedo, &height, orm, 1.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::generate_raw_maps;
    use reze_types::TextureRecipe;

    #[test]
    fn centered_noise_matches_scalar_at_odd_and_even_sizes() {
        use crate::noise::tile_fbm;
        let seed = u64::MAX - 9;
        for (s, a, b) in [(128, 6, 28), (137, 5, 24), (256, 5, 28)] {
            let fine = seed.wrapping_add(23);
            let field = Enamel::new(s, (a, seed), (b, fine));
            for y in 0..s {
                for x in 0..s {
                    let u = (x as f32 + 0.5) / s as f32;
                    let v = (y as f32 + 0.5) / s as f32;
                    assert_eq!(field.at(x, y), (
                        tile_fbm(u, v, a as u32, 4, seed) - 0.5,
                        tile_fbm(u, v, b as u32, 3, fine) - 0.5,
                    ));
                }
            }
        }
    }

    #[test]
    fn packed_decal_preserves_channels_and_clamped_cavity_samples() {
        let size = 259;
        let n = size * size;
        let h: Vec<_> = (0..n).map(|i| (i * 117 % 997) as f32 / 997.0).collect();
        let a: Vec<_> = (0..n).map(|i| [i as u8, 27, 53]).collect();
        let o = vec![[0, 118, 0]; n];
        let result = finalize_decal(size, a, &h, o, 1.2);
        let step = (size / 128) as i64;
        let clamp = |v: i64| v.clamp(0, size as i64 - 1) as usize;
        for i in 0..n {
            let (x, y) = ((i % size) as i64, (i / size) as i64);
            let mut around = 0.0;
            for (dx, dy) in [(-2, 0), (2, 0), (0, -2), (0, 2), (-1, -1), (1, 1), (-1, 1), (1, -1)] {
                around += h[clamp(y + dy * step) * size + clamp(x + dx * step)];
            }
            let vx = (x as f32 / size as f32 - 0.5) * 2.0;
            let vy = (y as f32 / size as f32 - 0.5) * 2.0;
            let edge = (vx * vx + vy * vy).min(2.0) * 0.045;
            let ao = (0.98 - edge - (around / 8.0 - h[i]).max(0.0) * 1.25 + (h[i] - 0.5) * 0.12)
                .clamp(0.45, 1.0);
            assert_eq!(&result.albedo_rgb[3*i..3*i+3], &[i as u8, 27, 53]);
            assert_eq!(&result.orm_rgb[3*i..3*i+3], &[to_u8(ao), 118, 0]);
        }
    }

    fn rough_stats(orm: &[u8]) -> (f32, f32, usize) {
        let n = orm.len() / 3;
        let mut sum = 0.0f64;
        let mut metal_nonzero = 0usize;
        for px in orm.chunks_exact(3) {
            sum += px[1] as f64 / 255.0;
            if px[2] > 0 {
                metal_nonzero += 1;
            }
        }
        let mean = sum / n.max(1) as f64;
        let var: f64 = orm
            .chunks_exact(3)
            .map(|px| {
                let d = px[1] as f64 / 255.0 - mean;
                d * d
            })
            .sum::<f64>()
            / n.max(1) as f64;
        (mean as f32, var.sqrt() as f32, metal_nonzero)
    }

    #[test]
    fn crossing_signal_plate_renders_the_third_line_in_its_own_row() {
        let render = |text| render_decal_plate(256, text, &[[0.0; 3], [1.0; 3]], 7).albedo_rgb;
        let a = render("STOP|LOOK|LISTEN@2");
        let b = render("STOP|LOOK|WAIT@2");
        let row = |img: &[u8], y: usize| {
            img[(y * 256 + 32) * 3..(y * 256 + 224) * 3].iter().filter(|&&v| v > 160).count()
        };
        assert_ne!(a[165 * 256 * 3..].iter().zip(&b[165 * 256 * 3..]).filter(|(x,y)| x != y).count(), 0);
        assert!(a[..150 * 256 * 3] == b[..150 * 256 * 3]);
        for center in [64, 128, 192] {
            assert!((center - 15..center + 15).map(|y| row(&a, y)).sum::<usize>() > 150, "empty line at {center}");
        }
    }

    #[test]
    fn powder_coat_and_enamel_paint_are_dielectric_with_roughness_breakup() {
        for (name, hex_rgb) in [
            ("powder_coat", [0.32, 0.38, 0.43]),
            ("enamel_paint", [0.80, 0.24, 0.18]),
        ] {
            let recipe = TextureRecipe::Mat {
                name: name.to_string(),
                colors: vec![hex_rgb],
                repeat: 0.4,
                rough: None,
                metal: None,
                path: None,
                emissive_strength: None,
                relief: None,
                seed: 42,
            };
            let raw = generate_raw_maps(256, &recipe);
            let (mean_r, std_r, metal_nz) = rough_stats(&raw.orm_rgb);
            assert_eq!(metal_nz, 0, "{name} must be strictly dielectric (metal=0)");
            assert!(
                (0.22..=0.46).contains(&mean_r),
                "{name} roughness mean {mean_r:.3} out of satin painted range"
            );
            assert!(
                std_r >= 0.05,
                "{name} roughness std-dev {std_r:.4} must be >= 0.05 for pbrcheck"
            );
        }
    }

    #[test]
    fn decals_gauge_warning_and_cjk_plate_render_crisp_dielectric_maps() {
        for (name, params) in [
            ("decal_gauge", "0.68|kPa|100|PRESSURE"),
            ("decal_warning", "CAUTION|HIGH VOLTAGE 240V"),
            ("decal_warning", "高圧危険|HIGH VOLTAGE 240V"),
            ("decal_plate", "HARBOR POWER|配電盤 1号"),
            ("decal_gauge", "NaN||-5|"),
        ] {
            let raw = generate_decal_maps(256, name, params, &[], 7);
            let (_mean_r, std_r, metal_nz) = rough_stats(&raw.orm_rgb);
            assert_eq!(metal_nz, 0, "{name} ({params}) must have strictly binary metal=0");
            assert!(
                std_r >= 0.05,
                "{name} ({params}) roughness std-dev {std_r:.4} must be >= 0.05 for pbrcheck"
            );
            // Verify actual graphic contrast (not a solid blank square)
            let min_l = raw.albedo_rgb.chunks_exact(3).map(|p| p[0].min(p[1]).min(p[2])).min().unwrap();
            let max_l = raw.albedo_rgb.chunks_exact(3).map(|p| p[0].max(p[1]).max(p[2])).max().unwrap();
            assert!(
                max_l.saturating_sub(min_l) > 80,
                "{name} ({params}) should have crisp contrast, got {min_l}..{max_l}"
            );
        }
    }

    fn decoded_decal_slope(n: &[u8], axis: usize) -> f32 {
        (n[axis] as f32 - 127.5) / (n[2] as f32 - 127.5)
    }

    fn median_decal_slope(raw: &RawMaps, size: usize, axis: usize, u: (f32,f32), v: (f32,f32)) -> f32 {
        let mut values = Vec::new();
        for y in (v.0*size as f32).ceil() as usize..(v.1*size as f32).floor() as usize {
            for x in (u.0*size as f32).ceil() as usize..(u.1*size as f32).floor() as usize {
                let at = (y*size+x)*3;
                values.push(decoded_decal_slope(&raw.normal_rgb[at..at+3],axis));
            }
        }
        values.sort_by(f32::total_cmp);
        values[values.len()/2]
    }

    fn edge_tilt_max(raw: &RawMaps, size: usize) -> f32 {
        let mut max: f32 = 0.;
        for i in 0..size {
            for (x,y) in [(0,i),(1,i),(size-2,i),(size-1,i),(i,0),(i,1),(i,size-2),(i,size-1)] {
                let at = (y*size+x)*3;
                let n = &raw.normal_rgb[at..at+3];
                max = max.max(decoded_decal_slope(n,0).hypot(decoded_decal_slope(n,1)));
            }
        }
        max
    }

    #[test]
    fn gauge_normal_calibration_matches_fixed_uv_ramp() {
        let sample = |s: usize, axis: usize| {
            let n=s*s;
            let h: Vec<f32>=(0..n).map(|i| {
                let v=if axis==0 {i%s} else {i/s};
                (0.5+32.0*(v as f32+0.5)/s as f32-16.0).clamp(0.0,1.0)
            }).collect();
            let raw=finalize_decal(s,vec![[100;3];n],&h,vec![[255,100,0];n],gauge_normal_strength(s));
            let i=((s/2)*s+s/2)*3;
            decoded_decal_slope(&raw.normal_rgb[i..i+3],axis)
        };
        for axis in [0,1] {
            let a=sample(1024,axis);
            assert!((a.abs()-0.35).abs()<0.02);
            assert_eq!(a.signum(),if axis==0 {-1.0}else{1.0});
            for size in [2048,4096] {
                let b=sample(size,axis);
                eprintln!("gauge Sobel ramp axis={axis} size={size}: 1024={a:.5} actual={b:.5}");
                assert!((b-a).abs()<0.02);
            }
        }
    }

    #[test]
    fn gauge_bezel_retains_calibrated_relief_at_4k() {
        use sha2::{Digest,Sha256};
        let make=|size| generate_decal_maps(size,"decal_gauge","0.68|kPa|100|PRESSURE",&[],7);
        let small=make(256);let low=make(1024);let high=make(4096);
        for (size,m) in [(256,&small),(1024,&low),(4096,&high)] {
            eprintln!("gauge {size}: albedo={:x} normal={:x} orm={:x}",Sha256::digest(&m.albedo_rgb),Sha256::digest(&m.normal_rgb),Sha256::digest(&m.orm_rgb));
        }
        let slope=|m,s| median_decal_slope(m,s,0,(0.950,0.955),(0.495,0.505));
        let transition=|m,s| median_decal_slope(m,s,0,(0.933,0.935),(0.495,0.505));
        let a=slope(&low,1024);let b=slope(&high,4096);
        let c=transition(&low,1024);let d=transition(&high,4096);
        let ea=edge_tilt_max(&low,1024);let eb=edge_tilt_max(&high,4096);
        eprintln!("gauge crown 1024={a:.5} 4096={b:.5}; rim 1024={c:.5} 4096={d:.5}; edge max 1024={ea:.5} 4096={eb:.5}");
        assert!(a< -0.03 && c< -0.1,"reference rim must have relief");
        assert!(b<0. && (b-a).abs()<0.015,"4K crown should preserve normalized slope");
        assert!(d<0. && (d/c-1.0).abs()<0.20,"4K rim transition should preserve normalized slope");
        assert!(eb <= ea+0.10,"wrapped outermost edge should not gain a large normal spike");
    }

    /// A label asked for at 4096 is drawn at 4096: the caller declares the size it asked for.
    #[test]
    fn labels_render_at_the_full_4096_they_were_asked_for() {
        for name in ["decal_plate", "decal_warning", "decal_gauge"] {
            let raw = generate_decal_maps(4096, name, "HELLO|LINE TWO", &[], 7);
            for map in [&raw.albedo_rgb, &raw.normal_rgb, &raw.orm_rgb] {
                assert_eq!(map.len(), 4096 * 4096 * 3, "{name}");
            }
        }
    }
}
