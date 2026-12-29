//! PLY, text and binary (either byte order).

use std::path::Path;

use rayon::prelude::*;

use crate::{convert_point, map, mesh::fill_normals, unit_name, Mesh, Model, Options, Prim, Up};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

impl Kind {
    fn parse(s: &str) -> Result<Kind, String> {
        Ok(match s {
            "char" | "int8" => Kind::I8,
            "uchar" | "uint8" => Kind::U8,
            "short" | "int16" => Kind::I16,
            "ushort" | "uint16" => Kind::U16,
            "int" | "int32" => Kind::I32,
            "uint" | "uint32" => Kind::U32,
            "float" | "float32" => Kind::F32,
            "double" | "float64" => Kind::F64,
            _ => return Err(format!("unknown PLY type '{s}'")),
        })
    }
    fn size(self) -> usize {
        match self {
            Kind::I8 | Kind::U8 => 1,
            Kind::I16 | Kind::U16 => 2,
            Kind::I32 | Kind::U32 | Kind::F32 => 4,
            Kind::F64 => 8,
        }
    }
    fn read(self, b: &[u8], big: bool) -> f64 {
        let mut a = [0u8; 8];
        a[..self.size()].copy_from_slice(&b[..self.size()]);
        if big {
            a[..self.size()].reverse();
        }
        let four = [a[0], a[1], a[2], a[3]];
        match self {
            Kind::I8 => a[0] as i8 as f64,
            Kind::U8 => a[0] as f64,
            Kind::I16 => i16::from_le_bytes([a[0], a[1]]) as f64,
            Kind::U16 => u16::from_le_bytes([a[0], a[1]]) as f64,
            Kind::I32 => i32::from_le_bytes(four) as f64,
            Kind::U32 => u32::from_le_bytes(four) as f64,
            Kind::F32 => f32::from_le_bytes(four) as f64,
            Kind::F64 => f64::from_le_bytes(a),
        }
    }
}

struct Element {
    name: String,
    count: usize,
    /// name, list length type, type
    props: Vec<(String, Option<Kind>, Kind)>,
}

/// Where x y z nx ny nz u v r g b a are among the vertex properties.
fn columns(e: &Element) -> [Option<usize>; 12] {
    let find = |names: &[&str]| e.props.iter().position(|p| p.1.is_none() && names.contains(&p.0.as_str()));
    [
        find(&["x"]), find(&["y"]), find(&["z"]), find(&["nx"]), find(&["ny"]), find(&["nz"]),
        find(&["s", "u", "texture_u"]), find(&["t", "v", "texture_v"]),
        find(&["red"]), find(&["green"]), find(&["blue"]), find(&["alpha"]),
    ]
}

/// sRGB byte colors become the linear values glTF wants.
fn linear(v: f64, kind: Kind) -> f32 {
    if matches!(kind, Kind::F32 | Kind::F64) {
        return v as f32;
    }
    let s = v / if kind.size() == 1 { 255.0 } else { 65535.0 };
    (if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }) as f32
}

fn fan(out: &mut Vec<u32>, face: &[u32]) {
    for i in 2..face.len() {
        out.extend([face[0], face[i - 1], face[i]]);
    }
}

pub fn load(path: &Path, options: Options) -> Result<Model, String> {
    let file = map(path)?;
    if !file.starts_with(b"ply") {
        return Err("not a PLY file".into());
    }
    let marker = b"end_header";
    let end = file.windows(marker.len()).position(|w| w == marker).ok_or("PLY header has no end_header")?;
    let body = end + file[end..].iter().position(|&c| c == b'\n').ok_or("PLY file ends in its header")? + 1;
    let header = String::from_utf8_lossy(&file[..end]).into_owned();
    let (mut format, mut elements) = (String::new(), Vec::<Element>::new());
    for line in header.lines() {
        let w: Vec<&str> = line.split_ascii_whitespace().collect();
        match w.as_slice() {
            ["format", f, ..] => format = f.to_string(),
            ["element", name, count] => elements.push(Element { name: name.to_string(), count: count.parse().map_err(|_| "bad element count")?, props: Vec::new() }),
            ["property", "list", n, t, name] => elements.last_mut().ok_or("property before element")?.props.push((name.to_string(), Some(Kind::parse(n)?), Kind::parse(t)?)),
            ["property", t, name] => elements.last_mut().ok_or("property before element")?.props.push((name.to_string(), None, Kind::parse(t)?)),
            _ => {}
        }
    }
    let ascii = format == "ascii";
    let big = format == "binary_big_endian";
    if !ascii && !big && format != "binary_little_endian" {
        return Err(format!("unknown PLY format '{format}'"));
    }
    if elements.iter().any(|e| e.count > file.len()) {
        return Err("the file is cut short".into());
    }

    let (mut rows, mut faces): (Vec<f64>, Vec<u32>) = (Vec::new(), Vec::new());
    let mut width = 0;
    let mut vertex: Option<&Element> = None;
    let mut at = body;
    let mut lines = if ascii { Some(std::str::from_utf8(&file[body..]).map_err(|_| "PLY text is not text")?.lines().filter(|l| !l.trim().is_empty())) } else { None };
    for e in &elements {
        let is_vertex = e.name == "vertex";
        let is_face = e.name == "face";
        if is_vertex {
            vertex = Some(e);
            width = e.props.len();
            if e.props.iter().any(|p| p.1.is_some()) {
                return Err("list properties on vertices are not read".into());
            }
        }
        if let Some(lines) = lines.as_mut() {
            let text: Vec<&str> = lines.take(e.count).collect();
            if text.len() != e.count {
                return Err("the file is cut short".into());
            }
            if is_vertex {
                rows = vec![f64::NAN; e.count * width];
                rows.par_chunks_mut(width.max(1)).zip(&text).for_each(|(row, line)| {
                    for (r, w) in row.iter_mut().zip(line.split_ascii_whitespace()) {
                        *r = w.parse().unwrap_or(f64::NAN);
                    }
                });
            } else if is_face {
                let mut face = Vec::new();
                for line in text {
                    let mut words = line.split_ascii_whitespace();
                    let n: usize = words.next().and_then(|w| w.parse().ok()).ok_or("bad face line")?;
                    face.clear();
                    for _ in 0..n {
                        face.push(words.next().and_then(|w| w.parse().ok()).ok_or("bad face line")?);
                    }
                    fan(&mut faces, &face);
                }
            }
            continue;
        }
        let fixed = e.props.iter().all(|p| p.1.is_none());
        let stride: usize = e.props.iter().map(|p| p.2.size()).sum();
        if fixed {
            let data = e.count.checked_mul(stride).and_then(|n| file.get(at..at + n)).ok_or("the file is cut short")?;
            at += data.len();
            if is_vertex && stride > 0 {
                let offsets: Vec<(usize, Kind)> = e.props.iter().scan(0, |o, p| {
                    let here = *o;
                    *o += p.2.size();
                    Some((here, p.2))
                }).collect();
                rows = vec![0.0; e.count * width];
                rows.par_chunks_mut(width).with_min_len(1 << 12).zip(data.par_chunks_exact(stride)).for_each(|(row, raw)| {
                    for (r, (o, kind)) in row.iter_mut().zip(&offsets) {
                        *r = kind.read(&raw[*o..], big);
                    }
                });
            }
            continue;
        }
        // the usual face list: every face a triangle and nothing else in the row
        if let ([(_, Some(n), t)], true) = (e.props.as_slice(), is_face) {
            let stride = n.size() + 3 * t.size();
            let all = e.count.checked_mul(stride).and_then(|len| file.get(at..at + len));
            if let Some(data) = all.filter(|d| d.par_chunks_exact(stride).all(|r| n.read(r, big) == 3.0)) {
                faces = data
                    .par_chunks_exact(stride)
                    .with_min_len(1 << 13)
                    .flat_map_iter(|r| [0, 1, 2].map(|i| t.read(&r[n.size() + i * t.size()..], big) as u32))
                    .collect();
                at += data.len();
                continue;
            }
        }
        let mut face = Vec::new();
        for _ in 0..e.count {
            for (name, list, t) in &e.props {
                let n = match list {
                    Some(n) => {
                        let v = file.get(at..at + n.size()).ok_or("the file is cut short")?;
                        at += n.size();
                        n.read(v, big) as usize
                    }
                    None => 1,
                };
                let data = n.checked_mul(t.size()).and_then(|len| file.get(at..at + len)).ok_or("the file is cut short")?;
                at += data.len();
                if is_face && list.is_some() && name.starts_with("vertex_ind") {
                    face.clear();
                    face.extend(data.chunks_exact(t.size()).map(|c| t.read(c, big) as u32));
                    fan(&mut faces, &face);
                }
            }
        }
    }

    let vertex = vertex.ok_or("PLY file has no vertices")?;
    let c = columns(vertex);
    if c[..3].iter().any(Option::is_none) {
        return Err("PLY vertices need x, y and z".into());
    }
    let (scale, z_up) = options.basis(1.0, Up::Y);
    let width = width.max(1);
    let get = |row: &[f64], i: usize| row[c[i].unwrap()] as f32;
    let mut p = Prim {
        positions: rows.par_chunks_exact(width).with_min_len(1 << 13).map(|r| convert_point([get(r, 0), get(r, 1), get(r, 2)], scale, z_up)).collect(),
        indices: faces,
        ..Default::default()
    };
    if c[3..6].iter().all(Option::is_some) {
        p.normals = rows.par_chunks_exact(width).with_min_len(1 << 13).map(|r| {
            let n = convert_point([get(r, 3), get(r, 4), get(r, 5)], 1.0, z_up);
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            if len < 1e-12 { [0.0, 1.0, 0.0] } else if (len - 1.0).abs() < 1e-6 { n } else { n.map(|x| x / len) }
        }).collect();
    }
    if c[6].is_some() && c[7].is_some() {
        p.uvs = rows.par_chunks_exact(width).with_min_len(1 << 13).map(|r| [get(r, 6), 1.0 - get(r, 7)]).collect();
    }
    if c[8..11].iter().all(Option::is_some) {
        let kind = |i: usize| vertex.props[c[i].unwrap()].2;
        p.colors = rows.par_chunks_exact(width).with_min_len(1 << 13).map(|r| {
            let alpha = c[11].map_or(1.0, |a| {
                let k = kind(11);
                (r[a] / match k { Kind::F32 | Kind::F64 => 1.0, k if k.size() == 1 => 255.0, _ => 65535.0 }) as f32
            });
            [linear(r[c[8].unwrap()], kind(8)), linear(r[c[9].unwrap()], kind(9)), linear(r[c[10].unwrap()], kind(10)), alpha]
        }).collect();
    }
    let n = p.positions.len();
    if p.indices.par_iter().any(|&i| i as usize >= n) {
        return Err("a face points past the last vertex".into());
    }
    fill_normals(&mut p);
    let mut model = Model { format: "ply", units: unit_name(scale, z_up, options.unit.is_none() && options.up.is_none()), ..Default::default() };
    if p.indices.is_empty() {
        model.warnings.push("this PLY is a point cloud; it has no faces".into());
    }
    let name = path.file_stem().map_or("mesh".into(), |s| s.to_string_lossy().into_owned());
    model.meshes.push(Mesh { name, prims: vec![p] });
    Ok(model)
}
