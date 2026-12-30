//! Writes `.stl` and `.3mf` for 3D printing: millimeters, Z up.

use std::{
    collections::HashMap,
    fs::File,
    io::{BufWriter, Seek, SeekFrom, Write},
    path::Path,
};

use glam::{DMat4, DVec3};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

use crate::Model;

mod points;

/// One printed piece, in millimetres.
#[derive(Default)]
struct Solid {
    name: String,
    corners: Vec<[f64; 3]>,
    /// three corners and a material
    faces: Vec<([u32; 3], Option<usize>)>,
}

const STEPS: f64 = 1e4;

impl Solid {
    /// Visit each edge without exactly one face on either side. Group by
    /// smaller corner first, so only neighbours of one vertex need sorting.
    fn open_sides(&self, mut visit: impl FnMut(u32, u32)) -> usize {
        let directed = || self.faces.iter().flat_map(|&([a, b, c], _)| [(a, b), (b, c), (c, a)]);
        let mut starts = vec![0usize; self.corners.len() + 1];
        for (a, b) in directed() {
            starts[a.min(b) as usize] += 1;
        }
        let mut end = 0;
        for offset in &mut starts {
            end += *offset;
            *offset = end;
        }
        // Fill each range backwards. Its end cursor becomes its start.
        let mut sides = vec![0u64; end];
        for (a, b) in directed() {
            let cursor = &mut starts[a.min(b) as usize];
            *cursor -= 1;
            sides[*cursor] = (u64::from(a.max(b)) << 1) | u64::from(a > b);
        }
        let mut count = 0;
        for (a, range) in starts.windows(2).enumerate() {
            let group = &mut sides[range[0]..range[1]];
            group.sort_unstable();
            for pair in group.chunk_by(|x, y| x >> 1 == y >> 1) {
                // Count a four-way edge once even when its windings cancel.
                if pair.len() != 2 || pair[0] == pair[1] {
                    visit(a as u32, (pair[0] >> 1) as u32);
                    count += 1;
                }
            }
        }
        count
    }

    fn open_edges(&self) -> usize {
        self.open_sides(|_, _| {})
    }
}

struct Part {
    name: String,
    first: usize,
    others: Vec<usize>,
}

/// Group by placement index. Painted pieces from the same part must share
/// corners, even when other nodes come between them.
fn parts(model: &Model, placed: &[(usize, DMat4)]) -> Vec<Part> {
    let mut out: Vec<Part> = Vec::new();
    let mut place: Vec<Option<usize>> =
        vec![None; model.nodes.len().max(placed.len())];
    let mut nodes =
        (0..model.nodes.len()).filter(|i| model.in_scene(*i) && model.nodes[*i].mesh.is_some());
    for (k, &(m, _)) in placed.iter().enumerate() {
        let mesh = &model.meshes[m];
        let node = nodes.next();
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
        if let Some(at) = place[key] {
            out[at].others.push(k);
        } else {
            place[key] = Some(out.len());
            out.push(Part { name, first: k, others: Vec::new() });
        }
    }
    out
}

struct Summary {
    count: usize,
    lo: [f64; 3],
    hi: [f64; 3],
    open: Vec<String>,
    more: usize,
}

/// Hold the welded vertices and triangles of just one printable part. Both
/// formats write to a temporary file until all parts have succeeded.
fn each_solid(model: &Model, mut write: impl FnMut(usize, &Solid) -> Result<(), String>) -> Result<Summary, String> {
    let mut summary = Summary { count: 0, lo: [f64::MAX; 3], hi: [f64::MIN; 3], open: Vec::new(), more: 0 };
    let mut solid = Solid::default();
    let placed = model.placed();
    let mut ids = Vec::new();
    let mut checked = None;
    let mut checked_ids = Vec::new();
    let mut checked_edges = 0;
    for part in parts(model, &placed) {
        solid.name = part.name;
        solid.corners.clear();
        solid.faces.clear();
        let first = placed[part.first].0;
        let single = part.others.is_empty() && model.meshes[first].prims.len() == 1;
        let mut seen = points::Points::default();
        for index in std::iter::once(part.first).chain(part.others) {
            let (m, matrix) = placed[index];
            let mesh = &model.meshes[m];
            let mirrored = matrix.determinant() < 0.0;
            for p in &mesh.prims {
                if single { seen.cells.reserve(p.positions.len()); }
                ids.clear();
                ids.reserve(p.positions.len());
                for v in &p.positions {
                    let w = matrix.transform_point3(DVec3::from(v.map(f64::from))) * 1000.0;
                    let v = [w.x, -w.z, w.y].map(|x| x + 0.0);
                    if !v.iter().all(|c| c.abs() * STEPS < 1e15) {
                        return Err(format!("'{}' is too large to print", solid.name));
                    }
                    ids.push(seen.insert(&mut solid, v));
                }
                for t in p.indices.chunks_exact(3) {
                    let mut f = [ids[t[0] as usize], ids[t[1] as usize], ids[t[2] as usize]];
                    if mirrored {
                        f.swap(1, 2);
                    }
                    if f[0] != f[1] && f[1] != f[2] && f[2] != f[0] {
                        solid.faces.push((f, p.material));
                    }
                }
            }
        }
        // Release the position map before counting edges on dense meshes.
        let joined = seen.finish(&mut solid);
        if solid.faces.is_empty() {
            continue;
        }
        // Repeated instances have the same edge counts only if the print
        // grid joined exactly the same corners. A reflection reverses all
        // edges together and cannot change the number that are open.
        let open = if single && !joined {
            if checked != Some(first) || checked_ids != ids {
                checked_edges = solid.open_edges();
                checked = Some(first);
                std::mem::swap(&mut checked_ids, &mut ids);
            }
            checked_edges
        } else {
            solid.open_edges()
        };
        if open > 0 {
            if summary.open.len() < 5 {
                let unit = if open == 1 { "edge" } else { "edges" };
                summary.open.push(format!("{} ({open} {unit})", solid.name));
            } else {
                summary.more += 1;
            }
        }
        for c in &solid.corners {
            for i in 0..3 {
                summary.lo[i] = summary.lo[i].min(c[i]);
                summary.hi[i] = summary.hi[i].max(c[i]);
            }
        }
        write(summary.count, &solid)?;
        summary.count += 1;
    }
    if summary.count == 0 {
        return Err("there is nothing solid in it to print".into());
    }
    Ok(summary)
}

/// What a printer should know: size, open parts and what the file cannot hold.
fn remarks(model: &Model, parts: &Summary, color: bool) -> Vec<String> {
    let size = [0, 1, 2].map(|i| format!("{:.1}", parts.hi[i] - parts.lo[i]));
    let mut out = vec![format!("prints at {} mm (wide, deep, high)", size.join(" x "))];
    if !parts.open.is_empty() {
        let more = if parts.more > 0 { format!(" and {} more", parts.more) } else { String::new() };
        out.push(format!("not closed or non-manifold, so the slicer may repair or refuse them: {}{more}", parts.open.join(", ")));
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

fn add_faces(count: u32, p: &Solid) -> Result<u32, String> {
    u32::try_from(p.faces.len()).ok().and_then(|n| count.checked_add(n))
        .ok_or_else(|| "too many triangles for one STL file".into())
}

/// Welding can remove triangles. Fill in the count after writing the final
/// part, or count first for pipes and devices that cannot seek.
pub(crate) fn write_stl(model: &Model, path: &Path) -> Result<Vec<String>, String> {
    let fail = |e: std::io::Error| format!("cannot write '{}': {e}", path.display());
    let output = reze_files::Out::new(path).map_err(fail)?;
    let file = File::create(output.path()).map_err(fail)?;
    let regular = file.metadata().map_err(fail)?.is_file();
    let mut header = 0u32;
    if !regular {
        each_solid(model, |_, p| {
            header = add_faces(header, p)?;
            for (f, _) in &p.faces {
                p.stl_face(*f)?;
            }
            Ok(())
        })?;
    }
    let mut w = BufWriter::with_capacity(1 << 16, file);
    write!(w, "{:<80}", "binary STL, millimeters, Z up").map_err(fail)?;
    w.write_all(&header.to_le_bytes()).map_err(fail)?;
    let mut count = 0u32;
    let parts = each_solid(model, |_, p| {
        count = add_faces(count, p)?;
        for (f, _) in &p.faces {
            w.write_all(&p.stl_face(*f)?).map_err(fail)?;
        }
        Ok(())
    })?;
    let mut file = w.into_inner().map_err(|e| fail(e.into_error()))?;
    if regular {
        file.seek(SeekFrom::Start(80)).map_err(fail)?;
        file.write_all(&count.to_le_bytes()).map_err(fail)?;
        file.sync_all().map_err(fail)?;
    }
    drop(file);
    output.done().map_err(fail)?;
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
    let fail = |e: std::io::Error| format!("cannot write '{}': {e}", path.display());
    let output = reze_files::Out::new(path).map_err(fail)?;
    let (mut w, first) = start_pack(model, output.path()).map_err(fail)?;
    let parts = each_solid(model, |i, p| pack_part(&mut w, first + i, p).map_err(fail))?;
    finish_pack(w, first, &parts).map_err(fail)?;
    output.done().map_err(fail)?;
    Ok(remarks(model, &parts, true))
}

type ModelWriter = BufWriter<ZipWriter<BufWriter<File>>>;

fn start_pack(model: &Model, path: &Path) -> std::io::Result<(ModelWriter, usize)> {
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
    Ok((w, first))
}

fn pack_part(w: &mut ModelWriter, id: usize, p: &Solid) -> std::io::Result<()> {
    // the part's own color is its most used one; other faces name theirs
    let mut used: HashMap<usize, usize> = HashMap::new();
    p.faces.iter().filter_map(|f| f.1).for_each(|m| *used.entry(m).or_default() += 1);
    let main = used.into_iter().max_by_key(|(m, n)| (*n, usize::MAX - m)).map(|u| u.0);
    let paint = main.map_or(String::new(), |m| format!(r#" pid="1" pindex="{m}""#));
    writeln!(w, r#"<object id="{}" type="model" name="{}"{paint}><mesh><vertices>"#, id, text(&p.name))?;
    for c in &p.corners {
        writeln!(w, r#"<vertex x="{}" y="{}" z="{}"/>"#, c[0], c[1], c[2])?;
    }
    writeln!(w, "</vertices><triangles>")?;
    for ([a, b, c], m) in &p.faces {
        match m.filter(|_| *m != main) {
            Some(m) => writeln!(w, r#"<triangle v1="{a}" v2="{b}" v3="{c}" pid="1" p1="{m}"/>"#)?,
            None => writeln!(w, r#"<triangle v1="{a}" v2="{b}" v3="{c}"/>"#)?,
        }
    }
    writeln!(w, "</triangles></mesh></object>")?;
    Ok(())
}

fn finish_pack(mut w: ModelWriter, first: usize, parts: &Summary) -> std::io::Result<()> {
    let mut item = first;
    if parts.count > 1 {
        // one object made of the parts, so a slicer does not spread them over the plate
        item = first + parts.count;
        writeln!(w, r#"<object id="{item}" type="model"><components>"#)?;
        for i in 0..parts.count {
            writeln!(w, r#"<component objectid="{}"/>"#, first + i)?;
        }
        writeln!(w, "</components></object>")?;
    }
    // onto the plate: nothing below zero
    let low = parts.lo;
    writeln!(w, r#"</resources><build><item objectid="{item}" transform="1 0 0 0 1 0 0 0 1 {} {} {}"/></build></model>"#, 0.0 - low[0], 0.0 - low[1], 0.0 - low[2])?;
    let zip = w.into_inner().map_err(|e| e.into_error())?;
    zip.finish()?.into_inner().map_err(|e| e.into_error())?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    // Reference implementation counts the two directed windings separately.
    fn compare(solid: &Solid) {
        let mut counts = BTreeMap::<_, [usize; 2]>::new();
        for &([a, b, c], _) in &solid.faces {
            for (i, j) in [(a, b), (b, c), (c, a)] {
                counts.entry((i.min(j), i.max(j))).or_default()[usize::from(i > j)] += 1;
            }
        }
        let expected: Vec<_> = counts.into_iter()
            .filter_map(|(e, count)| (count != [1, 1]).then_some(e))
            .collect();
        let mut seen = Vec::new();
        assert_eq!(solid.open_sides(|a, b| seen.push((a, b))), expected.len());
        seen.sort_unstable();
        assert_eq!(seen, expected);
    }

    #[test]
    fn edge_groups_match_directed_counts_on_fans_and_duplicate_faces() {
        let mut solid = Solid::default();
        compare(&solid);
        solid.corners.resize(4099, [0.; 3]);
        // A fan with a high-valence centre, gaps between used vertices, and
        // both a valid shared edge and two faces with the same winding.
        for i in (1..4095).step_by(2) {
            solid.faces.push(([0, i, i + 2], None));
        }
        solid.faces.push(([0, 1, 4095], None));
        compare(&solid);
        // Even balanced four-face edges are non-manifold. Repeating the
        // pair more than 255 times must never wrap back to a valid edge.
        for _ in 0..257 {
            solid.faces.push(([1, 2, 3], None));
            solid.faces.push(([1, 3, 2], None));
        }
        solid.faces.reverse();
        compare(&solid);
    }
}
