//! Local edits: choose faces, edges or points by rule, then change only those.
//! The shape is turned into true polygons once, edited by all steps, and cut into triangles last.

mod bevel;
mod bvh;
mod cut;
mod fix;
mod more;
mod pick;
mod pick_more;
mod poly;
mod projection;
mod shape;
mod smooth;
mod sweep;
mod tags;

use glam::{DQuat, DVec3};
use poly::{Edge, Mesh};
use reze_ops::edit::{Act, EditStep, OnlyLook, PAINT_BITS};
use reze_types::{MeshData, RezeError, RezeResult};
use std::collections::BTreeSet;

/// No edit may make more faces than this.
const MAX_FACES: usize = 2_000_000;

fn bad(m: impl Into<String>) -> RezeError {
    RezeError::invalid(m.into())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    None,
    Faces,
    Edges,
    Points,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Edges => "edge",
            Kind::Points => "point",
            _ => "face",
        }
    }
    fn many(self) -> &'static str {
        match self {
            Kind::Edges => "edges",
            Kind::Points => "points",
            _ => "faces",
        }
    }
}

#[derive(Clone)]
pub struct State {
    mesh: Mesh,
    kind: Kind,
    /// The chosen edges are only what `knife` left on a shape of which nothing was chosen.
    knifed: bool,
    edges: BTreeSet<Edge>,
    points: BTreeSet<u32>,
    crease: f64,
}

impl State {
    fn clear(&mut self) {
        self.kind = Kind::None;
        self.knifed = false;
        self.edges.clear();
        self.points.clear();
        self.mesh.f.iter_mut().for_each(|f| f.sel = false);
    }

    fn need(&self, k: Kind) -> RezeResult<()> {
        if self.kind == k {
            return Ok(());
        }
        let now = match self.kind {
            Kind::None => "nothing is chosen".to_string(),
            o => format!("{} are chosen", o.many()),
        };
        Err(bad(format!("this works on {k}, but {now}; write |> {k}(...) before it", k = k.many())))
    }

    /// Ids of the chosen faces.
    fn chosen(&self) -> RezeResult<Vec<usize>> {
        self.need(Kind::Faces)?;
        Ok((0..self.mesh.f.len()).filter(|&i| self.mesh.f[i].sel).collect())
    }

    /// Points of whatever is chosen.
    fn chosen_points(&self) -> RezeResult<BTreeSet<u32>> {
        Ok(match self.kind {
            Kind::None => return Err(bad("nothing is chosen; write |> faces(...), edges(...) or points(...) before it")),
            Kind::Faces => self.mesh.f.iter().filter(|f| f.sel).flat_map(|f| f.corners().map(|c| c.0)).collect(),
            Kind::Edges => self.edges.iter().flat_map(|e| [e.0, e.1]).collect(),
            Kind::Points => self.points.clone(),
        })
    }

    /// Selects exactly the faces the step made.
    fn choose_made(&mut self) {
        self.clear();
        self.kind = Kind::Faces;
        self.mesh.f.iter_mut().for_each(|f| f.sel = f.made);
    }

    fn choose_edges(&mut self, e: impl IntoIterator<Item = Edge>) {
        self.clear();
        self.kind = Kind::Edges;
        self.edges.extend(e);
    }

    fn run(&mut self, act: &Act) -> RezeResult<()> {
        let v3 = DVec3::from_array;
        match act {
            Act::Faces(p) => return self.choose(p, Kind::Faces),
            Act::Edges(p) => return self.choose(p, Kind::Edges),
            Act::Points(p) => return self.choose(p, Kind::Points),
            Act::Mark { bit, .. } => {
                let mask = pick::mark_mask(*bit)?;
                for i in self.chosen()? {
                    self.mesh.f[i].slot |= mask;
                }
                return Ok(());
            }
            Act::Paint(k) => {
                check_look(*k)?;
                for i in self.chosen()? {
                    let s = &mut self.mesh.f[i].slot;
                    *s = *s & !PAINT_BITS | k;
                }
                return Ok(());
            }
            Act::Texture { paint, per_meter } => {
                check_look(*paint)?;
                for i in self.chosen()? {
                    self.box_uv(i, *per_meter);
                    let s = &mut self.mesh.f[i].slot;
                    *s = *s & !PAINT_BITS | paint;
                }
                return Ok(());
            }
            _ => {}
        }
        let faces: Vec<bool> = self.mesh.f.iter().map(|f| f.made).collect();
        self.mesh.f.iter_mut().for_each(|f| (f.made, f.dirty) = (false, false));
        match act {
            Act::Push(d) => self.push(*d)?,
            Act::Inset { width, each } => self.inset(*width, *each)?,
            Act::Extrude { by, taper, each } => self.extrude(shape::Way::Out(*by), *taper, *each)?,
            Act::ExtrudeTo { by, taper } => self.extrude(shape::Way::To(v3(*by)), *taper, false)?,
            Act::Bevel { width, steps } => self.bevel(*width, *steps)?,
            Act::Bridge => self.bridge()?,
            Act::CutPlane { at, normal } => self.cut_plane(v3(*at), v3(*normal))?,
            Act::Stamp { outline } => {
                let o: Vec<DVec3> = outline.iter().map(|p| v3(*p)).collect();
                self.stamp(cut::Outline::Points(o))?
            }
            Act::StampRect { at, size, corner, count, step } => self.stamp(cut::Outline::Rects {
                at: v3(*at),
                size: *size,
                corner: *corner,
                count: *count,
                step: *step,
            })?,
            Act::StampCircle { at, r, sides } => {
                self.stamp(cut::Outline::Circle { at: v3(*at), r: *r, sides: *sides })?
            }
            Act::KnifePath { points } => self.stamp(cut::Outline::Path(points.iter().map(|p| v3(*p)).collect()))?,
            Act::LoopCut(at) => self.loop_cut(*at)?,
            Act::Divide(size) => self.divide(*size)?,
            Act::Dissolve => self.dissolve()?,
            Act::Delete => self.delete()?,
            Act::Only { thickness } => self.only(*thickness)?,
            Act::Fill => self.fill()?,
            Act::Move { by, soft } => {
                let by = v3(*by);
                self.reshape(*soft, |_, p, w| p + by * w)?
            }
            Act::Scale { by, soft } => {
                let by = v3(*by);
                self.reshape(*soft, |c, p, w| c + (p - c) * (DVec3::ONE + (by - 1.0) * w))?
            }
            Act::Turn { axis, angle, soft } => {
                let axis = v3(*axis).try_normalize().ok_or_else(|| bad("the turning axis has no length"))?;
                let a = angle.to_radians();
                self.reshape(*soft, |c, p, w| c + DQuat::from_axis_angle(axis, a * w) * (p - c))?
            }
            Act::Flatten { dir, at } => self.flatten(dir.map(v3), *at)?,
            Act::Weld(d) => self.weld(*d)?,
            Act::CloseHoles { longest } => self.close_holes(*longest)?,
            Act::RemoveInner => self.remove_inner()?,
            Act::FixFacing => self.fix_facing()?,
            Act::DropSlivers => self.drop_slivers()?,
            Act::Crease(s) => self.crease_edges(*s)?,
            Act::Subdivide(n) => self.subdivide(*n)?,
            Act::Symmetrize { dir, at } => self.symmetrize(v3(*dir), *at)?,
            Act::Spin { at, axis, angle, steps, rise } => self.spin(v3(*at), v3(*axis), *angle, *steps, *rise)?,
            Act::ExtrudeAlong { points, end } => self.extrude_along(points, *end)?,
            Act::Round { radius } => self.round(*radius)?,
            Act::Poke(h) => self.poke(*h)?,
            Act::Collapse => self.collapse()?,
            Act::Smooth { strength, times } => self.smooth(*strength, *times)?,
            _ => {}
        }
        self.mesh.f.retain(|f| !f.rings.is_empty());
        if self.mesh.f.len() > MAX_FACES {
            return Err(bad(format!("this makes more than {MAX_FACES} faces; use larger steps")));
        }
        self.mesh.refresh_all();
        if matches!(act, Act::Push(_) | Act::Move { .. } | Act::Scale { .. } | Act::Turn { .. } | Act::Flatten { .. })
            && faces.len() == self.mesh.f.len()
        {
            self.mesh.f.iter_mut().zip(faces).for_each(|(f, m)| f.made = m);
        }
        if let Some(i) = self.mesh.broken() {
            let c = self.mesh.center(&self.mesh.f[i]);
            return Err(bad(format!(
                "this makes the outline of the face near ({:.3}, {:.3}, {:.3}) m cross itself; use a smaller distance, or keep the parts further apart",
                c.x, c.y, c.z
            )));
        }
        Ok(())
    }

    /// The largest value below `from` that works, for messages.
    fn widest(&self, from: f64, works: impl Fn(&mut State, f64) -> bool) -> String {
        if self.mesh.f.len() > 3000 {
            return String::new();
        }
        let (mut lo, mut hi) = (0.0, from);
        for _ in 0..14 {
            let mid = (lo + hi) / 2.0;
            if works(&mut self.clone(), mid) { lo = mid } else { hi = mid }
        }
        if lo > 0.0 { format!("; up to about {:.4} m fits", lo * 0.999) } else { String::new() }
    }
}

fn step_name(a: &Act) -> &'static str {
    match a {
        Act::Faces(_) => "faces",
        Act::Edges(_) => "edges",
        Act::Points(_) => "points",
        Act::Mark { .. } => "mark",
        Act::Push(_) => "push",
        Act::Inset { each: false, .. } => "inset",
        Act::Inset { .. } => "inset_each",
        Act::Extrude { each: false, .. } => "extrude",
        Act::Extrude { .. } => "extrude_each",
        Act::ExtrudeTo { .. } => "extrude_to",
        Act::Bevel { .. } => "bevel_edges",
        Act::Bridge => "bridge",
        Act::CutPlane { .. } => "knife",
        Act::Stamp { .. } => "stamp",
        Act::StampRect { .. } => "stamp_rect",
        Act::StampCircle { .. } => "stamp_circle",
        Act::LoopCut(_) => "loop_cut",
        Act::Divide(_) => "divide",
        Act::Dissolve => "dissolve",
        Act::Delete => "delete",
        Act::Only { .. } => "only",
        Act::Fill => "fill",
        Act::Move { .. } => "move_sel",
        Act::Scale { .. } => "scale_sel",
        Act::Turn { .. } => "turn_sel",
        Act::Flatten { .. } => "flatten",
        Act::Paint(_) => "paint_sel",
        Act::Texture { .. } => "texture_sel",
        Act::Weld(_) => "weld",
        Act::CloseHoles { .. } => "close_holes",
        Act::RemoveInner => "remove_inner",
        Act::FixFacing => "fix_facing",
        Act::DropSlivers => "drop_slivers",
        Act::KnifePath { .. } => "knife_path",
        Act::Crease(_) => "crease_edges",
        Act::Subdivide(_) => "subdivide",
        Act::Symmetrize { .. } => "symmetrize",
        Act::Spin { .. } => "spin_sel",
        Act::ExtrudeAlong { .. } => "extrude_along",
        Act::Round { .. } => "round_sel",
        Act::Poke(_) => "poke",
        Act::Collapse => "collapse",
        Act::Smooth { .. } => "smooth_sel",
    }
}

// Reject invalid look writes before they can set the high bits reserved for marks.
fn check_look(id: u16) -> RezeResult<()> {
    if id > PAINT_BITS {
        return Err(bad(format!("look number {id} is outside 0..={PAINT_BITS}")));
    }
    Ok(())
}

/// Selectors, marks, paint and box projections retain the source triangles
/// of a skinned mesh or one with authored tangents. UV seams can split a
/// vertex into two samples with the same binding. All bound sources must
/// use the same joint palette. Apply geometry edits before binding.
pub fn apply(of: &[(MeshData, Option<u16>)], steps: &[EditStep], only: Option<&OnlyLook>) -> RezeResult<MeshData> {
    for (i, (m, paint)) in of.iter().enumerate() {
        if let Some(id) = *paint {
            check_look(id).map_err(|e| bad(format!("edit source {}: {}", i + 1, e.message)))?;
        }
        m.validate_uv1()?;
        if !m.colors.is_empty() {
            if m.colors.len() != m.positions.len() {
                return Err(bad(format!("edit: colors len {} != positions len {}", m.colors.len(), m.positions.len())));
            }
            let valid = |c: &[f32; 4]| c.iter().fold(true, |ok, x| ok & (0.0..=1.0).contains(x));
            if let Some(i) = m.colors.iter().position(|c| !valid(c)) {
                return Err(bad(format!("edit: invalid vertex color at vertex {i}")));
            }
        }
    }
    let uv1=of.iter().any(|(m,_)|!m.uvs1.is_empty());
    if uv1 {
        if of.iter().any(|(m,_)|!m.positions.is_empty()&&m.uvs1.is_empty()){return Err(bad("edit: mixed TEXCOORD_1 presence; operation refused"))}
        for s in steps {
            // These actions retain existing triangle corner mappings or split
            // them linearly. All others can create/remap surfaces with no
            // imported UV1 mapping; refuse before mutation.
            if !matches!(s.act,Act::Faces(_)|Act::Edges(_)|Act::Points(_)|Act::Mark{..}|Act::Paint(_)|Act::Texture{..}|Act::Move{..}|Act::Scale{..}|Act::Turn{..}|Act::Flatten{..}|Act::CutPlane{..}|Act::Delete|Act::FixFacing) {
                return Err(bad(format!("{}: cannot preserve TEXCOORD_1 (uvs1); operation refused",step_name(&s.act))));
            }
        }
    }
    if let (Some(o), [], [(m, paint)]) = (only, steps, of) {
        return keep_look(m, o, *paint);
    }
    // Preserve the triangles on which imported skin and tangents interpolate.
    let tagging = steps.iter().all(|s| matches!(s.act,
        Act::Faces(_) | Act::Edges(_) | Act::Points(_) | Act::Mark { .. } | Act::Paint(_) | Act::Texture { .. }
    ));
    let bound = of.iter().any(|(m, _)| !m.joints.is_empty() || !m.weights.is_empty() || !m.tangents.is_empty());
    if bound && steps.is_empty() {
        // No selector needs polygons. Even a narrow source triangle must
        // survive an empty edit or a source-wide paint override.
        let mut slots = Vec::new();
        for (m, paint) in of {
            slots.extend((0..m.indices.len()).map(|i| {
                let s = m.mat_slots.get(i).copied().unwrap_or(0);
                paint.map_or(s, |id| s & !PAINT_BITS | id)
            }));
        }
        if slots.is_empty() {
            return Err(bad("the shape to edit is empty"));
        }
        return tags::original(of, slots, only);
    }
    let mut owners = (tagging && bound).then(Vec::new);
    let mut st = State {
        mesh: Mesh::from_mesh(of, owners.as_mut())?,
        kind: Kind::None,
        knifed: false,
        edges: BTreeSet::new(),
        points: BTreeSet::new(),
        crease: 38.0,
    };
    if st.mesh.f.is_empty() {
        return Err(bad("the shape to edit is empty"));
    }
    if st.mesh.v.iter().any(|p| !p.is_finite()) {
        return Err(bad("the shape to edit has points that are not numbers"));
    }
    let mut charts = projection::Charts::default();
    let closed = st.mesh.is_closed();
    let opens = |a: &Act| matches!(a, Act::Delete | Act::Only { .. } | Act::RemoveInner);
    for s in steps {
        st.run(&s.act).map_err(|e| {
            let text = e.message.clone();
            let line = match &s.file {
                _ if s.line == 0 => String::new(),
                Some(file) => format!("line {} of {file}: ", s.line),
                None => format!("line {}: ", s.line),
            };
            bad(format!("{line}{}: {text}", step_name(&s.act)))
        })?;
        if owners.is_some() {
            if let Act::Texture { per_meter, .. } = &s.act {
                charts.record(&st.mesh, *per_meter);
            }
        }
    }
    if st.mesh.f.is_empty() {
        return Err(bad("the edit removed every face"));
    }
    if let Some(owners) = owners {
        let slots = owners.iter().map(|&i| st.mesh.f[i].slot).collect();
        drop(st);
        if charts.is_empty() {
            return tags::original(of, slots, only);
        }
        let mut out = tags::original(of, slots, None)?;
        charts.apply(&mut out, &owners)?;
        return match only {
            Some(o) => keep_look(&out, o, None),
            None => Ok(out),
        };
    }
    if closed && !steps.iter().any(|s| opens(&s.act)) && !st.mesh.is_closed() {
        return Err(bad("the edit left a gap in a closed shape; add |> weld(0.1mm) before the first choice"));
    }
    let mut m = st.mesh.to_mesh(st.crease)?;
    // Steps and source overrides can change which faces carry a look.
    // Filter the finished triangles, after their normals are computed.
    if let Some(o) = only {
        return keep_look(&m, o, None);
    }
    m.closed = st.mesh.is_closed();
    Ok(m)
}

/// The part of a finished mesh with one look, normals and texture untouched.
fn keep_look(m: &MeshData, o: &OnlyLook, paint: Option<u16>) -> RezeResult<MeshData> {
    // Only the low six bits select a look. Keep the original marks in the output.
    let mut keep = [o.paint.is_none(); PAINT_BITS as usize + 1];
    if let Some(id) = o.paint {
        if id <= PAINT_BITS {
            keep[id as usize] = true;
        }
    } else {
        for &id in &o.others {
            if id <= PAINT_BITS {
                keep[id as usize] = false;
            }
        }
    }
    // Missing slots are look zero. Count only slots that have a triangle.
    let n = m.indices.len();
    let slots = &m.mat_slots[..n.min(m.mat_slots.len())];
    let mine = |s: u16| keep[(s & PAINT_BITS) as usize];
    let count = if let Some(id) = paint {
        if mine(id) { n } else { 0 }
    } else {
        let explicit = if let Some(id) = o.paint {
            slots.iter().filter(|&&s| s & PAINT_BITS == id).count()
        } else {
            slots.iter().filter(|&&s| mine(s)).count()
        };
        explicit + if keep[0] { n - slots.len() } else { 0 }
    };
    if count == 0 {
        return Err(bad(
            "no face has one of the painted looks any more: a later step covered or cut away all faces with it; drop that paint_sel, or do it last",
        ));
    }

    // Record first use once, then gather each stream in the same order, at its exact size.
    let mut out = MeshData {
        indices: Vec::with_capacity(count),
        mat_slots: Vec::with_capacity(count),
        ..Default::default()
    };
    // Prefer direct indexing, except when even three unique corners per face
    // would touch at most 1/64 of the input. A tiny decal then needs only its own map.
    let corners = count * 3;
    let sparse = corners <= m.positions.len() / 64;
    let mut at = if sparse { Vec::new() } else { vec![u32::MAX; m.positions.len()] };
    let mut few = sparse.then(std::collections::HashMap::new);
    let mut order = Vec::with_capacity(m.positions.len().min(corners));
    let explicit = slots.iter().copied().enumerate().filter(|&(_, s)| count == n || mine(s));
    let missing = if count == n || keep[0] { slots.len()..n } else { n..n };
    for (i, s) in explicit.chain(missing.map(|i| (i, 0))) {
        let mut tri = m.indices[i];
        for v in &mut tri {
            let p = if let Some(p) = at.get_mut(*v as usize) {
                p
            } else {
                match &mut few {
                    Some(map) if (*v as usize) < m.positions.len() => map.entry(*v).or_insert(u32::MAX),
                    _ => return Err(bad(format!(
                        "edit: triangle {i} references vertex {v}, but the mesh has {} positions",
                        m.positions.len()
                    ))),
                }
            };
            if *p == u32::MAX {
                *p = order.len() as u32;
                order.push(*v);
            }
            *v = *p;
        }
        out.indices.push(tri);
        out.mat_slots.push(s);
    }
    drop((at, few));
    if let Some(id) = paint {
        for s in &mut out.mat_slots {
            *s = *s & !PAINT_BITS | id;
        }
    }
    let source = || order.iter().map(|&v| v as usize);
    out.positions = source().map(|v| m.positions[v]).collect();
    out.normals = source().map(|v| m.normals.get(v).copied().unwrap_or([0.0, 1.0, 0.0])).collect();
    out.uvs = source().map(|v| m.uvs.get(v).copied().unwrap_or([0.0; 2])).collect();
    if !m.uvs1.is_empty() {
        out.uvs1 = source().map(|v| m.uvs1[v]).collect();
    }
    if !m.colors.is_empty() {
        out.colors = source().map(|v| m.colors[v]).collect();
    }
    // No face, frame or UV has changed. Keep the corner's tangent and
    // skin with it, including distinct rows on opposite sides of a seam.
    let n = m.positions.len();
    if !m.tangents.is_empty() {
        if m.tangents.len() != n {
            return Err(bad(format!("edit: tangents len {} != positions len {n}", m.tangents.len())));
        }
        out.tangents = source().map(|v| m.tangents[v]).collect();
    }
    if !m.joints.is_empty() || !m.weights.is_empty() {
        if m.joints.len() != n || m.weights.len() != n {
            return Err(bad(format!(
                "edit: joints ({}) / weights ({}) len != positions len {n}",
                m.joints.len(), m.weights.len()
            )));
        }
        out.joints = source().map(|v| m.joints[v]).collect();
        out.weights = source().map(|v| m.weights[v]).collect();
    }
    if !out.tangents.is_empty() || !out.joints.is_empty() {
        out.validate()?;
    }
    Ok(out)
}

/// Gives the faces of `out` the tags of the faces they came from. For steps that build a new
/// mesh and lose them. Later entries of `from` are cutters: they give their marks, not their look.
pub fn carry_tags(out: &mut MeshData, from: &[&MeshData]) {
    carry_tags_after(out, from, 0);
}

/// Keep the first `known` face tags when the operation tracked their origin.
pub(super) fn carry_tags_after(out: &mut MeshData, from: &[&MeshData], known: usize) {
    use rayon::prelude::*;
    if from.iter().all(|m| m.mat_slots.iter().all(|s| *s == 0)) {
        return;
    }
    let mut tris = Vec::new();
    let mut tags = Vec::new();
    for (k, m) in from.iter().enumerate() {
        let p = |i: u32| DVec3::from_array(m.positions[i as usize].map(f64::from));
        for (i, t) in m.indices.iter().enumerate() {
            tris.push(t.map(p));
            tags.push((m.mat_slots.get(i).copied().unwrap_or(0), k > 0));
        }
    }
    let first = from[0].indices.len();
    let normal = |t: &[DVec3; 3]| (t[1] - t[0]).cross(t[2] - t[0]).normalize_or_zero();
    let normals: Vec<DVec3> = tris.iter().map(normal).collect();
    let body = (from.len() > 1).then(|| bvh::Tree::new(tris[..first].to_vec()));
    let tree = bvh::Tree::new(tris);
    let (lo, hi) = from[0].bounds();
    let size = (0..3).map(|k| (hi[k] - lo[k]) as f64).fold(0.0, f64::max);
    let tilt = (size * 1e-3).powi(2);
    let positions = &out.positions;
    let fresh = out.indices[known..]
        .par_iter()
        .map(|t| {
            let t = t.map(|i| DVec3::from_array(positions[i as usize].map(f64::from)));
            let (c, n) = ((t[0] + t[1] + t[2]) / 3.0, normal(&t));
            let lean = |i: u32, flip: bool| {
                let d = normals[i as usize].dot(n);
                (1.0 - if flip && i as usize >= first { d.abs() } else { d }) * tilt
            };
            let Some((far, i)) = tree.nearest(c, |i| lean(i, true)) else { return 0 };
            let (mut tag, cutter) = tags[i as usize];
            if far > tilt * 1e-3 {
                // a new face, such as a rounded edge, takes the look next to it but no name
                tag &= PAINT_BITS;
            }
            if !cutter {
                return tag;
            }
            let look = body.as_ref().and_then(|b| b.nearest(c, |i| lean(i, false)));
            tag & !PAINT_BITS | look.map_or(0, |(_, i)| tags[i as usize].0 & PAINT_BITS)
        });
    out.mat_slots.truncate(known);
    out.mat_slots.par_extend(fresh);
}
