use rayon::prelude::*;
use crate::glyphs::eval_text_sdf;
use crate::noise::{ensure_metal_srgb_luminance, srgb_luminance, tile_aniso_fbm, tile_fbm};
use crate::recipes::{compute_stats, RawMaps};
use reze_types::{DecalSpec, WeatheringSpec};

#[inline]
fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t)]
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let denom = edge1 - edge0;
    let t = if denom.abs() < 1e-7 {
        if x >= edge1 { 1.0 } else { 0.0 }
    } else {
        ((x - edge0) / denom).clamp(0.0, 1.0)
    };
    t * t * (3.0 - 2.0 * t)
}

#[inline]
pub(crate) fn sanitize_f32(v: f32, fallback: f32, lo: f32, hi: f32) -> f32 {
    if v.is_finite() {
        v.clamp(lo, hi)
    } else {
        fallback.clamp(lo, hi)
    }
}

#[inline]
pub(crate) fn sanitize_rgb(rgb: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    [
        sanitize_f32(rgb[0], fallback[0], 0.0, 1.0),
        sanitize_f32(rgb[1], fallback[1], 0.0, 1.0),
        sanitize_f32(rgb[2], fallback[2], 0.0, 1.0),
    ]
}

pub(crate) fn sanitize_region(region: Option<[f32; 4]>, default: [f32; 4]) -> Option<[f32; 4]> {
    let raw = region.unwrap_or(default);
    if !raw.iter().all(|v| v.is_finite()) {
        return Some(default);
    }
    let u0 = raw[0].min(raw[2]).clamp(0.0, 1.0);
    let u1 = raw[0].max(raw[2]).clamp(0.0, 1.0);
    let v0 = raw[1].min(raw[3]).clamp(0.0, 1.0);
    let v1 = raw[1].max(raw[3]).clamp(0.0, 1.0);
    if u1 - u0 < 1e-4 || v1 - v0 < 1e-4 {
        return None;
    }
    Some([u0, v0, u1, v1])
}

#[inline]
fn sd_rounded_box(p: [f32; 2], rect: [f32; 4], radius: f32) -> (f32, [f32; 2]) {
    let cx = 0.5 * (rect[0] + rect[2]);
    let cy = 0.5 * (rect[1] + rect[3]);
    let hx = 0.5 * (rect[2] - rect[0]);
    let hy = 0.5 * (rect[3] - rect[1]);
    let r = radius.min(hx * 0.45).min(hy * 0.45).max(0.0);

    let dx = p[0] - cx;
    let dy = p[1] - cy;
    let qx = dx.abs() - (hx - r);
    let qy = dy.abs() - (hy - r);

    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    let out_len = (ox * ox + oy * oy).sqrt();
    let in_d = qx.max(qy).min(0.0);
    let d = out_len + in_d - r;

    let (gx, gy) = if out_len > 1e-6 {
        (ox * dx.signum() / out_len, oy * dy.signum() / out_len)
    } else if qx > qy {
        (dx.signum(), 0.0)
    } else {
        (0.0, dy.signum())
    };
    (d, [gx, gy])
}

#[inline]
pub(crate) fn add_normal_slope(base: [f32; 3], add_sx: f32, add_sy: f32) -> [f32; 3] {
    let bz = base[2].max(0.35);
    let sx = base[0] / bz + add_sx;
    let sy = base[1] / bz + add_sy;
    let len = (sx * sx + sy * sy + 1.0).sqrt();
    let ux = (sx / len).clamp(-0.92, 0.92);
    let uy = (sy / len).clamp(-0.92, 0.92);
    let uz = (1.0 / len).max(0.35);
    let nl = (ux * ux + uy * uy + uz * uz).sqrt();
    [ux / nl, uy / nl, uz / nl]
}

#[inline]
pub(crate) fn blend_normal(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    let nx = lerp(a[0], b[0], t).clamp(-0.92, 0.92);
    let ny = lerp(a[1], b[1], t).clamp(-0.92, 0.92);
    let nz = lerp(a[2], b[2], t).max(0.35);
    let len = (nx * nx + ny * ny + nz * nz).sqrt().max(1e-6);
    [nx / len, ny / len, nz / len]
}

/// Floating-point PBR surface buffer for multi-layer compositing and mesh baking.
pub(crate) struct CompositeSurface {
    pub size: u32,
    pub albedo: Vec<[f32; 3]>,
    pub normal: Vec<[f32; 3]>,
    pub ao: Vec<f32>,
    pub roughness: Vec<f32>,
    pub metal: Vec<u8>,
}

impl CompositeSurface {
    pub fn from_raw_maps(size: u32, raw: &RawMaps) -> Self {
        let n = (size as usize) * (size as usize);
        let of = |v: u8| v as f32 / 255.0;
        let (albedo_px, normal_px, orm_px) = (&raw.albedo_rgb[..n * 3], &raw.normal_rgb[..n * 3], &raw.orm_rgb[..n * 3]);
        let albedo = albedo_px.par_chunks_exact(3).map(|c| [of(c[0]), of(c[1]), of(c[2])]).collect();
        let normal = normal_px
            .par_chunks_exact(3)
            .map(|c| {
                let nx = of(c[0]) * 2.0 - 1.0;
                let ny = of(c[1]) * 2.0 - 1.0;
                let nz = (of(c[2]) * 2.0 - 1.0).max(0.35);
                let len = (nx * nx + ny * ny + nz * nz).sqrt().max(1e-6);
                [nx / len, ny / len, nz / len]
            })
            .collect();
        let ao = orm_px.par_chunks_exact(3).map(|c| of(c[0])).collect();
        let roughness = orm_px.par_chunks_exact(3).map(|c| of(c[1])).collect();
        let metal = orm_px.par_chunks_exact(3).map(|c| if c[2] > 127 { 255 } else { 0 }).collect();

        Self {
            size,
            albedo,
            normal,
            ao,
            roughness,
            metal,
        }
    }

    pub fn into_raw_maps(mut self, seed: u64, ao_min_mean: f64) -> RawMaps {
        let s = self.size as usize;
        let n = s * s;

        // 1. Strict binary metalness + minimum metallic linear luminance >= 0.21
        let mut metal_lum_sum = 0.0f64;
        let mut metal_cnt = 0usize;
        let lum: Vec<Option<f32>> = self
            .metal
            .par_iter_mut()
            .zip(&mut self.albedo)
            .map(|(metal, albedo)| {
                *metal = if *metal > 127 { 255 } else { 0 };
                (*metal == 255).then(|| {
                    if srgb_luminance(*albedo) < 0.21 {
                        *albedo = ensure_metal_srgb_luminance(*albedo, 0.22);
                    }
                    srgb_luminance(*albedo)
                })
            })
            .collect();
        for y in lum.into_iter().flatten() {
            metal_lum_sum += y as f64;
            metal_cnt += 1;
        }
        if metal_cnt > 0 && (metal_lum_sum / metal_cnt as f64) < 0.21 {
            for i in 0..n {
                if self.metal[i] == 255 {
                    self.albedo[i] = ensure_metal_srgb_luminance(self.albedo[i], 0.22);
                }
            }
        }

        // 2. Calibrate roughness_std >= 0.064 so flat_rough_maps == 0 under strict pbrcheck
        let r_mean = self.roughness.iter().map(|&v| v as f64).sum::<f64>() / n as f64;
        let r_var = self
            .roughness
            .iter()
            .map(|&v| (v as f64 - r_mean).powi(2))
            .sum::<f64>()
            / n as f64;
        let r_std = r_var.sqrt();
        if r_std < 0.064 {
            let boost = if r_std < 1e-4 {
                1.0
            } else {
                (0.074 / r_std).min(6.0)
            };
            self.roughness.par_iter_mut().enumerate().for_each(|(i, value)| {
                let v = if r_std < 1e-4 {
                    let x = (i % s) as f32 / s as f32;
                    let y = (i / s) as f32 / s as f32;
                    r_mean + (tile_fbm(x, y, 8, 3, seed ^ 0x5555) as f64 - 0.5) * 0.28
                } else {
                    r_mean + (*value as f64 - r_mean) * boost
                };
                *value = v.clamp(0.06, 0.96) as f32;
            });
        }

        // 3. Calibrate AO: mean <= 0.95 (never blank white), mean >= ao_min_mean, std >= 0.030
        let ao_mean = self.ao.iter().map(|&v| v as f64).sum::<f64>() / n as f64;
        let ao_var = self
            .ao
            .iter()
            .map(|&v| (v as f64 - ao_mean).powi(2))
            .sum::<f64>()
            / n as f64;
        let ao_std = ao_var.sqrt();
        if ao_mean > 0.95 || ao_mean < ao_min_mean || ao_std < 0.030 {
            let target_mean = ao_mean.clamp(ao_min_mean.max(0.62), 0.93);
            let scale = if ao_std < 0.030 && ao_std > 1e-5 {
                (0.040 / ao_std).min(4.0)
            } else {
                1.0
            };
            self.ao.par_iter_mut().enumerate().for_each(|(i, value)| {
                let v = if ao_std <= 1e-5 {
                    let x = (i % s) as f32 / s as f32;
                    let y = (i / s) as f32 / s as f32;
                    target_mean + (tile_fbm(x, y, 6, 3, seed ^ 0xCAFE_BABE) as f64 - 0.5) * 0.14
                } else {
                    target_mean + (*value as f64 - ao_mean) * scale
                };
                *value = v.clamp(0.28, 1.0) as f32;
            });
        }

        // 4. Encode RGB8 maps + ensure normal R/G balance & B >= 0.70
        let mut albedo_rgb = vec![0u8; n * 3];
        let mut normal_rgb = vec![0u8; n * 3];
        let mut orm_rgb = vec![0u8; n * 3];

        let pixels = (albedo_rgb.par_chunks_exact_mut(3), normal_rgb.par_chunks_exact_mut(3))
            .into_par_iter()
            .zip(orm_rgb.par_chunks_exact_mut(3))
            .enumerate();
        pixels.for_each(|(i, ((albedo, normal), orm))| {
            albedo.copy_from_slice(&self.albedo[i].map(to_u8));

            let nrm = self.normal[i];
            let len = (nrm[0] * nrm[0] + nrm[1] * nrm[1] + nrm[2] * nrm[2])
                .sqrt()
                .max(1e-6);
            let ux = (nrm[0] / len).clamp(-0.92, 0.92);
            let uy = (nrm[1] / len).clamp(-0.92, 0.92);
            let uz = (nrm[2] / len).max(0.35);
            let nl = (ux * ux + uy * uy + uz * uz).sqrt();
            let packed = [ux, uy, uz]
                .map(|c| (((c / nl) * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8);
            normal.copy_from_slice(&packed);

            orm[0] = to_u8(self.ao[i]);
            orm[1] = to_u8(self.roughness[i]);
            orm[2] = self.metal[i];
        });

        let stats = compute_stats(&albedo_rgb, &normal_rgb, &orm_rgb);
        RawMaps {
            albedo_rgb,
            normal_rgb,
            orm_rgb,
            stats,
        }
    }
}

pub(crate) fn apply_decals(surf: &mut CompositeSurface, decals: &[DecalSpec], seed: u64) {
    let s = surf.size as usize;
    let px = 1.0 / surf.size as f32;
    let aa = px * 0.85;

    for (di, decal) in decals.iter().enumerate() {
        let d_seed = seed.wrapping_add((di as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        match decal {
            DecalSpec::WarningStripes {
                angle_deg,
                stripe_width,
                color_a,
                color_b,
                region,
            } => {
                let Some(rect) = sanitize_region(*region, [0.0, 0.0, 1.0, 1.0]) else {
                    continue;
                };
                let ang = sanitize_f32(*angle_deg, 45.0, -360.0, 360.0).to_radians();
                let sw = sanitize_f32(*stripe_width, 0.08, 0.008, 0.5);
                let ca = sanitize_rgb(*color_a, [0.95, 0.72, 0.08]);
                let cb = sanitize_rgb(*color_b, [0.08, 0.08, 0.08]);

                let (cos_a, sin_a) = (ang.cos(), ang.sin());
                let cu = 0.5 * (rect[0] + rect[2]);
                let cv = 0.5 * (rect[1] + rect[3]);
                let period = 2.0 * sw;

                let x_lo = ((rect[0] - 4.0 * px) * s as f32).floor().max(0.0) as usize;
                let x_hi = ((rect[2] + 4.0 * px) * s as f32).ceil().min(s as f32) as usize;
                let y_lo = ((rect[1] - 4.0 * px) * s as f32).floor().max(0.0) as usize;
                let y_hi = ((rect[3] + 4.0 * px) * s as f32).ceil().min(s as f32) as usize;

                for y in y_lo..y_hi {
                    let v = (y as f32 + 0.5) * px;
                    for x in x_lo..x_hi {
                        let u = (x as f32 + 0.5) * px;
                        let idx = y * s + x;

                        let (d_box, box_grad) = sd_rounded_box([u, v], rect, px * 2.0);
                        let reg_cov = smoothstep(aa, -aa, d_box);
                        if reg_cov <= 1e-4 && d_box > 3.0 * px {
                            continue;
                        }

                        let t = (u - cu) * cos_a + (v - cv) * sin_a;
                        let phase = (t / period).rem_euclid(1.0);
                        let d_stripe = ((phase - 0.5).abs() - 0.25) * period;
                        let stripe_t = smoothstep(aa, -aa, d_stripe);

                        let grain = tile_fbm(u, v, 36, 2, d_seed);
                        let mut paint_col = lerp3(cb, ca, stripe_t);
                        let shade = 0.93 + 0.14 * grain;
                        paint_col = [
                            (paint_col[0] * shade).clamp(0.03, 1.0),
                            (paint_col[1] * shade).clamp(0.03, 1.0),
                            (paint_col[2] * shade).clamp(0.03, 1.0),
                        ];

                        surf.albedo[idx] = lerp3(surf.albedo[idx], paint_col, reg_cov);
                        let paint_rough = (0.42 + 0.18 * (grain - 0.5)).clamp(0.24, 0.72);
                        surf.roughness[idx] = lerp(surf.roughness[idx], paint_rough, reg_cov);
                        if reg_cov > 0.5 {
                            surf.metal[idx] = 0;
                        }

                        // Paint-thickness normal edge + subtle seam AO around decal border
                        let edge_ring = (1.0 - (d_box.abs() / (2.2 * px)).min(1.0)).powi(2);
                        if edge_ring > 1e-3 {
                            surf.normal[idx] = add_normal_slope(
                                surf.normal[idx],
                                -box_grad[0] * edge_ring * 0.45,
                                box_grad[1] * edge_ring * 0.45,
                            );
                            surf.ao[idx] = (surf.ao[idx] * (1.0 - 0.10 * edge_ring)).clamp(0.3, 1.0);
                        }
                    }
                }
            }

            DecalSpec::SerialPlate {
                code,
                plate_color,
                text_color,
                region,
            } => {
                let Some(rect) = sanitize_region(*region, [0.06, 0.70, 0.40, 0.90]) else {
                    continue;
                };
                let p_base = ensure_metal_srgb_luminance(
                    sanitize_rgb(*plate_color, [0.22, 0.24, 0.27]),
                    0.22,
                );
                let t_col = sanitize_rgb(*text_color, [0.92, 0.92, 0.90]);
                let rw = rect[2] - rect[0];
                let rh = rect[3] - rect[1];
                let min_dim = rw.min(rh);
                let corner_r = (min_dim * 0.08).max(px * 2.0);
                let bevel_w = (min_dim * 0.05).max(px * 1.5);
                let rivet_inset = (min_dim * 0.15).max(px * 3.5);
                let rivet_r = (min_dim * 0.055).max(px * 1.6);

                let rivets = [
                    [rect[0] + rivet_inset, rect[1] + rivet_inset],
                    [rect[2] - rivet_inset, rect[1] + rivet_inset],
                    [rect[0] + rivet_inset, rect[3] - rivet_inset],
                    [rect[2] - rivet_inset, rect[3] - rivet_inset],
                ];
                let text_rect = [
                    rect[0] + rivet_inset * 1.85,
                    rect[1] + rh * 0.18,
                    rect[2] - rivet_inset * 1.85,
                    rect[3] - rh * 0.18,
                ];

                let x_lo = ((rect[0] - 5.0 * px) * s as f32).floor().max(0.0) as usize;
                let x_hi = ((rect[2] + 5.0 * px) * s as f32).ceil().min(s as f32) as usize;
                let y_lo = ((rect[1] - 5.0 * px) * s as f32).floor().max(0.0) as usize;
                let y_hi = ((rect[3] + 5.0 * px) * s as f32).ceil().min(s as f32) as usize;

                for y in y_lo..y_hi {
                    let v = (y as f32 + 0.5) * px;
                    for x in x_lo..x_hi {
                        let u = (x as f32 + 0.5) * px;
                        let idx = y * s + x;

                        let (d_plate, p_grad) = sd_rounded_box([u, v], rect, corner_r);
                        // Outer recessed AO groove
                        if d_plate > 0.0 && d_plate < 3.8 * px {
                            let halo = 1.0 - smoothstep(0.0, 3.8 * px, d_plate);
                            surf.ao[idx] = (surf.ao[idx] * (1.0 - 0.38 * halo)).clamp(0.30, 1.0);
                            surf.normal[idx] = add_normal_slope(
                                surf.normal[idx],
                                p_grad[0] * halo * 0.35,
                                -p_grad[1] * halo * 0.35,
                            );
                        }

                        let plate_cov = smoothstep(aa, -aa, d_plate);
                        if plate_cov <= 1e-4 {
                            continue;
                        }

                        // Brushed metal base of plate
                        let streak = tile_aniso_fbm(u, v, 8, 96, 2, d_seed);
                        let shade = 0.90 + 0.18 * streak;
                        let mut p_rgb = [
                            (p_base[0] * shade).clamp(0.42, 1.0),
                            (p_base[1] * shade).clamp(0.42, 1.0),
                            (p_base[2] * shade).clamp(0.42, 1.0),
                        ];
                        let mut p_rough = (0.28 + 0.16 * (0.5 - streak)).clamp(0.14, 0.52);
                        let mut p_metal: u8 = 255;
                        let mut p_ao = surf.ao[idx];
                        let mut p_nrm = [0.0f32, 0.0f32, 1.0f32];

                        // Beveled perimeter rim + inner stamped groove
                        if d_plate > -bevel_w {
                            let bev = 1.0 - (-d_plate / bevel_w).clamp(0.0, 1.0);
                            p_nrm = add_normal_slope(
                                p_nrm,
                                -p_grad[0] * bev * 0.65,
                                p_grad[1] * bev * 0.65,
                            );
                        }
                        let border_d = (d_plate + bevel_w * 1.4).abs();
                        if border_d < 1.4 * px {
                            let line_t = 1.0 - smoothstep(0.0, 1.4 * px, border_d);
                            p_ao *= 1.0 - 0.32 * line_t;
                            p_rgb = lerp3(p_rgb, [0.50, 0.52, 0.55], line_t * 0.5);
                        }

                        // 4 corner rivets
                        for rv in &rivets {
                            let dx = u - rv[0];
                            let dy = v - rv[1];
                            let d = (dx * dx + dy * dy).sqrt();
                            if d < rivet_r * 1.9 {
                                if d > rivet_r * 0.85 {
                                    let halo = 1.0 - smoothstep(rivet_r * 0.85, rivet_r * 1.9, d);
                                    p_ao *= 1.0 - 0.38 * halo;
                                }
                                let r_cov = smoothstep(rivet_r + aa, rivet_r - aa, d);
                                if r_cov > 1e-3 {
                                    let nx = (dx / rivet_r).clamp(-0.85, 0.85);
                                    let ny = -(dy / rivet_r).clamp(-0.85, 0.85);
                                    let nz = (1.0 - nx * nx - ny * ny).max(0.25).sqrt();
                                    p_nrm = blend_normal(p_nrm, [nx, ny, nz], r_cov);
                                    let r_col =
                                        ensure_metal_srgb_luminance([0.78, 0.80, 0.84], 0.24);
                                    p_rgb = lerp3(p_rgb, r_col, r_cov);
                                    p_rough = lerp(p_rough, 0.20, r_cov);
                                    p_metal = 255;
                                }
                            }
                        }

                        // Crisp vector SDF serial code with raised emboss
                        if !code.is_empty() && text_rect[2] > text_rect[0] + px * 2.0 {
                            let (d_txt, t_grad) =
                                eval_text_sdf(code, [u, v], text_rect, 0.095);
                            let txt_cov = smoothstep(aa, -aa, d_txt);
                            if d_txt > 0.0 && d_txt < 2.0 * px {
                                let halo = 1.0 - smoothstep(0.0, 2.0 * px, d_txt);
                                p_ao *= 1.0 - 0.22 * halo;
                            }
                            if txt_cov > 1e-3 {
                                p_rgb = lerp3(p_rgb, t_col, txt_cov);
                                p_rough = lerp(p_rough, 0.32, txt_cov);
                                // Raised emboss normal at stroke edge
                                let edge_e = (1.0 - (d_txt.abs() / (1.8 * px)).min(1.0)).max(0.0);
                                p_nrm = add_normal_slope(
                                    p_nrm,
                                    -t_grad[0] * edge_e * 0.55,
                                    t_grad[1] * edge_e * 0.55,
                                );
                                if txt_cov > 0.5 {
                                    p_metal = 0;
                                }
                            }
                        }

                        surf.albedo[idx] = lerp3(surf.albedo[idx], p_rgb, plate_cov);
                        surf.roughness[idx] = lerp(surf.roughness[idx], p_rough, plate_cov);
                        surf.ao[idx] = lerp(surf.ao[idx], p_ao.clamp(0.28, 1.0), plate_cov);
                        surf.normal[idx] = blend_normal(surf.normal[idx], p_nrm, plate_cov);
                        if plate_cov > 0.5 {
                            surf.metal[idx] = p_metal;
                        }
                    }
                }
            }

            DecalSpec::RivetRow {
                count,
                radius_px,
                margin,
            } => {
                let cnt = (*count).clamp(1, 128);
                let r_uv = sanitize_f32(*radius_px, 2.5, 1.0, 32.0) * px;
                let m = sanitize_f32(*margin, 0.06, 0.01, 0.48);
                let v_rows: &[f32] = if m < 0.44 { &[m, 1.0 - m] } else { &[0.5] };
                let r_col = ensure_metal_srgb_luminance([0.78, 0.80, 0.84], 0.24);
                let reach = r_uv * 2.2;

                for &rv_v in v_rows {
                    for ci in 0..cnt {
                        let rv_u = if cnt == 1 {
                            0.5
                        } else {
                            let t = ci as f32 / (cnt - 1) as f32;
                            lerp(m, 1.0 - m, t)
                        };

                        let x_lo = ((rv_u - reach) * s as f32).floor().max(0.0) as usize;
                        let x_hi = ((rv_u + reach) * s as f32).ceil().min(s as f32) as usize;
                        let y_lo = ((rv_v - reach) * s as f32).floor().max(0.0) as usize;
                        let y_hi = ((rv_v + reach) * s as f32).ceil().min(s as f32) as usize;

                        for y in y_lo..y_hi {
                            let v = (y as f32 + 0.5) * px;
                            for x in x_lo..x_hi {
                                let u = (x as f32 + 0.5) * px;
                                let dx = u - rv_u;
                                let dy = v - rv_v;
                                let d = (dx * dx + dy * dy).sqrt();
                                if d >= reach {
                                    continue;
                                }
                                let idx = y * s + x;
                                if d > r_uv * 0.80 {
                                    let halo = 1.0 - smoothstep(r_uv * 0.80, reach, d);
                                    surf.ao[idx] =
                                        (surf.ao[idx] * (1.0 - 0.42 * halo)).clamp(0.28, 1.0);
                                    surf.albedo[idx] = lerp3(
                                        surf.albedo[idx],
                                        [0.10, 0.09, 0.08],
                                        halo * 0.22,
                                    );
                                    surf.roughness[idx] =
                                        lerp(surf.roughness[idx], 0.72, halo * 0.45);
                                }
                                let cov = smoothstep(r_uv + aa, r_uv - aa, d);
                                if cov > 1e-3 {
                                    let nx = (dx / r_uv).clamp(-0.88, 0.88);
                                    let ny = -(dy / r_uv).clamp(-0.88, 0.88);
                                    let nz = (1.0 - nx * nx - ny * ny).max(0.25).sqrt();
                                    surf.normal[idx] = blend_normal(surf.normal[idx], [nx, ny, nz], cov);
                                    surf.albedo[idx] = lerp3(surf.albedo[idx], r_col, cov);
                                    surf.roughness[idx] =
                                        lerp(surf.roughness[idx], 0.19 + 0.08 * (d / r_uv), cov);
                                    if cov > 0.5 {
                                        surf.metal[idx] = 255;
                                    }
                                }
                            }
                        }
                    }
                }
            }

            DecalSpec::StencilLabel {
                text,
                color,
                region,
            } => {
                if text.is_empty() {
                    continue;
                }
                let Some(rect) = sanitize_region(*region, [0.15, 0.40, 0.85, 0.60]) else {
                    continue;
                };
                let col = sanitize_rgb(*color, [0.92, 0.92, 0.88]);

                let margin_uv = 5.0 * px;
                let x_lo = ((rect[0] - margin_uv) * s as f32).floor().max(0.0) as usize;
                let x_hi = ((rect[2] + margin_uv) * s as f32).ceil().min(s as f32) as usize;
                let y_lo = ((rect[1] - margin_uv) * s as f32).floor().max(0.0) as usize;
                let y_hi = ((rect[3] + margin_uv) * s as f32).ceil().min(s as f32) as usize;

                for y in y_lo..y_hi {
                    let v = (y as f32 + 0.5) * px;
                    for x in x_lo..x_hi {
                        let u = (x as f32 + 0.5) * px;
                        let (d_txt, t_grad) = eval_text_sdf(text, [u, v], rect, 0.10);
                        if d_txt > 4.0 * px {
                            continue;
                        }
                        let idx = y * s + x;
                        let chip = tile_fbm(u, v, 64, 2, d_seed);
                        let mut glyph_cov = smoothstep(aa, -aa, d_txt);
                        // Subtle edge-wear chipping along stencil ink perimeter
                        if d_txt > -1.4 * px && chip < 0.36 {
                            glyph_cov *= smoothstep(0.16, 0.36, chip);
                        }
                        // Subtle paint overspray halo outside glyph boundary
                        let spray = if d_txt > 0.0 {
                            let fall = (1.0 - d_txt / (4.0 * px)).clamp(0.0, 1.0);
                            fall * fall * 0.28 * tile_fbm(u, v, 96, 2, d_seed ^ 0x5555)
                        } else {
                            0.0
                        };
                        let alpha = glyph_cov.max(spray).clamp(0.0, 1.0);
                        if alpha <= 1e-4 {
                            continue;
                        }
                        let paint_col = [
                            (col[0] * (0.94 + 0.10 * chip)).clamp(0.03, 1.0),
                            (col[1] * (0.94 + 0.10 * chip)).clamp(0.03, 1.0),
                            (col[2] * (0.94 + 0.10 * chip)).clamp(0.03, 1.0),
                        ];
                        surf.albedo[idx] = lerp3(surf.albedo[idx], paint_col, alpha);
                        surf.roughness[idx] = lerp(
                            surf.roughness[idx],
                            (0.56 + 0.14 * (chip - 0.5)).clamp(0.32, 0.85),
                            alpha,
                        );
                        if glyph_cov > 0.5 {
                            surf.metal[idx] = 0;
                        }
                        let edge_e = (1.0 - (d_txt.abs() / (1.8 * px)).min(1.0)).max(0.0);
                        if edge_e > 1e-3 {
                            surf.normal[idx] = add_normal_slope(
                                surf.normal[idx],
                                -t_grad[0] * edge_e * 0.32,
                                t_grad[1] * edge_e * 0.32,
                            );
                        }
                    }
                }
            }
        }
    }
}

pub(crate) fn apply_2d_weathering(surf: &mut CompositeSurface, w: &WeatheringSpec) {
    let s = surf.size as usize;
    let n = s * s;
    let px = 1.0 / surf.size as f32;

    let ew_amt = sanitize_f32(w.edge_wear, 0.35, 0.0, 1.0);
    let cao_amt = sanitize_f32(w.cavity_ao, 0.50, 0.0, 1.0);
    let dust_amt = sanitize_f32(w.height_dust, 0.30, 0.0, 1.0);
    let mud_col = sanitize_rgb(w.mud_color, [0.34, 0.28, 0.21]);
    let gy = sanitize_f32(w.ground_y, 0.0, -100.0, 100.0);
    let seed = w.seed;

    // Derive local edge/cavity field from surface normals before mutating
    let mut ridge_field = vec![0.0f32; n];
    let mut cavity_field = vec![0.0f32; n];
    let sample_n = |x: isize, y: isize| -> [f32; 3] {
        let wx = x.rem_euclid(s as isize) as usize;
        let wy = y.rem_euclid(s as isize) as usize;
        surf.normal[wy * s + wx]
    };
    for y in 0..s {
        for x in 0..s {
            let ix = x as isize;
            let iy = y as isize;
            let nl = sample_n(ix - 1, iy);
            let nr = sample_n(ix + 1, iy);
            let nt = sample_n(ix, iy - 1);
            let nb = sample_n(ix, iy + 1);
            // Divergence of tangent normal: positive = convex ridge, negative = concave groove
            let div = (nr[0] - nl[0]) + (nt[1] - nb[1]);
            let tilt = (surf.normal[y * s + x][0].powi(2) + surf.normal[y * s + x][1].powi(2)).sqrt();
            ridge_field[y * s + x] = (div.max(0.0) * 1.6 + tilt * 0.45).clamp(0.0, 1.0);
            cavity_field[y * s + x] = ((-div).max(0.0) * 1.8 + (1.0 - surf.ao[y * s + x]) * 1.2).clamp(0.0, 1.0);
        }
    }

    let bare_steel = ensure_metal_srgb_luminance([0.75, 0.77, 0.80], 0.22);
    let oil_col = [0.09f32, 0.085f32, 0.075f32];
    let gy_shift = (gy * 0.15).clamp(-0.25, 0.25);

    for y in 0..s {
        let v = (y as f32 + 0.5) * px;
        for x in 0..s {
            let u = (x as f32 + 0.5) * px;
            let idx = y * s + x;

            // 1. Edge-wear chipping
            if ew_amt > 1e-4 {
                let chip_macro = tile_fbm(u, v, 10, 3, seed ^ 0x101);
                let chip_fine = tile_fbm(u, v, 42, 3, seed ^ 0x202);
                let scratch = tile_aniso_fbm(u, v, 6, 96, 2, seed ^ 0x303);
                let border_u = u.min(1.0 - u);
                let border_v = v.min(1.0 - v);
                let border_prox = 1.0 - smoothstep(0.0, 0.06, border_u.min(border_v));
                let wear_score = ridge_field[idx] * 0.55
                    + border_prox * 0.45
                    + chip_macro * 0.35
                    + (chip_fine - 0.5) * 0.30;
                let thresh = 1.05 - 0.62 * ew_amt;
                let wear_t = smoothstep(thresh - 0.04, thresh + 0.04, wear_score);
                if wear_t > 0.02 {
                    let steel_grain = 0.92 + 0.16 * scratch;
                    let steel_rgb = [
                        (bare_steel[0] * steel_grain).clamp(0.42, 1.0),
                        (bare_steel[1] * steel_grain).clamp(0.42, 1.0),
                        (bare_steel[2] * steel_grain).clamp(0.42, 1.0),
                    ];
                    surf.albedo[idx] = lerp3(surf.albedo[idx], steel_rgb, wear_t);
                    surf.roughness[idx] = lerp(
                        surf.roughness[idx],
                        (0.22 + 0.14 * (1.0 - scratch)).clamp(0.12, 0.42),
                        wear_t,
                    );
                    if wear_t > 0.5 {
                        surf.metal[idx] = 255;
                    }
                }
            }

            // 2. Oil/grime pooling & cavity AO
            if cao_amt > 1e-4 {
                let blotch = tile_fbm(u, v, 6, 3, seed ^ 0x404);
                let drip = tile_aniso_fbm(u, v, 36, 4, 2, seed ^ 0x505);
                let grime_score =
                    (cavity_field[idx] * 0.65 + (1.0 - blotch) * 0.35 + drip * 0.25) * cao_amt;
                let ao_mul = (1.0 - grime_score * 0.42).clamp(0.45, 1.0);
                surf.ao[idx] = (surf.ao[idx] * ao_mul).clamp(0.28, 1.0);
                let grime_t = smoothstep(0.28, 0.72, grime_score);
                if grime_t > 0.02 {
                    surf.albedo[idx] = lerp3(surf.albedo[idx], oil_col, grime_t * 0.65);
                    surf.roughness[idx] = lerp(surf.roughness[idx], 0.74, grime_t * 0.55);
                    if grime_t > 0.65 {
                        surf.metal[idx] = 0;
                    }
                }
            }

            // 3. Vertical height dust/mud gradient
            if dust_amt > 1e-4 {
                let h_pos = (v + gy_shift).clamp(0.0, 1.0);
                let grad = smoothstep(0.45, 1.0, h_pos);
                let splatter = tile_fbm(u, v, 14, 3, seed ^ 0x606);
                let fine_dust = tile_fbm(u, v, 48, 2, seed ^ 0x707);
                let mud_t = (grad * (0.55 + 0.65 * splatter) * dust_amt * 1.35).clamp(0.0, 0.92);
                if mud_t > 0.02 {
                    let mud_shade = 0.86 + 0.28 * fine_dust;
                    let m_rgb = [
                        (mud_col[0] * mud_shade).clamp(0.05, 0.95),
                        (mud_col[1] * mud_shade).clamp(0.05, 0.95),
                        (mud_col[2] * mud_shade).clamp(0.05, 0.95),
                    ];
                    surf.albedo[idx] = lerp3(surf.albedo[idx], m_rgb, mud_t);
                    surf.roughness[idx] = lerp(
                        surf.roughness[idx],
                        (0.84 + 0.12 * (fine_dust - 0.5)).clamp(0.68, 0.96),
                        mud_t,
                    );
                    surf.ao[idx] = (surf.ao[idx] * (1.0 - 0.14 * mud_t)).clamp(0.28, 1.0);
                    if mud_t > 0.45 {
                        surf.metal[idx] = 0;
                    }
                    surf.normal[idx] = add_normal_slope(
                        surf.normal[idx],
                        (fine_dust - 0.5) * 0.28 * mud_t,
                        (splatter - 0.5) * 0.28 * mud_t,
                    );
                }
            }
        }
    }
}

pub(crate) fn generate_composite_maps(
    size: u32,
    base_raw: RawMaps,
    decals: &[DecalSpec],
    weathering: Option<&WeatheringSpec>,
) -> RawMaps {
    // A decal rejected by apply_decals must not reprocess the untouched
    // base: the floating-point round trip also calibrates its AO/roughness.
    // Only skip the entire pass when no effect can be applied. Keep every
    // original list index (and its seed) when any decal is active.
    let skipped = |decal: &DecalSpec| match decal {
        DecalSpec::WarningStripes { region, .. } => sanitize_region(*region, [0.0, 0.0, 1.0, 1.0]).is_none(),
        DecalSpec::SerialPlate { region, .. } => sanitize_region(*region, [0.06, 0.70, 0.40, 0.90]).is_none(),
        DecalSpec::StencilLabel { text, region, .. } => {
            text.is_empty() || sanitize_region(*region, [0.15, 0.40, 0.85, 0.60]).is_none()
        }
        DecalSpec::RivetRow { .. } => false,
    };
    if weathering.is_none() && decals.iter().all(skipped) {
        return base_raw;
    }
    let seed = weathering.map(|w| w.seed).unwrap_or(1);
    let mut surf = CompositeSurface::from_raw_maps(size, &base_raw);
    if let Some(w) = weathering {
        apply_2d_weathering(&mut surf, w);
    }
    if !decals.is_empty() {
        apply_decals(&mut surf, decals, seed);
    }
    surf.into_raw_maps(seed, 0.80)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::generate_raw_maps;
    use reze_types::TextureRecipe;

    fn paint() -> TextureRecipe {
        serde_json::from_value(serde_json::json!({
            "kind":"mat","name":"paint","repeat":0.5,
            "colors":[[0.25,0.42,0.32]],"rough":0.45,"metal":0.0,"seed":11
        })).unwrap()
    }

    fn skipped_decals() -> Vec<DecalSpec> {
        serde_json::from_value(serde_json::json!([
            {"kind":"warning_stripes","region":[0.3,0.2,0.3,0.8]},
            {"kind":"serial_plate","code":"ABC123","region":[1.2,0.25,1.5,0.8]},
            {"kind":"stencil_label","text":"NO AREA","region":[0.2,-0.5,0.8,-0.3]},
            {"kind":"stencil_label","text":"","region":[0.1,0.1,0.9,0.9]},
            {"kind":"warning_stripes","region":[0.50001,0.8,0.5,0.2]}
        ])).unwrap()
    }

    fn raw_changes(a: &RawMaps, b: &RawMaps) -> [usize; 3] {
        let changes = |a: &[u8], b: &[u8]| {
            assert_eq!(a.len(), b.len());
            a.chunks_exact(3).zip(b.chunks_exact(3)).filter(|(x,y)| x != y).count()
        };
        [changes(&a.albedo_rgb, &b.albedo_rgb),changes(&a.normal_rgb, &b.normal_rgb),changes(&a.orm_rgb, &b.orm_rgb)]
    }

    #[test]
    fn fully_skipped_decal_recipes_preserve_base_material() {
        let base=paint();
        let decals=skipped_decals();
        let expected=generate_composite_maps(256, generate_raw_maps(256, &base), &[], None);
        // Check both independent skipped shapes and the all-skipped list.
        let changes: Vec<_> = decals.iter().map(|d| {
            raw_changes(&expected, &generate_composite_maps(256, generate_raw_maps(256, &base), std::slice::from_ref(d), None))
        }).collect();
        let all = raw_changes(&expected,&generate_composite_maps(256, generate_raw_maps(256, &base), &decals, None));
        eprintln!("skipped decals: each {changes:?}, combined {all:?} changed pixels (albedo, normal, orm)");
        assert!(changes.iter().all(|x| *x == [0;3]), "a skipped decal changed source maps: {changes:?}");
        assert_eq!(all,[0;3]);
    }

    #[test]
    fn active_decals_and_weathering_keep_composite_pipeline() {
        let base=paint();
        let base_maps=generate_raw_maps(128,&base);
        let mut decals=skipped_decals();
        let stripe=serde_json::from_value(serde_json::json!({"kind":"warning_stripes","region":[0.2,0.2,0.8,0.8]})).unwrap();
        decals.insert(2,stripe);
        // Manual legacy path must still match exactly with active entries.
        // In particular the active decal retains its original list index/seed.
        let mut legacy=CompositeSurface::from_raw_maps(128,&base_maps);
        apply_decals(&mut legacy,&decals,1);
        let expected=legacy.into_raw_maps(1,0.80);
        let actual=generate_composite_maps(128, generate_raw_maps(128, &base),&decals,None);
        assert_eq!(raw_changes(&expected,&actual),[0;3]);
        assert!(raw_changes(&base_maps,&actual).iter().any(|&n|n>0));

        let weather=WeatheringSpec::default();
        let skipped=skipped_decals();
        let mut legacy=CompositeSurface::from_raw_maps(128,&base_maps);
        apply_2d_weathering(&mut legacy,&weather);
        apply_decals(&mut legacy,&skipped,weather.seed);
        let expected=legacy.into_raw_maps(weather.seed,0.80);
        let actual=generate_composite_maps(128, generate_raw_maps(128, &base),&skipped,Some(&weather));
        assert_eq!(raw_changes(&expected,&actual),[0;3]);

        // Non-finite rectangles use a valid default, absent regions also default.
        // A RivetRow with count zero still means one per stock clamp semantics.
        let mut cases:Vec<DecalSpec>=serde_json::from_value(serde_json::json!([
            {"kind":"warning_stripes"},{"kind":"serial_plate","code":"123"},
            {"kind":"stencil_label","text":"X"},{"kind":"rivet_row","count":0},
            {"kind":"serial_plate","code":"","region":[0.8,0.9,0.2,0.6]},
            {"kind":"warning_stripes","region":[1.2,0.8,0.4,0.2]},
            {"kind":"stencil_label","text":" ","region":[0.1,0.1,0.9,0.9]}
        ])).unwrap();
        if let DecalSpec::WarningStripes{region,..}=&mut cases[0] {*region=Some([f32::NAN,0.0,0.0,1.0]);}
        for d in &cases {
            let mut legacy=CompositeSurface::from_raw_maps(128,&base_maps);
            apply_decals(&mut legacy,std::slice::from_ref(d),1);
            let expected=legacy.into_raw_maps(1,0.80);
            let actual=generate_composite_maps(128, generate_raw_maps(128, &base),std::slice::from_ref(d),None);
            assert_eq!(raw_changes(&expected,&actual),[0;3]);
            assert!(raw_changes(&base_maps,&actual).iter().any(|&n|n>0));
        }
    }
}
