//! `reze making`: volume, mass, walls, draft and undercuts of each part, for someone who makes it.

use std::fs;

use reze_check::making::{making, Ask, Making};

/// A number with its unit, turned into the first unit listed; that one may be left out.
pub(crate) fn number(name: &str, text: &str, units: &[(&str, f64)]) -> Result<f64, String> {
    let bad = || format!("{name} needs a number above 0 in {}, not '{text}'", units[0].0);
    // the longest one that fits: 5mm ends in m too
    let unit = units.iter().filter(|u| text.ends_with(u.0)).max_by_key(|u| u.0.len());
    let (value, by) = unit.map_or((text, units[0].1), |u| (&text[..text.len() - u.0.len()], u.1));
    value.trim().parse::<f64>().ok().map(|v| v * by).filter(|v| *v > 0.0 && v.is_finite()).ok_or_else(bad)
}

fn run(args: &[String]) -> Result<Making, String> {
    let (mut file, mut settings, mut ask) = (None, Vec::new(), Ask::default());
    let mut draft_given = false;
    let mut args = args.iter();
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--json" => {}
            "--part" => ask.part = Some(value()?.clone()),
            "--density" => ask.density = Some(number(a, value()?, &[("kg/m3", 1.0), ("g/cm3", 1e3)])?),
            "--draft" => {
                ask.draft = number(a, value()?, &[("deg", 1.0)])?;
                draft_given = true;
            }
            "--wall" => ask.wall = Some(number(a, value()?, &[("mm", 1e-3), ("cm", 1e-2), ("m", 1.0)])?),
            "--pull" => {
                let v = value()?;
                let mut d = [0.0; 3];
                d[["x", "y", "z"].iter().position(|k| k == v).ok_or(format!("--pull needs x, y or z, not '{v}'"))?] = 1.0;
                ask.pull = Some(d.into());
            }
            "--set" => {
                let v = value()?;
                let (name, v) = v.split_once('=').ok_or(format!("--set needs name=value, not '{v}'"))?;
                settings.push((name.to_string(), v.to_string()));
            }
            _ if a.starts_with('-') => return Err(format!("unknown making option: {a}")),
            _ if file.is_none() => file = Some(a),
            _ => return Err("making takes one file".into()),
        }
    }
    let file = file.ok_or("making needs a file: reze making FILE.rz|FILE.glb [--part NAME] [--density 7850] [--pull y] [--draft 1deg] [--wall 1mm] [--json]")?;
    if draft_given && ask.pull.is_none() {
        return Err("--draft needs --pull x, y or z (the direction the mold opens)".into());
    }
    let bytes = if file.to_ascii_lowercase().ends_with(".rz") {
        let (store, notes) = crate::make::build(file, &settings)?;
        crate::check::plain(&store, notes.motion.as_ref())?
    } else if settings.is_empty() {
        fs::read(file).map_err(|e| format!("failed reading '{file}': {e}"))?
    } else {
        return Err("--set needs a .rz script".into());
    };
    making(&bytes, &ask).map_err(|e| format!("{file}: {e}"))
}

/// Exit code 0: every part measured, 1: some part has no volume, 2: could not measure.
pub fn cmd_making(args: &[String]) -> i32 {
    match run(args) {
        Ok(m) => {
            println!("{}", if args.iter().any(|a| a == "--json") { m.json().to_string() } else { m.text() });
            (m.refused() > 0) as i32
        }
        Err(e) => {
            eprintln!("{e}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::number;

    #[test]
    fn numbers_take_their_units() {
        let density = |t: &str| number("--density", t, &[("kg/m3", 1.0), ("g/cm3", 1e3)]);
        assert_eq!(density("7853"), Ok(7853.0));
        assert_eq!(density("7853kg/m3"), Ok(7853.0));
        assert_eq!(density("2.7g/cm3"), Ok(2700.0));
        assert!(density("-1").is_err() && density("steel").is_err() && density("7mm").is_err());
    }
}
