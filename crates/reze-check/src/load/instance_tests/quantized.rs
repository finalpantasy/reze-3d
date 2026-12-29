use super::{attrs, check, json, load, row, DVec3, Options, Value};

fn declare(root: &mut Value) {
    for key in ["extensionsUsed", "extensionsRequired"] {
        root[key]
            .as_array_mut()
            .unwrap()
            .push(json!("KHR_mesh_quantization"));
    }
}

// Reuse the float fixture's 12 bytes per point, with a prefix and padding
// full of nonzero values to catch reads at the wrong offset or stride.
fn positions(root: &mut Value, data: &mut [u8], kind: u32, normalized: bool) {
    declare(root);
    let (lo, hi): (i32, i32) = match (kind, normalized) {
        (5120, _) => (-128, 0),
        (5121, true) => (0, 255),
        (5121, false) => (0, 128),
        (5122, _) => (-32768, 0),
        (5123, true) => (0, 65535),
        (5123, false) => (0, 32768),
        _ => unreachable!(),
    };
    let width = if kind < 5122 { 1 } else { 2 };
    for (i, point) in data[..96].chunks_exact_mut(12).enumerate() {
        point.fill(0xcd);
        for axis in 0..3 {
            let v = if i & (1 << axis) == 0 { lo } else { hi };
            let off = 4 + axis * width;
            point[off..off + width].copy_from_slice(&v.to_le_bytes()[..width]);
        }
    }
    root["bufferViews"][0]["byteStride"] = json!(12);
    root["accessors"][0] = json!({"bufferView":0,"byteOffset":4,"componentType":kind,
        "type":"VEC3","count":8,"normalized":normalized,"min":[lo,lo,lo],"max":[hi,hi,hi]});
    // REZE bakes the decode scale into instance TRS or the ordinary node.
    let scale = if normalized {
        1.0
    } else {
        1.0 / (hi - lo) as f32
    };
    attrs(root)["SCALE"] = json!(3);
    for s in data[156..180].chunks_exact_mut(4) {
        s.copy_from_slice(&scale.to_le_bytes());
    }
    root["nodes"][2]["scale"] = json!([scale, scale, scale]);
}

#[test]
fn all_position_encodings_place_both_the_instances_and_the_stop() {
    let original = load(&row(|_, _| {})).unwrap();
    for kind in 5120..=5123 {
        for normalized in [true, false] {
            let bytes = row(|r, b| positions(r, b, kind, normalized));
            let model = load(&bytes).unwrap();
            let shift = if matches!(kind, 5120 | 5122) {
                -DVec3::ONE
            } else {
                DVec3::ZERO
            };
            assert_eq!(model.soups[0].tris.len(), 36);
            for (actual, expected) in model.soups[0]
                .tris
                .iter()
                .flatten()
                .zip(original.soups[0].tris.iter().flatten())
            {
                assert!(
                    actual.abs_diff_eq(*expected + shift, 1e-12),
                    "{kind} {normalized} {actual}"
                );
            }
            let report = check(&bytes, &Options::default()).unwrap();
            assert!(report.skipped.is_empty());
            assert_eq!(report.findings.len(), 1);
            assert_eq!(report.findings[0].kind, "overlap");
            assert!((report.findings[0].depth_mm - 250.).abs() < 1e-6);
        }
    }
}

#[test]
fn quantized_ordinary_geometry_can_be_checked_without_instances() {
    let bytes = row(|r, b| {
        positions(r, b, 5123, false);
        r["scenes"][0]["nodes"] = json!([2]);
    });
    let model = load(&bytes).unwrap();
    assert_eq!(model.soups[0].tris.len(), 12);
    let max = model.soups[0]
        .tris
        .iter()
        .flatten()
        .copied()
        .fold(DVec3::NEG_INFINITY, DVec3::max);
    assert!(max.abs_diff_eq(DVec3::new(2.75, 1.17, 1.14), 1e-12));
}

#[test]
fn packed_normals_keep_the_reversed_face_check() {
    for (kind, stride) in [(5120, 4usize), (5122, 8)] {
        let bytes = row(|r, b| {
            declare(r);
            let base = b.len();
            for _ in 0..8 {
                b.resize(b.len() + stride, 0);
                // All normals face -Z, so each cube has two reversed +Z triangles.
                let z = b.len() - 1 - stride / 4;
                b[z] = 0x80;
            }
            r["bufferViews"].as_array_mut().unwrap().push(json!(
                {"buffer":0,"byteOffset":base,"byteLength":8*stride,"byteStride":stride}));
            r["accessors"].as_array_mut().unwrap().push(json!(
                {"bufferView":5,"type":"VEC3","componentType":kind,"normalized":true,"count":8}));
            r["buffers"][0]["byteLength"] = json!(b.len());
            r["meshes"][0]["primitives"][0]["attributes"]["NORMAL"] = json!(5);
        });
        let model = load(&bytes).unwrap();
        assert!(model.skipped.is_empty(), "{:?}", model.skipped);
        assert_eq!(
            model
                .flaws
                .iter()
                .filter(|f| f.flipped)
                .map(|f| f.count)
                .sum::<usize>(),
            6
        );
    }
}

#[test]
fn malformed_or_undeclared_quantization_cannot_erase_a_contact() {
    for (path, value) in [
        ("/extensionsUsed", json!([])),
        ("/extensionsRequired", json!(["EXT_mesh_gpu_instancing"])),
        ("/bufferViews/0/byteStride", json!(null)),
        ("/bufferViews/0/byteLength", json!(93)),
        ("/accessors/0/byteOffset", json!(2)),
        ("/accessors/0/componentType", json!(5125)),
    ] {
        let bytes = row(|r, b| {
            positions(r, b, 5123, false);
            *r.pointer_mut(path).unwrap() = value;
        });
        assert!(load(&bytes).is_err(), "{path}");
    }
}
