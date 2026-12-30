//! A posed model on the card: plain places for the ray structures, reze-view's packed corners for everything else.

use std::path::Path;

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec2, Vec3, Vec4};
use rayon::prelude::*;
use reze_view::gltf::{arr, float, floats, Doc};
use reze_view::model::{Bounds, Kind, Limits, Look, MipFilter, Model, Pose, SampleFilter, SamplerKey, WrapMode, SKIN, TANGENT, UV0, UV1};
use reze_view::texture::{Form, Texture};
use serde_json::Value;

use crate::card::{bind, Door};
use crate::tree::{self, Rays, Stand, Trees};
use crate::Res;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Part { uv0: [f32; 4], uv1: [f32; 4], words: u32, stride: u32, flags: u32, material: u32, index: u32, pos: u32, pad: [u32; 2] }

const VOLUME: u32 = 1;
const PANE: u32 = 2;

/// What the film adds to one of reze-view's materials.
/// `wrap`: four bits a picture, two an axis: 0 clamp, 1 repeat, 2 mirror (film.wgsl reads them the same way).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct More { sigma: [f32; 3], kind: u32, sheen: [f32; 3], sheen_rough: f32, wrap: u32, pad: [u32; 3], pics: [u32; 8] }

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct Glow { a: [f32; 4], e1: [f32; 3], material: u32, e2: [f32; 3], pad: f32, uv: [[f32; 2]; 3], pad2: [f32; 2] }

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default, PartialEq)]
pub struct Lamp { pos: [f32; 3], size: f32, dir: [f32; 3], spot: u32, color: [f32; 3], range: f32, outer: f32, inner: f32, pad: [f32; 2] }

/// More glowing triangles than this are left to be found by chance.
const MOST_GLOWING: usize = 40_000;
/// Triangles whose ray structures are built in one go.
const BATCH: u64 = 1_000_000;

/// How glass is read from the file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Glass {
    /// See-through colors that are smooth become panes that mirror like glass; volumes bend light.
    Auto,
    /// Exactly what the file says.
    File,
    /// All glass is solid and bends light.
    Solid,
}

struct Shape { index: u32, count: u32, corners: u32, pos: u32 }

pub struct Scene {
    pub model: Model,
    pub pose: Pose,
    pub bounds: Bounds,
    pub triangles: u64,
    pub notes: Vec<String>,
    sheen: bool,
    bytes: u64,
    picture_bytes: u64,
    /// Its parts stand still between frames.
    pub still: bool,
    /// Our own tree, if one is used, is a single one over everything.
    flat: bool,
    lamps: Lamps,
    shapes: Vec<Shape>,
    pos: Vec<Vec3>,
    idx: Vec<u32>,
    mores: Vec<More>,
    views: Vec<wgpu::TextureView>,
    held: Option<Held>,
    /// Shapes change from moment to moment, so that everything of them is made anew.
    pub bends: bool,
}

/// The scene at one moment, on the card and ready to be drawn. The scene itself may meanwhile go on to the next.
#[derive(Clone)]
pub struct Stage {
    pub group: wgpu::BindGroup,
    pub glow_count: u32,
    pub glow_total: f32,
    pub lamp_count: u32,
    pub sheen: bool,
    pub flat: bool,
    pub opaque: bool,
    pub triangles: u64,
    /// Bytes on the card.
    pub bytes: u64,
    pub notes: Vec<String>,
}

impl Stage {
    pub fn lights(&self) -> bool { self.glow_count + self.lamp_count > 0 }
}

/// What stays on the card while only whole parts move.
struct Held { pos: wgpu::Buffer, idx: wgpu::Buffer, words: wgpu::Buffer, parts: wgpu::Buffer, mats: wgpu::Buffer, mores: wgpu::Buffer, blas: Vec<Option<wgpu::Blas>>, /** the part of each placed shape */ part_of: Vec<u32>, own: Option<Own> }

/// What a card without ray tracing cores follows rays by.
struct Own { opaque: bool, trees: Trees, knots: wgpu::Texture, leaves: wgpu::Texture, /** where each part lies in the lists of places and corners, and whether it is solid */ bodies: Vec<(std::ops::Range<usize>, std::ops::Range<usize>, bool)> }

impl Own {
    fn bytes(&self) -> u64 { [&self.knots, &self.leaves].iter().map(|t| t.width() as u64 * t.height() as u64 * 16).sum() }
}

/// What rays are followed by: the card's own structure, or our tree's two lists and its places.
enum Ways { Cores(wgpu::Tlas), Own([wgpu::TextureView; 2], wgpu::Buffer) }

fn shapes_of<'a>(bodies: &[(std::ops::Range<usize>, std::ops::Range<usize>, bool)], pos: &'a [Vec3], idx: &'a [u32]) -> Vec<tree::Shape<'a>> {
    bodies.iter().map(|(p, i, solid)| tree::Shape { pos: bytemuck::cast_slice(&pos[p.clone()]), idx: &idx[i.clone()], solid: *solid }).collect()
}

/// Light definitions stay local to their nodes. Only the posed list is sent to the card.
#[derive(Default)]
struct Lamps {
    sources: Vec<(usize, Lamp)>,
    placed: Vec<Lamp>,
    buffer: Option<wgpu::Buffer>,
}

impl Lamps {
    fn read(j: &Value, model: &Model, notes: &mut Vec<String>) -> Self {
        let list = arr(&j["extensions"]["KHR_lights_punctual"]["lights"]);
        let mut lamps = Self::default();
        if list.is_empty() { return lamps; }
        for &i in model.active_nodes() {
            let index = j["nodes"][i]["extensions"]["KHR_lights_punctual"]["light"].as_u64();
            let Some(l) = index.and_then(|k| list.get(k as usize)) else { continue };
            let kind = l["type"].as_str().unwrap_or("");
            if kind == "directional" { notes.push("the file's own sun is not used; --sun sets one".into()); continue; }
            // 683 lumens a watt, as Blender's importer has it.
            let color = Vec3::from(floats(&l["color"], [1.0; 3])) * float(&l["intensity"], 1.0) / 683.0;
            lamps.sources.push((i, Lamp {
                size: 0.03, spot: (kind == "spot") as u32, color: color.into(),
                outer: float(&l["spot"]["outerConeAngle"], 0.785).cos(),
                inner: float(&l["spot"]["innerConeAngle"], 0.0).cos(), ..Default::default()
            }));
        }
        lamps
    }

    fn at(&mut self, world: &[Mat4]) {
        let placed: Vec<_> = self.sources.iter().filter_map(|&(node, mut lamp)| {
            let m = world[node];
            // Reze switches a whole part off with a zero scale, including its children.
            if !m.is_finite() || (m.x_axis == Vec4::ZERO && m.y_axis == Vec4::ZERO && m.z_axis == Vec4::ZERO) {
                return None;
            }
            lamp.pos = m.transform_point3(Vec3::ZERO).into();
            lamp.dir = m.transform_vector3(Vec3::NEG_Z).normalize_or(Vec3::NEG_Y).into();
            Some(lamp)
        }).collect();
        if placed != self.placed {
            self.placed = placed;
            // A previous stage can still be rendering. Never write through its binding.
            self.buffer = None;
        }
    }

    fn upload(&mut self, card: &Door) -> Res<&wgpu::Buffer> {
        if self.buffer.is_none() {
            // Door::upload reserves at least 80 bytes even when every light is off.
            self.buffer = Some(card.upload(bytemuck::cast_slice(&self.placed), wgpu::BufferUsages::STORAGE)?);
        }
        Ok(self.buffer.as_ref().unwrap())
    }
}

fn unfold(p: Vec2) -> Vec3 {
    let mut n = Vec3::new(p.x, p.y, 1.0 - p.x.abs() - p.y.abs());
    let t = (-n.z).max(0.0);
    n.x -= if n.x >= 0.0 { t } else { -t };
    n.y -= if n.y >= 0.0 { t } else { -t };
    n.normalize_or(Vec3::Z)
}

fn fold(n: Vec3) -> Vec2 {
    let p = n / (n.x.abs() + n.y.abs() + n.z.abs());
    if p.z >= 0.0 { return Vec2::new(p.x, p.y); }
    let s = |v: f32| if v >= 0.0 { 1.0 } else { -1.0 };
    Vec2::new((1.0 - p.y.abs()) * s(p.x), (1.0 - p.x.abs()) * s(p.y))
}

/// Two directions square to `n`, by the rule reze-view packs tangents with.
fn beside(n: Vec3) -> (Vec3, Vec3) {
    let s = if n.z >= 0.0 { 1.0 } else { -1.0 };
    let a = -1.0 / (s + n.z);
    let b = n.x * n.y * a;
    (Vec3::new(1.0 + s * n.x * n.x * a, s * b, -s * n.x), Vec3::new(b, s + n.y * n.y * a, -n.y))
}

/// Turns the packed normal (and tangent) of a corner by a joint matrix.
fn turned(w: u32, tangent: bool, m: &Mat4) -> u32 {
    let normal = m.inverse().transpose();
    if !tangent {
        let n = normal.transform_vector3(unfold(Vec2::new((w & 0xffff) as f32, (w >> 16) as f32) / 65535.0 * 2.0 - 1.0)).normalize_or(Vec3::Y);
        let q = |v: f32| ((v * 0.5 + 0.5) * 65535.0 + 0.5) as u32;
        let p = fold(n);
        return q(p.x) | q(p.y) << 16;
    }
    let old = unfold(Vec2::new((w & 4095) as f32, (w >> 12 & 4095) as f32) / 4095.0 * 2.0 - 1.0);
    let (a, b) = beside(old);
    let (s, c) = ((w >> 24 & 127) as f32 / 128.0 * std::f32::consts::TAU).sin_cos();
    let t = m.transform_vector3(a * c + b * s);
    let q = |v: f32| ((v * 0.5 + 0.5) * 4095.0 + 0.5) as u32;
    let p = fold(normal.transform_vector3(old).normalize_or(Vec3::Y));
    let (x, y) = (q(p.x), q(p.y));
    let (e, f) = beside(unfold(Vec2::new(x as f32, y as f32) / 4095.0 * 2.0 - 1.0));
    let turn = ((t.dot(f).atan2(t.dot(e)) / std::f32::consts::TAU).rem_euclid(1.0) * 128.0).round() as u32 & 127;
    x | y << 12 | turn << 24 | w & 0x8000_0000
}

fn mat(rows: &[[f32; 4]; 3]) -> Mat4 {
    Mat4::from_cols_array_2d(&[rows[0], rows[1], rows[2], [0.0, 0.0, 0.0, 1.0]]).transpose()
}

fn wraps(all: &[SamplerKey; 8]) -> u32 {
    let bits = |w: WrapMode| match w { WrapMode::Clamp => 0, WrapMode::Repeat => 1, WrapMode::Mirror => 2 };
    all.iter().enumerate().fold(0, |sum, (k, s)| sum | (bits(s.wrap[0]) | bits(s.wrap[1]) << 2) << (k * 4))
}

/// The film always blends texels and sizes smoothly. Names what a file asks for beyond that, picture by picture.
fn unlike(look: &Look, name: &str, out: &mut Vec<String>) {
    const PICTURES: [&str; 8] = ["base color", "metal and roughness", "normal", "", "glow", "coat", "coat roughness", "transmission"];
    for (k, s) in look.samplers.iter().enumerate() {
        // The film works out its own occlusion and never reads that picture.
        if look.pictures[k].is_none() || k == 3 { continue; }
        let mut asked = Vec::new();
        if s.mag == SampleFilter::Nearest { asked.push("nearest when enlarged"); }
        if s.min == SampleFilter::Nearest { asked.push("nearest when shrunk"); }
        match s.mip { MipFilter::None => asked.push("no smaller copies"), MipFilter::Nearest => asked.push("nearest smaller copy"), MipFilter::Linear => {} }
        if !asked.is_empty() { out.push(format!("{} of {name} ({})", PICTURES[k], asked.join(", "))); }
    }
}

impl Scene {
    /// Ray traversal can skip per-hit opacity tests only for solid materials.
    fn opaque_material(&self, id: u32) -> bool {
        let i = id as usize;
        self.model.looks[i].kind == Kind::Solid && self.mores[i].kind == 0
    }

    #[cfg(test)]
    fn read(file: Vec<u8>, dir: &Path, limits: Limits, glass: Glass) -> Res<Scene> {
        Self::from_doc(Doc::parse(file, dir)?, dir, limits, glass)
    }

    pub fn from_doc(doc: Doc, dir: &Path, limits: Limits, glass: Glass) -> Res<Scene> {
        let (mut model, j) = Model::from_doc(doc, dir, limits)?;
        let mut notes: Vec<String> = model.notes.iter().filter(|n| !["KHR_lights_punctual", "KHR_materials_sheen", "KHR_materials_volume"].iter().any(|e| n.contains(e))).cloned().collect();
        let mut lost = Vec::new();
        let mut filters = Vec::new();
        let none = Value::Null;
        let mores = model.materials.iter_mut().zip(&mut model.looks).enumerate().map(|(i, (m, l))| {
            let own = arr(&j["materials"]).get(i).unwrap_or(&none);
            let e = &own["extensions"];
            let mut more = More { wrap: wraps(&l.samplers), ..Default::default() };
            for (k, p) in l.pictures.iter().enumerate() { more.pics[k] = p.map_or(0, |p| p as u32 + 1); }
            unlike(l, &own["name"].as_str().map_or(format!("material {i}"), |n| format!("'{n}'")), &mut filters);
            let v = &e["KHR_materials_volume"];
            if l.transmits && (glass == Glass::Solid || float(&v["thicknessFactor"], 0.0) > 0.0) {
                more.kind |= VOLUME;
                let reach = float(&v["attenuationDistance"], 0.0);
                if reach > 0.0 { more.sigma = floats(&v["attenuationColor"], [1.0; 3]).map(|c| -c.max(1e-4).ln() / reach); }
            }
            let smooth = m.rough <= 0.35 && l.pictures[0].is_none() && l.pictures[1].is_none();
            if m.cutoff == -2.0 && !l.transmits && m.metal < 0.5 && m.base[3] < 0.95 && smooth && glass != Glass::File {
                if glass == Glass::Solid {
                    // Bent by its whole body: the color is what is swallowed over about 5 cm.
                    more.kind |= VOLUME;
                    (m.through, m.cutoff) = (1.0, -1.0);
                    let a = m.base[3];
                    more.sigma = [0, 1, 2].map(|k| -(1.0 - a + a * m.base[k]).max(1e-3).ln() / 0.05);
                    m.base = [1.0; 4];
                } else { more.kind |= PANE; }
            }
            more.sheen = floats(&e["KHR_materials_sheen"]["sheenColorFactor"], [0.0; 3]);
            more.sheen_rough = float(&e["KHR_materials_sheen"]["sheenRoughnessFactor"], 0.0);
            for (what, there) in [("cloth sheen pictures", !e["KHR_materials_sheen"]["sheenColorTexture"].is_null()), ("clear coat normal maps", !e["KHR_materials_clearcoat"]["clearcoatNormalTexture"].is_null()), ("specular pictures", !e["KHR_materials_specular"]["specularTexture"].is_null() || !e["KHR_materials_specular"]["specularColorTexture"].is_null()), ("stretched highlights", float(&e["KHR_materials_anisotropy"]["anisotropyStrength"], 0.0) > 0.0), ("thin films", float(&e["KHR_materials_iridescence"]["iridescenceFactor"], 0.0) > 0.0)] {
                if there { lost.push(what); }
            }
            more
        }).collect::<Vec<_>>();
        lost.sort_unstable();
        lost.dedup();
        if !lost.is_empty() { notes.push(format!("not drawn: {}", lost.join(", "))); }
        if !filters.is_empty() { notes.push(format!("picture filters the film does not follow, drawn smoothly instead: {}", filters.join("; "))); }
        let lamps = Lamps::read(&j, &model, &mut notes);

        // One plain triangle list per shape.
        let mut idx = Vec::new();
        let mut shapes = Vec::new();
        for p in &model.prims {
            let from = idx.len();
            for r in &p.runs {
                let (a, b) = (r.first as usize, (r.first + r.count) as usize);
                if r.wide { idx.extend(model.long[a..b].iter().map(|i| (*i as i64 + r.base_vertex as i64) as u32)); }
                else { idx.extend(model.short[a..b].iter().map(|i| (*i as i64 + r.base_vertex as i64) as u32)); }
            }
            let corners = idx[from..].iter().max().map_or(0, |m| m + 1);
            shapes.push(Shape { index: from as u32, count: (idx.len() - from) as u32, corners, pos: 0 });
        }
        (model.short, model.long) = (Vec::new(), Vec::new());
        let bends = model.prims.iter().any(|p| p.morphs() || p.shape.flags & SKIN != 0);
        let sheen = mores.iter().any(|m| m.sheen.iter().any(|c| *c > 0.0));
        Ok(Scene { model, pose: Pose::default(), bounds: Bounds::EMPTY, triangles: 0, notes, sheen, bytes: 0, picture_bytes: 0, still: true, flat: false, lamps, shapes, pos: Vec::new(), idx, mores, views: Vec::new(), held: None, bends })
    }

    /// Lamps are given for the light the file means; the film's light has its own scale.
    pub fn scale_lamps(&mut self, k: f32) { for (_, l) in &mut self.lamps.sources { l.color = l.color.map(|c| c * k); } }

    /// Only the places of things at a moment, without the card: for framing.
    pub fn at(&mut self, moment: Option<(usize, f32)>) -> Res<()> {
        let (pose, _, world) = self.model.pose_with_world(moment);
        self.lamps.at(&world);
        self.pose = pose;
        if self.pose.placed.is_empty() { return Err("there is nothing to show: no shapes with triangles are in the scene".into()); }
        self.bounds = self.pose.bounds();
        self.triangles = self.pose.placed.iter().map(|p| self.model.prims[p.prim as usize].triangles).sum();
        Ok(())
    }

    fn places(&self, prim: usize) -> Vec<Vec3> {
        let (s, n) = (&self.model.prims[prim].shape, self.shapes[prim].corners as usize);
        let (lo, step) = (Vec3::from(s.origin), Vec3::from(s.step));
        self.model.words[s.base as usize..].chunks_exact(s.stride as usize).take(n).map(|w| {
            let q = Vec3::new((w[0] & 0x1f_ffff) as f32, (w[0] >> 21 | (w[1] & 0x3ff) << 11) as f32, (w[1] >> 10 & 0x1f_ffff) as f32);
            lo + q * step
        }).collect()
    }

    /// Every picture's view, and the bytes of all.
    fn send_pictures(textures: &mut [Texture], device: &wgpu::Device, queue: &wgpu::Queue) -> (Vec<wgpu::TextureView>, u64) {
        let (mut views, mut bytes) = (Vec::new(), 0);
        for t in textures {
            use wgpu::TextureFormat as T;
            let color = t.role.is_color();
            let format = match t.form {
                Form::Rgba8 => if color { T::Rgba8UnormSrgb } else { T::Rgba8Unorm },
                Form::Bc1 => if color { T::Bc1RgbaUnormSrgb } else { T::Bc1RgbaUnorm },
                Form::Bc3 => T::Bc3RgbaUnormSrgb,
                Form::Bc5 => T::Bc5RgUnorm,
                Form::Bc7 => if color { T::Bc7RgbaUnormSrgb } else { T::Bc7RgbaUnorm },
            };
            views.push(crate::card::picture(device, queue, t.width, t.height, format, &t.levels));
            bytes += t.bytes();
            t.levels = Vec::new();
        }
        (views, bytes)
    }

    /// Puts the scene at `moment` on the card. Whole parts that only move cost next to nothing.
    pub fn send(&mut self, card: &Door, moment: Option<(usize, f32)>) -> Res<Stage> {
        self.at(moment)?;
        let new = self.views.is_empty();
        let count = self.model.textures.len();
        if new && count >= crate::card::MOST_PICTURES as usize { return Err(format!("{count} pictures; the limit is {}", crate::card::MOST_PICTURES - 1)); }
        // The pictures go over while the shapes are made ready.
        let mut textures = if new { std::mem::take(&mut self.model.textures) } else { Vec::new() };
        let (sent, ways) = std::thread::scope(|s| {
            let (device, queue, pictures) = (&card.device, &card.queue, &mut textures);
            let sent = new.then(|| s.spawn(|| Self::send_pictures(pictures, device, queue)));
            let ways = (|| {
                if self.held.is_none() || self.bends { self.held = None; self.held = Some(self.build(card)?); }
                self.place(card)
            })();
            (sent.map(|s| s.join()), ways)
        });
        if let Some(sent) = sent {
            let (views, bytes) = sent.map_err(|_| "sending the pictures failed")?;
            self.model.textures = textures;
            self.views = std::iter::once(card.white.clone()).chain(views).collect();
            self.picture_bytes = bytes;
            card.check()?;
            card.tell("pictures sent");
        }
        self.bound(card, ways?)
    }

    fn build(&mut self, card: &Door) -> Res<Held> {
        use wgpu::BufferUsages as B;
        // Shapes that bend by joints get places of their own for each time they appear.
        let still: Vec<Vec<Vec3>> = (0..self.model.prims.len()).into_par_iter().map(|p| self.places(p)).collect();
        let mut pos: Vec<Vec3> = Vec::with_capacity(still.iter().map(Vec::len).sum());
        for (s, v) in self.shapes.iter_mut().zip(&still) { s.pos = pos.len() as u32; pos.extend(v); }
        let own = |s: &reze_view::model::Shape, x: &Shape| Part { uv0: s.uv0, uv1: s.uv1, words: s.base, stride: s.stride, flags: s.flags, material: s.material, index: x.index, pos: x.pos, pad: [0; 2] };
        let mut parts: Vec<Part> = self.model.prims.iter().zip(&self.shapes).map(|(p, x)| own(&p.shape, x)).collect();
        let mut words = std::borrow::Cow::Borrowed(&self.model.words);
        let mut part_of = Vec::new();
        for p in &self.pose.placed {
            let prim = p.prim as usize;
            if p.joints == u32::MAX { part_of.push(p.prim); continue; }
            let (s, x) = (&self.model.prims[prim].shape, &self.shapes[prim]);
            let joints: Vec<Mat4> = self.pose.joints[p.joints as usize..].iter().map(mat).collect();
            let from = s.base as usize;
            let stride = s.stride as usize;
            let mut own_words = self.model.words[from..from + stride * x.corners as usize].to_vec();
            let at = 3 + [UV0, UV1, 8].iter().filter(|f| s.flags & **f != 0).count();
            let moved: Vec<Vec3> = own_words.par_chunks_exact_mut(stride).zip(&still[prim]).map(|(w, p)| {
                let (a, b, k) = (w[at], w[at + 1], w[at + 2]);
                let mut m = Mat4::ZERO;
                for (j, i) in [a & 0xffff, a >> 16, b & 0xffff, b >> 16].into_iter().enumerate() {
                    let q = (k >> (j * 8) & 255) as f32 / 255.0;
                    if q > 0.0 { if let Some(t) = joints.get(i as usize) { m += *t * q; } }
                }
                let sum = m.w_axis.w;
                if sum <= 0.0 { return *p; }
                m *= 1.0 / sum;
                w[2] = turned(w[2], s.flags & TANGENT != 0, &m);
                m.transform_point3(*p)
            }).collect();
            part_of.push(parts.len() as u32);
            parts.push(Part { words: words.len() as u32, pos: pos.len() as u32, ..own(s, x) });
            pos.extend(moved);
            words.to_mut().extend(own_words);
        }
        let plain: &[f32] = bytemuck::cast_slice(&pos);
        let asked = if card.rays == Rays::Cores { B::STORAGE | B::BLAS_INPUT } else { B::STORAGE };
        let held = Held {
            pos: card.upload(bytemuck::cast_slice(plain), asked)?,
            idx: card.upload(bytemuck::cast_slice(&self.idx), asked)?,
            words: card.upload(bytemuck::cast_slice(&words), B::STORAGE)?,
            parts: card.upload(bytemuck::cast_slice(&parts), B::STORAGE)?,
            mats: card.upload(bytemuck::cast_slice(&self.model.materials), B::STORAGE)?,
            mores: card.upload(bytemuck::cast_slice(&self.mores), B::STORAGE)?,
            blas: Vec::new(), part_of, own: None,
        };
        drop(words);
        self.pos = pos;

        let shape_of: Vec<usize> = (0..self.shapes.len()).chain(self.pose.placed.iter().filter(|p| p.joints != u32::MAX).map(|p| p.prim as usize)).collect();
        let mut used = vec![false; parts.len()];
        held.part_of.iter().for_each(|p| used[*p as usize] = true);
        let todo: Vec<usize> = (0..parts.len()).filter(|p| used[*p]).collect();
        let solid = |p: usize| self.opaque_material(parts[p].material);
        if card.rays != Rays::Cores {
            let bodies: Vec<_> = (0..parts.len()).map(|p| {
                let (x, pos, idx) = (&self.shapes[shape_of[p]], parts[p].pos as usize, parts[p].index as usize);
                (pos..pos + x.corners as usize, idx..idx + if used[p] { x.count as usize } else { 0 }, solid(p))
            }).collect();
            // One tree over all is followed faster, but is made again when anything moves, and holds every copy of a shape.
            let held_once: usize = bodies.iter().map(|b| b.1.len()).sum();
            let placed: usize = held.part_of.iter().map(|p| bodies[*p as usize].1.len()).sum();
            self.flat = match card.rays { Rays::Flat => true, Rays::Tree => false, _ => self.still && placed <= held_once.max(3_000_000) * 2 };
            // It is made where the shapes are placed.
            let trees = if self.flat { Trees::default() } else { Trees::of_shapes(&shapes_of(&bodies, &self.pos, &self.idx), self.pose.placed.len(), self.bends)? };
            // Use the very same solid flags as traversal, including alpha masks and glass.
            let opaque = bodies.iter().all(|(_, indices, solid)| indices.is_empty() || *solid);
            let own = Own { opaque, knots: card.list(bytemuck::cast_slice(&trees.knots))?, leaves: card.list(bytemuck::cast_slice(&trees.leaves))?, trees: trees.roots_only(), bodies };
            self.bytes = held.pos.size() + held.idx.size() + held.words.size() + own.bytes();
            return Ok(Held { own: Some(own), ..held });
        }
        let mut blas: Vec<Option<wgpu::Blas>> = vec![None; parts.len()];
        let size = |p: usize| {
            let x = &self.shapes[shape_of[p]];
            let solid = solid(p);
            use wgpu::AccelerationStructureGeometryFlags as G;
            wgpu::BlasTriangleGeometrySizeDescriptor { vertex_format: wgpu::VertexFormat::Float32x3, vertex_count: x.corners, index_format: Some(wgpu::IndexFormat::Uint32), index_count: Some(x.count), flags: if solid { G::OPAQUE } else { G::NO_DUPLICATE_ANY_HIT_INVOCATION } }
        };
        let mut at = 0;
        while at < todo.len() {
            let (from, mut n) = (at, 0);
            while at < todo.len() && (at == from || n < BATCH) { n += self.shapes[shape_of[todo[at]]].count as u64 / 3; at += 1; }
            let sizes: Vec<_> = todo[from..at].iter().map(|p| size(*p)).collect();
            let made: Vec<wgpu::Blas> = sizes.iter().map(|d| card.device.create_blas(&wgpu::CreateBlasDescriptor { label: None, flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE, update_mode: wgpu::AccelerationStructureUpdateMode::Build }, wgpu::BlasGeometrySizeDescriptors::Triangles { descriptors: vec![d.clone()] })).collect();
            card.check()?;
            let entries: Vec<wgpu::BlasBuildEntry> = todo[from..at].iter().zip(&made).zip(&sizes).map(|((p, b), size)| wgpu::BlasBuildEntry { blas: b, geometry: wgpu::BlasGeometries::TriangleGeometries(vec![wgpu::BlasTriangleGeometry {
                size, vertex_buffer: &held.pos, first_vertex: parts[*p].pos, vertex_stride: 12, index_buffer: Some(&held.idx), first_index: Some(parts[*p].index), transform_buffer: None, transform_buffer_offset: None,
            }]) }).collect();
            let mut enc = card.device.create_command_encoder(&Default::default());
            enc.build_acceleration_structures(entries.iter(), std::iter::empty());
            card.queue.submit([enc.finish()]);
            card.wait()?;
            drop(entries);
            for (p, b) in todo[from..at].iter().zip(made) { blas[*p] = Some(b); }
        }
        self.bytes = held.pos.size() + held.idx.size() + held.words.size() + todo.iter().map(|p| self.shapes[shape_of[*p]].count as u64 / 3 * 90).sum::<u64>();
        Ok(Held { blas, ..held })
    }

    fn place(&mut self, card: &Door) -> Res<Ways> {
        let held = self.held.as_mut().unwrap();
        let placed = &self.pose.placed;
        card.tell("shapes sent");
        if let Some(own) = &mut held.own {
            let stands: Vec<Stand> = placed.iter().zip(&held.part_of).map(|(p, part)| Stand { part: *part, rows: bytemuck::cast(p.rows) }).collect();
            let places = if self.flat {
                let (trees, places) = Trees::flat(&shapes_of(&own.bodies, &self.pos, &self.idx), &stands, self.bends)?;
                card.tell("tree made");
                own.knots = card.list(bytemuck::cast_slice(&trees.knots))?;
                own.leaves = card.list(bytemuck::cast_slice(&trees.leaves))?;
                self.bytes = held.pos.size() + held.idx.size() + held.words.size() + own.bytes();
                places
            } else {
                let (top, places) = own.trees.over(&stands)?;
                card.relist(&own.knots, 0, bytemuck::cast_slice(&top));
                places
            };
            let places = card.upload(bytemuck::cast_slice(&places), wgpu::BufferUsages::STORAGE)?;
            return Ok(Ways::Own([&own.knots, &own.leaves].map(|t| t.create_view(&Default::default())), places));
        }
        let mut tlas = card.device.create_tlas(&wgpu::CreateTlasDescriptor { label: None, max_instances: placed.len() as u32, flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE, update_mode: wgpu::AccelerationStructureUpdateMode::Build });
        for (slot, (p, part)) in tlas.get_mut_slice(0..placed.len()).ok_or("too many parts")?.iter_mut().zip(placed.iter().zip(&held.part_of)) {
            let rows: [f32; 12] = bytemuck::cast(p.rows);
            *slot = Some(wgpu::TlasInstance::new(held.blas[*part as usize].as_ref().unwrap(), rows, *part, 0xff));
        }
        let mut enc = card.device.create_command_encoder(&Default::default());
        enc.build_acceleration_structures(std::iter::empty(), [&tlas]);
        card.queue.submit([enc.finish()]);
        card.check()?;
        Ok(Ways::Cores(tlas))
    }

    /// Everything the shader reads of the model.
    fn bound(&mut self, card: &Door, ways: Ways) -> Res<Stage> {
        let (glows, total, note) = self.glowing();
        self.notes.extend(note.filter(|n| !self.notes.contains(n)));
        let glow = card.upload(bytemuck::cast_slice(if glows.is_empty() { &[Glow { a: [0.0; 4], e1: [0.0; 3], material: 0, e2: [0.0; 3], pad: 0.0, uv: [[0.0; 2]; 3], pad2: [0.0; 2] }][..] } else { &glows }), wgpu::BufferUsages::STORAGE)?;
        let lamps = self.lamps.upload(card)?;
        let refs: Vec<&wgpu::TextureView> = self.views.iter().collect();
        let held = self.held.as_ref().unwrap();
        let mut entries = match &ways {
            Ways::Cores(tlas) => vec![bind(0, tlas.as_binding())],
            Ways::Own([knots, leaves], places) => vec![bind(0, wgpu::BindingResource::TextureView(knots)), bind(11, wgpu::BindingResource::TextureView(leaves)), bind(12, places.as_entire_binding())],
        };
        entries.extend([
            bind(1, held.pos.as_entire_binding()), bind(2, held.idx.as_entire_binding()), bind(3, held.words.as_entire_binding()), bind(4, held.parts.as_entire_binding()),
            bind(5, held.mats.as_entire_binding()), bind(6, held.mores.as_entire_binding()), bind(7, wgpu::BindingResource::Sampler(&card.linear)), bind(8, wgpu::BindingResource::TextureViewArray(&refs)), bind(9, glow.as_entire_binding()), bind(10, lamps.as_entire_binding()),
        ]);
        let group = card.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &card.model, entries: &entries });
        drop(entries);
        card.check()?;
        let opaque = held.own.as_ref().is_some_and(|own| own.opaque);
        Ok(Stage { group, opaque, glow_count: glows.len() as u32, glow_total: total, lamp_count: self.lamps.placed.len() as u32, sheen: self.sheen, flat: self.flat, triangles: self.triangles, bytes: self.bytes + self.picture_bytes, notes: self.notes.clone() })
    }

    /// Triangles that give light, in the world, with their share of it all.
    fn glowing(&self) -> (Vec<Glow>, f32, Option<String>) {
        let held = self.held.as_ref().unwrap();
        let light = |m: u32| { let m = &self.model.materials[m as usize]; if m.flags & 256 != 0 { 0.0 } else { m.glow[0] * 0.2126 + m.glow[1] * 0.7152 + m.glow[2] * 0.0722 } };
        let on: Vec<_> = self.pose.placed.iter().zip(&held.part_of).filter(|(p, _)| light(self.model.prims[p.prim as usize].shape.material) > 0.0).collect();
        let many: u32 = on.iter().map(|(p, _)| self.shapes[p.prim as usize].count / 3).sum();
        if many as usize > MOST_GLOWING {
            let note = format!("{many} glowing triangles are too many to aim at; their light is found by chance and may be grainy");
            return (Vec::new(), 0.0, Some(note));
        }
        let (mut out, mut total) = (Vec::new(), 0f64);
        let skinned: std::collections::HashMap<u32, u32> = {
            let mut at = self.shapes.iter().map(|s| s.corners).sum::<u32>();
            self.pose.placed.iter().zip(&held.part_of).filter(|(p, _)| p.joints != u32::MAX).map(|(p, part)| { let from = at; at += self.shapes[p.prim as usize].corners; (*part, from) }).collect()
        };
        for (p, part) in on {
            let (x, s) = (&self.shapes[p.prim as usize], &self.model.prims[p.prim as usize].shape);
            let (from, m) = (skinned.get(part).copied().unwrap_or(x.pos), mat(&p.rows));
            let uv = |i: u32| {
                if s.flags & UV0 == 0 { return [0.0; 2]; }
                let w = self.model.words[(s.base + i * s.stride + 3) as usize];
                [(w & 0xffff) as f32 * s.uv0[2] + s.uv0[0], (w >> 16) as f32 * s.uv0[3] + s.uv0[1]]
            };
            for t in self.idx[x.index as usize..(x.index + x.count) as usize].chunks_exact(3) {
                let [a, b, c] = [t[0], t[1], t[2]].map(|i| m.transform_point3(self.pos[(from + i) as usize]));
                let (e1, e2) = (b - a, c - a);
                let give = e1.cross(e2).length() * 0.5 * light(s.material);
                if give > 0.0 && give.is_finite() {
                    total += give as f64;
                    out.push(Glow { a: [a.x, a.y, a.z, total as f32], e1: e1.into(), material: s.material, e2: e2.into(), pad: 0.0, uv: [uv(t[0]), uv(t[1]), uv(t[2])], pad2: [0.0; 2] });
                }
            }
        }
        for g in &mut out { g.a[3] = (g.a[3] as f64 / total) as f32; }
        if let Some(g) = out.last_mut() { g.a[3] = 1.0; }
        (out, total as f32, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Quat;

    /// A stationary white panel. A point and a spot share a moving, meshless parent.
    fn lamp_rig() -> Vec<u8> {
        lit_panel(serde_json::json!({"doubleSided":true,"pbrMetallicRoughness":{"metallicFactor":0,"roughnessFactor":1}}))
    }

    fn lit_panel(material: Value) -> Vec<u8> {
        let data: [f32; 46] = [
            -2., -1., 0., 2., -1., 0., 2., 1., 0., -2., -1., 0., 2., 1., 0., -2., 1., 0.,
            0., 1.,
            -1., 0., 0., 1., 0., 0.,
            0., 0., 0., 1., 0., 0.70710677, 0., 0.70710677,
            0., 0.5, 1.,
            1., 1., 1., 0., 0., 0., 1., 1., 1.,
        ];
        let bin: Vec<_> = data.into_iter().flat_map(f32::to_le_bytes).collect();
        let mut text = serde_json::json!({
            "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0,1,4]}, {"nodes":[5]}],
            "nodes":[
                {"mesh":0},
                {"name":"carrier","translation":[-1,0,0],"children":[2,3]},
                {"name":"point","translation":[0,0,0.5],"extensions":{"KHR_lights_punctual":{"light":0}}},
                {"name":"spot","translation":[0,1,0.5],"extensions":{"KHR_lights_punctual":{"light":1}}},
                {"extensions":{"KHR_lights_punctual":{"light":2}}},
                {"extensions":{"KHR_lights_punctual":{"light":0}}}
            ],
            "extensionsUsed":["KHR_lights_punctual"],
            "extensions":{"KHR_lights_punctual":{"lights":[
                {"type":"point","color":[1,0.25,0.125],"intensity":6830},
                {"type":"spot","color":[0.125,0.25,1],"intensity":683,"spot":{"outerConeAngle":0.7,"innerConeAngle":0.1}},
                {"type":"directional"}
            ]}},
            "buffers":[{"byteLength":bin.len()}],
            "bufferViews":[
                {"buffer":0,"byteLength":72},{"buffer":0,"byteOffset":72,"byteLength":8},
                {"buffer":0,"byteOffset":80,"byteLength":24},{"buffer":0,"byteOffset":104,"byteLength":32},
                {"buffer":0,"byteOffset":136,"byteLength":12},{"buffer":0,"byteOffset":148,"byteLength":36}
            ],
            "accessors":[
                {"bufferView":0,"componentType":5126,"count":6,"type":"VEC3","min":[-2,-1,0],"max":[2,1,0]},
                {"bufferView":1,"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[1]},
                {"bufferView":2,"componentType":5126,"count":2,"type":"VEC3"},
                {"bufferView":3,"componentType":5126,"count":2,"type":"VEC4"},
                {"bufferView":4,"componentType":5126,"count":3,"type":"SCALAR","min":[0],"max":[1]},
                {"bufferView":5,"componentType":5126,"count":3,"type":"VEC3"}
            ],
            "meshes":[{"primitives":[{"attributes":{"POSITION":0},"material":0}]}],
            "materials":[material],
            "animations":[
                {"name":"move","channels":[{"sampler":0,"target":{"node":1,"path":"translation"}},{"sampler":1,"target":{"node":3,"path":"rotation"}}],
                 "samplers":[{"input":1,"output":2},{"input":1,"output":3}]},
                {"name":"blink","channels":[{"sampler":0,"target":{"node":1,"path":"scale"}}],
                 "samplers":[{"input":4,"output":5,"interpolation":"STEP"}]}
            ]
        }).to_string().into_bytes();
        while text.len() % 4 != 0 { text.push(b' '); }
        let mut out = Vec::new();
        for w in [0x4654_6c67, 2, (28 + text.len() + bin.len()) as u32, text.len() as u32, 0x4e4f_534a] { out.extend(w.to_le_bytes()); }
        out.extend(text);
        for w in [bin.len() as u32, 0x004e_4942] { out.extend(w.to_le_bytes()); }
        out.extend(bin);
        out
    }

    #[test]
    fn alpha_tests_blending_and_glass_keep_the_general_ray_program() {
        use serde_json::json;
        for (material, opaque) in [
            (json!({}), true),
            (json!({"emissiveFactor":[1,1,1]}), true),
            (json!({"alphaMode":"MASK","alphaCutoff":0.5}), false),
            (json!({"alphaMode":"BLEND"}), false),
            (json!({"extensions":{"KHR_materials_transmission":{"transmissionFactor":0.75}}}), false),
        ] {
            let limits = Limits { texture_pixels: 1024, texture_bytes: 64 << 20, model_bytes: u64::MAX };
            let scene = Scene::read(lit_panel(material), Path::new(""), limits, Glass::File).unwrap();
            assert_eq!(scene.opaque_material(scene.model.prims[0].shape.material), opaque);
        }
    }

    #[test]
    fn film_lamps_follow_the_pose_without_rescaling_light() {
        let limits = Limits { texture_pixels: 1024, texture_bytes: 64 << 20, model_bytes: u64::MAX };
        for scale in [1.0, std::f32::consts::PI / 1000.0 * 6.0] {
            let mut scene = Scene::read(lamp_rig(), Path::new(""), limits, Glass::Auto).unwrap();
            assert!(!scene.bends && scene.notes.iter().any(|n| n.contains("--sun")));
            scene.scale_lamps(scale);
            for t in [0.0, 0.5, 1.0, 0.0] {
                scene.at(Some((0, t))).unwrap();
                assert_eq!(scene.lamps.placed.len(), 2);
                let point = scene.lamps.placed.iter().find(|l| l.spot == 0).unwrap();
                let spot = scene.lamps.placed.iter().find(|l| l.spot == 1).unwrap();
                assert_eq!(point.pos, [2.0 * t - 1.0, 0.0, 0.5]);
                assert_eq!(spot.pos, [2.0 * t - 1.0, 1.0, 0.5]);
                let direction = Quat::from_rotation_y(t * std::f32::consts::FRAC_PI_2) * Vec3::NEG_Z;
                assert!((Vec3::from(spot.dir) - direction).length() < 1e-5);
                assert_eq!(point.color, [10.0 * scale, 2.5 * scale, 1.25 * scale]);
                assert_eq!(spot.color, [0.125 * scale, 0.25 * scale, scale]);
            }
            scene.at(Some((1, 0.5))).unwrap();
            assert!(scene.lamps.placed.is_empty());
            scene.at(Some((1, 1.0))).unwrap();
            assert_eq!(scene.lamps.placed.len(), 2);
            scene.at(None).unwrap();
            assert!(scene.lamps.placed.iter().all(|l| l.pos[0] == -1.0 && l.dir == [0., 0., -1.]));
        }
    }

    #[test]
    #[ignore = "needs Vulkan, set REZE_TEST_SOFTWARE_VULKAN=1 for a CPU driver"]
    fn film_lamps_move_between_frames_of_one_rigid_scene() {
        let dir = std::env::temp_dir().join(format!("reze-film-lamps-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let (file, out) = (dir.join("rig.glb"), dir.join("light.png"));
        std::fs::write(&file, lamp_rig()).unwrap();
        let mut args: Vec<String> = "--env studio --ev -10 --camera 0:0 --ground none --size 160x80 --tone plain --bloom 0 --vignette 0 --fstop 0 --samples 32 --no-clean --draft --clip move --frames 2 --fps 1 --shutter 0".split_whitespace().map(String::from).collect();
        if std::env::var("REZE_TEST_SOFTWARE_VULKAN").as_deref() == Ok("1") {
            args.extend(["--card".into(), "software".into()]);
        }
        args.extend(["--out".into(), out.to_string_lossy().into_owned(), file.to_string_lossy().into_owned()]);
        assert_eq!(crate::cmd_film(&args, |_| Err("no script here".into())), 0);
        for (frame, near, far) in [(1, 46, 114), (2, 114, 46)] {
            let image = image::open(dir.join(format!("light_{frame:04}.png"))).unwrap().to_rgb8();
            let red = |x: u32| (36..44).map(|y| image.get_pixel(x, y)[0] as u32).sum::<u32>();
            assert!(red(near) > red(far) + 8 * 20, "frame {frame}: {} vs {}", red(near), red(far));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_turned_corner_keeps_its_tangent_square() {
        let m = Mat4::from_rotation_x(0.7) * Mat4::from_rotation_z(-1.1);
        let q = |v: f32| ((v * 0.5 + 0.5) * 4095.0 + 0.5) as u32;
        let p = fold(Vec3::new(0.3, -0.5, 0.8).normalize());
        let w = q(p.x) | q(p.y) << 12 | 37 << 24 | 1 << 31;
        let read = |w: u32| {
            let n = unfold(Vec2::new((w & 4095) as f32, (w >> 12 & 4095) as f32) / 4095.0 * 2.0 - 1.0);
            let (a, b) = beside(n);
            let (s, c) = ((w >> 24 & 127) as f32 / 128.0 * std::f32::consts::TAU).sin_cos();
            (n, a * c + b * s)
        };
        let ((n, t), (n2, t2)) = (read(w), read(turned(w, true, &m)));
        assert!((m.transform_vector3(n) - n2).length() < 2e-3);
        assert!((m.transform_vector3(t) - t2).length() < 0.03);
        assert!(turned(w, true, &m) >> 31 == 1);
        assert_eq!(turned(w, true, &Mat4::IDENTITY), w);
    }

    /// A 3 by 1 m sheet whose coordinates run 0 to 3 along `axis`. Both pictures are dark in the first half and full in the
    /// second: red as base color, blue as glow. `samplers` are theirs, in that order.
    fn sheet(axis: usize, samplers: [Value; 2]) -> Vec<u8> {
        let mut picture = Vec::new();
        let texels: Vec<u8> = (0..64 * 64).flat_map(|i| { let on = [i % 64, i / 64][axis] >= 32; [if on { 255 } else { 0 }; 3] }).collect();
        let mut e = png::Encoder::new(&mut picture, 64, 64);
        e.set_color(png::ColorType::Rgb);
        e.write_header().unwrap().write_image_data(&texels).unwrap();
        let corners = [[0.0f32, 0.0], [3.0, 0.0], [3.0, 1.0], [0.0, 1.0]];
        let mut bin: Vec<u8> = corners.iter().flat_map(|c| [c[0], c[1], 0.0]).chain((0..4).flat_map(|_| [0.0, 0.0, 1.0]))
            .chain(corners.iter().flat_map(|c| if axis == 0 { [c[0], 0.5] } else { [0.5, c[0]] })).flat_map(f32::to_le_bytes).collect();
        bin.extend([0u16, 1, 2, 0, 2, 3].iter().flat_map(|i| i.to_le_bytes()));
        let at = bin.len();
        bin.extend(&picture);
        while bin.len() % 4 != 0 { bin.push(0); }
        let mut text = serde_json::json!({
            "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0, "name": "8,9,10,1"}], "buffers": [{"byteLength": bin.len()}],
            "bufferViews": [{"buffer": 0, "byteLength": 48}, {"buffer": 0, "byteOffset": 48, "byteLength": 48}, {"buffer": 0, "byteOffset": 96, "byteLength": 32}, {"buffer": 0, "byteOffset": 128, "byteLength": 12}, {"buffer": 0, "byteOffset": at, "byteLength": picture.len()}],
            "accessors": [{"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [0, 0, 0], "max": [3, 1, 0]}, {"bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3"}, {"bufferView": 2, "componentType": 5126, "count": 4, "type": "VEC2"}, {"bufferView": 3, "componentType": 5123, "count": 6, "type": "SCALAR"}],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2}, "indices": 3, "material": 0}]}],
            "images": [{"bufferView": 4, "mimeType": "image/png"}], "samplers": samplers, "textures": [{"source": 0, "sampler": 0}, {"source": 0, "sampler": 1}],
            "materials": [{"name": "sheet", "emissiveFactor": [0, 0, 1], "emissiveTexture": {"index": 1}, "pbrMetallicRoughness": {"baseColorFactor": [1, 0, 0, 1], "metallicFactor": 0, "roughnessFactor": 1, "baseColorTexture": {"index": 0}}}]
        }).to_string().into_bytes();
        while text.len() % 4 != 0 { text.push(b' '); }
        let mut out = Vec::new();
        for w in [0x4654_6c67, 2, (28 + text.len() + bin.len()) as u32, text.len() as u32, 0x4e4f_534a] { out.extend(w.to_le_bytes()); }
        out.extend(text);
        for w in [bin.len() as u32, 0x004e_4942] { out.extend(w.to_le_bytes()); }
        out.extend(bin);
        out
    }

    fn read(axis: usize, samplers: [Value; 2]) -> Scene {
        Scene::read(sheet(axis, samplers), Path::new(""), Limits { texture_pixels: 4096, texture_bytes: 1 << 28, model_bytes: u64::MAX }, Glass::Auto).unwrap()
    }

    #[test]
    fn film_frames_the_region_sent_for_an_mcp_material_closeup() {
        let mut s = read(0, [serde_json::json!({}), serde_json::json!({})]);
        s.at(None).unwrap();
        // A material has no node of its own. MCP sends the measured center and radius.
        let center = Vec3::new(2.5, 0.25, 0.0);
        let radius = 0.125_f32;
        let [x, y, z] = center.to_array();
        let zoom = format!("{x},{y},{z},{radius}");
        let expected = Bounds { lo: center - radius, hi: center + radius };
        assert_eq!(crate::points(&s, &Some(zoom)).unwrap(), expected.corners().to_vec());
        assert_eq!(crate::points(&s, &None).unwrap(), s.bounds.corners().to_vec());
        // The sheet's exact node name wins over an equally valid region far away.
        assert_eq!(crate::points(&s, &Some("8,9,10,1".into())).unwrap(), s.bounds.corners().to_vec());
        for bad in ["missing part", "1,2,3", "1,2,3,NaN", "1,2,3,4,5"] {
            assert!(crate::points(&s, &Some(bad.into())).is_err(), "{bad}");
        }
    }

    #[test]
    fn two_pictures_of_a_material_wrap_each_their_own_way() {
        let s = read(0, [serde_json::json!({"wrapS": 33648, "wrapT": 33071}), serde_json::json!({"wrapS": 33071, "wrapT": 10497})]);
        let of = |k: u32| s.mores[0].wrap >> (k * 4) & 15;
        assert_eq!(of(0), 2, "base color: mirror across, clamp up");
        assert_eq!(of(4), 1 << 2, "glow: clamp across, repeat up");
        assert_eq!(of(7), 5, "no picture: repeat");
        assert!(!s.notes.iter().any(|n| n.contains("filters")), "{:?}", s.notes);
    }

    #[test]
    fn filters_the_film_cannot_follow_are_named() {
        let s = read(0, [serde_json::json!({"magFilter": 9728, "minFilter": 9985}), serde_json::json!({"magFilter": 9729, "minFilter": 9728})]);
        let note = s.notes.iter().find(|n| n.contains("filters")).expect("a note");
        assert!(note.contains("base color of 'sheet' (nearest when enlarged, nearest smaller copy)"), "{note}");
        assert!(note.contains("glow of 'sheet' (nearest when shrunk, no smaller copies)"), "{note}");
    }

    /// Whole path to the picture, with a mirrored base color and a clamped glow, along each axis.
    #[test]
    #[ignore = "needs Vulkan, set REZE_TEST_SOFTWARE_VULKAN=1 for a CPU driver"]
    fn a_card_draws_mirror_and_clamp_on_one_material() {
        for axis in 0..2 {
            let key = ["wrapS", "wrapT"][axis];
            let dir = std::env::temp_dir().join(format!("reze-film-wrap-{}-{axis}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let (glb, out) = (dir.join("sheet.glb"), dir.join("sheet.png"));
            std::fs::write(&glb, sheet(axis, [serde_json::json!({key: 33648}), serde_json::json!({key: 33071})])).unwrap();
            let mut args: Vec<String> = "--env studio --camera 0:0 --size 384x128 --ground none --tone plain --bloom 0 --vignette 0 --fstop 0 --samples 64 --no-clean --draft".split(' ').map(String::from).collect();
            if std::env::var("REZE_TEST_SOFTWARE_VULKAN").as_deref() == Ok("1") {
                args.extend(["--card".into(), "software".into()]);
            }
            args.extend(["--out".into(), out.to_string_lossy().into_owned(), glb.to_string_lossy().into_owned()]);
            assert_eq!(crate::cmd_film(&args, |_| Err("no script here".into())), 0);
            let px = image::open(&out).unwrap().to_rgb8();
            let sixth = |i: u32| *px.get_pixel((384.0 * (0.5 + ((i as f32 + 0.5) / 6.0 - 0.5) * 0.86)) as u32, 64);
            let all: Vec<_> = (0..6).map(sixth).collect();
            let lit = |c: usize| { let top = all.iter().map(|p| p.0[c]).max().unwrap(); all.iter().map(|p| p.0[c] as u32 * 2 > top as u32).collect::<Vec<_>>() };
            assert_eq!(lit(0), [false, true, true, false, false, true], "{key} mirrored base color: {all:?}");
            assert_eq!(lit(2), [false, true, true, true, true, true], "{key} clamped glow: {all:?}");
            std::fs::remove_file(&glb).unwrap();
            std::fs::remove_file(&out).unwrap();
            std::fs::remove_dir(&dir).unwrap();
        }
    }

    #[test]
    fn rows_read_back_as_the_same_matrix() {
        let m = Mat4::from_scale_rotation_translation(Vec3::new(1.0, 2.0, 3.0), Quat::from_rotation_y(0.4), Vec3::new(4.0, 5.0, 6.0));
        assert!(mat(&reze_view::model::rows(&m)).abs_diff_eq(m, 1e-6));
    }
}
