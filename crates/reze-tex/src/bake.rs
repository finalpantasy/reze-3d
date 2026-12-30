use crate::composite::{
    add_normal_slope, apply_decals, sanitize_f32, sanitize_rgb, CompositeSurface,
};
use crate::noise::{ensure_metal_srgb_luminance, tile_aniso_fbm, tile_fbm};
use crate::recipes::{try_generate_raw_maps, RawMaps};
use reze_types::{
    DecalSpec, GeneratedTextureMaps, MeshData, RezeError, RezeResult, TextureRecipe,
};
use reze_types::spent::{on, Work};
use sha2::{Digest, Sha256};
use rayon::prelude::*;
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Default)]
pub(crate) struct FastBakeHasher(u64);

impl Hasher for FastBakeHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0 ^ 0x517cc1b727220a95;
        for chunk in bytes.chunks_exact(8) {
            let v = u64::from_le_bytes(chunk.try_into().unwrap());
            h = (h ^ v).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
        for &b in bytes.chunks_exact(8).remainder() {
            h = (h ^ b as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        }
        self.0 = h ^ (h >> 32);
    }
}

type FastWeldMap = HashMap<[i64; 3], usize, BuildHasherDefault<FastBakeHasher>>;

#[derive(Debug, Clone)]
pub struct MeshBakeOptions {
    pub base_recipe: TextureRecipe,
    pub size: u32,
    pub edge_wear: f32,
    pub cavity_ao: f32,
    pub height_weathering: f32,
    pub ground_y: Option<f32>,
    pub decals: Vec<DecalSpec>,
    pub seed: u64,
    pub mud_color: [f32; 3],
}

impl Default for MeshBakeOptions {
    fn default() -> Self {
        Self {
            base_recipe: TextureRecipe::WeatheredPaint {
                base_color: [0.68, 0.70, 0.66],
                panel_grid: [4, 4],
                rivet_spacing: 16,
                edge_wear: 0.20,
                seed: 1,
            },
            size: 512,
            edge_wear: 0.45,
            cavity_ao: 0.55,
            height_weathering: 0.35,
            ground_y: None,
            decals: Vec::new(),
            seed: 1,
            mud_color: [0.34, 0.28, 0.21],
        }
    }
}

#[inline]
fn v_sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn v_add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
fn v_scale(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}

#[inline]
fn v_dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn v_cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn v_len(a: [f32; 3]) -> f32 {
    v_dot(a, a).sqrt()
}

#[inline]
fn v_norm(a: [f32; 3]) -> [f32; 3] {
    let l = v_len(a);
    if l > 1e-8 {
        [a[0] / l, a[1] / l, a[2] / l]
    } else {
        [0.0, 1.0, 0.0]
    }
}

#[inline]
fn dist_point_to_segment_3d(p: [f32; 3], a: [f32; 3], b: [f32; 3]) -> f32 {
    let ab = v_sub(b, a);
    let len_sq = v_dot(ab, ab);
    if len_sq <= 1e-14 {
        return v_len(v_sub(p, a));
    }
    let t = (v_dot(v_sub(p, a), ab) / len_sq).clamp(0.0, 1.0);
    let proj = v_add(a, v_scale(ab, t));
    v_len(v_sub(p, proj))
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

/// What the model says about one pixel of its texture.
#[derive(Clone, Copy)]
struct Texel {
    covered: bool,
    pos_y: f32,
    convex: f32,
    concave: f32,
    ao3d: f32,
}

#[derive(Clone, Copy)]
struct BvhTri {
    p0: [f32; 3],
    e1: [f32; 3],
    e2: [f32; 3],
    w: [u32; 3],
}

#[derive(Clone, Copy)]
struct TriBvhEntry {
    tri_idx: usize,
    bmin: [f32; 3],
    bmax: [f32; 3],
    centroid: [f32; 3],
}

enum BvhKind {
    Leaf { start: usize, count: usize },
    Interior { left: usize, right: usize },
}

struct BvhNode {
    bmin: [f32; 3],
    bmax: [f32; 3],
    kind: BvhKind,
}

struct TriBvh {
    nodes: Vec<BvhNode>,
    tris: Vec<BvhTri>,
}

impl TriBvh {
    fn build(mesh: &MeshData, weld_id: &[usize], valid_tri: &[bool]) -> Self {
        let mut entries = Vec::with_capacity(mesh.indices.len());
        for (ti, tri) in mesh.indices.iter().enumerate() {
            if !valid_tri[ti] {
                continue;
            }
            let p0 = mesh.positions[tri[0] as usize];
            let p1 = mesh.positions[tri[1] as usize];
            let p2 = mesh.positions[tri[2] as usize];
            let bmin = [
                p0[0].min(p1[0]).min(p2[0]),
                p0[1].min(p1[1]).min(p2[1]),
                p0[2].min(p1[2]).min(p2[2]),
            ];
            let bmax = [
                p0[0].max(p1[0]).max(p2[0]),
                p0[1].max(p1[1]).max(p2[1]),
                p0[2].max(p1[2]).max(p2[2]),
            ];
            let centroid = [
                (p0[0] + p1[0] + p2[0]) / 3.0,
                (p0[1] + p1[1] + p2[1]) / 3.0,
                (p0[2] + p1[2] + p2[2]) / 3.0,
            ];
            entries.push(TriBvhEntry {
                tri_idx: ti,
                bmin,
                bmax,
                centroid,
            });
        }
        let mut nodes = Vec::with_capacity(entries.len().max(1) * 2);
        if !entries.is_empty() {
            let len = entries.len();
            Self::build_node(&mut nodes, &mut entries, 0, len);
        }
        let mut tris = Vec::with_capacity(entries.len());
        for e in &entries {
            let tri = mesh.indices[e.tri_idx];
            let i0 = tri[0] as usize;
            let i1 = tri[1] as usize;
            let i2 = tri[2] as usize;
            let p0 = mesh.positions[i0];
            let p1 = mesh.positions[i1];
            let p2 = mesh.positions[i2];
            tris.push(BvhTri {
                p0,
                e1: v_sub(p1, p0),
                e2: v_sub(p2, p0),
                w: [weld_id[i0] as u32, weld_id[i1] as u32, weld_id[i2] as u32],
            });
        }
        Self { nodes, tris }
    }

    fn build_node(
        nodes: &mut Vec<BvhNode>,
        entries: &mut [TriBvhEntry],
        start: usize,
        end: usize,
    ) -> usize {
        let mut bmin = [f32::INFINITY; 3];
        let mut bmax = [f32::NEG_INFINITY; 3];
        let mut cmin = [f32::INFINITY; 3];
        let mut cmax = [f32::NEG_INFINITY; 3];
        for e in &entries[start..end] {
            for k in 0..3 {
                bmin[k] = bmin[k].min(e.bmin[k]);
                bmax[k] = bmax[k].max(e.bmax[k]);
                cmin[k] = cmin[k].min(e.centroid[k]);
                cmax[k] = cmax[k].max(e.centroid[k]);
            }
        }
        let count = end - start;
        let idx = nodes.len();
        if count <= 6 {
            nodes.push(BvhNode {
                bmin,
                bmax,
                kind: BvhKind::Leaf { start, count },
            });
            return idx;
        }
        let ext = [cmax[0] - cmin[0], cmax[1] - cmin[1], cmax[2] - cmin[2]];
        let axis = if ext[0] >= ext[1] && ext[0] >= ext[2] {
            0
        } else if ext[1] >= ext[2] {
            1
        } else {
            2
        };
        if ext[axis] <= 1e-9 {
            nodes.push(BvhNode {
                bmin,
                bmax,
                kind: BvhKind::Leaf { start, count },
            });
            return idx;
        }
        let mid = start + count / 2;
        entries[start..end].select_nth_unstable_by(mid - start, |a, b| {
            a.centroid[axis]
                .partial_cmp(&b.centroid[axis])
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        nodes.push(BvhNode {
            bmin,
            bmax,
            kind: BvhKind::Leaf { start: 0, count: 0 },
        });
        let left = Self::build_node(nodes, entries, start, mid);
        let right = Self::build_node(nodes, entries, mid, end);
        nodes[idx].kind = BvhKind::Interior { left, right };
        idx
    }

    #[inline]
    fn ray_aabb_tmin(
        orig_inv: [f32; 3],
        inv_dir: [f32; 3],
        bmin: [f32; 3],
        bmax: [f32; 3],
        t_max: f32,
    ) -> Option<f32> {
        let mut tmin = 0.0f32;
        let mut tmax = t_max;
        for k in 0..3 {
            let t1 = bmin[k] * inv_dir[k] - orig_inv[k];
            let t2 = bmax[k] * inv_dir[k] - orig_inv[k];
            tmin = tmin.max(t1.min(t2));
            tmax = tmax.min(t1.max(t2));
            if tmax < tmin {
                return None;
            }
        }
        Some(tmin)
    }

    fn closest_hit(
        &self,
        skip_weld: u32,
        orig: [f32; 3],
        dir: [f32; 3],
        t_min: f32,
        t_max: f32,
    ) -> Option<f32> {
        if self.nodes.is_empty() {
            return None;
        }
        let inv_dir = [
            if dir[0].abs() > 1e-12 { 1.0 / dir[0] } else { 1e12 },
            if dir[1].abs() > 1e-12 { 1.0 / dir[1] } else { 1e12 },
            if dir[2].abs() > 1e-12 { 1.0 / dir[2] } else { 1e12 },
        ];
        let orig_inv = [
            orig[0] * inv_dir[0],
            orig[1] * inv_dir[1],
            orig[2] * inv_dir[2],
        ];
        let Some(_) = Self::ray_aabb_tmin(
            orig_inv,
            inv_dir,
            self.nodes[0].bmin,
            self.nodes[0].bmax,
            t_max,
        ) else {
            return None;
        };
        let mut best_t = t_max;
        let mut hit = false;
        let mut stack = [(0usize, 0.0f32); 64];
        stack[0] = (0, 0.0);
        let mut sp = 1usize;
        while sp > 0 {
            sp -= 1;
            let (node_idx, box_t) = stack[sp];
            if box_t >= best_t {
                continue;
            }
            let node = &self.nodes[node_idx];
            match node.kind {
                BvhKind::Leaf { start, count } => {
                    for tri in &self.tris[start..start + count] {
                        if tri.w[0] == skip_weld || tri.w[1] == skip_weld || tri.w[2] == skip_weld {
                            continue;
                        }
                        let h = v_cross(dir, tri.e2);
                        let a = v_dot(tri.e1, h);
                        if a.abs() < 1e-9 {
                            continue;
                        }
                        let f = 1.0 / a;
                        let s = v_sub(orig, tri.p0);
                        let u = f * v_dot(s, h);
                        if !(0.0..=1.0).contains(&u) {
                            continue;
                        }
                        let q = v_cross(s, tri.e1);
                        let v = f * v_dot(dir, q);
                        if v < 0.0 || u + v > 1.0 {
                            continue;
                        }
                        let t = f * v_dot(tri.e2, q);
                        if t > t_min && t < best_t {
                            best_t = t;
                            hit = true;
                        }
                    }
                }
                BvhKind::Interior { left, right } => {
                    let nl = &self.nodes[left];
                    let nr = &self.nodes[right];
                    let tl = Self::ray_aabb_tmin(orig_inv, inv_dir, nl.bmin, nl.bmax, best_t);
                    let tr = Self::ray_aabb_tmin(orig_inv, inv_dir, nr.bmin, nr.bmax, best_t);
                    match (tl, tr) {
                        (Some(dl), Some(dr)) if sp + 2 <= stack.len() => {
                            if dl <= dr {
                                stack[sp] = (right, dr);
                                stack[sp + 1] = (left, dl);
                            } else {
                                stack[sp] = (left, dl);
                                stack[sp + 1] = (right, dr);
                            }
                            sp += 2;
                        }
                        (Some(dl), None) if sp < stack.len() => {
                            stack[sp] = (left, dl);
                            sp += 1;
                        }
                        (None, Some(dr)) if sp < stack.len() => {
                            stack[sp] = (right, dr);
                            sp += 1;
                        }
                        _ => {}
                    }
                }
            }
        }
        if hit { Some(best_t) } else { None }
    }
}

/// The Vulkan baker and the bake key follow the CPU finish rule. A plain paint
/// or lacquer coat preserves the underlying relief, even in an empty finish.
pub fn level_coat(base: &TextureRecipe, look: Option<&TextureRecipe>) -> bool {
    let plain = match look {
        Some(TextureRecipe::Finish { base, layers, marks, .. }) if layers.is_empty() && marks.is_empty() => {
            Some(base.as_ref())
        }
        other => other,
    };
    matches!(base, TextureRecipe::Mat { name, .. } if name == "lacquer")
        && matches!(plain, Some(TextureRecipe::Mat { name, .. }) if name == "paint" || name == "lacquer")
}

fn uses_level_coat(recipe: &TextureRecipe) -> bool {
    let TextureRecipe::Finish { base, layers, .. } = recipe else { return false };
    layers.iter().filter_map(|l| l.coat.as_deref()).any(|coat| {
        let look = coat.look.as_deref();
        level_coat(base, look) || look.is_some_and(uses_level_coat)
    })
}

pub fn bake_mesh_content_hash(mesh: &MeshData, opts: &MeshBakeOptions) -> RezeResult<String> {
    let mut h = Sha256::new();
    h.update(opts.size.to_le_bytes());
    let composite_key = TextureRecipe::Composite {
        base: Box::new(opts.base_recipe.clone()),
        decals: opts.decals.clone(),
        weathering: None,
    };
    h.update(composite_key.canonical_bytes());
    crate::hash_pictures(&opts.base_recipe, &mut h)?;
    h.update(opts.edge_wear.to_bits().to_le_bytes());
    // Embedded historical bakes can coexist with new maps keyed by this digest.
    if crate::finish::changed_wear(&opts.base_recipe) {
        h.update(b"steel-chips-v1");
    }
    if crate::finish::rust_runs(&opts.base_recipe) {
        h.update(b"anchored-rust-v1");
    }
    h.update(opts.cavity_ao.to_bits().to_le_bytes());
    h.update(opts.height_weathering.to_bits().to_le_bytes());
    match opts.ground_y {
        None => h.update([0]),
        Some(gy) => {
            h.update([1]);
            h.update(gy.to_bits().to_le_bytes());
        }
    }
    h.update(opts.seed.to_le_bytes());
    // Historical GPU bakes blended paint grain over the relief beneath it.
    if uses_level_coat(&opts.base_recipe) {
        h.update(b"lacquer-level-v1");
    }
    for c in opts.mud_color {
        h.update(c.to_bits().to_le_bytes());
    }
    h.update((mesh.positions.len() as u32).to_le_bytes());
    for p in &mesh.positions {
        for v in p {
            h.update(v.to_bits().to_le_bytes());
        }
    }
    for n in &mesh.normals {
        for v in n {
            h.update(v.to_bits().to_le_bytes());
        }
    }
    for uv in &mesh.uvs {
        for v in uv {
            h.update(v.to_bits().to_le_bytes());
        }
    }
    h.update((mesh.indices.len() as u32).to_le_bytes());
    for tri in &mesh.indices {
        for idx in tri {
            h.update(idx.to_le_bytes());
        }
    }
    crate::hash_woven_relief(&mut h, opts.size, &opts.base_recipe);
    Ok(format!("{:x}", h.finalize()))
}

pub fn bake_mesh_raw_maps(mesh: &MeshData, opts: &MeshBakeOptions) -> RezeResult<RawMaps> {
    raw_maps(mesh, opts, None)
}

fn raw_maps(mesh: &MeshData, opts: &MeshBakeOptions, cache: Option<&dyn crate::PaintCache>) -> RezeResult<RawMaps> {
    if opts.base_recipe.contains_card_atlas(){return Err(RezeError::texture("card atlas cannot be a mesh bake base: RGB-only bake loses alpha"));}
    if !crate::valid_texture_size(opts.size) {
        return Err(RezeError::texture(format!(
            "bake size {} must be a power of two in [64, {}]",
            opts.size, crate::MAX_TEXTURE_SIZE
        )));
    }
    mesh.validate()?;
    if mesh.positions.is_empty() || mesh.indices.is_empty() {
        return Err(RezeError::texture("cannot bake textures for empty mesh"));
    }
    if matches!(opts.base_recipe, TextureRecipe::Finish { .. }) {
        return crate::finish::bake(mesh, opts.size, &opts.base_recipe, opts.seed, cache);
    }

    let (bmin, bmax) = mesh.bounds();
    let diag = v_len(v_sub(bmax, bmin)).max(1e-4);
    let min_y = bmin[1];
    let max_y = bmax[1];
    let gy = sanitize_f32(opts.ground_y.unwrap_or(min_y), min_y, -1e4, 1e4);

    // 1. Spatial position welding so split-normal hard edges & UV seams share geometry
    let eps = (diag * 1e-4).max(1e-6);
    let inv_eps = 1.0 / eps;
    let v_count = mesh.positions.len();
    let mut weld_id = vec![0usize; v_count];
    let mut weld_map: FastWeldMap =
        FastWeldMap::with_capacity_and_hasher(v_count, Default::default());
    let mut w_pos_sum: Vec<[f32; 3]> = Vec::new();
    let mut w_nrm_sum: Vec<[f32; 3]> = Vec::new();
    let mut w_cnt: Vec<u32> = Vec::new();

    for vi in 0..v_count {
        let p = mesh.positions[vi];
        let key = [
            (p[0] * inv_eps).round() as i64,
            (p[1] * inv_eps).round() as i64,
            (p[2] * inv_eps).round() as i64,
        ];
        let wid = if let Some(&id) = weld_map.get(&key) {
            id
        } else {
            let id = w_pos_sum.len();
            weld_map.insert(key, id);
            w_pos_sum.push([0.0; 3]);
            w_nrm_sum.push([0.0; 3]);
            w_cnt.push(0);
            id
        };
        weld_id[vi] = wid;
        w_pos_sum[wid] = v_add(w_pos_sum[wid], p);
        w_nrm_sum[wid] = v_add(w_nrm_sum[wid], mesh.normals[vi]);
        w_cnt[wid] += 1;
    }

    let w_count = w_pos_sum.len();
    let mut w_pos = vec![[0.0f32; 3]; w_count];
    let mut w_nrm = vec![[0.0f32; 3]; w_count];
    for wi in 0..w_count {
        let c = w_cnt[wi].max(1) as f32;
        w_pos[wi] = v_scale(w_pos_sum[wi], 1.0 / c);
        w_nrm[wi] = v_norm(w_nrm_sum[wi]);
    }

    // 2. Per-triangle normals & welded-edge dihedral curvature via flat sorted edge table (zero HashMap/Vec churn)
    #[derive(Clone, Copy)]
    struct EdgeFace {
        key: u64,
        tri: u32,
        slot: u8,
        opp: [f32; 3],
    }

    let t_count = mesh.indices.len();
    let mut tri_nrm = vec![[0.0f32, 1.0, 0.0]; t_count];
    let mut valid_tri = vec![false; t_count];
    let mut edge_faces: Vec<EdgeFace> = Vec::with_capacity(t_count * 3);

    for (ti, tri) in mesh.indices.iter().enumerate() {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        let p0 = mesh.positions[i0];
        let p1 = mesh.positions[i1];
        let p2 = mesh.positions[i2];
        let cross = v_cross(v_sub(p1, p0), v_sub(p2, p0));
        let area2 = v_len(cross);
        if area2 <= 1e-12 {
            continue;
        }
        valid_tri[ti] = true;
        tri_nrm[ti] = v_scale(cross, 1.0 / area2);

        let verts = [(i0, i1, i2), (i1, i2, i0), (i2, i0, i1)];
        for (slot, (va, vb, vc)) in verts.into_iter().enumerate() {
            let wa = weld_id[va];
            let wb = weld_id[vb];
            if wa == wb {
                continue;
            }
            let (lo, hi) = if wa < wb { (wa, wb) } else { (wb, wa) };
            let key = ((lo as u64) << 32) | (hi as u64);
            edge_faces.push(EdgeFace {
                key,
                tri: ti as u32,
                slot: slot as u8,
                opp: mesh.positions[vc],
            });
        }
    }

    edge_faces.sort_unstable_by(|a, b| a.key.cmp(&b.key).then_with(|| a.tri.cmp(&b.tri)));

    let mut tri_edge_convex = vec![[0.0f32; 3]; t_count];
    let mut tri_edge_concave = vec![[0.0f32; 3]; t_count];
    let mut w_convex = vec![0.0f32; w_count];
    let mut w_concave = vec![0.0f32; w_count];
    let mut w_neighbors: Vec<Vec<(usize, f32)>> = vec![Vec::new(); w_count];

    let mut ei = 0usize;
    while ei < edge_faces.len() {
        let key = edge_faces[ei].key;
        let mut ej = ei + 1;
        while ej < edge_faces.len() && edge_faces[ej].key == key {
            ej += 1;
        }
        let wa = (key >> 32) as usize;
        let wb = (key & 0xFFFF_FFFF) as usize;
        let e_len = v_len(v_sub(w_pos[wb], w_pos[wa])).max(1e-6);
        w_neighbors[wa].push((wb, e_len));
        w_neighbors[wb].push((wa, e_len));

        let faces = &edge_faces[ei..ej];
        if faces.len() >= 2 {
            let mid = v_scale(v_add(w_pos[wa], w_pos[wb]), 0.5);
            for a in 0..faces.len() {
                let fa = faces[a];
                let ta = fa.tri as usize;
                let slot_a = fa.slot as usize;
                let na = tri_nrm[ta];
                for fb in &faces[(a + 1)..] {
                    let tb = fb.tri as usize;
                    let slot_b = fb.slot as usize;
                    let nb = tri_nrm[tb];
                    let dot_n = v_dot(na, nb).clamp(-1.0, 1.0);
                    let angle = dot_n.acos();
                    if angle < 0.08 {
                        continue;
                    }
                    let strength = (angle / std::f32::consts::FRAC_PI_2).clamp(0.0, 1.5);
                    let sign_a = v_dot(na, v_sub(fb.opp, mid));
                    let sign_b = v_dot(nb, v_sub(fa.opp, mid));

                    if sign_a < -1e-6 || sign_b < -1e-6 {
                        tri_edge_convex[ta][slot_a] = tri_edge_convex[ta][slot_a].max(strength);
                        tri_edge_convex[tb][slot_b] = tri_edge_convex[tb][slot_b].max(strength);
                        w_convex[wa] = w_convex[wa].max(strength);
                        w_convex[wb] = w_convex[wb].max(strength);
                    } else if sign_a > 1e-6 || sign_b > 1e-6 {
                        tri_edge_concave[ta][slot_a] = tri_edge_concave[ta][slot_a].max(strength);
                        tri_edge_concave[tb][slot_b] = tri_edge_concave[tb][slot_b].max(strength);
                        w_concave[wa] = w_concave[wa].max(strength);
                        w_concave[wb] = w_concave[wb].max(strength);
                    }
                }
            }
        }
        ei = ej;
    }

    // Multi-scale curvature smoothing across 1-ring / 2-ring welded neighbors
    let diff_scale = (diag * 0.05).max(1e-4);
    let mut w_convex_smooth = w_convex.clone();
    let mut w_concave_smooth = w_concave.clone();
    for _pass in 0..2 {
        let prev_cv = w_convex_smooth.clone();
        let prev_cc = w_concave_smooth.clone();
        for wi in 0..w_count {
            if w_neighbors[wi].is_empty() {
                continue;
            }
            let mut sum_cv = prev_cv[wi];
            let mut sum_cc = prev_cc[wi];
            let mut w_sum = 1.0f32;
            for &(nb, d) in &w_neighbors[wi] {
                let wt = (-d / diff_scale).exp() * 0.45;
                sum_cv += prev_cv[nb] * wt;
                sum_cc += prev_cc[nb] * wt;
                w_sum += wt;
            }
            w_convex_smooth[wi] = w_convex[wi].max(sum_cv / w_sum);
            w_concave_smooth[wi] = w_concave[wi].max(sum_cc / w_sum);
        }
    }

    // 3. 3D Hemisphere Cavity AO via BVH
    let bvh = TriBvh::build(mesh, &weld_id, &valid_tri);
    let ao_radius = (diag * 0.24).max(1e-3);
    let ray_orig_eps = (diag * 1.5e-3).max(1e-5);
    let ray_t_min = (diag * 1.0e-3).max(1e-5);

    const N_RAYS: usize = 12;
    let golden_angle = std::f32::consts::PI * (3.0 - 5.0f32.sqrt());
    let mut hemi_dirs = [[0.0f32; 3]; N_RAYS];
    for (ri, dir) in hemi_dirs.iter_mut().enumerate() {
        let u = (ri as f32 + 0.5) / N_RAYS as f32;
        let z = (0.24 + 0.72 * u).clamp(0.22, 0.98);
        let r = (1.0 - z * z).max(0.0).sqrt();
        let phi = ri as f32 * golden_angle;
        *dir = [r * phi.cos(), r * phi.sin(), z];
    }

    let cavity = |wi: usize| {
        let n = w_nrm[wi];
        let up = if n[1].abs() < 0.9 {
            [0.0, 1.0, 0.0]
        } else {
            [1.0, 0.0, 0.0]
        };
        let t_ax = v_norm(v_cross(up, n));
        let b_ax = v_cross(n, t_ax);
        let orig = v_add(w_pos[wi], v_scale(n, ray_orig_eps));

        let mut occ_sum = 0.0f32;
        for hd in &hemi_dirs {
            let dir = v_norm(v_add(
                v_add(v_scale(t_ax, hd[0]), v_scale(b_ax, hd[1])),
                v_scale(n, hd[2]),
            ));
            if let Some(hit_t) = bvh.closest_hit(wi as u32, orig, dir, ray_t_min, ao_radius) {
                occ_sum += 1.0 - (hit_t / ao_radius).clamp(0.0, 1.0);
            }
        }
        let ray_ao = 1.0 - (occ_sum / N_RAYS as f32 * 0.92).clamp(0.0, 0.90);
        let crease_dark = (w_concave_smooth[wi] * 0.35).clamp(0.0, 0.55);
        (ray_ao * (1.0 - crease_dark)).clamp(0.16, 1.0)
    };
    let w_ao: Vec<f32> = (0..w_count).into_par_iter().with_min_len(64).map(cavity).collect();

    // 4. Rasterize onto [0, 1]^2 UV layout with exact 3D edge proximity
    let s = opts.size as usize;
    let n_px = s * s;
    let empty = Texel { covered: false, pos_y: 0.0, convex: 0.0, concave: 0.0, ao3d: 1.0 };
    let mut texels = vec![empty; n_px];

    let edge_band_m = (diag * 0.042).clamp(0.005, 0.070);
    let crease_band_m = (diag * 0.036).clamp(0.004, 0.060);

    // Each band of rows goes through all triangles in order, so overlaps resolve the same way.
    let draw = |ti: usize, tri: &[u32; 3], y0: usize, band: &mut [Texel]| {
        if !valid_tri[ti] {
            return;
        }
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;

        let mut uv0 = mesh.uvs[i0];
        let mut uv1 = mesh.uvs[i1];
        let mut uv2 = mesh.uvs[i2];

        // Shift integer UV tile if whole triangle lies outside [0, 1]^2
        let u_min_raw = uv0[0].min(uv1[0]).min(uv2[0]);
        let u_max_raw = uv0[0].max(uv1[0]).max(uv2[0]);
        let v_min_raw = uv0[1].min(uv1[1]).min(uv2[1]);
        let v_max_raw = uv0[1].max(uv1[1]).max(uv2[1]);
        if u_max_raw <= 0.0 || u_min_raw >= 1.0 {
            let shift = (0.5 * (u_min_raw + u_max_raw)).floor();
            uv0[0] -= shift;
            uv1[0] -= shift;
            uv2[0] -= shift;
        }
        if v_max_raw <= 0.0 || v_min_raw >= 1.0 {
            let shift = (0.5 * (v_min_raw + v_max_raw)).floor();
            uv0[1] -= shift;
            uv1[1] -= shift;
            uv2[1] -= shift;
        }

        let sx0 = uv0[0] * s as f32;
        let sy0 = uv0[1] * s as f32;
        let sx1 = uv1[0] * s as f32;
        let sy1 = uv1[1] * s as f32;
        let sx2 = uv2[0] * s as f32;
        let sy2 = uv2[1] * s as f32;

        let denom = (sy1 - sy2) * (sx0 - sx2) + (sx2 - sx1) * (sy0 - sy2);
        if denom.abs() < 1e-8 {
            return;
        }
        let inv_denom = 1.0 / denom;

        let x_lo = sx0.min(sx1).min(sx2).floor().max(0.0) as usize;
        let x_hi = (sx0.max(sx1).max(sx2).ceil() as isize).clamp(0, s as isize - 1) as usize;
        let y_lo = (sy0.min(sy1).min(sy2).floor().max(0.0) as usize).max(y0);
        let y_hi = (sy0.max(sy1).max(sy2).ceil() as isize)
            .clamp(0, (y0 + band.len() / s) as isize - 1) as usize;
        if x_lo > x_hi || y_lo > y_hi {
            return;
        }

        let p0 = mesh.positions[i0];
        let p1 = mesh.positions[i1];
        let p2 = mesh.positions[i2];
        let w0 = weld_id[i0];
        let w1 = weld_id[i1];
        let w2 = weld_id[i2];

        let ec = tri_edge_convex[ti];
        let ecc = tri_edge_concave[ti];
        let vc = [w_convex_smooth[w0], w_convex_smooth[w1], w_convex_smooth[w2]];
        let ao_v = [w_ao[w0], w_ao[w1], w_ao[w2]];
        let any_edge = ec[0] > 0.0 || ec[1] > 0.0 || ec[2] > 0.0
            || ecc[0] > 0.0 || ecc[1] > 0.0 || ecc[2] > 0.0;
        let any_vc = vc[0] > 0.15 || vc[1] > 0.15 || vc[2] > 0.15;
        let dx0_f = sy1 - sy2;
        let dx1_f = sy2 - sy0;
        let dy0_f = sx2 - sx1;
        let dy1_f = sx0 - sx2;
        let edge_pts = [(p0, p1), (p1, p2), (p2, p0)];
        let vert_pts = [p0, p1, p2];

        for y in y_lo..=y_hi {
            let py = y as f32 + 0.5;
            let c0_y = dy0_f * (py - sy2);
            let c1_y = dy1_f * (py - sy2);
            for x in x_lo..=x_hi {
                let px = x as f32 + 0.5;
                let b0 = (dx0_f * (px - sx2) + c0_y) * inv_denom;
                let b1 = (dx1_f * (px - sx2) + c1_y) * inv_denom;
                let b2 = 1.0 - b0 - b1;
                if b0 < -1e-3 || b1 < -1e-3 || b2 < -1e-3 {
                    continue;
                }
                let b0c = b0.clamp(0.0, 1.0);
                let b1c = b1.clamp(0.0, 1.0);
                let b2c = b2.clamp(0.0, 1.0);
                let bsum = (b0c + b1c + b2c).max(1e-6);
                let w_a = b0c / bsum;
                let w_b = b1c / bsum;
                let w_c = b2c / bsum;

                let pos3 = [
                    p0[0] * w_a + p1[0] * w_b + p2[0] * w_c,
                    p0[1] * w_a + p1[1] * w_b + p2[1] * w_c,
                    p0[2] * w_a + p1[2] * w_b + p2[2] * w_c,
                ];

                // Exact 3D edge proximity for convex wear & concave creases
                let mut conv_m = 0.0f32;
                let mut conc_m = 0.0f32;
                if any_edge {
                    for slot in 0..3 {
                        if ec[slot] > 0.0 || ecc[slot] > 0.0 {
                            let d_edge = dist_point_to_segment_3d(pos3, edge_pts[slot].0, edge_pts[slot].1);
                            if ec[slot] > 0.0 {
                                let m = smoothstep(edge_band_m, 0.0, d_edge) * ec[slot];
                                if m > conv_m {
                                    conv_m = m;
                                }
                            }
                            if ecc[slot] > 0.0 {
                                let m = smoothstep(crease_band_m, 0.0, d_edge) * ecc[slot];
                                if m > conc_m {
                                    conc_m = m;
                                }
                            }
                        }
                    }
                }
                // Also allow tight corner/bevel vertex curvature falloff near convex vertices
                if any_vc {
                    for k in 0..3 {
                        if vc[k] > 0.15 {
                            let d_v = v_len(v_sub(pos3, vert_pts[k]));
                            let m = smoothstep(edge_band_m * 0.9, 0.0, d_v) * vc[k];
                            if m > conv_m {
                                conv_m = m;
                            }
                        }
                    }
                }

                let ao_3d = (ao_v[0] * w_a + ao_v[1] * w_b + ao_v[2] * w_c)
                    * (1.0 - 0.42 * conc_m.clamp(0.0, 1.0));

                let now = Texel {
                    covered: true,
                    pos_y: pos3[1],
                    convex: conv_m.clamp(0.0, 1.2),
                    concave: conc_m.clamp(0.0, 1.2),
                    ao3d: ao_3d.clamp(0.15, 1.0),
                };
                let px = &mut band[(y - y0) * s + x];
                *px = if px.covered {
                    Texel {
                        covered: true,
                        pos_y: px.pos_y.min(now.pos_y),
                        convex: px.convex.max(now.convex),
                        concave: px.concave.max(now.concave),
                        ao3d: px.ao3d.min(now.ao3d),
                    }
                } else {
                    now
                };
            }
        }
    };
    const BAND: usize = 16;
    texels.par_chunks_mut(BAND * s).enumerate().for_each(|(bi, band)| {
        for (ti, tri) in mesh.indices.iter().enumerate() {
            draw(ti, tri, bi * BAND, band);
        }
    });

    // 5. Generate base surface & apply geometry-aware wear, cavity AO, height mud & decals
    let base_raw = try_generate_raw_maps(opts.size, &opts.base_recipe)?;
    let mut surf = CompositeSurface::from_raw_maps(opts.size, &base_raw);

    let ew_amt = sanitize_f32(opts.edge_wear, 0.45, 0.0, 1.0);
    let cao_amt = sanitize_f32(opts.cavity_ao, 0.55, 0.0, 1.0);
    let hw_amt = sanitize_f32(opts.height_weathering, 0.35, 0.0, 1.0);
    let mud_col = sanitize_rgb(opts.mud_color, [0.34, 0.28, 0.21]);
    let seed = opts.seed;
    let dust_band = ((max_y - gy) * 0.40).max(0.05);
    let bare_steel = ensure_metal_srgb_luminance([0.76, 0.78, 0.81], 0.22);
    let oil_col = [0.09f32, 0.085f32, 0.075f32];
    let px_uv = 1.0 / opts.size as f32;

    let rows = (surf.albedo.par_chunks_mut(s), surf.normal.par_chunks_mut(s))
        .into_par_iter()
        .zip((surf.ao.par_chunks_mut(s), surf.roughness.par_chunks_mut(s)))
        .zip((surf.metal.par_chunks_mut(s), texels.par_chunks(s)))
        .enumerate();
    rows.for_each(|(y, (((albedo, normal), (ao, roughness)), (metal, texels)))| {
        let v = (y as f32 + 0.5) * px_uv;
        for x in 0..s {
            let texel = texels[x];
            if !texel.covered {
                continue;
            }
            let u = (x as f32 + 0.5) * px_uv;

            // A. Ground-contact height weathering (dust/mud concentrated near ground_y)
            if hw_amt > 1e-4 {
                let h_above = (texel.pos_y - gy).max(0.0);
                if h_above < dust_band {
                    let grad = (1.0 - (h_above / dust_band).clamp(0.0, 1.0)).powf(1.5);
                    if grad * 1.5 * hw_amt > 0.02 {
                        let splatter = tile_fbm(u, v, 14, 3, seed ^ 0x606);
                        let mud_t =
                            (grad * (0.45 + 0.75 * splatter) * hw_amt * 1.25).clamp(0.0, 0.90);
                        if mud_t > 0.02 {
                            let fine_dust = tile_fbm(u, v, 48, 2, seed ^ 0x707);
                            let shade = 0.86 + 0.28 * fine_dust;
                            let m_rgb = [
                                (mud_col[0] * shade).clamp(0.05, 0.95),
                                (mud_col[1] * shade).clamp(0.05, 0.95),
                                (mud_col[2] * shade).clamp(0.05, 0.95),
                            ];
                            albedo[x] = lerp3(albedo[x], m_rgb, mud_t);
                            roughness[x] = lerp(
                                roughness[x],
                                (0.84 + 0.12 * (fine_dust - 0.5)).clamp(0.68, 0.96),
                                mud_t,
                            );
                            ao[x] = (ao[x] * (1.0 - 0.14 * mud_t)).clamp(0.24, 1.0);
                            if mud_t > 0.45 {
                                metal[x] = 0;
                            }
                            normal[x] = add_normal_slope(
                                normal[x],
                                (fine_dust - 0.5) * 0.28 * mud_t,
                                (splatter - 0.5) * 0.28 * mud_t,
                            );
                        }
                    }
                }
            }

            // B. 3D Cavity AO & crevice grime pooling
            if cao_amt > 1e-4 {
                let occ = (1.0 - texel.ao3d).max(texel.concave * 0.65).clamp(0.0, 1.0);
                let ao_mul = (1.0 - occ * cao_amt * 0.72).clamp(0.25, 1.0);
                ao[x] = (ao[x] * ao_mul).clamp(0.22, 1.0);

                if occ * cao_amt * 1.20 > 0.18 {
                    let grime_n = tile_fbm(u, v, 12, 3, seed ^ 0x404);
                    let grime_t = smoothstep(0.18, 0.65, occ * cao_amt * (0.65 + 0.55 * grime_n));
                    if grime_t > 0.02 {
                        albedo[x] = lerp3(albedo[x], oil_col, grime_t * 0.68);
                        roughness[x] = lerp(roughness[x], 0.78, grime_t * 0.60);
                        if grime_t > 0.55 {
                            metal[x] = 0;
                        }
                    }
                }
            }

            // C. Geometry Curvature Edge-Wear: bare steel ONLY on convex edges!
            if ew_amt > 1e-4 && texel.convex > 0.04 {
                let ew_scale = (0.45 + 0.75 * ew_amt) * texel.convex;
                if ew_scale * 1.25 > 0.24 {
                    let chip = tile_fbm(u, v, 28, 3, seed ^ 0x101);
                    let score = texel.convex * (0.55 + 0.70 * chip) * (0.45 + 0.75 * ew_amt);
                    let wear_t = smoothstep(0.24, 0.48, score);
                    if wear_t > 0.02 {
                        let scratch = tile_aniso_fbm(u, v, 6, 96, 2, seed ^ 0x303);
                        let s_grain = 0.92 + 0.16 * scratch;
                        let steel_rgb = [
                            (bare_steel[0] * s_grain).clamp(0.45, 1.0),
                            (bare_steel[1] * s_grain).clamp(0.45, 1.0),
                            (bare_steel[2] * s_grain).clamp(0.45, 1.0),
                        ];
                        albedo[x] = lerp3(albedo[x], steel_rgb, wear_t);
                        roughness[x] = lerp(
                            roughness[x],
                            (0.22 + 0.12 * (1.0 - scratch)).clamp(0.12, 0.40),
                            wear_t,
                        );
                        if wear_t > 0.5 {
                            metal[x] = 255;
                        }
                    }
                }
            }
        }
    });

    // 6. Composite SDF decals cleanly over baked maps
    if !opts.decals.is_empty() {
        apply_decals(&mut surf, &opts.decals, seed);
    }

    // 7. Wavefront BFS UV gutter dilation: visits only boundary pixels once (zero O(S^2) full-image passes/clones)
    let dilation_px = (opts.size / 64).clamp(4, 16);
    let mut valid: Vec<bool> = texels.iter().map(|t| t.covered).collect();
    let mut in_frontier = valid.clone();
    let mut frontier: Vec<usize> = Vec::with_capacity(s * 8);
    let si = s as isize;
    for y in 0..s {
        for x in 0..s {
            let idx = y * s + x;
            if !valid[idx] {
                continue;
            }
            for dy in -1isize..=1 {
                let ny = y as isize + dy;
                if ny < 0 || ny >= si {
                    continue;
                }
                for dx in -1isize..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let nx = x as isize + dx;
                    if nx < 0 || nx >= si {
                        continue;
                    }
                    let nidx = ny as usize * s + nx as usize;
                    if !in_frontier[nidx] {
                        in_frontier[nidx] = true;
                        frontier.push(nidx);
                    }
                }
            }
        }
    }

    let mut next_frontier: Vec<usize> = Vec::with_capacity(frontier.len());
    let mut filled: Vec<(usize, [f32; 3], [f32; 3], f32, f32, u8)> =
        Vec::with_capacity(frontier.len());

    for _ in 0..dilation_px {
        if frontier.is_empty() {
            break;
        }
        next_frontier.clear();
        filled.clear();

        for &idx in &frontier {
            let y = idx / s;
            let x = idx % s;
            let mut cnt = 0u32;
            let mut alb_s = [0.0f32; 3];
            let mut nrm_s = [0.0f32; 3];
            let mut ao_s = 0.0f32;
            let mut rg_s = 0.0f32;
            let mut m_cnt = 0u32;

            if x > 0 && x + 1 < s && y > 0 && y + 1 < s {
                let neighbors = [
                    idx - s - 1,
                    idx - s,
                    idx - s + 1,
                    idx - 1,
                    idx + 1,
                    idx + s - 1,
                    idx + s,
                    idx + s + 1,
                ];
                for nidx in neighbors {
                    if valid[nidx] {
                        cnt += 1;
                        let a = surf.albedo[nidx];
                        let n = surf.normal[nidx];
                        alb_s[0] += a[0];
                        alb_s[1] += a[1];
                        alb_s[2] += a[2];
                        nrm_s[0] += n[0];
                        nrm_s[1] += n[1];
                        nrm_s[2] += n[2];
                        ao_s += surf.ao[nidx];
                        rg_s += surf.roughness[nidx];
                        if surf.metal[nidx] > 127 {
                            m_cnt += 1;
                        }
                    } else if !in_frontier[nidx] {
                        in_frontier[nidx] = true;
                        next_frontier.push(nidx);
                    }
                }
            } else {
                for dy in -1isize..=1 {
                    let ny = y as isize + dy;
                    if ny < 0 || ny >= si {
                        continue;
                    }
                    for dx in -1isize..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let nx = x as isize + dx;
                        if nx < 0 || nx >= si {
                            continue;
                        }
                        let nidx = ny as usize * s + nx as usize;
                        if valid[nidx] {
                            cnt += 1;
                            let a = surf.albedo[nidx];
                            let n = surf.normal[nidx];
                            alb_s[0] += a[0];
                            alb_s[1] += a[1];
                            alb_s[2] += a[2];
                            nrm_s[0] += n[0];
                            nrm_s[1] += n[1];
                            nrm_s[2] += n[2];
                            ao_s += surf.ao[nidx];
                            rg_s += surf.roughness[nidx];
                            if surf.metal[nidx] > 127 {
                                m_cnt += 1;
                            }
                        } else if !in_frontier[nidx] {
                            in_frontier[nidx] = true;
                            next_frontier.push(nidx);
                        }
                    }
                }
            }

            if cnt > 0 {
                let fc = cnt as f32;
                filled.push((
                    idx,
                    [alb_s[0] / fc, alb_s[1] / fc, alb_s[2] / fc],
                    v_norm(nrm_s),
                    ao_s / fc,
                    rg_s / fc,
                    if m_cnt * 2 >= cnt { 255 } else { 0 },
                ));
            }
        }

        if filled.is_empty() {
            break;
        }
        for &(idx, alb, nrm, ao, rg, met) in &filled {
            valid[idx] = true;
            surf.albedo[idx] = alb;
            surf.normal[idx] = nrm;
            surf.ao[idx] = ao;
            surf.roughness[idx] = rg;
            surf.metal[idx] = met;
        }
        std::mem::swap(&mut frontier, &mut next_frontier);
    }

    Ok(surf.into_raw_maps(seed, 0.65))
}

pub fn bake_mesh_textures(
    mesh: &MeshData,
    opts: &MeshBakeOptions,
) -> RezeResult<GeneratedTextureMaps> {
    bake_with_paint_cache(mesh, opts, None)
}

/// Cache entries must be scoped to the mesh and the options from `paint_shape`.
pub fn bake_with_paint_cache(
    mesh: &MeshData,
    opts: &MeshBakeOptions,
    cache: Option<&dyn crate::PaintCache>,
) -> RezeResult<GeneratedTextureMaps> {
    let raw = match opts.base_recipe {
        // times its own steps
        TextureRecipe::Finish { .. } => raw_maps(mesh, opts, cache.filter(|_| crate::paint_shape(opts).is_some()))?,
        _ => on(Work::Bake, || bake_mesh_raw_maps(mesh, opts))?,
    };
    let content_hash = crate::with_extensions(bake_mesh_content_hash(mesh, opts)?, &opts.base_recipe);
    let stats = raw.stats.clone();
    let [albedo_png, normal_png, orm_png] = on(Work::Encode, || {
        if crate::scan::is_scan(&opts.base_recipe) {
            crate::scan::encode_baked(opts.size, &opts.base_recipe, &raw)
        } else {
            crate::encode_maps(opts.size, raw, false)
        }
    })?;
    Ok(GeneratedTextureMaps {
        size: opts.size,
        albedo_png,
        normal_png,
        orm_png,
        content_hash,
        stats,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_paint_on_lacquer_stays_level() {
        use serde_json::json;
        let mat = |name: &str| json!({"kind": "mat", "name": name, "repeat": 0.5});
        let lacquer = serde_json::from_value(mat("lacquer")).unwrap();
        let paint = serde_json::from_value(mat("paint")).unwrap();
        assert!(level_coat(&lacquer, Some(&paint)));
        assert!(level_coat(&lacquer, Some(&lacquer)));
        assert!(!level_coat(&paint, Some(&paint)));
        assert!(!level_coat(&lacquer, None));
        let level = |look| level_coat(&lacquer, Some(&serde_json::from_value(look).unwrap()));
        assert!(!level(mat("enamel_paint")));
        let finish = |layers, marks| json!({"kind": "finish", "base": mat("paint"), "layers": layers, "marks": marks});
        assert!(level(finish(json!([]), json!([]))));
        assert!(!level(finish(json!([{"kind": "rust"}]), json!([]))));
        assert!(!level(finish(json!([]), json!([{"text": "A", "size_m": 0.1}]))));
    }

    #[test]
    fn only_level_coats_refresh_historical_bake_keys() {
        use serde_json::json;
        let mat = |name: &str| json!({"kind": "mat", "name": name, "repeat": 0.5});
        let coated = |name: &str, look| json!({
            "kind": "finish", "base": mat(name),
            "layers": [{"kind": "coat", "coat": {"mask": "all", "look": look}}]
        });
        let key = |recipe| {
            let opts = MeshBakeOptions { base_recipe: serde_json::from_value(recipe).unwrap(), ..Default::default() };
            bake_mesh_content_hash(&MeshData::default(), &opts).unwrap()
        };
        // Digests from before the Vulkan normal correction, including a nested coat.
        let level = coated("lacquer", mat("paint"));
        assert_ne!(key(level.clone()), "bb8ccb133e9d9aff8fe828e63cee7486adb8ed3a09343b5a7b5eefb520564c27");
        assert_ne!(key(coated("paint", level)), "2b5aee81bc8666f8f0cfdf85a29ebec43425c6a1c69052f4291494eb5a26d2a3");
        assert_eq!(key(coated("paint", mat("paint"))), "0355f404d23fa4242dbb0c92ab20d2f9eaaf44e64c0c6ebb9b3a24cf8c990cbc");
    }

    #[test]
    fn baking_twice_gives_the_same_pixels() {
        // A closed fan with many edges meeting in one point, where the order of sums shows.
        let n = 40u32;
        let mut mesh = MeshData::default();
        let mut add = |p: [f32; 3]| {
            mesh.positions.push(p);
            mesh.normals.push(v_norm(p));
            mesh.uvs.push([p[0] * 0.45 + 0.5, p[2] * 0.45 + 0.5]);
        };
        add([0.0, 0.7, 0.0]);
        add([0.0, -0.3, 0.0]);
        for i in 0..n {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            add([a.cos(), (a * 5.0).sin() * 0.2, a.sin()]);
        }
        for i in 0..n {
            let (a, b) = (2 + i, 2 + (i + 1) % n);
            mesh.indices.push([0, b, a]);
            mesh.indices.push([1, a, b]);
        }
        let opts = MeshBakeOptions { size: 256, ..Default::default() };
        let first = bake_mesh_raw_maps(&mesh, &opts).unwrap();
        for _ in 0..4 {
            let again = bake_mesh_raw_maps(&mesh, &opts).unwrap();
            assert!(first.albedo_rgb == again.albedo_rgb);
            assert!(first.normal_rgb == again.normal_rgb);
            assert!(first.orm_rgb == again.orm_rgb);
        }
    }
}
