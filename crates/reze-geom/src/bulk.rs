//! Work on very large meshes: every step here runs on all cores, makes no spare copy of the mesh
//! and gives bit for bit the same answer on any number of cores.

use glam::{DMat3, DQuat, DVec3};
use rayon::prelude::*;
use reze_types::{MeshData, RezeError, RezeResult};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// Elements handed to one core at a time.
const GRAIN: usize = 1 << 14;

// ---------- placing and joining ----------

/// Where a copy stands: move (m), turn (degrees, x then y then z), scale. A negative scale mirrors.
pub type Place = [f64; 9];

#[derive(Clone, Copy)]
pub(crate) struct Xf {
    mat: DMat3,
    inv_t: DMat3,
    mv: DVec3,
    flip: bool,
}

impl Xf {
    pub(crate) fn new(mv: DVec3, rot: DQuat, scale: DVec3) -> Xf {
        let mat = DMat3::from_quat(rot) * DMat3::from_diagonal(scale);
        let det = mat.determinant();
        // The determinant scales with volume. Even a well-conditioned 1e-6
        // unit conversion has determinant 1e-18 and still needs the rotation.
        // Retain a fallback for singular or out-of-range raw transforms.
        let inv_t = if det.is_normal() {
            mat.inverse().transpose()
        } else {
            DMat3::IDENTITY
        };
        Xf { mat, inv_t, mv, flip: det < 0.0 }
    }

    fn at(p: &Place) -> RezeResult<Xf> {
        if p.iter().any(|v| !v.is_finite()) || p[6..].iter().any(|s| s.abs() < 1e-9) {
            return Err(RezeError::invalid(
                "placed: each place needs 9 finite numbers (move x y z in meters, turn x y z in degrees, scale x y z), and no scale may be 0",
            ));
        }
        let [rx, ry, rz] = [p[3], p[4], p[5]].map(f64::to_radians);
        let q = reze_types::units::euler_xyz_to_quat(rx, ry, rz)?;
        Ok(Xf::new(
            DVec3::new(p[0], p[1], p[2]),
            DQuat::from_xyzw(q[0], q[1], q[2], q[3]),
            DVec3::new(p[6], p[7], p[8]),
        ))
    }

    #[inline]
    fn point(&self, p: [f32; 3]) -> [f32; 3] {
        let v = self.mat * DVec3::from_array(p.map(f64::from)) + self.mv;
        // + 0.0 turns -0.0 into 0.0
        [v.x as f32 + 0.0, v.y as f32 + 0.0, v.z as f32 + 0.0]
    }

    #[inline]
    fn normal(&self, n: [f32; 3]) -> [f32; 3] {
        let t = (self.inv_t * DVec3::from_array(n.map(f64::from))).normalize_or_zero();
        if t.length_squared() < 1e-12 {
            [0.0, 1.0, 0.0]
        } else {
            [t.x as f32, t.y as f32, t.z as f32]
        }
    }

    /// A smooth normal and an incident face can end up on opposite sides of
    /// 90 degrees under nonuniform scale, even with the inverse transpose.
    /// Keep the exact transform wherever it still faces all adjacent faces.
    fn squeezed_normals(&self, m: &MeshData) -> Vec<(usize, [f32; 3])> {
        if !m.closed || m.normals.len() != m.positions.len() || m.indices.is_empty() {
            return Vec::new();
        }
        // A = rotation * scale, B = inverse transpose. B^T B is diagonal.
        let w = DVec3::new(
            self.inv_t.x_axis.length_squared(),
            self.inv_t.y_axis.length_squared(),
            self.inv_t.z_axis.length_squared(),
        );
        if !w.is_finite() || w.max_element() - w.min_element() <= 1e-12 * w.max_element() {
            return Vec::new();
        }
        // Equal position and normal identify copies across UV seams. A hard
        // edge at the same point has a different key. Ignore signed zeros.
        let bits = |v: [f32; 3]| v.map(|x| (x + 0.0).to_bits());
        let key = |i: usize| (bits(m.positions[i]), bits(m.normals[i]));
        let vec = |v: [f32; 3]| DVec3::from_array(v.map(f64::from));
        type Limits = std::collections::BTreeMap<([u32; 3], [u32; 3]), f64>;
        // Discard a face in single precision only when the sign is clear.
        // Bound roundoff relative to the edge lengths, even for slivers.
        let weights = (w / w.max_element()).as_vec3();
        let scan = |faces: &[[u32; 3]]| {
            let mut limits = Limits::new();
            for &face in faces {
                let ids = face.map(|i| i as usize);
                if ids[0].max(ids[1]).max(ids[2]) >= m.positions.len() {
                    continue;
                }
                let [a, b, c] = ids.map(|i| glam::Vec3::from(m.positions[i]));
                let (u, v) = (b - a, c - a);
                let f = u.cross(v);
                let wf = weights * f;
                let eps = 32.0 * f32::EPSILON * u.abs().max_element() * v.abs().max_element();
                if ids.iter().all(|&i| {
                    let n = glam::Vec3::from(m.normals[i]);
                    wf.dot(n) > eps && f.dot(n) > eps
                }) {
                    continue;
                }
                let [a, b, c] = ids.map(|i| vec(m.positions[i]));
                let f = (b - a).cross(c - a);
                if f == DVec3::ZERO {
                    continue;
                }
                // (B f) dot (B n + k A n) = (w * f) dot n + k (f dot n).
                // Take the largest lower bound across the fan. Leave a fan
                // with an already reversed source corner to validation.
                let wf = w * f;
                for i in ids {
                    let n = vec(m.normals[i]);
                    let (before, after) = (f.dot(n), wf.dot(n));
                    if before > 0.0 && after > 0.0 {
                        continue;
                    }
                    let k = if before > 0.0 {
                        -after / before
                    } else {
                        f64::INFINITY
                    };
                    let bound = limits.entry(key(i)).or_default();
                    *bound = bound.max(k);
                }
            }
            limits
        };
        let limits = if m.indices.len() <= GRAIN {
            scan(&m.indices)
        } else {
            m.indices.par_chunks(GRAIN).map(scan).reduce(Limits::new, |mut a, b| {
                for (key, value) in b {
                    let bound = a.entry(key).or_default();
                    *bound = bound.max(value);
                }
                a
            })
        };
        if !limits.values().any(|k| k.is_finite()) {
            return Vec::new();
        }
        // Most vertices have no entry. Skip a tree search when their
        // position cannot be in it. Collisions only cause an extra lookup.
        let bucket = |[x, y, z]: [u32; 3]| {
            ((x ^ y.rotate_left(10) ^ z.rotate_left(20)).wrapping_mul(0x9e37_79b9) >> 20) as usize
        };
        let mut maybe = [0u64; 64];
        for &(p, _) in limits.keys() {
            let h = bucket(p);
            maybe[h / 64] |= 1 << (h % 64);
        }
        let correct = |i: usize| {
            let key = key(i);
            let h = bucket(key.0);
            if maybe[h / 64] & (1 << (h % 64)) == 0 {
                return None;
            }
            let &k = limits.get(&key)?;
            if !k.is_finite() {
                return None;
            }
            let n = vec(m.normals[i]);
            let safe = self.mat * n;
            // Move slightly inside the feasible fan to survive f32 storage.
            let edge = (self.inv_t * n + k * safe).try_normalize()?;
            let fixed = (edge + 0.125 * safe.try_normalize()?).try_normalize()?;
            Some((i, fixed.as_vec3().to_array()))
        };
        let vertices = 0..m.positions.len();
        if vertices.len() <= GRAIN {
            vertices.filter_map(correct).collect()
        } else {
            vertices.into_par_iter().with_min_len(GRAIN).filter_map(correct).collect()
        }
    }

    fn tangent(&self, mut t: [f32; 4]) -> [f32; 4] {
        let v = DVec3::new(t[0] as f64, t[1] as f64, t[2] as f64);
        let v = (self.mat * v).normalize_or_zero();
        if v.length_squared() >= 1e-12 {
            (t[0], t[1], t[2]) = (v.x as f32, v.y as f32, v.z as f32);
        }
        if self.flip {
            t[3] = -t[3];
        }
        t
    }

    /// A corner corrected after a squeeze needs its tangent projected into
    /// the corrected shading plane too.
    fn correct_frames(
        normals: &mut [[f32; 3]],
        tangents: &mut [[f32; 4]],
        corrections: Vec<(usize, [f32; 3])>,
    ) {
        for (i, normal) in corrections {
            normals[i] = normal;
            if let Some(t) = tangents.get_mut(i) {
                let n = DVec3::from_array(normal.map(f64::from)).normalize();
                let v = DVec3::new(t[0] as f64, t[1] as f64, t[2] as f64);
                let v = (v - n * n.dot(v))
                    .try_normalize()
                    .unwrap_or_else(|| n.any_orthonormal_vector());
                (t[0], t[1], t[2]) = (v.x as f32, v.y as f32, v.z as f32);
            }
        }
    }

    /// Transform into one copy's final slices, with indices relative to the joined mesh.
    pub(crate) fn write_copy(
        &self,
        m: &MeshData,
        base: u32,
        positions: &mut [[f32; 3]],
        normals: &mut [[f32; 3]],
        tangents: &mut [[f32; 4]],
        indices: &mut [[u32; 3]],
    ) {
        fill(positions, &m.positions, |p| self.point(p));
        fill(normals, &m.normals, |n| self.normal(n));
        if !tangents.is_empty() {
            fill(tangents, &m.tangents, |t| self.tangent(t));
        }
        Self::correct_frames(normals, tangents, self.squeezed_normals(m));
        if self.flip {
            fill(indices, &m.indices, |t| [base + t[0], base + t[2], base + t[1]]);
        } else {
            fill(indices, &m.indices, |t| t.map(|v| base + v));
        }
    }

    pub(crate) fn apply(&self, m: &mut MeshData) {
        let corrections = self.squeezed_normals(m);
        m.positions.par_iter_mut().with_min_len(GRAIN).for_each(|p| *p = self.point(*p));
        m.normals.par_iter_mut().with_min_len(GRAIN).for_each(|n| *n = self.normal(*n));
        for t in &mut m.tangents {
            *t = self.tangent(*t);
        }
        Self::correct_frames(&mut m.normals, &mut m.tangents, corrections);
        if self.flip {
            m.indices.par_iter_mut().with_min_len(GRAIN).for_each(|t| t.swap(1, 2));
        }
    }
}

/// A mesh to join, once as it is or once for each place.
pub(crate) struct Batch {
    pub mesh: MeshData,
    at: Option<Vec<Xf>>,
}

impl Batch {
    pub(crate) fn once(mesh: MeshData) -> Batch {
        Batch { mesh, at: None }
    }
    pub(crate) fn placed(mesh: MeshData, places: &[Place]) -> RezeResult<Batch> {
        if places.is_empty() {
            return Err(RezeError::invalid("placed needs at least one place"));
        }
        let at = places.iter().map(Xf::at).collect::<RezeResult<_>>()?;
        Ok(Batch { mesh, at: Some(at) })
    }
    fn copies(&self) -> usize {
        self.at.as_ref().map_or(1, Vec::len)
    }
}

/// Joins everything into one mesh, written once into memory of exactly the right size.
pub(crate) fn join(mut parts: Vec<Batch>) -> RezeResult<MeshData> {
    let has_skin = crate::ops::joined_skin(parts.iter().map(|b| &b.mesh))?;
    let mut has_colors = false;
    for b in &parts {
        let m = &b.mesh;
        m.validate_uv1()?;
        if !m.colors.is_empty() {
            if m.colors.len() != m.positions.len() {
                return Err(RezeError::geom(format!(
                    "merge/placed: colors len {} != positions len {}",
                    m.colors.len(), m.positions.len()
                )));
            }
            has_colors = true;
        }
    }
    let has_uv1=parts.iter().any(|b|!b.mesh.uvs1.is_empty());
    if has_uv1 && parts.iter().any(|b|!b.mesh.positions.is_empty()&&b.mesh.uvs1.is_empty()) {
        return Err(RezeError::geom("merge/placed: mixed TEXCOORD_1 presence; refusing implicit UV fabrication"));
    }
    let has_tangents = parts.iter().any(|b| !b.mesh.tangents.is_empty());
    if has_tangents {
        for b in &mut parts {
            if let std::borrow::Cow::Owned(frames) = crate::ops::joined_tangents(&b.mesh)? {
                b.mesh.tangents = frames;
            }
        }
    }
    if parts.len() == 1 && parts[0].at.is_none() {
        let mut m = parts.remove(0).mesh;
        if m.mat_slots.len() != m.indices.len() {
            m.mat_slots = vec![0; m.indices.len()];
        }
        return Ok(m);
    }
    let sum = |f: fn(&MeshData) -> usize| -> usize {
        parts.iter().map(|b| f(&b.mesh) * b.copies()).sum()
    };
    let (verts, tris) = (sum(|m| m.positions.len()), sum(|m| m.indices.len()));
    let (normals, uvs) = (sum(|m| m.normals.len()), sum(|m| m.uvs.len()));
    if verts >= u32::MAX as usize {
        return Err(RezeError::geom(format!(
            "this joins into one mesh of {verts} vertices, but one mesh can hold 4294967294. \
             Split the shape into several parts"
        )));
    }
    let mut out = MeshData {
        positions: vec![[0.0; 3]; verts],
        normals: vec![[0.0; 3]; normals],
        tangents: if has_tangents { vec![[0.0; 4]; verts] } else { Vec::new() },
        uvs: vec![[0.0; 2]; uvs],
        uvs1: if has_uv1 {vec![[0.0;2];verts]}else{Vec::new()},
        colors: if has_colors { vec![[0.0; 4]; verts] } else { Vec::new() },
        joints: if has_skin { Vec::with_capacity(verts) } else { Vec::new() },
        weights: if has_skin { Vec::with_capacity(verts) } else { Vec::new() },
        indices: vec![[0; 3]; tris],
        mat_slots: vec![0; tris],
        closed: !parts.is_empty() && parts.iter().all(|b| b.mesh.closed),
    };
    struct Slot<'a> {
        m: &'a MeshData,
        xf: Option<Xf>,
        base: u32,
        p: &'a mut [[f32; 3]],
        n: &'a mut [[f32; 3]],
        tangent: &'a mut [[f32; 4]],
        uv: &'a mut [[f32; 2]],
        uv1: &'a mut [[f32; 2]],
        colors: &'a mut [[f32; 4]],
        t: &'a mut [[u32; 3]],
        s: &'a mut [u16],
    }
    fn take<'a, T>(from: &mut &'a mut [T], n: usize) -> &'a mut [T] {
        let (a, b) = std::mem::take(from).split_at_mut(n);
        *from = b;
        a
    }
    let mut slots = Vec::with_capacity(parts.iter().map(Batch::copies).sum());
    let (mut p, mut n, mut uv) = (&mut out.positions[..], &mut out.normals[..], &mut out.uvs[..]);
    let mut uv1=&mut out.uvs1[..];
    let mut tangent = &mut out.tangents[..];
    let mut colors = &mut out.colors[..];
    let (mut t, mut s) = (&mut out.indices[..], &mut out.mat_slots[..]);
    let mut base = 0u32;
    for b in &parts {
        let m = &b.mesh;
        for k in 0..b.copies() {
            if has_skin {
                out.joints.extend_from_slice(&m.joints);
                out.weights.extend_from_slice(&m.weights);
            }
            slots.push(Slot {
                m,
                xf: b.at.as_ref().map(|a| a[k]),
                base,
                p: take(&mut p, m.positions.len()),
                n: take(&mut n, m.normals.len()),
                tangent: take(&mut tangent, m.tangents.len()),
                uv: take(&mut uv, m.uvs.len()),
                uv1: take(&mut uv1,m.uvs1.len()),
                colors: if has_colors { take(&mut colors, m.positions.len()) } else { &mut [] },
                t: take(&mut t, m.indices.len()),
                s: take(&mut s, m.indices.len()),
            });
            base += m.positions.len() as u32;
        }
    }
    slots.into_par_iter().for_each(|c| {
        let (m, base) = (c.m, c.base);
        match c.xf {
            Some(x) => x.write_copy(m, base, c.p, c.n, c.tangent, c.t),
            None => {
                fill(c.p, &m.positions, |p| p);
                fill(c.n, &m.normals, |n| n);
                c.tangent.copy_from_slice(&m.tangents);
                fill(c.t, &m.indices, |t| t.map(|v| base + v));
            }
        }
        fill(c.uv, &m.uvs, |u| u);
        fill(c.uv1,&m.uvs1,|u|u);
        if !c.colors.is_empty() {
            // glTF multiplies paint into the material. White leaves an unpainted part unchanged.
            if m.colors.is_empty() {
                c.colors.fill([1.0; 4]);
            } else {
                c.colors.copy_from_slice(&m.colors);
            }
        }
        if m.mat_slots.len() == m.indices.len() {
            c.s.copy_from_slice(&m.mat_slots);
        }
    });
    Ok(out)
}

fn fill<S: Copy + Sync, D: Send>(to: &mut [D], from: &[S], f: impl Fn(S) -> D + Sync) {
    let one = |(to, from): (&mut [D], &[S])| {
        to.iter_mut().zip(from).for_each(|(t, s)| *t = f(*s));
    };
    if to.len() <= 4 * GRAIN {
        one((to, from));
    } else {
        to.par_chunks_mut(GRAIN).zip(from.par_chunks(GRAIN)).for_each(one);
    }
}

// ---------- which corners meet at a point ----------

fn atomics(n: usize) -> Vec<AtomicU32> {
    let mut v = Vec::with_capacity(n);
    v.par_extend((0..n).into_par_iter().with_min_len(GRAIN).map(|_| AtomicU32::new(0)));
    v
}

fn plain(v: Vec<AtomicU32>) -> Vec<u32> {
    v.into_iter().map(AtomicU32::into_inner).collect()
}

/// For each vertex, the lowest vertex at the same place (rounded like `round(p * inv_tol)`).
pub(crate) fn weld(positions: &[[f32; 3]], inv_tol: f64) -> Vec<u32> {
    let key = |p: &[f32; 3]| p.map(|v| (v as f64 * inv_tol).round() as i64);
    let hash = |k: [i64; 3]| {
        k.iter().fold(0u64, |h, v| {
            let h = (h ^ *v as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            h ^ (h >> 29)
        })
    };
    let shards = positions.len().div_ceil(GRAIN)
        .max(1)
        .min(rayon::current_num_threads())
        .min(64)
        .next_power_of_two();
    let hashes: Vec<u64> =
        positions.par_iter().with_min_len(GRAIN).map(|p| hash(key(p))).collect();
    let mut out = atomics(positions.len());
    // Before writing the answers, use their slots as links to the next
    // vertex in each shard. Prepending backwards gives ascending vertex
    // numbers, so every worker still encounters the first copy first.
    let mut chains = vec![(u32::MAX, 0usize); shards];
    for (v, &h) in hashes.iter().enumerate().rev() {
        let (head, len) = &mut chains[h as usize & (shards - 1)];
        *out[v].get_mut() = *head;
        *head = v as u32;
        *len += 1;
    }
    chains.into_par_iter().for_each(|(mut id, count)| {
        let mask = (count * 2).next_power_of_two().max(4) - 1;
        let mut table = vec![u32::MAX; mask + 1];
        while id != u32::MAX {
            let v = id as usize;
            id = out[v].load(Relaxed);
            let h = hashes[v];
            let mut at = (h >> 32) as usize & mask;
            let first = loop {
                match table[at] {
                    u32::MAX => {
                        table[at] = v as u32;
                        break v as u32;
                    }
                    // Quantize again only on a hash match. A shared hash
                    // alone never identifies a vertex.
                    w if hashes[w as usize] == h && key(&positions[w as usize]) == key(&positions[v]) => break w,
                    _ => at = (at + 1) & mask,
                }
            };
            out[v].store(first, Relaxed);
        }
    });
    plain(out)
}

/// The corners (3 * triangle + side) at every vertex, lowest first.
struct Corners {
    start: Vec<u32>,
    list: Vec<u32>,
}

impl Corners {
    fn new(verts: usize, tris: &[[u32; 3]], to: impl Fn(u32) -> u32 + Sync) -> Corners {
        // Each core gathers the corners of its own range of vertices. Blocks of triangles that
        // cannot touch the range are skipped, so the work stays close to one pass.
        let blocks: Vec<(usize, usize)> = tris
            .par_chunks(GRAIN)
            .map(|b| {
                b.iter().flatten().fold((usize::MAX, 0), |(lo, hi), v| {
                    let w = to(*v) as usize;
                    (lo.min(w), hi.max(w))
                })
            })
            .collect();
        fn near<T: Fn(u32) -> u32, F: FnMut(usize, u32)>(
            (tris, blocks, to): (&[[u32; 3]], &[(usize, usize)], &T),
            (lo, len): (usize, usize),
            mut f: F,
        ) {
            for (b, _) in blocks.iter().enumerate().filter(|(_, r)| r.0 < lo + len && r.1 >= lo) {
                let from = b * GRAIN;
                let block = &tris[from..(from + GRAIN).min(tris.len())];
                for (c, v) in (from as u32 * 3..).zip(block.iter().flatten()) {
                    let w = (to(*v) as usize).wrapping_sub(lo);
                    if w < len {
                        f(w, c);
                    }
                }
            }
        }
        let step = verts.div_ceil(rayon::current_num_threads() * 4).max(GRAIN);
        let mut start = vec![0u32; verts + 1];
        let pieces: Vec<Vec<u32>> = start[1..]
            .par_chunks_mut(step)
            .enumerate()
            .map(|(i, ends)| {
                let (all, range) = ((tris, &blocks[..], &to), (i * step, ends.len()));
                near(all, range, |w, _| ends[w] += 1);
                let mut next = Vec::with_capacity(ends.len());
                let mut sum = 0;
                for e in ends.iter_mut() {
                    next.push(sum);
                    sum += *e;
                    *e = sum; // counted from the start of this piece for now
                }
                let mut list = vec![0u32; sum as usize];
                near(all, range, |w, c| {
                    list[next[w] as usize] = c;
                    next[w] += 1;
                });
                list
            })
            .collect();
        let mut base = 0u32;
        for (ends, piece) in start[1..].chunks_mut(step).zip(&pieces) {
            ends.par_iter_mut().with_min_len(GRAIN).for_each(|e| *e += base);
            base += piece.len() as u32;
        }
        Corners { start, list: pieces.into_par_iter().flatten_iter().collect() }
    }
    fn at(&self, v: u32) -> &[u32] {
        &self.list[self.start[v as usize] as usize..self.start[v as usize + 1] as usize]
    }
}

fn face_normals(m: &MeshData) -> Vec<DVec3> {
    let at = |v: u32| DVec3::from_array(m.positions[v as usize].map(f64::from));
    m.indices
        .par_iter()
        .with_min_len(GRAIN)
        .map(|t| {
            let a = at(t[0]);
            (at(t[1]) - a).cross(at(t[2]) - a)
        })
        .collect()
}

/// More triangles than this would overflow the corner numbers.
const MAX_TRIS: usize = (u32::MAX / 3) as usize - 1;

fn check_indices(m: &MeshData, what: &str) -> RezeResult<()> {
    let n = m.positions.len();
    // The weld table and its temporary links reserve u32::MAX as the end marker.
    if n > u32::MAX as usize {
        return Err(RezeError::invalid(format!("{what}: too many vertices for 32-bit weld indices")));
    }
    let outside = |t: &[u32; 3]| t.iter().any(|v| *v as usize >= n);
    if let Some(t) = m.indices.par_iter().with_min_len(GRAIN).position_first(outside) {
        return Err(RezeError::invalid(format!(
            "{what} triangle {t} has out-of-bounds vertex index {:?} (positions len {n})",
            m.indices[t]
        )));
    }
    if m.indices.len() > MAX_TRIS {
        return Err(RezeError::invalid(format!(
            "{what}: more than {MAX_TRIS} triangles in one mesh. Split it into several parts"
        )));
    }
    Ok(())
}

/// Smooth normals, area weighted, shared by all vertices at the same place.
/// False (and nothing done) if a triangle points outside the mesh.
pub(crate) fn smooth_normals(m: &mut MeshData, inv_tol: f64) -> bool {
    if check_indices(m, "normals").is_err() {
        return false;
    }
    let same = weld(&m.positions, inv_tol);
    let corners = Corners::new(m.positions.len(), &m.indices, |v| same[v as usize]);
    let faces = face_normals(m);
    m.normals = same
        .par_iter()
        .with_min_len(GRAIN / 8)
        .map(|v| {
            let mut sum = DVec3::ZERO;
            for c in corners.at(*v) {
                sum += faces[*c as usize / 3];
            }
            let n = sum.normalize_or_zero();
            let n = if n.length_squared() < 1e-12 { DVec3::Y } else { n };
            [n.x as f32, n.y as f32, n.z as f32]
        })
        .collect();
    true
}

// A fan is all corners at one welded position, including copies along UV
// seams. Keep the actual vertex in the split key so attributes never cross a seam.
type CreaseKey = (u32, [i32; 3]);

#[derive(Default)]
struct CreaseFan {
    units: Vec<DVec3>,
    first: Vec<(CreaseKey, u32)>,
}

// 2 a.b = |a|² + |b|² - |a-b|². The bounding box diagonal bounds
// every separation, even on oblique caps. Cauchy also covers a full
// 180° crease. Leave near-threshold cases to the exact per-face test.
fn crease_shared(units: &[DVec3], limit: f64) -> bool {
    let mut lo = DVec3::ONE;
    let mut hi = -DVec3::ONE;
    let mut min_sq = 1.0_f64;
    let mut max_sq = 1.0_f64;
    for &u in units {
        if u != DVec3::ZERO {
            lo = lo.min(u);
            hi = hi.max(u);
            let sq = u.length_squared();
            min_sq = min_sq.min(sq);
            max_sq = max_sq.max(sq);
        }
    }
    let lower = min_sq - 0.5 * (hi - lo).length_squared();
    lower.max(-max_sq) >= limit + 64.0 * f64::EPSILON
}

// Compute each direction's area-weighted normal in triangle order. Only
// the queries may be sorted. Reordering the contributions loses low bits.
fn shade_crease_fan(
    corners: &[u32],
    faces: &[DVec3],
    units: &[DVec3],
    limit: f64,
    mut emit: impl FnMut(u32, DVec3),
) {
    let sum = |me: DVec3| {
        let mut area = DVec3::ZERO;
        for (&c, &u) in corners.iter().zip(units) {
            if u != DVec3::ZERO && me.dot(u) >= limit {
                area += faces[c as usize / 3];
            }
        }
        area
    };
    let mut finish = |i: usize, area: DVec3| {
        let n = if units[i] == DVec3::ZERO {
            DVec3::Y
        } else if area.length_squared() >= 1e-16 {
            area.normalize()
        } else {
            units[i]
        };
        emit(corners[i], n);
    };

    if corners.len() < 32 {
        for (i, &u) in units.iter().enumerate() {
            finish(i, sum(u));
        }
    } else if crease_shared(units, limit) {
        let area = units
            .iter()
            .find(|&&u| u != DVec3::ZERO)
            .copied()
            .map_or(DVec3::ZERO, sum);
        for i in 0..corners.len() {
            finish(i, area);
        }
    } else {
        // Gather equal directions even if they alternate, then emit in the
        // original order so the first matching corner still supplies the normal.
        let mut by_direction: Vec<u32> = (0..corners.len() as u32).collect();
        by_direction
            .sort_unstable_by_key(|&i| units[i as usize].to_array().map(|v| (v + 0.0).to_bits()));
        let mut rank = vec![0u32; corners.len()];
        let mut unique = 0;
        for k in 0..by_direction.len() {
            let i = by_direction[k];
            if unique == 0 || units[i as usize] != units[by_direction[unique - 1] as usize] {
                by_direction[unique] = i;
                unique += 1;
            }
            rank[i as usize] = (unique - 1) as u32;
        }
        // One large fan can dominate a whole mesh, so split independent
        // queries across workers without ever splitting a single sum.
        let areas: Vec<_> = by_direction[..unique]
            .par_iter()
            .with_min_len(64)
            .map(|&i| sum(units[i as usize]))
            .collect();
        for (i, r) in rank.into_iter().enumerate() {
            finish(i, areas[r as usize]);
        }
    }
}

/// Smooth normals that keep an edge wherever two faces meet at more than `angle_deg`. Vertices on
/// an edge are split. Also gives the vertex each new one was made from.
pub(crate) fn crease_normals(
    m: &MeshData,
    angle_deg: f64,
    inv_tol: f64,
) -> RezeResult<(MeshData, Vec<u32>)> {
    if !angle_deg.is_finite() || !(0.0..=180.0).contains(&angle_deg) {
        return Err(RezeError::invalid("crease angle_deg must be in [0, 180]"));
    }
    check_indices(m, "crease_normals")?;
    m.validate_uv1()?;
    let limit = angle_deg.to_radians().cos() - 1e-9;
    let count = m.positions.len();
    let same = weld(&m.positions, inv_tol);
    let around = Corners::new(count, &m.indices, |v| same[v as usize]);
    let faces = face_normals(m);
    let corners = m.indices.len() * 3;
    // Save one normal per split, in the group of vertices that computed it.
    // The output number of a first corner temporarily holds its local slot.
    const BLOCK: usize = GRAIN / 8;
    let name = atomics(corners);
    let number = atomics(corners);
    let runs: Vec<_> = (0..count.div_ceil(BLOCK))
        .into_par_iter()
        .map(|block| {
            let from = block * BLOCK;
            let to = (from + BLOCK).min(count);
            let mut fan = CreaseFan::default();
            let used = (around.start[to] - around.start[from]) as usize;
            let mut run = Vec::with_capacity(used.min(to - from));
            for v in from as u32..to as u32 {
                let group = around.at(v);
                if group.is_empty() {
                    continue;
                }
                let raw = |c: u32| m.indices[c as usize / 3][c as usize % 3];
                // Tips and poles often have a distinct UV copy for each corner,
                // already ordered by vertex. They need no split lookup.
                let distinct = group.len() > 32 && group.windows(2).all(|w| raw(w[0]) < raw(w[1]));
                let mut many = crate::csg::FastMap::default();
                fan.first.clear();
                fan.units.clear();
                fan.units.extend(
                    group
                        .iter()
                        .map(|&c| faces[c as usize / 3].normalize_or_zero()),
                );
                let first = &mut fan.first;
                shade_crease_fan(group, &faces, &fan.units, limit, |c, n| {
                    let i = c as usize;
                    let key = (raw(c), n.to_array().map(|x| (x * 1e4).round() as i32));
                    let id = if distinct {
                        c
                    } else if group.len() > 32 {
                        *many.entry(key).or_insert(c)
                    } else if let Some(&(_, id)) = first.iter().find(|s| s.0 == key) {
                        id
                    } else {
                        first.push((key, c));
                        c
                    };
                    name[i].store(id, Relaxed);
                    if c == id {
                        number[i].store(run.len() as u32, Relaxed);
                        run.push(n.to_array().map(|x| x as f32));
                    }
                });
            }
            run
        })
        .collect();
    drop((around, faces));
    // New vertices are numbered in the order the triangles first use them.
    let firsts: Vec<Vec<u32>> = name
        .par_chunks(GRAIN)
        .enumerate()
        .map(|(b, names)| {
            let from = (b * GRAIN) as u32;
            (from..)
                .zip(names)
                .filter(|(c, n)| *c == n.load(Relaxed))
                .map(|(c, _)| c)
                .collect()
        })
        .collect();
    let firsts = firsts.concat();
    // Only this corner reads its own slot. Replace it with the final number
    // before the index pass reads the numbers of other corners.
    let (source, normals): (Vec<u32>, Vec<[f32; 3]>) = firsts
        .into_par_iter()
        .enumerate()
        .with_min_len(GRAIN)
        .map(|(i, c)| {
            let v = m.indices[c as usize / 3][c as usize % 3];
            let run = &runs[same[v as usize] as usize / BLOCK];
            let slot = number[c as usize].load(Relaxed);
            number[c as usize].store(i as u32, Relaxed);
            (v, run[slot as usize])
        })
        .unzip();
    drop((runs, same));
    let indices: Vec<[u32; 3]> = (0..m.indices.len())
        .into_par_iter()
        .with_min_len(GRAIN)
        .map(|t| [0, 1, 2].map(|k| number[name[t * 3 + k].load(Relaxed) as usize].load(Relaxed)))
        .collect();
    drop((number, name));
    let along = || source.par_iter().with_min_len(GRAIN);
    let positions = along().map(|v| m.positions[*v as usize]).collect();
    let uvs = along().map(|v| m.uvs.get(*v as usize).copied().unwrap_or([0.0, 0.0])).collect();
    let uvs1=if m.uvs1.is_empty(){Vec::new()}else{along().map(|v|m.uvs1[*v as usize]).collect()};
    let mat_slots = if m.mat_slots.len() == indices.len() {
        m.mat_slots.clone()
    } else {
        vec![0; indices.len()]
    };
    let out = MeshData {
        positions,
        indices,
        normals,
        uvs,
        uvs1,
        mat_slots,
        closed: m.closed,
        ..Default::default()
    };
    Ok((out, source))
}

/// Gives every normal length 1 (straight up where it has none).
pub(crate) fn unit_normals(m: &mut MeshData) {
    m.normals.par_iter_mut().with_min_len(GRAIN).for_each(|n| {
        let v = DVec3::from_array(n.map(f64::from));
        let len = v.length();
        *n = if !len.is_finite() || len < 1e-8 {
            [0.0, 1.0, 0.0]
        } else {
            let v = v / len;
            [v.x as f32, v.y as f32, v.z as f32]
        };
    });
}

/// `MeshData::validate` on all cores. Anything suspicious goes to the original, which words the
/// error.
pub(crate) fn validate(m: &MeshData) -> RezeResult<()> {
    let n = m.positions.len();
    let extras = [m.tangents.len(), m.joints.len(), m.weights.len(), m.colors.len()];
    if n < GRAIN || extras != [0; 4] || !m.uvs1.is_empty() {
        return m.validate();
    }
    let unit = |v: &[f32; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2] - 1.0).abs() <= 1e-3;
    let fine = m.normals.len() == n
        && m.uvs.len() == n
        && (m.mat_slots.is_empty() || m.mat_slots.len() == m.indices.len())
        && m.positions.par_iter().with_min_len(GRAIN).all(|p| p.iter().all(|x| x.is_finite()))
        && m.normals.par_iter().with_min_len(GRAIN).all(unit)
        && m.uvs.par_iter().with_min_len(GRAIN).all(|v| v[0].is_finite() && v[1].is_finite())
        && m.indices.par_iter().with_min_len(GRAIN).all(|t| t.iter().all(|v| (*v as usize) < n))
        && (!m.closed || m.indices.is_empty() || volume(m) > 0.0);
    if fine {
        Ok(())
    } else {
        m.validate()
    }
}

/// Signed volume, added up in blocks of fixed size so the sum never depends on the core count.
fn volume(m: &MeshData) -> f64 {
    let at = |v: u32| DVec3::from_array(m.positions[v as usize].map(f64::from));
    let blocks: Vec<f64> = m
        .indices
        .par_chunks(GRAIN)
        .map(|b| b.iter().map(|t| at(t[0]).dot(at(t[1]).cross(at(t[2])))).sum())
        .collect();
    blocks.iter().sum::<f64>() / 6.0
}

#[cfg(test)]
mod weld_tests {
    use super::*;
    use std::collections::HashMap;

    fn compare(positions: &[[f32; 3]], scale: f64) {
        let mut first = HashMap::new();
        let expected: Vec<_> = positions.iter().enumerate().map(|(i, p)| {
            let cell = p.map(|x| (x as f64 * scale).round() as i64);
            *first.entry(cell).or_insert(i as u32)
        }).collect();
        let indices = weld(positions, scale);
        assert_eq!(indices.len(), expected.len());
        let mut mesh = MeshData { positions: positions.to_vec(), ..MeshData::default() };
        crate::formula::weld_positions(&mut mesh, scale);
        for (i, &v) in expected.iter().enumerate() {
            assert_eq!(indices[i], v, "wrong first vertex for {i}");
            assert_eq!(mesh.positions[i].map(f32::to_bits), positions[v as usize].map(f32::to_bits), "vertex {i}");
        }
    }

    #[test]
    fn weld_uses_the_earliest_vertex_across_grains_and_worker_counts() {
        // Copies straddle the parallel work boundaries and need not have the same bits.
        let mut points: Vec<_> = (0..4 * GRAIN + 1).map(|i| {
            let n = i % (GRAIN - 3);
            let offset = if i == n { 0.0 } else { 0.000001 };
            [(n % 97) as f32 * 0.01 + offset, -(n as f32) * 0.001, (n % 11) as f32]
        }).collect();
        points[0] = [-0.0, 0.0, 0.0];
        for threads in [1, 3, 4] {
            rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap().install(|| {
                compare(&points, 1e5);
                compare(&points[..GRAIN + 1], 1e3);
                compare(&points[..GRAIN - 1], 1e6);
                compare(&vec![[2.0; 3]; 3 * GRAIN], 1.0);
            });
        }
    }

    #[test]
    fn weld_preserves_rounding_ties_and_extreme_grid_keys() {
        compare(&[], 1.0);
        compare(&[
            [0.5, -0.5, -0.0], [1.0, -1.0, 0.0], [0.49, -0.49, 0.0],
            [f32::MAX, f32::MIN, 0.0], [f32::MAX / 2.0, f32::MIN / 2.0, 0.0],
        ], 1.0);
    }
}
