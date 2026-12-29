//! Paired CLI build timings. See docs/prop-race.md. No Blender scripts or add-ons.
use reze_io::{load, Model};
use serde_json::{json, Value};
use std::{env, fs, path::Path, process::Command, time::Instant};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const STAGES: [&str; 4] = ["cold", "repeat", "bolt", "color"];
const BASE: Finish = (0x576575, 0.47, 0.8);
const HARDWARE: Finish = (0xb0b6bd, 0.32, 1.);
type Finish = (u32, f64, f64);

fn pedestal(blue: bool) -> Finish {
    (if blue { 0x276392 } else { 0xd66522 }, 0.38, 0.1)
}

fn linear(hex: u32) -> [f64; 3] {
    [16, 8, 0].map(|bit| {
        let x = ((hex >> bit) & 255) as f64 / 255.;
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    })
}

fn finish(cmd: &mut Command, object: &str, name: &str, (color, rough, metal): Finish) {
    let [r, g, b] = linear(color);
    cmd.args(["material", object, name])
        .arg(json!({"Base Color":[r,g,b,1], "Roughness":rough, "Metallic":metal}).to_string());
}

// Blender's native primitives use Z up, centers, and meters. The GLB uses Y up.
fn blender(cmd: &mut Command, moved: bool, blue: bool, out: &str) {
    cmd.args(["import", "pad.glb"]);
    for (name, size, h, radius, segments, mat) in [
        ("Base", [0.300, 0.180, 0.018], 0.009, 0.003, 3, BASE),
        (
            "Pedestal",
            [0.190, 0.148, 0.045],
            0.0405,
            0.006,
            4,
            pedestal(blue),
        ),
    ] {
        cmd.args(["add", "rounded_box", name]).arg(
            json!({
                "location":[0,0,h], "shape":{"size":size,"radius":radius,"segments":segments}
            })
            .to_string(),
        );
        finish(cmd, name, name, mat);
    }
    let x = if moved { 0.125 } else { 0.123 };
    for (name, radius, depth, h, segments) in [
        ("Washer", 0.016, 0.003, 0.0195, 32),
        ("Head", 0.011, 0.010, 0.026, 6),
    ] {
        cmd.args(["add", "cylinder", name]).arg(
            json!({
                "shape":{"radius1":radius,"radius2":radius,"depth":depth,"segments":segments},
                "location":[-0.123,0.060,h], "rotation_euler":[0,0,std::f64::consts::FRAC_PI_2]
            })
            .to_string(),
        );
        finish(cmd, name, "Hardware", HARDWARE);
        cmd.args(["copies", name]).arg(
            json!([
                {"name":format!("{name}2"),"location":[-0.123,-0.060,h]},
                {"name":format!("{name}3"),"location":[0.123,0.060,h]},
                {"name":format!("{name}4"),"location":[x,-0.060,h]}
            ])
            .to_string(),
        );
    }
    cmd.args(["validate", "export", out]);
}

// Verify exported geometry, not command counts. Compare each material in linear RGB.
// The textured pad must retain all three original PNGs with their correct bindings.
fn inspect(path: &Path, pad: &Model, moved: bool, blue: bool) -> Result<Value> {
    let model = load(path, Default::default())?;
    let world = model.world();
    let mut draws = 0;
    let mut groups: [Vec<[f64; 3]>; 4] = Default::default();
    let paints = [BASE, pedestal(blue), HARDWARE];
    for (node, matrix) in model.nodes.iter().zip(world) {
        let Some(mesh) = node.mesh else { continue };
        for prim in &model.meshes[mesh].prims {
            draws += 1;
            let mat = &model.materials[prim.material.ok_or("unpainted mesh")?];
            let group = if mat.base_texture.is_some() {
                let maps = |m: &reze_io::Material| {
                    [
                        m.base_texture,
                        m.normal_texture,
                        m.metal_rough_texture,
                        m.occlusion_texture,
                    ]
                };
                for (src, dst) in maps(&pad.materials[0]).into_iter().zip(maps(mat)) {
                    if pad.images[src.ok_or("missing input map")?].data
                        != model.images[dst.ok_or("dropped map")?].data
                    {
                        return Err("texture contents or bindings changed".into());
                    }
                }
                if prim.uvs.is_empty()
                    || mat.base_color != [1.; 4]
                    || mat.roughness != 1.
                    || mat.metallic != 1.
                {
                    return Err("changed pad shading".into());
                }
                3
            } else {
                paints
                    .iter()
                    .position(|&(rgb, r, m)| {
                        (mat.roughness as f64 - r).abs() < 1e-5
                            && (mat.metallic as f64 - m).abs() < 1e-5
                            && linear(rgb)
                                .into_iter()
                                .zip(mat.base_color)
                                .all(|(a, b)| (a - b as f64).abs() < 1e-5)
                    })
                    .ok_or_else(|| format!("unexpected PBR finish: {mat:?}"))?
            };
            for p in &prim.positions {
                let v = matrix.transform_point3(p.map(f64::from).into()) * 1000.;
                groups[group].push(v.to_array());
            }
        }
    }
    if model.images.len() != 3 || model.materials.len() != 4 {
        return Err("expected four finishes and three images".into());
    }
    let bounds = |label: &str, points: &[[f64; 3]], lo: [f64; 3], hi: [f64; 3]| -> Result<()> {
        for i in 0..3 {
            let min = points.iter().map(|v| v[i]).fold(f64::INFINITY, f64::min);
            let max = points
                .iter()
                .map(|v| v[i])
                .fold(f64::NEG_INFINITY, f64::max);
            if (min - lo[i]).abs() > 0.01 || (max - hi[i]).abs() > 0.01 {
                return Err(format!(
                    "{label} axis {i}: got {min}..{max} mm, expected {}..{}",
                    lo[i], hi[i]
                )
                .into());
            }
        }
        Ok(())
    };
    bounds("base", &groups[0], [-150., 0., -90.], [150., 18., 90.])?;
    bounds("pedestal", &groups[1], [-95., 18., -74.], [95., 63., 74.])?;
    bounds("pad", &groups[3], [-88., 63., -67.], [88., 77., 67.])?;
    for sx in [-1., 1.] {
        for sz in [-1., 1.] {
            let x = if moved && sx > 0. && sz > 0. {
                125.
            } else {
                123. * sx
            };
            let z = 60. * sz;
            let bolt: Vec<_> = groups[2]
                .iter()
                .copied()
                .filter(|v| v[0] * sx > 0. && v[2] * sz > 0.)
                .collect();
            bounds(
                "fastener",
                &bolt,
                [x - 16., 18., z - 16.],
                [x + 16., 31., z + 16.],
            )?;
            let top: Vec<_> = bolt.into_iter().filter(|v| v[1] > 30.).collect();
            let d = 11. * 3f64.sqrt() * 0.5;
            bounds("head", &top, [x - 11., 31., z - d], [x + 11., 31., z + d])?;
        }
    }
    Ok(
        json!({"draws":draws,"triangles":model.triangles(),"bytes":path.metadata()?.len(),
              "maps":3,"mm":[300,77,180],"shift_mm":if moved {2} else {0},"color":pedestal(blue).0}),
    )
}

fn time(dir: &Path, label: &str, cmd: &mut Command) -> Result<f64> {
    cmd.current_dir(dir);
    fs::write(dir.join(format!("{label}.cmd.txt")), format!("{cmd:?}\n"))?;
    let start = Instant::now();
    let output = cmd.output()?;
    let ms = start.elapsed().as_secs_f64() * 1000.;
    fs::write(dir.join(format!("{label}.stdout")), &output.stdout)?;
    fs::write(dir.join(format!("{label}.stderr")), &output.stderr)?;
    if !output.status.success() {
        return Err(format!(
            "{label}: {} (see {label}.stderr and .stdout)",
            output.status
        )
        .into());
    }
    Ok(ms)
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [reze, blender_cli, folder] = args.as_slice() else {
        return Err("usage: prop_race REZE BLENDERCLI NEW_DIR (absolute programs)".into());
    };
    let dir = Path::new(folder);
    fs::create_dir(dir)?;
    fs::write(dir.join("pad.rz"), include_str!("../bench/pad.rz"))?;
    let setup = time(
        dir,
        "setup",
        Command::new(reze).args(["make", "pad.rz", "-o", "pad.glb", "--cache", "setup"]),
    )?;
    let pad = load(&dir.join("pad.glb"), Default::default())?;
    if pad.images.len() != 3
        || pad.images.iter().any(|img| {
            img.mime != "image/png" || img.data.get(16..24) != Some(&[0, 0, 2, 0, 0, 0, 2, 0])
        })
    {
        return Err("fixture must contain three 512 x 512 PNGs".into());
    }
    println!("Shared pad setup (excluded) {setup:.2} ms");
    let mut samples = Vec::new();
    let mut times = [[[0.; 3]; 4]; 2];
    for run in 0..3 {
        for (stage, name) in STAGES.iter().enumerate() {
            let moved = stage >= 2;
            let blue = stage == 3;
            for tool in [run % 2, 1 - run % 2] {
                let program = ["reze", "blender"][tool];
                let label = format!("{program}-{}-{name}", run + 1);
                let file = format!("{label}.glb");
                let mut cmd = Command::new([reze, blender_cli][tool]);
                if tool == 0 {
                    if stage != 1 {
                        let mut script = include_str!("../bench/foot.rz").to_owned();
                        if moved {
                            script = script.replace("shift = 0mm", "shift = 2mm");
                        }
                        if blue {
                            script = script.replace("#d66522", "#276392");
                        }
                        fs::write(dir.join("foot.rz"), script)?;
                    }
                    cmd.args([
                        "make",
                        "foot.rz",
                        "-o",
                        &file,
                        "--cache",
                        &format!("cache-{run}"),
                    ]);
                } else {
                    blender(&mut cmd, moved, blue, &file);
                }
                let ms = time(dir, &label, &mut cmd)?;
                times[tool][stage][run] = ms;
                let checked = inspect(&dir.join(file), &pad, moved, blue)
                    .map_err(|e| format!("{label}: {e}"))?;
                let row =
                    json!({"tool":program,"run":run+1,"stage":name,"ms":ms,"verified":checked});
                println!("{row}");
                samples.push(row);
            }
        }
    }
    let mut result = json!({"setup_ms":setup,"samples":samples});
    for (tool, name) in ["reze", "blender"].iter().enumerate() {
        for (stage, label) in STAGES.iter().enumerate() {
            times[tool][stage].sort_by(f64::total_cmp);
            result["median_ms"][name][label] = json!(times[tool][stage][1]);
        }
    }
    fs::write(dir.join("results.json"), format!("{result:#}\n"))?;
    println!("Median of three, milliseconds: {}", result["median_ms"]);
    Ok(())
}
