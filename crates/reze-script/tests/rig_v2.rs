//! Phase 2 rig v2 regression tests (Items 4, 6, 7, 8).
//! Covers painted weights following later moves, sockets/empties parented below bones,
//! deep-nested rigged imports performance & 512 MB budget refusal, and 5-archetype
//! export -> reload -> compare round-trips.

use glam::{DMat4, DQuat, DVec3};
use reze_creature::glb::Glb;
use reze_protocol::parse_wire_request;
use reze_scene::SceneStore;
use reze_script::compile_in;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

static SEQ: AtomicUsize = AtomicUsize::new(0);

struct Temp(PathBuf);
impl Temp {
    fn new(tag: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("reze-rig-v2-{tag}-{}-{n}", std::process::id()));
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// ---- Minimal GLB builder ----

#[derive(Default)]
struct GlbBuilder {
    bin: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
}

impl GlbBuilder {
    fn raw(&mut self, bytes: Vec<u8>, component: u32, count: usize, kind: &str) -> usize {
        while self.bin.len() % 4 != 0 {
            self.bin.push(0);
        }
        self.views.push(json!({"buffer": 0, "byteOffset": self.bin.len(), "byteLength": bytes.len()}));
        self.bin.extend(bytes);
        self.accessors.push(json!({"bufferView": self.views.len() - 1, "componentType": component, "count": count, "type": kind}));
        self.accessors.len() - 1
    }
    fn floats(&mut self, v: &[f32], kind: &str) -> usize {
        self.raw(v.iter().flat_map(|x| x.to_le_bytes()).collect(), 5126, v.len() / width(kind), kind)
    }
    fn shorts(&mut self, v: &[u16], kind: &str) -> usize {
        self.raw(v.iter().flat_map(|x| x.to_le_bytes()).collect(), 5123, v.len() / width(kind), kind)
    }
    fn write(mut self, path: &Path, mut doc: Value) {
        while self.bin.len() % 4 != 0 {
            self.bin.push(0);
        }
        doc["asset"] = json!({"version": "2.0"});
        doc["buffers"] = json!([{"byteLength": self.bin.len()}]);
        doc["bufferViews"] = self.views.into();
        doc["accessors"] = self.accessors.into();
        let mut j = serde_json::to_vec(&doc).unwrap();
        while j.len() % 4 != 0 {
            j.push(b' ');
        }
        let mut out = b"glTF".to_vec();
        out.extend(2u32.to_le_bytes());
        out.extend((28 + j.len() as u32 + self.bin.len() as u32).to_le_bytes());
        out.extend((j.len() as u32).to_le_bytes());
        out.extend(b"JSON");
        out.extend(j);
        out.extend((self.bin.len() as u32).to_le_bytes());
        out.extend(b"BIN\0");
        out.extend(self.bin);
        fs::write(path, out).unwrap();
    }
}

fn width(kind: &str) -> usize {
    match kind {
        "SCALAR" => 1,
        "VEC2" => 2,
        "VEC3" => 3,
        "VEC4" => 4,
        "MAT4" => 16,
        k => panic!("bad accessor kind {k}"),
    }
}

fn build_script_timed(script: &str, dir: &Path) -> Result<(Vec<u8>, SceneStore, [f64; 3]), String> {
    let t0 = Instant::now();
    let made = compile_in(script, &[], dir)?;
    let t_compile = t0.elapsed().as_secs_f64() * 1000.0;
    let t1 = Instant::now();
    let mut store = SceneStore::new();
    let out = dir.join("out.glb");
    for c in made.commands {
        let op = c.get("op").and_then(Value::as_str).unwrap_or("?");
        let req = parse_wire_request(&c.to_string()).map_err(|e| format!("parse {op}: {e}"))?;
        let resp = store.apply_wire(req);
        if !resp.ok {
            return Err(format!("exec {op}: {:?}", resp.message));
        }
    }
    let t_apply = t1.elapsed().as_secs_f64() * 1000.0;
    let t2 = Instant::now();
    let req = parse_wire_request(&json!({"op": "export_glb", "path": out, "deterministic": true}).to_string()).unwrap();
    let resp = store.apply_wire(req);
    if !resp.ok {
        return Err(format!("export_glb: {:?}", resp.message));
    }
    let bytes = fs::read(&out).map_err(|e| e.to_string())?;
    let t_export = t2.elapsed().as_secs_f64() * 1000.0;
    Ok((bytes, store, [t_compile, t_apply, t_export]))
}

fn build_script_with_store(script: &str, dir: &Path) -> Result<(Vec<u8>, SceneStore), String> {
    build_script_timed(script, dir).map(|(b, s, _)| (b, s))
}

fn build_script(script: &str, dir: &Path) -> Result<Vec<u8>, String> {
    build_script_with_store(script, dir).map(|(b, _)| b)
}

fn round_trip_glb(bytes: &[u8], dir: &Path, tag: &str) -> Result<Vec<u8>, String> {
    let src = dir.join(format!("{tag}_in.glb"));
    fs::write(&src, bytes).map_err(|e| e.to_string())?;
    let script = format!("show import(\"{tag}_in.glb\")\n");
    build_script(&script, dir)
}

// ---- Lightweight GLB evaluator ----

struct ParsedGlb {
    g: Glb,
    parents: Vec<Option<usize>>,
    order: Vec<usize>,
}

impl ParsedGlb {
    fn parse(bytes: &[u8]) -> Self {
        let g = Glb::parse(bytes).expect("valid glb");
        let n = g.list("nodes").len();
        let mut parents = vec![None; n];
        for (i, node) in g.list("nodes").iter().enumerate() {
            for c in node["children"].as_array().into_iter().flatten() {
                if let Some(ci) = c.as_u64().map(|x| x as usize) {
                    parents[ci] = Some(i);
                }
            }
        }
        let mut order = Vec::with_capacity(n);
        let mut seen = vec![false; n];
        for i in 0..n {
            let start = order.len();
            let mut at = Some(i);
            while let Some(k) = at.filter(|k| !seen[*k]) {
                seen[k] = true;
                order.push(k);
                at = parents[k];
            }
            order[start..].reverse();
        }
        Self { g, parents, order }
    }

    fn node_idx(&self, name: &str) -> Option<usize> {
        self.g.list("nodes").iter().position(|n| n["name"].as_str() == Some(name))
    }

    fn node_name(&self, idx: usize) -> &str {
        self.g.list("nodes")[idx]["name"].as_str().unwrap_or("")
    }

    fn parent_name(&self, idx: usize) -> Option<&str> {
        self.parents[idx].map(|p| self.node_name(p))
    }

    fn world_at(&self, clip_name: Option<&str>, t: f64) -> Vec<DMat4> {
        let nodes = self.g.list("nodes");
        let mut trs: Vec<(DVec3, DQuat, DVec3)> = nodes
            .iter()
            .map(|n| {
                let v3 = |k: &str, d: [f64; 3]| -> DVec3 {
                    let mut out = d;
                    if let Some(a) = n[k].as_array() {
                        for (o, x) in out.iter_mut().zip(a) {
                            *o = x.as_f64().unwrap_or(*o);
                        }
                    }
                    DVec3::from_array(out)
                };
                let mut q = [0.0, 0.0, 0.0, 1.0];
                if let Some(a) = n["rotation"].as_array() {
                    for (o, x) in q.iter_mut().zip(a) {
                        *o = x.as_f64().unwrap_or(*o);
                    }
                }
                (v3("translation", [0.0; 3]), DQuat::from_array(q).normalize(), v3("scale", [1.0; 3]))
            })
            .collect();

        if let Some(name) = clip_name {
            if let Some(anim) = self.g.list("animations").iter().find(|a| a["name"].as_str() == Some(name)) {
                let samplers = anim["samplers"].as_array().unwrap();
                for ch in anim["channels"].as_array().unwrap() {
                    let Some(ni) = ch["target"]["node"].as_u64().map(|x| x as usize) else { continue };
                    let path = ch["target"]["path"].as_str().unwrap_or("");
                    let s = &samplers[ch["sampler"].as_u64().unwrap() as usize];
                    let (times, _) = self.g.numbers(s["input"].as_u64().unwrap() as usize).unwrap();
                    let (vals, wide) = self.g.numbers(s["output"].as_u64().unwrap() as usize).unwrap();
                    if times.is_empty() {
                        continue;
                    }
                    let step = s["interpolation"].as_str() == Some("STEP");
                    let i = times.partition_point(|x| *x <= t);
                    let (a, b, f) = if i == 0 {
                        (0, 0, 0.0)
                    } else if i >= times.len() {
                        (times.len() - 1, times.len() - 1, 0.0)
                    } else {
                        let f = (t - times[i - 1]) / (times[i] - times[i - 1]).max(1e-12);
                        (i - 1, i, if step { 0.0 } else { f })
                    };
                    match path {
                        "translation" if wide == 3 => {
                            let va = DVec3::from_slice(&vals[a * 3..a * 3 + 3]);
                            let vb = DVec3::from_slice(&vals[b * 3..b * 3 + 3]);
                            trs[ni].0 = va.lerp(vb, f);
                        }
                        "scale" if wide == 3 => {
                            let va = DVec3::from_slice(&vals[a * 3..a * 3 + 3]);
                            let vb = DVec3::from_slice(&vals[b * 3..b * 3 + 3]);
                            trs[ni].2 = va.lerp(vb, f);
                        }
                        "rotation" if wide == 4 => {
                            let qa = DQuat::from_slice(&vals[a * 4..a * 4 + 4]).normalize();
                            let qb = DQuat::from_slice(&vals[b * 4..b * 4 + 4]).normalize();
                            trs[ni].1 = qa.slerp(qb, f).normalize();
                        }
                        _ => {}
                    }
                }
            }
        }

        let mut world = vec![DMat4::IDENTITY; nodes.len()];
        for &i in &self.order {
            let (tr, rot, scl) = trs[i];
            let local = DMat4::from_scale_rotation_translation(scl, rot, tr);
            world[i] = match self.parents[i] {
                Some(p) => world[p] * local,
                None => local,
            };
        }
        world
    }

    fn vertex_weights_by_bone(&self) -> Vec<(DVec3, BTreeMap<String, f64>)> {
        let mut out = Vec::new();
        for node in self.g.list("nodes") {
            let (Some(mi), Some(si)) = (node["mesh"].as_u64(), node["skin"].as_u64()) else { continue };
            let skin = &self.g.list("skins")[si as usize];
            let joint_nodes: Vec<usize> = skin["joints"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as usize).collect();
            let mesh = &self.g.list("meshes")[mi as usize];
            for prim in mesh["primitives"].as_array().unwrap() {
                let (pos, _) = self.g.numbers(prim["attributes"]["POSITION"].as_u64().unwrap() as usize).unwrap();
                let (js, _) = self.g.numbers(prim["attributes"]["JOINTS_0"].as_u64().unwrap() as usize).unwrap();
                let (ws, _) = self.g.numbers(prim["attributes"]["WEIGHTS_0"].as_u64().unwrap() as usize).unwrap();
                for ((p, j), w) in pos.chunks_exact(3).zip(js.chunks_exact(4)).zip(ws.chunks_exact(4)) {
                    let mut map = BTreeMap::new();
                    for k in 0..4 {
                        if w[k] > 1e-6 {
                            let bname = self.node_name(joint_nodes[j[k] as usize]).to_string();
                            *map.entry(bname).or_insert(0.0) += w[k];
                        }
                    }
                    out.push((DVec3::from_slice(p), map));
                }
            }
        }
        out
    }

    fn bone_map(&self) -> BTreeMap<String, Option<String>> {
        let mut map = BTreeMap::new();
        for skin in self.g.list("skins") {
            let joints: Vec<usize> = skin["joints"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as usize).collect();
            let set: std::collections::HashSet<usize> = joints.iter().copied().collect();
            for j in joints {
                let parent = self.parents[j].filter(|p| set.contains(p)).map(|p| self.node_name(p).to_string());
                map.insert(self.node_name(j).to_string(), parent);
            }
        }
        map
    }

    fn clip_info(&self) -> BTreeMap<String, (f64, Vec<String>)> {
        let mut out = BTreeMap::new();
        for anim in self.g.list("animations") {
            let name = anim["name"].as_str().unwrap_or("").to_string();
            let samplers = anim["samplers"].as_array().unwrap();
            let mut dur = 0.0f64;
            let mut animated_nodes = std::collections::BTreeSet::new();
            for ch in anim["channels"].as_array().unwrap() {
                if let Some(ni) = ch["target"]["node"].as_u64().map(|x| x as usize) {
                    let nname = self.node_name(ni).to_string();
                    let s = &samplers[ch["sampler"].as_u64().unwrap() as usize];
                    let (times, _) = self.g.numbers(s["input"].as_u64().unwrap() as usize).unwrap();
                    if let Some(&last) = times.last() {
                        dur = dur.max(last);
                    }
                    animated_nodes.insert(nname);
                }
            }
            out.insert(name, (dur, animated_nodes.into_iter().collect()));
        }
        out
    }

    fn max_edge_stretch(&self, clip_name: &str, dur: f64, samples: usize) -> f64 {
        let rest_world = self.world_at(None, 0.0);
        let pose_pts = |world: &[DMat4]| -> Vec<(Vec<DVec3>, Vec<[usize; 3]>)> {
            let mut meshes = Vec::new();
            for node in self.g.list("nodes") {
                let (Some(mi), Some(si)) = (node["mesh"].as_u64(), node["skin"].as_u64()) else { continue };
                let skin = &self.g.list("skins")[si as usize];
                let joints: Vec<usize> = skin["joints"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as usize).collect();
                let (ibm_raw, _) = self.g.numbers(skin["inverseBindMatrices"].as_u64().unwrap() as usize).unwrap();
                let mats: Vec<DMat4> = joints
                    .iter()
                    .zip(ibm_raw.chunks_exact(16))
                    .map(|(&j, ibm)| world[j] * DMat4::from_cols_slice(ibm))
                    .collect();
                let mesh = &self.g.list("meshes")[mi as usize];
                for prim in mesh["primitives"].as_array().unwrap() {
                    let (pos, _) = self.g.numbers(prim["attributes"]["POSITION"].as_u64().unwrap() as usize).unwrap();
                    let (js, _) = self.g.numbers(prim["attributes"]["JOINTS_0"].as_u64().unwrap() as usize).unwrap();
                    let (ws, _) = self.g.numbers(prim["attributes"]["WEIGHTS_0"].as_u64().unwrap() as usize).unwrap();
                    let (idx, _) = self.g.numbers(prim["indices"].as_u64().unwrap() as usize).unwrap();
                    let pts: Vec<DVec3> = pos
                        .chunks_exact(3)
                        .zip(js.chunks_exact(4))
                        .zip(ws.chunks_exact(4))
                        .map(|((p, j), w)| {
                            let pd = DVec3::from_slice(p);
                            (0..4).filter(|&k| w[k] > 0.0).map(|k| mats[j[k] as usize].transform_point3(pd) * w[k]).sum()
                        })
                        .collect();
                    let tris: Vec<[usize; 3]> = idx.chunks_exact(3).map(|t| [t[0] as usize, t[1] as usize, t[2] as usize]).collect();
                    meshes.push((pts, tris));
                }
            }
            meshes
        };

        let rest = pose_pts(&rest_world);
        let mut worst = 1.0f64;
        for step in 0..=samples {
            let t = dur * step as f64 / samples as f64;
            let world = self.world_at(Some(clip_name), t);
            let posed = pose_pts(&world);
            for ((rpts, tris), (ppts, _)) in rest.iter().zip(&posed) {
                for &[a, b, c] in tris {
                    for (u, v) in [(a, b), (b, c), (c, a)] {
                        let l0 = rpts[u].distance(rpts[v]);
                        if l0 > 1e-6 {
                            worst = worst.max(ppts[u].distance(ppts[v]) / l0);
                        }
                    }
                }
            }
        }
        worst
    }

    fn planted_drift(&self, clip_name: &str, dur: f64, joint_name: &str, samples: usize) -> f64 {
        let Some(ji) = self.node_idx(joint_name) else { return f64::INFINITY };
        let mut min_y = f64::INFINITY;
        let mut pts = Vec::new();
        for step in 0..=samples {
            let t = dur * step as f64 / samples as f64;
            let p = self.world_at(Some(clip_name), t)[ji].w_axis.truncate();
            min_y = min_y.min(p.y);
            pts.push(p);
        }
        let mut max_drift = 0.0f64;
        let mut anchor: Option<DVec3> = None;
        for p in pts {
            if p.y <= min_y + 0.005 {
                let a = *anchor.get_or_insert(p);
                max_drift = max_drift.max((p - a).length());
            } else {
                anchor = None;
            }
        }
        max_drift
    }
}

// ============================================================================
// ITEM 4: Painted bone weights must follow a part that is moved later
// ============================================================================

#[test]
fn item4_painted_weights_follow_later_move_rotate_and_scale() {
    let t = Temp::new("item4");

    // 1. Move after weight_paint with "left" side filter:
    // A centered box spans x in [-0.1, +0.1]. Painting "left" before moving +0.5m along X
    // must keep ONLY the +X half of the moved box (x in [0.5, 0.6]) painted — NOT the whole box!
    let moved_script = r#"
let b = box(20cm, 1m, 20cm, 12) |> move(0m, 50cm, 0m) |> weight_paint("arm_l", 0.9, "left") |> move(50cm, 0m, 0m)
show b
skeleton rig on body {
  bone spine = [50cm, 10cm, 0cm] [50cm, 90cm, 0cm]
  bone arm_l on spine = [52cm, 60cm, 0cm] [58cm, 60cm, 0cm]
}
"#;
    let made = ParsedGlb::parse(&build_script(moved_script, &t.0).unwrap());
    let verts = made.vertex_weights_by_bone();
    let painted: Vec<_> = verts.iter().filter(|(_, m)| m.get("arm_l").copied().unwrap_or(0.0) > 0.85).collect();
    let unpainted: Vec<_> = verts.iter().filter(|(_, m)| m.get("arm_l").copied().unwrap_or(0.0) < 0.85).collect();
    assert!(!painted.is_empty(), "moved box lost its painted vertices");
    assert!(!unpainted.is_empty(), "moved box painted ALL vertices instead of following the part's original left half!");
    assert!(
        painted.iter().all(|(p, _)| p.x >= 0.499),
        "painted vertex slipped below moved midplane x=0.5"
    );
    assert!(
        unpainted.iter().all(|(p, _)| p.x <= 0.501),
        "unpainted vertex crossed moved midplane x=0.5"
    );

    // 2. Rotate + move + uniform scale after in_ball weight_paint:
    // Original box: centered at (0, 0.5, 0), size (0.2, 1.0, 0.2).
    // Scaled 1.5 -> size (0.3, 1.5, 0.3), center (0, 0.75, 0).
    // Rotated +90deg around Z -> center (-0.75, 0, 0), spans x in [-1.5, 0], y in [-0.15, 0.15].
    // Moved (+1, +2, 0) -> center (0.25, 2.0, 0), spans x in [-0.5, 1.0], y in [1.85, 2.15].
    // Original ball center (0, 0.85, 0) -> (-0.275, 2.0, 0).
    let xform_script = r#"
let b = box(20cm, 1m, 20cm, 12)
  |> move(0m, 50cm, 0m)
  |> weight_paint("arm_l", 0.95, in_ball(0m, 85cm, 0m, 20cm))
  |> scale(1.5)
  |> rotate_z(90deg)
  |> move(1m, 2m, 0m)
show b
skeleton rig on body {
  bone spine = [-40cm, 2m, 0cm] [90cm, 2m, 0cm]
  bone arm_l on spine = [-30cm, 2m, 0cm] [-10cm, 2m, 0cm]
}
"#;
    let made2 = ParsedGlb::parse(&build_script(xform_script, &t.0).unwrap());
    let verts2 = made2.vertex_weights_by_bone();
    let painted2: Vec<_> = verts2.iter().filter(|(_, m)| m.get("arm_l").copied().unwrap_or(0.0) > 0.9).collect();
    assert!(!painted2.is_empty(), "rotated/scaled/moved box lost its in_ball painted vertices!");
    let expected_center = DVec3::new(-0.275, 2.0, 0.0);
    for (p, _) in &painted2 {
        assert!(
            p.distance(expected_center) <= 0.30 + 0.16 * 1.5,
            "painted vertex {p:?} is too far from transformed ball center {expected_center:?}"
        );
    }

    // 3. Same painted shape copied and moved to two DIFFERENT places:
    let copy_script = r#"
let unit = box(20cm, 20cm, 20cm, 8) |> weight_paint("arm_l", 0.95, in_ball(0m, 10cm, 0m, 12cm))
show (unit |> move(40cm, 50cm, 0m)) + (unit |> move(-40cm, 50cm, 0m))
skeleton rig on body {
  bone spine = [40cm, 42cm, 0cm] [40cm, 58cm, 0cm]
  bone arm_l on spine = [-40cm, 42cm, 0cm] [-40cm, 58cm, 0cm]
}
"#;
    let made3 = ParsedGlb::parse(&build_script(copy_script, &t.0).unwrap());
    let verts3 = made3.vertex_weights_by_bone();
    let left_top = verts3.iter().filter(|(p, m)| p.x > 0.2 && p.y > 0.58 && m.get("arm_l").copied().unwrap_or(0.0) > 0.9).count();
    let right_top = verts3.iter().filter(|(p, m)| p.x < -0.2 && p.y > 0.58 && m.get("arm_l").copied().unwrap_or(0.0) > 0.9).count();
    assert!(left_top > 0 && right_top > 0, "both moved copies must keep their painted tops: left={left_top} right={right_top}");
}

#[test]
fn item5_scene_store_reports_unmatched_mirror_vertices() {
    let t = Temp::new("item5_scene");
    // Box shifted +0.3m along X so its entire +x side has no match on -x (only x in [-0.1..0] vs [0..0.7]).
    let script = r#"
show (box(20cm, 40cm, 20cm, 4) |> move(0m, 20cm, 0m))
   + (box(20cm, 20cm, 20cm, 4) |> move(-50cm, 20cm, 0m))
   |> weight_mirror()
skeleton rig on body {
  bone spine = [0cm, 5cm, 0cm] [0cm, 35cm, 0cm]
  both bone arm on spine = [0cm, 20cm, 0cm] [5cm, 20cm, 0cm]
}
"#;
    let (_bytes, store) = build_script_with_store(script, &t.0).unwrap();
    let warnings = store.state.rig.weight_warnings();
    assert!(!warnings.is_empty(), "expected SceneStore to record weight_mirror unmatched warning");
    assert!(warnings[0].contains("no match across x=0"), "{}", warnings[0]);
    assert!(!store.state.rig.mirror_reports.is_empty());
    let mr = &store.state.rig.mirror_reports[0];
    assert!(mr.unmatched > 0, "expected unmatched > 0 on asymmetric mesh");
    assert!(!mr.unmatched_vertices.is_empty());
    eprintln!("ITEM5_SCENE_WARNING={}", warnings[0]);
}

// ============================================================================
// ITEM 6: Empties and sockets below a bone must move with it in every clip
// ============================================================================

fn write_rig_with_sockets(path: &Path) {
    let mut g = GlbBuilder::default();
    let pos: Vec<f32> = vec![
        -0.1, 0.0, 0.0, 0.1, 0.0, 0.0, 0.0, 0.5, 0.0,
        -0.1, 0.5, 0.0, 0.1, 0.5, 0.0, 0.0, 1.0, 0.0,
    ];
    let js: Vec<u16> = vec![
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0,
    ];
    let ws: Vec<f32> = vec![1.0, 0.0, 0.0, 0.0].repeat(6);
    let idx: Vec<u16> = vec![0, 1, 2, 3, 4, 5];
    let pos_acc = g.floats(&pos, "VEC3");
    let js_acc = g.shorts(&js, "VEC4");
    let ws_acc = g.floats(&ws, "VEC4");
    let idx_acc = g.shorts(&idx, "SCALAR");

    let ibm: Vec<f32> = [
        DMat4::IDENTITY,
        DMat4::from_translation(DVec3::new(0.0, -0.5, 0.0)),
    ]
    .iter()
    .flat_map(|m| m.to_cols_array().map(|x| x as f32))
    .collect();
    let ibm_acc = g.floats(&ibm, "MAT4");

    let times = g.floats(&[0.0, 0.5, 1.0], "SCALAR");
    let q0 = DQuat::IDENTITY;
    let q1 = DQuat::from_rotation_z(std::f64::consts::FRAC_PI_2);
    let q2 = DQuat::from_rotation_z(std::f64::consts::PI);
    let rots: Vec<f32> = [q0, q1, q2].iter().flat_map(|q| q.to_array().map(|x| x as f32)).collect();
    let rot_acc = g.floats(&rots, "VEC4");

    // Socket child also has its own local animation relative to the mount empty
    let s_trans = g.floats(&[0.0, 0.0, 0.1, 0.0, 0.0, 0.3, 0.0, 0.0, 0.1], "VEC3");
    let s_trans_acc = s_trans;

    let doc = json!({
        "scene": 0,
        "scenes": [{"nodes": [0, 2]}],
        "nodes": [
            {"name": "root_bone", "children": [1]},
            {"name": "arm_bone", "translation": [0.0, 0.5, 0.0], "children": [3]},
            {"name": "body_mesh", "mesh": 0, "skin": 0},
            {"name": "mount_socket", "translation": [0.0, 0.4, 0.0], "children": [4]},
            {"name": "tip_socket", "translation": [0.2, 0.0, 0.1]}
        ],
        "meshes": [{
            "name": "body",
            "primitives": [{"attributes": {"POSITION": pos_acc, "JOINTS_0": js_acc, "WEIGHTS_0": ws_acc}, "indices": idx_acc}]
        }],
        "skins": [{"name": "rig", "joints": [0, 1], "inverseBindMatrices": ibm_acc}],
        "animations": [{
            "name": "swing",
            "samplers": [
                {"input": times, "interpolation": "LINEAR", "output": rot_acc},
                {"input": times, "interpolation": "LINEAR", "output": s_trans_acc}
            ],
            "channels": [
                {"sampler": 0, "target": {"node": 1, "path": "rotation"}},
                {"sampler": 1, "target": {"node": 4, "path": "translation"}}
            ]
        }]
    });
    g.write(path, doc);
}

#[test]
fn item6_empties_and_sockets_below_bone_move_in_every_clip() {
    let t = Temp::new("item6");
    let src_path = t.0.join("sockets.glb");
    write_rig_with_sockets(&src_path);
    let src_bytes = fs::read(&src_path).unwrap();
    let src = ParsedGlb::parse(&src_bytes);

    let out_bytes = build_script("show import(\"sockets.glb\")\n", &t.0).unwrap();
    let dst = ParsedGlb::parse(&out_bytes);

    // Hierarchy check: mount_socket must remain child of arm_bone, tip_socket child of mount_socket
    let mount_idx = dst.node_idx("mount_socket").expect("mount_socket present in exported GLB");
    let tip_idx = dst.node_idx("tip_socket").expect("tip_socket present in exported GLB");
    assert_eq!(dst.parent_name(mount_idx), Some("arm_bone"), "mount_socket must stay parented to arm_bone");
    assert_eq!(dst.parent_name(tip_idx), Some("mount_socket"), "tip_socket must stay parented to mount_socket");

    // World transform check at t=0, t=mid (0.5), t=end (1.0)
    let src_mount = src.node_idx("mount_socket").unwrap();
    let src_tip = src.node_idx("tip_socket").unwrap();
    for time in [0.0, 0.25, 0.5, 0.75, 1.0] {
        let sw = src.world_at(Some("swing"), time);
        let dw = dst.world_at(Some("swing"), time);
        let sp_m = sw[src_mount].w_axis.truncate();
        let dp_m = dw[mount_idx].w_axis.truncate();
        let sp_t = sw[src_tip].w_axis.truncate();
        let dp_t = dw[tip_idx].w_axis.truncate();
        assert!(
            sp_m.distance(dp_m) < 1e-4,
            "mount_socket diverged at t={time}: src={sp_m:?} dst={dp_m:?}"
        );
        assert!(
            sp_t.distance(dp_t) < 1e-4,
            "tip_socket diverged at t={time}: src={sp_t:?} dst={dp_t:?}"
        );
    }
}

// ============================================================================
// ITEM 7: Deeply nested rigged imports stay fast & respect 512 MB budget
// ============================================================================

fn write_deep_rig_glb(path: &Path, depth: usize, extra_clips: usize) {
    let mut g = GlbBuilder::default();
    let pos = g.floats(&[0.0, 0.0, 0.0, 0.1, 0.0, 0.0, 0.0, 0.1, 0.0], "VEC3");
    let js = g.shorts(&[0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0], "VEC4");
    let ws = g.floats(&[1.0, 0.0, 0.0, 0.0].repeat(3), "VEC4");
    let idx = g.shorts(&[0, 1, 2], "SCALAR");

    let mut nodes = Vec::with_capacity(depth + 3);
    for i in 0..depth {
        nodes.push(json!({
            "name": format!("nest_{i}"),
            "translation": [0.0, 0.01, 0.0],
            "rotation": [0.0, 0.0, 0.008726535, 0.999961923],
            "children": [i + 1]
        }));
    }
    let j0 = depth;
    let j1 = depth + 1;
    let mesh_node = depth + 2;
    nodes.push(json!({"name": "j0", "translation": [0.0, 0.0, 0.0], "children": [j1]}));
    nodes.push(json!({"name": "j1", "translation": [0.0, 0.1, 0.0]}));
    nodes.push(json!({"name": "mesh_node", "mesh": 0, "skin": 0}));

    let mut world_j0 = DMat4::IDENTITY;
    for _ in 0..depth {
        let local = DMat4::from_rotation_translation(
            DQuat::from_xyzw(0.0, 0.0, 0.008726535, 0.999961923).normalize(),
            DVec3::new(0.0, 0.01, 0.0),
        );
        world_j0 *= local;
    }
    let world_j1 = world_j0 * DMat4::from_translation(DVec3::new(0.0, 0.1, 0.0));
    let ibm: Vec<f32> = [world_j0.inverse(), world_j1.inverse()]
        .iter()
        .flat_map(|m| m.to_cols_array().map(|x| x as f32))
        .collect();
    let ibm_acc = g.floats(&ibm, "MAT4");

    let times = g.floats(&[0.0, 1.0], "SCALAR");
    let rots = g.floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.3826834, 0.9238795], "VEC4");
    let mut anims = Vec::with_capacity(extra_clips);
    for c in 0..extra_clips {
        anims.push(json!({
            "name": format!("clip_{c}"),
            "samplers": [{"input": times, "interpolation": "LINEAR", "output": rots}],
            "channels": [
                {"sampler": 0, "target": {"node": j1, "path": "rotation"}},
                {"sampler": 0, "target": {"node": depth / 2, "path": "rotation"}}
            ]
        }));
    }

    let doc = json!({
        "scene": 0,
        "scenes": [{"nodes": [0, mesh_node]}],
        "nodes": nodes,
        "meshes": [{"name": "m", "primitives": [{"attributes": {"POSITION": pos, "JOINTS_0": js, "WEIGHTS_0": ws}, "indices": idx}]}],
        "skins": [{"name": "s", "joints": [j0, j1], "inverseBindMatrices": ibm_acc}],
        "animations": anims,
    });
    g.write(path, doc);
}

#[test]
fn item7_deep_nested_rig_import_is_fast_and_enforces_budget() {
    let t = Temp::new("item7");
    for depth in [64usize, 256usize, 1024usize] {
        let fname = format!("deep_{depth}.glb");
        let p = t.0.join(&fname);
        write_deep_rig_glb(&p, depth, 16);
        let t0 = Instant::now();
        let script = format!("show import(\"{fname}\")\n");
        let (out, _, [t_compile, t_apply, t_export]) = build_script_timed(&script, &t.0).expect("deep rig builds");
        let dt = t0.elapsed();
        let parsed = ParsedGlb::parse(&out);
        assert_eq!(parsed.g.list("animations").len(), 16);
        assert!(parsed.node_idx("j0").is_some() && parsed.node_idx("j1").is_some());
        eprintln!(
            "ITEM7_METRIC depth={depth} wall_ms={:.2} compile_ms={t_compile:.2} apply_ms={t_apply:.2} export_ms={t_export:.2} out_bytes={}",
            dt.as_secs_f64() * 1000.0,
            out.len()
        );
        // Assert compile/import stays well under 10 s in debug builds even at depth 1024 on a busy PC.
        assert!(t_compile < 10_000.0, "deep rig depth={depth} compile/import too slow: {t_compile:.2} ms");
    }

    // Budget refusal test through the real public import("...") path: a tiny .gltf declaring
    // 600 MB of buffer bytes must be refused cleanly with a plain reason (zero panic/OOM).
    let huge_gltf = t.0.join("huge_budget.gltf");
    let huge_doc = json!({
        "asset": {"version": "2.0"},
        "buffers": [{"byteLength": 600_000_000u64}],
        "skins": [{"name": "rig", "joints": [0]}],
        "nodes": [{"name": "root"}]
    });
    fs::write(&huge_gltf, huge_doc.to_string()).unwrap();
    let err = build_script("show import(\"huge_budget.gltf\")\n", &t.0)
        .err()
        .expect("should refuse when declared buffers exceed 512 MB budget");
    assert!(
        err.to_lowercase().contains("budget") && err.contains("512.0 MB"),
        "expected plain human-readable 512 MB budget message, got: {err}"
    );
    eprintln!("ITEM7_REFUSAL={err}");
}

// ============================================================================
// ITEM 8: End-to-end round-trip on all 5 rig archetypes
// ============================================================================

fn make_chain_rig_glb(
    path: &Path,
    bone_defs: &[(&str, Option<usize>, [f64; 3])],
    tris_per_bone: &[(usize, [f64; 3], [f64; 3])],
    sockets: &[(&str, usize, [f64; 3])],
    clip_name: &str,
    dur: f64,
    tracks: &[(usize, &str, Vec<f64>, Vec<f64>)],
) {
    let mut g = GlbBuilder::default();
    let mut world = vec![DMat4::IDENTITY; bone_defs.len()];
    for (i, &(_, parent, tr)) in bone_defs.iter().enumerate() {
        let local = DMat4::from_translation(DVec3::from_array(tr));
        world[i] = match parent {
            Some(p) => world[p] * local,
            None => local,
        };
    }

    let mut pos = Vec::<f32>::new();
    let mut js = Vec::<u16>::new();
    let mut ws = Vec::<f32>::new();
    let mut idx = Vec::<u16>::new();
    let mut vi = 0u16;
    for &(bi, a, b) in tris_per_bone {
        let p0 = DVec3::from_array(a);
        let p1 = DVec3::from_array(b);
        let d = (p1 - p0).normalize_or_zero();
        let side = d.any_orthonormal_vector() * 0.04;
        for pt in [p0 - side, p0 + side, p1 + side, p1 - side] {
            pos.extend(pt.as_vec3().to_array());
            js.extend([bi as u16, 0, 0, 0]);
            ws.extend([1.0, 0.0, 0.0, 0.0]);
        }
        idx.extend([vi, vi + 1, vi + 2, vi, vi + 2, vi + 3]);
        vi += 4;
    }

    let pos_acc = g.floats(&pos, "VEC3");
    let js_acc = g.shorts(&js, "VEC4");
    let ws_acc = g.floats(&ws, "VEC4");
    let idx_acc = g.shorts(&idx, "SCALAR");
    let ibm: Vec<f32> = world.iter().flat_map(|m| m.inverse().to_cols_array().map(|x| x as f32)).collect();
    let ibm_acc = g.floats(&ibm, "MAT4");

    let n_bones = bone_defs.len();
    let mesh_node_idx = n_bones;
    let first_socket_idx = n_bones + 1;

    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n_bones];
    let mut scene_roots = vec![mesh_node_idx];
    for (i, &(_, parent, _)) in bone_defs.iter().enumerate() {
        match parent {
            Some(p) => children[p].push(i),
            None => scene_roots.push(i),
        }
    }
    for (si, &(_, parent, _)) in sockets.iter().enumerate() {
        children[parent].push(first_socket_idx + si);
    }

    let mut nodes: Vec<Value> = bone_defs
        .iter()
        .enumerate()
        .map(|(i, &(name, _, tr))| {
            let mut n = json!({"name": name, "translation": tr});
            if !children[i].is_empty() {
                n["children"] = json!(children[i]);
            }
            n
        })
        .collect();
    nodes.push(json!({"name": "mesh", "mesh": 0, "skin": 0}));
    for &(sname, _, tr) in sockets {
        nodes.push(json!({"name": sname, "translation": tr}));
    }

    let mut samplers = Vec::new();
    let mut channels = Vec::new();
    for (ni, path, times_v, vals_v) in tracks {
        let t32: Vec<f32> = times_v.iter().map(|&x| x as f32).collect();
        let v32: Vec<f32> = vals_v.iter().map(|&x| x as f32).collect();
        let t_acc = g.floats(&t32, "SCALAR");
        let kind = if *path == "rotation" { "VEC4" } else { "VEC3" };
        let v_acc = g.floats(&v32, kind);
        let s_idx = samplers.len();
        samplers.push(json!({"input": t_acc, "interpolation": "LINEAR", "output": v_acc}));
        channels.push(json!({"sampler": s_idx, "target": {"node": ni, "path": path}}));
    }

    let joints: Vec<usize> = (0..n_bones).collect();
    let doc = json!({
        "scene": 0,
        "scenes": [{"nodes": scene_roots}],
        "nodes": nodes,
        "meshes": [{"name": "body", "primitives": [{"attributes": {"POSITION": pos_acc, "JOINTS_0": js_acc, "WEIGHTS_0": ws_acc}, "indices": idx_acc}]}],
        "skins": [{"name": "rig", "joints": joints, "inverseBindMatrices": ibm_acc}],
        "animations": [{"name": clip_name, "samplers": samplers, "channels": channels}],
    });
    let _ = dur;
    g.write(path, doc);
}

fn assert_round_trip_exact(
    label: &str,
    src_bytes: &[u8],
    dir: &Path,
    expected_clip: &str,
    planted_joint: Option<&str>,
    sockets: &[&str],
) {
    let t0 = Instant::now();
    let dst_bytes = round_trip_glb(src_bytes, dir, label).expect("round trip succeeds");
    let dt = t0.elapsed();

    let src = ParsedGlb::parse(src_bytes);
    let dst = ParsedGlb::parse(&dst_bytes);

    // 1. Exact same bones (names, count, parent hierarchy) — attached sockets are preserved
    // as child nodes of their parent bone inside the skeleton.
    let sb = src.bone_map();
    let db = dst.bone_map();
    assert_eq!(
        db.len(),
        sb.len() + sockets.len(),
        "{label}: unexpected bone/socket count!\nsrc={sb:?}\ndst={db:?}"
    );
    for (bname, sparent) in &sb {
        assert_eq!(
            db.get(bname),
            Some(sparent),
            "{label}: bone '{bname}' hierarchy changed!\nsrc={sb:?}\ndst={db:?}"
        );
    }
    for &sname in sockets {
        let si = src.node_idx(sname).unwrap();
        let di = dst.node_idx(sname).unwrap_or_else(|| panic!("{label}: socket '{sname}' missing"));
        assert_eq!(
            dst.parent_name(di),
            src.parent_name(si),
            "{label}: socket '{sname}' parent changed"
        );
    }

    // 2. Exact same clips (names, duration, animated bone coverage)
    let sc = src.clip_info();
    let dc = dst.clip_info();
    assert_eq!(sc.len(), dc.len(), "{label}: clip count changed");
    for (cname, (sdur, snodes)) in &sc {
        let (ddur, dnodes) = dc.get(cname).unwrap_or_else(|| panic!("{label}: missing clip {cname}"));
        assert!((sdur - ddur).abs() < 1e-4, "{label}/{cname}: duration changed {sdur} -> {ddur}");
        assert_eq!(snodes, dnodes, "{label}/{cname}: animated bone coverage changed");
    }

    let dur = sc[expected_clip].0;

    // 3. Planted foot / tire check (zero drift while planted)
    if let Some(pj) = planted_joint {
        let drift = dst.planted_drift(expected_clip, dur, pj, 24);
        assert!(drift < 0.002, "{label}: planted joint '{pj}' drifted {drift:.6} m");
    }

    // 4. Zero stretched skin
    let stretch = dst.max_edge_stretch(expected_clip, dur, 16);
    assert!(stretch <= 1.001, "{label}: skin stretched! max edge ratio = {stretch:.5}");

    // 5. Parented sockets move identically with source at t=0, t=mid, t=end
    for &sname in sockets {
        let si = src.node_idx(sname).unwrap();
        let di = dst.node_idx(sname).unwrap_or_else(|| panic!("{label}: socket '{sname}' missing"));
        for frac in [0.0, 0.5, 1.0] {
            let t = dur * frac;
            let sp = src.world_at(Some(expected_clip), t)[si].w_axis.truncate();
            let dp = dst.world_at(Some(expected_clip), t)[di].w_axis.truncate();
            assert!(sp.distance(dp) < 1e-4, "{label}: socket '{sname}' drifted at t={t}: {sp:?} vs {dp:?}");
        }
    }

    eprintln!(
        "ITEM8_METRIC archetype={label} bones={} clips={} sockets={} stretch={stretch:.5} wall_ms={:.2} bytes={}",
        db.len(),
        dc.len(),
        sockets.len(),
        dt.as_secs_f64() * 1000.0,
        dst_bytes.len()
    );
}

#[test]
fn item8_round_trip_five_rig_archetypes() {
    let t = Temp::new("item8");
    let q_id = [0.0, 0.0, 0.0, 1.0];
    let q_rx = |a: f64| DQuat::from_rotation_x(a).to_array();
    let q_ry = |a: f64| DQuat::from_rotation_y(a).to_array();
    let q_rz = |a: f64| DQuat::from_rotation_z(a).to_array();
    let times = vec![0.0, 0.5, 1.0];

    // 1. Person (biped humanoid with hips/spine/head/arms/legs + walk clip)
    let p_path = t.0.join("person.glb");
    let person_bones = [
        ("hips", None, [0.0, 1.0, 0.0]),
        ("spine", Some(0), [0.0, 0.4, 0.0]),
        ("head", Some(1), [0.0, 0.3, 0.0]),
        ("arm_l", Some(1), [0.25, 0.1, 0.0]),
        ("arm_r", Some(1), [-0.25, 0.1, 0.0]),
        ("leg_l", Some(0), [0.1, -0.1, 0.0]),
        ("foot_l", Some(5), [0.0, -0.9, 0.0]),
        ("leg_r", Some(0), [-0.1, -0.1, 0.0]),
        ("foot_r", Some(7), [0.0, -0.9, 0.0]),
    ];
    let person_tris = [
        (0, [0.0, 0.9, 0.0], [0.0, 1.1, 0.0]),
        (1, [0.0, 1.1, 0.0], [0.0, 1.4, 0.0]),
        (2, [0.0, 1.4, 0.0], [0.0, 1.7, 0.0]),
        (3, [0.25, 1.5, 0.0], [0.55, 1.5, 0.0]),
        (4, [-0.25, 1.5, 0.0], [-0.55, 1.5, 0.0]),
        (5, [0.1, 0.9, 0.0], [0.1, 0.0, 0.0]),
        (7, [-0.1, 0.9, 0.0], [-0.1, 0.0, 0.0]),
    ];
    let person_tracks = vec![
        (3, "rotation", times.clone(), [q_rx(0.0), q_rx(0.4), q_rx(0.0)].concat()),
        (4, "rotation", times.clone(), [q_rx(0.0), q_rx(-0.4), q_rx(0.0)].concat()),
        (5, "rotation", times.clone(), [q_rx(0.0), q_rx(-0.3), q_rx(0.0)].concat()),
        // foot_r planted at rest while leg_l steps
        (8, "translation", times.clone(), vec![0.0, -0.9, 0.0, 0.0, -0.9, 0.0, 0.0, -0.9, 0.0]),
    ];
    make_chain_rig_glb(&p_path, &person_bones, &person_tris, &[], "walk", 1.0, &person_tracks);
    assert_round_trip_exact("person", &fs::read(&p_path).unwrap(), &t.0, "walk", Some("foot_r"), &[]);

    // 2. Four-legged animal (quadruped with spine/tail/4 legs + trot clip)
    let q_path = t.0.join("quadruped.glb");
    let quad_bones = [
        ("pelvis", None, [0.0, 0.6, -0.3]),
        ("chest", Some(0), [0.0, 0.0, 0.6]),
        ("tail", Some(0), [0.0, 0.05, -0.25]),
        ("leg_fl", Some(1), [0.15, -0.1, 0.0]),
        ("paw_fl", Some(3), [0.0, -0.5, 0.0]),
        ("leg_fr", Some(1), [-0.15, -0.1, 0.0]),
        ("leg_bl", Some(0), [0.15, -0.1, 0.0]),
        ("leg_br", Some(0), [-0.15, -0.1, 0.0]),
    ];
    let quad_tris = [
        (0, [0.0, 0.6, -0.3], [0.0, 0.6, 0.3]),
        (2, [0.0, 0.65, -0.55], [0.0, 0.75, -0.85]),
        (3, [0.15, 0.5, 0.3], [0.15, 0.0, 0.3]),
        (5, [-0.15, 0.5, 0.3], [-0.15, 0.0, 0.3]),
        (6, [0.15, 0.5, -0.3], [0.15, 0.0, -0.3]),
        (7, [-0.15, 0.5, -0.3], [-0.15, 0.0, -0.3]),
    ];
    let quad_tracks = vec![
        (2, "rotation", times.clone(), [q_ry(0.0), q_ry(0.35), q_ry(0.0)].concat()),
        (5, "rotation", times.clone(), [q_rx(0.0), q_rx(0.3), q_rx(0.0)].concat()),
        (6, "rotation", times.clone(), [q_rx(0.0), q_rx(0.3), q_rx(0.0)].concat()),
        // paw_fl planted
        (4, "translation", times.clone(), vec![0.0, -0.5, 0.0, 0.0, -0.5, 0.0, 0.0, -0.5, 0.0]),
    ];
    make_chain_rig_glb(&q_path, &quad_bones, &quad_tris, &[], "trot", 1.0, &quad_tracks);
    assert_round_trip_exact("quadruped", &fs::read(&q_path).unwrap(), &t.0, "trot", Some("paw_fl"), &[]);

    // 3. Fish (spine chain + pectoral/caudal fins + swim clip)
    let f_path = t.0.join("fish.glb");
    let fish_bones = [
        ("head", None, [0.0, 0.5, 0.4]),
        ("body_1", Some(0), [0.0, 0.0, -0.3]),
        ("body_2", Some(1), [0.0, 0.0, -0.3]),
        ("tail_fin", Some(2), [0.0, 0.0, -0.25]),
        ("fin_l", Some(0), [0.12, -0.05, -0.1]),
        ("fin_r", Some(0), [-0.12, -0.05, -0.1]),
    ];
    let fish_tris = [
        (0, [0.0, 0.5, 0.4], [0.0, 0.5, 0.1]),
        (1, [0.0, 0.5, 0.1], [0.0, 0.5, -0.2]),
        (2, [0.0, 0.5, -0.2], [0.0, 0.5, -0.45]),
        (3, [0.0, 0.5, -0.45], [0.0, 0.5, -0.7]),
        (4, [0.12, 0.45, 0.3], [0.25, 0.4, 0.2]),
        (5, [-0.12, 0.45, 0.3], [-0.25, 0.4, 0.2]),
    ];
    let fish_tracks = vec![
        (1, "rotation", times.clone(), [q_id, q_ry(0.25), q_id].concat()),
        (2, "rotation", times.clone(), [q_id, q_ry(-0.35), q_id].concat()),
        (3, "rotation", times.clone(), [q_id, q_ry(0.5), q_id].concat()),
        (4, "rotation", times.clone(), [q_id, q_rz(0.3), q_id].concat()),
        (5, "rotation", times.clone(), [q_id, q_rz(-0.3), q_id].concat()),
    ];
    make_chain_rig_glb(&f_path, &fish_bones, &fish_tris, &[], "swim", 1.0, &fish_tracks);
    assert_round_trip_exact("fish", &fs::read(&f_path).unwrap(), &t.0, "swim", None, &[]);

    // 4. Machine with pistons (prismatic sliding piston joints + parented nozzle socket)
    let m_path = t.0.join("piston_machine.glb");
    let mach_bones = [
        ("base", None, [0.0, 0.0, 0.0]),
        ("cylinder_housing", Some(0), [0.0, 0.4, 0.0]),
        ("piston_rod", Some(1), [0.0, 0.4, 0.0]),
        ("actuator_head", Some(2), [0.0, 0.2, 0.0]),
    ];
    let mach_tris = [
        (0, [0.0, 0.0, 0.0], [0.0, 0.4, 0.0]),
        (1, [0.0, 0.4, 0.0], [0.0, 0.8, 0.0]),
        (2, [0.0, 0.8, 0.0], [0.0, 1.0, 0.0]),
        (3, [0.0, 1.0, 0.0], [0.2, 1.0, 0.0]),
    ];
    let mach_sockets = [("tool_socket", 3, [0.25, 0.0, 0.0])];
    let mach_tracks = vec![
        // Prismatic stroke: rod slides +0.35m along Y and returns
        (2, "translation", times.clone(), vec![0.0, 0.4, 0.0, 0.0, 0.75, 0.0, 0.0, 0.4, 0.0]),
        // Base stays planted
        (0, "translation", times.clone(), vec![0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
    ];
    make_chain_rig_glb(&m_path, &mach_bones, &mach_tris, &mach_sockets, "stroke", 1.0, &mach_tracks);
    assert_round_trip_exact("piston_machine", &fs::read(&m_path).unwrap(), &t.0, "stroke", Some("base"), &["tool_socket"]);

    // 5. Vehicle with suspension (chassis/strut/wheel + bounce/steer + wheel_hub_socket)
    let v_path = t.0.join("vehicle_suspension.glb");
    let veh_bones = [
        ("chassis", None, [0.0, 0.6, 0.0]),
        ("strut_fl", Some(0), [0.7, -0.1, 1.0]),
        ("wheel_fl", Some(1), [0.1, -0.2, 0.0]),
        ("strut_fr", Some(0), [-0.7, -0.1, 1.0]),
        ("wheel_fr", Some(3), [-0.1, -0.2, 0.0]),
        ("wheel_rl", Some(0), [0.8, -0.3, -1.0]),
        ("wheel_rr", Some(0), [-0.8, -0.3, -1.0]),
    ];
    let veh_tris = [
        (0, [0.0, 0.6, -1.0], [0.0, 0.6, 1.0]),
        (2, [0.8, 0.3, 0.8], [0.8, 0.3, 1.2]),
        (4, [-0.8, 0.3, 0.8], [-0.8, 0.3, 1.2]),
        (5, [0.8, 0.3, -1.2], [0.8, 0.3, -0.8]),
        (6, [-0.8, 0.3, -1.2], [-0.8, 0.3, -0.8]),
    ];
    let veh_sockets = [("wheel_hub_fl_socket", 2, [0.15, 0.0, 0.0])];
    let veh_tracks = vec![
        // Chassis bounces while front tire hub translates oppositely to stay planted on road
        (0, "translation", times.clone(), vec![0.0, 0.6, 0.0, 0.0, 0.72, 0.0, 0.0, 0.6, 0.0]),
        (1, "translation", times.clone(), vec![0.7, -0.1, 1.0, 0.7, -0.22, 1.0, 0.7, -0.1, 1.0]),
        (2, "rotation", times.clone(), [q_id, q_ry(0.35), q_id].concat()),
        (4, "rotation", times.clone(), [q_id, q_ry(0.35), q_id].concat()),
    ];
    make_chain_rig_glb(&v_path, &veh_bones, &veh_tris, &veh_sockets, "bounce", 1.0, &veh_tracks);
    assert_round_trip_exact("vehicle_suspension", &fs::read(&v_path).unwrap(), &t.0, "bounce", Some("wheel_fl"), &["wheel_hub_fl_socket"]);
}
