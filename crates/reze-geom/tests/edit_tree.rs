//! Edit queries must see walls on shared edges and keep the closest paint.
use reze_geom::edit;
use reze_ops::edit::{Act, EditStep, Pick};
use reze_types::MeshData;

fn mesh(positions: Vec<[f32; 3]>, indices: Vec<[u32; 3]>, mat_slots: Vec<u16>) -> MeshData {
    let out = MeshData {
        normals: vec![[0., 0., 1.]; positions.len()],
        uvs: vec![[0.; 2]; positions.len()],
        positions,
        indices,
        mat_slots,
        ..Default::default()
    };
    out.validate().unwrap();
    out
}

fn stepped_solid() -> MeshData {
    // A stepped floor is 2 m below the cap on the left and 1 m on the right.
    // The cap's first triangle is centered at (0, 0, 2), over the riser.
    // The ray must see the closer floor even though it is on its left edge.
    let positions = vec![
        [-6., -2., 0.],
        [0., -2., 0.],
        [6., -2., 1.],
        [0., 4., 0.],
        [-1., -0.5, 2.],
        [1., -0.5, 2.],
        [0., 2., 2.],
        [0., 1., 2.],
        [0., -2., 1.],
        [0., 4., 1.],
    ];
    let indices = vec![
        [4, 5, 7],
        [5, 6, 7],
        [6, 4, 7],
        [0, 3, 1],
        [8, 9, 2],
        [1, 3, 8],
        [8, 3, 9],
        [0, 1, 4],
        [1, 8, 4],
        [8, 5, 4],
        [8, 2, 5],
        [2, 9, 5],
        [9, 6, 5],
        [3, 0, 4],
        [3, 4, 9],
        [9, 4, 6],
    ];
    // Distinct looks leave each face intact when edits reconstruct polygons.
    let mut solid = mesh(positions, indices, (1..=16).collect());
    solid.closed = true;
    solid.validate().unwrap();
    solid
}

fn push(act: Act) -> Result<MeshData, String> {
    let cap = Pick::Painted {
        name: "cap".into(),
        paints: vec![1],
    };
    let steps = [Act::Faces(cap), act].map(|act| EditStep {
        line: 1,
        file: None,
        act,
    });
    edit::apply(&[(stepped_solid(), None)], &steps, None).map_err(|e| e.message)
}

#[test]
fn inward_extrusion_stops_at_a_seam_on_the_opposite_wall() {
    for act in [
        Act::Extrude {
            by: -1.5,
            taper: None,
            each: false,
        },
        Act::ExtrudeTo {
            by: [0., 0., -1.],
            taper: None,
        },
    ] {
        let Err(msg) = push(act) else {
            panic!("extruded through a 1 m wall")
        };
        assert!(msg.contains("1.0000 m thick"), "{msg}");
    }
}

#[test]
fn shallow_extrusion_is_allowed_before_the_seam() {
    push(Act::Extrude {
        by: -0.25,
        taper: None,
        each: false,
    })
    .unwrap()
    .validate()
    .unwrap();
}

fn patch() -> MeshData {
    // A triangle with its centroid on the surviving edge, 3/4 of the way along.
    mesh(
        vec![[2., -1., 0.], [4., -1., 0.], [3., 2., 0.]],
        vec![[0, 1, 2]],
        vec![0],
    )
}

fn body(face: [u32; 3]) -> MeshData {
    mesh(
        vec![
            [0., 0., 0.],
            [0., 0., 0.],
            [4., 0., 0.],
            [2., -1., 0.25],
            [4., -1., 0.25],
            [3., 2., 0.25],
        ],
        vec![face, [3, 4, 5]],
        vec![0x41, 0x82],
    )
}

#[test]
fn paint_follows_the_surviving_edge_in_any_corner_order() {
    for face in [[0, 1, 2], [0, 2, 1], [2, 0, 1]] {
        let mut out = patch();
        edit::carry_tags(&mut out, &[&body(face)]);
        assert_eq!(out.mat_slots, [1], "wrong paint for {face:?}");
    }
}

#[test]
fn cutter_keeps_its_mark_but_takes_body_paint_nearest_the_edge() {
    let mut cutter = patch();
    cutter.mat_slots = vec![0x107];
    cutter.indices[0].reverse();
    let mut out = patch();
    edit::carry_tags(&mut out, &[&body([0, 1, 2]), &cutter]);
    assert_eq!(out.mat_slots, [0x101]);
}

#[test]
fn identical_surfaces_keep_the_first_tag_even_across_branches() {
    let mut src = patch();
    src.indices = vec![[0, 1, 2]; 33];
    src.mat_slots = (1..=33).map(|i| 0x40 | i).collect();
    let mut out = patch();
    edit::carry_tags(&mut out, &[&src]);
    assert_eq!(out.mat_slots, [0x41]);
}

#[test]
fn straight_edge_has_no_face_interior_even_after_roundoff() {
    // The centroid (-5/12, 3/2) projects to (13/24, 13/24) on the line y = x.
    // The other face at z = 11/8 is a little farther than the line.
    let mut out = mesh(
        vec![[-1.25, 1., 0.], [0., 1., 0.], [0., 2.5, 0.]],
        vec![[0, 1, 2]],
        vec![0],
    );
    let src = mesh(
        vec![
            [0., 0., 0.],
            [1., 1., 0.],
            [3., 3., 0.],
            [-1.25, 1., 1.375],
            [0., 1., 1.375],
            [0., 2.5, 1.375],
        ],
        vec![[0, 1, 2], [3, 4, 5]],
        vec![1, 2],
    );
    edit::carry_tags(&mut out, &[&src]);
    assert_eq!(out.mat_slots, [1]);
}
