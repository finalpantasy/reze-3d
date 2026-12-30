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

    // Five smooth facets share one image strip. Carry U across each meshed
    // chord instead of restarting the same narrow section on every facet.
    let mut u_start = 0.0;
    for k in 0..N {
        let base = b.uvs.len();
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
        // The helper may skip degenerate quads. For a real facet the first
        // edge's projected U is its original physical chord length.
        if let [a, b, c, d] = &mut b.uvs[base..] {
            let u_end = u_start + b[0];
            a[0] = u_start;
            b[0] = u_end;
            c[0] = u_end;
            d[0] = u_start;
            u_start = u_end;
        }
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
    let Some((right, normal, tangent)) = slope_frame(yz0, yz1) else {
        return;
    };
    let mid_x = 0.5 * (x_left + x_right);
    let half_w = 0.5 * span;
    let c0 = Vec3::new(mid_x, yz0.0, yz0.1);
    let c1 = Vec3::new(mid_x, yz1.0, yz1.1) + normal * eave_step;
    let dy = yz1.0 - yz0.0;
    let dz = yz1.1 - yz0.1;
    let longitudinal_slope = eave_step / (dy * dy + dz * dz).sqrt();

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
        // The raised eave changes the longitudinal tangent as well as the
        // concave cross-section. Keep normals perpendicular to both smooth
        // surface derivatives, not just the underlying roof slope.
        let across_normal = normal - right * dh_dx;
        tn[j] = if eave_step == 0.0 {
            across_normal.normalize_or_zero()
        } else {
            (across_normal - tangent * longitudinal_slope).normalize_or_zero()
        };
    }

    // Unfold the curved top along its actual longitudinal edge. The
    // eave step makes the across-pan chord oblique to this edge; keep its
    // longitudinal component as V shear so the map preserves physical lengths.
    let lengthwise = t1[0] - t0[0];
    let axis = lengthwise.normalize_or_zero();
    let inv_tile = 1.0 / uv_tile_m.max(0.1);
    let v_length = lengthwise.length() * inv_tile;
    let mut top_uv = [[0.0; 2]; M + 1];
    for j in (0..M).rev() {
        let chord = t0[j] - t0[j + 1];
        let along = chord.dot(axis);
        let across = (chord - axis * along).length();
        top_uv[j] = [
            top_uv[j + 1][0] + across * inv_tile,
            top_uv[j + 1][1] + along * inv_tile,
        ];
    }

    for j in 0..M {
        // Concave top surface with smooth normals
        let top_start = b.uvs.len();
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
        if let [a, b, c, d] = &mut b.uvs[top_start..] {
            *a = top_uv[j + 1];
            *b = top_uv[j];
            *c = [top_uv[j][0], top_uv[j][1] + v_length];
            *d = [top_uv[j + 1][0], top_uv[j + 1][1] + v_length];
        }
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
    // Each flat cap is one surface, not a collection of individually
    // projected triangles. Keep one planar image across the complete fan.
    let inv_tile = 1.0 / uv_tile_m.max(0.1);
    let push_cap = |b: &mut ArchMeshBuilder, p: [Vec3; 3], sign: f32| {
        let start = b.uvs.len();
        b.push_tri(p[0], p[1], p[2], slot, uv_tile_m);
        for (pos, uv) in b.positions[start..].iter().zip(&mut b.uvs[start..]) {
            *uv = [
                (radius + sign * (pos[0] - cx)) * inv_tile,
                (radius + (pos[1] - cy)) * inv_tile,
            ];
        }
    };
    for i in 1..(K - 1) {
        push_cap(b, [p1[0], p1[i], p1[i + 1]], 1.0);
        push_cap(b, [p0[0], p0[i + 1], p0[i]], -1.0);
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

    // The tessellation follows the roof outline, but each vertical face
    // is one flat plaster wall. Use a single physical-scale image basis
    // across all of its strips, with outward-facing U on either side.
    let inv_tile = 1.0 / uv_tile_m.max(0.1);
    let push_wall = |b: &mut ArchMeshBuilder, p: [Vec3; 4], sign: f32| {
        let start = b.uvs.len();
        b.push_quad(p[0], p[1], p[2], p[3], slot, uv_tile_m);
        for (pos, uv) in b.positions[start..].iter().zip(&mut b.uvs[start..]) {
            *uv = [(hd - sign * pos[2]) * inv_tile, (pos[1] - base_y) * inv_tile];
        }
    };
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
        push_wall(b, [bl0, bl1, tl1, tl0], -1.0);
        // +X outer/inner gable face
        push_wall(b, [br1, br0, tr0, tr1], 1.0);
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
                    tile_slot,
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
            push_eave_medallion_disk(b, cx, eave_y, ez0, ez1, rib_r * 1.08, tile_slot, 0.4);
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
        tile_slot,
        0.8,
    );
    for ox in [-hw - 0.05, hw - 0.09] {
        b.push_box(Vec3::new(ox, ridge_y - 0.02, -0.22), Vec3::new(ox + 0.14, ridge_y + 0.34, 0.22), tile_slot, 0.5);
        b.push_box(Vec3::new(ox + 0.02, ridge_y + 0.34, -0.14), Vec3::new(ox + 0.12, ridge_y + 0.48, 0.14), tile_slot, 0.5);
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
                tile_slot,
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
            tile_slot,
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

#[cfg(test)]
mod clay_slot_tests {
    use super::*;

    fn iron_faces(mesh: &MeshData) -> usize {
        mesh.mat_slots.iter().filter(|&&slot| slot==MAT_FRAME_METAL).count()
    }

    #[test]
    fn standalone_clay_roof_uses_clay_for_ribs_caps_and_crown() {
        for spec in [KawaraRoofSpec::default(), KawaraRoofSpec {
            width_m: 5.8, depth_m: 4.5, tile_pitch_m: 0.29,
            include_rafters: false, ..Default::default()
        }] {
            let roof=build_kawara_roof_mesh(&spec).unwrap();
            assert_eq!(roof.mat_slots.len(),roof.indices.len());
            assert!(roof.mat_slots.iter().any(|&s|s==MAT_KAWARA_TILE));
            eprintln!("standalone roof: {} iron faces, {} clay faces",iron_faces(&roof),
                roof.mat_slots.iter().filter(|&&s|s==MAT_KAWARA_TILE).count());
            assert_eq!(iron_faces(&roof),0,"ceramic ribs, end tiles and ridge decorations are not wrought iron");
        }
    }

    #[test]
    fn machiya_keeps_iron_downspout_but_not_clay_roof_tiles() {
        for spec in [MachiyaSpec::default(), MachiyaSpec {width_m:6.8,depth_m:5.5,..Default::default()}] {
            let house=build_machiya_mesh(&spec).unwrap();
            assert_eq!(house.mat_slots.len(),house.indices.len());
            let hw=spec.width_m*0.5;
            let hd=spec.depth_m*0.5;
            let top=spec.ground_h+spec.upper_h;
            let eps=1e-5;
            eprintln!("machiya: {} iron faces",iron_faces(&house));
            assert_eq!(iron_faces(&house),36,"only the three rainwater downspout boxes should be iron");
            for (tri, &slot) in house.indices.iter().zip(&house.mat_slots) {
                if slot==MAT_FRAME_METAL {
                    for &index in tri {
                        let [x,y,z]=house.positions[index as usize];
                        assert!(x>=hw-eps && x<=hw+0.13+eps &&
                                y>=0.20-eps && y<=top-0.05+eps &&
                                z>=hd-0.57-eps && z<=hd-0.44+eps,
                            "unexpected iron triangle outside downspout: {x},{y},{z}");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod pan_longitudinal_tests {
    use super::*;

    fn shallow() -> KawaraRoofSpec {
        KawaraRoofSpec {
            width_m:1.5,depth_m:1.2,ridge_h:0.3,sori:0.55,
            tile_pitch_m:0.15,include_rafters:false
        }
    }

    fn sample_pan(spec:&KawaraRoofSpec, sign:f32, s:usize) -> MeshData {
        let hw=spec.width_m*0.5;let hd=spec.depth_m*0.5;
        let cols=((spec.width_m-0.30)/spec.tile_pitch_m).round().max(4.0) as usize;
        let col_step=(spec.width_m-0.30)/cols as f32;
        let rib_r=(col_step*0.21).clamp(0.045,0.075);
        let c=cols/2;
        let x_left=-hw+0.15+c as f32*col_step+rib_r*0.45;
        let x_right=-hw+0.15+(c+1) as f32*col_step-rib_r*0.45;
        let t0=s as f32/12.0;let t1=(s+1) as f32/12.0;
        let y0=0.15+spec.sori_y(t0)+0.11;let y1=0.15+spec.sori_y(t1)+0.11;
        let z0=sign*t0*hd;let z1=sign*t1*hd;
        let mut b=ArchMeshBuilder::new();
        push_sloped_concave_pan_x(&mut b,x_left,x_right,(y0,z0),(y1,z1),0.026,0.022,0.016,MAT_KAWARA_TILE,0.9);
        b.finish(true)
    }

    fn quad_longitudinal_error(mesh:&MeshData,at:usize)->f32 {
        let p=|i:usize|Vec3::from_array(mesh.positions[at+i]);
        let n=|i:usize|Vec3::from_array(mesh.normals[at+i]);
        let mut worst=0.0f32;
        for (a,b) in [(0,3),(1,2)] {
            let along=(p(b)-p(a)).normalize();
            for i in [a,b] {
                let nn=n(i);
                assert!((nn.length()-1.0).abs()<1e-5 && nn.y>0.0);
                worst=worst.max(nn.dot(along).abs());
            }
        }
        worst
    }

    #[test]
    fn actual_public_pan_normals_follow_longitudinal_tile_slope() {
        let mut worst=0.0f32;
        let mut quads=0;
        for (name,spec) in [("default",KawaraRoofSpec::default()),("shallow",shallow())] {
            let roof=build_kawara_roof_mesh(&spec).unwrap();
            let mut local_worst=0.0f32;
            for sign in [1.0f32,-1.0] {
                for segment in [0,11] {
                    let pan=sample_pan(&spec,sign,segment);
                    assert_eq!(pan.positions.len(),56);
                    for i in [0,16,32] {
                        // Verify the same actual four top-quad records occur
                        // in the public roof, not just an isolated helper.
                        let positions=&pan.positions[i..i+4];
                        let uvs=&pan.uvs[i..i+4];
                        let hits:Vec<_>=roof.positions.windows(4).zip(roof.uvs.windows(4))
                            .enumerate().filter_map(|(j,(p,u))| (p==positions&&u==uvs).then_some(j)).collect();
                        assert_eq!(hits.len(),1,"actual pan quad missing or duplicated ({name}, {sign}, {segment}, {i})");
                        local_worst=local_worst.max(quad_longitudinal_error(&roof,hits[0]));
                        quads+=1;
                    }
                }
            }
            eprintln!("{name}: largest actual normalized dot {local_worst:.8} (angle {:.4} deg)",local_worst.asin().to_degrees());
            worst=worst.max(local_worst);
        }
        assert_eq!(quads,24);
        assert!(worst<2e-5,"normal tilts along the actual longitudinal edge: {worst}");
    }

    #[test]
    fn zero_eave_step_pan_retains_perpendicular_normals() {
        for sign in [1.0f32,-1.0] {
            let mut b=ArchMeshBuilder::new();
            push_sloped_concave_pan_x(&mut b,-0.14,0.14,(2.0,0.0),(1.8,sign*0.30),0.026,0.022,0.0,MAT_KAWARA_TILE,0.9);
            let pan=b.finish(true);
            for at in [0,16,32] {
                assert!(quad_longitudinal_error(&pan,at)<2e-5);
            }
        }
    }
}

// A smooth marugawara rib is one solid, not five independent decorative parts.
// Each top facet projects its chord in meters, so preserve the existing chord
// density: U[k+1] - U[k] = |P[k+1] - P[k]| / max(tile_m, .1).
// Stock starts every U at zero. Fixed carries previous chord end U forward;
// total width = 5 * 2R*sin(pi/10)/max(tile_m,.1), the actual meshed arc length.
#[cfg(test)]
mod rib_uv_seam_tests {
    use super::*;

    const N: usize = 5;
    fn near(a: f32, b: f32) -> bool { (a - b).abs() < 1e-4 }
    fn close_vec(a: [f32; 3], b: Vec3) -> bool {
        (Vec3::from_array(a) - b).length() < 1e-4
    }

    struct Rib {
        p0: [Vec3; N + 1],
        p1: [Vec3; N + 1],
        normal: [Vec3; N + 1],
    }
    fn rib(cx: f32, radius: f32, yz0: (f32, f32), yz1: (f32, f32)) -> Rib {
        let (right, normal, _) = slope_frame(yz0, yz1).unwrap();
        let dirs: [Vec3; N + 1] = std::array::from_fn(|k| {
            let t = PI * k as f32 / N as f32;
            right * t.cos() + normal * t.sin()
        });
        let c0 = Vec3::new(cx, yz0.0, yz0.1);
        let c1 = Vec3::new(cx, yz1.0, yz1.1);
        Rib { p0: dirs.map(|d| c0 + radius*d), p1: dirs.map(|d| c1 + radius*d),
            normal: dirs.map(|d| d.normalize_or_zero()) }
    }

    // Match the exact four-vertex first facet using positions AND authored
    // smooth radial normals, not a material number or brittle global offset.
    // This same search works in the actual public roof even when #563 switches
    // the marugawara material slot from metal to clay.
    fn first_facet(mesh: &MeshData, rib: &Rib) -> usize {
        let pos = [rib.p0[0], rib.p0[1], rib.p1[1], rib.p1[0]];
        let n = [rib.normal[0], rib.normal[1], rib.normal[1], rib.normal[0]];
        let starts: Vec<_> = mesh.positions.windows(4).enumerate()
            .filter(|(i, w)| (0..4).all(|j| close_vec(w[j], pos[j])
                && close_vec(mesh.normals[*i+j], n[j])))
            .map(|(i, _)| i).collect();
        assert_eq!(starts.len(), 1, "expected exactly one matching rib top, got {starts:?}");
        starts[0]
    }

    fn assert_uv(mesh: &MeshData, rib: &Rib, start: usize, tile: f32) {
        let inv = 1.0 / tile.max(0.1);
        let v_len = (rib.p1[0]-rib.p0[0]).length() * inv;
        let mut u_start = 0.0;
        for k in 0..N {
            let i = start + k*4;
            let p = [rib.p0[k], rib.p0[k+1], rib.p1[k+1], rib.p1[k]];
            let n = [rib.normal[k], rib.normal[k+1], rib.normal[k+1], rib.normal[k]];
            for j in 0..4 {
                assert!(close_vec(mesh.positions[i+j], p[j]) && close_vec(mesh.normals[i+j], n[j]),
                    "unexpected top-facet geometry or radial normal at facet {k}, corner {j}");
            }
            // Same position, same smooth normal, same continuous tile. The UV
            // must agree at both ends of every internal facet boundary.
            if k > 0 {
                for (a,b) in [(i-3,i),(i-2,i+3)] {
                    assert!(near(mesh.uvs[a][0],mesh.uvs[b][0]) && near(mesh.uvs[a][1],mesh.uvs[b][1]),
                        "same rib seam split at facet {k}: {:?} vs {:?}",mesh.uvs[a],mesh.uvs[b]);
                }
            }
            let u_end = u_start + (rib.p0[k+1]-rib.p0[k]).length()*inv;
            let want = [[u_start,0.0], [u_end,0.0], [u_end,v_len], [u_start,v_len]];
            for j in 0..4 {
                let got = mesh.uvs[i+j];
                assert!(near(got[0], want[j][0]) && near(got[1], want[j][1]),
                    "rib UV density or orientation changed: facet {k} {j}: {got:?} vs {:?}",want[j]);
            }
            u_start = u_end;
        }
    }

    #[test]
    fn marugawara_rib_top_facets_keep_one_continuous_unstretched_picture() {
        for sign in [1.0_f32,-1.0] {
            for tile in [0.7_f32,0.15,0.05] {
                let (yz0,yz1) = ((1.47,sign*0.21),(1.23,sign*0.77));
                let rib = rib(0.37,0.062,yz0,yz1);
                let mut b = ArchMeshBuilder::new();
                push_sloped_half_cylinder_x(&mut b,0.37,0.062,yz0,yz1,MAT_KAWARA_TILE,tile);
                let mesh = b.finish(true);
                mesh.validate().unwrap();
                assert_eq!(mesh.positions.len(), 48, "must not alter topology or split normals");
                assert_eq!(mesh.indices.len(),20);
                assert_eq!(mesh.mat_slots,vec![MAT_KAWARA_TILE;20]);
                let start = first_facet(&mesh,&rib);
                assert_eq!(start,0);
                assert_uv(&mesh,&rib,start,tile);
            }
        }
    }

    #[test]
    fn actual_kawara_roof_ribs_are_continuous_on_both_sides() {
        let spec = KawaraRoofSpec::default();
        let mesh = build_kawara_roof_mesh(&spec).unwrap();
        mesh.validate().unwrap();
        let hw = spec.width_m * 0.5;
        let hd = spec.depth_m * 0.5;
        let cols = ((spec.width_m-0.30)/spec.tile_pitch_m).round().max(4.0) as usize;
        let step = (spec.width_m-0.30)/cols as f32;
        let radius = (step*0.21).clamp(0.045,0.075);
        let cx = -hw+0.15+(cols/2) as f32*step;
        let s = 2; // avoid ridge and eave endpoint geometry
        let (t0,t1) = (s as f32/12.0,(s+1) as f32/12.0);
        let y0 = 0.15+spec.sori_y(t0)+0.11+0.018;
        let y1 = 0.15+spec.sori_y(t1)+0.11+0.018;
        for sign in [1.0_f32,-1.0] {
            let rib = rib(cx,radius,(y0,sign*t0*hd),(y1,sign*t1*hd));
            let start = first_facet(&mesh,&rib);
            assert_uv(&mesh,&rib,start,0.7);
        }
    }
}

// This tests only the smooth TOP of one hiragawara pan, not its box-like bottom,
// closed edges, caps, or adjacent overlapping tiles. The actual eave offset
// makes the across-pan chord non-orthogonal to the longitudinal edge.
#[cfg(test)]
mod pan_uv_seam_tests {
    use super::*;

    const M: usize = 3;
    fn near(a: f32,b: f32) -> bool { (a-b).abs() < 2e-4 }
    fn close_pos(a: [f32;3],b: Vec3) -> bool { (Vec3::from_array(a)-b).length()<1e-4 }

    struct Pan { t0: [Vec3;M+1], t1: [Vec3;M+1] }
    #[allow(clippy::too_many_arguments)]
    fn pan(x_left:f32,x_right:f32,yz0:(f32,f32),yz1:(f32,f32),edge_rise:f32,thickness:f32,eave_step:f32) -> Pan {
        let (right,normal,_) = slope_frame(yz0,yz1).unwrap();
        let mid_x = 0.5*(x_left+x_right);
        let half_w = 0.5*(x_right-x_left);
        let c0=Vec3::new(mid_x,yz0.0,yz0.1);
        let c1=Vec3::new(mid_x,yz1.0,yz1.1)+normal*eave_step;
        let off: [Vec3;M+1] = std::array::from_fn(|j| {
            let s=2.0*(j as f32/M as f32)-1.0;
            right*(s*half_w)+normal*(edge_rise*s*s)+normal*thickness
        });
        Pan { t0:off.map(|v|c0+v),t1:off.map(|v|c1+v) }
    }

    // Use the four-vertex order of the first top facet to discover its actual
    // offset in the public whole-roof mesh. Do not rely on hard-coded offsets,
    // material swaps elsewhere, or the pending #565 normal correction.
    fn first_facet(mesh:&MeshData,p:&Pan) -> usize {
        let q=[p.t0[1],p.t0[0],p.t1[0],p.t1[1]];
        let starts:Vec<_>=mesh.positions.windows(4).enumerate()
            .filter(|(_,w)|(0..4).all(|j|close_pos(w[j],q[j])))
            .map(|(i,_)|i).collect();
        assert_eq!(starts.len(),1,"expected exactly one first pan facet: {starts:?}");
        starts[0]
    }

    fn assert_unfolded(mesh:&MeshData,p:&Pan,start:usize,tile:f32,eave_step:f32) {
        let tile=tile.max(0.1);
        let d=p.t1[0]-p.t0[0];
        let len=d.length();
        let l=d/len;
        let mut uv=[[0.0_f32;2];M+1];
        // Unfold intrinsically along the true longitudinal vector. Its normal
        // offset alters the across-pan edge's longitudinal component, which
        // must survive in UV's V (not merely accumulate local U widths).
        let mut nonorth=0.0_f32;
        for j in (0..M).rev() {
            let e=p.t0[j]-p.t0[j+1];
            let along=e.dot(l);
            nonorth=nonorth.max(along.abs());
            let across=(e-l*along).length();
            uv[j]=[uv[j+1][0]+across/tile,uv[j+1][1]+along/tile];
        }
        if eave_step>0.0 {
            assert!(nonorth>1e-4,"fixture did not exercise the real oblique eave");
        } else {
            assert!(nonorth<1e-5,"zero-step control should be orthogonal");
        }

        for j in 0..M {
            // Each of the M top quads is followed by a bottom and two caps.
            let i=start+j*16;
            let q=[p.t0[j+1],p.t0[j],p.t1[j],p.t1[j+1]];
            for k in 0..4 {
                assert!(close_pos(mesh.positions[i+k],q[k]),"unexpected top-facet vertex at {j},{k}");
            }
            // The adjacent top facet starts sixteen vertices later. Compare
            // both occurrences of the same smooth edge at both tile ends.
            if j+1<M {
                for (a,b) in [(i,i+17),(i+3,i+18)] {
                    assert!(close_pos(mesh.positions[a],Vec3::from_array(mesh.positions[b])),"seam endpoints differ");
                    assert!(close_pos(mesh.normals[a],Vec3::from_array(mesh.normals[b])),"shared smooth normal changed");
                    assert!(near(mesh.uvs[a][0],mesh.uvs[b][0])&&near(mesh.uvs[a][1],mesh.uvs[b][1]),
                        "pan top UV seam at facet {j}: {:?} vs {:?}",mesh.uvs[a],mesh.uvs[b]);
                }
            }
            let want=[uv[j+1],uv[j],[uv[j][0],uv[j][1]+len/tile],[uv[j+1][0],uv[j+1][1]+len/tile]];
            for k in 0..4 {
                let got=mesh.uvs[i+k];
                assert!(near(got[0],want[k][0])&&near(got[1],want[k][1]),
                    "pan unfolding/density facet {j} corner {k}: {got:?} vs {:?}",want[k]);
            }
            // Independent isometry check, not just UV endpoint agreement:
            // all four edges AND both diagonals preserve physical lengths.
            // This detects naive accumulated U with inconsistent V on the
            // far corners even if it happens to align at the start edge.
            for a in 0..4 { for b in a+1..4 {
                let ua=mesh.uvs[i+a];let ub=mesh.uvs[i+b];
                let tex_len=(ua[0]-ub[0]).hypot(ua[1]-ub[1])*tile;
                let physical=(Vec3::from_array(mesh.positions[i+a])-Vec3::from_array(mesh.positions[i+b])).length();
                assert!((tex_len-physical).abs()<1e-4,
                    "stretched pan top facet {j} edge/diagonal {a}-{b}: UV {tex_len}m, geometry {physical}m");
            }}
        }
    }

    #[test]
    fn pan_top_facets_share_an_intrinsically_unfolded_map() {
        for sign in [1.0_f32,-1.0] {
            for eave_step in [0.0_f32,0.016] {
                for tile in [0.05_f32,0.15,0.9] {
                    let (yz0,yz1)=((1.11,sign*0.14),(0.89,sign*0.45));
                    let p=pan(-0.27,0.31,yz0,yz1,0.026,0.022,eave_step);
                    let mut b=ArchMeshBuilder::new();
                    push_sloped_concave_pan_x(&mut b,-0.27,0.31,yz0,yz1,0.026,0.022,eave_step,MAT_KAWARA_TILE,tile);
                    let mesh=b.finish(true);
                    mesh.validate().unwrap();
                    assert_eq!(mesh.positions.len(),56,"preserve original top/bottom/cap topology");
                    assert_eq!(mesh.indices.len(),28);
                    assert_eq!(mesh.mat_slots,vec![MAT_KAWARA_TILE;28]);
                    let start=first_facet(&mesh,&p);
                    assert_eq!(start,0);
                    assert_unfolded(&mesh,&p,start,tile,eave_step);
                }
            }
        }
    }

    #[test]
    fn actual_kawara_roof_pan_has_continuous_unstretched_clay_on_both_slopes() {
        let spec=KawaraRoofSpec::default();
        let mesh=build_kawara_roof_mesh(&spec).unwrap();
        mesh.validate().unwrap();
        let hw=spec.width_m*0.5;let hd=spec.depth_m*0.5;
        let cols=((spec.width_m-0.30)/spec.tile_pitch_m).round().max(4.0) as usize;
        let step=(spec.width_m-0.30)/cols as f32;
        let r=(step*0.21).clamp(0.045,0.075);
        let c=0;let s=2;
        let x_left=-hw+0.15+c as f32*step+r*0.45;
        let x_right=-hw+0.15+(c+1) as f32*step-r*0.45;
        let (t0,t1)=(s as f32/12.0,(s+1) as f32/12.0);
        let y0=0.15+spec.sori_y(t0)+0.11;
        let y1=0.15+spec.sori_y(t1)+0.11;
        for sign in [1.0_f32,-1.0] {
            let p=pan(x_left,x_right,(y0,sign*t0*hd),(y1,sign*t1*hd),0.026,0.022,0.016);
            let start=first_facet(&mesh,&p);
            assert_unfolded(&mesh,&p,start,0.9,0.016);
        }
    }
}

// The actual octagonal disk has a triangle fan anchored on perimeter vertex 0,
// not an extra center vertex. All six triangles of each flat cap are one face.
#[cfg(test)]
mod medallion_uv_seam_tests {
    use super::*;

    const K:usize=8;
    fn near(a:f32,b:f32)->bool{(a-b).abs()<1e-4}
    fn close(a:[f32;3],b:Vec3)->bool{(Vec3::from_array(a)-b).length()<1e-4}

    struct Disk { p0:[Vec3;K], p1:[Vec3;K], nr:[Vec3;K] }
    fn disk(cx:f32,cy:f32,z0:f32,z1:f32,r:f32)->Disk {
        let nr=std::array::from_fn(|i|{
            let a=2.0*PI*i as f32/K as f32;Vec3::new(a.cos(),a.sin(),0.0)
        });
        let p0=nr.map(|p|Vec3::new(cx+r*p.x,cy+r*p.y,z0));
        let p1=nr.map(|p|Vec3::new(cx+r*p.x,cy+r*p.y,z1));
        Disk{p0,p1,nr}
    }

    fn first_facet(mesh:&MeshData,d:&Disk)->usize {
        let q=[d.p0[0],d.p0[1],d.p1[1],d.p1[0]];
        let n=[d.nr[0],d.nr[1],d.nr[1],d.nr[0]];
        let starts:Vec<_>=mesh.positions.windows(4).enumerate()
            .filter(|(i,w)|(0..4).all(|j|close(w[j],q[j])&&close(mesh.normals[*i+j],n[j])))
            .map(|(i,_)|i).collect();
        assert_eq!(starts.len(),1,"expected exactly one matching medallion side: {starts:?}");
        starts[0]
    }

    fn assert_disk_uv(mesh:&MeshData,d:&Disk,start:usize,tile:f32) {
        let tile=tile.max(0.1);
        let mut cap_uv=[[[0.0_f32;2];K];2];
        let mut seen=[[false;K];2];

        // The bottom/side projection was NOT requested to change. Check all 8
        // side quads retain their original per-quad local projection (not a
        // new cylindrical unwrap or other unrelated style change).
        for k in 0..K {
            let j=(k+1)%K;let i=start+k*4;
            let p=[d.p0[k],d.p0[j],d.p1[j],d.p1[k]];
            let n=[d.nr[k],d.nr[j],d.nr[j],d.nr[k]];
            let u=(p[1]-p[0]).length()/tile;
            let v=(p[3]-p[0]).length()/tile;
            let expect=[[0.0,0.0],[u,0.0],[u,v],[0.0,v]];
            for j in 0..4 {
                assert!(close(mesh.positions[i+j],p[j])&&close(mesh.normals[i+j],n[j]),"side geometry or smooth normal changed");
                let a=mesh.uvs[i+j];let b=expect[j];
                assert!(near(a[0],b[0])&&near(a[1],b[1]),"medallion side UV changed: {a:?} vs {b:?}");
            }
        }

        // Each fan has six triangles, interleaved +Z, -Z. Every perimeter point
        // must have the SAME UV each time it occurs on a given face.
        // Anchor vertex is shared by all six, and the fan's internal radial
        // edges duplicate additional perimeter points. Different caps are
        // separate opposing surfaces, so do not require equality across them.
        for k in 1..K-1 {
            for (face,sign,points,order,offset) in [(0,1.0_f32,&d.p1,[0,k,k+1],0),(1,-1.0_f32,&d.p0,[0,k+1,k],3)] {
                let i=start+K*4+(k-1)*6+offset;
                for j in 0..3 {
                    let key=order[j];let pos=mesh.positions[i+j];let n=mesh.normals[i+j];let uv=mesh.uvs[i+j];
                    assert!(close(pos,points[key])&&close(n,Vec3::new(0.0,0.0,sign)),"cap geometry/normal changed face {face} tri {k} corner {j}");
                    if seen[face][key] {
                        let prev=cap_uv[face][key];
                        assert!(near(uv[0],prev[0])&&near(uv[1],prev[1]),
                            "same medallion cap fan vertex has incompatible UV: face {face}, vertex {key}, {uv:?} vs {prev:?}");
                    } else { cap_uv[face][key]=uv;seen[face][key]=true; }
                }

                // Genuine physical scale: every 2D UV edge length matches
                // original 3D triangle edge. Also ensure opposing cap tangent
                // handedness follows its outward winding, not mirrored UVs.
                for a in 0..3 {for b in a+1..3 {
                    let (ua,ub)=(mesh.uvs[i+a],mesh.uvs[i+b]);
                    let dist_uv=(ua[0]-ub[0]).hypot(ua[1]-ub[1])*tile;
                    let dist_xyz=(Vec3::from_array(mesh.positions[i+a])-Vec3::from_array(mesh.positions[i+b])).length();
                    assert!((dist_uv-dist_xyz).abs()<1e-4,"cap physically stretched: {dist_uv} vs {dist_xyz}");
                }}
                let (a,b,c)=(mesh.uvs[i],mesh.uvs[i+1],mesh.uvs[i+2]);
                let uv_area=(b[0]-a[0])*(c[1]-a[1])-(b[1]-a[1])*(c[0]-a[0]);
                assert!(uv_area>0.0,"cap UV is flipped/degenerate in outward frame: {uv_area}");
            }
        }

        // Entire face is one XY projection, front +X along U, back -X.
        // Test relative to the shared fan anchor; arbitrary constant UV origin
        // is harmless. This checks across NON-adjacent vertices, not just a fan
        // edge, and therefore also rejects a folded/overlapping projection.
        for (face,sign,points) in [(0,1.0_f32,&d.p1),(1,-1.0_f32,&d.p0)] {
            assert!(seen[face].iter().all(|s|*s));
            let anchor=cap_uv[face][0];
            for k in 0..K {
                let rel=points[k]-points[0];let uv=cap_uv[face][k];
                assert!(near(uv[0]-anchor[0],sign*rel.x/tile)&&near(uv[1]-anchor[1],rel.y/tile),
                    "whole cap must be planar, same physical scale with correct outward tangent orientation: face {face}, k={k}, {uv:?}");
            }
        }
    }

    #[test]
    fn eave_disk_caps_share_one_planar_image_instead_of_fan_triangles() {
        for (cx,cy,z0,z1,r,tile) in [(0.37,1.21,-0.41,-0.28,0.083,0.4),(0.37,1.21,0.28,0.41,0.083,0.15),(-0.42,-0.19,2.11,2.24,0.071,0.05)] {
            let d=disk(cx,cy,z0,z1,r);
            let mut b=ArchMeshBuilder::new();
            push_eave_medallion_disk(&mut b,cx,cy,z0,z1,r,MAT_KAWARA_TILE,tile);
            let mesh=b.finish(true);mesh.validate().unwrap();
            assert_eq!(mesh.positions.len(),68);assert_eq!(mesh.indices.len(),28);
            assert_eq!(mesh.mat_slots,vec![MAT_KAWARA_TILE;28]);
            let start=first_facet(&mesh,&d);assert_eq!(start,0);
            assert_disk_uv(&mesh,&d,start,tile);
        }
    }

    #[test]
    fn actual_kawara_roof_front_and_back_eave_disks_have_seamless_faces() {
        let spec=KawaraRoofSpec::default();let mesh=build_kawara_roof_mesh(&spec).unwrap();
        mesh.validate().unwrap();
        let hw=spec.width_m*0.5;let hd=spec.depth_m*0.5;
        let cols=((spec.width_m-0.30)/spec.tile_pitch_m).round().max(4.0) as usize;
        let step=(spec.width_m-0.30)/cols as f32;let r=(step*0.21).clamp(0.045,0.075);
        let cx=-hw+0.15+(cols/2) as f32*step;
        let cy=0.15+0.11+0.018+r*0.48;
        for sign in [1.0_f32,-1.0] {
            let z=sign*hd;
            let (z0,z1)=if sign>0.0 {(z-0.02,z+0.055)}else{(z-0.055,z+0.02)};
            let d=disk(cx,cy,z0,z1,r*1.08);
            let start=first_facet(&mesh,&d); // no hard-coded material slot; #563 may change it
            assert_disk_uv(&mesh,&d,start,0.4);
        }
    }
}

// Each vertical +/-X shikkui face is a single coplanar wall. It is tessellated
// into strips to follow the curved roof, not because it is a row of panels.
#[cfg(test)]
mod curved_gable_uv_tests {
    use super::*;

    fn near(a:f32,b:f32)->bool{(a-b).abs()<1e-4}
    fn close(a:[f32;3],b:Vec3)->bool{(Vec3::from_array(a)-b).length()<1e-4}

    struct Gable { x0:f32,x1:f32,base:f32,hd:f32,zs:Vec<f32>,ys:Vec<f32> }
    fn gable(x0:f32,x1:f32,base:f32,hd:f32,spec:&KawaraRoofSpec,half_segs:usize)->Gable {
        let total=half_segs*2;
        let zs:Vec<_>=(0..=total).map(|i|-hd+(i as f32/total as f32)*(2.0*hd)).collect();
        let ys=zs.iter().map(|z|base+spec.sori_y((z.abs()/hd).clamp(0.0,1.0))+0.035).collect();
        Gable{x0,x1,base,hd,zs,ys}
    }
    impl Gable {
        fn section(&self,i:usize)->[[Vec3;4];4] {
            let (z0,z1)=(self.zs[i],self.zs[i+1]);let (y0,y1)=(self.ys[i],self.ys[i+1]);
            let bl0=Vec3::new(self.x0,self.base,z0);let bl1=Vec3::new(self.x0,self.base,z1);
            let tl0=Vec3::new(self.x0,y0,z0);let tl1=Vec3::new(self.x0,y1,z1);
            let br0=Vec3::new(self.x1,self.base,z0);let br1=Vec3::new(self.x1,self.base,z1);
            let tr0=Vec3::new(self.x1,y0,z0);let tr1=Vec3::new(self.x1,y1,z1);
            [[bl0,bl1,tl1,tl0],[br1,br0,tr0,tr1],[tl0,tl1,tr1,tr0],[bl1,bl0,br0,br1]]
        }
        fn ends(&self)->[[Vec3;4];2] {
            let i=self.zs.len()-1;let (z0,z1)=(self.zs[0],self.zs[i]);
            let (y0,y1)=(self.ys[0],self.ys[i]);
            [[Vec3::new(self.x0,self.base,z0),Vec3::new(self.x0,y0,z0),Vec3::new(self.x1,y0,z0),Vec3::new(self.x1,self.base,z0)],
             [Vec3::new(self.x1,self.base,z1),Vec3::new(self.x1,y1,z1),Vec3::new(self.x0,y1,z1),Vec3::new(self.x0,self.base,z1)]]
        }
    }

    fn first_strip(mesh:&MeshData,g:&Gable)->usize {
        let p=g.section(0)[0];
        let starts:Vec<_>=mesh.positions.windows(4).enumerate()
            .filter(|(i,w)|(0..4).all(|j|close(w[j],p[j])&&close(mesh.normals[*i+j],-Vec3::X)))
            .map(|(i,_)|i).collect();
        assert_eq!(starts.len(),1,"expected one first plaster strip: {starts:?}");starts[0]
    }

    fn assert_old_local_projection(mesh:&MeshData,i:usize,p:[Vec3;4],tile:f32) {
        let u=(p[1]-p[0]).normalize_or_zero();
        let n=(p[1]-p[0]).cross(p[2]-p[0]).normalize_or_zero();
        let v=n.cross(u).normalize_or_zero();
        for j in 0..4 {
            assert!(close(mesh.positions[i+j],p[j])&&close(mesh.normals[i+j],n),"non-plaster-face geometry/normal changed");
            let r=p[j]-p[0];let expected=[r.dot(u)/tile,r.dot(v)/tile];let got=mesh.uvs[i+j];
            assert!(near(got[0],expected[0])&&near(got[1],expected[1]),
                "curved top/bottom/end-cap projection changed: {got:?} vs {expected:?}");
        }
    }

    fn assert_continuous_faces(mesh:&MeshData,start:usize,g:&Gable,tile:f32) {
        let tile=tile.max(0.1);let strips=g.zs.len()-1;
        for k in 0..strips {
            let i=start+k*16;let q=g.section(k);
            // Shared vertices at either end of each interior vertical seam:
            // -X uses increasing Z, +X uses decreasing Z. The opposite faces
            // are separate (not a seam to weld); prove continuity individually.
            if k+1<strips {
                // Current -X strip's high-Z lower/upper corners map to next
                // strip low-Z lower/upper. +X has opposite vertex order.
                for (a,b) in [(i+1,i+16),(i+2,i+19),(i+4,i+21),(i+7,i+22)] {
                    assert!(close(mesh.positions[a],Vec3::from_array(mesh.positions[b]))&&close(mesh.normals[a],Vec3::from_array(mesh.normals[b])),
                        "actual seam endpoints or their normals differ");
                    let ua=mesh.uvs[a];let ub=mesh.uvs[b];
                    assert!(near(ua[0],ub[0])&&near(ua[1],ub[1]),
                        "coplanar shikkui strip UV restarts at seam {k}: {ua:?} vs {ub:?}");
                }
            }
            for (face,sign) in [(0,-1.0_f32),(1,1.0_f32)] {
                let j=i+4*face;
                for c in 0..4 {
                    let p=q[face][c];
                    let expected=[(g.hd-sign*p.z)/tile,(p.y-g.base)/tile];
                    assert!(close(mesh.positions[j+c],p)&&close(mesh.normals[j+c],Vec3::new(sign,0.0,0.0)),"plaster face geometry or normal changed");
                    let got=mesh.uvs[j+c];
                    assert!(near(got[0],expected[0])&&near(got[1],expected[1]),
                        "whole-wall projection wrong: face {face}, strip {k}, corner {c}: {got:?} vs {expected:?}");
                }
                // Independent physical distance test across all six pairs of
                // each coplanar trapezoid, including diagonals. No stretching.
                for a in 0..4 {for b in a+1..4 {
                    let ua=mesh.uvs[j+a];let ub=mesh.uvs[j+b];
                    let tex=(ua[0]-ub[0]).hypot(ua[1]-ub[1])*tile;
                    let geo=(q[face][a]-q[face][b]).length();
                    assert!((tex-geo).abs()<1e-4,"plaster physical texture density changed: {tex}m vs {geo}m");
                }}
            }
            assert_old_local_projection(mesh,i+8,q[2],tile);
            assert_old_local_projection(mesh,i+12,q[3],tile);
        }
        let end=start+strips*16;let caps=g.ends();
        assert_old_local_projection(mesh,end,caps[0],tile);
        assert_old_local_projection(mesh,end+4,caps[1],tile);
    }

    #[test]
    fn curved_gable_has_one_physically_scaled_plaster_map_per_side() {
        for (x0,x1,base,hd,tile,sori) in [(-0.42,-0.19,1.37,3.7,2.0,0.34),(2.17,2.43,-0.13,1.77,0.15,0.55),(0.31,0.44,2.49,1.17,0.05,0.0)] {
            let spec=KawaraRoofSpec{sori,..KawaraRoofSpec::default()};
            let g=gable(x0,x1,base,hd,&spec,12);
            let mut b=ArchMeshBuilder::new();
            push_curved_gable_infill(&mut b,x0,x1,base,hd,&spec,12,MAT_SHIKKUI,tile);
            let mesh=b.finish(true);mesh.validate().unwrap();
            assert_eq!(mesh.positions.len(),24*16+8);assert_eq!(mesh.indices.len(),24*8+4);
            assert_eq!(mesh.mat_slots,vec![MAT_SHIKKUI;24*8+4]);
            let start=first_strip(&mesh,&g);assert_eq!(start,0);
            assert_continuous_faces(&mesh,start,&g,tile);
        }
    }

    #[test]
    fn actual_kawara_roof_both_shikkui_gables_keep_continuous_wall_textures() {
        let spec=KawaraRoofSpec::default();let mesh=build_kawara_roof_mesh(&spec).unwrap();
        mesh.validate().unwrap();let hw=spec.width_m*0.5;let hd=spec.depth_m*0.5;
        for (x0,x1) in [(-hw+0.06,-hw+0.28),(hw-0.28,hw-0.06)] {
            let g=gable(x0,x1,0.15,hd,&spec,12);
            let start=first_strip(&mesh,&g);
            assert_continuous_faces(&mesh,start,&g,2.0);
        }
    }
}
