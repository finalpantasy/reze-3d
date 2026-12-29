//! Rays for cards without ray tracing cores: a compressed eight-way tree made here and walked by `rays.wgsl`.

use std::time::Duration;

use bytemuck::{Pod, Zeroable};
use glam_new::{Mat4, Vec3A, Vec4};
use obvhs::{aabb::Aabb, bvh2::reinsertion::ReinsertionOptimizer, cwbvh::{builder::build_cwbvh, bvh2_to_cwbvh::bvh2_to_cwbvh, node::CwBvhNode, CwBvh}, ploc::{PlocBuilder, SortPrecision}, splits::split_aabbs_precise, triangle::Triangle, BvhBuildParams};
use rayon::prelude::*;

use crate::Res;

/// How rays are followed.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Rays {
    /// By the card's ray tracing cores where it has them, else by our own tree.
    #[default]
    Auto,
    /// Only by ray tracing cores.
    Cores,
    /// By our own tree: one for each shape, and one over the places they stand.
    Tree,
    /// By our own tree: a single one over every triangle where it stands.
    Flat,
}

/// Places in a row of the pictures the lists lie in on the card (see rays.wgsl). So many knots fill whole rows.
pub const WIDE: usize = 8192;
/// Entries in the stack of rays.wgsl.
const STACK: u32 = 40;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Leaf { a: [f32; 3], tri: u32, b: [f32; 3], shape: u32, c: [f32; 3], pad: u32 }

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Placed { into: [f32; 12], at: [u32; 4], out: [f32; 12] }

/// A shape: its triangles in its own space, and whether nothing shines through it.
pub struct Shape<'a> { pub pos: &'a [[f32; 3]], pub idx: &'a [u32], pub solid: bool }

/// Where a shape stands: the part it is, and its rows into the world.
#[derive(Clone, Copy)]
pub struct Stand { pub part: u32, pub rows: [f32; 12] }

/// Trees of all shapes in one list, with room before them for the tree over the places.
#[derive(Default)]
pub struct Trees { pub knots: Vec<CwBvhNode>, pub leaves: Vec<Leaf>, roots: Vec<(u32, Aabb, bool, u32)>, room: usize }

fn world(rows: &[f32; 12]) -> Mat4 {
    let r = |k: usize| Vec4::new(rows[k * 4], rows[k * 4 + 1], rows[k * 4 + 2], rows[k * 4 + 3]);
    Mat4::from_cols(r(0), r(1), r(2), Vec4::W).transpose()
}
fn rows(m: Mat4) -> [f32; 12] { let c = m.transpose().to_cols_array(); c[..12].try_into().unwrap() }

/// Knots from the root to the deepest one.
fn depth(t: &CwBvh) -> u32 {
    if t.nodes.is_empty() { return 0; }
    let (mut most, mut todo) = (0, vec![(0u32, 1u32)]);
    while let Some((k, d)) = todo.pop() {
        most = most.max(d);
        let n = &t.nodes[k as usize];
        todo.extend((0..n.imask.count_ones()).map(|i| (n.child_base_idx + i, d + 1)));
    }
    most
}

/// `quick`: for shapes that bend, which need a new tree at every moment.
/// `solid`: triangles nothing shines through. Large ones get several boxes that fit them closer; a triangle that light
/// goes through keeps one, as finding it twice would dim that light twice.
fn tree(tris: &[Triangle], solid: impl Fn(usize) -> bool, quick: bool) -> CwBvh {
    if tris.is_empty() { return CwBvh::default(); }
    // Measured on a GTX 1080 Ti: how far to look for a partner, how much to improve after, and how many triangles in a leaf.
    let (look, better, most_in_leaf) = if quick { (6u32, 0.02, 3) } else { (14, 0.05, 2) };
    let mut boxes: Vec<Aabb> = Vec::with_capacity(tris.len() * 5 / 4);
    let mut from: Vec<u32> = Vec::with_capacity(tris.len() * 5 / 4);
    for (i, t) in tris.iter().enumerate() { if solid(i) { boxes.push(t.aabb()); from.push(i as u32); } }
    if !quick && !boxes.is_empty() {
        let (sum, most) = boxes.iter().fold((0.0, 0.0f32), |a, b| (a.0 + b.half_area(), a.1.max(b.half_area())));
        let mean = sum / boxes.len() as f32;
        split_aabbs_precise(&mut boxes, &mut from, tris, mean * 3.0, (mean * 4.0).max(mean * 0.9 + most * 0.1), 1.8, 1.6, 12, 12);
    }
    for (i, t) in tris.iter().enumerate() { if !solid(i) { boxes.push(t.aabb()); from.push(i as u32); } }
    // The builder wants its boxes numbered in order; which triangle each came from is put back at the end.
    let order = (0..boxes.len() as u32).collect();
    let mut two = PlocBuilder::with_capacity(boxes.len()).build(look.into(), &boxes, order, if quick { SortPrecision::U64 } else { SortPrecision::U128 }, 2);
    two.uses_spatial_splits = true;
    ReinsertionOptimizer::default().run(&mut two, better, None);
    let mut t = bvh2_to_cwbvh(&two, most_in_leaf, true, false);
    for i in &mut t.primitive_indices { *i = from[*i as usize]; }
    t
}

impl Trees {
    pub fn of_shapes(shapes: &[Shape], places: usize, quick: bool) -> Res<Trees> {
        let made: Vec<(CwBvh, Vec<Leaf>, u32)> = shapes.par_iter().map(|s| {
            let at = |i: u32| Vec3A::from(s.pos[i as usize]);
            let tris: Vec<Triangle> = s.idx.chunks_exact(3).map(|t| Triangle { v0: at(t[0]), v1: at(t[1]), v2: at(t[2]) }).collect();
            let t = tree(&tris, |_| s.solid, quick);
            let leaves = t.primitive_indices.iter().map(|i| leaf(&tris[*i as usize], *i, 0)).collect();
            let deep = depth(&t);
            (t, leaves, deep)
        }).collect();
        let room = places.max(1).next_multiple_of(WIDE);
        let mut all = Trees { knots: vec![CwBvhNode::default(); room], leaves: Vec::with_capacity(made.iter().map(|m| m.1.len()).sum()), roots: Vec::new(), room };
        for ((t, leaves, deep), s) in made.into_iter().zip(shapes) { all.add(t, leaves, s.solid, deep); }
        Ok(all)
    }

    /// Everything where it stands. Gives the list of places with it; it cannot move without a new tree.
    pub fn flat(shapes: &[Shape], stands: &[Stand], quick: bool) -> Res<(Trees, Vec<Placed>)> {
        let parts: Vec<(Vec<Triangle>, Vec<(u32, u32)>)> = stands.par_iter().enumerate().map(|(k, w)| {
            let (s, m) = (&shapes[w.part as usize], world(&w.rows));
            let at = |i: u32| m.transform_point3a(Vec3A::from(s.pos[i as usize]));
            s.idx.chunks_exact(3).enumerate().map(|(i, t)| (Triangle { v0: at(t[0]), v1: at(t[1]), v2: at(t[2]) }, (i as u32, k as u32))).unzip()
        }).collect();
        let (mut tris, mut ids) = (Vec::new(), Vec::new());
        for (t, i) in parts { tris.extend(t); ids.extend(i); }
        let t = tree(&tris, |i| shapes[stands[ids[i].1 as usize].part as usize].solid, quick);
        let leaves = t.primitive_indices.iter().map(|i| { let (tri, shape) = ids[*i as usize]; leaf(&tris[*i as usize], tri, shape) }).collect();
        let (deep, mut all) = (depth(&t), Trees::default());
        all.add(t, leaves, true, deep);
        if deep + 1 > STACK { return Err(format!("the model's tree is {deep} levels deep; the limit is {}", STACK - 1)); }
        let placed = stands.iter().map(|w| { let m = world(&w.rows); Placed { into: rows(m.inverse()), at: [w.part, 0, shapes[w.part as usize].solid as u32, 0], out: w.rows } }).collect();
        Ok((all, placed))
    }

    /// Without the lists that now lie on the card.
    pub fn roots_only(self) -> Trees { Trees { knots: Vec::new(), leaves: Vec::new(), ..self } }

    fn add(&mut self, t: CwBvh, leaves: Vec<Leaf>, solid: bool, deep: u32) {
        let (knot, tri) = (self.knots.len() as u32, self.leaves.len() as u32);
        self.roots.push((knot, t.total_aabb, solid, deep));
        if t.nodes.is_empty() { self.knots.push(CwBvhNode::default()); }
        self.knots.extend(t.nodes.iter().map(|n| CwBvhNode { child_base_idx: n.child_base_idx + knot, primitive_base_idx: n.primitive_base_idx + tri, ..*n }));
        self.leaves.extend(leaves);
    }

    /// The tree over the places, which goes at the front of the knots, and the places in its order.
    pub fn over(&self, stands: &[Stand]) -> Res<(Vec<CwBvhNode>, Vec<Placed>)> {
        let boxes: Vec<Aabb> = stands.iter().map(|w| {
            let (m, b) = (world(&w.rows), self.roots[w.part as usize].1);
            Aabb::from_points(&std::array::from_fn::<Vec3A, 8, _>(|k| m.transform_point3a(Vec3A::new(if k & 1 == 0 { b.min.x } else { b.max.x }, if k & 2 == 0 { b.min.y } else { b.max.y }, if k & 4 == 0 { b.min.z } else { b.max.z }))))
        }).collect();
        let t = build_cwbvh(&boxes, BvhBuildParams { max_prims_per_leaf: 1, ..BvhBuildParams::medium_build() }, &mut Duration::default());
        if t.nodes.len() > self.room { return Err(format!("{} knots over {} places; there is room for {}", t.nodes.len(), stands.len(), self.room)); }
        let deep = depth(&t) + stands.iter().map(|w| self.roots[w.part as usize].3).max().unwrap_or(0) + 2;
        if deep > STACK { return Err(format!("the model's tree is {deep} levels deep; the limit is {STACK}")); }
        let placed = t.primitive_indices.iter().map(|i| {
            let w = &stands[*i as usize];
            let (root, _, solid, _) = self.roots[w.part as usize];
            Placed { into: rows(world(&w.rows).inverse()), at: [w.part, root, solid as u32, 0], out: w.rows }
        }).collect();
        Ok((t.nodes, placed))
    }
}

fn leaf(t: &Triangle, tri: u32, shape: u32) -> Leaf { Leaf { a: t.v0.into(), tri, b: t.v1.into(), shape, c: t.v2.into(), pad: 0 } }

/// The film's shader with its rays followed by our own tree.
pub fn shader(film: &str) -> Res<String> {
    let lost = || "the film's shader has lost its RAYS marks".to_string();
    let (before, rest) = film.split_once("// RAYS\n").ok_or_else(lost)?;
    let (_, after) = rest.split_once("// END RAYS\n").ok_or_else(lost)?;
    let before = before.replace("enable wgpu_ray_query;\n", "").replace("@group(0) @binding(0) var tlas: acceleration_structure;\n", "");
    // REZE_FILM_RAYS: like REZE_FILM_SHADER, for this part.
    let rays = std::env::var("REZE_FILM_RAYS").ok().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_else(|| include_str!("rays.wgsl").into());
    Ok(format!("{before}{rays}{after}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use obvhs::ray::Ray;

    /// Solid triangles among ones light goes through, small and large: every ray must meet just what it meets when
    /// all triangles are tried, and never a see-through one twice.
    #[test]
    fn a_tree_finds_every_triangle() {
        let mut seed = 7u32;
        let mut next = move || { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; (seed >> 8) as f32 / (1 << 24) as f32 - 0.5 };
        let mut point = |size: f32| Vec3A::new(next(), next(), next()) * size;
        let tris: Vec<Triangle> = (0..900).map(|i| {
            let (at, size) = (point(10.0), if i % 50 == 0 { 12.0 } else { 1.5 });
            Triangle { v0: at + point(size), v1: at + point(size), v2: at + point(size) }
        }).collect();
        let solid = |i: usize| i % 3 != 0;
        for quick in [false, true] {
            let t = tree(&tris, solid, quick);
            let mut met = 0;
            for _ in 0..3000 {
                let from = point(16.0);
                let ray = Ray::new_inf(from, (point(8.0) - from).normalize());
                let mut found = Vec::new();
                t.ray_traverse_anyhit(ray, |r, k| { let i = t.primitive_indices[k] as usize; if tris[i].intersect(r) < f32::INFINITY { found.push(i); } });
                found.sort();
                assert!(found.windows(2).all(|w| w[0] != w[1] || solid(w[0])), "a see-through triangle was met twice");
                found.dedup();
                let all: Vec<usize> = (0..tris.len()).filter(|i| tris[*i].intersect(&ray) < f32::INFINITY).collect();
                assert_eq!(found, all, "quick: {quick}");
                met += all.len();
            }
            assert!(met > 3000, "the rays met too little to tell: {met}");
        }
    }
}
