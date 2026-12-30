//! `reze vary`: AI-first variation sheets — one `.rz` script, Cartesian parameter grid,
//! parallel build + check + render, labeled contact-sheet PNG + `variants.json` manifest,
//! and `--pick <ID> --save-as <out.rz>` materialization.

use rayon::prelude::*;
use reze_render::{render_shots, Shot};
use reze_scene::SceneStore;
use reze_view::tiles::{tiles, Tile};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub const MAX_VARIANTS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamAxis {
    pub name: String,
    pub values: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VariantSpec {
    pub id: String,
    pub row: usize,
    pub col: usize,
    pub params: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VariantExpect {
    pub of: usize,
    pub failed: usize,
    pub text: String,
}

/// Shared by the sheet, the CLI summary and each row of variants.json.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VariantChecks {
    pub check_clean: bool,
    pub check_errors: usize,
    pub check_warnings: usize,
    // Older manifests can still be picked, but contain no brief verdict.
    #[serde(default)]
    pub not_checked: Vec<String>,
    #[serde(default)]
    pub brief: Option<String>,
    #[serde(default)]
    pub expect: Option<VariantExpect>,
}

impl VariantChecks {
    fn new(check: reze_check::Report, expect: Option<reze_mcp::expect::Report>) -> Self {
        let errors = check.errors();
        Self {
            check_clean: errors == 0 && check.skipped.is_empty() && !expect.as_ref().is_some_and(|e| e.failed > 0),
            check_errors: errors,
            check_warnings: check.findings.len().saturating_sub(errors),
            not_checked: check.skipped,
            brief: Some(reze_mcp::expect::verdict(expect.as_ref())),
            expect: expect.map(|e| VariantExpect { of: e.total, failed: e.failed, text: e.text }),
        }
    }

    fn label(&self) -> &'static str {
        if self.expect.as_ref().is_some_and(|e| e.failed > 0) {
            "brief failed"
        } else if self.check_errors > 0 {
            "check-err"
        } else if !self.not_checked.is_empty() {
            "incomplete"
        } else if self.check_warnings > 0 {
            "warnings"
        } else if self.expect.is_none() {
            "geometry only"
        } else {
            "clean"
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VariantRecord {
    pub id: String,
    pub row: usize,
    pub col: usize,
    pub params: Vec<(String, String)>,
    pub glb: String,
    pub triangles: usize,
    pub bounds_m: [f64; 3],
    pub glb_bytes: usize,
    #[serde(flatten)]
    pub checks: VariantChecks,
    /// What the check found, errors first.
    #[serde(default)]
    pub problems: Vec<String>,
    /// Why there is no model of it; its place in the sheet stays empty.
    #[serde(default)]
    pub failed: Option<String>,
    pub build_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VariationManifest {
    pub script: String,
    pub rows: usize,
    pub cols: usize,
    pub contact_sheet: String,
    /// SHA-256 of the encoded PNG. Older sheets can still be picked without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact_sheet_sha256: Option<String>,
    pub variants: Vec<VariantRecord>,
}

pub fn cmd_vary(args: &[String]) -> i32 {
    match run_vary(args) {
        Ok(summary) => {
            println!("{summary}");
            0
        }
        Err(e) => {
            eprintln!("vary: {e}");
            1
        }
    }
}

fn is_forbidden_number_token(v: &str) -> bool {
    let low = v.trim().to_ascii_lowercase();
    matches!(low.as_str(), "nan" | "+nan" | "-nan" | "inf" | "+inf" | "-inf" | "infinity" | "-infinity")
}

/// Parse one `--set param=v1,v2,v3` specification with strict guards.
pub fn parse_axis(raw: &str) -> Result<ParamAxis, String> {
    let (name, vals_raw) = raw
        .split_once('=')
        .ok_or_else(|| format!("--set needs name=v1,v2,... (got '{raw}')"))?;
    let name = name.trim();
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        || name.chars().next().is_some_and(|c| c.is_ascii_digit())
    {
        return Err(format!("invalid parameter name '{name}'"));
    }
    let values: Vec<String> = vals_raw
        .split(',')
        .map(|s| s.trim().to_string())
        .collect();
    if values.is_empty() || values.iter().any(|v| v.is_empty()) {
        return Err(format!("parameter '{name}' has an empty value in '{raw}'"));
    }
    for v in &values {
        if is_forbidden_number_token(v) {
            return Err(format!("parameter '{name}' refuses non-finite value '{v}'"));
        }
    }
    Ok(ParamAxis {
        name: name.to_string(),
        values,
    })
}

/// Expand parameter axes into a deterministic Cartesian grid capped at `MAX_VARIANTS` (`<= 16`).
pub fn expand_grid(axes: &[ParamAxis]) -> Result<(usize, usize, Vec<VariantSpec>), String> {
    if axes.is_empty() {
        return Err("provide at least one --set name=v1,v2,...".into());
    }
    let mut seen = HashSet::new();
    let mut total: usize = 1;
    for a in axes {
        if !seen.insert(a.name.as_str()) {
            return Err(format!("duplicate --set parameter '{}'", a.name));
        }
        total = total
            .checked_mul(a.values.len())
            .ok_or_else(|| "variation grid overflow".to_string())?;
        if total > MAX_VARIANTS {
            return Err(format!(
                "variation grid has {total} variants, exceeding the cap of {MAX_VARIANTS}"
            ));
        }
    }

    let mut combos: Vec<Vec<(String, String)>> = vec![Vec::new()];
    for axis in axes {
        let mut next = Vec::with_capacity(combos.len() * axis.values.len());
        for prefix in &combos {
            for val in &axis.values {
                let mut item = prefix.clone();
                item.push((axis.name.clone(), val.clone()));
                next.push(item);
            }
        }
        combos = next;
    }

    // a single value only sets something; it is no direction of the sheet
    let sides: Vec<usize> = axes.iter().map(|a| a.values.len()).filter(|n| *n > 1).collect();
    let (rows, cols) = if let [rows, cols] = sides[..] {
        (rows, cols)
    } else if sides.len() == 1 && combos.len() <= 4 {
        // a few values of one thing: side by side
        (1, combos.len())
    } else {
        let c = (combos.len() as f64).sqrt().ceil() as usize;
        let r = combos.len().div_ceil(c.max(1));
        (r, c.max(1))
    };

    let specs = combos
        .into_iter()
        .enumerate()
        .map(|(idx, params)| {
            let row = idx / cols;
            let col = idx % cols;
            let row_ch = (b'A' + (row as u8).min(25)) as char;
            let id = format!("{row_ch}{}", col + 1);
            VariantSpec { id, row, col, params }
        })
        .collect();

    Ok((rows, cols, specs))
}

/// Apply the chosen settings to the current script, including picks from a previous run.
/// Compare the commands before triangle fitting, as for an MCP save. This does not
/// rebuild the scene or certify that the original sheet still matches the source.
fn materialize_picked_rz(
    source: &str,
    params: &[(String, String)],
    variant_id: &str,
    dir: &Path,
    save: &Path,
) -> Result<String, String> {
    let given = (params, dir, (reze_script::Share::Off, false, false));
    let live = reze_script::compile_given(source, given)?;
    let edited = reze_script::materialize(source, given, save, &live)?;
    let id = variant_id.escape_default();
    Ok(format!("# Picked variation {id} via `reze vary --pick {id}`\n{edited}"))
}

/// Rasterize crisp anti-aliased text into an RGBA buffer at `(x0, y_mid)` using `reze_text::line`,
/// falling back to a clean block marker if no system font is installed.
#[allow(clippy::too_many_arguments)]
fn draw_label_rgba(
    buf: &mut [u8],
    img_w: usize,
    img_h: usize,
    text: &str,
    x_left: f32,
    y_mid: f32,
    height_px: f32,
    max_w_px: f32,
    rgba: [u8; 3],
) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    let Ok(line) = reze_text::line(trimmed, 1.0, 3) else {
        return;
    };
    let natural_w = line.width.max(0.1);
    let scale = height_px.min(max_w_px / natural_w);
    let x_center = x_left + (natural_w * scale) * 0.5;

    struct Edge {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
    }
    let mut edges = Vec::new();
    let (mut min_y, mut max_y) = (img_h as f32, 0.0f32);
    let (mut min_x, mut max_x) = (img_w as f32, 0.0f32);
    for g in &line.glyphs {
        for c in &g.contours {
            if c.len() < 3 {
                continue;
            }
            for i in 0..c.len() {
                let a = c[i];
                let b = c[(i + 1) % c.len()];
                let x0 = x_center + a[0] * scale;
                let y0 = y_mid - a[1] * scale;
                let x1 = x_center + b[0] * scale;
                let y1 = y_mid - b[1] * scale;
                min_x = min_x.min(x0).min(x1);
                max_x = max_x.max(x0).max(x1);
                min_y = min_y.min(y0).min(y1);
                max_y = max_y.max(y0).max(y1);
                if (y0 - y1).abs() > 1e-5 {
                    edges.push(Edge { x0, y0, x1, y1 });
                }
            }
        }
    }
    if edges.is_empty() {
        return;
    }
    let iy0 = (min_y.floor() as isize - 1).clamp(0, img_h as isize) as usize;
    let iy1 = (max_y.ceil() as isize + 1).clamp(0, img_h as isize) as usize;
    let ix0 = (min_x.floor() as isize - 1).clamp(0, img_w as isize) as usize;
    let ix1 = (max_x.ceil() as isize + 1).clamp(0, img_w as isize) as usize;

    const SUB: usize = 4;
    let mut xs = Vec::with_capacity(64);
    let mut cov = vec![0.0f32; ix1.saturating_sub(ix0)];

    for y in iy0..iy1 {
        cov.fill(0.0);
        for sy in 0..SUB {
            let py = y as f32 + (sy as f32 + 0.5) / SUB as f32;
            xs.clear();
            for e in &edges {
                if (e.y0 <= py && e.y1 > py) || (e.y1 <= py && e.y0 > py) {
                    let t = (py - e.y0) / (e.y1 - e.y0);
                    xs.push(e.x0 + t * (e.x1 - e.x0));
                }
            }
            if xs.len() < 2 {
                continue;
            }
            xs.sort_by(|a, b| a.total_cmp(b));
            for pair in xs.chunks_exact(2) {
                let (xa, xb) = (pair[0], pair[1]);
                let px0 = (xa.floor() as isize).max(ix0 as isize) as usize;
                let px1 = (xb.ceil() as isize).min(ix1 as isize) as usize;
                for px in px0..px1 {
                    let c = ((px as f32 + 1.0).min(xb) - (px as f32).max(xa)).clamp(0.0, 1.0);
                    cov[px - ix0] += c / SUB as f32;
                }
            }
        }
        for (dx, &a) in cov.iter().enumerate() {
            if a > 0.01 {
                let idx = (y * img_w + ix0 + dx) * 4;
                let alpha = a.clamp(0.0, 1.0);
                for c in 0..3 {
                    let bg = buf[idx + c] as f32;
                    buf[idx + c] = (bg * (1.0 - alpha) + rgba[c] as f32 * alpha).round() as u8;
                }
                buf[idx + 3] = 255;
            }
        }
    }
}

/// Composite rendered RGBA thumbnails + crisp labeled headers & footers into one contact-sheet PNG.
pub fn compose_contact_sheet_png(
    rows: usize,
    cols: usize,
    tile_w: u32,
    tile_h: u32,
    tiles: &[(VariantRecord, Vec<u8>)],
) -> Result<(u32, u32, Vec<u8>), String> {
    let hdr_h = 34u32;
    let ftr_h = 24u32;
    let pad = 8u32;
    let cell_w = tile_w + pad * 2;
    let cell_h = hdr_h + tile_h + ftr_h + pad * 2;
    let sheet_w = cols as u32 * cell_w + pad;
    let sheet_h = rows as u32 * cell_h + pad;

    let sw = sheet_w as usize;
    let sh = sheet_h as usize;
    let mut canvas = vec![0u8; sw * sh * 4];
    // Studio charcoal background
    for px in canvas.chunks_exact_mut(4) {
        px.copy_from_slice(&[24, 27, 32, 255]);
    }

    for (rec, rgba) in tiles {
        let ox = (pad + rec.col as u32 * cell_w) as usize;
        let oy = (pad + rec.row as u32 * cell_h) as usize;
        let cw = (tile_w + pad) as usize;
        let ch = (hdr_h + tile_h + ftr_h + pad) as usize;

        // Card frame background + subtle 1px border
        for y in oy..(oy + ch).min(sh) {
            for x in ox..(ox + cw).min(sw) {
                let border = x == ox || x + 1 == ox + cw || y == oy || y + 1 == oy + ch;
                let idx = (y * sw + x) * 4;
                let col = if border {
                    [62, 70, 82, 255]
                } else if y < oy + hdr_h as usize {
                    [34, 39, 46, 255]
                } else {
                    [28, 32, 38, 255]
                };
                canvas[idx..idx + 4].copy_from_slice(&col);
            }
        }

        // Blit rendered thumbnail into tile area
        let tx0 = ox + (pad / 2) as usize;
        let ty0 = oy + hdr_h as usize;
        let tw = tile_w as usize;
        let th = tile_h as usize;
        if rgba.len() == tw * th * 4 {
            for y in 0..th {
                let dst_row = (ty0 + y) * sw + tx0;
                let src_row = y * tw;
                for x in 0..tw {
                    let s = (src_row + x) * 4;
                    let d = (dst_row + x) * 4;
                    canvas[d..d + 4].copy_from_slice(&rgba[s..s + 4]);
                }
            }
        }

        // Header label: "A1  wide=0.8m, seed=1"
        let p_str = rec
            .params
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(", ");
        let hdr_txt = format!("{}  {}", rec.id, p_str);
        draw_label_rgba(
            &mut canvas,
            sw,
            sh,
            &hdr_txt,
            (ox + 10) as f32,
            (oy + hdr_h as usize / 2) as f32,
            15.0,
            (cw.saturating_sub(20)) as f32,
            [240, 244, 248],
        );

        // Footer telemetry: "1234 tris | clean | 18 ms"
        let status = rec.checks.label();
        let ftr_txt = match &rec.failed {
            Some(_) => "not built".into(),
            None => format!("{} tris | {} | {:.0} ms", rec.triangles, status, rec.build_ms),
        };
        let color = if !rec.checks.check_clean {
            [240, 120, 110]
        } else if status == "clean" {
            [145, 210, 165]
        } else {
            [207, 214, 225]
        };
        draw_label_rgba(
            &mut canvas,
            sw,
            sh,
            &ftr_txt,
            (ox + 10) as f32,
            (oy + hdr_h as usize + th + ftr_h as usize / 2) as f32,
            11.5,
            (cw.saturating_sub(20)) as f32,
            color,
        );
    }

    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, sheet_w, sheet_h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc
            .write_header()
            .map_err(|e| format!("png header error: {e}"))?;
        writer
            .write_image_data(&canvas)
            .map_err(|e| format!("png write error: {e}"))?;
    }
    Ok((sheet_w, sheet_h, out))
}

/// Lowest and highest corner in meters, every part in its place.
fn corners(store: &SceneStore) -> Option<([f32; 3], [f32; 3])> {
    let (_, span) = reze_mcp::measure::extent_text(store);
    let n: Vec<f32> = span.split_whitespace().filter_map(|w| w.parse().ok()).collect();
    (n.len() == 6).then(|| ([n[0], n[1], n[2]], [n[3], n[4], n[5]]))
}

/// The box around all of them, middle and half size: one frame for every tile, so sizes can be told apart by eye.
fn frame(all: &[([f32; 3], [f32; 3])]) -> Option<([f32; 3], [f32; 3])> {
    let (lo, hi) = all.iter().copied().reduce(|a, b| {
        (std::array::from_fn(|k| a.0[k].min(b.0[k])), std::array::from_fn(|k| a.1[k].max(b.1[k])))
    })?;
    Some((std::array::from_fn(|k| (lo[k] + hi[k]) / 2.0), std::array::from_fn(|k| ((hi[k] - lo[k]) / 2.0).max(1e-4))))
}

/// How far back the eye must stand to see a box of this half size, seen from yaw and pitch, when a
/// picture is `wide` by `high` for each meter of distance (both sides of the middle).
fn stand_back(half: [f32; 3], (yaw, pitch): (f32, f32), (wide, high): (f32, f32)) -> f32 {
    let ((sy, cy), (sp, cp)) = (yaw.to_radians().sin_cos(), pitch.to_radians().sin_cos());
    let (back, up, right) = ([sy * cp, sp, cy * cp], [-sy * sp, cp, -cy * sp], [cy, 0.0, -sy]);
    let mut far = 0f32;
    for corner in 0..8 {
        let along = |d: [f32; 3]| (0..3).map(|k| if corner >> k & 1 == 1 { d[k] * half[k] } else { -d[k] * half[k] }).sum::<f32>();
        far = far.max(along(back) + (along(up).abs() / high).max(along(right).abs() / wide));
    }
    far
}

/// One tile, drawn as `reze shot` and the AI session draw; plainer where there is no graphics card.
fn tile(store: &SceneStore, glb: Vec<u8>, frame: Option<([f32; 3], [f32; 3])>, turn: (f32, f32), (w, h): (u32, u32)) -> Result<Vec<u8>, String> {
    let side = w.max(h);
    // The card draws a square and fits a cube into it; the middle is cut out. So: the cube seen from
    // as far off as the frame needs in the part that stays.
    // half the height it shows at 1 m, as in Camera::fit of reze-view
    let slope = 0.2465;
    let focus = frame.map(|(mid, half)| {
        let need = stand_back(half, turn, (slope * w as f32 / side as f32, slope * h as f32 / side as f32));
        (mid, need / stand_back([1.0; 3], turn, (slope, slope)) * 3f32.sqrt())
    });
    let square = tiles(glb, None, 0.0, &[Tile { around: turn.0, up: turn.1, focus }], side);
    if let Some(px) = square.ok().and_then(|t| t.into_iter().next()) {
        let (w, h, side) = (w as usize, h as usize, side as usize);
        let (x, y) = ((side - w) / 2, (side - h) / 2);
        return Ok((y..y + h).flat_map(|r| &px[(r * side + x) * 4..(r * side + x + w) * 4]).copied().collect());
    }
    let ball = frame.map(|(mid, half)| (mid, half.iter().map(|x| x * x).sum::<f32>().sqrt()));
    let shot = Shot { yaw_deg: turn.0, pitch_deg: turn.1, focus: ball };
    let shots = render_shots(&store.state.laid_view(&store.state.laid()), None, 0.0, &[shot], w, h).map_err(|e| e.message)?;
    Ok(shots.into_iter().next().unwrap_or_default())
}

pub(super) fn run_vary(args: &[String]) -> Result<String, String> {
    let mut script: Option<String> = None;
    let mut axes: Vec<ParamAxis> = Vec::new();
    let mut out_dir: Option<PathBuf> = None;
    let mut pick_id: Option<String> = None;
    let mut save_as: Option<PathBuf> = None;
    let mut tile_w: u32 = 400;
    let mut tile_h: u32 = 300;
    let mut yaw_deg: f32 = 32.0;
    let mut pitch_deg: f32 = 18.0;

    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || it.next().ok_or_else(|| format!("{a} needs a value"));
        match a.as_str() {
            "--help" | "-h" => {
                return Ok(
                    "reze vary <script.rz> --set name=v1,v2,... [--out <dir>] [--size WxH] [--yaw DEG] [--pitch DEG] [--pick ID --save-as out.rz]".into()
                );
            }
            "--set" => axes.push(parse_axis(val()?)?),
            "-o" | "--out" => out_dir = Some(PathBuf::from(val()?)),
            "--pick" => pick_id = Some(val()?.to_string()),
            "--save-as" => save_as = Some(PathBuf::from(val()?)),
            "--yaw" => {
                yaw_deg = val()?
                    .parse::<f32>()
                    .ok()
                    .filter(|v| v.is_finite())
                    .ok_or("--yaw needs a finite angle in degrees")?;
            }
            "--pitch" => {
                pitch_deg = val()?
                    .parse::<f32>()
                    .ok()
                    .filter(|v| v.is_finite())
                    .ok_or("--pitch needs a finite angle in degrees")?;
            }
            "--size" => {
                let s = val()?;
                if let Some((w, h)) = s.split_once('x').or_else(|| s.split_once('X')) {
                    tile_w = w.parse::<u32>().map_err(|_| "--size needs WxH or N")?.clamp(128, 1024);
                    tile_h = h.parse::<u32>().map_err(|_| "--size needs WxH or N")?.clamp(128, 1024);
                } else {
                    let n = s.parse::<u32>().map_err(|_| "--size needs WxH or N")?.clamp(128, 1024);
                    tile_w = n;
                    tile_h = (n * 3 / 4).max(128);
                }
            }
            _ if a.starts_with('-') => return Err(format!("unknown vary option: {a}")),
            _ if script.is_none() => script = Some(a.clone()),
            _ => return Err("vary takes one script".into()),
        }
    }

    let script = script.ok_or("vary needs a script: reze vary FILE.rz --set param=v1,v2")?;
    reze_files::used(&script);
    let source = fs::read_to_string(&script).map_err(|e| format!("failed reading '{script}': {e}"))?;
    let dir = Path::new(&script).parent().unwrap_or(Path::new("."));
    let out_dir = out_dir.unwrap_or_else(|| PathBuf::from("vary_out"));

    // Pick-only mode from an existing `variants.json` manifest
    if axes.is_empty() {
        let Some(pick) = &pick_id else {
            return Err("provide --set param=v1,v2,... or --pick <ID> with --out <dir>".into());
        };
        let manifest_path = out_dir.join("variants.json");
        reze_files::used(&manifest_path);
        let raw = fs::read_to_string(&manifest_path)
            .map_err(|e| format!("cannot read '{}': {e}", manifest_path.display()))?;
        let manifest: VariationManifest = serde_json::from_str(&raw)
            .map_err(|e| format!("bad manifest '{}': {e}", manifest_path.display()))?;
        let chosen = manifest
            .variants
            .iter()
            .find(|v| v.id.eq_ignore_ascii_case(pick))
            .ok_or_else(|| format!("variant '{pick}' not found in {}", manifest_path.display()))?;
        if let Some(why) = &chosen.failed {
            return Err(format!("variant {} does not build: {why}", chosen.id));
        }
        let save_path = save_as.unwrap_or_else(|| out_dir.join(format!("picked_{}.rz", chosen.id)));
        let picked_src = materialize_picked_rz(&source, &chosen.params, &chosen.id, dir, &save_path)?;
        reze_files::write(&save_path, picked_src)
            .map_err(|e| format!("cannot write '{}': {e}", save_path.display()))?;
        return Ok(json!({
            "picked": chosen.id,
            "params": chosen.params,
            "brief": "NOT CHECKED (pick does not rebuild the script)",
            "saved_rz": save_path.display().to_string()
        })
        .to_string());
    }

    let (rows, cols, specs) = expand_grid(&axes)?;
    // A blocked sheet or manifest must not leave new cells in an old grid.
    for path in specs.iter().map(|s| out_dir.join(format!("{}.glb", s.id)))
        .chain([out_dir.join("contact_sheet.png"), out_dir.join("variants.json")])
    {
        if path.is_dir() {
            return Err(format!("'{}' is a directory. Choose another output folder", path.display()));
        }
    }
    fs::create_dir_all(&out_dir)
        .map_err(|e| format!("cannot create '{}': {e}", out_dir.display()))?;

    type Made = (VariantRecord, Option<(SceneStore, Vec<u8>)>, Option<([f32; 3], [f32; 3])>);
    let mut results: Vec<Result<Made, String>> = specs
        .par_iter()
        .map(|spec| -> Result<Made, String> {
            let t0 = Instant::now();
            // the same path as `reze make`, triangle budget and all
            let (store, made) = crate::make::built(&source, &spec.params, dir)
                .map_err(|e| e.to_string())?;

            let laid = store.state.laid();
            let view = store.state.laid_view(&laid);
            let mut glb = reze_export::layout_glb(&view, false, Default::default(), None, &Default::default())
                .map_err(|e| format!("export: {}", e.message))?;
            // the script's joint notes: what may touch is not an error
            if let Some(notes) = &made.motion {
                glb.patch_json(|json| reze_check::attach_json(json, notes))?;
            }
            let glb_bytes = glb.to_vec();
            let check_rep = reze_check::check(&glb_bytes, &Default::default())
                .map_err(|e| format!("check: {e}"))?;
            let glb_name = format!("{}.glb", spec.id);

            let tris = view.meshes.iter().map(|m| m.data.indices.len()).sum();
            let ends = corners(&store);
            let bounds_m = ends.map_or([0.0; 3], |(lo, hi)| {
                std::array::from_fn(|k| (f64::from(hi[k] - lo[k]) * 1000.0).round() / 1000.0)
            });
            let (warnings, errors): (Vec<_>, Vec<_>) = check_rep.findings.iter().partition(|f| f.warning);
            let problems = errors.iter().chain(&warnings).map(|f| f.text()).collect();
            let expect = reze_mcp::expect::report(&source, &store);

            let rec = VariantRecord {
                id: spec.id.clone(),
                row: spec.row,
                col: spec.col,
                params: spec.params.clone(),
                glb: glb_name,
                triangles: tris,
                bounds_m,
                glb_bytes: glb_bytes.len(),
                checks: VariantChecks::new(check_rep, expect),
                problems,
                failed: None,
                build_ms: (t0.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0,
            };
            Ok((rec, Some((store, glb_bytes)), ends))
        })
        .collect();
    // A later variant can import an earlier cell's output. Finish discovering
    // inputs before publishing any cell or deleting an old, failed one.
    let sheet_path = out_dir.join("contact_sheet.png");
    let manifest_path = out_dir.join("variants.json");
    for path in specs.iter().map(|spec| out_dir.join(format!("{}.glb", spec.id)))
        .chain([sheet_path.clone(), manifest_path.clone()])
    {
        reze_files::check(path).map_err(|e| e.to_string())?;
    }
    // one that can't be built leaves its place empty and says why; none at all is a failure
    if let Some(Err(e)) = results.iter().find(|r| r.is_err()).filter(|_| results.iter().all(|r| r.is_err())) {
        return Err(format!("variant {}: {e}", specs[0].id));
    }
    // A failed model can leave an empty cell. A failed write aborts the
    // sheet, keeping every previous cell and its manifest together.
    let cells: Vec<_> = results.par_iter_mut().map(|result| {
        let Ok((record, Some((_, bytes)), _)) = result else { return Ok(None) };
        let path = out_dir.join(&record.glb);
        reze_files::staged(&path, bytes).map(Some).map_err(|e| format!("write '{}': {e}", path.display()))
    }).collect::<Result<_, String>>()?;
    let empty = |spec: &VariantSpec, why: String| {
        VariantRecord {
            id: spec.id.clone(),
            row: spec.row,
            col: spec.col,
            params: spec.params.clone(),
            glb: String::new(),
            triangles: 0,
            bounds_m: [0.0; 3],
            glb_bytes: 0,
            checks: VariantChecks::default(),
            problems: Vec::new(),
            failed: Some(why),
            build_ms: 0.0,
        }
    };
    let made: Vec<Made> = results.into_iter().zip(&specs).map(|(r, spec)| r.unwrap_or_else(|e| (empty(spec, e), None, None))).collect();
    let around = frame(&made.iter().filter_map(|m| m.2).collect::<Vec<_>>());
    let built = made
        .into_par_iter()
        .map(|(rec, model, _)| {
            let Some((store, glb)) = model else {
                return Ok((rec, Vec::new()));
            };
            let rgba = tile(&store, glb, around, (yaw_deg, pitch_deg), (tile_w, tile_h))
                .map_err(|e| format!("variant {} render: {e}", rec.id))?;
            Ok((rec, rgba))
        })
        .collect::<Result<Vec<(VariantRecord, Vec<u8>)>, String>>()?;

    let (sheet_w, sheet_h, png_bytes) =
        compose_contact_sheet_png(rows, cols, tile_w, tile_h, &built)?;
    let sheet = reze_files::staged(&sheet_path, &png_bytes)
        .map_err(|e| format!("write '{}': {e}", sheet_path.display()))?;

    let manifest = VariationManifest {
        script: script.clone(),
        rows,
        cols,
        contact_sheet: sheet_path.display().to_string(),
        contact_sheet_sha256: Some(format!("{:x}", Sha256::digest(&png_bytes))),
        variants: built.iter().map(|(r, _)| r.clone()).collect(),
    };
    let manifest_json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| format!("serialize manifest: {e}"))?;
    let report = reze_files::staged(&manifest_path, &manifest_json)
        .map_err(|e| format!("write '{}': {e}", manifest_path.display()))?;

    // No rendering or serialization can fail after the first replacement.
    let mut stale = Vec::new();
    for (spec, cell) in specs.iter().zip(cells) {
        let path = out_dir.join(format!("{}.glb", spec.id));
        match cell {
            Some(file) => file.done().map_err(|e| format!("replace '{}': {e}", path.display()))?,
            None => stale.push(path),
        }
    }
    sheet.done().map_err(|e| format!("replace '{}': {e}", sheet_path.display()))?;
    report.done().map_err(|e| format!("replace '{}': {e}", manifest_path.display()))?;
    // An older model must not pass for a failed cell. It goes only once the
    // sheet and manifest that name it have been replaced.
    for path in stale {
        match fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("remove '{}': {e}", path.display())),
            _ => {}
        }
    }

    let mut saved_rz = None;
    if let Some(pick) = &pick_id {
        let chosen = manifest
            .variants
            .iter()
            .find(|v| v.id.eq_ignore_ascii_case(pick))
            .ok_or_else(|| format!("--pick '{pick}' not found in generated grid"))?;
        if let Some(why) = &chosen.failed {
            return Err(format!("variant {} does not build: {why}", chosen.id));
        }
        let save_path = save_as.unwrap_or_else(|| out_dir.join(format!("picked_{}.rz", chosen.id)));
        let picked_src = materialize_picked_rz(&source, &chosen.params, &chosen.id, dir, &save_path)?;
        reze_files::write(&save_path, picked_src)
            .map_err(|e| format!("write '{}': {e}", save_path.display()))?;
        saved_rz = Some(save_path.display().to_string());
    }

    let checks: BTreeMap<_, _> = manifest.variants.iter().filter(|v| v.failed.is_none())
        .map(|v| (&v.id, &v.checks)).collect();
    Ok(json!({
        "variants": manifest.variants.len(),
        "checks": checks,
        "not_built": manifest.variants.iter().filter_map(|v| Some(format!("{}: {}", v.id, v.failed.as_ref()?))).collect::<Vec<_>>(),
        "grid": [rows, cols],
        "contact_sheet": sheet_path.display().to_string(),
        "sheet_px": [sheet_w, sheet_h],
        "manifest": manifest_path.display().to_string(),
        "picked_rz": saved_rz
    })
    .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_expansion_and_validation_guards() {
        let a1 = parse_axis("wide=0.6m,0.9m").unwrap();
        let a2 = parse_axis("tall=0.4m,0.7m,1.0m").unwrap();
        let (rows, cols, specs) = expand_grid(&[a1, a2]).unwrap();
        assert_eq!((rows, cols), (2, 3));
        assert_eq!(specs.len(), 6);
        let ids: Vec<&str> = specs.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["A1", "A2", "A3", "B1", "B2", "B3"]);

        let (rows, cols, _) = expand_grid(&[parse_axis("tall=1m,2m,3m").unwrap()]).unwrap();
        assert_eq!((rows, cols), (1, 3));
        let (rows, cols, _) = expand_grid(&[parse_axis("tall=1m,2m").unwrap(), parse_axis("w=1m").unwrap()]).unwrap();
        assert_eq!((rows, cols), (1, 2));

        // Strict NaN / Inf / empty / duplicate / cap > 16 refusals
        assert!(parse_axis("wide=NaN,1m").is_err());
        assert!(parse_axis("wide=inf,1m").is_err());
        assert!(parse_axis("wide=1m,").is_err());
        assert!(parse_axis("=1m,2m").is_err());
        assert!(expand_grid(&[parse_axis("w=1,2").unwrap(), parse_axis("w=3,4").unwrap()]).is_err());
        let big1 = parse_axis("a=1,2,3,4,5").unwrap();
        let big2 = parse_axis("b=1,2,3,4").unwrap();
        assert!(expand_grid(&[big1, big2]).is_err()); // 20 > 16
    }

    #[test]
    fn vary_separates_skipped_geometry_from_the_brief() {
        let report = reze_check::Report { skipped: vec!["skin contacts".into()], ..Default::default() };
        let expect = reze_mcp::expect::Report { total: 1, failed: 0, text: "expect: 1 of 1 hold".into() };
        let checks = VariantChecks::new(report, Some(expect));
        assert_eq!(checks.label(), "incomplete");
        assert_eq!(checks.not_checked, ["skin contacts"]);
        assert_eq!(checks.brief.as_deref(), Some("1/1 expect pass"));
        assert!(!checks.check_clean);
        let absent = VariantChecks::new(Default::default(), None);
        assert_eq!(absent.label(), "geometry only");
        let missed = reze_mcp::expect::Report { total: 1, failed: 1, text: "expect: 0 of 1 hold".into() };
        assert_eq!(VariantChecks::new(Default::default(), Some(missed)).label(), "brief failed");
    }

    #[test]
    fn contact_sheet_composition_and_pick_round_trip() {
        let rec = VariantRecord {
            id: "A1".into(),
            row: 0,
            col: 0,
            params: vec![("wide".into(), "0.8m".into()), ("tall".into(), "0.5m".into())],
            glb: "A1.glb".into(),
            triangles: 12,
            bounds_m: [0.8, 0.5, 0.4],
            glb_bytes: 1024,
            checks: VariantChecks::new(Default::default(), None),
            problems: Vec::new(),
            failed: None,
            build_ms: 4.2,
        };
        let tile = vec![120u8; 160 * 120 * 4];
        let (sw, sh, png_bytes) = compose_contact_sheet_png(1, 1, 160, 120, &[(rec, tile)]).unwrap();
        assert!(sw > 160 && sh > 120);
        assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

        let src = "let wide = 0.5m\nlet tall = 0.3m\nshow box(wide, tall, 0.4m)\n";
        let picked = materialize_picked_rz(
            src,
            &[("wide".into(), "0.8m".into()), ("tall".into(), "0.6m".into())],
            "B2",
            Path::new("."),
            Path::new("picked_B2.rz"),
        )
        .unwrap();
        assert!(picked.contains("let wide = 0.8m"));
        assert!(picked.contains("let tall = 0.6m"));
        let cmds = reze_script::compile(&picked, &[]).expect("picked rz compiles cleanly");
        assert!(cmds.iter().any(|c| c["op"] == "create_mesh"));
    }

    #[test]
    fn pick_matches_the_current_settings_or_keeps_the_previous_save() {
        let dir = std::env::temp_dir().join(format!("reze-pick-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let script = dir.join("part.rz");
        let save = dir.join("chosen.rz");
        let source = "let w = (10cm +\r\n 20cm) let h = 1m # keep\r\nlet w = w * 2\r\nshow box(w,h,1m)\r\n";
        fs::write(&script, source).unwrap();
        // A legacy row is enough. Pick-only must not require a GLB, a sheet, or a graphics card.
        let manifest = json!({
            "script": "part.rz", "rows": 1, "cols": 1, "contact_sheet": "contact_sheet.png",
            "variants": [{
                "id": "A1", "row": 0, "col": 0, "glb": "A1.glb", "params": [["w", "25cm + 25cm"]],
                "triangles": 12, "bounds_m": [1,1,1], "glb_bytes": 512, "build_ms": 1,
                "check_clean": true, "check_errors": 0, "check_warnings": 0
            }]
        });
        fs::write(dir.join("variants.json"), manifest.to_string()).unwrap();
        let args = [
            script.display().to_string(), "--out".into(), dir.display().to_string(),
            "--pick".into(), "a1".into(), "--save-as".into(), save.display().to_string(),
        ];
        run_vary(&args).unwrap();
        let saved = fs::read_to_string(&save).unwrap();
        assert!(saved.starts_with("# Picked variation A1 "));
        assert!(saved.ends_with(&source.replace("(10cm +\r\n 20cm)", "25cm + 25cm")));
        let live = reze_script::compile(source, &[("w".into(), "25cm + 25cm".into())]).unwrap();
        assert_eq!(reze_script::compile(&saved, &[]).unwrap(), live);

        // A checked rewrite refuses to remove a comment inside the expression.
        fs::write(&script, "let w = (1m # keep\n + 1m)\nshow box(w,1m,1m)").unwrap();
        let err = run_vary(&args).unwrap_err();
        assert!(err.contains("comments"), "{err}");
        assert_eq!(fs::read_to_string(&save).unwrap(), saved);

        // The original script has since changed. Don't invent a new unused let.
        fs::write(&script, "show box(1m,1m,1m)").unwrap();
        let err = run_vary(&args).unwrap_err();
        assert!(err.contains("let w"), "{err}");
        assert_eq!(fs::read_to_string(&save).unwrap(), saved);
        fs::remove_dir_all(dir).unwrap();
    }
}
