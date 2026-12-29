use super::load;
use crate::{check, Options};
use glam::DVec3;
use serde_json::{json, Value};

mod names;
mod quantized;

// A row of two touching cubes, with a separate stop cutting into the last one.
fn row(edit: impl FnOnce(&mut Value, &mut Vec<u8>)) -> Vec<u8> {
    let mut data = vec![];
    for i in 0..8 {
        for j in 0..3 {
            data.extend_from_slice(&(((i >> j) & 1) as f32).to_le_bytes());
        }
    }
    for [a, b, c, d] in [
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ] {
        data.extend_from_slice(&[a, b, c, a, c, d]);
    }
    for v in [0f32, 0., 0., 1., 0., 0., 1., 1., 1., -2., 1., 1.] {
        data.extend_from_slice(&v.to_le_bytes());
    }
    data.extend_from_slice(&[0, 0, 0, 127, 0, 0, 127, 0]);
    let mut root = json!({
        "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0,2]}],
        "extensionsUsed":["EXT_mesh_gpu_instancing"],"extensionsRequired":["EXT_mesh_gpu_instancing"],
        "nodes":[{"name":"Row","children":[1]},
                 {"name":"Row_piece","mesh":0,"extensions":{"EXT_mesh_gpu_instancing":{"attributes":{"TRANSLATION":2}}}},
                 {"name":"Stop","mesh":0,"translation":[1.75,0.17,0.14]}],
        "extras":{"reze_motion":{"parts":[{"name":"Row","kind":"fixed","at":[0,0,0]},
                                             {"name":"Stop","kind":"fixed","at":[0,0,0]}]}},
        "meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1}]}],
        "accessors":[
            {"bufferView":0,"componentType":5126,"count":8,"type":"VEC3","min":[0,0,0],"max":[1,1,1]},
            {"bufferView":1,"componentType":5121,"count":36,"type":"SCALAR"},
            {"bufferView":2,"componentType":5126,"count":2,"type":"VEC3"},
            {"bufferView":3,"componentType":5126,"count":2,"type":"VEC3"},
            {"bufferView":4,"componentType":5120,"count":2,"type":"VEC4","normalized":true}],
        "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":96},{"buffer":0,"byteOffset":96,"byteLength":36},
            {"buffer":0,"byteOffset":132,"byteLength":24},{"buffer":0,"byteOffset":156,"byteLength":24},
            {"buffer":0,"byteOffset":180,"byteLength":8}],
        "buffers":[{"byteLength":data.len()}]
    });
    edit(&mut root, &mut data);
    let mut text = serde_json::to_vec(&root).unwrap();
    text.resize(text.len().next_multiple_of(4), b' ');
    let mut out = Vec::new();
    for v in [
        0x46546c67u32,
        2,
        (28 + text.len() + data.len()) as u32,
        text.len() as u32,
        0x4e4f534a,
    ] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend(text);
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend(data);
    out
}

fn attrs(root: &mut Value) -> &mut Value {
    &mut root["nodes"][1]["extensions"]["EXT_mesh_gpu_instancing"]["attributes"]
}

#[test]
fn only_the_last_instance_hits() {
    let r = check(&row(|_, _| {}), &Options::default()).unwrap();
    assert_eq!(r.triangles, 36);
    let cut = r.findings.iter().find(|f| f.kind == "overlap").unwrap();
    assert_eq!((&*cut.a, cut.b.as_deref()), ("Row", Some("Stop")));
    assert!(cut.at.x > 1.7 && cut.depth_mm > 249.0, "{cut:?}");
}

// The export regression: a stop clips only copy 12. Alternate the orientation
// so a misplaced or misread rotation also changes the contact.
fn long_row(instanced: bool, lods: bool) -> Value {
    let glb = row(|root, data| {
        root["nodes"][2]["translation"][0] = json!(11.75);
        let start = data.len();
        if !instanced {
            root.as_object_mut().unwrap().remove("extensionsRequired");
            root.as_object_mut().unwrap().remove("extensionsUsed");
        }
        for i in 0..12 {
            let odd = i % 2;
            let t = [(i + odd) as f32, odd as f32, 0.];
            let q = [0i16, 0, odd * i16::MAX, (1 - odd) * i16::MAX];
            if instanced {
                data.extend_from_slice(&[0xff; 4]);
                data.extend(t.into_iter().flat_map(f32::to_le_bytes));
                data.extend(q.into_iter().flat_map(i16::to_le_bytes));
            } else {
                let node = json!({"mesh":0,"translation":t,"rotation":[0,0,odd,1-odd]});
                if i == 0 {
                    root["nodes"][1] = node;
                } else {
                    let id = root["nodes"].as_array().unwrap().len();
                    root["nodes"][0]["children"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!(id));
                    root["nodes"].as_array_mut().unwrap().push(node);
                }
            }
        }
        if instanced {
            root["buffers"][0]["byteLength"] = json!(data.len());
            root["bufferViews"][2] = json!({"buffer":0,"byteOffset":start,"byteLength":data.len()-start,"byteStride":24});
            root["accessors"][2] = json!({"bufferView":2,"byteOffset":4,"componentType":5126,"count":12,"type":"VEC3"});
            root["accessors"][4] = json!({"bufferView":2,"byteOffset":16,"componentType":5122,"count":12,"type":"VEC4","normalized":true});
            *attrs(root) = json!({"TRANSLATION":2,"ROTATION":4});
        }
        if lods {
            let id = root["nodes"].as_array().unwrap().len();
            root["nodes"]
                .as_array_mut()
                .unwrap()
                .push(json!({"mesh":0,"translation":[20,1,0]}));
            // Two holders can reference the same replacement.
            for holder in [1, 2] {
                root["nodes"][holder]["extensions"]["MSFT_lod"] = json!({"ids":[id]});
            }
            if !instanced {
                root["extensionsUsed"] = json!([]);
            }
            root["extensionsUsed"]
                .as_array_mut()
                .unwrap()
                .push(json!("MSFT_lod"));
        }
    });
    let mut report = check(&glb, &Options::default()).unwrap().json();
    report.as_object_mut().unwrap().remove("ms");
    report
}

#[test]
fn interleaved_short_rotations_and_shared_lods_match_an_expanded_row() {
    let reference = long_row(false, false);
    assert_eq!(reference["triangles"], 13 * 12);
    assert_eq!(reference["findings"].as_array().unwrap().len(), 1);
    let cut = &reference["findings"][0];
    assert_eq!(cut["kind"], "overlap");
    assert_eq!(cut["depth_mm"], 250.);
    assert!(cut["at"][0].as_f64().unwrap() >= 11.75);
    for (instances, lods) in [(true, false), (false, true), (true, true)] {
        assert_eq!(long_row(instances, lods), reference);
    }
}

#[test]
fn clean_touching_row_and_floating_copy() {
    let flush = row(|root, _| root["nodes"][2]["translation"][0] = json!(2));
    let r = check(&flush, &Options::default()).unwrap();
    assert_eq!(r.triangles, 36);
    assert!(r.findings.is_empty(), "{r:?}");
    let loose = row(|_, bin| bin[144..148].copy_from_slice(&5f32.to_le_bytes()));
    let r = check(&loose, &Options::default()).unwrap();
    assert!(
        r.findings.iter().any(|f| f.kind == "loose"
            && f.a == "Row"
            && f.at.x > 5.
            && (f.depth_mm - 2250.).abs() < 0.001),
        "{r:?}"
    );
}

#[test]
fn instance_trs_follows_node_and_mover_but_not_children() {
    let bytes = row(|r, _| {
        *attrs(r) = json!({"TRANSLATION":2,"SCALE":3,"ROTATION":4,"_COLOR":4});
        r["extras"]["reze_motion"]["parts"][0]["kind"] = json!("turn");
        r["nodes"][0]["translation"] = json!([5, 2, 0]);
        r["nodes"][1]["scale"] = json!([3, 1, 1]);
        r["nodes"][1]["children"] = json!([3]);
        r["nodes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"mesh":0,"translation":[0,3,0]}));
    });
    let m = load(&bytes).unwrap();
    assert_eq!(m.soups[0].tris.len(), 12);
    let tris = &m.soups[1].tris;
    assert_eq!(tris.len(), 36);
    let bounds = |t: &[[DVec3; 3]]| {
        t.iter()
            .flatten()
            .fold((DVec3::INFINITY, DVec3::NEG_INFINITY), |(lo, hi), &v| {
                (lo.min(v), hi.max(v))
            })
    };
    assert_eq!(
        bounds(&tris[12..24]),
        (DVec3::new(8., 1., 0.), DVec3::new(14., 2., 1.))
    );
    assert_eq!(
        bounds(&tris[24..]),
        (DVec3::new(5., 5., 0.), DVec3::new(8., 6., 1.))
    );
    assert!(tris[12..24]
        .iter()
        .all(|&[a, b, c]| (b - a).cross(c - a).dot(a - DVec3::new(11., 1.5, 0.5)) > 0.));
}

#[test]
fn optional_transforms_default_to_identity() {
    let bytes = row(|r, _| *attrs(r) = json!({"_COLOR":4}));
    let m = load(&bytes).unwrap();
    let s = &m.soups[0];
    let row: Vec<_> = s
        .tris
        .iter()
        .zip(&s.part)
        .filter_map(|(t, &id)| (m.part_names[id as usize] == "Row").then_some(t))
        .collect();
    assert_eq!(row.len(), 24);
    assert_eq!(&row[..12], &row[12..]);
}

#[test]
fn instanced_children_keep_their_authored_parts_when_sharing_a_mesh() {
    let bytes = row(|r, _| {
        let mut piece = r["nodes"][1].clone();
        piece["name"] = json!("Stop_piece");
        r["nodes"].as_array_mut().unwrap().push(piece);
        r["nodes"][2].as_object_mut().unwrap().remove("mesh");
        r["nodes"][2]["children"] = json!([3]);
    });
    let report = check(&bytes, &Options::default()).unwrap();
    assert_eq!(report.triangles, 48);
    assert!(report.skipped.is_empty());
    assert_eq!(report.findings.len(), 1);
    let cut = &report.findings[0];
    assert_eq!((&*cut.a, cut.b.as_deref()), ("Row", Some("Stop")));
    assert_eq!(cut.kind, "overlap");
    assert!((cut.depth_mm - 250.).abs() < 0.01);
}

#[test]
fn a_repacker_that_discards_a_part_node_loses_its_contact_check() {
    let model = |parked: bool| {
        row(|r, _| {
            r["scenes"][0]["nodes"] = json!([0]);
            if parked {
                r["scenes"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"nodes":[2]}));
            } else {
                r["nodes"].as_array_mut().unwrap().pop();
            }
        })
    };
    let report = check(&model(false), &Options::default()).unwrap();
    assert_eq!(report.triangles, 24);
    assert_eq!(report.skipped.len(), 1);
    assert!(report.skipped[0].contains("Stop"));
    assert!(check(&model(true), &Options::default())
        .unwrap()
        .skipped
        .is_empty());
}

#[test]
fn bufferless_attributes_are_zero_filled_instead_of_identity() {
    let example = |unbacked: bool| {
        row(|r, b| {
            *attrs(r) = json!({"TRANSLATION":2,"SCALE":3});
            if unbacked {
                r["accessors"][2]
                    .as_object_mut()
                    .unwrap()
                    .remove("bufferView");
            } else {
                b[132..156].fill(0);
            }
        })
    };
    let m = load(&example(true)).unwrap();
    assert_eq!(
        m.soups[0].tris,
        load(&example(false)).unwrap().soups[0].tris
    );
    assert_eq!(m.soups[0].tris.len(), 36);
    assert!(m.soups[0].tris.iter().flatten().any(|p| p.x == -2.));
    let zero = row(|r, _| {
        *attrs(r) = json!({"SCALE":3});
        r["accessors"][3]
            .as_object_mut()
            .unwrap()
            .remove("bufferView");
    });
    let m = load(&zero).unwrap();
    assert_eq!(m.soups[0].tris.len(), 12);
    assert_eq!(m.flaws.len(), 1);
    assert_eq!(m.flaws[0].count, 24);
    let invalid = row(|r, _| {
        *attrs(r) = json!({"ROTATION":4});
        r["accessors"][4]
            .as_object_mut()
            .unwrap()
            .remove("bufferView");
    });
    assert!(load(&invalid)
        .err()
        .unwrap()
        .contains("zero instance rotation"));
}

#[test]
fn limits_are_checked_before_geometry_or_transforms_are_read() {
    let copies = row(|r, b| {
        r["accessors"][2] = json!({"componentType":5126,"count":200_000,"type":"VEC3"});
        r["nodes"][2]["extensions"] = r["nodes"][1]["extensions"].clone();
        // Either node alone fits. The whole scene is too large and should
        // be rejected before reading even the first vertex.
        b[0..4].copy_from_slice(&f32::NAN.to_le_bytes());
    });
    assert!(load(&copies).err().unwrap().contains("instanced triangles"));
    let aliases = row(|r, b| {
        // Enough aliases of one position pool to cross the source budget,
        // while only 72 KiB of actual vertex data is needed.
        b.resize(6_001 * 12, 0);
        r["buffers"][0]["byteLength"] = json!(b.len());
        r["bufferViews"][0]["byteLength"] = json!(b.len());
        r["accessors"][0]["count"] = json!(6_001);
        let p = r["meshes"][0]["primitives"][0].clone();
        r["meshes"][0]["primitives"] = Value::Array(vec![p; 2_000]);
    });
    assert!(load(&aliases).err().unwrap().contains("source vertices"));
}

#[test]
fn impossible_ranges_never_reach_the_typed_readers() {
    for path in [
        "/accessors/0/count",
        "/accessors/1/count",
        "/accessors/2/count",
        "/bufferViews/0/byteLength",
        "/bufferViews/2/byteOffset",
    ] {
        let bytes = row(|r, _| *r.pointer_mut(path).unwrap() = json!(u64::MAX));
        assert!(load(&bytes).is_err(), "{path}");
    }
    for bytes in [
        row(|r, _| r["accessors"][2]["byteOffset"] = json!(u64::MAX - 3)),
        row(|r, _| {
            r["accessors"][2] = json!({"componentType":5126,"count":2,"type":"VEC3","byteOffset":4})
        }),
        row(|r, _| {
            r["accessors"][2] = json!({"componentType":5126,"count":u64::MAX,"type":"VEC3"})
        }),
        row(|r, _| r["accessors"][0]["normalized"] = json!(true)),
        row(|r, _| r["accessors"][1]["normalized"] = json!(true)),
        row(|r, _| r["meshes"][0]["primitives"][0]["attributes"]["NORMAL"] = json!(3)),
        row(|r, _| r["bufferViews"][2]["byteOffset"] = json!(131)),
    ] {
        assert!(load(&bytes).is_err());
    }
}

#[test]
fn bad_instances_never_report_clean() {
    for bad in [
        json!({}),
        json!({"TRANSLATION":8}),
        json!({"ROTATION":2}),
        json!({"SCALE":4}),
        json!({"TRANSLATION":2,"SCALE":0}),
        json!({"TRANSLATION":2,"_COLOR":1}),
        json!({"ROTATION":"4"}),
    ] {
        let bytes = row(|r, _| *attrs(r) = bad);
        assert!(check(&bytes, &Options::default())
            .unwrap_err()
            .contains("EXT_mesh_gpu_instancing"));
    }
    for count in [0, 400_000] {
        let bytes = row(|r, _| r["accessors"][2]["count"] = json!(count));
        assert!(check(&bytes, &Options::default())
            .unwrap_err()
            .contains("EXT_mesh_gpu_instancing"));
    }
    let bytes = row(|r, b| {
        *attrs(r) = json!({"ROTATION":4});
        b[183] = 0;
    });
    assert!(check(&bytes, &Options::default())
        .unwrap_err()
        .contains("zero instance rotation"));
    let bytes = row(|r, _| r["nodes"][1]["skin"] = json!(0));
    assert!(check(&bytes, &Options::default())
        .unwrap_err()
        .contains("skinned"));
    let bytes = row(|r, _| r["accessors"][2]["sparse"] = json!({}));
    assert!(check(&bytes, &Options::default())
        .unwrap_err()
        .contains("sparse"));
}

#[test]
fn unreadable_geometry_and_transforms_cannot_erase_a_collision() {
    for (path, value) in [
        ("/nodes/1/mesh", json!(null)),
        ("/nodes/1/mesh", json!(41)),
        ("/meshes/0/primitives/0/attributes", json!({})),
        ("/meshes/0/primitives", json!([])),
        (
            "/meshes/0/primitives/0",
            json!({"attributes":{"POSITION":0},"mode":5}),
        ),
        ("/accessors/1/count", json!(35)),
        ("/bufferViews/2/byteLength", json!(23)),
        ("/accessors/4/normalized", json!(false)),
    ] {
        let bytes = row(|r, _| {
            *attrs(r) = json!({"TRANSLATION":2,"ROTATION":4});
            *r.pointer_mut(path).unwrap() = value;
        });
        assert!(
            load(&bytes)
                .err()
                .is_some_and(|e| e.contains("EXT_mesh_gpu_instancing")),
            "{path}"
        );
    }
    let corrupt = [
        row(|_, data| data[96] = 9),
        row(|_, data| data[144..148].copy_from_slice(&f32::NAN.to_le_bytes())),
        row(|r, _| r["bufferViews"][2]["byteStride"] = json!(13)),
        row(|r, _| r["accessors"][0]["sparse"] = json!({})),
    ];
    for bytes in corrupt {
        assert!(load(&bytes)
            .err()
            .is_some_and(|e| e.contains("EXT_mesh_gpu_instancing")));
    }
}

#[test]
fn shared_vertex_pool_transforms_only_indexed_corners() {
    let m = load(&row(|r, _| r["accessors"][1]["count"] = json!(3))).unwrap();
    assert_eq!(m.soups[0].tris.len(), 3);
    let first = m.soups[0].tris[1];
    assert_eq!(m.soups[0].tris[2], first.map(|p| p + DVec3::X));
}

#[test]
fn lower_levels_are_replacements_not_duplicate_parts() {
    let bytes = row(|r, _| {
        r["nodes"][1]["extensions"]["MSFT_lod"] = json!({"ids":[3,5]});
        r["nodes"].as_array_mut().unwrap().extend([
            json!({"name":"Low","children":[4]}),
            json!({"name":"LowMesh","mesh":0,"translation":[9,0,0]}),
            json!({"name":"Tiny","mesh":0,"extensions":{"MSFT_lod":{"ids":[6]}}}),
            json!({"name":"Last","mesh":0}),
        ]);
        r["scenes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"nodes":[3]}));
    });
    let report = check(&bytes, &Options::default()).unwrap();
    assert_eq!(report.triangles, 36);
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.findings[0].kind, "overlap");
    assert!((report.findings[0].depth_mm - 250.).abs() < 0.01);
}

#[test]
fn lod_references_do_not_mask_active_objects_or_unrelated_loose_parts() {
    for id in [1, 2] {
        let bytes = row(|r, _| {
            let holder = if id == 1 { 2 } else { 0 };
            r["nodes"][holder]["extensions"]["MSFT_lod"] = json!({"ids":[id]});
            r["nodes"]
                .as_array_mut()
                .unwrap()
                .push(json!({"name":"Spare","mesh":0,"translation":[12,0,0]}));
            r["scenes"][0]["nodes"] = json!([0, 2, 3]);
        });
        let report = check(&bytes, &Options::default()).unwrap();
        assert_eq!(report.triangles, 48);
        assert!(report
            .findings
            .iter()
            .any(|f| f.kind == "loose" && f.a == "Spare"));
        assert!(report.findings.iter().any(|f| f.kind == "overlap"));
    }
}

#[test]
fn only_the_selected_scene_can_create_or_hide_a_gap() {
    for lods in [true, false] {
        let model = |scene: Value, stop: f32| {
            row(|r, _| {
                r["nodes"][2]["translation"] = json!([stop, 0, 0]);
                r["nodes"].as_array_mut().unwrap().extend([
                    json!({"name":"Parked","children":[4]}),
                    json!({"mesh":0,"translation":[2,0,0]}),
                    json!({"mesh":0,"translation":[20,0,0]}),
                ]);
                r["scenes"] = json!([{"nodes":[0,2]},{"nodes":[3]}]);
                r["scene"] = scene;
                if lods {
                    r["nodes"][1]["extensions"]["MSFT_lod"] = json!({"ids":[5]});
                }
            })
        };
        for scene in [json!(0), Value::Null] {
            let r = check(&model(scene.clone(), 2.), &Options::default()).unwrap();
            assert_eq!(r.triangles, 36);
            assert!(r.findings.is_empty(), "{r:?}");
            // The other scene could bridge the 1 m gap if loaded by mistake.
            let r = check(&model(scene, 3.), &Options::default()).unwrap();
            assert!(r.findings.iter().any(|f| f.kind == "loose"), "{r:?}");
        }
        let r = check(&model(json!(1), 3.), &Options::default()).unwrap();
        assert_eq!(r.triangles, 12);
        assert!(r.findings.is_empty(), "{r:?}");
    }
}

#[test]
fn models_without_scenes_keep_real_roots_and_exclude_only_lod_subtrees() {
    let bytes = row(|r, _| {
        r.as_object_mut().unwrap().remove("scene");
        r.as_object_mut().unwrap().remove("scenes");
        r["nodes"][1]["extensions"]["MSFT_lod"] = json!({"ids":[3]});
        r["nodes"].as_array_mut().unwrap().extend([
            json!({"name":"Low","children":[4]}),
            json!({"mesh":0,"translation":[20,0,0]}),
            json!({"name":"Spare","mesh":0,"translation":[8,0,0]}),
        ]);
    });
    let r = check(&bytes, &Options::default()).unwrap();
    assert_eq!(r.triangles, 48);
    assert!(r
        .findings
        .iter()
        .any(|f| f.kind == "loose" && f.a == "Spare"));
}

#[test]
fn bad_scene_selection_is_not_a_clean_empty_model() {
    for ids in [json!([0, 1]), json!([0, 0]), json!([0, 99])] {
        let bytes = row(|r, _| r["scenes"][0]["nodes"] = ids);
        assert!(load(&bytes).err().unwrap().contains("scene"));
    }
    let missing = row(|r, _| r["scene"] = json!(4));
    assert!(load(&missing).err().unwrap().contains("scene"));
    let hidden_cycle = row(|r, _| {
        r["nodes"]
            .as_array_mut()
            .unwrap()
            .extend([json!({"children":[4]}), json!({"children":[3]})]);
    });
    assert!(load(&hidden_cycle).err().unwrap().contains("cycle"));
}

#[test]
fn malformed_lod_graphs_are_never_clean() {
    for ids in [
        json!([]),
        json!([0]),
        json!([1]),
        json!([3]),
        json!([2, 2]),
        json!([-1]),
        json!([1.5]),
        json!("2"),
        json!(null),
    ] {
        let bytes = row(|r, _| r["nodes"][1]["extensions"]["MSFT_lod"] = json!({"ids":ids}));
        assert!(check(&bytes, &Options::default())
            .unwrap_err()
            .contains("MSFT_lod"));
    }
    let cycle = row(|r, _| {
        r["nodes"][0]["extensions"]["MSFT_lod"] = json!({"ids":[3]});
        r["nodes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"mesh":0,"extensions":{"MSFT_lod":{"ids":[0]}}}));
    });
    assert!(check(&cycle, &Options::default())
        .unwrap_err()
        .contains("cycle"));
    for children in [json!([1, 1]), json!([0]), json!([99])] {
        let bytes = row(|r, _| r["nodes"][0]["children"] = children);
        assert!(check(&bytes, &Options::default()).is_err());
    }
}
