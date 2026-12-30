//! Document store, UTF-16 position math, live `reze-script` diagnostics, and symbol index.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

use serde::Serialize;

/// LSP CompletionItemKind constants used by this server.
const KIND_FUNCTION: u8 = 3;
const KIND_FIELD: u8 = 5;
const KIND_VARIABLE: u8 = 6;
const KIND_MODULE: u8 = 9;
const KIND_UNIT: u8 = 11;
const KIND_KEYWORD: u8 = 14;
const KIND_COLOR_MAT: u8 = 16;
const KIND_STRUCT: u8 = 22;
const KIND_EVENT: u8 = 23;

/// Keyword table derived from `reze-script` statement and expression syntax.
pub const KEYWORDS: &[(&str, &str)] = &[
    ("let", "Bind a value: `let name = expr`"),
    ("fn", "Define a function: `fn name(a, b = default) = expr`"),
    ("warp", "Define a coordinate warp: `warp name(k) = [x, y, z]`"),
    ("show", "Emit a shape into the `body` part: `show shape`"),
    ("part", "Declare a named part with optional pivot and joint: `part lid at (x, y, z) on body = shape`"),
    ("use", "Import another `.rz` file or built-in library: `use \"parts\"`"),
    ("change", "Modify named parts matching a glob pattern: `change \"wheel_*\" |> step`"),
    ("skeleton", "Declare a creature skeleton block: `skeleton name { ... }`"),
    ("morph", "Declare a morph target: `morph name on part = warp_name(args)`"),
    ("clip", "Declare an animation clip: `clip name(2s) { ... }` or `clip name 1s = walk()`"),
    ("drive", "Link a moving part to a formula: `drive part = expr`"),
    ("pin", "Pin two moving parts at a point: `pin a b at (x, y, z)`"),
    ("ram", "Hydraulic ram constraint: `ram tube rod min..max`"),
    ("touch", "Allowed contact rule: `touch a b within 5cm`"),
    ("socket", "Attach point on a part: `socket name at (x, y, z) on part`"),
    ("flex", "Flexible cable/hose/spring between two moving parts: `flex name from a at (...) to b at (...)`"),
    ("track", "Closed belt/tread track: `track name on part z round ... links N = shape`"),
    ("detail", "Curve fineness setting: `detail 1mm`"),
    ("max_edge", "Maximum mesh edge setting: `max_edge 5cm`"),
    ("max_triangles", "Triangle budget target: `max_triangles 40000`"),
    ("print", "Show a computed value during `reze make`: `print name = value`"),
    ("refuse", "Stop the build when a parameter is invalid: `if bad then refuse(\"why\", val) else shape`"),
    ("for", "Loop over a range or list: `for i in 0..4: shape`"),
    ("atlas", "Texture atlas packing directive: `atlas(size, ...)`"),
    ("if", "Conditional expression: `if cond then a else b`"),
    ("then", "Branch separator for `if`"),
    ("else", "Fallback branch for `if`"),
    ("in", "Range or list binding in `for i in ...`"),
    ("and", "Logical conjunction"),
    ("or", "Logical disjunction"),
    ("not", "Logical negation"),
    ("as", "Alias an imported file: `use \"wheel.rz\" as w`"),
    ("at", "Pivot point clause for `part`, `pin`, or `socket`"),
    ("on", "Parent part clause for `part`, `socket`, `track`, `skeleton`, or `morph`"),
    ("hinge", "Hinge joint: `hinge x -90deg..90deg`"),
    ("slide", "Sliding prismatic joint: `slide z 0m..20cm`"),
    ("spin", "Continuous rotating joint: `spin x`"),
    ("ball", "Ball joint: `ball 30deg`"),
    ("fixed", "Rigidly attached joint"),
    ("ride", "Path-following joint: `ride line from 0m base 2m`"),
    ("from", "Start point or distance clause"),
    ("to", "End point clause"),
    ("within", "Pin/contact tolerance clause: `within 4mm`"),
    ("base", "Wheelbase clause for `ride`"),
    ("round", "Wheel list clause for `track`"),
    ("links", "Link count clause for `track`"),
    ("facing", "Orientation clause for `socket`"),
    ("near", "Proximity clause for `touch`"),
    ("loop", "Repeat an animation clip continuously"),
    ("linear", "Linear keyframe interpolation"),
    ("smooth", "Smooth keyframe interpolation"),
    ("ease", "Ease-in-out keyframe interpolation"),
    ("out", "Ease-out keyframe interpolation"),
    ("hold", "Step/hold keyframe interpolation"),
    ("over", "Overshoot keyframe interpolation"),
    ("both", "Mirror skeleton limb declaration (`both leg ...`)"),
    ("chain", "Skeleton bone chain declaration"),
    ("bone", "Single skeleton bone declaration"),
    ("leg", "Skeleton leg chain declaration"),
    ("it", "Current matched shape inside `change(...)` steps"),
];

/// Unit table matching `reze-script`'s parser and creature clip duration parser.
pub const UNITS: &[(&str, &str)] = &[
    ("m", "1 m (length)"),
    ("cm", "0.01 m (length)"),
    ("mm", "0.001 m (length)"),
    ("ft", "0.3048 m (length)"),
    ("in", "0.0254 m (length)"),
    ("deg", "pi/180 rad (angle)"),
    ("rad", "1 rad (angle)"),
    ("turn", "2*pi rad (angle)"),
    ("turns", "2*pi rad (angle)"),
    ("s", "1 s (time)"),
    ("ms", "0.001 s (time)"),
];

/// Procedural texture and named material kinds synced with `reze-script` (`looks.rs` + `eval.rs`).
pub const MATERIALS: &[&str] = &[
    "wood", "end_grain", "planks", "brick", "stone", "concrete", "checker", "plaster", "roof_tile",
    "metal", "brushed_metal", "tread", "molded_rubber", "weathered_paint", "diamond_plate",
    "woven_fabric", "anodized_titanium", "perforated_heat_shield", "interior_upholstery",
    "cast_bronze_patina", "machined_rim", "bark", "leaf", "grass", "soil", "sand",
    "gravel", "asphalt", "marble", "granite", "leather", "knit", "cloth", "denim", "canvas", "carbon",
    "scales", "skin", "fur", "feathers", "cork", "foam_grip", "galvanized", "aged_brass", "cast_iron",
    "rust", "cracked_paint", "chipped_paint", "glazed_tile", "corrugated", "water", "brushed_steel",
    "clear_glass", "loose_gravel", "powder_coat", "enamel_paint", "image",
];

pub const PRIMITIVES: &[&str] = &[
    "box", "cylinder", "cone", "sphere", "torus", "nothing", "prism", "hull", "lathe",
    "tube", "oval", "outline", "half", "airfoil", "wing", "cage", "panel", "opening",
    "coil", "strand", "cloth", "flag", "rope", "cable", "ball", "limb", "fin", "block",
    "terrain", "rock", "tree", "grass", "fern", "gauge_dial", "warning_placard", "decal_plate",
    "relief_sticker", "arch_building", "arch_block", "kawara_roof", "noren_curtain",
    "chochin_lantern", "wooden_bench", "guard_bollard", "potted_plant", "branch_shrub",
    "text3d", "bulb", "spot_light", "sun", "camera",
];

pub const MATERIAL_FNS: &[&str] = &[
    "paint", "lacquer", "glow", "glass", "dark_glass", "neon", "texture", "texture_uv", "scan",
    "grain", "weathered", "wear", "worn", "dirt", "grime", "rust", "wet", "dust", "shade", "coat", "res",
    "seamless", "text", "decal", "bake_from", "dye", "tint", "tint_region", "tint_height",
    "tint_hollow", "powder_coat", "enamel_paint", "paint_sel", "lacquer_sel", "glow_sel",
    "glass_sel", "texture_sel", "lake", "river", "puddle",
];

const TOP_DECL_KEYWORDS: &[&str] = &[
    "let", "fn", "warp", "show", "part", "use", "change", "skeleton", "morph", "clip",
    "drive", "pin", "ram", "touch", "socket", "flex", "track", "detail", "max_edge",
    "max_triangles", "print", "for", "atlas",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Location {
    pub uri: String,
    pub range: Range,
}

#[derive(Debug, Clone, Serialize)]
pub struct LspDiagnostic {
    pub range: Range,
    pub severity: u8,
    pub source: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<crate::check::DiagnosticData>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MarkupContent {
    pub kind: &'static str,
    pub value: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Hover {
    pub contents: MarkupContent,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<Range>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletionItem {
    pub label: String,
    pub kind: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub documentation: Option<MarkupContent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub insert_text: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Document {
    pub version: i64,
    pub text: String,
    symbols: Vec<Symbol>,
    has_parts_use: bool,
}

#[derive(Debug, Clone)]
struct LibraryDoc {
    name: String,
    signature: String,
    description: String,
}

fn library_docs() -> &'static [LibraryDoc] {
    static DOCS: OnceLock<Vec<LibraryDoc>> = OnceLock::new();
    DOCS.get_or_init(|| {
        let mut out = Vec::new();
        for line in reze_script::library().lines() {
            let Some(rest) = line.strip_prefix("  ") else {
                continue;
            };
            let Some((sig, desc)) = rest.split_once(") - ") else {
                continue;
            };
            let Some((name, _)) = sig.split_once('(') else {
                continue;
            };
            if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                out.push(LibraryDoc {
                    name: name.to_string(),
                    signature: format!("{sig})"),
                    description: desc.trim().to_string(),
                });
            }
        }
        out
    })
}

/// Converts an LSP UTF-16 `(line, character)` position to a clamped UTF-8 byte offset.
pub fn utf16_to_byte(text: &str, line: u32, character: u32) -> usize {
    let mut byte_pos = 0usize;
    for (idx, raw_line) in text.split('\n').enumerate() {
        let content = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if idx == line as usize {
            let mut u16_col = 0u32;
            for (rel, ch) in content.char_indices() {
                let width = ch.len_utf16() as u32;
                if u16_col + width > character {
                    return byte_pos + rel;
                }
                u16_col += width;
                if u16_col == character {
                    return byte_pos + rel + ch.len_utf8();
                }
            }
            return byte_pos + content.len();
        }
        byte_pos += raw_line.len() + 1;
    }
    text.len()
}

/// Converts a byte offset into an LSP UTF-16 `Position`, clamping safely to valid char boundaries.
pub fn byte_to_utf16(text: &str, offset: usize) -> Position {
    let mut clamped = offset.min(text.len());
    while clamped > 0 && !text.is_char_boundary(clamped) {
        clamped -= 1;
    }
    let prefix = &text[..clamped];
    let line_start = prefix.rfind('\n').map_or(0, |i| i + 1);
    let line = prefix.bytes().filter(|&b| b == b'\n').count() as u32;
    let slice = &text[line_start..clamped];
    let line_slice = slice.strip_suffix('\r').unwrap_or(slice);
    let character = line_slice.chars().map(|c| c.len_utf16() as u32).sum();
    Position { line, character }
}

fn byte_range_to_lsp(text: &str, start: usize, end: usize) -> Range {
    Range {
        start: byte_to_utf16(text, start),
        end: byte_to_utf16(text, end),
    }
}

pub(crate) fn line_bounds(text: &str, line_1based: usize) -> (usize, usize) {
    if line_1based == 0 {
        return (0, 0);
    }
    let mut pos = 0usize;
    for (idx, raw) in text.split('\n').enumerate() {
        let content = raw.strip_suffix('\r').unwrap_or(raw);
        if idx + 1 == line_1based {
            return (pos, pos + content.len());
        }
        pos += raw.len() + 1;
    }
    let end = text.len();
    (end, end)
}

fn quoted_token_in_message(msg: &str) -> Option<&str> {
    let head = msg.split(';').next().unwrap_or(msg);
    if head.starts_with("missing ") {
        return None;
    }
    if let Some((_, found)) = head.split_once("but found ") {
        return found.split('\'').nth(1);
    }
    if head.starts_with("I don't") {
        head.rsplit('\'').nth(1)
    } else if let Some(s) = head.split('\'').nth(1) {
        Some(s)
    } else {
        head.split('"').nth(1)
    }
}

fn effective_line(text: &str, line_1based: usize, problem: &str) -> usize {
    if line_1based == 0 {
        return 0;
    }
    let mut line = line_1based;
    if problem.contains("end of the script") {
        while line > 1 {
            let (ls, le) = line_bounds(text, line);
            if !text[ls..le].trim().is_empty() {
                break;
            }
            line -= 1;
        }
    }
    line
}

pub(crate) fn diagnostic_range(text: &str, line_1based: usize, problem: &str) -> Range {
    let line_1based = effective_line(text, line_1based, problem);
    let (ls, le) = line_bounds(text, line_1based);
    let line = &text[ls..le];
    let code = line.split('#').next().unwrap_or(line);
    if let Some(tok) = quoted_token_in_message(problem) {
        if !tok.is_empty() {
            if problem.starts_with("unknown unit") {
                if let Some(rel) = find_unit_suffix(code, tok) {
                    return byte_range_to_lsp(text, ls + rel, ls + rel + tok.len());
                }
            } else if let Some(rel) = find_exact_token(code, tok) {
                return byte_range_to_lsp(text, ls + rel, ls + rel + tok.len());
            }
        }
    }
    let lead = code.len() - code.trim_start().len();
    let trimmed = code.trim_end();
    if trimmed.len() > lead {
        byte_range_to_lsp(text, ls + lead, ls + trimmed.len())
    } else {
        byte_range_to_lsp(text, ls, le)
    }
}

fn find_unit_suffix(line: &str, unit: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(rel) = line[from..].find(unit) {
        let start = from + rel;
        let end = start + unit.len();
        let left_digit = start > 0 && line.as_bytes()[start - 1].is_ascii_digit();
        let right_ok = end == line.len() || !is_ident_byte(line.as_bytes()[end]);
        if left_digit && right_ok {
            return Some(start);
        }
        from = end;
    }
    None
}

fn find_exact_token(line: &str, tok: &str) -> Option<usize> {
    let is_word = tok.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let mut from = 0;
    while let Some(rel) = line[from..].find(tok) {
        let start = from + rel;
        let end = start + tok.len();
        if !is_word {
            return Some(start);
        }
        let left_ok = start == 0 || !is_ident_byte(line.as_bytes()[start - 1]);
        let right_ok = end == line.len() || !is_ident_byte(line.as_bytes()[end]);
        if left_ok && right_ok {
            return Some(start);
        }
        from = end;
    }
    None
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

pub(crate) fn uri_to_dir(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path_str = if let Some(after_slash) = rest.strip_prefix('/') {
        // Windows drive URI: file:///C:/dir/file.rz -> C:/dir/file.rz
        let decoded = percent_decode(after_slash)?;
        let bytes = decoded.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            decoded
        } else {
            format!("/{decoded}")
        }
    } else {
        percent_decode(rest)?
    };
    let path = PathBuf::from(path_str);
    let parent = path.parent()?.to_path_buf();
    parent.is_dir().then_some(parent)
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hi = (b[i + 1] as char).to_digit(16)?;
            let lo = (b[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Runs `reze-script`'s real validator/diagnostic pass on `text` with structured fixes.
pub fn check_document(uri: &str, text: &str) -> Vec<LspDiagnostic> {
    crate::check::check_script(uri, text)
        .into_iter()
        .map(crate::check::CheckDiagnostic::into_lsp)
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokKind {
    Ident,
    Num,
    Str,
    Sym(&'static str),
}

#[derive(Debug, Clone)]
struct Tok {
    kind: TokKind,
    start: usize,
    end: usize,
    line: usize,
}

fn tokenize(text: &str) -> Vec<Tok> {
    const SYMS: &[&str] = &[
        "|>", "->", "..", "==", "<=", ">=", "(", ")", "{", "}", "[", "]", ",", "=", ":", "+",
        "-", "*", "/", "%", "<", ">",
    ];
    let b = text.as_bytes();
    let (mut i, mut line, mut out) = (0usize, 1usize, Vec::new());
    'next: while i < b.len() {
        let c = b[i];
        if c == b'\n' {
            line += 1;
            i += 1;
        } else if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'#' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == b'@' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == b'"' {
            let start = i;
            i += 1;
            while i < b.len() && b[i] != b'"' && b[i] != b'\n' {
                i += 1;
            }
            if i < b.len() && b[i] == b'"' {
                i += 1;
            }
            out.push(Tok { kind: TokKind::Str, start, end: i, line });
        } else if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let start = i;
            while i < b.len()
                && (b[i].is_ascii_digit()
                    || (b[i] == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit)))
            {
                i += 1;
            }
            while i < b.len() && b[i].is_ascii_alphabetic() {
                i += 1;
            }
            out.push(Tok { kind: TokKind::Num, start, end: i, line });
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && is_ident_byte(b[i]) {
                i += 1;
            }
            out.push(Tok { kind: TokKind::Ident, start, end: i, line });
        } else {
            for &sym in SYMS {
                if text[i..].starts_with(sym) {
                    out.push(Tok {
                        kind: TokKind::Sym(sym),
                        start: i,
                        end: i + sym.len(),
                        line,
                    });
                    i += sym.len();
                    continue 'next;
                }
            }
            let step = text[i..].chars().next().map_or(1, char::len_utf8);
            i += step;
        }
    }
    out
}

#[derive(Debug, Clone)]
struct Symbol {
    name: String,
    kind_label: &'static str,
    lsp_kind: u8,
    name_start: usize,
    name_end: usize,
    detail: String,
    doc: Option<String>,
    /// `None` means top-level document scope; `Some((lo, hi))` limits to byte span.
    scope: Option<(usize, usize)>,
}

fn leading_comment(text: &str, line_1based: usize) -> Option<String> {
    let mut lines = Vec::new();
    let mut cur = line_1based.checked_sub(1)?;
    while cur > 0 {
        let (ls, le) = line_bounds(text, cur);
        let trimmed = text[ls..le].trim();
        if let Some(comment) = trimmed.strip_prefix('#') {
            lines.push(comment.trim().to_string());
            cur -= 1;
        } else {
            break;
        }
    }
    if lines.is_empty() {
        None
    } else {
        lines.reverse();
        Some(lines.join("\n"))
    }
}

fn matching_brace_end(toks: &[Tok], open_idx: usize, text_len: usize) -> usize {
    let mut depth = 0i32;
    for tok in &toks[open_idx..] {
        match tok.kind {
            TokKind::Sym("{") => depth += 1,
            TokKind::Sym("}") => {
                depth -= 1;
                if depth == 0 {
                    return tok.end;
                }
            }
            _ => {}
        }
    }
    text_len
}

fn statement_end_for(stmts: &[reze_script::split::Statement], offset: usize, text_len: usize) -> usize {
    stmts
        .iter()
        .find(|s| s.start <= offset && offset < s.end)
        .map_or(text_len, |s| s.end)
}

fn line_snippet(text: &str, line_1based: usize) -> String {
    let (ls, le) = line_bounds(text, line_1based);
    let raw = text[ls..le].split('#').next().unwrap_or("").trim();
    if raw.len() > 120 {
        let mut end = 120;
        while end > 0 && !raw.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}...", &raw[..end])
    } else {
        raw.to_string()
    }
}

fn index_symbols(text: &str, toks: &[Tok]) -> (Vec<Symbol>, bool) {
    let stmts = reze_script::split::statements(text);
    let tok_str = |idx: usize| -> &str { &text[toks[idx].start..toks[idx].end] };
    let mut symbols = Vec::new();
    let mut brace_stack: Vec<(usize, usize)> = Vec::new();
    let mut has_parts_use = false;
    let mut in_skeleton_depth: Option<usize> = None;

    let mut i = 0usize;
    while i < toks.len() {
        let tok = &toks[i];
        match tok.kind {
            TokKind::Sym("{") => {
                let end = matching_brace_end(toks, i, text.len());
                brace_stack.push((tok.start, end));
                i += 1;
                continue;
            }
            TokKind::Sym("}") => {
                brace_stack.pop();
                if in_skeleton_depth.is_some_and(|d| brace_stack.len() < d) {
                    in_skeleton_depth = None;
                }
                i += 1;
                continue;
            }
            TokKind::Ident => {}
            _ => {
                i += 1;
                continue;
            }
        }

        let word = tok_str(i);
        let scope = brace_stack.last().copied();
        let line_start = i == 0 || toks[i - 1].line < tok.line;

        if word == "use" && line_start {
            if let Some(next) = toks.get(i + 1).filter(|t| t.kind == TokKind::Str) {
                let target = text[next.start..next.end].trim_matches('"');
                if target == "parts" || target.ends_with("/parts") {
                    has_parts_use = true;
                }
                let mut j = i + 2;
                let mut depth = 0i32;
                while j < toks.len() && (toks[j].line == tok.line || depth > 0) {
                    match toks[j].kind {
                        TokKind::Sym("(") => depth += 1,
                        TokKind::Sym(")") => depth = (depth - 1).max(0),
                        TokKind::Ident if depth == 0 && tok_str(j) == "as" => {
                            if let Some(alias) = toks.get(j + 1).filter(|t| t.kind == TokKind::Ident) {
                                symbols.push(Symbol {
                                    name: text[alias.start..alias.end].to_string(),
                                    kind_label: "import",
                                    lsp_kind: KIND_MODULE,
                                    name_start: alias.start,
                                    name_end: alias.end,
                                    detail: line_snippet(text, tok.line),
                                    doc: leading_comment(text, tok.line),
                                    scope: None,
                                });
                            }
                            break;
                        }
                        _ => {}
                    }
                    j += 1;
                }
            }
        } else if word == "let" {
            if let Some(name_tok) = toks.get(i + 1).filter(|t| t.kind == TokKind::Ident) {
                symbols.push(Symbol {
                    name: text[name_tok.start..name_tok.end].to_string(),
                    kind_label: "let",
                    lsp_kind: KIND_VARIABLE,
                    name_start: name_tok.start,
                    name_end: name_tok.end,
                    detail: line_snippet(text, tok.line),
                    doc: leading_comment(text, tok.line),
                    scope,
                });
            }
        } else if (word == "fn" || word == "warp") && line_start {
            if let Some(name_tok) = toks.get(i + 1).filter(|t| t.kind == TokKind::Ident) {
                let mut params = Vec::new();
                let mut param_toks = Vec::new();
                let mut j = i + 2;
                if toks.get(j).is_some_and(|t| t.kind == TokKind::Sym("(")) {
                    let mut depth = 1i32;
                    j += 1;
                    let mut expect_param = true;
                    while j < toks.len() && depth > 0 {
                        match toks[j].kind {
                            TokKind::Sym("(") | TokKind::Sym("[") | TokKind::Sym("{") => depth += 1,
                            TokKind::Sym(")") | TokKind::Sym("]") | TokKind::Sym("}") => {
                                depth -= 1;
                            }
                            TokKind::Sym(",") if depth == 1 => expect_param = true,
                            TokKind::Ident if depth == 1 && expect_param => {
                                let p = &toks[j];
                                params.push(text[p.start..p.end].to_string());
                                param_toks.push(p.clone());
                                expect_param = false;
                            }
                            _ => {}
                        }
                        j += 1;
                    }
                }
                let name = text[name_tok.start..name_tok.end].to_string();
                let sig = format!("{word} {name}({})", params.join(", "));
                let stmt_end = statement_end_for(&stmts, tok.start, text.len());
                symbols.push(Symbol {
                    name: name.clone(),
                    kind_label: if word == "warp" { "warp" } else { "fn" },
                    lsp_kind: KIND_FUNCTION,
                    name_start: name_tok.start,
                    name_end: name_tok.end,
                    detail: sig.clone(),
                    doc: leading_comment(text, tok.line),
                    scope: None,
                });
                for p in param_toks {
                    let pname = text[p.start..p.end].to_string();
                    symbols.push(Symbol {
                        name: pname.clone(),
                        kind_label: "parameter",
                        lsp_kind: KIND_VARIABLE,
                        name_start: p.start,
                        name_end: p.end,
                        detail: format!("parameter `{pname}` of `{sig}`"),
                        doc: None,
                        scope: Some((p.start, stmt_end)),
                    });
                }
            }
        } else if matches!(word, "part" | "skeleton" | "morph" | "clip" | "socket" | "track") && line_start {
            if let Some(name_tok) = toks.get(i + 1) {
                let (name, ns, ne) = match name_tok.kind {
                    TokKind::Ident => (text[name_tok.start..name_tok.end].to_string(), name_tok.start, name_tok.end),
                    TokKind::Str if name_tok.end > name_tok.start + 1 => {
                        let s = name_tok.start + 1;
                        let e = name_tok.end - 1;
                        (text[s..e].to_string(), s, e)
                    }
                    _ => (String::new(), 0, 0),
                };
                if !name.is_empty() {
                    let lsp_kind = match word {
                        "part" => KIND_MODULE,
                        "skeleton" | "track" => KIND_STRUCT,
                        "socket" => KIND_FIELD,
                        _ => KIND_EVENT,
                    };
                    symbols.push(Symbol {
                        name,
                        kind_label: match word {
                            "part" => "part",
                            "skeleton" => "skeleton",
                            "morph" => "morph",
                            "clip" => "clip",
                            "socket" => "socket",
                            _ => "track",
                        },
                        lsp_kind,
                        name_start: ns,
                        name_end: ne,
                        detail: line_snippet(text, tok.line),
                        doc: leading_comment(text, tok.line),
                        scope: None,
                    });
                }
                if word == "skeleton" {
                    in_skeleton_depth = Some(brace_stack.len() + 1);
                }
            }
        } else if in_skeleton_depth.is_some() && matches!(word, "chain" | "bone" | "leg") {
            if let Some(name_tok) = toks.get(i + 1).filter(|t| t.kind == TokKind::Ident) {
                symbols.push(Symbol {
                    name: text[name_tok.start..name_tok.end].to_string(),
                    kind_label: match word {
                        "chain" => "chain",
                        "bone" => "bone",
                        _ => "leg",
                    },
                    lsp_kind: KIND_FIELD,
                    name_start: name_tok.start,
                    name_end: name_tok.end,
                    detail: line_snippet(text, tok.line),
                    doc: leading_comment(text, tok.line),
                    scope,
                });
            }
        } else if word == "for" {
            if let Some(var_tok) = toks.get(i + 1).filter(|t| t.kind == TokKind::Ident) {
                let mut end = line_bounds(text, tok.line).1;
                if let Some(j) = (i + 2..toks.len())
                    .find(|&j| toks[j].line == tok.line && matches!(toks[j].kind, TokKind::Sym(":") | TokKind::Sym("{")))
                {
                    if toks[j].kind == TokKind::Sym("{") {
                        end = matching_brace_end(toks, j, text.len());
                    }
                }
                let vname = text[var_tok.start..var_tok.end].to_string();
                symbols.push(Symbol {
                    name: vname.clone(),
                    kind_label: "loop var",
                    lsp_kind: KIND_VARIABLE,
                    name_start: var_tok.start,
                    name_end: var_tok.end,
                    detail: format!("loop variable `{vname}`"),
                    doc: None,
                    scope: Some((var_tok.start, end)),
                });
            }
        }
        i += 1;
    }
    (symbols, has_parts_use)
}

fn resolve_symbol<'a>(symbols: &'a [Symbol], name: &str, offset: usize) -> Option<&'a Symbol> {
    let mut best_local: Option<&Symbol> = None;
    let mut best_span = usize::MAX;
    for sym in symbols {
        if sym.name != name {
            continue;
        }
        if let Some((lo, hi)) = sym.scope {
            if lo <= offset && offset <= hi {
                let span = hi.saturating_sub(lo);
                if span <= best_span {
                    best_span = span;
                    best_local = Some(sym);
                }
            }
        }
    }
    if best_local.is_some() {
        return best_local;
    }
    let mut before: Option<&Symbol> = None;
    let mut first: Option<&Symbol> = None;
    for sym in symbols {
        if sym.name == name && sym.scope.is_none() {
            if first.is_none() {
                first = Some(sym);
            }
            if sym.name_start <= offset {
                before = Some(sym);
            }
        }
    }
    before.or(first)
}

fn builtin_kind(name: &str) -> u8 {
    if PRIMITIVES.contains(&name) {
        KIND_STRUCT
    } else if MATERIAL_FNS.contains(&name) {
        KIND_COLOR_MAT
    } else {
        KIND_FUNCTION
    }
}

fn builtin_category(name: &str, sig: &str) -> &'static str {
    if PRIMITIVES.contains(&name) {
        "primitive"
    } else if MATERIAL_FNS.contains(&name) {
        "material / look"
    } else if sig.starts_with("shape |>") {
        "step / modifier"
    } else {
        "built-in"
    }
}

fn ident_span_at(text: &str, offset: usize, allow_right_edge: bool) -> Option<(usize, usize)> {
    let b = text.as_bytes();
    let clamped = offset.min(b.len());
    let mut anchor = if clamped < b.len() && is_ident_byte(b[clamped]) {
        clamped
    } else if allow_right_edge && clamped > 0 && is_ident_byte(b[clamped - 1]) {
        clamped - 1
    } else {
        return None;
    };
    while anchor > 0 && is_ident_byte(b[anchor - 1]) {
        anchor -= 1;
    }
    let mut end = anchor;
    while end < b.len() && is_ident_byte(b[end]) {
        end += 1;
    }
    (end > anchor).then_some((anchor, end))
}

fn unit_suffix_span(word: &str, start: usize) -> Option<(usize, usize, &'static str, &'static str)> {
    let b = word.as_bytes();
    if b.is_empty() || !b[0].is_ascii_digit() {
        return None;
    }
    let split = b
        .iter()
        .position(|c| c.is_ascii_alphabetic() || *c == b'_')?;
    let suffix = &word[split..];
    let &(u, desc) = UNITS.iter().find(|&&(u, _)| u == suffix)?;
    Some((start + split, start + word.len(), u, desc))
}

fn split_number_prefix(tok: &str) -> Option<&str> {
    let b = tok.as_bytes();
    if b.is_empty() || !b[0].is_ascii_digit() {
        return None;
    }
    let split = b
        .iter()
        .position(|c| c.is_ascii_alphabetic() || *c == b'_')
        .unwrap_or(b.len());
    Some(&tok[split..])
}

fn string_span_at(text: &str, offset: usize) -> Option<(usize, usize)> {
    let (ls, le) = line_bounds(text, byte_to_utf16(text, offset).line as usize + 1);
    let line = &text[ls..le];
    let mut i = 0usize;
    let b = line.as_bytes();
    while i < b.len() {
        if b[i] == b'#' {
            return None;
        }
        if b[i] == b'"' {
            let s = i + 1;
            let mut e = s;
            while e < b.len() && b[e] != b'"' {
                e += 1;
            }
            let abs_s = ls + s;
            let abs_e = ls + e;
            if offset >= abs_s && offset <= abs_e {
                return Some((abs_s, abs_e));
            }
            i = (e + 1).min(b.len());
        } else {
            i += 1;
        }
    }
    None
}

fn completion_context(text: &str, offset: usize) -> (CompletionContext, &str) {
    let (ls, _) = line_bounds(text, byte_to_utf16(text, offset).line as usize + 1);
    let clamped = offset.min(text.len());
    let before = &text[ls..clamped];
    if before.contains('#') {
        return (CompletionContext::Comment, "");
    }
    let quote_count = before.bytes().filter(|&b| b == b'"').count();
    if quote_count % 2 == 1 {
        let last_quote = before.rfind('"').unwrap_or(0);
        let head = before[..last_quote].trim_end();
        if head.ends_with("texture(") || head.ends_with("texture_uv(") || head.ends_with("scan(") || head.ends_with("grain(") {
            return (CompletionContext::MaterialString, &before[last_quote + 1..]);
        }
        return (CompletionContext::String, "");
    }
    if let Some((s, e)) = ident_span_at(text, clamped, true) {
        let typed = &text[s..clamped.min(e)];
        if let Some(unit_prefix) = split_number_prefix(typed) {
            return (CompletionContext::Unit, unit_prefix);
        }
        let before_word = &text[..s];
        if before_word.trim_end().ends_with("|>") {
            return (CompletionContext::Pipe, typed);
        }
        return (CompletionContext::General, typed);
    }
    if text[..clamped].trim_end().ends_with("|>") {
        return (CompletionContext::Pipe, "");
    }
    (CompletionContext::General, "")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompletionContext {
    Comment,
    String,
    MaterialString,
    Unit,
    Pipe,
    General,
}

impl Document {
    pub fn new(version: i64, text: String) -> Self {
        let toks = tokenize(&text);
        let (symbols, has_parts_use) = index_symbols(&text, &toks);
        Self { version, text, symbols, has_parts_use }
    }

    pub fn completion(&self, pos: Position) -> Vec<CompletionItem> {
        let offset = utf16_to_byte(&self.text, pos.line, pos.character);
        let (ctx, raw_prefix) = completion_context(&self.text, offset);
        if matches!(ctx, CompletionContext::Comment | CompletionContext::String) {
            return Vec::new();
        }
        let prefix = raw_prefix.to_lowercase();
        let matches = |label: &str| prefix.is_empty() || label.to_lowercase().starts_with(&prefix);

        let mut items = Vec::new();
        let mut push_unique = |label: String, kind: u8, detail: Option<String>, doc: Option<String>, insert_text: Option<String>| {
            if !matches(&label) {
                return;
            }
            if items.iter().any(|it: &CompletionItem| it.label == label && it.kind == kind) {
                return;
            }
            items.push(CompletionItem {
                label,
                kind,
                detail,
                documentation: doc.map(|value| MarkupContent { kind: "markdown", value }),
                insert_text,
            });
        };

        if ctx == CompletionContext::MaterialString {
            for &mat in MATERIALS {
                push_unique(mat.to_string(), KIND_COLOR_MAT, Some("material / texture".into()), None, None);
            }
            return items;
        }
        if ctx == CompletionContext::Unit {
            for &(u, desc) in UNITS {
                push_unique(u.to_string(), KIND_UNIT, Some(desc.into()), None, None);
            }
            return items;
        }

        // In-scope user symbols first.
        for sym in &self.symbols {
            let in_scope = match sym.scope {
                None => true,
                Some((lo, hi)) => lo <= offset && offset <= hi,
            };
            if in_scope {
                push_unique(
                    sym.name.clone(),
                    sym.lsp_kind,
                    Some(sym.detail.clone()),
                    sym.doc.clone(),
                    None,
                );
            }
        }

        if ctx == CompletionContext::Pipe {
            for &(name, sig) in reze_script::diag::SIGNATURES {
                if sig.starts_with("shape |>") {
                    push_unique(
                        name.to_string(),
                        builtin_kind(name),
                        Some(sig.to_string()),
                        Some(format!("```rz\n{sig}\n```")),
                        None,
                    );
                }
            }
            return items;
        }

        for &(name, sig) in reze_script::diag::SIGNATURES {
            push_unique(
                name.to_string(),
                builtin_kind(name),
                Some(sig.to_string()),
                Some(format!("```rz\n{sig}\n```")),
                None,
            );
        }
        for &(kw, desc) in KEYWORDS {
            push_unique(
                kw.to_string(),
                KIND_KEYWORD,
                Some(if TOP_DECL_KEYWORDS.contains(&kw) { "statement keyword" } else { "keyword" }.into()),
                Some(desc.to_string()),
                None,
            );
        }
        for &(u, desc) in UNITS {
            push_unique(u.to_string(), KIND_UNIT, Some(desc.into()), None, None);
        }
        for &mat in MATERIALS {
            push_unique(mat.to_string(), KIND_COLOR_MAT, Some("material name".into()), None, None);
        }
        if self.has_parts_use {
            for doc in library_docs() {
                push_unique(
                    doc.name.clone(),
                    KIND_FUNCTION,
                    Some(doc.signature.clone()),
                    Some(format!("```rz\n{}\n```\n\n{}", doc.signature, doc.description)),
                    None,
                );
            }
        }
        items
    }

    pub fn hover(&self, pos: Position) -> Option<Hover> {
        let offset = utf16_to_byte(&self.text, pos.line, pos.character);

        if let Some((ss, se)) = string_span_at(&self.text, offset) {
            let inside = &self.text[ss..se];
            if MATERIALS.contains(&inside) {
                return Some(Hover {
                    contents: MarkupContent {
                        kind: "markdown",
                        value: format!("**`{inside}`** *(material / texture)*\n\nNamed REZE surface usable with `texture(\"{inside}\", ...)` or `grain(\"{inside}\", ...)`."),
                    },
                    range: Some(byte_range_to_lsp(&self.text, ss, se)),
                });
            }
        }

        let (ws, we) = ident_span_at(&self.text, offset, true)?;
        let word = &self.text[ws..we];
        let range = Some(byte_range_to_lsp(&self.text, ws, we));

        if let Some((us, ue, u, desc)) = unit_suffix_span(word, ws) {
            return Some(Hover {
                contents: MarkupContent {
                    kind: "markdown",
                    value: format!("**`{u}`** *(unit)*\n\n{desc}"),
                },
                range: Some(byte_range_to_lsp(&self.text, us, ue)),
            });
        }
        if let Some(sym) = resolve_symbol(&self.symbols, word, offset) {
            let mut value = format!("**{} `{}`**\n\n```rz\n{}\n```", sym.kind_label, sym.name, sym.detail);
            if let Some(doc) = &sym.doc {
                value.push_str(&format!("\n\n{doc}"));
            }
            return Some(Hover { contents: MarkupContent { kind: "markdown", value }, range });
        }
        if let Some(&(_, sig)) = reze_script::diag::SIGNATURES.iter().find(|&&(n, _)| n == word) {
            let cat = builtin_category(word, sig);
            return Some(Hover {
                contents: MarkupContent {
                    kind: "markdown",
                    value: format!("**`{word}`** *({cat})*\n\n```rz\n{sig}\n```"),
                },
                range,
            });
        }
        if let Some(doc) = library_docs().iter().find(|d| d.name == word) {
            let note = if self.has_parts_use { "" } else { "\n\n*Requires `use \"parts\"`.*" };
            return Some(Hover {
                contents: MarkupContent {
                    kind: "markdown",
                    value: format!("**`{word}`** *(built-in part)*\n\n```rz\n{}\n```\n\n{}{note}", doc.signature, doc.description),
                },
                range,
            });
        }
        if let Some(&(_, desc)) = KEYWORDS.iter().find(|&&(k, _)| k == word) {
            return Some(Hover {
                contents: MarkupContent {
                    kind: "markdown",
                    value: format!("**`{word}`** *(keyword)*\n\n{desc}"),
                },
                range,
            });
        }
        if let Some((ours, example)) = reze_script::foreign::here(word) {
            return Some(Hover {
                contents: MarkupContent {
                    kind: "markdown",
                    value: format!("`{word}` is spelled **`{ours}`** in REZE scripts.\n\n```rz\n{example}\n```"),
                },
                range,
            });
        }
        None
    }

    pub fn definition(&self, uri: &str, pos: Position) -> Option<Location> {
        let offset = utf16_to_byte(&self.text, pos.line, pos.character);
        let (ws, we) = ident_span_at(&self.text, offset, true)?;
        let word = &self.text[ws..we];
        let sym = resolve_symbol(&self.symbols, word, offset)?;
        Some(Location {
            uri: uri.to_string(),
            range: byte_range_to_lsp(&self.text, sym.name_start, sym.name_end),
        })
    }
}

#[derive(Default)]
pub struct DocStore {
    docs: HashMap<String, Document>,
}

impl DocStore {
    pub fn open(&mut self, uri: String, version: i64, text: String) -> Vec<LspDiagnostic> {
        let diags = check_document(&uri, &text);
        self.docs.insert(uri, Document::new(version, text));
        diags
    }

    pub fn change(&mut self, uri: &str, version: i64, text: String) -> Vec<LspDiagnostic> {
        let diags = check_document(uri, &text);
        self.docs.insert(uri.to_string(), Document::new(version, text));
        diags
    }

    pub fn close(&mut self, uri: &str) {
        self.docs.remove(uri);
    }

    pub fn get(&self, uri: &str) -> Option<&Document> {
        self.docs.get(uri)
    }
}
