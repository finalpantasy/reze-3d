//! Count the images the GLB contains, after the writer has removed duplicates.
use reze_io::{Material, Model};
use std::{io::Cursor, path::Path, process::Command};

fn build(name: &str, extra: &[&str]) -> Model {
    build_from("drawers.rz", include_str!("fixtures/worn_drawers.rz"), name, extra)
}

fn build_from(script: &str, source: &str, name: &str, extra: &[&str]) -> Model {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("shared_paint");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(script), source).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_reze"))
        .current_dir(&dir)
        .args(["make", script, "--cache", "cache", "-o", name])
        .args(extra)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    println!("{name} {} draws, paint {}", report["render"]["draw_calls"], report["paint"]);
    let model = reze_io::load(&dir.join(name), Default::default()).unwrap();
    assert!(model.warnings.is_empty(), "{:?}", model.warnings);
    model
}

struct Picture {
    edge: usize,
    rgb: Vec<u8>,
}

fn pictures(m: &Model) -> Vec<Picture> {
    m.images
        .iter()
        .map(|image| {
            let mut reader = png::Decoder::new(Cursor::new(&image.data)).read_info().unwrap();
            let mut rgb = vec![0; reader.output_buffer_size().unwrap()];
            let info = reader.next_frame(&mut rgb).unwrap();
            assert_eq!(info.width, info.height);
            assert_eq!(info.color_type, png::ColorType::Rgb);
            Picture {
                edge: info.width as usize,
                rgb,
            }
        })
        .collect()
}

fn ids(m: &Material) -> [usize; 3] {
    [
        m.base_texture.unwrap(),
        m.normal_texture.unwrap(),
        m.metal_rough_texture.unwrap(),
    ]
}

#[test]
fn shared_paint_halves_resident_pixels_and_keeps_individual_wear() {
    let (a, b) = (build("before.glb", &[]), build("after.glb", &["--share-paint"]));
    let (old, new) = (pictures(&a), pictures(&b));
    let pixels = |pics: &[Picture]| pics.iter().map(|p| p.edge.pow(2)).sum::<usize>();
    println!(
        "{} images / {} pixels to {} images / {} pixels",
        old.len(),
        pixels(&old),
        new.len(),
        pixels(&new)
    );
    assert!(pixels(&new) > 0 && pixels(&new) * 2 <= pixels(&old));
    assert_eq!(a.meshes.len(), b.meshes.len());
    let draws = |m: &Model| m.nodes.iter().filter(|n| n.mesh.is_some()).count();
    assert_eq!(draws(&a), draws(&b));
    let mut checked = 0;
    for (x, y) in a.meshes.iter().zip(&b.meshes) {
        assert_eq!(x.name, y.name);
        assert_eq!(x.prims.len(), y.prims.len());
        for (p, q) in x.prims.iter().zip(&y.prims) {
            assert_eq!(p.positions, q.positions);
            assert_eq!(p.normals, q.normals);
            assert_eq!(p.tangents, q.tangents);
            assert_eq!(p.indices, q.indices);
            let m = &a.materials[p.material.unwrap()];
            if m.base_texture.is_none() {
                continue;
            }
            let n = &b.materials[q.material.unwrap()];
            for (role, (i, j)) in ids(m).into_iter().zip(ids(n)).enumerate() {
                let (from, to) = (&old[i], &new[j]);
                for tri in p.indices.chunks_exact(3) {
                    let delta =
                        |v: u32, k: usize| q.uvs[v as usize][k] * to.edge as f32 - p.uvs[v as usize][k] * from.edge as f32;
                    let [mut i, mut j] = [0usize; 2];
                    for k in [1, 0] {
                        let offset = delta(tri[0], k).round();
                        for &v in tri {
                            assert!((delta(v, k) - offset).abs() < 0.001);
                        }
                        let mean = tri.iter().map(|&v| p.uvs[v as usize][k]).sum::<f32>() / 3.0;
                        let orig = (mean * from.edge as f32).floor() as i32;
                        i = i * from.edge + orig as usize;
                        j = j * to.edge + (orig + offset as i32) as usize;
                    }
                    for ch in 0..3 {
                        let tol = if role == 0 || (role == 2 && ch == 2) { 0 } else { 1 };
                        assert!(from.rgb[3 * i + ch].abs_diff(to.rgb[3 * j + ch]) <= tol);
                    }
                    checked += 1;
                }
            }
        }
    }
    assert!(checked > 0);
    println!("{checked} triangle/map samples matched");
}

#[test]
fn worn_lacquer_shares_its_maps_as_worn_paint_does() {
    let source = include_str!("fixtures/worn_drawers.rz").replace("paint(\"#287875\"", "lacquer(\"#287875\"");
    assert!(source.contains("lacquer("));
    let build = |name: &str, extra: &[&str]| build_from("lacquered.rz", &source, name, extra);
    let (old, new) = (pictures(&build("lacquer_before.glb", &[])), pictures(&build("lacquer_after.glb", &["--share-paint"])));
    let edges = |pics: &[Picture]| pics.iter().map(|p| p.edge).collect::<Vec<_>>();
    // enamel needs 40 pictures here and three of 1320 when shared; six of the level lacquer are alike from the start
    assert_eq!(edges(&old), [512; 34]);
    assert_eq!(edges(&new), [1296; 3]);
}
