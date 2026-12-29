//! Minimal clean-room XML/SVG parser, transform stack, and full SVG2 path `d` command parser.

use reze_types::{RezeError, RezeResult};

pub const MAX_SVG_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_DEPTH: usize = 64;
pub const MAX_ELEMENTS: usize = 10_000;
pub const MAX_COMMANDS: usize = 100_000;
pub const MAX_COORD_ABS: f64 = 1e9;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FillRule {
    #[default]
    NonZero,
    EvenOdd,
}

/// 2D affine matrix in SVG column convention: `x' = a*x + c*y + e`, `y' = b*x + d*y + f`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Affine2D {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

impl Default for Affine2D {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Affine2D {
    pub const IDENTITY: Self = Self { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };

    #[inline]
    pub fn apply(self, p: [f64; 2]) -> [f64; 2] {
        [
            self.a * p[0] + self.c * p[1] + self.e,
            self.b * p[0] + self.d * p[1] + self.f,
        ]
    }

    #[inline]
    pub fn mul(self, rhs: Self) -> Self {
        Self {
            a: self.a * rhs.a + self.c * rhs.b,
            b: self.b * rhs.a + self.d * rhs.b,
            c: self.a * rhs.c + self.c * rhs.d,
            d: self.b * rhs.c + self.d * rhs.d,
            e: self.a * rhs.e + self.c * rhs.f + self.e,
            f: self.b * rhs.e + self.d * rhs.f + self.f,
        }
    }

    #[inline]
    pub fn max_scale(self) -> f64 {
        self.a.hypot(self.b).max(self.c.hypot(self.d))
    }

    pub fn is_finite(self) -> bool {
        [self.a, self.b, self.c, self.d, self.e, self.f]
            .into_iter()
            .all(|v| v.is_finite() && v.abs() <= MAX_COORD_ABS)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathCmd {
    MoveTo([f64; 2]),
    LineTo([f64; 2]),
    CubicTo([f64; 2], [f64; 2], [f64; 2]),
    QuadTo([f64; 2], [f64; 2]),
    ArcTo {
        rx: f64,
        ry: f64,
        x_axis_rot_deg: f64,
        large_arc: bool,
        sweep: bool,
        to: [f64; 2],
    },
    Close,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SvgShape {
    pub cmds: Vec<PathCmd>,
    pub transform: Affine2D,
    pub fill_rule: FillRule,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SvgDoc {
    pub shapes: Vec<SvgShape>,
    pub view_box: Option<[f64; 4]>,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub fill_rule: FillRule,
}

/// Parse either an XML `<svg ...>` document or a raw path `d="..."` command string.
pub fn parse_svg_or_path(input: &str) -> RezeResult<SvgDoc> {
    if input.len() > MAX_SVG_BYTES {
        return Err(RezeError::invalid(format!(
            "svg: input exceeds max size ({MAX_SVG_BYTES} bytes)"
        )));
    }
    let trimmed = input.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Err(RezeError::parse("svg: empty input"));
    }
    if trimmed.starts_with('<') {
        parse_svg(trimmed)
    } else {
        let cmds = parse_path_data(trimmed)?;
        Ok(SvgDoc {
            shapes: vec![SvgShape {
                cmds,
                transform: Affine2D::IDENTITY,
                fill_rule: FillRule::NonZero,
            }],
            ..SvgDoc::default()
        })
    }
}

#[derive(Clone, Copy)]
struct StackFrame {
    transform: Affine2D,
    fill_rule: FillRule,
    ignored: bool,
    /// `fill="none"`: a stroke-only shape, which has no area to extrude.
    unfilled: bool,
}

/// Parse a minimal XML SVG document with nested `<g transform>` stacks and strict safety guards.
pub fn parse_svg(xml: &str) -> RezeResult<SvgDoc> {
    if xml.len() > MAX_SVG_BYTES {
        return Err(RezeError::invalid(format!(
            "svg: input exceeds max size ({MAX_SVG_BYTES} bytes)"
        )));
    }
    let xml = xml.trim_start_matches('\u{feff}');
    let mut doc = SvgDoc::default();
    let mut stack: Vec<StackFrame> = Vec::new();
    let mut tag_names: Vec<String> = Vec::new();
    let mut cmd_count = 0usize;
    let mut elem_count = 0usize;
    let mut saw_root = false;

    let bytes = xml.as_bytes();
    let mut pos = 0usize;

    while pos < bytes.len() {
        while pos < bytes.len() && bytes[pos] != b'<' {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let rest = &xml[pos..];
        if rest.starts_with("<!--") {
            let end = rest.find("-->").ok_or_else(|| RezeError::parse("svg: unclosed comment"))?;
            pos += end + 3;
            continue;
        }
        if rest.starts_with("<?") {
            let end = rest.find("?>").ok_or_else(|| RezeError::parse("svg: unclosed processing instruction"))?;
            pos += end + 2;
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            let end = rest.find("]]>").ok_or_else(|| RezeError::parse("svg: unclosed CDATA"))?;
            pos += end + 3;
            continue;
        }
        if rest.starts_with("<!") {
            let end = skip_decl(rest)?;
            let decl = &rest[..end];
            if decl.to_ascii_uppercase().contains("<!ENTITY") {
                return Err(RezeError::parse("svg: XML entities/DTD expansions are disallowed"));
            }
            pos += end;
            continue;
        }
        if rest.starts_with("</") {
            let end = rest.find('>').ok_or_else(|| RezeError::parse("svg: unclosed closing tag"))?;
            let close_name = strip_ns(rest[2..end].trim());
            let Some(open_name) = tag_names.pop() else {
                return Err(RezeError::parse(format!("svg: unexpected closing tag </{close_name}>")));
            };
            if open_name != close_name {
                return Err(RezeError::parse(format!(
                    "svg: mismatched closing tag </{close_name}> for <{open_name}>"
                )));
            }
            stack.pop();
            pos += end + 1;
            continue;
        }

        // Start or self-closing tag
        let (tag_raw, attrs, self_close, consumed) = parse_open_tag(rest)?;
        pos += consumed;
        let tag = strip_ns(&tag_raw);

        elem_count += 1;
        if elem_count > MAX_ELEMENTS {
            return Err(RezeError::invalid(format!(
                "svg: element count exceeds limit ({MAX_ELEMENTS})"
            )));
        }

        let parent = stack.last().copied().unwrap_or(StackFrame {
            transform: Affine2D::IDENTITY,
            fill_rule: FillRule::NonZero,
            ignored: false,
            unfilled: false,
        });

        let mut local_tf = Affine2D::IDENTITY;
        if let Some(tf_str) = get_attr(&attrs, "transform") {
            local_tf = parse_transform(&tf_str)?;
        }
        let transform = parent.transform.mul(local_tf);
        if !transform.is_finite() {
            return Err(RezeError::invalid("svg: non-finite or oversized transform"));
        }

        let mut fill_rule = parent.fill_rule;
        if let Some(fr) = get_attr(&attrs, "fill-rule") {
            fill_rule = parse_fill_rule(&fr)?;
        }
        if let Some(style) = get_attr(&attrs, "style") {
            if let Some(fr) = style_prop(&style, "fill-rule") {
                fill_rule = parse_fill_rule(fr)?;
            }
        }

        let fill = get_attr(&attrs, "style")
            .and_then(|s| style_prop(&s, "fill").map(str::to_string))
            .or_else(|| get_attr(&attrs, "fill"));
        let unfilled = fill.map_or(parent.unfilled, |f| f.trim() == "none");

        let ignored = parent.ignored
            || matches!(
                tag,
                "defs" | "clipPath" | "mask" | "pattern" | "linearGradient" | "radialGradient"
                    | "style" | "title" | "desc" | "metadata" | "symbol" | "filter" | "marker"
            );

        if tag == "svg" {
            saw_root = true;
            if stack.is_empty() {
                doc.fill_rule = fill_rule;
                if let Some(vb) = get_attr(&attrs, "viewBox") {
                    let nums = parse_number_list(&vb)?;
                    if nums.len() != 4 || nums[2] <= 0.0 || nums[3] <= 0.0 {
                        return Err(RezeError::parse("svg: invalid viewBox"));
                    }
                    doc.view_box = Some([nums[0], nums[1], nums[2], nums[3]]);
                }
                if let Some(w) = get_attr(&attrs, "width") {
                    if let Ok(val) = parse_length(&w) {
                        if val > 0.0 {
                            doc.width = Some(val);
                        }
                    }
                }
                if let Some(h) = get_attr(&attrs, "height") {
                    if let Ok(val) = parse_length(&h) {
                        if val > 0.0 {
                            doc.height = Some(val);
                        }
                    }
                }
            }
        } else if !ignored && !unfilled {
            let cmds = match tag {
                "path" => match get_attr(&attrs, "d") {
                    Some(d) if !d.trim().is_empty() => Some(parse_path_data(&d)?),
                    _ => None,
                },
                "rect" => Some(parse_rect(&attrs)?),
                "circle" => Some(parse_circle(&attrs)?),
                "ellipse" => Some(parse_ellipse(&attrs)?),
                "polygon" => Some(parse_poly(&attrs, true)?),
                "polyline" => Some(parse_poly(&attrs, false)?),
                _ => None,
            };
            if let Some(cmds) = cmds {
                cmd_count += cmds.len();
                if cmd_count > MAX_COMMANDS {
                    return Err(RezeError::invalid(format!(
                        "svg: total path command count exceeds limit ({MAX_COMMANDS})"
                    )));
                }
                if !cmds.is_empty() {
                    doc.shapes.push(SvgShape { cmds, transform, fill_rule });
                }
            }
        }

        if !self_close {
            if stack.len() >= MAX_DEPTH {
                return Err(RezeError::invalid(format!(
                    "svg: nesting depth exceeds limit ({MAX_DEPTH})"
                )));
            }
            tag_names.push(tag.to_string());
            stack.push(StackFrame { transform, fill_rule, ignored, unfilled });
        }
    }

    if !tag_names.is_empty() {
        return Err(RezeError::parse(format!(
            "svg: unclosed element <{}>",
            tag_names[tag_names.len() - 1]
        )));
    }
    if !saw_root {
        return Err(RezeError::parse("svg: missing <svg> root element"));
    }
    Ok(doc)
}

fn skip_decl(rest: &str) -> RezeResult<usize> {
    let bytes = rest.as_bytes();
    let mut depth = 0usize;
    let mut i = 1usize;
    while i < bytes.len() {
        match bytes[i] {
            b'<' => depth += 1,
            b'>' => {
                if depth == 0 {
                    return Ok(i + 1);
                }
                depth -= 1;
            }
            _ => {}
        }
        i += 1;
    }
    Err(RezeError::parse("svg: unclosed <! declaration"))
}

fn strip_ns(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

fn get_attr(attrs: &[(String, String)], key: &str) -> Option<String> {
    attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

fn style_prop<'a>(style: &'a str, key: &str) -> Option<&'a str> {
    for decl in style.split(';') {
        if let Some((k, v)) = decl.split_once(':') {
            if k.trim().eq_ignore_ascii_case(key) {
                return Some(v.trim());
            }
        }
    }
    None
}

fn parse_fill_rule(raw: &str) -> RezeResult<FillRule> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "evenodd" => Ok(FillRule::EvenOdd),
        "nonzero" | "inherit" => Ok(FillRule::NonZero),
        other => Err(RezeError::parse(format!("svg: unknown fill-rule \"{other}\""))),
    }
}

fn parse_open_tag(rest: &str) -> RezeResult<(String, Vec<(String, String)>, bool, usize)> {
    let bytes = rest.as_bytes();
    let mut i = 1usize;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let name_start = i;
    while i < bytes.len()
        && !bytes[i].is_ascii_whitespace()
        && bytes[i] != b'>'
        && bytes[i] != b'/'
    {
        i += 1;
    }
    let name = rest[name_start..i].to_string();
    if name.is_empty() || !name.bytes().next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
    {
        return Err(RezeError::parse("svg: malformed element tag name"));
    }

    let mut attrs = Vec::new();
    let mut self_close = false;
    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            return Err(RezeError::parse(format!("svg: unclosed tag <{name}>")));
        }
        if bytes[i] == b'>' {
            i += 1;
            break;
        }
        if bytes[i] == b'/' {
            if i + 1 >= bytes.len() || bytes[i + 1] != b'>' {
                return Err(RezeError::parse(format!("svg: malformed self-closing tag <{name}>")));
            }
            self_close = true;
            i += 2;
            break;
        }
        let k_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let key = rest[k_start..i].to_string();
        if key.is_empty() {
            return Err(RezeError::parse(format!("svg: malformed attribute in <{name}>")));
        }
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            return Err(RezeError::parse(format!(
                "svg: attribute '{key}' missing '=' in <{name}>"
            )));
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || (bytes[i] != b'"' && bytes[i] != b'\'') {
            return Err(RezeError::parse(format!(
                "svg: attribute '{key}' missing quoted value in <{name}>"
            )));
        }
        let quote = bytes[i];
        i += 1;
        let v_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        if i >= bytes.len() {
            return Err(RezeError::parse(format!(
                "svg: unclosed attribute '{key}' in <{name}>"
            )));
        }
        let val = decode_xml_entities(&rest[v_start..i])?;
        i += 1;
        attrs.push((key, val));
    }
    Ok((name, attrs, self_close, i))
}

fn decode_xml_entities(s: &str) -> RezeResult<String> {
    if !s.contains('&') {
        return Ok(s.to_string());
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let semi = after
            .find(';')
            .ok_or_else(|| RezeError::parse("svg: unterminated XML entity"))?;
        let ent = &after[..semi];
        match ent {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                let code = u32::from_str_radix(&ent[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
                    .ok_or_else(|| RezeError::parse(format!("svg: bad hex entity &{ent};")))?;
                out.push(code);
            }
            _ if ent.starts_with('#') => {
                let code = ent[1..]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .ok_or_else(|| RezeError::parse(format!("svg: bad numeric entity &{ent};")))?;
                out.push(code);
            }
            _ => return Err(RezeError::parse(format!("svg: unknown XML entity &{ent};"))),
        }
        rest = &after[semi + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn check_finite(v: f64, ctx: &str) -> RezeResult<f64> {
    if !v.is_finite() || v.abs() > MAX_COORD_ABS {
        return Err(RezeError::invalid(format!("svg: invalid coordinate/value in {ctx}")));
    }
    Ok(v)
}

fn parse_length(raw: &str) -> RezeResult<f64> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(RezeError::parse("svg: empty length"));
    }
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '+' | '-' | 'e' | 'E')))
        .unwrap_or(s.len());
    let num: f64 = s[..split]
        .parse()
        .map_err(|_| RezeError::parse(format!("svg: invalid number \"{s}\"")))?;
    let unit = s[split..].trim();
    let scale = match unit {
        "" | "px" => 1.0,
        "pt" => 96.0 / 72.0,
        "pc" => 16.0,
        "in" => 96.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        "m" => 96.0 / 0.0254,
        _ => return Err(RezeError::parse(format!("svg: unsupported length unit \"{unit}\""))),
    };
    check_finite(num * scale, "length")
}

fn attr_len(attrs: &[(String, String)], key: &str, default: f64) -> RezeResult<f64> {
    match get_attr(attrs, key) {
        Some(v) => parse_length(&v),
        None => Ok(default),
    }
}

fn parse_rect(attrs: &[(String, String)]) -> RezeResult<Vec<PathCmd>> {
    let x = attr_len(attrs, "x", 0.0)?;
    let y = attr_len(attrs, "y", 0.0)?;
    let w = attr_len(attrs, "width", 0.0)?;
    let h = attr_len(attrs, "height", 0.0)?;
    if w < 0.0 || h < 0.0 {
        return Err(RezeError::invalid("svg: <rect> width/height must be >= 0"));
    }
    if w == 0.0 || h == 0.0 {
        return Ok(Vec::new());
    }
    let rx_raw = get_attr(attrs, "rx");
    let ry_raw = get_attr(attrs, "ry");
    let mut rx = match (&rx_raw, &ry_raw) {
        (Some(a), _) => parse_length(a)?,
        (None, Some(b)) => parse_length(b)?,
        (None, None) => 0.0,
    };
    let mut ry = match (&rx_raw, &ry_raw) {
        (_, Some(b)) => parse_length(b)?,
        (Some(a), None) => parse_length(a)?,
        (None, None) => 0.0,
    };
    if rx < 0.0 || ry < 0.0 {
        return Err(RezeError::invalid("svg: <rect> rx/ry must be >= 0"));
    }
    rx = rx.min(w * 0.5);
    ry = ry.min(h * 0.5);
    if rx <= 1e-12 || ry <= 1e-12 {
        return Ok(vec![
            PathCmd::MoveTo([x, y]),
            PathCmd::LineTo([x + w, y]),
            PathCmd::LineTo([x + w, y + h]),
            PathCmd::LineTo([x, y + h]),
            PathCmd::Close,
        ]);
    }
    let arc = |to: [f64; 2]| PathCmd::ArcTo {
        rx,
        ry,
        x_axis_rot_deg: 0.0,
        large_arc: false,
        sweep: true,
        to,
    };
    Ok(vec![
        PathCmd::MoveTo([x + rx, y]),
        PathCmd::LineTo([x + w - rx, y]),
        arc([x + w, y + ry]),
        PathCmd::LineTo([x + w, y + h - ry]),
        arc([x + w - rx, y + h]),
        PathCmd::LineTo([x + rx, y + h]),
        arc([x, y + h - ry]),
        PathCmd::LineTo([x, y + ry]),
        arc([x + rx, y]),
        PathCmd::Close,
    ])
}

fn parse_circle(attrs: &[(String, String)]) -> RezeResult<Vec<PathCmd>> {
    let cx = attr_len(attrs, "cx", 0.0)?;
    let cy = attr_len(attrs, "cy", 0.0)?;
    let r = attr_len(attrs, "r", 0.0)?;
    if r < 0.0 {
        return Err(RezeError::invalid("svg: <circle> r must be >= 0"));
    }
    if r == 0.0 {
        return Ok(Vec::new());
    }
    ellipse_cmds(cx, cy, r, r)
}

fn parse_ellipse(attrs: &[(String, String)]) -> RezeResult<Vec<PathCmd>> {
    let cx = attr_len(attrs, "cx", 0.0)?;
    let cy = attr_len(attrs, "cy", 0.0)?;
    let rx = attr_len(attrs, "rx", 0.0)?;
    let ry = attr_len(attrs, "ry", 0.0)?;
    if rx < 0.0 || ry < 0.0 {
        return Err(RezeError::invalid("svg: <ellipse> rx/ry must be >= 0"));
    }
    if rx == 0.0 || ry == 0.0 {
        return Ok(Vec::new());
    }
    ellipse_cmds(cx, cy, rx, ry)
}

fn ellipse_cmds(cx: f64, cy: f64, rx: f64, ry: f64) -> RezeResult<Vec<PathCmd>> {
    check_finite(cx + rx, "ellipse")?;
    check_finite(cy + ry, "ellipse")?;
    let arc = |to: [f64; 2]| PathCmd::ArcTo {
        rx,
        ry,
        x_axis_rot_deg: 0.0,
        large_arc: false,
        sweep: true,
        to,
    };
    Ok(vec![
        PathCmd::MoveTo([cx + rx, cy]),
        arc([cx, cy + ry]),
        arc([cx - rx, cy]),
        arc([cx, cy - ry]),
        arc([cx + rx, cy]),
        PathCmd::Close,
    ])
}

fn parse_poly(attrs: &[(String, String)], closed: bool) -> RezeResult<Vec<PathCmd>> {
    let Some(pts_str) = get_attr(attrs, "points") else {
        return Ok(Vec::new());
    };
    let nums = parse_number_list(&pts_str)?;
    if nums.len() < 4 || nums.len() % 2 != 0 {
        return Err(RezeError::parse("svg: polygon/polyline points must contain an even list of >= 4 numbers"));
    }
    let mut cmds = Vec::with_capacity(nums.len() / 2 + 1);
    cmds.push(PathCmd::MoveTo([nums[0], nums[1]]));
    for pair in nums[2..].chunks_exact(2) {
        cmds.push(PathCmd::LineTo([pair[0], pair[1]]));
    }
    if closed {
        cmds.push(PathCmd::Close);
    }
    Ok(cmds)
}

/// Cursor that parses SVG number lists and compact path-data numbers (`10-5`, `.5.5`, flags `0`/`1`).
struct NumCursor<'a> {
    bytes: &'a [u8],
    src: &'a str,
    i: usize,
}

impl<'a> NumCursor<'a> {
    fn new(src: &'a str) -> Self {
        Self { bytes: src.as_bytes(), src, i: 0 }
    }

    fn skip_sep(&mut self) {
        while self.i < self.bytes.len()
            && matches!(self.bytes[self.i], b' ' | b'\t' | b'\r' | b'\n' | b',')
        {
            self.i += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_sep();
        self.bytes.get(self.i).copied()
    }

    fn is_num_start(&self) -> bool {
        let mut j = self.i;
        while j < self.bytes.len()
            && matches!(self.bytes[j], b' ' | b'\t' | b'\r' | b'\n' | b',')
        {
            j += 1;
        }
        matches!(self.bytes.get(j), Some(b'0'..=b'9' | b'+' | b'-' | b'.'))
    }

    fn next_num(&mut self) -> RezeResult<f64> {
        self.skip_sep();
        let start = self.i;
        if self.i < self.bytes.len() && matches!(self.bytes[self.i], b'+' | b'-') {
            self.i += 1;
        }
        let mut saw_digit = false;
        while self.i < self.bytes.len() && self.bytes[self.i].is_ascii_digit() {
            saw_digit = true;
            self.i += 1;
        }
        if self.i < self.bytes.len() && self.bytes[self.i] == b'.' {
            self.i += 1;
            while self.i < self.bytes.len() && self.bytes[self.i].is_ascii_digit() {
                saw_digit = true;
                self.i += 1;
            }
        }
        if !saw_digit {
            return Err(RezeError::parse(format!(
                "svg: expected number at byte {start}"
            )));
        }
        if self.i < self.bytes.len() && matches!(self.bytes[self.i], b'e' | b'E') {
            let exp_start = self.i;
            self.i += 1;
            if self.i < self.bytes.len() && matches!(self.bytes[self.i], b'+' | b'-') {
                self.i += 1;
            }
            let mut exp_digits = false;
            while self.i < self.bytes.len() && self.bytes[self.i].is_ascii_digit() {
                exp_digits = true;
                self.i += 1;
            }
            if !exp_digits {
                self.i = exp_start;
            }
        }
        let slice = &self.src[start..self.i];
        let val: f64 = slice
            .parse()
            .map_err(|_| RezeError::parse(format!("svg: invalid number \"{slice}\"")))?;
        check_finite(val, slice)
    }

    fn next_flag(&mut self) -> RezeResult<bool> {
        self.skip_sep();
        match self.bytes.get(self.i) {
            Some(b'0') => {
                self.i += 1;
                Ok(false)
            }
            Some(b'1') => {
                self.i += 1;
                Ok(true)
            }
            _ => Err(RezeError::parse(format!(
                "svg: expected arc flag 0 or 1 at byte {}",
                self.i
            ))),
        }
    }
}

fn parse_number_list(s: &str) -> RezeResult<Vec<f64>> {
    let mut cur = NumCursor::new(s);
    let mut out = Vec::new();
    while cur.peek().is_some() {
        out.push(cur.next_num()?);
    }
    Ok(out)
}

/// Parse an SVG `transform` attribute (`matrix`, `translate`, `scale`, `rotate`, `skewX`, `skewY`).
pub fn parse_transform(raw: &str) -> RezeResult<Affine2D> {
    let mut acc = Affine2D::IDENTITY;
    let mut rest = raw.trim();
    while !rest.is_empty() {
        let open = rest
            .find('(')
            .ok_or_else(|| RezeError::parse(format!("svg: malformed transform \"{rest}\"")))?;
        let close = rest[open + 1..]
            .find(')')
            .ok_or_else(|| RezeError::parse("svg: unclosed transform '('"))?;
        let op = rest[..open].trim();
        let args = parse_number_list(&rest[open + 1..open + 1 + close])?;
        let mat = match op {
            "matrix" if args.len() == 6 => Affine2D {
                a: args[0],
                b: args[1],
                c: args[2],
                d: args[3],
                e: args[4],
                f: args[5],
            },
            "translate" if args.len() == 1 || args.len() == 2 => Affine2D {
                e: args[0],
                f: args.get(1).copied().unwrap_or(0.0),
                ..Affine2D::IDENTITY
            },
            "scale" if args.len() == 1 || args.len() == 2 => Affine2D {
                a: args[0],
                d: args.get(1).copied().unwrap_or(args[0]),
                ..Affine2D::IDENTITY
            },
            "rotate" if args.len() == 1 || args.len() == 3 => {
                let rad = args[0].to_radians();
                let (s, c) = rad.sin_cos();
                let r = Affine2D { a: c, b: s, c: -s, d: c, e: 0.0, f: 0.0 };
                if args.len() == 3 {
                    let t1 = Affine2D { e: args[1], f: args[2], ..Affine2D::IDENTITY };
                    let t2 = Affine2D { e: -args[1], f: -args[2], ..Affine2D::IDENTITY };
                    t1.mul(r).mul(t2)
                } else {
                    r
                }
            }
            "skewX" if args.len() == 1 => {
                let t = args[0].to_radians().tan();
                check_finite(t, "skewX")?;
                Affine2D { c: t, ..Affine2D::IDENTITY }
            }
            "skewY" if args.len() == 1 => {
                let t = args[0].to_radians().tan();
                check_finite(t, "skewY")?;
                Affine2D { b: t, ..Affine2D::IDENTITY }
            }
            _ => {
                return Err(RezeError::parse(format!(
                    "svg: unsupported transform \"{op}\" with {} args",
                    args.len()
                )));
            }
        };
        if !mat.is_finite() {
            return Err(RezeError::invalid("svg: non-finite transform matrix"));
        }
        acc = acc.mul(mat);
        rest = rest[open + 1 + close + 1..].trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
    }
    Ok(acc)
}

/// Parse SVG2 path `d` commands: `M/m L/l H/h V/v C/c S/s Q/q T/t A/a Z/z`.
pub fn parse_path_data(d: &str) -> RezeResult<Vec<PathCmd>> {
    let mut cur = NumCursor::new(d);
    let mut cmds = Vec::new();
    let mut curr = [0.0f64, 0.0];
    let mut sub_start = [0.0f64, 0.0];
    let mut last_cubic_ctrl: Option<[f64; 2]> = None;
    let mut last_quad_ctrl: Option<[f64; 2]> = None;
    let mut cmd_ch: Option<u8> = None;

    while let Some(b) = cur.peek() {
        let ch = if b.is_ascii_alphabetic() {
            cur.i += 1;
            cmd_ch = Some(b);
            b
        } else {
            let Some(prev) = cmd_ch else {
                return Err(RezeError::parse(format!(
                    "svg: path data must start with a command letter, found '{}'",
                    b as char
                )));
            };
            prev
        };

        if cmds.len() >= MAX_COMMANDS {
            return Err(RezeError::invalid(format!(
                "svg: path command count exceeds limit ({MAX_COMMANDS})"
            )));
        }

        let rel = ch.is_ascii_lowercase();
        let abs_pt = |x: f64, y: f64, c: [f64; 2]| {
            if rel { [c[0] + x, c[1] + y] } else { [x, y] }
        };

        match ch.to_ascii_uppercase() {
            b'M' => {
                let x = cur.next_num()?;
                let y = cur.next_num()?;
                let p = abs_pt(x, y, curr);
                cmds.push(PathCmd::MoveTo(p));
                curr = p;
                sub_start = p;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
                cmd_ch = Some(if rel { b'l' } else { b'L' });
            }
            b'L' => {
                let x = cur.next_num()?;
                let y = cur.next_num()?;
                let p = abs_pt(x, y, curr);
                cmds.push(PathCmd::LineTo(p));
                curr = p;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
            }
            b'H' => {
                let x = cur.next_num()?;
                let p = [if rel { curr[0] + x } else { x }, curr[1]];
                cmds.push(PathCmd::LineTo(p));
                curr = p;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
            }
            b'V' => {
                let y = cur.next_num()?;
                let p = [curr[0], if rel { curr[1] + y } else { y }];
                cmds.push(PathCmd::LineTo(p));
                curr = p;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
            }
            b'C' => {
                let c1 = abs_pt(cur.next_num()?, cur.next_num()?, curr);
                let c2 = abs_pt(cur.next_num()?, cur.next_num()?, curr);
                let to = abs_pt(cur.next_num()?, cur.next_num()?, curr);
                cmds.push(PathCmd::CubicTo(c1, c2, to));
                curr = to;
                last_cubic_ctrl = Some(c2);
                last_quad_ctrl = None;
            }
            b'S' => {
                let c1 = last_cubic_ctrl
                    .map(|p| [2.0 * curr[0] - p[0], 2.0 * curr[1] - p[1]])
                    .unwrap_or(curr);
                let c2 = abs_pt(cur.next_num()?, cur.next_num()?, curr);
                let to = abs_pt(cur.next_num()?, cur.next_num()?, curr);
                cmds.push(PathCmd::CubicTo(c1, c2, to));
                curr = to;
                last_cubic_ctrl = Some(c2);
                last_quad_ctrl = None;
            }
            b'Q' => {
                let c = abs_pt(cur.next_num()?, cur.next_num()?, curr);
                let to = abs_pt(cur.next_num()?, cur.next_num()?, curr);
                cmds.push(PathCmd::QuadTo(c, to));
                curr = to;
                last_quad_ctrl = Some(c);
                last_cubic_ctrl = None;
            }
            b'T' => {
                let c = last_quad_ctrl
                    .map(|p| [2.0 * curr[0] - p[0], 2.0 * curr[1] - p[1]])
                    .unwrap_or(curr);
                let to = abs_pt(cur.next_num()?, cur.next_num()?, curr);
                cmds.push(PathCmd::QuadTo(c, to));
                curr = to;
                last_quad_ctrl = Some(c);
                last_cubic_ctrl = None;
            }
            b'A' => {
                let rx = cur.next_num()?;
                let ry = cur.next_num()?;
                let x_axis_rot_deg = cur.next_num()?;
                let large_arc = cur.next_flag()?;
                let sweep = cur.next_flag()?;
                let to = abs_pt(cur.next_num()?, cur.next_num()?, curr);
                cmds.push(PathCmd::ArcTo { rx, ry, x_axis_rot_deg, large_arc, sweep, to });
                curr = to;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
            }
            b'Z' => {
                cmds.push(PathCmd::Close);
                curr = sub_start;
                last_cubic_ctrl = None;
                last_quad_ctrl = None;
                cmd_ch = None;
                if cur.is_num_start() {
                    return Err(RezeError::parse("svg: unexpected number after Z command"));
                }
            }
            other => {
                return Err(RezeError::parse(format!(
                    "svg: unsupported path command '{}'",
                    other as char
                )));
            }
        }
    }

    Ok(cmds)
}
