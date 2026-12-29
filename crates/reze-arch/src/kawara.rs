use glam::Vec3;
use reze_types::MeshData;
use serde::{Deserialize, Serialize};
use std::f32::consts::PI;

use crate::facade::ArchMeshBuilder;
use crate::materials::{
    MAT_BRASS, MAT_CEDAR_DARK, MAT_FRAME_METAL, MAT_GLASS, MAT_HVAC_METAL, MAT_INTERIOR,
    MAT_KAWARA_TILE, MAT_SHIKKUI, MAT_SIDEWALK, MAT_TRIM, MAT_YAKISUGI,
};
use crate::ArchError;

/// Specification for a curved `sori` Japanese `kawara` clay-tile gable roof.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KawaraRoofSpec {
    /// Width along the ridge axis (X), in meters (eave-to-eave including bargeboard overhang).
    pub width_m: f32,
    /// Span across both roof slopes (Z), in meters (front eave to back eave).
    pub depth_m: f32,
    /// Height from eave line (`y = 0`) to main ridge crest, in meters.
    pub ridge_h: f32,
    /// Concave `sori` upward sweep curvature factor in `0.0..=0.55` (typical `0.28..0.38`).
    pub sori: f32,
    /// Center-to-center spacing of 3D `marugawara` tile ribs along the ridge, in meters.
    pub tile_pitch_m: f32,
    /// Include exposed cedar rafters (`taruki`) underneath the sweeping eaves.
    pub include_rafters: bool,
}

impl Default for KawaraRoofSpec {
    fn default() -> Self {
        Self {
            width_m: 8.6,
            depth_m: 7.4,
            ridge_h: 2.35,
            sori: 0.34,
            tile_pitch_m: 0.34,
            include_rafters: true,
        }
    }
}

impl KawaraRoofSpec {
    pub fn validate(&self) -> Result<(), ArchError> {
        if !self.width_m.is_finite() || !(1.5..=60.0).contains(&self.width_m) {
            return Err(ArchError::InvalidSpec(
                "kawara width_m must be finite and in 1.5..=60.0 m".into(),
            ));
        }
        if !self.depth_m.is_finite() || !(1.2..=40.0).contains(&self.depth_m) {
            return Err(ArchError::InvalidSpec(
                "kawara depth_m must be finite and in 1.2..=40.0 m".into(),
            ));
        }
        if !self.ridge_h.is_finite() || !(0.3..=15.0).contains(&self.ridge_h) {
            return Err(ArchError::InvalidSpec(
                "kawara ridge_h must be finite and in 0.3..=15.0 m".into(),
            ));
        }
        if !self.sori.is_finite() || !(0.0..=0.55).contains(&self.sori) {
            return Err(ArchError::InvalidSpec(
                "kawara sori must be finite and in 0.0..=0.55".into(),
            ));
        }
        if !self.tile_pitch_m.is_finite() || !(0.15..=1.2).contains(&self.tile_pitch_m) {
            return Err(ArchError::InvalidSpec(
                "kawara tile_pitch_m must be finite and in 0.15..=1.2 m".into(),
            ));
        }
        Ok(())
    }

    /// Evaluate the concave `sori` curve height `y(t)` at normalized down-slope parameter
    /// `t ∈ [0, 1]` (`t = 0` at ridge crest, `t = 1` at eave tip).
    #[inline]
    pub fn sori_y(&self, t: f32) -> f32 {
        let tc = t.clamp(0.0, 1.0);
        self.ridge_h * (1.0 - tc) * (1.0 - self.sori * tc)
    }
}

/// Compute a right-handed orthonormal frame `(right, normal, tangent)` along a roof slope
/// segment `yz0 -> yz1`, where `normal` always points upward (`+Y` hemisphere).
#[inline]
fn slope_frame(yz0: (f32, f32), yz1: (f32, f32)) -> Option<(Vec3, Vec3, Vec3)> {
    let dy = yz1.0 - yz0.0;
    let dz = yz1.1 - yz0.1;
    let len = (dy * dy + dz * dz).sqrt();
    if len <= 1e-5 {
        return None;
    }
    let tangent = Vec3::new(0.0, dy / len, dz / len);
    let normal = if dz >= 0.0 {
        Vec3::new(0.0, dz / len, -dy / len)
    } else {
        Vec3::new(0.0, -dz / len, dy / len)
    };
    let right = normal.cross(tangent).normalize_or_zero();
    Some((right, normal, tangent))
}

/// Emit a watertight 6-sided oriented rectangular beam prism along segment `yz0 -> yz1`.
#[allow(clippy::too_many_arguments)]
fn push_sloped_prism_x(
    b: &mut ArchMeshBuilder,
    x0: f32,
    x1: f32,
    yz0: (f32, f32),
    yz1: (f32, f32),
    thickness: f32,
    slot: u16,
    uv_tile_m: f32,
) {
    if x1 <= x0 + 1e-5 {
        return;
    }
    let (y0, z0) = yz0;
    let (y1, z1) = yz1;
    let dz = z1 - z0;
    let dy = y1 - y0;
    let len = (dy * dy + dz * dz).sqrt();
    if len <= 1e-5 {
        return;
    }
    let (ny, nz) = if dz >= 0.0 {
        (dz / len, -dy / len)
    } else {
        (-dz / len, dy / len)
    };
    let (ty, tz) = (ny * thickness, nz * thickness);

    let b00 = Vec3::new(x0, y0, z0);
    let b10 = Vec3::new(x1, y0, z0);
    let b11 = Vec3::new(x1, y1, z1);
    let b01 = Vec3::new(x0, y1, z1);

    let t00 = Vec3::new(x0, y0 + ty, z0 + tz);
    let t10 = Vec3::new(x1, y0 + ty, z0 + tz);
    let t11 = Vec3::new(x1, y1 + ty, z1 + tz);
    let t01 = Vec3::new(x0, y1 + ty, z1 + tz);

    if dz >= 0.0 {
        b.push_quad(t01, t11, t10, t00, slot, uv_tile_m);
        b.push_quad(b00, b10, b11, b01, slot, uv_tile_m);
        b.push_quad(b01, b11, t11, t01, slot, uv_tile_m);
        b.push_quad(b10, b00, t00, t10, slot, uv_tile_m);
        b.push_quad(b00, b01, t01, t00, slot, uv_tile_m);
        b.push_quad(b11, b10, t10, t11, slot, uv_tile_m);
    } else {
        b.push_quad(t00, t10, t11, t01, slot, uv_tile_m);
        b.push_quad(b01, b11, b10, b00, slot, uv_tile_m);
        b.push_quad(b11, b01, t01, t11, slot, uv_tile_m);
        b.push_quad(b00, b10, t10, t00, slot, uv_tile_m);
        b.push_quad(b01, b00, t00, t01, slot, uv_tile_m);
        b.push_quad(b10, b11, t11, t10, slot, uv_tile_m);
    }
}

/// Emit a watertight 6-sided semicircular `marugawara` cylindrical ridge tile along `yz0 -> yz1`
/// with smooth radial normals across the 5 arched top facets and zero T-junctions on the end caps.
#[allow(clippy::too_many_arguments)]
fn push_sloped_half_cylinder_x(
    b: &mut ArchMeshBuilder,
    cx: f32,
    radius: f32,
    yz0: (f32, f32),
    yz1: (f32, f32),
    slot: u16,
    uv_tile_m: f32,
) {
    let Some((right, normal, _tangent)) = slope_frame(yz0, yz1) else {
        return;
    };
    let c0 = Vec3::new(cx, yz0.0, yz0.1);
    let c1 = Vec3::new(cx, yz1.0, yz1.1);

    const N: usize = 5;
    let mut p0 = [Vec3::ZERO; N + 1];
    let mut p1 = [Vec3::ZERO; N + 1];
    let mut nr = [Vec3::ZERO; N + 1];

    for k in 0..=N {
        let theta = PI * (k as f32) / (N as f32);
        let dir = right * theta.cos() + normal * theta.sin();
        p0[k] = c0 + dir * radius;
        p1[k] = c1 + dir * radius;
        nr[k] = dir.normalize_or_zero();
    }

    // 5 smooth-shaded semicircular arch facets
    for k in 0..N {
        b.push_smooth_quad(
            p0[k],
            p0[k + 1],
            p1[k + 1],
            p1[k],
            nr[k],
            nr[k + 1],
            nr[k + 1],
            nr[k],
            slot,
            uv_tile_m,
        );
    }
    // Flat bottom face closing the half-cylinder
    b.push_quad(p0[N], p0[0], p1[0], p1[N], slot, uv_tile_m);

    // Watertight end caps fanned from perimeter vertex 0 (zero T-junctions!)
    for k in 1..N {
        b.push_tri(p0[0], p0[k + 1], p0[k], slot, uv_tile_m);
        b.push_tri(p1[0], p1[k], p1[k + 1], slot, uv_tile_m);
    }
}

/// Emit a watertight curved concave `hiragawara` clay tile pan between `x_left..x_right`
/// along segment `yz0 -> yz1`, dipping smoothly in the middle and rising into the side ribs.
#[allow(clippy::too_many_arguments)]
fn push_sloped_concave_pan_x(
    b: &mut ArchMeshBuilder,
    x_left: f32,
    x_right: f32,
    yz0: (f32, f32),
    yz1: (f32, f32),
    edge_rise: f32,
    thickness: f32,
    eave_step: f32,
    slot: u16,
    uv_tile_m: f32,
) {
    let span = x_right - x_left;
    if span <= 1e-4 {
        return;
    }
    let Some((right, normal, _tangent)) = slope_frame(yz0, yz1) else {
        return;
    };
    let mid_x = 0.5 * (x_left + x_right);
    let half_w = 0.5 * span;
    let c0 = Vec3::new(mid_x, yz0.0, yz0.1);
    let c1 = Vec3::new(mid_x, yz1.0, yz1.1) + normal * eave_step;

    const M: usize = 3;
    let mut b0 = [Vec3::ZERO; M + 1];
    let mut b1 = [Vec3::ZERO; M + 1];
    let mut t0 = [Vec3::ZERO; M + 1];
    let mut t1 = [Vec3::ZERO; M + 1];
    let mut tn = [Vec3::ZERO; M + 1];

    for j in 0..=M {
        let u = (j as f32) / (M as f32);
        let s = 2.0 * u - 1.0; // -1..+1 along `right`
        let h = edge_rise * s * s; // concave parabola: 0 at center, edge_rise at edges
        let dh_dx = (2.0 * edge_rise * s) / half_w.max(0.05);
        let off_bot = right * (s * half_w) + normal * h;
        let off_top = off_bot + normal * thickness;
        b0[j] = c0 + off_bot;
        b1[j] = c1 + off_bot;
        t0[j] = c0 + off_top;
        t1[j] = c1 + off_top;
        // Concave upward surface normal tilts slightly inward toward pan center
        tn[j] = (normal - right * dh_dx).normalize_or_zero();
    }

    for j in 0..M {
        // Concave top surface with smooth normals
        b.push_smooth_quad(
            t0[j + 1],
            t0[j],
            t1[j],
            t1[j + 1],
            tn[j + 1],
            tn[j],
            tn[j],
            tn[j + 1],
            slot,
            uv_tile_m,
        );
        // Bottom surface
        b.push_quad(b0[j], b0[j + 1], b1[j + 1], b1[j], slot, uv_tile_m);
        // Ridge & eave end caps
        b.push_quad(b0[j], t0[j], t0[j + 1], b0[j + 1], slot, uv_tile_m);
        b.push_quad(b1[j + 1], t1[j + 1], t1[j], b1[j], slot, uv_tile_m);
    }
    // Left (-right) and right (+right) closed edges
    b.push_quad(t0[0], b0[0], b1[0], t1[0], slot, uv_tile_m);
    b.push_quad(b0[M], t0[M], t1[M], b1[M], slot, uv_tile_m);
}

/// Emit a watertight 8-sided rounded octagonal `nokimarugawara` eave end medallion along Z.
#[allow(clippy::too_many_arguments)]
fn push_eave_medallion_disk(
    b: &mut ArchMeshBuilder,
    cx: f32,
    cy: f32,
    z0: f32,
    z1: f32,
    radius: f32,
    slot: u16,
    uv_tile_m: f32,
) {
    if z1 <= z0 + 1e-5 {
        return;
    }
    const K: usize = 8;
    let mut p0 = [Vec3::ZERO; K];
    let mut p1 = [Vec3::ZERO; K];
    let mut nr = [Vec3::ZERO; K];

    for i in 0..K {
        let a = 2.0 * PI * (i as f32) / (K as f32);
        let (ca, sa) = (a.cos(), a.sin());
        p0[i] = Vec3::new(cx + radius * ca, cy + radius * sa, z0);
        p1[i] = Vec3::new(cx + radius * ca, cy + radius * sa, z1);
        nr[i] = Vec3::new(ca, sa, 0.0);
    }

    for i in 0..K {
        let j = (i + 1) % K;
        b.push_smooth_quad(p0[i], p0[j], p1[j], p1[i], nr[i], nr[j], nr[j], nr[i], slot, uv_tile_m);
    }
    for i in 1..(K - 1) {
        b.push_tri(p1[0], p1[i], p1[i + 1], slot, uv_tile_m);
        b.push_tri(p0[0], p0[i + 1], p0[i], slot, uv_tile_m);
    }
}

/// Emit a continuous smooth curved-top `shikkui` gable wall prism (`x0..x1`) whose top edge
/// follows the exact `sori` roof underside curve across `z ∈ [-hd, +hd]` (zero stair-stepping,
/// zero dark gaps under the roof edge, 100% watertight).
#[allow(clippy::too_many_arguments)]
fn push_curved_gable_infill(
    b: &mut ArchMeshBuilder,
    x0: f32,
    x1: f32,
    base_y: f32,
    hd: f32,
    spec: &KawaraRoofSpec,
    half_segs: usize,
    slot: u16,
    uv_tile_m: f32,
) {
    let total = half_segs * 2;
    let mut zs = Vec::with_capacity(total + 1);
    let mut ys = Vec::with_capacity(total + 1);
    // Tuck 3.5 cm up into the 11 cm thickened roof deck so zero gap can ever appear
    let tuck = 0.035f32;
    for i in 0..=total {
        let u = (i as f32) / (total as f32);
        let z = -hd + u * (2.0 * hd);
        let t = (z.abs() / hd).clamp(0.0, 1.0);
        zs.push(z);
        ys.push(base_y + spec.sori_y(t) + tuck);
    }

    for i in 0..total {
        let (z0, z1) = (zs[i], zs[i + 1]);
        let (y0, y1) = (ys[i], ys[i + 1]);

        let bl0 = Vec3::new(x0, base_y, z0);
        let bl1 = Vec3::new(x0, base_y, z1);
        let tl0 = Vec3::new(x0, y0, z0);
        let tl1 = Vec3::new(x0, y1, z1);

        let br0 = Vec3::new(x1, base_y, z0);
        let br1 = Vec3::new(x1, base_y, z1);
        let tr0 = Vec3::new(x1, y0, z0);
        let tr1 = Vec3::new(x1, y1, z1);

        // -X outer/inner gable face (continuous smooth polygon strip!)
        b.push_quad(bl0, bl1, tl1, tl0, slot, uv_tile_m);
        // +X outer/inner gable face
        b.push_quad(br1, br0, tr0, tr1, slot, uv_tile_m);
        // Curved top face following exact sori underside
        b.push_quad(tl0, tl1, tr1, tr0, slot, uv_tile_m);
        // Bottom face
        b.push_quad(bl1, bl0, br0, br1, slot, uv_tile_m);
    }

    // Back (-hd) and front (+hd) eave end-caps closing the continuous gable prism
    b.push_quad(
        Vec3::new(x0, base_y, zs[0]),
        Vec3::new(x0, ys[0], zs[0]),
        Vec3::new(x1, ys[0], zs[0]),
        Vec3::new(x1, base_y, zs[0]),
        slot,
        uv_tile_m,
    );
    b.push_quad(
        Vec3::new(x1, base_y, zs[total]),
        Vec3::new(x1, ys[total], zs[total]),
        Vec3::new(x0, ys[total], zs[total]),
        Vec3::new(x0, base_y, zs[total]),
        slot,
        uv_tile_m,
    );
}

/// Append a complete watertight curved `sori` Japanese `kawara` roof into `b` at vertical base `base_y`.
/// Features smooth continuous `shikkui` gable infill, round semicircular `marugawara` ridge tiles,
/// curved concave `hiragawara` pans, octagonal `nokimarugawara` eave caps, and aged cedar `taruki`.
pub fn append_kawara_roof(b: &mut ArchMeshBuilder, spec: &KawaraRoofSpec, base_y: f32) {
    let hw = spec.width_m * 0.5;
    let hd = spec.depth_m * 0.5;
    let segs = 12usize;
    let deck_t = 0.11f32;
    let wood_slot = MAT_CEDAR_DARK;
    let tile_slot = MAT_KAWARA_TILE;

    // 1. Curved thickened roof sheathing deck (front +Z and back -Z slopes)
    for sign in [1.0f32, -1.0f32] {
        for s in 0..segs {
            let t0 = s as f32 / segs as f32;
            let t1 = (s + 1) as f32 / segs as f32;
            let y0 = base_y + spec.sori_y(t0);
            let y1 = base_y + spec.sori_y(t1);
            let z0 = sign * t0 * hd;
            let z1 = sign * t1 * hd;
            push_sloped_prism_x(b, -hw, hw, (y0, z0), (y1, z1), deck_t, tile_slot, 1.8);
        }
    }

    // 2. 3D overlapping `kawara` tile courses:
    //    - Concave curved `hiragawara` clay pans between every rib column
    //    - Round 6-sided semicircular `marugawara` ridge tiles down every column
    //    - Round 8-sided `nokimarugawara` eave end medallions
    let cols = ((spec.width_m - 0.30) / spec.tile_pitch_m).round().max(4.0) as usize;
    let col_step = (spec.width_m - 0.30) / cols as f32;
    let rib_r = (col_step * 0.21).clamp(0.045, 0.075);

    for sign in [1.0f32, -1.0f32] {
        for s in 0..segs {
            let t0 = s as f32 / segs as f32;
            let t1 = (s + 1) as f32 / segs as f32;
            let y0 = base_y + spec.sori_y(t0) + deck_t;
            let y1 = base_y + spec.sori_y(t1) + deck_t;
            let z0 = sign * t0 * hd;
            let z1 = sign * t1 * hd;

            // Concave `hiragawara` clay tile pans spanning between adjacent `marugawara` ribs
            for c in 0..cols {
                let x_left = -hw + 0.15 + c as f32 * col_step + rib_r * 0.45;
                let x_right = -hw + 0.15 + (c + 1) as f32 * col_step - rib_r * 0.45;
                push_sloped_concave_pan_x(
                    b,
                    x_left,
                    x_right,
                    (y0, z0),
                    (y1, z1),
                    0.026,
                    0.022,
                    0.016,
                    tile_slot,
                    0.9,
                );
            }

            // Round semicircular `marugawara` ridge tiles running down every column
            for c in 0..=cols {
                let cx = -hw + 0.15 + c as f32 * col_step;
                push_sloped_half_cylinder_x(
                    b,
                    cx,
                    rib_r,
                    (y0 + 0.018, z0),
                    (y1 + 0.018, z1),
                    MAT_FRAME_METAL,
                    0.7,
                );
            }
        }

        // Round octagonal `nokimarugawara` eave-end medallions capping every `marugawara` rib
        let eave_y = base_y + deck_t + 0.018 + rib_r * 0.48;
        let eave_z = sign * hd;
        let (ez0, ez1) = if sign > 0.0 {
            (eave_z - 0.02, eave_z + 0.055)
        } else {
            (eave_z - 0.055, eave_z + 0.02)
        };
        for c in 0..=cols {
            let cx = -hw + 0.15 + c as f32 * col_step;
            push_eave_medallion_disk(b, cx, eave_y, ez0, ez1, rib_r * 1.08, MAT_FRAME_METAL, 0.4);
        }

        // Curved aged-cedar bargeboards (`hafu`) framing left (-hw) and right (+hw) gable ends
        for s in 0..segs {
            let t0 = s as f32 / segs as f32;
            let t1 = (s + 1) as f32 / segs as f32;
            let y0 = base_y + spec.sori_y(t0) - 0.055;
            let y1 = base_y + spec.sori_y(t1) - 0.055;
            let z0 = sign * t0 * hd;
            let z1 = sign * t1 * hd;
            push_sloped_prism_x(b, -hw - 0.06, -hw + 0.08, (y0, z0), (y1, z1), deck_t + 0.13, wood_slot, 1.0);
            push_sloped_prism_x(b, hw - 0.08, hw + 0.06, (y0, z0), (y1, z1), deck_t + 0.13, wood_slot, 1.0);
        }

        // Exposed aged-cedar rafters (`taruki`) & horizontal eave purlin (`keta`) underneath eaves
        if spec.include_rafters {
            let purlin_z = sign * (hd * 0.78);
            let purlin_y = base_y + spec.sori_y(0.78) - 0.14;
            b.push_box(
                Vec3::new(-hw + 0.08, purlin_y, purlin_z - 0.07),
                Vec3::new(hw - 0.08, purlin_y + 0.14, purlin_z + 0.07),
                wood_slot,
                1.0,
            );
            let rafter_count = ((spec.width_m - 0.40) / 0.55).round().max(4.0) as usize;
            let r_step = (spec.width_m - 0.40) / rafter_count as f32;
            for r in 0..=rafter_count {
                let rx = -hw + 0.20 + r as f32 * r_step;
                let y0 = base_y + spec.sori_y(0.55) - 0.09;
                let y1 = base_y + spec.sori_y(0.98) - 0.09;
                let z0 = sign * 0.55 * hd;
                let z1 = sign * 0.98 * hd;
                push_sloped_prism_x(b, rx - 0.032, rx + 0.032, (y0, z0), (y1, z1), 0.09, wood_slot, 0.8);
            }
        }
    }

    // 3. Stacked main ridge beam (`mune`) + semicircular crown tile + sculpted `onigawara` end finials
    let ridge_y = base_y + spec.ridge_h + deck_t;
    b.push_box(
        Vec3::new(-hw - 0.02, ridge_y - 0.04, -0.18),
        Vec3::new(hw + 0.02, ridge_y + 0.14, 0.18),
        tile_slot,
        1.0,
    );
    b.push_box(
        Vec3::new(-hw - 0.04, ridge_y + 0.14, -0.12),
        Vec3::new(hw + 0.04, ridge_y + 0.23, 0.12),
        MAT_FRAME_METAL,
        0.8,
    );
    for ox in [-hw - 0.05, hw - 0.09] {
        b.push_box(Vec3::new(ox, ridge_y - 0.02, -0.22), Vec3::new(ox + 0.14, ridge_y + 0.34, 0.22), MAT_FRAME_METAL, 0.5);
        b.push_box(Vec3::new(ox + 0.02, ridge_y + 0.34, -0.14), Vec3::new(ox + 0.12, ridge_y + 0.48, 0.14), MAT_FRAME_METAL, 0.5);
    }

    // 4. Smooth continuous curved-top white `shikkui` lime plaster gable infill (ZERO stair-stepping, ZERO gaps!)
    push_curved_gable_infill(b, -hw + 0.06, -hw + 0.28, base_y, hd, spec, segs, MAT_SHIKKUI, 2.0);
    push_curved_gable_infill(b, hw - 0.28, hw - 0.06, base_y, hd, spec, segs, MAT_SHIKKUI, 2.0);
}

/// Build a standalone watertight curved `sori` `kawara` roof `MeshData` resting on `y = 0`.
pub fn build_kawara_roof_mesh(spec: &KawaraRoofSpec) -> Result<MeshData, ArchError> {
    spec.validate()?;
    let mut b = ArchMeshBuilder::new();
    append_kawara_roof(&mut b, spec, 0.15);
    Ok(b.finish(true))
}

/// Append a vertical `koshi` aged-cedar lattice screen into `b` across `x0..x1`, `y0..y1`, `z_front`.
pub fn append_koshi_lattice(
    b: &mut ArchMeshBuilder,
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    z_front: f32,
) {
    let wood = MAT_CEDAR_DARK;
    let w = (x1 - x0).max(0.2);
    b.push_box(Vec3::new(x0, y0, z_front - 0.08), Vec3::new(x0 + 0.06, y1, z_front), wood, 1.0);
    b.push_box(Vec3::new(x1 - 0.06, y0, z_front - 0.08), Vec3::new(x1, y1, z_front), wood, 1.0);
    b.push_box(Vec3::new(x0 + 0.06, y1 - 0.06, z_front - 0.08), Vec3::new(x1 - 0.06, y1, z_front), wood, 1.0);
    b.push_box(Vec3::new(x0 + 0.06, y0, z_front - 0.08), Vec3::new(x1 - 0.06, y0 + 0.06, z_front), wood, 1.0);
    let ym = 0.5 * (y0 + y1);
    b.push_box(Vec3::new(x0 + 0.06, ym - 0.02, z_front - 0.07), Vec3::new(x1 - 0.06, ym + 0.02, z_front - 0.02), wood, 0.8);

    let slats = ((w - 0.12) / 0.095).round().max(3.0) as usize;
    let step = (w - 0.12) / slats as f32;
    for i in 1..slats {
        let sx = x0 + 0.06 + i as f32 * step;
        b.push_box(
            Vec3::new(sx - 0.015, y0 + 0.06, z_front - 0.055),
            Vec3::new(sx + 0.015, y1 - 0.06, z_front - 0.005),
            wood,
            0.8,
        );
    }
    b.push_box(
        Vec3::new(x0 + 0.06, y0 + 0.06, z_front - 0.08),
        Vec3::new(x1 - 0.06, y1 - 0.06, z_front - 0.06),
        MAT_GLASS,
        1.0,
    );
}

/// Append a traditional sliding `shoji` wood-and-paper entry door across `x0..x1`, `y0..y1`, `z_front`.
pub fn append_shoji_door(
    b: &mut ArchMeshBuilder,
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    z_front: f32,
) {
    let wood = MAT_CEDAR_DARK;
    let xm = 0.5 * (x0 + x1);
    b.push_box(Vec3::new(x0 - 0.10, 0.0, z_front - 0.10), Vec3::new(x1 + 0.10, y0, z_front + 0.28), MAT_TRIM, 1.5);
    b.push_box(Vec3::new(x0, y0, z_front - 0.12), Vec3::new(x0 + 0.08, y1, z_front), wood, 1.0);
    b.push_box(Vec3::new(x1 - 0.08, y0, z_front - 0.12), Vec3::new(x1, y1, z_front), wood, 1.0);
    b.push_box(Vec3::new(x0 + 0.08, y1 - 0.08, z_front - 0.12), Vec3::new(x1 - 0.08, y1, z_front), wood, 1.0);
    b.push_box(Vec3::new(xm - 0.035, y0, z_front - 0.10), Vec3::new(xm + 0.035, y1 - 0.08, z_front - 0.02), wood, 1.0);
    let kick_y = y0 + 0.58;
    b.push_box(Vec3::new(x0 + 0.08, y0, z_front - 0.09), Vec3::new(x1 - 0.08, kick_y, z_front - 0.03), wood, 1.0);
    let rows = 5usize;
    let row_h = (y1 - 0.08 - kick_y) / rows as f32;
    for r in 1..rows {
        let ry = kick_y + r as f32 * row_h;
        b.push_box(Vec3::new(x0 + 0.08, ry - 0.012, z_front - 0.075), Vec3::new(x1 - 0.08, ry + 0.012, z_front - 0.035), wood, 0.6);
    }
    b.push_box(Vec3::new(xm - 0.12, y0 + 0.92, z_front - 0.03), Vec3::new(xm - 0.07, y0 + 1.08, z_front - 0.01), MAT_BRASS, 0.3);
    b.push_box(Vec3::new(xm + 0.07, y0 + 0.92, z_front - 0.03), Vec3::new(xm + 0.12, y0 + 1.08, z_front - 0.01), MAT_BRASS, 0.3);
    b.push_box(Vec3::new(x0 + 0.08, kick_y, z_front - 0.105), Vec3::new(x1 - 0.08, y1 - 0.08, z_front - 0.08), MAT_INTERIOR, 1.0);
}

/// Specification for a 2-story Kyoto `machiya` townhouse.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MachiyaSpec {
    pub width_m: f32,
    pub depth_m: f32,
    pub ground_h: f32,
    pub upper_h: f32,
    pub ridge_h: f32,
    pub sori: f32,
    pub seed: u64,
}

impl Default for MachiyaSpec {
    fn default() -> Self {
        Self {
            width_m: 8.4,
            depth_m: 7.0,
            ground_h: 3.1,
            upper_h: 2.5,
            ridge_h: 2.35,
            sori: 0.34,
            seed: 42,
        }
    }
}

impl MachiyaSpec {
    pub fn validate(&self) -> Result<(), ArchError> {
        if !self.width_m.is_finite() || !(4.5..=30.0).contains(&self.width_m) {
            return Err(ArchError::InvalidSpec("machiya width_m must be finite in 4.5..=30.0 m".into()));
        }
        if !self.depth_m.is_finite() || !(4.0..=24.0).contains(&self.depth_m) {
            return Err(ArchError::InvalidSpec("machiya depth_m must be finite in 4.0..=24.0 m".into()));
        }
        if !self.ground_h.is_finite() || !(2.4..=6.0).contains(&self.ground_h) {
            return Err(ArchError::InvalidSpec("machiya ground_h must be finite in 2.4..=6.0 m".into()));
        }
        if !self.upper_h.is_finite() || !(1.8..=5.0).contains(&self.upper_h) {
            return Err(ArchError::InvalidSpec("machiya upper_h must be finite in 1.8..=5.0 m".into()));
        }
        if !self.ridge_h.is_finite() || !(0.8..=8.0).contains(&self.ridge_h) {
            return Err(ArchError::InvalidSpec("machiya ridge_h must be finite in 0.8..=8.0 m".into()));
        }
        if !self.sori.is_finite() || !(0.0..=0.55).contains(&self.sori) {
            return Err(ArchError::InvalidSpec("machiya sori must be finite in 0.0..=0.55".into()));
        }
        Ok(())
    }
}

/// Build a complete watertight 360°-detailed Kyoto `machiya` townhouse with:
/// - Sweeping `sori` `kawara` main roof + smooth curved `shikkui` gable infill + round semicircular
///   `marugawara` tiles + concave `hiragawara` pans + octagonal `nokimarugawara` eave medallions
/// - Lower curved `hisashi` eave canopy over ground-floor `koshi` cedar lattice & sliding `shoji` door
/// - Clean `shikkui` white lime plaster, dark charred `yakisugi` cedar siding, aged dark cedar
///   post-and-beam framing, stone plinth, upper `mushikomado` lattice windows, and 360° rear entrance.
pub fn build_machiya_mesh(spec: &MachiyaSpec) -> Result<MeshData, ArchError> {
    spec.validate()?;
    let mut b = ArchMeshBuilder::new();
    let hw = spec.width_m * 0.5;
    let hd = spec.depth_m * 0.5;
    let wall_t = 0.28f32;
    let top_y = spec.ground_h + spec.upper_h;
    let wood = MAT_CEDAR_DARK;
    let yakisugi = MAT_YAKISUGI;
    let shikkui = MAT_SHIKKUI;
    let tile_slot = MAT_KAWARA_TILE;

    // 1. Stone foundation plinth (`kiso`) seated strictly on y = 0
    b.push_box(Vec3::new(-hw - 0.04, 0.0, -hd - 0.04), Vec3::new(hw + 0.04, 0.28, hd + 0.04), MAT_SIDEWALK, 1.5);

    // 2. Structural core: clean `shikkui` white lime plaster rear wall + dark charred `yakisugi` cedar side walls
    b.push_box(Vec3::new(-hw, 0.28, -hd), Vec3::new(hw, top_y, -hd + wall_t), shikkui, 2.0);
    b.push_box(Vec3::new(-hw, 0.28, -hd + wall_t), Vec3::new(-hw + wall_t, top_y, hd - wall_t), yakisugi, 1.5);
    b.push_box(Vec3::new(hw - wall_t, 0.28, -hd + wall_t), Vec3::new(hw, top_y, hd - wall_t), yakisugi, 1.5);
    b.push_box(Vec3::new(-hw + wall_t, 0.28, -hd + wall_t), Vec3::new(hw - wall_t, 0.42, hd - wall_t), MAT_INTERIOR, 1.5);
    b.push_box(Vec3::new(-hw + wall_t, top_y - 0.20, -hd + wall_t), Vec3::new(hw - wall_t, top_y, hd - wall_t), tile_slot, 2.0);

    // 3. Exposed aged dark cedar corner posts & horizontal timber lintel beams (all 4 corners!)
    for &px in &[-hw, hw - 0.22] {
        b.push_box(Vec3::new(px - 0.02, 0.28, hd - 0.22), Vec3::new(px + 0.24, top_y, hd + 0.05), wood, 1.0);
        b.push_box(Vec3::new(px - 0.02, 0.28, -hd - 0.05), Vec3::new(px + 0.24, top_y, -hd + 0.22), wood, 1.0);
    }
    b.push_box(Vec3::new(-hw - 0.03, spec.ground_h - 0.16, hd - 0.02), Vec3::new(hw + 0.03, spec.ground_h + 0.04, hd + 0.07), wood, 1.2);
    b.push_box(Vec3::new(-hw - 0.03, top_y - 0.18, hd - 0.02), Vec3::new(hw + 0.03, top_y, hd + 0.07), wood, 1.2);

    // 4. Ground-floor front facade: left `koshi` cedar lattice bay + right sliding `shoji` entry door
    let split_x = hw * 0.22;
    let left_x0 = -hw + 0.24;
    let left_x1 = split_x - 0.14;
    let right_x0 = split_x + 0.14;
    let right_x1 = hw - 0.24;
    b.push_box(Vec3::new(split_x - 0.14, 0.28, hd - wall_t), Vec3::new(split_x + 0.14, spec.ground_h, hd + 0.04), wood, 1.0);
    b.push_box(Vec3::new(left_x0, 0.28, hd - wall_t), Vec3::new(left_x1, 0.72, hd), yakisugi, 1.2);
    b.push_box(Vec3::new(left_x0, spec.ground_h - 0.42, hd - wall_t), Vec3::new(left_x1, spec.ground_h, hd), shikkui, 1.5);
    b.push_box(Vec3::new(right_x0, spec.ground_h - 0.56, hd - wall_t), Vec3::new(right_x1, spec.ground_h, hd), shikkui, 1.5);
    b.push_box(Vec3::new(left_x0, 0.72, hd - wall_t - 1.5), Vec3::new(left_x1, spec.ground_h - 0.42, hd - wall_t - 1.42), MAT_INTERIOR, 1.2);
    b.push_box(Vec3::new(left_x0, 0.72, hd - wall_t - 1.42), Vec3::new(left_x1, 0.78, hd - wall_t), MAT_INTERIOR, 1.2);
    b.push_box(Vec3::new(left_x0, spec.ground_h - 0.48, hd - wall_t - 1.42), Vec3::new(left_x1, spec.ground_h - 0.42, hd - wall_t), MAT_INTERIOR, 1.2);
    append_koshi_lattice(&mut b, left_x0, left_x1, 0.72, spec.ground_h - 0.42, hd - 0.04);
    append_shoji_door(&mut b, right_x0, right_x1, 0.14, spec.ground_h - 0.56, hd - 0.04);

    // 5. Lower curved `hisashi` eave canopy with round semicircular `marugawara` ribs & cedar brackets
    let hisashi_y0 = spec.ground_h - 0.36;
    let hisashi_y1 = spec.ground_h + 0.08;
    let hisashi_d = 1.05f32;
    let h_segs = 6usize;
    let h_cols = ((spec.width_m) / 0.36).round().max(6.0) as usize;
    let h_step = spec.width_m / h_cols as f32;
    let h_rib_r = 0.036f32;
    for s in 0..h_segs {
        let t0 = s as f32 / h_segs as f32;
        let t1 = (s + 1) as f32 / h_segs as f32;
        let y0 = hisashi_y0 + (hisashi_y1 - hisashi_y0) * (1.0 - t0) * (1.0 - 0.30 * t0);
        let y1 = hisashi_y0 + (hisashi_y1 - hisashi_y0) * (1.0 - t1) * (1.0 - 0.30 * t1);
        let z0 = hd + t0 * hisashi_d;
        let z1 = hd + t1 * hisashi_d;
        push_sloped_prism_x(&mut b, -hw - 0.10, hw + 0.10, (y0, z0), (y1, z1), 0.075, tile_slot, 1.2);
        for c in 0..=h_cols {
            let cx = -hw + c as f32 * h_step;
            push_sloped_half_cylinder_x(
                &mut b,
                cx,
                h_rib_r,
                (y0 + 0.078, z0),
                (y1 + 0.078, z1),
                MAT_FRAME_METAL,
                0.6,
            );
        }
    }
    for c in 0..=h_cols {
        let cx = -hw + c as f32 * h_step;
        push_eave_medallion_disk(
            &mut b,
            cx,
            hisashi_y0 + 0.078 + h_rib_r * 0.48,
            hd + hisashi_d - 0.015,
            hd + hisashi_d + 0.035,
            h_rib_r * 1.05,
            MAT_FRAME_METAL,
            0.4,
        );
    }
    for &bx in &[-hw + 0.35, split_x, hw - 0.35] {
        b.push_box(Vec3::new(bx - 0.05, hisashi_y0 - 0.08, hd), Vec3::new(bx + 0.05, hisashi_y0 + 0.02, hd + hisashi_d * 0.78), wood, 0.8);
    }

    // 6. Upper floor (`tsushi-nikai`): clean `shikkui` white plaster + 2 recessed `mushikomado` lattice windows
    let uy0 = spec.ground_h + 0.04;
    let win_y0 = uy0 + spec.upper_h * 0.24;
    let win_y1 = top_y - spec.upper_h * 0.22;
    let u_bays = 2usize;
    let bay_w = (spec.width_m - 0.48) / u_bays as f32;
    for bi in 0..u_bays {
        let bx0 = -hw + 0.24 + bi as f32 * bay_w;
        let bx1 = bx0 + bay_w;
        let wx0 = bx0 + 0.36;
        let wx1 = bx1 - 0.36;
        b.push_box(Vec3::new(bx0, uy0, hd - wall_t), Vec3::new(wx0, top_y, hd), shikkui, 2.0);
        b.push_box(Vec3::new(wx1, uy0, hd - wall_t), Vec3::new(bx1, top_y, hd), shikkui, 2.0);
        b.push_box(Vec3::new(wx0, uy0, hd - wall_t), Vec3::new(wx1, win_y0, hd), shikkui, 2.0);
        b.push_box(Vec3::new(wx0, win_y1, hd - wall_t), Vec3::new(wx1, top_y, hd), shikkui, 2.0);
        b.push_box(Vec3::new(wx0 - 0.06, win_y0 - 0.084, hd + 0.002), Vec3::new(wx1 + 0.06, win_y0 - 0.004, hd + 0.10), wood, 1.0);
        b.push_box(Vec3::new(wx0 - 0.06, win_y1 + 0.004, hd + 0.002), Vec3::new(wx1 + 0.06, win_y1 + 0.084, hd + 0.08), wood, 1.0);
        b.push_box(Vec3::new(wx0, win_y0, hd - wall_t - 1.0), Vec3::new(wx1, win_y1, hd - wall_t - 0.92), MAT_INTERIOR, 1.2);
        b.push_box(Vec3::new(wx0, win_y0, hd - wall_t - 0.92), Vec3::new(wx1, win_y0 + 0.05, hd - wall_t), MAT_INTERIOR, 1.2);
        b.push_box(Vec3::new(wx0, win_y1 - 0.05, hd - wall_t - 0.92), Vec3::new(wx1, win_y1, hd - wall_t), MAT_INTERIOR, 1.2);
        append_koshi_lattice(&mut b, wx0, wx1, win_y0, win_y1, hd - 0.04);
    }

    // 7. 360° side & rear details (vertical aged cedar battens, rainwater downspout, rear door + stoop + eave)
    for &sx in &[-hw - 0.03, hw] {
        let mut sz = -hd + 0.80;
        while sz < hd - 0.60 {
            b.push_box(Vec3::new(sx, 0.28, sz - 0.025), Vec3::new(sx + 0.03, top_y, sz + 0.025), wood, 0.8);
            sz += 1.20;
        }
    }
    b.push_box(Vec3::new(hw + 0.04, 0.20, hd - 0.55), Vec3::new(hw + 0.13, top_y - 0.05, hd - 0.46), MAT_FRAME_METAL, 0.4);
    b.push_box(Vec3::new(hw, 1.5, hd - 0.57), Vec3::new(hw + 0.04, 1.58, hd - 0.44), MAT_FRAME_METAL, 0.4);
    b.push_box(Vec3::new(hw, 3.6, hd - 0.57), Vec3::new(hw + 0.04, 3.68, hd - 0.44), MAT_FRAME_METAL, 0.4);
    b.push_box(Vec3::new(-1.20, 0.0, -hd - 0.72), Vec3::new(0.20, 0.18, -hd), MAT_SIDEWALK, 1.5);
    b.push_box(Vec3::new(-1.05, 0.18, -hd - 0.08), Vec3::new(0.05, 2.18, -hd), wood, 1.0);
    b.push_box(Vec3::new(-0.98, 0.20, -hd - 0.11), Vec3::new(-0.02, 2.12, -hd - 0.08), yakisugi, 1.0);
    b.push_box(Vec3::new(-1.35, 2.28, -hd - 0.62), Vec3::new(0.35, 2.40, -hd), tile_slot, 1.0);
    b.push_box(Vec3::new(1.40, 2.60, -hd - 0.10), Vec3::new(2.05, 3.00, -hd), MAT_HVAC_METAL, 0.5);

    // 8. Main sweeping `sori` `kawara` roof crowning the machiya!
    let roof_spec = KawaraRoofSpec {
        width_m: spec.width_m + 0.90,
        depth_m: spec.depth_m + 1.50,
        ridge_h: spec.ridge_h,
        sori: spec.sori,
        tile_pitch_m: 0.34,
        include_rafters: true,
    };
    append_kawara_roof(&mut b, &roof_spec, top_y - 0.14);

    Ok(b.finish(true))
}
