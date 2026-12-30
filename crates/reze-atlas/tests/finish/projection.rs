use std::collections::BTreeMap;
use std::sync::Mutex;

use reze_atlas::{finish, finish_cached, AtlasOptions, Bake, Mesh, Model, Plan};
use reze_tex::pages::BakePages;
use serde_json::Value;
use reze_types::{GeneratedTextureMaps, MatId, MaterialDef, MeshId, NodeDef, PartId, TextureStats};

use super::cube;

#[path = "repack.rs"]
mod repack;

#[path = "source_basis.rs"]
mod source_basis;

#[derive(Default)]
struct Pages {
    inner: Mutex<PageState>,
}

#[derive(Default)]
struct PageState {
    reads: usize,
    writes: usize,
    records: BTreeMap<[u8; 32], Vec<u8>>,
}

impl Pages {
    fn counts(&self) -> (usize, usize) {
        let state = self.inner.lock().unwrap();
        (state.reads, state.writes)
    }

    fn corrupt(&self, kind: Corruption) {
        let mut state = self.inner.lock().unwrap();
        assert!(!state.records.is_empty(), "the cold bake did not save projection records");
        for bytes in state.records.values_mut() {
            assert!(!bytes.is_empty());
            assert_eq!(bytes.len() % RECORD_BYTES, 0, "projection records must be packed at 21 bytes each");
            for record in bytes.chunks_exact(RECORD_BYTES) {
                assert_ne!(u32::from_le_bytes(record[..4].try_into().unwrap()), 0xffff_fffe);
                assert!(f64::from_le_bytes(record[4..12].try_into().unwrap()).is_finite());
                assert!(f64::from_le_bytes(record[12..20].try_into().unwrap()).is_finite());
                assert!(record[20] <= 40);
            }
            match kind {
                Corruption::Truncated => bytes.truncate(bytes.len() - 1),
                Corruption::Triangle => bytes[..4].copy_from_slice(&0xffff_fffeu32.to_le_bytes()),
                Corruption::Blocked => bytes[20] = 41,
                Corruption::Weight => bytes[4..12].copy_from_slice(&f64::NAN.to_le_bytes()),
            }
        }
    }
}

impl BakePages for Pages {
    fn read(&self, key: &[u8; 32]) -> Option<Vec<u8>> {
        let mut state = self.inner.lock().unwrap();
        state.reads += 1;
        state.records.get(key).cloned()
    }

    fn write(&self, key: [u8; 32], data: &[u8]) {
        let mut state = self.inner.lock().unwrap();
        state.writes += 1;
        state.records.insert(key, data.to_vec());
    }
}

const RECORD_BYTES: usize = 21;

#[derive(Clone, Copy)]
enum Corruption {
    Truncated,
    Triangle,
    Blocked,
    Weight,
}

fn check_report(mut actual: Value, expected: &Value, warm: bool) {
    let counts = actual.as_object_mut().unwrap().remove("projection_texels").unwrap();
    let total = counts["eligible"].as_u64().unwrap();
    assert!(total > 0);
    assert_eq!(counts["reused"].as_u64(), Some(if warm { total } else { 0 }));
    assert_eq!(&actual, expected);
}

fn model() -> Model {
    let low = MaterialDef { id: "low-look".into(), base_color: [0.25, 0.25, 0.25, 1.0], ..Default::default() };
    let high = MaterialDef { id: "high-look".into(), base_color: [1.0, 0.0, 0.0, 1.0], ..Default::default() };
    Model {
        materials: vec![(MatId(1), low), (MatId(2), high)],
        textures: BTreeMap::new(),
        meshes: vec![
            Mesh { id: "low".into(), handle: MeshId(1), material: Some("low-look".into()), data: cube(0.5, 0.5) },
            Mesh { id: "high".into(), handle: MeshId(2), material: Some("high-look".into()), data: cube(0.52, 0.4) },
        ],
        nodes: vec![NodeDef {
            id: "low-node".into(), handle: PartId(1), mesh_id: Some("low".into()), parent: None,
            pivot: [0.0; 3], translation: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3],
            material_override: None, skin_id: None,
        }],
        skeletons: Vec::new(),
        clips: Vec::new(),
        attached: Default::default(),
    }
}

fn plan() -> Plan {
    Plan {
        atlas: Some(AtlasOptions { size: 128, count: 1, density: 24.0, pad: 1, ..Default::default() }),
        bakes: vec![Bake { low: vec!["low".into()], high: vec!["high".into()], cage: 0.0 }],
        ..Default::default()
    }
}

fn high_material(model: &mut Model) -> &mut MaterialDef {
    &mut model.materials.iter_mut().find(|(_, material)| material.id == "high-look").unwrap().1
}

#[test]
fn another_atlas_keeps_existing_material_and_texture_names() {
    use super::shapes::pair;
    for (slot_taken, map_taken) in [(true, true), (true, false), (false, true), (false, false)] {
        let (mut m, mut p) = pair(true, 4, 32.);
        let blue = m.meshes.pop().unwrap();
        let node = m.nodes.pop().unwrap();
        finish(&mut m, &p).unwrap();
        // No renaming in the ordinary two-pass case. The other cases
        // isolate conflicts in just one namespace and an unrelated prefix.
        if !slot_taken {
            m.materials[0].1.id = "atlas0_custom".into();
            m.meshes[0].material = Some("atlas0_custom".into());
        }
        if !map_taken {
            let red = m.textures.remove("atlas0").unwrap();
            m.textures.insert("red".into(), red);
            m.materials[0].1.texture_id = Some("red".into());
        }
        let kept = m.materials[0].1.clone();
        let old_id = kept.texture_id.as_ref().unwrap();
        let red = m.textures[old_id].clone();
        let original = m.meshes[0].data.clone();
        p.moving.insert("face0".into());
        m.nodes[0].translation[2] = 0.1;
        m.nodes.push(node);
        m.meshes.push(blue);
        m.materials.push((MatId(10), MaterialDef {
            id: "face1".into(), base_color: [0., 0., 1., 1.], ..Default::default()
        }));
        finish(&mut m, &p).unwrap();
        assert_eq!(m.meshes[0].data, original);
        assert_eq!(m.meshes[0].material.as_deref(), Some(kept.id.as_str()));
        assert!(m.textures[old_id] == red);
        let fresh = m.material(m.meshes[1].material.as_deref()).unwrap();
        assert_ne!(fresh.id, kept.id);
        assert_eq!(fresh.id == "atlas0", !slot_taken);
        let new_id = fresh.texture_id.as_ref().unwrap();
        assert_ne!(new_id, old_id);
        assert_eq!(new_id == "atlas0", !map_taken);
        assert!(m.textures[new_id].albedo_png != red.albedo_png);
        assert_eq!(m.textures[new_id].content_hash, *new_id);
        if slot_taken && map_taken {
            // Both generated sheets survive a third edit.
            let (blue_id, blue) = (new_id.clone(), m.textures[new_id].clone());
            p.moving.insert("face1".into());
            m.meshes.push(Mesh { id: "third".into(), handle: MeshId(3), material: None, data: original });
            m.nodes.push(NodeDef {
                id: "third".into(), handle: PartId(3), mesh_id: Some("third".into()),
                translation: [0., 0., 0.2], ..m.nodes[1].clone()
            });
            finish(&mut m, &p).unwrap();
            assert_eq!(m.textures.len(), 3);
            assert_eq!(m.materials.len(), 3);
            assert!(m.textures[old_id] == red && m.textures[&blue_id] == blue);
            assert_ne!(m.meshes[2].material, m.meshes[0].material);
            assert_ne!(m.meshes[2].material, m.meshes[1].material);
        }
    }
}

#[test]
fn projection_keeps_low_mesh_emission_and_opacity_on_shared_maps() {
    use reze_types::AlphaMode::{Blend, Mask, Opaque};
    use std::sync::Arc;

    let mut scene = model();
    let mut options = plan();
    options.atlas.as_mut().unwrap().density = 10.;
    let looks = [
        (Opaque, 1., [2., 1., 0.]),
        (Opaque, 1., [1., 2., 0.]),
        (Blend, 0.6, [0.; 3]),
        (Blend, 0.7, [0.; 3]),
        (Mask { cutoff: 0.3 }, 0.6, [0.; 3]),
        (Mask { cutoff: 0.5 }, 0.6, [0.; 3]),
        (Blend, 0.6, [-0., 0., -0.]),
    ];
    // Leave the first box as an ordinary, non-projecting neighbor.
    options.bakes[0].low.clear();
    for (i, (alpha_mode, alpha, emissive)) in looks.into_iter().enumerate() {
        let name = format!("target{i}");
        let h = i as u64 + 3;
        let look = MaterialDef {
            id: name.clone(), base_color: [1., 1., 1., alpha], alpha_mode, emissive, ..Default::default()
        };
        scene.materials.push((MatId(h), look));
        scene.meshes.push(Mesh {
            id: name.clone(), handle: MeshId(h), material: Some(name.clone()), data: cube(0.5, 0.5),
        });
        scene.nodes.push(NodeDef {
            id: name.clone(), handle: PartId(h), mesh_id: Some(name.clone()),
            translation: [h as f64, 0., 0.], ..scene.nodes[0].clone()
        });
        options.bakes[0].low.push(name);
    }
    let mut edit = Model::new(&scene.view());
    let pages = Arc::new(Pages::default());
    options.patch_cache = Some(Box::new(move || Some(pages.clone())));
    finish(&mut scene, &options).unwrap();
    assert_eq!(scene.textures.len(), 1);
    assert_eq!(scene.materials.len(), 7, "identical blend factors must share one slot");
    let ordinary = scene.material(scene.meshes[0].material.as_deref()).unwrap();
    assert_eq!((ordinary.id.as_str(), ordinary.alpha_mode, ordinary.emissive), ("atlas0", Opaque, [0.; 3]));
    for (i, expected) in looks.into_iter().enumerate() {
        let m = scene.material(scene.meshes[i + 1].material.as_deref()).unwrap();
        assert_eq!(m.texture_id, ordinary.texture_id);
        assert_eq!((m.alpha_mode, m.base_color[3], m.emissive), expected);
    }

    // Editing the material alone must keep the chart pixels and update the binding.
    edit.materials[2].1.emissive = [0.5, 0.25, 0.];
    let report = finish(&mut edit, &options).unwrap();
    let counts = &report["painted_patches"];
    assert!(counts["eligible"].as_u64().unwrap() > 0);
    assert_eq!(counts["reused"], counts["eligible"]);
    assert_eq!(scene.textures, edit.textures);
    assert_eq!(edit.material(edit.meshes[1].material.as_deref()).unwrap().emissive, [0.5, 0.25, 0.]);
}

fn assert_same_finish(actual: &Model, expected: &Model) {
    assert_eq!(actual.materials, expected.materials);
    assert_eq!(actual.textures, expected.textures);
    assert_eq!(actual.meshes.len(), expected.meshes.len());
    for (actual, expected) in actual.meshes.iter().zip(&expected.meshes) {
        assert_eq!((&actual.id, actual.handle, &actual.material), (&expected.id, expected.handle, &expected.material));
        assert_eq!(actual.data, expected.data);
    }
    assert_eq!(actual.nodes, expected.nodes);
    assert_eq!(actual.skeletons, expected.skeletons);
    assert_eq!(actual.clips, expected.clips);
    assert_eq!(actual.attached, expected.attached);
    for (id, expected) in &expected.textures {
        let actual = &actual.textures[id];
        assert_eq!(actual.albedo_png, expected.albedo_png, "albedo/material bytes changed for {id}");
        assert_eq!(actual.normal_png, expected.normal_png, "normal bytes changed for {id}");
        assert_eq!(actual.orm_png, expected.orm_png, "ambient/material bytes changed for {id}");
    }
}

fn rgb_png(width: u32, height: u32, pixels: &[[u8; 3]]) -> Vec<u8> {
    assert_eq!(pixels.len(), width as usize * height as usize);
    let bytes: Vec<u8> = pixels.iter().flatten().copied().collect();
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().unwrap().write_image_data(&bytes).unwrap();
    out
}

fn striped_model() -> Model {
    let mut model = model();
    let mesh = &mut model.meshes[1].data;
    for (uv, position) in mesh.uvs.iter_mut().zip(&mesh.positions) {
        *uv = [if position[0] < 0.0 { 0.1 } else { 0.9 }, 0.5];
    }
    let pixels: Vec<[u8; 3]> = (0..2)
        .flat_map(|_| (0..16).map(|x| if x < 8 { [245, 24, 12] } else { [12, 28, 245] }))
        .collect();
    let maps = GeneratedTextureMaps {
        size: 16,
        albedo_png: rgb_png(16, 2, &pixels),
        normal_png: rgb_png(16, 2, &[[128, 128, 255]; 32]),
        orm_png: rgb_png(16, 2, &[[255, 128, 0]; 32]),
        content_hash: "projection-stripe".into(),
        stats: TextureStats::default(),
    };
    model.textures.insert("stripe".into(), maps);
    let high = high_material(&mut model);
    high.base_color = [1.0; 4];
    high.texture_id = Some("stripe".into());
    model
}

#[test]
fn cached_finish_matches_cold_and_unchanged_calls_reuse_records() {
    let plan = plan();
    let mut direct = model();
    let direct_report = finish(&mut direct, &plan).unwrap();

    let mut no_pages = model();
    let no_pages_report = finish_cached(&mut no_pages, &plan, None).unwrap();
    assert_eq!(no_pages_report, direct_report);
    assert_same_finish(&no_pages, &direct);

    let pages = Pages::default();
    let mut cold = model();
    let cold_report = finish_cached(&mut cold, &plan, Some(&pages)).unwrap();
    check_report(cold_report, &direct_report, false);
    assert_same_finish(&cold, &direct);
    let (cold_reads, cold_writes) = pages.counts();
    assert!(cold_reads > 0, "cold call did not consult local pages");
    assert!(cold_writes > 0, "cold call did not save reusable projection records");

    let mut unchanged = model();
    let unchanged_report = finish_cached(&mut unchanged, &plan, Some(&pages)).unwrap();
    check_report(unchanged_report, &direct_report, true);
    assert_same_finish(&unchanged, &direct);
    let (warm_reads, warm_writes) = pages.counts();
    assert!(warm_reads > cold_reads);
    assert_eq!(warm_writes, cold_writes, "unchanged call recomputed and rewrote projection records");
}

#[test]
fn cached_projection_resamples_changed_color_and_uvs() {
    let plan = plan();
    let pages = Pages::default();
    let mut first = model();
    finish_cached(&mut first, &plan, Some(&pages)).unwrap();
    let old_color = first.textures["atlas0"].albedo_png.clone();
    let writes = pages.counts().1;

    let mut recolored = model();
    let high = high_material(&mut recolored);
    high.base_color = [0.05, 0.9, 0.1, 1.0];
    let mut direct_recolored = model();
    high_material(&mut direct_recolored).base_color = [0.05, 0.9, 0.1, 1.0];
    let direct_report = finish(&mut direct_recolored, &plan).unwrap();
    let report = finish_cached(&mut recolored, &plan, Some(&pages)).unwrap();
    check_report(report, &direct_report, true);
    assert_same_finish(&recolored, &direct_recolored);
    assert_ne!(recolored.textures["atlas0"].albedo_png, old_color, "cache replay kept the old source color");
    assert_eq!(pages.counts().1, writes, "color-only change should reuse geometric projections");

    let mut stripe_direct = striped_model();
    let stripe_expected_report = finish(&mut stripe_direct, &plan).unwrap();
    let mut stripe_cached = striped_model();
    let stripe_report = finish_cached(&mut stripe_cached, &plan, Some(&pages)).unwrap();
    check_report(stripe_report, &stripe_expected_report, true);
    assert_same_finish(&stripe_cached, &stripe_direct);
    let stripe_before = stripe_cached.textures["atlas0"].albedo_png.clone();
    let stripe_writes = pages.counts().1;

    let mut flipped = striped_model();
    for uv in &mut flipped.meshes[1].data.uvs {
        uv[0] = 1.0 - uv[0];
    }
    let mut flipped_direct = striped_model();
    for uv in &mut flipped_direct.meshes[1].data.uvs {
        uv[0] = 1.0 - uv[0];
    }
    let flipped_report = finish(&mut flipped_direct, &plan).unwrap();
    let report = finish_cached(&mut flipped, &plan, Some(&pages)).unwrap();
    check_report(report, &flipped_report, true);
    assert_same_finish(&flipped, &flipped_direct);
    assert_ne!(flipped.textures["atlas0"].albedo_png, stripe_before, "nonuniform source texture did not follow changed UVs");
    assert_eq!(pages.counts().1, stripe_writes, "UV-only change should reuse geometric projections");
}

#[derive(Clone, Copy)]
enum InputChange {
    HighGeometry,
    LowGeometry,
    HighNormal,
    LowNormal,
    Cage,
    Layout,
}

fn apply_change(model: &mut Model, plan: &mut Plan, change: InputChange) {
    match change {
        InputChange::HighGeometry => model.meshes[1].data.positions[0][0] += 0.013,
        InputChange::LowGeometry => model.meshes[0].data.positions[0][0] += 0.017,
        InputChange::HighNormal => model.meshes[1].data.normals[0] = [0.0, 0.0, -1.0],
        InputChange::LowNormal => model.meshes[0].data.normals[0] = [0.0, 0.0, -1.0],
        InputChange::Cage => plan.bakes[0].cage = 0.02,
        InputChange::Layout => plan.atlas.as_mut().unwrap().density = 30.0,
    }
}

fn assert_invalidated(pages: &Pages, change: InputChange, label: &str) {
    let mut expected = model();
    let mut expected_plan = plan();
    apply_change(&mut expected, &mut expected_plan, change);
    let expected_report = finish(&mut expected, &expected_plan).unwrap();

    let mut actual = model();
    let mut actual_plan = plan();
    apply_change(&mut actual, &mut actual_plan, change);
    let writes_before = pages.counts().1;
    let report = finish_cached(&mut actual, &actual_plan, Some(pages)).unwrap();
    check_report(report, &expected_report, false);
    assert_same_finish(&actual, &expected);
    assert!(pages.counts().1 > writes_before, "{label} did not invalidate projection records");
}

#[test]
fn projection_cache_invalidates_geometry_normals_cage_and_layout() {
    let pages = Pages::default();
    let mut seed = model();
    finish_cached(&mut seed, &plan(), Some(&pages)).unwrap();
    assert!(pages.counts().1 > 0);

    for (change, label) in [
        (InputChange::HighGeometry, "high geometry"),
        (InputChange::LowGeometry, "low geometry"),
        (InputChange::HighNormal, "high normals"),
        (InputChange::LowNormal, "low normals"),
        (InputChange::Cage, "cage"),
        (InputChange::Layout, "atlas layout"),
    ] {
        assert_invalidated(&pages, change, label);
    }
}

#[test]
fn malformed_projection_records_are_rejected_and_repaired() {
    for (kind, label) in [
        (Corruption::Truncated, "truncated"),
        (Corruption::Triangle, "invalid triangle"),
        (Corruption::Blocked, "blocked count over 40"),
        (Corruption::Weight, "nonfinite barycentric weight"),
    ] {
        let pages = Pages::default();
        let mut seed = model();
        finish_cached(&mut seed, &plan(), Some(&pages)).unwrap();
        let writes_before_repair = pages.counts().1;
        pages.corrupt(kind);

        let mut expected = model();
        let expected_report = finish(&mut expected, &plan()).unwrap();
        let mut repaired = model();
        let report = finish_cached(&mut repaired, &plan(), Some(&pages)).unwrap();
        check_report(report, &expected_report, false);
        assert_same_finish(&repaired, &expected);
        let writes_after_repair = pages.counts().1;
        assert!(writes_after_repair > writes_before_repair, "{label} records were not repaired");

        let mut hit = model();
        let hit_report = finish_cached(&mut hit, &plan(), Some(&pages)).unwrap();
        check_report(hit_report, &expected_report, true);
        assert_same_finish(&hit, &expected);
        assert_eq!(pages.counts().1, writes_after_repair, "{label} repaired records were not reusable");
    }
}
