//! Prepare the text of a parameterized build before publishing any output.

use super::{read_expression, read_program, token_ranges, Item, Res};
use crate::{diag::Given, Compiled};
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

/// Return an editable script that compiles at `save` without external settings.
/// Supply the same source and options used to compile `live`, before budget fitting.
/// This writes nothing. The caller owns dependency checks and committing the files.
pub fn materialize(source: &str, given: Given<'_>, save: &Path, live: &Compiled) -> Result<String, String> {
    let (settings, dir, how) = given;
    let detail = live.detail;
    let parent = save.parent().filter(|_| save.file_name().is_some()).ok_or("save needs a script filename")?;
    if settings.is_empty() && same_dir(dir, parent) {
        // The current build already compiled this exact text in this folder.
        // Check only whether the chosen filename would shadow a use statement.
        if !source.contains("use") {
            return Ok(source.to_owned());
        }
        return crate::on_script_stack(|| rewrite(source, settings, dir, save));
    }
    let (candidate, built) = crate::on_script_stack(|| {
        let candidate = rewrite(source, settings, dir, save)?;
        // Keep the read log local to this compiler thread. A nested use can
        // refer to the chosen save destination through a different path.
        let (result, read) = reze_files::noting(|| crate::build_here(&candidate, (&[], parent, how), detail, None));
        let built = result.map(crate::finished).map_err(|e| format!("saved variant would not compile: {e}"))?;
        if let Ok(to) = save.canonicalize() {
            if read.keys().any(|p| p.canonicalize().is_ok_and(|from| from == to)) {
                return Err("save would overwrite a file needed by the variant".into());
            }
        }
        Ok((candidate, built))
    })?;
    // Settings run before any globals. The same expression inside a let can
    // resolve names differently, even when both versions compile successfully.
    if live.commands != built.commands || live.plan != built.plan || live.motion != built.motion
        || live.max_triangles != built.max_triangles || !messages(&live.printed).eq(messages(&built.printed))
        || !messages(&live.notes).eq(messages(&built.notes))
    {
        return Err("saved variant would differ from the live build; edit the source let directly".into());
    }
    Ok(candidate)
}

// A multiline value can move the line numbers of later messages.
fn messages(lines: &[String]) -> impl Iterator<Item = &str> {
    lines.iter().map(|s| s.strip_prefix("line ").and_then(|p| p.split_once(": "))
        .filter(|(line, _)| line.parse::<usize>().is_ok())
        .map_or(s.as_str(), |(_, text)| text))
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let full = |d: &Path| if d.as_os_str().is_empty() { Path::new(".").canonicalize() } else { d.canonicalize() };
    a == b || matches!((full(a), full(b)), (Ok(x), Ok(y)) if x == y)
}

fn check_import(name: &str, dir: &Path, save: &Path) -> Res<()> {
    let parent = save.parent().ok_or("save needs a script filename")?;
    let paths = |base: &Path| [base.join(name), base.join(format!("{}.rz", name.trim_end_matches(".rz")))];
    if Path::new(name).is_relative() && !same_dir(dir, parent) {
        // A built-in is portable unless a local copy would take precedence.
        let resolve = |base: &Path| paths(base).into_iter().find(|p| p.is_file()).map(|p| p.canonicalize().unwrap_or(p));
        if resolve(dir) != resolve(parent) {
            return Err(format!("save beside the source to keep use \"{name}\" relative to the same folder"));
        }
    }
    // The evaluator also tries the .rz suffix before falling back to built-ins.
    for path in paths(parent) {
        if path.file_name().zip(save.file_name()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
            && path.parent().is_some_and(|p| same_dir(p, parent))
        {
            return Err(format!("save would replace or shadow use \"{name}\""));
        }
    }
    Ok(())
}

fn extent(text: &str, spans: &[Range<usize>]) -> Res<Range<usize>> {
    // Comments before and after the value stay in place. Refuse to delete
    // comments between tokens, which could include a model expectation.
    if spans.windows(2).any(|w| text[w[0].end..w[1].start].contains('#')) {
        return Err("move comments outside the let expression before saving this variant".into());
    }
    let first = spans.first().ok_or("missing let value")?;
    Ok(first.start..spans.last().unwrap().end)
}

fn rewrite(source: &str, settings: &[(String, String)], dir: &Path, save: &Path) -> Res<String> {
    let mut pending = BTreeMap::new();
    for (name, value) in settings {
        let mut spans = Vec::new();
        let tokens = token_ranges(value, |r| spans.push(r))?;
        read_expression(tokens)?;
        let expr = &value[extent(value, &spans)?];
        if pending.insert(name.as_str(), expr).is_some() {
            return Err(format!("duplicate setting '{name}'"));
        }
    }
    let mut spans = Vec::new();
    let tokens = token_ranges(source, |r| spans.push(r))?;
    let mut edits = Vec::new();
    let program = read_program(tokens, |name, range| {
        // As in run_file, only the first matching file-level let takes the setting.
        if let Some(value) = pending.remove(name) {
            edits.push((range, value));
        }
    })?;
    if let Some(name) = pending.keys().next() {
        return Err(format!("no file-level let '{name}'"));
    }
    for item in &program.items {
        if let Item::Use(name, ..) = item {
            check_import(name, dir, save)?;
        }
    }
    let mut out = String::with_capacity(source.len());
    let mut start = 0;
    for (range, value) in edits {
        let rhs = extent(source, &spans[range])?;
        out.push_str(&source[start..rhs.start]);
        out.push_str(value);
        start = rhs.end;
    }
    out.push_str(&source[start..]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{compile_in, Share};

    fn variant(source: &str, value: &str, dir: &Path, save: &Path) -> Res<String> {
        let settings = [("w".to_owned(), value.to_owned())];
        let live = compile_in(source, &settings, dir).unwrap();
        materialize(source, (&settings, dir, (Share::Off, false, false)), save, &live)
    }

    #[test]
    fn spans_skip_local_lets_and_account_for_inserted_change_tokens() {
        let source = concat!(
            "# café\r\nfor i in 0..2 {\r\nlet w = i\r\n}\r\n",
            "let x = change(base, \"a\", move(1m,0m,0m))\r\n",
            "let w = (1m +\r\n  2m) let w = w * 2 # keep\r\n"
        );
        let replace = |v: &str| rewrite(source, &[("w".into(), v.into())], Path::new("."), Path::new("out.rz"));
        assert_eq!(replace("25cm + 25cm # trailing").unwrap(), source.replace("(1m +\r\n  2m)", "25cm + 25cm"));
        assert!(replace("25cm let extra = 0").is_err());
        let local = "for i in 0..2 { let w = i }";
        assert!(rewrite(local, &[("w".into(), "3".into())], Path::new("."), Path::new("out.rz")).is_err());
    }

    #[test]
    fn simultaneous_settings_preserve_strings_and_reject_comment_loss() {
        let dir = Path::new(".");
        let save = Path::new("out.rz");
        let settings = [("color".into(), "\"#123abc\"".into()), ("w".into(), "25cm".into())];
        let source = "let w = 1m let color = \"#ffffff\" # keep";
        let candidate = rewrite(source, &settings, dir, save).unwrap();
        assert_eq!(candidate, "let w = 25cm let color = \"#123abc\" # keep");
        let commented = source.replace("1m", "(1m # keep too\n + 10cm)");
        assert!(rewrite(&commented, &settings, dir, save).is_err());
    }

    #[test]
    fn fresh_compile_recovers_an_expression_and_rejects_changed_meaning() {
        let here = Path::new(".");
        let save = Path::new("out.rz");
        let source = "let w = 1m # width\nprint actual = w\nshow box(w,1m,1m)";
        let saved = variant(source, "(25cm +\n25cm)", here, save).unwrap();
        assert_eq!(saved, source.replacen("1m", "(25cm +\n25cm)", 1));
        let fresh = compile_in(&saved, &[], here).unwrap();
        let mesh = fresh.commands.iter().find(|v| v["op"] == "create_mesh").unwrap();
        assert_eq!(mesh["recipe"]["w"], 0.5);
        // The boolean name is shadowed only when the expression moves inside the file.
        let shadowed = format!("let true = false\n{source}");
        let err = variant(&shadowed, "if true then 2m else 3m", here, save).unwrap_err();
        assert!(err.contains("differ"), "{err}");
    }

    #[test]
    fn relative_imports_stay_beside_the_original_and_cannot_be_the_destination() {
        let dir = std::env::temp_dir().join(format!("reze_variant_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let piece = dir.join("piece.rz");
        std::fs::write(&piece, "let width = 1m\nshow box(width,1m,1m)").unwrap();
        let source = "let w = 1m\nuse \"piece.rz\" (width: w)\nshow piece";
        let save = dir.join("copy.rz");
        let saved = variant(source, "40cm", &dir, &save).unwrap();
        assert_eq!(saved, source.replace("1m", "40cm"));
        assert!(!save.exists());
        assert!(check_import("piece", &dir, &piece).is_err());
        assert!(check_import("parts", &dir, &dir.join("parts.rz")).is_err());
        assert!(check_import("piece.rz", &dir, &dir.join("sub/copy.rz")).is_err());
        let nested = dir.join("nested.rz");
        std::fs::write(&nested, "use \"piece.rz\"\nshow piece").unwrap();
        let source = "let w = 1m\nuse \"nested.rz\"\nshow nested";
        let err = variant(source, "40cm", &dir, &piece).unwrap_err();
        assert!(err.contains("overwrite"), "{err}");
        std::fs::remove_file(nested).unwrap();
        std::fs::remove_file(piece).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
