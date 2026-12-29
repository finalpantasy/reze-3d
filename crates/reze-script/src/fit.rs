//! Read and safely save the dimensions of an editable model.

use crate::parse::{self, Item, Kind};
use std::collections::BTreeMap;
use std::path::Path;

/// Read unique file-level numeric `let` values, in the requested units and order.
/// Keep formulas intact so dependent measurements continue to follow the
/// fitted dimensions in the saved model.
///
/// A fit evaluates many candidates in memory. Reject `@` commands before any
/// of them can run, including commands in a loop with a variable iteration
/// count. Imported parts only contribute shapes, see `eval::files::together`.
pub fn fit_values(source: &str, requested: &[(&str, &str)]) -> Result<Vec<f64>, String> {
    fn raw_line(items: &[Item]) -> Option<usize> {
        items.iter().find_map(|item| match item {
            Item::Raw(_, line) => Some(*line),
            Item::For { items, .. } => raw_line(items),
            _ => None,
        })
    }

    crate::on_script_stack(|| {
        let program = parse::program(source)?;
        if let Some(line) = raw_line(&program.items) {
            return Err(format!("line {line}: fit cannot run raw @ commands during a search"));
        }
        let mut found = BTreeMap::new();
        for &(name, _) in requested {
            if found.insert(name, None).is_some() {
                return Err(format!("duplicate parameter '{name}' (including fixed measurements)"));
            }
        }
        for item in &program.items {
            if let Item::Let(name, expr) = item {
                if let Some(slot) = found.get_mut(name.as_str()) {
                    if slot.replace(expr).is_some() {
                        return Err(format!(
                            "fit needs exactly one file-level 'let {name}', found more than one"
                        ));
                    }
                }
            }
        }
        requested
            .iter()
            .map(|&(name, unit)| {
                let expr = found[name].ok_or_else(|| format!("no file-level 'let {name}' in the model"))?;
                let (sign, kind) = match &expr.kind {
                    Kind::Neg(x) => (-1.0, &x.kind),
                    kind => (1.0, kind),
                };
                let Kind::Num(n, dim) = kind else {
                    return Err(format!(
                        "line {}: fit needs 'let {name}' to be a numeric literal",
                        expr.line
                    ));
                };
                let (scale, requested_dim) =
                    parse::unit(unit).ok_or_else(|| format!("unknown unit '{unit}' for '{name}'"))?;
                if *dim != requested_dim {
                    return Err(format!(
                        "unit '{unit}' is incompatible with 'let {name}' on line {}",
                        expr.line
                    ));
                }
                let value = sign * n / scale;
                if !value.is_finite() {
                    return Err(format!("'{name}' is too large in '{unit}'"));
                }
                // Conversion back from meters can turn 28cm into
                // 28.000000000000004cm. Shorten only when the literal
                // still evaluates to the exact same internal number.
                let short: f64 = format!("{value:.14e}").parse().unwrap();
                Ok(if short * scale == sign * n { short } else { value })
            })
            .collect()
    })
}

/// Save with the same checked rewrite as `vary`. A new file can also shadow a
/// built-in used by a *nested* script, which would break the original too.
/// Look only at the actual local dependencies beside such a destination.
pub fn fit_variant(source: &str, given: crate::diag::Given<'_>, save: &Path) -> Result<String, String> {
    let stem = save.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
    let builtin = crate::eval::PARTS
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case(stem));
    let parent = std::path::absolute(save)
        .ok()
        .and_then(|p| p.parent()?.canonicalize().ok());
    let live = if let Some(parent) = parent.filter(|_| builtin) {
        reze_files::new_build();
        crate::on_script_stack(|| {
            let (live, read) = reze_files::noting(|| crate::build_here(source, given, None, None));
            let live = crate::finished(live?);
            for path in read.keys() {
                if !path
                    .parent()
                    .is_some_and(|p| p.canonicalize().is_ok_and(|d| d == parent))
                {
                    continue;
                }
                // The read log also contains images and other non-script assets.
                let Ok(text) = std::fs::read_to_string(path) else {
                    continue;
                };
                if !text.contains("use") {
                    continue;
                }
                let Ok(program) = parse::program(&text) else {
                    continue;
                };
                for item in program.items {
                    if let Item::Use(name, ..) = item {
                        if name.trim_end_matches(".rz").eq_ignore_ascii_case(stem) && !parent.join(&name).is_file() {
                            return Err(format!("save would shadow use \"{name}\" in {}", path.display()));
                        }
                    }
                }
            }
            Ok(live)
        })?
    } else {
        crate::compile_given(source, given)?
    };
    crate::materialize(source, given, save, &live)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_dimensions_keep_readable_units_and_precision() {
        let v = fit_values("let x = 28cm let y = 1.2345678901234567m", &[("x", "cm"), ("y", "m")]).unwrap();
        assert_eq!(v, [28., 1.2345678901234567]);
    }

    #[test]
    fn file_literals_follow_the_parser_and_use_its_units() {
        let source = concat!(
            "# let w = 1mm\r\nlet text = \"let w = 2m @\"\r\n",
            "for i in 0..2 { let w = i }\n",
            "let w = (2.5e2mm) let slope = -0.25turn let ratio = .5\n",
            "let leg = { let w = 10cm w * 2 } let lip = 1in\n",
            "show box(w, leg, ratio * w)\n"
        );
        let result = fit_values(source, &[("slope", "deg"), ("w", "cm"), ("ratio", ""), ("lip", "mm")]).unwrap();
        for (value, expected) in result.iter().zip([-90.0, 25.0, 0.5, 25.4]) {
            assert!((value - expected).abs() < 1e-10);
        }
    }

    #[test]
    fn refuse_ambiguous_dependent_or_invalid_parameters() {
        for (source, unit, why) in [
            ("let other = 1m", "m", "no file-level"),
            ("for i in 0..2 { let w = 1m }", "m", "no file-level"),
            ("let w = 1m let w = 2m", "m", "more than one"),
            ("let d = 1m let w = d * 2", "m", "numeric literal"),
            ("let w = -sin(1rad)", "", "numeric literal"),
            ("let w = 2", "cm", "incompatible"),
            ("let w = 10cm", "deg", "incompatible"),
            ("let w = 1m", "m + 1m", "unknown unit"),
            ("let w = 1e307m", "mm", "too large"),
            ("let w = 1m\n@ {\"op\":\"render_preview\"}", "m", "raw @"),
            (
                "let w = 1m\nfor i in 0..0 {\n@ {\"op\":\"save_scene\"}\n}",
                "m",
                "raw @",
            ),
        ] {
            let error = fit_values(source, &[("w", unit)]).unwrap_err();
            assert!(error.contains(why), "{source} with {unit}: {error}");
        }
        let error = fit_values("let w = 1m", &[("w", "m"), ("w", "ft")]).unwrap_err();
        assert!(error.contains("duplicate"), "{error}");
    }

    #[test]
    fn a_new_file_must_not_shadow_a_nested_builtin() {
        let dir = std::env::temp_dir().join(format!("reze-fit-use-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let piece = dir.join("piece.rz");
        std::fs::write(&piece, "use \"parts\"\nlet w = 1m\nshow box(w,1m,1m)").unwrap();
        let source = "let width = 1m\nuse \"piece.rz\" (w: width)\nshow piece";
        let settings = [("width".into(), "50cm".into())];
        let given: crate::diag::Given<'_> = (&settings, &dir, (crate::Share::Off, false, false));
        let save = dir.join("parts.rz");
        let error = fit_variant(source, given, &save).unwrap_err();
        assert!(error.contains("shadow") && error.contains("piece.rz"), "{error}");
        assert!(!save.exists());
        // Other library names are harmless when no local script imports them.
        let saved = fit_variant(source, given, &dir.join("vehicle.rz")).unwrap();
        assert_eq!(saved, source.replace("1m", "50cm"));
        std::fs::remove_file(piece).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
