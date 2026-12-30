//! Healing one shell's rounded seam must not collapse a smaller shell.
use reze_geom::{csg::boolean_csg, eval_geom_op, ops::merge_meshes};
use reze_ops::BooleanOp::{Difference, Union};
use reze_types::MeshData;
use serde_json::json;

fn cube(size: f64, x: f32) -> MeshData {
    let op = json!({"op":"box","w":size,"h":size,"d":size});
    let mut m = eval_geom_op(&serde_json::from_value(op).unwrap(), true)
        .unwrap()
        .0;
    for p in &mut m.positions {
        p[0] += x;
    }
    m
}

#[test]
fn a_cut_beside_a_rounded_seam_keeps_the_other_solid() {
    let mut body = cube(1., 16.);
    body.positions[0][1] += 1e-6;
    let mut bead = cube(8e-6, 0.);
    let green = [0., 1., 0., 1.];
    bead.colors = vec![green; bead.positions.len()];
    let cutter = cube(0.5, 16.375);
    for parts in [[body.clone(), bead.clone()], [bead.clone(), body]] {
        let assembly = merge_meshes(&parts).unwrap();
        for op in [Difference, Union] {
            let out = boolean_csg(op, &assembly, &cutter).unwrap();
            out.validate().unwrap();
            assert!(out.closed);
            assert!(reze_geom::modify::is_watertight(&out));
            let mut seen = 0;
            for t in &out.indices {
                if t.iter().all(|&i| out.positions[i as usize][0] < 1.) {
                    seen += 1;
                    for &i in t {
                        assert_eq!(out.colors[i as usize], green);
                        assert!(bead.positions.contains(&out.positions[i as usize]));
                    }
                }
            }
            assert_eq!(seen, bead.indices.len(), "{op:?}");
        }
    }
}
