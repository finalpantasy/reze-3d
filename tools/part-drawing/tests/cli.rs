use serde_json::json;
use std::{fs, process::Command};

/// 100 x 40 x 60 mm box with a 20 mm vertical through-hole. Each
/// triangle has independent vertices, as with split normals at UV seams.
fn bored_box(edit: impl FnOnce(&mut serde_json::Value)) -> Vec<u8> {
    let mut bin = Vec::new();
    let point = |i: usize, outer: bool, y: f32| {
        let a = std::f64::consts::TAU * (i % 32) as f64 / 32.;
        let (s, c) = a.sin_cos();
        let radius = if outer { 1. / c.abs().max(s.abs()) } else { 1. };
        let (rx, rz) = if outer { (50., 30.) } else { (10., 10.) };
        [(rx * c * radius) as f32, y, (rz * s * radius) as f32]
    };
    let mut quad = |a: [f32; 3], b, c, d| {
        for p in [a, b, c, a, c, d] {
            for x in p {
                bin.extend(x.to_le_bytes());
            }
        }
    };
    for i in 0..32 {
        let ring = |i| {
            [
                point(i, true, 20.),
                point(i, true, -20.),
                point(i, false, -20.),
                point(i, false, 20.),
            ]
        };
        let (a, b) = (ring(i), ring(i + 1));
        for j in 0..4 {
            let k = (j + 1) % 4;
            quad(a[j], b[j], b[k], a[k]);
        }
    }
    let mut doc = json!({
        "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],
        "nodes":[{"children":[1],"scale":[0.001,0.001,0.001]},{"mesh":0,"translation":[123,0,0]}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
        "buffers":[{"byteLength":bin.len()}],
        "bufferViews":[{"buffer":0,"byteLength":bin.len()}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":bin.len()/12,"type":"VEC3","min":[-50,-20,-30],"max":[50,20,30]}]
    });
    edit(&mut doc);
    let mut doc = doc.to_string().into_bytes();
    while doc.len() % 4 != 0 {
        doc.push(b' ')
    }
    let mut bytes = b"glTF".to_vec();
    for n in [
        2,
        (28 + doc.len() + bin.len()) as u32,
        doc.len() as u32,
        0x4e4f534a,
    ] {
        bytes.extend(n.to_le_bytes())
    }
    bytes.extend(doc);
    bytes.extend((bin.len() as u32).to_le_bytes());
    bytes.extend(b"BIN\0");
    bytes.extend(bin);
    bytes
}

#[test]
fn cli_through_hole_and_dimensions() {
    let dir = std::env::temp_dir().join(format!("part-drawing-test-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            for name in ["part.glb", "part.svg"] {
                let _ = fs::remove_file(self.0.join(name));
            }
            let _ = fs::remove_dir(&self.0);
        }
    }
    let _cleanup = Cleanup(dir.clone());
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_part-drawing"))
            .current_dir(&dir)
            .args(["part.glb", "-o", "part.svg"])
            .output()
            .unwrap()
    };
    fs::write(dir.join("part.glb"), b"invalid").unwrap();
    assert!(!run().status.success());
    assert!(!dir.join("part.svg").exists());
    for (key, value) in [
        ("count", json!(0)),
        ("type", json!("VEC2")),
        ("byteOffset", json!(40)),
        ("byteStride", json!(4)),
    ] {
        let broken = bored_box(|doc| {
            let array = if key == "byteStride" {
                "bufferViews"
            } else {
                "accessors"
            };
            doc[array][0][key] = value;
        });
        fs::write(dir.join("part.glb"), broken).unwrap();
        let out = run();
        assert_eq!(
            out.status.code(),
            Some(1),
            "{key}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(String::from_utf8_lossy(&out.stderr).starts_with("part-drawing:"));
        assert!(!dir.join("part.svg").exists());
    }
    // Two mirrored halves of one sloping panel. Their shared vertical
    // edge is coplanar, so the front view should have only the perimeter.
    let mut panel = bored_box(|doc| {
        doc["nodes"] = json!([{"children":[1,2]},{"mesh":0},{"mesh":0,"scale":[-1,1,1]}]);
        doc["accessors"][0]["count"] = json!(6);
    });
    let offset = 28 + u32::from_le_bytes(panel[12..16].try_into().unwrap()) as usize;
    for (i, n) in [
        0_f32, 0., 0., 1., 0., 0., 1., 1., 1., 0., 0., 0., 1., 1., 1., 0., 1., 1.,
    ]
    .iter()
    .enumerate()
    {
        panel[offset + i * 4..offset + i * 4 + 4].copy_from_slice(&n.to_le_bytes());
    }
    fs::write(dir.join("part.glb"), panel).unwrap();
    assert!(run().status.success());
    let result = fs::read_to_string(dir.join("part.svg")).unwrap();
    let xml = roxmltree::Document::parse(&result).unwrap();
    let front = xml
        .descendants()
        .find(|n| n.attribute("id") == Some("Front"))
        .unwrap();
    let lines = front
        .children()
        .find(|n| n.attribute("class") == Some("visible"))
        .unwrap()
        .attribute("d")
        .unwrap();
    assert_eq!(lines.matches('M').count(), 6, "{lines}");
    fs::remove_file(dir.join("part.svg")).unwrap();
    fs::write(dir.join("part.glb"), bored_box(|_| {})).unwrap();
    let out = run();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let svg = fs::read_to_string(dir.join("part.svg")).unwrap();
    let doc = roxmltree::Document::parse(&svg).unwrap();
    for label in ["100.00 mm", "40.00 mm", "60.00 mm"] {
        assert!(doc
            .descendants()
            .any(|n| n.has_tag_name("text") && n.text() == Some(label)));
    }
    for (name, cx) in [("Front", 270.), ("Right", 824.), ("Top", 270.)] {
        let group = doc
            .descendants()
            .find(|n| n.attribute("id") == Some(name))
            .unwrap();
        let path = |class| {
            group
                .children()
                .find(|n| n.attribute("class") == Some(class))
                .unwrap()
        };
        let hidden = path("hidden");
        assert_eq!(hidden.attribute("stroke-dasharray"), Some("6 4"));
        let segments = |class| {
            path(class)
                .attribute("d")
                .unwrap()
                .split('M')
                .skip(1)
                .map(|s| {
                    s.split(['L', ' '])
                        .map(|n| n.parse::<f64>().unwrap())
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        };
        let dashed = segments("hidden");
        let solid = segments("visible");
        if name == "Top" {
            // Count the visible ring separately from coincident rear edges.
            assert_eq!(
                solid
                    .iter()
                    .filter(|v| ((v[0] - cx).hypot(v[1] - 194.) - 35.).abs() < 0.001)
                    .count(),
                32
            );
            assert!(solid.iter().all(|v| (v[0] - cx).abs() > 174.99
                || (v[1] - 194.).abs() > 104.99
                || ((v[0] - cx).hypot(v[1] - 194.) - 35.).abs() < 0.001));
        } else {
            for x in [cx - 35., cx + 35.] {
                let wall = |v: &&Vec<f64>| {
                    (v[0] - x).abs() < 0.001
                        && (v[2] - x).abs() < 0.001
                        && ((v[1] - v[3]).abs() - 140.).abs() < 0.001
                };
                assert_eq!(dashed.iter().filter(wall).count(), 1, "{name}: {dashed:?}");
                assert_eq!(solid.iter().filter(wall).count(), 0);
            }
        }
    }
    assert!(!run().status.success());
    assert_eq!(fs::read_to_string(dir.join("part.svg")).unwrap(), svg);
}
