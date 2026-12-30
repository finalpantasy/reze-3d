//! A fresh UV projection can split a skin seam without moving its corners.
use reze_geom::eval_geom_op;
use reze_ops::{
    edit::{Act, EditSource, EditStep, OnlyLook, Pick},
    GeomOp,
};
use reze_types::MeshData;

fn panel() -> MeshData {
    let m = MeshData {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.]],
        indices: vec![[0, 1, 2], [0, 2, 3]],
        normals: vec![[0., 0., 1.]; 4],
        uvs: vec![[0., 0.], [0., -1.], [1., -1.], [1., 0.]],
        uvs1: vec![[0.125, 0.25], [0.375, 0.25], [0.375, 0.75], [0.125, 0.75]],
        tangents: vec![[0., 1., 0., 1.]; 4],
        joints: (0..4).map(|i| [i, i + 4, 0, 0]).collect(),
        weights: (0..4)
            .map(|i| {
                let x = i as f32 * 0.25;
                [x, 1. - x, 0., 0.]
            })
            .collect(),
        colors: vec![
            [0., 0., 0.25, 1.],
            [1., 0., 0.25, 1.],
            [1., 1., 0.25, 1.],
            [0., 1., 0.25, 1.],
        ],
        mat_slots: vec![0x0401, 0x0802],
        ..Default::default()
    };
    m.validate().unwrap();
    m
}

fn first() -> Act {
    Act::Faces(Pick::Painted {
        name: "first".into(),
        paints: vec![1],
    })
}
fn project(k: f64) -> Act {
    Act::Texture {
        paint: 5,
        per_meter: k,
    }
}
fn run(m: &MeshData, actions: &[Act], only: Option<u16>) -> MeshData {
    let op = GeomOp::Edit {
        of: vec![EditSource {
            shape: GeomOp::RawMesh { mesh: m.clone() },
            paint: None,
        }],
        steps: actions
            .iter()
            .cloned()
            .map(|act| EditStep {
                act,
                file: None,
                line: 1,
            })
            .collect(),
        only: only.map(|paint| OnlyLook {
            paint: Some(paint),
            others: vec![],
        }),
    };
    let out = eval_geom_op(&op, false).unwrap().0;
    out.validate().unwrap();
    out
}
fn same_corner(a: &MeshData, i: u32, b: &MeshData, j: u32) {
    let (i, j) = (i as usize, j as usize);
    assert_eq!(a.positions[i], b.positions[j]);
    assert_eq!(a.normals[i], b.normals[j]);
    assert_eq!(a.joints[i], b.joints[j]);
    assert_eq!(a.weights[i], b.weights[j]);
    assert_eq!(a.colors[i], b.colors[j]);
    if !a.uvs1.is_empty() {
        assert_eq!(a.uvs1[i], b.uvs1[j]);
    }
}

#[test]
fn coincident_uvs_can_have_distinct_tangent_frames_at_a_painted_seam() {
    for second in [true, false] {
        let mut src = panel();
        if !second {
            src.uvs1.clear();
        }
        for k in [2., -2.] {
            let m = run(&src, &[first(), project(k)], None);
            assert_eq!(m.positions.len(), 6);
            assert_eq!(m.indices.len(), 2);
            assert_eq!(m.mat_slots, [0x0405, 0x0802]);
            assert_eq!(m.joints.len(), 6);
            assert_eq!(m.tangents.len(), 6);
            for i in 0..2 {
                for (&a, &b) in src.indices[i].iter().zip(&m.indices[i]) {
                    same_corner(&src, a, &m, b);
                    let (a, b) = (a as usize, b as usize);
                    if i == 0 {
                        let [x, y, _] = src.positions[a];
                        assert_eq!(m.uvs[b], [x * k as f32, y * k as f32]);
                        assert_eq!(m.tangents[b], [k.signum() as f32, 0., 0., -1.]);
                    } else {
                        assert_eq!(m.uvs[b], src.uvs[a]);
                        assert_eq!(m.tangents[b], src.tangents[a]);
                    }
                }
            }
            assert_ne!(m.indices[0][0], m.indices[1][0]);
            assert_eq!(
                m.uvs[m.indices[0][0] as usize],
                m.uvs[m.indices[1][0] as usize]
            );
        }
    }
}

#[test]
fn a_projection_that_does_not_change_the_uvs_keeps_the_authored_frames() {
    let mut src = panel();
    src.uvs = src.positions.iter().map(|&[x, y, _]| [x, y]).collect();
    src.tangents.fill([0.8, 0.6, 0., -1.]);
    let m = run(&src, &[first(), project(1.)], None);
    src.mat_slots[0] = 0x0405;
    assert_eq!(m, src);
}

#[test]
fn repeated_projection_and_filter_keep_the_final_scale_and_every_binding() {
    let src = panel();
    let m = run(
        &src,
        &[first(), project(2.), project(3.), Act::Paint(7)],
        Some(7),
    );
    assert_eq!(m.mat_slots, [0x0407]);
    assert_eq!(m.positions.len(), 3);
    assert_eq!(m.joints.len(), 3);
    for (&a, &b) in src.indices[0].iter().zip(&m.indices[0]) {
        same_corner(&src, a, &m, b);
        let [x, y, _] = src.positions[a as usize];
        assert_eq!(m.uvs[b as usize], [x * 3., y * 3.]);
        assert_eq!(m.tangents[b as usize], [1., 0., 0., -1.]);
    }
}

#[test]
fn projecting_a_whole_panel_together_needs_no_seam_or_synthetic_tangent_stream() {
    let mut src = panel();
    src.tangents.clear();
    let m = run(&src, &[Act::Faces(Pick::All), project(3.)], None);
    src.uvs = src
        .positions
        .iter()
        .map(|&[x, y, _]| [3. * x, 3. * y])
        .collect();
    src.mat_slots = vec![0x0405, 0x0805];
    assert_eq!(m, src);
}

#[test]
fn all_six_box_sides_keep_their_skin_and_receive_the_projected_frame() {
    let mut src = reze_geom::primitives::make_box(1., 1., 1., [1; 3]).unwrap();
    src.joints = (0..src.positions.len())
        .map(|i| [i as u16, 0, 0, 0])
        .collect();
    src.weights = vec![[1., 0., 0., 0.]; src.positions.len()];
    src.tangents = src
        .normals
        .iter()
        .map(|n| {
            if n[0].abs() > 0.5 {
                [0., 1., 0., 1.]
            } else {
                [-1., 0., 0., 1.]
            }
        })
        .collect();
    let out = run(&src, &[Act::Faces(Pick::All), project(3.)], None);
    assert_eq!(out.positions, src.positions);
    assert_eq!(out.indices, src.indices);
    assert_eq!(out.normals, src.normals);
    assert_eq!(out.weights, src.weights);
    assert_eq!(out.joints, src.joints);
    for (i, &[nx, ny, nz]) in src.normals.iter().enumerate() {
        let [x, y, z] = src.positions[i];
        let (uv, frame) = if nx.abs() > 0.5 {
            ([z, y], [0., 0., 1., nx])
        } else if ny.abs() > 0.5 {
            ([x, z], [1., 0., 0., ny])
        } else {
            ([x, y], [1., 0., 0., -nz])
        };
        assert_eq!(out.uvs[i], uv.map(|x| 3. * x));
        assert_eq!(out.tangents[i], frame);
    }
}
