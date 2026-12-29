use anyhow::{ensure, Context, Result};
use glam::{DMat4, DVec3};
use gltf::{
    accessor::{DataType, Dimensions},
    mesh::{Mode, Semantic},
};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufWriter, Write},
    path::PathBuf,
};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

#[derive(Default)]
struct Solid {
    vertices: Vec<DVec3>,
    faces: Vec<[usize; 3]>,
}

fn corners([a, b, c]: [usize; 3]) -> [[usize; 3]; 3] {
    [[a, b, c], [b, c, a], [c, a, b]]
}

impl Solid {
    fn check(&self) -> Result<()> {
        ensure!(!self.faces.is_empty(), "empty mesh");
        // A directed edge uniquely identifies its face and the next vertex around its origin.
        let mut edges = HashMap::new();
        let mut degree = vec![0; self.vertices.len()];
        for (i, &face) in self.faces.iter().enumerate() {
            let [a, b, c] = face.map(|v| self.vertices[v]);
            let area = (b - a).cross(c - a).length_squared();
            ensure!(area.is_finite() && area > 0., "degenerate triangle {i}");
            for [u, v, w] in corners(face) {
                ensure!(
                    edges.insert((u, v), (w, i)).is_none(),
                    "inconsistent winding or non-manifold edge {u}->{v} at triangle {i}"
                );
                degree[u] += 1;
            }
        }
        for &(u, v) in edges.keys() {
            ensure!(
                edges.contains_key(&(v, u)),
                "open boundary at edge {u}->{v}"
            );
        }
        // Every vertex must have a single circular fan, even at a point contact.
        for &(u, v) in edges.keys() {
            if degree[u] == 0 {
                continue;
            }
            let mut next = v;
            loop {
                next = edges[&(u, next)].0;
                degree[u] -= 1;
                if next == v {
                    break;
                }
            }
            ensure!(degree[u] == 0, "non-manifold vertex {u}");
        }
        // Check each connected shell separately so a larger shell cannot mask inversion.
        let mut visited = vec![false; self.faces.len()];
        for start in 0..self.faces.len() {
            if visited[start] {
                continue;
            }
            let origin = self.vertices[self.faces[start][0]];
            let mut stack = vec![start];
            let mut volume = 0.;
            while let Some(i) = stack.pop() {
                if std::mem::replace(&mut visited[i], true) {
                    continue;
                }
                let [a, b, c] = self.faces[i].map(|v| self.vertices[v] - origin);
                volume += a.dot(b.cross(c));
                for [u, v, _] in corners(self.faces[i]) {
                    stack.push(edges[&(v, u)].1);
                }
            }
            ensure!(
                volume.is_finite() && volume > 0.,
                "inward or zero-volume shell at triangle {start}. Nested cavity shells are unsupported"
            );
        }
        Ok(())
    }
}

fn check_accessor(a: gltf::Accessor, bytes: usize) -> Result<()> {
    ensure!(
        a.count() > 0 && a.sparse().is_none() && !a.normalized(),
        "empty, sparse or normalized geometry accessor"
    );
    let view = a.view().context("missing geometry buffer view")?;
    let stride = view.stride().unwrap_or(a.size());
    ensure!(
        stride >= a.size()
            && view
                .offset()
                .checked_add(view.length())
                .is_some_and(|n| n <= bytes)
            && (a.count() - 1)
                .checked_mul(stride)
                .and_then(|n| n.checked_add(a.offset()))
                .and_then(|n| n.checked_add(a.size()))
                .is_some_and(|n| n <= view.length()),
        "invalid geometry buffer bounds"
    );
    Ok(())
}

fn solid(mesh: gltf::Mesh, world: DMat4, bin: &[u8]) -> Result<Solid> {
    let det = world.determinant();
    ensure!(
        world.is_finite() && det.is_finite() && det != 0. && world.row(3) == glam::DVec4::W,
        "invalid or singular transform"
    );
    let mut part = Solid::default();
    let mut welded = HashMap::new();
    for prim in mesh.primitives() {
        ensure!(
            prim.mode() == Mode::Triangles && prim.morph_targets().next().is_none(),
            "expected static triangle primitives"
        );
        let pos = prim
            .get(&Semantic::Positions)
            .context("missing positions")?;
        ensure!(
            pos.data_type() == DataType::F32 && pos.dimensions() == Dimensions::Vec3,
            "expected float VEC3 positions"
        );
        check_accessor(pos, bin.len())?;
        let reader = prim.reader(|_| Some(bin));
        let points: Vec<_> = reader
            .read_positions()
            .context("invalid positions")?
            .collect();
        let indices: Vec<_> = if let Some(acc) = prim.indices() {
            ensure!(
                matches!(
                    acc.data_type(),
                    DataType::U8 | DataType::U16 | DataType::U32
                ) && acc.dimensions() == Dimensions::Scalar,
                "invalid index format"
            );
            check_accessor(acc, bin.len())?;
            reader
                .read_indices()
                .context("invalid indices")?
                .into_u32()
                .collect()
        } else {
            (0..u32::try_from(points.len())?).collect()
        };
        ensure!(indices.len() % 3 == 0, "incomplete triangle");
        for tri in indices.chunks_exact(3) {
            let mut face = [0; 3];
            for (corner, &index) in face.iter_mut().zip(tri) {
                let p = *points.get(index as usize).context("index out of range")?;
                let world_p = world.transform_point3(DVec3::from(p.map(f64::from)));
                let mm = DVec3::new(world_p.x, -world_p.z, world_p.y) * 1000.;
                ensure!(mm.is_finite(), "non-finite position");
                let key = mm.to_array().map(|x| if x == 0. { 0 } else { x.to_bits() });
                *corner = *welded.entry(key).or_insert_with(|| {
                    part.vertices.push(mm);
                    part.vertices.len() - 1
                });
            }
            if det < 0. {
                face.swap(1, 2);
            }
            part.faces.push(face);
        }
    }
    part.check()?;
    Ok(part)
}

fn load(bytes: &[u8]) -> Result<Vec<Solid>> {
    let doc = gltf::Gltf::from_slice(bytes)?;
    let blob = doc
        .blob
        .as_deref()
        .context("expected GLB with embedded geometry")?;
    let buffer = doc.buffers().next().context("missing buffer")?;
    ensure!(
        doc.buffers().count() == 1 && matches!(buffer.source(), gltf::buffer::Source::Bin),
        "expected one embedded buffer"
    );
    let bin = blob
        .get(..buffer.length())
        .context("truncated GLB buffer")?;
    ensure!(
        doc.animations().next().is_none()
            && !doc.extensions_used().any(|s| matches!(
                s,
                "EXT_mesh_gpu_instancing"
                    | "KHR_draco_mesh_compression"
                    | "EXT_meshopt_compression"
                    | "KHR_meshopt_compression"
            )),
        "animations, GPU instances and compressed geometry are unsupported"
    );
    let scene = doc
        .default_scene()
        .or_else(|| {
            if doc.scenes().count() == 1 {
                doc.scenes().next()
            } else {
                None
            }
        })
        .context("missing or ambiguous default scene")?;
    let mut stack: Vec<_> = scene.nodes().map(|node| (node, DMat4::IDENTITY)).collect();
    let mut seen = HashSet::new();
    let mut parts = Vec::new();
    while let Some((node, parent)) = stack.pop() {
        ensure!(seen.insert(node.index()), "cycle or shared node in scene");
        ensure!(node.skin().is_none(), "skinned mesh is unsupported");
        let world = parent
            * DMat4::from_cols_array_2d(&node.transform().matrix().map(|col| col.map(f64::from)));
        if let Some(mesh) = node.mesh() {
            parts.push(solid(mesh, world, bin).with_context(|| format!("node {}", node.index()))?);
        }
        stack.extend(node.children().map(|child| (child, world)));
    }
    ensure!(!parts.is_empty(), "scene has no solids");
    Ok(parts)
}

fn write_3mf(file: File, parts: &[Solid]) -> Result<()> {
    let mut zip = ZipWriter::new(BufWriter::new(file));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    zip.start_file("[Content_Types].xml", options)?;
    zip.write_all(br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/></Types>"#)?;
    zip.start_file("_rels/.rels", options)?;
    zip.write_all(br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/></Relationships>"#)?;
    zip.start_file("3D/3dmodel.model", options)?;
    writeln!(
        zip,
        r#"<model unit="millimeter" xml:lang="en-US" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources>"#
    )?;
    for (i, part) in parts.iter().enumerate() {
        writeln!(
            zip,
            r#"<object id="{}" type="model"><mesh><vertices>"#,
            i + 1
        )?;
        for p in &part.vertices {
            writeln!(zip, r#"<vertex x="{}" y="{}" z="{}"/>"#, p.x, p.y, p.z)?;
        }
        writeln!(zip, "</vertices><triangles>")?;
        for [a, b, c] in &part.faces {
            writeln!(zip, r#"<triangle v1="{a}" v2="{b}" v3="{c}"/>"#)?;
        }
        writeln!(zip, "</triangles></mesh></object>")?;
    }
    writeln!(zip, "</resources><build>")?;
    for id in 1..=parts.len() {
        writeln!(zip, r#"<item objectid="{id}"/>"#)?;
    }
    writeln!(zip, "</build></model>")?;
    zip.finish()?.flush()?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let usage = "Usage: print-3mf INPUT.glb OUTPUT.3mf";
    if args.len() == 1 && matches!(args[0].to_str(), Some("-h" | "--help")) {
        println!("{usage}\nExport closed static solids in millimeters. Output must be a new file.");
        return Ok(());
    }
    ensure!(args.len() == 2, "{usage}");
    let parts = load(&std::fs::read(&args[0]).context("reading GLB")?)?;
    let file = File::create_new(&args[1]).context("creating new 3MF output")?;
    if let Err(err) = write_3mf(file, &parts) {
        std::fs::remove_file(&args[1]).context("removing incomplete 3MF")?;
        return Err(err);
    }
    println!(
        "Wrote {} solid objects, {} triangles (mm, Z up)",
        parts.len(),
        parts.iter().map(|p| p.faces.len()).sum::<usize>()
    );
    Ok(())
}
