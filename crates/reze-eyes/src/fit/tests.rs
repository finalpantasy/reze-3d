use super::*;
use serde_json::json;

fn camera() -> Value {
    json!({"azimuth_deg": 0, "elevation_deg": 0, "center_m": [0,0,0], "px_per_m": 64})
}

fn reference() -> Img {
    let mut image = Img::new(384, 256, [0; 4]);
    for row in image.px.chunks_exact_mut(image.w).skip(64).take(128) {
        row[64..320].fill([74, 112, 34, 255]);
    }
    image
}

fn plate(x: f32, y: f32, z: f32) -> Mesh {
    let mut mesh = Mesh::default();
    mesh.add_part("base", &[[-x, -y, z], [x, -y, z], [x, y, z], [-x, y, z]], &[[0, 1, 2], [0, 2, 3]]).unwrap();
    mesh
}

#[test]
fn signed_changes_below_a_pixel_and_hidden_depth() {
    let view = View::prepare(reference(), &camera(), None, None, vec![]).unwrap();
    assert_eq!(view.size(), (384, 256));
    for coarse in [true, false] {
        let best = view.score(&plate(2.0, 1.0, 0.0), coarse).unwrap();
        let hidden = view.score(&plate(2.0, 1.0, 4.0), coarse).unwrap();
        assert_eq!(best.residuals, hidden.residuals);
        assert_eq!(best.iou, 1.0);
        assert_eq!(best.loss, 0.0);
        let larger = view.score(&plate(2.002, 1.0, 0.0), coarse).unwrap();
        let smaller = view.score(&plate(1.998, 1.0, 0.0), coarse).unwrap();
        for score in [&larger, &smaller] {
            assert_eq!(score.residuals.len(), best.residuals.len());
            assert!(score.loss > 0.0 && score.loss < 1e-5);
            assert!(score.iou < 1.0 && score.iou > 0.999);
            assert!((score.proportion_error - 0.001).abs() < 2e-6);
        }
        assert!(larger.residuals.iter().zip(&smaller.residuals).any(|(a, b)| a * b < 0.0));
    }
}

#[test]
fn orthographic_cardinal_views_cannot_reveal_the_hidden_axis_through_roundoff() {
    for (az, el, hidden) in [
        (90, 0, Vec3::X), (-90, 0, Vec3::X), (180, 0, Vec3::Z),
        (360, 0, Vec3::Z), (38, 90, Vec3::Y), (0, -90, Vec3::Y),
    ] {
        let mut pose = camera();
        pose["azimuth_deg"] = json!(az);
        pose["elevation_deg"] = json!(el);
        let cam = camera::read(&pose, 384, 256).unwrap();
        let p = Vec3::new(1.2, 0.3, 2.4);
        assert_eq!(cam.project(p).0, cam.project(p + hidden * 10.).0, "{az}, {el}");
        pose["distance_m"] = json!(80.);
        let cam = camera::read(&pose, 384, 256).unwrap();
        assert_ne!(cam.project(p).0, cam.project(p + hidden * 10.).0);
    }
}

#[test]
fn occluder_contributes_neither_an_edge_nor_a_missing_area() {
    let mut image = reference();
    let mut ignore = Img::new(384, 256, [0, 0, 0, 255]);
    for y in 0..256 {
        image.px[384 * y + 140..384 * y + 210].fill([0; 4]);
        ignore.px[384 * y + 140..384 * y + 210].fill([255; 4]);
    }
    let model = plate(2.0, 1.0, 0.0);
    let full = View::prepare(image.clone(), &camera(), None, None, vec![]).unwrap();
    let hole = full.score(&model, false).unwrap();
    assert_eq!(hole.proportion_error, 0.0);
    assert!(hole.iou < 0.75 && hole.loss > 0.0);
    let view = View::prepare(image, &camera(), None, Some(ignore), vec![]).unwrap();
    let mut with_hidden = model.clone();
    with_hidden.add_part("hidden", &[[-0.4, 1.8, 0.], [0.1, 1.8, 0.], [0.0, 0.0, 0.]], &[[0, 1, 2]]).unwrap();
    for coarse in [true, false] {
        for candidate in [&model, &with_hidden] {
            let score = view.score(candidate, coarse).unwrap();
            assert_eq!(score.iou, 1.0);
            assert_eq!(score.loss, 0.0);
        }
    }
    let over = view.overlay(&with_hidden).unwrap();
    assert_eq!(over.px[100 * 384 + 64], [20, 170, 90, 255]);
    assert_eq!(over.px[100 * 384 + 164], [155, 155, 155, 255]);
}

#[test]
fn landmark_uses_union_of_named_bounds_even_inside_the_silhouette() {
    let mark = Landmark { part: "rim".into(), at: [0.5, 1.0, 0.5], pixel: [192., 96.] };
    let view = View::prepare(reference(), &camera(), None, None, vec![mark]).unwrap();
    let mut model = plate(2.0, 1.0, 0.0);
    assert!(view.score(&model, false).unwrap_err().contains("rim"));
    model.add_part("rim", &[[-1., 0.5, 0.], [0., 0.5, 0.], [0., 0., 0.]], &[[0, 1, 2]]).unwrap();
    let moved = view.score(&model, false).unwrap();
    assert_eq!(moved.iou, 1.0);
    assert_eq!(moved.landmark_px, Some(32.0));
    assert!(moved.loss > 0.0);
    model.add_part("rim", &[[1., 0.5, 0.], [0., 0.5, 0.], [0., 0., 0.]], &[[0, 1, 2]]).unwrap();
    let matched = view.score(&model, false).unwrap();
    assert_eq!(matched.landmark_px, Some(0.0));
    assert_eq!(matched.loss, 0.0);
}

fn report() -> Value {
    json!({"camera": {"picture": [384.0,256.0], "raw": {
        "right":[1,0,0], "down":[0,-1,0], "stretch":[1,1,1], "center":[0,0,0],
        "shift":[0,0], "scale":64, "inv_distance":0.125, "mid":[192,128]
    }}})
}

#[test]
fn report_and_explicit_camera_fix_the_same_perspective() {
    let mut options = camera();
    options["distance_m"] = json!(8);
    let a = View::prepare(reference(), &options, None, None, vec![]).unwrap();
    let b = View::prepare(reference(), &report(), None, None, vec![]).unwrap();
    let model = plate(1.0, 0.5, 4.0);
    assert_eq!(a.score(&model, false).unwrap().loss, 0.0);
    assert_eq!(b.score(&model, false).unwrap().loss, 0.0);
    let moved = plate(1.0, 0.5, 0.0);
    let wrong = a.score(&moved, false).unwrap();
    assert_eq!(wrong.iou, 0.25);
    assert_eq!(wrong.residuals, b.score(&moved, false).unwrap().residuals);
    assert!(b.score(&plate(1.0, 0.5, 8.0), false).is_err());
}

#[test]
fn compare_cannot_calibrate_the_camera_by_stretching_the_fitted_model() {
    // compare matched a 1.72 m model to a 2 m reference by stretching
    // the model, with 99.8% overlap and a "good" camera.
    let mut v = report();
    v["camera_sure"] = json!("good");
    v["camera"]["raw"]["stretch"] = json!([1.0761274, 0.9292263, 0.9999997]);
    let reason = camera::read(&v, 384, 256).unwrap_err();
    assert!(reason.contains("stretched") && reason.contains("measure-ref --origin"), "{reason}");
    v["camera"]["raw"]["stretch"] = json!([1.0, 1.0, 1.01]);
    assert!(camera::read(&v, 384, 256).is_err());
    v["camera"]["raw"]["stretch"] = json!([1.0, 1.0000002, 0.9999997]);
    assert!(camera::read(&v, 384, 256).is_ok());
}

#[test]
fn refuse_unplaced_broken_or_mismatched_cameras() {
    for (key, value) in [
        ("distance_m", json!(0)),
        ("elevation_deg", json!(91)),
        ("center_px", json!([10])),
        ("px_per_m", json!(-2)),
        ("px_per_cm", json!(1)),
    ] {
        let mut bad = camera();
        bad[key] = value;
        assert!(camera::read(&bad, 384, 256).is_err());
    }
    let mut bad = report();
    for confidence in [json!("not solved"), json!("not solved "), json!(false)] {
        bad["camera_sure"] = confidence;
        assert!(camera::read(&bad, 384, 256).is_err());
    }
    bad["camera_sure"] = json!("weak");
    assert!(camera::read(&bad, 384, 256).is_ok());
    assert!(camera::read(&bad, 256, 384).is_err());
    bad["camera"]["placed"] = json!(false);
    assert!(camera::read(&bad, 384, 256).unwrap_err().contains("origin"));
    bad["camera"]["placed"] = json!(true);
    assert!(camera::read(&bad, 384, 256).is_ok());
    bad["camera"]["raw"]["down"] = json!([1, 0, 0]);
    assert!(camera::read(&bad, 384, 256).is_err());
}

#[test]
fn reject_bad_geometry_and_missing_evidence() {
    let mut model = Mesh::default();
    assert!(model.add_part("a", &[[0.; 3]], &[[0, 1, 2]]).is_err());
    assert!(model.add_part("a", &[[f32::NAN; 3]], &[[0, 0, 0]]).is_err());
    let full = Img::new(384, 256, [255; 4]);
    let blank = Img::new(384, 256, [0, 0, 0, 255]);
    assert!(View::prepare(reference(), &camera(), Some(blank), None, vec![]).is_err());
    assert!(View::prepare(reference(), &camera(), None, Some(full), vec![]).is_err());
    let mark = Landmark { part: "base".into(), at: [0.5; 3], pixel: [192., 128.] };
    assert!(View::prepare(reference(), &camera(), None, Some(reference()), vec![mark]).is_err());
}

#[test]
fn plain_background_and_supplied_mask_both_find_the_object() {
    let mut opaque = reference();
    for p in &mut opaque.px {
        if p[3] == 0 {
            *p = [255; 4];
        }
    }
    for mask in [None, Some(reference())] {
        let view = View::prepare(opaque.clone(), &camera(), mask, None, vec![]).unwrap();
        let right = view.score(&plate(2., 1., 0.), false).unwrap();
        let wrong = view.score(&plate(1.9, 1.1, 0.), false).unwrap();
        assert!(right.iou > 0.99, "{}", right.iou);
        assert!(right.loss < wrong.loss);
    }
}

#[test]
fn angled_photo_and_custom_pixel_center_agree_with_compare_projection() {
    let cam = Cam::look(Vec3::new(0.3, 0.1, 0.0), 43.0, 14.0, 75.0, 1.0 / 9.0, Vec2::new(208.0, 138.0));
    let options =
        json!({"azimuth_deg":43,"elevation_deg":14,"center_m":[0.3,0.1,0.0],"center_px":[208,138],"px_per_m":75,"distance_m":9});
    let mesh = plate(2., 1., 0.);
    let buffer = raster::draw_soup(&mesh.positions, &mesh.triangles, &cam, 384, 256);
    let mut image = Img::new(buffer.w, buffer.h, [0; 4]);
    for (pixel, tri) in image.px.iter_mut().zip(buffer.tri) {
        if tri != NONE {
            *pixel = [255; 4];
        }
    }
    let view = View::prepare(image, &options, None, None, vec![]).unwrap();
    for coarse in [true, false] {
        let right = view.score(&mesh, coarse).unwrap();
        let wrong = view.score(&plate(1.9, 1.05, 0.1), coarse).unwrap();
        assert!(right.iou > 0.99 && wrong.iou < 0.95, "{} vs {}", right.iou, wrong.iou);
        assert!(right.loss < wrong.loss);
    }
}

#[test]
fn doubling_the_pixel_density_keeps_the_objective_comparable() {
    let small = reference();
    let mut big = Img::new(2 * small.w, 2 * small.h, [0; 4]);
    for (i, p) in big.px.iter_mut().enumerate() {
        *p = small.px[(i / big.w / 2) * small.w + i % big.w / 2];
    }
    let a = View::prepare(small, &camera(), None, None, vec![]).unwrap();
    let mut options = camera();
    options["px_per_m"] = json!(128);
    let b = View::prepare(big, &options, None, None, vec![]).unwrap();
    let model = plate(1.75, 1.125, 0.);
    let (s, t) = (a.score(&model, false).unwrap(), b.score(&model, false).unwrap());
    assert_eq!(s.iou, t.iou);
    assert!((s.loss / t.loss - 1.).abs() < 0.01, "{} vs {}", s.loss, t.loss);
}

#[test]
fn aspect_residual_distinguishes_width_from_scale_and_counts_toward_loss() {
    let mut ignore = Img::new(384, 256, [0, 0, 0, 255]);
    for row in ignore.px.chunks_exact_mut(ignore.w) {
        row[148..172].fill([255; 4]);
    }
    let full = View::prepare(reference(), &camera(), None, None, vec![]).unwrap();
    let partial = View::prepare(reference(), &camera(), None, Some(ignore), vec![]).unwrap();
    for coarse in [true, false] {
        for (shape, expected) in [(plate(2.25, 1., 0.), 1. / 9.), (plate(1.75, 1., 0.), -0.125), (plate(1.75, 0.875, 0.), 0.)] {
            let score = full.score(&shape, coarse).unwrap();
            let (&aspect, rest) = score.residuals.split_last().unwrap();
            assert!((aspect - 0.08 * expected).abs() < 1e-7);
            assert!((score.proportion_error - expected.abs()).abs() < 1e-7);
            let other: f64 = rest.iter().map(|x| x * x).sum();
            assert!((score.loss - other - aspect * aspect).abs() < 1e-12);
            let masked = partial.score(&shape, coarse).unwrap();
            assert!((masked.residuals.last().unwrap() - 0.5 * aspect).abs() < 1e-7);
        }
    }
}

#[test]
fn plain_background_resists_compression_ringing_and_preserves_light_paint() {
    let mut image = Img::new(384, 256, [220, 220, 220, 255]);
    // A few pixels of alternating chroma outside an otherwise sharp edge,
    // like the bands between blocks in a compressed photo.
    for (i, pixel) in image.px.iter_mut().enumerate() {
        let (x, y) = (i % image.w, i / image.w);
        let distance = x.abs_diff(x.clamp(64, 319)).max(y.abs_diff(y.clamp(64, 191)));
        *pixel = match distance {
            0 if x < 192 => [80, 115, 190, 255],
            0 => [248, 210, 198, 255], // Almost the same luma as the background.
            1 => [229, 217, 212, 255],
            2..=7 if (x / 8 + y / 8) % 2 == 0 => [216, 222, 227, 255],
            2..=7 => [225, 219, 211, 255],
            _ => *pixel,
        };
    }
    image.px[12 * image.w + 50] = [180, 180, 180, 255]; // An isolated speck.
    let view = View::prepare(image, &camera(), None, None, vec![]).unwrap();
    let score = view.score(&plate(2., 1., 0.), false).unwrap();
    assert!(score.iou > 0.995 && score.proportion_error < 0.005, "IoU {}, aspect {}", score.iou, score.proportion_error);
}

#[test]
fn busy_background_still_requires_a_mask() {
    let mut image = reference();
    for (i, p) in image.px.iter_mut().enumerate() {
        if p[3] == 0 {
            let v = ((i as u32).wrapping_mul(2654435761) >> 24) as u8;
            *p = [v, v.wrapping_mul(3), 255 - v, 255];
        }
    }
    assert!(View::prepare(image.clone(), &camera(), None, None, vec![]).err().unwrap().contains("mask"));
    let view = View::prepare(image, &camera(), Some(reference()), None, vec![]).unwrap();
    assert_eq!(view.score(&plate(2., 1., 0.), false).unwrap().iou, 1.);
}

#[test]
fn solid_backdrop_keeps_openings_and_defers_ambiguous_pictures_to_compare() {
    let mut image = Img::new(128, 128, [12, 16, 22, 255]);
    for row in image.px.chunks_exact_mut(image.w).skip(16).take(96) {
        row[16..112].fill([240, 210, 167, 255]);
    }
    for row in image.px.chunks_exact_mut(image.w).skip(40).take(48) {
        row[40..88].fill([12, 16, 22, 255]);
    }
    let alpha = matte::extract(&image).unwrap();
    assert_eq!(alpha[32 * 128 + 32], 255);
    assert_eq!(alpha[64 * 128 + 64], 0);

    // Uneven light, a soft shadow and thin ink on paper each need the
    // existing gradient and line-drawing checks.
    image.px[0] = [25, 30, 32, 255];
    assert!(matte::extract(&image).is_none());
    for color in [[210, 210, 210, 255], [15, 15, 15, 255]] {
        let mut drawing = Img::new(128, 128, [220, 220, 220, 255]);
        let thick = if color[0] > 100 { 32 } else { 2 };
        for row in drawing.px.chunks_exact_mut(drawing.w).skip(24).take(80) {
            row[64..64 + thick].fill(color);
        }
        assert!(matte::extract(&drawing).is_none());
    }
}

#[test]
fn coarse_guidance_uses_the_same_spans_and_can_separate_a_roof_from_its_walls() {
    let view = View::prepare(reference(), &camera(), None, None, vec![]).unwrap();
    let house = |eave| {
        let mut mesh = Mesh::default();
        let vertices = [[-2., -1., 0.], [2., -1., 0.], [2., eave, 0.], [0., 1., 0.], [-2., eave, 0.]];
        mesh.add_part("house", &vertices, &[[0, 1, 2], [0, 2, 4], [4, 2, 3]]).unwrap();
        mesh
    };
    let a = view.score(&house(0.2), true).unwrap();
    let b = view.score(&house(0.6), true).unwrap();
    let plain = view.score(&house(0.2), false).unwrap();
    assert_eq!(plain.residuals, a.residuals);
    assert_eq!(plain.iou, a.iou);
    assert_eq!(plain.loss, a.loss);
    assert!(plain.coarse.is_none());
    let (x, y) = (a.coarse.unwrap(), b.coarse.unwrap());
    assert_eq!(x.len(), y.len());
    assert!(x.len() < plain.residuals.len());
    assert!(x.iter().all(|v| v.is_finite()));
    // Similar bounding boxes, different diagonal support.
    assert!((a.proportion_error - b.proportion_error).abs() < 0.005);
    assert!(x.iter().zip(&y).rev().take(12).any(|(u, v)| (u - v).abs() > 0.01));
}

#[test]
fn coarse_landmarks_and_offscreen_geometry_have_finite_responses() {
    let mark = Landmark { part: "base".into(), at: [0.5; 3], pixel: [187., 131.] };
    let v = View::prepare(reference(), &camera(), None, None, vec![mark]).unwrap();
    for offset in [0., 100.] {
        let mut m = Mesh::default();
        let corners = [[offset - 2., -1., 0.], [offset + 2., -1., 0.], [offset + 2., 1., 0.], [offset - 2., 1., 0.]];
        m.add_part("base", &corners, &[[0, 1, 2], [0, 2, 3]]).unwrap();
        let s = v.score(&m, true).unwrap();
        let r = s.coarse.as_ref().unwrap();
        assert!(r.iter().all(|x| x.is_finite()));
        assert_eq!(&r[r.len() - 2..], &s.residuals[s.residuals.len() - 2..]);
    }
}
