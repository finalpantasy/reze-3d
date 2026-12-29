use super::*;
use crate::Mesh;
use reze_tex::picture::{encode_jpeg, Picture};
use reze_types::{Attachment, CameraDef, ClipDef, ClipId, ClipPath, ClipTrack, GeneratedTextureMaps,
    MatId, MeshData, MeshId, NodeDef, PartId};
use std::sync::Mutex;

#[derive(Default)]
struct Cache(Mutex<HashMap<[u8; 32], Vec<u8>>>);

impl BakePages for Cache {
    fn read(&self, key: &[u8; 32]) -> Option<Vec<u8>> { self.0.lock().unwrap().get(key).cloned() }
    fn write(&self, key: [u8; 32], data: &[u8]) { self.0.lock().unwrap().insert(key, data.to_vec()); }
}

fn pixels_for(mut x: u32) -> Vec<u8> {
    (0..128 * 128 * 3).map(|_| {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x as u8
    }).collect()
}

fn fixture() -> (Model, Vec<Value>) {
    let mut model = Model {
        materials: Vec::new(), textures: BTreeMap::new(), meshes: Vec::new(),
        nodes: Vec::new(), skeletons: Vec::new(), clips: Vec::new(), attached: BTreeMap::new(),
    };
    let mut commands = vec![json!({"op":"create_texture","id":"~paint",
        "recipe":{"kind":"finish","base":{"name":"paint"}}})];
    for i in 1u32..=2 {
        let name = format!("part{i}");
        let look = format!("look{i}");
        let id = format!("map{i}");
        let channel = |k: u32| pixels::png(&pixels_for(i * 3 + k), [128; 2]).unwrap();
        model.textures.insert(id.clone(), GeneratedTextureMaps {
            size: 128, content_hash: id.clone(), albedo_png: channel(0),
            normal_png: channel(1), orm_png: channel(2), stats: Default::default(),
        });
        model.materials.push((MatId(i.into()), MaterialDef {
            id: look.clone(), base_color: [1.0; 4], texture_id: Some(id.clone()), ..Default::default()
        }));
        let u = if i == 1 { -0.0625 } else { 0.9375 };
        model.meshes.push(Mesh {
            id: name.clone(), handle: MeshId(i.into()), material: Some(look),
            data: MeshData {
                positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
                normals: vec![[0., 0., 1.]; 3], indices: vec![[0, 1, 2]],
                uvs: vec![[u, 0.], [u + 0.125, 0.], [u, 0.25]], ..Default::default()
            },
        });
        model.nodes.push(NodeDef {
            id: name.clone(), handle: PartId(i.into()), mesh_id: Some(name), parent: Some("root".into()),
            pivot: [0.; 3], translation: [0.; 3], rotation: [0., 0., 0., 1.],
            scale: [1.; 3], material_override: None, skin_id: None,
        });
        commands.push(json!({"op":"bake_mesh_textures","base_texture_id":"~paint","out_texture_id":id}));
    }
    (model, commands)
}

#[test]
fn sharing_keeps_the_texel_grid_and_original_tangent_frames() {
    let (mut scene, commands) = fixture();
    scene.meshes[1].data.uvs.swap(1, 2);
    scene.nodes[0].material_override = scene.meshes[0].material.take();
    let (packed, report) = compact_box_mip1(&scene.view(), &Plan::default(), &commands, None).unwrap();
    assert_eq!(report["requires"]["max_lod"], 1);
    assert_eq!(report["sheets"][0]["parts"], 2);
    assert_eq!((packed.meshes.len(), packed.nodes.len(), packed.materials.len(), packed.textures.len()), (1, 1, 1, 1));
    assert!(packed.nodes[0].material_override.is_none());
    let data = &packed.meshes[0].data;
    data.validate().unwrap();
    assert_eq!(data.indices, [[0, 1, 2], [3, 4, 5]]);
    assert_eq!(data.tangents[0], [1., 0., 0., -1.]);
    assert_eq!(data.tangents[3], [0., 1., 0., 1.]);
    let sheet = Picture::decode(&packed.textures["map1"].albedo_png, "sheet").unwrap();
    for (i, mesh) in scene.meshes.iter().enumerate() {
        let src = Picture::decode(&scene.textures[&format!("map{}", i + 1)].albedo_png, "orig").unwrap();
        for j in 0..3 {
            let uv = mesh.data.uvs[j];
            let at = data.uvs[3 * i + j];
            let px = [at[0] * sheet.w as f32, at[1] * sheet.h as f32];
            let pos = uv.map(|x| (x * 128.) as i32);
            for k in 0..2 {
                assert!((px[k] - px[k].round()).abs() < 0.0001);
                assert_eq!((px[k].round() as i32 - pos[k]) % 8, 0);
            }
            // The four texels on each side include the entire footprint of
            // the two adjacent box-mip samples at a repeat seam.
            for y in -4..4 {
                for x in -4..4 {
                    let orig = (pos[1] + y).rem_euclid(128) * 128 + (pos[0] + x).rem_euclid(128);
                    let dst = (px[1].round() as i32 + y) as usize * sheet.w + (px[0].round() as i32 + x) as usize;
                    assert_eq!(src.rgba[orig as usize], sheet.rgba[dst]);
                }
            }
        }
    }
    let cost = Model::stats(&packed.view());
    assert_eq!(cost["texture_bytes_rgba8"], report["sheets"][0]["maps"]["after_rgba8"]);
}

#[test]
fn jpeg_block_copy_wraps_both_edges_and_refuses_other_formats() {
    let (mut scene, commands) = fixture();
    for (i, maps) in scene.textures.values_mut().enumerate() {
        maps.albedo_png = encode_jpeg(128, 128, &pixels_for(i as u32 + 13)).unwrap();
    }
    let mut leaves = groups(&scene.view(), &Plan::default(), &sources(&commands)).into_values().next().unwrap();
    let wh = layout::arrange(&mut leaves).unwrap();
    let gather = |m: &Model| jpeg::gather(&m.view(), &leaves, wh, 0);
    let dst = Picture::decode(&gather(&scene).unwrap(), "sheet.jpg").unwrap();
    for leaf in &leaves {
        let map = scene.view().textures[leaf.texture.unwrap()].1;
        let src = Picture::decode(&map.albedo_png, "source.jpg").unwrap();
        for t in &leaf.tiles {
            for y in 0..t.wh[1] {
                for x in 0..t.wh[0] {
                    let i = (t.origin[1] + y as i32).rem_euclid(128) * 128 + (t.origin[0] + x as i32).rem_euclid(128);
                    let j = (t.at[1] + y) * wh[0] + t.at[0] + x;
                    assert_eq!(src.rgba[i as usize], dst.rgba[j as usize]);
                }
            }
        }
    }
    scene.textures.get_mut("map1").unwrap().albedo_png[12] ^= 1;
    assert!(gather(&scene).is_none());
    scene.textures.get_mut("map1").unwrap().albedo_png.truncate(9);
    assert!(gather(&scene).is_none());
}

#[test]
fn damaged_pages_rebuild_and_a_repaint_only_invalidates_color() {
    let (mut scene, commands) = fixture();
    let cache = Cache::default();
    let run = |s: &Model| compact_box_mip1(&s.view(), &Plan::default(), &commands, Some(&cache)).unwrap().0;
    let a = run(&scene);
    let b = run(&scene);
    let maps = |m: &Model| super::super::pictures(&m.textures["map1"]).map(|p| p.to_vec());
    assert_eq!(maps(&a), maps(&b));
    {
        let mut store = cache.0.lock().unwrap();
        assert_eq!(store.len(), 3);
        for data in store.values_mut() { data[3] ^= 4; }
    }
    assert_eq!(maps(&a), maps(&run(&scene)));
    scene.textures.get_mut("map1").unwrap().albedo_png = pixels::png(&pixels_for(91), [128; 2]).unwrap();
    let c = run(&scene);
    assert_ne!(maps(&a)[0], maps(&c)[0]);
    assert_eq!(maps(&a)[1..], maps(&c)[1..]);
    assert_eq!(cache.0.lock().unwrap().len(), 4);
}

#[test]
fn auxiliary_reductions_are_bounded_and_never_blur_metal_or_color() {
    let mut p = [128, 128, 255].repeat(64);
    assert!(pixels::reduce(&p, [8; 2], Kind::Paint, 0).is_none());
    assert_eq!(pixels::reduce(&p, [8; 2], Kind::Paint, 1).unwrap().1, [2; 2]);
    assert_eq!(pixels::reduce(&p, [8; 2], Kind::Lettering, 2).unwrap().1, [4; 2]);
    p[2] -= 1;
    assert!(pixels::reduce(&p, [8; 2], Kind::Lettering, 2).is_none());
    p[0] += 9;
    assert!(pixels::reduce(&p, [8; 2], Kind::Paint, 1).is_none());
    let high_rms = [126, 128, 255, 130, 128, 255].repeat(32);
    assert!(pixels::reduce(&high_rms, [8; 2], Kind::Paint, 1).is_none());
}

#[test]
fn no_join_across_moving_attached_or_shared_parts() {
    let (mut scene, commands) = fixture();
    let mut plan = Plan::default();
    plan.moving.insert("part1".into());
    assert!(compact_box_mip1(&scene.view(), &plan, &commands, None).is_none());
    let skip = |s: &Model| assert!(compact_box_mip1(&s.view(), &Plan::default(), &commands, None).is_none());
    scene.clips.push(ClipDef { id: "turn".into(), handle: ClipId(1), duration_s: 1., tracks: vec![ClipTrack {
        node_id: "part2".into(), path: ClipPath::Rotation, interpolation: Default::default(), keyframes: Vec::new(),
    }] });
    skip(&scene);
    scene.clips.clear();
    scene.attached.insert("part1".into(), Attachment::Camera(CameraDef { yfov: 1., near: 0.1, far: 80. }));
    skip(&scene);
    scene.attached.clear();
    scene.nodes[0].parent = Some("other".into());
    skip(&scene);
    scene.nodes[0].parent = Some("root".into());
    scene.nodes.push(NodeDef { id: "another".into(), handle: PartId(4), ..scene.nodes[0].clone() });
    skip(&scene);
    scene.nodes.pop();
    scene.materials[0].1.emissive[0] = 0.25;
    skip(&scene);
    scene.materials[0].1.emissive[0] = 0.;
    scene.materials[1].1.texture_id = Some("map1".into());
    skip(&scene);
}

#[test]
fn worn_lacquer_shares_sheets_as_worn_paint_does() {
    let (scene, mut commands) = fixture();
    commands[0]["recipe"]["base"]["name"] = json!("lacquer");
    let (packed, _) = compact_box_mip1(&scene.view(), &Plan::default(), &commands, None).expect("lacquer was left alone");
    assert_eq!((packed.materials.len(), packed.textures.len()), (1, 1));
}
