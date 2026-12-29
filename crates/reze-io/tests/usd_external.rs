//! USD written by other tools: left-handed faces, corner UVs, moving parts; text and binary give the same model.

use std::{fs, io::Cursor, path::PathBuf};

use openusd::{usda, usdc::CrateWriter};
use reze_io::{load, Model, Options};

const PANEL: &str = r#"#usda 1.0
(
    metersPerUnit = 0.01
    upAxis = "Y"
)
def Xform "Assembly"
{
    double3 xformOp:translate = (200, -100, 50)
    uniform token[] xformOpOrder = ["xformOp:translate"]
    def Mesh "Panel"
    {
        point3f[] points = [(0, 0, 0), (100, 0, 0), (100, 100, 0), (0, 100, 0)]
        int[] faceVertexCounts = [4]
        int[] faceVertexIndices = [0, 3, 2, 1]
        uniform token orientation = "leftHanded"
        normal3f[] normals = [(0, 0, 1), (0, 0, 1), (0, 0, 1), (0, 0, 1)]
        texCoord2f[] primvars:st = [(0,0),(1,0),(1,1),(0,1)] (
            interpolation = "vertex"
        )
    }
}
"#;

fn read(name: &str, bytes: &[u8]) -> Result<Model, String> {
    let dir: PathBuf = std::env::temp_dir().join(format!("reze_usd_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    fs::write(&p, bytes).unwrap();
    load(&p, Options::default())
}

/// The same scene read as text and as a binary crate.
fn both(name: &str, text: &str) -> [Model; 2] {
    let mut out = Cursor::new(Vec::new());
    CrateWriter::write(&usda::parse(text).expect("fixture"), &mut out).expect("fixture crate");
    [
        read(&format!("{name}.usda"), text.as_bytes()).unwrap(),
        read(&format!("{name}.usdc"), &out.into_inner()).unwrap(),
    ]
}

fn node<'a>(m: &'a Model, name: &str) -> &'a reze_io::Node {
    m.nodes.iter().find(|n| n.name == name).unwrap()
}

#[test]
fn left_handed_panel_in_text_and_binary() {
    for m in both("panel", PANEL) {
        let (lo, hi) = m.bounds().unwrap();
        for (got, want) in lo.iter().chain(&hi).zip([2.0, -1.0, 0.5, 3.0, 0.0, 0.5]) {
            assert!((got - want).abs() < 1e-6, "{lo:?} {hi:?}");
        }
        let p = &m.meshes[0].prims[0];
        assert_eq!(p.indices.len(), 6);
        for t in p.indices.chunks(3) {
            let [a, b, c] = [0, 1, 2].map(|k| glam::Vec3::from_array(p.positions[t[k] as usize]));
            assert!((b - a).cross(c - a).z > 0.0, "a face looks away from its normal");
        }
        assert_eq!(p.normals, vec![[0.0, 0.0, 1.0]; 4]);
    }
}

#[test]
fn a_uv_seam_splits_only_its_own_corner() {
    let text = PANEL
        .replace("[4]", "[3, 3]")
        .replace("0, 3, 2, 1", "0, 3, 2, 0, 2, 1")
        .replace("interpolation = \"vertex\"\n        )", "interpolation = \"faceVarying\"\n        )\n        int[] primvars:st:indices = [0,3,2,1,2,1]");
    for m in both("seam", &text) {
        let p = &m.meshes[0].prims[0];
        assert_eq!((p.positions.len(), p.uvs.len()), (5, 5));
        let at_origin: Vec<_> = (0..5).filter(|&i| p.positions[i] == [0.0; 3]).map(|i| p.uvs[i]).collect();
        assert_eq!(at_origin, [[0.0, 1.0], [1.0, 1.0]]);
    }
}

#[test]
fn faces_that_point_at_missing_corners_are_refused() {
    for (i, bad) in ["0, 3, 2, 4", "0, 3, 2, -1"].iter().enumerate() {
        let r = read(&format!("bad{i}.usda"), PANEL.replace("0, 3, 2, 1", bad).as_bytes());
        assert!(r.is_err(), "accepted corners {bad}");
    }
    assert!(read("short.usda", PANEL.replace("[4]", "[2]").as_bytes()).is_err());
}

#[test]
fn a_moving_part_keeps_its_start_pose_and_clip() {
    let text = PANEL.replace("upAxis =", "timeCodesPerSecond = 30\n    upAxis =").replace(
        "double3 xformOp:translate = (200, -100, 50)",
        "double3 xformOp:translate.timeSamples = { 10: (200, -100, 50), 55: (300, 0, 0) }",
    );
    for m in both("moving", &text) {
        assert_eq!(node(&m, "Assembly").translation, [200.0, -100.0, 50.0]);
        assert_eq!((m.clips.len(), m.clips[0].channels.len()), (1, 1));
        let c = &m.clips[0].channels[0];
        assert_eq!((m.nodes[c.node].name.as_str(), c.path), ("Assembly", "translation"));
        assert_eq!(c.times, [0.0, 1.5]);
        assert_eq!(c.values, [200.0, -100.0, 50.0, 300.0, 0.0, 0.0]);
    }
}

#[test]
fn a_full_turn_between_two_keys_still_turns() {
    let text = PANEL
        .replace("double3 xformOp:translate = (200, -100, 50)", "float xformOp:rotateY.timeSamples = { 0: 0, 24: 360 }")
        .replace("[\"xformOp:translate\"]", "[\"xformOp:rotateY\"]");
    for m in both("turning", &text) {
        let c = &m.clips[0].channels[0];
        assert_eq!((c.path, c.times.last()), ("rotation", Some(&1.0)));
        let q: Vec<_> = c.values.chunks(4).map(|v| glam::Quat::from_slice(v)).collect();
        let turned: f32 = q.windows(2).map(|w| w[0].angle_between(w[1])).sum();
        assert!((turned - std::f32::consts::TAU).abs() < 0.01, "turned {turned} rad");
    }
}

#[test]
fn a_part_that_resets_its_transform_ignores_its_parent() {
    let text = PANEL.replace(
        "point3f[] points",
        "double3 xformOp:translate = (0, 0, 700)\n        uniform token[] xformOpOrder = [\"!resetXformStack!\", \"xformOp:translate\"]\n        point3f[] points",
    );
    for m in both("reset", &text) {
        let lo = m.bounds().unwrap().0;
        assert!(lo[0].abs() < 1e-6 && (lo[2] - 7.0).abs() < 1e-6, "{lo:?}");
    }
}

#[test]
fn what_is_not_read_is_said() {
    let m = read("rig.usda", format!("{PANEL}\ndef Skeleton \"Rig\"\n{{\n}}\n").as_bytes()).unwrap();
    assert!(m.warnings.iter().any(|w| w.contains("Skeleton")), "{:?}", m.warnings);
}

/// Total turn in radians and the largest turn between two keys.
fn turned(m: &Model) -> (f32, f32) {
    let c = m.clips[0].channels.iter().find(|c| c.path == "rotation").unwrap();
    let q: Vec<_> = c.values.chunks(4).map(glam::Quat::from_slice).collect();
    assert_eq!(q.len(), c.times.len());
    assert!(c.times.windows(2).all(|t| t[0] < t[1]), "{:?}", c.times);
    let steps: Vec<f32> = q.windows(2).map(|w| w[0].angle_between(w[1])).collect();
    (steps.iter().sum(), steps.iter().copied().fold(0.0, f32::max))
}

#[test]
fn a_fast_spin_at_one_time_code_a_second_keeps_every_turn() {
    use std::f32::consts::{FRAC_PI_2, TAU};
    let spin = |op: &str, kind: &str, from: &str, to: &str| {
        PANEL
            .replace("upAxis = \"Y\"", "upAxis = \"Y\"\n    timeCodesPerSecond = 1")
            .replace("double3 xformOp:translate = (200, -100, 50)", &format!("{kind} xformOp:{op}.timeSamples = {{ 0: {from}, 2: {to} }}"))
            .replace("[\"xformOp:translate\"]", &format!("[\"xformOp:{op}\"]"))
    };
    for text in [spin("rotateXYZ", "double3", "(0, 0, 0)", "(0, 1440, 0)"), spin("rotateY", "float", "1440", "0")] {
        for m in both("spin", &text) {
            let (sum, step) = turned(&m);
            assert!((sum - 4.0 * TAU).abs() < 0.01 && step < FRAC_PI_2, "turned {sum} rad, {step} at most");
            assert_eq!(m.clips[0].channels[0].times.last(), Some(&2.0));
        }
    }
    // an endless spin is refused, not read forever
    let text = spin("rotateY", "double", "0", "1e300");
    assert!(read("endless.usda", text.as_bytes()).unwrap_err().contains("too long"));
}

#[test]
fn moving_points_and_textures_are_said_to_stand_still() {
    let still = "point3f[] points = [(0, 0, 0), (100, 0, 0), (100, 100, 0), (0, 100, 0)]";
    let two = "[(0, 0, 0), (100, 0, 0), (100, 100, 0), (0, 100, 0)]";
    let text = PANEL.replace(still, &format!("point3f[] points.timeSamples = {{ 0: {two}, 24: {two} }}"));
    for m in both("wave", &text) {
        assert!(m.warnings.iter().any(|w| w.contains("Panel") && w.contains("points")), "{:?}", m.warnings);
    }
    let text = format!(
        "{}\ndef Material \"Screen\"\n{{\n    def Shader \"Look\"\n    {{\n        uniform token info:id = \"UsdPreviewSurface\"\n        color3f inputs:diffuseColor.connect = </Screen/Film.outputs:rgb>\n    }}\n    def Shader \"Film\"\n    {{\n        uniform token info:id = \"UsdUVTexture\"\n        asset inputs:file.timeSamples = {{ 0: @a.png@, 24: @b.png@ }}\n        float3 outputs:rgb\n    }}\n}}\n",
        PANEL.replace("uniform token orientation", "rel material:binding = </Screen>\n        uniform token orientation")
    );
    for m in both("screen", &text) {
        assert!(m.warnings.iter().any(|w| w.contains("Film") && w.contains("file")), "{:?}", m.warnings);
    }
    // one sample does not move
    let text = PANEL.replace(still, &format!("point3f[] points.timeSamples = {{ 0: {two} }}"));
    for m in both("one", &text) {
        assert!(m.warnings.is_empty(), "{:?}", m.warnings);
    }
}
