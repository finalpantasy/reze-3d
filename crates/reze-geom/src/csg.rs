//! Cutting, joining and overlapping closed solids.
//!
//! The crossing of the two surfaces is worked out by the `manifold-rust` crate, whose results are
//! closed by construction. This file does what a modeler needs around it:
//! - flat neighbours of one material and one straight-line texture and shading are named as one
//!   face, so the kernel joins them again after the cut;
//! - normals, texture positions, colors, looks and named faces travel through the cut from the
//!   surface they belong to;
//! - when one solid is much finer than the other, only its triangles near the other one are cut,
//!   and of two heavy solids only the strips along the seam ([`strip`]).

use crate::{fold, ops::merge_meshes};
use rayon::prelude::*;
use glam::{DVec2, DVec3};
use manifold_rust::manifold::Manifold;
use manifold_rust::types::{Error as KernelError, MeshGLP, OpType};
use reze_ops::{edit::PAINT_BITS, BooleanOp};
use reze_types::{MeshData, RezeError, RezeResult};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

mod flush;
mod precision;
mod strip;

/// Small and the same on every run, which keeps results the same too.
#[derive(Default)]
pub(crate) struct FastHasher(u64);

impl Hasher for FastHasher {
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 29)
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(b as u64);
        }
    }
    fn write_u32(&mut self, x: u32) {
        self.write_u64(x as u64);
    }
    fn write_i64(&mut self, x: i64) {
        self.write_u64(x as u64);
    }
    fn write_u64(&mut self, x: u64) {
        let h = (self.0.rotate_left(23) ^ x).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0 = h ^ (h >> 32);
    }
}

pub(crate) type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHasher>>;

type Bits = (u32, u32, u32);

fn bits(p: [f32; 3]) -> Bits {
    // adding zero makes -0 and 0 one number
    let [x, y, z] = p.map(|v| (v + 0.0).to_bits());
    (x, y, z)
}

fn dvec(p: [f32; 3]) -> DVec3 {
    DVec3::from_array(p.map(f64::from))
}

#[derive(Clone, Copy)]
struct Aabb {
    min: DVec3,
    max: DVec3,
}

impl Aabb {
    fn of(points: impl Iterator<Item = DVec3>) -> Self {
        let empty = Self { min: DVec3::INFINITY, max: DVec3::NEG_INFINITY };
        points.fold(empty, |b, p| Self { min: b.min.min(p), max: b.max.max(p) })
    }
    fn overlaps(&self, o: &Self, pad: f64) -> bool {
        (self.min - pad).cmple(o.max).all() && (self.max + pad).cmpge(o.min).all()
    }
    fn size(&self) -> f64 {
        (self.max - self.min).length()
    }
}

/// A checked operand: corners at the same place share one id in `corner`, and `edges` lists every
/// edge as (low id, high id, triangle), sorted.
struct Solid<'a> {
    mesh: &'a MeshData,
    corner: Vec<u32>,
    edges: Edges,
    bounds: Aabb,
}

impl<'a> Solid<'a> {
    fn new(mesh: &'a MeshData, label: &str) -> RezeResult<Self> {
        let fail = |what: String| Err(RezeError::geom(format!("boolean {label} operand {what}")));
        let n = mesh.positions.len();
        if let Some(i) = mesh.positions.iter().position(|p| !p.iter().all(|v| v.is_finite())) {
            return fail(format!("has a non-finite position at vertex {i}"));
        }
        if mesh.indices.is_empty() {
            return fail("must be a closed non-empty mesh, but it has no triangles".into());
        }
        // A loose vertex cannot set the precision of the cut or act as
        // the representative of a rounded seam.
        let mut used = vec![false; n];
        for (t, tri) in mesh.indices.iter().enumerate() {
            for &i in tri {
                let Some(slot) = used.get_mut(i as usize) else {
                    return fail(format!("triangle {t} has an out-of-bounds vertex index (positions len {n})"));
                };
                *slot = true;
            }
        }
        let surface = mesh.positions.iter().enumerate().filter(|(i, _)| used[*i]);
        let bounds = Aabb::of(surface.map(|(_, p)| dvec(*p)));

        let mut corner = equal_points(mesh);
        let mut edges = Edges::of(mesh, &corner);
        if first_open(&edges).is_some() {
            // Some builders leave the two sides of a seam a rounding step apart.
            let inv = (1e6 / bounds.size().max(1e-9)).clamp(1e5, 1e10);
            weld_rounded_seams(mesh, &mut corner, inv);
            edges = Edges::of(mesh, &corner);
            if let Some((a, b, count)) = first_open(&edges) {
                return fail(format!(
                    "is not a closed 2-manifold (edge count={count}) near {:?} to {:?}",
                    mesh.positions[a as usize], mesh.positions[b as usize]
                ));
            }
            let Some(volume) = welded_volume(mesh, &corner, |i| dvec(mesh.positions[i as usize])) else {
                return fail("is open because welding the seam would leave a surface with zero volume".into());
            };
            if volume <= 0.0 {
                return fail("has non-positive signed volume after welding the seam".into());
            }
        }
        if mesh.signed_volume() <= 0.0 {
            return fail("has non-positive signed volume".into());
        }
        Ok(Self { mesh, corner, edges, bounds })
    }

    fn tri(&self, t: u32) -> [u32; 3] {
        self.mesh.indices[t as usize].map(|i| self.corner[i as usize])
    }
    fn at(&self, corner: u32) -> DVec3 {
        dvec(self.mesh.positions[corner as usize])
    }
    fn points(&self, t: u32) -> [DVec3; 3] {
        self.tri(t).map(|c| self.at(c))
    }
    fn slot(&self, t: u32) -> u16 {
        self.mesh.mat_slots.get(t as usize).copied().unwrap_or(0)
    }
    fn normal(&self, v: u32) -> DVec3 {
        self.mesh.normals.get(v as usize).map_or(DVec3::Y, |n| dvec(*n))
    }
    fn uv(&self, v: u32) -> DVec2 {
        self.mesh.uvs.get(v as usize).map_or(DVec2::ZERO, |q| DVec2::new(q[0] as f64, q[1] as f64))
    }
    fn color(&self, v: u32) -> [f32; 4] {
        self.mesh.colors.get(v as usize).copied().unwrap_or([1.0; 4])
    }
}

/// The lowest bit of an entry tells which way the triangle runs along the edge.
/// For each vertex, the first one at the very same place.
pub(crate) fn equal_points(mesh: &MeshData) -> Vec<u32> {
    let mut first: FastMap<Bits, u32> = FastMap::with_capacity_and_hasher(mesh.positions.len(), Default::default());
    mesh.positions.iter().enumerate().map(|(i, p)| *first.entry(bits(*p)).or_insert(i as u32)).collect()
}

/// Round the two sides of an open seam together. If a cell contains both
/// ends of a real edge, keep those points exact. Otherwise an entire small
/// solid can collapse, leaving no edges for a closedness check to catch.
pub(crate) fn weld_rounded_seams(mesh: &MeshData, corner: &mut [u32], per_meter: f64) {
    // A loose vertex must not stand for a cell that surface points share.
    let mut used = vec![false; mesh.positions.len()];
    for &i in mesh.indices.iter().flatten() {
        used[i as usize] = true;
    }
    let mut first = FastMap::default();
    let near = |(i, p): (usize, &[f32; 3])| {
        if !used[i] {
            return i as u32;
        }
        let [x, y, z] = p.map(|v| (v as f64 * per_meter).round() as i64);
        *first.entry((x, y, z)).or_insert(i as u32)
    };
    let cell: Vec<u32> = mesh.positions.iter().enumerate().map(near).collect();
    drop(first);
    let mut keep_exact = vec![false; cell.len()];
    for tri in &mesh.indices {
        for k in 0..3 {
            let (a, b) = (tri[k] as usize, tri[(k + 1) % 3] as usize);
            if cell[a] == cell[b] && corner[a] != corner[b] {
                keep_exact[cell[a] as usize] = true;
            }
        }
    }
    for (id, v) in corner.iter_mut().zip(cell) {
        if !keep_exact[v as usize] {
            *id = v;
        }
    }
}

/// Whether the triangles close up, whatever the mesh says about itself.
pub(crate) fn is_closed(mesh: &MeshData) -> bool {
    !mesh.indices.is_empty() && first_open(&Edges::of(mesh, &equal_points(mesh))).is_none()
}

/// Every edge has one triangle on each side, no more and no less.
pub(crate) fn each_edge_has_two_sides(mesh: &MeshData, corner: &[u32]) -> bool {
    Edges::of(mesh, corner).runs().all(|(_, e)| e.len() == 2 && (e[0].1 ^ e[1].1) & 1 == 1)
}

/// Approximate seam repair must leave a volume in every connected shell.
/// Two nearby open sheets can acquire matching edges when welded. A separate
/// solid in the same mesh must not hide their collapse.
pub(crate) fn welded_volume(mesh: &MeshData, corner: &[u32], at: impl Fn(u32) -> DVec3) -> Option<f64> {
    fn root(parent: &mut [u32], mut i: u32) -> u32 {
        while parent[i as usize] != i {
            let next = parent[parent[i as usize] as usize];
            parent[i as usize] = next;
            i = next;
        }
        i
    }
    let mut parent: Vec<u32> = (0..corner.len() as u32).collect();
    // As in Edges::of, ignore triangles already collapsed on input.
    // A triangle that only collapses under this weld still needs a check.
    let triangles = || mesh.indices.iter().filter_map(|tri| {
        let ids = tri.map(|i| corner[i as usize]);
        if ids[0] == ids[1] || ids[0] == ids[2] || ids[1] == ids[2] {
            let [a, b, c] = tri.map(|i| mesh.positions[i as usize]);
            if a == b || b == c || c == a {
                return None;
            }
        }
        Some(ids)
    });
    for tri in triangles() {
        let ids = tri.map(|i| root(&mut parent, i));
        let first = ids[0].min(ids[1]).min(ids[2]);
        for id in ids {
            parent[id as usize] = first;
        }
    }
    let mut slots = vec![u32::MAX; parent.len()];
    let mut shells = Vec::new();
    for ids in triangles() {
        let key = root(&mut parent, ids[0]);
        let origin = at(key);
        let [a, b, c] = ids.map(|id| at(id) - origin);
        let terms = a * b.cross(c);
        let slot = &mut slots[key as usize];
        if *slot == u32::MAX {
            *slot = shells.len() as u32;
            shells.push((0.0_f64, 0.0_f64));
        }
        let (volume, magnitude) = &mut shells[*slot as usize];
        *volume += terms.element_sum();
        *magnitude += terms.abs().element_sum();
    }
    let mut total = 0.0;
    for (volume, magnitude) in shells {
        if volume.abs() <= 64.0 * f64::EPSILON * magnitude {
            return None;
        }
        total += volume;
    }
    Some(total / 6.0)
}

/// The sides of all triangles, grouped by edge.
pub(crate) struct Edges {
    /// where the edges of every corner start in `sides`; an edge is kept at its lower corner
    start: Vec<u32>,
    /// the higher corner, and twice the triangle, plus one where it runs from low to high
    sides: Vec<(u32, u32)>,
}

impl Edges {
    pub(crate) fn of(mesh: &MeshData, corner: &[u32]) -> Self {
        // A triangle collapsed to a line bounds nothing: its other two edges cancel.
        let tris = || {
            let tris = mesh.indices.iter().map(|tri| tri.map(|i| corner[i as usize])).enumerate();
            tris.filter(|(_, c)| c[0] != c[1] && c[1] != c[2] && c[2] != c[0])
        };
        let mut start = vec![0u32; corner.len() + 1];
        for (_, c) in tris() {
            for k in 0..3 {
                start[c[k].min(c[(k + 1) % 3]) as usize] += 1;
            }
        }
        // ends for now; filling from the back turns them into starts
        let mut sum = 0;
        for s in &mut start {
            sum += *s;
            *s = sum;
        }
        let mut sides = vec![(0, 0); sum as usize];
        for (t, c) in tris() {
            for k in 0..3 {
                let (a, b) = (c[k], c[(k + 1) % 3]);
                let at = &mut start[a.min(b) as usize];
                *at -= 1;
                sides[*at as usize] = (a.max(b), (t as u32) << 1 | (a < b) as u32);
            }
        }
        for w in start.windows(2) {
            sides[w[0] as usize..w[1] as usize].sort_unstable();
        }
        Self { start, sides }
    }

    /// Every edge once, in order: its lower corner and the sides that run along it.
    pub(crate) fn runs(&self) -> impl Iterator<Item = (u32, &[(u32, u32)])> {
        let from = |a: usize| &self.sides[self.start[a] as usize..self.start[a + 1] as usize];
        (0..self.start.len() - 1).flat_map(move |a| from(a).chunk_by(|x, y| x.0 == y.0).map(move |run| (a as u32, run)))
    }

    /// The sides along one edge.
    fn along(&self, a: u32, b: u32) -> &[(u32, u32)] {
        let (low, high) = (a.min(b) as usize, a.max(b));
        let all = &self.sides[self.start[low] as usize..self.start[low + 1] as usize];
        let from = all.partition_point(|e| e.0 < high);
        &all[from..from + all[from..].partition_point(|e| e.0 == high)]
    }
}

/// The first edge that is not run equally often both ways. Four uses is two solids touching along
/// an edge, which is still closed.
fn first_open(edges: &Edges) -> Option<(u32, u32, usize)> {
    edges.runs().find_map(|(a, run)| {
        let forward = run.iter().filter(|e| e.1 & 1 == 1).count();
        (forward * 2 != run.len()).then(|| (a, run[0].0, run.len()))
    })
}

/// What an output triangle was made from.
#[derive(Clone, Copy)]
struct Face {
    slot: u16,
    /// The direction its texture is projected from, when it is given a new one.
    axis: u8,
}

/// Names flat neighbours with one material, whose shading and texture run on in a straight line,
/// as one face. Works outward from the largest triangles, so small errors do not add up.
fn name_faces(s: &Solid, tris: &[u32], keep_uv: bool, tol: f64) -> (Vec<u32>, Vec<Face>) {
    const NONE: u32 = u32::MAX;
    let mut local = vec![NONE; s.mesh.indices.len()];
    let mut cross = Vec::with_capacity(tris.len());
    for (i, &t) in tris.iter().enumerate() {
        local[t as usize] = i as u32;
        let [a, b, c] = s.points(t);
        cross.push((b - a).cross(c - a));
    }
    let mut mates = vec![[NONE; 3]; tris.len()];
    let mut used = vec![0u8; tris.len()];
    for (_, run) in s.edges.runs().filter(|r| r.1.len() == 2) {
        let (a, b) = (local[(run[0].1 >> 1) as usize], local[(run[1].1 >> 1) as usize]);
        if a == NONE || b == NONE {
            continue;
        }
        for (x, y) in [(a, b), (b, a)] {
            let k = &mut used[x as usize];
            mates[x as usize][*k as usize % 3] = y;
            *k += 1;
        }
    }
    // A split vertex can mark a texture or paint seam smaller than
    // the interpolation tolerance. Never blend the two sides together.
    let seam = |ta: u32, tb: u32| {
        let a = s.mesh.indices[ta as usize];
        let b = s.mesh.indices[tb as usize];
        let canonical = |t: [u32; 3]| t.iter().all(|&i| s.corner[i as usize] == i);
        if canonical(a) && canonical(b) {
            return false;
        }
        a.into_iter().any(|i| b.iter().any(|&j| {
            i != j && s.corner[i as usize] == s.corner[j as usize]
                && ((keep_uv && s.uv(i) != s.uv(j)) || s.color(i) != s.color(j))
        }))
    };
    let mut order: Vec<u32> = (0..tris.len() as u32).collect();
    let by_size = |&a: &u32, &b: &u32| {
        let area = |i: u32| cross[i as usize].length_squared();
        area(b).total_cmp(&area(a)).then(a.cmp(&b))
    };
    if order.len() < 10_000 { order.sort_by(by_size) } else { order.par_sort_unstable_by(by_size) }

    let mut face = vec![NONE; tris.len()];
    let mut faces = Vec::new();
    let mut stack = Vec::new();
    for seed in order {
        if face[seed as usize] != NONE {
            continue;
        }
        let id = faces.len() as u32;
        let slot = s.slot(tris[seed as usize]);
        let n = cross[seed as usize];
        let abs = n.abs();
        // the same choice as the box projection of a plain shape
        let slack = 1e-6 * abs.max_element();
        let axis = if abs.x + slack >= abs.y && abs.x + slack >= abs.z {
            0
        } else if abs.y + slack >= abs.z {
            1
        } else {
            2
        };
        faces.push(Face { slot, axis });
        face[seed as usize] = id;
        let nn = n.length_squared();
        if nn < 1e-30 {
            continue;
        }
        let unit = n / nn.sqrt();
        let [a, b, c] = s.points(tris[seed as usize]);
        let v = s.mesh.indices[tris[seed as usize] as usize];
        let (norm, uv, col) = (v.map(|i| s.normal(i)), v.map(|i| s.uv(i)), v.map(|i| s.color(i)));
        // does this corner lie in the plane, with the values the seed triangle would give there?
        let fits = |i: u32| {
            let p = s.at(s.corner[i as usize]);
            if (p - a).dot(unit).abs() > tol {
                return false;
            }
            let wb = (p - a).cross(c - a).dot(n) / nn;
            let wc = (b - a).cross(p - a).dot(n) / nn;
            let wa = 1.0 - wb - wc;
            let far = 1.0 + wb.abs() + wc.abs();
            // The two halves of one flat strip of a rounded edge often differ by a few degrees.
            if (norm[0] * wa + norm[1] * wb + norm[2] * wc - s.normal(i)).length() > 0.1 {
                return false;
            }
            let q = s.uv(i);
            let uv_tol = 1e-4 + 1e-6 * far * (1.0 + q.length());
            if keep_uv && (uv[0] * wa + uv[1] * wb + uv[2] * wc - q).length() > uv_tol {
                return false;
            }
            let k = s.color(i);
            s.mesh.colors.is_empty()
                || (0..4).all(|j| {
                    let x = col[0][j] as f64 * wa + col[1][j] as f64 * wb + col[2][j] as f64 * wc;
                    (x - k[j] as f64).abs() < 4e-3
                })
        };
        stack.push(seed);
        while let Some(t) = stack.pop() {
            for m in mates[t as usize] {
                if m == NONE || face[m as usize] != NONE {
                    continue;
                }
                let tm = tris[m as usize];
                let same_way = cross[m as usize].dot(unit) > 0.5 * cross[m as usize].length();
                if same_way && s.slot(tm) == slot && s.mesh.indices[tm as usize].iter().all(|&i| fits(i))
                    && !seam(tris[t as usize], tm)
                {
                    face[m as usize] = id;
                    stack.push(m);
                }
            }
        }
    }
    (face, faces)
}

/// How often `tris` wind round `q`: the signed count of triangles straight above it.
/// The tests on a shared edge use the same numbers from both sides, so nothing slips through.
fn winding(q: DVec3, tris: impl Iterator<Item = [DVec3; 3]>) -> i32 {
    let mut total = 0;
    for t in tris {
        let mut inside = 0;
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            let (right, left) = (a.x > q.x, b.x > q.x);
            if right == left {
                continue;
            }
            let (l, r) = if right { (b, a) } else { (a, b) };
            if l.y + (r.y - l.y) * ((q.x - l.x) / (r.x - l.x)) > q.y {
                inside += if right { 1 } else { -1 };
            }
        }
        if inside == 0 {
            continue;
        }
        let n = (t[1] - t[0]).cross(t[2] - t[0]);
        if n.z != 0.0 && t[0].z - ((q.x - t[0].x) * n.x + (q.y - t[0].y) * n.y) / n.z > q.z {
            total += inside;
        }
    }
    total
}

/// Triangles that stand in for the far part of a solid, so that what is near stays closed.
struct Cover {
    points: Vec<DVec3>,
    tris: Vec<[u32; 3]>,
}

/// Edges of `near` whose other side is far, turned to run the way the far side does.
fn rim(s: &Solid, is_near: &[bool]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for (a, run) in s.edges.runs() {
        let mut net = 0i32;
        for e in run.iter().filter(|e| is_near[(e.1 >> 1) as usize]) {
            net += if e.1 & 1 == 1 { 1 } else { -1 };
        }
        let b = run[0].0;
        let edge = if net > 0 { (b, a) } else { (a, b) };
        out.extend(std::iter::repeat_n(edge, net.unsigned_abs() as usize));
    }
    out
}

/// Closes the near part of `s` with triangles that stay out of `keep_clear`. The rim lies outside
/// that box, so walls running straight away from its middle never meet it; far out, a tent joins
/// them up. A big cube turned the right way makes up the difference in what counts as inside.
fn cover(s: &Solid, is_near: &[bool], rim: &[(u32, u32)], keep_clear: &Aabb) -> Option<Cover> {
    let c = (keep_clear.min + keep_clear.max) * 0.5;
    let inner = keep_clear.size() * 0.5;
    let out = 4.0 * (s.bounds.size() + keep_clear.size() + (s.bounds.min - c).length());
    let mut ids: FastMap<u32, u32> = FastMap::default();
    let mut dirs: Vec<DVec3> = Vec::new();
    // points 2i and 2i+1 are corner i of the rim and its far end
    let mut points = Vec::new();
    let mut id = |v: u32| {
        *ids.entry(v).or_insert_with(|| {
            let d = (s.at(v) - c).normalize_or(DVec3::X);
            points.extend([s.at(v), c + d * out]);
            dirs.push(d);
            dirs.len() as u32 - 1
        })
    };
    let walls: Vec<(u32, u32)> = rim.iter().map(|&(a, b)| (id(a), id(b))).collect();
    // The far edge of a wall that spans a wide angle would pass close by the box: bend it out.
    let mut bend = |a: u32, b: u32| {
        let (p, q) = (dirs[a as usize], dirs[b as usize]);
        (p.dot(q) < 0.0).then(|| {
            let d = (p + q).normalize_or(DVec3::X);
            points.extend([c + d * out, c + d * out]);
            dirs.push(d);
            dirs.len() as u32 - 1
        })
    };
    let bends: Vec<Option<u32>> = walls.iter().map(|&(a, b)| bend(a, b)).collect();
    let edges: Vec<(u32, u32)> = walls
        .iter()
        .zip(&bends)
        .flat_map(|(&(a, b), m)| [(a, m.unwrap_or(b)), (m.unwrap_or(b), b)])
        .filter(|(a, b)| a != b)
        .collect();
    let tops = [DVec3::X, DVec3::NEG_X, DVec3::Y, DVec3::NEG_Y, DVec3::Z, DVec3::NEG_Z];
    let clear = |top: &DVec3| {
        edges
            .iter()
            .map(|&(a, b)| {
                let (a, b) = (dirs[a as usize], dirs[b as usize]);
                let m = (a + b + *top).normalize_or_zero();
                m.dot(a).min(m.dot(b)).min(m.dot(*top))
            })
            .fold(1.0, f64::min)
    };
    let (margin, top) = tops.map(|t| (clear(&t), t)).into_iter().reduce(|a, b| if b.0 > a.0 { b } else { a })?;
    if margin * out < 2.0 * inner {
        return None;
    }
    let mut tris = Vec::with_capacity(edges.len() * 3 + 12);
    if !edges.is_empty() {
        let tip = points.len() as u32;
        points.push(c + top * out);
        for (&(a, b), m) in walls.iter().zip(&bends) {
            let (u, v, far_u, far_v) = (2 * a, 2 * b, 2 * a + 1, 2 * b + 1);
            tris.push([u, v, far_v]);
            match m.map(|m| 2 * m + 1) {
                Some(m) => tris.extend([[u, far_v, m], [u, m, far_u]]),
                None => tris.push([u, far_v, far_u]),
            }
        }
        tris.extend(edges.iter().map(|&(a, b)| [2 * a + 1, 2 * b + 1, tip]));
    }
    // a point well inside the box, off every likely plane
    let q = c + (keep_clear.max - keep_clear.min) * DVec3::new(0.013_71, 0.023_19, 0.031_43);
    let far = (0..is_near.len()).filter(|&t| !is_near[t]).map(|t| s.points(t as u32));
    let missing = winding(q, far) - winding(q, tris.iter().map(|t| t.map(|i| points[i as usize])));
    if missing.abs() > 1 {
        return None;
    }
    if missing != 0 {
        let b = points.len() as u32;
        for i in 0..8 {
            let side = |bit: u32| if i & bit != 0 { 2.0 } else { -2.0 };
            points.push(c + DVec3::new(side(1), side(2), side(4)) * out);
        }
        const CUBE: [[u32; 3]; 12] = [
            [0, 2, 1], [1, 2, 3], [4, 5, 6], [5, 7, 6], [0, 1, 4], [1, 5, 4],
            [2, 6, 3], [3, 6, 7], [0, 4, 2], [2, 4, 6], [1, 3, 5], [3, 7, 5],
        ];
        tris.extend(CUBE.map(|[i, j, k]| if missing > 0 { [b + i, b + j, b + k] } else { [b + i, b + k, b + j] }));
    }
    Some(Cover { points, tris })
}

struct Operand {
    solid: Manifold,
    faces: Vec<Face>,
    homes: flush::Homes,
}

/// `base` is the first face number to use. Numbers after the faces belong to the cover.
#[allow(clippy::too_many_arguments)]
fn import(s: &Solid, tris: &[u32], cover: Option<&Cover>, base: u32, keep_uv: bool, tol: f64, colors: bool, frame: Option<&flush::Frame>) -> Operand {
    let (face, faces) = name_faces(s, tris, keep_uv, tol);
    let width = if colors { 12 } else { 8 };
    let mut g = MeshGLP::<f64, u32> { num_prop: width as u32, tolerance: tol, ..Default::default() };
    // Results are listed in this order. Left out, the kernel numbers the solids as they come in,
    // which differs from run to run when they are read side by side.
    g.run_original_id = vec![base];
    let mut ids = vec![u32::MAX; s.mesh.positions.len()];
    let mut add = |g: &mut MeshGLP<f64, u32>, v: u32| -> u32 {
        if ids[v as usize] == u32::MAX {
            ids[v as usize] = (g.vert_properties.len() / width) as u32;
            let (p, n, q) = (s.at(s.corner[v as usize]), s.normal(v), s.uv(v));
            g.vert_properties.extend([p.x, p.y, p.z, n.x, n.y, n.z, q.x, q.y]);
            if colors {
                g.vert_properties.extend(s.color(v).map(f64::from));
            }
        }
        ids[v as usize]
    };
    for (&t, &f) in tris.iter().zip(&face) {
        for &v in &s.mesh.indices[t as usize] {
            let i = add(&mut g, v);
            g.tri_verts.push(i);
            let c = s.corner[v as usize];
            if c != v {
                let to = add(&mut g, c);
                g.merge_from_vert.push(i);
                g.merge_to_vert.push(to);
            }
        }
        g.face_id.push(base + f);
    }
    if let Some(cover) = cover {
        // the rim corners are the solid's own, found again by place
        let mut own: FastMap<(u64, u64, u64), u32> = FastMap::default();
        for &t in tris {
            for c in s.tri(t) {
                let p = s.at(c);
                own.insert((p.x.to_bits(), p.y.to_bits(), p.z.to_bits()), ids[c as usize]);
            }
        }
        let at = (g.vert_properties.len() / width) as u32;
        for (i, p) in cover.points.iter().enumerate() {
            g.vert_properties.extend([p.x, p.y, p.z]);
            g.vert_properties.extend(std::iter::repeat_n(0.0, width - 3));
            if let Some(&v) = own.get(&(p.x.to_bits(), p.y.to_bits(), p.z.to_bits())) {
                g.merge_from_vert.push(at + i as u32);
                g.merge_to_vert.push(v);
            }
        }
        for (i, t) in cover.tris.iter().enumerate() {
            g.tri_verts.extend(t.map(|v| at + v));
            g.face_id.push(COVER + i as u32);
        }
    }
    let mut homes = flush::Homes::default();
    if let Some(f) = frame {
        homes.enter(f, &mut g);
    }
    let folded = turns_back(s, tris, tol);
    let solid = if folded { import_folded(&mut g, &s.bounds) } else { Manifold::from_mesh_glp(&g) };
    Operand { solid, faces, homes }
}

/// Does a flat face fold back over itself, as the end of a solid does whose outline crosses itself?
fn turns_back(s: &Solid, tris: &[u32], tol: f64) -> bool {
    let mut mine = vec![false; s.mesh.indices.len()];
    tris.iter().for_each(|&t| mine[t as usize] = true);
    s.edges.runs().filter(|r| r.1.len() == 2).any(|(_, run)| {
        let (a, b) = (run[0].1 >> 1, run[1].1 >> 1);
        if !mine[a as usize] || !mine[b as usize] {
            return false;
        }
        let ([p, q], [m, n]) = ([a, b].map(|t| s.points(t)), [a, b].map(|t| cross(s.points(t))));
        let long = |t: [DVec3; 3]| (0..3).map(|k| t[k].distance(t[(k + 1) % 3])).fold(0.0, f64::max);
        // a needle has no direction to speak of
        m.dot(n) < 0.0
            && m.length() > tol * long(p)
            && n.length() > tol * long(q)
            && q.iter().all(|x| (*x - p[0]).dot(m).abs() <= tol * m.length())
    })
}

fn cross([a, b, c]: [DVec3; 3]) -> DVec3 {
    (b - a).cross(c - a)
}

/// The kernel gives all triangles of one plane one direction. Those that face the other way then
/// look like slivers to it, and tidying them up on the way in moves the walls beside them. So it
/// gets such a solid with its corners strewn about, where nothing is flat, and they are put in
/// their places afterwards, which tidies nothing.
fn import_folded(g: &mut MeshGLP<f64, u32>, bounds: &Aabb) -> Manifold {
    let width = g.num_prop as usize;
    let bits = |p: [f64; 3]| p.map(|x| (x + 0.0).to_bits());
    let size = bounds.max - bounds.min;
    let mut home: FastMap<[u64; 3], [f64; 3]> = FastMap::default();
    for v in g.vert_properties.chunks_exact_mut(width) {
        let p = [v[0], v[1], v[2]];
        let mut h = FastHasher::default();
        bits(p).iter().for_each(|x| h.write_u64(*x));
        for k in 0..3 {
            h.write_u64(k as u64);
            v[k] = bounds.min[k] + size[k] * ((h.finish() >> 11) as f64 / (1u64 << 53) as f64);
        }
        home.insert(bits([v[0], v[1], v[2]]), p);
    }
    Manifold::from_mesh_glp(g).warp(|v| {
        if let Some(p) = home.get(&bits([v.x, v.y, v.z])) {
            [v.x, v.y, v.z] = *p;
        }
    })
}

/// Face numbers from here on are cover triangles, never part of a result.
const COVER: u32 = 1 << 30;

fn empty() -> RezeError {
    RezeError::geom(EMPTY)
}

/// Is this the answer "nothing is left", as opposed to a real failure?
pub(crate) fn left_nothing(e: &RezeError) -> bool {
    is_nothing(&e.message)
}

/// Does this message only say that nothing is left of a shape?
pub fn is_nothing(why: &str) -> bool {
    why.ends_with(EMPTY) || why.ends_with(NOT_TOUCHING) || why.ends_with(crate::modify::SLICED_AWAY)
}

const EMPTY: &str = "boolean operation resulted in empty mesh";

const NOT_TOUCHING: &str = "boolean intersection of disjoint meshes is empty";

/// How much texture there is per meter on a surface, so that new walls match the body they are cut into.
fn texture_scale(m: &MeshData) -> f64 {
    let (mut flat, mut area) = (0.0, 0.0);
    if m.uvs.len() == m.positions.len() {
        for t in &m.indices {
            let [a, b, c] = t.map(|i| dvec(m.positions[i as usize]));
            let [p, q, r] = t.map(|i| m.uvs[i as usize].map(f64::from));
            area += (b - a).cross(c - a).length();
            flat += ((q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])).abs();
        }
    }
    let scale = (flat / area).sqrt();
    if scale.is_finite() && scale > 1e-6 {
        // plain shapes are mapped at 1 per meter; do not carry their rounding on
        if (scale - 1.0).abs() < 1e-3 { 1.0 } else { scale }
    } else {
        1.0
    }
}

/// What single precision can tell apart at the distance of two solids from the origin.
fn rounding(a: &Aabb, b: &Aabb) -> f64 {
    let reach = [a, b].map(|b| b.min.abs().max(b.max.abs()).max_element());
    reach[0].max(reach[1]).max(1e-30) * 2.0 * f32::EPSILON as f64
}

/// Scripts write lengths to a tenth of a micron. The sides of two solids that are meant to meet, each
/// moved into place by such numbers, can be as far apart as this.
const WRITTEN: f64 = 3e-7;

/// How far apart two faces may be and still be one place when solids are joined. A cut and an
/// overlap go by what single precision can tell apart.
fn slack(op: BooleanOp, tol: f64) -> f64 {
    if op == BooleanOp::Union { tol.max(WRITTEN) } else { tol }
}

/// Do two solids lie against each other, face to face, over some area?
pub fn face_to_face(a: &MeshData, b: &MeshData) -> bool {
    flush::face_to_face(a, b)
}

/// How a result was made.
#[derive(PartialEq)]
enum Way {
    /// the solids do not touch, nothing was cut
    Apart,
    /// only the triangles near the smaller solid were worked on
    Near,
    /// only the triangles along the seam were; the first so many of the result are new
    Strip(usize),
    Whole,
}

pub fn boolean_csg(op: BooleanOp, lhs: &MeshData, rhs: &MeshData) -> RezeResult<MeshData> {
    lhs.refuse_uv1("boolean")?;
    rhs.refuse_uv1("boolean")?;
    let (out, way) = combine(op, lhs, rhs, true)?;
    match way {
        Way::Apart => return Ok(out),
        // two old surfaces that cross did so before: only what is new needs a look
        Way::Strip(new) if !fold::crosses(&out, new) => return Ok(out),
        _ => {}
    }
    // a body that was folded before may stay so, but no step may add to it
    let Some(at) = fold::worse(&out, &[lhs, rhs], fold::Step::Cut) else { return Ok(out) };
    if way != Way::Whole {
        let (out, _) = combine(op, lhs, rhs, false)?;
        if fold::worse(&out, &[lhs, rhs], fold::Step::Cut).is_none() {
            return Ok(out);
        }
    }
    Err(RezeError::geom(format!(
        "this cut would make the shape pass through itself near {}; one of the two shapes already does, or their faces nearly touch there: mend the earlier step or move one of them a little",
        fold::place(at)
    )))
}

fn combine(op: BooleanOp, lhs: &MeshData, rhs: &MeshData, may_part: bool) -> RezeResult<(MeshData, Way)> {
    combine_here(op, lhs, rhs, may_part, 0b111)
}

fn combine_here(op: BooleanOp, lhs: &MeshData, rhs: &MeshData, may_part: bool, axes: u8) -> RezeResult<(MeshData, Way)> {
    // waking another core takes longer than reading a small solid
    let small = lhs.indices.len().min(rhs.indices.len()) < 1000;
    let (a, b) = if small {
        (Solid::new(lhs, "lhs"), Solid::new(rhs, "rhs"))
    } else {
        rayon::join(|| Solid::new(lhs, "lhs"), || Solid::new(rhs, "rhs"))
    };
    // Only inspect a pair of valid solids. Report malformed input first.
    if let (Ok(a), Ok(b)) = (&a, &b) {
        for (side, mesh) in [("lhs", lhs), ("rhs", rhs)] {
            // Cuts have no joint mapping for new vertices. Even a disjoint
            // union combines buffers. A disjoint difference returns lhs intact.
            if (!mesh.joints.is_empty() || !mesh.weights.is_empty())
                && (op == BooleanOp::Union || a.bounds.overlaps(&b.bounds, 0.0))
            {
                return Err(RezeError::geom(format!(
                    "boolean {side} operand has skin joints or weights that cannot be preserved. Bake a static mesh first."
                )));
            }
        }
    }
    let (a, b) = (a?, b?);
    let tol = rounding(&a.bounds, &b.bounds);
    // solids set against each other may stand a rounding step apart, which is no gap
    if !a.bounds.overlaps(&b.bounds, if op == BooleanOp::Union { slack(op, tol) } else { 0.0 }) {
        return apart(op, lhs, rhs).map(|m| (m, Way::Apart));
    }
    // A flush frame can move each end of an edge by 16 rounding steps.
    // Look for isolated parts before choosing a tolerance for this cut.
    let limit = 32.0 * tol;
    if axes != 0 && (precision::small_edge(&a, limit) || precision::small_edge(&b, limit)) {
        if let Some((remaining, groups)) = precision::bands(&a, &b, limit, axes) {
            return precision::separate_cut(op, groups, may_part, remaining);
        }
    }
    // A whole slab can be just one float step thick. A short edge on
    // a chamfer must not turn off snapping on the rest of a turned box.
    let thickness = (a.bounds.max - a.bounds.min).min(b.bounds.max - b.bounds.min).min_element();
    let tol = if thickness > 0.0 && thickness <= limit { thickness * 2.0 * f32::EPSILON as f64 } else { tol };
    let near = slack(op, tol);
    let big_is_lhs = lhs.indices.len() >= rhs.indices.len();
    let (big, small) = if big_is_lhs { (&a, &b) } else { (&b, &a) };
    if may_part {
        if let Some((m, new)) = strip::cut(op, &a, &b, tol, near) {
            return Ok((m, Way::Strip(new)));
        }
        // Each cover stays out of the other solid's box, so two of them do not disturb each other.
        let few = small.mesh.indices.len() < BOTH;
        let (first, second) = if few {
            (part_near(big, &small.bounds, tol, near), Reach::All)
        } else {
            rayon::join(|| part_near(big, &small.bounds, tol, near), || part_near(small, &big.bounds, tol, near))
        };
        let (first, second) = match (first, second) {
            (Reach::Nothing, _) | (_, Reach::Nothing) => return apart(op, lhs, rhs).map(|m| (m, Way::Apart)),
            (first, second) => (first.part(), second.part()),
        };
        if first.is_some() || second.is_some() {
            let parts = if big_is_lhs { [first.as_ref(), second.as_ref()] } else { [second.as_ref(), first.as_ref()] };
            match cut(op, &a, &b, parts, tol) {
                Err(e) if !left_nothing(&e) => {}
                done => return done.map(|m| (m, Way::Near)),
            }
        }
    }
    cut(op, &a, &b, [None, None], tol).map(|m| (m, Way::Whole))
}

/// From this many triangles on, the smaller solid too goes in only as far as it matters.
const BOTH: usize = 4000;

/// How much of a solid reaches the other one.
enum Reach {
    Nothing,
    Some(Part),
    /// most of it, or it can't be told apart safely
    All,
}
impl Reach {
    fn part(self) -> Option<Part> {
        match self {
            Reach::Some(p) => Some(p),
            _ => None,
        }
    }
}

/// The part of `s` that reaches into `zone`, the box of the other solid.
fn part_near(s: &Solid, zone: &Aabb, tol: f64, near: f64) -> Reach {
    let count = s.mesh.indices.len();
    if count <= 96 {
        return Reach::All;
    }
    let is_near: Vec<bool> = (0..count as u32).map(|t| Aabb::of(s.points(t).into_iter()).overlaps(zone, (4.0 * tol).max(2.0 * near))).collect();
    // A flat face goes in whole, so that it can be joined up again whole.
    let is_near = with_flat_neighbours(s, is_near, tol);
    let near = is_near.iter().filter(|x| **x).count();
    if near * 3 >= count * 2 {
        return Reach::All;
    }
    let rim = rim(s, &is_near);
    match cover(s, &is_near, &rim, zone) {
        None => Reach::All,
        Some(cover) if near == 0 && cover.tris.is_empty() => Reach::Nothing,
        Some(cover) => Reach::Some(Part { is_near, rim, cover }),
    }
}

/// Adds triangles that lie in one plane with a near one beside them.
fn with_flat_neighbours(s: &Solid, mut is_near: Vec<bool>, tol: f64) -> Vec<bool> {
    let flat = |t: u32, o: u32| {
        let ([a, b, c], q) = (s.points(t), s.points(o));
        let n = (b - a).cross(c - a).normalize_or_zero();
        n != DVec3::ZERO && q.iter().all(|p| (*p - a).dot(n).abs() <= tol)
    };
    // a few rounds reach across any face with a sensible number of triangles
    for _ in 0..8 {
        let mut grew = false;
        for (_, run) in s.edges.runs().filter(|r| r.1.len() == 2) {
            let (a, b) = (run[0].1 >> 1, run[1].1 >> 1);
            let (near, other) = match (is_near[a as usize], is_near[b as usize]) {
                (true, false) => (a, b),
                (false, true) => (b, a),
                _ => continue,
            };
            if flat(near, other) {
                is_near[other as usize] = true;
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    is_near
}

/// The two solids do not touch.
fn apart(op: BooleanOp, lhs: &MeshData, rhs: &MeshData) -> RezeResult<MeshData> {
    match op {
        BooleanOp::Union => merge_meshes(&[lhs.clone(), rhs.clone()]),
        BooleanOp::Difference => Ok(lhs.clone()),
        BooleanOp::Intersection => Err(RezeError::geom(NOT_TOUCHING)),
    }
}

struct Part {
    is_near: Vec<bool>,
    rim: Vec<(u32, u32)>,
    cover: Cover,
}

/// Collects the triangles of the result; equal corners become one vertex.
#[derive(Default)]
struct Output {
    mesh: MeshData,
    ids: FastMap<(Bits, Bits, (u32, u32), [u32; 4]), u32>,
}

impl Output {
    fn vertex(&mut self, p: [f32; 3], n: [f32; 3], uv: [f32; 2], color: Option<[f32; 4]>) -> u32 {
        let m = &mut self.mesh;
        let next = m.positions.len() as u32;
        let look = color.map_or([0; 4], |c| c.map(|v| (v + 0.0).to_bits()));
        let id = *self.ids.entry((bits(p), bits(n), (uv[0].to_bits(), uv[1].to_bits()), look)).or_insert(next);
        if id == next {
            m.positions.push(p.map(|v| v + 0.0));
            m.normals.push(n);
            m.uvs.push(uv);
            m.colors.extend(color);
        }
        id
    }
}

fn cut(op: BooleanOp, a: &Solid, b: &Solid, parts: [Option<&Part>; 2], tol: f64) -> RezeResult<MeshData> {
    let colors = !a.mesh.colors.is_empty() || !b.mesh.colors.is_empty();
    // Walls made by the second solid take a fresh texture mapping that suits the first.
    let walls = op != BooleanOp::Union;
    let pick = |s: &Solid, part: Option<&Part>| -> Vec<u32> {
        let n = s.mesh.indices.len() as u32;
        (0..n).filter(|&t| part.is_none_or(|p| p.is_near[t as usize])).collect()
    };
    let covers = parts.map(|p| p.map(|p| &p.cover));
    let tris_a = pick(a, parts[0]);
    let base = tris_a.len() as u32;
    let tris_b = pick(b, parts[1]);
    let frame = flush::frame((a, &tris_a), (b, &tris_b), slack(op, tol));
    let read_a = || import(a, &tris_a, covers[0], 0, true, tol, colors, frame.as_ref());
    let read_b = || import(b, &tris_b, covers[1], base, !walls, tol, colors, frame.as_ref());
    let small = tris_a.len().min(b.mesh.indices.len()) < 1000;
    let (mut ka, kb) = if small { (read_a(), read_b()) } else { rayon::join(read_a, read_b) };
    let done = ka.solid.boolean(&kb.solid, kernel_op(op));
    for k in [&ka.solid, &kb.solid, &done] {
        if k.status() != KernelError::NoError {
            return Err(RezeError::geom(format!("boolean could not use a solid: {:?}", k.status())));
        }
    }
    let look = common_look(a, &tris_a);
    let mut looks = (walls && (0..a.mesh.indices.len() as u32).any(|t| a.slot(t) & PAINT_BITS != look)).then(Looks::default);
    let mut out = Output::default();
    out.mesh.closed = true;
    let mut edges = Net(Vec::with_capacity(done.num_tri() * 3));
    let plan = Plan { op, base, scale: if walls { texture_scale(a.mesh) } else { 1.0 }, look, colors };
    let mut result = done.get_mesh_glp::<f64, u32>(-1);
    if let Some(f) = &frame {
        ka.homes.add(kb.homes);
        ka.homes.leave(f, &mut result);
    }
    take(&mut out, &mut edges, &mut looks, &result, &ka.faces, &kb.faces, &plan);
    if let Some(l) = looks {
        l.paint(&mut out.mesh.mat_slots);
    }

    let keep_far = match op {
        BooleanOp::Union => [true, true],
        BooleanOp::Difference => [true, false],
        BooleanOp::Intersection => [false, false],
    };
    for ((s, part), keep) in [a, b].into_iter().zip(parts).zip(keep_far) {
        if let Some(part) = part.filter(|_| keep) {
            add_far(&mut out, &mut edges, s, &part.is_near, &part.rim, colors);
        }
    }
    if out.mesh.indices.is_empty() {
        return Err(empty());
    }
    if let Some(p) = edges.open() {
        return Err(RezeError::geom(format!("boolean result is open near {p:?}; move one of the solids by a hair")));
    }
    Ok(out.mesh)
}

fn kernel_op(op: BooleanOp) -> OpType {
    match op {
        BooleanOp::Union => OpType::Add,
        BooleanOp::Difference => OpType::Subtract,
        BooleanOp::Intersection => OpType::Intersect,
    }
}

/// How to read what the kernel hands back.
struct Plan {
    op: BooleanOp,
    /// the first face number of the second solid
    base: u32,
    /// texture per meter on walls
    scale: f64,
    /// the look of walls
    look: u16,
    colors: bool,
}

impl Plan {
    fn wall_uv(&self, face: Face, p: DVec3) -> [f32; 2] {
        let (i, j) = [(2, 1), (0, 2), (0, 1)][face.axis as usize];
        [(p[i] * self.scale) as f32, (p[j] * self.scale) as f32]
    }
    fn wall_slot(&self, face: Face) -> u16 {
        face.slot & !PAINT_BITS | self.look
    }
}

/// Reads the triangles of a cut, without those of covers.
fn take(out: &mut Output, edges: &mut Net, looks: &mut Option<Looks>, g: &MeshGLP<f64, u32>, faces_a: &[Face], faces_b: &[Face], plan: &Plan) {
    let width = (g.num_prop as usize).max(3);
    let &Plan { op, base, colors, .. } = plan;
    let (walls, flip) = (op != BooleanOp::Union, op == BooleanOp::Difference);
    // the kernel shares corners already, so most of them need one lookup only: (side and mapping, vertex)
    let mut known = vec![(u8::MAX, 0u32); g.vert_properties.len() / width];
    for (tri, &id) in g.tri_verts.chunks_exact(3).zip(&g.face_id) {
        if id >= COVER {
            continue;
        }
        let from_b = id >= base;
        let face = if from_b { faces_b[(id - base) as usize] } else { faces_a[id as usize] };
        let corners = [0, 1, 2].map(|k| {
            let at = tri[k] as usize * width;
            &g.vert_properties[at..at + width]
        });
        let points = corners.map(|v| [v[0] as f32, v[1] as f32, v[2] as f32]);
        let key = points.map(bits);
        // rounded to a line: its edges cancel
        if key[0] == key[1] || key[1] == key[2] || key[2] == key[0] {
            continue;
        }
        let kind = if from_b { 1 + if walls { face.axis } else { 0 } } else { 0 };
        let mut ids = [0; 3];
        for k in 0..3 {
            let seen = known[tri[k] as usize];
            if seen.0 == kind {
                ids[k] = seen.1;
                continue;
            }
            let v = corners[k];
            let extra = |i: usize| v.get(3 + i).copied().unwrap_or(0.0);
            let mut n = DVec3::new(extra(0), extra(1), extra(2));
            let len = n.length_squared();
            // without a normal of its own the corner takes the one of this triangle
            let own = len > 1e-12;
            if (len - 1.0).abs() > 1e-5 {
                n = if own {
                    n / len.sqrt()
                } else {
                    let p = points.map(dvec);
                    (p[1] - p[0]).cross(p[2] - p[0]).normalize_or(DVec3::Y) * if from_b && flip { -1.0 } else { 1.0 }
                };
            }
            if from_b && flip {
                n = -n;
            }
            let uv = if from_b && walls {
                plan.wall_uv(face, DVec3::new(v[0], v[1], v[2]))
            } else {
                [extra(3) as f32, extra(4) as f32]
            };
            let color = colors.then(|| [5, 6, 7, 8].map(|i| extra(i) as f32));
            ids[k] = out.vertex(points[k], n.as_vec3().to_array(), uv, color);
            if own {
                known[tri[k] as usize] = (kind, ids[k]);
            }
        }
        out.mesh.indices.push(ids);
        // a wall has the look of the body and the names given to the cutter's faces
        out.mesh.mat_slots.push(if from_b && walls { plan.wall_slot(face) } else { face.slot });
        if let Some(l) = looks {
            l.add(key, if from_b { Side::Wall(id, out.mesh.mat_slots.len() - 1) } else { Side::Body(face.slot & PAINT_BITS) });
        }
        edges.add(key);
    }
}

/// Copies the triangles that were left out of the cut, unchanged.
fn add_far(out: &mut Output, edges: &mut Net, s: &Solid, is_near: &[bool], rim: &[(u32, u32)], colors: bool) {
    let mut on_rim = vec![false; s.mesh.positions.len()];
    for &(a, b) in rim {
        on_rim[a as usize] = true;
        on_rim[b as usize] = true;
        edges.edge(bits(s.mesh.positions[a as usize]), bits(s.mesh.positions[b as usize]));
    }
    let mut ids = vec![u32::MAX; s.mesh.positions.len()];
    for (t, tri) in s.mesh.indices.iter().enumerate() {
        if is_near[t] {
            continue;
        }
        let new = tri.map(|v| {
            if ids[v as usize] == u32::MAX {
                let c = s.corner[v as usize];
                let color = colors.then(|| s.color(v));
                let (n, uv) = (s.normal(v).as_vec3().to_array(), s.uv(v).as_vec2().to_array());
                ids[v as usize] = if on_rim[c as usize] {
                    // the same vertex the cut part uses, when nothing changed there
                    out.vertex(s.mesh.positions[c as usize], n, uv, color)
                } else {
                    let m = &mut out.mesh;
                    m.positions.push(s.mesh.positions[v as usize]);
                    m.normals.push(n);
                    m.uvs.push(uv);
                    m.colors.extend(color);
                    m.positions.len() as u32 - 1
                };
            }
            ids[v as usize]
        });
        out.mesh.indices.push(new);
        out.mesh.mat_slots.push(s.slot(t as u32));
    }
}

/// The look that covers most of the given triangles.
fn common_look(s: &Solid, tris: &[u32]) -> u16 {
    let mut area: std::collections::BTreeMap<u16, f64> = Default::default();
    for &t in tris {
        let [a, b, c] = s.points(t);
        *area.entry(s.slot(t) & PAINT_BITS).or_default() += (b - a).cross(c - a).length();
    }
    area.into_iter().fold((0, -1.0), |best, x| if x.1 > best.1 { x } else { best }).0
}

enum Side {
    Body(u16),
    /// a flat face of the cutter, and the place of this triangle's slot
    Wall(u32, usize),
}

/// On a body with several looks, gives each wall the one it touches along the longest rim.
#[derive(Default)]
struct Looks {
    rim: FastMap<(Bits, Bits), u16>,
    walls: Vec<([Bits; 3], u32, usize)>,
}

impl Looks {
    fn add(&mut self, t: [Bits; 3], side: Side) {
        match side {
            Side::Body(look) => (0..3).for_each(|k| {
                self.rim.insert((t[(k + 1) % 3], t[k]), look);
            }),
            Side::Wall(face, at) => self.walls.push((t, face, at)),
        }
    }
    fn paint(self, slots: &mut [u16]) {
        let point = |b: Bits| dvec([b.0, b.1, b.2].map(f32::from_bits));
        let mut touch: std::collections::BTreeMap<(u32, u16), f64> = Default::default();
        for (t, face, _) in &self.walls {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                if let Some(look) = self.rim.get(&(a, b)) {
                    *touch.entry((*face, *look)).or_default() += point(a).distance(point(b));
                }
            }
        }
        let mut best: FastMap<u32, (u16, f64)> = FastMap::default();
        for ((face, look), len) in touch {
            let b = best.entry(face).or_insert((look, len));
            if len > b.1 {
                *b = (look, len);
            }
        }
        for (_, face, at) in self.walls {
            if let Some((look, _)) = best.get(&face) {
                slots[at] = slots[at] & !PAINT_BITS | look;
            }
        }
    }
}

/// Every edge, with +1 one way and -1 the other; on a closed surface each one adds up to nothing.
struct Net(Vec<(Bits, Bits, i32)>);

impl Net {
    fn edge(&mut self, a: Bits, b: Bits) {
        self.0.push((a.min(b), a.max(b), if a < b { 1 } else { -1 }));
    }
    fn add(&mut self, t: [Bits; 3]) {
        self.edge(t[0], t[1]);
        self.edge(t[1], t[2]);
        self.edge(t[2], t[0]);
    }
    fn open(mut self) -> Option<[f32; 3]> {
        self.0.par_sort_unstable();
        let mut runs = self.0.chunk_by(|x, y| (x.0, x.1) == (y.0, y.1));
        let a = runs.find(|r| r.iter().map(|e| e.2).sum::<i32>() != 0)?[0].0;
        Some([a.0, a.1, a.2].map(f32::from_bits))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval_geom_op;
    use reze_ops::GeomOp;
    use reze_types::ScalarInput;

    fn count_open_and_winding_errors(mesh: &MeshData) -> (usize, usize) {
        let q = |p: [f32; 3]| -> [i64; 3] {
            [
                (p[0] as f64 * 1e5).round() as i64,
                (p[1] as f64 * 1e5).round() as i64,
                (p[2] as f64 * 1e5).round() as i64,
            ]
        };
        let mut edges: HashMap<([i64; 3], [i64; 3]), Vec<([i64; 3], [i64; 3])>> = HashMap::new();
        for tri in &mesh.indices {
            let qs = [
                q(mesh.positions[tri[0] as usize]),
                q(mesh.positions[tri[1] as usize]),
                q(mesh.positions[tri[2] as usize]),
            ];
            for k in 0..3 {
                let u = qs[k];
                let v = qs[(k + 1) % 3];
                if u != v {
                    let key = if u < v { (u, v) } else { (v, u) };
                    edges.entry(key).or_default().push((u, v));
                }
            }
        }
        let open = edges.values().filter(|v| v.len() != 2).count();
        let winding = edges
            .values()
            .filter(|v| v.len() == 2 && v[0] == v[1])
            .count();
        (open, winding)
    }

    #[test]
    fn nested_hollow_difference_shell_preserves_inner_cavity() {
        let (outer, _) = eval_geom_op(
            &GeomOp::Box {
                w: ScalarInput::Number(1.0),
                h: ScalarInput::Number(1.0),
                d: ScalarInput::Number(1.0),
                segs: [8, 8, 8],
            },
            true,
        )
        .unwrap();
        let (inner, _) = eval_geom_op(
            &GeomOp::Box {
                w: ScalarInput::Number(0.5),
                h: ScalarInput::Number(0.5),
                d: ScalarInput::Number(0.5),
                segs: [4, 4, 4],
            },
            true,
        )
        .unwrap();

        let hollow = boolean_csg(BooleanOp::Difference, &outer, &inner).unwrap();
        let (open, winding) = count_open_and_winding_errors(&hollow);
        assert_eq!(open, 0);
        assert_eq!(winding, 0);
        let expected_vol = 1.0 - 0.125;
        assert!(
            (hollow.signed_volume() - expected_vol).abs() < 1e-4,
            "nested hollow shell volume {} != {expected_vol}",
            hollow.signed_volume()
        );
    }

    #[test]
    fn high_seg_difference_and_union_stay_watertight_with_near_far_seam() {
        // 48x48x48 box (~27,648 tris) cut by a cylinder bore
        let (lhs, _) = eval_geom_op(
            &GeomOp::Box {
                w: ScalarInput::Number(1.0),
                h: ScalarInput::Number(0.4),
                d: ScalarInput::Number(1.0),
                segs: [48, 48, 48],
            },
            true,
        )
        .unwrap();
        let (rhs, _) = eval_geom_op(
            &GeomOp::Cylinder {
                r: ScalarInput::Number(0.18),
                h: ScalarInput::Number(0.6),
                segs: 32,
            },
            true,
        )
        .unwrap();

        let diff = boolean_csg(BooleanOp::Difference, &lhs, &rhs).unwrap();
        let (open_d, wind_d) = count_open_and_winding_errors(&diff);
        assert_eq!(open_d, 0, "Difference open edges={open_d}");
        assert_eq!(wind_d, 0, "Difference winding errors={wind_d}");
        assert!(diff.signed_volume() > 0.3 && diff.signed_volume() < 0.4);

        let uni = boolean_csg(BooleanOp::Union, &lhs, &rhs).unwrap();
        let (open_u, wind_u) = count_open_and_winding_errors(&uni);
        assert_eq!(open_u, 0, "Union open edges={open_u}");
        assert_eq!(wind_u, 0, "Union winding errors={wind_u}");
        assert!(uni.signed_volume() > 0.4);
    }
}
