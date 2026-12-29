//! Ways to make a .glb smaller or lighter to draw: smaller numbers (KHR_mesh_quantization),
//! packed buffers (EXT_meshopt_compression), detail levels (MSFT_lod) and many copies in one node
//! (EXT_mesh_gpu_instancing).

use crate::stream::{self, Seg};
use crate::{BinBuilder, MeshAccessors};
use rayon::prelude::*;
use reze_types::{ErrorCode, MeshData, NodeDef, RezeError, RezeResult};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// How to write the model. The default gives a plain .glb that every program reads.
#[derive(Default, Clone, Copy)]
pub struct Options<'a> {
    /// Copies of a mesh under one parent become one node with EXT_mesh_gpu_instancing.
    pub instancing: bool,
    /// Store positions in 16 bits and directions in 8 (KHR_mesh_quantization).
    pub quantize: bool,
    /// Pack the mesh data (EXT_meshopt_compression).
    pub compress: bool,
    /// Lighter versions of meshes by mesh id, finest first (MSFT_lod).
    pub lods: Option<&'a BTreeMap<String, Vec<MeshData>>>,
}

const FLOAT: u32 = 5126;
const U16: u32 = 5123;
const I8: u32 = 5120;
const U32: u32 = 5125;

/// Largest step between two 16-bit positions, in meters. Bigger meshes keep full numbers.
const FINEST: f32 = 0.0005;

/// What to multiply 16-bit positions with, and where they start.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Fit {
    from: [f32; 3],
    scale: f32,
}

impl Fit {
    fn of(mesh: &MeshData) -> Option<Fit> {
        if mesh.positions.is_empty() || !mesh.joints.is_empty() {
            return None;
        }
        let (lo, hi) = stream::reach(&mesh.positions);
        let size = (0..3).map(|k| hi[k] - lo[k]).fold(0.0, f32::max);
        let scale = size.max(1e-6) / 65535.0;
        (scale <= FINEST).then_some(Fit { from: lo, scale })
    }
}

/// One vertex or index stream ready to write.
struct Column {
    bytes: Vec<u8>,
    count: usize,
    stride: usize,
    kind: u32,
    shape: &'static str,
    normalized: bool,
    range: Option<(Value, Value)>,
    filter: Option<&'static str>,
}

fn column<const N: usize, T: Copy + Sync>(
    from: &[T],
    kind: u32,
    shape: &'static str,
    f: impl Fn(T) -> [u8; N] + Sync,
) -> Column {
    let mut bytes = vec![0u8; from.len() * N];
    bytes
        .par_chunks_mut(N << 14)
        .zip(from.par_chunks(1 << 14))
        .for_each(|(to, from)| {
            to.chunks_exact_mut(N).zip(from).for_each(|(t, v)| t.copy_from_slice(&f(*v)));
        });
    Column { bytes, count: from.len(), stride: N, kind, shape, normalized: false, range: None, filter: None }
}

fn floats<const N: usize, const B: usize>(from: &[[f32; N]], shape: &'static str) -> Column {
    column(from, FLOAT, shape, |v| {
        let mut b = [0u8; B];
        b.chunks_exact_mut(4).zip(v).for_each(|(b, x)| b.copy_from_slice(&(x + 0.0).to_le_bytes()));
        b
    })
}

fn snorm(v: f32) -> u8 {
    (v.clamp(-1.0, 1.0) * 127.0).round() as i8 as u8
}

/// The streams of one mesh: position, normal, uv, tangent, triangles.
fn columns(m: &MeshData, fit: Option<Fit>, tangents: bool, o: &Options) -> Vec<Column> {
    let mut out = Vec::with_capacity(5);
    if let Some(Fit { from, scale }) = fit {
        let q = |p: [f32; 3]| {
            [0, 1, 2].map(|k| ((p[k] - from[k]) / scale).round().clamp(0.0, 65535.0) as u16)
        };
        let mut c = column(&m.positions, U16, "VEC3", |p| {
            let [x, y, z] = q(p).map(u16::to_le_bytes);
            [x[0], x[1], y[0], y[1], z[0], z[1], 0, 0]
        });
        let (lo, hi) = stream::reach(&m.positions);
        c.range = Some((json!(q(lo)), json!(q(hi))));
        out.push(c);
    } else {
        let mut c = floats::<3, 12>(&m.positions, "VEC3");
        let (lo, hi) = stream::reach(&m.positions);
        c.range = Some((json!(lo.map(|v| v + 0.0)), json!(hi.map(|v| v + 0.0))));
        out.push(c);
    }
    if o.quantize && o.compress {
        // Rounded on the octahedron, which wastes no bits and packs best.
        let v: Vec<f32> = m.normals.par_iter().flat_map_iter(|n| [n[0], n[1], n[2], 1.0]).collect();
        out.push(oct(&v, "VEC3"));
    } else if o.quantize {
        let mut c = column(&m.normals, I8, "VEC3", |n| [snorm(n[0]), snorm(n[1]), snorm(n[2]), 0]);
        c.normalized = true;
        out.push(c);
    } else {
        out.push(floats::<3, 12>(&m.normals, "VEC3"));
    }
    let inside = m.uvs.par_iter().all(|v| v.iter().all(|x| (0.0..=1.0).contains(x)));
    if o.quantize && inside {
        let mut c = column(&m.uvs, U16, "VEC2", |v| {
            let [a, b] = v.map(|x| ((x * 65535.0).round() as u16).to_le_bytes());
            [a[0], a[1], b[0], b[1]]
        });
        c.normalized = true;
        out.push(c);
    } else {
        out.push(floats::<2, 8>(&m.uvs, "VEC2"));
    }
    if tangents {
        let t = if m.tangents.is_empty() { &crate::textures::tangents(m) } else { &m.tangents };
        if o.quantize && o.compress {
            out.push(oct(t.as_flattened(), "VEC4"));
        } else if o.quantize {
            let mut c = column(t, I8, "VEC4", |t| t.map(snorm));
            c.normalized = true;
            out.push(c);
        } else {
            out.push(floats::<4, 16>(t, "VEC4"));
        }
    }
    let mut c = column(&m.indices, U32, "SCALAR", |t| {
        let [a, b, c] = t.map(u32::to_le_bytes);
        [a[0], a[1], a[2], a[3], b[0], b[1], b[2], b[3], c[0], c[1], c[2], c[3]]
    });
    (c.count, c.stride) = (m.indices.len() * 3, 4);
    out.push(c);
    out
}

fn oct(v: &[f32], shape: &'static str) -> Column {
    let count = v.len() / 4;
    let mut bytes = vec![0u8; v.len()];
    bytes.par_chunks_mut(4 << 14).zip(v.par_chunks(4 << 14)).for_each(|(to, v)| {
        // the sizes match, so this cannot fail
        let _ = meshoptimizer::encode_filter_oct(to, v.len() / 4, 4, 8, v);
    });
    Column { bytes, count, stride: 4, kind: I8, shape, normalized: true, range: None, filter: Some("OCTAHEDRAL") }
}

fn squeeze(c: &Column) -> RezeResult<Vec<u8>> {
    let bad = |e| RezeError::new(ErrorCode::InternalError, format!("mesh compression failed: {e:?}"));
    let mut out;
    let n = if c.shape == "SCALAR" {
        let i: Vec<u32> = c.bytes.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        let top = i.iter().max().map_or(0, |v| *v as usize + 1);
        out = vec![0u8; meshoptimizer::encode_index_buffer_bound(i.len(), top).map_err(bad)?];
        let size = out.len();
        meshoptimizer::encode_index_buffer(&mut out, size, &i, i.len()).map_err(bad)?
    } else {
        out = vec![0u8; meshoptimizer::encode_vertex_buffer_bound(c.count, c.stride).map_err(bad)?];
        let size = out.len();
        // version 0 is the one EXT_meshopt_compression readers know
        meshoptimizer::encode_vertex_buffer_level(&mut out, size, &c.bytes, c.count, c.stride, 2, 0)
            .map_err(bad)?
    };
    if n == 0 {
        return Err(RezeError::new(ErrorCode::InternalError, "mesh compression ran out of room"));
    }
    out.truncate(n);
    out.shrink_to_fit();
    Ok(out)
}

/// A mesh (or one of its detail levels) to pack: the mesh, its frame and whether it needs tangents.
pub(crate) type Job<'a> = (&'a MeshData, Option<Fit>, bool);

pub(crate) fn fit(mesh: &MeshData, o: &Options) -> Option<Fit> {
    if o.quantize {
        Fit::of(mesh)
    } else {
        None
    }
}

/// Packs meshes on all cores and adds them to the file in order.
pub(crate) fn push_all<'a>(
    bin: &mut BinBuilder<'a>,
    jobs: &[Job<'a>],
    o: &Options,
) -> RezeResult<Vec<MeshAccessors>> {
    type Packed = Vec<(Column, Option<Vec<u8>>)>;
    let packed: Vec<Packed> = jobs
        .par_iter()
        .with_max_len(1)
        .map(|(m, fit, tangents)| {
            let plain = !m.joints.is_empty(); // skinned meshes stay as they are
            let o = if plain { &Options::default() } else { o };
            columns(m, *fit, *tangents && !m.positions.is_empty(), o)
                .into_par_iter()
                .with_max_len(1)
                .map(|mut c| {
                    let small = if o.compress && c.count > 0 { Some(squeeze(&c)?) } else { None };
                    if let Some(s) = &small {
                        if s.len() < c.bytes.len() || c.filter.is_some() {
                            c.bytes = Vec::new();
                            return Ok((c, small));
                        }
                    }
                    Ok((c, None))
                })
                .collect::<RezeResult<Packed>>()
        })
        .collect::<RezeResult<_>>()?;
    let mut out = Vec::with_capacity(jobs.len());
    for ((m, fit, tangents), packed) in jobs.iter().zip(packed) {
        let mut at = Vec::with_capacity(5);
        for (c, small) in packed {
            let target = if c.shape == "SCALAR" { 34963 } else { 34962 };
            let (len, stride) = (c.count * c.stride, c.stride);
            let mut view = match small {
                Some(s) => {
                    let (offset, bytes) = bin.push_seg(Seg::Bytes(s));
                    let mode = if target == 34963 { "TRIANGLES" } else { "ATTRIBUTES" };
                    let mut ext = json!({"buffer": 0, "byteOffset": offset, "byteLength": bytes, "byteStride": stride, "count": c.count, "mode": mode});
                    if let Some(f) = c.filter {
                        ext["filter"] = json!(f);
                    }
                    let place = bin.unpacked;
                    bin.unpacked += len.next_multiple_of(4);
                    json!({"buffer": 1, "byteOffset": place, "byteLength": len, "extensions": {"EXT_meshopt_compression": ext}})
                }
                None => {
                    let (offset, _) = bin.push_seg(Seg::Bytes(c.bytes));
                    json!({"buffer": 0, "byteOffset": offset, "byteLength": len})
                }
            };
            view["target"] = json!(target);
            if target == 34962 {
                view["byteStride"] = json!(stride);
            }
            let mut acc = json!({"bufferView": bin.buffer_views.len(), "componentType": c.kind, "count": c.count, "type": c.shape});
            bin.buffer_views.push(view);
            if c.normalized {
                acc["normalized"] = json!(true);
            }
            if let Some((lo, hi)) = c.range.filter(|_| c.count > 0) {
                (acc["min"], acc["max"]) = (lo, hi);
            }
            at.push(bin.accessors.len());
            bin.accessors.push(acc);
        }
        // UV1 stays exact float32 even when other columns are packed.
        let uv1_acc=(!m.uvs1.is_empty()).then(||bin.push_late(Seg::Floats(m.uvs1.as_flattened()),5126,"VEC2",8));
        let (joints_acc, weights_acc) = crate::skinning::push_skin_vertex_accessors(bin, m);
        let color_acc = bin.push_colors(&m.colors);
        let has_t = *tangents && !m.positions.is_empty();
        out.push(MeshAccessors {
            pos_acc: at[0],
            norm_acc: at[1],
            uv_acc: at[2],
            uv1_acc,
            tangent_acc: has_t.then(|| at[3]),
            color_acc,
            joints_acc,
            weights_acc,
            idx_acc: at[at.len() - 1],
            fit: *fit,
        });
    }
    Ok(out)
}

// ---------- many copies in one node ----------

/// Nodes that show the same mesh under the same parent, two or more.
pub(crate) struct Crowd<'a> {
    pub first: &'a NodeDef,
    /// Written under a node that is mirrored in x, since a mirrored copy turns faces inside out.
    pub mirrored: bool,
    nodes: Vec<&'a NodeDef>,
}

/// Takes the nodes that can share out of `nodes`. Skinned and pivoted ones, those with children
/// and those in `own` stay.
pub(crate) fn crowds<'a>(nodes: &mut Vec<&'a NodeDef>, own: &HashSet<&str>) -> Vec<Crowd<'a>> {
    let parents: HashSet<&str> = nodes.iter().filter_map(|n| n.parent.as_deref()).collect();
    let key = |n: &&'a NodeDef| {
        let free = n.skin_id.is_none()
            && !crate::is_non_zero_pivot(n.pivot)
            && !parents.contains(n.id.as_str())
            && !own.contains(n.id.as_str());
        let flip = n.scale.iter().product::<f64>() < 0.0;
        n.mesh_id.as_deref().filter(|_| free).map(|m| (n.parent.as_deref(), m, n.material_override.as_deref(), flip))
    };
    let mut at = HashMap::new();
    let mut out: Vec<Crowd> = Vec::new();
    for n in nodes.iter() {
        if let Some(k) = key(n) {
            let i = *at.entry(k).or_insert_with(|| {
                out.push(Crowd { first: n, mirrored: k.3, nodes: Vec::new() });
                out.len() - 1
            });
            out[i].nodes.push(n);
        }
    }
    nodes.retain(|n| key(n).is_none_or(|k| out[at[&k]].nodes.len() < 2));
    out.retain(|c| c.nodes.len() > 1);
    out
}

fn turn(q: [f64; 4], v: [f64; 3]) -> [f64; 3] {
    let cross = |a: [f64; 3], b: [f64; 3]| {
        [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
    };
    let u = [q[0], q[1], q[2]];
    let t = cross(u, v).map(|x| 2.0 * x);
    let c = cross(u, t);
    [0, 1, 2].map(|k| v[k] + q[3] * t[k] + c[k])
}

/// Adds the 16-bit frame of a mesh to a placement.
fn refit(t: [f64; 3], r: [f64; 4], s: [f64; 3], fit: Fit) -> ([f64; 3], [f64; 3]) {
    let from = turn(r, [0, 1, 2].map(|k| fit.from[k] as f64 * s[k]));
    ([0, 1, 2].map(|k| t[k] + from[k]), s.map(|x| x * fit.scale as f64))
}

impl Crowd<'_> {
    pub(crate) fn node(&self, bin: &mut BinBuilder<'_>, mesh: usize, fit: Option<Fit>) -> Value {
        let (mut t, mut r, mut s) = (Vec::new(), Vec::new(), Vec::new());
        for n in &self.nodes {
            let (mut mv, mut q, mut size) = (n.translation, n.rotation, n.scale);
            if self.mirrored {
                // mirror * (move, turn, size) with the sign of one axis moved to the parent
                mv[0] = -mv[0];
                (q[1], q[2]) = (-q[1], -q[2]);
                size[0] = -size[0];
            }
            if let Some(f) = fit {
                (mv, size) = refit(mv, q, size, f);
            }
            t.push(mv.map(|x| x as f32));
            r.push(q.map(|x| x as f32));
            s.push(size.map(|x| x as f32));
        }
        let mut node = json!({
            "name": format!("{}_x{}", self.first.id, self.nodes.len()),
            "mesh": mesh,
            "extensions": {"EXT_mesh_gpu_instancing": {"attributes": {
                "TRANSLATION": bin.push_f32_vec3(&t, None, false),
                "ROTATION": bin.push_f32_vec4(&r, None),
                "SCALE": bin.push_f32_vec3(&s, None, false),
            }}}
        });
        if self.mirrored {
            node["scale"] = json!([-1.0, 1.0, 1.0]);
        }
        node
    }
}

// ---------- last changes to nodes ----------

fn numbers<const N: usize>(v: &Value, or: [f64; N]) -> [f64; N] {
    let mut out = or;
    for (o, v) in out.iter_mut().zip(v.as_array().into_iter().flatten()) {
        *o = v.as_f64().unwrap_or(*o);
    }
    out
}

/// Puts the frame of 16-bit meshes into the nodes that show them, and hangs the detail levels on.
/// `fits` and `lods` go by glTF mesh number. A node in `carrying` holds a light or camera: its mesh
/// moves to a child, so the mesh's frame does not shift the light and a lighter version does not drop it.
pub(crate) fn finish_nodes(
    nodes: &mut Vec<Value>,
    fits: &HashMap<usize, Fit>,
    lods: &HashMap<usize, Vec<usize>>,
    animated: &HashSet<usize>,
    carrying: &HashSet<usize>,
) {
    for i in 0..nodes.len() {
        let Some(mesh) = nodes[i]["mesh"].as_u64().map(|m| m as usize) else { continue };
        let crowd = !nodes[i]["extensions"]["EXT_mesh_gpu_instancing"].is_null();
        let mut holder = i;
        let fit = fits.get(&mesh).filter(|_| !crowd);
        if carrying.contains(&i) && (fit.is_some() || lods.contains_key(&mesh)) {
            let still = Fit { from: [0.0; 3], scale: 1.0 };
            let (t, s) = refit([0.0; 3], [0.0, 0.0, 0.0, 1.0], [1.0; 3], *fit.unwrap_or(&still));
            holder = nodes.len();
            let mut child = json!({"mesh": mesh, "translation": t, "scale": s});
            if let Some(n) = nodes[i].as_object_mut() {
                n.remove("mesh");
                if let Some(skin) = n.remove("skin") {
                    child["skin"] = skin;
                }
                if let Some(c) = n.entry("children").or_insert(json!([])).as_array_mut() {
                    c.push(json!(holder));
                }
            }
            nodes.push(child);
        } else if let Some(fit) = fit {
            let n = &nodes[i];
            if n["children"].is_null() && n["skin"].is_null() && !animated.contains(&i) {
                let r = numbers(&n["rotation"], [0.0, 0.0, 0.0, 1.0]);
                let (t, s) = refit(numbers(&n["translation"], [0.0; 3]), r, numbers(&n["scale"], [1.0; 3]), *fit);
                nodes[i]["translation"] = json!(t);
                nodes[i]["scale"] = json!(s);
            } else {
                holder = nodes.len();
                let (t, s) = refit([0.0; 3], [0.0, 0.0, 0.0, 1.0], [1.0; 3], *fit);
                nodes.push(json!({"mesh": mesh, "translation": t, "scale": s}));
                if let Some(n) = nodes[i].as_object_mut() {
                    n.remove("mesh");
                    if let Some(c) = n.entry("children").or_insert(json!([])).as_array_mut() {
                        c.push(json!(holder));
                    }
                }
            }
        }
        if let Some(levels) = lods.get(&mesh) {
            let mut ids = Vec::with_capacity(levels.len());
            for (k, level) in levels.iter().enumerate() {
                let mut n = nodes[holder].clone();
                if let Some(o) = n.as_object_mut() {
                    o.remove("children");
                    o.remove("skin");
                }
                n["mesh"] = json!(level);
                if let Some(name) = nodes[holder]["name"].as_str() {
                    n["name"] = json!(format!("{name}_lod{}", k + 1));
                }
                ids.push(nodes.len());
                nodes.push(n);
            }
            // the part of the screen's height below which the next level takes over
            let cover: Vec<f64> = (0..=levels.len()).map(|k| if k == levels.len() { 0.0 } else { 0.5f64.powi(k as i32 + 1) }).collect();
            nodes[holder]["extensions"]["MSFT_lod"] = json!({"ids": ids});
            nodes[holder]["extras"]["MSFT_screencoverage"] = json!(cover);
        }
    }
}
