// The reader of the old arrays of structs follows Rust3D (crates/r3d-io/src/blend/data.rs), commit 086a3a6. Licence: MIT OR Apache-2.0 (see THIRD-PARTY.md).
//! One mesh of a .blend as triangles. Old files keep arrays of structs, new ones named attributes; both are read.

use std::collections::HashMap;

use glam::{DVec2, DVec3, Vec3};

use super::{file::At, Lost};
use crate::{Mesh, Prim};

fn chunks<const N: usize>(b: &[u8]) -> impl Iterator<Item = [u8; N]> + '_ {
    b.chunks_exact(N).map(|c| c.try_into().expect("exact chunk"))
}
fn ints(b: &[u8]) -> Vec<u32> {
    chunks::<4>(b).map(u32::from_le_bytes).collect()
}
fn floats(b: &[u8]) -> Vec<f32> {
    chunks::<4>(b).map(f32::from_le_bytes).collect()
}
fn pairs(b: &[u8]) -> Vec<[f32; 2]> {
    floats(b).chunks_exact(2).map(|v| [v[0], v[1]]).collect()
}
fn triples(b: &[u8]) -> Vec<[f32; 3]> {
    floats(b).chunks_exact(3).map(|v| [v[0], v[1], v[2]]).collect()
}
fn linear(c: u8) -> f32 {
    let v = c as f32 / 255.0;
    if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

#[derive(Default)]
struct Raw {
    positions: Vec<[f32; 3]>,
    edges: Vec<[u32; 2]>,
    offsets: Vec<u32>,
    corner_verts: Vec<u32>,
    corner_edges: Vec<u32>,
    sharp_faces: Vec<bool>,
    sharp_edges: Vec<bool>,
    slots: Vec<u32>,
    uvs: Vec<(String, Vec<[f32; 2]>)>,
    /// per corner (true) or per point
    colors: Vec<(bool, Vec<[f32; 4]>)>,
    weights: bool,
}

fn read_raw(a: &At, lost: &mut Lost, name: &str) -> Raw {
    let mut r = Raw::default();
    let skip = |n: &str| n.starts_with('.') || n.is_empty();
    // ---- attributes, 5.0 and later (domain: point, edge, face, corner)
    for x in a.array("attribute_storage.dna_attributes").into_iter().take(a.i("attribute_storage.dna_attributes_num").max(0) as usize) {
        let (called, kind, domain) = (x.str("name"), x.i("data_type"), x.i("domain"));
        let raw = x.raw("data>data");
        match (called.as_str(), kind) {
            ("position", _) => r.positions = triples(raw),
            (".edge_verts", _) => r.edges = ints(raw).chunks_exact(2).map(|e| [e[0], e[1]]).collect(),
            (".corner_vert", _) => r.corner_verts = ints(raw),
            (".corner_edge", _) => r.corner_edges = ints(raw),
            ("sharp_face", 0) => r.sharp_faces = raw.iter().map(|&b| b != 0).collect(),
            ("sharp_edge", 0) => r.sharp_edges = raw.iter().map(|&b| b != 0).collect(),
            ("material_index", 3) => r.slots = ints(raw),
            (n, 6) if domain == 3 && !skip(n) => r.uvs.push((called.clone(), pairs(raw))),
            (n, 9) if domain != 1 && domain != 2 && !skip(n) => r.colors.push((domain == 3, chunks::<4>(raw).map(|c| [linear(c[0]), linear(c[1]), linear(c[2]), c[3] as f32 / 255.0]).collect())),
            (n, 10) if domain != 1 && domain != 2 && !skip(n) => r.colors.push((domain == 3, floats(raw).chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]).collect())),
            (n, _) if !skip(n) => lost.add(format!("mesh attribute '{n}' is not carried over"), name),
            _ => {}
        }
    }
    // ---- layers of custom data, before that
    for (field, corner) in [("vdata", false), ("edata", false), ("pdata", false), ("ldata", true)] {
        for l in a.array(&format!("{field}.layers")).into_iter().take(a.i(&format!("{field}.totlayer")).max(0) as usize) {
            let (called, kind, raw) = (l.str("name"), l.i("type"), l.raw("data"));
            let items = l.array("data");
            let of = items.first().map_or("", |i| i.name());
            match (of, called.as_str(), kind) {
                ("MDeformVert", _, _) => r.weights = true,
                ("MVert", _, _) => r.positions = items.iter().map(|v| v.floats::<3>("co").unwrap_or_default()).collect(),
                ("MLoop", _, _) => (r.corner_verts, r.corner_edges) = items.iter().map(|l| (l.i("v") as u32, l.i("e") as u32)).unzip(),
                ("MEdge", _, _) | ("MPoly", _, _) => {}
                ("MLoopUV", _, _) => r.uvs.push((called.clone(), items.iter().map(|u| u.floats::<2>("uv").unwrap_or_default()).collect())),
                (_, _, 17) if field != "pdata" => r.colors.push((corner, chunks::<4>(raw).map(|c| [linear(c[0]), linear(c[1]), linear(c[2]), c[3] as f32 / 255.0]).collect())),
                (_, _, 47) if field != "pdata" => r.colors.push((corner, floats(raw).chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]).collect())),
                (_, "position", _) => r.positions = triples(raw),
                (_, ".edge_verts", _) => r.edges = ints(raw).chunks_exact(2).map(|e| [e[0], e[1]]).collect(),
                (_, ".corner_vert", _) => r.corner_verts = ints(raw),
                (_, ".corner_edge", _) => r.corner_edges = ints(raw),
                (_, "sharp_face", 50) => r.sharp_faces = raw.iter().map(|&b| b != 0).collect(),
                (_, "sharp_edge", 50) => r.sharp_edges = raw.iter().map(|&b| b != 0).collect(),
                (_, "material_index", 11) => r.slots = ints(raw),
                (_, n, 49) if corner && !skip(n) => r.uvs.push((called.clone(), pairs(raw))),
                (_, _, 41) => lost.add("custom split normals are not carried over", name),
                (_, n, 48 | 10 | 11) if !skip(n) => lost.add(format!("mesh attribute '{n}' is not carried over"), name),
                _ => {}
            }
        }
    }
    // ---- arrays that hang on the mesh itself in old files
    if r.positions.is_empty() {
        r.positions = a.array("mvert").iter().map(|v| v.floats::<3>("co").unwrap_or_default()).collect();
    }
    if r.corner_verts.is_empty() {
        (r.corner_verts, r.corner_edges) = a.array("mloop").iter().map(|l| (l.i("v") as u32, l.i("e") as u32)).unzip();
    }
    let named = |field: &str, layers: &str, kind: &str| {
        let own = a.array(field);
        if !own.is_empty() {
            return own;
        }
        a.array(layers).into_iter().map(|l| l.array("data")).find(|d| d.first().is_some_and(|i| i.name() == kind)).unwrap_or_default()
    };
    if r.edges.is_empty() {
        let l = named("medge", "edata.layers", "MEdge");
        r.edges = l.iter().map(|e| [e.i("v1") as u32, e.i("v2") as u32]).collect();
        r.sharp_edges = l.iter().map(|e| e.i("flag") & (1 << 9) != 0).collect();
    }
    if a.has("poly_offset_indices") && a.key("poly_offset_indices") != 0 {
        r.offsets = ints(a.raw("poly_offset_indices"));
    } else {
        let l = named("mpoly", "pdata.layers", "MPoly");
        if let Some(last) = l.last() {
            r.offsets = l.iter().map(|p| p.i("loopstart") as u32).collect();
            r.offsets.push((last.i("loopstart") + last.i("totloop")) as u32);
            r.sharp_faces = l.iter().map(|p| p.i("flag") & 1 == 0).collect();
            if l[0].has("mat_nr") {
                r.slots = l.iter().map(|p| p.i("mat_nr").max(0) as u32).collect();
            }
        }
    }
    r
}

/// Triangles of one face as corner numbers 0..n, by cutting ears, so that concave faces stay right.
fn ears(points: &[DVec3], out: &mut Vec<[usize; 3]>) {
    let n = points.len();
    if n == 3 {
        out.push([0, 1, 2]);
        return;
    }
    let normal = (0..n).fold(DVec3::ZERO, |s, i| s + points[i].cross(points[(i + 1) % n]));
    let drop = if normal.x.abs() >= normal.y.abs() && normal.x.abs() >= normal.z.abs() { 0 } else if normal.y.abs() >= normal.z.abs() { 1 } else { 2 };
    let sign = if normal[drop] < 0.0 { -1.0 } else { 1.0 };
    let flat: Vec<DVec2> = points.iter().map(|p| DVec2::new(p[(drop + 1) % 3], p[(drop + 2) % 3])).collect();
    let cross = |a: usize, b: usize, c: usize| sign * (flat[b] - flat[a]).perp_dot(flat[c] - flat[a]);
    let mut left: Vec<usize> = (0..n).collect();
    while left.len() > 3 {
        let m = left.len();
        let ear = (0..m).find(|&i| {
            let (a, b, c) = (left[(i + m - 1) % m], left[i], left[(i + 1) % m]);
            cross(a, b, c) > 0.0 && !left.iter().any(|&p| p != a && p != b && p != c && cross(a, b, p) >= 0.0 && cross(b, c, p) >= 0.0 && cross(c, a, p) >= 0.0)
        });
        // a face that crosses itself has no ear: cut anywhere
        let i = ear.unwrap_or(1);
        out.push([left[(i + m - 1) % m], left[i], left[(i + 1) % m]]);
        left.remove(i);
    }
    out.push([left[0], left[1], left[2]]);
}

fn root(up: &mut [u32], mut i: u32) -> u32 {
    while up[i as usize] != i {
        up[i as usize] = up[up[i as usize] as usize];
        i = up[i as usize];
    }
    i
}

pub(super) fn read(a: &At, slots: &[Option<usize>], scale: f32, lost: &mut Lost) -> Result<Option<Mesh>, String> {
    let name = a.id();
    let mut r = read_raw(a, lost, &name);
    let count = |f: &str, g: &str| a.i(if a.has(f) { f } else { g }).max(0) as usize;
    let (nv, nf, nc) = (count("totvert", "verts_num"), count("totpoly", "faces_num"), count("totloop", "corners_num"));
    if a.ptr("key").is_some() {
        lost.add("shape keys are not carried over", &name);
    }
    if r.weights || a.ptr("dvert").is_some() {
        lost.add("vertex groups and skin weights are not carried over", &name);
    }
    if nf == 0 {
        if nv > 0 {
            lost.add("meshes of only points or edges are left out", &name);
        }
        return Ok(None);
    }
    if r.positions.len() != nv || r.corner_verts.len() != nc || r.offsets.len() != nf + 1 {
        return Err(format!("{} of {nv} points, {} of {nc} corners, {} of {nf} faces were found", r.positions.len(), r.corner_verts.len(), r.offsets.len().saturating_sub(1)));
    }
    if r.offsets.windows(2).any(|w| w[1] < w[0].saturating_add(3)) || r.offsets[nf] as usize > nc || r.corner_verts.iter().any(|&v| v as usize >= nv) {
        return Err("the faces are damaged".into());
    }
    let point = |c: usize| Vec3::from_array(r.positions[r.corner_verts[c] as usize]);
    let face = |f: usize| r.offsets[f] as usize..r.offsets[f + 1] as usize;
    let normals: Vec<Vec3> = (0..nf)
        .map(|f| {
            let c = face(f);
            let next = |i: usize| if i + 1 == c.end { c.start } else { i + 1 };
            c.clone().fold(Vec3::ZERO, |s, i| s + point(i).cross(point(next(i)))).normalize_or_zero()
        })
        .collect();
    // corners of smooth faces that share a smooth edge share their normal
    let smooth = |f: usize| !r.sharp_faces.get(f).copied().unwrap_or(false);
    let mut up: Vec<u32> = (0..nc as u32).collect();
    let mut first: HashMap<u32, [(u32, u32); 2]> = HashMap::new();
    for f in (0..nf).filter(|&f| smooth(f)) {
        let c = face(f);
        for i in c.clone() {
            let next = if i + 1 == c.end { c.start } else { i + 1 };
            let Some(&e) = r.corner_edges.get(i) else { continue };
            if r.sharp_edges.get(e as usize).copied().unwrap_or(false) {
                continue;
            }
            let (a, b) = if r.corner_verts[i] <= r.corner_verts[next] { (i, next) } else { (next, i) };
            match first.get(&e) {
                Some(&[(x, _), (y, _)]) => {
                    for (p, q) in [(a as u32, x), (b as u32, y)] {
                        let (p, q) = (root(&mut up, p), root(&mut up, q));
                        up[p as usize] = q;
                    }
                }
                None => {
                    first.insert(e, [(a as u32, 0), (b as u32, 0)]);
                }
            }
        }
    }
    let mut sum = vec![Vec3::ZERO; nc];
    for f in 0..nf {
        for i in face(f) {
            // weighted by the angle of the corner
            let c = face(f);
            let before = if i == c.start { c.end - 1 } else { i - 1 };
            let after = if i + 1 == c.end { c.start } else { i + 1 };
            let angle = (point(before) - point(i)).angle_between(point(after) - point(i));
            let at = root(&mut up, i as u32) as usize;
            sum[at] += normals[f] * if angle.is_finite() { angle } else { 0.0 };
        }
    }
    r.uvs.retain(|u| u.1.len() == nc);
    for (extra, _) in r.uvs.iter().skip(2) {
        lost.add(format!("UV map '{extra}' is not carried over (two are kept)"), &name);
    }
    r.colors.retain(|c| c.1.len() == if c.0 { nc } else { nv });
    if r.colors.len() > 1 {
        lost.add("only the first color layer is kept", &name);
    }

    let mut prims: Vec<Prim> = Vec::new();
    let mut of_slot: HashMap<u32, usize> = HashMap::new();
    let mut seen: Vec<HashMap<[u32; 9], u32>> = Vec::new();
    let mut tris = Vec::new();
    for f in 0..nf {
        let slot = r.slots.get(f).copied().unwrap_or(0).min(slots.len().saturating_sub(1) as u32);
        let at = *of_slot.entry(slot).or_insert_with(|| {
            prims.push(Prim { material: slots.get(slot as usize).copied().flatten(), ..Default::default() });
            seen.push(HashMap::new());
            prims.len() - 1
        });
        let corners = face(f);
        let points: Vec<DVec3> = corners.clone().map(|c| point(c).as_dvec3()).collect();
        tris.clear();
        ears(&points, &mut tris);
        for &k in tris.iter().flatten() {
            let c = corners.start + k;
            let v = r.corner_verts[c] as usize;
            let normal = if smooth(f) { sum[root(&mut up, c as u32) as usize].normalize_or_zero() } else { normals[f] };
            let normal = if normal == Vec3::ZERO { Vec3::Z } else { normal };
            let uv = |n: usize| r.uvs.get(n).map_or([0.0; 2], |u| [u.1[c][0], 1.0 - u.1[c][1]]);
            let color = r.colors.first().map_or([1.0; 4], |x| x.1[if x.0 { c } else { v }]);
            let (a, b) = (uv(0), uv(1));
            let key = [v as u32, normal.x.to_bits(), normal.y.to_bits(), normal.z.to_bits(), a[0].to_bits(), a[1].to_bits(), b[0].to_bits(), b[1].to_bits(), color.iter().fold(0u32, |h, c| h.rotate_left(8) ^ c.to_bits())];
            let p = &mut prims[at];
            let index = *seen[at].entry(key).or_insert_with(|| {
                p.positions.push(r.positions[v].map(|x| x * scale));
                p.normals.push(normal.to_array());
                if !r.uvs.is_empty() {
                    p.uvs.push(a);
                }
                if r.uvs.len() > 1 {
                    p.uvs1.push(b);
                }
                if !r.colors.is_empty() {
                    p.colors.push(color);
                }
                p.positions.len() as u32 - 1
            });
            p.indices.push(index);
        }
    }
    Ok(Some(Mesh { name, prims }))
}
