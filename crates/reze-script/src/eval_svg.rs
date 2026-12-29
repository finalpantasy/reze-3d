//! Direct `.rz` script words backed by the clean-room `reze-svg` crate:
//! - `svg_prism(svg_or_d, width, depth, bevel?)`
//! - `svg_relief(svg_or_d, width, height, depth)`

use reze_svg::{extrude_relief_plaque, svg_prism_mesh, MAX_SVG_BYTES};
use reze_types::MeshData;
use serde_json::json;

use super::{Look, Piece, Res, Run, Val};

pub(crate) const NAMES: &[&str] = &["svg_prism", "svg_relief"];

fn mesh_piece(run: &mut Run, md: MeshData, look: Option<Look>) -> Piece {
    let (lo32, hi32) = md.bounds();
    let lo = [lo32[0] as f64, lo32[1] as f64, lo32[2] as f64];
    let hi = [hi32[0] as f64, hi32[1] as f64, hi32[2] as f64];
    let mut p = Piece::new(json!({"op": "raw_mesh", "mesh": md}), lo, hi);
    p.material = look.map(|l| run.look(l));
    p
}

fn opt_num(v: Option<&Val>, default: f64) -> Res<f64> {
    match v {
        None | Some(Val::Unset) => Ok(default),
        Some(Val::Num(n, _)) if n.is_finite() => Ok(*n),
        Some(Val::Num(..)) => Err("expected a finite length".into()),
        Some(_) => Err("expected a length".into()),
    }
}

fn resolve_svg_input(run: &Run, raw: &str, word: &str) -> Res<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{word}: SVG input is empty"));
    }
    if trimmed.starts_with('<') {
        return Ok(raw.to_string());
    }
    let looks_like_file = !trimmed.contains('\n')
        && !trimmed.contains('\r')
        && trimmed.to_ascii_lowercase().ends_with(".svg");
    if looks_like_file {
        let dir = run.files[run.here]
            .dir()
            .ok_or_else(|| format!("{word}: built-in parts cannot read .svg files"))?;
        let path = dir.join(trimmed);
        let meta = std::fs::metadata(&path).map_err(|e| {
            format!("{word}: cannot open '{trimmed}' relative to script folder: {e}")
        })?;
        if meta.len() > MAX_SVG_BYTES as u64 {
            return Err(format!(
                "{word}: '{trimmed}' exceeds max SVG size ({MAX_SVG_BYTES} bytes)"
            ));
        }
        reze_files::used(&path);
        return std::fs::read_to_string(&path)
            .map_err(|e| format!("{word}: failed to read '{trimmed}': {e}"));
    }
    Ok(raw.to_string())
}

fn relief_look(id: &str, base: [f64; 4], rough: f64, metal: f64) -> Look {
    Look {
        id: id.to_string(),
        texture: None,
        material: json!({
            "base_color": base,
            "metallic": metal,
            "roughness": rough,
        }),
        base: None,
    }
}

pub(crate) fn call(run: &mut Run, name: &str, v: Vec<Val>) -> Res<Val> {
    match name {
        "svg_prism" => {
            if v.len() < 3 || v.len() > 4 {
                return Err(format!("svg_prism takes 3 to 4 values, got {}", v.len()));
            }
            let raw = match &v[0] {
                Val::Text(s) => s.as_str(),
                _ => return Err("svg_prism: value 1 should be SVG text, path data, or a .svg file".into()),
            };
            let width = opt_num(v.get(1), 0.0)?;
            let depth = opt_num(v.get(2), 0.0)?;
            let bevel = opt_num(v.get(3), 0.0)?;
            if width <= 0.0 || depth <= 0.0 {
                return Err("svg_prism: width and depth must be greater than zero".into());
            }
            if bevel < 0.0 {
                return Err("svg_prism: bevel cannot be negative".into());
            }
            if bevel * 2.0 > depth.min(width) {
                return Err("svg_prism: bevel must be at most half the depth".into());
            }
            let src = resolve_svg_input(run, raw, "svg_prism")?;
            let md = svg_prism_mesh(&src, width, depth, bevel).map_err(|e| e.to_string())?;
            Ok(Val::Shape(vec![mesh_piece(run, md, None)].into()))
        }
        "svg_relief" => {
            if v.len() != 4 {
                return Err(format!("svg_relief takes 4 values, got {}", v.len()));
            }
            let raw = match &v[0] {
                Val::Text(s) => s.as_str(),
                _ => return Err("svg_relief: value 1 should be SVG text, path data, or a .svg file".into()),
            };
            let width = opt_num(v.get(1), 0.0)?;
            let height = opt_num(v.get(2), 0.0)?;
            let depth = opt_num(v.get(3), 0.0)?;
            if width <= 0.0 || height <= 0.0 || depth <= 0.0 {
                return Err("svg_relief: width, height, and depth must be greater than zero".into());
            }
            let src = resolve_svg_input(run, raw, "svg_relief")?;
            let (plaque, emblem) =
                extrude_relief_plaque(&src, width, height, depth).map_err(|e| e.to_string())?;
            let plaque_look = relief_look("svg_relief_plaque", [0.055, 0.068, 0.088, 1.0], 0.52, 0.35);
            let emblem_look = relief_look("svg_relief_emblem", [0.76, 0.55, 0.16, 1.0], 0.26, 0.92);
            let pieces = vec![
                mesh_piece(run, plaque, Some(plaque_look)),
                mesh_piece(run, emblem, Some(emblem_look)),
            ];
            Ok(Val::Shape(pieces.into()))
        }
        _ => Err(format!("unknown svg function {name}")),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn svg_words_compile_and_reject_bad_inputs() {
        let src = r##"
let ring = svg_prism("M 0 0 L 100 0 L 100 100 L 0 100 Z M 25 25 L 25 75 L 75 75 L 75 25 Z", 0.40m, 0.04m, 4mm) |> paint("#d4a438", 0.28, 0.9)
let plaque = svg_relief("<svg viewBox='0 0 100 100'><circle cx='50' cy='50' r='44'/><circle cx='50' cy='50' r='28'/></svg>", 0.48m, 0.48m, 0.025m) |> move(0.60m, 0m, 0m)
show ring + plaque
"##;
        let cmds = crate::compile(src, &[]).expect("svg_prism and svg_relief compile");
        assert!(cmds.iter().filter(|c| c["op"] == "create_mesh").count() >= 3);
        assert!(crate::compile(r#"show svg_prism("M 0 0", 0.2m, 0.02m)"#, &[]).is_err());
        assert!(crate::compile(r#"show svg_prism("<svg><unclosed></svg>", 0.2m, 0.02m)"#, &[]).is_err());
        assert!(crate::compile(r#"show svg_relief("<svg/>", 0.2m, 0.2m, -1mm)"#, &[]).is_err());
    }

    #[test]
    fn svg_prism_reads_relative_svg_file() {
        let tmp = std::env::temp_dir().join("reze_svg_script_file_test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).expect("mkdir");
        std::fs::write(
            tmp.join("emblem.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" fill-rule="evenodd"><circle cx="50" cy="50" r="45"/><circle cx="50" cy="50" r="25"/></svg>"#,
        )
        .expect("write svg");
        let compiled = crate::compile_in(
            r#"show svg_prism("emblem.svg", 0.30m, 0.03m, 2mm)"#,
            &[],
            &tmp,
        )
        .expect("compile from file");
        let _ = std::fs::remove_dir_all(&tmp);
        assert!(compiled.commands.iter().any(|c| c["op"] == "create_mesh"));
    }
}
