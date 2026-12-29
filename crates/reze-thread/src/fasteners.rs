//! Watertight parametric fasteners built on the exact helical sweep kernel:
//! `threaded_rod`, `thread_bolt`, `thread_nut`, and `cutaway_nut`.

use std::f64::consts::{PI, TAU};

use reze_types::MeshData;

use crate::helix::{build_helical_barrel, build_helical_barrel_inner, finalize_mesh, BarrelConfig};
use crate::standards::{ThreadFit, ThreadSpec};
use crate::{ThreadError, ThreadResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoltHead {
    Hex,
    Socket,
    Flange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoltDrive {
    None,
    Hex,
    Torx,
}

#[derive(Debug, Clone)]
pub struct RodParams {
    pub spec: ThreadSpec,
    pub length_mm: f64,
    pub sides: usize,
}

#[derive(Debug, Clone)]
pub struct BoltParams {
    pub spec: ThreadSpec,
    pub length_mm: f64,
    pub head: BoltHead,
    pub head_height_mm: Option<f64>,
    pub drive: BoltDrive,
    pub sides: usize,
}

#[derive(Debug, Clone)]
pub struct NutParams {
    pub spec: ThreadSpec,
    pub height_mm: Option<f64>,
    pub sides: usize,
}

fn validate_sides(sides: usize) -> ThreadResult<usize> {
    if !(12..=252).contains(&sides) {
        return Err(ThreadError::InvalidParam(format!(
            "sides must be in 12..=252, got {sides}"
        )));
    }
    // Round up to a multiple of 6 so hex corners land squarely on vertices.
    let rounded = sides.div_ceil(6) * 6;
    Ok(rounded.min(252))
}

#[inline]
fn hex_radius_at(theta: f64, across_flats_mm: f64) -> f64 {
    let a = theta.rem_euclid(PI / 3.0) - PI / 6.0;
    (0.5 * across_flats_mm) / a.cos()
}

#[inline]
fn torx_radius_at(theta: f64, outer_r_mm: f64) -> f64 {
    outer_r_mm * (0.85 + 0.15 * (6.0 * theta).cos())
}

struct Builder {
    positions: Vec<[f64; 3]>,
    uvs: Vec<[f64; 2]>,
    indices: Vec<[u32; 3]>,
    sides: usize,
}

impl Builder {
    fn from_barrel(b: crate::helix::HelixBarrel, sides: usize) -> Self {
        Self {
            positions: b.positions,
            uvs: b.uvs,
            indices: b.indices,
            sides,
        }
    }

    fn push_vert(&mut self, r_mm: f64, y_mm: f64, theta: f64, u: f64) -> u32 {
        let r = r_mm * 1e-3;
        let y = y_mm * 1e-3;
        let idx = self.positions.len() as u32;
        self.positions.push([r * theta.cos(), y, -r * theta.sin()]);
        self.uvs.push([u, y]);
        idx
    }

    fn push_center(&mut self, y_mm: f64) -> u32 {
        let idx = self.positions.len() as u32;
        self.positions.push([0.0, y_mm * 1e-3, 0.0]);
        self.uvs.push([0.5, y_mm * 1e-3]);
        idx
    }

    fn push_ring<F: Fn(f64) -> f64>(&mut self, y_mm: f64, count: usize, r_fn: F) -> Vec<u32> {
        let mut ring = Vec::with_capacity(count);
        for k in 0..count {
            let theta = TAU * (k as f64) / (self.sides as f64);
            let u = (k as f64) / (self.sides as f64);
            ring.push(self.push_vert(r_fn(theta), y_mm, theta, u));
        }
        ring
    }

    /// Bridge ring `r0` to ring `r1`. Outward wall has `r1` above `r0` with `flip = false`.
    fn bridge_closed(&mut self, r0: &[u32], r1: &[u32], flip: bool) {
        let n = r0.len();
        for k in 0..n {
            let kn = (k + 1) % n;
            let (a, b, c, d) = (r0[k], r0[kn], r1[kn], r1[k]);
            if flip {
                self.indices.push([a, c, b]);
                self.indices.push([a, d, c]);
            } else {
                self.indices.push([a, b, c]);
                self.indices.push([a, c, d]);
            }
        }
    }

    fn bridge_open(&mut self, r0: &[u32], r1: &[u32], flip: bool) {
        for k in 0..r0.len().saturating_sub(1) {
            let (a, b, c, d) = (r0[k], r0[k + 1], r1[k + 1], r1[k]);
            if flip {
                self.indices.push([a, c, b]);
                self.indices.push([a, d, c]);
            } else {
                self.indices.push([a, b, c]);
                self.indices.push([a, c, d]);
            }
        }
    }

    /// Cap closed ring: `top = true` gives `+Y` normal, `top = false` gives `-Y` normal.
    fn cap_closed(&mut self, ring: &[u32], y_mm: f64, top: bool) {
        let center = self.push_center(y_mm);
        let n = ring.len();
        for k in 0..n {
            let kn = (k + 1) % n;
            if top {
                self.indices.push([center, ring[k], ring[kn]]);
            } else {
                self.indices.push([center, ring[kn], ring[k]]);
            }
        }
    }

    /// Zipper-cap a flat meridian cross-section between two ascending-Y chains on `z = 0`.
    /// When `side_plus_x` is true (`k = 0`), outward normal points `-Z` (wait: kept half is `z <= 0`,
    /// so exposed cross-section face normal points **`+Z`**!).
    fn cap_meridian(&mut self, inner: &[u32], outer: &[u32], side_plus_x: bool) {
        // Compute centroid in XY? Even simpler: both chains start at y=0 and end at y=height,
        // inner is closer to x=0, outer is farther from x=0.
        // At k=0 (x > 0): inner -> outer moves +X, ascending moves +Y.
        // Cross (+X) x (+Y) = +Z (EXACT outward normal of the z <= 0 half!).
        // At k=sides/2 (x < 0): inner -> outer moves -X, ascending moves +Y.
        // Cross (-X) x (+Y) = -Z, so reverse winding gives +Z!
        let mut i = 0usize;
        let mut o = 0usize;
        let ni = inner.len();
        let no = outer.len();
        let emit = |indices: &mut Vec<[u32; 3]>, a: u32, b: u32, c: u32| {
            if a == b || b == c || c == a {
                return;
            }
            if side_plus_x {
                indices.push([a, b, c]);
            } else {
                indices.push([a, c, b]);
            }
        };
        while i + 1 < ni || o + 1 < no {
            let advance_i = if i + 1 >= ni {
                false
            } else if o + 1 >= no {
                true
            } else {
                self.positions[inner[i + 1] as usize][1]
                    <= self.positions[outer[o + 1] as usize][1]
            };
            if advance_i {
                emit(&mut self.indices, inner[i], outer[o], inner[i + 1]);
                i += 1;
            } else {
                emit(&mut self.indices, inner[i], outer[o], outer[o + 1]);
                o += 1;
            }
        }
    }

    fn finish(self) -> MeshData {
        finalize_mesh(&self.positions, &self.uvs, self.indices, true)
    }
}

/// Build a watertight double-chamfered helical threaded rod standing on `y = 0..length_mm`.
pub fn build_threaded_rod(params: &RodParams) -> ThreadResult<MeshData> {
    if !params.length_mm.is_finite() || params.length_mm <= params.spec.pitch_mm * 0.5 {
        return Err(ThreadError::InvalidParam(format!(
            "rod length must be finite and > 0.5*pitch ({:.3} mm), got {}",
            params.spec.pitch_mm * 0.5,
            params.length_mm
        )));
    }
    let sides = validate_sides(params.sides)?;
    let p = params.spec.pitch_mm;
    let profile = params.spec.profile(ThreadFit::External6g);
    let r_root = profile.r_inner_mm;
    let cham = (0.45 * p).min(0.12 * params.length_mm).min(0.22 * r_root);
    let r_end = r_root - cham;

    let barrel = build_helical_barrel(
        &params.spec,
        BarrelConfig {
            y_start_mm: cham,
            y_end_mm: params.length_mm - cham,
            sides,
            fit: ThreadFit::External6g,
            internal: false,
            runout_pitches: 0.65,
            phase_offset_pitches: 0.0,
        },
    )?;
    let bot_b = barrel.bottom_ring.clone();
    let top_b = barrel.top_ring.clone();
    let mut b = Builder::from_barrel(barrel, sides);

    let r_bot = b.push_ring(0.0, sides, |_| r_end);
    let r_top = b.push_ring(params.length_mm, sides, |_| r_end);
    b.cap_closed(&r_bot, 0.0, false);
    b.bridge_closed(&r_bot, &bot_b, false);
    b.bridge_closed(&top_b, &r_top, false);
    b.cap_closed(&r_top, params.length_mm, true);
    Ok(b.finish())
}

/// Build a watertight bolt with head at `y = 0..head_h` and threaded shank up to `head_h + length_mm`.
pub fn build_thread_bolt(params: &BoltParams) -> ThreadResult<MeshData> {
    let spec = &params.spec;
    let p = spec.pitch_mm;
    if !params.length_mm.is_finite() || params.length_mm <= p {
        return Err(ThreadError::InvalidParam(format!(
            "bolt length must be finite and > pitch ({p:.3} mm), got {}",
            params.length_mm
        )));
    }
    let sides = validate_sides(params.sides)?;
    let default_head_h = match params.head {
        BoltHead::Hex | BoltHead::Flange => spec.hex_head_height_mm,
        BoltHead::Socket => spec.socket_head_height_mm,
    };
    let head_h = params.head_height_mm.unwrap_or(default_head_h);
    if !head_h.is_finite() || head_h <= 0.2 {
        return Err(ThreadError::InvalidParam(format!(
            "bolt head height must be finite and > 0.2 mm, got {head_h}"
        )));
    }

    let profile = spec.profile(ThreadFit::External6g);
    let r_root = profile.r_inner_mm;
    let tip_cham = (0.55 * p).min(0.14 * params.length_mm).min(0.24 * r_root);
    let neck_h = (0.28 * p).min(0.12 * params.length_mm);
    let y_thread_lo = head_h + neck_h;
    let y_thread_hi = head_h + params.length_mm - tip_cham;
    if y_thread_hi <= y_thread_lo + 0.1 * p {
        return Err(ThreadError::InvalidParam("bolt length too short for thread runout".into()));
    }

    let barrel = build_helical_barrel(
        spec,
        BarrelConfig {
            y_start_mm: y_thread_lo,
            y_end_mm: y_thread_hi,
            sides,
            fit: ThreadFit::External6g,
            internal: false,
            runout_pitches: 0.65,
            phase_offset_pitches: 0.0,
        },
    )?;
    let bot_b = barrel.bottom_ring.clone();
    let top_b = barrel.top_ring.clone();
    let mut b = Builder::from_barrel(barrel, sides);

    let s = spec.hex_across_flats_mm;
    let r_hex_in = 0.5 * s;
    let head_cham = (0.12 * head_h).min(0.08 * s);
    let drive = match (params.head, params.drive) {
        (BoltHead::Socket, BoltDrive::None) => BoltDrive::Hex,
        (_, d) => d,
    };

    // Build head top profile (y = 0) with optional recessed drive cavity.
    let head_top_outer = match params.head {
        BoltHead::Hex | BoltHead::Flange => b.push_ring(0.0, sides, |_| r_hex_in * 0.94),
        BoltHead::Socket => {
            let dk = spec.socket_head_dia_mm;
            b.push_ring(0.0, sides, |_| 0.5 * dk - head_cham)
        }
    };

    match drive {
        BoltDrive::None => b.cap_closed(&head_top_outer, 0.0, false),
        BoltDrive::Hex | BoltDrive::Torx => {
            let cavity_depth = (0.52 * head_h).max(0.15);
            let base_r = match params.head {
                BoltHead::Socket => 0.27 * spec.socket_head_dia_mm,
                BoltHead::Hex | BoltHead::Flange => 0.27 * s,
            };
            let socket_top = b.push_ring(0.0, sides, |th| match drive {
                BoltDrive::Hex => hex_radius_at(th, base_r * 1.732_050_8),
                BoltDrive::Torx => torx_radius_at(th, base_r),
                BoltDrive::None => unreachable!(),
            });
            let socket_bot = b.push_ring(cavity_depth, sides, |th| match drive {
                BoltDrive::Hex => hex_radius_at(th, base_r * 1.732_050_8 * 0.96),
                BoltDrive::Torx => torx_radius_at(th, base_r * 0.96),
                BoltDrive::None => unreachable!(),
            });
            b.cap_closed(&socket_bot, cavity_depth, false);
            b.bridge_closed(&socket_top, &socket_bot, true);
            // Annular top rim between socket opening and outer top chamfer (normal -Y).
            b.bridge_closed(&socket_top, &head_top_outer, false);
        }
    }

    // Head outer walls stitched down to bearing face at y = head_h.
    let head_neck_ring = match params.head {
        BoltHead::Hex => {
            let h_top_c = b.push_ring(head_cham, sides, |th| hex_radius_at(th, s));
            let washer_h = (0.10 * head_h).max(0.1);
            let h_bot = b.push_ring(head_h - washer_h, sides, |th| hex_radius_at(th, s));
            let w_top = b.push_ring(head_h - washer_h, sides, |_| r_hex_in * 0.95);
            let w_bot = b.push_ring(head_h, sides, |_| r_hex_in * 0.95);
            b.bridge_closed(&head_top_outer, &h_top_c, false);
            b.bridge_closed(&h_top_c, &h_bot, false);
            b.bridge_closed(&h_bot, &w_top, false);
            b.bridge_closed(&w_top, &w_bot, false);
            w_bot
        }
        BoltHead::Flange => {
            let h_top_c = b.push_ring(head_cham, sides, |th| hex_radius_at(th, s));
            let flange_top_y = (0.64 * head_h).max(head_cham + 0.1);
            let h_bot = b.push_ring(flange_top_y, sides, |th| hex_radius_at(th, s));
            let flange_r = r_hex_in * 1.38;
            let f_skirt_y = head_h - (0.16 * head_h).max(0.12);
            let f_mid = b.push_ring(f_skirt_y, sides, |_| flange_r);
            let f_bot = b.push_ring(head_h, sides, |_| flange_r * 0.96);
            b.bridge_closed(&head_top_outer, &h_top_c, false);
            b.bridge_closed(&h_top_c, &h_bot, false);
            b.bridge_closed(&h_bot, &f_mid, false);
            b.bridge_closed(&f_mid, &f_bot, false);
            f_bot
        }
        BoltHead::Socket => {
            let r_dk = 0.5 * spec.socket_head_dia_mm;
            let s_top_c = b.push_ring(head_cham, sides, |_| r_dk);
            let s_bot_c = b.push_ring(head_h - head_cham, sides, |_| r_dk);
            let s_bot = b.push_ring(head_h, sides, |_| r_dk - head_cham);
            b.bridge_closed(&head_top_outer, &s_top_c, false);
            b.bridge_closed(&s_top_c, &s_bot_c, false);
            b.bridge_closed(&s_bot_c, &s_bot, false);
            s_bot
        }
    };

    // Under-head fillet ring connects cleanly to helical barrel bottom ring.
    let fillet = b.push_ring(head_h, sides, |_| (r_root + 0.18 * p).min(r_hex_in * 0.9));
    b.bridge_closed(&head_neck_ring, &fillet, false);
    b.bridge_closed(&fillet, &bot_b, false);

    // Tip chamfer and top cap.
    let r_tip = b.push_ring(head_h + params.length_mm, sides, |_| r_root - tip_cham);
    b.bridge_closed(&top_b, &r_tip, false);
    b.cap_closed(&r_tip, head_h + params.length_mm, true);

    Ok(b.finish())
}

/// Build a watertight hex nut with washer-face chamfers and real ISO 6H internal tapped bore.
pub fn build_thread_nut(params: &NutParams) -> ThreadResult<MeshData> {
    let spec = &params.spec;
    let p = spec.pitch_mm;
    let height = params.height_mm.unwrap_or(spec.nut_height_mm);
    if !height.is_finite() || height <= 1.2 * p {
        return Err(ThreadError::InvalidParam(format!(
            "nut height must be finite and > 1.2*pitch ({:.3} mm), got {height}",
            1.2 * p
        )));
    }
    let sides = validate_sides(params.sides)?;
    let profile = spec.profile(ThreadFit::Internal6H);
    let r_major = profile.r_outer_mm;
    let s = spec.hex_across_flats_mm;
    let r_hex_in = 0.5 * s;
    let cs = (0.32 * p).min(0.18 * height);
    let outer_c = (0.12 * height).min(0.08 * s);

    let barrel = build_helical_barrel(
        spec,
        BarrelConfig {
            y_start_mm: cs,
            y_end_mm: height - cs,
            sides,
            fit: ThreadFit::Internal6H,
            internal: true,
            runout_pitches: 0.55,
            phase_offset_pitches: 0.0,
        },
    )?;
    let bot_b = barrel.bottom_ring.clone();
    let top_b = barrel.top_ring.clone();
    let mut b = Builder::from_barrel(barrel, sides);

    let r_cs = (r_major + cs * 0.9).min(r_hex_in * 0.92);
    // Continuous outer profile loop from bottom bore lip -> hex walls -> top bore lip.
    let bore_b_lip = b.push_ring(0.0, sides, |_| r_cs);
    let washer_b = b.push_ring(0.0, sides, |_| r_hex_in * 0.96);
    let hex_b = b.push_ring(outer_c, sides, |th| hex_radius_at(th, s));
    let hex_t = b.push_ring(height - outer_c, sides, |th| hex_radius_at(th, s));
    let washer_t = b.push_ring(height, sides, |_| r_hex_in * 0.96);
    let bore_t_lip = b.push_ring(height, sides, |_| r_cs);

    // Bridge bore lip -> washer face -> hex body -> top washer face -> top bore lip.
    // Check edge direction against internal barrel (which emits br -> bl at bottom, tl -> tr at top).
    b.bridge_closed(&bot_b, &bore_b_lip, false);
    b.bridge_closed(&bore_b_lip, &washer_b, false);
    b.bridge_closed(&washer_b, &hex_b, false);
    b.bridge_closed(&hex_b, &hex_t, false);
    b.bridge_closed(&hex_t, &washer_t, false);
    b.bridge_closed(&washer_t, &bore_t_lip, false);
    b.bridge_closed(&bore_t_lip, &top_b, false);

    Ok(b.finish())
}

/// Build a watertight 180-degree half-section cutaway nut exposing the internal helical bore.
///
/// The retained half spans `theta in [0, PI]` (`z <= 0`), capped flat on `z = 0` so viewers
/// placed on `+Z` see the full engaged thread profile.
pub fn build_cutaway_nut(params: &NutParams) -> ThreadResult<MeshData> {
    let spec = &params.spec;
    let p = spec.pitch_mm;
    let height = params.height_mm.unwrap_or(spec.nut_height_mm);
    if !height.is_finite() || height <= 1.2 * p {
        return Err(ThreadError::InvalidParam(format!(
            "nut height must be finite and > 1.2*pitch ({:.3} mm), got {height}",
            1.2 * p
        )));
    }
    let sides = validate_sides(params.sides)?;
    let count = sides / 2 + 1;
    let profile = spec.profile(ThreadFit::Internal6H);
    let r_major = profile.r_outer_mm;
    let s = spec.hex_across_flats_mm;
    let r_hex_in = 0.5 * s;
    let cs = (0.32 * p).min(0.18 * height);
    let outer_c = (0.12 * height).min(0.08 * s);

    let res = build_helical_barrel_inner(
        spec,
        BarrelConfig {
            y_start_mm: cs,
            y_end_mm: height - cs,
            sides,
            fit: ThreadFit::Internal6H,
            internal: true,
            runout_pitches: 0.55,
            phase_offset_pitches: 0.0,
        },
        true,
    )?;
    let cols = res.cols;
    let bot_b = res.barrel.bottom_ring.clone();
    let top_b = res.barrel.top_ring.clone();
    let mut b = Builder::from_barrel(res.barrel, sides);

    let r_cs = (r_major + cs * 0.9).min(r_hex_in * 0.92);
    let bore_b_lip = b.push_ring(0.0, count, |_| r_cs);
    let washer_b = b.push_ring(0.0, count, |_| r_hex_in * 0.96);
    let hex_b = b.push_ring(outer_c, count, |th| hex_radius_at(th, s));
    let hex_t = b.push_ring(height - outer_c, count, |th| hex_radius_at(th, s));
    let washer_t = b.push_ring(height, count, |_| r_hex_in * 0.96);
    let bore_t_lip = b.push_ring(height, count, |_| r_cs);

    b.bridge_open(&bot_b, &bore_b_lip, false);
    b.bridge_open(&bore_b_lip, &washer_b, false);
    b.bridge_open(&washer_b, &hex_b, false);
    b.bridge_open(&hex_b, &hex_t, false);
    b.bridge_open(&hex_t, &washer_t, false);
    b.bridge_open(&washer_t, &bore_t_lip, false);
    b.bridge_open(&bore_t_lip, &top_b, false);

    // Cap flat meridian faces at k = 0 (x > 0) and k = count - 1 (x < 0).
    for (ci, plus_x) in [(0usize, true), (count - 1, false)] {
        let mut inner_chain = Vec::with_capacity(cols[ci].len() + 4);
        inner_chain.push(bore_b_lip[ci]);
        inner_chain.push(bot_b[ci]);
        inner_chain.extend_from_slice(&cols[ci]);
        inner_chain.push(top_b[ci]);
        inner_chain.push(bore_t_lip[ci]);
        let outer_chain = [washer_b[ci], hex_b[ci], hex_t[ci], washer_t[ci]];
        b.cap_meridian(&inner_chain, &outer_chain, plus_x);
    }

    Ok(b.finish())
}
