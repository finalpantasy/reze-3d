//! A small influence can still move a vertex a visible distance.
use reze_io::{
    convert, load, load_with_skin_budget, write_glb, Channel, Clip, Mesh, Model, Node, Options,
    Prim, Skin, SkinSet,
};
use std::{fs, path::PathBuf};

const TINY: f32 = 1.0 / 1_048_576.0;
const ROWS: [[f32; 9]; 3] = [
    [1., 0., 0., 0., 0., 0., 0., 0., 0.],
    [0.5, 0.25, 0.125, 0.0625, 0.0625, 0., 0., 0., 0.],
    [
        0.25,
        0.25,
        0.125,
        0.125,
        0.125,
        0.0625,
        0.03125,
        0.03125 - TINY,
        TINY,
    ],
];

struct Fixture(PathBuf);
impl Fixture {
    fn new(name: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("fbx_skin_sets_{name}_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn rig(&self, copies: usize) {
        let dir = &self.0;
        // The two UV charts share four FBX control points, but produce six
        // vertex rows. Both copies of the top corner need all nine bones.
        let rows = [ROWS[0], ROWS[1], ROWS[2], ROWS[0], ROWS[2], ROWS[0]];
        let p = Prim {
            positions: vec![
                [0., 0., 0.],
                [1., 0., 0.],
                [0., 1., 0.],
                [0., 0., 0.],
                [0., 1., 0.],
                [-1., 0., 0.],
            ],
            uvs: vec![[0., 0.], [0.5, 0.], [0., 1.], [0.5, 0.], [1., 1.], [1., 0.]],
            indices: vec![0, 1, 2, 3, 4, 5],
            joints: vec![[0, 1, 2, 3]; rows.len()],
            weights: rows.iter().map(|r| r[..4].try_into().unwrap()).collect(),
            extra_skin: vec![
                SkinSet {
                    joints: vec![[4, 5, 6, 7]; rows.len()],
                    weights: rows.iter().map(|r| r[4..8].try_into().unwrap()).collect(),
                },
                SkinSet {
                    joints: vec![[8, 0, 0, 0]; rows.len()],
                    weights: rows.iter().map(|r| [r[8], 0., 0., 0.]).collect(),
                },
            ],
            ..Default::default()
        };
        let mut nodes: Vec<_> = (0..9)
            .map(|i| Node {
                name: format!("Bone{i}"),
                ..Default::default()
            })
            .collect();
        nodes.extend((0..copies).map(|i| Node {
            name: format!("Panel{i}"),
            mesh: Some(0),
            skin: Some(0),
            ..Default::default()
        }));
        let model = Model {
            meshes: vec![Mesh {
                name: "Panel".into(),
                prims: vec![p],
            }],
            nodes,
            skins: vec![Skin {
                name: "Rig".into(),
                joints: (0..9).collect(),
                inverse_bind: vec![glam::Mat4::IDENTITY.to_cols_array(); 9],
            }],
            clips: vec![Clip {
                name: "Move".into(),
                channels: vec![Channel {
                    node: 8,
                    path: "translation",
                    interpolation: "LINEAR",
                    times: vec![0., 1.],
                    values: vec![0., 0., 0., 131072., 0., 0.],
                }],
            }],
            ..Default::default()
        };
        write_glb(&model, &dir.join("input.glb")).unwrap();
        convert(
            &dir.join("input.glb"),
            &dir.join("rig.fbx"),
            Options::default(),
        )
        .unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn check(model: &Model) {
    let mesh = model.nodes.iter().find(|n| n.mesh.is_some()).unwrap();
    let p = &model.meshes[mesh.mesh.unwrap()].prims[0];
    let skin = &model.skins[mesh.skin.unwrap()];
    assert_eq!(p.positions.len(), 6);
    assert_eq!(p.positions.iter().filter(|p| p[1] > 0.5).count(), 2);
    assert_eq!(p.skin_sets().count(), 3);
    for (i, &[x, y, _]) in p.positions.iter().enumerate() {
        let mut row = [0.; 9];
        for (joints, weights) in p.skin_sets() {
            for (j, w) in joints[i].into_iter().zip(weights[i]) {
                if w == 0. {
                    continue;
                }
                let name = &model.nodes[skin.joints[j as usize]].name;
                let bone = name.strip_prefix("Bone").unwrap().parse::<usize>().unwrap();
                row[bone] += w;
            }
        }
        let source = if x > 0.5 {
            1
        } else if y > 0.5 {
            2
        } else {
            0
        };
        assert_eq!(row, ROWS[source]);
        if source == 2 {
            let motion = model.clips[0]
                .channels
                .iter()
                .find(|c| model.nodes[c.node].name == "Bone8" && c.path == "translation")
                .unwrap();
            assert!((row[8] * motion.values[motion.values.len() - 3] - 0.125).abs() < 1e-6);
        }
    }
    assert!(!model.warnings.iter().any(|w| w.contains("strongest")));
}

#[test]
fn fbx_preserves_all_bones_when_rebuilding_a_glb_or_another_fbx() {
    let f = Fixture::new("motion");
    f.rig(1);
    for ext in ["glb", "fbx"] {
        let back = f.0.join(format!("back.{ext}"));
        check(&convert(&f.0.join("rig.fbx"), &back, Options::default()).unwrap());
        check(&load(&back, Options::default()).unwrap());
    }
}

#[test]
fn padded_skin_sets_share_one_import_budget_across_meshes() {
    let f = Fixture::new("budget");
    f.rig(2);
    let load = |budget| load_with_skin_budget(&f.0.join("rig.fbx"), Options::default(), budget);
    let budget = 2 * 3 * (6 * 24 + std::mem::size_of::<SkinSet>());
    assert!(load(budget - 1)
        .unwrap_err()
        .contains("skin attribute budget"));
    assert_eq!(load(budget).unwrap().meshes.len(), 2);
}

#[test]
fn normalize_the_entire_fbx_row_and_warn_about_non_linear_deformation() {
    let f = Fixture::new("normalization");
    let source = f.0.join("raw.fbx");
    let target = f.0.join("out.glb");
    let write = |last: i32| {
        let mut objects = String::from(
            r#"; FBX 7.4.0 project file
FBXHeaderExtension: { FBXVersion: 7400 }
Objects: {
Geometry: 1, "Geometry::tri", "Mesh" {
 Vertices: *9 { a: 0,0,0,1,0,0,0,1,0 }
 PolygonVertexIndex: *3 { a: 0,1,-3 }
}
Model: 2, "Model::body", "Mesh" { Version: 232 }
Deformer: 3, "Deformer::skin", "Skin" {
 Version: 101
 SkinningType: "DualQuaternion"
}
"#,
        );
        let mut links =
            String::from("}\nConnections: {\nC: \"OO\",2,0\nC: \"OO\",1,2\nC: \"OO\",3,1\n");
        for (i, w) in [8, 4, 2, 1, last, 0, 0, 0, 0].into_iter().enumerate() {
            let (bone, cluster) = (10 + i, 20 + i);
            objects.push_str(&format!(
                r#"Model: {bone}, "Model::Bone{i}", "LimbNode" {{ Version: 232 }}
Deformer: {cluster}, "SubDeformer::cluster{i}", "Cluster" {{
 Version: 100
 Indexes: *3 {{ a: 0,1,2 }}
 Weights: *3 {{ a: {w},{w},{w} }}
}}
"#
            ));
            links.push_str(&format!(
                "C: \"OO\",{bone},0\nC: \"OO\",{cluster},3\nC: \"OO\",{bone},{cluster}\n"
            ));
        }
        fs::write(&source, objects + &links + "}\n").unwrap();
    };
    write(1);
    let model = convert(&source, &target, Options::default()).unwrap();
    let p = &model.meshes[0].prims[0];
    assert_eq!(p.weights[0], [0.5, 0.25, 0.125, 0.0625]);
    assert_eq!(p.extra_skin.len(), 1);
    assert_eq!(p.extra_skin[0].weights[0], [0.0625, 0., 0., 0.]);
    assert!(model.warnings.iter().any(|w| w.contains("dual quaternion")));
    let bytes = fs::read(&target).unwrap();
    write(-1);
    let err = convert(&source, &target, Options::default()).unwrap_err();
    assert!(err.contains("skin weight"), "{err}");
    assert_eq!(fs::read(&target).unwrap(), bytes);
}
