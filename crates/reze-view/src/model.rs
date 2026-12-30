//! A model made ready for the card: packed corners, short index lists, materials, pictures, joints and clips.

use std::collections::HashMap;
use std::path::Path;

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Quat, Vec2, Vec3, Vec4};
use rayon::prelude::*;
use serde_json::Value;

use crate::gltf::{arr, float, floats, num, Doc, Res};
use crate::texture::{self, Form, Role, Texture};

pub const TANGENT: u32 = 1;
pub const UV0: u32 = 2;
pub const UV1: u32 = 4;
pub const COLOR: u32 = 8;
pub const SKIN: u32 = 16;
// Bits 11/12 are independent of whether the normal sample stores RGB or XY.
const NORMAL_FRAME_UV1: u32 = 1 << 11;
const NORMAL_FRAME_DIFFERS: u32 = 1 << 12;
/// Material flag: normal texture actually carries RGB XYZ (not BC5 XY).
const NORMAL_RGB: u32 = 1 << 10;

#[derive(Clone, Copy)]
pub struct Bounds {
    pub lo: Vec3,
    pub hi: Vec3,
}

impl Bounds {
    pub const EMPTY: Bounds = Bounds { lo: Vec3::INFINITY, hi: Vec3::NEG_INFINITY };
    pub fn add(&mut self, p: Vec3) {
        self.lo = self.lo.min(p);
        self.hi = self.hi.max(p);
    }
    pub fn join(self, o: Bounds) -> Bounds {
        Bounds { lo: self.lo.min(o.lo), hi: self.hi.max(o.hi) }
    }
    pub fn is_empty(&self) -> bool {
        !(self.lo.cmple(self.hi).all() && self.lo.is_finite() && self.hi.is_finite())
    }
    pub fn center(&self) -> Vec3 {
        (self.lo + self.hi) * 0.5
    }
    pub fn size(&self) -> Vec3 {
        self.hi - self.lo
    }
    pub fn corners(&self) -> [Vec3; 8] {
        std::array::from_fn(|i| {
            Vec3::new(
                if i & 1 == 0 { self.lo.x } else { self.hi.x },
                if i & 2 == 0 { self.lo.y } else { self.hi.y },
                if i & 4 == 0 { self.lo.z } else { self.hi.z },
            )
        })
    }
    pub fn moved(&self, m: &Mat4) -> Bounds {
        let mut b = Bounds::EMPTY;
        if !self.is_empty() {
            self.corners().iter().for_each(|c| b.add(m.transform_point3(*c)));
        }
        b
    }
}

/// What the shader needs to unpack one shape.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
pub struct Shape {
    pub origin: [f32; 3],
    pub flags: u32,
    pub step: [f32; 3],
    pub material: u32,
    pub uv0: [f32; 4],
    pub uv1: [f32; 4],
    pub base: u32,
    pub stride: u32,
    pub pad: [u32; 2],
}

/// A run of triangles whose corners fit 16-bit numbers from `base_vertex` (or 32-bit ones if `wide`).
#[derive(Clone, Copy, Debug)]
pub struct Run {
    pub first: u32,
    pub count: u32,
    pub base_vertex: i32,
    pub wide: bool,
}

impl Prim {
    pub fn morphs(&self) -> bool {
        self.morph.is_some()
    }
    pub fn corners(&self) -> usize {
        self.morph.as_ref().map_or(0, |m| m.pos.len())
    }
}

#[derive(Clone)]
pub struct Prim {
    pub shape: Shape,
    pub runs: Vec<Run>,
    pub triangles: u64,
    pub bounds: Bounds,
    /// Optional static referenced geometry bounds solely for clear-draw sorting.
    /// Original full accessor bounds still control packing/culling/scene extent.
    pub(crate) sort_bounds: Option<Bounds>,
    /// The box of the corners each joint moves.
    joints: Vec<(u32, Bounds)>,
    morph: Option<std::sync::Arc<Streams>>,
}

/// The unpacked corners of one shape.
#[derive(Default, Clone)]
struct Streams {
    pos: Vec<Vec3>,
    normal: Vec<Vec3>,
    tangent: Vec<Vec4>,
    uv0: Vec<Vec2>,
    uv1: Vec<Vec2>,
    color: Vec<Vec4>,
    joints: Vec<[u32; 4]>,
    weights: Vec<Vec4>,
    targets: Vec<(Vec<Vec3>, Vec<Vec3>)>,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Material {
    pub base: [f32; 4],
    pub glow: [f32; 3],
    pub metal: f32,
    pub rough: f32,
    pub bump: f32,
    pub occlusion: f32,
    pub cutoff: f32,
    pub coat: f32,
    pub coat_rough: f32,
    pub through: f32,
    pub ior: f32,
    pub shine: [f32; 4],
    /// Bits 0 to 7: pictures. 8: unlit, 9: both sides, 10: normal RGB XYZ.
    pub flags: u32,
    /// Bit n: picture n uses the second set of picture coordinates.
    pub second_uv: u32,
    pub pad: [u32; 2],
    /// Per picture: the two rows of its coordinate transform.
    pub moves: [[f32; 4]; 16],
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
pub enum Kind {
    Solid,
    Cut,
    Clear,
}

/// glTF sampler addressing, deliberately independent from image/decode identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WrapMode { Repeat, Clamp, Mirror }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SampleFilter { Nearest, Linear }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MipFilter { None, Nearest, Linear }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SamplerKey {
    pub wrap: [WrapMode; 2],
    pub mag: SampleFilter,
    pub min: SampleFilter,
    pub mip: MipFilter,
    pub anisotropy: u16,
}
impl Default for SamplerKey {
    fn default() -> Self {
        // glTF leaves omitted filtering implementation-defined; retain the viewer's
        // old automatic trilinear/anisotropic policy. Wrap defaults to repeat.
        Self { wrap: [WrapMode::Repeat; 2], mag: SampleFilter::Linear, min: SampleFilter::Linear, mip: MipFilter::Linear, anisotropy: 8 }
    }
}
impl SamplerKey {
    fn from_gltf(d: &Doc, texture: &Value) -> Res<Self> {
        let mut key = Self::default();
        let Some(index) = texture.get("sampler") else { return Ok(key) };
        let i = index.as_u64().and_then(|i| usize::try_from(i).ok()).ok_or("texture sampler index is not an unsigned integer")?;
        let s = d.json["samplers"].as_array().and_then(|a| a.get(i)).filter(|v| v.is_object()).ok_or_else(|| format!("texture sampler index {i} is missing or not an object"))?;
        let field = |name: &str| -> Res<Option<u64>> {
            match s.get(name) {
                None => Ok(None),
                Some(v) => v.as_u64().map(Some).ok_or_else(|| format!("texture sampler {i} {name} is not an unsigned integer")),
            }
        };
        for (axis, name) in ["wrapS", "wrapT"].into_iter().enumerate() {
            key.wrap[axis] = match field(name)? {
                None | Some(10497) => WrapMode::Repeat,
                Some(33071) => WrapMode::Clamp,
                Some(33648) => WrapMode::Mirror,
                Some(v) => return Err(format!("texture sampler {i} invalid {name} {v}")),
            };
        }
        let (mag, min) = (field("magFilter")?, field("minFilter")?);
        key.mag = match mag {
            None | Some(9729) => SampleFilter::Linear,
            Some(9728) => SampleFilter::Nearest,
            Some(v) => return Err(format!("texture sampler {i} invalid magFilter {v}")),
        };
        (key.min, key.mip) = match min {
            None | Some(9987) => (SampleFilter::Linear, MipFilter::Linear),
            Some(9728) => (SampleFilter::Nearest, MipFilter::None),
            Some(9729) => (SampleFilter::Linear, MipFilter::None),
            Some(9984) => (SampleFilter::Nearest, MipFilter::Nearest),
            Some(9985) => (SampleFilter::Linear, MipFilter::Nearest),
            Some(9986) => (SampleFilter::Nearest, MipFilter::Linear),
            Some(v) => return Err(format!("texture sampler {i} invalid minFilter {v}")),
        };
        // Do not let anisotropy change requested explicit sampling or violate
        // WebGPU's requirement that anisotropic filters all be linear.
        if mag.is_some() || min.is_some() { key.anisotropy = 1; }
        Ok(key)
    }
}

pub struct Look {
    pub kind: Kind,
    pub both_sides: bool,
    pub transmits: bool,
    /// base, metal and roughness, normal, occlusion, glow, coat, coat roughness, transmission
    pub pictures: [Option<usize>; 8],
    /// Sampler for each picture slot, independent from the decoded image job.
    pub samplers: [SamplerKey; 8],
}

struct Node {
    name: String,
    parent: Option<usize>,
    t: Vec3,
    r: Quat,
    s: Vec3,
    matrix: Option<Mat4>,
    mesh: Option<usize>,
    skin: Option<usize>,
    copies: Vec<Mat4>,
    weights: Vec<f32>,
}

struct Skin {
    joints: Vec<usize>,
    inverse: Vec<Mat4>,
}

enum Path3 {
    Move,
    Turn,
    Scale,
    Weights,
}

struct Channel {
    node: usize,
    path: Path3,
    times: Vec<f32>,
    values: Vec<f32>,
    cubic: bool,
    step: bool,
}

pub struct Clip {
    pub name: String,
    pub seconds: f32,
    once: bool,
    channels: Vec<Channel>,
}

#[derive(Clone)]
struct Mesh {
    name: String,
    prims: Vec<usize>,
    weights: Vec<f32>,
}

pub struct Model {
    pub words: Vec<u32>,
    pub short: Vec<u16>,
    pub long: Vec<u32>,
    pub prims: Vec<Prim>,
    pub materials: Vec<Material>,
    pub looks: Vec<Look>,
    pub textures: Vec<Texture>,
    pub clips: Vec<Clip>,
    pub notes: Vec<String>,
    nodes: Vec<Node>,
    /// Parents before children.
    order: Vec<usize>,
    meshes: Vec<Mesh>,
    skins: Vec<Skin>,
}

/// One shape placed in the scene.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Placed {
    pub rows: [[f32; 4]; 3],
    pub prim: u32,
    /// First joint row set, or `u32::MAX`.
    pub joints: u32,
    pub node: u32,
    pub mirrored: u32,
}

#[derive(Default)]
pub struct Pose {
    pub placed: Vec<Placed>,
    pub joints: Vec<[[f32; 4]; 3]>,
    pub boxes: Vec<Bounds>,
}

impl Pose {
    pub fn bounds(&self) -> Bounds {
        self.boxes.iter().fold(Bounds::EMPTY, |a, b| if b.is_empty() { a } else { a.join(*b) })
    }
}

pub fn rows(m: &Mat4) -> [[f32; 4]; 3] {
    let t = m.transpose();
    [t.x_axis.into(), t.y_axis.into(), t.z_axis.into()]
}

fn vec3s(d: &Doc, i: &Value) -> Res<Vec<Vec3>> {
    let v = d.floats(num(i), 3)?;
    Ok(v.chunks_exact(3).map(Vec3::from_slice).collect())
}

fn at_least<T>(what: &str, v: Vec<T>, n: usize) -> Res<Vec<T>> {
    if v.len() == n { Ok(v) } else { Err(format!("{what}: {} items for {n} corners", v.len())) }
}

/// Normal as two numbers on the unfolded eight-sided solid.
fn fold(n: Vec3) -> Vec2 {
    let p = n / (n.x.abs() + n.y.abs() + n.z.abs());
    if p.z >= 0.0 {
        return Vec2::new(p.x, p.y);
    }
    let s = |v: f32| if v >= 0.0 { 1.0 } else { -1.0 };
    Vec2::new((1.0 - p.y.abs()) * s(p.x), (1.0 - p.x.abs()) * s(p.y))
}

fn unfold(p: Vec2) -> Vec3 {
    let mut n = Vec3::new(p.x, p.y, 1.0 - p.x.abs() - p.y.abs());
    let t = (-n.z).max(0.0);
    n.x -= if n.x >= 0.0 { t } else { -t };
    n.y -= if n.y >= 0.0 { t } else { -t };
    n.normalize_or(Vec3::Z)
}

/// Two directions square to `n`; the shader has the same rule.
fn beside(n: Vec3) -> (Vec3, Vec3) {
    let s = if n.z >= 0.0 { 1.0 } else { -1.0 };
    let a = -1.0 / (s + n.z);
    let b = n.x * n.y * a;
    (Vec3::new(1.0 + s * n.x * n.x * a, s * b, -s * n.x), Vec3::new(b, s + n.y * n.y * a, -n.y))
}

fn range(uv: &[Vec2]) -> [f32; 4] {
    let (lo, hi) = uv.iter().fold((Vec2::INFINITY, Vec2::NEG_INFINITY), |(a, b), p| (a.min(*p), b.max(*p)));
    if uv.is_empty() { [0.0; 4] } else { [lo.x, lo.y, (hi.x - lo.x) / 65535.0, (hi.y - lo.y) / 65535.0] }
}

fn pack_uv(p: Vec2, r: &[f32; 4]) -> u32 {
    let q = |v: f32, from: f32, step: f32| if step > 0.0 { ((v - from) / step + 0.5) as u32 } else { 0 }.min(65535);
    q(p.x, r[0], r[2]) | q(p.y, r[1], r[3]) << 16
}

impl Streams {
    fn flags(&self) -> u32 {
        let on = |v: bool, f: u32| if v { f } else { 0 };
        on(!self.tangent.is_empty(), TANGENT)
            | on(!self.uv0.is_empty(), UV0)
            | on(!self.uv1.is_empty(), UV1)
            | on(!self.color.is_empty(), COLOR)
            | on(!self.joints.is_empty(), SKIN)
    }

    /// 21 bits for each part of the place, then normal, picture coordinates, color and joints as present.
    fn pack(&self) -> (Shape, Vec<u32>, Bounds) {
        let flags = self.flags();
        let stride = 3 + (flags & UV0 != 0) as usize + (flags & UV1 != 0) as usize + (flags & COLOR != 0) as usize + if flags & SKIN != 0 { 3 } else { 0 };
        let mut b = Bounds::EMPTY;
        self.pos.iter().for_each(|p| b.add(*p));
        let top = (1u32 << 21) - 1;
        let step = b.size() / top as f32;
        let (uv0, uv1) = (range(&self.uv0), range(&self.uv1));
        let mut words = vec![0u32; self.pos.len() * stride];
        words.par_chunks_mut(stride * 4096).enumerate().for_each(|(part, out)| {
            for (k, w) in out.chunks_exact_mut(stride).enumerate() {
                let i = part * 4096 + k;
                let q = |v: f32, lo: f32, s: f32| if s > 0.0 { (((v - lo) / s + 0.5) as u32).min(top) } else { 0 };
                let (x, y, z) = (q(self.pos[i].x, b.lo.x, step.x), q(self.pos[i].y, b.lo.y, step.y), q(self.pos[i].z, b.lo.z, step.z));
                w[0] = x | y << 21;
                w[1] = y >> 11 | z << 10;
                let n = fold(self.normal[i].normalize_or(Vec3::Y));
                if let Some(t) = self.tangent.get(i) {
                    let q = |v: f32| ((v * 0.5 + 0.5) * 4095.0 + 0.5) as u32;
                    let (a, c) = (q(n.x), q(n.y));
                    let back = |v: u32| v as f32 / 4095.0 * 2.0 - 1.0;
                    let (e, f) = beside(unfold(Vec2::new(back(a), back(c))));
                    let turn = t.truncate().dot(f).atan2(t.truncate().dot(e)) / std::f32::consts::TAU;
                    let turn = ((turn.rem_euclid(1.0) * 128.0).round() as u32) & 127;
                    w[2] = a | c << 12 | turn << 24 | ((t.w < 0.0) as u32) << 31;
                } else {
                    let q = |v: f32| ((v * 0.5 + 0.5) * 65535.0 + 0.5) as u32;
                    w[2] = q(n.x) | q(n.y) << 16;
                }
                let mut at = 3;
                let mut put = |v: u32| {
                    w[at] = v;
                    at += 1;
                };
                if flags & UV0 != 0 {
                    put(pack_uv(self.uv0[i], &uv0));
                }
                if flags & UV1 != 0 {
                    put(pack_uv(self.uv1[i], &uv1));
                }
                if flags & COLOR != 0 {
                    // Colors are light amounts; the square root keeps dark ones apart in 8 bits.
                    let c = self.color[i].clamp(Vec4::ZERO, Vec4::ONE);
                    let c = Vec4::new(c.x.sqrt(), c.y.sqrt(), c.z.sqrt(), c.w) * 255.0 + 0.5;
                    put(c.x as u32 | (c.y as u32) << 8 | (c.z as u32) << 16 | (c.w as u32) << 24);
                }
                if flags & SKIN != 0 {
                    let j = self.joints[i];
                    put(j[0] | j[1] << 16);
                    put(j[2] | j[3] << 16);
                    let v = self.weights[i] * 255.0 + 0.5;
                    put(v.x as u32 | (v.y as u32) << 8 | (v.z as u32) << 16 | (v.w as u32) << 24);
                }
            }
        });
        let shape = Shape { origin: b.lo.into(), step: step.into(), flags, uv0, uv1, stride: stride as u32, ..Default::default() };
        (shape, words, b)
    }

    fn morphed(&self, weights: &[f32]) -> Streams {
        let mut s = self.clone();
        for ((dp, dn), w) in self.targets.iter().zip(weights) {
            if *w == 0.0 {
                continue;
            }
            s.pos.iter_mut().zip(dp).for_each(|(p, d)| *p += *d * *w);
            s.normal.iter_mut().zip(dn).for_each(|(p, d)| *p += *d * *w);
        }
        s
    }

    fn joint_bounds(&self) -> Vec<(u32, Bounds)> {
        let mut joints: HashMap<u32, Bounds> = HashMap::new();
        for ((p, j), w) in self.pos.iter().zip(&self.joints).zip(&self.weights) {
            for k in 0..4 {
                if w[k] > 0.0 {
                    joints.entry(j[k]).or_insert(Bounds::EMPTY).add(*p);
                }
            }
        }
        joints.into_iter().collect()
    }

    fn pick(&mut self, from: &[u32]) {
        fn take<T: Copy>(v: &mut Vec<T>, from: &[u32]) {
            if !v.is_empty() {
                *v = from.iter().map(|i| v[*i as usize]).collect();
            }
        }
        take(&mut self.pos, from);
        take(&mut self.normal, from);
        take(&mut self.tangent, from);
        take(&mut self.uv0, from);
        take(&mut self.uv1, from);
        take(&mut self.color, from);
        take(&mut self.joints, from);
        take(&mut self.weights, from);
        for (a, b) in &mut self.targets {
            take(a, from);
            take(b, from);
        }
    }
}

struct Built {
    shape: Shape,
    words: Vec<u32>,
    short: Vec<u16>,
    long: Vec<u32>,
    runs: Vec<Run>,
    triangles: u64,
    bounds: Bounds,
    sort_bounds: Option<Bounds>,
    joints: Vec<(u32, Bounds)>,
    morph: Option<Box<Streams>>,
}

/// Cut a triangle list into runs that reach over fewer than 65,536 corners each.
fn runs(idx: &[u32], short: &mut Vec<u16>, long: &mut Vec<u32>) -> Vec<Run> {
    let mut spans: Vec<(usize, usize, u32)> = Vec::new();
    let (mut from, mut lo, mut hi) = (0, u32::MAX, 0);
    for (t, c) in idx.chunks_exact(3).enumerate() {
        let (a, b) = (c[0].min(c[1]).min(c[2]).min(lo), c[0].max(c[1]).max(c[2]).max(hi));
        if b - a > 65535 {
            if t > from {
                spans.push((from, t, lo));
            }
            (from, lo, hi) = (t, c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
            if hi - lo > 65535 {
                spans.clear();
                from = usize::MAX;
                break;
            }
        } else {
            (lo, hi) = (a, b);
        }
    }
    let n = idx.len() / 3;
    if from != usize::MAX && n > from {
        spans.push((from, n, lo));
    }
    // Corners in no useful order would make thousands of tiny runs.
    if spans.is_empty() || spans.len() > 4 + n / 2048 {
        long.extend_from_slice(idx);
        return vec![Run { first: 0, count: idx.len() as u32, base_vertex: 0, wide: true }];
    }
    spans.iter().map(|(a, b, lo)| {
        let first = short.len() as u32;
        short.extend(idx[a * 3..b * 3].iter().map(|i| (i - lo) as u16));
        Run { first, count: ((b - a) * 3) as u32, base_vertex: *lo as i32, wide: false }
    }).collect()
}

// A glTF accessor can contain positions not referenced by this primitive.
// Do not trim the packed stream: separate clear-draw sorting from quantization.
fn indexed_sort_bounds(pos: &[Vec3], idx: &[u32], all: Bounds) -> Option<Bounds> {
    if idx.is_empty() || all.is_empty() { return None; }
    let mut used = Bounds::EMPTY;
    for &i in idx {
        let p = *pos.get(i as usize)?;
        if !p.is_finite() { return None; }
        used.add(p);
    }
    if used.is_empty() || (used.lo == all.lo && used.hi == all.hi) {
        None
    } else {
        Some(used)
    }
}

fn build(d: &Doc, p: &Value, need_sort: bool) -> Res<Built> {
    let a = &p["attributes"];
    let pos = vec3s(d, a.get("POSITION").ok_or("a shape without POSITION")?)?;
    let n = pos.len();
    let mut s = Streams { pos, ..Default::default() };
    if a["NORMAL"].is_u64() {
        s.normal = at_least("NORMAL", vec3s(d, &a["NORMAL"])?, n)?;
        if a["TANGENT"].is_u64() {
            let v = d.floats(num(&a["TANGENT"]), 4)?;
            s.tangent = at_least("TANGENT", v.chunks_exact(4).map(Vec4::from_slice).collect(), n)?;
        }
    }
    for (name, to) in [("TEXCOORD_0", &mut s.uv0), ("TEXCOORD_1", &mut s.uv1)] {
        if a[name].is_u64() {
            let v = d.floats(num(&a[name]), 2)?;
            *to = at_least(name, v.chunks_exact(2).map(Vec2::from_slice).collect(), n)?;
        }
    }
    if a["COLOR_0"].is_u64() {
        let v = d.floats(num(&a["COLOR_0"]), 4)?;
        s.color = at_least("COLOR_0", v.chunks_exact(4).map(Vec4::from_slice).collect(), n)?;
    }
    if a["JOINTS_0"].is_u64() && a["WEIGHTS_0"].is_u64() {
        let j = d.whole(num(&a["JOINTS_0"]))?;
        s.joints = at_least("JOINTS_0", j.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]].map(|v| v.min(65535))).collect(), n)?;
        let w = d.floats(num(&a["WEIGHTS_0"]), 4)?;
        s.weights = at_least("WEIGHTS_0", w.chunks_exact(4).map(|c| {
            let v = Vec4::from_slice(c).max(Vec4::ZERO);
            let sum = v.element_sum();
            if sum > 0.0 { v / sum } else { Vec4::X }
        }).collect(), n)?;
    }
    for t in arr(&p["targets"]) {
        let get = |k: &str| if t[k].is_u64() { at_least(k, vec3s(d, &t[k])?, n) } else { Ok(vec![Vec3::ZERO; n]) };
        s.targets.push((get("POSITION")?, get("NORMAL")?));
    }
    let list: Vec<u32> = if p["indices"].is_u64() { d.whole(num(&p["indices"]))? } else { (0..n as u32).collect() };
    let mut idx: Vec<u32> = match p["mode"].as_u64().unwrap_or(4) {
        4 => list,
        5 => (2..list.len()).flat_map(|i| if i % 2 == 0 { [list[i - 2], list[i - 1], list[i]] } else { [list[i - 1], list[i - 2], list[i]] }).collect(),
        6 => (2..list.len()).flat_map(|i| [list[0], list[i - 1], list[i]]).collect(),
        _ => Vec::new(),
    };
    idx.truncate(idx.len() / 3 * 3);
    if idx.par_iter().any(|i| *i as usize >= n) {
        return Err(format!("a triangle names a corner past the last of {n}"));
    }
    if s.normal.is_empty() {
        // glTF: without normals every triangle is flat.
        s.pick(&idx);
        s.normal = s.pos.chunks_exact(3).flat_map(|t| [(t[1] - t[0]).cross(t[2] - t[0]).normalize_or(Vec3::Y); 3]).collect();
        idx = (0..s.pos.len() as u32).collect();
    }
    let joints = s.joint_bounds();
    let (shape, words, bounds) = s.pack();
    let sort_bounds = if need_sort && s.joints.is_empty() && s.targets.is_empty() {
        indexed_sort_bounds(&s.pos, &idx, bounds)
    } else { None };
    let (mut short, mut long) = (Vec::new(), Vec::new());
    let triangles = idx.len() as u64 / 3;
    let runs = if triangles == 0 { Vec::new() } else { runs(&idx, &mut short, &mut long) };
    let morph = (!s.targets.is_empty()).then(|| Box::new(s));
    Ok(Built { shape, words, short, long, runs, triangles, bounds, sort_bounds, joints, morph })
}

/// Picture slots of a material, in the order of `Look::pictures`.
fn slots(m: &Value) -> [(&Value, Role); 8] {
    let (pbr, e) = (&m["pbrMetallicRoughness"], &m["extensions"]);
    let coat = &e["KHR_materials_clearcoat"];
    [
        (&pbr["baseColorTexture"], Role::Color),
        (&pbr["metallicRoughnessTexture"], Role::Data),
        (&m["normalTexture"], Role::Normal),
        (&m["occlusionTexture"], Role::Data),
        (&m["emissiveTexture"], Role::Color),
        (&coat["clearcoatTexture"], Role::Data),
        (&coat["clearcoatRoughnessTexture"], Role::Data),
        (&e["KHR_materials_transmission"]["transmissionTexture"], Role::Data),
    ]
}

fn material(d: &Doc, m: &Value, jobs: &mut Vec<(usize, Role)>, notes: &mut Vec<String>) -> Res<(Material, Look)> {
    let (pbr, e) = (&m["pbrMetallicRoughness"], &m["extensions"]);
    let (coat, shine) = (&e["KHR_materials_clearcoat"], &e["KHR_materials_specular"]);
    let bright = float(&e["KHR_materials_emissive_strength"]["emissiveStrength"], 1.0);
    let color = floats(&shine["specularColorFactor"], [1.0; 3]);
    let through = float(&e["KHR_materials_transmission"]["transmissionFactor"], 0.0);
    let kind = match m["alphaMode"].as_str() {
        _ if through > 0.0 => Kind::Clear,
        Some("BLEND") => Kind::Clear,
        Some("MASK") => Kind::Cut,
        _ => Kind::Solid,
    };
    let mut out = Material {
        base: floats(&pbr["baseColorFactor"], [1.0; 4]),
        glow: floats(&m["emissiveFactor"], [0.0; 3]).map(|v| v * bright),
        metal: float(&pbr["metallicFactor"], 1.0),
        rough: float(&pbr["roughnessFactor"], 1.0),
        bump: float(&m["normalTexture"]["scale"], 1.0),
        occlusion: float(&m["occlusionTexture"]["strength"], 1.0),
        cutoff: float(&m["alphaCutoff"], 0.5),
        coat: float(&coat["clearcoatFactor"], 0.0),
        coat_rough: float(&coat["clearcoatRoughnessFactor"], 0.0),
        through,
        ior: float(&e["KHR_materials_ior"]["ior"], 1.5),
        shine: [color[0], color[1], color[2], float(&shine["specularFactor"], 1.0)],
        flags: 0,
        second_uv: 0,
        pad: [0; 2],
        moves: [[0.0; 4]; 16],
    };
    // Below 0: -1 takes no notice of alpha, -2 blends by it.
    match m["alphaMode"].as_str() {
        Some("MASK") => {}
        Some("BLEND") => out.cutoff = -2.0,
        _ => out.cutoff = -1.0,
    }
    let mut look = Look { kind, both_sides: m["doubleSided"].as_bool().unwrap_or(false), transmits: through > 0.0, pictures: [None; 8], samplers: [SamplerKey::default(); 8] };
    if e["KHR_materials_unlit"].is_object() {
        out.flags |= 256;
    }
    if look.both_sides {
        out.flags |= 512;
    }
    for (k, (t, mut role)) in slots(m).into_iter().enumerate() {
        if k == 0 && out.cutoff != -1.0 {
            // The alpha a pixel needs once the material's own alpha is multiplied in.
            let cut = if out.cutoff > 0.0 && out.base[3] > 0.0 { (out.cutoff / out.base[3] * 255.0).ceil().clamp(1.0, 255.0) as u8 } else { 0 };
            role = Role::Cutout(cut);
        }
        let Some(tex) = t["index"].as_u64().and_then(|i| d.json["textures"].get(i as usize)) else { continue };
        let source = tex["extensions"]["KHR_texture_basisu"]["source"].as_u64().or(tex["source"].as_u64());
        let Some(image) = source else {
            notes.push("a picture in a format this viewer does not read is left out".into());
            continue;
        };
        let job = (image as usize, role);
        let slot = jobs.iter().position(|j| *j == job).unwrap_or_else(|| {
            jobs.push(job);
            jobs.len() - 1
        });
        look.pictures[k] = Some(slot);
        out.flags |= 1 << k;
        look.samplers[k] = SamplerKey::from_gltf(d, tex)?;
        // Bit13: base-color MASK explicitly samples only mip zero.
        // Coverage mips must not change the selected hard alpha threshold.
        if k == 0 && out.cutoff >= 0.0 && look.samplers[k].mip == MipFilter::None {
            out.flags |= 1 << 13;
        }
        let mv = &t["extensions"]["KHR_texture_transform"];
        let uv = mv["texCoord"].as_u64().or(t["texCoord"].as_u64()).unwrap_or(0);
        if uv == 1 {
            out.second_uv |= 1 << k;
        } else if uv > 1 {
            notes.push("picture coordinates beyond the second set are not read".into());
        }
        let ([ox, oy], [sx, sy], r) = (floats(&mv["offset"], [0.0; 2]), floats(&mv["scale"], [1.0; 2]), float(&mv["rotation"], 0.0));
        let (s, c) = r.sin_cos();
        if k == 2 {
            // The authored tangent frame is associated with the original
            // textureInfo coordinate set, not the extension's override.
            let reference_uv = t["texCoord"].as_u64().unwrap_or(0);
            if reference_uv <= 1 && uv <= 1 {
                if reference_uv == 1 { out.flags |= NORMAL_FRAME_UV1; }
                // Translation and strictly positive per-axis scaling alone
                // do not turn the frame. Keep the exact legacy path for them.
                if reference_uv != uv || r != 0.0 || sx < 0.0 || sy < 0.0 {
                    out.flags |= NORMAL_FRAME_DIFFERS;
                }
            }
        }
        // KHR_texture_transform: translation * rotation * scale (column UV vector).
        // WGSL spot() dots these rows against UV; the sin signs must not be reversed.
        out.moves[k * 2] = [c * sx, -s * sy, ox, 0.0];
        out.moves[k * 2 + 1] = [s * sx, c * sy, oy, 0.0];
    }
    Ok((out, look))
}

/// Limits on what a model may take.
#[derive(Clone, Copy)]
pub struct Limits {
    pub texture_pixels: u32,
    pub texture_bytes: u64,
    /// Shapes and pictures together: pictures get what the shapes leave.
    pub model_bytes: u64,
}

fn shape_bytes(words: &[u32], short: &[u16], long: &[u32]) -> u64 {
    (std::mem::size_of_val(words) + std::mem::size_of_val(short) + std::mem::size_of_val(long)) as u64
}

fn texture_bytes(textures: &[Texture]) -> u64 {
    textures.iter().map(Texture::bytes).sum()
}

// Exporters sometimes embed the same picture in separate buffer views. Share
// the decode and its budget charge only when both bytes and mip policy match.
fn share_embedded(jobs: &mut Vec<(usize, Role)>, looks: &mut [Look], d: &Doc) {
    if jobs.len() < 2 { return; }
    // Check each referenced image once, even when several roles use it.
    // Leave external images and invalid views for the loader and its diagnostics.
    let mut images = HashMap::new();
    let mut lengths = HashMap::new();
    for &(image, _) in jobs.iter() {
        images.entry(image).or_insert_with(|| {
            let view = d.json["images"].get(image)?["bufferView"].as_u64()?;
            let bytes = d.view(view as usize).ok()?;
            *lengths.entry(bytes.len()).or_insert(0usize) += 1;
            Some(bytes)
        });
    }
    if lengths.values().all(|&count| count == 1) { return; }

    // Only hash pictures with a size match. Slice keys compare the full bytes
    // on hash collisions. The representative is internal, never a job index.
    let mut seen = HashMap::new();
    let mut groups = HashMap::new();
    for (image, bytes) in images {
        if let Some(bytes) = bytes.filter(|b| lengths[&b.len()] > 1) {
            groups.insert(image, *seen.entry(bytes).or_insert(image));
        }
    }
    if groups.len() == seen.len() { return; }

    // Retain the first job for each (group, role), in material order.
    let mut kept: HashMap<usize, Vec<(Role, usize)>> = HashMap::new();
    let mut slots = Vec::with_capacity(jobs.len());
    let mut next = 0;
    jobs.retain(|&(image, role)| {
        if let Some(&group) = groups.get(&image) {
            let roles = kept.entry(group).or_default();
            if let Some(&(_, slot)) = roles.iter().find(|&&(r, _)| r == role) {
                slots.push(slot);
                return false;
            }
            roles.push((role, next));
        }
        slots.push(next);
        next += 1;
        true
    });
    if slots.len() != jobs.len() {
        for slot in looks.iter_mut().flat_map(|look| look.pictures.iter_mut().flatten()) {
            *slot = slots[*slot];
        }
    }
}

impl Model {
    pub fn load(file: Vec<u8>, dir: &Path, limits: Limits) -> Res<Model> {
        Self::from_doc(Doc::parse(file, dir)?, dir, limits).map(|(model, _)| model)
    }

    /// Load a document already inspected by a caller such as film. Return its
    /// JSON for scene extensions and release the source buffers after loading.
    pub fn from_doc(d: Doc, dir: &Path, limits: Limits) -> Res<(Model, Value)> {
        let j = &d.json;
        let mut notes = d.ignored();
        let mut jobs = Vec::new();
        let (mut materials, mut looks): (Vec<_>, Vec<_>) = arr(&j["materials"]).iter().map(|m| material(&d, m, &mut jobs, &mut notes)).collect::<Res<Vec<_>>>()?.into_iter().unzip();
        // Shapes without a material get glTF's plain one, last in the list. glTF's own is a mirror-dark
        // metal; every viewer shows plain gray instead.
        let plain = serde_json::json!({"pbrMetallicRoughness": {"metallicFactor": 0.0, "roughnessFactor": 0.6, "baseColorFactor": [0.8, 0.8, 0.8, 1.0]}});
        let (m, l) = material(&d, &plain, &mut jobs, &mut notes)?;
        materials.push(m);
        looks.push(l);
        share_embedded(&mut jobs, &mut looks, &d);

        // The same corners used by several meshes or materials are kept once.
        let mut unique: Vec<&Value> = Vec::new();
        let mut known: HashMap<String, usize> = HashMap::new();
        let mut uses: Vec<Vec<(usize, u32)>> = Vec::new();
        let mut lines = 0;
        for (mesh_index, m) in arr(&j["meshes"]).iter().enumerate() {
            let mut list = Vec::new();
            for (primitive_index, p) in arr(&m["primitives"]).iter().enumerate() {
                if p["extensions"]["KHR_draco_mesh_compression"].is_object() {
                    return Err("the shapes are packed with Draco, which this viewer cannot read; export without it".into());
                }
                if p["mode"].as_u64().unwrap_or(4) < 4 {
                    lines += 1;
                    continue;
                }
                let key = format!("{}{}{}{}", p["attributes"], p["indices"], p["mode"], p["targets"]);
                let at = *known.entry(key).or_insert_with(|| {
                    unique.push(p);
                    unique.len() - 1
                });
                let mat = p["material"].as_u64().map_or(materials.len() - 1, |i| (i as usize).min(materials.len() - 1));
                // UV requirements belong to the material on this use, even when
                // another primitive already registered the same vertex data.
                // second_uv includes KHR_texture_transform.texCoord overrides.
                if materials[mat].second_uv != 0 && !p["attributes"]["TEXCOORD_1"].is_u64() {
                    let name = j["materials"][mat]["name"].as_str().unwrap_or("<unnamed>");
                    return Err(format!(
                        "mesh {mesh_index} primitive {primitive_index} lacks TEXCOORD_1 required by material {mat} {name:?}. Supply the second UV set or select TEXCOORD_0."
                    ));
                }
                list.push((at, mat as u32));
            }
            uses.push(list);
        }
        if lines > 0 {
            notes.push(format!("{lines} groups of lines or points are not shown"));
        }
        // Deduplicated geometry can have both opaque and clear material uses.
        // Scan only geometry with at least one clear use, and keep animated
        // scenes on their existing path until deformation sorting is verified.
        let mut need_sort = vec![false; unique.len()];
        if arr(&j["animations"]).is_empty() {
            for &(at, mat) in uses.iter().flatten() {
                need_sort[at] |= looks[mat as usize].kind == Kind::Clear;
            }
        }
        let (built, textures) = rayon::join(
            || unique.par_iter().zip(need_sort.par_iter()).map(|(p, &need)| build(&d, p, need)).collect::<Res<Vec<Built>>>(),
            || texture::load_all(&d, dir, &jobs, limits),
        );
        let (mut textures, mut more) = textures?;
        let built = built?;

        let (mut words, mut short, mut long) = (
            Vec::with_capacity(built.iter().map(|b| b.words.len()).sum()),
            Vec::with_capacity(built.iter().map(|b| b.short.len()).sum()),
            Vec::with_capacity(built.iter().map(|b| b.long.len()).sum()),
        );
        let mut done: Vec<(Prim, bool)> = Vec::with_capacity(built.len());
        for mut b in built {
            b.shape.base = u32::try_from(words.len()).map_err(|_| "too many corners for one model")?;
            for r in &mut b.runs {
                r.first += if r.wide { long.len() } else { short.len() } as u32;
            }
            words.append(&mut b.words);
            short.append(&mut b.short);
            long.append(&mut b.long);
            done.push((Prim { shape: b.shape, runs: b.runs, triangles: b.triangles, bounds: b.bounds, sort_bounds: b.sort_bounds, joints: b.joints, morph: b.morph.map(std::sync::Arc::from) }, false));
        }
        // A second material on the same corners is a second description of the same words.
        let mut prims: Vec<Prim> = Vec::new();
        let mut made: HashMap<(usize, u32), usize> = HashMap::new();
        let mut meshes = Vec::new();
        for (m, list) in arr(&j["meshes"]).iter().zip(uses) {
            let mut ids = Vec::new();
            for (at, mat) in list {
                ids.push(*made.entry((at, mat)).or_insert_with(|| {
                    let b = &done[at].0;
                    let mut shape = b.shape;
                    shape.material = mat;
                    prims.push(Prim { shape, runs: b.runs.clone(), triangles: b.triangles, bounds: b.bounds, sort_bounds: b.sort_bounds, joints: b.joints.clone(), morph: b.morph.clone() });
                    prims.len() - 1
                }));
            }
            let weights = arr(&m["weights"]).iter().map(|v| float(v, 0.0)).collect();
            meshes.push(Mesh { name: m["name"].as_str().unwrap_or("").into(), prims: ids, weights });
        }

        let (mut nodes, order) = tree(&d)?;
        // A node may animate independently even when its source corners are shared.
        let mut claimed = std::collections::HashSet::new();
        for &node in &order {
            let Some(mesh) = nodes[node].mesh.and_then(|m| meshes.get(m)) else { continue };
            let mut private = None;
            for (slot, &id) in mesh.prims.iter().enumerate() {
                let p = &prims[id];
                if !p.morphs() || p.triangles == 0 || claimed.insert(p.shape.base) {
                    continue;
                }
                let mut copy = p.clone();
                let from = copy.shape.base as usize;
                let len = copy.corners() * copy.shape.stride as usize;
                copy.shape.base = u32::try_from(words.len()).map_err(|_| "too many corners for one model")?;
                words.extend_from_within(from..from + len);
                private.get_or_insert_with(|| mesh.clone()).prims[slot] = prims.len();
                prims.push(copy);
            }
            if let Some(m) = private {
                nodes[node].mesh = Some(meshes.len());
                meshes.push(m);
            }
        }
        let skins = arr(&j["skins"]).iter().map(|s| {
            let joints: Vec<usize> = arr(&s["joints"]).iter().map(num).collect();
            let inverse = if s["inverseBindMatrices"].is_u64() {
                d.floats(num(&s["inverseBindMatrices"]), 16)?.chunks_exact(16).map(Mat4::from_cols_slice).collect()
            } else {
                vec![Mat4::IDENTITY; joints.len()]
            };
            if inverse.len() < joints.len() || joints.iter().any(|i| *i >= nodes.len()) {
                return Err("a skin with missing joints".to_string());
            }
            Ok(Skin { joints, inverse })
        }).collect::<Res<Vec<_>>>()?;
        let clips = arr(&j["animations"]).iter().enumerate().map(|(i, a)| clip(&d, i, a, nodes.len())).collect::<Res<Vec<_>>>()?;
        // Pictures are read while the shapes are built. Only when both do not fit are they read again, smaller.
        let left = limits.model_bytes.saturating_sub(shape_bytes(&words, &short, &long));
        if left < limits.texture_bytes && texture_bytes(&textures) > left {
            (textures, more) = texture::load_all(&d, dir, &jobs, Limits { texture_bytes: left, ..limits })?;
        }
        // Choose mode after final budget retry. BC5 stores two channels;
        // native RGBA and supported RGB block formats retain Z.
        // Failed decode substitution carries Role::Data: preserve previous
        // fallback behavior/notes rather than certify a valid normal.
        for (material, look) in materials.iter_mut().zip(&looks) {
            material.flags &= !NORMAL_RGB;
            if look.pictures[2].and_then(|i| textures.get(i))
                .is_some_and(|t| t.role == Role::Normal && t.form != Form::Bc5) {
                material.flags |= NORMAL_RGB;
            }
        }
        notes.extend(more);
        notes.sort();
        notes.dedup();
        Ok((Model { words, short, long, prims, materials, looks, textures, clips, notes, nodes, order, meshes, skins }, d.json))
    }

    /// Resolve a clip by name or number. A still holds the last pose. A sequence
    /// repeats after the last key unless the file explicitly marks the clip as once.
    pub fn clip_moment(&self, clip: Option<&str>, at: f32, sequence: bool) -> Res<Option<(usize, f32)>> {
        let Some(want) = clip else { return Ok(None) };
        let found = self.clips.iter().position(|c| c.name == want)
            .or_else(|| self.clips.iter().position(|c| c.name.eq_ignore_ascii_case(want)))
            .or_else(|| want.parse().ok().filter(|i| *i < self.clips.len()));
        match found {
            Some(i) => {
                let c = &self.clips[i];
                let time = if sequence && !c.once && c.seconds > 0.0 && at > c.seconds {
                    at % c.seconds
                } else {
                    at.min(c.seconds)
                };
                Ok(Some((i, time)))
            }
            None if self.clips.is_empty() => Err("the file has no animation clips".into()),
            None => {
                let list = self.clips.iter().map(|c| format!("{} ({:.2} s)", c.name, c.seconds)).collect::<Vec<_>>().join(", ");
                Err(format!("no clip '{want}'; the file has: {list}"))
            }
        }
    }

    pub fn geometry_bytes(&self) -> u64 {
        shape_bytes(&self.words, &self.short, &self.long)
    }

    pub fn texture_bytes(&self) -> u64 {
        texture_bytes(&self.textures)
    }

    pub fn node_name(&self, i: usize) -> &str {
        let n = &self.nodes[i];
        match (n.name.as_str(), n.mesh.and_then(|m| self.meshes.get(m))) {
            ("", Some(m)) => &m.name,
            (name, _) => name,
        }
    }

    /// The node and all its parents, outermost first.
    pub fn trail(&self, mut i: usize) -> String {
        let mut names = vec![self.node_name(i).to_string()];
        while let Some(p) = self.nodes[i].parent {
            names.push(self.node_name(p).to_string());
            i = p;
        }
        names.reverse();
        names.retain(|n| !n.is_empty());
        names.join(" / ")
    }

    /// Nodes named by `words`: an exact name first, else every name that holds all the words. Children count too.
    pub fn find(&self, words: &str) -> Vec<bool> {
        let want = words.to_lowercase();
        let plain = |s: &str| s.to_lowercase().replace(['_', '-', '.'], " ");
        let parts: Vec<String> = plain(&want).split_whitespace().map(String::from).collect();
        let names: Vec<&str> = (0..self.nodes.len()).map(|i| self.node_name(i)).collect();
        let mut hit: Vec<bool> = names.iter().map(|n| n.to_lowercase() == want).collect();
        if !hit.contains(&true) && !parts.is_empty() {
            hit = names.iter().map(|n| parts.iter().all(|p| plain(n).contains(p.as_str()))).collect();
        }
        for &i in &self.order {
            if self.nodes[i].parent.is_some_and(|p| hit[p]) {
                hit[i] = true;
            }
        }
        hit
    }

    pub fn names(&self) -> Vec<&str> {
        self.order.iter().filter(|i| self.nodes[**i].mesh.is_some()).map(|i| self.node_name(*i)).collect()
    }

    /// glTF node indices in the active scene, including nodes without meshes.
    pub fn active_nodes(&self) -> &[usize] { &self.order }

    /// The floor under a creature that plays a clip: where it stands at rest. The boxes of a bent
    /// skin are wider than the skin, so its lowest one would put the floor too low.
    pub fn standing(&mut self, moment: Option<(usize, f32)>) -> Option<f32> {
        if self.skins.is_empty() || moment.is_none() {
            return None;
        }
        Some(self.pose(None).0.bounds().lo.y).filter(|y| y.is_finite())
    }

    /// Where everything is, at `seconds` into a clip. Shapes that bend by weights are rewritten in `words`; their
    /// numbers are returned.
    pub fn pose(&mut self, moment: Option<(usize, f32)>) -> (Pose, Vec<usize>) {
        let (pose, changed, _) = self.pose_with_world(moment);
        (pose, changed)
    }

    /// The same pose plus its world transforms, indexed by the original glTF node.
    /// Only the indices in `active_nodes` have been evaluated.
    pub fn pose_with_world(&mut self, moment: Option<(usize, f32)>) -> (Pose, Vec<usize>, Vec<Mat4>) {
        let mut t: Vec<(Vec3, Quat, Vec3)> = self.nodes.iter().map(|n| (n.t, n.r, n.s)).collect();
        let mut moved = vec![false; self.nodes.len()];
        let mut weights: Vec<Option<Vec<f32>>> = vec![None; self.nodes.len()];
        if let Some((clip, time)) = moment.and_then(|(c, s)| self.clips.get(c).map(|c| (c, s))) {
            for c in &clip.channels {
                let v = c.at(time);
                match c.path {
                    Path3::Move => t[c.node].0 = Vec3::from_slice(&v),
                    Path3::Turn => t[c.node].1 = Quat::from_slice(&v).normalize(),
                    Path3::Scale => t[c.node].2 = Vec3::from_slice(&v),
                    Path3::Weights => weights[c.node] = Some(v),
                }
                moved[c.node] = true;
            }
        }
        let mut world = vec![Mat4::IDENTITY; self.nodes.len()];
        for &i in &self.order {
            let n = &self.nodes[i];
            let own = match n.matrix {
                Some(m) if !moved[i] => m,
                _ => Mat4::from_scale_rotation_translation(t[i].2, t[i].1, t[i].0),
            };
            world[i] = n.parent.map_or(Mat4::IDENTITY, |p| world[p]) * own;
        }
        let mut pose = Pose::default();
        let mut changed = Vec::new();
        for &i in &self.order {
            let Some(mesh) = self.nodes[i].mesh.and_then(|m| self.meshes.get(m)) else { continue };
            let skin = self.nodes[i].skin.and_then(|s| self.skins.get(s));
            let first = pose.joints.len() as u32;
            let mats: Vec<Mat4> = skin.map_or(Vec::new(), |s| s.joints.iter().zip(&s.inverse).map(|(j, inv)| world[*j] * *inv).collect());
            pose.joints.extend(mats.iter().map(rows));
            for &p in &mesh.prims {
                if self.prims[p].triangles == 0 {
                    continue;
                }
                if let Some(s) = &self.prims[p].morph {
                    let w = weights[i].as_ref().or((!self.nodes[i].weights.is_empty()).then_some(&self.nodes[i].weights)).unwrap_or(&mesh.weights);
                    let posed = s.morphed(w);
                    let (shape, words, bounds) = posed.pack();
                    let prim = &mut self.prims[p];
                    prim.joints = posed.joint_bounds();
                    let from = prim.shape.base as usize;
                    self.words[from..from + words.len()].copy_from_slice(&words);
                    prim.shape = Shape { base: prim.shape.base, material: prim.shape.material, ..shape };
                    prim.bounds = bounds;
                    changed.push(p);
                }
                let prim = &self.prims[p];
                if !mats.is_empty() && !prim.joints.is_empty() {
                    // A joint number past the skin would read another skin's rows.
                    if prim.joints.iter().any(|(j, _)| *j as usize >= mats.len()) {
                        continue;
                    }
                    let b = prim.joints.iter().fold(Bounds::EMPTY, |b, (j, own)| b.join(own.moved(&mats[*j as usize])));
                    pose.placed.push(Placed { rows: rows(&Mat4::IDENTITY), prim: p as u32, joints: first, node: i as u32, mirrored: 0 });
                    pose.boxes.push(b);
                    continue;
                }
                let one = [Mat4::IDENTITY];
                let copies = if self.nodes[i].copies.is_empty() { &one[..] } else { &self.nodes[i].copies };
                for c in copies {
                    let m = world[i] * *c;
                    if !m.is_finite() {
                        continue;
                    }
                    pose.placed.push(Placed { rows: rows(&m), prim: p as u32, joints: u32::MAX, node: i as u32, mirrored: (m.determinant() < 0.0) as u32 });
                    pose.boxes.push(prim.bounds.moved(&m));
                }
            }
        }
        (pose, changed, world)
    }
}

fn tree(d: &Doc) -> Res<(Vec<Node>, Vec<usize>)> {
    let list = arr(&d.json["nodes"]);
    let mut nodes = list.iter().map(|n| {
        let mut copies = Vec::new();
        let g = &n["extensions"]["EXT_mesh_gpu_instancing"]["attributes"];
        if g.is_object() {
            let get = |k: &str, parts: usize| if g[k].is_u64() { d.floats(num(&g[k]), parts) } else { Ok(Vec::new()) };
            let (t, r, s) = (get("TRANSLATION", 3)?, get("ROTATION", 4)?, get("SCALE", 3)?);
            let many = (t.len() / 3).max(r.len() / 4).max(s.len() / 3);
            copies = (0..many).map(|i| Mat4::from_scale_rotation_translation(
                s.get(i * 3..i * 3 + 3).map_or(Vec3::ONE, Vec3::from_slice),
                r.get(i * 4..i * 4 + 4).map_or(Quat::IDENTITY, |q| Quat::from_slice(q).normalize()),
                t.get(i * 3..i * 3 + 3).map_or(Vec3::ZERO, Vec3::from_slice),
            )).collect();
        }
        let r = Quat::from_array(floats(&n["rotation"], [0.0, 0.0, 0.0, 1.0]));
        Ok(Node {
            name: n["name"].as_str().unwrap_or("").into(),
            parent: None,
            t: floats(&n["translation"], [0.0; 3]).into(),
            r: if r.length_squared() > 0.0 { r.normalize() } else { Quat::IDENTITY },
            s: floats(&n["scale"], [1.0; 3]).into(),
            matrix: n["matrix"].is_array().then(|| Mat4::from_cols_array(&floats(&n["matrix"], Mat4::IDENTITY.to_cols_array()))),
            mesh: n["mesh"].as_u64().map(|i| i as usize),
            skin: n["skin"].as_u64().map(|i| i as usize),
            copies,
            weights: arr(&n["weights"]).iter().map(|v| float(v, 0.0)).collect(),
        })
    }).collect::<Res<Vec<Node>>>()?;
    let scene = &d.json["scenes"][num(&d.json["scene"])]["nodes"];
    let mut child = vec![false; nodes.len()];
    list.iter().flat_map(|n| arr(&n["children"])).for_each(|c| {
        if let Some(c) = child.get_mut(num(c)) {
            *c = true;
        }
    });
    let mut stack: Vec<usize> = if scene.is_array() { arr(scene).iter().map(num).collect() } else { (0..nodes.len()).filter(|i| !child[*i]).collect() };
    stack.reverse();
    let mut seen = vec![false; nodes.len()];
    let mut order = Vec::with_capacity(nodes.len());
    while let Some(i) = stack.pop() {
        if i >= nodes.len() {
            return Err(format!("node {i} does not exist"));
        }
        if std::mem::replace(&mut seen[i], true) {
            return Err(format!("node {i} is listed twice in the tree"));
        }
        order.push(i);
        for c in arr(&list[i]["children"]).iter().rev().map(num) {
            stack.push(c);
            if let Some(n) = nodes.get_mut(c) {
                n.parent = Some(i);
            }
        }
    }
    Ok((nodes, order))
}

fn clip(d: &Doc, i: usize, a: &Value, nodes: usize) -> Res<Clip> {
    let mut channels = Vec::new();
    for c in arr(&a["channels"]) {
        let Some(node) = c["target"]["node"].as_u64().map(|n| n as usize).filter(|n| *n < nodes) else { continue };
        let (path, parts) = match c["target"]["path"].as_str() {
            Some("translation") => (Path3::Move, 3),
            Some("rotation") => (Path3::Turn, 4),
            Some("scale") => (Path3::Scale, 3),
            Some("weights") => (Path3::Weights, 1),
            _ => continue,
        };
        let s = &a["samplers"][num(&c["sampler"])];
        let (times, values) = (d.floats(num(&s["input"]), 1)?, d.floats(num(&s["output"]), parts)?);
        let how = s["interpolation"].as_str().unwrap_or("LINEAR");
        let cubic = how == "CUBICSPLINE";
        let need = times.len() * parts * if cubic { 3 } else { 1 };
        if times.is_empty() || values.len() < need {
            return Err(format!("clip {i}: a channel with too few values"));
        }
        channels.push(Channel { node, path, times, values, cubic, step: how == "STEP" });
    }
    let seconds = channels.iter().filter_map(|c| c.times.last()).fold(0f32, |a, b| a.max(*b));
    let name = a["name"].as_str().map_or_else(|| format!("clip {i}"), String::from);
    Ok(Clip { name, seconds, once: a["extras"]["loop"] == false, channels })
}

impl Channel {
    fn at(&self, time: f32) -> Vec<f32> {
        let n = self.times.len();
        let group = if self.cubic { 3 } else { 1 };
        let width = self.values.len() / n / group;
        let key = |k: usize, g: usize| {
            let from = (k * group + g) * width;
            &self.values[from..from + width]
        };
        let mid = if self.cubic { 1 } else { 0 };
        let next = self.times.partition_point(|t| *t <= time);
        if next == 0 {
            return key(0, mid).to_vec();
        }
        if next == n || self.step {
            return key(next.min(n) - 1, mid).to_vec();
        }
        let (a, b) = (next - 1, next);
        let span = (self.times[b] - self.times[a]).max(1e-9);
        let f = (time - self.times[a]) / span;
        if self.cubic {
            let (f2, f3) = (f * f, f * f * f);
            let (p, m, q, w) = (key(a, 1), key(a, 2), key(b, 1), key(b, 0));
            return (0..width).map(|i| {
                (2.0 * f3 - 3.0 * f2 + 1.0) * p[i] + (f3 - 2.0 * f2 + f) * span * m[i] + (3.0 * f2 - 2.0 * f3) * q[i] + (f3 - f2) * span * w[i]
            }).collect();
        }
        let (p, q) = (key(a, 0), key(b, 0));
        if matches!(self.path, Path3::Turn) {
            return Quat::from_slice(p).slerp(Quat::from_slice(q), f).to_array().to_vec();
        }
        p.iter().zip(q).map(|(x, y)| x + (y - x) * f).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normals_survive_packing() {
        for n in [Vec3::X, -Vec3::Y, Vec3::Z, -Vec3::Z, Vec3::new(-0.3, 0.5, -0.8).normalize()] {
            assert!((unfold(fold(n)) - n).length() < 1e-5);
            let (a, b) = beside(n);
            assert!(a.dot(n).abs() < 1e-5 && b.dot(n).abs() < 1e-5 && (a.cross(b) - n).length() < 1e-5);
        }
    }

    #[test]
    fn short_runs_name_the_same_corners() {
        let idx: Vec<u32> = (0..300_000u32).flat_map(|t| [t, t + 1, t + 2]).collect();
        let (mut s, mut l) = (Vec::new(), Vec::new());
        let r = runs(&idx, &mut s, &mut l);
        assert!(r.len() >= 5 && l.is_empty());
        let back: Vec<u32> = r.iter().flat_map(|r| s[r.first as usize..(r.first + r.count) as usize].iter().map(|i| *i as u32 + r.base_vertex as u32)).collect();
        assert_eq!(back, idx);
        // Triangles that reach across everything stay in one list of wide numbers.
        let wide = runs(&[0, 1, 200_000], &mut s, &mut l);
        assert!(wide[0].wide && l == [0, 1, 200_000]);
    }
}
