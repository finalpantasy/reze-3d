//! FBX corners can share their point, normal and first UV while disagreeing
//! on the second UV or vertex paint. Preserve each corner through the GLB.
use reze_io::{convert, load, load_part, Options};
use std::{fs, path::PathBuf};

struct Panel(PathBuf);

impl Panel {
    fn new(test: &str, charts: usize, paints: usize) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("fbx_{test}_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut text = r#"; FBX 7.4.0 project file
FBXHeaderExtension: { FBXVersion: 7400
}
Objects: {
Geometry: 1, "Geometry::Panel", "Mesh" {
    Vertices: *12 { a: 0,0,0,1,0,0,1,1,0,0,1,0 }
    PolygonVertexIndex: *6 { a: 0,1,-3,0,2,-4 }
    LayerElementNormal: 0 {
        MappingInformationType: "ByVertice"
        ReferenceInformationType: "Direct"
        Normals: *12 { a: 0,0,1,0,0,1,0,0,1,0,0,1 }
    }
    LayerElementUV: 0 {
        Name: "Primary"
        MappingInformationType: "ByVertice"
        ReferenceInformationType: "Direct"
        UV: *8 { a: 0,0,1,0,1,1,0,1 }
    }
"#
        .to_owned();
        for i in 1..charts {
            text += &format!(
                r#"
    LayerElementUV: {i} {{
        Name: "Light{i}"
        MappingInformationType: "ByPolygonVertex"
        ReferenceInformationType: "IndexToDirect"
        UV: *10 {{ a: 0.25,0.125,0.375,0.25,0.5,0.5,0.75,0.625,0.875,0.75 }}
        UVIndex: *6 {{ a: 0,1,2,3,2,4 }}
    }}
"#
            );
        }
        for i in 0..paints {
            text += &format!(
                r#"
    LayerElementColor: {i} {{
        Name: "Paint{i}"
        MappingInformationType: "ByPolygonVertex"
        ReferenceInformationType: "Direct"
        Colors: *24 {{ a: 1,0,0,1,0,1,0,1,0,0,1,1,1,0,0,0.25,0,0,1,1,0.5,0.125,0,0.75 }}
    }}
"#
            );
        }
        for i in 0..charts.max(paints) {
            text += &format!("    Layer: {i} {{\n        Version: 100\n");
            for (kind, count) in [("Normal", 1), ("UV", charts), ("Color", paints)] {
                if i < count {
                    text += &format!("        LayerElement: {{ Type: \"LayerElement{kind}\"\n TypedIndex: {i}\n }}\n");
                }
            }
            text += "    }\n";
        }
        text += "}\nModel: 2, \"Model::Panel\", \"Mesh\" { Version: 232\n}\n}\nConnections: {\nC: \"OO\",2,0\nC: \"OO\",1,2\n}\n";
        fs::write(dir.join("panel.fbx"), text).unwrap();
        Self(dir)
    }

    fn check(&self, charts: usize, paints: usize) {
        let src = self.0.join("panel.fbx");
        let glb = self.0.join("panel.glb");
        let model = convert(&src, &glb, Options::default()).unwrap();
        assert_eq!(
            model.warnings.iter().any(|w| w.contains("UV")),
            charts > 2,
            "{:?}",
            model.warnings
        );
        assert_eq!(
            model.warnings.iter().any(|w| w.contains("color")),
            paints > 1,
            "{:?}",
            model.warnings
        );
        let back = load(&glb, Options::default()).unwrap();
        for m in [&model, &back] {
            let p = &m.meshes[0].prims[0];
            let corners: Vec<_> = p.indices.iter().map(|&i| i as usize).collect();
            assert_eq!(corners.len(), 6);
            let (a, b) = (corners[0], corners[3]);
            assert_eq!(p.positions[a], p.positions[b]);
            assert_eq!(p.uvs[a], p.uvs[b]);
            assert_eq!(a == b, charts == 1 && paints == 0);
            assert_eq!(
                corners[2], corners[4],
                "identical corner should remain shared"
            );
            if charts > 1 {
                assert_eq!(p.uvs1[a], [0.25, 0.875]);
                assert_eq!(p.uvs1[b], [0.75, 0.375]);
            } else {
                assert!(p.uvs1.is_empty());
            }
            if paints > 0 {
                assert_eq!(p.colors[a], [1., 0., 0., 1.]);
                assert_eq!(p.colors[b], [1., 0., 0., 0.25]);
                assert_eq!(p.colors[corners[5]], [0.5, 0.125, 0., 0.75]);
            } else {
                assert!(p.colors.is_empty());
            }
        }
        let part = load_part(&src, None, Options::default()).unwrap();
        let p = &model.meshes[0].prims[0];
        assert_eq!(part.uvs1, p.uvs1);
        assert_eq!(part.colors, p.colors);
    }
}
impl Drop for Panel {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn indexed_lightmap_splits_shared_corners() {
    Panel::new("uv", 2, 0).check(2, 0);
}

#[test]
fn alpha_alone_splits_shared_corners() {
    Panel::new("rgba", 1, 1).check(1, 1);
}

#[test]
fn paints_and_secondary_uvs_survive_together() {
    Panel::new("both", 2, 1).check(2, 1);
}

#[test]
fn extra_color_and_uv_sets_still_warn() {
    Panel::new("surplus", 3, 2).check(3, 2);
}

#[test]
fn one_chart_needs_no_added_streams() {
    Panel::new("plain", 1, 0).check(1, 0);
}
