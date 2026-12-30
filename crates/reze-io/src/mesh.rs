//! Geometry helpers, and one material of a file as a single engine mesh (for `import` in .rz).

use std::{collections::HashMap, hash::{BuildHasherDefault, Hasher}, path::Path, sync::{Arc, Mutex}};

use glam::{DVec3, Vec3};
use rayon::prelude::*;
use reze_types::{MeshData,MaterialDef};
use sha2::{Digest, Sha256};

use crate::{load, normal_matrix, Model, Options, Prim};

pub(crate) fn face_normal(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> [f32; 3] {
    let d = |p: [f32; 3]| DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64);
    let n = (d(b) - d(a)).cross(d(c) - d(a)).normalize_or_zero();
    if n == DVec3::ZERO { [0.0, 1.0, 0.0] } else { [n.x as f32, n.y as f32, n.z as f32] }
}

/// For a file without normals: smooth across edges flatter than 40 degrees, sharp elsewhere.
/// Vertices on a sharp edge are split. A mesh that has normals is left exactly as it is.
pub(crate) fn fill_normals(p: &mut Prim) {
    if !p.normals.is_empty() || p.indices.is_empty() {
        return;
    }
    let tris: Vec<Vec3> = p
        .indices
        .par_chunks_exact(3)
        .with_min_len(1 << 12)
        .map(|t| {
            let [a, b, c] = [0, 1, 2].map(|i| Vec3::from_array(p.positions[t[i] as usize]));
            (b - a).cross(c - a)
        })
        .collect();
    // corners around each vertex
    let mut start = vec![0u32; p.positions.len() + 1];
    for &i in &p.indices {
        start[i as usize + 1] += 1;
    }
    for i in 1..start.len() {
        start[i] += start[i - 1];
    }
    let mut fill = start.clone();
    let mut around = vec![0u32; p.indices.len()];
    for (corner, &i) in p.indices.iter().enumerate() {
        around[fill[i as usize] as usize] = corner as u32;
        fill[i as usize] += 1;
    }
    let cos = 40f32.to_radians().cos();
    let smooth: Vec<[f32; 3]> = (0..p.indices.len())
        .into_par_iter()
        .with_min_len(1 << 12)
        .map(|corner| {
            let v = p.indices[corner] as usize;
            let own = tris[corner / 3].normalize_or_zero();
            let sum: Vec3 = around[start[v] as usize..start[v + 1] as usize]
                .iter()
                .map(|&c| tris[c as usize / 3])
                .filter(|n| n.normalize_or_zero().dot(own) >= cos)
                .sum();
            let n = sum.normalize_or_zero();
            if n == Vec3::ZERO { [0.0, 1.0, 0.0] } else { n.to_array() }
        })
        .collect();
    let mut normals = vec![[0.0, 1.0, 0.0]; p.positions.len()];
    let mut set = vec![false; p.positions.len()];
    let mut extra: Vec<Vec<u32>> = vec![Vec::new(); p.positions.len()];
    let mut source: Vec<u32> = Vec::new();
    let count = p.positions.len();
    for (corner, n) in smooth.into_iter().enumerate() {
        let v = p.indices[corner] as usize;
        if !set[v] {
            set[v] = true;
            normals[v] = n;
        } else if normals[v] != n {
            let found = extra[v].iter().copied().find(|&e| normals[e as usize] == n);
            p.indices[corner] = found.unwrap_or_else(|| {
                let e = (count + source.len()) as u32;
                source.push(v as u32);
                normals.push(n);
                extra[v].push(e);
                e
            });
        }
    }
    fn grow<T: Copy>(stream: &mut Vec<T>, source: &[u32]) {
        if !stream.is_empty() {
            for &v in source {
                stream.push(stream[v as usize]);
            }
        }
    }
    grow(&mut p.positions, &source);
    grow(&mut p.uvs, &source);
    grow(&mut p.uvs1, &source);
    grow(&mut p.colors, &source);
    grow(&mut p.tangents, &source);
    grow(&mut p.joints, &source);
    grow(&mut p.weights, &source);
    p.normals = normals;
}

/// Every edge is used once in each direction, matching vertices by position.
fn watertight(m: &MeshData) -> bool {
    if m.indices.is_empty() {
        return false;
    }
    // A closed triangulation typically has about half as many points as faces.
    // Imported normals and UV splits can give a single point many vertex records.
    let capacity = m.positions.len().min(m.indices.len() / 2 + 2);
    let mut ids: HashMap<(i64, i64, i64), u32, BuildHasherDefault<PointHasher>> =
        HashMap::with_capacity_and_hasher(capacity, Default::default());
    let weld: Vec<u32> = m
        .positions
        .iter()
        .map(|p| {
            let next = ids.len() as u32;
            *ids.entry(p.map(|v| (v as f64 * 1e5).round() as i64).into()).or_insert(next)
        })
        .collect();
    let points = ids.len();
    drop(ids);
    // Bucket by the lower endpoint. Only the handful of neighbours of one
    // point need sorting together, even when the mesh has millions of edges.
    let edges = || m.indices.iter().flat_map(|t| {
        let [a, b, c] = t.map(|v| weld[v as usize]);
        [(a, b), (b, c), (c, a)]
    });
    let mut offsets = vec![0usize; points + 1];
    for (a, b) in edges() {
        offsets[a.min(b) as usize] += 1;
    }
    for i in 1..offsets.len() {
        offsets[i] += offsets[i - 1];
    }
    // Fill backwards from the end of each bucket, leaving its start in offsets.
    let mut sides = vec![(0u32, false); offsets[points]];
    for (a, b) in edges() {
        let at = &mut offsets[a.min(b) as usize];
        *at -= 1;
        sides[*at] = (a.max(b), a < b);
    }
    for (point, span) in offsets.windows(2).enumerate() {
        let bucket = &mut sides[span[0]..span[1]];
        bucket.sort_unstable();
        for group in bucket.chunk_by(|a, b| a.0 == b.0) {
            // A collapsed edge is its own reverse, but only once.
            if group[0].0 as usize == point {
                if group.len() != 1 {
                    return false;
                }
            } else if group.len() != 2 || group[0].1 == group[1].1 {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod edge_tests {
    use super::*;

    #[test]
    fn splits_winding_and_collapsed_edges_keep_the_import_rules() {
        let mut m = MeshData {
            positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [0., 0., 1.], [0.000004, 0., 0.]],
            ..MeshData::default()
        };
        assert!(!watertight(&m));
        m.indices = vec![[0, 2, 1], [4, 1, 3], [2, 0, 3], [1, 2, 3]];
        assert!(watertight(&m));
        m.positions[4][0] = 0.000006;
        assert!(!watertight(&m));
        m.positions[4][0] = 0.;
        m.indices[2].swap(1, 2);
        assert!(!watertight(&m));
        m.indices[2].swap(1, 2);
        m.indices.extend_from_within(..);
        assert!(!watertight(&m));
        m.indices = vec![[0, 4, 1]];
        assert!(watertight(&m));
        m.indices.push([0, 4, 2]);
        assert!(!watertight(&m));
    }

    #[test]
    fn fan_with_many_neighbours_and_one_missing_face() {
        let mut m = MeshData::default();
        m.positions.extend((0..4098).map(|i| [i as f32, 0., 0.]));
        for a in 2..4098 {
            let b = if a == 4097 { 2 } else { a + 1 };
            m.indices.extend([[0, a, b], [1, b, a]]);
        }
        assert!(watertight(&m));
        m.indices.pop();
        assert!(!watertight(&m));
    }
}

#[derive(Default)]
struct PointHasher(u64);

impl Hasher for PointHasher {
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 29)
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_i64(b as i64);
        }
    }
    fn write_i64(&mut self, x: i64) {
        let h = (self.0.rotate_left(23) ^ x as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0 = h ^ (h >> 32);
    }
}

type CacheKey = (std::path::PathBuf, Options);
type CacheEntry = (CacheKey, reze_files::Read, Arc<Model>);
static CACHE: Mutex<Vec<Arc<CacheEntry>>> = Mutex::new(Vec::new());

fn cache_key(path: &Path, options: Options) -> CacheKey {
    // Two native filenames can have the same lossy display text.
    (std::path::absolute(path).unwrap_or_else(|_| path.to_owned()), options)
}

/// Models already opened by this process, so a file with many materials is read once.
pub(crate) fn cached(path: &Path, options: Options) -> Result<Arc<Model>, String> {
    cached_with(path, options, || load(path, options)).map(|entry| entry.2.clone())
}

fn cached_with(
    path: &Path,
    options: Options,
    read_model: impl FnOnce() -> Result<Model, String>,
) -> Result<Arc<CacheEntry>, String> {
    std::fs::metadata(path).map_err(|e| format!("cannot open '{}': {e}; check the path", path.display()))?;
    let key = cache_key(path, options);

    // Never hold the cache across I/O or decoding. A Rayon worker needed by
    // the decoder may itself be waiting for the model cache.
    let hit = CACHE.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|e| e.0 == key).cloned();
    if let Some(entry) = hit {
        if entry.1.iter().all(|(p, held)| reze_files::digest(p).ok() == *held) {
            entry.1.keys().for_each(reze_files::used);
            return Ok(entry);
        }
    }
    let (model, read) = reze_files::noting(read_model);
    Ok(publish(key, read, model?))
}

/// A plain GLB can supply its file recipe with a complete model directly.
/// Bind it to the bytes we decoded, never to a newer file at the same path.
pub(crate) fn remember_glb(path: &Path, options: Options, file: &[u8], model: Model) {
    let Ok(full) = std::path::absolute(path) else { return };
    let read = reze_files::Read::from([(full, Some(reze_files::digest_bytes(file)))]);
    publish(cache_key(path, options), read, model);
}

fn publish(key: CacheKey, read: reze_files::Read, model: Model) -> Arc<CacheEntry> {
    let entry = Arc::new((key, read, Arc::new(model)));
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(at) = cache.iter().position(|e| e.0 == entry.0) {
        // A concurrent miss may already have published this exact version.
        if cache[at].1 == entry.1 {
            return cache[at].clone();
        }
        cache.remove(at);
    }
    if cache.len() >= 8 {
        cache.remove(0);
    }
    cache.push(entry.clone());
    entry
}

/// Names what the model in `path` is made from: the file and every file it pulls in, by content.
pub fn stamp(path: &Path, options: Options) -> Result<String, String> {
    // The cache has just verified these digests. Noting the paths again would
    // re-read recently written inputs and could stamp a different version.
    let entry = cached_with(path, options, || load(path, options))?;
    let mut hash = Sha256::new();
    for held in entry.1.values() {
        hash.update(held.unwrap_or_default());
    }
    Ok(format!("{:x}", hash.finalize()))
}

/// Every triangle of the file that uses `material`, placed where the file places it, as one mesh.
/// Normals from the file are carried over, turned with their node; a mirrored node flips winding.
pub fn load_part(path: &Path, material: Option<usize>, options: Options) -> Result<MeshData, String> {
    let model = cached(path, options)?;
    load_part_from_model(&model,material,false)
}
pub(crate) fn load_part_from_model(model:&Model,material:Option<usize>,strict:bool)->Result<MeshData,String>{
    let mut out = MeshData::default();
    let mut stream_shape=None;
    let placed=model.placed();
    // No material asked for and every triangle has one: the whole file, never a silently empty mesh.
    let all = !strict && material.is_none() && !used_materials(model).contains(&None);
    let carry_uv1=placed.iter().any(|(m,_)|model.meshes[*m].prims.iter().any(|p|(all||p.material==material)&&!p.uvs1.is_empty()));
    let label=material.and_then(|i|model.materials.get(i)).map(|m|m.name.as_str()).unwrap_or("default");
    for (m, matrix) in placed {
        let turn = normal_matrix(matrix);
        let flipped = matrix.determinant() < 0.0;
        for p in model.meshes[m].prims.iter().filter(|p| all || p.material == material) {
            if carry_uv1&&p.uvs1.is_empty(){return Err(format!("material '{label}': mixed source UV1 streams cannot be merged losslessly"))}
            if strict {
                // A merged part has one value per vertex for each optional stream.
                // Missing UV1 is never replaced with UV0 or synthesized zeros.
                let shape=(!p.uvs1.is_empty(),!p.tangents.is_empty(),!p.colors.is_empty(),!p.uvs.is_empty());
                if stream_shape.is_some_and(|prior|prior!=shape){return Err(format!("material '{label}': mixed source UV0/UV1/tangent/color streams cannot be merged losslessly"))}
                stream_shape=Some(shape);
                if p.uvs.iter().chain(&p.uvs1).flatten().any(|x|!x.is_finite()){return Err(format!("material '{label}': nonfinite UV0/UV1"))}
                if !matrix.is_finite()||!matrix.determinant().is_finite()||matrix.determinant().abs()<1e-18{return Err(format!("material '{label}': unsupported singular/nonfinite placement"))}
            }
            let mut filled;
            let p = if p.normals.is_empty() {
                filled = p.clone();
                fill_normals(&mut filled);
                &filled
            } else {
                p
            };
            if strict&&out.positions.len().checked_add(p.positions.len()).is_none_or(|n|n>u32::MAX as usize){return Err(format!("material '{label}': imported part vertex budget overflow"))}
            let base = out.positions.len() as u32;
            let same = matrix == glam::DMat4::IDENTITY;
            if same {
                out.positions.extend_from_slice(&p.positions);
                out.normals.extend_from_slice(&p.normals);
            } else {
                out.positions.par_extend(p.positions.par_iter().with_min_len(1 << 13).map(|v| {
                    matrix.transform_point3(DVec3::new(v[0] as f64, v[1] as f64, v[2] as f64)).as_vec3().to_array()
                }));
                out.normals.par_extend(p.normals.par_iter().with_min_len(1 << 13).map(|v| {
                    let n = (turn * DVec3::new(v[0] as f64, v[1] as f64, v[2] as f64)).normalize_or_zero();
                    if n == DVec3::ZERO { [0.0, 1.0, 0.0] } else { n.as_vec3().to_array() }
                }));
            }
            if p.uvs.is_empty() {
                out.uvs.resize(out.positions.len(), [0.0; 2]);
            } else {
                out.uvs.extend_from_slice(&p.uvs);
            }
            if carry_uv1{out.uvs1.extend_from_slice(&p.uvs1);}
            // A missing COLOR_0 multiplies the material by opaque white. Only
            // allocate a stream once a selected primitive supplies paint.
            if !p.colors.is_empty() {
                let first = out.positions.len() - p.positions.len();
                if !strict {
                    if let Some(i) = p.colors.iter().position(|c| c.iter().any(|v| !(0.0..=1.0).contains(v))) {
                        return Err(format!("material '{label}': invalid vertex color at vertex {}", first + i));
                    }
                }
                out.colors.resize(first, [1.0; 4]);
                out.colors.extend_from_slice(&p.colors);
            } else if !out.colors.is_empty() {
                out.colors.resize(out.positions.len(), [1.0; 4]);
            }
            if strict {
                if same {out.tangents.extend_from_slice(&p.tangents)} else {
                    for (i,t) in p.tangents.iter().enumerate(){
                        let v=matrix.transform_vector3(DVec3::new(t[0]as f64,t[1]as f64,t[2]as f64));
                        let n=DVec3::from_array(out.normals[base as usize+i].map(f64::from));
                        let v=(v-n*v.dot(n)).normalize_or_zero();
                        if v==DVec3::ZERO{return Err(format!("material '{label}': invalid transformed tangent"))}
                        out.tangents.push([v.x as f32,v.y as f32,v.z as f32,t[3]*if flipped{-1.}else{1.}]);
                    }
                }
            }
            out.indices.par_extend(p.indices.par_chunks_exact(3).with_min_len(1 << 13).map(|t| {
                let (b, c) = if flipped { (t[2], t[1]) } else { (t[1], t[2]) };
                [base + t[0], base + b, base + c]
            }));
        }
    }
    if !strict && out.indices.is_empty() {
        return Err(format!("no triangles for material {material:?}; the file has materials {:?}", used_materials(model)));
    }
    out.mat_slots = vec![0; out.indices.len()];
    out.closed = watertight(&out);
    if strict{out.validate().map_err(|e|format!("material '{label}': {}",e.message))?;}
    Ok(out)
}

/// One material of a file: what it looks like, the box its triangles fill, and if they are watertight.
pub struct PartMaterial {
    pub material: Option<usize>,
    pub look: Option<crate::Material>,
    pub lo: [f64; 3],
    pub hi: [f64; 3],
    pub closed: bool,
    /// Indexed geometry the loader already built to measure this part.
    pub vertices: usize,
    pub triangles: usize,
}

pub fn part_materials(path: &Path, options: Options) -> Result<Vec<PartMaterial>, String> {
    let model = cached(path, options)?;
    part_materials_from_model(&model)
}
fn used_materials(model:&Model)->Vec<Option<usize>>{
    let mut used: Vec<Option<usize>> = Vec::new();
    for (m, _) in model.placed() {
        for p in model.meshes[m].prims.iter().filter(|p| !p.indices.is_empty()) {
            if !used.contains(&p.material) {
                used.push(p.material);
            }
        }
    }
    used
}
pub(crate) fn part_materials_from_model(model:&Model)->Result<Vec<PartMaterial>,String>{
    used_materials(model).into_iter()
        .map(|material| {
            let mesh = load_part_from_model(model, material, false)?;
            let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
            for p in &mesh.positions {
                for i in 0..3 {
                    lo[i] = lo[i].min(p[i] as f64);
                    hi[i] = hi[i].max(p[i] as f64);
                }
            }
            Ok(PartMaterial { material, look: material.map(|m| model.materials[m].clone()), lo, hi, closed: mesh.closed,
                vertices: mesh.positions.len(), triangles: mesh.indices.len() })
        })
        .collect()
}

/// One immutable static material part, using geometry from the exact same
/// captured glTF document and buffers as its material descriptor.
pub struct CapturedPart{pub material:Option<usize>,pub look:MaterialDef,pub mesh:MeshData}
pub enum ScriptImportParts{Legacy(Vec<PartMaterial>),Captured(Vec<CapturedPart>)}
pub(crate) fn captured_parts_from_model(model:&Model,materials:&[MaterialDef])->Result<Vec<CapturedPart>,String>{
    used_materials(model).into_iter().map(|material|{
        let look=match material{
            Some(i)=>materials.get(i).ok_or("missing parsed material")?.clone(),
            None=>MaterialDef{id:"default_gltf".into(),base_color:[1.;4],metallic:1.,roughness:1.,..Default::default()},
        };
        let mesh=load_part_from_model(model,material,true)?;
        Ok(CapturedPart{material,look,mesh})
    }).collect()
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use std::{fs, sync::mpsc, time::Duration};

    #[test]
    fn a_plain_glb_capture_supplies_the_model_for_the_file_recipe() {
        let file = std::env::temp_dir().join(format!("reze_cache_capture_{}.glb", std::process::id()));
        let options = Options { unit: Some(2.), ..Default::default() };
        let triangle = Prim {
            positions: vec![[0.; 3], [1., 0., 0.], [0., 1., 0.]],
            indices: vec![0, 1, 2],
            ..Default::default()
        };
        let mut source = Model {
            meshes: vec![crate::Mesh { prims: vec![triangle], ..Default::default() }],
            nodes: vec![crate::Node { mesh: Some(0), ..Default::default() }],
            ..Default::default()
        };
        crate::write_glb(&source, &file).unwrap();
        let ScriptImportParts::Legacy(parts) = crate::capture_script_parts(&file, options).unwrap() else {
            panic!("expected a file recipe");
        };
        assert_eq!(parts[0].hi, [2., 2., 0.]);
        let miss = || Err("decoded the same GLB twice".to_owned());
        let (warm, read) = reze_files::noting(|| cached_with(&file, options, miss).unwrap());
        assert_eq!(read[&file], Some(reze_files::digest_bytes(&fs::read(&file).unwrap())));
        assert_eq!(warm.2.bounds().unwrap().1, [2., 2., 0.]);
        assert!(cached_with(&file, Options::default(), miss).is_err());

        let (old, noted) = reze_files::noting(|| stamp(&file, options).unwrap());
        assert_eq!(noted, read);
        assert_eq!(old, format!("{:x}", Sha256::digest(read[&file].unwrap())));
        source.meshes[0].prims[0].positions[1][0] = 3.;
        crate::write_glb(&source, &file).unwrap();
        assert_ne!(stamp(&file, options).unwrap(), old);
        assert_eq!(load_part(&file, None, options).unwrap().bounds().1, [6., 2., 0.]);

        // Material capture skips unused images. It must not replace a complete model.
        source.images.push(crate::Image {
            name: "extra".to_owned(),
            mime: "image/png",
            data: include_bytes!("../../reze-types/tests/tiny.png").to_vec(),
        });
        crate::write_glb(&source, &file).unwrap();
        crate::capture_script_parts(&file, options).unwrap();
        assert_eq!(cached(&file, options).unwrap().images.len(), 1);
        fs::remove_file(file).unwrap();
    }

    #[test]
    fn rayon_worker_can_import_during_a_cache_miss() {
        let file = std::env::temp_dir().join(format!("reze_cache_worker_{}.obj", std::process::id()));
        fs::write(&file, "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        let options = Options::default();
        let (tx, rx) = mpsc::channel();
        let mut worker_model = None;
        let model = cached_with(&file, options, || {
            // The caller may need this very worker for parallel parsing.
            let path = file.clone();
            rayon::spawn(move || {
                let _ = tx.send(cached(&path, options));
            });
            let result = rx.recv_timeout(Duration::from_secs(5)).expect("worker blocked on model cache");
            worker_model = Some(result?);
            load(&file, options)
        })
        .unwrap();
        assert!(Arc::ptr_eq(&model.2, &worker_model.unwrap()));
        assert!(Arc::ptr_eq(&model.2, &cached(&file, options).unwrap()));
        fs::write(&file, "v 0 0 0\nv 2 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        let changed = cached(&file, options).unwrap();
        assert_eq!(changed.bounds().unwrap().1, [2., 1., 0.]);
        fs::remove_file(file).unwrap();
    }

    #[test]
    fn cache_hits_record_dependencies_and_reload_edited_materials() {
        let dir = std::env::temp_dir().join(format!("reze_cache_deps_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("mesh.obj");
        let mtl = dir.join("paint.mtl");
        let obj = "mtllib paint.mtl\nv 0 0 0\nv 1 0 0\nv 0 1 0\nusemtl paint\nf 1 2 3\n";
        fs::write(&file, obj).unwrap();
        fs::write(&mtl, "newmtl paint\nKd 1 0 0\n").unwrap();
        let options = Options::default();
        let (cold, read) = reze_files::noting(|| cached(&file, options).unwrap());
        assert!(read.contains_key(&file) && read.contains_key(&mtl));
        let (warm, again) = reze_files::noting(|| cached(&file, options).unwrap());
        assert!(Arc::ptr_eq(&cold, &warm));
        assert_eq!(read, again);
        let red = stamp(&file, options).unwrap();
        fs::write(&mtl, "newmtl paint\nKd 0 1 0\n").unwrap();
        assert_ne!(red, stamp(&file, options).unwrap());
        assert_eq!(cached(&file, options).unwrap().materials[0].base_color, [0., 1., 0., 1.]);
        fs::remove_file(file).unwrap();
        fs::remove_file(mtl).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
