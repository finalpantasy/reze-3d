//! Print welds can join open seams without rounding every other corner.
use reze_io::{convert, write_glb, Mesh, Model, Node, Prim};
use std::{fs, io::Read, path::Path};

fn tetra([x, y, z]: [f32; 3]) -> Prim {
    Prim {
        positions: vec![[0.; 3], [x, 0., 0.], [0., y, 0.], [0., 0., z]],
        indices: vec![0, 2, 1, 0, 1, 3, 0, 3, 2, 1, 2, 3],
        ..Default::default()
    }
}

fn with_part(name: &str, prim: Prim, x: f64, check: impl FnOnce(&Path)) {
    let dir = std::env::temp_dir().join(format!("print-precision-{name}-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("part.glb");
    let model = Model {
        meshes: vec![Mesh {
            prims: vec![prim],
            ..Default::default()
        }],
        nodes: vec![Node {
            name: name.into(),
            mesh: Some(0),
            translation: [x, 0., 0.],
            ..Default::default()
        }],
        ..Default::default()
    };
    write_glb(&model, &source).unwrap();
    check(&source);
    fs::remove_dir_all(dir).unwrap();
}

fn print(src: &Path, ext: &str) -> Vec<[f64; 3]> {
    print_faces(src, ext, 4)
}

fn print_faces(src: &Path, ext: &str, faces: usize) -> Vec<[f64; 3]> {
    let output = src.with_extension(ext);
    let info = convert(src, &output, Default::default()).unwrap();
    assert!(
        !info.warnings.iter().any(|w| w.contains("not closed")),
        "{:?}",
        info.warnings
    );
    if ext == "3mf" {
        let mut zip = zip::ZipArchive::new(fs::File::open(output).unwrap()).unwrap();
        let mut xml = String::new();
        zip.by_name("3D/3dmodel.model")
            .unwrap()
            .read_to_string(&mut xml)
            .unwrap();
        assert_eq!(xml.matches("<triangle ").count(), faces);
        return xml
            .lines()
            .filter(|l| l.starts_with("<vertex "))
            .map(|l| {
                let fields: Vec<_> = l.split('"').collect();
                [1, 3, 5].map(|k| fields[k].parse().unwrap())
            })
            .collect();
    }
    let data = fs::read(output).unwrap();
    assert_eq!(data.len(), 84 + faces * 50);
    let mut points = Vec::new();
    for f in data[84..].chunks_exact(50) {
        let vector = |start: usize| {
            glam::DVec3::from_array(
                [start, start + 4, start + 8]
                    .map(|i| f32::from_le_bytes(f[i..i + 4].try_into().unwrap()) as f64),
            )
        };
        let [n, a, b, c] = [0, 12, 24, 36].map(vector);
        let expected = (b - a).cross(c - a).normalize();
        assert!(
            expected.distance(n) < 1e-6,
            "normal {n:?} disagrees with {expected:?}"
        );
        for p in [a, b, c] {
            if !points.contains(&p.to_array()) {
                points.push(p.to_array());
            }
        }
    }
    points
}

#[test]
fn print_does_not_snap_precise_corners_to_the_seam_grid() {
    let size = [0.013237653, 0.012345682, 0.034564786];
    with_part("precise", tetra(size), 0., |src| {
        for ext in ["3mf", "stl"] {
            let points = print(src, ext);
            let [x, y, z] = size.map(|v| {
                let mm = f64::from(v) * 1000.;
                if ext == "stl" {
                    mm as f32 as f64
                } else {
                    mm
                }
            });
            for v in [[x, 0., 0.], [0., 0., y], [0., -z, 0.]] {
                assert!(points.contains(&v), "{ext} lacks {v:?} in {points:?}");
            }
        }
    });
}

#[test]
fn thin_and_tiny_closed_parts_keep_all_four_faces() {
    for (name, size) in [("thin", [0.002, 0.003, 4e-8]), ("tiny", [4e-8; 3])] {
        with_part(name, tetra(size), 0., |src| {
            for ext in ["stl", "3mf"] {
                let points = print(src, ext);
                assert_eq!(points.len(), 4);
                assert!(
                    points.iter().any(|p| (p[1] + 4e-5).abs() < 1e-10),
                    "{points:?}"
                );
            }
        });
    }
}

#[test]
fn a_gap_across_split_face_corners_still_welds() {
    let mut p = tetra([0.003; 3]);
    p.positions = p.indices.iter().map(|&i| p.positions[i as usize]).collect();
    p.indices = (0..12).collect();
    p.positions[3][0] = 2e-8;
    // A separate closed detail in the same mesh must survive the seam weld.
    let offset = p.positions.len() as u32;
    let small = tetra([4e-8; 3]);
    p.positions.extend(
        small
            .positions
            .into_iter()
            .map(|[x, y, z]| [x + 0.01, y, z]),
    );
    p.indices
        .extend(small.indices.into_iter().map(|i| i + offset));
    with_part("split", p, 0., |src| {
        for ext in ["stl", "3mf"] {
            assert_eq!(print_faces(src, ext, 8).len(), 8);
        }
    });
}

#[test]
fn stl_normals_follow_the_written_vertices() {
    with_part("offset", tetra([0.001233; 3]), 2000., |src| {
        assert_eq!(print(src, "stl").len(), 4);
    });
}

#[test]
fn stl_refuses_to_collapse_a_distant_part_before_overwriting() {
    with_part("far", tetra([0.001, 0.002, 0.004]), 100_000., |src| {
        let path = src.with_extension("stl");
        fs::write(&path, b"previous").unwrap();
        let error = convert(src, &path, Default::default()).unwrap_err();
        assert!(error.contains("STL") && error.contains("far"), "{error}");
        assert_eq!(fs::read(path).unwrap(), b"previous");
        let points = print(src, "3mf");
        assert!(points.iter().any(|p| (p[0] - 100_000_001.).abs() < 1e-6));
    });
}

#[test]
fn print_still_refuses_oversized_world_positions() {
    with_part("huge", tetra([0.001; 3]), 1e9, |src| {
        for ext in ["stl", "3mf"] {
            let target = src.with_extension(ext);
            fs::write(&target, b"previous").unwrap();
            let error = convert(src, &target, Default::default()).unwrap_err();
            assert!(error.contains("too large"), "{error}");
            assert_eq!(fs::read(target).unwrap(), b"previous");
        }
    });
}

#[test]
fn a_face_can_reverse_in_stl_without_losing_an_edge() {
    // At 1,000,000 mm, X rounds to steps of 0.0625 mm. These two points
    // straddle the same diagonal before and after rounding in opposite order.
    let mut p = tetra([0.001; 3]);
    p.positions[1] = [0.000093, 0.00006, 0.];
    p.positions[2] = [0.00016, 0.00011, 0.];
    with_part("flip", p, 1000., |src| {
        let target = src.with_extension("stl");
        let error = convert(src, &target, Default::default()).unwrap_err();
        assert!(error.contains("STL") && error.contains("flip"), "{error}");
        assert!(!target.exists());
        assert_eq!(print(src, "3mf").len(), 4);
    });
}
