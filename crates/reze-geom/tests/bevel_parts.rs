//! Rounding one part must not silently erase a much smaller solid.
use reze_geom::{bevel::bevel_mesh, eval_geom_op, ops::merge_meshes};
use reze_types::MeshData;
use serde_json::{json, Value};

fn build(op: Value) -> MeshData {
    eval_geom_op(&serde_json::from_value(op).unwrap(), true)
        .unwrap()
        .0
}

fn body() -> MeshData {
    let mut m = build(json!({"op":"box","w":1.,"h":1.,"d":1.}));
    for p in &mut m.positions {
        p[0] += 2.;
    }
    m
}

fn beveled(m: &MeshData, width: f64) -> MeshData {
    let mut notes = vec![];
    let out = bevel_mesh(m, width, 2, 30., &mut notes).unwrap();
    assert!(out.closed, "{notes:?}");
    out.validate().unwrap();
    out
}

fn detail(m: &MeshData) -> usize {
    m.indices
        .iter()
        .filter(|tri| tri.iter().all(|&v| m.positions[v as usize][0] < 1.))
        .count()
}

#[test]
fn rounding_a_box_does_not_remove_an_untouched_painted_sphere() {
    let mut bead = build(json!({"op":"sphere","r":3e-6,"segs":24}));
    let mut block = body();
    let green = [0.1, 0.7, 0.3, 1.];
    bead.colors = vec![green; bead.positions.len()];
    block.colors = vec![[1., 0., 0., 1.]; block.positions.len()];
    let count = bead.indices.len();
    for parts in [[bead.clone(), block.clone()], [block, bead]] {
        let m = merge_meshes(&parts).unwrap();
        let out = beveled(&m, 0.02);
        assert_eq!(detail(&out), count);
        assert!(out.indices.len() > m.indices.len());
        assert_eq!(out.colors.len(), out.positions.len());
        for (p, c) in out.positions.iter().zip(&out.colors) {
            if p[0] < 1. {
                assert_eq!(c, &green);
            }
        }
    }
}

#[test]
fn a_small_solid_next_to_a_large_one_gets_its_own_bevel() {
    let small = build(json!({"op":"box","w":8e-6,"h":8e-6,"d":8e-6}));
    let alone = beveled(&small, 1e-6);
    assert!(alone.indices.len() > small.indices.len());
    let m = merge_meshes(&[small, body()]).unwrap();
    let out = beveled(&m, 1e-6);
    assert_eq!(detail(&out), alone.indices.len());
}

#[test]
fn rounded_duplicates_on_the_same_edge_still_close() {
    let mut m = body();
    m.positions[0][0] += 1e-6;
    let out = beveled(&m, 0.02);
    assert!(out.indices.len() > m.indices.len());
    assert!((out.signed_volume() - beveled(&body(), 0.02).signed_volume()).abs() < 1e-5);
}

#[test]
fn closing_a_rounded_seam_does_not_remove_a_separate_part() {
    let bead = build(json!({"op":"sphere","r":3e-6,"segs":24}));
    let count = bead.indices.len();
    let mut block = body();
    block.positions[0][0] += 1e-6;
    let m = merge_meshes(&[block, bead]).unwrap();
    let out = beveled(&m, 0.02);
    assert_eq!(detail(&out), count);
    assert!(out.indices.len() > m.indices.len());
    assert!(reze_geom::modify::is_watertight(&out));
}
