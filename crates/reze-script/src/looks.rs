//! Materials by name, layers, lettering and pictures for scripts.

use serde_json::{json, Value};

use crate::eval::{color, cut, extrude, neat, painted, Look, Piece, Shape};

type Res<T> = Result<T, String>;

pub(crate) const NAMED: &str = "wood end_grain planks brick concrete plaster bark leaf grass soil sand gravel asphalt marble granite leather knit cloth canvas denim carbon scales skin fur feathers cork foam_grip galvanized aged_brass cast_iron rust cracked_paint chipped_paint glazed_tile corrugated water brushed_steel clear_glass loose_gravel powder_coat enamel_paint orange_peel satin_metal molded_plastic dash_skin tire_rubber cast_aluminum velour felt";

/// Meters one repeat of a texture covers when the script does not say. None for a picture and for a checker,
/// which have no size of their own, and for names that are no texture.
pub(crate) fn usual_repeat(kind: &str) -> Option<f64> {
    Some(match kind {
        "leaf" => 0.1,
        "denim" => 0.08,
        "leather" | "knit" | "cloth" | "canvas" | "carbon" | "scales" | "skin" | "fur" | "feathers" | "cork" | "foam_grip" | "woven_fabric"
        | "interior_upholstery" => 0.2,
        "galvanized" | "aged_brass" | "cast_iron" | "rust" | "cracked_paint" | "chipped_paint" | "brushed_steel" | "powder_coat" | "enamel_paint" | "metal" | "tread"
        | "brushed_metal" | "molded_rubber" | "weathered_paint" | "anodized_titanium" | "diamond_plate" | "perforated_heat_shield"
        | "cast_bronze_patina" | "end_grain" | "machined_rim" | "cast_aluminum" | "velour" | "felt" => 0.3,
        "bark" | "orange_peel" | "satin_metal" | "molded_plastic" | "dash_skin" | "tire_rubber" => 0.4,
        "wood" | "glazed_tile" => 0.6,
        "planks" | "brick" | "stone" | "concrete" | "plaster" | "roof_tile" | "grass" | "soil" | "sand" | "gravel" | "loose_gravel"
        | "asphalt" | "marble" | "granite" | "corrugated" | "water" | "clear_glass" => 1.0,
        _ => return None,
    })
}

/// `texture("bark", ...)` and `texture("image", repeat, "file.png")`, or None for older kinds.
pub(crate) fn named_look(t: &[String]) -> Option<Res<Look>> {
    let name = t[0].as_str();
    if name == "image" {
        return Some(image_look(t));
    }
    if !NAMED.split(' ').any(|n| n == name) {
        return None;
    }
    let mut recipe = json!({"kind": "mat", "name": name, "repeat": 1.0});
    let mut id = name.to_string();
    let mut colors = Vec::new();
    for hex in &t[1..] {
        match color(hex, false) {
            Ok(c) => colors.push(c),
            Err(e) => return Some(Err(format!("texture: {e}"))),
        }
        id += &format!("_{}", hex.trim_start_matches('#').to_lowercase());
    }
    if !colors.is_empty() {
        recipe["colors"] = json!(colors);
    }
    Some(Ok(textured(id, recipe, 1024)))
}

fn textured(id: String, recipe: Value, size: u32) -> Look {
    Look {
        id,
        texture: Some(json!({"size": size, "recipe": recipe})),
        material: json!({"base_color": [1.0, 1.0, 1.0, 1.0], "metallic": 1.0, "roughness": 1.0}),
        base: None,
    }
}

fn readable(what: &str, path: &str) -> Res<()> {
    reze_files::used(path);
    std::fs::File::open(path)
        .map(|_| ())
        .map_err(|e| format!("{what}: can't open '{path}' ({e}); looked in the folder reze runs in and beside the script"))
}

fn image_look(t: &[String]) -> Res<Look> {
    let (path, blend) = match t {
        [_, path] => (path, false),
        [_, path, mode] if mode == "blend" => (path, true),
        _ => return Err("texture: write texture(\"image\", width, \"file.png\") or add \"blend\" after the filename".into()),
    };
    readable("texture", path)?;
    let stem: String = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let recipe = json!({"kind": "mat", "name": "image", "repeat": 1.0, "path": path});
    let mut look = textured(format!("image_{stem}"), recipe, 1024);
    if blend {
        look.id += "_blend";
        look.material["alpha_mode"] = json!({"mode": "blend"});
    }
    Ok(look)
}

/// The longest side of the box round a shape.
fn extent(s: &[Piece]) -> f64 {
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    for p in s {
        let (a, b) = p.corners();
        for k in 0..3 {
            lo[k] = lo[k].min(a[k]);
            hi[k] = hi[k].max(b[k]);
        }
    }
    let e = (0..3).map(|k| hi[k] - lo[k]).fold(0.0, f64::max);
    if e.is_finite() {
        e
    } else {
        1.0
    }
}

/// Fits one tile to the part. A part larger than the repeat length gets a longer tile (more
/// picture, same feature sizes) so nothing repeats across it, up to 4 repeats or 4 m; a small
/// part gets a small texture. Returns the tile length in metres.
pub(crate) fn fit(look: &mut Look, repeat: f64, shape: &[Piece]) -> f64 {
    fit_to(look, repeat, extent(shape))
}

/// The same for chosen faces. How large they are is not known yet, and the end of a long beam is
/// small, so the tile never grows: a longer one would blur them.
pub(crate) fn fit_faces(look: &mut Look, repeat: f64, shape: &[Piece]) -> f64 {
    fit_to(look, repeat, extent(shape).min(repeat))
}

/// A mesh's authored UVs already span the right number of tiles. One UV
/// unit always reads one image. Fitting to a longer tile in emit::one_set
/// would change the physical size of the pattern on a stretched strip.
pub(crate) fn fit_uv(look: &mut Look, repeat: f64) {
    fit_to(look, repeat, repeat);
    if let Some(t) = look.texture.as_mut().and_then(Value::as_object_mut) {
        t.remove("fit");
        // fit_to leaves projected surfaces at their original scale when a
        // tile doesn't grow. On authored UVs the recipe must carry the scale.
        if t["recipe"]["kind"] == "surface" && t["recipe"]["pattern"] != "checker" {
            t["recipe"]["scale"] = json!(repeat);
        }
        // Keep the ordinary image identity while resolving paths and names.
        // Only an unbaked UV tile needs the one-picture sampler at export.
        if t["recipe"]["name"] == "image" {
            t.insert("image_uv".into(), json!(true));
        }
    }
    let metres = repeat.to_string().replace('.', "p");
    look.id = format!("uv_{}_{metres}m", look.id);
}

fn fit_to(look: &mut Look, repeat: f64, ext: f64) -> f64 {
    let Some(t) = &mut look.texture else {
        return repeat;
    };
    let kind = t["recipe"]["kind"].as_str().unwrap_or("").to_string();
    let grows = (kind == "surface" && t["recipe"]["pattern"] != "checker") || (kind == "mat" && t["recipe"]["name"] != "image");
    // whole repeats, so parts of about the same size share one texture
    let tile = if grows && ext > repeat * 1.001 {
        let most = ((4.0 / repeat).floor()).clamp(4.0, 8.0);
        neat((ext / repeat - 0.001).ceil().min(most) * repeat)
    } else {
        repeat
    };
    let small = if ext < repeat * 0.12 {
        4
    } else if ext < repeat * 0.4 {
        2
    } else {
        1
    };
    let big = if tile > repeat * 1.5 && tile > 0.8 { 2 } else { 1 };
    // what was asked for and what it became: parts that differ only here can share one set
    t["fit"] = json!([repeat, tile]);
    // the older texture words keep their size unless the tile had to grow
    if kind != "mat" && (tile - repeat).abs() <= 1e-9 {
        // These recipes have no scale of their own. A later mesh bake
        // replaces the projected UVs and needs the tile length again.
        if tile != 1.0 {
            t["repeat_m"] = json!(tile);
        }
        return repeat;
    }
    // no finer than about 4000 pixels a metre
    let fine = ((tile * 4096.0).ceil() as u32).next_power_of_two().max(256);
    let size = ((1024 * big / small).clamp(128, 2048) as u32).min(fine);
    t["size"] = json!(size);
    match kind.as_str() {
        "surface" => {
            if (tile - 1.0).abs() > 1e-9 {
                t["recipe"]["scale"] = json!(tile);
            }
        }
        "mat" => t["recipe"]["repeat"] = json!(tile),
        _ => {}
    }
    // looks that differ in size are different looks
    if size != 1024 {
        look.id += &format!("_{size}px");
    }
    if (tile - repeat).abs() > 1e-9 {
        look.id += &format!("_{}cm", (tile * 100.0).round());
    }
    tile
}

/// A grey grain gets its colour from the material. Layers of other colours go on top of it, so the
/// colour has to be in the picture itself.
fn dyed(recipe: &Value, material: &Value) -> Value {
    let mut r = recipe.clone();
    if let Some(kind) = recipe["name"].as_str().and_then(|n| n.strip_prefix("tint_")) {
        let c = &material["base_color"];
        r["name"] = json!(format!("dyed_{kind}"));
        r["colors"] = json!([[c[0], c[1], c[2]]]);
        r["rough"] = material["roughness"].clone();
        r["metal"] = material["metallic"].clone();
    }
    r
}

/// `shape |> wear(0.5)`, `text(...)` and `decal(...)`: every painted piece gets a copy of its
/// look with one more layer or mark.
pub(crate) fn add_finish(
    looks: &mut Vec<Look>,
    shape: &[Piece],
    what: &str,
    layer: Option<Value>,
    mark: Option<Value>,
) -> Res<Shape> {
    let ext = extent(shape);
    // about 800 pixels a metre over the whole skin of the part
    let want = (ext * 1600.0).max(1.0) as u32;
    let picked = want.next_power_of_two().clamp(256, 2048);
    let mut out = Vec::with_capacity(shape.len());
    for piece in shape {
        let Some(old) = piece.material else {
            return Err(format!("{what}: paint or texture the shape first"));
        };
        let old = looks[old].clone();
        if !old.material["alpha_mode"].is_null() && old.texture.is_some() {
            return Err(format!("{what}: works on paint, lacquer and texture, not glass or glow"));
        }
        let mut look = old.clone();
        let recipe = match (&old.texture, &old.base) {
            (Some(t), _) if t["recipe"]["kind"] == "finish" => t["recipe"].clone(),
            (Some(t), _) => {
                let mut finish = json!({"kind": "finish", "base": dyed(&t["recipe"], &old.material)});
                if let Some(tile) = t.get("repeat_m") {
                    let base = &finish["base"];
                    if base["scale"].is_null() && base["repeat"].is_null() {
                        finish["repeat_m"] = tile.clone();
                    }
                }
                finish
            }
            (None, Some(b)) => json!({"kind": "finish", "base": b}),
            (None, None) => return Err(format!("{what}: works on paint, lacquer and texture, not glass or glow")),
        };
        let mut recipe = recipe;
        // the grain of brushed paint would show as ripples in the shine of a clear coat
        if !old.material["clearcoat"].is_null() && recipe["base"]["name"] == "paint" {
            recipe["base"]["name"] = json!("lacquer");
        }
        // A scan keeps its own size. An explicit res() keeps its size on
        // any material, including when another layer follows the first.
        let fixed = old.texture.as_ref().is_some_and(|t| t["keep_size"] == true);
        let own = old.texture.as_ref().and_then(|t| t["size"].as_u64())
            .filter(|_| fixed || recipe["base"]["name"] == "scan");
        let size = own.map_or(picked, |px| px as u32);
        for (key, item) in [("layers", &layer), ("marks", &mark)] {
            if let Some(item) = item {
                if !recipe[key].is_array() {
                    recipe[key] = json!([]);
                }
                recipe[key].as_array_mut().expect("just made").push(item.clone());
            }
        }
        let tag = recipe.to_string().bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ b as u64).wrapping_mul(0x100_0000_01b3)
        });
        let stem = old.id.split("_f_").next().unwrap_or("look");
        look.id = format!("{stem}_f_{:08x}_{size}", tag as u32);
        let mut texture = json!({"size": size, "recipe": recipe});
        if fixed {
            // Keep this distinct from a size picked for the shape. They may
            // be the same now, then differ after a later layer or transform.
            look.id += &format!("_r{size}");
            texture["keep_size"] = json!(true);
        }
        look.texture = Some(texture);
        look.material["base_color"] = json!([1.0, 1.0, 1.0, 1.0]);
        look.material["metallic"] = json!(1.0);
        look.material["roughness"] = json!(1.0);
        let index = looks.iter().position(|l| *l == look).unwrap_or_else(|| {
            looks.push(look);
            looks.len() - 1
        });
        out.extend(painted(std::slice::from_ref(piece), index).iter().cloned());
    }
    Ok(out.into())
}

pub(crate) fn layer(
    looks: &mut Vec<Look>,
    shape: &[Piece],
    kind: &str,
    amount: f64,
    hex: Option<&String>,
) -> Res<Shape> {
    let most = if matches!(kind, "lake" | "river" | "puddle") { DEEPEST_M / 10.0 } else { 1.0 };
    let mut l = json!({"kind": kind, "amount": amount.clamp(0.0, most)});
    if let Some(h) = hex {
        l["color"] = json!(color(h, false).map_err(|e| format!("{kind}: {e}"))?);
    }
    add_finish(looks, shape, kind, Some(l), None)
}

/// `name` is "text" (texts: words, colour, side) or "decal" (texts: file, side).
pub(crate) fn mark(
    looks: &mut Vec<Look>,
    shape: &[Piece],
    name: &str,
    texts: &[String],
    n: &[f64],
) -> Res<Shape> {
    let size = n[0];
    if size <= 0.0 {
        return Err(format!("{name}: the size must be more than zero"));
    }
    let mut m = json!({"size_m": size, "x_m": n.get(1).copied().unwrap_or(0.0), "y_m": n.get(2).copied().unwrap_or(0.0)});
    let side = if name == "text" {
        reze_text::line(&texts[0], size as f32, 2).map_err(|e| format!("text: {e}"))?;
        m["text"] = json!(texts[0]);
        let hex = texts.get(1).map_or("#111111", String::as_str);
        m["color"] = json!(color(hex, false).map_err(|e| format!("text: {e}"))?);
        texts.get(2)
    } else {
        readable("decal", &texts[0])?;
        m["image"] = json!(texts[0]);
        texts.get(1)
    };
    let side = side.map_or("front", String::as_str);
    if !["front", "back", "left", "right", "top", "bottom"].contains(&side) {
        return Err(format!("{name}: side \"{side}\" should be front, back, left, right, top or bottom"));
    }
    m["side"] = json!(side);
    add_finish(looks, shape, name, None, Some(m))
}

/// Solid lettering `depth` thick, centred, facing +z. Union it to raise, cut it to engrave.
pub(crate) fn solid_text(words: &str, height: f64, depth: f64) -> Res<Shape> {
    if height <= 0.0 || depth <= 0.0 {
        return Err("text3d: the height and depth must be more than zero".into());
    }
    let line = reze_text::line(words, height as f32, 4).map_err(|e| format!("text3d: {e}"))?;
    let mut out: Vec<Piece> = Vec::new();
    for g in &line.glyphs {
        let depths = reze_text::depths(&g.contours);
        for (i, outer) in g.contours.iter().enumerate().filter(|(i, _)| depths[*i] % 2 == 0) {
            let mut piece = extrude(outer, depth)?;
            let holes: Vec<Piece> = g
                .contours
                .iter()
                .enumerate()
                .filter(|(j, h)| {
                    depths[*j] == depths[i] + 1
                        && reze_text::inside(std::slice::from_ref(outer), h[0])
                })
                .map(|(_, h)| extrude(h, depth * 3.0))
                .collect::<Res<Vec<_>>>()?
                .into_iter()
                .flat_map(|s| s.to_vec())
                .collect();
            if !holes.is_empty() {
                piece = cut(&piece, &holes)?;
            }
            out.extend(piece.iter().cloned());
        }
    }
    Ok(out.into())
}

/// `neon(shape, "#color", strength)`: a surface that glows brighter than white.
pub(crate) fn neon(hex: &str, strength: f64) -> Res<Look> {
    let srgb = color(hex, false).map_err(|e| format!("neon: {e}"))?;
    let lin = color(hex, true).map_err(|e| format!("neon: {e}"))?;
    let s = neat(strength.clamp(0.0, 1000.0));
    let recipe = json!({"kind": "mat", "name": "paint", "repeat": 1.0, "colors": [srgb], "emissive_strength": s});
    let mut look = textured(format!("neon_{}_{}", &hex[1..].to_lowercase(), s), recipe, 64);
    look.material["emissive"] = json!(lin);
    Ok(look)
}

/// Real finishes for `finish("name", "#color", rough?, metal?)`: name, relief, its length in meters,
/// usual color, roughness, metal share. Relief at that length has the size of the real thing.
const FINISHES: [(&str, &str, f64, &str, f64, f64); 14] = [
    ("car_paint", "orange_peel", 0.4, "#b3201c", 0.35, 0.0),
    ("molded_plastic", "molded_plastic", 0.4, "#26292c", 0.55, 0.0),
    ("soft_plastic", "dash_skin", 0.4, "#33363a", 0.66, 0.0),
    ("tire_rubber", "tire_rubber", 0.4, "#1c1b1a", 0.86, 0.0),
    ("chassis_paint", "powder_coat", 0.4, "#2a2d31", 0.45, 0.0),
    ("chrome", "satin_metal", 0.4, "#c5c6c5", 0.06, 1.0),
    ("polished_aluminum", "satin_metal", 0.4, "#f3f4f4", 0.16, 1.0),
    ("satin_aluminum", "satin_metal", 0.4, "#e4e6e7", 0.36, 1.0),
    ("cast_aluminum", "cast_aluminum", 0.3, "#cfd1d2", 0.5, 1.0),
    ("machined_steel", "satin_metal", 0.4, "#b9bbbd", 0.34, 1.0),
    ("seat_cloth", "cloth", 0.2, "#4a545d", 0.95, 0.0),
    ("velour", "velour", 0.3, "#46525c", 0.95, 0.0),
    ("headliner", "felt", 0.3, "#b4b0a7", 0.96, 0.0),
    ("carpet", "felt", 0.6, "#35373a", 0.96, 0.0),
];

/// The plain paint under a finish, and its relief with the length of one repeat.
pub(crate) fn finish(kind: &str, hex: Option<&str>, n: &[f64]) -> Res<(Look, &'static str, f64)> {
    let Some(&(_, relief, length, usual, rough, metal)) = FINISHES.iter().find(|f| f.0 == kind) else {
        let all: Vec<&str> = FINISHES.iter().map(|f| f.0).collect();
        return Err(format!("finish: I don't have \"{kind}\" (try {})", all.join(", ")));
    };
    let values = [n.first().copied().unwrap_or(rough), n.get(1).copied().unwrap_or(metal)];
    let under = if kind == "car_paint" { "lacquer" } else { "paint" };
    let look = crate::eval::plain_look(under, hex.unwrap_or(usual), &values).map_err(|e| e.replace(under, "finish"))?;
    Ok((look, relief, length))
}

/// Pixels along one repeat of a grey set. The fine reliefs need five to a grain.
fn grain_px(kind: &str, tile: f64) -> u32 {
    let most = if reze_tex::mat_vehicle::fine(kind) { 2048 } else { 1024 };
    ((tile * 4096.0).ceil() as u32).next_power_of_two().clamp(256, most)
}

/// `paint(..) |> grain("leather", 20cm)`: the paint keeps its colour and gloss and takes the
/// relief and light-and-shade of a grey set shared by every paint.
pub(crate) fn grain(old: &Look, kind: &str, repeat: f64) -> Res<Look> {
    if old.base.is_none() {
        return Err("grain: works on paint or lacquer".into());
    }
    if kind != "paint" && !NAMED.split(' ').any(|n| n == kind) {
        return Err(format!("grain: I don't have \"{kind}\" (try paint, {})", NAMED.replace(' ', ", ")));
    }
    let base = old.base.as_ref().expect("checked");
    let tile = neat(repeat);
    let recipe = json!({"kind": "mat", "name": format!("tint_{kind}"), "repeat": tile});
    let size = grain_px(kind, tile);
    let mut look = textured(format!("{}_grain_{kind}_{}mm", old.id, (tile * 1000.0).round()), recipe, size);
    look.material = old.material.clone();
    // the grey sets sit at 0.9 brightness and 0.75 roughness
    let colour = |i: usize| old.material["base_color"][i].as_f64().unwrap_or(1.0);
    let lift = if reze_tex::mat_vehicle::flat(kind) { 1.0 } else { 1.0 / 0.787 };
    look.material["base_color"] = json!([
        neat((colour(0) * lift).min(1.0)),
        neat((colour(1) * lift).min(1.0)),
        neat((colour(2) * lift).min(1.0)),
        colour(3)
    ]);
    let rough = base["rough"].as_f64().unwrap_or(0.7);
    look.material["roughness"] = json!(neat((rough / 0.75).min(1.0)));
    Ok(look)
}

/// The id of the picture set a look uses: grey sets are shared between paints.
pub(crate) fn texture_id(look: &Look) -> String {
    match &look.texture {
        Some(t) if t["recipe"]["name"].as_str().is_some_and(|n| n.starts_with("tint_")) => {
            let (name, tile) = (t["recipe"]["name"].as_str().unwrap_or(""), t["recipe"]["repeat"].as_f64().unwrap_or(1.0));
            let px = t["size"].as_u64().unwrap_or(0);
            // a size asked for with res() is a set of its own
            let own = if px == u64::from(grain_px(&name[5..], tile)) { String::new() } else { format!("_{px}px") };
            format!("tex_{name}_{}mm{own}", (tile * 1000.0).round())
        }
        _ => format!("tex_{}", look.id),
    }
}

/// One word for lived-in paint: uneven gloss, grime in the hollows and low down, worn edges.
pub(crate) fn weathered(looks: &mut Vec<Look>, shape: &[Piece], amount: f64) -> Res<Shape> {
    let a = amount.clamp(0.0, 1.0);
    let mut out = layer(looks, shape, "vary", 1.0, None)?;
    out = layer(looks, &out, "wear", a * 0.6, None)?;
    layer(looks, &out, "grime", a, None)
}

/// `shape |> res(4096)`: the size of the shape's texture, for close-ups.
pub(crate) fn res(looks: &mut Vec<Look>, shape: &[Piece], px: f64) -> Res<Shape> {
    let size = px as u32;
    if px != size as f64 || size < 256 || !reze_tex::valid_texture_size(size) {
        return Err("res: use 256, 512, 1024, 2048, 4096 or 8192".into());
    }
    let mut out = Vec::with_capacity(shape.len());
    for piece in shape {
        let Some(mut look) = piece.material.map(|i| looks[i].clone()) else {
            return Err("res: paint or texture the shape first".into());
        };
        let Some(texture) = &mut look.texture else {
            return Err("res: works on texture() and on shapes with layers, not plain paint".into());
        };
        // A fitted tile can share the longest automatically chosen set.
        // A chosen resolution must stay attached to its own tile.
        texture["size"] = json!(size);
        texture["keep_size"] = json!(true);
        if let Some(t) = texture.as_object_mut() {
            t.remove("fit");
        }
        look.id += &format!("_r{size}");
        let index = looks.iter().position(|l| *l == look).unwrap_or_else(|| {
            looks.push(look);
            looks.len() - 1
        });
        out.extend(painted(std::slice::from_ref(piece), index).iter().cloned());
    }
    Ok(out.into())
}

/// As deep as open water goes; reze-tex holds the layer to the same limit.
const DEEPEST_M: f64 = 1000.0;

/// `shape |> lake(2m)`, `river(1m)`, `puddle()`: the upward faces become open water.
pub(crate) fn open_water(looks: &mut Vec<Look>, shape: &[Piece], kind: &str, depth: f64, hex: Option<&String>) -> Res<Shape> {
    if !(depth > 0.0 && depth <= DEEPEST_M) {
        return Err(format!("{kind}: the depth has to be more than 0 and at most {DEEPEST_M} metres, not {depth}"));
    }
    // any plain base will do: the water layer replaces every texel of the upward faces
    let recipe = json!({"kind": "mat", "name": "paint", "repeat": 1.0, "colors": [[0.08, 0.14, 0.15]]});
    let base = textured(format!("open_water_{kind}"), recipe, 1024);
    let index = looks.iter().position(|l| *l == base).unwrap_or_else(|| {
        looks.push(base);
        looks.len() - 1
    });
    let wet: Vec<Piece> = painted(shape, index).iter().cloned().collect();
    // the layer's amount carries the depth in tens of metres
    layer(looks, &wet, kind, depth / 10.0, hex)
}

/// Dielectric `powder_coat(shape, "#hex", rough?)` and `enamel_paint(shape, "#hex", rough?)`.
pub(crate) fn paint_preset(kind: &str, hex: &str, rough: Option<f64>) -> Res<(Look, f64)> {
    let srgb = color(hex, false).map_err(|e| format!("{kind}: {e}"))?;
    let repeat = if kind == "powder_coat" { 0.4 } else { 0.5 };
    let mut recipe = json!({
        "kind": "mat",
        "name": kind,
        "repeat": repeat,
        "colors": [srgb]
    });
    let mut id = format!("{kind}_{}", hex.trim_start_matches('#').to_lowercase());
    if let Some(r) = rough {
        let rc = neat(r.clamp(0.08, 0.85));
        recipe["rough"] = json!(rc);
        id += &format!("_r{}", (rc * 100.0).round() as u32);
    }
    Ok((textured(id, recipe, 1024), repeat))
}

/// Build a watertight rectangular plate facing `+Z` (`[-w/2..w/2, -h/2..h/2, -t/2..t/2]`)
/// with exact `[0, 1]^2` UV mapping on the front face and non-overlapping border UVs on sides/back.
fn decal_plate_mesh(w: f32, h: f32, t: f32) -> reze_types::MeshData {
    let (hw, hh, ht) = (w * 0.5, h * 0.5, t * 0.5);
    let mut positions = Vec::with_capacity(24);
    let mut normals = Vec::with_capacity(24);
    let mut uvs = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(12);

    let mut push_face = |pts: [[f32; 3]; 4], nrm: [f32; 3], uv: [[f32; 2]; 4]| {
        let base = positions.len() as u32;
        for i in 0..4 {
            positions.push(pts[i]);
            normals.push(nrm);
            uvs.push(uv[i]);
        }
        indices.push([base, base + 1, base + 2]);
        indices.push([base, base + 2, base + 3]);
    };

    // Front +Z face: full crisp decal UV [0.008..0.992]^2 (v=0 at top, v=1 at bottom)
    push_face(
        [[-hw, -hh, ht], [hw, -hh, ht], [hw, hh, ht], [-hw, hh, ht]],
        [0.0, 0.0, 1.0],
        [[0.008, 0.992], [0.992, 0.992], [0.992, 0.008], [0.008, 0.008]],
    );
    // Back -Z & 4 side faces mapped to tiny disjoint non-overlapping border strips in [0.0..0.006]
    push_face(
        [[hw, -hh, -ht], [-hw, -hh, -ht], [-hw, hh, -ht], [hw, hh, -ht]],
        [0.0, 0.0, -1.0],
        [[0.001, 0.001], [0.004, 0.001], [0.004, 0.004], [0.001, 0.004]],
    );
    push_face(
        [[-hw, -hh, -ht], [-hw, -hh, ht], [-hw, hh, ht], [-hw, hh, -ht]],
        [-1.0, 0.0, 0.0],
        [[0.001, 0.005], [0.003, 0.005], [0.003, 0.007], [0.001, 0.007]],
    );
    push_face(
        [[hw, -hh, ht], [hw, -hh, -ht], [hw, hh, -ht], [hw, hh, ht]],
        [1.0, 0.0, 0.0],
        [[0.004, 0.005], [0.006, 0.005], [0.006, 0.007], [0.004, 0.007]],
    );
    push_face(
        [[-hw, hh, ht], [hw, hh, ht], [hw, hh, -ht], [-hw, hh, -ht]],
        [0.0, 1.0, 0.0],
        [[0.005, 0.001], [0.007, 0.001], [0.007, 0.003], [0.005, 0.003]],
    );
    push_face(
        [[-hw, -hh, -ht], [hw, -hh, -ht], [hw, -hh, ht], [-hw, -hh, ht]],
        [0.0, -1.0, 0.0],
        [[0.005, 0.0035], [0.007, 0.0035], [0.007, 0.0048], [0.005, 0.0048]],
    );

    reze_types::MeshData {
        mat_slots: vec![0; indices.len()],
        positions,
        normals,
        uvs,
        indices,
        closed: true,
        ..Default::default()
    }
}

/// Build a watertight 32-sided circular dial disk facing `+Z` (`diameter`, `thick`)
/// with exact planar circular UV mapping on the `+Z` face and non-overlapping corner UVs on rim/back.
fn gauge_dial_mesh(diameter: f32, thick: f32) -> reze_types::MeshData {
    let r = diameter * 0.5;
    let ht = thick * 0.5;
    const SIDES: usize = 32;
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut indices = Vec::new();

    // Front +Z disk center (vertex 0) and ring (1..=SIDES)
    let fc = positions.len() as u32;
    positions.push([0.0, 0.0, ht]);
    normals.push([0.0, 0.0, 1.0]);
    uvs.push([0.5, 0.5]);
    for i in 0..SIDES {
        let a = 2.0 * std::f32::consts::PI * (i as f32) / (SIDES as f32);
        let (ca, sa) = (a.cos(), a.sin());
        positions.push([r * ca, r * sa, ht]);
        normals.push([0.0, 0.0, 1.0]);
        uvs.push([0.5 + 0.49 * ca, 0.5 - 0.49 * sa]);
    }
    for i in 0..SIDES {
        let j = (i + 1) % SIDES;
        indices.push([fc, fc + 1 + i as u32, fc + 1 + j as u32]);
    }

    // Back -Z disk mapped into top-left corner outside the circle (u,v in 0.01..0.09)
    let bc = positions.len() as u32;
    positions.push([0.0, 0.0, -ht]);
    normals.push([0.0, 0.0, -1.0]);
    uvs.push([0.05, 0.05]);
    for i in 0..SIDES {
        let a = 2.0 * std::f32::consts::PI * (i as f32) / (SIDES as f32);
        let (ca, sa) = (a.cos(), a.sin());
        positions.push([r * ca, r * sa, -ht]);
        normals.push([0.0, 0.0, -1.0]);
        uvs.push([0.05 + 0.035 * ca, 0.05 + 0.035 * sa]);
    }
    for i in 0..SIDES {
        let j = (i + 1) % SIDES;
        indices.push([bc, bc + 1 + j as u32, bc + 1 + i as u32]);
    }

    // Rim quads mapped into bottom-left corner strip (u in 0.01..0.09, v in 0.92..0.98)
    for i in 0..SIDES {
        let j = (i + 1) % SIDES;
        let a0 = 2.0 * std::f32::consts::PI * (i as f32) / (SIDES as f32);
        let a1 = 2.0 * std::f32::consts::PI * (j as f32) / (SIDES as f32);
        let (c0, s0) = (a0.cos(), a0.sin());
        let (c1, s1) = (a1.cos(), a1.sin());
        let u0 = 0.01 + 0.08 * (i as f32 / SIDES as f32);
        let u1 = 0.01 + 0.08 * ((i + 1) as f32 / SIDES as f32);
        let base = positions.len() as u32;
        positions.push([r * c0, r * s0, -ht]);
        normals.push([c0, s0, 0.0]);
        uvs.push([u0, 0.92]);
        positions.push([r * c1, r * s1, -ht]);
        normals.push([c1, s1, 0.0]);
        uvs.push([u1, 0.92]);
        positions.push([r * c1, r * s1, ht]);
        normals.push([c1, s1, 0.0]);
        uvs.push([u1, 0.98]);
        positions.push([r * c0, r * s0, ht]);
        normals.push([c0, s0, 0.0]);
        uvs.push([u0, 0.98]);
        indices.push([base, base + 1, base + 2]);
        indices.push([base, base + 2, base + 3]);
    }

    reze_types::MeshData {
        mat_slots: vec![0; indices.len()],
        positions,
        normals,
        uvs,
        indices,
        closed: true,
        ..Default::default()
    }
}

fn hash_tag(s: &str) -> u32 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in s.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
    }
    h as u32
}

/// Build a textured 2D UV `gauge_dial`, `warning_placard`, or `decal_plate` piece.
pub(crate) fn decal_piece(
    looks: &mut Vec<Look>,
    kind: &str,
    w: f64,
    h: f64,
    params: String,
    colors: Vec<[f64; 3]>,
) -> Res<Shape> {
    if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
        return Err(format!("{kind}: sizes must be finite and greater than zero"));
    }
    let thick = if kind == "decal_gauge" {
        (w * 0.08).clamp(0.005, 0.025)
    } else {
        0.003
    };
    let md = if kind == "decal_gauge" {
        gauge_dial_mesh(w as f32, thick as f32)
    } else {
        decal_plate_mesh(w as f32, h as f32, thick as f32)
    };
    let aspect = (w / h).clamp(0.25, 8.0);
    let encoded_params = match kind {
        "decal_warning" => format!("{params}|{aspect:.3}"),
        "decal_plate" => format!("{params}@{aspect:.3}"),
        _ => params,
    };
    let recipe = json!({
        "kind": "mat",
        "name": kind,
        "repeat": 1.0,
        "colors": colors,
        "path": encoded_params
    });
    let id = format!("{kind}_{:08x}", hash_tag(&recipe.to_string()));
    let look = textured(id, recipe, 1024);
    let idx = looks.iter().position(|l| *l == look).unwrap_or_else(|| {
        looks.push(look);
        looks.len() - 1
    });
    let lo = [-w * 0.5, -h * 0.5, -thick * 0.5];
    let hi = [w * 0.5, h * 0.5, thick * 0.5];
    let mut p = Piece::new(json!({"op": "raw_mesh", "mesh": md}), lo, hi);
    p.material = Some(idx);
    Ok(vec![p].into())
}

/// `relief_sticker(kind, w, h, text?, depth_mm?, color?, metal?)`:
/// physically embossed/debossed 1024px Scharr-normal + cavity-AO sticker/plate.
#[allow(clippy::too_many_arguments)]
pub(crate) fn relief_sticker_piece(
    looks: &mut Vec<Look>,
    kind: &str,
    w: f64,
    h: f64,
    text: Option<&str>,
    depth_mm: f64,
    hex: Option<&str>,
    metal: Option<f64>,
) -> Res<Shape> {
    if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
        return Err("relief_sticker: width and height must be finite and greater than zero".into());
    }
    if !depth_mm.is_finite() || !(0.2..=12.0).contains(&depth_mm) {
        return Err("relief_sticker: depth_mm must be finite and in 0.2..=12.0".into());
    }
    let mat_name = match kind.to_ascii_lowercase().as_str() {
        "serial" | "plate" => "relief_serial",
        "badge" | "emblem" => "relief_badge",
        "stencil" | "hatch" | "deboss" => "relief_stencil",
        "rubber" | "tread" => "relief_rubber",
        other => {
            return Err(format!(
                "relief_sticker: unknown kind \"{other}\"; use serial, badge, stencil, or rubber"
            ))
        }
    };
    let mut colors = Vec::new();
    if let Some(hx) = hex {
        colors.push(color(hx, false).map_err(|e| format!("relief_sticker: {e}"))?);
    }
    let aspect = (w / h).clamp(0.25, 8.0);
    let metal_flag = match metal {
        Some(m) if m.is_finite() => u8::from(m >= 0.5),
        Some(_) => return Err("relief_sticker: metal must be finite (0 or 1)".into()),
        None => u8::from(mat_name != "relief_rubber"),
    };
    let label = text.unwrap_or("").replace('|', "/");
    let params = format!("{label}|{depth_mm:.2}|{aspect:.3}|{metal_flag}");
    let recipe = json!({
        "kind": "mat",
        "name": mat_name,
        "repeat": 1.0,
        "colors": colors,
        "path": params
    });
    let tag = recipe.to_string().bytes().fold(0xcbf2_9ce4_8422_2325u64, |acc, b| {
        (acc ^ b as u64).wrapping_mul(0x100_0000_01b3)
    });
    let look = textured(format!("{mat_name}_{:08x}", tag as u32), recipe, 1024);
    let idx = looks.iter().position(|l| *l == look).unwrap_or_else(|| {
        looks.push(look);
        looks.len() - 1
    });
    let thick = 0.004;
    let md = decal_plate_mesh(w as f32, h as f32, thick as f32);
    let lo = [-w * 0.5, -h * 0.5, -thick * 0.5];
    let hi = [w * 0.5, h * 0.5, thick * 0.5];
    let mut p = Piece::new(json!({"op": "raw_mesh", "mesh": md}), lo, hi);
    p.material = Some(idx);
    Ok(vec![p].into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn paint_presets_and_decal_primitives_compile_from_rz() {
        let src = r##"
let cab = box(0.6m, 0.9m, 0.35m) |> powder_coat("#52606d")
let door = box(0.54m, 0.82m, 0.02m) |> enamel_paint("#c83e2b") |> move(0m, 0m, 0.185m)
let dial = gauge_dial(0.14m, 0.72, "kPa", 100, "PRESSURE") |> move(-0.14m, 0.22m, 0.198m)
let warn = warning_placard(0.22m, 0.14m, "CAUTION", "HIGH VOLTAGE/240V AC") |> move(0.10m, 0.22m, 0.197m)
let sign = decal_plate(0.32m, 0.09m, "HARBOR POWER|配電盤 1号") |> move(0m, 0.36m, 0.197m)
show cab + door + dial + warn + sign
"##;
        let cmds = crate::compile(src, &[]).expect("paint presets and decals compile");
        let tex_count = cmds.iter().filter(|c| c["op"] == "create_texture").count();
        assert!(
            tex_count >= 5,
            "expected >= 5 generated textures (powder_coat, enamel_paint, gauge, warning, plate), got {tex_count}"
        );
    }

    #[test]
    fn relief_sticker_words_compile_and_reject_bad_inputs() {
        let src = r##"
let s1 = relief_sticker("serial", 0.24m, 0.10m, "SERIAL 0492-A", 2.4, "#c6ccd2", 1)
let s2 = relief_sticker("badge", 0.18m, 0.12m, "HARBOR", 2.8, "#b82824", 1) |> move(0.26m, 0m, 0m)
let s3 = relief_sticker("stencil", 0.22m, 0.12m, "ACCESS/HIGH TEMP", 2.6) |> move(0m, -0.16m, 0m)
let s4 = relief_sticker("rubber", 0.26m, 0.10m, "HEAVY DUTY 24R", 2.2) |> move(0.26m, -0.16m, 0m)
show s1 + s2 + s3 + s4
"##;
        let cmds = crate::compile(src, &[]).expect("relief_sticker compiles");
        let tex_count = cmds.iter().filter(|c| c["op"] == "create_texture").count();
        assert_eq!(tex_count, 4, "expected 4 relief textures");

        assert!(crate::compile(r#"show relief_sticker("unknown", 0.2m, 0.1m)"#, &[]).is_err());
        assert!(crate::compile(r#"show relief_sticker("serial", 0.2m, 0.1m, "X", -1)"#, &[]).is_err());
    }
}
