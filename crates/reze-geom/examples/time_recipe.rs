//! Times one recipe: `cargo run --release -p reze-geom --example time_recipe FILE.json [repeats]`.
fn main() {
    let mut args = std::env::args().skip(1);
    let file = args.next().expect("a file with one create_mesh command or recipe");
    let repeats = args.next().map_or(5, |n| n.parse().expect("repeats is a number"));
    let text = std::fs::read_to_string(file).expect("readable file");
    let mut v: serde_json::Value = serde_json::from_str(text.trim()).expect("valid JSON");
    if v.get("recipe").is_some() {
        v = v["recipe"].take();
    }
    let op: reze_ops::GeomOp = serde_json::from_value(v).expect("valid recipe");
    for _ in 0..repeats {
        let t = std::time::Instant::now();
        let (mesh, notes) = reze_geom::eval_geom_op(&op, true).expect("builds");
        let ms = t.elapsed().as_secs_f64() * 1e3;
        println!("{ms:.2} ms, {} triangles, {} notes, print {:016x}", mesh.indices.len(), notes.len(), print_of(&mesh));
    }
}

/// The same number for the same mesh, bit for bit.
fn print_of(mesh: &reze_types::MeshData) -> u64 {
    use std::hash::Hasher;
    let mut h = std::hash::DefaultHasher::new();
    mesh.indices.iter().flatten().for_each(|&i| h.write_u32(i));
    let reals = mesh.positions.iter().flatten().chain(mesh.normals.iter().flatten());
    reals.chain(mesh.uvs.iter().flatten()).for_each(|x| h.write_u32(x.to_bits()));
    h.finish()
}

