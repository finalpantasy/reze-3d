use serde_json::json;
use std::{
    fs,
    io::{Cursor, Read},
    process::Command,
};
use zip::ZipArchive;

// Independent cube with split corners, as at a normal or texture seam.
const CUBE: [[usize; 3]; 12] = [
    [0, 2, 1],
    [0, 3, 2],
    [4, 5, 6],
    [4, 6, 7],
    [0, 1, 5],
    [0, 5, 4],
    [1, 2, 6],
    [1, 6, 5],
    [2, 3, 7],
    [2, 7, 6],
    [3, 0, 4],
    [3, 4, 7],
];

fn glb(faces: &[[usize; 3]]) -> Vec<u8> {
    let points: [[f32; 3]; 8] = [
        [0., 0., 0.],
        [1., 0., 0.],
        [1., 1., 0.],
        [0., 1., 0.],
        [0., 0., 1.],
        [1., 0., 1.],
        [1., 1., 1.],
        [0., 1., 1.],
    ];
    let mut bin: Vec<_> = faces
        .iter()
        .flatten()
        .flat_map(|&i| match i {
            0..=7 => points[i],
            _ => points[i - 8].map(|v| 0.25 + 0.5 * v),
        })
        .flat_map(f32::to_le_bytes)
        .collect();
    let offset = bin.len();
    for i in 0..(faces.len() * 3) as u32 {
        bin.extend(i.to_le_bytes());
    }
    let mut header=serde_json::to_vec(&json!({
        "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],
        "nodes":[{"children":[1],"translation":[1,2,3]},{"mesh":0,"scale":[-0.5,0.25,0.125]}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1}]}],
        "accessors":[{"bufferView":0,"componentType":5126,"type":"VEC3","min":[0,0,0],"max":[1,1,1],"count":faces.len()*3},
            {"bufferView":1,"componentType":5125,"type":"SCALAR","count":faces.len()*3}],
        "bufferViews":[{"buffer":0,"byteLength":offset},{"buffer":0,"byteOffset":offset,"byteLength":bin.len()-offset}],
        "buffers":[{"byteLength":bin.len()}]
    })).unwrap();
    while header.len() % 4 != 0 {
        header.push(b' ');
    }
    let mut bytes = b"glTF".to_vec();
    bytes.extend(2u32.to_le_bytes());
    bytes.extend(((28 + header.len() + bin.len()) as u32).to_le_bytes());
    for (kind, data) in [(b"JSON", header), (b"BIN\0", bin)] {
        bytes.extend((data.len() as u32).to_le_bytes());
        bytes.extend(kind);
        bytes.extend(data);
    }
    bytes
}

fn run(case: &str, faces: &[[usize; 3]]) -> Result<Vec<u8>, String> {
    let tmp = std::env::current_dir()
        .unwrap()
        .join(format!("test-{}-{case}", std::process::id()));
    fs::create_dir(&tmp).unwrap();
    let input = tmp.join("test.glb");
    let output = tmp.join("test.3mf");
    fs::write(&input, glb(faces)).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_print-3mf"))
        .arg(&input)
        .arg(&output)
        .output()
        .unwrap();
    let file = fs::read(&output).ok();
    fs::remove_file(input).unwrap();
    if file.is_some() {
        fs::remove_file(output).unwrap();
    }
    fs::remove_dir(tmp).unwrap();
    let err = String::from_utf8_lossy(&result.stderr).into_owned();
    assert_eq!(result.status.success(), file.is_some(), "{err}");
    file.ok_or(err)
}

#[test]
fn cube_round_trip() {
    let mut zip = ZipArchive::new(Cursor::new(run("cube", &CUBE).unwrap())).unwrap();
    let mut read = |name: &str| {
        let mut s = String::new();
        zip.by_name(name).unwrap().read_to_string(&mut s).unwrap();
        s
    };
    let types = read("[Content_Types].xml");
    assert!(roxmltree::Document::parse(&types)
        .unwrap()
        .descendants()
        .any(|n| n.attribute("Extension") == Some("model")
            && n.attribute("ContentType")
                == Some("application/vnd.ms-package.3dmanufacturing-3dmodel+xml")));
    let rels = read("_rels/.rels");
    let rels = roxmltree::Document::parse(&rels).unwrap();
    let target = rels
        .descendants()
        .find(|n| {
            n.attribute("Type")
                == Some("http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel")
        })
        .unwrap()
        .attribute("Target")
        .unwrap();
    let model = read(target.strip_prefix('/').unwrap());
    let doc = roxmltree::Document::parse(&model).unwrap();
    assert_eq!(doc.root_element().attribute("unit"), Some("millimeter"));
    assert_eq!(
        doc.root_element().tag_name().namespace(),
        Some("http://schemas.microsoft.com/3dmanufacturing/core/2015/02")
    );
    let object = doc
        .descendants()
        .find(|n| n.has_tag_name("object"))
        .unwrap();
    let item = doc.descendants().find(|n| n.has_tag_name("item")).unwrap();
    assert_eq!(
        item.attribute("objectid").unwrap(),
        object.attribute("id").unwrap()
    );
    let pts: Vec<_> = object
        .descendants()
        .filter(|n| n.has_tag_name("vertex"))
        .map(|n| {
            glam::DVec3::from(
                ["x", "y", "z"].map(|k| n.attribute(k).unwrap().parse::<f64>().unwrap()),
            )
        })
        .collect();
    assert_eq!(pts.len(), 8);
    assert_eq!(
        pts.iter()
            .copied()
            .reduce(glam::DVec3::min)
            .unwrap()
            .to_array(),
        [500., -3125., 2000.]
    );
    assert_eq!(
        pts.iter()
            .copied()
            .reduce(glam::DVec3::max)
            .unwrap()
            .to_array(),
        [1000., -3000., 2250.]
    );
    let mut volume = 0.;
    let mut count = 0;
    for t in object.descendants().filter(|n| n.has_tag_name("triangle")) {
        let [a, b, c] =
            ["v1", "v2", "v3"].map(|k| pts[t.attribute(k).unwrap().parse::<usize>().unwrap()]);
        volume += a.dot(b.cross(c));
        count += 1;
    }
    assert_eq!(count, 12);
    assert_eq!(volume / 6., 500. * 250. * 125.);
}

#[test]
fn reject_open() {
    assert!(run("open", &CUBE[1..])
        .unwrap_err()
        .contains("open boundary"));
}

#[test]
fn reject_nested_cavity() {
    let mut f = CUBE.to_vec();
    f.extend(CUBE.map(|[a, b, c]| [a + 8, c + 8, b + 8]));
    assert!(run("cavity", &f)
        .unwrap_err()
        .contains("Nested cavity shells are unsupported"));
}
#[test]
fn reject_flipped() {
    let mut f = CUBE;
    f[0].swap(0, 1);
    assert!(run("flipped", &f)
        .unwrap_err()
        .contains("inconsistent winding"));
}
#[test]
fn reject_inward() {
    let mut f = CUBE;
    for t in &mut f {
        t.swap(0, 1);
    }
    assert!(run("inward", &f).unwrap_err().contains("inward"));
}
#[test]
fn reject_non_manifold() {
    let mut f = CUBE.to_vec();
    f.push(f[0]);
    assert!(run("duplicate", &f).unwrap_err().contains("non-manifold"));
}
