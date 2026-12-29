//! Plays the clips of a finished .glb the way a game does and measures what goes wrong.

use crate::glb::Glb;
use crate::skin::place_key;
use glam::{DMat4, DQuat, DVec3};
use rayon::prelude::*;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// Worst values that still pass.
pub const MAX_SLIDE_MM: f64 = 5.0;
pub const MAX_VOLUME_LOSS_PERCENT: f64 = 12.0;
pub const MAX_SEAM_MM: f64 = 0.001;
pub const MAX_TEAR_MM: f64 = 0.05;
/// How far a hand or foot may creep over what it holds.
pub const MAX_DRIFT_MM: f64 = 2.0;
/// How far it may be from the place it was told to hold.
pub const MAX_MISS_MM: f64 = 5.0;
/// Thickness left at a bent joint.
pub const MIN_THICKNESS_PERCENT: f64 = 60.0;

struct Grip {
    joint: String,
    at: DVec3,
    times: Vec<f64>,
    path: Vec<(DVec3, DQuat)>,
}

impl Grip {
    fn read(v: &Value) -> Option<Grip> {
        let nums = |v: &Value| v.as_array().map(|a| a.iter().filter_map(Value::as_f64).collect::<Vec<f64>>());
        let path: Vec<_> = v["path"].as_array()?.iter().map(|p| array(p, [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0])).collect();
        let g = Grip {
            joint: v["joint"].as_str()?.into(),
            at: array(&v["grip"], [0.0; 3]).into(),
            times: nums(&v["times"])?,
            path: path.iter().map(|p| (DVec3::new(p[0], p[1], p[2]), DQuat::from_xyzw(p[3], p[4], p[5], p[6]).normalize())).collect(),
        };
        (!g.times.is_empty() && (g.path.len() == 1 || g.path.len() == g.times.len())).then_some(g)
    }
    fn place(&self, k: usize) -> (DVec3, DQuat) {
        self.path[k.min(self.path.len() - 1)]
    }
}

/// A slice of skin round a joint between two bones.
struct Slice {
    before: usize,
    joint: usize,
    after: usize,
    skin: Vec<usize>,
    thick: f64,
}

#[derive(Clone, Debug)]
struct Node {
    parent: Option<usize>,
    t: DVec3,
    r: DQuat,
    s: DVec3,
    name: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Path {
    Move,
    Turn,
    Scale,
    Keys,
}

struct Channel {
    node: usize,
    path: Path,
    times: Vec<f64>,
    values: Vec<f64>,
    wide: usize,
    step: bool,
}

struct Clip {
    name: String,
    length: f64,
    speed: Option<f64>,
    /// It ends somewhere else on purpose.
    once: bool,
    grips: Vec<Grip>,
    channels: Vec<Channel>,
}

struct Mesh {
    node: usize,
    joints: Vec<(usize, DMat4)>,
    points: Vec<DVec3>,
    targets: Vec<Vec<DVec3>>,
    weights: Vec<[(usize, f64); 4]>,
}

/// All skinned meshes of a file as one body.
pub struct Body {
    nodes: Vec<Node>,
    order: Vec<usize>,
    meshes: Vec<Mesh>,
    clips: Vec<Clip>,
    pub triangles: Vec<[usize; 3]>,
    /// Largest distance of a weight sum from 1.
    pub weight_error: f64,
    pub influences: usize,
}

fn array<const N: usize>(v: &Value, other: [f64; N]) -> [f64; N] {
    let mut out = other;
    for (o, x) in out.iter_mut().zip(v.as_array().into_iter().flatten()) {
        *o = x.as_f64().unwrap_or(*o);
    }
    out
}

fn index(v: &Value) -> Option<usize> {
    v.as_u64().map(|x| x as usize)
}

fn points(v: Vec<f64>) -> Vec<DVec3> {
    v.chunks_exact(3).map(|c| DVec3::new(c[0], c[1], c[2])).collect()
}

impl Body {
    pub fn load(bytes: &[u8]) -> Result<Body, String> {
        let g = Glb::parse(bytes)?;
        let mut nodes: Vec<Node> = g
            .list("nodes")
            .iter()
            .map(|n| Node {
                parent: None,
                t: array(&n["translation"], [0.0; 3]).into(),
                r: DQuat::from_array(array(&n["rotation"], [0.0, 0.0, 0.0, 1.0])),
                s: array(&n["scale"], [1.0; 3]).into(),
                name: n["name"].as_str().unwrap_or("?").into(),
            })
            .collect();
        for (i, n) in g.list("nodes").iter().enumerate() {
            for c in n["children"].as_array().into_iter().flatten().filter_map(index) {
                nodes.get_mut(c).ok_or("a node has a missing child")?.parent = Some(i);
            }
        }
        // parents first
        let mut order = Vec::with_capacity(nodes.len());
        let mut done = vec![false; nodes.len()];
        while order.len() < nodes.len() {
            let before = order.len();
            for i in 0..nodes.len() {
                if !done[i] && nodes[i].parent.is_none_or(|p| done[p]) {
                    done[i] = true;
                    order.push(i);
                }
            }
            if order.len() == before {
                return Err("the nodes go round in a circle".into());
            }
        }
        let mut body = Body {
            nodes,
            order,
            meshes: Vec::new(),
            clips: Vec::new(),
            triangles: Vec::new(),
            weight_error: 0.0,
            influences: 0,
        };
        let mut start = 0;
        for (node, n) in g.list("nodes").iter().enumerate() {
            let (Some(mesh), Some(skin)) = (index(&n["mesh"]), index(&n["skin"])) else { continue };
            let skin = g.list("skins").get(skin).ok_or("a node uses a missing skin")?;
            let inverse: Vec<DMat4> = match index(&skin["inverseBindMatrices"]) {
                Some(a) => g
                    .numbers(a)?
                    .0
                    .chunks_exact(16)
                    .map(|c| DMat4::from_cols_slice(c))
                    .collect(),
                None => Vec::new(),
            };
            let joints: Vec<(usize, DMat4)> = skin["joints"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(index)
                .enumerate()
                .map(|(i, j)| (j, inverse.get(i).copied().unwrap_or(DMat4::IDENTITY)))
                .collect();
            if joints.iter().any(|j| j.0 >= body.nodes.len()) {
                return Err("a skin uses a missing joint".into());
            }
            let mesh = g.list("meshes").get(mesh).ok_or("a node uses a missing mesh")?;
            for p in mesh["primitives"].as_array().into_iter().flatten() {
                let part = |k: &str| index(&p["attributes"][k]);
                let place = points(g.numbers(part("POSITION").ok_or("a mesh has no points")?)?.0);
                let (Some(j), Some(w)) = (part("JOINTS_0"), part("WEIGHTS_0")) else {
                    return Err("a skinned mesh has no joints or weights".into());
                };
                let (j, w) = (g.numbers(j)?.0, g.numbers(w)?.0);
                if j.len() != place.len() * 4 || w.len() != place.len() * 4 {
                    return Err("a mesh has more points than weights".into());
                }
                let mut weights = Vec::with_capacity(place.len());
                for (j, w) in j.chunks_exact(4).zip(w.chunks_exact(4)) {
                    if j.iter().zip(w).any(|(j, w)| *w != 0.0 && *j as usize >= joints.len()) {
                        return Err("a point follows a missing joint".into());
                    }
                    let sum: f64 = w.iter().sum();
                    body.weight_error = body.weight_error.max((sum - 1.0).abs());
                    body.influences = body.influences.max(w.iter().filter(|w| **w > 0.0).count());
                    weights.push([0, 1, 2, 3].map(|k| (j[k] as usize, w[k])));
                }
                let list = match index(&p["indices"]) {
                    Some(a) => g.numbers(a)?.0.iter().map(|x| *x as usize).collect(),
                    None => (0..place.len()).collect::<Vec<_>>(),
                };
                if list.iter().any(|i| *i >= place.len()) {
                    return Err("a triangle uses a missing point".into());
                }
                body.triangles.extend(list.chunks_exact(3).map(|t| [t[0] + start, t[1] + start, t[2] + start]));
                let mut targets = Vec::new();
                for t in p["targets"].as_array().into_iter().flatten() {
                    let t = match index(&t["POSITION"]) {
                        Some(a) => points(g.numbers(a)?.0),
                        None => Vec::new(),
                    };
                    targets.push(t);
                }
                start += place.len();
                body.meshes.push(Mesh {
                    node,
                    joints: joints.clone(),
                    points: place,
                    targets,
                    weights,
                });
            }
        }
        for (i, a) in g.list("animations").iter().enumerate() {
            let mut channels = Vec::new();
            let mut length = 0.0f64;
            for c in a["channels"].as_array().into_iter().flatten() {
                let Some(node) = index(&c["target"]["node"]).filter(|n| *n < body.nodes.len()) else {
                    continue;
                };
                let path = match c["target"]["path"].as_str() {
                    Some("translation") => Path::Move,
                    Some("rotation") => Path::Turn,
                    Some("scale") => Path::Scale,
                    Some("weights") => Path::Keys,
                    _ => continue,
                };
                let s = index(&c["sampler"]).map_or(&Value::Null, |s| &a["samplers"][s]);
                let (Some(input), Some(output)) = (index(&s["input"]), index(&s["output"])) else {
                    return Err("an animation has no numbers".into());
                };
                let how = s["interpolation"].as_str().unwrap_or("LINEAR");
                if how == "CUBICSPLINE" {
                    return Err("cubic spline animation is not supported by this check".into());
                }
                let (times, values) = (g.numbers(input)?.0, g.numbers(output)?.0);
                if times.is_empty() || values.len() < times.len() {
                    return Err("an animation has no keys".into());
                }
                length = length.max(times[times.len() - 1]);
                channels.push(Channel {
                    node,
                    path,
                    wide: values.len() / times.len(),
                    times,
                    values,
                    step: how == "STEP",
                });
            }
            body.clips.push(Clip {
                name: a["name"].as_str().map_or(format!("clip {i}"), str::to_string),
                length,
                speed: a["extras"]["ground_speed_mps"].as_f64(),
                once: a["extras"]["loop"] == false,
                grips: a["extras"]["contacts"].as_array().into_iter().flatten().filter_map(Grip::read).collect(),
                channels,
            });
        }
        if body.meshes.is_empty() {
            return Err("this .glb has no skinned mesh; add a skeleton that sits on the shape".into());
        }
        Ok(body)
    }

    /// Where all nodes are, and how strong the shape keys.
    fn frames(&self, clip: Option<&Clip>, t: f64) -> (Vec<DMat4>, HashMap<usize, Vec<f64>>) {
        let mut nodes = self.nodes.clone();
        let mut keys: HashMap<usize, Vec<f64>> = HashMap::new();
        for c in clip.into_iter().flat_map(|c| &c.channels) {
            let i = c.times.partition_point(|x| *x <= t);
            let (a, b, f) = if i == 0 {
                (0, 0, 0.0)
            } else if i == c.times.len() {
                (i - 1, i - 1, 0.0)
            } else {
                let f = (t - c.times[i - 1]) / (c.times[i] - c.times[i - 1]);
                (i - 1, i, if c.step { 0.0 } else { f })
            };
            let key = |i: usize| &c.values[i * c.wide..(i + 1) * c.wide];
            let mix = |k: usize| key(a)[k] + (key(b)[k] - key(a)[k]) * f;
            let n = &mut nodes[c.node];
            match c.path {
                Path::Move if c.wide == 3 => n.t = DVec3::new(mix(0), mix(1), mix(2)),
                Path::Scale if c.wide == 3 => n.s = DVec3::new(mix(0), mix(1), mix(2)),
                Path::Turn if c.wide == 4 => {
                    let (p, q) = (DQuat::from_slice(key(a)), DQuat::from_slice(key(b)));
                    n.r = p.slerp(q, f).normalize();
                }
                Path::Keys => {
                    keys.insert(c.node, (0..c.wide).map(mix).collect());
                }
                _ => {}
            }
        }
        let mut world = vec![DMat4::IDENTITY; nodes.len()];
        for &i in &self.order {
            let n = &nodes[i];
            let m = DMat4::from_scale_rotation_translation(n.s, n.r, n.t);
            world[i] = n.parent.map_or(m, |p| world[p] * m);
        }
        (world, keys)
    }

    /// Every point of the body at one moment of a clip, or at rest.
    fn pose(&self, clip: Option<&Clip>, t: f64) -> Vec<DVec3> {
        let (world, keys) = self.frames(clip, t);
        let mut out = Vec::new();
        for m in &self.meshes {
            let bones: Vec<DMat4> = m.joints.iter().map(|(j, inv)| world[*j] * *inv).collect();
            let keys = keys.get(&m.node);
            out.par_extend(m.points.par_iter().enumerate().map(|(i, p)| {
                let mut p = *p;
                for (t, w) in m.targets.iter().zip(keys.into_iter().flatten()) {
                    if let Some(d) = t.get(i) {
                        p += *d * *w;
                    }
                }
                m.weights[i]
                    .iter()
                    .filter(|w| w.1 != 0.0)
                    .map(|w| bones[w.0].transform_point3(p) * w.1)
                    .sum::<DVec3>()
            }));
        }
        out
    }

    /// Every skinned point of the file at one moment of a clip; at rest without one.
    pub fn points(&self, clip: Option<(&str, f64)>) -> Option<Vec<DVec3>> {
        let Some((name, t)) = clip else { return Some(self.pose(None, 0.0)) };
        self.clips.iter().find(|c| c.name == name).map(|c| self.pose(Some(c), t))
    }

    /// The skin around every joint that bends, as drawn.
    fn slices(&self, rest: &[DVec3]) -> Vec<Slice> {
        let (world, _) = self.frames(None, 0.0);
        let at = |n: usize| world[n].w_axis.truncate();
        let bones: HashSet<usize> = self.meshes.iter().flat_map(|m| m.joints.iter().map(|j| j.0)).collect();
        let mut out = Vec::new();
        for &joint in &bones {
            // the nearest joint up and down the chain that is somewhere else
            let mut before = self.nodes[joint].parent;
            while let Some(p) = before.filter(|p| bones.contains(p) && at(*p).distance(at(joint)) < 1e-6) {
                before = self.nodes[p].parent;
            }
            let Some(before) = before.filter(|p| bones.contains(p)) else { continue };
            let after: Vec<usize> = bones
                .iter()
                .copied()
                .filter(|c| self.nodes[*c].parent == Some(joint) && at(*c).distance(at(joint)) > 1e-6)
                .collect();
            let [after] = after[..] else { continue };
            let (a, b, c) = (at(before), at(joint), at(after));
            let near = a.distance(b).min(b.distance(c));
            let n = ((b - a).normalize() + (c - b).normalize()).normalize_or_zero();
            let mut skin = Vec::new();
            let mut first = 0;
            for m in &self.meshes {
                for (i, w) in m.weights.iter().enumerate() {
                    let own: f64 = w.iter().filter(|w| [before, joint].contains(&m.joints[w.0].0) || at(m.joints[w.0].0).distance(b) < 1e-6).map(|w| w.1).sum();
                    let d = rest[first + i] - b;
                    if own > 0.9 && d.dot(n).abs() < 0.12 * near && d.length() < near {
                        skin.push(first + i);
                    }
                }
                first += m.weights.len();
            }
            if skin.len() >= 12 {
                let mut s = Slice { before, joint, after, skin, thick: 1.0 };
                s.thick = s.thickness(&world, rest);
                if s.thick > 1e-6 {
                    out.push(s);
                }
            }
        }
        out.sort_by_key(|s| s.joint);
        out
    }

    /// How far the skin slips over what a hand or foot holds, and how far that is from its place, in meters.
    fn slip(&self, c: &Clip, g: &Grip, rest: &[DVec3]) -> (f64, f64, f64) {
        let mut near: Vec<(f64, usize)> = rest.iter().enumerate().map(|(i, p)| (p.distance(g.at), i)).collect();
        near.sort_by(|a, b| a.0.total_cmp(&b.0));
        near.truncate(24);
        let per = |k: usize| {
            let p = self.pose(Some(c), g.times[k]);
            let (to, turn) = g.place(k);
            near.iter().map(|(_, i)| turn.inverse() * (p[*i] - to)).collect::<Vec<DVec3>>()
        };
        let first = per(0);
        let (mut drift, mut when, mut miss) = (0.0f64, 0.0, 0.0f64);
        for (k, t) in g.times.iter().enumerate() {
            for ((q, p), (_, i)) in per(k).iter().zip(&first).zip(&near) {
                if q.distance(*p) > drift {
                    (drift, when) = (q.distance(*p), *t);
                }
                miss = miss.max(q.distance(rest[*i] - g.at));
            }
        }
        (drift, when, miss)
    }

    /// The joint a point of the body follows most.
    fn joint_of(&self, mut point: usize) -> &str {
        for m in &self.meshes {
            if let Some(w) = m.weights.get(point) {
                let top = w.iter().max_by(|a, b| a.1.total_cmp(&b.1));
                return top.map_or("?", |t| &self.nodes[m.joints[t.0].0].name);
            }
            point -= m.weights.len();
        }
        "?"
    }

    pub fn clip_names(&self) -> Vec<String> {
        self.clips.iter().map(|c| c.name.clone()).collect()
    }

    /// The whole report. `ok` is false when a limit is broken; `problems` says which.
    pub fn check(&self) -> Value {
        let rest = self.pose(None, 0.0);
        let (lo, hi) = rest
            .iter()
            .fold((DVec3::INFINITY, DVec3::NEG_INFINITY), |(a, b), p| (a.min(*p), b.max(*p)));
        let size = (hi - lo).max_element();
        let near = (size * 0.002).clamp(0.0005, 0.005);

        // points in the same place at rest are one point of the skin
        let mut places: HashMap<[i64; 3], usize> = HashMap::new();
        let mut firsts: Vec<usize> = Vec::new();
        let spot: Vec<usize> = rest
            .iter()
            .enumerate()
            .map(|(i, p)| {
                *places.entry(place_key(p.as_vec3().to_array())).or_insert_with(|| {
                    firsts.push(i);
                    firsts.len() - 1
                })
            })
            .collect();
        let solids = pieces(&self.triangles, &spot, firsts.len());
        let volumes = |p: &[DVec3]| {
            let mut v = vec![0.0; solids.1];
            for (t, s) in self.triangles.iter().zip(&solids.0) {
                v[*s] += p[t[0]].dot(p[t[1]].cross(p[t[2]])) / 6.0;
            }
            v
        };
        let full = volumes(&rest);
        let whole: f64 = full.iter().sum();
        let edges: Vec<(usize, usize, f64)> = {
            let mut e: Vec<(usize, usize)> = self
                .triangles
                .iter()
                .flat_map(|t| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])])
                .map(|(a, b)| (a.min(b), a.max(b)))
                .collect();
            e.sort_unstable();
            e.dedup();
            e.into_iter()
                .map(|(a, b)| (a, b, rest[a].distance(rest[b])))
                .filter(|e| e.2 > size * 0.002)
                .collect()
        };

        // solids that go through each other at rest, such as a leg set into the hips, always do
        let joined: HashSet<(usize, usize)> = crossings(&self.triangles, |i, j, _, _| solids.0[i] != solids.0[j], &rest, size)
            .into_iter()
            .map(|(i, j)| (solids.0[i], solids.0[j]))
            .collect();
        let apart = |i: usize, j: usize, wide: f64, space: f64| {
            let (a, b) = (self.triangles[i], self.triangles[j]);
            let mid = |t: [usize; 3]| (rest[t[0]] + rest[t[1]] + rest[t[2]]) / 3.0;
            !joined.contains(&(solids.0[i], solids.0[j])) && mid(a).distance(mid(b)) > wide + space
        };

        let slices = self.slices(&rest);
        let mut problems = Vec::new();
        if self.weight_error > 1e-4 {
            problems.push(format!("weights add up to 1 with an error of {:.5}", self.weight_error));
        }
        let mut clips = Vec::new();
        for c in &self.clips {
            let keys = c.channels.iter().map(|c| c.times.len()).max().unwrap_or(1).max(2) - 1;
            // the last key against the first
            let (first, last) = (self.pose(Some(c), 0.0), self.pose(Some(c), c.length));
            let seam = first
                .iter()
                .zip(&last)
                .map(|(a, b)| a.distance(*b))
                .fold(0.0, f64::max)
                * 1000.0;
            let mut out = json!({"name": c.name, "seconds": round(c.length, 4), "keys": keys + 1, "loop_seam_mm": round(seam, 6)});
            if c.once {
                out["plays_once"] = json!(true);
            } else if seam > MAX_SEAM_MM {
                problems.push(format!("{}: the end is {seam:.3} mm away from the start", c.name));
            }

            let mut thin = (1.0f64, 0, 0.0);
            let steps = ((c.length * 15.0).ceil() as usize).clamp(12, 600);
            for k in 0..=steps {
                let t = c.length * k as f64 / steps as f64;
                let (world, _) = self.frames(Some(c), t);
                let p = self.pose(Some(c), t);
                for s in &slices {
                    let left = s.thickness(&world, &p) / s.thick;
                    if left < thin.0 {
                        thin = (left, s.joint, t);
                    }
                }
            }
            if !slices.is_empty() {
                out["thinnest_joint_percent"] = json!(round(thin.0 * 100.0, 1));
            }
            if thin.0 < 0.9 {
                out["thinnest_joint"] = json!(format!("{} at {:.2}s", self.nodes[thin.1].name, thin.2));
            }
            if thin.0 * 100.0 < MIN_THICKNESS_PERCENT {
                problems.push(format!("{}: {} is pinched to {:.0}% of its thickness at {:.2}s", c.name, self.nodes[thin.1].name, thin.0 * 100.0, thin.2));
            }

            let holds: Vec<Value> = c
                .grips
                .iter()
                .map(|g| {
                    let (drift, when, miss) = self.slip(c, g, &rest);
                    let (from, to) = (g.times[0], g.times[g.times.len() - 1]);
                    if drift * 1000.0 > MAX_DRIFT_MM {
                        problems.push(format!("{}: {} slips {:.1} mm over what it holds, at {when:.2}s", c.name, g.joint, drift * 1000.0));
                    } else if miss * 1000.0 > MAX_MISS_MM {
                        problems.push(format!("{}: {} is {:.1} mm away from what it holds", c.name, g.joint, miss * 1000.0));
                    }
                    json!({"joint": g.joint, "from_s": round(from, 3), "to_s": round(to, 3), "moves": g.path.len() > 1,
                        "drift_mm": round(drift * 1000.0, 3), "off_mm": round(miss * 1000.0, 3)})
                })
                .collect();
            if !holds.is_empty() {
                out["holds"] = json!(holds);
            }

            let (mut loss, mut tear, mut stretch) = (0.0f64, 0.0f64, 1.0f64);
            let mut lost = None;
            let mut poses = Vec::new();
            // more of them in a long clip, so nothing short goes by unseen
            let looks = ((c.length * 4.0).ceil() as usize).clamp(12, 48);
            for k in 0..looks {
                let p = self.pose(Some(c), c.length * k as f64 / (looks - c.once as usize) as f64);
                let v = volumes(&p);
                loss = loss.max(1.0 - v.iter().sum::<f64>() / whole);
                for (s, (v, f)) in v.iter().zip(&full).enumerate() {
                    if *f > whole * 0.01 && 1.0 - v / f > loss {
                        loss = 1.0 - v / f;
                        lost = solids.0.iter().position(|o| *o == s).map(|t| self.triangles[t][0]);
                    }
                }
                for (i, s) in spot.iter().enumerate() {
                    tear = tear.max(p[i].distance(p[firsts[*s]]) * 1000.0);
                }
                for (a, b, l) in &edges {
                    stretch = stretch.max(p[*a].distance(p[*b]) / l);
                }
                poses.push(p);
            }
            out["volume_loss_percent"] = json!(round(loss * 100.0, 2));
            if let Some(p) = lost.filter(|_| loss > 0.02) {
                out["volume_loss_at"] = json!(self.joint_of(p));
            }
            out["tear_mm"] = json!(round(tear, 5));
            out["longest_stretch"] = json!(round(stretch, 3));
            if loss * 100.0 > MAX_VOLUME_LOSS_PERCENT {
                problems.push(format!("{}: a part loses {:.1}% of its volume", c.name, loss * 100.0));
            }
            if tear > MAX_TEAR_MM {
                problems.push(format!("{}: the skin opens by {tear:.2} mm", c.name));
            }
            let cross = poses
                .iter()
                .step_by(3)
                .map(|p| {
                    let mut c: Vec<_> = crossings(&self.triangles, apart, p, size).into_iter().map(|c| c.0).collect();
                    c.dedup();
                    c
                })
                .max_by_key(Vec::len)
                .unwrap_or_default();
            out["crossing_triangles"] = json!(cross.len());
            if let Some(t) = cross.first() {
                out["crossing_at"] = json!(self.joint_of(self.triangles[*t][0]));
            }

            if let Some(speed) = c.speed {
                let n = keys * 2;
                let feet: Vec<Vec<DVec3>> = (0..n)
                    .map(|k| self.pose(Some(c), c.length * k as f64 / n as f64))
                    .map(|p| firsts.iter().map(|i| p[*i]).collect())
                    .collect();
                let (slide, at, down, sink) = foot_slide(&feet, lo.y, near, speed * c.length / n as f64, !c.once);
                out["ground_speed_mps"] = json!(round(speed, 4));
                out["foot_slide_mm"] = json!(round(slide * 1000.0, 3));
                if slide > 0.001 {
                    out["foot_slide_at"] = json!(self.joint_of(firsts[at]));
                }
                out["below_ground_mm"] = json!(round(sink * 1000.0, 3));
                if down == 0 {
                    problems.push(format!("{}: no foot ever touches the ground", c.name));
                }
                if slide * 1000.0 > MAX_SLIDE_MM {
                    problems.push(format!("{}: a foot slides {:.1} mm", c.name, slide * 1000.0));
                }
            }
            clips.push(out);
        }
        json!({
            "ok": problems.is_empty(),
            "problems": problems,
            "joints": self.meshes.iter().map(|m| m.joints.len()).max(),
            "triangles": self.triangles.len(),
            "weight_sum_error": round(self.weight_error, 7),
            "most_influences": self.influences,
            "clips": clips,
        })
    }
}

impl Slice {
    /// Mean distance of the skin from the joint, across the bend.
    fn thickness(&self, world: &[DMat4], p: &[DVec3]) -> f64 {
        let at = |n: usize| world[n].w_axis.truncate();
        let (a, b, c) = (at(self.before), at(self.joint), at(self.after));
        let n = ((b - a).normalize_or_zero() + (c - b).normalize_or_zero()).normalize_or_zero();
        let far = |i: &usize| {
            let d = p[*i] - b;
            (d - n * d.dot(n)).length()
        };
        self.skin.iter().map(far).sum::<f64>() / self.skin.len() as f64
    }
}

fn round(x: f64, digits: i32) -> f64 {
    let k = 10f64.powi(digits);
    (x * k).round() / k + 0.0
}

/// Which connected piece each triangle is in, and how many there are.
fn pieces(tris: &[[usize; 3]], spot: &[usize], n: usize) -> (Vec<usize>, usize) {
    let mut up: Vec<usize> = (0..n).collect();
    fn top(up: &mut [usize], mut i: usize) -> usize {
        while up[i] != i {
            up[i] = up[up[i]];
            i = up[i];
        }
        i
    }
    for t in tris {
        let a = top(&mut up, spot[t[0]]);
        for k in [1, 2] {
            let b = top(&mut up, spot[t[k]]);
            up[b] = a;
        }
    }
    let mut ids = HashMap::new();
    let of = tris
        .iter()
        .map(|t| {
            let a = top(&mut up, spot[t[0]]);
            let next = ids.len();
            *ids.entry(a).or_insert(next)
        })
        .collect();
    (of, ids.len())
}

/// How far any point of the skin drifts over the ground while it is down, how many points come
/// down at all, and how far below the ground the skin gets. `step` is how far the ground goes back
/// from one moment to the next.
fn foot_slide(feet: &[Vec<DVec3>], ground: f64, near: f64, step: f64, round: bool) -> (f64, usize, usize, f64) {
    let n = feet.len();
    let down = |v: usize, k: usize| feet[k % n][v].y < ground + near;
    let all: Vec<(f64, bool)> = (0..feet[0].len())
        .into_par_iter()
        .map(|v| {
            let start = (0..n).find(|k| round && !down(v, *k)).unwrap_or(0);
            let (mut worst, mut touched) = (0.0f64, false);
            let mut from: Option<(usize, DVec3)> = None;
            for k in start..start + n {
                if !down(v, k) {
                    from = None;
                    continue;
                }
                let p = feet[k % n][v];
                let (k0, p0) = *from.get_or_insert((k, p));
                touched |= k > k0;
                let drift = DVec3::new(p.x - p0.x, 0.0, p.z - p0.z + step * (k - k0) as f64);
                worst = worst.max(drift.length());
            }
            (worst, touched)
        })
        .collect();
    let lowest = feet.iter().flatten().map(|p| p.y).fold(f64::MAX, f64::min);
    (
        all.iter().map(|a| a.0).fold(0.0, f64::max),
        (0..all.len()).max_by(|a, b| all[*a].0.total_cmp(&all[*b].0)).unwrap_or(0),
        all.iter().filter(|a| a.1).count(),
        (ground - lowest).max(0.0),
    )
}

/// Pairs of triangles that cut through each other, both ways round, sorted. `count` gets two
/// triangles, the sum of their radii and a small distance, and says whether the pair counts.
fn crossings(
    tris: &[[usize; 3]],
    count: impl Fn(usize, usize, f64, f64) -> bool + Sync,
    p: &[DVec3],
    size: f64,
) -> Vec<(usize, usize)> {
    let get = |p: &[DVec3], t: &[usize; 3]| t.map(|i| p[i]);
    let mid = |q: &[DVec3; 3]| (q[0] + q[1] + q[2]) / 3.0;
    let round = |q: &[DVec3; 3]| q.iter().map(|x| x.distance(mid(q))).fold(0.0, f64::max);
    let cell = {
        let mean = tris.iter().map(|t| round(&get(p, t))).sum::<f64>() / tris.len().max(1) as f64;
        (mean * 3.0).max(size / 400.0)
    };
    let range = |q: &[DVec3; 3]| {
        let lo = q[0].min(q[1]).min(q[2]) / cell;
        let hi = q[0].max(q[1]).max(q[2]) / cell;
        let int = |v: DVec3| v.to_array().map(|x| x.floor() as i32);
        (int(lo), int(hi))
    };
    let cells = |q: &[DVec3; 3]| {
        let (a, b) = range(q);
        (a[0]..=b[0])
            .flat_map(move |x| (a[1]..=b[1]).flat_map(move |y| (a[2]..=b[2]).map(move |z| [x, y, z])))
    };
    let mut grid: HashMap<[i32; 3], Vec<u32>> = HashMap::new();
    for (i, t) in tris.iter().enumerate() {
        for c in cells(&get(p, t)) {
            grid.entry(c).or_default().push(i as u32);
        }
    }
    let mut found: Vec<(usize, usize)> = tris
        .par_iter()
        .enumerate()
        .flat_map_iter(|(i, t)| {
            let q = get(p, t);
            let wide = round(&q);
            let mut near: Vec<usize> = cells(&q).flat_map(|c| grid[&c].iter().map(|j| *j as usize)).collect();
            near.sort_unstable();
            near.dedup();
            near.retain(|j| {
                let s = get(p, &tris[*j]);
                *j != i && count(i, *j, wide + round(&s), size * 0.015) && cut(&q, &s)
            });
            near.into_iter().map(move |j| (i, j))
        })
        .collect();
    found.sort_unstable();
    found
}

fn cut(a: &[DVec3; 3], b: &[DVec3; 3]) -> bool {
    let hit = |p: DVec3, q: DVec3, t: &[DVec3; 3]| {
        let (d, e1, e2) = (q - p, t[1] - t[0], t[2] - t[0]);
        let h = d.cross(e2);
        let det = e1.dot(h);
        if det.abs() < 1e-18 {
            return false;
        }
        let s = p - t[0];
        let u = s.dot(h) / det;
        let k = s.cross(e1);
        let v = d.dot(k) / det;
        let w = e2.dot(k) / det;
        u >= 0.0 && v >= 0.0 && u + v <= 1.0 && (0.0..=1.0).contains(&w)
    };
    (0..3).any(|i| hit(a[i], a[(i + 1) % 3], b) || hit(b[i], b[(i + 1) % 3], a))
}
