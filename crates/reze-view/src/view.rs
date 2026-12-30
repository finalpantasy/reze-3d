//! `reze view`: a window that shows a model and follows its file.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowId, WindowLevel};

use crate::gltf::Res;
use crate::gpu::{Camera, Gpu, Scene, Target};
use crate::model::{Bounds, Limits, Model};
use crate::shot::{self, Options};
use crate::sky::Sky;
use crate::text::Picture;
use crate::Compile;

pub const VIEW_HELP: &str = "reze view FILE.rz|.glb|.gltf [options of reze shot: --view --size --clip --at --zoom --light --sun --clay --wire --vram --texture-max --card]
  --play               start with the clip running
  --no-focus           open small-mannered: behind nothing, but without taking the keyboard
  --close-after SEC    close by itself
  --save PICTURE.png   write what the window shows when it closes
  --keys TEXT          press these keys at the start, for example 'wg'
Mouse: left drag turns. Right, middle or Shift drag pans. Wheel zooms. Ctrl+wheel zooms at the pointer.
Double click or Z frames the part under the pointer, F frames all, B swaps views.
M marks, V recalls a mark or the opening view. 5 toggles perspective/ortho.
1 front, 2 back, 3 side, 7 top, W wire, C clay, G ground, L light, R reload, H help, Esc close.
Space plays or pauses, N next clip, , and . step. The file reloads on save.
Prints one JSON line when it opens, reads the file again, fails to, or closes.";

/// Passes after which a still picture is done.
const DONE: usize = 64;

struct Extra {
    play: bool,
    no_focus: bool,
    close_after: Option<f32>,
    save: Option<PathBuf>,
    keys: String,
}

enum Note {
    Model(Box<Res<Model>>, f64),
}

struct Screen {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    target: Target,
}

struct Navigation {
    cam: Camera,
    previous: Option<Camera>,
    reference: Camera,
    marked: bool,
}

impl Navigation {
    fn new(cam: Camera) -> Self {
        Self { cam, previous: None, reference: cam, marked: false }
    }

    // The anchor lies on the plane through the orbit center, parallel to the screen.
    fn zoom(&mut self, steps: f32, (w, h): (u32, u32), anchor: Option<(f32, f32)>) -> bool {
        if !steps.is_finite() || steps == 0.0 {
            return false;
        }
        let mut next = self.cam;
        let factor = 0.88f32.powf(steps);
        next.distance = (next.distance * factor).clamp(1e-3, 1e7);
        next.ortho = next.ortho.map(|height| (height * factor).clamp(1e-4, 1e7));
        if let Some((x, y)) = anchor {
            if x >= 0.0 && x < w as f32 && y >= 0.0 && y < h as f32 {
                // Invert screen Y and the roll applied by Camera::matrix.
                let dx = x - w as f32 * 0.5;
                let dy = h as f32 * 0.5 - y;
                let (sin, cos) = next.roll.to_radians().sin_cos();
                let (right, up) = next.right_up();
                let offset = right * (dx * cos + dy * sin) + up * (dy * cos - dx * sin);
                let change = self.cam.pixel(h) - next.pixel(h);
                next.center += offset * change;
            }
        }
        // After a large pan a tiny distance can round the eye onto the
        // center or its vertical axis. look_at_rh needs a nonzero right axis.
        let eye = next.eye();
        if next == self.cam || !eye.is_finite() || (eye.x == next.center.x && eye.z == next.center.z) {
            return false;
        }
        self.cam = next;
        true
    }

    // Keep one camera through any number of navigation steps and model reloads.
    fn mark(&mut self) {
        self.reference = self.cam;
        self.marked = true;
    }

    fn recall(&mut self) {
        self.visit(self.reference);
    }

    fn hint(&self) -> String {
        let mut hint = String::new();
        if self.previous.is_some() {
            hint.push_str("B: previous view");
        }
        let label = match (self.marked, self.cam == self.reference) {
            (false, true) => return hint,
            (false, false) => "V: opening view",
            (true, true) => "View marked",
            (true, false) => "V: marked view",
        };
        if !hint.is_empty() {
            hint.push_str("   ");
        }
        hint.push_str(label);
        hint
    }

    // Discrete changes get one return point. Panning, orbiting and zooming
    // adjust the current view without overwriting the view we came from.
    fn visit(&mut self, next: Camera) {
        if self.cam != next {
            self.previous = Some(std::mem::replace(&mut self.cam, next));
        }
    }

    fn back(&mut self) {
        if let Some(last) = self.previous {
            self.visit(last);
        }
    }

    /// Keep the same meters per pixel on the plane through the orbit center.
    fn toggle_projection(&mut self) {
        let mut next = self.cam;
        if let Some(height) = next.ortho.take() {
            // Retain the exact original distance on a round trip. An explicit
            // --ortho height or a reframe may imply a different distance.
            if next.pixel(1) != height {
                let unit_height = Camera { distance: 1.0, ..next }.pixel(1);
                next.distance = (height / unit_height).clamp(1e-4, 1e7);
            }
        } else {
            next.ortho = Some(next.pixel(1));
        }
        self.visit(next);
    }

    fn fit(&mut self, b: Bounds, aspect: f32) {
        if b.is_empty() {
            return;
        }
        let mut next = Camera::fit(b, self.cam.az, self.cam.el, aspect, self.cam.ortho);
        if next.ortho.is_some() {
            // Camera::fit changes the distance. With parallel rays only the
            // projection height changes the scale. Leave the same 8% margin.
            let (right, up) = next.right_up();
            let mut height = 1e-4f32;
            for corner in b.corners() {
                let p = corner - next.center;
                height = height.max(2.0 * p.dot(up).abs().max(p.dot(right).abs() / aspect) / 0.92);
            }
            next.ortho = Some(height);
        }
        self.visit(next);
    }
}

#[derive(Clone, Copy)]
struct Click {
    at: (f32, f32),
    time: Instant,
}

impl Click {
    fn near(self, at: (f32, f32), scale: f32) -> bool {
        (self.at.0 - at.0).hypot(self.at.1 - at.1) <= 5.0 * scale
    }

    fn pairs(self, next: Click, scale: f32) -> bool {
        next.time.duration_since(self.time) < Duration::from_millis(350) && self.near(next.at, scale)
    }
}

/// Holding a step key scrubs through frames. Holding a toggle must not flip it repeatedly.
fn shortcut(key: &Key, modifiers: ModifiersState, repeated: bool) -> Option<char> {
    if modifiers.control_key() || modifiers.alt_key() || modifiers.super_key() {
        return None;
    }
    let c = match key {
        Key::Named(NamedKey::Space) => ' ',
        Key::Character(text) if text.len() == 1 => text.chars().next()?.to_ascii_lowercase(),
        _ => return None,
    };
    (!repeated || matches!(c, ',' | '.')).then_some(c)
}

struct App {
    o: Options,
    x: Extra,
    compile: Compile,
    gpu: Gpu,
    scene: Scene,
    edge: u32,
    screen: Option<Screen>,
    nav: Navigation,
    /// The rest pose is distinct from a clip paused at its first frame.
    moment: Option<(usize, f32)>,
    playing: bool,
    ticked: Instant,
    set: usize,
    mouse: (f32, f32),
    drag: Option<bool>,
    modifiers: ModifiersState,
    clicked: Option<Click>,
    ask: bool,
    under: Option<usize>,
    help: bool,
    error: Option<String>,
    shown: String,
    /// Bits of the last frame's milliseconds, set when the card is done with it.
    frame: Arc<AtomicU32>,
    frames: u64,
    times: Vec<f32>,
    memory: (Instant, u64),
    close_at: Option<Instant>,
    failed: Option<String>,
}

pub fn cmd_view(args: &[String], compile: Compile) -> i32 {
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{VIEW_HELP}");
        return if args.is_empty() { 2 } else { 0 };
    }
    match run(args, compile) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn save_path(path: PathBuf) -> Res<PathBuf> {
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) {
        return Err(format!("{}: pictures are written as .png", path.display()));
    }
    Ok(path)
}

#[test]
fn save_requires_a_picture_path() {
    assert!(save_path("scene.glb".into()).is_err());
    assert!(save_path("scene.rz".into()).is_err());
    assert!(save_path("scene.PNG".into()).is_ok());
}

/// Keep the bitmap font sharp on high-DPI screens. Leave room for help in a small window.
fn label_scale(width: u32, height: u32, dpi: f64) -> u32 {
    (dpi.round() as u32).min(3).min(width / 320).min(height / 240).max(1)
}

/// One bitmap character occupies one cell. Break long names only when a word will not fit.
fn label_rows(lines: &[String], width: u32, height: u32, scale: u32) -> Vec<String> {
    let columns = ((width / scale).saturating_sub(16) / 8).clamp(1, 120) as usize;
    let limit = ((height / scale).saturating_sub(12) / 12).clamp(1, 24) as usize;
    let mut rows: Vec<String> = Vec::new();
    for line in lines {
        let mut rest = line.trim();
        while !rest.is_empty() {
            if rows.len() == limit {
                let last = rows.last_mut().unwrap();
                *last = last.chars().take(columns.saturating_sub(3)).collect::<String>() + &"..."[..columns.min(3)];
                return rows;
            }
            let end = match rest.char_indices().nth(columns) {
                Some((i, c)) if !c.is_whitespace() => rest[..i].rfind(char::is_whitespace).unwrap_or(i),
                Some((i, _)) => i,
                None => rest.len(),
            };
            rows.push(rest[..end].trim_end().into());
            rest = rest[end..].trim_start();
        }
    }
    rows
}

fn label_picture(lines: &[String], width: u32, height: u32, scale: u32, error: bool) -> Picture {
    let rows = label_rows(lines, width, height, scale);
    let wide = rows.iter().map(|l| l.chars().count()).max().unwrap_or(0) as u32;
    // Room in steps, so that the picture is not made anew for every changed digit.
    let w = ((wide * 8 + 16) * scale).next_multiple_of(64).min(width);
    let h = ((rows.len() as u32 * 12 + 12) * scale).min(height);
    let mut p = Picture::new(w, h, [0, 0, 0, 185]);
    for (i, l) in rows.iter().enumerate() {
        let ink = if error && i == 0 { [255, 155, 130, 255] } else { [235, 235, 235, 255] };
        p.text(8 * scale, (8 + i as u32 * 12) * scale, scale, ink, l);
    }
    p
}

fn controls() -> impl Iterator<Item = &'static str> {
    VIEW_HELP.lines().skip_while(|l| !l.starts_with("Mouse")).take_while(|l| !l.starts_with("Prints"))
}

#[test]
fn viewer_help_fits_a_narrow_window_without_losing_shortcuts() {
    let mut lines = vec![String::from("Ortho  12,000 triangles   19.5 ms  155 MB card"), "H: keys".into()];
    lines.extend(controls().map(String::from));
    assert!(lines.iter().any(|l| l.contains("Z frames") && l.contains("B swaps")));
    assert!(lines.iter().any(|l| l.contains("M marks") && l.contains("V recalls")));
    assert!(lines.iter().any(|l| l.contains("5 toggles")));
    let rows = label_rows(&lines, 320, 240, 1);
    assert!(rows.iter().any(|row| row.contains("Ctrl+wheel")));
    assert!(rows.iter().all(|r| r.chars().count() * 8 + 16 <= 320));
    assert!(rows.len() * 12 + 12 <= 240);
    let words = |v: &[String]| v.join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(words(&rows), words(&lines));
}

#[test]
fn viewer_font_doubles_each_pixel_and_highlights_errors() {
    let lines = vec![String::from("R  é"), "Z B".into()];
    let normal = label_picture(&lines, 640, 480, 1, true);
    let large = label_picture(&lines, 1280, 960, 2, true);
    let pixel = |p: &Picture, x: u32, y: u32| {
        let at = ((y * p.width + x) * 4) as usize;
        <[u8; 4]>::try_from(&p.px[at..at + 4]).unwrap()
    };
    for y in 0..normal.height {
        for x in 0..normal.width {
            for (dx, dy) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                assert_eq!(pixel(&normal, x, y), pixel(&large, x * 2 + dx, y * 2 + dy));
            }
        }
    }
    assert_eq!(pixel(&normal, 0, 0), [0, 0, 0, 185]);
    assert!(normal.px.chunks_exact(4).any(|p| p == [255, 155, 130, 255]));
    assert!(normal.px.chunks_exact(4).any(|p| p == [235, 235, 235, 255]));
}

#[test]
fn viewer_labels_fit_high_dpi_and_bound_long_names() {
    assert_eq!(label_scale(1280, 720, 2.0), 2);
    assert_eq!(label_scale(400, 300, 2.0), 1);
    let lines = vec!["NOT READ".into(), "é".repeat(4000)];
    let rows = label_rows(&lines, 640, 480, 2);
    assert_eq!(rows[0], "NOT READ");
    assert_eq!(rows[1], "é".repeat(38));
    assert!(rows.last().unwrap().ends_with("..."));
    assert_eq!(rows.len(), 19);
    assert!(rows.iter().all(|r| (r.chars().count() * 8 + 16) * 2 <= 640));
    assert_eq!(label_rows(&lines, 16, 16, 1), vec!["."]);
}

fn run(args: &[String], compile: Compile) -> Res<()> {
    let start = Instant::now();
    let mut x = Extra { play: false, no_focus: false, close_after: None, save: None, keys: String::new() };
    let mut o = shot::options(args, |a, value| {
        match a {
            "--play" => x.play = true,
            "--no-focus" => x.no_focus = true,
            "--close-after" => x.close_after = Some(shot::number(a, &value()?, 0.1, 86400.0)?),
            "--save" => x.save = Some(save_path(value()?.into())?),
            "--keys" => x.keys = value()?,
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    reze_files::used(&o.file);
    if let Some(to) = &x.save {
        reze_files::check(to).map_err(|e| e.to_string())?;
    }
    let (mut gpu, mut scene, edge, limits) = shot::open(&o, compile)?;
    // Manual reread and watcher reloads must use the same adapter cap.
    o.texture_pixels = limits.texture_pixels;
    let mut moment = shot::moment(&scene.model, &o.clip, o.at)?;
    // Frame the same pose the viewer will first show, even for --play without --clip.
    if x.play && moment.is_none() {
        if let Some(first) = scene.model.clips.first() {
            moment = Some((0, o.at.min(first.seconds)));
            gpu.pose(&mut scene, moment);
        }
    }
    let whole = match &o.zoom {
        Some(z) => shot::zoom(&scene, z)?.0,
        None => scene.bounds,
    };
    let (az, el) = o.views[0];
    let cam = Camera::fit(whole, az, el, o.size.0 as f32 / o.size.1 as f32, o.ortho);
    let events = EventLoop::<Note>::with_user_event().build().map_err(|e| e.to_string())?;
    follow(o.file.clone(), compile, limits, events.create_proxy());
    let now = Instant::now();
    let mut app = App {
        playing: x.play && moment.is_some(),
        close_at: x.close_after.map(|s| now + Duration::from_secs_f32(s)),
        o, x, compile, gpu, scene, edge, screen: None, nav: Navigation::new(cam), moment,
        ticked: now, set: 0, mouse: (-1.0, -1.0), drag: None, modifiers: ModifiersState::empty(), clicked: None, ask: false, under: None, help: false, error: None,
        shown: String::new(), frame: Default::default(), frames: 0, times: Vec::new(), memory: (now - Duration::from_secs(9), 0), failed: None,
    };
    app.gpu.light(&app.scene, 0, None, &app.o.look);
    println!("{}", json!({"event": "open", "ms": (start.elapsed().as_secs_f64() * 1e3).round(), "triangles": app.scene.triangles, "clips": app.scene.model.clips.iter().map(|c| c.name.clone()).collect::<Vec<_>>(), "notes": app.scene.model.notes}));
    events.run_app(&mut app).map_err(|e| e.to_string())?;
    if let Some(e) = app.failed.take() {
        return Err(e);
    }
    let mut t = std::mem::take(&mut app.times);
    t.sort_by(f32::total_cmp);
    println!("{}", json!({"event": "closed", "frames": app.frames, "frame_ms": t.get(t.len() / 2).map(|v| (*v as f64 * 100.0).round() / 100.0), "vram_mb": app.memory.1 >> 20}));
    Ok(())
}

/// Reads the file again whenever it has changed and has stopped changing.
fn follow(file: PathBuf, compile: Compile, limits: Limits, to: EventLoopProxy<Note>) {
    let stamp = |p: &Path| std::fs::metadata(p).ok().map(|m| (m.modified().ok(), m.len()));
    let mut seen = stamp(&file);
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(120));
        let now = stamp(&file);
        if now == seen || now.is_none() {
            continue;
        }
        std::thread::sleep(Duration::from_millis(40));
        if stamp(&file) != now {
            continue;
        }
        seen = now;
        let t = Instant::now();
        let made = shot::load(&file, compile, limits);
        if to.send_event(Note::Model(Box::new(made), t.elapsed().as_secs_f64() * 1e3)).is_err() {
            return;
        }
    });
}

/// A save can reorder, shorten or remove clips. Keep the named frame, never another clip at the old index.
fn reload_moment<'a>(prior: Option<(&str, f32)>, clips: impl Iterator<Item = (&'a str, f32)>) -> Option<(usize, f32)> {
    let (name, time) = prior?;
    clips.enumerate().find_map(|(i, (candidate, seconds))| (candidate == name).then_some((i, time.min(seconds))))
}

impl App {
    fn again(&mut self) {
        if let Some(s) = &mut self.screen {
            s.target.done = 0;
            s.window.request_redraw();
        }
    }

    fn posed(&mut self) {
        self.gpu.pose(&mut self.scene, self.moment);
        self.gpu.light(&self.scene, self.set, None, &self.o.look);
        self.again();
    }

    fn replace(&mut self, made: Res<Model>, ms: f64) {
        let t = Instant::now();
        let clip = self.moment.map(|(i, t)| (self.scene.model.clips[i].name.as_str(), t));
        let done = made.and_then(|m| {
            let size=self.screen.as_ref().map_or(self.o.size,|s|(s.config.width,s.config.height));
            let available=shot::headroom(&self.gpu);
            let limits=shot::reload_budget(&self.o,self.edge,size,self.scene.bytes,available)?;
            let get_moment = |m: &Model| Ok(reload_moment(clip, m.clips.iter().map(|c| (c.name.as_str(), c.seconds))));
            let (mut model,moment)=shot::fit_model(m,&self.o,self.compile,limits,get_moment)?;
            let now=shot::headroom(&self.gpu);
            let available=match (available,now){(Some(a),Some(b))=>Some(a.min(b)),(a,None)|(None,a)=>a};
            let limits=shot::reload_budget(&self.o,self.edge,size,self.scene.bytes,available)?;
            shot::check_model_allocation(&mut model,moment,limits.texture_bytes)?;
            shot::check_gpu_texture_support(&self.gpu,&model)?;
            model.notes.push(shot::budget_note(&self.o,available,limits));
            let s = self.gpu.load(model, moment, None)?;
            Ok((s, moment))
        });
        match done {
            Ok((s, moment)) => {
                self.scene = s;
                self.moment = moment;
                self.playing &= moment.is_some();
                self.ticked = Instant::now();
                (self.error, self.under, self.o.look.marked) = (None, None, 0);
                self.clicked = None;
                self.ask = false;
                self.gpu.light(&self.scene, self.set, None, &self.o.look);
                println!("{}", json!({"event":"reloaded","ms":(ms+t.elapsed().as_secs_f64()*1e3).round(),"triangles":self.scene.triangles,"notes":self.scene.model.notes}));
            }
            Err(e) => {
                println!("{}", json!({"event":"error","message":e}));
                self.error=Some(e);
            }
        }
        self.again();
    }

    fn fit(&mut self, b: Bounds) {
        let aspect = self.screen.as_ref().map_or(1.6, |s| s.config.width as f32 / s.config.height as f32);
        self.nav.fit(b, aspect);
    }

    fn scale(&self) -> f32 {
        self.screen.as_ref().map_or(1.0, |s| s.window.scale_factor() as f32)
    }

    fn clear_hover(&mut self) {
        self.under = None;
        self.o.look.marked = 0;
        self.ask = false;
    }

    fn hover(&mut self) -> Res<()> {
        self.ask = false;
        let Some(s) = &self.screen else { return Ok(()) };
        let (w, h) = (s.config.width, s.config.height);
        let (x, y) = self.mouse;
        let hit = if x >= 0.0 && y >= 0.0 && x < w as f32 && y < h as f32 {
            self.gpu.name_at(&self.scene, &self.nav.cam, (w, h), x, y)?
        } else {
            None
        };
        if hit != self.under {
            self.under = hit;
            self.o.look.marked = hit.map_or(0, |n| n as u32 + 1);
            self.again();
        }
        Ok(())
    }

    fn focus(&mut self) -> Res<()> {
        // The pointer, camera or pose may have changed since the last redraw.
        // Consume any pending hover so this action only reads one pixel.
        self.hover()?;
        if let Some(node) = self.under {
            self.fit(self.scene.node_bounds(node));
            self.again();
        }
        Ok(())
    }

    fn key(&mut self, k: char) -> Res<()> {
        let clips = self.scene.model.clips.len();
        self.clicked = None;
        let before = self.nav.cam;
        match k.to_ascii_lowercase() {
            ' ' if clips > 0 => {
                self.playing = !self.playing;
                self.ticked = Instant::now();
                if self.moment.is_none() {
                    self.moment = Some((0, 0.0));
                    self.posed();
                }
            }
            'n' if clips > 0 => {
                let next = (self.moment.map_or(0, |m| m.0) + 1) % clips;
                self.moment = Some((next, 0.0));
                self.ticked = Instant::now();
                self.posed();
            }
            c @ (',' | '.') if clips > 0 => {
                self.playing = false;
                let (i, time) = self.moment.unwrap_or_default();
                let step = if c == '.' { 1.0 / 30.0 } else { -1.0 / 30.0 };
                self.moment = Some((i, (time + step).clamp(0.0, self.scene.model.clips[i].seconds)));
                self.posed();
            }
            'w' => self.o.look.wire = !self.o.look.wire,
            'c' => self.o.look.clay = !self.o.look.clay,
            'g' => self.o.look.floor = !self.o.look.floor,
            'l' => {
                self.o.light.day = !self.o.light.day;
                self.gpu.set_sky(Sky::new(&self.o.light), self.edge);
                self.gpu.light(&self.scene, self.set, None, &self.o.look);
            }
            'f' => self.fit(self.scene.bounds),
            'z' => return self.focus(),
            'b' => self.nav.back(),
            'v' => {
                self.nav.recall();
                if self.nav.cam == before {
                    return Ok(());
                }
            }
            '1' => self.nav.visit(Camera { az: 0.0, el: 0.0, ..self.nav.cam }),
            '2' => self.nav.visit(Camera { az: 180.0, el: 0.0, ..self.nav.cam }),
            '3' => self.nav.visit(Camera { az: 90.0, el: 0.0, ..self.nav.cam }),
            '5' => self.nav.toggle_projection(),
            '7' => self.nav.visit(Camera { az: 0.0, el: 89.9, ..self.nav.cam }),
            key @ ('h' | 'm') => {
                if key == 'm' {
                    self.nav.mark();
                } else {
                    self.help = !self.help;
                }
                // Marking a view and toggling help only change the overlay.
                if let Some(s) = &self.screen { s.window.request_redraw(); }
                return Ok(());
            }
            'r' => self.reread(),
            _ => return Ok(()),
        }
        if self.nav.cam != before {
            self.clear_hover();
        }
        self.again();
        Ok(())
    }

    fn drag(&mut self, dx: f32, dy: f32, slide: bool) {
        self.clear_hover();
        let Some(s) = &self.screen else { return };
        let cam = &mut self.nav.cam;
        if slide {
            let (r, u) = cam.right_up();
            cam.center += (u * dy - r * dx) * cam.pixel(s.config.height);
        } else {
            cam.az = (cam.az - dx * 0.4).rem_euclid(360.0);
            cam.el = (cam.el + dy * 0.4).clamp(-89.9, 89.9);
        }
        self.again();
    }

    fn labels(&mut self) {
        if self.memory.0.elapsed() > Duration::from_millis(500) {
            self.memory = (Instant::now(), self.gpu.memory().map_or(self.scene.bytes + self.gpu.fixed_bytes(), |m| m.0));
        }
        let ms = f32::from_bits(self.frame.load(Ordering::Relaxed));
        // A long model name must never push a reload failure or the requested controls offscreen.
        let mut lines = Vec::new();
        if let Some(e) = &self.error {
            lines.push("NOT READ, the last good one is shown:".into());
            lines.extend(e.lines().take(4).map(|l| l.chars().take(400).collect::<String>()));
        }
        if self.help {
            lines.extend(controls().map(String::from));
        }
        let projection = if self.nav.cam.ortho.is_some() { "Ortho" } else { "Persp" };
        lines.push(format!("{projection}  {} triangles  {ms:5.1} ms  {} MB card", grouped(self.scene.triangles), self.memory.1 >> 20));
        if let Some((i, time)) = self.moment {
            let c = &self.scene.model.clips[i];
            lines.push(format!("{} {}  {time:.2} / {:.2} s", if self.playing { ">" } else { "=" }, c.name, c.seconds));
        } else if let Some(first) = self.scene.model.clips.first() {
            lines.push(format!("Rest pose  Space: play {}", first.name));
        }
        let hint = self.nav.hint();
        if !hint.is_empty() {
            lines.push(hint);
        }
        if let Some(n) = self.under {
            lines.push(format!("Z: focus  {}", self.scene.model.trail(n)));
        } else if !self.help {
            lines.push("H: keys".into());
        }
        let Some(s) = &mut self.screen else { return };
        let (width, height) = (s.config.width, s.config.height);
        let scale = label_scale(width, height, s.window.scale_factor());
        let text = format!("{width}x{height}@{scale}\n{}", lines.join("\n"));
        if text == self.shown {
            return;
        }
        let p = label_picture(&lines, width, height, scale, self.error.is_some());
        self.gpu.overlay(Some((p.width, p.height, &p.px)), &mut s.target);
        self.shown = text;
    }

    fn frame(&mut self) -> Res<()> {
        let now = Instant::now();
        if let Some((i, time)) = self.moment.filter(|_| self.playing) {
            let long = self.scene.model.clips[i].seconds.max(1e-3);
            self.moment = Some((i, (time + (now - self.ticked).as_secs_f32()) % long));
            self.posed();
        }
        self.ticked = now;
        if self.ask {
            self.hover()?;
        }
        self.labels();
        let Some(s) = &mut self.screen else { return Ok(()) };
        use wgpu::CurrentSurfaceTexture as C;
        let picture = match s.surface.get_current_texture() {
            C::Success(t) | C::Suboptimal(t) => Some(t),
            C::Outdated | C::Lost => {
                s.surface.configure(&self.gpu.device, &s.config);
                s.window.request_redraw();
                return Ok(());
            }
            // Hidden: keep working on the picture, without showing it.
            _ => None,
        };
        let from = Instant::now();
        let fresh = s.target.done == 0;
        if s.target.done < DONE {
            // Still for a while: take new light directions, for softer shadows.
            if s.target.done > 0 && s.target.done.is_multiple_of(8) && self.scene.triangles < 3_000_000 {
                self.set = (self.set + 1) % 8;
                self.gpu.light(&self.scene, self.set, None, &self.o.look);
            }
            let slow = f32::from_bits(self.frame.load(Ordering::Relaxed)) > 25.0;
            self.gpu.draw(&self.scene, &self.nav.cam, &self.o.look, &mut s.target, if fresh && slow { 1 } else { 2 });
        }
        if let Some(p) = picture {
            self.gpu.show(&s.target, &p.texture.create_view(&Default::default()), s.config.format);
            s.window.pre_present_notify();
            self.gpu.queue.present(p);
        }
        let out = self.frame.clone();
        self.gpu.queue.on_submitted_work_done(move || out.store((from.elapsed().as_secs_f32() * 1e3).to_bits(), Ordering::Relaxed));
        self.gpu.device.poll(wgpu::PollType::Poll).map_err(|e| e.to_string())?;
        self.frames += 1;
        if self.times.len() < 100_000 {
            self.times.push(f32::from_bits(self.frame.load(Ordering::Relaxed)));
        }
        if self.playing || s.target.done < DONE {
            s.window.request_redraw();
        }
        self.gpu.check()
    }

    fn close(&mut self, events: &ActiveEventLoop) {
        if let (Some(to), Some(s)) = (self.x.save.take(), &self.screen) {
            let saved = self.gpu.read(&s.target).and_then(|px| shot::save(&to, s.target.width, s.target.height, &px));
            if let Err(e) = saved {
                self.failed.get_or_insert(e);
            }
        }
        events.exit();
    }

    fn open(&mut self, events: &ActiveEventLoop) -> Res<()> {
        let mut a = Window::default_attributes()
            .with_title(format!("{} - reze", self.o.file.file_name().unwrap_or_default().to_string_lossy()))
            .with_inner_size(PhysicalSize::new(self.o.size.0, self.o.size.1));
        if self.x.no_focus {
            a = a.with_active(false).with_window_level(WindowLevel::AlwaysOnBottom).with_position(PhysicalPosition::new(40, 40));
        }
        let window = Arc::new(events.create_window(a).map_err(|e| format!("no window could be opened: {e}"))?);
        let surface = self.gpu.instance.create_surface(window.clone()).map_err(|e| e.to_string())?;
        let size = window.inner_size();
        let mut config = surface.get_default_config(&self.gpu.adapter, size.width.max(1), size.height.max(1)).ok_or("this card cannot draw in a window")?;
        let can = surface.get_capabilities(&self.gpu.adapter);
        // The picture is already in screen numbers, so a plain format is right.
        config.format = [wgpu::TextureFormat::Bgra8Unorm, wgpu::TextureFormat::Rgba8Unorm].into_iter().find(|f| can.formats.contains(f)).unwrap_or(config.format);
        config.present_mode = wgpu::PresentMode::AutoVsync;
        config.desired_maximum_frame_latency = 1;
        surface.configure(&self.gpu.device, &config);
        self.gpu.show_on(config.format);
        let target = self.gpu.target(config.width, config.height);
        self.screen = Some(Screen { window, surface, config, target });
        self.ticked = Instant::now();
        for k in std::mem::take(&mut self.x.keys).chars() {
            self.key(k)?;
        }
        self.again();
        self.gpu.check()
    }

    fn event(&mut self, events: &ActiveEventLoop, e: WindowEvent) -> Res<()> {
        match e {
            WindowEvent::CloseRequested => self.close(events),
            WindowEvent::RedrawRequested => self.frame()?,
            WindowEvent::ScaleFactorChanged { .. } => {
                if let Some(s) = &self.screen { s.window.request_redraw(); }
            }
            WindowEvent::Resized(size) if size.width > 0 && size.height > 0 => {
                if let Some(s) = &mut self.screen {
                    (s.config.width, s.config.height) = (size.width, size.height);
                    s.surface.configure(&self.gpu.device, &s.config);
                    s.target = self.gpu.target(size.width, size.height);
                }
                self.clear_hover();
                self.clicked = None;
                self.again();
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::Focused(false) => {
                self.modifiers = ModifiersState::empty();
                self.drag = None;
                self.clicked = None;
            }
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } if event.state == ElementState::Pressed => {
                if matches!(&event.logical_key, Key::Named(NamedKey::Escape)) {
                    self.close(events);
                } else if let Some(c) = shortcut(&event.logical_key, self.modifiers, event.repeat) {
                    self.key(c)?;
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                self.drag = (state == ElementState::Pressed).then_some(button != MouseButton::Left || self.modifiers.shift_key());
                if state == ElementState::Pressed {
                    let last = self.clicked.take();
                    if button == MouseButton::Left && !self.modifiers.shift_key() {
                        let next = Click { at: self.mouse, time: Instant::now() };
                        if last.is_some_and(|c| c.pairs(next, self.scale())) {
                            self.focus()?;
                        } else {
                            self.clicked = Some(next);
                        }
                    }
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.mouse = (-1.0, -1.0);
                self.clicked = None;
                self.drag = None;
                if self.under.is_some() {
                    self.again();
                }
                self.clear_hover();
            }
            WindowEvent::CursorMoved { position, .. } => {
                let to = (position.x as f32, position.y as f32);
                let (dx, dy) = (to.0 - self.mouse.0, to.1 - self.mouse.1);
                self.mouse = to;
                if self.clicked.is_some_and(|c| !c.near(to, self.scale())) {
                    self.clicked = None;
                }
                match self.drag {
                    Some(slide) => self.drag(dx, dy, slide),
                    None => {
                        self.ask = true;
                        if let Some(s) = &self.screen {
                            s.window.request_redraw();
                        }
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                self.clicked = None;
                let n = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 60.0,
                };
                let size = self.screen.as_ref().map_or((0, 0), |s| (s.config.width, s.config.height));
                let anchor = self.modifiers.control_key().then_some(self.mouse);
                if self.nav.zoom(n, size, anchor) {
                    self.clear_hover();
                    self.again();
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl App {
    fn reread(&mut self) {
        let t=Instant::now();
        let size=self.screen.as_ref().map_or(self.o.size,|s|(s.config.width,s.config.height));
        let made=shot::reload_budget(&self.o,self.edge,size,self.scene.bytes,shot::headroom(&self.gpu))
            .and_then(|limits|shot::load(&self.o.file,self.compile,limits));
        self.replace(made,t.elapsed().as_secs_f64()*1e3);
    }
}

impl ApplicationHandler<Note> for App {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.screen.is_none() {
            if let Err(e) = self.open(events) {
                self.failed = Some(e);
                events.exit();
            }
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, e: WindowEvent) {
        if let Err(e) = self.event(events, e) {
            self.failed = Some(e);
            events.exit();
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, Note::Model(made, ms): Note) {
        self.replace(*made, ms);
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        match self.close_at {
            Some(t) if Instant::now() >= t => self.close(events),
            Some(t) => events.set_control_flow(ControlFlow::WaitUntil(t)),
            None => events.set_control_flow(ControlFlow::Wait),
        }
    }
}

fn grouped(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod navigation_tests {
    use super::*;
    use glam::Vec3;

    #[test]
    fn shortcuts_ignore_modified_keys_and_repeat_only_for_steps() {
        let plain = ModifiersState::empty();
        for c in ["Z", "B", "M", "V", "H", "N", "R", "5"] {
            let key = Key::Character(c.into());
            assert_eq!(shortcut(&key, plain, false), c.to_ascii_lowercase().chars().next());
            assert_eq!(shortcut(&key, plain, true), None);
            for modifier in [ModifiersState::CONTROL, ModifiersState::SUPER, ModifiersState::ALT] {
                assert_eq!(shortcut(&key, modifier, false), None);
            }
        }
        assert_eq!(shortcut(&Key::Named(NamedKey::Space), plain, true), None);
        assert_eq!(shortcut(&Key::Character(".".into()), plain, true), Some('.'));
        assert_eq!(shortcut(&Key::Character(",".into()), plain, true), Some(','));
    }

    #[test]
    fn reload_keeps_paused_frame_zero_and_clamps_shortened_clips() {
        let clips = || [("idle", 1.0), ("open", 2.0)].into_iter();
        assert_eq!(reload_moment(Some(("open", 0.0)), clips()), Some((1, 0.0)));
        assert_eq!(reload_moment(Some(("open", 1.25)), clips()), Some((1, 1.25)));
        assert_eq!(reload_moment(Some(("open", 3.0)), clips()), Some((1, 2.0)));
        assert_eq!(reload_moment(Some(("gone", 1.0)), clips()), None);
        assert_eq!(reload_moment(None, clips()), None);
    }

    #[test]
    fn recall_undoes_a_manual_move_before_the_first_mark() {
        let start = Camera { center: Vec3::Y, az: 23.0, el: 9.0, distance: 32.0, ortho: None, roll: 0.0 };
        let mut nav = Navigation::new(start);
        assert!(nav.hint().is_empty());
        nav.cam.az += 35.0;
        nav.cam.center += Vec3::X;
        nav.cam.distance *= 0.5;
        let moved = nav.cam;
        assert_eq!(nav.hint(), "V: opening view");
        nav.recall();
        nav.recall();
        assert_eq!(nav.cam, start);
        nav.back();
        assert_eq!(nav.cam, moved);
        assert_eq!(nav.hint(), "B: previous view   V: opening view");
    }

    #[test]
    fn marked_view_survives_framing_and_back_until_replaced() {
        let part = Bounds { lo: -Vec3::ONE, hi: Vec3::ONE };
        let start = Camera::fit(part, 30.0, 15.0, 1.5, Some(10.0));
        let mut nav = Navigation::new(start);
        let marked = Camera { center: Vec3::X, ortho: Some(0.5), ..start };
        nav.visit(marked);
        nav.mark();
        assert_eq!(nav.previous, Some(start));
        assert_eq!(nav.hint(), "B: previous view   View marked");
        nav.fit(part, 1.5);
        nav.visit(Camera { az: 90.0, ..nav.cam });
        let side = nav.cam;
        assert_eq!(nav.hint(), "B: previous view   V: marked view");
        nav.recall();
        assert_eq!(nav.cam, marked);
        nav.back();
        assert_eq!(nav.cam, side);
        nav.recall();
        assert_eq!(nav.cam, marked);
        nav.back();
        nav.mark();
        nav.back();
        assert_eq!(nav.cam, marked);
        nav.recall();
        assert_eq!(nav.cam, side);
    }

    #[test]
    fn focus_and_back_preserve_both_perspective_views() {
        let part = Bounds { lo: Vec3::new(3.0, -1.0, 1.0), hi: Vec3::new(5.0, 2.0, 1.5) };
        let start = Camera { center: Vec3::Y, az: 23.0, el: 9.0, distance: 32.0, ortho: None, roll: 0.0 };
        let mut nav = Navigation::new(start);
        nav.back();
        nav.fit(Bounds::EMPTY, 1.5);
        assert_eq!(nav.cam, start);
        assert_eq!(nav.previous, None);

        nav.fit(part, 1.5);
        assert_eq!(nav.cam, Camera::fit(part, start.az, start.el, 1.5, None));
        nav.fit(part, 1.5); // the same action twice must not lose the return point
        nav.cam.az += 45.0;
        nav.cam.distance *= 0.5;
        nav.cam.center += Vec3::X;
        let close = nav.cam;
        nav.back();
        assert_eq!(nav.cam, start);
        nav.back();
        assert_eq!(nav.cam, close);
    }

    #[test]
    fn projection_switch_keeps_the_pivot_scale_and_return_views() {
        let start = Camera { center: Vec3::new(3., -2., 6.), az: 73., el: -23., distance: 7.31, ortho: None, roll: 31. };
        let mut nav = Navigation::new(start);
        nav.mark();
        nav.toggle_projection();
        let parallel = nav.cam;
        assert_eq!(parallel, Camera { ortho: Some(start.pixel(1)), ..start });
        assert_eq!(parallel.pixel(1200), start.pixel(1200));
        nav.toggle_projection();
        assert_eq!(nav.cam, start);
        nav.back();
        assert_eq!(nav.cam, parallel);
        nav.recall();
        assert_eq!(nav.cam, start);
    }

    #[test]
    fn perspective_uses_the_zoomed_orthographic_height() {
        let start = Camera { center: Vec3::X, az: 0., el: 75., distance: 50., ortho: Some(0.25), roll: 0. };
        let mut nav = Navigation::new(start);
        nav.toggle_projection();
        assert_eq!(nav.cam.ortho, None);
        assert!((nav.cam.pixel(960) / start.pixel(960) - 1.0).abs() < 1e-6);
        assert_eq!(nav.cam.center, start.center);
        nav.back();
        assert_eq!(nav.cam, start);
    }

    #[test]
    fn ortho_fits_the_limiting_dimension_in_both_window_orientations() {
        let part = Bounds { lo: -Vec3::ONE, hi: Vec3::ONE };
        for aspect in [0.5, 2.0] {
            let start = Camera::fit(part, 0.0, 0.0, aspect, Some(100.0));
            let mut nav = Navigation::new(start);
            nav.fit(part, aspect);
            let height = nav.cam.ortho.unwrap();
            assert!((height * aspect.min(1.0) - 2.0 / 0.92).abs() < 1e-5);
            nav.back();
            assert_eq!(nav.cam, start);
        }
    }

    #[test]
    fn pointer_zoom_holds_the_pivot_plane_with_roll_in_both_projections() {
        use glam::{Mat4, Vec2};
        // Project independently with the same view and lens conventions as the renderer.
        let project = |c: Camera, point: Vec3, (w, h): (u32, u32)| {
            let (w, h) = (w as f32, h as f32);
            let view = Mat4::from_rotation_z(c.roll.to_radians()) * Mat4::look_at_rh(c.eye(), c.center, Vec3::Y);
            let projection = if let Some(height) = c.ortho {
                let y = height * 0.5;
                let x = y * w / h;
                Mat4::orthographic_rh(-x, x, -y, y, 100.0, -100.0)
            } else {
                Mat4::perspective_rh(30f32.to_radians(), w / h, 100.0, 1e-3)
            };
            let p = (projection * view).project_point3(point);
            Vec2::new((1.0 + p.x) * w * 0.5, (1.0 - p.y) * h * 0.5)
        };
        for size in [(320, 640), (1280, 720)] {
            for ortho in [None, Some(2.8)] {
                for roll in [0.0, -29.0, 43.0] {
                    let cam = Camera { center: Vec3::Y, az: 28.0, el: -11.0, distance: 8.5, ortho, roll };
                    let mut nav = Navigation::new(cam);
                    let (right, up) = cam.right_up();
                    let point = cam.center + right * 0.37 - up * 0.14;
                    let pixel = project(cam, point, size);
                    for steps in [2.75, -1.5, -3.0] {
                        assert!(nav.zoom(steps, size, Some((pixel.x, pixel.y))));
                        assert!(project(nav.cam, point, size).distance(pixel) < 0.002);
                    }
                    assert_ne!(nav.cam.center, cam.center);
                    assert_eq!(nav.previous, None);
                    assert_eq!(nav.reference, cam);
                }
            }
        }
    }

    #[test]
    fn wheel_zoom_defaults_to_center_and_limits_extreme_scales() {
        let start = Camera { center: Vec3::Y, az: 23.0, el: 9.0, distance: 32.0, ortho: Some(8.0), roll: 0.0 };
        for anchor in [None, Some((-1.0, -1.0)), Some((640.0, 20.0)), Some((5.0, 480.0)),
            Some((f32::NAN, 10.0)), Some((320.0, 240.0))] {
            let mut nav = Navigation::new(start);
            assert!(nav.zoom(1.0, (640, 480), anchor));
            assert_eq!(nav.cam, Camera { distance: 32.0 * 0.88, ortho: Some(8.0 * 0.88), ..start });
        }
        let mut nav = Navigation::new(start);
        for steps in [0.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(!nav.zoom(steps, (640, 480), Some((4.0, 7.0))));
            assert_eq!(nav.cam, start);
        }
        for (step, distance, height) in [(1.0, 1e-3, 1e-4), (-1.0, 1e7, 1e7)] {
            for _ in 0..256 {
                nav.zoom(step, (0, 0), Some((4.0, 7.0)));
            }
            let bound = Camera { distance, ortho: Some(height), ..start };
            assert_eq!(nav.cam, bound);
            assert!(!nav.zoom(step, (640, 480), Some((4.0, 7.0))));
            let mut extreme = Navigation::new(start);
            assert!(extreme.zoom(step * f32::MAX, (640, 480), None));
            assert_eq!(extreme.cam, bound);
        }

        // Moving the pointer across the window between extreme zooms would
        // otherwise leave the eye and pivot identical in f32.
        let mut nav = Navigation::new(start);
        assert!(nav.zoom(-f32::MAX, (640, 480), Some((4.0, 7.0))));
        let far = nav.cam;
        assert!(!nav.zoom(f32::MAX, (640, 480), Some((625.0, 461.0))));
        assert_eq!(nav.cam, far);
    }

    #[test]
    fn double_click_checks_time_and_logical_distance() {
        let first = Click { at: (20.0, 30.0), time: Instant::now() };
        let next = Click { at: (26.0, 30.0), time: first.time + Duration::from_millis(150) };
        assert!(!first.pairs(next, 1.0));
        assert!(first.pairs(next, 2.0));
        assert!(!first.pairs(Click { at: (90.0, 30.0), ..next }, 2.0));
        assert!(!first.pairs(Click { time: first.time + Duration::from_millis(350), ..first }, 1.0));
    }
}
