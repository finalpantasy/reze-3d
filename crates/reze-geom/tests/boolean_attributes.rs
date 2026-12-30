use reze_geom::{csg::boolean_csg, eval_geom_op, ops::merge_meshes};
use reze_ops::{
    edit::PAINT_BITS,
    BooleanOp::{Difference, Intersection, Union},
};
use reze_types::MeshData;
use serde_json::json;

fn cube(side: f64, x: f64, slot: u16) -> MeshData {
    let b = json!({"op":"box","w":side,"h":side,"d":side});
    let op = json!({"op":"transform","translation":[x,0.,0.],"inner":b});
    let mut m = eval_geom_op(&serde_json::from_value(op).unwrap(), true)
        .unwrap()
        .0;
    m.mat_slots.fill(slot);
    for (uv, p) in m.uvs.iter_mut().zip(&m.positions) {
        *uv = [slot as f32 + p[1] / side as f32, p[2] / side as f32 + 0.75];
        m.colors.push([
            0.5 + 0.5 * p[1] / side as f32,
            0.75 + 0.25 * p[2] / side as f32,
            (slot & PAINT_BITS) as f32 / 64.,
            0.5 + 0.5 * (p[0] - x as f32) / side as f32,
        ]);
    }
    m.validate().unwrap();
    m
}

fn boxes() -> [MeshData; 4] {
    [
        cube(0.001, 0., 64 + 3),
        cube(0.001, 0.0005, 128 + 7),
        cube(1., 8192., 192 + 11),
        cube(1., 8192.5, 256 + 13),
    ]
}

#[test]
fn a_second_uv_set_gets_an_explicit_error_before_splitting_or_cutting() {
    let [a, b, c, d] = boxes();
    for [left, right] in [
        [a.clone(), b.clone()],
        [a.clone(), c.clone()],
        [
            merge_meshes(&[a, c]).unwrap(),
            merge_meshes(&[b, d]).unwrap(),
        ],
    ] {
        for flags in 1..4 {
            let mut pair = [left.clone(), right.clone()];
            for (i, m) in pair.iter_mut().enumerate() {
                if flags & (1 << i) != 0 {
                    m.uvs1 = m.uvs.iter().map(|&[u, v]| [v + 1., -u]).collect();
                    m.validate().unwrap();
                }
            }
            for op in [Union, Difference, Intersection] {
                let err = boolean_csg(op, &pair[0], &pair[1]).unwrap_err();
                assert!(
                    err.message.contains("boolean") && err.message.contains("TEXCOORD_1"),
                    "{err:?}"
                );
            }
        }
    }
}

#[test]
fn cuts_interpolate_rgba_and_keep_face_names_and_the_right_wall_paint() {
    let [a, b, _, _] = boxes();
    for op in [Union, Difference, Intersection] {
        let m = boolean_csg(op, &a, &b).unwrap();
        m.validate().unwrap();
        let mut sides = [false; 2];
        for (tri, &slot) in m.indices.iter().zip(&m.mat_slots) {
            let cutter = slot & !PAINT_BITS == 128;
            let wall = cutter && op != Union;
            let source = if cutter { 128 + 7 } else { 64 + 3 };
            sides[cutter as usize] = true;
            assert_eq!(slot, if wall { 128 + 3 } else { source });
            for &id in tri {
                let i = id as usize;
                let [x, y, z] = m.positions[i].map(|v| v / 0.001);
                let expected = [
                    0.5 + 0.5 * y,
                    0.75 + 0.25 * z,
                    (source & PAINT_BITS) as f32 / 64.,
                    0.5 + 0.5 * (x - if cutter { 0.5 } else { 0. }),
                ];
                for (got, want) in m.colors[i].into_iter().zip(expected) {
                    assert!(
                        (got - want).abs() < 1e-6,
                        "{op:?} {slot} {:?} {:?} {expected:?}",
                        m.positions[i],
                        m.colors[i]
                    );
                }
                if !wall {
                    assert!(
                        (m.uvs[i][0] - source as f32 - y).abs() < 2e-5
                            && (m.uvs[i][1] - z - 0.75).abs() < 2e-5
                    );
                }
            }
        }
        assert_eq!(sides, [true, true]);
    }
}

#[test]
fn splitting_preserves_the_material_color_uv_and_normals_of_each_independent_cut() {
    let [a, b, c, d] = boxes();
    let left = merge_meshes(&[a.clone(), c.clone()]).unwrap();
    let right = merge_meshes(&[b.clone(), d.clone()]).unwrap();
    for op in [Union, Difference, Intersection] {
        let local = boolean_csg(op, &a, &b).unwrap();
        let far = boolean_csg(op, &c, &d).unwrap();
        for both in [false, true] {
            let out = boolean_csg(op, &left, if both { &right } else { &b }).unwrap();
            out.validate().unwrap();
            let expected = if both {
                merge_meshes(&[local.clone(), far.clone()]).unwrap()
            } else if op == Intersection {
                local.clone()
            } else {
                merge_meshes(&[local.clone(), c.clone()]).unwrap()
            };
            assert_eq!(out.indices.len(), expected.indices.len(), "{op:?} {both}");
            assert_eq!(out, expected, "{op:?} {both}");
        }
    }
}
