//! Procedural loop-seamless 8×8 (64-frame) VFX flipbook atlases (smoke, fire, steam)
//! and seamless directional flowing-water normal + Jacobian crest-foam maps.

use crate::noise::{splitmix64, tile_aniso_fbm, tile_fbm};
use crate::png_enc;
use rayon::prelude::*;
use reze_types::{RezeError, RezeResult};
use std::f32::consts::TAU;
use std::io::Write as _;
use std::path::Path;

/// Supported procedural VFX flipbook types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VfxKind {
    Smoke,
    Fire,
    Steam,
}

impl VfxKind {
    pub fn from_name(name: &str) -> RezeResult<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "smoke" => Ok(Self::Smoke),
            "fire" | "flame" => Ok(Self::Fire),
            "steam" | "vapor" => Ok(Self::Steam),
            other => Err(RezeError::invalid(format!(
                "vfx: unknown flipbook kind '{other}' (use \"smoke\", \"fire\", or \"steam\")"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Smoke => "smoke",
            Self::Fire => "fire",
            Self::Steam => "steam",
        }
    }
}

/// Generated 8×8 (64-frame) RGBA8 VFX flipbook atlas.
pub struct FlipbookAtlas {
    pub kind: VfxKind,
    pub size: u32,
    pub grid: u32,
    pub frames: u32,
    pub rgba: Vec<u8>,
}

/// Generated seamless directional flowing-water PBR maps (`u=0↔1` and `v=0↔1` periodic).
pub struct WaterFlowMaps {
    pub size: u32,
    pub normal_rgb: Vec<u8>,
    pub foam_rgb: Vec<u8>,
    pub flow_rgb: Vec<u8>,
}

#[inline]
fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[inline]
fn sm(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    [0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * t)
}

/// 3D value noise periodic in Z (`period_z`), smooth in X and Y.
#[inline]
fn noise3_periodic_z(x: f32, y: f32, z: f32, period_z: i32, seed: u64) -> f32 {
    let ix = x.floor() as i64;
    let iy = y.floor() as i64;
    let iz = z.floor() as i32;
    let fx = x - ix as f32;
    let fy = y - iy as f32;
    let fz = z - iz as f32;
    let tx = fx * fx * (3.0 - 2.0 * fx);
    let ty = fy * fy * (3.0 - 2.0 * fy);
    let tz = fz * fz * (3.0 - 2.0 * fz);
    let pz = period_z.max(1);
    let at = |dx: i64, dy: i64, dz: i32| -> f32 {
        let wz = (iz + dz).rem_euclid(pz) as u64;
        let k = seed
            ^ ((ix + dx) as u64).wrapping_mul(0xD6E8_FEB8_6659_FD93)
            ^ ((iy + dy) as u64).wrapping_mul(0xA5A3_564E_27F8_862D)
            ^ wz.wrapping_mul(0x9E6C_63D0_876A_68E5);
        ((splitmix64(k) >> 40) as f32) * (1.0 / 16_777_216.0)
    };
    let c00 = lerp(at(0, 0, 0), at(1, 0, 0), tx);
    let c10 = lerp(at(0, 1, 0), at(1, 1, 0), tx);
    let c01 = lerp(at(0, 0, 1), at(1, 0, 1), tx);
    let c11 = lerp(at(0, 1, 1), at(1, 1, 1), tx);
    lerp(lerp(c00, c10, ty), lerp(c01, c11, ty), tz)
}

/// Time-periodic 3D fBm (`phase in [0, 1)` loops seamlessly).
fn fbm3_loop(x: f32, y: f32, phase: f32, freq_xy: f32, period_t: i32, octaves: u32, seed: u64) -> f32 {
    let mut sum = 0.0f32;
    let mut norm = 0.0f32;
    let mut amp = 0.5f32;
    let mut fxy = freq_xy;
    let mut pt = period_t.max(1);
    for oct in 0..octaves.max(1) {
        let s = seed.wrapping_add((oct as u64 + 1).wrapping_mul(0x517cc1b727220a95));
        sum += noise3_periodic_z(x * fxy, y * fxy, phase * pt as f32, pt, s) * amp;
        norm += amp;
        amp *= 0.5;
        fxy *= 2.02;
        pt = pt.saturating_mul(2);
    }
    if norm > 0.0 { (sum / norm).clamp(0.0, 1.0) } else { 0.5 }
}

/// Dual-phase rising curl-advected field (100% loop-seamless across `phase = 0 <-> 1`).
fn advected_field(u: f32, v: f32, phase: f32, rise: f32, freq: f32, octaves: u32, seed: u64) -> f32 {
    let sample_at = |p: f32| -> f32 {
        let vy = v + p * rise;
        // 2D curl-like domain warp from finite-difference potential
        let e = 0.03;
        let psi_x = fbm3_loop(u + e, vy, p, freq * 0.65, 2, 2, seed ^ 0x101)
            - fbm3_loop(u - e, vy, p, freq * 0.65, 2, 2, seed ^ 0x101);
        let psi_y = fbm3_loop(u, vy + e, p, freq * 0.65, 2, 2, seed ^ 0x101)
            - fbm3_loop(u, vy - e, p, freq * 0.65, 2, 2, seed ^ 0x101);
        let wu = u + psi_y * 0.65;
        let wv = vy - psi_x * 0.65;
        fbm3_loop(wu, wv, p, freq, 2, octaves, seed ^ 0x202)
    };
    let p0 = phase.rem_euclid(1.0);
    let p1 = (p0 + 0.5).rem_euclid(1.0);
    let w0 = 1.0 - (2.0 * p0 - 1.0).abs();
    let w1 = 1.0 - w0;
    sample_at(p0) * w0 + sample_at(p1) * w1
}

/// Physical blackbody Kelvin-inspired fire color ramp:
/// `t = 0.0` (soot) -> deep crimson -> bright orange -> `t = 1.0` (white-yellow hot core).
fn blackbody_fire(t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    if t < 0.25 {
        mix3([0.05, 0.03, 0.03], [0.58, 0.07, 0.01], t / 0.25)
    } else if t < 0.55 {
        mix3([0.58, 0.07, 0.01], [0.98, 0.38, 0.04], (t - 0.25) / 0.30)
    } else if t < 0.82 {
        mix3([0.98, 0.38, 0.04], [1.0, 0.82, 0.22], (t - 0.55) / 0.27)
    } else {
        mix3([1.0, 0.82, 0.22], [1.0, 0.99, 0.86], (t - 0.82) / 0.18)
    }
}

/// Evaluate one texel `(u, v in [0, 1))` of a flipbook frame at `phase in [0, 1)`.
fn eval_flipbook_texel(kind: VfxKind, u: f32, v: f32, phase: f32, seed: u64) -> [u8; 4] {
    // Frame coordinates: (0,0) top-left, (1,1) bottom-right -> rising plume moves toward -v.
    let cx = (u - 0.5) * 2.0;
    let cy = (v - 0.5) * 2.0;
    let r = cx.hypot(cy);

    match kind {
        VfxKind::Smoke => {
            let env = (1.0 - sm(0.22, 0.95, r)).powf(1.3);
            if env <= 1e-4 {
                return [128, 128, 132, 0];
            }
            let d = advected_field(u, v, phase, 0.9, 3.6, 4, seed);
            let d_lit = advected_field(u - 0.06, v - 0.06, phase, 0.9, 3.6, 3, seed);
            let density = sm(0.26, 0.78, d * 0.72 + env * 0.58) * env;
            let scatter = ((d - d_lit) * 1.8 + 0.55 - cy * 0.22).clamp(0.0, 1.0);
            let col = mix3([0.22, 0.23, 0.26], [0.84, 0.82, 0.79], scatter);
            [to_u8(col[0]), to_u8(col[1]), to_u8(col[2]), to_u8(density * 0.95)]
        }
        VfxKind::Fire => {
            // Teardrop flame envelope: wide at bottom (v ~ 0.82), tapered at top (v ~ 0.08).
            let h_norm = (1.0 - v).clamp(0.0, 1.0); // 0 at bottom, 1 at top
            let width = lerp(0.56, 0.14, h_norm.powf(0.85));
            let dx = (u - 0.5).abs() / width.max(0.05);
            let bottom_cap = sm(0.02, 0.22, h_norm);
            let top_fade = 1.0 - sm(0.68, 0.98, h_norm);
            let env = (1.0 - sm(0.15, 1.05, dx)) * bottom_cap * top_fade;
            if env <= 1e-4 {
                return [15, 8, 8, 0];
            }
            let turb = advected_field(u, v, phase, 1.8, 4.5, 4, seed);
            let heat = (env * 0.85 + (turb - 0.32) * 0.78 - h_norm * 0.22).clamp(0.0, 1.0);
            // Turbulence can stay hot even where the envelope tends to
            // zero. Fade only that thin fringe before the hard zero cutoff;
            // keep the bright interior and the periodic turbulence unchanged.
            let alpha = sm(0.16, 0.56, heat) * bottom_cap * sm(1e-4, 0.05, env);
            let col = blackbody_fire(heat);
            [to_u8(col[0]), to_u8(col[1]), to_u8(col[2]), to_u8(alpha)]
        }
        VfxKind::Steam => {
            let h_norm = (1.0 - v).clamp(0.0, 1.0);
            let spread = lerp(0.32, 0.82, h_norm);
            let dx = (u - 0.5).abs() / spread;
            let env = (1.0 - sm(0.10, 1.0, dx)) * sm(0.03, 0.18, h_norm) * (1.0 - sm(0.65, 0.98, h_norm));
            if env <= 1e-4 {
                return [235, 242, 248, 0];
            }
            let wisp = advected_field(u, v, phase, 1.3, 4.8, 4, seed);
            let alpha = sm(0.34, 0.84, wisp * 0.8 + env * 0.45) * env * 0.72;
            let shade = (0.84 + 0.16 * wisp).clamp(0.0, 1.0);
            let col = [shade * 0.95, shade * 0.97, shade];
            [to_u8(col[0]), to_u8(col[1]), to_u8(col[2]), to_u8(alpha)]
        }
    }
}

/// Generate a loop-seamless `8×8` (64-frame) RGBA8 VFX flipbook atlas (`size` in `512..=2048`).
pub fn generate_flipbook(kind: VfxKind, size: u32, seed: u64) -> RezeResult<FlipbookAtlas> {
    if !size.is_power_of_two() || !(512..=2048).contains(&size) {
        return Err(RezeError::texture(format!(
            "vfx flipbook size {size} must be a power of two in [512, 2048]"
        )));
    }
    let grid = 8u32;
    let frames = grid * grid;
    let cell = (size / grid) as usize;
    let s = size as usize;
    let mut rgba = vec![0u8; s * s * 4];

    rgba.par_chunks_mut(s * 4).enumerate().for_each(|(y, row)| {
        let fy = (y / cell) as u32;
        let ly = (y % cell) as f32 / cell as f32;
        for x in 0..s {
            let fx = (x / cell) as u32;
            let lx = (x % cell) as f32 / cell as f32;
            let frame_idx = fy * grid + fx;
            let phase = frame_idx as f32 / frames as f32;
            let px = eval_flipbook_texel(kind, lx, ly, phase, seed);
            let o = x * 4;
            row[o..o + 4].copy_from_slice(&px);
        }
    });

    Ok(FlipbookAtlas {
        kind,
        size,
        grid,
        frames,
        rgba,
    })
}

/// Generate seamless directional flowing-water Normal, Jacobian-crest Foam, and Flow-vector maps.
/// Guaranteed exact periodicity across both `u=0↔1` and `v=0↔1`.
pub fn water_flow_maps(size: u32, flow_dir: [f32; 2], seed: u64) -> RezeResult<WaterFlowMaps> {
    if !size.is_power_of_two() || !(256..=2048).contains(&size) {
        return Err(RezeError::texture(format!(
            "water_flow_maps size {size} must be a power of two in [256, 2048]"
        )));
    }
    if !flow_dir[0].is_finite() || !flow_dir[1].is_finite() {
        return Err(RezeError::invalid("water_flow_maps: flow_dir must be finite"));
    }
    let flen = flow_dir[0].hypot(flow_dir[1]);
    if flen < 1e-6 {
        return Err(RezeError::invalid("water_flow_maps: flow_dir cannot be zero"));
    }
    let dir = [flow_dir[0] / flen, flow_dir[1] / flen];
    let perp = [-dir[1], dir[0]];

    // Build 12 integer-periodic wave components aligned primarily with `dir` so every wave
    // wraps identically across u=0<->1 and v=0<->1.
    let mut waves: Vec<(f32, f32, f32, f32, f32)> = Vec::with_capacity(12);
    for i in 0..12u64 {
        let h1 = ((splitmix64(seed ^ i.wrapping_mul(0x9E37_79B9_7F4A_7C15)) >> 40) as f32) / 16_777_216.0;
        let h2 = ((splitmix64(seed ^ (i + 37).wrapping_mul(0xBF58_476D_1CE4_E5B9)) >> 40) as f32) / 16_777_216.0;
        let spread = (h1 - 0.5) * 1.25;
        let base_freq = 3.0 + (i as f32) * 1.45;
        let wx = (dir[0] * base_freq + perp[0] * base_freq * spread).round();
        let wy = (dir[1] * base_freq + perp[1] * base_freq * spread).round();
        let (kx, ky) = if wx == 0.0 && wy == 0.0 { (1.0, 0.0) } else { (wx, wy) };
        let klen = kx.hypot(ky);
        let amp = 0.055 / klen.powf(0.85);
        let steep = (0.35 / (klen * amp * 12.0)).min(0.42);
        let phase = h2 * TAU;
        waves.push((kx, ky, amp, steep, phase));
    }

    let s = size as usize;
    let mut normal_rgb = vec![0u8; s * s * 3];
    let mut foam_rgb = vec![0u8; s * s * 3];
    let mut flow_rgb = vec![0u8; s * s * 3];

    (
        normal_rgb.par_chunks_mut(s * 3),
        foam_rgb.par_chunks_mut(s * 3),
    )
        .into_par_iter()
        .zip(flow_rgb.par_chunks_mut(s * 3))
        .enumerate()
        .for_each(|(y, ((n_row, f_row), fl_row))| {
            let v = y as f32 / s as f32;
            for x in 0..s {
                let u = x as f32 / s as f32;
                let mut dh_du = 0.0f32;
                let mut dh_dv = 0.0f32;
                // Jacobian matrix of horizontal Gerstner displacement (for crest pinching foam)
                let mut jxx = 1.0f32;
                let mut jyy = 1.0f32;
                let mut jxy = 0.0f32;
                for &(kx, ky, amp, steep, ph) in &waves {
                    let arg = TAU * (kx * u + ky * v) + ph;
                    let (sa, ca) = arg.sin_cos();
                    let wx = TAU * kx;
                    let wy = TAU * ky;
                    dh_du += -amp * sa * wx;
                    dh_dv += -amp * sa * wy;
                    let klen = kx.hypot(ky);
                    let dx = kx / klen;
                    let dy = ky / klen;
                    let q = steep * amp * TAU * klen;
                    jxx -= q * dx * dx * ca;
                    jyy -= q * dy * dy * ca;
                    jxy -= q * dx * dy * ca;
                }
                // High-frequency periodic micro-ripples (exact tileable)
                let eps = 1.0 / s as f32;
                let r_c = tile_aniso_fbm(u, v, 16, 48, 3, seed ^ 0x7777);
                let r_u = tile_aniso_fbm(u + eps, v, 16, 48, 3, seed ^ 0x7777);
                let r_v = tile_aniso_fbm(u, v + eps, 16, 48, 3, seed ^ 0x7777);
                dh_du += (r_u - r_c) * 14.0;
                dh_dv += (r_v - r_c) * 14.0;

                let nx = -dh_du * 0.45;
                let ny = dh_dv * 0.45;
                let nz = 1.0f32;
                let nlen = (nx * nx + ny * ny + nz * nz).sqrt().max(1e-6);
                let ux = (nx / nlen).clamp(-0.92, 0.92);
                let uy = (ny / nlen).clamp(-0.92, 0.92);
                let uz = (nz / nlen).max(0.35);
                let ulen = (ux * ux + uy * uy + uz * uz).sqrt();

                let o = x * 3;
                n_row[o] = to_u8(ux / ulen * 0.5 + 0.5);
                n_row[o + 1] = to_u8(uy / ulen * 0.5 + 0.5);
                n_row[o + 2] = to_u8(uz / ulen * 0.5 + 0.5);

                // Jacobian determinant drops below 1.0 on pinched wave crests -> lace foam
                let jac = jxx * jyy - jxy * jxy;
                let lace = tile_fbm(u, v, 32, 3, seed ^ 0x8888);
                let streak = tile_aniso_fbm(u, v, 8, 40, 2, seed ^ 0x9999);
                let crest = sm(0.92, 0.42, jac);
                let foam = (crest * (0.55 + 0.45 * sm(0.30, 0.72, lace)) + sm(0.76, 0.92, streak) * 0.22)
                    .clamp(0.0, 1.0);
                let fc = to_u8(foam);
                f_row[o] = fc;
                f_row[o + 1] = fc;
                f_row[o + 2] = fc;

                // Flow map: RG = perturbed flow direction in [0, 1], B = foam mask
                let swirl = (tile_fbm(u, v, 8, 2, seed ^ 0xAAAA) - 0.5) * 0.25;
                let fx = (dir[0] + perp[0] * swirl).clamp(-1.0, 1.0);
                let fy = (dir[1] + perp[1] * swirl).clamp(-1.0, 1.0);
                fl_row[o] = to_u8(fx * 0.5 + 0.5);
                fl_row[o + 1] = to_u8(fy * 0.5 + 0.5);
                fl_row[o + 2] = fc;
            }
        });

    Ok(WaterFlowMaps {
        size,
        normal_rgb,
        foam_rgb,
        flow_rgb,
    })
}

fn write_atomic(path: &Path, bytes: &[u8]) -> RezeResult<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| RezeError::io(format!("failed creating '{}': {e}", parent.display())))?;
        }
    }
    let out = reze_files::Out::new(path)
        .map_err(|e| RezeError::io(format!("failed staging '{}': {e}", path.display())))?;
    {
        let mut f = std::fs::File::create(out.path())
            .map_err(|e| RezeError::io(format!("failed creating '{}': {e}", out.path().display())))?;
        f.write_all(bytes)
            .map_err(|e| RezeError::io(format!("failed writing '{}': {e}", out.path().display())))?;
    }
    out.done()
        .map_err(|e| RezeError::io(format!("failed committing '{}': {e}", path.display())))
}

/// Generate and atomically write a loop-seamless 8×8 RGBA8 VFX flipbook PNG.
pub fn write_flipbook_png(kind: VfxKind, size: u32, seed: u64, out_path: &Path) -> RezeResult<()> {
    let atlas = generate_flipbook(kind, size, seed)?;
    let png = png_enc::encode_rgba8_png(atlas.size, &atlas.rgba)?;
    write_atomic(out_path, &png)
}

/// Generate and atomically write `water_normal.png`, `water_foam.png`, and `water_flow.png`.
pub fn write_water_flow_maps(
    size: u32,
    flow_dir: [f32; 2],
    seed: u64,
    out_dir: &Path,
) -> RezeResult<()> {
    let maps = water_flow_maps(size, flow_dir, seed)?;
    let (normal_png, (foam_png, flow_png)) = rayon::join(
        || png_enc::encode_rgb8_png(maps.size, &maps.normal_rgb),
        || {
            rayon::join(
                || png_enc::encode_rgb8_png(maps.size, &maps.foam_rgb),
                || png_enc::encode_rgb8_png(maps.size, &maps.flow_rgb),
            )
        },
    );
    write_atomic(&out_dir.join("water_normal.png"), &normal_png?)?;
    write_atomic(&out_dir.join("water_foam.png"), &foam_png?)?;
    write_atomic(&out_dir.join("water_flow.png"), &flow_png?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fire_env(u: f32, v: f32) -> f32 {
        let h = (1.0 - v).clamp(0.0, 1.0);
        let width = lerp(0.56, 0.14, h.powf(0.85));
        let dx = (u - 0.5).abs() / width.max(0.05);
        (1.0 - sm(0.15, 1.05, dx)) * sm(0.02, 0.22, h) * (1.0 - sm(0.68, 0.98, h))
    }

    #[test]
    fn fire_atlas_fades_to_transparent_at_plume_boundary() {
        let atlas = generate_flipbook(VfxKind::Fire, 2048, 7).unwrap();
        let cell = (atlas.size / atlas.grid) as usize;
        let side = atlas.size as usize;
        let pix = |frame: usize, x: usize, y: usize| {
            let i = (((frame/8)*cell+y)*side+(frame%8)*cell+x)*4;
            [atlas.rgba[i],atlas.rgba[i+1],atlas.rgba[i+2],atlas.rgba[i+3]]
        };
        let mut max = (0u8,0usize,0usize,0usize);
        let mut samples=0;
        for y in 0..cell {
            for x in 0..cell {
                let env=fire_env(x as f32/cell as f32,y as f32/cell as f32);
                if env > 1e-4 && env <= 0.002 {
                    // Only the thin inner contour just above the transparent
                    // cutoff, not the flame interior.
                    for frame in 0..64 {
                        let a=pix(frame,x,y)[3];
                        if a>max.0 {max=(a,frame,x,y);}
                        samples+=1;
                    }
                }
            }
        }
        assert!(samples>1000, "native atlas must sample the actual thin boundary");
        let core=pix(0,128,192);
        assert!(core[0]>235 && core[1]>180 && core[3]>150, "hot core lost");
        eprintln!("fire atlas near cutoff samples {samples}; max alpha {} frame {} pixel {},{}",max.0,max.1,max.2,max.3);
        // The exact maximum known from the current atlas need not be preserved,
        // but negligible coverage should never abruptly produce opaque color.
        assert!(max.0 <= 1, "flame edge jumps from zero to alpha {}",max.0);
    }

    #[test]
    fn fire_plume_boundary_stays_time_periodic() {
        for seed in [7,31,123] {
            for (u,v) in [(223.0/256.0,147.0/256.0),(39.0/256.0,133.0/256.0),(0.5,0.75),(0.0,0.0)] {
                assert_eq!(eval_flipbook_texel(VfxKind::Fire,u,v,0.0,seed),
                    eval_flipbook_texel(VfxKind::Fire,u,v,1.0,seed));
            }
        }
    }
}
