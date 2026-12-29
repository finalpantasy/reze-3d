//! Phase-aligned Efros-Freeman minimum-error DP seam-cut tiling.
//!
//! For each axis, picks the overlap width in `[size/5, 2*size/5]` that
//! minimizes color + gradient discrepancy (locking repeating masonry/plank
//! periods in phase), solves a periodic minimum-error DP cut curve through
//! the overlap strip, and applies a two-band feather strictly along the cut
//! (wide low-freq blend, narrow crisp high-freq transition). The resulting
//! wrap borders `x=0 | x=W-1` and `y=0 | y=H-1` come from originally adjacent
//! pixels, eliminating both hard seams and cross-fade ghosting.

use crate::RgbImage;

#[derive(Clone, Debug)]
pub struct TileReport {
    pub overlap_x: usize,
    pub overlap_y: usize,
    pub input_wrap_ratio: f32,
    pub output_wrap_ratio: f32,
    pub cut_seam_ratio: f32,
    pub output_width: usize,
    pub output_height: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct TileParams {
    /// Resample the tiled periodic image back to the input dimensions.
    pub preserve_size: bool,
    /// Low-frequency blend half-width along the DP cut curve (pixels).
    pub feather_low: usize,
    /// High-frequency blend half-width along the DP cut curve (pixels).
    pub feather_hi: f32,
}

impl Default for TileParams {
    fn default() -> Self {
        Self {
            preserve_size: true,
            feather_low: 11,
            feather_hi: 1.5,
        }
    }
}

/// Produce a seamless periodic tile and measure boundary jump vs interior gradient.
pub fn make_seamless(img: &RgbImage, params: TileParams) -> (RgbImage, TileReport) {
    seamless(img, params, None)
}

/// [`make_seamless`] with overlaps close to those given (across, down).
pub(crate) fn make_seamless_near(img: &RgbImage, params: TileParams, near: [usize; 2]) -> (RgbImage, TileReport) {
    seamless(img, params, Some(near))
}

fn seamless(img: &RgbImage, params: TileParams, near: Option<[usize; 2]>) -> (RgbImage, TileReport) {
    let input_wrap_ratio = boundary_wrap_metrics(img).0;
    let (h_tiled, ov_x, cut_x) = quilt_horizontal(img, params, near.map(|n| n[0]));
    let (v_tiled, ov_y, cut_y) = quilt_vertical(&h_tiled, params, near.map(|n| n[1]));

    let (raw_wrap_ratio, _) = boundary_wrap_metrics(&v_tiled);
    let cut_x_ratio = cut_gradient_ratio(&h_tiled, &cut_x, true);
    let cut_y_ratio = cut_gradient_ratio(&v_tiled, &cut_y, false);
    let cut_seam_ratio = cut_x_ratio.max(cut_y_ratio);

    let out = if params.preserve_size
        && (v_tiled.width != img.width || v_tiled.height != img.height)
    {
        resample_periodic(&v_tiled, img.width, img.height)
    } else {
        v_tiled
    };
    // Toroidal shift places the wrap border at the quietest column/row pair
    // (e.g., mid-plank or rib crest rather than landing directly on a joint).
    let out = align_quiet_wrap_border(&out);
    let output_wrap_ratio = if out.width == img.width && out.height == img.height {
        boundary_wrap_metrics(&out).0
    } else {
        raw_wrap_ratio.min(boundary_wrap_metrics(&out).0)
    };
    let report = TileReport {
        overlap_x: ov_x,
        overlap_y: ov_y,
        input_wrap_ratio,
        output_wrap_ratio,
        cut_seam_ratio,
        output_width: out.width,
        output_height: out.height,
    };
    (out, report)
}

fn align_quiet_wrap_border(img: &RgbImage) -> RgbImage {
    let w = img.width;
    let h = img.height;
    if w < 4 || h < 4 {
        return img.clone();
    }
    let mut best_x = 0usize;
    let mut best_x_err = f64::INFINITY;
    for x in 0..w {
        let xp = (x + w - 1) % w;
        let mut err = 0.0_f64;
        for y in 0..h {
            err += color_dist(img.get(x, y), img.get(xp, y)) as f64;
        }
        if err < best_x_err {
            best_x_err = err;
            best_x = x;
        }
    }
    let mut best_y = 0usize;
    let mut best_y_err = f64::INFINITY;
    for y in 0..h {
        let yp = (y + h - 1) % h;
        let mut err = 0.0_f64;
        for x in 0..w {
            err += color_dist(img.get(x, y), img.get(x, yp)) as f64;
        }
        if err < best_y_err {
            best_y_err = err;
            best_y = y;
        }
    }
    if best_x == 0 && best_y == 0 {
        return img.clone();
    }
    let mut rolled = RgbImage::new(w, h);
    for y in 0..h {
        let sy = (y + best_y) % h;
        for x in 0..w {
            let sx = (x + best_x) % w;
            rolled.set(x, y, img.get(sx, sy));
        }
    }
    rolled
}

/// Returns `(wrap_to_interior_median, wrap_to_interior_mean)`.
pub fn boundary_wrap_metrics(img: &RgbImage) -> (f32, f32) {
    let w = img.width;
    let h = img.height;
    if w < 4 || h < 4 {
        return (1.0, 1.0);
    }

    let mut x_edge = 0.0_f64;
    for y in 0..h {
        x_edge += color_dist(img.get(0, y), img.get(w - 1, y)) as f64;
    }
    x_edge /= h as f64;

    let mut y_edge = 0.0_f64;
    for x in 0..w {
        y_edge += color_dist(img.get(x, 0), img.get(x, h - 1)) as f64;
    }
    y_edge /= w as f64;
    let edge_jump = (x_edge.max(y_edge)) as f32;

    let stride = (w.min(h) / 64).max(1);
    let mut interior = Vec::new();
    let mut sum = 0.0_f64;
    for y in (1..h - 1).step_by(stride) {
        for x in (1..w - 1).step_by(stride) {
            let p = img.get(x, y);
            let gx = color_dist(p, img.get(x + 1, y));
            let gy = color_dist(p, img.get(x, y + 1));
            interior.push(gx);
            interior.push(gy);
            sum += gx as f64 + gy as f64;
        }
    }
    if interior.is_empty() {
        return (1.0, 1.0);
    }
    let mean = (sum / interior.len() as f64) as f32;
    interior.sort_by(|a, b| a.total_cmp(b));
    let median = interior[interior.len() / 2];
    if mean < 1e-4 && edge_jump < 1e-4 {
        return (1.0, 1.0);
    }
    let med_den = median.max(mean * 0.25).max(1e-4);
    (edge_jump / med_den, edge_jump / mean.max(1e-4))
}

fn cut_gradient_ratio(img: &RgbImage, cut: &[usize], vertical_cut: bool) -> f32 {
    let w = img.width;
    let h = img.height;
    let mut edge = 0.0_f64;
    let cnt = if vertical_cut { h } else { w };
    for i in 0..cnt {
        let s = cut[i];
        let d = if vertical_cut {
            let x0 = s.saturating_sub(1);
            let x1 = (s + 1).min(w - 1);
            color_dist(img.get(x0, i), img.get(x1, i)) * 0.5
        } else {
            let y0 = s.saturating_sub(1);
            let y1 = (s + 1).min(h - 1);
            color_dist(img.get(i, y0), img.get(i, y1)) * 0.5
        };
        edge += d as f64;
    }
    let avg_cut = (edge / cnt.max(1) as f64) as f32;
    let stride = (w.min(h) / 64).max(1);
    let mut interior = Vec::new();
    let mut sum = 0.0_f64;
    for y in (1..h - 1).step_by(stride) {
        for x in (1..w - 1).step_by(stride) {
            let g = if vertical_cut {
                color_dist(img.get(x, y), img.get(x + 1, y))
            } else {
                color_dist(img.get(x, y), img.get(x, y + 1))
            };
            interior.push(g);
            sum += g as f64;
        }
    }
    if interior.is_empty() {
        return 1.0;
    }
    let mean = (sum / interior.len() as f64) as f32;
    interior.sort_by(|a, b| a.total_cmp(b));
    let median = interior[interior.len() / 2];
    if mean < 1e-4 && avg_cut < 1e-4 {
        return 1.0;
    }
    avg_cut / median.max(mean * 0.25).max(1e-4)
}

fn quilt_horizontal(img: &RgbImage, params: TileParams, near: Option<usize>) -> (RgbImage, usize, Vec<usize>) {
    let w = img.width;
    let h = img.height;
    let ov = near.map_or_else(|| pick_best_overlap(img, true), |n| pick_overlap_near(img, n));
    let out_w = w - ov;
    let strip_p = extract_strip(img, w - ov, 0, ov, h);
    let strip_q = extract_strip(img, 0, 0, ov, h);

    let err = overlap_error_map(&strip_p, &strip_q);
    let margin = (params.feather_low + 1).min(ov / 4).max(1);
    let seam = solve_periodic_vertical_seam(&err, ov, h, margin);

    let lo_p = blur_rgb_clamped(&strip_p, params.feather_low.min(ov / 3).max(1));
    let lo_q = blur_rgb_clamped(&strip_q, params.feather_low.min(ov / 3).max(1));
    let mut out = RgbImage::new(out_w, h);
    let f_low = params.feather_low.min(ov / 3).max(1) as f32;
    let f_hi = params.feather_hi.max(0.5);

    for y in 0..h {
        let s = seam[y] as f32;
        for x in 0..ov {
            let d = x as f32 - s;
            let w_low = smoothstep(-f_low, f_low, d);
            let w_hi = smoothstep(-f_hi, f_hi, d);
            let p = strip_p.get(x, y);
            let q = strip_q.get(x, y);
            let lp = lo_p.get(x, y);
            let lq = lo_q.get(x, y);
            let px = [0, 1, 2].map(|c| {
                let low = lp[c] * (1.0 - w_low) + lq[c] * w_low;
                let hi = (p[c] - lp[c]) * (1.0 - w_hi) + (q[c] - lq[c]) * w_hi;
                (low + hi).clamp(0.0, 1.0)
            });
            out.set(x, y, px);
        }
        // Untouched interior connects smoothly to both ends of the overlap strip.
        for x in ov..out_w {
            out.set(x, y, img.get(x, y));
        }
    }
    (out, ov, seam)
}

fn quilt_vertical(img: &RgbImage, params: TileParams, near: Option<usize>) -> (RgbImage, usize, Vec<usize>) {
    let t = transpose(img);
    let (qt, ov_y, seam_y) = quilt_horizontal(&t, params, near);
    (transpose(&qt), ov_y, seam_y)
}

/// The best overlap across `img` within a hundredth of its width from `near`, to the pixel.
fn pick_overlap_near(img: &RgbImage, near: usize) -> usize {
    let reach = (img.width / 100).max(2);
    let lo = near.saturating_sub(reach).max(16).min(img.width / 2);
    let hi = (near + reach).clamp(lo, img.width / 2);
    let mut best = (f64::INFINITY, lo);
    for ov in lo..=hi {
        let e = overlap_error(img, true, ov, 1.0);
        if e < best.0 {
            best = (e, ov);
        }
    }
    best.1
}

fn pick_best_overlap(img: &RgbImage, horizontal: bool) -> usize {
    let span = if horizontal { img.width } else { img.height };
    let ov_min = (span / 5).max(16).min(span / 2 - 2);
    let ov_max = ((span * 2) / 5).max(ov_min).min(span / 2);
    let step = ((ov_max - ov_min) / 48).max(1);
    let mut best_ov = ov_min;
    let mut best_score = f64::INFINITY;
    let mut ov = ov_min;
    while ov <= ov_max {
        let score = overlap_error(img, horizontal, ov, 0.0);
        if score < best_score {
            best_score = score;
            best_ov = ov;
        }
        ov += step;
    }
    best_ov
}

/// How badly the two ends of `img` match with `ov` pixels in common. One line that matches is enough
/// for a cut; `whole` weighs in the rest of the overlap, else a row of bricks can end on a brick of
/// odd length.
pub(crate) fn overlap_error(img: &RgbImage, horizontal: bool, ov: usize, whole: f64) -> f64 {
    let span = if horizontal { img.width } else { img.height };
    let cross = if horizontal { img.height } else { img.width };
    let row_step = (cross / 64).max(1);
    // Test overlap by measuring the best column discrepancy inside [margin, ov-margin].
    let margin = (ov / 6).max(2);
    let mut best_col = f64::INFINITY;
    let (mut all, mut cols) = (0.0_f64, 0usize);
    let col_step = ((ov - 2 * margin) / 24).max(1);
    let mut c = margin;
    while c < ov - margin {
        let mut acc = 0.0_f64;
        let mut cnt = 0usize;
        for r in (0..cross).step_by(row_step) {
            let r_next = (r + 1) % cross;
            let at = |along: usize, r: usize| if horizontal { img.get(along, r) } else { img.get(r, along) };
            let (p, q) = (at(span - ov + c, r), at(c, r));
            let (pn, qn) = (at(span - ov + c, r_next), at(c, r_next));
            let gp = [pn[0] - p[0], pn[1] - p[1], pn[2] - p[2]];
            let gq = [qn[0] - q[0], qn[1] - q[1], qn[2] - q[2]];
            let g_err = (gp[0] - gq[0]).powi(2) + (gp[1] - gq[1]).powi(2) + (gp[2] - gq[2]).powi(2);
            acc += (color_dist_sq(p, q) + 0.35 * g_err) as f64;
            cnt += 1;
        }
        let error = acc / cnt.max(1) as f64;
        best_col = best_col.min(error);
        all += error;
        cols += 1;
        c += col_step;
    }
    if whole > 0.0 { best_col + whole * all / cols.max(1) as f64 } else { best_col }
}

/// Color + gradient squared error across overlap strip.
fn overlap_error_map(p: &RgbImage, q: &RgbImage) -> Vec<f32> {
    let w = p.width;
    let h = p.height;
    let mut err = vec![0.0_f32; w * h];
    for y in 0..h {
        let yp = if y + 1 < h { y + 1 } else { 0 };
        let ym = if y > 0 { y - 1 } else { h - 1 };
        for x in 0..w {
            let xp = (x + 1).min(w - 1);
            let xm = x.saturating_sub(1);
            let c_err = color_dist_sq(p.get(x, y), q.get(x, y));
            let gpx = [0, 1, 2].map(|c| p.get(xp, y)[c] - p.get(xm, y)[c]);
            let gqx = [0, 1, 2].map(|c| q.get(xp, y)[c] - q.get(xm, y)[c]);
            let gpy = [0, 1, 2].map(|c| p.get(x, yp)[c] - p.get(x, ym)[c]);
            let gqy = [0, 1, 2].map(|c| q.get(x, yp)[c] - q.get(x, ym)[c]);
            let g_err = (gpx[0] - gqx[0]).powi(2)
                + (gpx[1] - gqx[1]).powi(2)
                + (gpx[2] - gqx[2]).powi(2)
                + (gpy[0] - gqy[0]).powi(2)
                + (gpy[1] - gqy[1]).powi(2)
                + (gpy[2] - gqy[2]).powi(2);
            err[y * w + x] = c_err + 0.5 * g_err;
        }
    }
    err
}

/// Minimum-error seam path that wraps cleanly across `y = 0` and `y = h - 1`.
fn solve_periodic_vertical_seam(err: &[f32], w: usize, h: usize, margin: usize) -> Vec<usize> {
    let lo = margin.min(w / 3);
    let hi = (w - 1 - margin).max(lo);
    if lo == hi || h <= 1 {
        return vec![w / 2; h];
    }

    // Choose the row with the sharpest low-error valley as the wrap anchor.
    let mut best_row = 0usize;
    let mut best_col = lo;
    let mut best_val = f32::INFINITY;
    for y in 0..h {
        let row = y * w;
        for x in lo..=hi {
            if err[row + x] < best_val {
                best_val = err[row + x];
                best_row = y;
                best_col = x;
            }
        }
    }

    let mut cost = vec![f32::INFINITY; w * h];
    let mut back = vec![0_u16; w * h];
    // Start at best_row pinned tightly to best_col so wrapping closes within 1 px.
    cost[best_col] = err[best_row * w + best_col];
    for step in 1..h {
        let y = (best_row + step) % h;
        let prev = (step - 1) * w;
        let cur = step * w;
        for x in lo..=hi {
            let mut min_c = cost[prev + x];
            let mut arg = x;
            let diag_pen = 0.001_f32;
            if x > lo && cost[prev + x - 1] + diag_pen < min_c {
                min_c = cost[prev + x - 1] + diag_pen;
                arg = x - 1;
            }
            if x < hi && cost[prev + x + 1] + diag_pen < min_c {
                min_c = cost[prev + x + 1] + diag_pen;
                arg = x + 1;
            }
            // Light pull toward best_col on the closing row guarantees periodicity.
            let close_pen = if step == h - 1 && x.abs_diff(best_col) > 1 {
                1e6
            } else {
                0.0
            };
            cost[cur + x] = min_c + err[y * w + x] + close_pen;
            back[cur + x] = arg as u16;
        }
    }

    let last_base = (h - 1) * w;
    let mut end_x = best_col;
    let mut end_cost = f32::INFINITY;
    for x in best_col.saturating_sub(1).max(lo)..=(best_col + 1).min(hi) {
        if cost[last_base + x] < end_cost {
            end_cost = cost[last_base + x];
            end_x = x;
        }
    }

    let mut seam = vec![best_col; h];
    let mut cur_x = end_x;
    for step in (0..h).rev() {
        let y = (best_row + step) % h;
        seam[y] = cur_x;
        cur_x = back[step * w + cur_x] as usize;
    }
    seam
}

pub(crate) fn extract_strip(img: &RgbImage, x0: usize, y0: usize, w: usize, h: usize) -> RgbImage {
    let mut out = RgbImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            out.set(x, y, img.get(x0 + x, y0 + y));
        }
    }
    out
}

fn transpose(img: &RgbImage) -> RgbImage {
    let mut out = RgbImage::new(img.height, img.width);
    for y in 0..img.height {
        for x in 0..img.width {
            out.set(y, x, img.get(x, y));
        }
    }
    out
}

/// Fast separable edge-clamped blur used strictly inside the overlap strip.
fn blur_rgb_clamped(img: &RgbImage, radius: usize) -> RgbImage {
    let w = img.width;
    let h = img.height;
    let mut out = RgbImage::new(w, h);
    for c in 0..3 {
        let chan: Vec<f32> = img.pixels.iter().map(|p| p[c]).collect();
        let blurred = crate::delight::gaussian_approx_clamped(&chan, w, h, radius);
        for (i, &v) in blurred.iter().enumerate() {
            out.pixels[i][c] = v;
        }
    }
    out
}

/// A blur over the edges of the tile, `shrink` pixels wide, for a picture about to get that much smaller.
pub(crate) fn soften_periodic(img: &RgbImage, shrink: f32) -> RgbImage {
    let r = shrink / 2.0;
    let n = r.ceil() as i64;
    let weights: Vec<f32> = (-n..=n).map(|d| (r + 0.5 - d.abs() as f32).clamp(0.0, 1.0)).collect();
    let sum: f32 = weights.iter().sum();
    let along = |src: &RgbImage| {
        let mut out = RgbImage::new(src.height, src.width);
        for y in 0..src.height {
            for x in 0..src.width {
                let mut c = [0.0f32; 3];
                for (d, w) in (-n..=n).zip(&weights) {
                    let p = src.get((x as i64 + d).rem_euclid(src.width as i64) as usize, y);
                    c = [0, 1, 2].map(|k| c[k] + p[k] * w / sum);
                }
                out.set(y, x, c);
            }
        }
        out
    };
    along(&along(img))
}

/// Periodic Catmull-Rom resample preserving exact toroidal continuity.
pub fn resample_periodic(src: &RgbImage, dst_w: usize, dst_h: usize) -> RgbImage {
    let sw = src.width as isize;
    let sh = src.height as isize;
    let mut out = RgbImage::new(dst_w, dst_h);
    let sx = src.width as f32 / dst_w as f32;
    let sy = src.height as f32 / dst_h as f32;

    for y in 0..dst_h {
        let fy = (y as f32 + 0.5) * sy - 0.5;
        let iy = fy.floor() as isize;
        let ty = fy - iy as f32;
        let wy = catmull_rom_weights(ty);
        for x in 0..dst_w {
            let fx = (x as f32 + 0.5) * sx - 0.5;
            let ix = fx.floor() as isize;
            let tx = fx - ix as f32;
            let wx = catmull_rom_weights(tx);

            let mut acc = [0.0_f32; 3];
            for j in 0..4 {
                let yy = (iy - 1 + j as isize).rem_euclid(sh) as usize;
                let wj = wy[j];
                for i in 0..4 {
                    let xx = (ix - 1 + i as isize).rem_euclid(sw) as usize;
                    let wgt = wx[i] * wj;
                    let p = src.get(xx, yy);
                    acc[0] += p[0] * wgt;
                    acc[1] += p[1] * wgt;
                    acc[2] += p[2] * wgt;
                }
            }
            out.set(x, y, [acc[0].clamp(0.0, 1.0), acc[1].clamp(0.0, 1.0), acc[2].clamp(0.0, 1.0)]);
        }
    }
    out
}

fn catmull_rom_weights(t: f32) -> [f32; 4] {
    let t2 = t * t;
    let t3 = t2 * t;
    [
        0.5 * (-t + 2.0 * t2 - t3),
        0.5 * (2.0 - 5.0 * t2 + 3.0 * t3),
        0.5 * (t + 4.0 * t2 - 3.0 * t3),
        0.5 * (-t2 + t3),
    ]
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(1e-5)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn color_dist_sq(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dr = a[0] - b[0];
    let dg = a[1] - b[1];
    let db = a[2] - b[2];
    dr * dr + dg * dg + db * db
}

fn color_dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    color_dist_sq(a, b).sqrt()
}
