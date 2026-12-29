//! Glow through the real program: old logs, and one brightness in the file and in the viewer's model.
use std::{io::Write, path::PathBuf, process::{Command, Stdio}};

fn reze() -> Command {
    Command::new(env!("CARGO_BIN_EXE_reze"))
}

fn folder(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("reze-glow-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn a_strong_glow_keeps_its_color_and_strength_in_the_file_and_the_viewer() {
    let d = folder("strong");
    let linear = |c: f64| ((c / 255.0 + 0.055) / 1.055).powf(2.4);
    let near = |got: f64, want: f64| (got - want).abs() < 1e-3 * want.max(1.0);
    for (hex, rgb) in [("#ffc27a", [255.0, 194.0, 122.0]), ("#ff8040", [255.0, 128.0, 64.0])] {
        for power in [6.0, 60.0, 400.0] {
            std::fs::write(d.join("a.rz"), format!("show box(5cm,5cm,5cm) |> glow(\"{hex}\", {power})")).unwrap();
            let out = reze().current_dir(&d).args(["make", "a.rz", "-o", "a.glb"]).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            let glb = std::fs::read(d.join("a.glb")).unwrap();
            let len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
            let doc: serde_json::Value = serde_json::from_slice(&glb[20..20 + len]).unwrap();
            let lamp = doc["materials"].as_array().unwrap().iter().find(|m| m.get("emissiveFactor").is_some()).unwrap();
            let strength = &lamp["extensions"]["KHR_materials_emissive_strength"]["emissiveStrength"];
            assert!(strength.as_f64().is_some_and(|s| near(s, power)), "{hex} {power}: {lamp}");
            for (k, &c) in rgb.iter().enumerate() {
                assert!(near(lamp["emissiveFactor"][k].as_f64().unwrap(), linear(c)), "{hex} {power}: {lamp}");
            }
            // `reze view` and `reze film` both draw this model
            let limits = reze_view::model::Limits { texture_pixels: 4096, texture_bytes: 1 << 28, model_bytes: 1 << 28 };
            let model = reze_view::model::Model::load(glb, std::path::Path::new("."), limits).unwrap();
            let same = |g: [f32; 3]| (0..3).all(|k| near(g[k] as f64, power * linear(rgb[k])));
            assert!(model.materials.iter().any(|m| same(m.glow)), "{hex} {power}");
        }
    }
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_kept_log_with_negative_glow_still_opens() {
    let d = folder("wal");
    let wal = d.join("scene.wal");
    let mut w = reze_scene::wal::WalWriter::open(&wal).unwrap();
    w.append_frame(r#"{"op":"create_material","id":"old","emissive":[-1.0,0.5,0.0]}"#).unwrap();
    drop(w);
    let mut child = reze().args(["serve", "--wal"]).arg(&wal)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    writeln!(child.stdin.take().unwrap(), r#"{{"op":"create_material","id":"new","emissive":[-1.0,0.0,0.0]}}"#).unwrap();
    let out = child.wait_with_output().unwrap();
    let (said, err) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(err.contains("'old'") && err.contains("glow"), "{err}");
    assert!(said.contains(r#""ok":false"#) && said.contains("'new'"), "{said}");
    std::fs::remove_dir_all(d).unwrap();
}
