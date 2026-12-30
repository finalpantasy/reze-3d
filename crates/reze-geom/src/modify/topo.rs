//! A mesh welded by position, with uv and material kept per triangle.

use crate::csg::FastMap;
use crate::normals_uv::{apply_crease_normals, apply_project_uv};
use glam::DVec3;
use reze_ops::UvMode;
use reze_types::{MeshData, RezeError, RezeResult};
use std::collections::HashMap;

/// Faces that meet at a sharper angle than this keep a hard edge.
pub(super) const CREASE_DEG: f64 = 38.0;
/// Points closer than this are one point.
const WELD: f64 = 1e-5;

#[derive(Clone, Default)]
pub(super) struct Topo {
    pub v: Vec<DVec3>,
    pub t: Vec<[u32; 3]>,
    pub slot: Vec<u16>,
    pub uv: Vec<[[f32; 2]; 3]>,
    pub uv1: Vec<[[f32;2];3]>,
}

/// Deform welded points together, but keep the separate vertices used for shading.
/// Their UVs and RGBA can differ even when both the position and normal agree.
pub(super) struct Deform {
    pub topo: Topo,
    mesh: MeshData,
    point: Vec<u32>,
    corner_paint: Vec<[f32; 4]>,
}

impl Deform {
    fn validate(m: &MeshData) -> RezeResult<()> {
        if !m.colors.is_empty() {
            if m.colors.len() != m.positions.len() {
                return Err(RezeError::geom(format!(
                    "modifier: colors len {} != positions len {}",
                    m.colors.len(),
                    m.positions.len()
                )));
            }
            for (i, c) in m.colors.iter().enumerate() {
                if !c.iter().all(|x| (0.0..=1.0).contains(x)) {
                    return Err(RezeError::geom(format!(
                        "modifier: invalid vertex color at vertex {i}: {c:?}"
                    )));
                }
            }
        }
        if let Some(i) = m.indices.iter().position(|tri| {
            tri.iter().any(|&j| j as usize >= m.positions.len())
        }) {
            return Err(RezeError::geom(format!(
                "modifier: triangle {i} has an out-of-bounds vertex"
            )));
        }
        Ok(())
    }

    pub fn new(m: &MeshData) -> RezeResult<Self> {
        m.validate_uv1()?;
        Self::validate(m)?;
        Self::indexed(m)
    }

    pub fn refined(mut m: MeshData, max_edge: f64) -> RezeResult<Self> {
        // An overlong color array could appear valid after the first split.
        Self::validate(&m)?;
        crate::formula::split_long_edges(&mut m, max_edge)?;
        super::budget(m.indices.len(), "splitting the surface")?;
        Self::indexed(&m)
    }

    fn indexed(m: &MeshData) -> RezeResult<Self> {
        let (v, at) = Topo::weld(m);
        let mut topo = Topo {
            t: Vec::with_capacity(m.indices.len()),
            v,
            ..Default::default()
        };
        let mut mesh = MeshData {
            indices: Vec::with_capacity(m.indices.len()),
            mat_slots: Vec::with_capacity(m.indices.len()),
            ..Default::default()
        };
        // Keep the original UV splits for crease normals. A painted seam must
        // not change which normal a corner receives.
        let mut split_paint = false;
        let mut mapped = vec![u32::MAX; at.len()];
        let mut first = vec![u32::MAX; topo.v.len()];
        let mut seams = FastMap::default();
        let mut used = Vec::with_capacity(topo.v.len());
        let uv = |i: usize| m.uvs.get(i).copied().unwrap_or_default();
        let attributes = |i: usize| {
            (
                uv(i).map(f32::to_bits),
                m.uvs1.get(i).map(|u| u.map(f32::to_bits)),
            )
        };
        for (f, tri) in m.indices.iter().enumerate() {
            let w = tri.map(|i| at[i as usize]);
            if w[0] == w[1] || w[1] == w[2] || w[2] == w[0] {
                if !m.uvs1.is_empty() {
                    return Err(RezeError::geom(
                        "modifier: initial weld would collapse a TEXCOORD_1 triangle; operation refused",
                    ));
                }
                if !m.colors.is_empty() {
                    return Err(RezeError::geom(
                        "modifier: initial weld would collapse a painted triangle; operation refused",
                    ));
                }
                continue;
            }
            topo.t.push(w);
            mesh.mat_slots.push(m.mat_slots.get(f).copied().unwrap_or(0));
            mesh.indices.push(tri.map(|v| {
                let i = v as usize;
                if mapped[i] != u32::MAX {
                    return mapped[i];
                }
                let next = used.len() as u32;
                let primary = &mut first[at[i] as usize];
                let index = if *primary == u32::MAX {
                    *primary = v;
                    next
                } else {
                    let key = attributes(i);
                    if attributes(*primary as usize) == key {
                        mapped[*primary as usize]
                    } else {
                        *seams.entry((at[i], key)).or_insert(next)
                    }
                };
                if index == next {
                    used.push(i);
                } else if !split_paint && !m.colors.is_empty() {
                    let original = used[index as usize];
                    split_paint = m.colors[original].map(f32::to_bits) != m.colors[i].map(f32::to_bits);
                }
                mapped[i] = index;
                index
            }));
        }
        mesh.uvs = used.iter().map(|&i| uv(i)).collect();
        if !m.uvs1.is_empty() {
            mesh.uvs1 = used.iter().map(|&i| m.uvs1[i]).collect();
        }
        let mut corner_paint = Vec::new();
        if split_paint {
            // A painted triangle cannot be dropped by this weld. The output
            // corners are still in input order, even after splitting edges.
            corner_paint = m.indices.iter().flat_map(|t| t.map(|i| m.colors[i as usize])).collect();
        } else if !m.colors.is_empty() {
            mesh.colors = used.iter().map(|&i| m.colors[i]).collect();
        }
        let point = used.into_iter().map(|i| at[i]).collect();
        Ok(Self { topo, mesh, point, corner_paint })
    }

    fn positioned(mut self) -> (MeshData, Vec<[f32; 4]>) {
        self.mesh.positions = self
            .point
            .iter()
            .map(|&i| self.topo.v[i as usize].as_vec3().to_array())
            .collect();
        (self.mesh, self.corner_paint)
    }

    pub fn mesh(self) -> RezeResult<MeshData> {
        let (mesh, paint) = self.positioned();
        let mut out = apply_crease_normals(&mesh, CREASE_DEG)?;
        if !paint.is_empty() {
            drop(mesh);
            Self::paint_seams(&mut out, paint);
        }
        Ok(out)
    }

    /// Give the reducer distinct indices for the two sides of a paint
    /// seam. Crease normals are computed once after the reduction.
    pub fn for_reduction(mut self) -> (MeshData, Vec<u32>) {
        let points = self.topo.v.len();
        let welded = std::mem::take(&mut self.topo.t);
        let (mut mesh, paint) = self.positioned();
        mesh.normals.resize(mesh.positions.len(), [0.0, 1.0, 0.0]);
        if !paint.is_empty() {
            Self::paint_seams(&mut mesh, paint);
        }
        // A texture or paint boundary does not split the solid into loose parts.
        let mut first = vec![u32::MAX; points];
        let mut corner = vec![0; mesh.positions.len()];
        for (tri, t) in mesh.indices.iter().zip(welded) {
            for (&i, p) in tri.iter().zip(t) {
                let v = &mut first[p as usize];
                if *v == u32::MAX {
                    *v = i;
                }
                corner[i as usize] = *v;
            }
        }
        (mesh, corner)
    }

    /// Split an already shaded vertex only where its corners disagree on RGBA.
    /// Number vertices in first-use order, just like the normal pass.
    fn paint_seams(out: &mut MeshData, paint: Vec<[f32; 4]>) {
        let n = out.positions.len();
        let mut first = vec![u32::MAX; n];
        let mut extra = FastMap::default();
        let mut source = Vec::with_capacity(n);
        let mut colors: Vec<[f32; 4]> = Vec::with_capacity(n);
        for (v, color) in out.indices.iter_mut().flatten().zip(paint) {
            let next = source.len() as u32;
            let primary = &mut first[*v as usize];
            let index = if *primary == u32::MAX {
                *primary = next;
                next
            } else {
                let key = color.map(f32::to_bits);
                if colors[*primary as usize].map(f32::to_bits) == key {
                    *primary
                } else {
                    *extra.entry((*v, key)).or_insert(next)
                }
            };
            if index == next {
                source.push(*v as usize);
                colors.push(color);
            }
            *v = index;
        }
        out.positions = source.iter().map(|&i| out.positions[i]).collect();
        out.normals = source.iter().map(|&i| out.normals[i]).collect();
        out.uvs = source.iter().map(|&i| out.uvs[i]).collect();
        if !out.uvs1.is_empty() {
            out.uvs1 = source.iter().map(|&i| out.uvs1[i]).collect();
        }
        out.colors = colors;
    }
}

impl Topo {
    fn weld(m: &MeshData) -> (Vec<DVec3>, Vec<u32>) {
        // the first point of every cell, and the point that came after each one in its cell
        let mut cells: FastMap<(i64, i64, i64), u32> =
            FastMap::with_capacity_and_hasher(m.positions.len(), Default::default());
        let mut after: Vec<u32> = Vec::with_capacity(m.positions.len());
        let mut v: Vec<DVec3> = Vec::with_capacity(m.positions.len());
        let at: Vec<u32> = m
            .positions
            .iter()
            .map(|p| {
                let p = DVec3::from_array(p.map(f64::from));
                let f = p.to_array().map(|x| x / (2.0 * WELD));
                let c = f.map(|x| x.floor() as i64);
                // Float-to-cell conversion saturates on distant meshes. Clamp
                // the near neighbor too and let distance decide which points weld.
                let next = [0, 1, 2].map(|k| {
                    c[k].saturating_add(if f[k] - (c[k] as f64) < 0.5 { -1 } else { 1 })
                });
                for n in 0..8 {
                    let key = [0, 1, 2].map(|k| if n >> k & 1 == 1 { next[k] } else { c[k] });
                    let mut i = cells.get(&key.into()).copied().unwrap_or(u32::MAX);
                    while i != u32::MAX {
                        if v[i as usize].distance(p) <= WELD {
                            return i;
                        }
                        i = after[i as usize];
                    }
                }
                let i = v.len() as u32;
                v.push(p);
                after.push(u32::MAX);
                let mut last = *cells.entry(c.into()).or_insert(i);
                while last != i {
                    let next = after[last as usize];
                    if next == u32::MAX {
                        after[last as usize] = i;
                    }
                    last = if next == u32::MAX { i } else { next };
                }
                i
            })
            .collect();
        (v, at)
    }

    pub fn of(m: &MeshData) -> Topo {
        let (v, at) = Self::weld(m);
        let mut out = Topo {
            v,
            ..Default::default()
        };
        for (ti, tri) in m.indices.iter().enumerate() {
            let w = tri.map(|i| at[i as usize]);
            if w[0] == w[1] || w[1] == w[2] || w[2] == w[0] {
                continue;
            }
            out.t.push(w);
            out.slot.push(m.mat_slots.get(ti).copied().unwrap_or(0));
            out.uv
                .push(tri.map(|i| m.uvs.get(i as usize).copied().unwrap_or([0.0; 2])));
            if m.uvs1.len()==m.positions.len()&&!m.uvs1.is_empty(){out.uv1.push(tri.map(|i|m.uvs1[i as usize]));}
        }
        out
    }

    /// Unit normal times twice the area.
    pub fn area_normal(&self, t: usize) -> DVec3 {
        let [a, b, c] = self.t[t].map(|i| self.v[i as usize]);
        (b - a).cross(c - a)
    }

    pub fn normal(&self, t: usize) -> DVec3 {
        self.area_normal(t).normalize_or_zero()
    }

    /// Area weighted normal of every vertex.
    pub fn vertex_normals(&self) -> Vec<DVec3> {
        let mut n = vec![DVec3::ZERO; self.v.len()];
        for t in 0..self.t.len() {
            let f = self.area_normal(t);
            for &i in &self.t[t] {
                n[i as usize] += f;
            }
        }
        n.into_iter().map(|x| x.normalize_or_zero()).collect()
    }

    /// Directed edge to the triangle that runs it.
    pub fn edges(&self) -> HashMap<(u32, u32), usize> {
        let mut e = HashMap::with_capacity(self.t.len() * 3);
        for (i, t) in self.t.iter().enumerate() {
            for k in 0..3 {
                e.insert((t[k], t[(k + 1) % 3]), i);
            }
        }
        e
    }

    /// Vertex buffer with one entry per (vertex, uv), and the indices into it.
    pub fn buffers(&self) -> MeshData {
        let mut seen: FastMap<(u32, (u32, u32), Option<(u32, u32)>), u32> =
            FastMap::with_capacity_and_hasher(self.v.len(), Default::default());
        let mut m = MeshData::default();
        for (ti,(t,uv)) in self.t.iter().zip(&self.uv).enumerate(){
            let uv1=self.uv1.get(ti);
            let tri = [0, 1, 2].map(|k| {
                *seen
                    .entry((t[k], uv[k].map(f32::to_bits).into(), uv1.map(|u| u[k].map(f32::to_bits).into())))
                    .or_insert_with(|| {
                        let p = self.v[t[k] as usize];
                        m.positions.push([p.x as f32, p.y as f32, p.z as f32]);
                        m.normals.push([0.0, 1.0, 0.0]);
                        m.uvs.push(uv[k]);
                        if let Some(u)=uv1{m.uvs1.push(u[k]);}
                        m.positions.len() as u32 - 1
                    })
            });
            m.indices.push(tri);
        }
        m.mat_slots = self.slot.clone();
        m
    }

    pub fn mesh(&self) -> RezeResult<MeshData> {
        apply_crease_normals(&self.buffers(), CREASE_DEG)
    }

    /// Normals plus a fresh box projection, for steps that lose the old uv.
    pub fn mesh_new_uv(&self) -> RezeResult<MeshData> {
        let mut m = self.mesh()?;
        apply_project_uv(&mut m, UvMode::Box, 1.0)?;
        Ok(m)
    }
}

/// True when every edge is shared by exactly two triangles running opposite ways.
///
/// First checks exact coordinate equality (normalizing `-0.0` to `+0.0`), so fine cuts and
/// point-for-point closed shells succeed immediately regardless of how close separate parts sit.
/// If trigonometric seam rounding (`~1e-7`) leaves open seam edges, falls back to a `1 µm`
/// symmetric connected-component weld (order-independent equivalence relation) that also rejects
/// zero-volume collapsed sheets.
pub fn is_watertight(m: &MeshData) -> bool {
    if m.indices.is_empty() {
        return false;
    }
    let mut ids: FastMap<(u32, u32, u32), u32> =
        FastMap::with_capacity_and_hasher(m.positions.len(), Default::default());
    let mut unique: Vec<DVec3> = Vec::new();
    let mut at: Vec<u32> = Vec::with_capacity(m.positions.len());
    for p in &m.positions {
        if !p[0].is_finite() || !p[1].is_finite() || !p[2].is_finite() {
            return false;
        }
        let key = (
            (p[0] + 0.0).to_bits(),
            (p[1] + 0.0).to_bits(),
            (p[2] + 0.0).to_bits(),
        );
        let id = *ids.entry(key).or_insert_with(|| {
            let next = unique.len() as u32;
            unique.push(DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64));
            next
        });
        at.push(id);
    }
    for tri in &m.indices {
        if tri.iter().any(|&i| (i as usize) >= at.len()) {
            return false;
        }
    }
    let manifold_edges = |map: &[u32]| {
        // Edges::of skips collapsed triangles. At least one face must
        // survive before a successful edge check can mean a closed shell.
        let has_face = m.indices.iter().any(|tri| {
            let [a, b, c] = tri.map(|i| map[i as usize]);
            a != b && b != c && c != a
        });
        has_face && crate::csg::each_edge_has_two_sides(m, map)
    };
    if manifold_edges(&at) {
        return true;
    }

    // Order-independent 1 µm connected-component weld for float trig seams (e.g. sin(TAU)).
    const SEAM_EPS: f64 = 1e-6;
    let inv = 1.0 / SEAM_EPS;
    let n = unique.len();
    // A loose point between two open edges must not bridge the gap in
    // this transitive weld. Only surface points can join the search.
    let mut used = vec![false; n];
    for &i in m.indices.iter().flatten() {
        used[at[i as usize] as usize] = true;
    }
    let surface = || unique.iter().enumerate().filter(|(i, _)| used[*i]);
    let mut parent: Vec<u32> = (0..n as u32).collect();
    fn find(parent: &mut [u32], mut x: u32) -> u32 {
        while parent[x as usize] != x {
            let gp = parent[parent[x as usize] as usize];
            parent[x as usize] = gp;
            x = gp;
        }
        x
    }
    let mut grid: FastMap<(i64, i64, i64), Vec<u32>> =
        FastMap::with_capacity_and_hasher(n, Default::default());
    for (u, &p) in surface() {
        let cell = (
            (p.x * inv).floor() as i64,
            (p.y * inv).floor() as i64,
            (p.z * inv).floor() as i64,
        );
        grid.entry(cell).or_default().push(u as u32);
    }
    let eps2 = SEAM_EPS * SEAM_EPS;
    for (u, &p) in surface() {
        let cx = (p.x * inv).floor() as i64;
        let cy = (p.y * inv).floor() as i64;
        let cz = (p.z * inv).floor() as i64;
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    let Some(bucket) = grid.get(&(cx + dx, cy + dy, cz + dz)) else {
                        continue;
                    };
                    for &v in bucket {
                        if (u as u32) < v && p.distance_squared(unique[v as usize]) <= eps2 {
                            let ru = find(&mut parent, u as u32);
                            let rv = find(&mut parent, v);
                            if ru != rv {
                                let pu = unique[ru as usize];
                                let pv = unique[rv as usize];
                                let ord = pu
                                    .x
                                    .total_cmp(&pv.x)
                                    .then(pu.y.total_cmp(&pv.y))
                                    .then(pu.z.total_cmp(&pv.z));
                                let (keep, drop_id) = if ord.is_le() { (ru, rv) } else { (rv, ru) };
                                parent[drop_id as usize] = keep;
                            }
                        }
                    }
                }
            }
        }
    }
    for u in 0..n as u32 {
        let r = find(&mut parent, u);
        parent[u as usize] = r;
    }
    let welded: Vec<u32> = at.iter().map(|&u| parent[u as usize]).collect();
    if !manifold_edges(&welded) {
        return false;
    }
    // Reject collapsed zero-volume double sheets.
    let mut vol6 = 0.0_f64;
    for tri in &m.indices {
        let a = unique[welded[tri[0] as usize] as usize];
        let b = unique[welded[tri[1] as usize] as usize];
        let c = unique[welded[tri[2] as usize] as usize];
        vol6 += a.dot(b.cross(c));
    }
    vol6.abs() > 1e-18
}
