//! Real Vulkan readback. Use REZE_TEST_SOFTWARE_VULKAN=1 for a CPU driver or
//! REZE_NO_CARD=1 to skip hardware drawing on a machine without a GPU.

use std::path::Path;

use glam::Vec3;
use reze_view::gpu::{Camera, Gpu, Look, Scene};
use reze_view::model::{Limits, Model};
use reze_view::sky::{Light, Sky};
use serde_json::{json, Value};

const LIMITS: Limits = Limits { texture_pixels: 1024, texture_bytes: 64 << 20, model_bytes: 64 << 20 };

/// A list of numbers going into the file's data, and the entries that describe it.
#[derive(Default)]
struct Maker {
    bin: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
}

impl Maker {
    fn add(&mut self, kind: &str, component: u32, count: usize, bytes: Vec<u8>) -> usize {
        self.views.push(json!({"buffer": 0, "byteOffset": self.bin.len(), "byteLength": bytes.len()}));
        self.bin.extend(bytes);
        self.bin.resize(self.bin.len().next_multiple_of(4), 0);
        self.accessors.push(json!({"bufferView": self.views.len() - 1, "componentType": component, "count": count, "type": kind}));
        self.accessors.len() - 1
    }
    fn floats(&mut self, kind: &str, parts: usize, v: &[f32]) -> usize {
        self.add(kind, 5126, v.len() / parts, v.iter().flat_map(|f| f.to_le_bytes()).collect())
    }
    fn file(self, mut j: Value) -> Vec<u8> {
        j["asset"] = json!({"version": "2.0"});
        j["buffers"] = json!([{"byteLength": self.bin.len()}]);
        j["bufferViews"] = json!(self.views);
        j["accessors"] = json!(self.accessors);
        let mut text = j.to_string().into_bytes();
        text.resize(text.len().next_multiple_of(4), b' ');
        let mut out = b"glTF\x02\0\0\0".to_vec();
        out.extend((28 + text.len() as u32 + self.bin.len() as u32).to_le_bytes());
        out.extend((text.len() as u32).to_le_bytes());
        out.extend(b"JSON");
        out.extend(text);
        out.extend((self.bin.len() as u32).to_le_bytes());
        out.extend(b"BIN\0");
        out.extend(self.bin);
        out
    }
}

/// A box from -1 to 1 without normals, so its faces come out flat.
fn cube(m: &mut Maker) -> Value {
    let pos: Vec<f32> = (0..8).flat_map(|i| [i & 1, i >> 1 & 1, i >> 2 & 1].map(|b| b as f32 * 2.0 - 1.0)).collect();
    let idx: [u16; 36] = [0, 4, 6, 0, 6, 2, 1, 3, 7, 1, 7, 5, 0, 1, 5, 0, 5, 4, 2, 6, 7, 2, 7, 3, 0, 2, 3, 0, 3, 1, 4, 5, 7, 4, 7, 6];
    let p = m.floats("VEC3", 3, &pos);
    let i = m.add("SCALAR", 5123, 36, idx.iter().flat_map(|v| v.to_le_bytes()).collect());
    json!({"attributes": {"POSITION": p}, "indices": i, "material": 0})
}

fn paint(color: [f32; 4]) -> Value {
    json!({"pbrMetallicRoughness": {"baseColorFactor": color, "metallicFactor": 0.0, "roughnessFactor": 0.6}})
}

fn load(file: Vec<u8>) -> Model {
    Model::load(file, Path::new(""), LIMITS).expect("a good file")
}

/// Two boxes sharing one mesh; a clip lifts the second one by 4 in one second.
fn lifted() -> Vec<u8> {
    lifted_with_parent(false)
}

fn lifted_with_parent(parent: bool) -> Vec<u8> {
    let mut m = Maker::default();
    let shape = cube(&mut m);
    let times = m.floats("SCALAR", 1, &[0.0, 1.0]);
    let places = m.floats("VEC3", 3, &[5.0, 0.0, 0.0, 5.0, 4.0, 0.0]);
    let mut nodes = vec![
        json!({"name": "left box", "mesh": 0}),
        json!({"name": "right_box", "mesh": 0, "translation": [5, 0, 0]}),
    ];
    if parent {
        nodes.push(json!({"name": "lift_arm", "children": [1], "translation": [3, 0, 0]}));
    }
    let root = if parent { 2 } else { 1 };
    m.file(json!({
        "scene": 0, "scenes": [{"nodes": [0, root]}],
        "nodes": nodes,
        "meshes": [{"primitives": [shape]}],
        "materials": [paint([0.8, 0.05, 0.05, 1.0])],
        "animations": [{"name": "lift", "channels": [{"sampler": 0, "target": {"node": 1, "path": "translation"}}], "samplers": [{"input": times, "output": places}]}],
    }))
}

#[test]
fn quick_closeup_tracks_the_selected_copy_at_the_requested_pose() {
    use reze_view::tiles::prepare;
    for (at, y) in [(0.0, 0.0), (0.5, 2.0), (1.0, 4.0), (2.0, 4.0)] {
        let scene = prepare(lifted(), Some("lift"), at, Some("right_box")).unwrap();
        let b = scene.part.expect("the moving box");
        assert!((b.center() - Vec3::new(5.0, y, 0.0)).length() < 1e-4);
        assert!((b.size() - Vec3::splat(2.0)).length() < 1e-4);
    }
    let group = prepare(lifted_with_parent(true), Some("lift"), 0.5, Some("lift_arm")).unwrap();
    assert!((group.part.unwrap().center() - Vec3::new(8.0, 2.0, 0.0)).length() < 1e-4);
    let other = prepare(lifted(), Some("lift"), 1.0, Some("left box")).unwrap();
    assert!(other.part.unwrap().center().length() < 1e-4);
    assert!(prepare(lifted(), Some("lift"), 1.0, None).unwrap().part.is_none());
}

#[test]
fn morph_weights_belong_to_nodes() {
    let mut b = Maker::default();
    let mut shape = cube(&mut b);
    let delta = b.floats("VEC3", 3, &[0.0, 0.0, 3.0].repeat(8));
    shape["targets"] = json!([{"POSITION": delta}]);
    let mut m = load(b.file(json!({
        "scenes": [{"nodes": [0, 1]}],
        "nodes": [{"mesh": 0, "weights": [0]}, {"mesh": 0, "weights": [1]}],
        "meshes": [{"primitives": [shape]}], "materials": [paint([1.0; 4])]
    })));
    for _ in 0..2 {
        let (pose, _) = m.pose(None);
        let a = m.prims[pose.placed[0].prim as usize].shape;
        let b = m.prims[pose.placed[1].prim as usize].shape;
        assert_ne!(a.base, b.base);
        assert_eq!((a.origin[2], b.origin[2]), (-1.0, 2.0));
    }
}

#[test]
fn clips_move_parts_and_shared_shapes_are_kept_once() {
    let mut m = load(lifted());
    assert_eq!(m.prims.len(), 1);
    let (pose, _) = m.pose(None);
    assert_eq!(pose.placed.len(), 2);
    assert!((pose.bounds().hi - Vec3::new(6.0, 1.0, 1.0)).length() < 1e-4);
    let (pose, _) = m.pose(Some((0, 0.5)));
    assert!((pose.bounds().hi.y - 3.0).abs() < 1e-4, "{:?}", pose.bounds().hi);
    assert_eq!(m.find("RIGHT box"), [false, true]);
    assert_eq!(m.clips[0].seconds, 1.0);
}

#[test]
fn stills_and_once_clips_hold_the_last_pose_while_a_film_can_repeat() {
    let mut b = Maker::default();
    let shape = cube(&mut b);
    let times = b.floats("SCALAR", 1, &[0.0, 1.0]);
    let places = b.floats("VEC3", 3, &[0.0, 0.0, 0.0, 0.0, 4.0, 0.0]);
    let lift = json!({"name": "lift", "channels": [{"sampler": 0, "target": {"node": 0, "path": "translation"}}], "samplers": [{"input": times, "output": places}]});
    let mut once = lift.clone();
    once["name"] = json!("Lift");
    once["extras"] = json!({"loop": false});
    let mut m = load(b.file(json!({
        "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": [shape]}], "materials": [paint([1.0; 4])],
        "animations": [lift, once]
    })));
    let mut height = |clip: &str, at: f32, sequence: bool| {
        let moment = m.clip_moment(Some(clip), at, sequence).unwrap();
        m.pose(moment).0.bounds().hi.y
    };
    assert!((height("lift", 1.25, false) - 5.0).abs() < 1e-4);
    assert!((height("lift", 1.25, true) - 2.0).abs() < 1e-4);
    assert!((height("Lift", 1.25, true) - 5.0).abs() < 1e-4);
    assert!((height("0", 1.0, true) - 5.0).abs() < 1e-4);
    assert!((height("1", 0.5, true) - 3.0).abs() < 1e-4);
}

#[test]
fn joints_bend_and_weights_shape() {
    let mut m = Maker::default();
    let mut shape = cube(&mut m);
    let j = m.add("VEC4", 5121, 8, (0..8).flat_map(|i| [(i >> 1 & 1) as u8, 0, 0, 0]).collect());
    let w = m.floats("VEC4", 4, &[1.0, 0.0, 0.0, 0.0].repeat(8));
    shape["attributes"]["JOINTS_0"] = json!(j);
    shape["attributes"]["WEIGHTS_0"] = json!(w);
    let mut other = shape.clone();
    let grow = m.floats("VEC3", 3, &[0.0, 0.0, 3.0].repeat(8));
    other["attributes"].as_object_mut().unwrap().retain(|k, _| k == "POSITION");
    other["targets"] = json!([{"POSITION": grow}]);
    shape["targets"] = json!([{"POSITION": grow}]);
    let file = m.file(json!({
        "scenes": [{"nodes": [0, 1, 3]}],
        "nodes": [{"mesh": 0, "skin": 0, "weights": [1]}, {"name": "low", "children": [2]}, {"name": "high", "translation": [0, 7, 0]}, {"mesh": 1, "translation": [10, 0, 0]}],
        "skins": [{"joints": [1, 2]}],
        "meshes": [{"primitives": [shape]}, {"primitives": [other], "weights": [0.5]}],
        "materials": [paint([1.0; 4])],
    }));
    let mut m = load(file);
    let (pose, changed) = m.pose(None);
    // Corners on the upper joint went up by 7, the lower ones stayed.
    assert!((pose.boxes[0].hi.y - 8.0).abs() < 1e-4 && (pose.boxes[0].lo.y + 1.0).abs() < 1e-4);
    assert!((pose.boxes[1].hi - Vec3::new(11.0, 1.0, 2.5)).length() < 1e-4, "{:?}", pose.boxes[1].hi);
    assert_eq!(pose.boxes[0].hi.z, 4.0);
    assert_eq!(changed.len(), 2);
}

#[test]
fn broken_files_give_errors_not_crashes() {
    let good = lifted();
    for cut in (0..good.len()).step_by(7) {
        let _ = Model::load(good[..cut].to_vec(), Path::new(""), LIMITS).map(|mut m| m.pose(Some((0, 0.3))));
    }
    // Every digit in the description changed in turn.
    for at in 20..good.len() {
        if good[at].is_ascii_digit() {
            for d in [b'0', b'9'] {
                let mut bad = good.clone();
                bad[at] = d;
                let _ = Model::load(bad, Path::new(""), LIMITS).map(|mut m| m.pose(Some((0, 0.3))));
            }
        }
    }
    let e = Model::load(b"hello".to_vec(), Path::new(""), LIMITS).err().unwrap();
    assert!(e.contains("glTF"), "{e}");
}

fn draw(file: Vec<u8>, moment: Option<(usize, f32)>, az: f32, el: f32) -> Option<(Vec<u8>, Gpu, Scene, Camera)> {
    let software = std::env::var("REZE_TEST_SOFTWARE_VULKAN").as_deref() == Ok("1");
    let mut g = match Gpu::start(software.then_some("software")) {
        Ok(g) => g,
        Err(e) if !software && std::env::var_os("REZE_NO_CARD").is_some() => {
            eprintln!("not checked, no card: {e}");
            return None;
        }
        Err(e) if software => panic!("software Vulkan requested: {e}"),
        Err(e) => panic!("{e} (REZE_NO_CARD=1 skips the drawing tests)"),
    };
    let info = g.adapter.get_info();
    assert_eq!(info.device_type == wgpu::DeviceType::Cpu, software, "{info:?}");
    eprintln!("drawn by {} ({:?}, {:?})", info.name, info.backend, info.device_type);
    g.set_sky(Sky::new(&Light::default()), 512);
    let s = g.load(load(file), moment, None).expect("on the card");
    let look = Look { floor: true, ..Default::default() };
    let cam = Camera::fit(s.bounds, az, el, 1.0, None);
    let mut t = g.target(128, 128);
    for set in 0..2 {
        g.light(&s, set, None, &look);
        g.draw(&s, &cam, &look, &mut t, 8);
    }
    let px = g.read(&t).expect("a picture");
    Some((px, g, s, cam))
}

fn at(px: &[u8], x: usize, y: usize) -> [i32; 3] {
    let i = (y * 128 + x) * 4;
    [px[i] as i32, px[i + 1] as i32, px[i + 2] as i32]
}

#[test]
fn a_red_box_has_its_color_a_shade_and_a_name() {
    let mut m = Maker::default();
    let shape = cube(&mut m);
    let file = m.file(json!({
        "scenes": [{"nodes": [0]}], "nodes": [{"name": "crate", "mesh": 0}],
        "meshes": [{"primitives": [shape]}], "materials": [paint([0.8, 0.05, 0.05, 1.0])],
    }));
    let Some((px, mut g, s, cam)) = draw(file, None, 30.0, 25.0) else { return };
    let mid = at(&px, 64, 50);
    assert!(mid[0] > mid[1] + 60 && mid[0] > mid[2] + 60, "{mid:?}");
    let far = at(&px, 3, 3);
    assert!((far[0] - far[2]).abs() < 4 && (80..180).contains(&far[0]), "{far:?}");
    // Some floor beside the box is clearly darker than far away.
    let dark = (0..128 * 128).filter(|i| { let p = at(&px, i % 128, i / 128); p[0] < far[0] - 12 && (p[0] - p[1]).abs() < 12 }).count();
    assert!(dark > 100, "{dark}");
    let hit = g.name_at(&s, &cam, (128, 128), 64.0, 60.0).unwrap();
    assert_eq!(hit.map(|n| s.model.node_name(n)), Some("crate"));
    assert_eq!(g.name_at(&s, &cam, (128, 128), 2.0, 2.0).unwrap(), None);
}

#[test]
fn two_half_alpha_faces_match_one_three_quarter_face() {
    let sample = |both: bool, alpha: f32| {
        let mut m = Maker::default();
        let shape = cube(&mut m);
        let mut mat = paint([1.0, 1.0, 1.0, alpha]);
        mat["extensions"] = json!({"KHR_materials_unlit": {}});
        mat["alphaMode"] = json!("BLEND");
        mat["doubleSided"] = json!(both);
        let file = m.file(json!({
            "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0}],
            "meshes": [{"primitives": [shape]}], "materials": [mat]
        }));
        draw(file, None, 0.0, 0.0).map(|d| at(&d.0, 64, 64))
    };
    let Some(two) = sample(true, 0.5) else { return };
    let one = sample(false, 0.75).unwrap();
    assert!((0..3).all(|i| (two[i] - one[i]).abs() <= 2), "{two:?} {one:?}");
}

#[test]
fn glass_shows_what_is_behind() {
    let mut m = Maker::default();
    let mut front = cube(&mut m);
    let back = front.clone();
    front["material"] = json!(1);
    let mut glass = paint([1.0, 1.0, 1.0, 0.2]);
    glass["alphaMode"] = json!("BLEND");
    let file = m.file(json!({
        "scenes": [{"nodes": [0, 1]}], "nodes": [{"mesh": 0, "scale": [0.5, 0.5, 0.5]}, {"mesh": 1, "translation": [0, 0, 3]}],
        "meshes": [{"primitives": [back]}, {"primitives": [front]}], "materials": [paint([0.05, 0.7, 0.05, 1.0]), glass],
    }));
    let Some((px, ..)) = draw(file, None, 0.0, 0.0) else { return };
    let mid = at(&px, 64, 64);
    assert!(mid[1] > mid[0] + 25, "{mid:?}");
}

#[test]
fn transmission_keeps_the_alpha_mask() {
    let mut m = Maker::default();
    let back = cube(&mut m);
    let mut front = back.clone();
    front["material"] = json!(1);
    let mut red = paint([1.0, 0.0, 0.0, 0.0]);
    red["alphaMode"] = json!("MASK");
    red["extensions"] = json!({"KHR_materials_transmission": {"transmissionFactor": 0.01}});
    let file = m.file(json!({
        "scenes": [{"nodes": [0, 1]}],
        "nodes": [{"mesh": 0}, {"mesh": 1, "translation": [0, 0, 3]}],
        "meshes": [{"primitives": [back]}, {"primitives": [front]}],
        "materials": [paint([0.02, 0.8, 0.02, 1.0]), red]
    }));
    let Some((px, ..)) = draw(file, None, 0.0, 0.0) else { return };
    let mid = at(&px, 64, 64);
    assert!(mid[1] > mid[0] + 30, "{mid:?}");
}

/// A red card whose picture is see-through (alpha 77 of 255) on its left half and solid on the right. Standing, with a
/// green wall behind it; or lying 1.5 above the floor.
fn card(mode: &str, cutoff: f32, lying: bool) -> Vec<u8> {
    let mut m = Maker::default();
    let pos: [f32; 12] = if lying {
        [-1.0, 1.5, 1.0, 1.0, 1.5, 1.0, 1.0, 1.5, -1.0, -1.0, 1.5, -1.0]
    } else {
        [-1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 2.0, 0.0, -1.0, 2.0, 0.0]
    };
    let p = m.floats("VEC3", 3, &pos);
    let uv = m.floats("VEC2", 2, &[0.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0]);
    let i = m.add("SCALAR", 5123, 6, [0u16, 1, 2, 0, 2, 3].iter().flat_map(|v| v.to_le_bytes()).collect());
    let mut other = cube(&mut m);
    other["material"] = json!(1);
    let mut picture = Vec::new();
    let mut e = png::Encoder::new(&mut picture, 16, 16);
    e.set_color(png::ColorType::Rgba);
    let px: Vec<u8> = (0..256).flat_map(|i| [230, 20, 20, if i % 16 < 8 { 77 } else { 255 }]).collect();
    e.write_header().unwrap().write_image_data(&px).unwrap();
    let image = m.add("SCALAR", 5121, picture.len(), picture);
    // The wall; for the lying card only a speck that puts the floor at 0.
    let (size, to) = if lying { ([0.01, 0.01, 0.01], [0.0, 0.01, 0.0]) } else { ([2.0, 2.0, 0.05], [0.0, 1.0, -1.5]) };
    m.file(json!({
        "scenes": [{"nodes": [0, 1]}], "nodes": [{"mesh": 0}, {"mesh": 1, "scale": size, "translation": to}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": p, "TEXCOORD_0": uv}, "indices": i, "material": 0}]}, {"primitives": [other]}],
        "images": [{"bufferView": image, "mimeType": "image/png"}], "textures": [{"source": 0}],
        "materials": [{"doubleSided": true, "alphaMode": mode, "alphaCutoff": cutoff,
            "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}, "metallicFactor": 0.0}}, paint([0.03, 0.6, 0.03, 1.0])],
    }))
}

/// How dark the floor is, added up over the picture, seen from below the lying card's height.
fn floor_dark(px: &[u8]) -> i32 {
    let far = at(px, 2, 2)[0];
    (0..128 * 128).map(|i| at(px, i % 128, i / 128)).filter(|p| (p[0] - p[1]).abs() < 8).map(|p| (far - p[0]).max(0)).sum()
}

#[test]
fn cut_out_cards_lose_their_clear_parts_in_picture_and_shadow() {
    let Some((px, mut g, s, cam)) = draw(card("MASK", 0.5, false), None, 0.0, 0.0) else { return };
    assert_eq!(g.name_at(&s, &cam, (128, 128), 52.0, 64.0).unwrap(), Some(1));
    assert_eq!(g.name_at(&s, &cam, (128, 128), 76.0, 64.0).unwrap(), Some(0));
    let (left, right) = (at(&px, 52, 64), at(&px, 76, 64));
    assert!(left[1] > left[0] + 40, "the wall shows through the hole: {left:?}");
    assert!(right[0] > right[1] + 40, "the solid half is there: {right:?}");
    // A cutoff under the picture's alpha keeps the whole card.
    let px = draw(card("MASK", 0.2, false), None, 0.0, 0.0).unwrap().0;
    let left = at(&px, 52, 64);
    assert!(left[0] > left[1] + 40, "{left:?}");

    let dark = |cutoff| floor_dark(&draw(card("MASK", cutoff, true), None, 0.0, 30.0).unwrap().0);
    let (whole, half) = (dark(0.2), dark(0.5));
    assert!(whole > 1000 && half * 10 < whole * 8 && half * 10 > whole * 2, "whole {whole}, half {half}");
}

#[test]
fn black_transmission_map_keeps_the_whole_shadow() {
    let panel = |factor: f32| {
        let mut m = Maker::default();
        let mut shape = cube(&mut m);
        shape["attributes"]["TEXCOORD_0"] = json!(m.floats("VEC2", 2, &[0.0; 16]));
        let mut image = Vec::new();
        let mut e = png::Encoder::new(&mut image, 1, 1);
        e.set_color(png::ColorType::Rgba);
        e.write_header().unwrap().write_image_data(&[0, 0, 0, 255]).unwrap();
        let view = m.add("SCALAR", 5121, image.len(), image);
        let mut mat = paint([0.9, 0.03, 0.03, 1.0]);
        mat["extensions"] = json!({"KHR_materials_transmission": {
            "transmissionFactor": factor, "transmissionTexture": {"index": 0}
        }});
        let file = m.file(json!({
            "scenes": [{"nodes": [0, 1]}],
            "nodes": [{"mesh": 0, "scale": [1, 0.01, 1], "translation": [0, 1.5, 0]},
                      {"mesh": 0, "scale": [0.01, 0.01, 0.01], "translation": [0, 0.01, 0]}],
            "meshes": [{"primitives": [shape]}], "materials": [mat],
            "images": [{"bufferView": view, "mimeType": "image/png"}], "textures": [{"source": 0}]
        }));
        draw(file, None, 0.0, 30.0).map(|d| floor_dark(&d.0))
    };
    let Some(opaque) = panel(0.0) else { return };
    let mapped = panel(1.0).unwrap();
    assert!(opaque > 1000 && (opaque - mapped).abs() < opaque / 10, "{opaque} {mapped}");
}

#[test]
fn blended_cards_mix_with_what_is_behind_and_shade_less() {
    let Some((px, ..)) = draw(card("BLEND", 0.5, false), None, 0.0, 0.0) else { return };
    let solid = draw(card("OPAQUE", 0.5, false), None, 0.0, 0.0).unwrap().0;
    let wall = at(&px, 26, 64);
    let (left, right, full) = (at(&px, 52, 64), at(&px, 76, 64), at(&solid, 52, 64));
    assert!(full[0] > full[1] + 40, "alpha means nothing on OPAQUE: {full:?}");
    assert!(right[0] > right[1] + 40, "{right:?}");
    assert!(left[0] > wall[0] + 15 && left[1] > full[1] + 15, "a mix of {wall:?} and {full:?}: {left:?}");

    let dark = |mode| floor_dark(&draw(card(mode, 0.5, true), None, 0.0, 30.0).unwrap().0);
    let (whole, thin) = (dark("OPAQUE"), dark("BLEND"));
    assert!(thin * 10 < whole * 9 && thin * 10 > whole * 3, "whole {whole}, thin {thin}");
}

/// A standing card with one even alpha, 45 degrees to the eye, over a green wall; or no card at all.
fn even(alpha: u8, factor: f32, mode: &str, both_sides: bool, there: bool, az: f32) -> Option<Vec<u8>> {
    repeated_card(alpha, factor, mode, both_sides, there, az, None)
}

fn repeated_card(alpha: u8, factor: f32, mode: &str, both_sides: bool, there: bool, az: f32, distant_alpha: Option<f32>) -> Option<Vec<u8>> {
    let mut m = Maker::default();
    let p = m.floats("VEC3", 3, &[-1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 2.0, 0.0, -1.0, 2.0, 0.0]);
    let repeat = if distant_alpha.is_some() { 128.0 } else { 1.0 };
    let uv = m.floats("VEC2", 2, &[0.0, repeat, repeat, repeat, repeat, 0.0, 0.0, 0.0]);
    let mut attributes = json!({"POSITION": p, "TEXCOORD_0": uv});
    if let Some(vertex) = distant_alpha {
        attributes["COLOR_0"] = json!(m.floats("VEC4", 4, &[1.0, 1.0, 1.0, vertex].repeat(4)));
    }
    let i = m.add("SCALAR", 5123, 6, [0u16, 1, 2, 0, 2, 3].iter().flat_map(|v| v.to_le_bytes()).collect());
    let mut other = cube(&mut m);
    other["material"] = json!(1);
    let mut picture = Vec::new();
    let mut e = png::Encoder::new(&mut picture, 4, 4);
    e.set_color(png::ColorType::Rgba);
    e.write_header().unwrap().write_image_data(&[230, 20, 20, alpha].repeat(16)).unwrap();
    let image = m.add("SCALAR", 5121, picture.len(), picture);
    // Two posts keep the size of the scene the same with and without the card.
    let post = |x: f32| json!({"mesh": 1, "scale": [0.05, 1.0, 0.05], "translation": [x, 1.0, 0.0]});
    let mut top = vec![1, 2];
    if there {
        top.push(0);
    }
    let file = m.file(json!({
        "scenes": [{"nodes": top}], "nodes": [{"mesh": 0}, post(-1.1), post(1.1)],
        "meshes": [{"primitives": [{"attributes": attributes, "indices": i, "material": 0}]}, {"primitives": [other]}],
        "images": [{"bufferView": image, "mimeType": "image/png"}], "textures": [{"source": 0}],
        "materials": [{"doubleSided": both_sides, "alphaMode": mode, "alphaCutoff": 128.0 / 255.0,
            "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}, "baseColorFactor": [1.0, 1.0, 1.0, factor], "metallicFactor": 0.0}}, paint([0.03, 0.6, 0.03, 1.0])],
    }));
    draw(file, None, az, 20.0).map(|d| d.0)
}

#[test]
fn distant_mask_cannot_exceed_material_or_vertex_alpha() {
    // Repeat an opaque 4x4 map so even the center samples a distant mip.
    let card = |factor, vertex| repeated_card(255, factor, "MASK", true, true, 45.0, Some(vertex));
    let Some(blank) = card(0.0, 1.0) else { return };
    let full = card(1.0, 1.0).unwrap();
    assert!(apart(&blank, &full) > 60);
    for (factor, vertex) in [(0.4, 1.0), (1.0, 0.4), (0.7, 0.7)] {
        assert_eq!(apart(&blank, &card(factor, vertex).unwrap()), 0, "{factor} * {vertex}");
    }
    assert_eq!(apart(&full, &card(128.0 / 255.0, 1.0).unwrap()), 0);
}

/// The largest difference between two pictures, in one color of one pixel.
fn apart(a: &[u8], b: &[u8]) -> i32 {
    a.iter().zip(b).map(|(a, b)| (*a as i32 - *b as i32).abs()).max().unwrap()
}

#[test]
fn the_cutoff_is_exact_and_what_is_cut_leaves_no_trace() {
    let Some(none) = even(255, 1.0, "MASK", true, false, 45.0) else { return };
    let full = even(255, 1.0, "MASK", true, true, 45.0).unwrap();
    assert!(apart(&none, &full) > 60);
    // Cut away: color, shadow and floor are those of the scene without the card.
    for alpha in [0, 127] {
        let d = apart(&none, &even(alpha, 1.0, "MASK", true, true, 45.0).unwrap());
        assert!(d <= 2, "alpha {alpha}: {d}");
    }
    // At the cutoff itself it stays whole.
    assert_eq!(apart(&full, &even(128, 1.0, "MASK", true, true, 45.0).unwrap()), 0);
    // The material's own alpha counts too.
    assert!(apart(&none, &even(255, 0.4, "MASK", true, true, 45.0).unwrap()) <= 2);
    assert_eq!(apart(&full, &even(255, 0.6, "MASK", true, true, 45.0).unwrap()), 0);
}

#[test]
fn one_sided_cards_hide_from_behind_but_still_shade() {
    let Some(none) = even(255, 1.0, "MASK", true, false, 200.0) else { return };
    let one = even(255, 1.0, "MASK", false, true, 200.0).unwrap();
    let both = even(255, 1.0, "MASK", true, true, 200.0).unwrap();
    let red = |p: &[u8]| p.chunks_exact(4).filter(|p| p[0] as i32 > p[1] as i32 + 50).count();
    assert!(red(&both) > 500 && red(&one) == 0, "{} {}", red(&both), red(&one));
    assert!(floor_dark(&one) > floor_dark(&none) + 1000, "{} {}", floor_dark(&one), floor_dark(&none));
}

/// One 4096 x 4096 picture of 4 x 4 leaves: each 0.414 of its cell wide at the root, pointed at the top, on clear
/// magenta that must never show.
fn atlas() -> Vec<u8> {
    let n = 4096usize;
    let mut px = vec![0u8; n * n * 4];
    for (i, p) in px.chunks_exact_mut(4).enumerate() {
        let (u, v) = ((i % n % 1024) as f32 / 1024.0, (i / n % 1024) as f32 / 1024.0);
        // Narrow blades side by side fill the leaf, as in hair and grass.
        let blade = ((u * 24.0).fract() - 0.5).abs() < 0.3;
        let inside = (u - 0.5).abs() < 0.207 * v;
        p.copy_from_slice(&if inside && blade { [40, 150, 30, 255] } else { [255, 0, 255, 0] });
    }
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, n as u32, n as u32);
    e.set_color(png::ColorType::Rgba);
    e.set_compression(png::Compression::Fast);
    e.write_header().unwrap().write_image_data(&px).unwrap();
    out
}

#[test]
fn far_leaves_keep_their_size_and_color() {
    let mut m = Maker::default();
    let p = m.floats("VEC3", 3, &[-1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 2.0, 0.0, -1.0, 2.0, 0.0]);
    let uv = m.floats("VEC2", 2, &[0.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0]);
    let i = m.add("SCALAR", 5123, 6, [0u16, 1, 2, 0, 2, 3].iter().flat_map(|v| v.to_le_bytes()).collect());
    let picture = atlas();
    let image = m.add("SCALAR", 5121, picture.len(), picture);
    let file = m.file(json!({
        "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": p, "TEXCOORD_0": uv}, "indices": i, "material": 0}]}],
        "images": [{"bufferView": image, "mimeType": "image/png"}], "textures": [{"source": 0}],
        "materials": [{"doubleSided": true, "alphaMode": "MASK", "extensions": {"KHR_materials_unlit": {}},
            "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}],
    }));
    let Some((_, mut g, s, near)) = draw(file, None, 0.0, 0.0) else { return };
    let look = Look::default();
    let mut shares = Vec::new();
    for times in [1.0, 2.0, 4.0, 8.0] {
        let mut t = g.target(512, 512);
        let cam = Camera { distance: near.distance * times, ..near };
        g.draw(&s, &cam, &look, &mut t, 16);
        let px = g.read(&t).unwrap();
        let back = px[1] as f32;
        // Green over blue as light, added up, gives the area; magenta would show as red over green.
        let light = |v: u8| (v as f32 / 255.0).powf(2.2);
        let area: f32 = px.chunks_exact(4).map(|p| (light(p[1]) - light(p[2])).max(0.0)).sum();
        let stain = px.chunks_exact(4).filter(|p| p[0] as f32 > p[1] as f32 + 12.0 && p[2] as f32 > p[1] as f32 + 12.0).count();
        assert_eq!(stain, 0, "clear color shows at {times} times the distance (background {back})");
        shares.push(area * times * times);
    }
    for (k, a) in shares.iter().enumerate() {
        let r = a / shares[0];
        assert!((0.7..1.4).contains(&r), "area at step {k} is {r:.2} of the near one: {shares:?}");
    }
}

#[test]
fn normal_map_orientation_survives_missing_tangents_and_mirrors() {
    let center = |explicit: bool, scale: f32| {
        let mut b = Maker::default();
        let p = b.floats("VEC3", 3, &[-1.,-1.,0., 1.,-1.,0., 1.,1.,0., -1.,1.,0.]);
        let n = b.floats("VEC3", 3, &[0., 0., 1.].repeat(4));
        let uv = b.floats("VEC2", 2, &[0.,1., 1.,1., 1.,0., 0.,0.]);
        let mut attrs = json!({"POSITION": p, "NORMAL": n, "TEXCOORD_0": uv});
        if explicit {
            attrs["TANGENT"] = json!(b.floats("VEC4", 4, &[1., 0., 0., 1.].repeat(4)));
        }
        let indices = b.add("SCALAR", 5121, 6, vec![0, 1, 2, 0, 2, 3]);
        let mut png = Vec::new();
        let mut e = png::Encoder::new(&mut png, 1, 1);
        e.set_color(png::ColorType::Rgba);
        e.write_header().unwrap().write_image_data(&[128, 230, 204, 255]).unwrap();
        let img = b.add("SCALAR", 5121, png.len(), png);
        let mut mat = paint([0.6, 0.6, 0.6, 1.0]);
        mat["normalTexture"] = json!({"index": 0});
        let file = b.file(json!({
            "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0, "scale": [scale, 1, 1]}],
            "meshes": [{"primitives": [{"attributes": attrs, "indices": indices, "material": 0}]}],
            "images": [{"bufferView": img, "mimeType": "image/png"}],
            "textures": [{"source": 0}], "materials": [mat]
        }));
        draw(file, None, 0., 0.).map(|d| at(&d.0, 64, 64))
    };
    let Some(reference) = center(true, 1.) else { return };
    for actual in [center(false, 1.).unwrap(), center(true, -1.).unwrap()] {
        assert!((0..3).all(|c| (reference[c] - actual[c]).abs() <= 5), "{reference:?} {actual:?}");
    }
}

#[test]
fn pictures_shrink_to_the_room_the_shapes_leave() {
    let mut b = Maker::default();
    let shape = cube(&mut b);
    let mut png = Vec::new();
    let mut e = png::Encoder::new(&mut png, 512, 512);
    e.set_color(png::ColorType::Rgba);
    e.write_header().unwrap().write_image_data(&[200; 512 * 512 * 4]).unwrap();
    let img = b.add("SCALAR", 5121, png.len(), png);
    let mut mat = paint([1.0; 4]);
    mat["pbrMetallicRoughness"]["baseColorTexture"] = json!({"index": 0});
    let file = b.file(json!({
        "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": [shape]}], "materials": [mat],
        "images": [{"bufferView": img, "mimeType": "image/png"}], "textures": [{"source": 0}]
    }));
    let whole = load(file.clone());
    let (shapes, pictures) = (whole.geometry_bytes(), whole.texture_bytes());
    let fits = |model_bytes| {
        let m = Model::load(file.clone(), Path::new(""), Limits { texture_bytes: model_bytes, model_bytes, ..LIMITS }).unwrap();
        assert_eq!(m.geometry_bytes(), shapes);
        assert!(shapes + m.texture_bytes() <= model_bytes, "{} of {model_bytes}", shapes + m.texture_bytes());
        m.textures[0].width
    };
    // The pictures alone would fit in full; with the shapes they do not.
    assert_eq!(fits(shapes + pictures + 4096), 512);
    // Every picture gets a note saying what was done to it; here that is nothing.
    let said: Vec<_> = whole.notes.iter().filter(|n| n.starts_with("picture ")).collect();
    assert!(said.len() == 1 && said[0].ends_with("causes=native-resolution"), "{:?}", whole.notes);
    let tight = Model::load(file.clone(), Path::new(""), Limits { texture_bytes: 2 << 20, model_bytes: shapes + pictures - 1, ..LIMITS }).unwrap();
    assert!(shapes + tight.texture_bytes() < shapes + pictures);
    assert_eq!(fits(shapes + 60_000), 128);
}
