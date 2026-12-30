//! The evaluated scene as Reze commands.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};

use crate::eval::{neat, rigid, seen_from, sim, Finish, Look, Mat, Out, Piece, Scene};
use crate::places::{Geometry, LINE};
use crate::share::{self, Share};

const UNPAINTED: &str = "unpainted";
/// The mark `unseen()` leaves on a face.
pub(crate) const UNSEEN_MARK: &str = "~unseen";

/// The kind of look in a material id (`paint_b3b7ba_34_100` is paint), for short mesh names.
pub(crate) fn word(material: &str) -> &str {
    let end = material.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(material.len());
    if end == 0 { "mesh" } else { &material[..end] }
}

/// `base`, or `base_2`, `base_3`.. when it is taken.
pub(crate) fn free(taken: &mut HashSet<String>, base: &str) -> String {
    let id = std::iter::once(base.to_string())
        .chain((2..).map(|k| format!("{base}_{k}")))
        .find(|id| !taken.contains(id))
        .expect("endless");
    taken.insert(id.clone());
    id
}

fn finished(look: &Look) -> bool {
    look.texture.as_ref().is_some_and(|t| t["recipe"]["kind"] == "finish")
}

/// Whether a texture recipe is built on a photo scan.
fn scanned(recipe: &Value) -> bool {
    recipe["name"] == "scan" || recipe.get("base").is_some_and(scanned)
}

fn merged(mut ops: Vec<Value>, pivot: &[f64; 3]) -> Value {
    let mut recipe = if ops.len() == 1 {
        ops.remove(0)
    } else {
        json!({"op": "merge", "ops": ops})
    };
    if pivot.iter().any(|x| *x != 0.0) {
        recipe = json!({"op": "transform", "translation": pivot.map(|x| neat(-x)), "inner": recipe});
    }
    recipe
}

fn joined(pieces: &[&Piece], pivot: &[f64; 3]) -> Value {
    merged(pieces.iter().map(|p| p.recipe()).collect(), pivot)
}

/// Looks that are one material fitted to parts of different sizes: each maps to the one with the
/// longest tile, whose picture set serves them all. Gives (look, its tile, the tile to use).
fn one_set(scene: &Scene, used: &[bool], by_hand: &str) -> HashMap<usize, (usize, f64, f64)> {
    let mut groups: HashMap<String, Vec<(usize, f64, u64)>> = HashMap::new();
    for (i, look) in scene.looks.iter().enumerate().filter(|(i, _)| used[*i]) {
        let Some(t) = &look.texture else { continue };
        let (Some(asked), Some(tile)) = (t["fit"][0].as_f64(), t["fit"][1].as_f64()) else { continue };
        if finished(look) || by_hand.contains(&format!("\"{}\"", look.id)) {
            continue;
        }
        let mut recipe = t["recipe"].clone();
        if let Some(r) = recipe.as_object_mut() {
            r.remove("repeat");
            r.remove("scale");
        }
        let key = format!("{asked} {recipe} {}", look.material);
        groups.entry(key).or_default().push((i, tile, t["size"].as_u64().unwrap_or(0)));
    }
    let mut swap = HashMap::new();
    for g in groups.values() {
        let Some(&(to, long, _)) = g.iter().max_by(|a, b| a.1.total_cmp(&b.1).then(a.2.cmp(&b.2))) else { continue };
        swap.extend(g.iter().filter(|x| x.0 != to).map(|x| (x.0, (to, x.1, long))));
    }
    swap
}

// Every pose is relative to the first piece. Use the same precision as
// exported transforms so a small authored offset is not lost when sharing.
type ShapeKey = (String, bool, Vec<([u64; 12], Geometry)>);

fn shape_key(material: &str, open: bool, pieces: &[&Piece]) -> Option<ShapeKey> {
    let base = pieces.first()?.place();
    let mut key = Vec::with_capacity(pieces.len());
    for p in pieces {
        let at = seen_from(base, p.place())?.map(|x| neat(x).to_bits());
        key.push((at, Geometry(p.core().clone())));
    }
    Some((material.to_owned(), open, key))
}

/// Parts that a skeleton, `morph` or `flex` bends. Each keeps shapes of its own: a shared one would bend for all.
fn bent(scene: &Scene) -> HashSet<&str> {
    let mut found = HashSet::new();
    for o in &scene.out {
        let Out::Raw(v, _) = o else { continue };
        let Some(cmd) = v.get("cmd").filter(|_| v["op"] == "rig").and_then(Value::as_object) else { continue };
        for c in cmd.values() {
            found.extend(c["node"].as_str());
            found.extend(c["nodes"].as_array().into_iter().flatten().filter_map(Value::as_str));
        }
    }
    // a skeleton takes the parts that sit on a part too; a parent is always written first
    for o in &scene.out {
        if let Out::Part { name, parent: Some(p), .. } = o {
            if found.contains(p.as_str()) {
                found.insert(name);
            }
        }
    }
    found
}

/// The commands, still marked with the lines that made them, and what `make` does to the built scene.
pub fn commands(scene: &Scene, (share, crowds, apart): (Share, bool, bool)) -> Result<(Vec<Value>, Value, share::Sharing, Vec<crate::ModelAt>), String> {
    let mut models = Vec::new();
    let mut sharing = share::Sharing::default();
    let mut clips = sim::Clips::new();
    let mut out = Vec::new();
    let mut plain = false;
    let mut used = vec![false; scene.looks.len()];
    let mut thin = Vec::new();
    let mut moving = Vec::new();
    let detailed = scene.bakes.iter().flat_map(|b| &b.0);
    let shown = scene.out.iter().filter_map(|o| match o {
        Out::Part { pieces, .. } => Some(pieces),
        _ => None,
    });
    for p in shown.flatten().chain(detailed).filter(|p| p.extra.is_none()) {
        if p.thin {
            thin.extend(p.material);
        }
        match p.material {
            Some(m) => used[m] = true,
            None => plain = true,
        }
    }
    let by_hand: String =
        scene.out.iter().filter_map(|o| if let Out::Raw(v, _) = o { Some(v.to_string()) } else { None }).collect();
    let swap = if share == Share::Off { HashMap::new() } else { one_set(scene, &used, &by_hand) };
    for (&from, &(to, ..)) in &swap {
        used[from] = false;
        used[to] = true;
        if thin.contains(&from) {
            thin.push(to);
        }
    }
    let retile = |p: &Piece| match p.material.and_then(|m| swap.get(&m)) {
        Some(&(to, old, new)) => p.retiled(to, old, new),
        None => p.clone(),
    };
    if plain {
        out.push(json!({"op": "create_material", "id": UNPAINTED, "base_color": [0.33, 0.33, 0.33, 1.0], "metallic": 0.0, "roughness": 0.7}));
    }
    for (i, (look, _)) in scene.looks.iter().zip(&used).enumerate().filter(|(_, (_, used))| **used) {
        if look.material["op"]=="create_imported_material"&&look.texture.is_some(){
            return Err(format!("imported material '{}': generated texture cannot replace captured material implicitly",look.id));
        }
        if finished(look) {
            // only the recipe is needed: each mesh bakes its own maps below
            let recipe = look.texture.as_ref().map(|t| &t["recipe"]);
            out.push(json!({"op": "create_texture", "id": format!("~{}", look.id), "size": 64, "recipe": recipe}));
            continue;
        }
        let mut material = look.material.clone();
        if thin.contains(&i) && material["op"]!="create_imported_material" {
            material["double_sided"] = json!(true);
        }
        if let Some(t) = &look.texture {
            let id = crate::looks::texture_id(look);
            if !out.iter().any(|c| c["op"] == "create_texture" && c["id"] == id.as_str()) {
                let mut t = t.clone();
                if let Some(t) = t.as_object_mut() {
                    t.remove("fit");
                }
                t["op"] = json!("create_texture");
                t["id"] = json!(id);
                out.push(t);
            }
            material["texture_id"] = json!(id);
        }
        if material["op"]=="create_imported_material" {
            if look.texture.is_some(){return Err(format!("imported material '{}': generated texture cannot replace captured material implicitly",look.id))}
            material.as_object_mut().expect("typed material object").remove("op");
            material["id"]=json!(look.id);
            out.push(json!({"op":"create_imported_material","material":material}));
        }else{
            material["op"] = json!("create_material");
            material["id"] = json!(look.id);
            out.push(material);
        }
    }
    let (mut tints, mut shift, mut bakes) = (Map::new(), Map::new(), Vec::new());
    // Script pivots are world positions in the authored rest pose, but
    // create_node translation is relative to its parent. Keep the authored
    // positions to derive local offsets without changing mesh rebasing.
    let mut world_pivots = HashMap::<&str, [f64; 3]>::new();
    // a command written by hand may name the meshes and nodes of a part, so that part keeps them
    let by_hand: String =
        scene.out.iter().filter_map(|o| if let Out::Raw(v, _) = o { Some(v.to_string()) } else { None }).collect();
    // meshes already written, by shape: (id, the part's pivot, where its first solid stands)
    let bent = bent(scene);
    // A lone part already groups all its plain solids by material. There
    // cannot be a second group with the same finish unless pieces are split.
    let can_repeat = apart || scene.out.iter().filter(|o| matches!(o, Out::Part { .. })).nth(1).is_some();
    let mut written: HashMap<ShapeKey, (String, [f64; 3], Mat)> = HashMap::new();
    // skeletons and clips the script makes keep their names
    let reserved: HashSet<String> = scene
        .out
        .iter()
        .filter_map(|o| match o {
            Out::Raw(v, _) if v["op"] == "create_skeleton" || v["op"] == "create_clip" => v["id"].as_str().map(String::from),
            _ => None,
        })
        .collect();
    // which mesh nodes carry the weight edits and face shapes of a part
    let mut carriers: Vec<Carrier> = Vec::new();
    let mut deformed = 0;
    // names of nodes and meshes: a part's own name is its node, so nothing else may take it
    let mut taken: HashSet<String> = scene
        .out
        .iter()
        .filter_map(|o| match o {
            Out::Part { name, .. } => Some(name.clone()),
            Out::Raw(v, _) => v["id"].as_str().map(String::from),
        })
        .collect();
    for o in &scene.out {
        let first = out.len();
        let (line, name, pivot, parent, pieces) = match o {
            Out::Raw(v, line) => {
                if v.get(CARRIED).is_some() {
                    out.extend(carried(v, &carriers, &mut deformed));
                    continue;
                }
                let mut v = v.clone();
                if v.is_object() && *line > 0 {
                    v[LINE] = json!(line);
                }
                out.push(v);
                continue;
            }
            Out::Part {
                line,
                name,
                pivot,
                parent,
                pieces,
            } => (line, name, pivot, parent, pieces),
        };
        let pieces: Vec<Piece> = pieces.iter().map(retile).collect();
        let pieces = &pieces;
        let parent_pivot = parent.as_deref().map_or([0.0; 3], |p| {
            *world_pivots.get(p).expect("evaluated parent precedes child")
        });
        let local_pivot = [0, 1, 2].map(|axis| neat(pivot[axis] - parent_pivot[axis]));
        let mut node = json!({"op": "create_node", "id": name, "translation": local_pivot});
        if let Some(p) = parent {
            node["parent"] = json!(p);
        }
        world_pivots.insert(name, *pivot);
        out.push(node);
        // one mesh for each material and finish, in the order they first appear
        let solids: Vec<&Piece> = pieces
            .iter()
            .filter(|p| p.extra.is_none() && p.anim.is_none() && p.imported_rig.is_none())
            .collect();
        // each look and finish of each group gets a mesh, in the order they first appear
        let mut work: Vec<(String, Option<String>, Option<usize>, &Finish, Vec<Value>, Vec<&Piece>)> = Vec::new();
        for (piece, group) in groups(name, &solids, apart) {
            let mut resolved_each: Vec<Vec<Value>> = Vec::with_capacity(group.len());
            for p in &group {
                resolved_each.push(if p.finish.weight_ops.is_empty() {
                    Vec::new()
                } else {
                    resolve_weight_ops(&p.finish.weight_ops, p.place(), pivot)?
                });
            }
            let mut order: Vec<(Option<usize>, &Finish, Vec<Value>)> = Vec::new();
            for (p, res) in group.iter().zip(&resolved_each) {
                if !order.iter().any(|k| k.0 == p.material && *k.1 == p.finish && k.2 == *res) {
                    order.push((p.material, &p.finish, res.clone()));
                }
            }
            // a named piece is one node: its mesh, or the node that holds its meshes
            let label = piece.map(|base| free(&mut taken, &base));
            let holder = label.clone().filter(|_| order.len() > 1);
            if let Some(h) = &holder {
                out.push(json!({"op": "create_node", "id": h, "parent": name}));
            }
            for (m, finish, res) in order {
                let mine: Vec<&Piece> = group
                    .iter()
                    .zip(&resolved_each)
                    .filter(|(p, r)| p.material == m && p.finish == *finish && **r == res)
                    .map(|(p, _)| *p)
                    .collect();
                let own = label.clone().filter(|_| holder.is_none());
                work.push((holder.clone().unwrap_or_else(|| name.clone()), own, m, finish, res, mine));
            }
        }
        let mut lows: Vec<((usize, Mat), Vec<String>)> = Vec::new();
        let mut finishes = 0;
        for (above, own, m, finish, resolved_weight_ops, mine) in work {
            let material = m.map_or(UNPAINTED, |m| scene.looks[m].id.as_str());
            let named = own.is_some() || above != *name;
            let mut id = own.unwrap_or_else(|| free(&mut taken, &format!("{above}_{}", word(material))));
            let look = m.map(|m| &scene.looks[m]).filter(|l| finished(l));
            let plain_finish = *finish == Finish::default();
            if !plain_finish {
                finishes += 1;
                id = free(&mut taken, &format!("{id}_x{finishes}"));
                shift.insert(id.clone(), json!(pivot));
                if !finish.tints.is_empty() {
                    tints.insert(id.clone(), json!(finish.tints));
                }
                if let Some(b) = finish.bake {
                    if look.is_some() {
                        return Err(format!("{name}: bake_from can't go on the finished look '{material}', which bakes its own maps; paint that shape with paint() or metal()"));
                    }
                    match lows.iter_mut().find(|l| l.0 == b) {
                        Some(l) => l.1.push(id.clone()),
                        None => lows.push((b, vec![id.clone()])),
                    }
                }
            }
            if !finish.weight_ops.is_empty() || !finish.face_ops.is_empty() {
                carriers.push(Carrier {
                    part: name.clone(),
                    node: id.clone(),
                    pivot: *pivot,
                    raw_weight_ops: finish.weight_ops.clone(),
                    resolved_weight_ops,
                    finish: finish.clone(),
                });
            }
            // an atlas and finished meshes are worked on mesh by mesh, so those keep one each
            let keep = named || bent.contains(name.as_str()) || scene.atlas.is_some() || !plain_finish || look.is_some() || by_hand.contains(&format!("\"{name}"));
            let plan = share::plan(&mine, if keep { Share::Off } else { share }, crowds, &mut sharing);
            let open = mine.iter().any(|p| p.open || p.thin);
            for (k, (recipe, places)) in plan.shared.into_iter().enumerate() {
                let id = format!("{id}_s{k}");
                out.push(mesh(&id, material, recipe, open));
                out.push(share::nodes(&id, &above, *pivot, &places));
            }
            if plan.joined.is_empty() {
                continue;
            }
            // the same shape on another part (track pads, wheels) is one mesh, stood where it goes
            // (a part that moves is named by hand written commands; only its mesh id matters here)
            let alone = scene.atlas.is_none() && !bent.contains(name.as_str()) && plain_finish && look.is_none() && !by_hand.contains(&format!("\"{id}"));
            let same = (can_repeat && alone && share != Share::Off && plan.joined.len() == mine.len()).then(|| shape_key(material, open, &mine)).flatten();
            if let Some((first, from, base)) = same.as_ref().and_then(|k| written.get(k)) {
                if let Some((turn, t)) = rigid(base, mine[0].place()) {
                    let at = [0, 1, 2].map(|i| neat((0..3).map(|k| t[4 * i + k] * from[k]).sum::<f64>() + t[4 * i + 3] - pivot[i]));
                    let mut n = json!({"op": "create_node", "id": id.clone(), "parent": above, "mesh_id": first, "translation": at});
                    if turn.iter().any(|a| neat(*a) != 0.0) {
                        n["rotation"] = turn.map(|a| format!("{} deg", neat(a))).to_vec().into();
                    }
                    out.push(n);
                    continue;
                }
            }
            let recipe = merged(plan.joined, pivot);
            if let Some(look) = look {
                let size = look.texture.as_ref().and_then(|t| t["size"].as_u64()).unwrap_or(1024);
                let skin = format!("{id}_skin");
                // faces nothing can ever see get half the texels: rays only meet this mesh, which never moves against
                // itself, so nothing on a hinge or another part hides anything. A see-through or deforming one is left alone
                let shut = !open && [&look.material["alpha_mode"], &look.material["transmission"]].iter().all(|v| v.is_null())
                    && look.material["base_color"][3].as_f64().is_none_or(|a| a >= 1.0)
                    && finish.weight_ops.is_empty() && finish.face_ops.is_empty();
                let marked = recipe.to_string().contains(UNSEEN_MARK);
                let mut recipe = json!({"op": "unwrap_uv", "inner": recipe, "tex_size": size, "padding_px": 4});
                for (word, on) in [("hidden", shut), ("marked", marked)] {
                    if on {
                        recipe[word] = json!(true);
                    }
                }
                let closed = !(open || edited(&recipe));
                out.push(json!({"op": "create_mesh", "id": id, "recipe": recipe, "closed": closed}));
                out.push(json!({"op": "bake_mesh_textures", "mesh_id": id, "out_texture_id": format!("tex_{id}"), "base_texture_id": format!("~{}", look.id), "size": size}));
                let mut mat = look.material.clone();
                mat["op"] = json!("create_material");
                mat["id"] = json!(skin);
                if mine.iter().any(|p| p.thin) {
                    mat["double_sided"] = json!(true);
                }
                mat["texture_id"] = json!(format!("tex_{id}"));
                out.push(mat);
                out.push(json!({"op": "create_node", "id": id.clone(), "parent": above, "mesh_id": id, "material_override": skin}));
                continue;
            }
            out.push(mesh(&id, material, recipe, open));
            out.push(json!({"op": "create_node", "id": id.clone(), "parent": above, "mesh_id": id}));
            if let Some(k) = same {
                written.entry(k).or_insert_with(|| (id.clone(), *pivot, *mine[0].place()));
            }
        }
        for ((b, after), low) in lows {
            let (shape, cage) = &scene.bakes[b];
            let shape: Vec<Piece> = shape.iter().filter(|p| p.extra.is_none()).map(|p| retile(p).moved(&after)).collect();
            let mut looks: Vec<Option<usize>> = Vec::new();
            for p in &shape {
                if !looks.contains(&p.material) {
                    looks.push(p.material);
                }
            }
            let mut high = Vec::new();
            for (j, m) in looks.into_iter().enumerate() {
                let mine: Vec<&Piece> = shape.iter().filter(|p| p.material == m).collect();
                let id = format!("{name}_bake{}_{j}", bakes.len());
                let open = mine.iter().any(|p| p.open || p.thin);
                if let Some(look) = m.map(|m| &scene.looks[m]).filter(|l| finished(l)) {
                    // it bakes its own maps like a shown one, but has no node, so the mesh itself carries the
                    // material: made first, for the mesh to name, and given its maps once they are baked
                    let (skin, maps) = (format!("{id}_skin"), format!("tex_{id}"));
                    let size = look.texture.as_ref().and_then(|t| t["size"].as_u64()).unwrap_or(1024);
                    let mut mat = look.material.clone();
                    mat["op"] = json!("create_material");
                    mat["id"] = json!(skin);
                    out.push(mat);
                    out.push(mesh(&id, &skin, json!({"op": "unwrap_uv", "inner": joined(&mine, pivot), "tex_size": size, "padding_px": 4}), open));
                    out.push(json!({"op": "bake_mesh_textures", "mesh_id": id, "out_texture_id": maps, "base_texture_id": format!("~{}", look.id), "size": size}));
                    out.push(json!({"op": "update_material", "id": skin, "patch": {"texture_id": maps}}));
                } else {
                    let material = m.map_or(UNPAINTED, |m| scene.looks[m].id.as_str());
                    out.push(mesh(&id, material, joined(&mine, pivot), open));
                }
                high.push(id);
            }
            bakes.push(json!({"low": low, "high": high, "cage": cage}));
        }
        let material = |m: Option<usize>| m.map_or(UNPAINTED, |m| scene.looks[m].id.as_str()).to_string();
        let before = out.len();
        sim::moving(name, *pivot, pieces, &material, &mut out, &mut clips)?;
        moving.extend(out[before..].iter().filter(|c| c["op"] == "create_mesh").map(|c| c["id"].clone()));
        if let Some(m) = pieces.iter().filter(|p| p.imported_rig.is_some()).find_map(|p| p.material.filter(|m| finished(&scene.looks[*m]))) {
            return Err(format!("{name}: the finished look '{}' bakes maps of its own, which a rigged import can't take; use paint() or metal(), or import(.., rig: false)", scene.looks[m].id));
        }
        for (node, piece) in crate::import::emit_rigs(name, *pivot, pieces, &material, &mut out, &mut taken, &reserved)? {
            let finish = &piece.finish;
            if !finish.weight_ops.is_empty() || !finish.face_ops.is_empty() {
                // a skinned mesh stands in the scene, not on the pivot of its part
                let resolved_weight_ops = if finish.weight_ops.is_empty() {
                    Vec::new()
                } else {
                    resolve_weight_ops(&finish.weight_ops, piece.place(), &[0.0; 3])?
                };
                carriers.push(Carrier {
                    part: name.clone(),
                    node,
                    pivot: [0.0; 3],
                    raw_weight_ops: finish.weight_ops.clone(),
                    resolved_weight_ops,
                    finish: finish.clone(),
                });
            }
        }
        lights(name, pivot, pieces, &mut out);
        let mut copies: HashMap<String, usize> = HashMap::new();
        for p in pieces {
            let Some((label, file, asked, line)) = p.model() else { continue };
            let k = copies.entry(label.clone()).or_default();
            let id = loop {
                *k += 1;
                let id = format!("{name}_{label}_{k}");
                if !reserved.contains(id.as_str()) && taken.insert(id.clone()) { break id }
            };
            let s = p.stands().ok_or(format!("line {line}: a model can be made bigger or smaller, but not stretched at a slant"))?;
            let at = [0, 1, 2].map(|i| neat(s[i] - pivot[i]));
            let turn = [s[3], s[4], s[5]].map(|a| format!("{a} deg"));
            out.push(json!({"op": "create_node", "id": id, "parent": name, "translation": at, "rotation": turn, "scale": [s[6], s[7], s[8]]}));
            models.push(crate::ModelAt { node: id, file, line, called: label, asked });
        }
        // for messages about these commands
        if *line > 0 {
            out[first..].iter_mut().for_each(|c| c[LINE] = json!(line));
        }
    }
    sim::finish(&mut out, clips)?;
    let mut plan = json!({});
    if let Some(a) = &scene.atlas {
        plan["atlas"] = a.clone();
    }
    if !tints.is_empty() {
        plan["tints"] = tints.into();
    }
    if !bakes.is_empty() {
        plan["bakes"] = bakes.into();
    }
    if !shift.is_empty() {
        plan["shift"] = shift.into();
    }
    let scans: Vec<&str> = scene
        .looks
        .iter()
        .zip(&used)
        .filter(|(l, used)| **used && l.texture.as_ref().is_some_and(|t| scanned(&t["recipe"])))
        .map(|(l, _)| l.id.as_str())
        .collect();
    if !scans.is_empty() {
        plan["scans"] = json!(scans);
    }
    if !moving.is_empty() {
        plan["moving"] = moving.into();
    }
    Ok((out, plan, sharing, models))
}

/// Marks a command that stands for the weight edits or face shapes of a part until its meshes have names.
pub(crate) const CARRIED: &str = "~carried";

/// A mesh node with weight edits or face shapes to do, and where the origin of its mesh is.
struct Carrier {
    part: String,
    node: String,
    pivot: [f64; 3],
    raw_weight_ops: Vec<Value>,
    resolved_weight_ops: Vec<Value>,
    finish: Finish,
}

fn mat_to_dmat4(m: &Mat) -> glam::DMat4 {
    glam::DMat4::from_cols_array(&[
        m[0], m[4], m[8], 0.0,
        m[1], m[5], m[9], 0.0,
        m[2], m[6], m[10], 0.0,
        m[3], m[7], m[11], 1.0,
    ])
}

/// Strips internal `~at_place` markers and wraps `weight_paint` regions in `in_space`
/// so painted weights follow subsequent `move`, `rotate`, `scale`, and `mirror` transforms.
fn resolve_weight_ops(ops: &[Value], final_place: &Mat, pivot: &[f64; 3]) -> Result<Vec<Value>, String> {
    let m_final = mat_to_dmat4(final_place);
    let m_pivot = glam::DMat4::from_translation(-glam::DVec3::from_array(*pivot));
    let mut out = Vec::with_capacity(ops.len());
    for op in ops {
        let mut resolved = op.clone();
        let at_place = resolved.as_object_mut().and_then(|o| o.remove("~at_place"));
        if resolved["op"] == "weight_paint" && resolved["where"] != "all" {
            if let Some(arr) = at_place.as_ref().and_then(Value::as_array).filter(|a| a.len() == 12) {
                let mut m_arr = [0.0f64; 12];
                let mut ok = true;
                for (dst, v) in m_arr.iter_mut().zip(arr) {
                    match v.as_f64() {
                        Some(f) if f.is_finite() => *dst = f,
                        _ => ok = false,
                    }
                }
                if ok {
                    let m_paint = mat_to_dmat4(&m_arr);
                    if m_paint.is_finite() && m_paint.determinant().abs() > 1e-18 {
                        let m_delta = m_pivot * m_final * m_paint.inverse();
                        if !m_delta.is_finite() || m_delta.determinant().abs() <= 1e-18 {
                            return Err("weight_paint: part transform is singular or non-finite".into());
                        }
                        if !m_delta.abs_diff_eq(glam::DMat4::IDENTITY, 1e-9) {
                            let inv = m_delta.inverse();
                            let inner = resolved["where"].take();
                            resolved["where"] = json!({"in_space": {"inv": inv.to_cols_array(), "where": inner}});
                        }
                    }
                }
            }
        }
        out.push(resolved);
    }
    Ok(out)
}

/// The commands behind a marked one, each for the nodes made from the solids it was written on.
fn carried(mark: &Value, carriers: &[Carrier], deformed: &mut usize) -> Vec<Value> {
    let part = mark["part"].as_str().unwrap_or_default();
    let skeleton = &mark[CARRIED];
    let on = |ops: &Vec<Value>, of: fn(&Finish) -> &Vec<Value>| -> Vec<(String, [f64; 3])> {
        let mine = carriers.iter().filter(|c| c.part == part && of(&c.finish) == ops);
        let found: Vec<_> = mine.map(|c| (c.node.clone(), c.pivot)).collect();
        // a shape that is simulated has no node of its own here
        if found.is_empty() { vec![(part.to_string(), [0.0; 3])] } else { found }
    };
    let chains = mark["chains"].as_array().into_iter().flatten().filter_map(Value::as_array);
    let mut out = Vec::new();
    if skeleton.is_string() {
        // an edit that several shapes share is done on all of them at once, so it crosses their seams
        let mut fallback: Vec<Vec<Value>> = Vec::new();
        let mut refs: Vec<(Vec<String>, Vec<Value>)> = Vec::new();
        for ops in chains {
            let mut matched = false;
            for c in carriers.iter().filter(|c| c.part == part && c.raw_weight_ops == *ops) {
                refs.push((vec![c.node.clone()], c.resolved_weight_ops.clone()));
                matched = true;
            }
            if !matched {
                let clean: Vec<Value> = ops
                    .iter()
                    .map(|op| {
                        let mut c = op.clone();
                        if let Some(o) = c.as_object_mut() {
                            o.remove("~at_place");
                        }
                        c
                    })
                    .collect();
                fallback.push(clean);
            }
        }
        for clean in fallback {
            refs.push((vec![part.to_string()], clean));
        }
        let mut left: Vec<(Vec<String>, &[Value])> = refs.iter().map(|(ns, ops)| (ns.clone(), ops.as_slice())).collect();
        let mut steps: Vec<(Vec<String>, Vec<Value>)> = Vec::new();
        loop {
            left.retain(|c| !c.1.is_empty());
            let waits = |op: &Value| left.iter().any(|c| c.1[0] != *op && c.1.contains(op));
            let Some(op) = left.iter().map(|c| &c.1[0]).find(|op| !waits(op)).or(left.first().map(|c| &c.1[0])).cloned() else { break };
            let mut nodes = Vec::new();
            for c in left.iter_mut().filter(|c| c.1[0] == op) {
                nodes.extend(c.0.iter().cloned());
                c.1 = &c.1[1..];
            }
            match steps.last_mut().filter(|s| s.0 == nodes) {
                Some(s) => s.1.push(op),
                None => steps.push((nodes, vec![op])),
            }
        }
        for (nodes, edits) in steps {
            out.push(json!({"op": "rig", "cmd": {"weight_edits": {"skeleton_id": skeleton, "nodes": nodes, "edits": edits}}}));
        }
        return out;
    }
    for ops in chains {
        let nodes = on(ops, |f| &f.face_ops);
        for op in ops {
            if op["op"] == "face_shape" {
                let nodes: Vec<&String> = nodes.iter().map(|n| &n.0).collect();
                out.push(json!({"op": "rig", "cmd": {"face_shape": {"name": op["name"], "nodes": nodes, "preset": op["preset"], "strength": op["strength"]}}}));
                continue;
            }
            let mut pivots: Vec<[f64; 3]> = nodes.iter().map(|n| n.1).collect();
            pivots.dedup();
            for pivot in pivots {
                let id = format!("__blendshape_{deformed}");
                *deformed += 1;
                let nodes: Vec<&String> = nodes.iter().filter(|n| n.1 == pivot).map(|n| &n.0).collect();
                out.push(json!({"op": "create_mesh", "id": id, "closed": false, "recipe": merged(vec![op["deformed"].clone()], &pivot)}));
                out.push(json!({"op": "rig", "cmd": {"blendshape": {"name": op["name"], "nodes": nodes, "deformed_mesh": id}}}));
            }
        }
    }
    out
}

fn mesh(id: &str, material: &str, recipe: Value, open: bool) -> Value {
    let open = open || edited(&recipe);
    let mut mesh = json!({"op": "create_mesh", "id": id, "material_id": material, "recipe": recipe});
    if open {
        mesh["closed"] = json!(false);
    }
    mesh
}

/// Whether a recipe has local edits, which may leave a surface open on purpose.
fn edited(v: &Value) -> bool {
    match v {
        Value::Object(o) => o.get("op").is_some_and(|x| x == "edit") || o.values().any(edited),
        Value::Array(a) => a.iter().any(|x| (x.is_object() || x.is_array()) && edited(x)),
        _ => false,
    }
}

/// Lights and cameras of a part, each on its own node.
fn lights(part: &str, pivot: &[f64; 3], pieces: &[Piece], out: &mut Vec<Value>) {
    for a in pieces.iter().filter_map(|p| p.attached()) {
        let free = |id: &String| !out.iter().any(|c| c["op"] == "create_node" && c["id"] == **id);
        // a camera keeps its plain name when it can, so a viewer lists it by that name
        let id = Some(a.name.clone())
            .into_iter()
            .chain((1..).map(|i| format!("{part}_{}_{i}", a.name)))
            .find(|id| (a.command["camera"].is_object() || *id != a.name) && free(id))
            .unwrap_or_default();
        let at = [0, 1, 2].map(|i| neat(a.at[i] - pivot[i]));
        out.push(json!({"op": "create_node", "id": id, "parent": part, "translation": at, "rotation": a.turn}));
        let mut c = a.command;
        c["node"] = json!(id);
        out.push(c);
    }
}

/// The solids of a part, and with `apart` one group more for every piece that has a name: the base
/// of its node (`part_bolt_0`) and its solids. Solids of one name that do not touch are pieces of
/// their own, numbered from 0.
fn groups<'a>(part: &str, solids: &[&'a Piece], apart: bool) -> Vec<(Option<String>, Vec<&'a Piece>)> {
    let mut plain = Vec::new();
    let mut named: Vec<(String, Vec<&Piece>)> = Vec::new();
    for &p in solids {
        match p.label().filter(|_| apart) {
            None => plain.push(p),
            Some(l) => match named.iter_mut().find(|n| n.0 == l) {
                Some(n) => n.1.push(p),
                None => named.push((l, vec![p])),
            },
        }
    }
    let mut all = Vec::new();
    if !plain.is_empty() {
        all.push((None, plain));
    }
    for (label, pieces) in named {
        let mut bodies = touching(&pieces);
        let many = bodies.len() > 1;
        for (k, body) in bodies.drain(..).enumerate() {
            let number = if many { format!("_{k}") } else { String::new() };
            all.push((Some(format!("{part}_{label}{number}")), body));
        }
    }
    all
}

/// Solids whose boxes touch, directly or through others, in the order they come.
fn touching<'a>(pieces: &[&'a Piece]) -> Vec<Vec<&'a Piece>> {
    let boxes: Vec<_> = pieces.iter().map(|p| p.corners()).collect();
    let meet = |a: usize, b: usize| (0..3).all(|i| boxes[a].0[i] <= boxes[b].1[i] + 1e-4 && boxes[b].0[i] <= boxes[a].1[i] + 1e-4);
    let mut body: Vec<usize> = (0..pieces.len()).collect();
    for i in 0..pieces.len() {
        for j in 0..i {
            let (from, to) = (body[i], body[j]);
            if from != to && meet(i, j) {
                body.iter_mut().filter(|b| **b == from).for_each(|b| *b = to);
            }
        }
    }
    let mut seen = Vec::new();
    for &b in &body {
        if !seen.contains(&b) {
            seen.push(b);
        }
    }
    seen.iter().map(|s| pieces.iter().zip(&body).filter(|(_, b)| *b == s).map(|(p, _)| *p).collect()).collect()
}
