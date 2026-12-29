//! Direct `.rz` script words backed by the `reze-thread` helical screw-thread crate:
//! - `threaded_rod(spec, length, left_hand?, starts?, sides?)`
//! - `thread_bolt(spec, length, head?, head_height?, drive?, left_hand?)`
//! - `thread_nut(spec, height?, left_hand?)`

use reze_thread::{
    build_thread_bolt, build_thread_nut, build_threaded_rod, parse_thread_spec, BoltDrive,
    BoltHead, BoltParams, NutParams, RodParams,
};
use reze_types::MeshData;
use serde_json::json;

use super::{Look, Piece, Res, Run, Val};

pub(crate) const NAMES: &[&str] = &["threaded_rod", "thread_bolt", "thread_nut"];

fn req_text<'a>(v: Option<&'a Val>, who: &str) -> Res<&'a str> {
    match v {
        Some(Val::Text(s)) => Ok(s.as_str()),
        _ => Err(format!("{who}: expected a thread spec string like \"M12x1.75\"")),
    }
}

fn req_len_mm(v: Option<&Val>, who: &str) -> Res<f64> {
    match v {
        Some(Val::Num(m, _)) => Ok(*m * 1000.0),
        _ => Err(format!("{who}: expected a length (e.g. 40mm)")),
    }
}

fn opt_len_mm(v: Option<&Val>) -> Res<Option<f64>> {
    match v {
        None | Some(Val::Unset) => Ok(None),
        Some(Val::Num(m, _)) => Ok(Some(*m * 1000.0)),
        Some(_) => Err("expected a length or unset".into()),
    }
}

fn opt_bool(v: Option<&Val>, default: bool) -> Res<bool> {
    match v {
        None | Some(Val::Unset) => Ok(default),
        Some(Val::Bool(b)) => Ok(*b),
        Some(Val::Num(n, _)) if n.is_finite() => Ok(*n != 0.0),
        Some(_) => Err("expected 0/1 or true/false".into()),
    }
}

fn opt_u32(v: Option<&Val>, default: u32, who: &str) -> Res<u32> {
    match v {
        None | Some(Val::Unset) => Ok(default),
        Some(Val::Num(n, _)) if n.is_finite() && *n >= 0.0 && (*n - n.round()).abs() < 1e-6 => {
            Ok(n.round() as u32)
        }
        Some(_) => Err(format!("{who}: expected a positive integer")),
    }
}

fn opt_text<'a>(v: Option<&'a Val>, default: &'a str) -> Res<&'a str> {
    match v {
        None | Some(Val::Unset) => Ok(default),
        Some(Val::Text(s)) => Ok(s.as_str()),
        Some(_) => Err("expected text".into()),
    }
}

fn parse_head(s: &str) -> Res<BoltHead> {
    match s.to_ascii_lowercase().as_str() {
        "hex" | "hex_head" => Ok(BoltHead::Hex),
        "socket" | "socket_cap" | "cap" => Ok(BoltHead::Socket),
        "flange" | "hex_flange" => Ok(BoltHead::Flange),
        other => Err(format!(
            "thread_bolt: unknown head \"{other}\"; use hex, socket or flange"
        )),
    }
}

fn parse_drive(s: &str) -> Res<BoltDrive> {
    match s.to_ascii_lowercase().as_str() {
        "none" | "" => Ok(BoltDrive::None),
        "hex" | "allen" => Ok(BoltDrive::Hex),
        "torx" | "star" => Ok(BoltDrive::Torx),
        other => Err(format!(
            "thread_bolt: unknown drive \"{other}\"; use none, hex or torx"
        )),
    }
}

/// Past this many turns the mesh takes minutes to check, so refuse it at once.
const MAX_TURNS: f64 = 400.0;

fn check_turns(length_mm: f64, pitch_mm: f64, who: &str) -> Res<()> {
    if length_mm > MAX_TURNS * pitch_mm {
        return Err(format!(
            "{who}: length {length_mm} mm is over {MAX_TURNS} turns of a {pitch_mm} mm pitch; use {} mm or less",
            (MAX_TURNS * pitch_mm).floor()
        ));
    }
    Ok(())
}

fn thread_piece(run: &mut Run, md: MeshData) -> Piece {
    let (lo_f, hi_f) = md.bounds();
    let lo = [lo_f[0] as f64, lo_f[1] as f64, lo_f[2] as f64];
    let hi = [hi_f[0] as f64, hi_f[1] as f64, hi_f[2] as f64];
    let mut p = Piece::new(json!({"op": "raw_mesh", "mesh": md}), lo, hi);
    p.material = Some(run.look(Look {
        id: "thread_steel".to_string(),
        texture: None,
        material: json!({
            "base_color": [0.76, 0.78, 0.81, 1.0],
            "metallic": 0.92,
            "roughness": 0.28
        }),
        base: None,
    }));
    p
}

pub(crate) fn call(run: &mut Run, name: &str, v: Vec<Val>) -> Res<Val> {
    match name {
        "threaded_rod" => {
            let spec_s = req_text(v.first(), "threaded_rod")?;
            let length_mm = req_len_mm(v.get(1), "threaded_rod")?;
            let left_hand = opt_bool(v.get(2), false)?;
            let starts = opt_u32(v.get(3), 1, "threaded_rod")?;
            let sides = opt_u32(v.get(4), 48, "threaded_rod")? as usize;
            let spec = parse_thread_spec(spec_s, starts.min(u8::MAX as u32) as u8, left_hand)
                .map_err(|e| format!("threaded_rod: {e}"))?;
            check_turns(length_mm, spec.pitch_mm, "threaded_rod")?;
            let md = build_threaded_rod(&RodParams {
                spec,
                length_mm,
                sides,
            })
            .map_err(|e| format!("threaded_rod: {e}"))?;
            Ok(Val::Shape(vec![thread_piece(run, md)].into()))
        }
        "thread_bolt" => {
            let spec_s = req_text(v.first(), "thread_bolt")?;
            let length_mm = req_len_mm(v.get(1), "thread_bolt")?;
            let head = parse_head(opt_text(v.get(2), "hex")?)?;
            let head_height_mm = opt_len_mm(v.get(3))?;
            let default_drive = match head {
                BoltHead::Socket => "hex",
                BoltHead::Hex | BoltHead::Flange => "none",
            };
            let drive = parse_drive(opt_text(v.get(4), default_drive)?)?;
            let left_hand = opt_bool(v.get(5), false)?;
            let spec =
                parse_thread_spec(spec_s, 1, left_hand).map_err(|e| format!("thread_bolt: {e}"))?;
            check_turns(length_mm, spec.pitch_mm, "thread_bolt")?;
            check_turns(head_height_mm.unwrap_or(0.0), spec.pitch_mm, "thread_bolt")?;
            let md = build_thread_bolt(&BoltParams {
                spec,
                length_mm,
                head,
                head_height_mm,
                drive,
                sides: 48,
            })
            .map_err(|e| format!("thread_bolt: {e}"))?;
            Ok(Val::Shape(vec![thread_piece(run, md)].into()))
        }
        "thread_nut" => {
            let spec_s = req_text(v.first(), "thread_nut")?;
            let height_mm = opt_len_mm(v.get(1))?;
            let left_hand = opt_bool(v.get(2), false)?;
            let spec =
                parse_thread_spec(spec_s, 1, left_hand).map_err(|e| format!("thread_nut: {e}"))?;
            check_turns(height_mm.unwrap_or(0.0), spec.pitch_mm, "thread_nut")?;
            let md = build_thread_nut(&NutParams {
                spec,
                height_mm,
                sides: 48,
            })
            .map_err(|e| format!("thread_nut: {e}"))?;
            Ok(Val::Shape(vec![thread_piece(run, md)].into()))
        }
        _ => Err(format!("unknown thread function {name}")),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn thread_words_compile_from_rz() {
        let src = r#"
let r = threaded_rod("M12x1.75", 30mm, 0, 1, 48)
let b = thread_bolt("M10x1.5", 25mm, "socket", 10mm, "hex", 0) |> move(25mm, 0m, 0m)
let n = thread_nut("M10x1.5", 8.4mm, 0) |> move(50mm, 0m, 0m)
let a = threaded_rod("ACME-1/2-10", 40mm, 1, 2, 48) |> move(80mm, 0m, 0m)
show r + b + n + a
"#;
        let cmds = crate::compile(src, &[]).expect("thread words compile");
        assert!(
            cmds.iter().any(|c| c["op"] == "create_mesh"),
            "thread words must emit create_mesh commands"
        );
    }

    #[test]
    fn thread_words_reject_bad_inputs() {
        assert!(crate::compile("show threaded_rod(\"M99\", 20mm)", &[]).is_err());
        assert!(crate::compile("show thread_bolt(\"M10x1.5\", -5mm)", &[]).is_err());
        assert!(crate::compile("show thread_nut(\"M10x1.5\", 0.5mm)", &[]).is_err());
        assert!(crate::compile("show threaded_rod(\"M12x1.75\", 100m)", &[]).is_err());
    }
}
