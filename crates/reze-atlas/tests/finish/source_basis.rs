//! Decode the finished normal in the new UV frame, including on a cache hit.
use super::super::shapes::pair;
use super::*;
use glam::Vec3;
use reze_tex::picture::Picture;
use std::sync::Arc;

const NEG: [f32; 4] = [1., 0., 0., -1.];
const POS: [f32; 4] = [1., 0., 0., 1.];

fn scene(detail: bool, tangent: Option<[f32; 4]>) -> (Model, Plan) {
    let (mut model, mut plan) = pair(true, 4, 32.);
    // Keep the plain control square in a separate slot.
    model.materials[1].1.double_sided = true;
    model.materials[0].1.texture_id = Some("ink".into());
    let png = |c| rgb_png(16, 16, &[c; 256]);
    model.textures.insert("ink".into(), GeneratedTextureMaps {
        size: 16,
        albedo_png: png([188, 64, 20]),
        normal_png: png([128, 230, 204]), // (0, 0.8, 0.6) in the source frame
        orm_png: png([255, 150, 10]),
        content_hash: "same".into(),
        stats: Default::default(),
    });
    let painted = if detail {
        let mut high = model.meshes[0].clone();
        high.id = "detail".into();
        high.handle = MeshId(3);
        for p in &mut high.data.positions { p[2] = 0.01; }
        model.meshes[0].material = None;
        plan.bakes.push(Bake { low: vec!["face0".into()], high: vec![high.id.clone()], cage: 0.05 });
        model.meshes.push(high);
        2
    } else {
        0
    };
    let d = &mut model.meshes[painted].data;
    if let Some(t) = tangent { d.tangents = vec![t; d.positions.len()]; }
    d.validate().unwrap();
    (model, plan)
}

fn check_normal(model: &Model, direction: Vec3) {
    let mesh = model.meshes.iter().find(|m| m.id == "face0").unwrap();
    let d = &mesh.data;
    d.validate().unwrap();
    let look = model.material(mesh.material.as_deref()).unwrap();
    let maps = &model.textures[look.texture_id.as_ref().unwrap()];
    let image = Picture::decode(&maps.normal_png, "atlas normal").unwrap();
    assert!(!d.indices.is_empty());
    for tri in &d.indices {
        let ids = tri.map(|i| i as usize);
        let [u, v] = [0, 1].map(|k| {
            let uv = ids.iter().map(|&i| d.uvs[i][k]).sum::<f32>() / 3.;
            (uv * maps.size as f32) as usize
        });
        let pixel = image.rgba[v * image.w + u];
        let [x, y, z] = [0, 1, 2].map(|k| pixel[k] as f32 / 127.5 - 1.);
        let n = Vec3::from_array(d.normals[ids[0]]);
        let [tx, ty, tz, w] = d.tangents[ids[0]];
        let t = Vec3::new(tx, ty, tz);
        let world = t * x + n.cross(t) * (w * y) + n * z;
        let expected = direction * 0.8 + Vec3::Z * 0.6;
        assert!((world - expected).length() < 0.03, "got {world:?}, expected {expected:?}");
    }
}

#[test]
fn authored_direction_and_sign_survive_packing_and_projection() {
    for detail in [false, true] {
        let bake = |frame| {
            let (mut m, p) = scene(detail, frame);
            finish(&mut m, &p).unwrap();
            m
        };
        let fallback = bake(None);
        let negative = bake(Some(NEG));
        let positive = bake(Some(POS));
        check_normal(&fallback, -Vec3::Y);
        check_normal(&negative, -Vec3::Y);
        check_normal(&positive, Vec3::Y);
        check_normal(&bake(Some([0., 1., 0., 1.])), -Vec3::X);
        let before = &negative.textures["atlas0"];
        let after = &positive.textures["atlas0"];
        assert!(before.albedo_png == after.albedo_png && before.orm_png == after.orm_png);
        assert!(before.normal_png != after.normal_png);
    }
}

#[test]
fn a_tinted_surface_keeps_its_authored_frame_with_or_without_splits() {
    for end in [1., 0.5] {
        let (mut model, mut plan) = scene(false, Some(POS));
        plan.tints.insert("face0".into(), vec![reze_atlas::Tint::Height {
            bottom: [0.25; 3], top: [1.; 3], y0: 0., y1: end,
        }]);
        finish(&mut model, &plan).unwrap();
        let d = &model.meshes.iter().find(|m| m.id == "face0").unwrap().data;
        assert_eq!(d.indices.len() > 2, end < 1.);
        assert_eq!(d.colors.len(), d.positions.len());
        check_normal(&model, Vec3::Y);
    }
}

#[test]
fn a_sign_edit_repaints_only_the_affected_chart_and_reuses_the_rays() {
    for detail in [false, true] {
        let patches = Arc::new(Pages::default());
        let rays = Pages::default();
        let cached = |frame, hits| {
            let (mut m, mut p) = scene(detail, Some(frame));
            let store = patches.clone();
            p.patch_cache = Some(Box::new(move || Some(store.clone())));
            let report = finish_cached(&mut m, &p, Some(&rays)).unwrap();
            assert_eq!(report["painted_patches"]["eligible"], 2);
            assert_eq!(report["painted_patches"]["reused"], hits);
            if detail && hits == 1 {
                let texels = &report["projection_texels"];
                assert!(texels["eligible"].as_u64().unwrap() > 0);
                assert_eq!(texels["reused"], texels["eligible"]);
            }
            m
        };
        cached(NEG, 0);
        cached(NEG, 2);
        let (mut fresh, plan) = scene(detail, Some(POS));
        finish(&mut fresh, &plan).unwrap();
        assert_same_finish(&cached(POS, 1), &fresh);
        assert_same_finish(&cached(POS, 2), &fresh);
    }
}
