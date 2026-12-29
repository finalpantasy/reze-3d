use reze_export::{
    export_usda_file, export_usda_string, verify_usda_text, UsdaExportOptions,
};
use reze_types::{
    AlphaMode, ClearcoatDef, ExportMeshEntry, ExportSceneView, MatId, MaterialDef, MeshData,
    MeshId, NodeDef, PartId,
};

fn unit_cube() -> MeshData {
    let mut m = MeshData::default();
    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        ([0.0, 0.0, 1.0], [[-0.5, -0.5, 0.5], [0.5, -0.5, 0.5], [0.5, 0.5, 0.5], [-0.5, 0.5, 0.5]]),
        ([0.0, 0.0, -1.0], [[0.5, -0.5, -0.5], [-0.5, -0.5, -0.5], [-0.5, 0.5, -0.5], [0.5, 0.5, -0.5]]),
        ([1.0, 0.0, 0.0], [[0.5, -0.5, 0.5], [0.5, -0.5, -0.5], [0.5, 0.5, -0.5], [0.5, 0.5, 0.5]]),
        ([-1.0, 0.0, 0.0], [[-0.5, -0.5, -0.5], [-0.5, -0.5, 0.5], [-0.5, 0.5, 0.5], [-0.5, 0.5, -0.5]]),
        ([0.0, 1.0, 0.0], [[-0.5, 0.5, 0.5], [0.5, 0.5, 0.5], [0.5, 0.5, -0.5], [-0.5, 0.5, -0.5]]),
        ([0.0, -1.0, 0.0], [[-0.5, -0.5, -0.5], [0.5, -0.5, -0.5], [0.5, -0.5, 0.5], [-0.5, -0.5, 0.5]]),
    ];
    let uvs = [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];
    for (n, verts) in faces {
        let base = m.positions.len() as u32;
        for (p, uv) in verts.into_iter().zip(uvs) {
            m.positions.push(p);
            m.normals.push(n);
            m.uvs.push(uv);
        }
        m.indices.push([base, base + 1, base + 2]);
        m.indices.push([base, base + 2, base + 3]);
    }
    m.mat_slots = vec![0; m.indices.len()];
    m.closed = true;
    m
}

#[test]
fn usda_roundtrip_multipart_hierarchy_and_pbr_materials() {
    let cube = unit_cube();
    let steel = MaterialDef {
        id: "01-brushed steel".into(),
        base_color: [0.78, 0.80, 0.84, 1.0],
        metallic: 0.95,
        roughness: 0.28,
        clearcoat: Some(ClearcoatDef { factor: 0.3, roughness: 0.1 }),
        ..Default::default()
    };
    let glass = MaterialDef {
        id: "clear glass".into(),
        base_color: [0.92, 0.97, 0.96, 0.25],
        metallic: 0.0,
        roughness: 0.05,
        alpha_mode: AlphaMode::Blend,
        double_sided: true,
        ..Default::default()
    };
    let root_node = NodeDef {
        id: "01 base-frame".into(),
        handle: PartId(1),
        parent: None,
        pivot: [0.0; 3],
        translation: [0.0, 0.5, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [2.0, 1.0, 1.0],
        mesh_id: Some("base mesh".into()),
        material_override: None,
        skin_id: None,
    };
    let child_node = NodeDef {
        id: "top-canopy".into(),
        handle: PartId(2),
        parent: Some("01 base-frame".into()),
        pivot: [0.0; 3],
        translation: [0.0, 0.75, 0.0],
        rotation: [0.0, 0.38268343, 0.0, 0.92387953], // 45 deg Y
        scale: [0.8, 0.5, 0.8],
        mesh_id: Some("canopy-mesh".into()),
        material_override: Some("clear glass".into()),
        skin_id: None,
    };

    let view = ExportSceneView {
        materials: vec![(MatId(1), &steel), (MatId(2), &glass)],
        textures: Vec::new(),
        meshes: vec![
            ExportMeshEntry {
                id: "base mesh",
                handle: MeshId(1),
                material_id: Some("01-brushed steel"),
                data: &cube,
            },
            ExportMeshEntry {
                id: "canopy-mesh",
                handle: MeshId(2),
                material_id: Some("01-brushed steel"),
                data: &cube,
            },
        ],
        nodes: vec![&root_node, &child_node],
        skeletons: Vec::new(),
        clips: Vec::new(),
        attached: None,
    };

    let usda = export_usda_string(&view, &UsdaExportOptions::default()).unwrap();
    let summary = verify_usda_text(&usda).expect("valid usda");
    assert_eq!(summary.xforms, 3); // Scene + 01 base-frame + top-canopy
    assert_eq!(summary.materials, 2);
    assert_eq!(summary.meshes.len(), 2);
    for m in &summary.meshes {
        assert_eq!(m.points, 24);
        assert_eq!(m.faces, 12);
        assert_eq!(m.indices, 36);
        assert_eq!(m.max_index, Some(23));
    }
    assert!(usda.contains("def Material \"_01_brushed_steel\""));
    assert!(usda.contains("def Xform \"_01_base_frame\""));
    assert!(usda.contains("quatf xformOp:orient = (0.92387953"));
    assert!(usda.contains("bool doubleSided = true"));
    assert!(usda.contains("float inputs:opacity = 0.25"));

    if let Some(out_file) = std::env::var_os("REZE_USDA_DEMO_OUT") {
        let rep = export_usda_file(&view, std::path::Path::new(&out_file), &UsdaExportOptions::default()).unwrap();
        assert_eq!(rep.mesh_count, 2);
        assert_eq!(rep.material_count, 2);
    }
}

#[test]
fn usda_rejects_nan_oob_and_cycles_without_touching_existing_file() {
    let dir = std::env::temp_dir().join(format!("reze_usda_safety_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out_path = dir.join("existing.usda");
    let sentinel = b"#usda 1.0\n# original sentinel\n";
    std::fs::write(&out_path, sentinel).unwrap();

    // 1. NaN vertex position must fail before touching existing.usda
    let mut bad_mesh = unit_cube();
    bad_mesh.positions[0][1] = f32::NAN;
    let bad_view = ExportSceneView {
        meshes: vec![ExportMeshEntry {
            id: "nan_cube",
            handle: MeshId(1),
            material_id: None,
            data: &bad_mesh,
        }],
        ..Default::default()
    };
    assert!(export_usda_file(&bad_view, &out_path, &UsdaExportOptions::default()).is_err());
    assert_eq!(std::fs::read(&out_path).unwrap(), sentinel);

    // 2. Out-of-bounds index must fail
    let mut oob_mesh = unit_cube();
    oob_mesh.indices[0][2] = 999;
    let oob_view = ExportSceneView {
        meshes: vec![ExportMeshEntry {
            id: "oob_cube",
            handle: MeshId(1),
            material_id: None,
            data: &oob_mesh,
        }],
        ..Default::default()
    };
    assert!(export_usda_string(&oob_view, &UsdaExportOptions::default()).is_err());

    // 3. Cyclic node parents must fail
    let n1 = NodeDef {
        id: "a".into(),
        handle: PartId(1),
        parent: Some("b".into()),
        pivot: [0.0; 3],
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        mesh_id: None,
        material_override: None,
        skin_id: None,
    };
    let n2 = NodeDef {
        id: "b".into(),
        handle: PartId(2),
        parent: Some("a".into()),
        ..n1.clone()
    };
    let cyc_view = ExportSceneView {
        nodes: vec![&n1, &n2],
        ..Default::default()
    };
    assert!(export_usda_string(&cyc_view, &UsdaExportOptions::default()).is_err());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn pivots_maps_and_movement_are_written() {
    use reze_types::{ClipDef, ClipId, ClipInterpolation, ClipKeyframe, ClipPath, ClipTrack, GeneratedTextureMaps};
    let cube = unit_cube();
    let mat = MaterialDef {
        id: "tiles".into(),
        base_color: [0.5, 0.5, 0.5, 1.0],
        roughness: 0.4,
        metallic: 0.2,
        texture_id: Some("t".into()),
        ..Default::default()
    };
    let maps = GeneratedTextureMaps {
        size: 1,
        albedo_png: vec![1],
        normal_png: vec![2],
        orm_png: vec![3],
        content_hash: "x".into(),
        stats: Default::default(),
    };
    let door = NodeDef {
        id: "door".into(),
        handle: PartId(1),
        parent: None,
        pivot: [0.5, 0.0, 0.0],
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        mesh_id: Some("m".into()),
        material_override: None,
        skin_id: None,
    };
    let key = |time_s, value: [f64; 4]| ClipKeyframe { time_s, value: value.to_vec() };
    let clip = |id: &str| ClipDef {
        id: id.into(),
        handle: ClipId(1),
        duration_s: 2.0,
        tracks: vec![ClipTrack {
            node_id: "door".into(),
            path: ClipPath::Rotation,
            interpolation: ClipInterpolation::Step,
            keyframes: vec![key(0.0, [0.0, 0.0, 0.0, 1.0]), key(1.0, [0.0, 1.0, 0.0, 0.0])],
        }],
    };
    let (open, shut) = (clip("open"), clip("shut"));
    let view = ExportSceneView {
        materials: vec![(MatId(1), &mat)],
        textures: vec![("t", &maps)],
        meshes: vec![ExportMeshEntry { id: "m", handle: MeshId(1), material_id: Some("tiles"), data: &cube }],
        nodes: vec![&door],
        clips: vec![&open, &shut],
        attached: None,
        ..Default::default()
    };
    let dir = std::env::temp_dir().join(format!("reze_usda_maps_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.usda");
    let report = export_usda_file(&view, &path, &UsdaExportOptions::default()).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    verify_usda_text(&text).unwrap();
    assert_eq!(report.textures_written.len(), 3);
    assert!(report.left_out.iter().any(|l| l.contains("without shut")), "{:?}", report.left_out);
    for want in [
        "endTimeCode = 48",
        "double3 xformOp:translate:pivot = (0.5, 0, 0)",
        "uniform token[] xformOpOrder = [\"xformOp:translate:pivot\", \"xformOp:orient\", \"!invert!xformOp:translate:pivot\"]",
        "0: (1, 0, 0, 0),",
        "23.999: (1, 0, 0, 0),",
        "24: (0, 0, 1, 0),",
        "inputs:normal.connect",
        "float4 inputs:bias = (-1, -1, -1, 0)",
        "float inputs:roughness.connect",
        "_orm.png@",
    ] {
        assert!(text.contains(want), "missing {want}\n{text}");
    }
}

#[test]
fn m24_reg_usda_enforces_strictly_increasing_stepped_samples_normalizes_quats_and_rejects_bad_clips() {
    use reze_types::{ClipDef, ClipId, ClipInterpolation, ClipKeyframe, ClipPath, ClipTrack};
    let cube = unit_cube();
    let door = NodeDef {
        id: "door".into(),
        handle: PartId(1),
        parent: None,
        pivot: [0.0; 3],
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        mesh_id: Some("m".into()),
        material_override: None,
        skin_id: None,
    };
    // Duplicate t=0.0, micro-step dt=1e-5s (< 1e-3/24), and unnormalized quaternion [0, 2, 0, 0]
    let clip = ClipDef {
        id: "snap".into(),
        handle: ClipId(1),
        duration_s: 0.0,
        tracks: vec![ClipTrack {
            node_id: "door".into(),
            path: ClipPath::Rotation,
            interpolation: ClipInterpolation::Step,
            keyframes: vec![
                ClipKeyframe { time_s: 0.0, value: vec![0.0, 0.0, 0.0, 1.0] },
                ClipKeyframe { time_s: 0.0, value: vec![0.0, 0.0, 0.0, 2.0] },
                ClipKeyframe { time_s: 1e-5, value: vec![0.0, 2.0, 0.0, 0.0] },
            ],
        }],
    };
    let view = ExportSceneView {
        meshes: vec![ExportMeshEntry { id: "m", handle: MeshId(1), material_id: None, data: &cube }],
        nodes: vec![&door],
        clips: vec![&clip],
        ..Default::default()
    };
    let usda = export_usda_string(&view, &UsdaExportOptions::default()).unwrap();
    verify_usda_text(&usda).expect("close stepped samples must verify as valid strictly-ordered usda");
    assert!(usda.contains("(0, 0, 1, 0)"), "rotation keyframe quaternion was not normalized:\n{usda}");

    // Zero quaternion keyframe and negative clip duration must be rejected cleanly.
    let zero_q = ClipDef {
        tracks: vec![ClipTrack {
            node_id: "door".into(),
            path: ClipPath::Rotation,
            interpolation: ClipInterpolation::Linear,
            keyframes: vec![ClipKeyframe { time_s: 0.0, value: vec![0.0, 0.0, 0.0, 0.0] }],
        }],
        ..clip.clone()
    };
    assert!(export_usda_string(&ExportSceneView { clips: vec![&zero_q], ..view.clone() }, &UsdaExportOptions::default()).is_err());

    let neg_dur = ClipDef { duration_s: -1.0, tracks: Vec::new(), ..clip.clone() };
    assert!(export_usda_string(&ExportSceneView { clips: vec![&neg_dur], ..view }, &UsdaExportOptions::default()).is_err());
}

#[test]
fn lamps_and_cameras_are_written() {
    use reze_types::{Attachment, CameraDef, LightDef};
    let node = |id: &str, pivot: [f64; 3]| NodeDef {
        id: id.into(),
        handle: PartId(1),
        parent: None,
        pivot,
        translation: [1.0, 2.0, 3.0],
        rotation: [0.6, 0.0, 0.0, 0.8],
        scale: [1.0; 3],
        mesh_id: None,
        material_override: None,
        skin_id: None,
    };
    let lamp = |kind: &str, intensity, range, inner, outer| {
        Attachment::Light(LightDef { kind: kind.into(), color: [1.0, 0.5, 0.25], intensity, range, inner, outer })
    };
    let nodes = [node("bulb", [0.0; 3]), node("eye", [0.0; 3]), node("spot", [0.0; 3]), node("sun", [0.0; 3])];
    let attached = std::collections::BTreeMap::from([
        ("bulb".to_string(), lamp("point", 100.0, Some(5.0), 0.0, 0.0)),
        ("eye".to_string(), Attachment::Camera(CameraDef { yfov: std::f64::consts::FRAC_PI_2, near: 0.1, far: 50.0 })),
        ("spot".to_string(), lamp("spot", 200.0, None, 15f64.to_radians(), 60f64.to_radians())),
        ("sun".to_string(), lamp("directional", 1000.0, None, 0.0, 0.0)),
    ]);
    let view = ExportSceneView { nodes: nodes.iter().collect(), attached: Some(&attached), ..Default::default() };
    let dir = std::env::temp_dir().join(format!("reze_usda_lamps_{}", std::process::id()));
    let path = dir.join("lamps.usda");
    let report = export_usda_file(&view, &path, &UsdaExportOptions::default()).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let summary = verify_usda_text(&text).unwrap();
    assert_eq!((summary.lights, summary.cameras), (3, 1));
    assert_eq!(report.left_out, ["USD lights have no range: bulb shine without end"]);

    // the part places and turns it; the prim itself has no transform
    let block = |head: &str| {
        let at = text.find(head).unwrap_or_else(|| panic!("no {head} in {text}"));
        let lines: Vec<&str> = text[at..].lines().map(str::trim).take_while(|l| *l != "}").collect();
        lines.join("\n")
    };
    assert_eq!(text.matches("double3 xformOp:translate = (1, 2, 3)").count(), 4);
    assert_eq!(text.matches("quatf xformOp:orient = (0.8, 0.6, 0, 0)").count(), 4);
    let has = |head: &str, lines: &[&str]| {
        let b = block(head);
        assert!(!b.contains("xformOp"), "{b}");
        for l in lines {
            assert!(b.lines().any(|x| x == *l), "{l} missing in {b}");
        }
    };
    let color = "color3f inputs:color = (1, 0.5, 0.25)";
    has("def SphereLight \"bulb\"\n", &[color, "float inputs:intensity = 400", "bool inputs:normalize = 1", "float inputs:radius = 0.01"]);
    assert!(!block("def SphereLight \"bulb\"\n").contains("shaping"));
    has(
        "def SphereLight \"spot\" (",
        &[
            "prepend apiSchemas = [\"ShapingAPI\"]",
            color,
            "float inputs:intensity = 800",
            "float inputs:shaping:cone:angle = 60",
            "float inputs:shaping:cone:softness = 0.75",
        ],
    );
    has("def DistantLight \"sun\"", &[color, "float inputs:intensity = 1000", "float inputs:angle = 0.53", "bool inputs:normalize = 1"]);
    has(
        "def Camera \"eye\"",
        &["float verticalAperture = 18", "float horizontalAperture = 32", "float focalLength = 9", "float2 clippingRange = (0.1, 50)"],
    );

    // a light without its part is an error, as in a .glb
    let gone = ExportSceneView { attached: Some(&attached), ..Default::default() };
    assert!(export_usda_string(&gone, &UsdaExportOptions::default()).is_err());
}
