mod drawing;

use glam::{DMat4, DVec3};
use gltf::{buffer::Source, mesh::Mode, Gltf};
use std::{collections::HashSet, env, fs, io::Write, path::Path, process::ExitCode};

type Triangle = [DVec3; 3];
const USAGE: &str = "Usage: part-drawing PART.glb -o NEW.svg\nStatic triangle mesh, overall dimensions in millimeters, third-angle projection.";

// The glTF utility reader assumes a nonzero count and a correctly typed,
// in-bounds stream. Reject malformed geometry before constructing its iterator.
fn check_stream(a: gltf::Accessor<'_>, positions: bool) -> Result<(), String> {
    use gltf::accessor::{DataType as T, Dimensions as D};
    let valid = if positions {
        a.dimensions() == D::Vec3 && a.data_type() == T::F32
    } else {
        a.dimensions() == D::Scalar && matches!(a.data_type(), T::U8 | T::U16 | T::U32)
    };
    if !valid || a.normalized() || a.count() == 0 || a.sparse().is_some() {
        return Err("expected nonsparse float VEC3 positions and unsigned scalar indices with positive counts".into());
    }
    let view = a.view().ok_or("missing geometry buffer view")?;
    let stride = view.stride().unwrap_or(a.size());
    let end = (a.count() - 1)
        .checked_mul(stride)
        .and_then(|n| n.checked_add(a.offset()))
        .and_then(|n| n.checked_add(a.size()));
    if stride < a.size()
        || stride % a.data_type().size() != 0
        || !view
            .offset()
            .checked_add(view.length())
            .is_some_and(|n| n <= view.buffer().length())
        || !end.is_some_and(|n| n <= view.length())
    {
        return Err("invalid geometry stride or buffer range".into());
    }
    Ok(())
}

fn load(bytes: &[u8]) -> Result<Vec<Triangle>, String> {
    let file = Gltf::from_slice(bytes).map_err(|e| format!("invalid or unsupported GLB: {e}"))?;
    let data = file
        .blob
        .as_deref()
        .ok_or("expected a GLB with embedded geometry")?;
    if file
        .buffers()
        .any(|b| !matches!(b.source(), Source::Bin) || b.length() > data.len())
    {
        return Err("external or truncated buffer".into());
    }
    if file.animations().next().is_some()
        || file.skins().next().is_some()
        || file.extensions_used().any(|e| {
            matches!(
                e,
                "EXT_mesh_gpu_instancing"
                    | "EXT_meshopt_compression"
                    | "KHR_draco_mesh_compression"
                    | "KHR_mesh_quantization"
                    | "MSFT_lod"
            )
        })
    {
        return Err(
            "export static, unpacked triangles without animation, instancing or LOD".into(),
        );
    }
    let scene = file
        .default_scene()
        .or_else(|| {
            (file.scenes().len() == 1)
                .then(|| file.scenes().next())
                .flatten()
        })
        .ok_or("expected a default scene or a single scene")?;
    let mut todo: Vec<_> = scene.nodes().map(|n| (n, DMat4::IDENTITY)).collect();
    let mut visited = HashSet::new();
    let mut tris = Vec::new();
    while let Some((node, parent)) = todo.pop() {
        if !visited.insert(node.index()) {
            return Err("cyclic or repeated scene node".into());
        }
        let local = node
            .transform()
            .matrix()
            .map(|column| column.map(f64::from));
        let world = parent * DMat4::from_cols_array_2d(&local);
        todo.extend(node.children().map(|n| (n, world)));
        let Some(mesh) = node.mesh() else { continue };
        for prim in mesh.primitives() {
            if prim.mode() != Mode::Triangles || prim.morph_targets().next().is_some() {
                return Err("only static TRIANGLES primitives supported".into());
            }
            check_stream(
                prim.get(&gltf::Semantic::Positions)
                    .ok_or("missing POSITION")?,
                true,
            )?;
            if let Some(indices) = prim.indices() {
                check_stream(indices, false)?;
            }
            let reader = prim.reader(|_| Some(data));
            let points: Vec<_> = reader
                .read_positions()
                .ok_or("missing or invalid positions")?
                .map(|p| world.transform_point3(DVec3::from_array(p.map(f64::from))))
                .collect();
            if !points.iter().all(|p| p.is_finite()) {
                return Err("non-finite coordinates".into());
            }
            let ids: Vec<_> = if prim.indices().is_some() {
                reader
                    .read_indices()
                    .ok_or("invalid index stream")?
                    .into_u32()
                    .collect()
            } else {
                (0..points.len() as u32).collect()
            };
            if ids.len() % 3 != 0 {
                return Err("incomplete triangle".into());
            }
            for face in ids.chunks_exact(3) {
                let point = |i: usize| {
                    points
                        .get(face[i] as usize)
                        .copied()
                        .ok_or("vertex index out of range")
                };
                let mut tri = [point(0)?, point(1)?, point(2)?];
                if world.determinant() < 0. {
                    tri.swap(1, 2)
                }
                tris.push(tri);
            }
        }
    }
    Ok(tris)
}

fn run() -> Result<(), String> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    if args.len() != 3
        || args[1] != "-o"
        || !Path::new(&args[2])
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("svg"))
    {
        return Err(USAGE.into());
    }
    let input = fs::read(&args[0]).map_err(|e| format!("reading {:?}: {e}", args[0]))?;
    let svg = drawing::sheet(load(&input)?)?;
    let mut output = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&args[2])
        .map_err(|e| format!("creating {:?}: {e}", args[2]))?;
    if let Err(e) = output
        .write_all(svg.as_bytes())
        .and_then(|_| output.sync_all())
    {
        drop(output);
        let _ = fs::remove_file(&args[2]);
        return Err(format!("writing drawing: {e}"));
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("part-drawing: {e}");
            ExitCode::FAILURE
        }
    }
}
