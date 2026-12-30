use crate::{csg, fold};
use glam::DVec3;
use rayon::prelude::*;
use reze_types::{MeshData, RezeResult};
use std::collections::{BTreeMap, HashMap};

mod refill;

#[inline]
fn edge_key_u32(a: u32, b: u32) -> u64 {
    if a < b {
        ((a as u64) << 32) | (b as u64)
    } else {
        ((b as u64) << 32) | (a as u64)
    }
}

fn pos3(v: DVec3) -> [f32; 3] {
    [
        if v.x == 0.0 { 0.0 } else { v.x as f32 },
        if v.y == 0.0 { 0.0 } else { v.y as f32 },
        if v.z == 0.0 { 0.0 } else { v.z as f32 },
    ]
}

/// Turn unit vector `a` toward unit vector `b`, evenly in angle.
fn turn_toward(a: DVec3, b: DVec3, t: f64) -> DVec3 {
    let angle = a.dot(b).clamp(-1.0, 1.0).acos();
    let s = angle.sin();
    if s < 1e-6 {
        return a.lerp(b, t).normalize_or_zero();
    }
    a * (((1.0 - t) * angle).sin() / s) + b * ((t * angle).sin() / s)
}


/// Joins directed edges to closed loops that each pass a point once. A surface can come to the same
/// corner from two sides, so a point may have several ways on.
fn loops(edges: &[(u32, u32)]) -> Vec<Vec<u32>> {
    let mut ways: HashMap<u32, Vec<u32>> = HashMap::new();
    for &(a, b) in edges.iter().rev() {
        ways.entry(a).or_default().push(b);
    }
    let mut out = Vec::new();
    for &(start, _) in edges {
        let mut path = vec![start];
        while let Some(next) = ways.get_mut(&path[path.len() - 1]).and_then(Vec::pop) {
            match path.iter().position(|&p| p == next) {
                Some(i) => {
                    out.push(path[i..].to_vec());
                    path.truncate(i + 1);
                }
                None => path.push(next),
            }
        }
    }
    out
}

/// Smallest positive `w` where `a w² + b w + c` reaches zero, for `c > 0`.
fn first_zero(a: f64, b: f64, c: f64) -> f64 {
    let disc = b * b - 4.0 * a * c;
    if disc < 0.0 {
        return f64::INFINITY;
    }
    // c / q form: stays exact when `a` is near zero
    let q = -0.5 * (b + disc.sqrt().copysign(b));
    [c / q, q / a]
        .into_iter()
        .filter(|w| w.is_finite() && *w > 0.0)
        .fold(f64::INFINITY, f64::min)
}

#[derive(Clone, Copy)]
struct HalfEdge {
    key: u64,
    dir_u: u32,
    face: u32,
    edge_slot: u8,
}

#[derive(Clone, Copy)]
struct SharpEdge {
    u: u32,
    v: u32,
    f_uv: u32,
    f_vu: u32,
}

mod skin;

// Geometry welds split vertices. Keep a separate index for the color at each triangle
// corner until UV projection and shading have finished splitting the geometry.
struct BevelPaint<'a> {
    source: &'a [[f32; 4]],
    kept: std::borrow::Cow<'a, [[u32; 3]]>,
    // Set when flat faces were filled again: the paint of the triangles that are left of the old faces.
    fresh: Option<Vec<[u32; 3]>>,
    // Generated colors follow the source palette. Only new triangles need extra storage.
    colors: Vec<[f32; 4]>,
    faces: Vec<[u32; 3]>,
    // Directed edges of the holes between strips, with paint in cap winding order.
    rim: csg::FastMap<(u32, u32), [u32; 2]>,
}

mod charts;

impl BevelPaint<'_> {
    fn validate(base: &MeshData) -> RezeResult<()> {
        if base.colors.is_empty() {
            return Ok(());
        }
        if base.colors.len() != base.positions.len() {
            return Err(reze_types::RezeError::geom(format!(
                "bevel: colors len {} != positions len {}",
                base.colors.len(), base.positions.len()
            )));
        }
        for (i, color) in base.colors.iter().enumerate() {
            if !color.iter().all(|v| (0.0..=1.0).contains(v)) {
                return Err(reze_types::RezeError::geom(format!("bevel: invalid vertex color at vertex {i}")));
            }
        }
        Ok(())
    }

    fn color(&self, index: u32) -> [f32; 4] {
        let i = index as usize;
        if i < self.source.len() {
            self.source[i]
        } else {
            self.colors[i - self.source.len()]
        }
    }

    fn add(&mut self, color: [f32; 4]) -> u32 {
        let i = (self.source.len() + self.colors.len()) as u32;
        self.colors.push(color);
        i
    }

    // Integer step weights make a reversed row give the same f32 values.
    fn mix(&mut self, a: u32, b: u32, j: usize, n: usize) -> u32 {
        if j == n {
            return b;
        }
        let (x, y) = (self.color(a), self.color(b));
        if j == 0 || x == y {
            return a;
        }
        self.add(std::array::from_fn(|k| {
            ((x[k] as f64 * (n - j) as f64 + y[k] as f64 * j as f64) / n as f64) as f32
        }))
    }

    // Find the two ends on *each* incident face, even when the geometry reuses a row.
    fn ends(&self, tris: &[[u32; 3]], edge: &SharpEdge) -> [[u32; 2]; 2] {
        [edge.f_uv, edge.f_vu].map(|f| {
            let t = f as usize;
            [edge.u, edge.v].map(|v| {
                let k = tris[t].iter().position(|&i| i == v).unwrap();
                self.kept[t][k]
            })
        })
    }

    fn strip(&mut self, tris: &[[u32; 3]], edge: &SharpEdge, u: &[u32], v: &[u32], through: [bool; 2]) {
        let [a, b] = self.ends(tris, edge);
        let n = u.len() - 1;
        let mut prev = a;
        for j in 1..=n {
            let next = [0, 1].map(|k| self.mix(a[k], b[k], j, n));
            if u[j - 1] != u[j] {
                self.faces.push([prev[0], next[0], next[1]]);
                if !through[0] {
                    self.rim.insert((u[j], u[j - 1]), [next[0], prev[0]]);
                }
            }
            if v[j - 1] != v[j] {
                self.faces.push([prev[0], next[1], prev[1]]);
                if !through[1] {
                    self.rim.insert((v[j - 1], v[j]), [prev[1], next[1]]);
                }
            }
            prev = next;
        }
    }

    fn cap(&mut self, ring: &[u32], rings: usize) {
        let n = ring.len();
        let rim: Vec<_> = (0..n).map(|i| self.rim[&(ring[i], ring[(i + 1) % n])]).collect();
        if n == 3 {
            // A single triangle has just one color at a corner where two strips can disagree.
            let face = [0, 1, 2].map(|k| self.mix(rim[(k + 2) % 3][1], rim[k][0], 1, 2));
            self.faces.push(face);
            return;
        }
        // Each wedge starts with its own two colors so radial seams meet only at the center.
        let center = self.center(&rim);
        let mut outer = rim.clone();
        for j in 1..rings {
            for (edge, base) in outer.iter_mut().zip(&rim) {
                let inner = base.map(|c| self.mix(c, center, j, rings));
                self.faces.push([edge[0], edge[1], inner[1]]);
                self.faces.push([edge[0], inner[1], inner[0]]);
                *edge = inner;
            }
        }
        for [a, b] in outer {
            self.faces.push([center, a, b]);
        }
    }

    fn center(&mut self, rim: &[[u32; 2]]) -> u32 {
        let mut sum = [0.0_f64; 4];
        for &i in rim.iter().flatten() {
            for (s, c) in sum.iter_mut().zip(self.color(i)) {
                *s += f64::from(c);
            }
        }
        self.add(sum.map(|s| (s / (rim.len() * 2) as f64) as f32))
    }

    /// Whether the paint of a flat face is one even run over all of it, so that other triangles between
    /// the same corners show the same.
    fn even(&self, faces: &[u32], tris: &[[u32; 3]], at: &[DVec3]) -> bool {
        let place = |f: u32| tris[f as usize].map(|v| at[v as usize]);
        let paint = |f: u32| self.kept[f as usize].map(|i| self.color(i).map(f64::from));
        let twice = |f: u32| {
            let [a, b, c] = place(f);
            (b - a).cross(c - a)
        };
        let Some(&big) = faces.iter().max_by(|&&a, &&b| twice(a).length_squared().total_cmp(&twice(b).length_squared()))
        else {
            return false;
        };
        let ([a, b, c], n, [pa, pb, pc]) = (place(big), twice(big), paint(big));
        let (toward_b, toward_c) = ((c - a).cross(n), n.cross(b - a));
        let size = n.length_squared();
        size > 0.0
            && faces.iter().all(|&f| {
                place(f).iter().zip(paint(f)).all(|(p, have)| {
                    let (s, t) = ((*p - a).dot(toward_b) / size, (*p - a).dot(toward_c) / size);
                    (0..4).all(|k| (pa[k] + (pb[k] - pa[k]) * s + (pc[k] - pa[k]) * t - have[k]).abs() < 1.0 / 512.0)
                })
            })
    }

    fn attach(self, mesh: &mut MeshData) {
        let left = self.fresh.as_deref().unwrap_or(&self.kept);
        let faces = left.iter().chain(&self.faces);
        debug_assert_eq!(mesh.indices.len(), left.len() + self.faces.len());
        let mut copies = csg::FastMap::default();
        mesh.colors = vec![[-1.0; 4]; mesh.positions.len()];
        for (tri, &face) in mesh.indices.iter_mut().zip(faces) {
            for (index, paint) in tri.iter_mut().zip(face) {
                let i = *index as usize;
                let color = self.color(paint);
                if mesh.colors[i][0] < 0.0 {
                    mesh.colors[i] = color;
                } else if mesh.colors[i] != color {
                    *index = *copies.entry((*index, color.map(f32::to_bits))).or_insert_with(|| {
                        let j = mesh.positions.len() as u32;
                        mesh.positions.push(mesh.positions[i]);
                        mesh.normals.push(mesh.normals[i]);
                        mesh.uvs.push(mesh.uvs[i]);
                        mesh.colors.push(color);
                        j
                    });
                }
            }
        }
    }
}

// A face that kept its triangles can keep its texture placement too.
// Strips and refilled faces still use the generated projection. Separate
// their vertices from a retained chart, and keep both sides of a UV seam.
fn keep_patch_uvs(mesh: &mut MeshData, source: impl Iterator<Item = Option<[[f32; 2]; 3]>> + Clone) {
    let mut taken = vec![false; mesh.positions.len()];
    for (t, old) in mesh.indices.iter().zip(source.clone()) {
        if old.is_none() {
            for &v in t {
                taken[v as usize] = true;
            }
        }
    }
    let mut copies = csg::FastMap::default();
    for (t, old) in mesh.indices.iter_mut().zip(source) {
        let Some(uvs) = old else { continue };
        for (v, uv) in t.iter_mut().zip(uvs) {
            let i = *v as usize;
            if !taken[i] {
                mesh.uvs[i] = uv;
                taken[i] = true;
            } else if mesh.uvs[i] != uv {
                *v = *copies.entry((*v, uv.map(f32::to_bits))).or_insert_with(|| {
                    let id = mesh.positions.len() as u32;
                    mesh.positions.push(mesh.positions[i]);
                    mesh.normals.push(mesh.normals[i]);
                    mesh.uvs.push(uv);
                    if !mesh.colors.is_empty() {
                        mesh.colors.push(mesh.colors[i]);
                    }
                    id
                });
            }
        }
    }
}

/// The most steps a rounded edge can have; scripts are held to the same.
pub const MAX_STEPS: u32 = 32;

// A narrow triangle can appear to turn through a large angle when its
// height is only one coordinate step. Use a shared flat normal only if
// rounding the positions and the normal can explain every edge's tilt.
fn face_normal([a, b, c]: [DVec3; 3], raw: [u32; 3], normals: &[[f32; 3]]) -> DVec3 {
    let (ab, ac) = (b - a, c - a);
    let cross = ab.cross(ac);
    let measured = cross.normalize_or_zero();
    let span2 = ab.length_squared().max(ac.length_squared()).max((c - b).length_squared());
    // Keep the geometric result for ordinary faces, including smooth shading.
    if normals.is_empty() || cross.length_squared() >= 1e-6 * span2 * span2 {
        return measured;
    }
    let [u, v, w] = raw.map(|i| normals[i as usize]);
    if u != v || u != w {
        return measured;
    }
    let flat = DVec3::from_array(u.map(f64::from)).normalize_or_zero();
    if flat.dot(measured) <= 0.0 {
        return measured;
    }
    let fits = |p: DVec3, q: DVec3| {
        let edge = q - p;
        // Project the rounding error of each endpoint onto the normal,
        // plus the rounding error of the normal onto the edge.
        let error = (p.abs() + q.abs() + edge.abs()).dot(flat.abs()) * (0.5 * f32::EPSILON as f64);
        edge.dot(flat).abs() <= error
    };
    if fits(a, b) && fits(b, c) && fits(c, a) { flat } else { measured }
}

/// Pure-Rust topological edge-bevel/chamfer over closed 2-manifold triangle meshes.
/// Shrinks smooth surface patches along sharp edges (> angle_threshold_deg), stitches each
/// sharp edge with a rounded strip of `segments` steps, and closes the corners.
/// Where an edge is too short for the width, the bevel narrows toward it and keeps its width
/// elsewhere. A flat face is limited by its outline, not by the triangles inside: where those are too
/// thin it gets new ones. A width that would still make the shape pass through itself more than it did before is
/// made smaller all over. Both give a warning.
pub fn bevel_mesh(
    base: &MeshData,
    requested_width: f64,
    segments: u32,
    angle_threshold_deg: f64,
    warnings: &mut Vec<String>,
) -> RezeResult<MeshData> {
    bevel_with_charts(base, requested_width, segments, angle_threshold_deg, false, warnings)
}

pub(crate) fn bevel_with_charts(
    base: &MeshData,
    requested_width: f64,
    segments: u32,
    angle_threshold_deg: f64,
    keep_charts: bool,
    warnings: &mut Vec<String>,
) -> RezeResult<MeshData> {
    base.refuse_uv1("bevel")?;
    BevelPaint::validate(base)?;
    if !base.joints.is_empty() || !base.weights.is_empty() {
        base.validate()?;
    }
    let at_width = |w: f64, narrows: bool, notes: &mut Vec<String>| -> RezeResult<_> {
        let (m, got, known) = bevel_at((base, keep_charts), w, segments, angle_threshold_deg, narrows, true, notes)?;
        // corners move up to 2.2 widths
        let at = fold::worse(&m, &[base], fold::Step::Moves(got * 2.2));
        Ok(((m, known), got, at))
    };
    if segments == 0 || segments > MAX_STEPS {
        return Err(reze_types::RezeError::invalid(format!(
            "bevel steps must be 1 to {MAX_STEPS}, not {segments}"
        )));
    }
    // Only the new strips and caps need a surface lookup, and only on the accepted result.
    let finish = |(mut mesh, known): (MeshData, usize)| {
        if known < mesh.indices.len() {
            crate::edit::carry_tags_after(&mut mesh, &[base], known);
        }
        mesh
    };
    let mut notes = Vec::new();
    let (mut out, mut got, mut folded) = at_width(requested_width, true, &mut notes)?;
    if folded.is_some() && !notes.is_empty() {
        notes.clear();
        (out, got, folded) = at_width(requested_width, false, &mut notes)?;
    }
    let Some(at) = folded else {
        warnings.append(&mut notes);
        return Ok(finish(out));
    };
    let (mut fits, mut too_wide, mut best) = (0.0, got, None);
    for _ in 0..7 {
        let w = (fits + too_wide) * 0.5;
        match at_width(w, false, &mut Vec::new())? {
            (m, real, None) if real > 0.0 => (fits, best) = (real, Some(m)),
            _ => too_wide = w,
        }
    }
    let asked = requested_width * 1000.0;
    warnings.push(match &best {
        Some(_) => format!(
            "BevelWarning: requested bevel {asked:.3} mm clamped to {:.3} mm to prevent self-intersection near {}",
            fits * 1000.0,
            fold::place(at)
        ),
        None => format!("BevelWarning: requested bevel {asked:.3} mm cannot fit near {}; skipped", fold::place(at)),
    });
    Ok(best.map(finish).unwrap_or_else(|| base.clone()))
}

/// The beveled shape, its largest actual width and how many leading faces have a known source.
/// With `narrows` the width may differ from corner to corner, else the tightest place sets it for all.
fn bevel_at(
    (base, keep_charts): (&MeshData, bool),
    requested_width: f64,
    segments: u32,
    angle_threshold_deg: f64,
    narrows: bool,
    refill: bool,
    warnings: &mut Vec<String>,
) -> RezeResult<(MeshData, f64, usize)> {
    if requested_width <= 0.0 || !requested_width.is_finite() {
        return Err(reze_types::RezeError::invalid(
            "bevel width must be positive and finite",
        ));
    }
    if !angle_threshold_deg.is_finite() {
        return Err(reze_types::RezeError::invalid(
            "bevel angle_threshold_deg must be finite",
        ));
    }
    if base.indices.is_empty() {
        return Ok((base.clone(), 0.0, base.indices.len()));
    }
    let n_pos = base.positions.len();
    for (vi, p) in base.positions.iter().enumerate() {
        if !p.iter().all(|v| v.is_finite()) {
            return Err(reze_types::RezeError::geom(format!(
                "bevel vertex {vi} has non-finite position {p:?}"
            )));
        }
    }
    for (ti, tri) in base.indices.iter().enumerate() {
        if tri[0] as usize >= n_pos || tri[1] as usize >= n_pos || tri[2] as usize >= n_pos {
            return Err(reze_types::RezeError::geom(format!(
                "bevel triangle {ti} has out-of-bounds vertex index {tri:?} (positions len {n_pos})"
            )));
        }
    }

    // 1. Weld positions into unique topological vertices. For a rounded seam, use a grid
    // of 0.01 mm on a shape of 1 m or more, finer on a smaller one.
    let (lo, hi) = base.bounds();
    let size = DVec3::from_array([0, 1, 2].map(|k| (hi[k] - lo[k]) as f64)).length();
    let reach = lo.iter().chain(&hi).fold(size, |r, x| r.max(x.abs() as f64));
    let mut corner = csg::equal_points(base);
    if !csg::each_edge_has_two_sides(base, &corner) {
        csg::weld_rounded_seams(base, &mut corner, 1e5 / size.clamp(1e-4, 1.0));
    }
    let mut v_pos: Vec<DVec3> = Vec::with_capacity(n_pos);
    let mut orig_to_v: Vec<u32> = Vec::with_capacity(n_pos);
    for (i, &c) in corner.iter().enumerate() {
        // a corner always points at itself or an earlier vertex
        orig_to_v.push(if c as usize == i { v_pos.len() as u32 } else { orig_to_v[c as usize] });
        if c as usize == i {
            v_pos.push(DVec3::from_array(base.positions[i].map(f64::from)));
        }
    }
    drop(corner);
    let n_verts = v_pos.len();

    let welded = |tri: &[u32; 3]| {
        let [a, b, c] = tri.map(|i| orig_to_v[i as usize]);
        (a != b && b != c && c != a).then_some([a, b, c])
    };
    let mut tris: Vec<[u32; 3]> = Vec::with_capacity(base.indices.len());
    tris.extend(base.indices.iter().filter_map(welded));
    if tris.is_empty() {
        warnings.push("BevelWarning: mesh has no non-degenerate triangles".into());
        return Ok((base.clone(), 0.0, base.indices.len()));
    }
    let n_tris = tris.len();

    // 2. Parallel face normals + flat sorted half-edge adjacency (zero BTreeMap / HashMap)
    let mut kept = std::borrow::Cow::Borrowed(base.indices.as_slice());
    if n_tris != base.indices.len() {
        kept.to_mut().retain(|t| welded(t).is_some());
    }
    let normals = if base.normals.len() == n_pos { base.normals.as_slice() } else { &[] };
    let face_normals: Vec<DVec3> = tris
        .par_iter()
        .zip(kept.par_iter())
        .map(|(tri, raw)| face_normal(tri.map(|v| v_pos[v as usize]), *raw, normals))
        .collect();

    let mut half_edges: Vec<HalfEdge> = Vec::with_capacity(n_tris * 3);
    for (fi, &tri) in tris.iter().enumerate() {
        let f = fi as u32;
        for k in 0..3 {
            let u = tri[k];
            let v = tri[(k + 1) % 3];
            half_edges.push(HalfEdge {
                key: edge_key_u32(u, v),
                dir_u: u,
                face: f,
                edge_slot: k as u8,
            });
        }
    }
    half_edges.par_sort_unstable_by_key(|h| (h.key, h.face, h.edge_slot));

    // 3. Verify closed 2-manifold & identify sharp edges in one linear scan
    let cos_thresh = angle_threshold_deg.clamp(0.0, 180.0).to_radians().cos();
    let mut face_opp = vec![[u32::MAX; 3]; n_tris];
    let mut face_sharp = vec![[false; 3]; n_tris];
    let mut sharp_edges: Vec<SharpEdge> = Vec::new();
    let mut vert_on_sharp = vec![false; n_verts];

    let mut i = 0usize;
    while i < half_edges.len() {
        let key = half_edges[i].key;
        let mut j = i + 1;
        while j < half_edges.len() && half_edges[j].key == key {
            j += 1;
        }
        let count = j - i;
        if count != 2 {
            for a in i..j {
                for b in (a + 1)..j {
                    if half_edges[a].dir_u == half_edges[b].dir_u {
                        return Err(reze_types::RezeError::geom(
                            "bevel requires a closed 2-manifold mesh (non-manifold half-edge detected)",
                        ));
                    }
                }
            }
            return Err(reze_types::RezeError::geom(format!(
                "bevel requires a closed 2-manifold mesh (found edge with {count} incident faces)"
            )));
        }
        let h0 = half_edges[i];
        let h1 = half_edges[i + 1];
        if h0.dir_u == h1.dir_u {
            return Err(reze_types::RezeError::geom(
                "bevel requires a closed 2-manifold mesh (non-manifold half-edge detected)",
            ));
        }
        face_opp[h0.face as usize][h0.edge_slot as usize] = h1.face;
        face_opp[h1.face as usize][h1.edge_slot as usize] = h0.face;

        let dot = face_normals[h0.face as usize]
            .dot(face_normals[h1.face as usize])
            .clamp(-1.0, 1.0);
        if dot < cos_thresh - 1e-6 {
            face_sharp[h0.face as usize][h0.edge_slot as usize] = true;
            face_sharp[h1.face as usize][h1.edge_slot as usize] = true;
            let u = (key >> 32) as u32;
            let v = key as u32;
            let (f_uv, f_vu) = if h0.dir_u == u {
                (h0.face, h1.face)
            } else {
                (h1.face, h0.face)
            };
            sharp_edges.push(SharpEdge { u, v, f_uv, f_vu });
            vert_on_sharp[u as usize] = true;
            vert_on_sharp[v as usize] = true;
        }
        i = j;
    }
    drop(half_edges);

    if sharp_edges.is_empty() {
        return Ok((base.clone(), 0.0, base.indices.len()));
    }

    let mut skin = skin::Skin::bind(base, &orig_to_v, n_verts)?;

    // 4. Group faces into smooth surface patches via O(1) array-indexed BFS
    let mut patch_of_face = vec![u32::MAX; n_tris];
    let mut num_patches = 0u32;
    let mut stack = Vec::with_capacity(64);
    for start in 0..n_tris {
        if patch_of_face[start] != u32::MAX {
            continue;
        }
        let pid = num_patches;
        num_patches += 1;
        stack.clear();
        stack.push(start);
        patch_of_face[start] = pid;
        while let Some(fi) = stack.pop() {
            for k in 0..3 {
                if !face_sharp[fi][k] {
                    let nf = face_opp[fi][k] as usize;
                    if patch_of_face[nf] == u32::MAX {
                        patch_of_face[nf] = pid;
                        stack.push(nf);
                    }
                }
            }
        }
    }
    drop(face_opp);

    // A new set of diagonals cannot recover an interior material or
    // face name from the outline. Keep the triangles of mixed patches.
    let source_faces = || base.indices.iter().enumerate()
        .filter(|(_, t)| n_tris == base.indices.len() || welded(t).is_some())
        .zip(&patch_of_face);
    let tag = |i: usize| base.mat_slots.get(i).copied().unwrap_or(0);
    let mut mixed = std::collections::HashSet::new();
    let mut patch_tags = Vec::new();
    if base.mat_slots.iter().any(|&s| s != 0) {
        patch_tags.resize(num_patches as usize, None);
        for ((i, _), &pid) in source_faces() {
            let slot = tag(i);
            if patch_tags[pid as usize].replace(slot).is_some_and(|other| other != slot) {
                mixed.insert(pid);
            }
        }
    }

    // 5. Compute offset positions ONLY for vertices on sharp edges (interior vertices have step = 0)
    let mut patch_vert_sharp_dirs: HashMap<(u32, u32), Vec<(DVec3, DVec3)>> = HashMap::new();
    let mut patch_vert_n_sum: HashMap<(u32, u32), DVec3> = HashMap::new();

    for (fi, &tri) in tris.iter().enumerate() {
        if !vert_on_sharp[tri[0] as usize]
            && !vert_on_sharp[tri[1] as usize]
            && !vert_on_sharp[tri[2] as usize]
        {
            continue;
        }
        let pid = patch_of_face[fi];
        let fnrm = face_normals[fi];
        for k in 0..3 {
            let u = tri[k];
            let v = tri[(k + 1) % 3];
            if vert_on_sharp[u as usize] {
                *patch_vert_n_sum.entry((pid, u)).or_insert(DVec3::ZERO) += fnrm;
            }
            if face_sharp[fi][k] {
                let ed = (v_pos[v as usize] - v_pos[u as usize]).normalize_or_zero();
                let inward = fnrm.cross(ed).normalize_or_zero();
                patch_vert_sharp_dirs
                    .entry((pid, u))
                    .or_default()
                    .push((inward, fnrm));
                patch_vert_sharp_dirs
                    .entry((pid, v))
                    .or_default()
                    .push((inward, fnrm));
            }
        }
    }

    // How far each corner moves per meter of bevel width.
    let mut corner_step: HashMap<(u32, u32), DVec3> = HashMap::with_capacity(patch_vert_n_sum.len());
    let mut corner_normal: HashMap<(u32, u32), DVec3> = HashMap::with_capacity(patch_vert_n_sum.len());
    for (&(pid, vi), &around) in &patch_vert_n_sum {
        let pn = around.normalize_or_zero();
        corner_normal.insert((pid, vi), pn);
        let mut step = DVec3::ZERO;
        if let Some(dirs) = patch_vert_sharp_dirs.get(&(pid, vi)) {
            let mut sum_in = DVec3::ZERO;
            let mut unique_dirs: Vec<DVec3> = Vec::new();
            for &(d, _) in dirs {
                if !unique_dirs.iter().any(|u| u.dot(d) > 0.995) {
                    unique_dirs.push(d);
                    sum_in += d;
                }
            }
            let in_proj = (sum_in - pn * sum_in.dot(pn)).normalize_or_zero();
            if in_proj.length_squared() > 1e-12 {
                let min_cos = unique_dirs
                    .iter()
                    .map(|u| u.dot(in_proj).abs())
                    .fold(1.0f64, f64::min)
                    .max(0.4);
                step = in_proj * (1.0 / min_cos).min(2.2);
            }
        }
        corner_step.insert((pid, vi), step);
    }

    let segs = segments as usize;
    let mut charts = (keep_charts && base.uvs.len() == n_pos && base.uvs.iter().any(|uv| *uv != [0.; 2]))
        .then(|| charts::Charts::new(base, kept.clone()));
    let mut paint = (!base.colors.is_empty()).then(|| BevelPaint {
        source: &base.colors,
        kept,
        fresh: None,
        colors: Vec::with_capacity(sharp_edges.len() * (segs - 1) * 2),
        faces: Vec::with_capacity(sharp_edges.len() * segs * 2),
        rim: csg::FastMap::default(),
    });

    // How far each triangle that touches a sharp edge can go, as a share of the widths at its corners
    let by_triangle = |width: &(dyn Fn(u32) -> f64 + Sync)| -> Vec<f64> {
        let share = |(fi, tri): (usize, &[u32; 3])| {
            if !vert_on_sharp[tri[0] as usize]
                && !vert_on_sharp[tri[1] as usize]
                && !vert_on_sharp[tri[2] as usize]
            {
                return f64::INFINITY;
            }
            let pid = patch_of_face[fi];
            let o = tri.map(|vi| {
                if vert_on_sharp[vi as usize] {
                    corner_step.get(&(pid, vi)).copied().unwrap_or(DVec3::ZERO) * width(vi)
                } else {
                    DVec3::ZERO
                }
            });
            if o[0] == DVec3::ZERO && o[1] == DVec3::ZERO && o[2] == DVec3::ZERO {
                return f64::INFINITY;
            }
            let (e1, e2) = (
                v_pos[tri[1] as usize] - v_pos[tri[0] as usize],
                v_pos[tri[2] as usize] - v_pos[tri[0] as usize],
            );
            let (d1, d2) = (o[1] - o[0], o[2] - o[0]);
            let n = face_normals[fi];
            let c = n.dot(e1.cross(e2));
            if c < 1e-14 {
                return f64::INFINITY;
            }
            let b = n.dot(e1.cross(d2) + d1.cross(e2));
            let a = n.dot(d1.cross(d2));
            first_zero(a, b, c) * 0.9
        };
        tris.par_iter().enumerate().map(share).collect()
    };
    let mut shares = by_triangle(&|_| 1.0);

    // Flat faces whose triangles are too thin for the width, but whose outline has more room
    let mut flats: Vec<refill::Flat> = Vec::new();
    let mut ties: Vec<refill::Tie> = Vec::new();
    if refill {
        let mut thin: BTreeMap<u32, (f64, Vec<u32>)> = BTreeMap::new();
        for (f, &s) in shares.iter().enumerate().filter(|(_, s)| **s < requested_width) {
            let least = &mut thin.entry(patch_of_face[f]).or_insert((f64::INFINITY, Vec::new())).0;
            *least = least.min(s);
        }
        if !thin.is_empty() {
            for (f, pid) in patch_of_face.iter().enumerate() {
                if let Some((_, faces)) = thin.get_mut(pid) {
                    faces.push(f as u32);
                }
            }
        }
        for (pid, (least, faces)) in thin {
            if mixed.contains(&pid) {
                continue;
            }
            let Some(flat) = refill::Flat::new(pid, &faces, &tris, &v_pos, &face_sharp, reach) else { continue };
            if paint.as_ref().is_some_and(|p| !p.even(&faces, &tris, &v_pos))
                || skin.as_ref().is_some_and(|s| !s.uniform(&faces, &tris))
            {
                continue;
            }
            if charts.as_mut().is_some_and(|c| !c.can_refill(pid, &faces)) {
                continue;
            }
            let step = |v: u32| corner_step.get(&(pid, v)).copied().unwrap_or(DVec3::ZERO);
            let mut own = flat.ties(&v_pos, &step, requested_width);
            let room = own.par_iter().map(|t| t.room(&|_| 1.0)).reduce(|| f64::INFINITY, f64::min);
            if room > least * 1.01 {
                faces.iter().for_each(|&f| shares[f as usize] = f64::INFINITY);
                flats.push(flat);
                ties.append(&mut own);
            }
        }
    }
    let renewed: std::collections::HashSet<u32> = flats.iter().map(|f| f.patch).collect();
    shares.par_extend(ties.par_iter().map(|t| t.room(&|_| 1.0)));
    // what limits the width: triangles, then parts of the outlines
    let mut limits = std::borrow::Cow::Borrowed(tris.as_slice());
    if !ties.is_empty() {
        limits.to_mut().extend(ties.iter().map(|t| t.v));
    }
    let room = |width: &(dyn Fn(u32) -> f64 + Sync)| -> Vec<f64> {
        let mut out = by_triangle(width);
        if !flats.is_empty() {
            for (s, pid) in out.iter_mut().zip(&patch_of_face) {
                if renewed.contains(pid) {
                    *s = f64::INFINITY;
                }
            }
            out.par_extend(ties.par_iter().map(|t| t.room(width)));
        }
        out
    };
    let (tight, safe_max) = shares.iter().copied().enumerate().fold((0, f64::INFINITY), |a, b| if b.1 < a.1 { b } else { a });
    let near = || fold::place(limits[tight].iter().map(|&v| v_pos[v as usize]).sum::<DVec3>() / 3.0);

    if safe_max < 1e-6 {
        warnings.push(format!(
            "BevelWarning: requested bevel {:.3} mm cannot fit edge geometry near {}; skipped",
            requested_width * 1000.0,
            near()
        ));
        return Ok((base.clone(), 0.0, base.indices.len()));
    }

    let told = warnings.len();
    let local = (narrows && requested_width > safe_max)
        .then(|| narrowed(&limits, &v_pos, &vert_on_sharp, requested_width, &room))
        .flatten();
    let eff_width = if let Some(width) = &local {
        let least = width.iter().copied().fold(f64::INFINITY, f64::min);
        warnings.push(format!(
            "BevelWarning: requested bevel {:.3} mm clamped to {:.3} mm near {}, where an edge is too short; it widens to the full width away from there",
            requested_width * 1000.0,
            least * 1000.0,
            near()
        ));
        requested_width
    } else if requested_width > safe_max {
        warnings.push(format!(
            "BevelWarning: requested bevel {:.3} mm clamped to {:.3} mm to prevent self-intersection near {}",
            requested_width * 1000.0,
            safe_max * 1000.0,
            near()
        ));
        safe_max
    } else {
        requested_width
    };

    let corner_pos: HashMap<(u32, u32), DVec3> = corner_step
        .iter()
        .map(|(&(pid, vi), &step)| {
            let w = local.as_ref().map_or(eff_width, |l| l[vi as usize]);
            ((pid, vi), v_pos[vi as usize] + step * w)
        })
        .collect();

    // 6. Emit shrunken patch faces (O(1) direct array for interior verts, HashMap only for sharp verts)
    let mut out_positions: Vec<[f32; 3]> = Vec::with_capacity(n_verts + sharp_edges.len() * 4);
    let mut out_indices: Vec<[u32; 3]> = Vec::with_capacity(n_tris + sharp_edges.len() * 4);
    // Output number and patch of each point away from sharp edges.
    let mut interior_out_idx = vec![(u32::MAX, 0u32); n_verts];
    let mut corner_idx_map: HashMap<(u32, u32), u32> = HashMap::with_capacity(corner_pos.len());

    #[inline]
    fn get_corner(
        pid: u32,
        vi: u32,
        vert_on_sharp: &[bool],
        v_pos: &[DVec3],
        interior_out_idx: &mut [(u32, u32)],
        corner_pos: &HashMap<(u32, u32), DVec3>,
        corner_idx_map: &mut HashMap<(u32, u32), u32>,
        out_positions: &mut Vec<[f32; 3]>,
    ) -> u32 {
        if !vert_on_sharp[vi as usize] {
            let (cur, owner) = interior_out_idx[vi as usize];
            if cur != u32::MAX && owner == pid {
                return cur;
            }
            // Two patches can touch at one point without sharing an edge: each gets its own.
            if cur != u32::MAX {
                return *corner_idx_map.entry((pid, vi)).or_insert_with(|| {
                    out_positions.push(pos3(v_pos[vi as usize]));
                    out_positions.len() as u32 - 1
                });
            }
            let idx = out_positions.len() as u32;
            out_positions.push(pos3(v_pos[vi as usize]));
            interior_out_idx[vi as usize] = (idx, pid);
            return idx;
        }
        if let Some(&idx) = corner_idx_map.get(&(pid, vi)) {
            idx
        } else {
            let p = corner_pos[&(pid, vi)];
            let idx = out_positions.len() as u32;
            out_positions.push(pos3(p));
            corner_idx_map.insert((pid, vi), idx);
            idx
        }
    }

    // what is left of the old faces: old triangles, then the new ones of flat faces
    let mut left = std::borrow::Cow::Borrowed(tris.as_slice());
    let mut left_patch = std::borrow::Cow::Borrowed(patch_of_face.as_slice());
    let mut left_normal = std::borrow::Cow::Borrowed(face_normals.as_slice());
    if !flats.is_empty() {
        let stays = |f: &usize| !renewed.contains(&patch_of_face[*f]);
        let old: Vec<usize> = (0..n_tris).filter(stays).collect();
        let (mut t, mut p, mut n): (Vec<_>, Vec<_>, Vec<_>) =
            (old.iter().map(|&f| tris[f]).collect(), old.iter().map(|&f| patch_of_face[f]).collect(), old.iter().map(|&f| face_normals[f]).collect());
        for flat in &flats {
            // where the points really end up, in single precision
            let place = |v: u32| DVec3::from_array(pos3(corner_pos[&(flat.patch, v)]).map(f64::from));
            let Some(new) = flat.fill(&place, reach) else {
                warnings.truncate(told);
                return bevel_at((base, keep_charts), requested_width, segments, angle_threshold_deg, narrows, false, warnings);
            };
            p.resize(p.len() + new.len(), flat.patch);
            n.resize(n.len() + new.len(), flat.normal);
            t.extend(new);
        }
        if let Some(paint) = &mut paint {
            let mut at: HashMap<(u32, u32), u32> = HashMap::new();
            for f in (0..n_tris).filter(|f| !stays(f)) {
                for k in 0..3 {
                    at.entry((patch_of_face[f], tris[f][k])).or_insert(paint.kept[f][k]);
                }
            }
            let mut fresh: Vec<[u32; 3]> = old.iter().map(|&f| paint.kept[f]).collect();
            fresh.extend((old.len()..t.len()).map(|i| t[i].map(|v| at[&(p[i], v)])));
            paint.fresh = Some(fresh);
        }
        if let Some(c) = &mut charts {
            c.refilled(&old, &p[old.len()..]);
        }
        (left, left_patch, left_normal) = (t.into(), p.into(), n.into());
    }

    for (fi, &tri) in left.iter().enumerate() {
        let pid = left_patch[fi];
        let a = get_corner(
            pid,
            tri[0],
            &vert_on_sharp,
            &v_pos,
            &mut interior_out_idx,
            &corner_pos,
            &mut corner_idx_map,
            &mut out_positions,
        );
        let b = get_corner(
            pid,
            tri[1],
            &vert_on_sharp,
            &v_pos,
            &mut interior_out_idx,
            &corner_pos,
            &mut corner_idx_map,
            &mut out_positions,
        );
        let c = get_corner(
            pid,
            tri[2],
            &vert_on_sharp,
            &v_pos,
            &mut interior_out_idx,
            &corner_pos,
            &mut corner_idx_map,
            &mut out_positions,
        );
        out_indices.push([a, b, c]);
    }

    if let Some(s) = &mut skin {
        s.faces(out_positions.len(), &left, &out_indices);
    }

    // The shading of each point made: for what is left of a face its own normal, by angle where the
    // face is curved.
    let mut shade = vec![DVec3::ZERO; out_positions.len()];
    for (fi, (tri, made)) in left.iter().zip(&out_indices).enumerate() {
        let p = tri.map(|v| v_pos[v as usize]);
        for k in 0..3 {
            let (d, e) = (p[(k + 1) % 3] - p[k], p[(k + 2) % 3] - p[k]);
            let angle = d.normalize_or_zero().dot(e.normalize_or_zero()).clamp(-1.0, 1.0).acos();
            shade[made[k] as usize] += left_normal[fi] * angle;
        }
    }
    shade.iter_mut().for_each(|n| *n = n.normalize_or_zero());
    if let Some(c) = &mut charts {
        c.panels(&out_indices, &out_positions);
    }

    // Rounded strips along the sharp edges, each a true arc touching both faces.
    let mut sharp_at: HashMap<u32, Vec<(u32, u32)>> = HashMap::new();
    for se in &sharp_edges {
        let (p, q) = (patch_of_face[se.f_uv as usize], patch_of_face[se.f_vu as usize]);
        for vi in [se.u, se.v] {
            sharp_at.entry(vi).or_default().push((p.min(q), p.max(q)));
        }
    }
    let runs_on = |vi: u32| matches!(sharp_at[&vi][..], [a, b] if a == b && a.0 != a.1);
    let mut shared_rows: HashMap<u32, (u32, Vec<u32>)> = HashMap::new();
    let mut row_normal: HashMap<u32, DVec3> = HashMap::new();
    let mut vert_bevel_edges: BTreeMap<u32, Vec<(u32, u32)>> = BTreeMap::new();

    for se in &sharp_edges {
        let (u, v) = (se.u, se.v);
        let p_uv = patch_of_face[se.f_uv as usize];
        let p_vu = patch_of_face[se.f_vu as usize];
        let along = (v_pos[v as usize] - v_pos[u as usize]).normalize_or_zero();

        let mut row = |vi: u32| -> Vec<u32> {
            if let Some((first, row)) = shared_rows.get(&vi) {
                let mut row = row.clone();
                if *first != p_uv {
                    row.reverse();
                }
                return row;
            }
            let a = get_corner(
                p_uv,
                vi,
                &vert_on_sharp,
                &v_pos,
                &mut interior_out_idx,
                &corner_pos,
                &mut corner_idx_map,
                &mut out_positions,
            );
            let b = get_corner(
                p_vu,
                vi,
                &vert_on_sharp,
                &v_pos,
                &mut interior_out_idx,
                &corner_pos,
                &mut corner_idx_map,
                &mut out_positions,
            );
            let (na, nb) = (corner_normal[&(p_uv, vi)], corner_normal[&(p_vu, vi)]);
            row_normal.insert(a, na);
            row_normal.insert(b, nb);
            let (sa, sb) = (shade[a as usize], shade[b as usize]);
            if a == b {
                return vec![a; segs + 1];
            }
            let (pa, pb) = (corner_pos[&(p_uv, vi)], corner_pos[&(p_vu, vi)]);
            let through = runs_on(vi);
            let tip = if through {
                v_pos[vi as usize]
            } else {
                v_pos[vi as usize] + along * ((pa + pb) * 0.5 - v_pos[vi as usize]).dot(along)
            };
            let turn = na.dot(nb).clamp(-1.0, 1.0).acos();
            let weight = (turn * 0.5).cos();
            let mut row = vec![a];
            for s in 1..segs {
                let f = s as f64 / segs as f64;
                let (x, y) = ((f * turn * 0.5).sin(), ((1.0 - f) * turn * 0.5).sin());
                let t = if x + y > 1e-9 { x / (x + y) } else { f };
                let (i, j, k) = ((1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t) * weight, t * t);
                let idx = out_positions.len() as u32;
                out_positions.push(pos3((pa * i + tip * j + pb * k) / (i + j + k)));
                if let Some(s) = &mut skin {
                    s.push(vi);
                }
                row_normal.insert(idx, turn_toward(na, nb, f));
                shade.push(turn_toward(sa, sb, f));
                row.push(idx);
            }
            row.push(b);
            if through {
                shared_rows.insert(vi, (p_uv, row.clone()));
            }
            row
        };
        let (ru, rv) = (row(u), row(v));
        if let Some(c) = &mut charts {
            c.strip(&tris, se, [&ru, &rv], &out_positions, p_uv < p_vu, [runs_on(u), runs_on(v)]);
        }
        if let Some(p) = &mut paint {
            p.strip(&tris, se, &ru, &rv, [runs_on(u), runs_on(v)]);
        }
        for s in 0..segs {
            let (a0, a1, b0, b1) = (ru[s], rv[s], ru[s + 1], rv[s + 1]);
            if a0 != b0 {
                out_indices.push([a0, b0, b1]);
                vert_bevel_edges.entry(u).or_default().push((b0, a0));
            }
            if a1 != b1 {
                out_indices.push([a0, b1, a1]);
                vert_bevel_edges.entry(v).or_default().push((a1, b1));
            }
        }
    }

    // Close the hole left at each vertex where bevel edges meet
    for (vi, directed_edges) in vert_bevel_edges {
        if runs_on(vi) {
            continue;
        }
        for ring in loops(&directed_edges) {
            if ring.len() < 3 {
                continue;
            }
            if ring.len() == 3 {
                out_indices.push([ring[0], ring[1], ring[2]]);
                if let Some(c) = &mut charts {
                    c.cap(&ring, 1);
                }
                if let Some(p) = &mut paint {
                    p.cap(&ring, 1);
                }
                continue;
            }
            let m = ring.len();
            let at: Vec<DVec3> = ring
                .iter()
                .map(|&i| DVec3::from_array(out_positions[i as usize].map(f64::from)))
                .collect();
            let ns: Vec<DVec3> = ring.iter().map(|i| row_normal[i]).collect();
            let mid = at.iter().sum::<DVec3>() / m as f64;
            let mean_n = ns.iter().sum::<DVec3>() / m as f64;
            let top = mean_n.normalize_or_zero();
            let spread: f64 = ns.iter().map(|n| (*n - mean_n).length_squared()).sum();
            let radius = if segs > 1 && spread > 1e-9 && top != DVec3::ZERO {
                at.iter().zip(&ns).map(|(p, n)| (*p - mid).dot(*n - mean_n)).sum::<f64>() / spread
            } else {
                0.0
            };
            let center = mid - mean_n * radius;
            let rings = if radius == 0.0 { 1 } else { segs.div_ceil(2) };
            if let Some(p) = &mut paint {
                p.cap(&ring, rings);
            }
            if let Some(c) = &mut charts {
                c.cap(&ring, rings);
            }
            let mut outer = ring.clone();
            for j in 1..rings {
                let t = j as f64 / rings as f64;
                let base = out_positions.len() as u32;
                for k in 0..m {
                    shade.push(turn_toward(shade[ring[k] as usize], top, t));
                    let leftover = at[k] - center - ns[k] * radius;
                    let p = center + turn_toward(ns[k], top, t) * radius + leftover * (1.0 - t);
                    out_positions.push(pos3(p));
                    if let Some(s) = &mut skin {
                        s.push(vi);
                    }
                }
                let inner: Vec<u32> = (base..base + m as u32).collect();
                for k in 0..m {
                    let l = (k + 1) % m;
                    out_indices.push([outer[k], outer[l], inner[l]]);
                    out_indices.push([outer[k], inner[l], inner[k]]);
                }
                outer = inner;
            }
            let c_idx = out_positions.len() as u32;
            shade.push(top);
            out_positions.push(pos3(center + top * radius));
            if let Some(s) = &mut skin {
                s.push(vi);
            }
            for k in 0..m {
                out_indices.push([c_idx, outer[k], outer[(k + 1) % m]]);
            }
        }
    }

    if let Some(p) = &mut paint {
        p.rim = csg::FastMap::default();
    }

    // uneven widths can turn what is left of a small face away from its shading; then all corners get
    // the same width
    let turned = |t: usize| {
        let p = out_indices[t].map(|i| DVec3::from_array(out_positions[i as usize].map(f64::from)));
        let long = p[0].distance(p[1]).max(p[1].distance(p[2])).max(p[2].distance(p[0]));
        let n = (p[1] - p[0]).cross(p[2] - p[0]);
        n.length() > 1e-4 * long * long && out_indices[t].iter().any(|i| n.normalize().dot(shade[*i as usize]) < -0.04)
    };
    if local.is_some() && (0..left.len()).any(turned) {
        warnings.truncate(told);
        return bevel_at((base, keep_charts), requested_width, segments, angle_threshold_deg, false, refill, warnings);
    }

    let uvs = vec![[0.0, 0.0]; out_positions.len()];
    let normals = vec![[0.0, 1.0, 0.0]; out_positions.len()];
    let mut mat_slots = vec![0; out_indices.len()];
    if !patch_tags.is_empty() {
        // A shrunken triangle can move over a different source triangle.
        // Keep exact tags on surviving faces and the common tag on each refill.
        let mut old = source_faces().filter(|(_, pid)| !renewed.contains(*pid));
        for (slot, &pid) in mat_slots.iter_mut().zip(left_patch.iter()) {
            *slot = if renewed.contains(&pid) {
                patch_tags[pid as usize].unwrap_or(0)
            } else {
                old.next().map_or(0, |((i, _), _)| tag(i))
            };
        }
    }
    let made = out_indices.clone();
    let mut mesh = MeshData {
        positions: out_positions,
        indices: out_indices,
        normals,
        uvs,
        mat_slots,
        closed: true,
        ..Default::default()
    };
    if charts.is_none() {
        crate::normals_uv::apply_project_uv(&mut mesh, reze_ops::UvMode::Box, 1.0)?;
    }
    let crease = angle_threshold_deg.max(50.0);
    let mut mesh = crate::normals_uv::apply_weighted_normals(&mesh, crease, true)?;
    set_shading(&mut mesh, &made, left.len(), &shade, crease.to_radians().cos())?;
    let kept_charts = charts.is_some();
    if let Some(c) = charts {
        c.attach(&mut mesh);
    }
    if let Some(p) = paint {
        p.attach(&mut mesh);
    }
    // Kept charts have already placed every corner.
    if !kept_charts && !mixed.is_empty() && base.uvs.len() == n_pos {
        // The original triangles still present come first, in source order.
        let charts = source_faces().filter(|(_, pid)| !renewed.contains(*pid)).map(|((_, t), &pid)| {
            if !mixed.contains(&pid) {
                return None;
            }
            let uv = t.map(|v| base.uvs[v as usize]);
            (uv.iter().any(|p| *p != [0.; 2]) && uv.iter().flatten().all(|x| x.is_finite())).then_some(uv)
        });
        keep_patch_uvs(&mut mesh, charts.chain(std::iter::repeat(None)));
    }
    if let Some(s) = skin {
        s.attach(&mut mesh, &made);
    }
    Ok((mesh, eff_width, left.len()))
}

/// A width for each corner: `asked`, and less only around `limits` too small for it: triangles, or a
/// side of an outline with a point it could meet. `None` when no
/// corner keeps the full width, or some corner has no room at all.
fn narrowed(
    limits: &[[u32; 3]],
    at: &[DVec3],
    sharp: &[bool],
    asked: f64,
    room: &dyn Fn(&(dyn Fn(u32) -> f64 + Sync)) -> Vec<f64>,
) -> Option<Vec<f64>> {
    let mut width = vec![asked; sharp.len()];
    for _ in 0..60 {
        let shares = room(&|v| width[v as usize]);
        let mut next = width.clone();
        for (tri, share) in limits.iter().zip(shares).filter(|(_, s)| *s < 0.999) {
            // a needle is narrowed at its short end only, so its far corner keeps its width
            let far = (0..3).filter(|_| tri[1] != tri[2]).find(|&k| {
                let [a, b, c] = [0, 1, 2].map(|i| at[tri[(k + i) % 3] as usize]);
                2.0 * b.distance(c) < a.distance(b).min(a.distance(c))
            });
            for (_, &v) in tri.iter().enumerate().filter(|(k, _)| Some(*k) != far) {
                next[v as usize] = next[v as usize].min(width[v as usize] * share);
            }
        }
        if next == width {
            let full = width.iter().zip(sharp).any(|(w, s)| *s && *w == asked);
            return full.then_some(width);
        }
        if next.iter().any(|w| *w < 1e-6) {
            return None;
        }
        width = next;
    }
    None
}

/// Gives every corner of `mesh` the shading of the point it was `made` from. The first `faces`
/// triangles are what is left of the old faces; the others stay hard where they turn too far.
fn set_shading(mesh: &mut MeshData, made: &[[u32; 3]], faces: usize, shade: &[DVec3], crease: f64) -> RezeResult<()> {
    let old = mesh.normals.clone();
    let mut first: Vec<Option<[f32; 3]>> = vec![None; mesh.positions.len()];
    let mut copies: HashMap<(u32, [u32; 3]), u32> = HashMap::new();
    for t in 0..mesh.indices.len() {
        let p = mesh.indices[t].map(|i| DVec3::from_array(mesh.positions[i as usize].map(f64::from)));
        let flat = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
        // Separate steps of the arc can land on the same stored point.
        // Check the actual face without imposing a minimum feature size.
        if flat == DVec3::ZERO {
            return Err(reze_types::RezeError::geom(
                "bevel: a triangle collapses at this coordinate precision. Move closer to the origin, use fewer steps or increase the width",
            ));
        }
        for k in 0..3 {
            let i = mesh.indices[t][k];
            let want = shade[made[t][k] as usize];
            let keep = want == DVec3::ZERO || t >= faces && want.dot(flat) < crease;
            let n = if keep { old[i as usize] } else { pos3(want) };
            match first[i as usize] {
                None => {
                    first[i as usize] = Some(n);
                    mesh.normals[i as usize] = n;
                }
                Some(have) if have == n => {}
                Some(_) => {
                    mesh.indices[t][k] = *copies.entry((i, n.map(f32::to_bits))).or_insert_with(|| {
                        mesh.positions.push(mesh.positions[i as usize]);
                        mesh.uvs.push(mesh.uvs[i as usize]);
                        mesh.normals.push(n);
                        mesh.positions.len() as u32 - 1
                    });
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod bench_tests {
    use super::*;
    use crate::eval_geom_op;
    use reze_ops::GeomOp;

    #[test]
    fn bevel_rejects_non_finite_angle_and_preserves_box_manifold_and_volume() {
        let op = GeomOp::Box {
            w: 1.0.into(),
            h: 1.0.into(),
            d: 1.0.into(),
            segs: [4, 4, 4],
        };
        let (base, _) = eval_geom_op(&op, true).expect("box 4x4x4");
        let mut w = Vec::new();
        assert!(bevel_mesh(&base, 0.05, 2, f64::NAN, &mut w).is_err());

        let out = bevel_mesh(&base, 0.05, 2, 30.0, &mut w).expect("bevel box");
        assert!(out.closed);
        assert!(out.signed_volume() > 0.9 && out.signed_volume() < 1.0);
        assert!(out.validate().is_ok());
    }

    #[test]
    #[ignore]
    fn bench_bevel_202k_tris() {
        let op = GeomOp::Box {
            w: 1.0.into(),
            h: 1.0.into(),
            d: 1.0.into(),
            segs: [130, 130, 130],
        };
        let (base, _) = eval_geom_op(&op, true).expect("box 202k");
        assert_eq!(base.indices.len(), 202_800);
        let mut times = Vec::new();
        let mut out_tris = 0usize;
        let mut out_verts = 0usize;
        let mut out_vol = 0.0f64;
        for _ in 0..3 {
            let mut w = Vec::new();
            let t0 = std::time::Instant::now();
            let out = bevel_mesh(&base, 0.002, 2, 30.0, &mut w).expect("bevel");
            times.push(t0.elapsed().as_secs_f64());
            out_tris = out.indices.len();
            out_verts = out.positions.len();
            out_vol = out.signed_volume();
        }
        times.sort_by(|a, b| a.total_cmp(b));
        println!(
            "BEVEL_202K 3r tris={out_tris} verts={out_verts} min={:.3}s med={:.3}s max={:.3}s vol={out_vol:.6}",
            times[0], times[1], times[2]
        );
    }
}
