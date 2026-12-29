//! Measures a UV layout on an OBJ file, ours or another tool's, with one yardstick.
//! `uvbench merge IN.obj OUT.obj` | `uvbench ours IN.obj` | `uvbench eval IN.obj`

use std::collections::HashMap;
use std::io::Write;

struct Obj {
    v: Vec<[f32; 3]>,
    vt: Vec<[f32; 2]>,
    /// (position, uv) per corner, three corners per triangle
    f: Vec<[(u32, u32); 3]>,
}

fn read(path: &str) -> Obj {
    let text = std::fs::read_to_string(path).unwrap();
    let mut o = Obj { v: vec![], vt: vec![], f: vec![] };
    for l in text.lines() {
        let mut it = l.split_ascii_whitespace();
        match it.next() {
            Some("v") => o.v.push(std::array::from_fn(|_| it.next().unwrap().parse().unwrap())),
            Some("vt") => o.vt.push(std::array::from_fn(|_| it.next().unwrap().parse().unwrap())),
            Some("f") => {
                let c: Vec<(u32, u32)> = it
                    .map(|s| {
                        let mut p = s.split('/');
                        let v: u32 = p.next().unwrap().parse().unwrap();
                        let t: u32 = p.next().and_then(|x| x.parse().ok()).unwrap_or(1);
                        (v - 1, t - 1)
                    })
                    .collect();
                for k in 1..c.len() - 1 {
                    o.f.push([c[0], c[k], c[k + 1]]);
                }
            }
            _ => {}
        }
    }
    o
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f64; 3] {
    std::array::from_fn(|i| (a[i] - b[i]) as f64)
}
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// islands, coverage, mean angle stretch, mean area stretch, overlapped share
fn eval(v: &[[f32; 3]], uv: &[[f32; 2]], f: &[[(u32, u32); 3]]) {
    let mut parent: Vec<u32> = (0..f.len() as u32).collect();
    fn root(p: &mut [u32], mut x: u32) -> u32 {
        while p[x as usize] != x {
            p[x as usize] = p[p[x as usize] as usize];
            x = p[x as usize];
        }
        x
    }
    let key = |c: (u32, u32)| {
        let p = v[c.0 as usize];
        let t = uv[c.1 as usize];
        (p.map(f32::to_bits), t.map(|x| (x * 1e6).round() as i64))
    };
    let mut edges = HashMap::new();
    for (i, t) in f.iter().enumerate() {
        for k in 0..3 {
            let (a, b) = (key(t[k]), key(t[(k + 1) % 3]));
            let e = if a < b { (a, b) } else { (b, a) };
            if let Some(&j) = edges.get(&e) {
                let (x, y) = (root(&mut parent, i as u32), root(&mut parent, j));
                parent[x as usize] = y;
            } else {
                edges.insert(e, i as u32);
            }
        }
    }
    let islands = (0..f.len() as u32).filter(|&i| root(&mut parent, i) == i).count();
    let mut area3 = 0.0;
    let mut area2 = 0.0;
    let tris: Vec<(f64, [f64; 4])> = f
        .iter()
        .map(|t| {
            let e1 = sub(v[t[1].0 as usize], v[t[0].0 as usize]);
            let e2 = sub(v[t[2].0 as usize], v[t[0].0 as usize]);
            let x1 = dot(e1, e1).sqrt();
            let x2 = dot(e1, e2) / x1.max(1e-30);
            let y2 = (dot(e2, e2) - x2 * x2).max(0.0).sqrt();
            let q = t.map(|c| uv[c.1 as usize].map(f64::from));
            let (u1, u2) = ([q[1][0] - q[0][0], q[1][1] - q[0][1]], [q[2][0] - q[0][0], q[2][1] - q[0][1]]);
            let a3 = 0.5 * x1 * y2;
            area3 += a3;
            area2 += 0.5 * (u1[0] * u2[1] - u1[1] * u2[0]).abs();
            // Jacobian from the flat triangle to the map
            let j = [u1[0] / x1, (u2[0] - u1[0] * x2 / x1) / y2, u1[1] / x1, (u2[1] - u1[1] * x2 / x1) / y2];
            (a3, j)
        })
        .collect();
    let k = (area2 / area3).sqrt();
    let (mut angle, mut areas, mut w, mut bad) = (0.0, 0.0, 0.0, 0.0);
    for (a, j) in &tris {
        if !j.iter().all(|x| x.is_finite()) || *a <= 1e-10 {
            continue;
        }
        let [a11, a12, a21, a22] = *j;
        let s = a11 * a11 + a12 * a12 + a21 * a21 + a22 * a22;
        let d = (a11 * a22 - a12 * a21).abs();
        let r = (s * s - 4.0 * d * d).max(0.0).sqrt();
        let (hi, lo) = (((s + r) / 2.0).sqrt() / k, ((s - r).max(0.0) / 2.0).sqrt() / k);
        if lo < 1e-3 || hi > 1e3 {
            bad += a;
            continue;
        }
        angle += a * hi / lo;
        areas += a * (hi * lo).max(1.0 / (hi * lo));
        w += a;
    }
    // overlap: texel centres claimed by two triangles
    let n = 2048usize;
    let mut g = vec![0u8; n * n];
    for t in f {
        let q = t.map(|c| uv[c.1 as usize].map(|x| f64::from(x) * n as f64));
        let e = |a: [f64; 2], b: [f64; 2], p: [f64; 2]| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
        let s = e(q[0], q[1], q[2]).signum();
        let lo = [q[0][0].min(q[1][0]).min(q[2][0]), q[0][1].min(q[1][1]).min(q[2][1])];
        let hi = [q[0][0].max(q[1][0]).max(q[2][0]), q[0][1].max(q[1][1]).max(q[2][1])];
        for y in (lo[1].max(0.0) as usize)..(hi[1].ceil().max(0.0) as usize).min(n) {
            for x in (lo[0].max(0.0) as usize)..(hi[0].ceil().max(0.0) as usize).min(n) {
                let p = [x as f64 + 0.5, y as f64 + 0.5];
                if (0..3).all(|i| s * e(q[i], q[(i + 1) % 3], p) > 1e-6) {
                    g[y * n + x] = g[y * n + x].saturating_add(1);
                }
            }
        }
    }
    let used = g.iter().filter(|&&c| c > 0).count();
    let twice = g.iter().filter(|&&c| c > 1).count();
    println!(
        "tris {} islands {islands} used {:.1}% overlap {:.2}% anglestretch {:.3} areastretch {:.3} collapsed {:.2}%",
        f.len(),
        100.0 * used as f64 / (n * n) as f64,
        100.0 * twice as f64 / used.max(1) as f64,
        angle / w,
        areas / w,
        100.0 * bad / area3
    );
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let o = read(&a[2]);
    match a[1].as_str() {
        "merge" => {
            let mut w = std::io::BufWriter::new(std::fs::File::create(&a[3]).unwrap());
            for p in &o.v {
                writeln!(w, "v {} {} {}", p[0], p[1], p[2]).unwrap();
            }
            for t in &o.f {
                writeln!(w, "f {} {} {}", t[0].0 + 1, t[1].0 + 1, t[2].0 + 1).unwrap();
            }
        }
        "eval" => eval(&o.v, &o.vt, &o.f),
        _ => {
            let idx: Vec<[u32; 3]> = o.f.iter().map(|t| t.map(|c| c.0)).collect();
            let normals = vec![[0.0, 1.0, 0.0]; o.v.len()];
            let cfg = reze_uv::UvUnwrapConfig { tex_size: 2048, padding_px: 4, ..Default::default() };
            let start = std::time::Instant::now();
            let r = reze_uv::unwrap_and_pack_mesh(&o.v, &normals, &idx, &[], &[], &[], &cfg).unwrap();
            let secs = start.elapsed().as_secs_f64();
            let f: Vec<[(u32, u32); 3]> = r.2.iter().map(|t| t.map(|i| (i, i))).collect();
            print!("ours {secs:.2}s charts {} pad {} | ", r.7.chart_count, r.7.padding_px);
            eval(&r.0, &r.3, &f);
        }
    }
}
