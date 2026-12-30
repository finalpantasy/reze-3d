//! Reusing one chart must produce the same maps and new UVs as a fresh
//! finish, even after its neighbors, material or detail source change.
use super::*;
use super::super::shapes::pair;
use std::sync::Arc;

fn cached(mut input: Model, mut options: Plan, pages: Arc<impl BakePages + Send + 'static>) -> (Model, u64, u64) {
    let mut fresh = Model::new(&input.view());
    let expected = finish(&mut fresh, &options).unwrap();
    options.patch_cache = Some(Box::new(move || Some(pages.clone())));
    let mut report = finish(&mut input, &options).unwrap();
    let counts = report.as_object_mut().unwrap().remove("painted_patches").expect("no patch statistics");
    assert_eq!(report, expected);
    assert_same_finish(&input, &fresh);
    (input, counts["reused"].as_u64().unwrap(), counts["eligible"].as_u64().unwrap())
}

#[test]
fn moving_a_chart_reuses_local_pixels_including_its_gutter() {
    for density in [40., 40.1] {
        check_move(density);
    }
}

fn check_move(density: f64) {
    let pages = Arc::new(Pages::default());
    let (m, p) = pair(true, 4, density);
    let (first, hits, total) = cached(m, p, pages.clone());
    assert_eq!((hits, total), (0, 2));
    let (mut m, p) = pair(true, 4, density);
    m.meshes.reverse();
    m.materials[0].1.base_color = [0., 1., 0., 1.];
    let (second, hits, total) = cached(m, p, pages);
    assert_eq!((hits, total), (1, 2));
    let blue = |model: &Model| {
        model.meshes.iter().flat_map(|mesh| {
            mesh.data.positions.iter().zip(&mesh.data.uvs)
                .filter(|(p, _)| p[0] >= 2.).map(|(_, uv)| *uv)
        }).collect::<Vec<_>>()
    };
    assert!(!blue(&first).is_empty());
    assert_ne!(blue(&first), blue(&second), "fixture must actually move the reused chart");
}

#[test]
fn an_edit_can_reuse_a_plain_chart_larger_than_one_raw_record() {
    let pages = Arc::new(Pages::default());
    let scene = || {
        let (mut model, mut plan) = pair(false, 5, 1301.);
        // Force a single large sheet. Two smaller sheets would clip both
        // charts below the raw record limit and never exercise the table.
        let atlas = plan.atlas.as_mut().unwrap();
        atlas.size = 2048;
        atlas.count = 1;
        // One large chart with a diagonal edge and one small neighbor.
        for p in &mut model.meshes[1].data.positions {
            p[0] *= 0.1;
            p[1] *= 0.1;
        }
        (model, plan)
    };
    let (mut original, mut plan) = scene();
    let store = pages.clone();
    plan.patch_cache = Some(Box::new(move || Some(store.clone())));
    let cold = finish(&mut original, &plan).unwrap();
    assert_eq!(cold["sheet_size"], 2048);
    assert_eq!(cold["painted_patches"]["eligible"], 2);
    assert_eq!(pages.counts().1, 2);
    // 1301 texel intervals, the far endpoint and five pixels of padding.
    let cells = 1307usize.pow(2);
    let largest = pages.inner.lock().unwrap().records.values().map(Vec::len).max();
    assert_eq!(largest, Some(cells.div_ceil(2) + 1 + 8 * 9 + 32));

    let (mut changed, plan) = scene();
    changed.materials[1].1.base_color[0] = 1.;
    let (edited, hits, total) = cached(changed, plan, pages);
    assert_eq!((hits, total), (1, 2));
    assert_ne!(edited.textures, original.textures);
}

#[test]
fn projection_color_bytes_uvs_and_high_geometry_are_part_of_the_key() {
    let pages = Arc::new(Pages::default());
    let (original, hits, total) = cached(striped_model(), plan(), pages.clone());
    assert!(total > 0 && hits == 0);
    let (_, hits, _) = cached(striped_model(), plan(), pages.clone());
    assert_eq!(hits, total);
    for edit in 0..6 {
        let mut changed = striped_model();
        match edit {
            0 => changed.textures.get_mut("stripe").unwrap().albedo_png = rgb_png(16, 2, &[[15, 200, 10]; 32]),
            1 => changed.textures.get_mut("stripe").unwrap().normal_png = rgb_png(16, 2, &[[100, 70, 210]; 32]),
            2 => changed.textures.get_mut("stripe").unwrap().orm_png = rgb_png(16, 2, &[[155, 70, 35]; 32]),
            3 => for uv in &mut changed.meshes[1].data.uvs { uv[0] = 1. - uv[0]; },
            4 => changed.meshes[1].data.positions[0][0] += 0.005,
            _ => high_material(&mut changed).base_color[0] = 0.1,
        }
        let (result, hits, _) = cached(changed, plan(), pages.clone());
        assert_eq!(hits, 0, "high edit {edit}");
        if edit != 4 { assert_ne!(result.textures, original.textures); }
    }
    let mut cage = plan();
    cage.bakes[0].cage = 0.25;
    assert_eq!(cached(striped_model(), cage, pages).1, 0);
}

#[test]
fn damaged_patch_is_rebuilt_and_repaired() {
    let pages = Arc::new(Pages::default());
    let run = || {
        let (model, plan) = pair(false, 5, 88.);
        cached(model, plan, pages.clone())
    };
    assert_eq!(run().1, 0);
    for truncate in [false, true] {
        for bytes in pages.inner.lock().unwrap().records.values_mut() {
            if truncate { bytes.pop(); } else { bytes[0] ^= 1; }
        }
        assert_eq!(run().1, 0);
        assert_eq!(run().1, 2);
    }
}

#[test]
fn full_patch_store_still_paints_the_image() {
    struct Full;
    impl BakePages for Full {
        fn read(&self, _: &[u8; 32]) -> Option<Vec<u8>> { None }
        fn reserve(&self, _: usize) -> Option<reze_tex::pages::Reservation<'_>> { None }
        fn write(&self, _: [u8; 32], _: &[u8]) { panic!("wrote without room"); }
    }
    let (model, plan) = pair(false, 4, 88.);
    assert_eq!(cached(model, plan, Arc::new(Full)).1, 0);
}
