//! Multi-scale illumination delighting in linear RGB.
//!
//! Fits a 6-term quadratic illumination trend in log-luminance to avoid
//! border bias at corners, then smooths the detrended residual with a
//! two-scale edge-clamped 3-pass box blur (Gaussian approximation).
//! Applying a single scalar gain per pixel preserves RGB chromaticity
//! ratios and neutral mortar tones exactly.

use crate::RgbImage;

#[derive(Clone, Debug)]
pub struct DelightReport {
    pub input_illum_cov: f32,
    pub output_illum_cov: f32,
    pub input_quadrant_spread: f32,
    pub output_quadrant_spread: f32,
    pub mean_chromaticity_shift: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct DelightParams {
    pub sigma_coarse_frac: f32,
    pub sigma_mid_frac: f32,
    pub min_gain: f32,
    pub max_gain: f32,
    /// The least mean brightness (linear) that comes out; a darker photo is lightened to it.
    pub min_mean: f32,
}

impl Default for DelightParams {
    fn default() -> Self {
        Self {
            sigma_coarse_frac: 0.16,
            sigma_mid_frac: 0.08,
            min_gain: 0.25,
            max_gain: 4.0,
            min_mean: 0.12,
        }
    }
}

pub fn luminance(rgb: [f32; 3]) -> f32 {
    0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
}

/// Remove uneven low-frequency lighting while preserving hue and neutrals.
pub fn delight(img: &RgbImage, params: DelightParams) -> (RgbImage, DelightReport) {
    let w = img.width;
    let h = img.height;
    let n = w * h;
    let eps = 1e-4_f32;

    let mut raw_lum = Vec::with_capacity(n);
    for &p in &img.pixels {
        raw_lum.push(luminance(p).max(eps));
    }

    let (p_lo, p_hi) = percentile_pair(&raw_lum, 0.02, 0.98);
    let clamped_log: Vec<f32> = raw_lum
        .iter()
        .map(|&l| l.clamp(p_lo.max(eps), p_hi.max(p_lo + eps)).ln())
        .collect();

    let coeffs = fit_quadratic_surface(&clamped_log, w, h);
    let mut residual = vec![0.0_f32; n];
    let inv_w = if w > 1 { 1.0 / (w - 1) as f32 } else { 0.0 };
    let inv_h = if h > 1 { 1.0 / (h - 1) as f32 } else { 0.0 };
    for y in 0..h {
        let v = y as f32 * inv_h * 2.0 - 1.0;
        let row = y * w;
        for x in 0..w {
            let u = x as f32 * inv_w * 2.0 - 1.0;
            let trend = eval_quadratic(&coeffs, u, v);
            residual[row + x] = clamped_log[row + x] - trend;
        }
    }

    let min_dim = w.min(h) as f32;
    let r_coarse = ((min_dim * params.sigma_coarse_frac) * 0.85).round().max(2.0) as usize;
    let r_mid = ((min_dim * params.sigma_mid_frac) * 0.85).round().max(1.0) as usize;
    let res_coarse = gaussian_approx_clamped(&residual, w, h, r_coarse);
    let res_mid = gaussian_approx_clamped(&residual, w, h, r_mid);

    let mut log_illum = vec![0.0_f32; n];
    for y in 0..h {
        let v = y as f32 * inv_h * 2.0 - 1.0;
        let row = y * w;
        for x in 0..w {
            let u = x as f32 * inv_w * 2.0 - 1.0;
            let trend = eval_quadratic(&coeffs, u, v);
            log_illum[row + x] = trend + 0.72 * res_coarse[row + x] + 0.28 * res_mid[row + x];
        }
    }

    let mean_log_illum = log_illum.iter().sum::<f32>() / n as f32;
    let target_lum = mean_log_illum.exp().clamp(params.min_mean, 0.85);
    let mut out_pixels = Vec::with_capacity(n);
    for (i, &p) in img.pixels.iter().enumerate() {
        let illum = log_illum[i].exp().max(eps);
        let gain = (target_lum / illum).clamp(params.min_gain, params.max_gain);
        let mut r = p[0] * gain;
        let mut g = p[1] * gain;
        let mut b = p[2] * gain;
        // Soft highlight shoulder only if a channel overflows linear 1.0.
        let peak = r.max(g).max(b);
        if peak > 0.96 {
            let compressed = 0.96 + (peak - 0.96) / (1.0 + (peak - 0.96) * 4.0);
            let s = compressed / peak;
            r *= s;
            g *= s;
            b *= s;
        }
        out_pixels.push([r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)]);
    }

    let out = RgbImage {
        width: w,
        height: h,
        pixels: out_pixels,
    };

    let (input_cov, input_spread) = measure_illumination_uniformity(img, params.sigma_coarse_frac);
    let (output_cov, output_spread) = measure_illumination_uniformity(&out, params.sigma_coarse_frac);
    let report = DelightReport {
        input_illum_cov: input_cov,
        output_illum_cov: output_cov,
        input_quadrant_spread: input_spread,
        output_quadrant_spread: output_spread,
        mean_chromaticity_shift: mean_chromaticity_distance(img, &out),
    };
    (out, report)
}

/// Low-frequency illumination coefficient-of-variation and 4-quadrant spread.
pub fn measure_illumination_uniformity(img: &RgbImage, sigma_frac: f32) -> (f32, f32) {
    let w = img.width;
    let h = img.height;
    let n = w * h;
    let lum: Vec<f32> = img.pixels.iter().map(|&p| luminance(p)).collect();
    let r = ((w.min(h) as f32) * sigma_frac * 0.85).round().max(2.0) as usize;
    let low = gaussian_approx_clamped(&lum, w, h, r);
    let mean = (low.iter().sum::<f32>() / n as f32).max(1e-5);
    let var = low.iter().map(|&v| (v - mean) * (v - mean)).sum::<f32>() / n as f32;
    let cov = var.sqrt() / mean;

    let mid_x = (w / 2).max(1);
    let mid_y = (h / 2).max(1);
    let mut sums = [0.0_f64; 4];
    let mut cnts = [0usize; 4];
    for y in 0..h {
        let qy = usize::from(y >= mid_y);
        for x in 0..w {
            let qx = usize::from(x >= mid_x);
            let q = qy * 2 + qx;
            sums[q] += lum[y * w + x] as f64;
            cnts[q] += 1;
        }
    }
    let mut qmin = f64::INFINITY;
    let mut qmax = f64::NEG_INFINITY;
    let mut qsum = 0.0_f64;
    for q in 0..4 {
        let m = sums[q] / cnts[q].max(1) as f64;
        qmin = qmin.min(m);
        qmax = qmax.max(m);
        qsum += m;
    }
    let qmean = (qsum * 0.25).max(1e-5);
    let spread = ((qmax - qmin) / qmean) as f32;
    (cov, spread)
}

/// Mean Euclidean chromaticity shift (r/(r+g+b), g/(r+g+b)) across non-dark pixels.
pub fn mean_chromaticity_distance(a: &RgbImage, b: &RgbImage) -> f32 {
    let mut sum = 0.0_f64;
    let mut cnt = 0usize;
    for (pa, pb) in a.pixels.iter().zip(b.pixels.iter()) {
        let sa = pa[0] + pa[1] + pa[2];
        let sb = pb[0] + pb[1] + pb[2];
        if sa < 0.02 || sb < 0.02 {
            continue;
        }
        let dr = pa[0] / sa - pb[0] / sb;
        let dg = pa[1] / sa - pb[1] / sb;
        sum += ((dr * dr + dg * dg) as f64).sqrt();
        cnt += 1;
    }
    if cnt == 0 {
        0.0
    } else {
        (sum / cnt as f64) as f32
    }
}

/// Three-pass separable edge-clamped box blur approximating a Gaussian kernel.
pub fn gaussian_approx_clamped(src: &[f32], w: usize, h: usize, radius: usize) -> Vec<f32> {
    if radius == 0 || w == 0 || h == 0 {
        return src.to_vec();
    }
    let mut cur = src.to_vec();
    let mut tmp = vec![0.0_f32; w * h];
    let r = radius.min(w.max(h));
    for _ in 0..3 {
        box_blur_h_clamped(&cur, &mut tmp, w, h, r);
        box_blur_v_clamped(&tmp, &mut cur, w, h, r);
    }
    cur
}

fn box_blur_h_clamped(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize) {
    let inv = 1.0 / (2 * r + 1) as f32;
    let ri = r as isize;
    let wi = w as isize;
    for y in 0..h {
        let row = y * w;
        let mut acc = 0.0_f32;
        for k in -ri..=ri {
            let x = k.clamp(0, wi - 1) as usize;
            acc += src[row + x];
        }
        dst[row] = acc * inv;
        for x in 1..w {
            let x_out = (x as isize - ri - 1).clamp(0, wi - 1) as usize;
            let x_in = (x as isize + ri).clamp(0, wi - 1) as usize;
            acc += src[row + x_in] - src[row + x_out];
            dst[row + x] = acc * inv;
        }
    }
}

fn box_blur_v_clamped(src: &[f32], dst: &mut [f32], w: usize, h: usize, r: usize) {
    let inv = 1.0 / (2 * r + 1) as f32;
    let ri = r as isize;
    let hi = h as isize;
    for x in 0..w {
        let mut acc = 0.0_f32;
        for k in -ri..=ri {
            let y = k.clamp(0, hi - 1) as usize;
            acc += src[y * w + x];
        }
        dst[x] = acc * inv;
        for y in 1..h {
            let y_out = (y as isize - ri - 1).clamp(0, hi - 1) as usize;
            let y_in = (y as isize + ri).clamp(0, hi - 1) as usize;
            acc += src[y_in * w + x] - src[y_out * w + x];
            dst[y * w + x] = acc * inv;
        }
    }
}

fn eval_quadratic(c: &[f64; 6], u: f32, v: f32) -> f32 {
    let (u, v) = (u as f64, v as f64);
    (c[0] + c[1] * u + c[2] * v + c[3] * u * v + c[4] * u * u + c[5] * v * v) as f32
}

/// Ordinary least squares fit of `[1, u, v, u*v, u^2, v^2]` over `(u, v) in [-1, 1]^2`.
fn fit_quadratic_surface(data: &[f32], w: usize, h: usize) -> [f64; 6] {
    let mut ata = [[0.0_f64; 6]; 6];
    let mut atb = [0.0_f64; 6];
    let inv_w = if w > 1 { 1.0 / (w - 1) as f64 } else { 0.0 };
    let inv_h = if h > 1 { 1.0 / (h - 1) as f64 } else { 0.0 };
    // Subsample large images by stride for speed without accuracy loss.
    let stride = (w.min(h) / 128).max(1);
    for y in (0..h).step_by(stride) {
        let v = y as f64 * inv_h * 2.0 - 1.0;
        let row = y * w;
        for x in (0..w).step_by(stride) {
            let u = x as f64 * inv_w * 2.0 - 1.0;
            let basis = [1.0, u, v, u * v, u * u, v * v];
            let val = data[row + x] as f64;
            for i in 0..6 {
                atb[i] += basis[i] * val;
                for j in i..6 {
                    ata[i][j] += basis[i] * basis[j];
                }
            }
        }
    }
    for i in 0..6 {
        ata[i][i] += 1e-6;
        for j in 0..i {
            ata[i][j] = ata[j][i];
        }
    }
    solve_6x6(ata, atb)
}

fn solve_6x6(mut a: [[f64; 6]; 6], mut b: [f64; 6]) -> [f64; 6] {
    for col in 0..6 {
        let mut pivot = col;
        for row in (col + 1)..6 {
            if a[row][col].abs() > a[pivot][col].abs() {
                pivot = row;
            }
        }
        if a[pivot][col].abs() < 1e-12 {
            return [b[0] / a[0][0].max(1e-6), 0.0, 0.0, 0.0, 0.0, 0.0];
        }
        if pivot != col {
            a.swap(col, pivot);
            b.swap(col, pivot);
        }
        let inv = 1.0 / a[col][col];
        for row in (col + 1)..6 {
            let factor = a[row][col] * inv;
            for k in col..6 {
                a[row][k] -= factor * a[col][k];
            }
            b[row] -= factor * b[col];
        }
    }
    let mut x = [0.0_f64; 6];
    for row in (0..6).rev() {
        let mut s = b[row];
        for k in (row + 1)..6 {
            s -= a[row][k] * x[k];
        }
        x[row] = s / a[row][row];
    }
    x
}

fn percentile_pair(values: &[f32], lo_q: f32, hi_q: f32) -> (f32, f32) {
    let step = (values.len() / 8192).max(1);
    let mut sample: Vec<f32> = values.iter().step_by(step).copied().collect();
    sample.sort_by(|a, b| a.total_cmp(b));
    let last = sample.len().saturating_sub(1);
    let lo_i = ((last as f32) * lo_q).round() as usize;
    let hi_i = ((last as f32) * hi_q).round() as usize;
    (sample[lo_i.min(last)], sample[hi_i.min(last)])
}
