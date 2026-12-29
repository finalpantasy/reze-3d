//! Reads a .glb into flat world-space triangles with names, pieces and edges.
use glam::{Mat3, Mat4, Vec2, Vec3};
use gltf::texture::{WrappingMode, MagFilter, MinFilter};
use rayon::prelude::*;
use std::collections::HashMap;
use std::path::Path;

pub const NONE: u32 = u32::MAX;

pub struct Tex {
    pub w: usize,
    pub h: usize,
    pub px: Vec<[u8; 4]>,
}

impl Tex {
    /// Nearest pixel, repeating.
    pub fn at(&self, uv: Vec2) -> [u8; 4] {
        self.at_wrapped(uv, [WrappingMode::Repeat; 2])
    }

    /// Nearest pixel with independent material U/V addressing. Filtering is
    /// still nearest, not a full glTF min/mag or mipmap implementation.
    pub fn at_wrapped(&self, uv: Vec2, wrap: [WrappingMode; 2]) -> [u8; 4] {
        let f = |v: f32, n: usize, mode| {
            let v = if v.is_finite() { v } else { 0.0 };
            let v = match mode {
                WrappingMode::Repeat => v.rem_euclid(1.0),
                WrappingMode::ClampToEdge => v.clamp(0.0, 1.0),
                WrappingMode::MirroredRepeat => {
                    let v = v.rem_euclid(2.0);
                    v.min(2.0 - v)
                }
            };
            ((v * n as f32) as usize).min(n - 1)
        };
        self.px[f(uv.y, self.h, wrap[1]) * self.w + f(uv.x, self.w, wrap[0])]
    }

    /// Linear-light RGB interpolation at level zero. Each integer neighbor
    /// is addressed separately, including repeat/mirror seams.
    pub fn linear_rgb(&self, uv: Vec2, wrap: [WrappingMode; 2]) -> Vec3 {
        let axis = |v: f32, count: usize, mode: WrappingMode| {
            let n = count as i64;
            let v = if v.is_finite() { v as f64 } else { 0.0 };
            // Reduce before scaling (including arbitrarily large finite UV).
            let v = match mode {
                WrappingMode::Repeat => v.rem_euclid(1.0),
                WrappingMode::ClampToEdge => v.clamp(0.0, 1.0),
                WrappingMode::MirroredRepeat => v.rem_euclid(2.0),
            };
            let x = v * n as f64 - 0.5;
            let i = x.floor() as i64;
            let f = (x - i as f64) as f32;
            let addr = |i: i64| -> usize {
                let i = match mode {
                    WrappingMode::Repeat => i.rem_euclid(n),
                    WrappingMode::ClampToEdge => i.clamp(0, n - 1),
                    WrappingMode::MirroredRepeat => {
                        let k = i.rem_euclid(2 * n);
                        k.min(2 * n - 1 - k)
                    }
                };
                i as usize
            };
            (addr(i), addr(i + 1), f)
        };
        let (x0, x1, fx) = axis(uv.x, self.w, wrap[0]);
        let (y0, y1, fy) = axis(uv.y, self.h, wrap[1]);
        static SRGB: std::sync::OnceLock<[f32; 256]> = std::sync::OnceLock::new();
        let table = SRGB.get_or_init(|| std::array::from_fn(|i| to_linear(i as f32 / 255.0)));
        let rgb = |x, y| {
            let p: [u8; 4] = self.px[y * self.w + x];
            Vec3::new(table[p[0] as usize], table[p[1] as usize], table[p[2] as usize])
        };
        rgb(x0, y0).lerp(rgb(x1, y0), fx).lerp(rgb(x0, y1).lerp(rgb(x1, y1), fx), fy)
    }
}

pub struct Mat {
    pub name: String,
    /// Linear factor.
    pub base: [f32; 4],
    pub tex: Option<usize>,
    /// Addressing is a material binding property, not image identity.
    pub wrap: [WrappingMode; 2],
    /// Fixed level-zero preview filter (not screen-footprint or mip selection).
    pub linear: bool,
    pub double_sided: bool,
    pub see_through: bool,
    /// Average color, sRGB 0..1.
    pub color: Vec3,
}

pub struct Part {
    pub name: String,
    pub lo: Vec3,
    pub hi: Vec3,
    /// Reference-corner occurrences, not unique accessor vertices.
    pub declared_normal_corners: u64,
    pub unusable_normal_corners: u64,
    pub unusable_normal_tri: u32,
}

/// A connected set of triangles inside one part, one material.
pub struct Piece {
    pub part: u32,
    pub mat: u32,
    pub lo: Vec3,
    pub hi: Vec3,
    pub tris: Vec<u32>,
    pub area: f32,
    /// Exact-position, single edge-connected piece with two faces per edge.
    /// This is not a full manifold or self-intersection proof.
    pub edge_closed: bool,
    pub winding_conflicts: u32,
    pub winding_witness: u32,
}

#[derive(Clone, Copy)]
pub struct Edge {
    pub a: Vec3,
    pub b: Vec3,
    pub t0: u32,
    pub t1: u32,
    pub crease: bool,
    /// Group of touching sharp edges: the rim of an opening is its own group.
    pub group: u32,
}

pub struct Model {
    pub pos: Vec<Vec3>,
    pub nrm: Vec<Vec3>,
    pub uv: Vec<Vec2>,
    pub weld: Vec<u32>,
    pub tris: Vec<[u32; 3]>,
    pub tri_n: Vec<Vec3>,
    pub tri_piece: Vec<u32>,
    pub parts: Vec<Part>,
    pub pieces: Vec<Piece>,
    pub mats: Vec<Mat>,
    pub texs: Vec<Tex>,
    pub edges: Vec<Edge>,
    /// Piece, box, and whether any edge in it is really sharp.
    pub groups: Vec<(u32, Vec3, Vec3, bool)>,
    pub lo: Vec3,
    pub hi: Vec3,
    /// Diagonal of the world box.
    pub size: f32,
    pub notes: Vec<String>,
    /// How materials are shown here, one line each: for the report file, not for the reader.
    pub fine_print: Vec<String>,
}

pub struct Uf(pub Vec<u32>);
impl Uf {
    pub fn new(n: usize) -> Uf {
        Uf((0..n as u32).collect())
    }
    pub fn find(&mut self, mut a: u32) -> u32 {
        while self.0[a as usize] != a {
            let up = self.0[self.0[a as usize] as usize];
            self.0[a as usize] = up;
            a = up;
        }
        a
    }
    pub fn join(&mut self, a: u32, b: u32) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            let (lo, hi) = (a.min(b), a.max(b));
            self.0[hi as usize] = lo;
        }
    }
}

pub fn to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

pub fn to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn part_names(doc: &gltf::Document) -> Vec<String> {
    let n = doc.nodes().count();
    let mut parent = vec![usize::MAX; n];
    let mut name: Vec<String> = Vec::with_capacity(n);
    for node in doc.nodes() {
        for c in node.children() {
            parent[c.index()] = node.index();
        }
        name.push(match (node.name(), node.mesh().and_then(|m| m.name().map(str::to_string))) {
            (Some(s), _) if !s.is_empty() => s.to_string(),
            (_, Some(s)) if !s.is_empty() => s,
            _ => format!("node{}", node.index()),
        });
    }
    // Files split by material hold "wheel" > "wheel_paint": the short name is the part.
    (0..n)
        .map(|i| {
            let mut i = i;
            for _ in 0..8 {
                let p = parent[i];
                if p == usize::MAX || name[i].len() <= name[p].len() || !name[i].starts_with(&format!("{}_", name[p])) {
                    break;
                }
                i = p;
            }
            name[i].clone()
        })
        .collect()
}

pub fn load(path: &Path) -> Result<Model, String> {
    reze_files::used(path);
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    from_bytes(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn from_bytes(bytes: &[u8]) -> Result<Model, String> {
    let g = gltf::Gltf::from_slice_without_validation(bytes).map_err(|e| format!("not a readable .glb ({e})"))?;
    for e in g.extensions_required() {
        if ["KHR_draco_mesh_compression", "EXT_meshopt_compression", "KHR_mesh_quantization"].contains(&e) {
            return Err(format!("the file needs {e}, which is not read here; export it without compression"));
        }
    }
    let blob = g.blob.as_deref().ok_or("the file has no binary part; give a .glb, not a .gltf with files beside it")?;
    let data = |b: gltf::Buffer| if b.index() == 0 { Some(blob) } else { None };
    let mut notes = Vec::new();
    let mut fine_print = Vec::new();

    // Base color pictures only.
    let mut want: Vec<usize> = Vec::new();
    let mut mats: Vec<Mat> = Vec::new();
    let mut add = |m: &gltf::Material, want: &mut Vec<usize>| {
        let p = m.pbr_metallic_roughness();
        let tex = p.base_color_texture().map(|t| {
            let i = t.texture().source().index();
            want.iter().position(|w| *w == i).unwrap_or_else(|| {
                want.push(i);
                want.len() - 1
            })
        });
        let wrap = p.base_color_texture().map_or([WrappingMode::Repeat; 2], |t| {
            let sampler = t.texture().sampler();
            [sampler.wrap_s(), sampler.wrap_t()]
        });
        let linear = p.base_color_texture().map_or(false, |t| {
            let sampler = t.texture().sampler();
            let mag = sampler.mag_filter().map(|f| f == MagFilter::Linear);
            let min = sampler.min_filter();
            let min_linear = min.map(|f| matches!(f, MinFilter::Linear | MinFilter::LinearMipmapNearest | MinFilter::LinearMipmapLinear));
            let mixed = mag.zip(min_linear).is_some_and(|(a,b)| a != b);
            let mip = min.is_some_and(|f| !matches!(f, MinFilter::Nearest | MinFilter::Linear));
            let linear = mag.or(min_linear).unwrap_or(false);
            if mixed || mip {
                let reason = match (mixed, mip) {
                    (true, true) => "mixed min/mag and mipmap",
                    (true, false) => "mixed min/mag",
                    _ => "mipmap",
                };
                fine_print.push(format!("material '{}' {reason} sampler: Eyes uses fixed level-zero {} preview, not footprint/mip selection",
                    m.name().unwrap_or("material"), if linear { "linear" } else { "nearest" }));
            }
            linear
        });
        let see = m.transmission().is_some_and(|t| t.transmission_factor() > 0.3) || m.alpha_mode() == gltf::material::AlphaMode::Blend;
        mats.push(Mat {
            name: m.name().unwrap_or("material").to_string(),
            base: p.base_color_factor(),
            tex,
            wrap,
            linear,
            double_sided: m.double_sided(),
            see_through: see,
            color: Vec3::splat(0.8),
        });
    };
    for m in g.materials() {
        add(&m, &mut want);
    }
    let default_mat = mats.len() as u32;
    mats.push(Mat { name: "default".into(), base: [0.8, 0.8, 0.8, 1.0], tex: None, wrap: [WrappingMode::Repeat; 2], linear: false, double_sided: false, see_through: false, color: Vec3::splat(0.8) });
    let images: Vec<gltf::Image> = g.images().collect();
    let decoded: Vec<Result<Tex, String>> = want
        .par_iter()
        .map(|i| match images.get(*i).map(|im| im.source()) {
            Some(gltf::image::Source::View { view, .. }) => {
                let s = blob.get(view.offset()..view.offset() + view.length()).ok_or("texture data is cut off")?;
                let im = crate::image::decode(s)?;
                Ok(Tex { w: im.w, h: im.h, px: im.px })
            }
            _ => Err("texture is not inside the file".into()),
        })
        .collect();
    let mut texs = Vec::new();
    let mut slot = Vec::new();
    for d in decoded {
        match d {
            Ok(t) => {
                slot.push(Some(texs.len()));
                texs.push(t);
            }
            Err(e) => {
                slot.push(None);
                notes.push(format!("a color texture could not be read ({e}); its plain color is used"));
            }
        }
    }
    let means: Vec<Vec3> = texs
        .par_iter()
        .map(|t| {
            let step = (t.px.len() / 20000).max(1);
            let (mut s, mut n) = (Vec3::ZERO, 0.0);
            for p in t.px.iter().step_by(step) {
                s += Vec3::new(to_linear(p[0] as f32 / 255.0), to_linear(p[1] as f32 / 255.0), to_linear(p[2] as f32 / 255.0));
                n += 1.0;
            }
            s / n
        })
        .collect();
    for m in &mut mats {
        m.tex = m.tex.and_then(|t| slot[t]);
        let t = m.tex.map_or(Vec3::ONE, |t| means[t]);
        m.color = Vec3::new(to_srgb(m.base[0] * t.x), to_srgb(m.base[1] * t.y), to_srgb(m.base[2] * t.z));
    }

    // Walk the scene.
    let names = part_names(&g.document);
    let mut parts: Vec<Part> = Vec::new();
    let mut part_of: HashMap<String, u32> = HashMap::new();
    let (mut pos, mut nrm, mut uv, mut tris, mut tri_part, mut tri_mat) = (vec![], vec![], vec![], vec![], vec![], vec![]);
    let nodes: Vec<gltf::Node> = g.nodes().collect();
    let mut stack: Vec<(usize, Mat4, usize)> = match g.default_scene().or_else(|| g.scenes().next()) {
        Some(s) => s.nodes().map(|n| (n.index(), Mat4::IDENTITY, 0)).collect(),
        None => return Err("the file has no scene".into()),
    };
    stack.reverse();
    let mut skinned = false;
    while let Some((i, up, depth)) = stack.pop() {
        if depth > 200 {
            return Err("the node tree is too deep or loops".into());
        }
        let node = &nodes[i];
        let m = up * Mat4::from_cols_array_2d(&node.transform().matrix());
        let kids: Vec<_> = node.children().map(|c| (c.index(), m, depth + 1)).collect();
        stack.extend(kids.into_iter().rev());
        let Some(mesh) = node.mesh() else { continue };
        let m = if node.skin().is_some() {
            skinned = true;
            Mat4::IDENTITY
        } else {
            m
        };
        let l = Mat3::from_mat4(m);
        let flip = l.determinant() < 0.0;
        let nm = if l.determinant().abs() > 1e-20 { l.inverse().transpose() } else { l };
        let part = *part_of.entry(names[i].clone()).or_insert_with(|| {
            parts.push(Part { name: names[i].clone(), lo: Vec3::INFINITY, hi: Vec3::NEG_INFINITY,
                declared_normal_corners: 0, unusable_normal_corners: 0, unusable_normal_tri: NONE });
            parts.len() as u32 - 1
        });
        for prim in mesh.primitives() {
            if prim.mode() != gltf::mesh::Mode::Triangles {
                continue;
            }
            let r = prim.reader(|b| data(b));
            let Some(ps) = r.read_positions() else { continue };
            let base = pos.len() as u32;
            pos.extend(ps.map(|p| m.transform_point3(Vec3::from(p))));
            let n = pos.len() - base as usize;
            if pos[base as usize..].iter().any(|p| !p.is_finite()) {
                return Err(format!("part {} has broken positions (not numbers)", names[i]));
            }
            let declared_normals = prim.get(&gltf::mesh::Semantic::Normals).is_some();
            match r.read_normals() {
                Some(ns) => {
                    let start = nrm.len();
                    nrm.extend(ns.map(|v| (nm * Vec3::from(v)).normalize_or_zero()));
                    let count = nrm.len() - start;
                    if count != n {
                        return Err(format!("part {} NORMAL count {count} differs from POSITION count {n}", names[i]));
                    }
                }
                None if declared_normals => return Err(format!("part {} declared NORMAL accessor is unreadable", names[i])),
                None => nrm.extend(std::iter::repeat_n(Vec3::ZERO, n)),
            }
            nrm.resize(pos.len(), Vec3::ZERO);
            let (set, tf) = prim.material().pbr_metallic_roughness().base_color_texture().map_or((0, None), |t| {
                let transform = t.texture_transform();
                let set = transform.as_ref().and_then(|x| x.tex_coord()).unwrap_or(t.tex_coord());
                let tf = transform.map(|x| (Vec2::from(x.offset()), x.rotation(), Vec2::from(x.scale())));
                (set, tf)
            });
            if let Some(us) = r.read_tex_coords(set) {
                uv.extend(us.into_f32().map(|u| {
                    let u = Vec2::from(u);
                    match tf {
                        Some((o, r, s)) => {
                            let u = u * s;
                            Vec2::new(r.cos() * u.x - r.sin() * u.y, r.sin() * u.x + r.cos() * u.y) + o
                        }
                        None => u,
                    }
                }));
            }
            uv.resize(pos.len(), Vec2::ZERO);
            let idx: Vec<u32> = match r.read_indices() {
                Some(x) => x.into_u32().collect(),
                None => (0..n as u32).collect(),
            };
            let mat = prim.material().index().map_or(default_mat, |m| m as u32);
            for t in idx.chunks_exact(3) {
                if t.iter().any(|v| *v as usize >= n) {
                    return Err(format!("part {} points at missing corners", names[i]));
                }
                if declared_normals {
                    let p = &mut parts[part as usize];
                    p.declared_normal_corners += 3;
                    let bad = t.iter().filter(|&&v| {
                        let n = nrm[base as usize + v as usize];
                        n == Vec3::ZERO || !n.is_finite()
                    }).count() as u64;
                    if bad > 0 {
                        p.unusable_normal_corners += bad;
                        if p.unusable_normal_tri == NONE { p.unusable_normal_tri = tris.len() as u32; }
                    }
                }
                let t = if flip { [t[0], t[2], t[1]] } else { [t[0], t[1], t[2]] };
                tris.push(t.map(|v| v + base));
                tri_part.push(part);
                tri_mat.push(mat);
            }
        }
    }
    if tris.is_empty() {
        return Err("the file has no triangles".into());
    }
    if skinned {
        notes.push("skinned parts are looked at in their rest pose".into());
    }
    for p in &parts {
        if p.unusable_normal_corners > 0 {
            notes.push(format!("part '{}' has {} of {} declared normal corners unusable after reading/transform; Eyes uses a fallback for inspection",
                p.name,p.unusable_normal_corners,p.declared_normal_corners));
        }
    }
    build(pos, nrm, uv, tris, tri_part, tri_mat, parts, mats, texs, notes).map(|m| Model { fine_print, ..m })
}

#[allow(clippy::too_many_arguments)]
fn build(
    pos: Vec<Vec3>,
    mut nrm: Vec<Vec3>,
    uv: Vec<Vec2>,
    tris: Vec<[u32; 3]>,
    tri_part: Vec<u32>,
    tri_mat: Vec<u32>,
    mut parts: Vec<Part>,
    mats: Vec<Mat>,
    texs: Vec<Tex>,
    notes: Vec<String>,
) -> Result<Model, String> {
    let (mut lo, mut hi) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    for t in &tris {
        for v in t {
            lo = lo.min(pos[*v as usize]);
            hi = hi.max(pos[*v as usize]);
        }
    }
    let size = (hi - lo).length();
    if size <= 0.0 || !size.is_finite() {
        return Err("the model has no size".into());
    }
    // Weld: corners in the same place inside the same part count as one point.
    let q = size as f64 * 2e-6;
    let mut order: Vec<(u32, [i64; 3], u32)> = Vec::with_capacity(pos.len());
    let mut vpart = vec![NONE; pos.len()];
    for (t, p) in tris.iter().zip(&tri_part) {
        for v in t {
            vpart[*v as usize] = *p;
        }
    }
    for (i, p) in pos.iter().enumerate() {
        let k = |x: f32, l: f32| ((x - l) as f64 / q).round() as i64;
        order.push((vpart[i], [k(p.x, lo.x), k(p.y, lo.y), k(p.z, lo.z)], i as u32));
    }
    order.par_sort_unstable();
    let mut weld = vec![0u32; pos.len()];
    let mut rep = 0;
    for i in 0..order.len() {
        if i == 0 || order[i].0 != order[i - 1].0 || order[i].1 != order[i - 1].1 {
            rep = order[i].2;
        }
        weld[order[i].2 as usize] = rep;
    }
    let tri_n: Vec<Vec3> = tris
        .par_iter()
        .map(|t| {
            let [a, b, c] = t.map(|v| pos[v as usize]);
            (b - a).cross(c - a).normalize_or_zero()
        })
        .collect();
    for (t, n) in tris.iter().zip(&tri_n) {
        for v in t {
            if nrm[*v as usize] == Vec3::ZERO {
                nrm[*v as usize] = *n;
            }
        }
    }
    // Pieces: joined through shared corners, same material.
    let mut uf = Uf::new(tris.len());
    let mut seen: HashMap<(u32, u32), u32> = HashMap::with_capacity(tris.len());
    for (i, t) in tris.iter().enumerate() {
        for v in t {
            let k = (weld[*v as usize], tri_mat[i]);
            match seen.get(&k) {
                Some(o) => uf.join(i as u32, *o),
                None => {
                    seen.insert(k, i as u32);
                }
            }
        }
    }
    let mut pieces: Vec<Piece> = Vec::new();
    let mut id = HashMap::new();
    let mut tri_piece = vec![0u32; tris.len()];
    for i in 0..tris.len() {
        let r = uf.find(i as u32);
        let p = *id.entry(r).or_insert_with(|| {
            pieces.push(Piece { part: tri_part[i], mat: tri_mat[i], lo: Vec3::INFINITY, hi: Vec3::NEG_INFINITY, tris: vec![], area: 0.0, edge_closed: true, winding_conflicts: 0, winding_witness: NONE });
            pieces.len() as u32 - 1
        });
        tri_piece[i] = p;
        let pc = &mut pieces[p as usize];
        pc.tris.push(i as u32);
        // The approximate positional weld is useful for QA grouping, but
        // a near-gap must not become an exact closed-shell orientation proof.
        let w = tris[i].map(|v| weld[v as usize]);
        if tri_n[i] == Vec3::ZERO || !tri_n[i].is_finite() ||
            w[0] == w[1] || w[1] == w[2] || w[2] == w[0] ||
            tris[i].iter().zip(w).any(|(v, q)| pos[*v as usize] != pos[q as usize]) {
            pc.edge_closed = false;
        }
        let [a, b, c] = tris[i].map(|v| pos[v as usize]);
        pc.area += (b - a).cross(c - a).length() * 0.5;
        pc.lo = pc.lo.min(a).min(b).min(c);
        pc.hi = pc.hi.max(a).max(b).max(c);
    }
    for p in &pieces {
        let pt = &mut parts[p.part as usize];
        pt.lo = pt.lo.min(p.lo);
        pt.hi = pt.hi.max(p.hi);
    }
    // Edges.
    let mut he: Vec<(u32, u32, u32)> = tris
        .par_iter()
        .enumerate()
        .flat_map_iter(|(i, t)| {
            let w = t.map(|v| weld[v as usize]);
            [(w[0], w[1]), (w[1], w[2]), (w[2], w[0])].into_iter().filter(|e| e.0 != e.1).map(move |(a, b)| (a.min(b), a.max(b), i as u32))
        })
        .collect();
    he.par_sort_unstable();
    // Reuse the old vertex-connected triangle UF storage, not another
    // triangle-sized allocation. Rebuild connectivity through shared edges.
    for (i, v) in uf.0.iter_mut().enumerate() { *v = i as u32; }
    let mut edges = Vec::new();
    let mut guf = Uf::new(pos.len());
    let mut i = 0;
    while i < he.len() {
        let mut j = i + 1;
        while j < he.len() && he[j].0 == he[i].0 && he[j].1 == he[i].1 {
            j += 1;
        }
        let (a, b) = (pos[he[i].0 as usize], pos[he[i].1 as usize]);
        let t0 = he[i].2;
        let t1 = if j > i + 1 { he[i + 1].2 } else { NONE };
        let pc = tri_piece[t0 as usize] as usize;
        if j == i + 2 && tri_piece[t1 as usize] as usize == pc {
            uf.join(t0, t1);
            let edge_dir = |t: u32| {
                let w = tris[t as usize].map(|v| weld[v as usize]);
                [(w[0],w[1]),(w[1],w[2]),(w[2],w[0])].contains(&(he[i].0,he[i].1))
            };
            if edge_dir(t0) == edge_dir(t1) {
                pieces[pc].winding_conflicts = pieces[pc].winding_conflicts.saturating_add(1);
                if pieces[pc].winding_witness == NONE { pieces[pc].winding_witness = t0; }
            }
        } else {
            // Boundary, nonmanifold or material/part split: no closed-piece
            // inference from this edge group.
            for &(_, _, t) in &he[i..j] { pieces[tri_piece[t as usize] as usize].edge_closed = false; }
        }
        let (crease, keep) = if t1 == NONE {
            (true, true)
        } else {
            let ang = tri_n[t0 as usize].dot(tri_n[t1 as usize]).clamp(-1.0, 1.0).acos();
            let tall = |t: u32| {
                let [p, q, r] = tris[t as usize].map(|v| pos[v as usize]);
                (q - p).cross(r - p).length() / (b - a).length().max(1e-12)
            };
            let narrow = tall(t0).min(tall(t1));
            // A narrow rounding reads as an edge; the tip of a round shape does not.
            let run = (b - a).length();
            let tight = ang > 0.05 && narrow / ang < 0.006 * size && run > 0.008 * size && run > 2.5 * narrow;
            (ang > 0.44 || tight || tri_mat[t0 as usize] != tri_mat[t1 as usize], ang > 0.002)
        };
        if keep || crease {
            if crease {
                guf.join(he[i].0, he[i].1);
            }
            edges.push(Edge { a, b, t0, t1, crease, group: he[i].0 });
        }
        i = j;
    }
    for p in &mut pieces {
        if p.edge_closed {
            let root = uf.find(p.tris[0]);
            p.edge_closed = p.tris.iter().all(|&t| uf.find(t) == root);
        }
    }
    let mut gid: HashMap<u32, u32> = HashMap::new();
    let mut groups: Vec<(u32, Vec3, Vec3, bool)> = Vec::new();
    for e in &mut edges {
        if !e.crease {
            e.group = NONE;
            continue;
        }
        let r = guf.find(e.group);
        let g = *gid.entry(r).or_insert_with(|| {
            groups.push((tri_piece[e.t0 as usize], Vec3::INFINITY, Vec3::NEG_INFINITY, false));
            groups.len() as u32 - 1
        });
        e.group = g;
        let g = &mut groups[g as usize];
        g.1 = g.1.min(e.a).min(e.b);
        g.2 = g.2.max(e.a).max(e.b);
        g.3 |= e.t1 == NONE || tri_n[e.t0 as usize].dot(tri_n[e.t1 as usize]) < 0.905;
    }
    Ok(Model { pos, nrm, uv, weld, tris, tri_n, tri_piece, parts, pieces, mats, texs, edges, groups, lo, hi, size, notes, fine_print: Vec::new() })
}

/// A plain word for a color (sRGB 0..1).
pub fn color_word(c: Vec3) -> String {
    let (mx, mn) = (c.max_element(), c.min_element());
    let l = (mx + mn) / 2.0;
    let sat = if mx - mn < 1e-4 { 0.0 } else { (mx - mn) / mx };
    if mx < 0.13 {
        return "black".into();
    }
    if sat < 0.13 {
        return if l > 0.9 { "white" } else if l > 0.65 { "light gray" } else if l > 0.35 { "gray" } else { "dark gray" }.into();
    }
    let d = mx - mn;
    let h = if mx == c.x {
        ((c.y - c.z) / d).rem_euclid(6.0)
    } else if mx == c.y {
        (c.z - c.x) / d + 2.0
    } else {
        (c.x - c.y) / d + 4.0
    } * 60.0;
    let hue = match h as i32 {
        0..=14 => "red",
        15..=40 => {
            if mx < 0.6 || sat < 0.45 {
                "brown"
            } else {
                "orange"
            }
        }
        41..=68 => "yellow",
        69..=165 => "green",
        166..=195 => "teal",
        196..=255 => "blue",
        256..=320 => "purple",
        _ => "red",
    };
    let shade = if mx < 0.4 { "dark " } else if l > 0.7 { "pale " } else { "" };
    format!("{shade}{hue}")
}

pub fn hex(c: Vec3) -> String {
    let f = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", f(c.x), f(c.y), f(c.z))
}

impl Model {
    pub fn center(&self) -> Vec3 {
        (self.lo + self.hi) * 0.5
    }
    pub fn part_of(&self, tri: u32) -> &Part {
        &self.parts[self.pieces[self.tri_piece[tri as usize] as usize].part as usize]
    }
    pub fn pieces_in(&self, part: u32) -> usize {
        self.pieces.iter().filter(|p| p.part == part).count()
    }
    /// Where a point sits in the whole: "front left top".
    pub fn place(&self, p: Vec3) -> String {
        let r = (p - self.lo) / (self.hi - self.lo).max(Vec3::splat(1e-9));
        let mut w = Vec::new();
        if r.z > 0.62 { w.push("front") } else if r.z < 0.38 { w.push("rear") }
        if r.x > 0.62 { w.push("left") } else if r.x < 0.38 { w.push("right") }
        if r.y > 0.62 { w.push("top") } else if r.y < 0.3 { w.push("bottom") }
        if w.is_empty() { "middle".into() } else { w.join(" ") }
    }
    pub fn piece_name(&self, piece: u32) -> String {
        let p = &self.pieces[piece as usize];
        let name = &self.parts[p.part as usize].name;
        if self.pieces_in(p.part) == 1 {
            return name.clone();
        }
        format!("{name} ({} piece, {})", color_word(self.mats[p.mat as usize].color), self.place((p.lo + p.hi) * 0.5))
    }
}
