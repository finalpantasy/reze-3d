//! Static material extraction must keep COLOR_0 attached to its original vertex.
use reze_io::{
    capture_script_parts, load, load_part, write_glb, Material, Mesh, Model, Node, Prim,
    ScriptImportParts,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Source(PathBuf);

impl Source {
    fn new(ext: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!(
            "reze_part_colors_{}_{id}.{ext}",
            std::process::id()
        )))
    }

    fn glb(prims: Vec<Prim>, nodes: Vec<Node>) -> Self {
        let src = Self::new("glb");
        let model = Model {
            meshes: vec![Mesh {
                name: "panel".into(),
                prims,
            }],
            materials: vec![
                Material::default(),
                Material {
                    name: "bare".into(),
                    ..Default::default()
                },
            ],
            nodes,
            ..Default::default()
        };
        write_glb(&model, &src.0).unwrap();
        src
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

const RGBA: [[f32; 4]; 3] = [[-0., 0.25, 0.75, 0.], [1., 0., 0.5, 0.5], [0., 1., 0., 1.]];

fn panel(painted: bool) -> Prim {
    Prim {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
        normals: vec![[0., 0., 1.]; 3],
        indices: vec![0, 1, 2],
        uvs: vec![[0., 0.], [1., 0.], [0., 1.]],
        colors: if painted { RGBA.to_vec() } else { Vec::new() },
        material: Some(0),
        ..Default::default()
    }
}

#[test]
fn file_recipe_keeps_rgba_across_mirrored_instances() {
    let node = Node {
        mesh: Some(0),
        ..Default::default()
    };
    let mirrored = Node {
        scale: [-1., 2., 1.],
        translation: [4., 0., 0.],
        ..node.clone()
    };
    let file = Source::glb(vec![panel(true)], vec![node, mirrored]);
    assert!(matches!(
        capture_script_parts(file.path(), Default::default()).unwrap(),
        ScriptImportParts::Legacy(_)
    ));
    let out = load_part(file.path(), Some(0), Default::default()).unwrap();
    assert_eq!(out.indices, [[0, 1, 2], [3, 5, 4]]);
    assert_eq!(out.colors.len(), 6);
    for (i, c) in out.colors.iter().enumerate() {
        assert_eq!(c.map(f32::to_bits), RGBA[i % 3].map(f32::to_bits));
    }
    out.validate().unwrap();
}

#[test]
fn normal_splits_duplicate_the_right_colors() {
    let mut p = panel(true);
    p.normals.clear();
    p.uvs.clear();
    p.positions.push([0., 0., 1.]);
    p.colors.push([0.75; 4]);
    p.indices.extend([1, 0, 3]);
    let file = Source::glb(vec![p.clone()], vec![]);
    let out = load_part(file.path(), None, Default::default()).unwrap();
    assert_eq!(out.positions.len(), 6);
    assert_eq!(out.colors.len(), 6);
    for (i, pos) in out.positions.iter().enumerate() {
        let src = p.positions.iter().position(|v| v == pos).unwrap();
        assert_eq!(out.colors[i], p.colors[src]);
    }
    out.validate().unwrap();
}

#[test]
fn mixed_primitives_fill_only_unpainted_neighbors() {
    for mask in 0..8 {
        let prims: Vec<_> = (0..3).map(|i| panel(mask & (1 << i) != 0)).collect();
        let file = Source::glb(prims, vec![]);
        let out = load_part(file.path(), Some(0), Default::default()).unwrap();
        if mask == 0 {
            assert_eq!(out.colors.capacity(), 0);
        } else {
            assert_eq!(out.colors.len(), 9);
            for (i, chunk) in out.colors.chunks_exact(3).enumerate() {
                let expected = if mask & (1 << i) != 0 {
                    RGBA
                } else {
                    [[1.; 4]; 3]
                };
                assert_eq!(chunk, expected, "paint mask {mask} primitive {i}");
            }
        }
        out.validate().unwrap();
    }
}

#[test]
fn paint_on_another_material_does_not_allocate_a_color_stream() {
    let bare = Prim {
        material: Some(1),
        ..panel(false)
    };
    let file = Source::glb(vec![panel(true), bare], vec![]);
    let out = load_part(file.path(), Some(1), Default::default()).unwrap();
    assert_eq!(out.positions.len(), 3);
    assert_eq!(out.colors.capacity(), 0);
}

#[test]
fn strict_capture_keeps_its_mixed_stream_rejection() {
    let mut a = panel(true);
    a.uvs1 = a.uvs.clone();
    let b = Prim {
        colors: vec![],
        ..a.clone()
    };
    let file = Source::glb(vec![a, b], vec![]);
    let err = capture_script_parts(file.path(), Default::default())
        .err()
        .unwrap();
    assert!(
        err.contains("mixed source") && err.contains("color"),
        "{err}"
    );
}

#[test]
fn obj_rgb_survives_with_opaque_alpha() {
    let file = Source::new("obj");
    fs::write(
        file.path(),
        "v 0 0 0 1 0 0\nv 1 0 0 0 0.5 0\nv 0 1 0 0 0 1\nf 1 2 3\n",
    )
    .unwrap();
    let decoded = load(file.path(), Default::default()).unwrap();
    let colors = &decoded.meshes[0].prims[0].colors;
    assert_eq!(colors.len(), 3);
    assert!(colors.iter().all(|c| c[3] == 1.));
    let out = load_part(file.path(), None, Default::default()).unwrap();
    assert_eq!(&out.colors, colors);
}

#[test]
fn invalid_components_fail_with_material_and_vertex() {
    for bad in [f32::NAN, f32::INFINITY, -0.01, 1.01] {
        let mut p = panel(true);
        p.colors[1][3] = bad;
        let file = Source::glb(vec![p], vec![]);
        let err = load_part(file.path(), Some(0), Default::default()).unwrap_err();
        assert!(
            err.contains("material") && err.contains("color") && err.contains("vertex 1"),
            "{err}"
        );
    }
}
