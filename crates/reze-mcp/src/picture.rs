//! Pictures. Everything that draws goes through [`picture`], so a better renderer has one door.

use std::path::Path;

use reze_render::{render_shots, Shot};
use reze_scene::SceneStore;
use reze_view::tiles::Tile;

#[derive(Clone, Copy)]
pub struct View {
    yaw: f32,
    pitch: f32,
    /// Center and radius to frame; None frames the whole model.
    pub focus: Option<([f32; 3], f32)>,
}

impl View {
    /// Yaw and pitch in degrees.
    pub fn angles(&self) -> (f32, f32) {
        (self.yaw, self.pitch)
    }

    pub fn parse(name: &str) -> Result<View, String> {
        let (yaw, pitch) = match name.trim() {
            "iso" => (35.0, 22.0),
            "iso_back" => (215.0, 22.0),
            "front" => (0.0, 0.0),
            "back" => (180.0, 0.0),
            "right" => (90.0, 0.0),
            "left" => (-90.0, 0.0),
            "top" => (0.0, 89.0),
            "bottom" => (0.0, -89.0),
            other => other
                .split_once(':')
                .and_then(|(y, p)| Some((y.trim().parse().ok()?, p.trim().parse().ok()?)))
                .ok_or(format!(
                    "no view '{other}' (use iso, front, back, right, left, top, bottom or yaw:pitch such as 45:30)"
                ))?,
        };
        Ok(View { yaw, pitch, focus: None })
    }
}

/// Hand off the checked buffer directly. A source error must reach the caller
/// before the graphics fallback, which only handles rendering failures.
pub(crate) trait Preview {
    fn bytes(self) -> Result<Vec<u8>, String>;
    fn verify(self) -> Result<(), String>;
}

impl Preview for Vec<u8> {
    fn bytes(self) -> Result<Vec<u8>, String> { Ok(self) }
    fn verify(self) -> Result<(), String> { Ok(()) }
}

/// The small picture that comes with every build: front-right and back-left.
pub(crate) fn overview(store: &SceneStore, glb: Vec<u8>) -> Result<Vec<u8>, String> {
    let views = [View::parse("iso")?, View::parse("iso_back")?];
    picture(store, Some(glb), &views, None, None, 0.0, 360).map(|(png, _)| png)
}

/// Drawn off screen by the graphics card, with shadows and true materials. `file` is the store as already
/// written: reading it back takes far less time than packing all its textures once more.
fn on_card(
    store: &SceneStore,
    file: Option<Vec<u8>>,
    views: &[View],
    part: Option<&str>,
    posed: &mut Option<([f32; 3], f32)>,
    clip: Option<&str>,
    time_s: f64,
    size: u32,
) -> Result<Vec<Vec<u8>>, String> {
    let glb = match file {
        Some(glb) => glb,
        None => reze_export::export_glb_bytes(&store.state.laid_view(&store.state.laid()), false).map_err(|e| e.message)?,
    };
    let scene = reze_view::tiles::prepare(glb, clip, time_s as f32, part)?;
    // A failed GPU draw still leaves the CPU fallback the same posed bounds.
    *posed = scene.part.as_ref().map(|b| (b.center().to_array(), (b.size().length() * 0.55).max(1e-4)));
    let tiles: Vec<Tile> =
        views.iter().map(|v| Tile { around: v.yaw, up: v.pitch, focus: v.focus }).collect();
    reze_view::tiles::draw_preview(scene, &tiles, size)
}

pub(crate) fn fallback(why: String) -> String {
    format!("drawn without the graphics card, so without shadows and true materials: {why}")
}

/// A PNG with one `size` x `size` tile for each view, up to three across, and why it is plain if it is.
pub(crate) fn picture(
    store: &SceneStore,
    file: Option<impl Preview>,
    views: &[View],
    part: Option<&str>,
    clip: Option<&str>,
    time_s: f64,
    size: u32,
) -> Result<(Vec<u8>, Option<String>), String> {
    let mut plain = None;
    let mut posed = None;
    // A CPU preview uses the warm scene. It only needs the GLB decoded
    // when a moving part supplies the camera bounds for both renderers.
    let ready = if part.is_some() { Ok(()) } else { reze_view::tiles::ready() };
    let drawn = match ready {
        Ok(()) => on_card(store, file.map(Preview::bytes).transpose()?, views, part, &mut posed, clip, time_s, size),
        Err(why) => {
            // Still reject an external replacement, streaming the file once.
            if let Some(file) = file {
                file.verify()?;
            }
            Err(why)
        }
    };
    let tiles = match drawn {
        Ok(tiles) => tiles,
        // no graphics card, or no room on it
        Err(why) => {
            plain = Some(fallback(why));
            let shots: Vec<Shot> = views
                .iter()
                .map(|v| Shot { yaw_deg: v.yaw, pitch_deg: v.pitch, focus: posed.or(v.focus) })
                .collect();
            render_shots(&store.state.laid_view(&store.state.laid()), clip, time_s, &shots, size, size)
                .map_err(|e| format!("can't draw this: {}", e.message))?
        }
    };
    Ok((sheet(&tiles, size)?, plain))
}

/// Square RGBA tiles side by side, up to three across, as a PNG.
fn sheet(tiles: &[Vec<u8>], size: u32) -> Result<Vec<u8>, String> {
    if let [tile] = tiles {
        return encode(tile, size as usize, size as usize);
    }
    let across = if tiles.len() == 4 { 2 } else { tiles.len().clamp(1, 3) };
    let down = tiles.len().div_ceil(across);
    let (w, h) = (size as usize * across, size as usize * down);
    let mut sheet = vec![32u8; w * h * 4];
    let row = size as usize * 4;
    for (n, tile) in tiles.iter().enumerate() {
        let (tx, ty) = (n % across, n / across);
        for y in 0..size as usize {
            let at = ((ty * size as usize + y) * w + tx * size as usize) * 4;
            sheet[at..at + row].copy_from_slice(&tile[y * row..(y + 1) * row]);
        }
    }
    encode(&sheet, w, h)
}

/// The same sheet with light followed as `reze film` does: bounced light, and the model's own lamps lit.
/// `evening` dims all other light. Also gives what the film had to say.
pub fn real(
    file: &Path,
    views: &[View],
    part: Option<&str>,
    clip: Option<&str>,
    time_s: f64,
    size: u32,
    evening: bool,
) -> Result<(Vec<u8>, Vec<String>), String> {
    let to: Vec<_> = (0..views.len()).map(|n| std::env::temp_dir().join(format!("reze-mcp-{}-film-{n}.png", std::process::id()))).collect();
    let asked = |(v, to): (&View, &std::path::PathBuf)| {
        let mut args: Vec<String> = vec![file.to_string_lossy().into(), "--out".into(), to.to_string_lossy().into()];
        let mut add = |k: &str, v: String| args.extend([k.to_string(), v]);
        add("--env", "studio".into());
        add("--ev", if evening { "-3" } else { "0" }.into());
        add("--ground", "plain".into());
        add("--fstop", "0".into());
        add("--samples", "128".into());
        add("--size", format!("{size}x{size}"));
        add("--camera", format!("{}:{}", v.yaw, v.pitch));
        if let Some(p) = part {
            add("--zoom", p.into());
        }
        if let Some(c) = clip {
            add("--clip", c.into());
            add("--at", time_s.max(0.0).to_string());
        }
        args.push("--draft".into());
        args
    };
    let all: Vec<_> = views.iter().zip(&to).map(asked).collect();
    let told = reze_film::film_told(&all, |p| Err(format!("{} is not a model file", p.display())));
    let read = |p: &std::path::PathBuf| Ok(reze_eyes::image::load(p)?.px.into_flattened());
    let tiles = to.iter().map(read).collect::<Result<Vec<_>, String>>();
    to.iter().for_each(|p| drop(std::fs::remove_file(p)));
    let mut notes: Vec<String> = Vec::new();
    for n in told?.iter().filter_map(|j| j["notes"].as_array()).flatten().filter_map(|n| n.as_str()) {
        if !notes.iter().any(|k| k == n) {
            notes.push(n.to_string());
        }
    }
    Ok((sheet(&tiles?, size)?, reze_view::shot::brief_notes(&notes)))
}

/// RGBA pixels as a PNG.
pub(crate) fn encode(rgba: &[u8], w: usize, h: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, w as u32, h as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(rgba))
        .map_err(|e| format!("can't encode the picture: {e}"))?;
    Ok(out)
}

pub fn base64(data: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { ABC[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}
