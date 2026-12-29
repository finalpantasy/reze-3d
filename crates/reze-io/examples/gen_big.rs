//! Writes one wavy grid as .glb, .obj, .stl and .ply: `gen_big OUT_DIR TRIANGLES`.

use std::{fs::File, io::{BufWriter, Write}, path::PathBuf};

use reze_io::{Mesh, Model, Prim};

fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (dir, wanted) = (PathBuf::from(&args[0]), args[1].parse::<usize>().expect("triangle count"));
    std::fs::create_dir_all(&dir)?;
    let side = ((wanted / 2) as f64).sqrt().round() as u32;
    let mut p = Prim::default();
    for j in 0..=side {
        for i in 0..=side {
            let (x, z) = (i as f32 / side as f32 * 10.0, j as f32 / side as f32 * 10.0);
            p.positions.push([x, (x * 2.0).sin() * (z * 2.0).cos() * 0.3, z]);
            let n = glam::Vec3::new(-0.6 * (x * 2.0).cos() * (z * 2.0).cos(), 1.0, 0.6 * (x * 2.0).sin() * (z * 2.0).sin()).normalize();
            p.normals.push(n.to_array());
            p.uvs.push([x / 10.0, z / 10.0]);
        }
    }
    for j in 0..side {
        for i in 0..side {
            let a = j * (side + 1) + i;
            let (b, c, d) = (a + side + 1, a + side + 2, a + 1);
            p.indices.extend([a, b, c, a, c, d]);
        }
    }
    let tag = format!("{}k", p.indices.len() / 3000);
    let open = |ext: &str| File::create(dir.join(format!("grid_{tag}.{ext}"))).map(|f| BufWriter::with_capacity(1 << 20, f));

    let mut obj = open("obj")?;
    for v in &p.positions {
        writeln!(obj, "v {} {} {}", v[0], v[1], v[2])?;
    }
    for t in &p.uvs {
        writeln!(obj, "vt {} {}", t[0], 1.0 - t[1])?;
    }
    for n in &p.normals {
        writeln!(obj, "vn {} {} {}", n[0], n[1], n[2])?;
    }
    for t in p.indices.chunks(3) {
        let [a, b, c] = [t[0] + 1, t[1] + 1, t[2] + 1];
        writeln!(obj, "f {a}/{a}/{a} {b}/{b}/{b} {c}/{c}/{c}")?;
    }
    obj.flush()?;

    let mut stl = open("stl")?;
    stl.write_all(&[0; 80])?;
    stl.write_all(&((p.indices.len() / 3) as u32).to_le_bytes())?;
    for t in p.indices.chunks(3) {
        stl.write_all(&[0; 12])?;
        for &i in t {
            // millimeters, Z up: what an STL means here
            let v = p.positions[i as usize];
            for c in [v[0] * 1000.0, -v[2] * 1000.0, v[1] * 1000.0] {
                stl.write_all(&c.to_le_bytes())?;
            }
        }
        stl.write_all(&[0; 2])?;
    }
    stl.flush()?;

    let mut ply = open("ply")?;
    write!(ply, "ply\nformat binary_little_endian 1.0\nelement vertex {}\nproperty float x\nproperty float y\nproperty float z\nproperty float nx\nproperty float ny\nproperty float nz\nproperty float s\nproperty float t\nelement face {}\nproperty list uchar uint vertex_indices\nend_header\n", p.positions.len(), p.indices.len() / 3)?;
    for i in 0..p.positions.len() {
        for c in p.positions[i].iter().chain(&p.normals[i]).chain(&[p.uvs[i][0], 1.0 - p.uvs[i][1]]) {
            ply.write_all(&c.to_le_bytes())?;
        }
    }
    for t in p.indices.chunks(3) {
        ply.write_all(&[3])?;
        for i in t {
            ply.write_all(&i.to_le_bytes())?;
        }
    }
    ply.flush()?;

    let model = Model { meshes: vec![Mesh { name: "grid".into(), prims: vec![p] }], ..Default::default() };
    reze_io::write_glb(&model, &dir.join(format!("grid_{tag}.glb"))).map_err(std::io::Error::other)?;
    Ok(())
}
