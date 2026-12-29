//! Writes a test file with many triangles: `heavy OUT.glb MILLIONS [COPIES]`. All shapes differ unless COPIES is given.

use std::io::Write;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (Some(out), Some(millions)) = (a.get(1), a.get(2).and_then(|v| v.parse::<f64>().ok())) else {
        eprintln!("heavy OUT.glb MILLIONS [COPIES]");
        std::process::exit(2);
    };
    let copies: usize = a.get(3).and_then(|v| v.parse().ok()).unwrap_or(1).max(1);
    let balls = 20usize;
    let n = ((millions * 1e6 / balls as f64 / copies as f64 / 2.0).sqrt() as usize).max(4);
    let (mut bin, mut views, mut acc, mut meshes, mut nodes) = (Vec::new(), vec![], vec![], vec![], vec![]);
    for b in 0..balls {
        let place = |i: usize, j: usize| {
            let (u, v) = (i as f32 / n as f32 * std::f32::consts::TAU, j as f32 / n as f32 * std::f32::consts::PI);
            let k = 3.0 + b as f32;
            let r = 1.0 + 0.06 * (u * k).sin() * (v * k * 1.5).sin() + 0.01 * (u * 40.0).sin() * (v * 60.0).cos();
            [r * v.sin() * u.cos(), r * v.cos(), r * v.sin() * u.sin()]
        };
        let (from, count) = (bin.len(), (n + 1) * (n + 1));
        for j in 0..=n {
            for i in 0..=n {
                place(i, j).iter().for_each(|c| bin.extend(c.to_le_bytes()));
            }
        }
        for j in 0..=n {
            for i in 0..=n {
                place(i, j).iter().for_each(|c| bin.extend(c.to_le_bytes()));
            }
        }
        for j in 0..n {
            for i in 0..n {
                let p = (j * (n + 1) + i) as u32;
                let q = p + n as u32 + 1;
                [p, p + 1, q, p + 1, q + 1, q].iter().for_each(|c| bin.extend(c.to_le_bytes()));
            }
        }
        let len = count * 12;
        let v = views.len();
        views.push(format!(r#"{{"buffer":0,"byteOffset":{from},"byteLength":{len}}}"#));
        views.push(format!(r#"{{"buffer":0,"byteOffset":{},"byteLength":{len}}}"#, from + len));
        views.push(format!(r#"{{"buffer":0,"byteOffset":{},"byteLength":{}}}"#, from + 2 * len, n * n * 24));
        acc.push(format!(r#"{{"bufferView":{v},"componentType":5126,"count":{count},"type":"VEC3","min":[-1.1,-1.1,-1.1],"max":[1.1,1.1,1.1]}}"#));
        acc.push(format!(r#"{{"bufferView":{},"componentType":5126,"count":{count},"type":"VEC3"}}"#, v + 1));
        acc.push(format!(r#"{{"bufferView":{},"componentType":5125,"count":{},"type":"SCALAR"}}"#, v + 2, n * n * 6));
        meshes.push(format!(r#"{{"primitives":[{{"attributes":{{"POSITION":{v},"NORMAL":{}}},"indices":{},"material":{}}}]}}"#, v + 1, v + 2, b % 4));
        for c in 0..copies {
            nodes.push(format!(r#"{{"name":"ball {b}","mesh":{b},"translation":[{},1,{}]}}"#, (b % 5) as f32 * 2.4, (b / 5) as f32 * 2.4 + c as f32 * 9.6));
        }
    }
    let mats = [("0.7,0.05,0.04", 0, 0.3), ("0.8,0.8,0.82", 1, 0.2), ("0.05,0.2,0.5", 0, 0.5), ("0.9,0.6,0.2", 1, 0.35)]
        .map(|(c, m, r)| format!(r#"{{"pbrMetallicRoughness":{{"baseColorFactor":[{c},1],"metallicFactor":{m},"roughnessFactor":{r}}}}}"#));
    let ids: Vec<String> = (0..nodes.len()).map(|i| i.to_string()).collect();
    let mut json = format!(
        r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[{}]}}],"nodes":[{}],"meshes":[{}],"materials":[{}],"accessors":[{}],"bufferViews":[{}],"buffers":[{{"byteLength":{}}}]}}"#,
        ids.join(","), nodes.join(","), meshes.join(","), mats.join(","), acc.join(","), views.join(","), bin.len()
    );
    while json.len() % 4 != 0 {
        json.push(' ');
    }
    let mut f = std::io::BufWriter::new(std::fs::File::create(out).expect("a place to write"));
    let mut put = |b: &[u8]| f.write_all(b).expect("room to write");
    put(b"glTF\x02\0\0\0");
    put(&((28 + json.len() + bin.len()) as u32).to_le_bytes());
    put(&(json.len() as u32).to_le_bytes());
    put(b"JSON");
    put(json.as_bytes());
    put(&(bin.len() as u32).to_le_bytes());
    put(b"BIN\0");
    put(&bin);
    println!("{} triangles, {} of them different", balls * n * n * 2 * copies, balls * n * n * 2);
}
