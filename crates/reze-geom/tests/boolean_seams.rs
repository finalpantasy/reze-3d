use reze_geom::{csg::boolean_csg, eval_geom_op};
use reze_ops::{
    BooleanOp::{Difference, Intersection, Union},
    GeomOp,
};
use reze_types::MeshData;

// The two triangles of each flat face share positions but have distinct
// corner values. A one-step change in alpha can cross a material's cutoff.
fn cut_seam(uv_step: f32, alpha_step: f32) {
    let op = GeomOp::Box {
        w: 1.0.into(),
        h: 1.0.into(),
        d: 1.0.into(),
        segs: [1; 3],
    };
    let (mut cutter, _) = eval_geom_op(&op, true).unwrap();
    let mut source = MeshData {
        closed: true,
        ..Default::default()
    };
    for (t, tri) in cutter.indices.iter().enumerate() {
        let side = (t % 2) as f32;
        let copy = tri.map(|v| {
            let i = v as usize;
            let j = source.positions.len() as u32;
            source.positions.push(cutter.positions[i]);
            source.normals.push(cutter.normals[i]);
            source.uvs.push([0.25, 0.5 + side * uv_step]);
            source
                .colors
                .push([0.25, 0.5, 0.75, 0.5 + side * alpha_step]);
            j
        });
        source.indices.push(copy);
        source.mat_slots.push(64 + 3);
    }
    source.validate().unwrap();
    for p in &mut cutter.positions {
        p[0] += 0.5;
    }
    cutter.mat_slots.fill(128 + 7);

    for op in [Union, Difference, Intersection] {
        let out = boolean_csg(op, &source, &cutter).unwrap();
        out.validate().unwrap();
        let mut seen = [false; 2];
        for (tri, &slot) in out.indices.iter().zip(&out.mat_slots) {
            if slot != 64 + 3 {
                continue;
            }
            let values = tri.map(|v| [out.uvs[v as usize][1], out.colors[v as usize][3]]);
            if values == [[0.5; 2]; 3] {
                seen[0] = true;
            } else {
                assert_eq!(
                    values,
                    [[0.5 + uv_step, 0.5 + alpha_step]; 3],
                    "{op:?} blended a seam"
                );
                seen[1] = true;
            }
        }
        assert_eq!(seen, [true, true], "{op:?} lost one side");
    }
}
#[test]
fn fine_vertex_paint_seams_survive_a_cut() {
    cut_seam(0., 1. / 255.);
}
#[test]
fn fine_texture_seams_survive_a_cut() {
    cut_seam(0.0001, 0.);
}
