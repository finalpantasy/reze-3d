//! Builds one script the way `reze make` does and looks for faults.

use std::collections::{BTreeMap, HashMap};

use reze_geom::eval_geom_op;
use reze_ops::GeomOp;
use reze_scene::SceneStore;
use reze_types::MeshData;
use serde_json::{json, Value};

/// A fault: a short signature (what and where) and one line of detail.
pub type Fault = (String, String);

/// Digits out, so that one fault has one name.
fn general(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        let c = if c.is_ascii_digit() { '#' } else { c };
        if !(c == '#' && out.ends_with('#')) {
            out.push(c);
        }
    }
    out.replace("#.#", "#").replace("-#", "#").replace("#e#", "#")
}

/// Messages that tell the writer of the script to change it; the script, not the engine, is wrong.
fn refusal(m: &str) -> bool {
    [
        "use a smaller edge",
        "crosses itself",
        "has no area",
        "more than zero",
        "nothing is left",
        "leaves nothing",
        "would be empty",
        "is empty",
        "resulted in empty mesh",
        "inside out",
    ]
    .iter()
    .any(|k| m.contains(k))
}

/// What the recipe mostly does, ignoring placement and looks.
fn family(v: &Value) -> String {
    let op = v["op"].as_str().unwrap_or("?");
    match op {
        "transform" | "project_uv" | "mirror" => family(&v["inner"]),
        "bevel" | "formula_warp" => format!("{op}<{}", family(&v["inner"])),
        "boolean" => v["kind"].as_str().unwrap_or("boolean").to_string(),
        _ => op.to_string(),
    }
}

/// The solids of a recipe, each with its placement, so overlaps between them are not faults.
fn solids(v: &Value, out: &mut Vec<Value>) {
    match v["op"].as_str() {
        Some("merge") => v["ops"].as_array().into_iter().flatten().for_each(|o| solids(o, out)),
        Some("transform" | "project_uv" | "mirror") => {
            let mut inner = Vec::new();
            solids(&v["inner"], &mut inner);
            for i in inner {
                let mut w = v.clone();
                w["inner"] = i;
                out.push(w);
            }
        }
        _ => out.push(v.clone()),
    }
}

type V = [f64; 3];
fn sub(a: V, b: V) -> V {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V, b: V) -> V {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// Does segment `p q` pass clean through the inside of triangle `t`, by more than `eps`?
fn pierces(p: V, q: V, t: &[V; 3], eps: f64) -> bool {
    let n = cross(sub(t[1], t[0]), sub(t[2], t[0]));
    let len = dot(n, n).sqrt();
    if len <= 0.0 {
        return false;
    }
    let n = n.map(|x| x / len);
    let (dp, dq) = (dot(sub(p, t[0]), n), dot(sub(q, t[0]), n));
    if !((dp > eps && dq < -eps) || (dp < -eps && dq > eps)) {
        return false;
    }
    let s = dp / (dp - dq);
    let x = [0, 1, 2].map(|i| p[i] + (q[i] - p[i]) * s);
    (0..3).all(|k| {
        let e = sub(t[(k + 1) % 3], t[k]);
        let inward = cross(n, e);
        let l = dot(inward, inward).sqrt();
        l > 0.0 && dot(sub(x, t[k]), inward) / l > eps
    })
}

fn positions(m: &MeshData) -> (Vec<V>, f64) {
    let p: Vec<V> = m.positions.iter().map(|p| p.map(f64::from)).collect();
    let (mut lo, mut hi, mut far) = ([f64::MAX; 3], [f64::MIN; 3], 0.0f64);
    for q in &p {
        for i in 0..3 {
            lo[i] = lo[i].min(q[i]);
            hi[i] = hi[i].max(q[i]);
            far = far.max(q[i].abs());
        }
    }
    let d = sub(hi, lo);
    // a few steps of what single precision can hold at this size and distance
    let eps = (dot(d, d).sqrt() * 2e-6).max(far * 4e-7);
    (p, eps)
}

/// Vertex ids with coincident points joined.
fn welded(p: &[V], r: f64) -> Vec<u32> {
    let mut grid: HashMap<[i64; 3], Vec<u32>> = HashMap::new();
    let mut id = vec![0u32; p.len()];
    for (i, q) in p.iter().enumerate() {
        let c = q.map(|x| (x / r).floor() as i64);
        let mut found = None;
        'look: for d in 0..27 {
            let k = [c[0] + d / 9 - 1, c[1] + d / 3 % 3 - 1, c[2] + d % 3 - 1];
            for &j in grid.get(&k).into_iter().flatten() {
                let e = sub(p[j as usize], *q);
                if dot(e, e) <= r * r {
                    found = Some(j);
                    break 'look;
                }
            }
        }
        match found {
            Some(j) => id[i] = id[j as usize],
            None => {
                id[i] = i as u32;
                grid.entry(c).or_default().push(i as u32);
            }
        }
    }
    id
}

fn mesh_faults(m: &MeshData, deep: bool, out: &mut Vec<(&'static str, String)>) {
    if m.indices.is_empty() {
        out.push(("empty mesh", String::new()));
        return;
    }
    if m.positions.iter().flatten().chain(m.normals.iter().flatten()).any(|x| !x.is_finite())
        || m.uvs.iter().flatten().any(|x| !x.is_finite())
    {
        out.push(("not a number", String::new()));
        return;
    }
    let (p, eps) = positions(m);
    let edges_of = |id: &[u32]| {
        let mut edges: HashMap<(u32, u32), i32> = HashMap::new();
        for t in &m.indices {
            for k in 0..3 {
                let (a, b) = (id[t[k] as usize], id[t[(k + 1) % 3] as usize]);
                if a != b {
                    *edges.entry((a.min(b), a.max(b))).or_default() += if a < b { 1 } else { -1 };
                }
            }
        }
        edges
    };
    let open_in = |edges: &HashMap<(u32, u32), i32>| edges.values().filter(|c| **c != 0).count();
    // A surface that closes point for point is closed, even where its detail is finer than `eps`.
    let mut first: HashMap<[u32; 3], u32> = HashMap::new();
    let same: Vec<u32> = m.positions.iter().enumerate().map(|(i, q)| *first.entry(q.map(|x| (x + 0.0).to_bits())).or_insert(i as u32)).collect();
    let mut edges = edges_of(&same);
    if open_in(&edges) > 0 {
        edges = edges_of(&welded(&p, eps * 0.5));
    }
    let open = open_in(&edges);
    if open > 0 {
        out.push(("open surface", format!("{open} open edges of {}", edges.len())));
    }
    let volume = m.signed_volume();
    if !(volume > 0.0) {
        out.push(("volume not positive", format!("{volume:e}")));
    }

    let mut bad = (0, 0);
    let mut flipped = 0;
    let tris: Vec<[V; 3]> = m.indices.iter().map(|t| t.map(|i| p[i as usize])).collect();
    for (t, v) in m.indices.iter().zip(&tris) {
        let n = cross(sub(v[1], v[0]), sub(v[2], v[0]));
        let len = dot(n, n).sqrt();
        let longest = (0..3).map(|k| dot(sub(v[(k + 1) % 3], v[k]), sub(v[(k + 1) % 3], v[k]))).fold(0.0, f64::max);
        // slivers have no direction worth judging
        let real = len > longest.sqrt() * eps * 20.0;
        for &i in t {
            let vn = m.normals.get(i as usize).copied().unwrap_or_default().map(f64::from);
            let l = dot(vn, vn).sqrt();
            if (l - 1.0).abs() > 0.01 {
                bad.0 += 1;
            } else if real && dot(vn, n) / len < -0.05 {
                flipped += 1;
            }
        }
        bad.1 += 1;
    }
    if bad.0 > 0 {
        out.push(("zero normal", format!("{} corners", bad.0)));
    }
    if flipped > 0 {
        out.push(("flipped normal", format!("{flipped} corners of {}", bad.1 * 3)));
    }
    if let Some(t) = m.tangents.iter().find(|t| {
        let l = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt();
        !((l - 1.0).abs() < 0.01 && (t[3].abs() - 1.0).abs() < 0.01)
    }) {
        out.push(("bad tangent", format!("{t:?}")));
    }

    if !deep || tris.len() > 30_000 {
        return;
    }
    // sweep along x
    let boxes: Vec<(V, V)> = tris
        .iter()
        .map(|t| {
            (
                [0, 1, 2].map(|i| t[0][i].min(t[1][i]).min(t[2][i])),
                [0, 1, 2].map(|i| t[0][i].max(t[1][i]).max(t[2][i])),
            )
        })
        .collect();
    let mut order: Vec<usize> = (0..tris.len()).collect();
    order.sort_by(|&a, &b| boxes[a].0[0].total_cmp(&boxes[b].0[0]));
    let mut looked = 0u64;
    for (k, &a) in order.iter().enumerate() {
        for &b in &order[k + 1..] {
            if boxes[b].0[0] > boxes[a].1[0] {
                break;
            }
            looked += 1;
            if looked > 20_000_000 {
                return;
            }
            if (1..3).any(|i| boxes[a].0[i] > boxes[b].1[i] || boxes[b].0[i] > boxes[a].1[i]) {
                continue;
            }
            let hit = |x: usize, y: usize| {
                (0..3).any(|e| {
                    let (i, j) = (m.indices[x][e] as usize, m.indices[x][(e + 1) % 3] as usize);
                    pierces(p[i], p[j], &tris[y], eps * 2.0)
                })
            };
            if hit(a, b) || hit(b, a) {
                out.push(("triangles cross", format!("near {:?}", tris[a][0])));
                return;
            }
        }
    }
}

/// Runs the commands and returns each mesh by name plus the finished file.
fn build(script: &str) -> Result<(Vec<Value>, BTreeMap<String, MeshData>, Vec<u8>), String> {
    let mut commands = reze_script::compile(script, &[]).map_err(|e| format!("script: {e}"))?;
    for c in &mut commands {
        if c["op"] == "create_texture" {
            c["size"] = json!(64);
        }
    }
    let mut store = SceneStore::new();
    for c in &commands {
        let line = c.to_string();
        let parsed = reze_protocol::parse_wire_request(&line).map_err(|e| format!("parse: {}", e.message))?;
        let r = store.apply_wire(parsed);
        if !r.ok {
            let m = r.message.unwrap_or_default();
            return Err(format!("{}: {m}\t{}", c["op"].as_str().unwrap_or("?"), family(&c["recipe"])));
        }
    }
    let glb = reze_export::export_glb_bytes(&store.state.as_export_view(), true)
        .map_err(|e| format!("export: {}", e.message))?;
    let meshes = commands
        .iter()
        .filter(|c| c["op"] == "create_mesh")
        .filter_map(|c| {
            let op: GeomOp = serde_json::from_value(c["recipe"].clone()).ok()?;
            let id = c["id"].as_str()?.to_string();
            Some((id, eval_geom_op(&op, true).ok()?.0))
        })
        .collect();
    Ok((commands, meshes, glb))
}

/// Normals and tangents as they are written into the file.
fn file_faults(glb: &[u8], out: &mut Vec<(&'static str, String)>) {
    let n = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let j: Value = serde_json::from_slice(&glb[20..20 + n]).unwrap();
    // a scene with nothing in it has no binary part
    let Some(bin) = glb.get(28 + n..) else { return };
    for mesh in j["meshes"].as_array().into_iter().flatten() {
        for prim in mesh["primitives"].as_array().into_iter().flatten() {
            for (name, width) in [("NORMAL", 3), ("TANGENT", 4)] {
                let Some(a) = prim["attributes"][name].as_u64() else { continue };
                let a = &j["accessors"][a as usize];
                let view = &j["bufferViews"][a["bufferView"].as_u64().unwrap() as usize];
                let at = view["byteOffset"].as_u64().unwrap_or(0) + a["byteOffset"].as_u64().unwrap_or(0);
                let stride = view["byteStride"].as_u64().unwrap_or(4 * width) as usize;
                for i in 0..a["count"].as_u64().unwrap() as usize {
                    let v: Vec<f32> = (0..width as usize)
                        .map(|k| {
                            let o = at as usize + i * stride + k * 4;
                            f32::from_le_bytes(bin[o..o + 4].try_into().unwrap())
                        })
                        .collect();
                    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
                    if !((l - 1.0).abs() < 0.01) || (width == 4 && !((v[3].abs() - 1.0).abs() < 0.01)) {
                        out.push((if width == 3 { "file normal bad" } else { "file tangent bad" }, format!("{v:?}")));
                        return;
                    }
                }
            }
        }
    }
}

fn volume(v: &Value) -> Result<f64, String> {
    let op: GeomOp = serde_json::from_value(v.clone()).map_err(|e| e.to_string())?;
    Ok(eval_geom_op(&op, true).map_err(|e| e.message)?.0.signed_volume())
}

/// Union, difference and common part of two solids have to add up.
fn volume_rules(a: &Value, b: &Value, out: &mut Vec<Fault>) {
    let (Ok(va), Ok(vb)) = (volume(a), volume(b)) else { return };
    if va <= 0.0 || vb <= 0.0 {
        return;
    }
    let name = format!("{}+{}", family(a), family(b));
    let mut got = [0.0; 3];
    for (k, kind) in ["union", "difference", "intersection"].into_iter().enumerate() {
        match volume(&json!({"op": "boolean", "kind": kind, "lhs": a, "rhs": b})) {
            Ok(v) => got[k] = v,
            // an empty answer is refused, which is right when there is nothing to keep
            Err(e) if refusal(&e) || e.contains("empty") => return,
            Err(e) => return out.push((format!("{kind} fails: {}", general(&e)), format!("{name}: {e}"))),
        }
    }
    let [u, d, i] = got;
    let slack = 2e-3 * (va + vb);
    let text = format!("a {va:e} b {vb:e} union {u:e} a-b {d:e} common {i:e}");
    if u + slack < va.max(vb) || u > va + vb + slack {
        out.push(("volume rule: union".into(), text.clone()));
    }
    if (d + i - va).abs() > slack {
        out.push(("volume rule: a-b + common = a".into(), text.clone()));
    }
    if (u - (va + vb - i)).abs() > slack {
        out.push(("volume rule: union = a + b - common".into(), text));
    }
}

/// `built` is called once the engine work is done, so the checker's own time is not a hang.
pub fn check(script: &str, reordered: Option<&str>, built: impl FnOnce()) -> Vec<Fault> {
    let mut faults: Vec<Fault> = Vec::new();
    let first = build(script);
    let second = build(script);
    built();
    let (commands, meshes, glb) = match first {
        Ok(x) => x,
        Err(e) => {
            if !refusal(&e) {
                let (m, fam) = e.split_once('\t').unwrap_or((&e, ""));
                // ids carry colors and sizes, which would split one fault into many names
                let m = match m.split_once("operand") {
                    Some((_, tail)) => format!("boolean operand{tail}"),
                    None => m.to_string(),
                };
                faults.push((format!("error {} [{fam}]", general(&m)), e.clone()));
            }
            return faults;
        }
    };
    match &second {
        Ok(s) if s.2 == glb => {}
        _ => faults.push(("two runs differ".into(), String::new())),
    }
    if let Some(Ok(other)) = reordered.map(build) {
        let same = |a: &MeshData, b: &MeshData| a.positions == b.positions && a.indices == b.indices && a.normals == b.normals && a.uvs == b.uvs;
        if meshes.len() != other.1.len() || !meshes.iter().all(|(k, m)| other.1.get(k).is_some_and(|o| same(m, o))) {
            faults.push(("part order changes the result".into(), String::new()));
        }
    }
    let mut found = Vec::new();
    file_faults(&glb, &mut found);
    faults.extend(found.drain(..).map(|(k, d)| (k.to_string(), d)));

    let mut list = Vec::new();
    for c in commands.iter().filter(|c| c["op"] == "create_mesh") {
        solids(&c["recipe"], &mut list);
    }
    for s in &list {
        let Ok(op) = serde_json::from_value::<GeomOp>(s.clone()) else { continue };
        match eval_geom_op(&op, true) {
            Ok((m, notes)) => {
                mesh_faults(&m, true, &mut found);
                // the writer of the script was told
                if notes.iter().any(|n| n.contains("passes through itself")) {
                    found.retain(|f| f.0 != "triangles cross");
                }
            }
            Err(e) if refusal(&e.message) => {}
            Err(e) => found.push(("solid fails", e.message)),
        }
        faults.extend(found.drain(..).map(|(k, d)| (format!("{k} [{}]", family(s)), d)));
    }
    if list.len() >= 2 {
        volume_rules(&list[0], &list[1], &mut faults);
    }
    faults.sort();
    faults.dedup_by(|a, b| a.0 == b.0);
    faults
}
