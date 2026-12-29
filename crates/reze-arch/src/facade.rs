use glam::Vec3;
use reze_types::MeshData;

use crate::grammar::{compact_storefront, BayKind, BuildingPlan, RoofStyle};
pub use crate::materials::{
    cladding_for_seed, storefront_for_seed, MAT_ASPHALT, MAT_AWNING, MAT_BRASS, MAT_CLADDING,
    MAT_FRAME_METAL, MAT_GLASS, MAT_HVAC_METAL, MAT_INTERIOR, MAT_ROOF, MAT_SIDEWALK,
    MAT_STOREFRONT, MAT_TRIM,
};

/// Watertight architectural geometry builder emitting crisp split-normal closed boxes
/// and prisms with non-stretched world-scale UVs (`0` Z-fighting, `0` smeared shading).
pub struct ArchMeshBuilder {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<[u32; 3]>,
    pub mat_slots: Vec<u16>,
}

impl Default for ArchMeshBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ArchMeshBuilder {
    pub fn new() -> Self {
        Self {
            positions: Vec::new(),
            normals: Vec::new(),
            uvs: Vec::new(),
            indices: Vec::new(),
            mat_slots: Vec::new(),
        }
    }

    /// Emit a single flat-normal quad with world-scale non-stretched UVs (`uv_tile_m` meters per UV repeat).
    pub fn push_quad(&mut self, p0: Vec3, p1: Vec3, p2: Vec3, p3: Vec3, slot: u16, uv_tile_m: f32) {
        let e1 = p1 - p0;
        let e2 = p2 - p0;
        let n = e1.cross(e2).normalize_or_zero();
        if n.length_squared() < 0.25 {
            return;
        }
        let u_ax = e1.normalize_or_zero();
        let v_ax = n.cross(u_ax).normalize_or_zero();
        let inv_tile = 1.0 / uv_tile_m.max(0.1);

        let base = self.positions.len() as u32;
        for p in [p0, p1, p2, p3] {
            let rel = p - p0;
            self.positions.push(p.to_array());
            self.normals.push(n.to_array());
            self.uvs.push([rel.dot(u_ax) * inv_tile, rel.dot(v_ax) * inv_tile]);
        }
        self.indices.push([base, base + 1, base + 2]);
        self.indices.push([base, base + 2, base + 3]);
        self.mat_slots.push(slot);
        self.mat_slots.push(slot);
    }

    /// Emit a single flat-normal triangle with world-scale non-stretched UVs.
    pub fn push_tri(&mut self, p0: Vec3, p1: Vec3, p2: Vec3, slot: u16, uv_tile_m: f32) {
        let e1 = p1 - p0;
        let e2 = p2 - p0;
        let n = e1.cross(e2).normalize_or_zero();
        if n.length_squared() < 0.25 {
            return;
        }
        let u_ax = e1.normalize_or_zero();
        let v_ax = n.cross(u_ax).normalize_or_zero();
        let inv_tile = 1.0 / uv_tile_m.max(0.1);

        let base = self.positions.len() as u32;
        for p in [p0, p1, p2] {
            let rel = p - p0;
            self.positions.push(p.to_array());
            self.normals.push(n.to_array());
            self.uvs.push([rel.dot(u_ax) * inv_tile, rel.dot(v_ax) * inv_tile]);
        }
        self.indices.push([base, base + 1, base + 2]);
        self.mat_slots.push(slot);
    }

    /// Emit a quad with explicit per-vertex smooth normals and world-scale UVs.
    #[allow(clippy::too_many_arguments)]
    pub fn push_smooth_quad(
        &mut self,
        p0: Vec3,
        p1: Vec3,
        p2: Vec3,
        p3: Vec3,
        n0: Vec3,
        n1: Vec3,
        n2: Vec3,
        n3: Vec3,
        slot: u16,
        uv_tile_m: f32,
    ) {
        let e1 = p1 - p0;
        let e2 = p2 - p0;
        let fnrm = e1.cross(e2).normalize_or_zero();
        if fnrm.length_squared() < 0.25 {
            return;
        }
        let u_ax = e1.normalize_or_zero();
        let v_ax = fnrm.cross(u_ax).normalize_or_zero();
        let inv_tile = 1.0 / uv_tile_m.max(0.1);

        let base = self.positions.len() as u32;
        for (p, n) in [(p0, n0), (p1, n1), (p2, n2), (p3, n3)] {
            let rel = p - p0;
            let nn = n.normalize_or_zero();
            let final_n = if nn.length_squared() > 0.25 { nn } else { fnrm };
            self.positions.push(p.to_array());
            self.normals.push(final_n.to_array());
            self.uvs.push([rel.dot(u_ax) * inv_tile, rel.dot(v_ax) * inv_tile]);
        }
        self.indices.push([base, base + 1, base + 2]);
        self.indices.push([base, base + 2, base + 3]);
        self.mat_slots.push(slot);
        self.mat_slots.push(slot);
    }

    /// Emit a watertight axis-aligned closed box `[min, max]` with outward normals and world-scale UVs.
    pub fn push_box(&mut self, min: Vec3, max: Vec3, slot: u16, uv_tile_m: f32) {
        if max.x <= min.x + 1e-5 || max.y <= min.y + 1e-5 || max.z <= min.z + 1e-5 {
            return;
        }
        let (x0, y0, z0) = (min.x, min.y, min.z);
        let (x1, y1, z1) = (max.x, max.y, max.z);

        // +Z front
        self.push_quad(
            Vec3::new(x0, y0, z1),
            Vec3::new(x1, y0, z1),
            Vec3::new(x1, y1, z1),
            Vec3::new(x0, y1, z1),
            slot,
            uv_tile_m,
        );
        // -Z back
        self.push_quad(
            Vec3::new(x1, y0, z0),
            Vec3::new(x0, y0, z0),
            Vec3::new(x0, y1, z0),
            Vec3::new(x1, y1, z0),
            slot,
            uv_tile_m,
        );
        // +X right
        self.push_quad(
            Vec3::new(x1, y0, z1),
            Vec3::new(x1, y0, z0),
            Vec3::new(x1, y1, z0),
            Vec3::new(x1, y1, z1),
            slot,
            uv_tile_m,
        );
        // -X left
        self.push_quad(
            Vec3::new(x0, y0, z0),
            Vec3::new(x0, y0, z1),
            Vec3::new(x0, y1, z1),
            Vec3::new(x0, y1, z0),
            slot,
            uv_tile_m,
        );
        // +Y top
        self.push_quad(
            Vec3::new(x0, y1, z1),
            Vec3::new(x1, y1, z1),
            Vec3::new(x1, y1, z0),
            Vec3::new(x0, y1, z0),
            slot,
            uv_tile_m,
        );
        // -Y bottom
        self.push_quad(
            Vec3::new(x0, y0, z0),
            Vec3::new(x1, y0, z0),
            Vec3::new(x1, y0, z1),
            Vec3::new(x0, y0, z1),
            slot,
            uv_tile_m,
        );
    }

    /// Emit a watertight sloped awning prism (thickened slab with vertical back and front faces,
    /// eliminating any acute knife-edge folds) plus a hemmed front valance.
    #[allow(clippy::too_many_arguments)]
    pub fn push_sloped_awning(
        &mut self,
        x0: f32,
        x1: f32,
        z_wall: f32,
        z_front: f32,
        y_wall_top: f32,
        y_front_top: f32,
        thickness: f32,
        valance_drop: f32,
        slot: u16,
    ) {
        let t = thickness.max(0.06);
        let y_wb = y_wall_top - t;
        let y_fb = y_front_top - t;

        // Top sloped surface (+Y/+Z)
        self.push_quad(
            Vec3::new(x0, y_front_top, z_front),
            Vec3::new(x1, y_front_top, z_front),
            Vec3::new(x1, y_wall_top, z_wall),
            Vec3::new(x0, y_wall_top, z_wall),
            slot,
            1.2,
        );
        // Bottom soffit surface (-Y/-Z)
        self.push_quad(
            Vec3::new(x0, y_wb, z_wall),
            Vec3::new(x1, y_wb, z_wall),
            Vec3::new(x1, y_fb, z_front),
            Vec3::new(x0, y_fb, z_front),
            slot,
            1.2,
        );
        // Front vertical fascia edge (+Z)
        self.push_quad(
            Vec3::new(x0, y_fb, z_front),
            Vec3::new(x1, y_fb, z_front),
            Vec3::new(x1, y_front_top, z_front),
            Vec3::new(x0, y_front_top, z_front),
            slot,
            1.2,
        );
        // Back wall-anchor edge (-Z)
        self.push_quad(
            Vec3::new(x1, y_wb, z_wall),
            Vec3::new(x0, y_wb, z_wall),
            Vec3::new(x0, y_wall_top, z_wall),
            Vec3::new(x1, y_wall_top, z_wall),
            slot,
            1.2,
        );
        // Left end cap (-X)
        self.push_quad(
            Vec3::new(x0, y_wb, z_wall),
            Vec3::new(x0, y_fb, z_front),
            Vec3::new(x0, y_front_top, z_front),
            Vec3::new(x0, y_wall_top, z_wall),
            slot,
            1.2,
        );
        // Right end cap (+X)
        self.push_quad(
            Vec3::new(x1, y_fb, z_front),
            Vec3::new(x1, y_wb, z_wall),
            Vec3::new(x1, y_wall_top, z_wall),
            Vec3::new(x1, y_front_top, z_front),
            slot,
            1.2,
        );

        // Hemmed front valance hanging down cleanly from front lip
        if valance_drop > 0.02 {
            self.push_box(
                Vec3::new(x0, y_fb - valance_drop, z_front - 0.04),
                Vec3::new(x1, y_fb, z_front),
                slot,
                1.2,
            );
        }
    }

    /// Emit a watertight gabled roof prism with vertical architectural eave fascia
    /// (eliminating acute knife-edge folds at the eaves).
    pub fn push_gable_roof(
        &mut self,
        x0: f32,
        x1: f32,
        z0: f32,
        z1: f32,
        y_base: f32,
        y_peak: f32,
        slot: u16,
        cladding_slot: u16,
        brick_tile: f32,
    ) {
        let zm = 0.5 * (z0 + z1);
        let fascia_h = 0.22f32.min((y_peak - y_base) * 0.25);
        let y_eave = y_base + fascia_h;

        // Vertical front & back eave fascia boards
        self.push_quad(
            Vec3::new(x0, y_base, z1),
            Vec3::new(x1, y_base, z1),
            Vec3::new(x1, y_eave, z1),
            Vec3::new(x0, y_eave, z1),
            MAT_TRIM,
            2.0,
        );
        self.push_quad(
            Vec3::new(x1, y_base, z0),
            Vec3::new(x0, y_base, z0),
            Vec3::new(x0, y_eave, z0),
            Vec3::new(x1, y_eave, z0),
            MAT_TRIM,
            2.0,
        );
        // Front slope (+Z)
        self.push_quad(
            Vec3::new(x0, y_eave, z1),
            Vec3::new(x1, y_eave, z1),
            Vec3::new(x1, y_peak, zm),
            Vec3::new(x0, y_peak, zm),
            slot,
            3.0,
        );
        // Back slope (-Z)
        self.push_quad(
            Vec3::new(x1, y_eave, z0),
            Vec3::new(x0, y_eave, z0),
            Vec3::new(x0, y_peak, zm),
            Vec3::new(x1, y_peak, zm),
            slot,
            3.0,
        );
        // Bottom cap (-Y)
        self.push_quad(
            Vec3::new(x0, y_base, z0),
            Vec3::new(x1, y_base, z0),
            Vec3::new(x1, y_base, z1),
            Vec3::new(x0, y_base, z1),
            slot,
            3.0,
        );
        // Left & right gable end walls (lower fascia band + upper gable triangle)
        self.push_quad(
            Vec3::new(x0, y_base, z0),
            Vec3::new(x0, y_base, z1),
            Vec3::new(x0, y_eave, z1),
            Vec3::new(x0, y_eave, z0),
            cladding_slot,
            brick_tile,
        );
        self.push_quad(
            Vec3::new(x1, y_base, z1),
            Vec3::new(x1, y_base, z0),
            Vec3::new(x1, y_eave, z0),
            Vec3::new(x1, y_eave, z1),
            cladding_slot,
            brick_tile,
        );
        let inv_bt = 1.0 / brick_tile.max(0.25);
        let push_tri = |b: &mut Self, p0: Vec3, p1: Vec3, p2: Vec3| {
            let n = (p1 - p0).cross(p2 - p0).normalize_or_zero();
            let base = b.positions.len() as u32;
            for p in [p0, p1, p2] {
                b.positions.push(p.to_array());
                b.normals.push(n.to_array());
                b.uvs.push([p.z * inv_bt, p.y * inv_bt]);
            }
            b.indices.push([base, base + 1, base + 2]);
            b.mat_slots.push(cladding_slot);
        };
        push_tri(
            self,
            Vec3::new(x0, y_eave, z0),
            Vec3::new(x0, y_eave, z1),
            Vec3::new(x0, y_peak, zm),
        );
        push_tri(
            self,
            Vec3::new(x1, y_eave, z1),
            Vec3::new(x1, y_eave, z0),
            Vec3::new(x1, y_peak, zm),
        );
    }

    pub fn append_transformed(&mut self, other: &MeshData, offset: Vec3) {
        let base = self.positions.len() as u32;
        for p in &other.positions {
            self.positions
                .push([p[0] + offset.x, p[1] + offset.y, p[2] + offset.z]);
        }
        self.normals.extend_from_slice(&other.normals);
        self.uvs.extend_from_slice(&other.uvs);
        for tri in &other.indices {
            self.indices
                .push([tri[0] + base, tri[1] + base, tri[2] + base]);
        }
        self.mat_slots.extend_from_slice(&other.mat_slots);
    }

    pub fn finish(self, closed: bool) -> MeshData {
        MeshData {
            positions: self.positions,
            indices: self.indices,
            normals: self.normals,
            uvs: self.uvs,
            mat_slots: self.mat_slots,
            closed,
            ..MeshData::default()
        }
    }
}

/// Emit alternating interlocking limestone corner quoins from `y_start..y_end`.
fn push_corner_quoins(
    b: &mut ArchMeshBuilder,
    x_corner: f32,
    z_corner: f32,
    x_sign: f32, // -1 for left (-hw), +1 for right (+hw)
    z_sign: f32, // +1 for front (+hd), -1 for rear (-hd)
    y_start: f32,
    y_end: f32,
) {
    let course_h = 0.36f32;
    let gap = 0.04f32;
    let proj = 0.055f32;
    let mut y = y_start;
    let mut idx = 0usize;
    while y + course_h <= y_end + 0.02 {
        let top = (y + course_h).min(y_end);
        let (wx, wz) = if idx % 2 == 0 {
            (0.56f32, 0.34f32)
        } else {
            (0.34f32, 0.56f32)
        };
        let (x0, x1) = if x_sign < 0.0 {
            (x_corner - proj, x_corner + wx)
        } else {
            (x_corner - wx, x_corner + proj)
        };
        let (z0, z1) = if z_sign > 0.0 {
            (z_corner - wz, z_corner + proj)
        } else {
            (z_corner - proj, z_corner + wz)
        };
        b.push_box(Vec3::new(x0, y, z0), Vec3::new(x1, top, z1), MAT_TRIM, 1.0);
        y += course_h + gap;
        idx += 1;
    }
}

/// Emit a complete watertight 360°-detailed hero building `MeshData`:
/// - Front facade: heritage storefront surround, fascia signboard with brass trim, sloped striped
///   canvas awnings with wrought-iron support brackets, recessed entry door with brass kickplate &
///   pull handle, keystone upper window lintels, double-hung sashes, and **boxed 3D interior rooms**
/// - Side walls: alternating limestone corner quoins, wrap-around belt courses, rainwater downspout
///   with stand-off brackets, electrical conduit & meter box, and recessed side windows (on hero builds)
/// - Rear wall: steel service door, concrete stoop, bulkhead lamp, AC condenser, utility vents,
///   fire-escape balconies with guardrails, and loading docks
/// - Rooftop: dentil cornice, galvanized parapet coping flashing, HVAC package units with duct runs,
///   roof access hatch, and plumbing vent stacks
pub fn build_building_mesh(plan: &BuildingPlan, include_kit_details: bool) -> MeshData {
    let mut b = ArchMeshBuilder::new();
    let s = &plan.spec;
    let hw = s.width_m * 0.5;
    let hd = s.depth_m * 0.5;
    let wall_t = 0.32f32;
    let top_y = plan.wall_top_y;
    let (cladding_mat, brick_tile) = cladding_for_seed(s.seed);
    let storefront_mat = storefront_for_seed(s.seed);
    let ground_top = plan.floors.first().map(|f| f.y_top).unwrap_or(4.0);
    let has_retail_ground = plan.floors.first().is_some_and(|f| {
        f.front_bays
            .iter()
            .any(|bay| bay.kind == BayKind::StorefrontWindow || bay.kind == BayKind::RecessedEntryDoor)
    });

    // 1. Structural core (rear wall, left/right side walls, ground slab, roof slab)
    // Kept strictly behind the front facade zone (z = -hd .. hd - wall_t) so zero Z-fighting!
    b.push_box(Vec3::new(-hw, 0.0, -hd), Vec3::new(hw, top_y, -hd + wall_t), cladding_mat, brick_tile);
    b.push_box(Vec3::new(-hw, 0.0, -hd + wall_t), Vec3::new(-hw + wall_t, top_y, hd - wall_t), cladding_mat, brick_tile);
    b.push_box(Vec3::new(hw - wall_t, 0.0, -hd + wall_t), Vec3::new(hw, top_y, hd - wall_t), cladding_mat, brick_tile);
    b.push_box(Vec3::new(-hw + wall_t, 0.0, -hd + wall_t), Vec3::new(hw - wall_t, 0.20, hd - wall_t), cladding_mat, brick_tile);
    b.push_box(Vec3::new(-hw + wall_t, top_y - 0.25, -hd + wall_t), Vec3::new(hw - wall_t, top_y, hd - wall_t), MAT_ROOF, 3.0);

    // 2. Corner pilasters + interlocking limestone corner quoins on all 4 corners
    let pil_w = 0.56f32;
    let ground_corner_mat = if has_retail_ground { storefront_mat } else { cladding_mat };
    let ground_corner_tile = if has_retail_ground { 1.5 } else { brick_tile };
    b.push_box(Vec3::new(-hw, 0.0, hd - wall_t), Vec3::new(-hw + pil_w, ground_top, hd + 0.04), ground_corner_mat, ground_corner_tile);
    b.push_box(Vec3::new(hw - pil_w, 0.0, hd - wall_t), Vec3::new(hw, ground_top, hd + 0.04), ground_corner_mat, ground_corner_tile);
    // Limestone plinth bases at bottom of front corners
    b.push_box(Vec3::new(-hw - 0.04, 0.0, hd - 0.36), Vec3::new(-hw + pil_w + 0.03, 0.48, hd + 0.08), MAT_TRIM, 2.0);
    b.push_box(Vec3::new(hw - pil_w - 0.03, 0.0, hd - 0.36), Vec3::new(hw + 0.04, 0.48, hd + 0.08), MAT_TRIM, 2.0);
    // Upper corner brick backing + interlocking limestone quoins
    if top_y > ground_top {
        b.push_box(Vec3::new(-hw, ground_top, hd - wall_t), Vec3::new(-hw + pil_w, top_y, hd), cladding_mat, brick_tile);
        b.push_box(Vec3::new(hw - pil_w, ground_top, hd - wall_t), Vec3::new(hw, top_y, hd), cladding_mat, brick_tile);
        push_corner_quoins(&mut b, -hw, hd, -1.0, 1.0, ground_top + 0.06, top_y - 0.22);
        push_corner_quoins(&mut b, hw, hd, 1.0, 1.0, ground_top + 0.06, top_y - 0.22);
    }
    push_corner_quoins(&mut b, -hw, -hd, -1.0, -1.0, 0.48, top_y - 0.22);
    push_corner_quoins(&mut b, hw, -hd, 1.0, -1.0, 0.48, top_y - 0.22);

    // 3. Front facade CGA floor-by-floor & bay-by-bay subdivision
    for floor in &plan.floors {
        let y0 = floor.y_bottom;
        let y1 = floor.y_top;
        let fh = y1 - y0;
        let is_retail_floor = floor.floor_index == 0 && has_retail_ground;

        let compact = if is_retail_floor { compact_storefront(s) } else { None };

        // Horizontal limestone belt course at top of each floor (front + wrapping onto sides!)
        // On compact storefronts the fascia can overlap the usual front belt
        // in elevation. Fit the belt above the rough opening and recess its
        // face behind the wall plane (not coplanar with header/pier faces).
        let (front_belt_bottom, front_belt_z1) =
            if let Some(c) = compact.filter(|c| c.sign_top > y1 - 0.18) {
                ((y1 - 0.18).max(c.sign_bottom), hd - 0.004)
            } else {
                (y1 - 0.18, hd + 0.14)
            };
        b.push_box(
            Vec3::new(-hw - 0.07, front_belt_bottom, hd - 0.02),
            Vec3::new(hw + 0.07, y1, front_belt_z1),
            MAT_TRIM,
            2.0,
        );
        b.push_box(
            Vec3::new(-hw - 0.06, y1 - 0.18, -hd + 0.62),
            Vec3::new(-hw, y1, hd - 0.62),
            MAT_TRIM,
            2.0,
        );
        b.push_box(
            Vec3::new(hw, y1 - 0.18, -hd + 0.62),
            Vec3::new(hw + 0.06, y1, hd - 0.62),
            MAT_TRIM,
            2.0,
        );

        // Ground-floor heritage storefront fascia signboard band + molded cornice + brass trim & lettering
        if is_retail_floor {
            let sign_y0 = compact.map_or(y1 - 0.82, |c| c.sign_bottom);
            let sign_y1 = compact.map_or(y1 - 0.18, |c| c.sign_top);
            let sign_scale = if compact.is_some() { (sign_y1 - sign_y0) / 0.64 } else { 1.0 };
            b.push_box(
                Vec3::new(-hw - 0.02, sign_y0, hd),
                Vec3::new(hw + 0.02, sign_y1, hd + 0.12),
                storefront_mat,
                1.5,
            );
            // Molded top & bottom signboard trim rails
            b.push_box(
                Vec3::new(-hw - 0.04, sign_y1 - 0.05 * sign_scale, hd + 0.12),
                Vec3::new(hw + 0.04, sign_y1, hd + 0.17),
                storefront_mat,
                1.5,
            );
            b.push_box(
                Vec3::new(-hw - 0.04, sign_y0, hd + 0.12),
                Vec3::new(hw + 0.04, sign_y0 + 0.04 * sign_scale, hd + 0.16),
                storefront_mat,
                1.5,
            );
            // Upper & lower brushed brass fillet rails on signboard
            b.push_box(
                Vec3::new(-hw + 0.30, sign_y1 - 0.10 * sign_scale, hd + 0.12),
                Vec3::new(hw - 0.30, sign_y1 - 0.07 * sign_scale, hd + 0.145),
                MAT_BRASS,
                0.8,
            );
            b.push_box(
                Vec3::new(-hw + 0.30, sign_y0 + 0.07 * sign_scale, hd + 0.12),
                Vec3::new(hw - 0.30, sign_y0 + 0.10 * sign_scale, hd + 0.145),
                MAT_BRASS,
                0.8,
            );
            // Clean recessed heritage signboard panel framed by upper/lower/side brushed brass rails
            let sign_span = (s.width_m * 0.54).min(6.4);
            let x_start = -sign_span * 0.5;
            b.push_box(
                Vec3::new(x_start, sign_y0 + 0.12 * sign_scale, hd + 0.12),
                Vec3::new(x_start + sign_span, sign_y1 - 0.12 * sign_scale, hd + 0.135),
                MAT_FRAME_METAL,
                0.8,
            );
            // Left & right brass end-frame stiles on signboard
            b.push_box(
                Vec3::new(x_start - 0.04, sign_y0 + 0.08 * sign_scale, hd + 0.12),
                Vec3::new(x_start, sign_y1 - 0.08 * sign_scale, hd + 0.148),
                MAT_BRASS,
                0.5,
            );
            b.push_box(
                Vec3::new(x_start + sign_span, sign_y0 + 0.08 * sign_scale, hd + 0.12),
                Vec3::new(x_start + sign_span + 0.04, sign_y1 - 0.08 * sign_scale, hd + 0.148),
                MAT_BRASS,
                0.5,
            );
        }

        // Fill left/right end piers between corner pilasters and first/last bay
        let pier_mat = if is_retail_floor { storefront_mat } else { cladding_mat };
        let pier_tile = if is_retail_floor { 1.5 } else { brick_tile };
        if let (Some(first), Some(last)) = (floor.front_bays.first(), floor.front_bays.last()) {
            if first.x_min > -hw + pil_w {
                b.push_box(Vec3::new(-hw + pil_w, y0, hd - wall_t), Vec3::new(first.x_min, y1, hd), pier_mat, pier_tile);
            }
            if last.x_max < hw - pil_w {
                b.push_box(Vec3::new(last.x_max, y0, hd - wall_t), Vec3::new(hw - pil_w, y1, hd), pier_mat, pier_tile);
            }
        }

        for bay in &floor.front_bays {
            let bw = bay.x_max - bay.x_min;
            let pier_w = (bw * 0.14).clamp(0.22, 0.45);
            let ox0 = bay.x_min + pier_w;
            let ox1 = bay.x_max - pier_w;

            let (oy0, oy1) = match bay.kind {
                BayKind::StorefrontWindow => (y0 + 0.72, y1 - 0.84),
                BayKind::RecessedEntryDoor => (y0, compact.map_or(y1 - 0.84, |c| c.door_head)),
                BayKind::LoadingBayDoor => (y0, (y0 + 3.4).min(y1 - 0.4)),
                BayKind::UpperWindow => (y0 + fh * 0.25, y1 - fh * 0.21),
            };

            // Left & right bay piers (forming deep 0.32 m brick/timber masonry returns at every opening!)
            b.push_box(Vec3::new(bay.x_min, y0, hd - wall_t), Vec3::new(ox0, y1, hd), pier_mat, pier_tile);
            b.push_box(Vec3::new(ox1, y0, hd - wall_t), Vec3::new(bay.x_max, y1, hd), pier_mat, pier_tile);

            // Spandrel wall / stall riser below opening & header wall above opening
            if oy0 > y0 + 0.01 {
                b.push_box(Vec3::new(ox0, y0, hd - wall_t), Vec3::new(ox1, oy0, hd), pier_mat, pier_tile);
                // Real storefront stall riser: granite plinth + recessed wainscoting panels + window sill rail
                if bay.kind == BayKind::StorefrontWindow {
                    b.push_box(
                        Vec3::new(ox0 - 0.02, y0, hd),
                        Vec3::new(ox1 + 0.02, y0 + 0.18, hd + 0.06),
                        MAT_TRIM,
                        2.0,
                    );
                    // Split stall riser into 2 classic recessed molded panels
                    let xm = 0.5 * (ox0 + ox1);
                    for (px0, px1) in [(ox0 + 0.10, xm - 0.06), (xm + 0.06, ox1 - 0.10)] {
                        b.push_box(
                            Vec3::new(px0, y0 + 0.24, hd),
                            Vec3::new(px1, oy0 - 0.12, hd + 0.045),
                            storefront_mat,
                            1.5,
                        );
                    }
                    // Projecting timber stall-riser sill cap below display glass (offset 4 mm off spandrel plane)
                    b.push_box(
                        Vec3::new(ox0 - 0.04, oy0 - 0.084, hd + 0.002),
                        Vec3::new(ox1 + 0.04, oy0 - 0.004, hd + 0.10),
                        storefront_mat,
                        1.5,
                    );
                }
            }
            if oy1 < y1 - 0.01 {
                b.push_box(Vec3::new(ox0, oy1, hd - wall_t), Vec3::new(ox1, y1, hd), pier_mat, pier_tile);
            }

            // Boxed 3D interior room behind glass (back, floor, ceiling, AND left/right side walls!)
            let room_back = (hd - wall_t - 1.8).max(-hd + wall_t + 0.1);
            let room_z1 = hd - wall_t;
            let room_y0 = oy0.max(0.20); // never buried inside the 20 cm ground floor slab at doors
            b.push_box(Vec3::new(ox0, room_y0, room_back), Vec3::new(ox1, oy1, room_back + 0.08), MAT_INTERIOR, 1.0);
            b.push_box(Vec3::new(ox0, room_y0, room_back + 0.08), Vec3::new(ox1, room_y0 + 0.06, room_z1), MAT_INTERIOR, 1.0);
            b.push_box(Vec3::new(ox0, oy1 - 0.06, room_back + 0.08), Vec3::new(ox1, oy1, room_z1), MAT_INTERIOR, 1.0);
            // Left & right interior room side walls
            b.push_box(Vec3::new(ox0, room_y0 + 0.06, room_back + 0.08), Vec3::new(ox0 + 0.06, oy1 - 0.06, room_z1), MAT_INTERIOR, 1.0);
            b.push_box(Vec3::new(ox1 - 0.06, room_y0 + 0.06, room_back + 0.08), Vec3::new(ox1, oy1 - 0.06, room_z1), MAT_INTERIOR, 1.0);

            // Interior blinds/curtains (upper rooms) & shop display counter + shelves (ground storefront!)
            match bay.kind {
                BayKind::UpperWindow => {
                    // Roller blind lowered over top 32% of window behind glazing
                    let blind_y0 = oy1 - (oy1 - oy0) * 0.34;
                    b.push_box(
                        Vec3::new(ox0 + 0.06, blind_y0, room_z1 - 0.14),
                        Vec3::new(ox1 - 0.06, oy1 - 0.06, room_z1 - 0.08),
                        MAT_TRIM,
                        1.0,
                    );
                    // Left & right vertical curtain drapes inside window room
                    let cw = ((ox1 - ox0) * 0.16).clamp(0.14, 0.28);
                    b.push_box(
                        Vec3::new(ox0 + 0.04, oy0 + 0.06, room_z1 - 0.22),
                        Vec3::new(ox0 + 0.04 + cw, oy1 - 0.06, room_z1 - 0.14),
                        MAT_AWNING,
                        1.2,
                    );
                    b.push_box(
                        Vec3::new(ox1 - 0.04 - cw, oy0 + 0.06, room_z1 - 0.22),
                        Vec3::new(ox1 - 0.04, oy1 - 0.06, room_z1 - 0.14),
                        MAT_AWNING,
                        1.2,
                    );
                }
                BayKind::StorefrontWindow => {
                    // Display counter near glass + 3-tier back shop shelving with stocked boxes!
                    b.push_box(
                        Vec3::new(ox0 + 0.10, oy0 + 0.06, room_z1 - 0.72),
                        Vec3::new(ox1 - 0.10, oy0 + 0.42, room_z1 - 0.16),
                        storefront_mat,
                        1.2,
                    );
                    // Stocked display crates on counter
                    let cols = 3usize;
                    let step = ((ox1 - ox0) - 0.32) / cols as f32;
                    for ci in 0..cols {
                        let cx0 = ox0 + 0.18 + ci as f32 * step;
                        let box_mat = if ci % 2 == 0 { MAT_BRASS } else { MAT_AWNING };
                        b.push_box(
                            Vec3::new(cx0, oy0 + 0.42, room_z1 - 0.58),
                            Vec3::new(cx0 + step * 0.72, oy0 + 0.66, room_z1 - 0.26),
                            box_mat,
                            0.6,
                        );
                    }
                    // Back-wall 3-tier shop shelving silhouette
                    for tier in 0..3 {
                        let sy = if compact.is_some() {
                            oy0 + 0.06 + tier as f32 * 0.19
                        } else {
                            oy0 + 0.55 + tier as f32 * 0.58
                        };
                        let compact_stock = compact.is_some();
                        let stock_top_left = if compact_stock { 0.18 } else { 0.32 };
                        let stock_top_right = if compact_stock { 0.17 } else { 0.28 };
                        let ow = ox1 - ox0;
                        let left_w = if compact_stock { (ow * 0.34).min((ow - 0.44) * 0.5 - 0.02) } else { ow * 0.34 };
                        let right_w = if compact_stock { (ow * 0.30).min((ow - 0.44) * 0.5 - 0.02) } else { ow * 0.30 };
                        if compact_stock || sy + 0.22 < oy1 - 0.12 {
                            b.push_box(
                                Vec3::new(ox0 + 0.12, sy, room_back + 0.08),
                                Vec3::new(ox1 - 0.12, sy + 0.05, room_back + 0.46),
                                MAT_FRAME_METAL,
                                0.6,
                            );
                            b.push_box(
                                Vec3::new(ox0 + 0.22, sy + 0.05, room_back + 0.12),
                                Vec3::new(ox0 + 0.22 + left_w, sy + stock_top_left, room_back + 0.38),
                                MAT_TRIM,
                                0.8,
                            );
                            b.push_box(
                                Vec3::new(ox1 - 0.22 - right_w, sy + 0.05, room_back + 0.12),
                                Vec3::new(ox1 - 0.22, sy + stock_top_right, room_back + 0.38),
                                MAT_HVAC_METAL,
                                0.8,
                            );
                        }
                    }
                }
                _ => {}
            }

            if include_kit_details {
                let frame_d = 0.14f32;
                let frame_z0 = hd - wall_t;
                let frame_z1 = frame_z0 + frame_d;
                let ft = 0.08f32;

                match bay.kind {
                    BayKind::UpperWindow => {
                        // Projecting limestone sill + brick header arch + keystone lintel
                        // Offset 4 mm vertically off opening ledges so sill/lintel NEVER share a plane with wall brick!
                        b.push_box(
                            Vec3::new(ox0 - 0.10, oy0 - 0.114, hd + 0.002),
                            Vec3::new(ox1 + 0.10, oy0 - 0.004, hd + 0.13),
                            MAT_TRIM,
                            2.0,
                        );
                        // Shallow soldier/header brick arch course above opening
                        b.push_box(
                            Vec3::new(ox0 - 0.08, oy1 + 0.004, hd + 0.002),
                            Vec3::new(ox1 + 0.08, oy1 + 0.194, hd + 0.05),
                            cladding_mat,
                            brick_tile * 0.65,
                        );
                        // Limestone flat-arch cap + raised central keystone block
                        b.push_box(
                            Vec3::new(ox0 - 0.10, oy1 + 0.196, hd + 0.002),
                            Vec3::new(ox1 + 0.10, oy1 + 0.276, hd + 0.10),
                            MAT_TRIM,
                            2.0,
                        );
                        let xm = 0.5 * (ox0 + ox1);
                        b.push_box(
                            Vec3::new(xm - 0.14, oy1 + 0.004, hd + 0.052),
                            Vec3::new(xm + 0.14, oy1 + 0.304, hd + 0.132),
                            MAT_TRIM,
                            2.0,
                        );

                        // Cream timber outer sash frame + meeting rail
                        b.push_box(Vec3::new(ox0, oy0, frame_z0), Vec3::new(ox0 + ft, oy1, frame_z1), MAT_TRIM, 1.5);
                        b.push_box(Vec3::new(ox1 - ft, oy0, frame_z0), Vec3::new(ox1, oy1, frame_z1), MAT_TRIM, 1.5);
                        b.push_box(Vec3::new(ox0 + ft, oy1 - ft, frame_z0), Vec3::new(ox1 - ft, oy1, frame_z1), MAT_TRIM, 1.5);
                        b.push_box(Vec3::new(ox0 + ft, oy0, frame_z0), Vec3::new(ox1 - ft, oy0 + ft, frame_z1), MAT_TRIM, 1.5);

                        let ym = 0.5 * (oy0 + oy1);
                        b.push_box(Vec3::new(xm - 0.025, oy0 + ft, frame_z0 + 0.02), Vec3::new(xm + 0.025, oy1 - ft, frame_z1), MAT_TRIM, 1.0);
                        b.push_box(Vec3::new(ox0 + ft, ym - 0.035, frame_z0 + 0.02), Vec3::new(ox1 - ft, ym + 0.035, frame_z1), MAT_TRIM, 1.0);

                        b.push_box(
                            Vec3::new(ox0 + ft, oy0 + ft, frame_z0 + 0.01),
                            Vec3::new(ox1 - ft, oy1 - ft, frame_z0 + 0.03),
                            MAT_GLASS,
                            1.0,
                        );
                    }
                    BayKind::RecessedEntryDoor => {
                        // Limestone entry threshold step
                        b.push_box(
                            Vec3::new(ox0 - 0.12, 0.0, hd - 0.10),
                            Vec3::new(ox1 + 0.12, 0.13, hd + 0.38),
                            MAT_TRIM,
                            2.0,
                        );
                        let door_y0 = 0.13f32;
                        let transom_y = compact.map_or((oy1 - 0.44).max(door_y0 + 1.95), |c| c.transom);
                        b.push_box(Vec3::new(ox0, door_y0, frame_z0), Vec3::new(ox0 + 0.09, oy1, frame_z1), storefront_mat, 1.5);
                        b.push_box(Vec3::new(ox1 - 0.09, door_y0, frame_z0), Vec3::new(ox1, oy1, frame_z1), storefront_mat, 1.5);
                        b.push_box(Vec3::new(ox0 + 0.09, oy1 - 0.09, frame_z0), Vec3::new(ox1 - 0.09, oy1, frame_z1), storefront_mat, 1.5);
                        b.push_box(Vec3::new(ox0 + 0.09, transom_y - 0.04, frame_z0), Vec3::new(ox1 - 0.09, transom_y + 0.04, frame_z1), storefront_mat, 1.5);
                        // Transom center mullion bar
                        let xm = 0.5 * (ox0 + ox1);
                        b.push_box(Vec3::new(xm - 0.02, transom_y + 0.04, frame_z0 + 0.02), Vec3::new(xm + 0.02, oy1 - 0.09, frame_z1), MAT_BRASS, 0.5);

                        // Lower raised wooden door panel + brass kickplate
                        let kick_top = door_y0 + 0.72;
                        b.push_box(Vec3::new(ox0 + 0.09, door_y0, frame_z0 + 0.02), Vec3::new(ox1 - 0.09, kick_top, frame_z0 + 0.10), storefront_mat, 1.5);
                        b.push_box(
                            Vec3::new(ox0 + 0.16, door_y0 + 0.04, frame_z0 + 0.10),
                            Vec3::new(ox1 - 0.16, door_y0 + 0.24, frame_z0 + 0.118),
                            MAT_BRASS,
                            0.5,
                        );
                        // Door stiles + vertical brass pull handle
                        b.push_box(Vec3::new(ox0 + 0.09, kick_top, frame_z0 + 0.02), Vec3::new(ox0 + 0.22, transom_y - 0.04, frame_z0 + 0.10), storefront_mat, 1.5);
                        b.push_box(Vec3::new(ox1 - 0.22, kick_top, frame_z0 + 0.02), Vec3::new(ox1 - 0.09, transom_y - 0.04, frame_z0 + 0.10), storefront_mat, 1.5);
                        b.push_box(
                            Vec3::new(ox1 - 0.18, door_y0 + 0.88, frame_z0 + 0.10),
                            Vec3::new(ox1 - 0.145, door_y0 + 1.48, frame_z0 + 0.165),
                            MAT_BRASS,
                            0.4,
                        );
                        b.push_box(Vec3::new(ox0 + 0.22, kick_top, frame_z0 + 0.03), Vec3::new(ox1 - 0.22, transom_y - 0.04, frame_z0 + 0.05), MAT_GLASS, 1.0);
                        b.push_box(Vec3::new(ox0 + 0.09, transom_y + 0.04, frame_z0 + 0.03), Vec3::new(ox1 - 0.09, oy1 - 0.09, frame_z0 + 0.05), MAT_GLASS, 1.0);
                    }
                    BayKind::StorefrontWindow | BayKind::LoadingBayDoor => {
                        b.push_box(Vec3::new(ox0, oy0, frame_z0), Vec3::new(ox0 + ft, oy1, frame_z1), MAT_FRAME_METAL, 0.8);
                        b.push_box(Vec3::new(ox1 - ft, oy0, frame_z0), Vec3::new(ox1, oy1, frame_z1), MAT_FRAME_METAL, 0.8);
                        b.push_box(Vec3::new(ox0 + ft, oy1 - ft, frame_z0), Vec3::new(ox1 - ft, oy1, frame_z1), MAT_FRAME_METAL, 0.8);
                        b.push_box(Vec3::new(ox0 + ft, oy0, frame_z0), Vec3::new(ox1 - ft, oy0 + ft, frame_z1), MAT_FRAME_METAL, 0.8);

                        let xm = 0.5 * (ox0 + ox1);
                        let ym = oy1 - (oy1 - oy0) * 0.24;
                        b.push_box(Vec3::new(xm - 0.03, oy0 + ft, frame_z0 + 0.02), Vec3::new(xm + 0.03, oy1 - ft, frame_z1), MAT_FRAME_METAL, 0.8);
                        b.push_box(Vec3::new(ox0 + ft, ym - 0.025, frame_z0 + 0.02), Vec3::new(ox1 - ft, ym + 0.025, frame_z1), MAT_FRAME_METAL, 0.8);

                        b.push_box(
                            Vec3::new(ox0 + ft, oy0 + ft, frame_z0 + 0.01),
                            Vec3::new(ox1 - ft, oy1 - ft, frame_z0 + 0.03),
                            MAT_GLASS,
                            1.0,
                        );

                        if s.has_awning && bay.kind == BayKind::StorefrontWindow {
                            let aw_x0 = ox0 - 0.08;
                            let aw_x1 = ox1 + 0.08;
                            let aw_y_wall = oy1 + 0.04;
                            let aw_y_front = oy1 - 0.34;
                            let aw_z_front = hd + 1.18;
                            b.push_sloped_awning(
                                aw_x0,
                                aw_x1,
                                hd,
                                aw_z_front,
                                aw_y_wall,
                                aw_y_front,
                                0.07,
                                0.16,
                                MAT_AWNING,
                            );
                            for sx in [aw_x0 + 0.04, aw_x1 - 0.08] {
                                b.push_box(
                                    Vec3::new(sx, aw_y_front - 0.08, hd),
                                    Vec3::new(sx + 0.04, aw_y_front - 0.03, aw_z_front - 0.06),
                                    MAT_FRAME_METAL,
                                    0.8,
                                );
                                b.push_box(
                                    Vec3::new(sx - 0.02, aw_y_front - 0.30, hd),
                                    Vec3::new(sx + 0.06, aw_y_front - 0.03, hd + 0.06),
                                    MAT_FRAME_METAL,
                                    0.8,
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    // 4. Roof, Dentil Cornice, Parapet Coping Flashing, Eave Gutter & Mechanicals
    match s.roof_style {
        RoofStyle::FlatParapet | RoofStyle::SteppedParapet => {
            let ph = s.parapet_h;
            let pt = 0.30f32;
            b.push_box(Vec3::new(-hw, top_y, hd - pt), Vec3::new(hw, top_y + ph, hd), cladding_mat, brick_tile);
            b.push_box(Vec3::new(-hw, top_y, -hd), Vec3::new(hw, top_y + ph * 0.75, -hd + pt), cladding_mat, brick_tile);
            b.push_box(Vec3::new(-hw, top_y, -hd + pt), Vec3::new(-hw + pt, top_y + ph * 0.75, hd - pt), cladding_mat, brick_tile);
            b.push_box(Vec3::new(hw - pt, top_y, -hd + pt), Vec3::new(hw, top_y + ph * 0.75, hd - pt), cladding_mat, brick_tile);

            // Galvanized metal parapet coping flashing along side & rear parapet tops
            let side_top = top_y + ph * 0.75;
            b.push_box(Vec3::new(-hw - 0.04, side_top, -hd - 0.04), Vec3::new(hw + 0.04, side_top + 0.08, -hd + pt + 0.04), MAT_HVAC_METAL, 0.8);
            b.push_box(Vec3::new(-hw - 0.04, side_top, -hd + pt + 0.04), Vec3::new(-hw + pt + 0.04, side_top + 0.08, hd - pt), MAT_HVAC_METAL, 0.8);
            b.push_box(Vec3::new(hw - pt - 0.04, side_top, -hd + pt + 0.04), Vec3::new(hw + 0.04, side_top + 0.08, hd - pt), MAT_HVAC_METAL, 0.8);

            // Projecting limestone front cornice + rhythmic dentil blocks + galvanized front coping cap
            b.push_box(
                Vec3::new(-hw - 0.12, top_y + ph, hd - pt - 0.04),
                Vec3::new(hw + 0.12, top_y + ph + 0.18, hd + 0.28),
                MAT_TRIM,
                2.0,
            );
            let dentil_step = 0.42f32;
            let mut dx = -hw + 0.20;
            while dx + 0.16 < hw - 0.10 {
                b.push_box(
                    Vec3::new(dx, top_y + ph - 0.14, hd),
                    Vec3::new(dx + 0.16, top_y + ph, hd + 0.14),
                    MAT_TRIM,
                    1.0,
                );
                dx += dentil_step;
            }
            if s.roof_style == RoofStyle::SteppedParapet {
                let cw = s.width_m * 0.38;
                b.push_box(
                    Vec3::new(-cw * 0.5, top_y + ph + 0.18, hd - pt),
                    Vec3::new(cw * 0.5, plan.roof_peak_y, hd + 0.08),
                    MAT_TRIM,
                    2.0,
                );
                b.push_box(
                    Vec3::new(-cw * 0.5 - 0.04, plan.roof_peak_y, hd - pt - 0.02),
                    Vec3::new(cw * 0.5 + 0.04, plan.roof_peak_y + 0.06, hd + 0.10),
                    MAT_HVAC_METAL,
                    0.8,
                );
            }

            // Horizontal front & rear cast-iron rainwater eave gutters
            b.push_box(Vec3::new(-hw - 0.06, top_y + ph - 0.10, hd + 0.22), Vec3::new(hw + 0.15, top_y + ph, hd + 0.34), MAT_FRAME_METAL, 0.8);

            if include_kit_details {
                for &[hx, hy, hz] in &plan.hvac_positions {
                    b.push_box(Vec3::new(hx - 0.80, hy, hz - 0.60), Vec3::new(hx + 0.80, hy + 0.92, hz + 0.60), MAT_HVAC_METAL, 0.8);
                    b.push_box(Vec3::new(hx - 0.48, hy + 0.92, hz - 0.42), Vec3::new(hx + 0.48, hy + 0.98, hz + 0.42), MAT_FRAME_METAL, 0.6);
                    b.push_box(Vec3::new(hx - 0.22, hy + 0.18, hz - 1.35), Vec3::new(hx + 0.22, hy + 0.56, hz - 0.60), MAT_HVAC_METAL, 0.8);
                    b.push_box(Vec3::new(hx - 0.26, hy, hz - 1.40), Vec3::new(hx + 0.26, hy + 0.22, hz - 0.98), MAT_HVAC_METAL, 0.8);
                }
                for &[vx, vy, vz] in &plan.vent_positions {
                    b.push_box(Vec3::new(vx - 0.12, vy, vz - 0.12), Vec3::new(vx + 0.12, vy + 0.72, vz + 0.12), MAT_FRAME_METAL, 0.6);
                    b.push_box(Vec3::new(vx - 0.18, vy + 0.72, vz - 0.18), Vec3::new(vx + 0.18, vy + 0.80, vz + 0.18), MAT_HVAC_METAL, 0.6);
                }
                b.push_box(Vec3::new(-1.30, top_y, -hd + 1.10), Vec3::new(-0.10, top_y + 0.42, -hd + 2.20), MAT_HVAC_METAL, 0.8);
                b.push_box(Vec3::new(-1.38, top_y + 0.42, -hd + 1.02), Vec3::new(-0.02, top_y + 0.50, -hd + 2.28), MAT_HVAC_METAL, 0.8);
            }
        }
        RoofStyle::GabledPitched => {
            b.push_gable_roof(
                -hw - 0.22,
                hw + 0.22,
                -hd - 0.22,
                hd + 0.22,
                top_y,
                plan.roof_peak_y,
                MAT_ROOF,
                cladding_mat,
                brick_tile,
            );
            // Front & rear horizontal eave gutters under pitched roof
            b.push_box(Vec3::new(-hw - 0.22, top_y - 0.10, hd + 0.22), Vec3::new(hw + 0.22, top_y + 0.02, hd + 0.34), MAT_FRAME_METAL, 0.8);
            b.push_box(Vec3::new(-hw - 0.22, top_y - 0.10, -hd - 0.34), Vec3::new(hw + 0.22, top_y + 0.02, -hd - 0.22), MAT_FRAME_METAL, 0.8);
        }
    }

    // 5. 360° Side-wall detailing (downspout + brackets, electrical conduit + meter box, hero side windows)
    // Right side wall (+X): cast-iron rainwater downspout + stand-off brackets + bottom kick-out
    let ds_z = hd - 0.86;
    b.push_box(Vec3::new(hw + 0.04, 0.20, ds_z - 0.055), Vec3::new(hw + 0.15, top_y + 0.10, ds_z + 0.055), MAT_FRAME_METAL, 0.4);
    b.push_box(Vec3::new(hw + 0.04, 0.04, ds_z - 0.06), Vec3::new(hw + 0.28, 0.20, ds_z + 0.06), MAT_FRAME_METAL, 0.4);
    let mut by = 1.2f32;
    while by < top_y - 0.4 {
        b.push_box(Vec3::new(hw, by, ds_z - 0.07), Vec3::new(hw + 0.04, by + 0.08, ds_z + 0.07), MAT_FRAME_METAL, 0.4);
        by += 2.2;
    }

    // Left side wall (-X): electrical conduit + galvanized meter box
    let mb_z = -hd + 1.65;
    b.push_box(Vec3::new(-hw - 0.08, 0.0, mb_z - 0.03), Vec3::new(-hw, top_y - 0.5, mb_z + 0.03), MAT_FRAME_METAL, 0.4);
    b.push_box(Vec3::new(-hw - 0.22, 1.32, mb_z - 0.24), Vec3::new(-hw, 1.98, mb_z + 0.24), MAT_HVAC_METAL, 0.5);

    // Subtle recessed upper side-wall windows on freestanding hero buildings (`include_kit_details`)
    if include_kit_details && s.depth_m >= 8.0 {
        for floor in plan.floors.iter().skip(1) {
            let wy0 = floor.y_bottom + (floor.y_top - floor.y_bottom) * 0.28;
            let wy1 = floor.y_top - (floor.y_top - floor.y_bottom) * 0.24;
            for wz_c in [-hd * 0.38, hd * 0.30] {
                let wz0 = wz_c - 0.62;
                let wz1 = wz_c + 0.62;
                // Projecting stone sill + lintel + dark iron sash & glass mounted cleanly on right wall
                b.push_box(Vec3::new(hw, wy0 - 0.10, wz0 - 0.08), Vec3::new(hw + 0.12, wy0, wz1 + 0.08), MAT_TRIM, 1.0);
                b.push_box(Vec3::new(hw, wy1, wz0 - 0.08), Vec3::new(hw + 0.10, wy1 + 0.16, wz1 + 0.08), MAT_TRIM, 1.0);
                b.push_box(Vec3::new(hw, wy0, wz0), Vec3::new(hw + 0.07, wy1, wz0 + 0.07), MAT_TRIM, 0.8);
                b.push_box(Vec3::new(hw, wy0, wz1 - 0.07), Vec3::new(hw + 0.07, wy1, wz1), MAT_TRIM, 0.8);
                b.push_box(Vec3::new(hw, wy1 - 0.07, wz0 + 0.07), Vec3::new(hw + 0.07, wy1, wz1 - 0.07), MAT_TRIM, 0.8);
                b.push_box(Vec3::new(hw, wy0, wz0 + 0.07), Vec3::new(hw + 0.07, wy0 + 0.07, wz1 - 0.07), MAT_TRIM, 0.8);
                b.push_box(Vec3::new(hw, wy0 + 0.07, wz0 + 0.07), Vec3::new(hw + 0.03, wy1 - 0.07, wz1 - 0.07), MAT_GLASS, 1.0);
                let wym = 0.5 * (wy0 + wy1);
                b.push_box(Vec3::new(hw + 0.03, wym - 0.03, wz0 + 0.07), Vec3::new(hw + 0.07, wym + 0.03, wz1 - 0.07), MAT_TRIM, 0.5);
            }
        }
    }

    // 6. 360° Rear utility details (service door + stoop + bulkhead lamp + AC condenser + vents + loading dock + fire escape)
    if s.has_loading_dock {
        let dock_w = (s.width_m * 0.45).min(6.0);
        b.push_box(Vec3::new(-dock_w * 0.5, 0.0, -hd - 1.80), Vec3::new(dock_w * 0.5, 1.15, -hd), MAT_SIDEWALK, 1.0);
        // Rubber dock bumpers
        for bx in [-dock_w * 0.36, dock_w * 0.36] {
            b.push_box(Vec3::new(bx - 0.14, 0.82, -hd - 1.92), Vec3::new(bx + 0.14, 1.12, -hd - 1.80), MAT_FRAME_METAL, 0.4);
        }
    } else {
        // Rear galvanized steel service door + concrete stoop + bulkhead lamp
        let dcx = (hw - 2.4).max(0.8);
        let dx0 = dcx - 0.52;
        let dx1 = dcx + 0.52;
        b.push_box(Vec3::new(dx0 - 0.20, 0.0, -hd - 0.78), Vec3::new(dx1 + 0.20, 0.16, -hd), MAT_SIDEWALK, 1.0);
        b.push_box(Vec3::new(dx0 - 0.08, 0.16, -hd - 0.08), Vec3::new(dx1 + 0.08, 2.30, -hd), MAT_FRAME_METAL, 0.5);
        b.push_box(Vec3::new(dx0, 0.18, -hd - 0.11), Vec3::new(dx1, 2.22, -hd - 0.08), MAT_HVAC_METAL, 0.6);
        // Service door lever handle
        b.push_box(Vec3::new(dx0 + 0.10, 1.05, -hd - 0.17), Vec3::new(dx0 + 0.22, 1.11, -hd - 0.11), MAT_FRAME_METAL, 0.3);
        // Bulkhead utility lamp above rear door
        b.push_box(Vec3::new(dcx - 0.14, 2.48, -hd - 0.16), Vec3::new(dcx + 0.14, 2.66, -hd), MAT_FRAME_METAL, 0.3);
        b.push_box(Vec3::new(dcx - 0.09, 2.51, -hd - 0.22), Vec3::new(dcx + 0.09, 2.63, -hd - 0.16), MAT_INTERIOR, 0.3);

        // Ground-level AC condenser cabinet on concrete pad (abutting rear wall cleanly!)
        let ac_x = (-hw + 1.8).min(-0.6);
        b.push_box(Vec3::new(ac_x - 0.52, 0.0, -hd - 0.72), Vec3::new(ac_x + 0.52, 0.10, -hd), MAT_SIDEWALK, 1.92);
        b.push_box(Vec3::new(ac_x - 0.44, 0.10, -hd - 0.64), Vec3::new(ac_x + 0.44, 0.88, -hd - 0.14), MAT_HVAC_METAL, 0.5);
        b.push_box(Vec3::new(ac_x - 0.32, 0.88, -hd - 0.54), Vec3::new(ac_x + 0.32, 0.93, -hd - 0.24), MAT_FRAME_METAL, 0.4);
    }

    // Rear wall-mounted utility exhaust vents + vertical conduit
    b.push_box(Vec3::new(hw - 0.95, 0.0, -hd - 0.09), Vec3::new(hw - 0.86, top_y - 0.30, -hd), MAT_FRAME_METAL, 0.4);
    b.push_box(Vec3::new(-0.35, 3.10, -hd - 0.10), Vec3::new(0.35, 3.55, -hd), MAT_HVAC_METAL, 0.5);

    if s.has_fire_escape && plan.floors.len() >= 2 {
        for floor in &plan.floors[1..] {
            let ly = floor.y_bottom;
            let fx0 = -hw + 1.0;
            let fx1 = -hw + 3.4;
            let fz = -hd - 1.05;
            // Landing deck
            b.push_box(Vec3::new(fx0, ly - 0.12, fz), Vec3::new(fx1, ly, -hd), MAT_FRAME_METAL, 0.5);
            // Perimeter guardrail posts + top rail
            for px in [fx0, fx0 + 0.8, fx0 + 1.6, fx1 - 0.05] {
                b.push_box(Vec3::new(px, ly, fz), Vec3::new(px + 0.05, ly + 1.02, fz + 0.05), MAT_FRAME_METAL, 0.4);
            }
            b.push_box(Vec3::new(fx0, ly + 0.98, fz), Vec3::new(fx1, ly + 1.04, fz + 0.06), MAT_FRAME_METAL, 0.4);
            b.push_box(Vec3::new(fx0, ly + 0.98, fz + 0.06), Vec3::new(fx0 + 0.06, ly + 1.04, -hd), MAT_FRAME_METAL, 0.4);
            b.push_box(Vec3::new(fx1 - 0.06, ly + 0.98, fz + 0.06), Vec3::new(fx1, ly + 1.04, -hd), MAT_FRAME_METAL, 0.4);
            // Support brackets anchored into rear wall
            b.push_box(Vec3::new(fx0 + 0.10, ly - 0.65, -hd - 0.12), Vec3::new(fx0 + 0.22, ly - 0.12, -hd), MAT_FRAME_METAL, 0.4);
            b.push_box(Vec3::new(fx1 - 0.22, ly - 0.65, -hd - 0.12), Vec3::new(fx1 - 0.10, ly - 0.12, -hd), MAT_FRAME_METAL, 0.4);
        }
    }

    b.finish(true)
}
