//! Writes `.stl` and `.3mf` for 3D printing: millimeters, Z up.

use std::{collections::HashMap, fs::File, io::{BufWriter, Write}, path::Path};

use glam::DVec3;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

use crate::Model;

/// One printed piece: corners in tenths of a micron, joined where they meet.
#[derive(Default)]
struct Solid {
    name: String,
    corners: Vec<[i64; 3]>,
    /// three corners and a material
    faces: Vec<([u32; 3], Option<usize>)>,
}

const STEPS: f64 = 1e4;

fn mm(v: i64) -> f64 {
    v as f64 / STEPS
}

impl Solid {
    /// Edges that do not have exactly one face on each side.
    fn open_edges(&self) -> usize {
        // Opposite windings also cancel when four faces meet along one edge.
        // Count each direction separately. Only a count of one can pass.
        let mut sides: HashMap<(u32, u32), [u8; 2]> = HashMap::with_capacity(self.faces.len() * 3 / 2);
        for (f, _) in &self.faces {
            for (a, b) in [(f[0], f[1]), (f[1], f[2]), (f[2], f[0])] {
                let counts = sides.entry((a.min(b), a.max(b))).or_default();
                let count = &mut counts[usize::from(a > b)];
                *count = count.saturating_add(1);
            }
        }
        sides.values().filter(|n| **n != [1, 1]).count()
    }
}

/// The parts of the model as they stand. Pieces a part was split into for its paints are one solid again.
fn solids(model: &Model) -> Result<Vec<Solid>, String> {
    let mut out: Vec<Solid> = Vec::new();
    let mut place: HashMap<usize, usize> = HashMap::new();
    let mut known: Vec<HashMap<[i64; 3], u32>> = Vec::new();
    let nodes: Vec<Option<usize>> = if model.nodes.is_empty() {
        vec![None; model.meshes.len()]
    } else {
        (0..model.nodes.len()).filter(|i| model.nodes[*i].mesh.is_some()).map(Some).collect()
    };
    for (k, ((m, matrix), node)) in model.placed().into_iter().zip(nodes).enumerate() {
        let mesh = &model.meshes[m];
        let (key, name) = match node {
            Some(i) => {
                let n = &model.nodes[i];
                match n.parent.filter(|p| {
                    let part = &model.nodes[*p].name;
                    !part.is_empty() && n.name.strip_prefix(part.as_str()).is_some_and(|rest| rest.starts_with('_'))
                }) {
                    Some(p) => (p, model.nodes[p].name.clone()),
                    None => (i, if n.name.is_empty() { mesh.name.clone() } else { n.name.clone() }),
                }
            }
            None => (k, mesh.name.clone()),
        };
        let at = *place.entry(key).or_insert_with(|| {
            out.push(Solid { name, ..Default::default() });
            known.push(HashMap::new());
            out.len() - 1
        });
        let (solid, seen) = (&mut out[at], &mut known[at]);
        let mirrored = matrix.determinant() < 0.0;
        for p in &mesh.prims {
            let mut ids = Vec::with_capacity(p.positions.len());
            for v in &p.positions {
                let w = matrix.transform_point3(DVec3::from(v.map(f64::from))) * 1000.0 * STEPS;
                let v = [w.x, -w.z, w.y];
                if !v.iter().all(|c| c.abs() < 1e15) {
                    return Err(format!("'{}' is too large to print", solid.name));
                }
                let v = v.map(|c| c.round() as i64);
                ids.push(*seen.entry(v).or_insert_with(|| {
                    solid.corners.push(v);
                    solid.corners.len() as u32 - 1
                }));
            }
            for t in p.indices.chunks_exact(3) {
                let mut f = [ids[t[0] as usize], ids[t[1] as usize], ids[t[2] as usize]];
                if mirrored {
                    f.swap(1, 2);
                }
                // a sliver thinner than a tenth of a micron is gone, and its neighbors now meet
                if f[0] != f[1] && f[1] != f[2] && f[2] != f[0] {
                    solid.faces.push((f, p.material));
                }
            }
        }
    }
    out.retain(|s| !s.faces.is_empty());
    if out.is_empty() {
        return Err("there is nothing solid in it to print".into());
    }
    Ok(out)
}

/// What a printer should know: size, open parts and what the file cannot hold.
fn remarks(model: &Model, parts: &[Solid], color: bool) -> Vec<String> {
    let (mut lo, mut hi) = ([i64::MAX; 3], [i64::MIN; 3]);
    for c in parts.iter().flat_map(|p| &p.corners) {
        for i in 0..3 {
            (lo[i], hi[i]) = (lo[i].min(c[i]), hi[i].max(c[i]));
        }
    }
    let size = [0, 1, 2].map(|i| format!("{:.1}", mm(hi[i] - lo[i])));
    let mut out = vec![format!("prints at {} mm (wide, deep, high)", size.join(" x "))];
    let open: Vec<_> = parts.iter().map(|p| (p.name.as_str(), p.open_edges())).filter(|p| p.1 > 0).collect();
    if !open.is_empty() {
        let named: Vec<_> = open.iter().take(5).map(|(n, e)| {
            let unit = if *e == 1 { "edge" } else { "edges" };
            format!("{n} ({e} {unit})")
        }).collect();
        let more = if open.len() > 5 { format!(" and {} more", open.len() - 5) } else { String::new() };
        out.push(format!("not closed or non-manifold, so the slicer may repair or refuse them: {}{more}", named.join(", ")));
    }
    if !model.clips.is_empty() || !model.skins.is_empty() {
        out.push("movement is left out; parts stand as they are at rest".into());
    }
    if !color {
        out.push("STL has no colors or part names; .3mf keeps both".into());
    } else if model.materials.iter().any(|m| m.base_texture.is_some()) {
        out.push("pictures on surfaces are left out; those parts get one plain color".into());
    }
    out
}

/// Binary STL. Returns remarks for the reader.
pub(crate) fn write_stl(model: &Model, path: &Path) -> Result<Vec<String>, String> {
    let parts = solids(model)?;
    let count: usize = parts.iter().map(|p| p.faces.len()).sum();
    let count = u32::try_from(count).map_err(|_| "too many triangles for one STL file")?;
    let mut data = Vec::with_capacity(84 + count as usize * 50);
    // a header that starts with "solid" would be taken for a text file
    data.extend_from_slice(format!("{:<80}", "binary STL, millimeters, Z up").as_bytes());
    data.extend_from_slice(&count.to_le_bytes());
    for p in &parts {
        for (f, _) in &p.faces {
            let [a, b, c] = f.map(|i| DVec3::from(p.corners[i as usize].map(mm)));
            let n = (b - a).cross(c - a).normalize_or_zero();
            for v in [n, a, b, c] {
                v.to_array().iter().for_each(|x| data.extend_from_slice(&(*x as f32).to_le_bytes()));
            }
            data.extend_from_slice(&[0, 0]);
        }
    }
    reze_files::write(path, data).map_err(|e| format!("cannot write '{}': {e}", path.display()))?;
    Ok(remarks(model, &parts, false))
}

fn text(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).fold(String::new(), |mut out, c| {
        match c {
            '&' => out += "&amp;",
            '<' => out += "&lt;",
            '>' => out += "&gt;",
            '"' => out += "&quot;",
            c => out.push(c),
        }
        out
    })
}

/// Screen color `#RRGGBBAA` of a linear one.
fn hex(c: [f32; 4]) -> String {
    let s = |v: f32| {
        let v = v.clamp(0.0, 1.0);
        let v = if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
        (v * 255.0).round() as u8
    };
    format!("#{:02X}{:02X}{:02X}{:02X}", s(c[0]), s(c[1]), s(c[2]), (c[3].clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// 3MF: every part by name and color, held together as one model. Returns remarks for the reader.
pub(crate) fn write_3mf(model: &Model, path: &Path) -> Result<Vec<String>, String> {
    let parts = solids(model)?;
    let fail = |e: std::io::Error| format!("cannot write '{}': {e}", path.display());
    let output = reze_files::Out::new(path).map_err(fail)?;
    pack(model, &parts, output.path()).map_err(fail)?;
    output.done().map_err(fail)?;
    Ok(remarks(model, &parts, true))
}

fn pack(model: &Model, parts: &[Solid], path: &Path) -> std::io::Result<()> {
    let mut zip = ZipWriter::new(BufWriter::new(File::create(path)?));
    // a fixed date, so the same model gives the same file
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated).last_modified_time(zip::DateTime::default()).large_file(true);
    let head = r#"<?xml version="1.0" encoding="UTF-8"?>"#;
    zip.start_file("[Content_Types].xml", options)?;
    write!(zip, r#"{head}<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/></Types>"#)?;
    zip.start_file("_rels/.rels", options)?;
    write!(zip, r#"{head}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>"#)?;
    zip.start_file("3D/3dmodel.model", options)?;
    let mut w = BufWriter::with_capacity(1 << 16, zip);
    writeln!(w, r#"{head}<model unit="millimeter" xml:lang="en-US" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>"#)?;
    let first = if model.materials.is_empty() { 1 } else { 2 };
    if first == 2 {
        writeln!(w, r#"<basematerials id="1">"#)?;
        for m in &model.materials {
            writeln!(w, r#"<base name="{}" displaycolor="{}"/>"#, text(&m.name), hex(m.base_color))?;
        }
        writeln!(w, "</basematerials>")?;
    }
    for (i, p) in parts.iter().enumerate() {
        // the part's own color is its most used one; other faces name theirs
        let mut used: HashMap<usize, usize> = HashMap::new();
        p.faces.iter().filter_map(|f| f.1).for_each(|m| *used.entry(m).or_default() += 1);
        let main = used.into_iter().max_by_key(|(m, n)| (*n, usize::MAX - m)).map(|u| u.0);
        let paint = main.map_or(String::new(), |m| format!(r#" pid="1" pindex="{m}""#));
        writeln!(w, r#"<object id="{}" type="model" name="{}"{paint}><mesh><vertices>"#, first + i, text(&p.name))?;
        for c in &p.corners {
            writeln!(w, r#"<vertex x="{}" y="{}" z="{}"/>"#, mm(c[0]), mm(c[1]), mm(c[2]))?;
        }
        writeln!(w, "</vertices><triangles>")?;
        for ([a, b, c], m) in &p.faces {
            match m.filter(|_| *m != main) {
                Some(m) => writeln!(w, r#"<triangle v1="{a}" v2="{b}" v3="{c}" pid="1" p1="{m}"/>"#)?,
                None => writeln!(w, r#"<triangle v1="{a}" v2="{b}" v3="{c}"/>"#)?,
            }
        }
        writeln!(w, "</triangles></mesh></object>")?;
    }
    let mut item = first;
    if parts.len() > 1 {
        // one object made of the parts, so a slicer does not spread them over the plate
        item = first + parts.len();
        writeln!(w, r#"<object id="{item}" type="model"><components>"#)?;
        for i in 0..parts.len() {
            writeln!(w, r#"<component objectid="{}"/>"#, first + i)?;
        }
        writeln!(w, "</components></object>")?;
    }
    // onto the plate: nothing below zero
    let low = [0, 1, 2].map(|i| parts.iter().flat_map(|p| &p.corners).map(|c| c[i]).min().unwrap_or(0));
    writeln!(w, r#"</resources><build><item objectid="{item}" transform="1 0 0 0 1 0 0 0 1 {} {} {}"/></build></model>"#, mm(-low[0]), mm(-low[1]), mm(-low[2]))?;
    let zip = w.into_inner().map_err(|e| e.into_error())?;
    zip.finish()?.into_inner().map_err(|e| e.into_error())?.sync_all()
}
