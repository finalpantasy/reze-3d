//! `reze mask`: where one mask of a script puts its paint, as an answer in words and as a picture.

use std::path::Path;
use std::sync::OnceLock;

use reze_scene::SceneStore;
use reze_tex::mask::{cover, Cover};
use reze_types::mask::Coat;
use serde_json::{json, Value};

const HELP: &str = "\
reze mask FILE.rz MASK [-o PICTURE.png] [--set name=value] [--json] [picture options]
  MASK: the name of a mask in the script, or a mask itself in quotes: 'stripe(12cm, \"up\", 1m)'
  Prints how much of each part the mask covers, where, and which way that surface faces.
  -o draws the model in grey with the mask in pink. Picture options are those of reze shot, such as
  --views 35:15,-90:10 --size 1280x720 --zoom part.";

static MODEL: OnceLock<Vec<u8>> = OnceLock::new();

pub fn cmd_mask(args: &[String]) -> i32 {
    if args.len() < 2 || args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{HELP}");
        return if args.len() < 2 { 2 } else { 0 };
    }
    match mask(args, false) {
        Ok((text, shot)) => {
            println!("{text}");
            shot.map_or(0, |a| reze_view::cmd_shot(&a, model))
        }
        Err(e) => {
            if args.iter().any(|a| a == "--json") {
                return crate::brief::failure("mask", 1, &e);
            }
            eprintln!("{e}");
            1
        }
    }
}

pub(super) fn model(_: &Path) -> Result<Vec<u8>, String> {
    MODEL.get().cloned().ok_or_else(|| "mask picture needs a model".into())
}

pub(super) fn mask(args: &[String], mut as_json: bool) -> Result<(String, Option<Vec<String>>), String> {
    if args.len() < 2 {
        return Err(HELP.into());
    }
    let (script, name) = (&args[0], &args[1]);
    let (mut settings, mut shot, mut drawn) = (Vec::new(), vec![script.clone()], false);
    let mut rest = args[2..].iter();
    while let Some(a) = rest.next() {
        match a.as_str() {
            "--json" => as_json = true,
            "--set" => {
                let v = rest.next().and_then(|v| v.split_once('=')).ok_or("--set needs name=value")?;
                settings.push((v.0.to_string(), v.1.to_string()));
            }
            _ => {
                drawn |= a == "-o" || a == "--out";
                shot.push(a.clone());
            }
        }
    }
    let source = std::fs::read_to_string(script).map_err(|e| format!("failed reading '{script}': {e}"))?;
    let dir = Path::new(script).parent().unwrap_or(Path::new("."));
    let made = reze_script::show_mask(&source, &settings, dir, name).map_err(|e| format!("{script}: {e}"))?;
    crate::scene_models::stop(&made.models).map_err(|e| format!("{script}: {e}"))?;
    let mut commands = made.commands;
    // the numbers come from the shape, not from the picture, so without a picture nothing is baked
    let bakes: Vec<(String, String)> = commands
        .iter()
        .filter(|c| c["op"] == "bake_mesh_textures")
        .map(|c| (c["mesh_id"].as_str().unwrap_or("").into(), c["base_texture_id"].as_str().unwrap_or("").into()))
        .collect();
    let coats: Vec<(String, Option<Coat>)> = bakes
        .iter()
        .map(|(mesh, look)| {
            let c = commands.iter().find(|c| c["op"] == "create_texture" && c["id"] == look.as_str());
            let coat = c.and_then(|c| serde_json::from_value(c["recipe"]["layers"][0]["coat"].clone()).ok());
            (mesh.clone(), coat)
        })
        .collect();
    if !drawn {
        commands.retain(|c| c["op"] == "create_mesh");
        for c in &mut commands {
            c.as_object_mut().map(|o| o.remove("material_id"));
        }
    }
    let lines: Vec<String> = commands.iter().map(Value::to_string).collect();
    let mut store = SceneStore::new();
    store.prepare_ahead_with(&lines.iter().map(String::as_str).collect::<Vec<_>>(), &made.known);
    reze_scene::nothing::run(&mut store, &commands, &lines, |s, l| crate::execute_wire_line(s, &mut None, l, None))
        .map_err(|(i, why)| format!("{script}: {} {}: {why}", commands[i]["op"].as_str().unwrap_or("?"), commands[i]["id"].as_str().unwrap_or_default()))?;
    let view = store.state.as_export_view();
    let mut found: Vec<(String, Cover)> = Vec::new();
    for (mesh, coat) in &coats {
        let (Some(c), Some(m)) = (coat, view.meshes.iter().find(|m| m.id == mesh)) else { continue };
        let part = mesh.split("_mask_").next().unwrap_or(mesh).to_string();
        found.push((part, cover(&c.mask, c.frame.as_ref(), m.data).map_err(|e| format!("{name}: {}", e.message))?));
    }
    let text = if as_json {
        let parts: Vec<Value> = found
            .iter()
            .map(|(part, c)| {
                let has_box = c.lo[0] <= c.hi[0];
                let (from, to) = if has_box { (json!(c.lo), json!(c.hi)) } else { (Value::Null, Value::Null) };
                json!({"part": part, "share": c.covered / c.area.max(1e-12), "covered_m2": c.covered, "surface_m2": c.area, "areas": c.areas, "from": from, "to": to, "faces": side(c)})
            })
            .collect();
        json!({"mask": name, "parts": parts}).to_string()
    } else {
        answer(name, &found)
    };
    if !drawn {
        return Ok((text, None));
    }
    let _ = MODEL.set(reze_export::export_glb_bytes(&view, false).map_err(|e| e.message)?);
    Ok((text, Some(shot)))
}

fn side(c: &Cover) -> &'static str {
    let k = (0..3).max_by(|&a, &b| c.n[a].abs().total_cmp(&c.n[b].abs())).unwrap_or(0);
    let sides = [["left (+x)", "right (-x)"], ["up", "down"], ["front (+z)", "back (-z)"]];
    match c.n[k] {
        n if n > 0.6 => sides[k][0],
        n if n < -0.6 => sides[k][1],
        _ => "several ways",
    }
}

fn size(m2: f64) -> String {
    match m2 {
        a if a >= 0.1 => format!("{a:.2} m2"),
        a if a >= 1e-4 => format!("{:.1} cm2", a * 1e4),
        a => format!("{:.1} mm2", a * 1e6),
    }
}

fn answer(name: &str, found: &[(String, Cover)]) -> String {
    let at = |p: [f32; 3]| format!("[{}]", p.map(|x| format!("{}m", (x * 1000.0).round() / 1000.0 + 0.0)).join(", "));
    let mut out = Vec::new();
    for (part, c) in found.iter().filter(|(_, c)| c.covered > 0.0) {
        let share = c.covered / c.area.max(1e-12) * 100.0;
        let share = if share < 1.0 { format!("{share:.2}%") } else { format!("{share:.0}%") };
        let mut line = format!("{name} covers {share} of {part}: {} of {}", size(c.covered), size(c.area));
        if c.lo[0] <= c.hi[0] {
            let areas = if c.areas == 1 { "one area".into() } else { format!("{} separate areas", c.areas) };
            line += &format!(", in {areas}, from {} to {}, facing {}", at(c.lo), at(c.hi), side(c));
        } else {
            line += ", so faint everywhere that it hardly shows";
        }
        out.push(line);
    }
    let bare: Vec<&(String, Cover)> = found.iter().filter(|(_, c)| c.covered <= 0.0).collect();
    if out.is_empty() {
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for (_, c) in &bare {
            if c.area > 0.0 && c.all.0[0] <= c.all.1[0] {
                for k in 0..3 {
                    lo[k] = lo[k].min(c.all.0[k]);
                    hi[k] = hi[k].max(c.all.1[k]);
                }
            }
        }
        out.push(if bare.is_empty() || lo[0] > hi[0] {
            format!("{name} covers nothing: no shape here has a surface")
        } else {
            format!("{name} covers nothing: the surface runs from {} to {} where the mask was written", at(lo), at(hi))
        });
    } else if !bare.is_empty() {
        out.push(format!("not on {}", bare.iter().map(|b| b.0.as_str()).collect::<Vec<_>>().join(", ")));
    }
    out.join("\n")
}
