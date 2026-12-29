//! Set REZE_FILM_BASELINE to the absolute path of a known pre-change reze.exe.
//! Run on an idle Vulkan ray-tracing card with REZE_FILM_SHADER unset:
//! cargo test --offline -p reze-film --test sampling_frame -- --ignored --nocapture
//! Both timed runs use Film's one-second tracing budget. The first pass warms
//! each renderer, the second replaces its output. Check the printed card,
//! trace_ms and sample counts before interpreting the two linear RGB errors.
//! A sample cap or a busy card can invalidate a timing comparison.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("film-frame-{}-{stamp}", process::id()));
        fs::create_dir(&path).unwrap(); // Never adopt a preexisting directory.
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.0) {
            if std::thread::panicking() {
                eprintln!("could not remove {}: {e}", self.0.display());
            } else {
                panic!("could not remove {}: {e}", self.0.display());
            }
        }
    }
}

fn fixture(dir: &Path) {
    // Front-facing receiver and a narrow raised blocker. The lamp casts a
    // displaced soft shadow with quiet areas bordering a noisy penumbra.
    let vertices: [[f32; 3]; 8] = [
        [-2.0, -1.2, 0.0],
        [2.0, -1.2, 0.0],
        [2.0, 1.2, 0.0],
        [-2.0, 1.2, 0.0],
        [-0.20, -0.45, 0.4],
        [-0.12, -0.45, 0.4],
        [0.02, 0.45, 0.4],
        [-0.06, 0.45, 0.4],
    ];
    let mut bin: Vec<u8> = vertices
        .into_iter()
        .flatten()
        .chain([[0.0, 0.0, 1.0]; 8].into_iter().flatten())
        .flat_map(f32::to_le_bytes)
        .collect();
    for index in [0u16, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7] {
        bin.extend(index.to_le_bytes());
    }
    let mut text = json!({
        "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0, 1]}],
        "extensionsUsed": ["KHR_lights_punctual"],
        "extensions": {"KHR_lights_punctual": {"lights": [{"type":"point", "intensity":6500}]}},
        "nodes": [{"mesh":0}, {"translation":[-0.8,0.3,1.2], "extensions":{"KHR_lights_punctual":{"light":0}}}],
        "buffers": [{"byteLength":bin.len()}],
        "bufferViews": [
            {"buffer":0, "byteLength":96},
            {"buffer":0, "byteOffset":96, "byteLength":96},
            {"buffer":0, "byteOffset":192, "byteLength":24}
        ],
        "accessors": [
            {"bufferView":0,"componentType":5126,"count":8,"type":"VEC3","min":[-2,-1.2,0],"max":[2,1.2,0.4]},
            {"bufferView":1,"componentType":5126,"count":8,"type":"VEC3"},
            {"bufferView":2,"componentType":5123,"count":12,"type":"SCALAR"}
        ],
        "meshes": [{"primitives":[{"attributes":{"POSITION":0,"NORMAL":1},"indices":2,"material":0}]}],
        "materials": [{"doubleSided":true,"pbrMetallicRoughness":{"metallicFactor":0,"roughnessFactor":0.9}}]
    }).to_string().into_bytes();
    while text.len() % 4 != 0 {
        text.push(b' ');
    }
    let mut glb = Vec::new();
    for word in [
        0x4654_6c67,
        2,
        (28 + text.len() + bin.len()) as u32,
        text.len() as u32,
        0x4e4f_534a,
    ] {
        glb.extend(word.to_le_bytes());
    }
    glb.extend(text);
    glb.extend((bin.len() as u32).to_le_bytes());
    glb.extend(0x004e_4942u32.to_le_bytes());
    glb.extend(bin);
    fs::write(dir.join("scene.glb"), glb).unwrap();
    image::Rgb32FImage::from_pixel(64, 32, image::Rgb([0.001; 3]))
        .save_with_format(dir.join("dim.exr"), image::ImageFormat::OpenExr)
        .unwrap();
}

fn render(dir: &Path, name: &str, baseline: Option<&Path>, timed: bool) -> Vec<f32> {
    let output = dir.join(format!("{name}.png"));
    let mut args = vec![
        dir.join("scene.glb").to_str().unwrap().to_owned(),
        "--out".into(),
        output.to_str().unwrap().to_owned(),
        "--env".into(),
        dir.join("dim.exr").to_str().unwrap().to_owned(),
    ];
    let common = "--eye 0,0,3 --look 0,0,0 --lens 50 --fstop 0 --size 320x192 --ground none --bounces 0 --raw-light --no-clean --exr";
    let budget = if timed {
        "--seconds 1 --repeat 2 --samples 65536 --noise 0.004"
    } else {
        "--samples 4096 --noise 0"
    };
    args.extend(
        common
            .split_whitespace()
            .chain(budget.split_whitespace())
            .map(String::from),
    );
    eprintln!("Film {name} {budget}");
    if let Some(exe) = baseline {
        let status = Command::new(exe).arg("film").args(&args).status().unwrap();
        assert!(status.success(), "baseline failed with {status}");
    } else {
        assert_eq!(
            reze_film::cmd_film(&args, |_| Err("expected GLB".into())),
            0
        );
    }
    let frame = image::open(output.with_extension("exr")).unwrap();
    assert!(matches!(
        frame.color(),
        image::ColorType::Rgb32F | image::ColorType::Rgba32F
    ));
    let rgb = frame.into_rgb32f();
    assert_eq!(rgb.dimensions(), (320, 192));
    let pixels = rgb.into_raw();
    assert!(pixels.iter().all(|v| v.is_finite() && *v >= 0.0));
    assert!(pixels.iter().any(|&v| v > 0.1), "expected a lit receiver");
    pixels
}

#[test]
#[ignore = "requires a deployed baseline executable and a Vulkan ray-tracing card"]
fn small_lamp_equal_time() {
    assert!(
        std::env::var_os("REZE_FILM_SHADER").is_none(),
        "unset shader override"
    );
    let exe =
        PathBuf::from(std::env::var_os("REZE_FILM_BASELINE").expect("set REZE_FILM_BASELINE"));
    assert!(
        exe.is_absolute() && exe.is_file(),
        "expected absolute path to baseline Reze"
    );
    eprintln!("baseline executable {}", exe.display());
    let scratch = Scratch::new();
    fixture(&scratch.0);
    let baseline = render(&scratch.0, "baseline", Some(&exe), true);
    let current = render(&scratch.0, "current", None, true);
    let reference = render(&scratch.0, "reference", None, false);
    for (name, frame) in [("baseline", baseline), ("current", current)] {
        let squared: f64 = frame
            .iter()
            .zip(&reference)
            .map(|(&x, &y)| (f64::from(x) - f64::from(y)).powi(2))
            .sum();
        let rmse = (squared / reference.len() as f64).sqrt();
        assert!(rmse.is_finite());
        println!("{name} linear RGB RMSE vs 4096 spp = {rmse:.9}");
    }
}
