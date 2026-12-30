//! Builds the shapes and textures of a whole script on all cores before its commands run.
//!
//! Commands still run one by one and in order; they only pick up work that is already done.
//! Anything that cannot be worked out early (or fails) is left for the command itself, so
//! results, messages and counters are the same with or without this step.

use crate::{disk_cache, tex_handler, SceneStore};
use rayon::prelude::*;
use reze_geom::{eval_geom_op, known::Known};
use reze_ops::GeomOp;
use reze_protocol::Request;
use reze_tex::MeshBakeOptions;
use reze_types::{GeneratedTextureMaps, MeshData, RezeResult, TextureDef};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

pub type Shape = (MeshData, Vec<String>);

/// Finished shapes by recipe, each used once.
#[derive(Default, Clone)]
pub struct Shapes(HashMap<String, Shape>, Option<Kept>, HashMap<[u8; 32], Arc<GeneratedTextureMaps>>);

/// Shapes held from one build to the next by a long-running host.
#[derive(Default, Clone)]
struct Kept {
    done: HashMap<String, Shape>,
    /// Recipes of the shapes made, in order.
    built: Vec<String>,
    reused: usize,
}

fn key(recipe: &GeomOp, closed: bool) -> Option<String> {
    Some(format!("{closed}{}", serde_json::to_string(recipe).ok()?))
}

impl Shapes {
    pub fn build(&mut self, recipe: &GeomOp, closed: bool) -> RezeResult<Shape> {
        if let Some(kept) = &mut self.1 {
            let k = key(recipe, closed).unwrap_or_default();
            if let Some(done) = kept.done.get(&k) {
                kept.reused += 1;
                return Ok(done.clone());
            }
            let done = match self.0.remove(&k) {
                Some(done) => done,
                None => eval_geom_op(recipe, closed)?,
            };
            kept.built.push(k.clone());
            kept.done.insert(k, done.clone());
            return Ok(done);
        }
        if !self.0.is_empty() {
            if let Some(done) = key(recipe, closed).and_then(|k| self.0.remove(&k)) {
                return Ok(done);
            }
        }
        eval_geom_op(recipe, closed)
    }

    /// Undoes the counting of a build which is thrown away, back to [`SceneStore::shape_counts`] as it was.
    /// Its shapes stay ready, and count as made when the replay takes them.
    pub(crate) fn rewind(&mut self, (built, reused): (usize, usize)) {
        if let Some(kept) = &mut self.1 {
            for k in kept.built.split_off(built) {
                if let Some(shape) = kept.done.remove(&k) {
                    self.0.insert(k, shape);
                }
            }
            kept.reused = reused;
        }
    }

    fn ready(&self, recipe: &GeomOp, closed: bool) -> Option<&Shape> {
        let k = key(recipe, closed)?;
        self.0.get(&k).or_else(|| self.1.as_ref()?.done.get(&k))
    }

    /// The pictures baked onto a mesh: made ahead, kept on disk, or made now.
    pub(crate) fn baked(&self, name: &str, mesh: &MeshData, opts: &MeshBakeOptions) -> RezeResult<Arc<GeneratedTextureMaps>> {
        let key = disk_cache::bake_key(mesh, opts);
        if let Some(maps) = key.and_then(|k| self.2.get(&k)) {
            return Ok(maps.clone());
        }
        disk_cache::bake(name, key, mesh, opts).map(Arc::new)
    }
}

/// One `bake_mesh_textures` command whose shape and look are known.
struct Bake<'a> {
    name: String,
    mesh: &'a MeshData,
    opts: MeshBakeOptions,
}

enum Job {
    Shape(String, GeomOp, bool),
    Texture(TextureDef),
}

/// Keep each scan and each small set of new pigments on one worker.
/// Other maps run independently. The two outer workers share
/// the Rayon pool for parallel rows and channels within each map.
fn group_maps(defs: Vec<TextureDef>) -> [Vec<Vec<TextureDef>>; 2] {
    let mut groups: Vec<Vec<TextureDef>> = Vec::new();
    let mut by_scan = HashMap::new();
    let mut by_grain = HashMap::new();
    for def in defs {
        let i = match reze_tex::scan::group_name(&def.recipe) {
            Some(name) => *by_scan.entry(name.to_owned()).or_insert(groups.len()),
            None => match reze_tex::pigments::key(&def) {
                Some(key) if disk_cache::missing_texture(&def) => {
                    let i = by_grain.entry(key).or_insert(groups.len());
                    if *i < groups.len() && groups[*i].len() == reze_tex::pigments::MAX {
                        *i = groups.len();
                    }
                    *i
                }
                _ => groups.len(),
            },
        };
        if i == groups.len() { groups.push(Vec::new()); }
        groups[i].push(def);
    }
    let mut workers = [Vec::new(), Vec::new()];
    let mut counts = [0, 0];
    for mut group in groups {
        // A large decode also supplies small previews. Never resample
        // from a fitted map, which would change the filtering.
        group.sort_by_key(|d| std::cmp::Reverse(d.size));
        let i = usize::from(counts[1] < counts[0]);
        counts[i] += group.len();
        workers[i].push(group);
    }
    workers
}

/// A small finish preview and its mesh bake read the same original
/// pictures. Pick up to two explicit, bounded requests. Expressions and
/// larger bakes keep the usual independent path.
fn scan_previews<'a>(parsed: &'a [Value], maps: &[TextureDef]) -> HashMap<&'a str, u32> {
    let previews: HashSet<_> = maps.iter()
        .filter(|d| d.size <= 128 && matches!(d.recipe, reze_types::TextureRecipe::Finish { .. })
            && reze_tex::scan::group_name(&d.recipe).is_some())
        .map(|d| d.id.as_str()).collect();
    if previews.is_empty() { return HashMap::new(); }
    parsed.iter().filter(|v| v["op"] == "bake_mesh_textures" && v["validate_only"] != true)
        .filter_map(|v| {
            let id = v["base_texture_id"].as_str()?;
            let size = u32::try_from(v["size"].as_u64()?).ok()?;
            (previews.contains(id) && matches!(size, 512 | 1024 | 2048)).then_some((id, size))
        }).take(2).collect()
}

fn bake_workers(largest: usize, count: usize, pool: usize) -> usize {
    // At most four 2048-square material bakes or one larger bake. Leave invalid
    // sizes to the ordinary validation path without overflowing here.
    let side = largest.clamp(1, reze_tex::MAX_TEXTURE_SIZE as usize);
    (4 * 2048 * 2048 / (side * side)).clamp(1, 8).min(pool).min(count)
}

#[cfg(test)]
mod scheduling_tests {
    use super::*;
    #[test]
    fn warm_jobs_skip_kept_shapes_and_deduplicate_nested_batches() {
        let sphere = |r: f64| -> GeomOp {
            serde_json::from_value(serde_json::json!({"op":"sphere","r":r})).unwrap()
        };
        let mut previous = SceneStore::new();
        previous.keep_warm(None);
        let original = previous.ahead.build(&sphere(0.2), true).unwrap();

        let mut next = SceneStore::new();
        next.keep_warm(Some(&mut previous));
        let batch = r#"{"op":"batch","ops":[
            {"op":"create_mesh","id":"a","recipe":{"op":"sphere","r":0.2}},
            {"op":"create_mesh","id":"b","recipe":{"op":"sphere","r":0.3}},
            {"op":"create_mesh","id":"c","recipe":{"op":"sphere","r":0.3}}
        ]}"#;
        let duplicate = r#"{"op":"create_mesh","id":"d","recipe":{"op":"sphere","r":0.3}}"#;
        let another = r#"{"op":"create_mesh","id":"e","recipe":{"op":"sphere","r":0.4}}"#;
        let known = Known::default();

        // The single outstanding shape takes the serial fast path.
        next.prepare_ahead_with(&[batch, duplicate], &known);
        assert!(next.ahead.0.is_empty());
        // With two distinct misses we prepare both and leave the hit alone.
        next.prepare_ahead_with(&[batch, duplicate, another], &known);
        assert_eq!(next.ahead.0.len(), 2);
        assert!(!next.ahead.0.contains_key(&key(&sphere(0.2), true).unwrap()));
        assert_eq!(next.ahead.build(&sphere(0.2), true).unwrap(), original);
        for r in [0.3, 0.4] {
            let recipe = sphere(r);
            assert_eq!(next.ahead.build(&recipe, true).unwrap(), eval_geom_op(&recipe, true).unwrap());
        }
        assert!(next.ahead.0.is_empty());
        assert_eq!(next.shape_counts(), (2, 1));
    }

    #[test]
    fn warm_jobs_resolve_widths_in_set_params_order() {
        let recipe = |w: f64| -> GeomOp {
            serde_json::from_value(serde_json::json!({"op":"box_pro","w":w,"h":0.2,"d":0.3})).unwrap()
        };
        let mut previous = SceneStore::new();
        previous.keep_warm(None);
        let original = previous.ahead.build(&recipe(0.25), true).unwrap();
        let mut next = SceneStore::new();
        next.keep_warm(Some(&mut previous));
        // Two misses keep the single-shape fast path from masking the result.
        next.prepare_ahead_with(&[
            r#"{"op":"set_params","params":{"w":0.25}}"#,
            r#"{"op":"create_mesh","id":"a","recipe":{"op":"box_pro","w":"$w","h":0.2,"d":0.3}}"#,
            r#"{"op":"set_params","params":{"w":0.5}}"#,
            r#"{"op":"create_mesh","id":"b","recipe":{"op":"box_pro","w":"$w","h":0.2,"d":0.3}}"#,
            r#"{"op":"set_params","params":{"w":0.75}}"#,
            r#"{"op":"create_mesh","id":"c","recipe":{"op":"box_pro","w":"$w","h":0.2,"d":0.3}}"#,
        ], &Known::default());
        assert_eq!(next.ahead.0.len(), 2);
        for w in [0.5, 0.75] {
            assert!(next.ahead.0.contains_key(&key(&recipe(w), true).unwrap()));
        }
        assert_eq!(next.ahead.build(&recipe(0.25), true).unwrap(), original);
        assert_eq!(next.shape_counts(), (0, 1));
    }

    #[test]
    fn group_matching_new_pigments_in_bounded_batches() {
        let wood = |n: u32, size, seed| TextureDef {
            id: n.to_string(), size, recipe: serde_json::from_value(serde_json::json!({
                "kind": "mat", "name": "wood", "repeat": 0.4,
                "colors": [[n as f32 * 0.1, 0.5, 0.25]], "seed": seed,
            })).unwrap(),
        };
        let groups = group_maps(vec![
            wood(1, 1024, 4u64), wood(2, 2048, 4), wood(3, 1024, 5),
            wood(4, 1024, 4), wood(5, 1024, 4), wood(6, 1024, 4),
            wood(7, 2048, 4), wood(8, 4096, 4), wood(9, 4096, 4),
        ]);
        let mut ids: Vec<Vec<_>> = groups.iter().flatten()
            .map(|g| g.iter().map(|d| d.id.as_str()).collect()).collect();
        ids.sort();
        assert_eq!(ids, [vec!["1", "4", "5"], vec!["2", "7"], vec!["3"], vec!["6"], vec!["8"], vec!["9"]]);
    }

    #[test]
    fn only_maps_from_the_same_scan_share_a_group() {
        let texture = |id: &str, name, path, size| TextureDef {
            id: id.into(), size, recipe: serde_json::from_value(serde_json::json!({
                "kind": "mat", "name": name, "path": path, "repeat": 1.0
            })).unwrap(),
        };
        let groups = group_maps(vec![
            texture("preview", "scan", "a", 64), texture("b", "scan", "b", 1024),
            texture("first", "scan", "a", 1024), texture("second", "scan", "a", 1024),
            texture("c", "paint", "a", 1024), texture("d", "paint", "a", 1024),
        ]);
        let mut ids: Vec<Vec<_>> = groups.iter().flatten()
            .map(|g| g.iter().map(|d| d.id.as_str()).collect()).collect();
        ids.sort();
        assert_eq!(ids, [vec!["b"], vec!["c"], vec!["d"], vec!["first", "second", "preview"]]);
    }

    #[test]
    fn only_two_matching_scan_finishes_can_prime_a_bake() {
        use serde_json::json;
        let preview = |id: &str, name: &str, size| TextureDef {
            id: id.into(), size, recipe: serde_json::from_value(json!({
                "kind":"finish", "layers":[], "base":{
                    "kind":"mat", "name":name, "path":id, "repeat":1.0
                }
            })).unwrap(),
        };
        let maps = [preview("paint", "paint", 64), preview("tile", "scan", 1024),
            preview("a", "scan", 64), preview("b", "scan", 64), preview("c", "scan", 128)];
        let bake = |id, size| json!({"op":"bake_mesh_textures", "base_texture_id":id, "size":size});
        let requests = [bake("paint", 512), bake("tile", 2048), bake("ghost", 1024),
            bake("a", 4096), bake("b", 777), bake("c", 1024), bake("b", 2048), bake("a", 512)];
        assert_eq!(scan_previews(&requests, &maps), HashMap::from([("b", 2048), ("c", 1024)]));
    }

    #[test]
    fn nested_scan_coats_are_large_even_for_thumbnail_recipes() {
        let paint = serde_json::json!({"kind":"mat", "name":"paint", "colors":[[0.1,0.2,0.3]], "repeat":0.5});
        let coat = |base: Value, look: Value| serde_json::json!({
            "kind":"finish", "base":base, "layers":[{"kind":"coat","coat":{
                "mask":{"ramp":{"dir":[0,1,0],"from":0.2,"to":0.4}}, "depth_m":0.001, "look":look
            }}]
        });
        let scan = serde_json::json!({"kind":"mat","name":"scan","path":"paintedmetal012","repeat":0.5});
        let nested = coat(paint.clone(), coat(paint.clone(), scan));
        let plain = coat(paint.clone(), paint);
        assert!(reze_tex::reads_images(&serde_json::from_value(nested).unwrap()));
        assert!(!reze_tex::reads_images(&serde_json::from_value(plain).unwrap()));
    }

    #[test]
    fn largest_image_caps_the_outer_workers() {
        assert_eq!(bake_workers(8192, 12, 32), 1);
        assert_eq!(bake_workers(4096, 12, 32), 1);
        assert_eq!(bake_workers(2048, 12, 32), 4);
        assert_eq!(bake_workers(1024, 12, 32), 8);
        assert_eq!(bake_workers(1024, 12, 2), 2);
        assert_eq!(bake_workers(1024, 1, 32), 1);
        assert_eq!(bake_workers(0, 1, 32), 1);
        assert_eq!(bake_workers(usize::MAX, 1, 32), 1);
    }
}

impl SceneStore {
    /// Takes over the finished shapes and textures of `old`, and keeps every shape from now on.
    pub fn keep_warm(&mut self, old: Option<&mut SceneStore>) {
        let mut kept = Kept::default();
        if let Some(old) = old {
            std::mem::swap(&mut self.texture_cache, &mut old.texture_cache);
            // a cap, so a long session cannot grow without end
            if let Some(k) = old.ahead.1.take().filter(|k| k.done.len() < 4096) {
                kept.done = k.done;
            }
        }
        self.ahead.1 = Some(kept);
    }

    /// (built, reused) shapes since [`SceneStore::keep_warm`].
    pub fn shape_counts(&self) -> (usize, usize) {
        self.ahead.1.as_ref().map_or((0, 0), |k| (k.built.len(), k.reused))
    }

    /// `lines`: the JSONL commands about to be run on this store.
    pub fn prepare_ahead(&mut self, lines: &[&str]) {
        let _tiles = reze_tex::tiles::Shared::new();
        self.prepare_ahead_with(lines, &Known::default());
        self.prepare_bakes(lines);
    }

    /// Bakes the looks of the shapes that [`SceneStore::prepare_ahead_with`] built, several at a time. A
    /// command finds its pictures by what they were made from, so a wrong guess here costs time only.
    pub fn prepare_bakes(&mut self, lines: &[&str]) {
        if !lines.iter().any(|l| l.contains("bake_mesh_textures")) {
            return;
        }
        self.bake_commands(lines.iter().filter_map(|l| serde_json::from_str::<Value>(l).ok()));
    }

    /// Prepare bakes from the same wire values used for shape preparation.
    pub fn prepare_bake_values(&mut self, commands: &[Value]) {
        if commands.iter().any(|c| c["op"] == "bake_mesh_textures") {
            self.bake_commands(commands);
        }
    }

    fn bake_commands<V: std::borrow::Borrow<Value>>(&mut self, commands: impl IntoIterator<Item = V>) {
        let mut params = self.state.params.clone();
        let mut meshes: HashMap<String, (GeomOp, bool)> = HashMap::new();
        let mut looks: HashMap<String, reze_types::TextureRecipe> = HashMap::new();
        let mut bakes: Vec<Bake> = Vec::new();
        for command in commands {
            let v = command.borrow();
            if let ("set_params", Some(p)) = (v["op"].as_str().unwrap_or_default(), v["params"].as_object()) {
                params.extend(p.iter().map(|(k, v)| (k.clone(), v.clone())));
            }
            if !["create_mesh", "create_texture", "bake_mesh_textures"].iter().any(|op| v["op"] == *op) {
                continue;
            }
            let Ok(v) = reze_expr::eval_expr_json(v, &params) else { continue };
            match serde_json::from_value(v) {
                Ok(
                    Request::CreateMesh { id, recipe, closed, .. }
                    | Request::CreateMeshEx { id, recipe, closed, .. }
                    | Request::CreateMeshUpsert { id, recipe, closed, .. },
                ) => {
                    meshes.insert(id, (recipe, closed));
                }
                Ok(Request::CreateTexture { id, recipe, .. }) => {
                    looks.insert(id, recipe);
                }
                Ok(Request::BakeMeshTextures {
                    mesh_id,
                    out_texture_id,
                    out_material_id,
                    base_texture_id,
                    size,
                    edge_wear,
                    cavity_ao,
                    height_weathering,
                    ground_y,
                    decals,
                    seed,
                }) => {
                    let Some((mesh, _)) = meshes.get(&mesh_id).and_then(|(r, closed)| self.ahead.ready(r, *closed)) else { continue };
                    let Some(look) = base_texture_id.as_ref().and_then(|b| looks.get(b)) else { continue };
                    let params = tex_handler::BakeMeshParams {
                        mesh_id: &mesh_id,
                        out_texture_id: &out_texture_id,
                        out_material_id: out_material_id.as_deref(),
                        base_texture_id: base_texture_id.as_deref(),
                        size,
                        edge_wear,
                        cavity_ao,
                        height_weathering,
                        ground_y,
                        decals: &decals,
                        seed,
                    };
                    let opts = tex_handler::bake_options(&params, look.clone());
                    bakes.push(Bake { name: out_texture_id, mesh, opts });
                }
                _ => {}
            }
        }
        // the largest first, so that the last one to finish is a small one
        bakes.sort_by_key(|b| std::cmp::Reverse((b.opts.size, b.mesh.indices.len())));
        let Some(largest) = bakes.first().map(|b| b.opts.size as usize) else { return };
        let _tiles = reze_tex::tiles::Shared::new();
        // A 4K source needs 64 MiB even for a 64 px recipe. Keep at most
        // two scans active, allowing the fit, shading and encoding passes to
        // use the entire pool. 4K and 8K outputs run one at a time.
        let hands = bake_workers(largest, bakes.len(), rayon::current_num_threads());
        let (pictures, other): (Vec<_>, Vec<_>) = bakes.into_iter()
            .partition(|b| reze_tex::reads_images(&b.opts.base_recipe));
        // Public preparation can run independently between live edits.
        // All workers in this pass share one snapshot of the source hashes.
        if !pictures.is_empty() {
            reze_files::new_build();
        }
        let (pic, next) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let (asked, done) = (Mutex::new(HashSet::new()), Mutex::new(HashMap::new()));
        let work = |scans: bool| {
            let take = || {
                if scans {
                    if let Some(b) = pictures.get(pic.fetch_add(1, Relaxed)) { return Some(b); }
                }
                other.get(next.fetch_add(1, Relaxed))
            };
            while let Some(b) = take() {
                let Some(key) = disk_cache::bake_key(b.mesh, &b.opts) else { continue };
                if !asked.lock().unwrap_or_else(|e| e.into_inner()).insert(key) {
                    continue;
                }
                // one that fails is left to its command, which says why
                if let Ok(maps) = disk_cache::bake(&b.name, Some(key), b.mesh, &b.opts) {
                    done.lock().unwrap_or_else(|e| e.into_inner()).insert(key, Arc::new(maps));
                }
            }
        };
        // These callers may wait for a shared tile. Keep them off the Rayon pool.
        std::thread::scope(|s| {
            for worker in 0..hands {
                let work = &work;
                s.spawn(move || work(worker < 2));
            }
        });
        self.ahead.2.extend(done.into_inner().unwrap_or_else(|e| e.into_inner()));
    }

    /// The same, reusing shapes that were already built to answer the script's questions.
    pub fn prepare_ahead_with(&mut self, lines: &[&str], known: &Known) {
        let parsed: Vec<Value> = lines.par_iter().filter_map(|l| serde_json::from_str(l).ok()).collect();
        self.prepare_ahead_values(&parsed, known);
    }

    /// Like `prepare_ahead_with`, for callers that have already parsed the wire commands.
    pub fn prepare_ahead_values(&mut self, parsed: &[Value], known: &Known) {
        // A lone mesh with no previously measured shapes takes the serial path
        // below anyway. Avoid decoding its full recipe and making a throwaway
        // key (notably large for an embedded height grid).
        if known.is_empty() {
            let mut meshes = 0;
            let needs_jobs = parsed.iter().any(|c| match c["op"].as_str() {
                Some("create_texture" | "batch") => true,
                Some("create_mesh") => {
                    meshes += 1;
                    meshes > 1
                }
                _ => false,
            });
            if !needs_jobs {
                return;
            }
        }
        // Hash current files before grouping jobs: one changed alias must
        // never populate another image's entry, even at an untried size.
        if parsed.iter().any(|c| matches!(c["op"].as_str(), Some("create_texture" | "batch"))) {
            reze_files::new_build();
        }
        let mut params = self.state.params.clone();
        let mut jobs = Vec::new();
        // Read the previous build's keys in place. Only new work needs a set.
        let kept = self.ahead.1.as_ref();
        let mut seen = HashSet::new();
        // A nested batch can set parameters used by subsequent commands.
        fn sets_params(c: &Value) -> bool {
            match c["op"].as_str() {
                Some("set_params") => true,
                Some("batch") => c["ops"].as_array().is_some_and(|ops| ops.iter().any(sets_params)),
                _ => false,
            }
        }
        if parsed.iter().any(sets_params) {
            for v in parsed {
                collect(v, &mut params, &mut jobs, &mut seen, kept, known);
            }
        } else {
            let found: Vec<Vec<Job>> = parsed
                .par_iter()
                .with_max_len(1)
                .map(|v| {
                    let mut jobs = Vec::new();
                    // Nested batches share this local set. The ordered pass below
                    // still removes repeats across top-level commands.
                    collect(v, &mut params.clone(), &mut jobs, &mut HashSet::new(), kept, known);
                    jobs
                })
                .collect();
            jobs.extend(found.into_iter().flatten().filter(|j| {
                match j {
                    Job::Shape(k, ..) => seen.insert(k.clone()),
                    // a picture that can not be read is reported by its own command
                    Job::Texture(def) => reze_tex::recipe_content_hash(def).is_ok_and(|k| seen.insert(k)),
                }
            }));
        }
        if known.is_empty() && (jobs.is_empty() || matches!(jobs[..], [Job::Shape(..)])) {
            return;
        }
        enum Done {
            Shape(String, Shape),
            Texture(TextureDef, reze_types::GeneratedTextureMaps),
        }
        let texture = |def: TextureDef, fits: Option<&reze_tex::scan::Fits>| {
            let maps = disk_cache::texture(&def, fits).ok()?;
            Some(Done::Texture(def, maps))
        };
        let build = |job| match job {
            Job::Shape(k, recipe, closed) => {
                eval_geom_op(&recipe, closed).ok().map(|s| Done::Shape(k, s))
            }
            Job::Texture(def) => texture(def, None),
        };
        let (mut small, mut large, mut oversized) = (Vec::new(), Vec::new(), Vec::new());
        for job in jobs {
            match job {
                Job::Texture(d) if d.size > 2048 => oversized.push(d),
                Job::Texture(d) if d.size >= 1024 || reze_tex::reads_images(&d.recipe) => large.push(d),
                other => small.push(other),
            }
        }
        let previews = scan_previews(parsed, &large);
        let [first, second] = group_maps(large);
        let serial = |groups: Vec<Vec<TextureDef>>| {
            let mut out = Vec::new();
            for mut group in groups {
                if group.len() > 1 && reze_tex::pigments::key(&group[0]).is_some() {
                    // The first miss pays for the common shading. Every
                    // result keeps its own cache record and command ID.
                    let mut colors = Vec::new();
                    for (i, d) in group.iter().enumerate() {
                        let result = disk_cache::texture_with(d, || {
                            if colors.is_empty() {
                                colors = reze_tex::pigments::generate(&group)?.into_iter().map(Some).collect();
                            }
                            Ok(colors[i].take().expect("each color requested once"))
                        });
                        if let Ok(maps) = result {
                            out.push(Done::Texture(d.clone(), maps));
                        }
                    }
                    continue;
                }
                let sizes = group.iter().map(|d| d.size);
                let fits = if let Some((i, &size)) = group.iter().enumerate()
                    .find_map(|(i, d)| Some((i, previews.get(d.id.as_str())?)))
                {
                    let fits = reze_tex::scan::Fits::new(sizes.chain([size])).with_bake(&group[i].id, size);
                    group[..=i].rotate_right(1);
                    Some(fits)
                } else {
                    (group.len() > 1).then(|| reze_tex::scan::Fits::new(sizes))
                };
                out.extend(group.into_iter().filter_map(|d| texture(d, fits.as_ref())));
            }
            out
        };
        let (done, (big, a, b)) = rayon::join(
            || small.into_par_iter().with_max_len(1).filter_map(build).collect::<Vec<_>>(),
            || {
                let big = oversized.into_iter().filter_map(|d| texture(d, None)).collect::<Vec<_>>();
                let (a, b) = rayon::join(|| serial(first), || serial(second));
                (big, a, b)
            },
        );
        for d in done.into_iter().chain(big).chain(a).chain(b) {
            match d {
                Done::Shape(k, s) => {
                    self.ahead.0.insert(k, s);
                }
                Done::Texture(def, maps) => self.texture_cache.add_prepared(&def, maps),
            }
        }
    }
}

fn collect(
    v: &Value,
    params: &mut std::collections::BTreeMap<String, Value>,
    jobs: &mut Vec<Job>,
    seen: &mut HashSet<String>,
    kept: Option<&Kept>,
    known: &Known,
) {
    match v["op"].as_str().unwrap_or_default() {
        "set_params" => {
            if let Some(p) = v["params"].as_object() {
                params.extend(p.iter().map(|(k, v)| (k.clone(), v.clone())));
            }
        }
        "batch" => {
            for sub in v["ops"].as_array().into_iter().flatten() {
                collect(sub, params, jobs, seen, kept, known);
            }
        }
        "create_mesh" | "create_texture" => {
            if v["validate_only"] == true {
                return;
            }
            let Ok(v) = reze_expr::eval_expr_json(v, params) else { return };
            let source = if known.is_empty() { Value::Null } else { v["recipe"].clone() };
            let warm = |k: &str| kept.is_some_and(|cache| cache.done.contains_key(k));
            match serde_json::from_value(v) {
                Ok(
                    Request::CreateMesh { mut recipe, closed, .. }
                    | Request::CreateMeshEx { mut recipe, closed, .. }
                    | Request::CreateMeshUpsert { mut recipe, closed, .. },
                ) => {
                    if let Some(k) = key(&recipe, closed) {
                        if !warm(&k) && seen.insert(k.clone()) {
                            known.fill(&mut recipe, &source);
                            jobs.push(Job::Shape(k, recipe, closed));
                        }
                    }
                }
                Ok(Request::CreateTexture { id, size, recipe }) => {
                    let def = TextureDef { id, size, recipe };
                    if reze_tex::recipe_content_hash(&def).is_ok_and(|k| !warm(&k) && seen.insert(k)) {
                        jobs.push(Job::Texture(def));
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}
