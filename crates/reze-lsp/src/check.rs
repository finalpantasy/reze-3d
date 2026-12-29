//! Static `.rz` diagnostic enrichment, exact replacement synthesis, and fix verification.

use std::path::Path;

use serde::Serialize;

use crate::analysis::{
    byte_to_utf16, diagnostic_range, line_bounds, uri_to_dir, utf16_to_byte, LspDiagnostic,
    Position, Range, MATERIALS, UNITS,
};

/// A concrete, ready-to-apply fix answering "what to write instead".
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SuggestedFix {
    pub title: String,
    /// 1-based line number targeted by this edit.
    pub line: usize,
    /// If true, `replacement` is inserted immediately before `line` instead of replacing it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub insert_before: bool,
    /// Exact LSP UTF-16 range to replace.
    pub range: Range,
    /// Exact text to substitute into `range` (LSP `TextEdit.newText`).
    pub replacement: String,
    /// Clean single-line preview of what to write instead (for CLI and reports).
    pub replacement_line: String,
    /// True when applying the fix compiles past this diagnostic without introducing an earlier error.
    pub verified: bool,
}

/// Extra structured metadata attached to LSP diagnostics under `data`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiagnosticData {
    pub line: usize,
    pub column: usize,
    pub category: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<SuggestedFix>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub form: Option<String>,
}

/// Rich diagnostic item returned by both the CLI `--check` mode and LSP publisher.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckDiagnostic {
    pub line: usize,
    pub column: usize,
    pub severity: &'static str,
    pub category: String,
    pub message: String,
    pub current: String,
    pub range: Range,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<SuggestedFix>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub form: Option<String>,
}

impl CheckDiagnostic {
    pub fn into_lsp(self) -> LspDiagnostic {
        let mut msg = self.message.clone();
        if let Some(ref fix) = self.fix {
            msg.push_str(&format!("\nTry: {}", fix.replacement_line.trim()));
        } else if let Some(ref form) = self.form {
            msg.push_str(&format!("\nForm: {form}"));
        }
        LspDiagnostic {
            range: self.range,
            severity: if self.severity == "warning" { 2 } else { 1 },
            source: "reze-lsp",
            message: msg,
            data: Some(DiagnosticData {
                line: self.line,
                column: self.column,
                category: self.category,
                fix: self.fix,
                form: self.form,
            }),
        }
    }
}

/// Summary report emitted by `reze-lsp --check`.
#[derive(Debug, Clone, Serialize)]
pub struct CheckReport {
    pub file: String,
    pub ok: bool,
    pub errors: usize,
    pub warnings: usize,
    pub diagnostics: Vec<CheckDiagnostic>,
}

impl CheckReport {
    pub fn new(file: String, diagnostics: Vec<CheckDiagnostic>) -> Self {
        let errors = diagnostics.iter().filter(|d| d.severity == "error").count();
        let warnings = diagnostics.iter().filter(|d| d.severity == "warning").count();
        Self { file, ok: errors == 0, errors, warnings, diagnostics }
    }

    pub fn format_human(&self) -> String {
        if self.diagnostics.is_empty() {
            return format!("{}: ok (0 errors, 0 warnings)", self.file);
        }
        let mut out = String::new();
        for d in &self.diagnostics {
            out.push_str(&format!(
                "{}: line {}:{} [{}] ({}): {}\n",
                self.file, d.line, d.column, d.severity, d.category, d.message
            ));
            if !d.current.trim().is_empty() {
                out.push_str(&format!("  is:  {}\n", d.current.trim()));
            }
            if let Some(ref fix) = d.fix {
                let prefix = if fix.insert_before { "add:" } else { "try:" };
                out.push_str(&format!("  {prefix} {}\n", fix.replacement_line.trim()));
            } else if let Some(ref form) = d.form {
                out.push_str(&format!("  form: {form}\n"));
            }
        }
        out.push_str(&format!(
            "{}: {} error(s), {} warning(s)",
            self.file, self.errors, self.warnings
        ));
        out
    }
}

/// Runs `reze-script`'s checker (without building a GLB) and enriches each diagnostic with
/// category, exact line/column, and a verified "what to write instead" fix when possible.
pub fn check_script(uri: &str, text: &str) -> Vec<CheckDiagnostic> {
    let dir = uri_to_dir(uri);
    let base = dir.as_deref().unwrap_or_else(|| Path::new("."));
    check_script_in(base, text)
}

/// Same as [`check_script`], resolving `use` relative to `base`.
pub fn check_script_in(base: &Path, text: &str) -> Vec<CheckDiagnostic> {
    let given = (&[][..], base, (reze_script::Share::Off, false, false));
    match reze_script::diag::check(text, given) {
        Ok(compiled) => compiled
            .notes
            .into_iter()
            .filter_map(|note| {
                let rest = note.strip_prefix("line ")?;
                let (n, msg) = rest.split_once(": ")?;
                let line = n.parse::<usize>().ok()?;
                let (ls, le) = line_bounds(text, line);
                let range = diagnostic_range(text, line, msg);
                Some(CheckDiagnostic {
                    line,
                    column: range.start.character as usize + 1,
                    severity: "warning",
                    category: "note".to_string(),
                    message: msg.to_string(),
                    current: text[ls..le].to_string(),
                    range,
                    fix: None,
                    form: None,
                })
            })
            .collect(),
        Err(diags) => diags
            .into_iter()
            .map(|d| enrich_diagnostic(text, base, d))
            .collect(),
    }
}

/// Applies a single [`SuggestedFix`] to `text` and returns the patched script.
pub fn apply_fix(text: &str, fix: &SuggestedFix) -> String {
    let start = utf16_to_byte(text, fix.range.start.line, fix.range.start.character);
    let end = utf16_to_byte(text, fix.range.end.line, fix.range.end.character);
    let (s, e) = (start.min(text.len()), end.min(text.len()).max(start.min(text.len())));
    let mut out = String::with_capacity(text.len() + fix.replacement.len());
    out.push_str(&text[..s]);
    out.push_str(&fix.replacement);
    out.push_str(&text[e..]);
    out
}

fn enrich_diagnostic(
    text: &str,
    base: &Path,
    d: reze_script::diag::Diagnostic,
) -> CheckDiagnostic {
    let line = if d.line == 0 {
        1
    } else {
        d.line.min(text.lines().count().max(1))
    };
    let (ls, le) = line_bounds(text, line);
    let raw_line = text[ls..le].to_string();
    let range = if d.line == 0 {
        Range {
            start: Position { line: 0, character: 0 },
            end: Position { line: 0, character: 0 },
        }
    } else {
        diagnostic_range(text, line, &d.problem)
    };
    let column = range.start.character as usize + 1;
    let problem = d.problem.clone();

    let (category, mut fix, message) =
        synthesize_fix(text, base, line, &raw_line, &problem, d.fixed.as_deref());

    // If our targeted rules returned nothing, fall back to reze-script's own fix if safe.
    if fix.is_none() {
        if let Some(orig) = d.fixed.as_deref() {
            let trimmed_orig = orig.trim();
            if trimmed_orig != raw_line.trim() && !is_bogus_unit_relocation(&raw_line, orig, &problem)
            {
                let (rep_text, verified) = make_line_edit(text, base, line, orig, &problem);
                fix = Some(SuggestedFix {
                    title: format!("Replace with `{trimmed_orig}`"),
                    line,
                    insert_before: false,
                    range: line_edit_range(text, line),
                    replacement: rep_text,
                    replacement_line: trimmed_orig.to_string(),
                    verified,
                });
            }
        }
    }

    // Refine form hint if none was provided.
    let form = if fix.is_some() { None } else { d.form };

    CheckDiagnostic {
        line,
        column,
        severity: "error",
        category: category.to_string(),
        message,
        current: raw_line,
        range,
        fix,
        form,
    }
}

fn line_edit_range(text: &str, line: usize) -> Range {
    let (ls, le) = line_bounds(text, line);
    Range {
        start: byte_to_utf16(text, ls),
        end: byte_to_utf16(text, le),
    }
}

fn insert_at_top_range() -> Range {
    Range {
        start: Position { line: 0, character: 0 },
        end: Position { line: 0, character: 0 },
    }
}

/// Returns `(replacement, verified)` for replacing 1-based `line` with `new_line`.
fn make_line_edit(
    text: &str,
    base: &Path,
    line: usize,
    new_line: &str,
    orig_problem: &str,
) -> (String, bool) {
    let (ls, le) = line_bounds(text, line);
    let patched = format!("{}{new_line}{}", &text[..ls], &text[le..]);
    let verified = verifies_progress(base, line, &patched, orig_problem);
    (new_line.to_string(), verified)
}

/// Returns `true` when `patched` compiles cleanly OR resolves the original error on `line`
/// (moving strictly to a later line or a different non-pingpong error).
fn verifies_progress(base: &Path, line: usize, patched: &str, orig_problem: &str) -> bool {
    let given = (&[][..], base, (reze_script::Share::Off, false, false));
    match reze_script::compile_given(patched, given) {
        Ok(_) => true,
        Err(err) => {
            let Some(first) = err.lines().next() else {
                return false;
            };
            let Some((new_line, new_msg)) = parse_error_line(first) else {
                return false;
            };
            if new_line > line {
                return true;
            }
            if new_line < line {
                return false;
            }
            // Same line: accept only if error clearly changed category/subject.
            let orig_head = orig_problem.split(';').next().unwrap_or(orig_problem);
            let new_head = new_msg.split(';').next().unwrap_or(new_msg);
            if new_head == orig_head {
                return false;
            }
            // Reject flipping between two unknown-name guesses.
            if orig_head.starts_with("I don't know") && new_head.starts_with("I don't know") {
                return false;
            }
            // Reject introducing a unit error when there wasn't one.
            if new_head.contains("should be a plain number")
                && !orig_head.contains("should be a plain number")
            {
                return false;
            }
            true
        }
    }
}

fn verifies_clean_or_later(base: &Path, line: usize, patched: &str) -> bool {
    let given = (&[][..], base, (reze_script::Share::Off, false, false));
    match reze_script::compile_given(patched, given) {
        Ok(_) => true,
        Err(err) => err
            .lines()
            .next()
            .and_then(parse_error_line)
            .is_some_and(|(nl, _)| nl > line),
    }
}

fn parse_error_line(s: &str) -> Option<(usize, &str)> {
    let rest = s.strip_prefix("line ")?;
    let (n, msg) = rest.split_once(": ")?;
    Some((n.parse().ok()?, msg))
}

/// Detects `reze-script::diag`'s known relocation bug: e.g. error says
/// `paint: value 4 should be a plain number, not a length` and it edits `lathe(64, ...)` -> `lathe(64m, ...)`.
fn is_bogus_unit_relocation(raw: &str, fixed: &str, problem: &str) -> bool {
    if !problem.contains("should be a plain number") {
        return false;
    }
    let Some((callee, _)) = problem.split_once(':') else {
        return false;
    };
    let callee = callee.trim();
    if callee.is_empty() || callee == "scale" || !raw.contains(&format!("{callee}(")) {
        return false;
    }
    // If fixing a "should be a plain number" error makes the line LONGER (adding a unit!),
    // it almost certainly mutated the wrong argument.
    fixed.trim().len() > raw.trim().len()
}

fn preserve_indent(raw_line: &str, new_code: &str) -> String {
    let lead = raw_line.len() - raw_line.trim_start().len();
    format!("{}{}", &raw_line[..lead], new_code.trim_start())
}

fn categorize(problem: &str) -> &'static str {
    if problem.contains("add the line: use \"parts\"") {
        "missing_use"
    } else if problem.contains("no part 'body'") || problem.contains("sits on 'body'") {
        "missing_body"
    } else if problem.starts_with("unknown unit") {
        "unit_error"
    } else if problem.contains("should be a length")
        || problem.contains("should be an angle")
        || problem.contains("should be a plain number")
        || problem.contains("needs a plain number")
        || problem.contains("angles carry a unit")
        || problem.contains("between an area and a length")
    {
        "unit_error"
    } else if problem.contains("a color should look like") {
        "color_error"
    } else if problem.contains("texture: I don't have")
        || problem.contains("grain: I don't have")
        || problem.contains("relief_sticker: unknown kind")
    {
        "material_error"
    } else if problem.contains("has no '") && problem.contains("it knows ") {
        "named_arg"
    } else if problem.contains("use fn, not let")
        || problem.contains("make it a function and write")
    {
        "let_vs_fn"
    } else if problem.contains("'|>' binds last") {
        "pipe_precedence"
    } else if problem.contains("bend must be larger")
        || problem.contains("under half the depth")
        || problem.contains("too short for the bend")
    {
        "geometry_param"
    } else if problem.starts_with("I don't know") {
        if let Some(word) = quoted_name(problem) {
            if reze_script::foreign::here(word).is_some() {
                return "foreign_word";
            }
        }
        "unknown_name"
    } else if problem.starts_with("in \"") || problem.contains("can't open '") {
        "import_error"
    } else if problem.contains("expected")
        || problem.contains("missing")
        || problem.contains("didn't expect")
        || problem.contains("never closes")
        || problem.starts_with("a line starts with")
    {
        "syntax"
    } else {
        "type_error"
    }
}

fn quoted_name(problem: &str) -> Option<&str> {
    let head = problem.split(';').next().unwrap_or(problem);
    if head.starts_with("I don't") {
        head.rsplit('\'').nth(1)
    } else {
        head.split('\'').nth(1)
    }
}

fn synthesize_fix(
    text: &str,
    base: &Path,
    line: usize,
    raw_line: &str,
    problem: &str,
    upstream_fixed: Option<&str>,
) -> (&'static str, Option<SuggestedFix>, String) {
    let code_only = raw_line.split('#').next().unwrap_or(raw_line);
    let trimmed = code_only.trim();
    let comment = if code_only.len() < raw_line.len() {
        &raw_line[code_only.len()..]
    } else {
        ""
    };
    let with_comment = |new_code: String| -> String {
        if comment.is_empty() {
            new_code
        } else {
            format!("{} {comment}", new_code.trim_end())
        }
    };

    // 1. Missing `use "parts"` for built-in part helper.
    if problem.contains("add the line: use \"parts\"") {
        let ins = "use \"parts\"\n".to_string();
        let patched = format!("{ins}{text}");
        let verified = verifies_clean_or_later(base, line + 1, &patched);
        return (
            "missing_use",
            Some(SuggestedFix {
                title: "Add `use \"parts\"` at top of script".to_string(),
                line: 1,
                insert_before: true,
                range: insert_at_top_range(),
                replacement: ins,
                replacement_line: "use \"parts\"".to_string(),
                verified,
            }),
            problem.to_string(),
        );
    }

    // 2. `part ... on body` with no `show` line.
    if (problem.contains("no part 'body'") || problem.contains("sits on 'body'"))
        && raw_line.contains("on body")
    {
        let candidate = raw_line.replacen(" on body", "", 1);
        let (rep, verified) = make_line_edit(text, base, line, &candidate, problem);
        let msg = if problem.contains("show") {
            problem.to_string()
        } else {
            format!("{problem}; add a `show` line for 'body', or remove `on body`")
        };
        return (
            "missing_body",
            Some(SuggestedFix {
                title: "Remove `on body` (or add a `show` line first)".to_string(),
                line,
                insert_before: false,
                range: line_edit_range(text, line),
                replacement: rep,
                replacement_line: candidate.trim().to_string(),
                verified,
            }),
            msg,
        );
    }

    // 3. Python / Blender syntax habits.
    if let Some((cat, title, candidate, extra_msg)) = fix_python_or_syntax_habit(trimmed, problem) {
        let full = with_comment(preserve_indent(raw_line, &candidate));
        let (rep, verified) = make_line_edit(text, base, line, &full, problem);
        let msg = extra_msg.unwrap_or_else(|| problem.to_string());
        return (
            cat,
            Some(SuggestedFix {
                title,
                line,
                insert_before: false,
                range: line_edit_range(text, line),
                replacement: rep,
                replacement_line: full.trim().to_string(),
                verified,
            }),
            msg,
        );
    }

    // 4. Unquoted material name in texture()/grain()/scan(): e.g. texture(wood, 10cm)
    if let Some(bad) = quoted_name(problem) {
        if problem.starts_with("I don't know the name") {
            if let Some(candidate) = fix_unquoted_material(raw_line, bad) {
                let (rep, verified) = make_line_edit(text, base, line, &candidate, problem);
                return (
                    "unquoted_material",
                    Some(SuggestedFix {
                        title: format!("Quote material name \"{bad}\""),
                        line,
                        insert_before: false,
                        range: line_edit_range(text, line),
                        replacement: rep,
                        replacement_line: candidate.trim().to_string(),
                        verified,
                    }),
                    format!("material name '{bad}' must be quoted as \"{bad}\""),
                );
            }
        }
    }

    // 5. Infix step missing pipe: `a common(b)` -> `a |> common(b)`
    if let Some(candidate) = fix_infix_pipe_step(raw_line, problem) {
        let (rep, verified) = make_line_edit(text, base, line, &candidate, problem);
        return (
            "syntax",
            Some(SuggestedFix {
                title: "Insert `|>` pipe operator before step".to_string(),
                line,
                insert_before: false,
                range: line_edit_range(text, line),
                replacement: rep,
                replacement_line: candidate.trim().to_string(),
                verified,
            }),
            format!("{problem}; pipe steps take `|>`, as in `a |> common(b)`"),
        );
    }

    // 6. Strip erroneous unit from a plain-number arg INSIDE the failing call ONLY.
    if problem.contains("should be a plain number") {
        if let Some((title, candidate)) = fix_unit_on_plain_number(raw_line, problem) {
            let (rep, verified) = make_line_edit(text, base, line, &candidate, problem);
            return (
                "unit_error",
                Some(SuggestedFix {
                    title,
                    line,
                    insert_before: false,
                    range: line_edit_range(text, line),
                    replacement: rep,
                    replacement_line: candidate.trim().to_string(),
                    verified,
                }),
                problem.to_string(),
            );
        }
    }

    // 7. Extended unknown unit replacements (meters, degrees, px, seconds, etc.).
    if problem.starts_with("unknown unit") {
        if let Some(bad) = quoted_name(problem) {
            if let Some((good, candidate)) = fix_unknown_unit(raw_line, bad) {
                let (rep, verified) = make_line_edit(text, base, line, &candidate, problem);
                return (
                    "unit_error",
                    Some(SuggestedFix {
                        title: format!("Replace unit '{bad}' with '{good}'"),
                        line,
                        insert_before: false,
                        range: line_edit_range(text, line),
                        replacement: rep,
                        replacement_line: candidate.trim().to_string(),
                        verified,
                    }),
                    problem.to_string(),
                );
            }
        }
    }

    // 8. Named argument typo / alias (roughness -> rough, metallic -> metal, width -> w, etc.).
    if let Some((bad_arg, good_arg, candidate)) = fix_named_arg(raw_line, problem) {
        let (rep, verified) = make_line_edit(text, base, line, &candidate, problem);
        return (
            "named_arg",
            Some(SuggestedFix {
                title: format!("Rename argument '{bad_arg}:' to '{good_arg}:'"),
                line,
                insert_before: false,
                range: line_edit_range(text, line),
                replacement: rep,
                replacement_line: candidate.trim().to_string(),
                verified,
            }),
            problem.to_string(),
        );
    }

    // 9. Bad hex or named color string ("red", "ff0000", "#fff").
    if problem.contains("a color should look like") {
        if let Some((title, candidate)) = fix_color_literal(raw_line) {
            let (rep, verified) = make_line_edit(text, base, line, &candidate, problem);
            return (
                "color_error",
                Some(SuggestedFix {
                    title,
                    line,
                    insert_before: false,
                    range: line_edit_range(text, line),
                    replacement: rep,
                    replacement_line: candidate.trim().to_string(),
                    verified,
                }),
                problem.to_string(),
            );
        }
    }

    // 10. Unknown texture / grain / relief_sticker kind.
    if problem.contains("texture: I don't have")
        || problem.contains("grain: I don't have")
        || problem.contains("relief_sticker: unknown kind")
    {
        if let Some((title, candidate)) = fix_material_kind(raw_line, problem) {
            let (rep, verified) = make_line_edit(text, base, line, &candidate, problem);
            return (
                "material_error",
                Some(SuggestedFix {
                    title,
                    line,
                    insert_before: false,
                    range: line_edit_range(text, line),
                    replacement: rep,
                    replacement_line: candidate.trim().to_string(),
                    verified,
                }),
                problem.to_string(),
            );
        }
    }

    // 11. Foreign tool word (`union`, `subtract`, `cube`, `donut`, `color`, `fillet`, `capsule`, etc.).
    if problem.starts_with("I don't know") {
        if let Some(bad) = quoted_name(problem) {
            if let Some((ours, _example)) = reze_script::foreign::here(bad) {
                if let Some((title, candidate)) = fix_foreign_word(raw_line, bad, ours) {
                    let (rep, verified) = make_line_edit(text, base, line, &candidate, problem);
                    return (
                        "foreign_word",
                        Some(SuggestedFix {
                            title,
                            line,
                            insert_before: false,
                            range: line_edit_range(text, line),
                            replacement: rep,
                            replacement_line: candidate.trim().to_string(),
                            verified,
                        }),
                        problem.to_string(),
                    );
                }
            }
        }
    }

    // 12. Missing `let` / bare `name = expr` fallback or pipe precedence or unclosed delimiters.
    if problem.starts_with("a line starts with") && raw_line.contains("|>") {
        if let Some(candidate) = wrap_piped_terms(raw_line) {
            let (rep, verified) = make_line_edit(text, base, line, &candidate, problem);
            return (
                "pipe_precedence",
                Some(SuggestedFix {
                    title: "Wrap piped shape in parentheses".to_string(),
                    line,
                    insert_before: false,
                    range: line_edit_range(text, line),
                    replacement: rep,
                    replacement_line: candidate.trim().to_string(),
                    verified,
                }),
                problem.to_string(),
            );
        }
    }

    // 13. Trailing comma inside `(...)` or `[...]`.
    if let Some(candidate) = fix_trailing_comma(raw_line) {
        if problem.contains("expected") || problem.contains("didn't expect") {
            let (rep, verified) = make_line_edit(text, base, line, &candidate, problem);
            return (
                "syntax",
                Some(SuggestedFix {
                    title: "Remove trailing comma".to_string(),
                    line,
                    insert_before: false,
                    range: line_edit_range(text, line),
                    replacement: rep,
                    replacement_line: candidate.trim().to_string(),
                    verified,
                }),
                format!("{problem}; remove the trailing comma"),
            );
        }
    }

    // 14. Unclosed delimiter `(`, `[`, `{`, or `"` reported at EOF / missing ')' / ']' / '}'.
    if problem.contains("missing")
        || problem.contains("expected ')'")
        || problem.contains("expected ']'")
        || problem.contains("expected '}'")
        || problem.contains("never closes")
    {
        if let Some((title, candidate)) = fix_unclosed_delimiters(raw_line) {
            let (rep, verified) = make_line_edit(text, base, line, &candidate, problem);
            return (
                "syntax",
                Some(SuggestedFix {
                    title,
                    line,
                    insert_before: false,
                    range: line_edit_range(text, line),
                    replacement: rep,
                    replacement_line: candidate.trim().to_string(),
                    verified,
                }),
                problem.to_string(),
            );
        }
    }

    // 15. Upstream fix fallback handled in caller.
    let _ = upstream_fixed;
    (categorize(problem), None, problem.to_string())
}

fn fix_python_or_syntax_habit(
    trimmed: &str,
    problem: &str,
) -> Option<(&'static str, String, String, Option<String>)> {
    // Python `def name(args):`
    if let Some(rest) = trimmed.strip_prefix("def ") {
        if let Some((head, body)) = rest.split_once(':') {
            let head = head.trim();
            let body = body.trim();
            let new_code = if body.is_empty() {
                format!("fn {head} =")
            } else {
                format!("fn {head} = {body}")
            };
            return Some((
                "syntax",
                "Use `fn name(args) = expr` instead of Python `def`".to_string(),
                new_code,
                Some("REZE defines functions with `fn name(a, b) = expr`, not `def ...:`".to_string()),
            ));
        }
    }

    // Python `import foo` / `import "foo.rz"`
    if let Some(rest) = trimmed.strip_prefix("import ") {
        let target = rest.trim().trim_matches(|c| c == '"' || c == '\'');
        if !target.is_empty() && !trimmed.starts_with("import(") {
            return Some((
                "syntax",
                format!("Use `use \"{target}\"` instead of `import`"),
                format!("use \"{target}\""),
                Some(format!(
                    "load scripts/libraries with `use \"{target}\"`; use `import(\"file.glb\")` only for 3D meshes"
                )),
            ));
        }
    }

    // Python `for i in range(N): ...` or `range(A, B)` (including `show for i in range(N): ...`)
    if trimmed.contains("for ") && trimmed.contains("range(") {
        if let Some(start) = trimmed.find("range(") {
            let after = &trimmed[start + "range(".len()..];
            if let Some(end) = after.find(')') {
                let inner = after[..end].trim();
                let range_expr = if let Some((a, b)) = inner.split_once(',') {
                    format!("{}..{}", a.trim(), b.trim())
                } else {
                    format!("0..{inner}")
                };
                let fixed = format!(
                    "{}{range_expr}{}",
                    &trimmed[..start],
                    &after[end + 1..]
                );
                return Some((
                    "syntax",
                    format!("Replace `range({inner})` with `{range_expr}`"),
                    fixed,
                    Some(format!("REZE ranges use `..` (`{range_expr}`), not `range(...)`")),
                ));
            }
        }
    }

    // C/JS `&&` and `||`
    if trimmed.contains("&&") || trimmed.contains("||") {
        let fixed = trimmed.replace("&&", "and").replace("||", "or");
        return Some((
            "syntax",
            "Use `and` / `or` instead of `&&` / `||`".to_string(),
            fixed,
            Some("REZE uses `and` and `or` instead of `&&` and `||`".to_string()),
        ));
    }

    // Python `True` / `False`
    if trimmed.contains("True") || trimmed.contains("False") {
        let fixed = replace_word(&replace_word(trimmed, "True", "1"), "False", "0");
        if fixed != trimmed {
            return Some((
                "syntax",
                "Use `1` / `0` instead of `True` / `False`".to_string(),
                fixed,
                Some("REZE uses `1` and `0` instead of `True` / `False`".to_string()),
            ));
        }
    }

    // Single-quoted string literal `'wood'` -> `"wood"`
    if problem.contains("unexpected") || problem.contains("a line starts with") || problem.contains("expected") || problem.contains("don't know") {
        if let Some(fixed) = convert_single_quotes(trimmed) {
            return Some((
                "syntax",
                "Use double quotes instead of single quotes".to_string(),
                fixed,
                Some("REZE strings use double quotes \"...\", not single quotes '...'".to_string()),
            ));
        }
    }

    // Bare top-level assignment `width = 1m` missing `let`
    if let Some((lhs, rhs)) = trimmed.split_once('=') {
        let lhs = lhs.trim();
        let rhs_trim = rhs.trim();
        let is_eq = rhs.starts_with('=');
        let is_ident = !lhs.is_empty()
            && lhs.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && !lhs.bytes().next().is_some_and(|b| b.is_ascii_digit());
        const TOP_WORDS: &[&str] = &[
            "let", "fn", "warp", "show", "part", "use", "change", "skeleton", "morph", "clip",
            "drive", "pin", "ram", "touch", "socket", "track", "flex", "detail", "max_edge",
            "max_triangles", "for", "atlas", "print", "if",
        ];
        if !is_eq
            && is_ident
            && !rhs_trim.is_empty()
            && !TOP_WORDS.contains(&lhs)
            && (problem.starts_with("a line starts with")
                || problem.contains("expected")
                || problem.contains("didn't expect")
                || problem.contains("I don't know"))
        {
            return Some((
                "syntax",
                format!("Add `let` before `{lhs} =`"),
                format!("let {lhs} = {rhs_trim}"),
                Some(format!("variable bindings start with `let`: `let {lhs} = {rhs_trim}`")),
            ));
        }
    }

    None
}

fn convert_single_quotes(s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let mut in_double = false;
    let mut changed = false;
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            in_double = !in_double;
            out.push(c);
            i += 1;
        } else if c == '\'' && !in_double {
            // Find matching closing single quote on same line.
            if let Some(rel) = chars[i + 1..].iter().position(|&ch| ch == '\'') {
                out.push('"');
                for &ch in &chars[i + 1..i + 1 + rel] {
                    out.push(ch);
                }
                out.push('"');
                i += rel + 2;
                changed = true;
            } else {
                out.push(c);
                i += 1;
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    changed.then_some(out)
}

fn fix_unquoted_material(raw_line: &str, ident: &str) -> Option<String> {
    // Only quote if `ident` is a valid REZE material name AND appears right after `texture(`,
    // `grain(`, or `scan(`.
    if !MATERIALS.contains(&ident) {
        return None;
    }
    for fn_name in ["texture(", "grain(", "scan("] {
        let mut search_from = 0;
        while let Some(rel) = raw_line[search_from..].find(fn_name) {
            let after = search_from + rel + fn_name.len();
            let rest = &raw_line[after..];
            let ws = rest.len() - rest.trim_start().len();
            let tok_start = after + ws;
            let tok_end = tok_start + ident.len();
            if tok_end <= raw_line.len() && &raw_line[tok_start..tok_end] == ident {
                let next_ok = tok_end == raw_line.len()
                    || matches!(raw_line.as_bytes()[tok_end], b',' | b')' | b' ' | b'\t');
                if next_ok {
                    return Some(format!(
                        "{}\"{ident}\"{}",
                        &raw_line[..tok_start],
                        &raw_line[tok_end..]
                    ));
                }
            }
            search_from = after;
        }
    }
    None
}

fn fix_infix_pipe_step(raw_line: &str, problem: &str) -> Option<String> {
    if !(problem.contains("expected ')'")
        || problem.contains("didn't expect")
        || problem.starts_with("a line starts with"))
    {
        return None;
    }
    for step in ["common", "cut", "move", "rotate_x", "rotate_y", "rotate_z", "scale", "bevel", "shell", "paint", "lacquer", "glass", "glow", "texture", "grain"] {
        let needle = format!(" {step}(");
        if let Some(at) = raw_line.find(&needle) {
            let before = raw_line[..at].trim_end();
            if !before.ends_with("|>")
                && !before.ends_with('(')
                && !before.ends_with(',')
                && !before.ends_with('=')
                && !before.ends_with('+')
                && !before.ends_with('-')
                && !before.ends_with("show")
                && !before.ends_with(':')
                && !before.ends_with("then")
                && !before.ends_with("else")
                && !before.ends_with("fn")
            {
                return Some(format!("{} |>{}", &raw_line[..at], &raw_line[at..]));
            }
        }
    }
    None
}

/// Parses `"paint: value 3 should be a plain number, not a length"` and strips the unit
/// suffix from that exact argument INSIDE `paint(...)` (never mutating an unrelated call!).
fn fix_unit_on_plain_number(raw_line: &str, problem: &str) -> Option<(String, String)> {
    let (callee, rest) = problem.split_once(':')?;
    let callee = callee.trim();
    // Let reze-script's `scale_to_size` convert lengths given to `scale()` into size ratios.
    if callee == "scale" {
        return None;
    }
    let val_num: usize = rest
        .split("value ")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let call_pat = format!("{callee}(");
    let mut from = 0;
    while let Some(rel) = raw_line[from..].find(&call_pat) {
        let name_start = from + rel;
        let left_ok = name_start == 0 || !is_ident_byte(raw_line.as_bytes()[name_start - 1]);
        if !left_ok {
            from = name_start + call_pat.len();
            continue;
        }
        let open = name_start + callee.len();
        // the message counts the values as written, without the shape piped in
        let arg_idx = val_num.checked_sub(1)?;
        let args = split_call_args(raw_line, open)?;
        let &(as_, ae) = args.get(arg_idx)?;
        let arg_text = raw_line[as_..ae].trim();
        let stripped = strip_numeric_unit(arg_text)?;
        let fixed = format!("{}{stripped}{}", &raw_line[..as_], &raw_line[ae..]);
        return Some((
            format!("Remove unit from '{arg_text}' -> '{stripped}'"),
            fixed,
        ));
    }
    None
}

fn split_call_args(s: &str, open_paren: usize) -> Option<Vec<(usize, usize)>> {
    let b = s.as_bytes();
    if b.get(open_paren) != Some(&b'(') {
        return None;
    }
    let mut args = Vec::new();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut start = open_paren + 1;
    let mut i = open_paren + 1;
    while i < b.len() {
        let c = b[i];
        if in_str {
            if c == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' => in_str = true,
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                if depth == 0 && c == b')' {
                    let slice = &s[start..i];
                    let lead = slice.len() - slice.trim_start().len();
                    let trail = slice.len() - slice.trim_end().len();
                    if start + lead < i - trail {
                        args.push((start + lead, i - trail));
                    }
                    return Some(args);
                }
                depth -= 1;
            }
            b',' if depth == 0 => {
                let slice = &s[start..i];
                let lead = slice.len() - slice.trim_start().len();
                let trail = slice.len() - slice.trim_end().len();
                args.push((start + lead, i - trail));
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn strip_numeric_unit(expr: &str) -> Option<String> {
    let b = expr.as_bytes();
    let mut i = 0;
    if b.get(i) == Some(&b'-') {
        i += 1;
    }
    let num_start = i;
    while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
        i += 1;
    }
    if i == num_start || i == b.len() {
        return None;
    }
    let suffix = &expr[i..];
    if UNITS.iter().any(|&(u, _)| u == suffix) {
        Some(expr[..i].to_string())
    } else {
        None
    }
}

fn fix_unknown_unit(raw_line: &str, bad: &str) -> Option<(&'static str, String)> {
    let low = bad.to_lowercase();
    let good = match low.as_str() {
        "millimeter" | "millimeters" | "millimetre" | "millimetres" | "mil" | "px" => "mm",
        "centimeter" | "centimeters" | "centimetre" | "centimetres" => "cm",
        "meter" | "meters" | "metre" | "metres" => "m",
        "foot" | "feet" => "ft",
        "inch" | "inches" => "in",
        "degree" | "degrees" => "deg",
        "radian" | "radians" => "rad",
        "rev" | "revs" => "turn",
        "sec" | "secs" | "second" | "seconds" => "s",
        "msec" | "millis" | "millisecond" | "milliseconds" => "ms",
        _ if low.starts_with("mil") => "mm",
        _ if low.starts_with("cen") => "cm",
        _ if low.starts_with('d') => "deg",
        _ if low.starts_with('r') => "rad",
        _ if low.starts_with('i') => "in",
        _ if low.starts_with('f') => "ft",
        _ if low.starts_with('s') => "s",
        _ => "m",
    };
    let b = raw_line.as_bytes();
    let mut from = 0;
    while let Some(rel) = raw_line[from..].find(bad) {
        let start = from + rel;
        let end = start + bad.len();
        let left_digit = start > 0 && b[start - 1].is_ascii_digit();
        let right_ok = end == b.len() || !is_ident_byte(b[end]);
        if left_digit && right_ok {
            return Some((
                good,
                format!("{}{good}{}", &raw_line[..start], &raw_line[end..]),
            ));
        }
        from = end;
    }
    None
}

fn fix_named_arg(raw_line: &str, problem: &str) -> Option<(String, String, String)> {
    // e.g. `paint has no 'roughness'; it knows shape, color, rough, metal`
    let bad = problem.split("has no '").nth(1)?.split('\'').next()?;
    let known_str = problem.split("it knows ").nth(1)?;
    let known: Vec<&str> = known_str
        .split(';')
        .next()
        .unwrap_or(known_str)
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let good = match bad {
        "width" if known.contains(&"w") => "w",
        "height" if known.contains(&"h") => "h",
        "depth" if known.contains(&"d") => "d",
        "radius" if known.contains(&"r") => "r",
        "tube_radius" if known.contains(&"tube") => "tube",
        "roughness" if known.contains(&"rough") => "rough",
        "metallic" if known.contains(&"metal") => "metal",
        "opacity" if known.contains(&"see") => "see",
        "intensity" if known.contains(&"strength") => "strength",
        "scale" if known.contains(&"repeat") => "repeat",
        "offset" if known.contains(&"thickness") => "thickness",
        "segments" if known.contains(&"pieces") => "pieces",
        "sides" if known.contains(&"around") => "around",
        "sx" if known.contains(&"x") => "x",
        "sy" if known.contains(&"y") => "y",
        "sz" if known.contains(&"z") => "z",
        "colour" if known.contains(&"color") => "color",
        "label" if known.contains(&"text") => "text",
        _ => reze_script::diag::closest(bad, known.iter().copied())?,
    };
    let pat = format!("{bad}:");
    let at = raw_line.find(&pat)?;
    let fixed = format!("{}{good}:{}", &raw_line[..at], &raw_line[at + pat.len()..]);
    Some((bad.to_string(), good.to_string(), fixed))
}

fn fix_color_literal(raw_line: &str) -> Option<(String, String)> {
    const NAMED_COLORS: &[(&str, &str)] = &[
        ("red", "#cc3333"),
        ("green", "#3a8f4d"),
        ("blue", "#2d6aa8"),
        ("white", "#f2f2f2"),
        ("black", "#1a1a1a"),
        ("yellow", "#e2c044"),
        ("orange", "#d97a2b"),
        ("purple", "#7042a6"),
        ("gray", "#808080"),
        ("grey", "#808080"),
        ("brown", "#7a5230"),
        ("silver", "#c0c4c8"),
        ("gold", "#c8a24a"),
        ("brass", "#b08d57"),
        ("copper", "#b87333"),
    ];
    let mut i = 0;
    let b = raw_line.as_bytes();
    while i < b.len() {
        if b[i] == b'"' {
            let start = i;
            i += 1;
            while i < b.len() && b[i] != b'"' {
                i += 1;
            }
            if i < b.len() {
                let inner = &raw_line[start + 1..i];
                let lower = inner.to_lowercase();
                if let Some(&(_, hex)) = NAMED_COLORS.iter().find(|&&(n, _)| n == lower) {
                    let fixed = format!("{}\"{hex}\"{}", &raw_line[..start], &raw_line[i + 1..]);
                    return Some((format!("Replace color \"{inner}\" with \"{hex}\""), fixed));
                }
                let raw_hex = inner.strip_prefix('#').unwrap_or(inner);
                if raw_hex.bytes().all(|c| c.is_ascii_hexdigit()) {
                    let normalized = match raw_hex.len() {
                        3 => raw_hex
                            .chars()
                            .flat_map(|c| [c, c])
                            .collect::<String>()
                            .to_lowercase(),
                        6 => raw_hex.to_lowercase(),
                        8 => raw_hex[..6].to_lowercase(),
                        _ => String::new(),
                    };
                    if !normalized.is_empty() {
                        let repl = format!("\"#{normalized}\"");
                        let fixed = format!("{}{repl}{}", &raw_line[..start], &raw_line[i + 1..]);
                        return Some((format!("Normalize color to {repl}"), fixed));
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn fix_material_kind(raw_line: &str, problem: &str) -> Option<(String, String)> {
    let bad = problem.split('"').nth(1)?;
    let good = if problem.starts_with("relief_sticker:") {
        reze_script::diag::closest(bad, ["serial", "badge", "stencil", "rubber"].into_iter())?
    } else {
        reze_script::diag::closest(bad, MATERIALS.iter().copied())?
    };
    let needle = format!("\"{bad}\"");
    let at = raw_line.find(&needle)?;
    let fixed = format!("{}\"{good}\"{}", &raw_line[..at], &raw_line[at + needle.len()..]);
    Some((format!("Replace material \"{bad}\" with \"{good}\""), fixed))
}

fn fix_foreign_word(raw_line: &str, bad: &str, ours: &str) -> Option<(String, String)> {
    // Handle `a |> union(b)` -> `a + b`, `a |> difference(b)` -> `a - b`
    if matches!(ours, "+" | "-") {
        let pipe_pat = format!("|> {bad}(");
        if let Some(at) = raw_line.find(&pipe_pat) {
            let open = at + pipe_pat.len() - 1;
            if let Some(args) = split_call_args(raw_line, open) {
                if args.len() == 1 {
                    let rhs = raw_line[args[0].0..args[0].1].trim();
                    let close = find_matching_paren(raw_line, open)?;
                    let fixed = format!(
                        "{} {ours} ({rhs}){}",
                        raw_line[..at].trim_end(),
                        &raw_line[close + 1..]
                    );
                    return Some((format!("Use `{ours}` instead of `|> {bad}(...)`"), fixed));
                }
            }
        }
        // Handle `union(a, b)` -> `(a + b)`
        let call_pat = format!("{bad}(");
        if let Some(at) = raw_line.find(&call_pat) {
            let open = at + bad.len();
            if let Some(args) = split_call_args(raw_line, open) {
                if args.len() >= 2 {
                    let close = find_matching_paren(raw_line, open)?;
                    let joined: Vec<&str> = args
                        .iter()
                        .map(|&(s, e)| raw_line[s..e].trim())
                        .collect();
                    let expr = joined.join(&format!(" {ours} "));
                    let fixed = format!("{}{expr}{}", &raw_line[..at], &raw_line[close + 1..]);
                    return Some((format!("Use `{ours}` instead of `{bad}(...)`"), fixed));
                }
            }
        }
        return None;
    }

    // Handle `intersect(a, b)` -> `(a |> common(b))`
    if ours == "common" && !raw_line.contains(&format!("|> {bad}(")) {
        let call_pat = format!("{bad}(");
        if let Some(at) = raw_line.find(&call_pat) {
            let open = at + bad.len();
            if let Some(args) = split_call_args(raw_line, open) {
                if args.len() == 2 {
                    let close = find_matching_paren(raw_line, open)?;
                    let a = raw_line[args[0].0..args[0].1].trim();
                    let b = raw_line[args[1].0..args[1].1].trim();
                    let fixed = format!(
                        "{}{a} |> common({b}){}",
                        &raw_line[..at],
                        &raw_line[close + 1..]
                    );
                    return Some((format!("Use `|> common(...)` instead of `{bad}(...)`"), fixed));
                }
            }
        }
    }

    // Plain identifier rename (e.g. cube -> box, donut -> torus, color -> paint, fillet -> bevel).
    let fixed = replace_word(raw_line, bad, ours);
    (fixed != raw_line).then(|| (format!("Replace '{bad}' with '{ours}'"), fixed))
}

fn find_matching_paren(s: &str, open: usize) -> Option<usize> {
    let b = s.as_bytes();
    let mut depth = 0i32;
    let mut in_str = false;
    for (i, &c) in b.iter().enumerate().skip(open) {
        if in_str {
            if c == b'"' {
                in_str = false;
            }
            continue;
        }
        match c {
            b'"' => in_str = true,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn wrap_piped_terms(raw_line: &str) -> Option<String> {
    let mut out = raw_line.to_string();
    let eq_pos = raw_line.find('=').map(|p| p + 1);
    let show_pos = raw_line.find("show ").map(|p| p + 5);
    let start = eq_pos.or(show_pos).unwrap_or(0);
    let body = &raw_line[start..];
    let lead = body.len() - body.trim_start().len();
    let expr = body[lead..].trim_end();
    // Split on top-level `+` / `-`.
    let mut depth = 0i32;
    let mut in_str = false;
    let mut parts: Vec<(usize, usize)> = Vec::new();
    let mut seg = 0usize;
    let b = expr.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if in_str {
            if c == b'"' {
                in_str = false;
            }
            continue;
        }
        match c {
            b'"' => in_str = true,
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'+' | b'-' if depth == 0 => {
                parts.push((seg, i));
                seg = i + 1;
            }
            _ => {}
        }
    }
    parts.push((seg, expr.len()));
    let base_off = start + lead;
    for &(ps, pe) in parts.iter().rev() {
        let slice = &expr[ps..pe];
        if slice.contains("|>") {
            let sl = slice.len() - slice.trim_start().len();
            let tr = slice.len() - slice.trim_end().len();
            let a = base_off + ps + sl;
            let z = base_off + pe - tr;
            if a < z {
                out.insert(z, ')');
                out.insert(a, '(');
            }
        }
    }
    (out != raw_line).then_some(out)
}

fn fix_trailing_comma(raw_line: &str) -> Option<String> {
    let b = raw_line.as_bytes();
    let mut in_str = false;
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'"' {
            in_str = !in_str;
            i += 1;
            continue;
        }
        if !in_str && b[i] == b',' {
            let mut j = i + 1;
            while j < b.len() && (b[j] == b' ' || b[j] == b'\t') {
                j += 1;
            }
            if matches!(b.get(j), Some(b')' | b']')) {
                return Some(format!("{}{}", &raw_line[..i], &raw_line[i + 1..]));
            }
        }
        i += 1;
    }
    None
}

fn fix_unclosed_delimiters(raw_line: &str) -> Option<(String, String)> {
    let code = raw_line.split('#').next().unwrap_or(raw_line);
    let comment = &raw_line[code.len()..];
    let mut stack: Vec<char> = Vec::new();
    let mut in_str = false;
    for ch in code.chars() {
        if in_str {
            if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '(' => stack.push(')'),
            '[' => stack.push(']'),
            '{' => stack.push('}'),
            ')' | ']' | '}' => {
                if stack.last() == Some(&ch) {
                    stack.pop();
                }
            }
            _ => {}
        }
    }
    if !in_str && stack.is_empty() {
        return None;
    }
    let mut closing = String::new();
    if in_str {
        closing.push('"');
    }
    for ch in stack.into_iter().rev() {
        closing.push(ch);
    }
    let trimmed_code = code.trim_end();
    let fixed = if comment.is_empty() {
        format!("{trimmed_code}{closing}")
    } else {
        format!("{trimmed_code}{closing} {comment}")
    };
    Some((format!("Add missing closing `{closing}`"), fixed))
}

fn replace_word(s: &str, old: &str, new: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let mut in_str = false;
    while i < b.len() {
        if b[i] == b'"' {
            in_str = !in_str;
            out.push('"');
            i += 1;
            continue;
        }
        if !in_str
            && s[i..].starts_with(old)
            && (i == 0 || !is_ident_byte(b[i - 1]))
            && (i + old.len() == b.len() || !is_ident_byte(b[i + old.len()]))
        {
            out.push_str(new);
            i += old.len();
            continue;
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Builds an LSP `CodeAction` array for diagnostics overlapping `req_range`.
pub fn code_actions_for(uri: &str, req_range: Range, diags: &[LspDiagnostic]) -> Vec<serde_json::Value> {
    let mut actions = Vec::new();
    for d in diags {
        if !ranges_overlap(d.range, req_range) {
            continue;
        }
        let Some(ref data) = d.data else {
            continue;
        };
        let Some(ref fix) = data.fix else {
            continue;
        };
        actions.push(serde_json::json!({
            "title": fix.title,
            "kind": "quickfix",
            "isPreferred": fix.verified,
            "diagnostics": [d],
            "edit": {
                "changes": {
                    uri: [{
                        "range": fix.range,
                        "newText": fix.replacement
                    }]
                }
            }
        }));
    }
    actions
}

fn ranges_overlap(a: Range, b: Range) -> bool {
    let pos_le = |p: Position, q: Position| (p.line, p.character) <= (q.line, q.character);
    pos_le(a.start, b.end) && pos_le(b.start, a.end)
}
