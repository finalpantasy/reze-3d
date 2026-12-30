//! `reze film`: finished pictures and frames of a model, by following light on the graphics card.

mod card;
pub mod develop;
mod kept;
mod maps;
mod oidn;
mod scene;
pub mod sky;
mod tree;
mod watch;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use glam::Vec3;
use reze_view::model::Limits;
use reze_view::Compile;
use serde_json::{json, Value};

use card::{Card, Door, Uniforms};
use develop::{Look, Tone};
use scene::{Glass, Scene, Stage};
use tree::Rays;
use sky::{direction, From, Sky, Wish};

pub type Res<T> = Result<T, String>;

pub const FILM_HELP: &str = "reze film FILE.rz|.glb|.gltf --out PICTURE.png [options]
Pictures by following light: bounced light, soft shadows, real reflections and glass. Fastest on a card with ray tracing cores.
  --env sky|studio|FILE  computed sky with sun (default), photo studio, or a light picture (.hdr, .exr)
  --sun AROUND:UP        where the sun stands, in degrees (sky only; default 55 left of the camera, 32 up)
  --haze 1               1 a clear day, 4 a milky one       --clouds 0.35  0 a bare sky, 1 a closed one
  --turn DEG             turns a light picture
  --ev 0                 stops brighter or darker than metered
  --glint AROUND:UP[:20[:10]]   a light seen only in paint, chrome and glass: where, how many degrees wide, how many times as
                         bright as white. It lights nothing and throws no shadow. Up to four times
  --camera AROUND:UP[:METERS]   degrees around from the front (+Z), degrees up, how far. Default 35:9, just fitting
  --eye X,Y,Z --look X,Y,Z      or a camera at a place, looking at another
  --lens 50              focal length in mm on full-frame film (36 mm wide)
  --fstop 4              how far the lens is open: smaller numbers blur what is out of focus; 0 keeps all sharp
  --focus METERS|X:Y     distance in focus, or the place of the picture to focus on (0:0 top left, 1:1 bottom right)
  --zoom PART            fit parts by name, or give X,Y,Z,RADIUS in meters
  --ground concrete|asphalt|plain|photo|none    photo: the light picture's own ground, with shadows on it
  --ground-color R,G,B   0 to 1 each, as light amounts      --ground-rough 0.6
  --glass auto|file|solid    auto: smooth see-through colors mirror like panes; solid: they bend light like a block
  --samples 256          most samples a pixel               --bounces 10    --seconds S  stop adding samples then
  --size 1920x1080       --tone film|agx|plain   --bloom 0.05   --vignette 0.6   --grain 0
  --no-clean             leave the grain in                 --exr  also save the light itself as .exr
Frames:
  --frames N [--fps 24]  N frames, saved as NAME_0001.png and so on
  --clip NAME [--at 0]   an animation of the file; it runs on with the frames
  --orbit DEG            the camera goes this far around over the frames
  --shutter 0.5          part of a frame the shutter is open; what moves blurs. 0 is sharp
  The last line has film.bad: frames with broken light, one flat color, or something there for one frame only
  --draft                allows maps below 4096 pixels on either side and labels the picture a draft
  --card NAME           part of a GPU's name, or software for a CPU Vulkan driver (slow)
Also: --rays auto|cores|tree|flat (how rays are followed; auto: by ray tracing cores, or our own tree without them), --times (where the time went), --no-cache (makes the card's programs and the sky again), --job FILE.json (camera and light, for other programs)";

struct Options {
    file: PathBuf, out: PathBuf, size: (u32, u32), from: From, sun: Option<(f32, f32)>, haze: f32, clouds: f32, turn: f32, ev: f32, raw: bool, glints: Vec<[f32; 4]>,
    camera: (f32, f32), far: Option<f32>, eye: Option<Vec3>, look: Option<Vec3>, lens: f32, fstop: f32, focus: Focus, zoom: Option<String>,
    ground: Option<Ground>, color: Option<Vec3>, rough: Option<f32>, glass: Glass,
    samples: u32, bounces: u32, seconds: Option<f32>, noise: f32, clamp: f32, tone: Tone, bloom: f32, vignette: f32, grain: f32, clean: bool, exr: bool,
    frames: Option<u32>, fps: f32, clip: Option<String>, at: f32, orbit: f32, shutter: f32,
    card: Option<String>, rays: Rays, times: bool, cache: bool, draft: bool, job: Option<PathBuf>, repeat: u32,
}

#[derive(Clone, Copy)]
enum Focus { Auto, Meters(f32), Place(f32, f32) }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ground { None, Plain, Photo, Concrete, Asphalt }

fn number(what: &str, v: &str, lo: f32, hi: f32) -> Res<f32> {
    v.trim().parse::<f32>().ok().filter(|n| (lo..=hi).contains(n)).ok_or(format!("{what} needs a number from {lo} to {hi}, not '{v}'"))
}

fn numbers<const N: usize>(what: &str, v: &str, by: char, lo: f32, hi: f32) -> Res<[f32; N]> {
    let list = v.split(by).map(|p| number(what, p, lo, hi)).collect::<Res<Vec<f32>>>()?;
    list.try_into().map_err(|_| format!("{what} needs {N} numbers with '{by}' between them, not '{v}'"))
}

fn options(args: &[String]) -> Res<Options> {
    let mut o = Options {
        file: PathBuf::new(), out: PathBuf::new(), size: (1920, 1080), from: From::Sky, sun: None, haze: 1.0, clouds: 0.35, turn: 0.0, ev: 0.0, raw: false, glints: Vec::new(),
        camera: (35.0, 9.0), far: None, eye: None, look: None, lens: 50.0, fstop: 4.0, focus: Focus::Auto, zoom: None,
        ground: None, color: None, rough: None, glass: Glass::Auto,
        samples: 256, bounces: 10, seconds: None, noise: 0.004, clamp: 10.0, tone: Tone::Film, bloom: 0.05, vignette: 0.6, grain: 0.0, clean: true, exr: false,
        frames: None, fps: 24.0, clip: None, at: 0.0, orbit: 0.0, shutter: 0.5,
        card: None, rays: Rays::Auto, times: false, cache: true, draft: false, job: None, repeat: 1,
    };
    let mut args = args.iter();
    while let Some(a) = args.next() {
        let mut value = || args.next().cloned().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "-o" | "--out" => o.out = value()?.into(),
            "--env" => o.from = match value()?.as_str() { "sky" => From::Sky, "studio" => From::Studio, f => From::File(f.into()) },
            "--sun" => { let [a, e] = numbers("--sun", &value()?, ':', -3600.0, 3600.0)?; o.sun = Some((a, number("--sun (up)", &e.to_string(), 0.5, 90.0)?)); }
            "--haze" => o.haze = number(a, &value()?, 0.0, 30.0)?,
            "--clouds" => o.clouds = number(a, &value()?, 0.0, 1.0)?,
            "--turn" => o.turn = number(a, &value()?, -3600.0, 3600.0)?,
            "--ev" => o.ev = number(a, &value()?, -20.0, 20.0)?,
            "--raw-light" => o.raw = true,
            "--glint" => {
                let v = value()?;
                let p = v.split(':').map(|p| number("--glint", p, -1e6, 1e6)).collect::<Res<Vec<f32>>>()?;
                let g = [p[0], p.get(1).copied().unwrap_or(0.0), p.get(2).copied().unwrap_or(20.0), p.get(3).copied().unwrap_or(10.0)];
                if !(2..=4).contains(&p.len()) || g[1].abs() > 90.0 || !(1.0..=120.0).contains(&g[2]) || g[3] <= 0.0 { return Err(format!("--glint needs AROUND:UP, then how wide (1 to 120 degrees) and how bright if you like, such as 60:40:20:10, not '{v}'")); }
                if o.glints.len() == 4 { return Err("--glint: at most four".into()); }
                o.glints.push(g);
            }
            "--camera" => {
                let v = value()?;
                let p = v.split(':').map(|p| number("--camera", p, -1e6, 1e6)).collect::<Res<Vec<f32>>>()?;
                if !(2..=3).contains(&p.len()) || p[1].abs() > 90.0 || p.get(2).is_some_and(|d| *d <= 0.0) { return Err(format!("--camera needs AROUND:UP or AROUND:UP:METERS, like 35:9, not '{v}'")); }
                (o.camera, o.far) = ((p[0], p[1]), p.get(2).copied());
            }
            "--eye" => o.eye = Some(numbers::<3>(a, &value()?, ',', -1e6, 1e6)?.into()),
            "--look" => o.look = Some(numbers::<3>(a, &value()?, ',', -1e6, 1e6)?.into()),
            "--lens" => o.lens = number(a, &value()?, 4.0, 2000.0)?,
            "--fstop" => o.fstop = number(a, &value()?, 0.0, 1000.0)?,
            "--focus" => { let v = value()?; o.focus = if v.contains(':') { let [x, y] = numbers("--focus", &v, ':', 0.0, 1.0)?; Focus::Place(x, y) } else { Focus::Meters(number(a, &v, 1e-4, 1e6)?) }; }
            "--zoom" => o.zoom = Some(value()?),
            "--ground" => o.ground = Some(match value()?.as_str() { "none" => Ground::None, "plain" => Ground::Plain, "photo" => Ground::Photo, "concrete" => Ground::Concrete, "asphalt" => Ground::Asphalt, v => return Err(format!("--ground is concrete, asphalt, plain, photo or none, not '{v}'")) }),
            "--ground-color" => o.color = Some(numbers::<3>(a, &value()?, ',', 0.0, 1.0)?.into()),
            "--ground-rough" => o.rough = Some(number(a, &value()?, 0.0, 1.0)?),
            "--glass" => o.glass = match value()?.as_str() { "auto" => Glass::Auto, "file" => Glass::File, "solid" => Glass::Solid, v => return Err(format!("--glass is auto, file or solid, not '{v}'")) },
            "--samples" => o.samples = number(a, &value()?, 1.0, 65536.0)? as u32,
            "--bounces" => o.bounces = number(a, &value()?, 0.0, 64.0)? as u32,
            "--seconds" => o.seconds = Some(number(a, &value()?, 0.01, 1e6)?),
            "--noise" => o.noise = number(a, &value()?, 0.0, 1.0)?,
            "--clamp" => o.clamp = number(a, &value()?, 0.01, 1e6)?,
            "--size" => { let v = value()?; let side = |s: &str| s.parse::<u32>().ok().filter(|n| (16..=8192).contains(n)); o.size = v.split_once('x').and_then(|(w, h)| Some((side(w)?, side(h)?))).ok_or(format!("--size needs WIDTHxHEIGHT from 16x16 to 8192x8192, not '{v}'"))?; }
            "--tone" => o.tone = match value()?.as_str() { "film" => Tone::Film, "agx" => Tone::Agx, "plain" => Tone::Plain, v => return Err(format!("--tone is film, agx or plain, not '{v}'")) },
            "--bloom" => o.bloom = number(a, &value()?, 0.0, 1.0)?,
            "--vignette" => o.vignette = number(a, &value()?, 0.0, 4.0)?,
            "--grain" => o.grain = number(a, &value()?, 0.0, 10.0)?,
            "--no-clean" => o.clean = false,
            "--exr" => o.exr = true,
            "--frames" => o.frames = Some(number(a, &value()?, 1.0, 1e6)? as u32),
            "--fps" => o.fps = number(a, &value()?, 0.1, 1000.0)?,
            "--clip" => o.clip = Some(value()?),
            "--at" => o.at = number(a, &value()?, 0.0, 1e6)?,
            "--orbit" => o.orbit = number(a, &value()?, -36000.0, 36000.0)?,
            "--shutter" => o.shutter = number(a, &value()?, 0.0, 1.0)?,
            "--card" => o.card = Some(value()?),
            "--rays" => o.rays = match value()?.as_str() { "auto" => Rays::Auto, "cores" => Rays::Cores, "tree" => Rays::Tree, "flat" => Rays::Flat, v => return Err(format!("--rays is auto, cores, tree or flat, not '{v}'")) },
            "--times" => o.times = true,
            "--no-cache" => o.cache = false,
            "--draft" => o.draft = true,
            "--job" => o.job = Some(value()?.into()),
            "--repeat" => o.repeat = number(a, &value()?, 1.0, 1000.0)? as u32,
            _ if a.starts_with('-') => return Err(format!("unknown option {a}")),
            _ if o.file.as_os_str().is_empty() => o.file = a.into(),
            _ => return Err(format!("one file at a time; '{a}' is a second one")),
        }
    }
    if o.file.as_os_str().is_empty() { return Err("give a file: .rz, .glb or .gltf".into()); }
    if !o.out.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) { return Err("say where the picture goes: --out PICTURE.png".into()); }
    reze_files::used(&o.file);
    reze_files::check(&o.out).map_err(|e| e.to_string())?;
    if o.sun.is_some() && o.from != From::Sky { return Err("--sun goes with --env sky; turn a light picture with --turn".into()); }
    if o.ground == Some(Ground::Photo) && !matches!(o.from, From::File(_)) { return Err("--ground photo needs a light picture: --env FILE.hdr".into()); }
    if o.look.is_some() && o.eye.is_none() { return Err("--look goes with --eye".into()); }
    Ok(o)
}

struct Camera { eye: Vec3, fwd: Vec3, right: Vec3, up: Vec3, /** half the picture's width at distance 1 */ half: f32 }

impl Camera {
    fn toward(eye: Vec3, fwd: Vec3, lens: f32) -> Camera {
        let fwd = fwd.normalize_or(Vec3::NEG_Z);
        let right = fwd.cross(if fwd.y.abs() > 0.9999 { Vec3::NEG_Z } else { Vec3::Y }).normalize();
        Camera { eye, fwd, right, up: right.cross(fwd), half: 18.0 / lens }
    }

    /// Stands back just as far as all these points need, and moves sideways so they sit in the middle.
    fn fit(points: &[Vec3], (az, el): (f32, f32), far: Option<f32>, lens: f32, aspect: f32) -> Camera {
        let back = direction(az, el);
        let c = Camera::toward(Vec3::ZERO, -back, lens);
        let (tx, ty) = (c.half * 0.88, c.half / aspect * 0.86);
        // Four planes through the eye, one along each side of the picture: how far out the points push each.
        let push = |n: Vec3| points.iter().map(|p| p.dot(n)).fold(f32::NEG_INFINITY, f32::max);
        let (r, l) = (push(c.right - c.fwd * tx), push(-c.right - c.fwd * tx));
        let (u, d) = (push(c.up - c.fwd * ty), push(-c.up - c.fwd * ty));
        let (sx, sy) = ((r - l) * 0.5, (u - d) * 0.5);
        let z = (-(r + l) * 0.5 / tx).min(-(u + d) * 0.5 / ty);
        let mut eye = c.right * sx + c.up * sy + c.fwd * z;
        if let Some(m) = far {
            let b = points.iter().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |a, p| (a.0.min(*p), a.1.max(*p)));
            eye += c.fwd * (((b.0 + b.1) * 0.5 - eye).dot(c.fwd) - m);
        }
        Camera { eye, ..c }
    }
}

fn moment(s: &Scene, clip: &Option<String>, at: f32) -> Res<Option<(usize, f32)>> {
    s.model.clip_moment(clip.as_deref(), at, !s.still)
}

/// The corners of the boxes of what the camera should take in.
fn points(s: &Scene, zoom: &Option<String>) -> Res<Vec<Vec3>> {
    let hit = zoom.as_ref().map(|z| s.model.find(z));
    let all: Vec<Vec3> = s.pose.placed.iter().zip(&s.pose.boxes).filter(|(p, b)| !b.is_empty() && hit.as_ref().is_none_or(|h| h[p.node as usize])).flat_map(|(_, b)| b.corners()).collect();
    if all.is_empty() {
        // MCP sends a region for a mesh or material without a matching part.
        // Keep existing part names first, even when they contain commas.
        if let Some(region) = zoom.as_deref().filter(|v| v.contains(',')) {
            if let Ok([x, y, z, radius]) = numbers::<4>("--zoom", region, ',', -1e6, 1e6) {
                let center = Vec3::new(x, y, z);
                let r = radius.abs().max(1e-4);
                let bounds = reze_view::model::Bounds { lo: center - r, hi: center + r };
                return Ok(bounds.corners().to_vec());
            }
        }
        let mut names = s.model.names();
        names.dedup();
        return Err(format!("no part named '{}'; the file has: {}", zoom.as_deref().unwrap_or(""), names[..names.len().min(40)].join(", ")));
    }
    Ok(all)
}

pub fn cmd_film(args: &[String], compile: Compile) -> i32 {
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{FILM_HELP}");
        return if args.is_empty() { 2 } else { 0 };
    }
    match film(args, compile, &mut None, &mut |j| println!("{j}")) {
        Ok(()) => 0,
        Err(e) => { eprintln!("{e}"); 1 }
    }
}

/// Draws as `reze film` does with each of these lists of arguments, on a card opened once, and gives what that
/// would print, one for each picture.
pub fn film_told(all: &[Vec<String>], compile: Compile) -> Res<Vec<Value>> {
    let (mut kit, mut told) = (None, Vec::new());
    for args in all { film(args, compile, &mut kit, &mut |j| told.push(j))?; }
    Ok(told)
}

/// The scene, or the thread that readies it for a later moment.
enum Later { Here(Scene), Ahead(Option<f32>, std::thread::JoinHandle<Res<(Scene, Stage)>>) }

impl Later {
    fn ahead(mut scene: Scene, when: Option<f32>, door: &Door, clip: &Option<String>) -> Later {
        let (door, clip) = (door.clone(), clip.clone());
        Later::Ahead(when, std::thread::spawn(move || {
            let at = moment(&scene, &clip, when.unwrap_or(0.0))?;
            let stage = scene.send(&door, at)?;
            Ok((scene, stage))
        }))
    }

    /// The scene and what the card draws of it at `when`.
    fn take(self, when: Option<f32>, door: &Door, clip: &Option<String>) -> Res<(Scene, Stage)> {
        let mut scene = match self {
            Later::Here(s) => s,
            Later::Ahead(w, t) => { let (s, stage) = done(t)?; if w == when { return Ok((s, stage)); } s }
        };
        let at = moment(&scene, clip, when.unwrap_or(0.0))?;
        let stage = scene.send(door, at)?;
        Ok((scene, stage))
    }
}

fn done<T>(t: std::thread::JoinHandle<Res<T>>) -> Res<T> { t.join().map_err(|_| "a part of the work stopped by itself")? }

/// What takes long to open and serves any picture.
struct Kit { card: Card, prefer: Option<String>, rays: Rays, cleaner: Option<oidn::Cleaner> }

fn film(args: &[String], compile: Compile, kit: &mut Option<Kit>, say: &mut dyn FnMut(Value)) -> Res<()> {
    let start = Instant::now();
    let o = options(args)?;
    let tell = |what: &str| if o.times { eprintln!("{:8.1} ms  {what}", start.elapsed().as_secs_f64() * 1e3) };
    let (w, h) = o.size;
    let mut wish = Wish { from: o.from.clone(), sun: o.sun, haze: o.haze, clouds: o.clouds, turn: o.turn, stops: o.ev, az: o.camera.0, raw: o.raw };
    if let (Some(e), Some(l)) = (o.eye, o.look) { wish.az = (e - l).x.atan2((e - l).z).to_degrees(); }
    let held = kit.take().filter(|k| k.rays == o.rays && k.prefer == o.card);
    let (card, sky, cleaner, scene) = std::thread::scope(|s| {
        let card = held.is_none().then(|| s.spawn(|| { let c = Card::start(o.card.as_deref(), o.rays, reze_files::cache_folder().filter(|_| o.cache).as_deref()); tell("card ready"); c }));
        let sky = s.spawn(|| { let s = Sky::new(&wish, reze_files::cache_folder().filter(|_| o.cache).as_deref()); tell("light ready"); s });
        let scene = (|| {
            let bytes = reze_view::read(&o.file, compile)?;
            let dir = o.file.parent().unwrap_or(Path::new(""));
            let doc = reze_view::gltf::Doc::parse(bytes, dir).map_err(|e| format!("{}: {e}", o.file.display()))?;
            let small = maps::too_small(&doc, dir);
            if !small.is_empty() && !o.draft { return Err(format!("{}: {} of its maps are below 4096 pixels on a side or of unknown size ({}{}); make them full size, or add --draft to call the picture a draft", o.file.display(), small.len(), small.iter().take(4).cloned().collect::<Vec<_>>().join(", "), if small.len() > 4 { ", ..." } else { "" })); }
            let limits = Limits { texture_pixels: 8192, texture_bytes: 3 << 30, model_bytes: u64::MAX };
            Scene::from_doc(doc, dir, limits, o.glass).map_err(|e| format!("{}: {e}", o.file.display()))
        })();
        tell("model read");
        let (card, cleaner) = match (card, held) {
            (Some(card), _) => {
                let card = card.join().map_err(|_| "starting the card failed".to_string())?;
                let cleaner = match &card { Ok(c) if o.clean => Some(oidn::Cleaner::new(&c.pci)), _ => None };
                (card, cleaner)
            }
            (None, Some(k)) => (Ok(k.card), k.cleaner.map(Ok)),
            (None, None) => unreachable!("one of the two is there"),
        };
        tell("noise cleaner ready");
        Ok::<_, String>((card?, sky.join().map_err(|_| "making the light failed".to_string())??, cleaner, scene?))
    })?;
    let (mut card, mut scene) = (card, scene);
    card.door.begun = o.times.then_some(start);
    scene.still = o.clip.is_none() || o.frames.unwrap_or(1) == 1;
    let mut cleaner: Option<oidn::Cleaner> = match cleaner { Some(Ok(c)) => Some(c), Some(Err(e)) => { scene.notes.push(format!("not cleaned of grain: {e}")); None } None => None };
    scene.notes.extend(sky.notes.iter().cloned());
    // The file's lamps next to a sun of 1000 W/m2, as the light meter set this one.
    scene.scale_lamps(if o.raw { 1.0 } else { std::f32::consts::PI / 1000.0 * 6.0 });

    scene.at(moment(&scene, &o.clip, o.at)?)?;
    let lowest = scene.bounds.lo.y;
    let middle = scene.bounds.center();
    let size = scene.bounds.size().length();
    let ground = o.ground.unwrap_or(match o.from { From::Sky => Ground::Concrete, From::Studio => Ground::Plain, From::File(_) => Ground::Photo });
    let (color, rough) = match (ground, &o.from) {
        (Ground::Concrete, _) => (Vec3::new(0.33, 0.315, 0.29), 0.72),
        (Ground::Asphalt, _) => (Vec3::new(0.062, 0.061, 0.06), 0.68),
        (_, From::Studio) => (Vec3::new(0.2, 0.205, 0.215), 0.9),
        _ => (Vec3::splat(0.18), 0.8),
    };
    let (color, rough) = (o.color.unwrap_or(color), o.rough.unwrap_or(rough));
    card.set_sky(&sky, matches!(ground, Ground::Plain | Ground::Concrete | Ground::Asphalt))?;
    let frames = o.frames.unwrap_or(1);
    let (lens_m, aspect) = (o.lens * 1e-3, w as f32 / h as f32);
    let fitted = points(&scene, &o.zoom)?;
    let at_time = |t: f32| -> Camera {
        // `t`: 0 to 1 over the frames.
        let turn = o.orbit * t;
        if let Some(e) = o.eye {
            let to = o.look.unwrap_or(middle);
            return Camera::toward(to + glam::Quat::from_rotation_y(turn.to_radians()) * (e - to), glam::Quat::from_rotation_y(turn.to_radians()) * (to - e), o.lens);
        }
        if o.orbit != 0.0 {
            // As far away as the widest side needs, so that the model does not grow and shrink.
            let far = o.far.unwrap_or_else(|| (0..12).map(|k| (Camera::fit(&fitted, (o.camera.0 + o.orbit * k as f32 / 12.0, o.camera.1), None, o.lens, aspect).eye - middle).length()).fold(0.0, f32::max));
            let back = direction(o.camera.0 + turn, o.camera.1);
            return Camera::toward(middle + back * far, -back, o.lens);
        }
        Camera::fit(&fitted, o.camera, o.far, o.lens, aspect)
    };
    let uniforms = |c: &Camera| Uniforms {
        eye: c.eye.into(), fwd: c.fwd.into(), right: (c.right * c.half).into(), up: (c.up * c.half / aspect).into(), spread: 2.0 * c.half / w as f32,
        ground: lowest, size: [w, h], rows: h, min_samples: (o.samples / 4).clamp(16, 64), noise: o.noise, bounces: o.bounces,
        ground_kind: match ground { Ground::None => 0, Ground::Plain => 1, Ground::Photo => 2, Ground::Concrete => 3, Ground::Asphalt => 4 },
        sky_up: sky::lum(sky.up), clamp_to: o.clamp, env_height: (size * 0.22).clamp(1.2, 12.0), sun_half: sky.sun.map_or(0.0, |s| s.half),
        haze: if o.from == From::Studio { 0.0 } else { 1.0 / 3000.0 }, sun_dir: sky.sun.map_or(Vec3::Y, |s| s.dir).into(), sun: sky.sun.map_or(Vec3::ZERO, |s| s.light).into(),
        backdrop: (o.from == From::Studio && ground == Ground::Plain) as u32, fade: match ground { Ground::Photo => (size * 2.2).max((c.eye - middle).length() * 1.6).max((size * 0.22).clamp(1.2, 12.0) * 14.0), Ground::Concrete | Ground::Asphalt => (size * 3.0).max(25.0), _ => size * 5.0 }, floor: [color.x, color.y, color.z, rough], middle: middle.into(), blades: 7,
        glints: std::array::from_fn(|i| o.glints.get(i).map_or([0.0; 4], |g| { let d = sky::direction(g[0], g[1]); [d.x, d.y, d.z, (g[2] * 0.5).to_radians().cos()] })),
        glint_light: std::array::from_fn(|i| o.glints.get(i).map_or(0.0, |g| g[3] * sky::lum(sky.up) / std::f32::consts::PI)), ..Default::default()
    };
    if let Some(f) = &o.job { write_job(f, &o, &at_time(0.0), &sky, ground, color, rough, lowest)?; }

    let focus = |card: &mut Card, scene: &Stage, c: &Camera| -> Res<f32> {
        let near = (middle - c.eye).dot(c.fwd).max(size * 0.01);
        let u = uniforms(c);
        Ok(match o.focus {
            Focus::Meters(m) => m,
            Focus::Place(x, y) => card.distance(scene, &u, x, y)?.ok_or("there is nothing at that place to --focus on")?,
            Focus::Auto => {
                // The nearest of a few places around the middle.
                let mut best = f32::INFINITY;
                for (x, y) in [(0.5, 0.5), (0.42, 0.5), (0.58, 0.5), (0.5, 0.42), (0.5, 0.6), (0.36, 0.55), (0.64, 0.55)] { if let Some(d) = card.distance(scene, &u, x, y)? { best = best.min(d); } }
                if best.is_finite() { best } else { near }
            }
        })
    };
    let stem = o.out.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let moves = frames > 1 && o.shutter > 0.0 && (o.clip.is_some() || o.orbit != 0.0);
    let steps = if moves { o.samples.clamp(1, 16) } else { 1 };
    // How far into frame `n` its step `k` is, and the moment of the clip it shows.
    let part = |k: u32| if moves { (k as f32 + 0.5) / steps as f32 * o.shutter } else { 0.0 };
    let when = |n: u32, k: u32| o.clip.as_ref().map(|_| o.at + (n as f32 + part(k)) / o.fps);
    // Shapes that bend are made ready for the next step while the card draws this one, and a frame is cleaned and
    // saved while the next is drawn.
    let mut scene = Later::Here(scene);
    let mut stage: Option<(Option<f32>, Stage)> = None;
    let mut last_one: Option<std::thread::JoinHandle<Res<(Option<oidn::Cleaner>, Value, watch::Glance)>>> = None;
    let mut seen = Vec::new();
    for turn in 0..frames * o.repeat {
        let n = turn % frames;
        let begun = Instant::now();
        let mut held = 0;
        let mut last = Uniforms::default();
        let mut half = 0.36;
        let mut far = None;
        for k in 0..steps {
            let now = when(n, k);
            if stage.as_ref().is_none_or(|s| s.0 != now) {
                let (s, ready) = scene.take(now, &card.door, &o.clip)?;
                stage = Some((now, ready));
                if turn == 0 && k == 0 { tell("model on the card"); }
                let next = if k + 1 < steps { Some((n, k + 1)) } else if turn + 1 < frames * o.repeat { Some(((turn + 1) % frames, 0)) } else { None };
                let next = next.map(|(n, k)| when(n, k)).filter(|w| *w != now && s.bends);
                scene = match next { Some(w) => Later::ahead(s, w, &card.door, &o.clip), None => Later::Here(s) };
            }
            let stage = &stage.as_ref().unwrap().1;
            let c = at_time((n as f32 + part(k)) / frames as f32);
            half = c.half;
            let mut u = uniforms(&c);
            if o.fstop > 0.0 {
                let f = match far { Some(f) => f, None => { let f = focus(&mut card, stage, &c)?; far = Some(f); f } };
                (u.focus, u.lens) = (f, lens_m / o.fstop * 0.5);
            }
            // Pixels cannot stop early when each step of the shutter adds something new.
            if moves { u.min_samples = u32::MAX; }
            let count = o.samples * (k + 1) / steps - o.samples * k / steps;
            held = card.expose(stage, &u, held, count, o.seconds.map(|s| begun + Duration::from_secs_f32(s)))?;
            last = u;
        }
        let traced = begun.elapsed();
        let stage = &stage.as_ref().unwrap().1;
        let planes = card.take(stage, &last)?;
        if turn == 0 { card.keep(); }
        if let Some(f) = last_one.take() { let (c, j, g) = done(f)?; cleaner = c; seen.push(g); say(j); }
        let to = if o.frames.is_some() { o.out.with_file_name(format!("{stem}_{:04}.png", n + 1)) } else { o.out.clone() };
        let look = Look { tone: o.tone, bloom: o.bloom, vignette: o.vignette, grain: o.grain, half, seed: n };
        let mut j = json!({ "file": to.to_string_lossy().replace('\\', "/"), "width": w, "height": h, "samples": held, "triangles": stage.triangles, "model_mb": stage.bytes >> 20, "card": card.name });
        if card.rays != Rays::Cores { j["rays"] = json!(if stage.flat { "flat" } else { "tree" }); }
        if o.draft { j["draft"] = json!(true); }
        if o.fstop > 0.0 { j["focus_m"] = json!((far.unwrap_or(0.0) * 1000.0).round() / 1000.0); }
        let mut notes = if turn == 0 { stage.notes.clone() } else { Vec::new() };
        let (exr, mut wipe) = (o.exr, cleaner.take());
        let finish = std::thread::spawn(move || {
            let from = Instant::now();
            let mut clean = None;
            if let Some(c) = &mut wipe {
                match c.clean(w as usize, h as usize, &planes) { Ok(d) => clean = Some(d), Err(e) => { notes.push(format!("not cleaned of grain: {e}")); wipe = None; } }
            }
            let cleaned = from.elapsed();
            let mut px = develop::from_halves(clean.as_deref().unwrap_or(&planes[..w as usize * h as usize * 8]));
            if let Some(d) = to.parent().filter(|d| !d.as_os_str().is_empty()) { std::fs::create_dir_all(d).map_err(|e| format!("cannot make {}: {e}", d.display()))?; }
            if exr { save_exr(&to.with_extension("exr"), w, h, &px)?; }
            let rgb = develop::develop(w as usize, h as usize, &mut px, &look);
            save_png(&to, w, h, &rgb)?;
            let glance = watch::glance(w as usize, h as usize, clean.as_deref().unwrap_or(&planes), &rgb);
            let ms = |d: Duration| json!((d.as_secs_f64() * 1e4).round() / 10.0);
            (j["ms"], j["trace_ms"], j["clean_ms"], j["since_start_ms"]) = (ms(begun.elapsed()), ms(traced), ms(cleaned), ms(start.elapsed()));
            if let Some(c) = &wipe { if !c.on_card { j["cleaned_on"] = json!("processor"); } }
            if !notes.is_empty() { j["notes"] = json!(notes); }
            Ok((wipe, j, glance))
        });
        last_one = Some(finish);
        // Repeats are for measuring: each has the computer for itself.
        if o.repeat > 1 || turn + 1 == frames * o.repeat {
            let (c, mut j, g) = done(last_one.take().unwrap())?;
            cleaner = c;
            seen.push(g);
            // the last frame also tells what a look over all of them found
            if o.frames.is_some() && o.repeat == 1 {
                let film = watch::over(&seen, o.fps, o.clip.is_some() || o.orbit != 0.0);
                for b in film["bad"].as_array().into_iter().flatten().take(10) {
                    eprintln!("look at frame {} ({} s): {}", b["frame"], b["second"], b["why"].as_str().unwrap_or_default());
                }
                if let Some(s) = film["still"].as_str() { eprintln!("{s}"); }
                j["film"] = film;
            }
            say(j);
        }
    }
    *kit = Some(Kit { card, prefer: o.card, rays: o.rays, cleaner });
    Ok(())
}

/// Everything another program needs to draw the same picture. Meters, Y up; light as given here.
#[allow(clippy::too_many_arguments)]
fn write_job(to: &Path, o: &Options, c: &Camera, sky: &Sky, ground: Ground, color: Vec3, rough: f32, lowest: f32) -> Res<()> {
    let env = to.with_extension("env.exr");
    if let Some(d) = to.parent().filter(|d| !d.as_os_str().is_empty()) { std::fs::create_dir_all(d).map_err(|e| format!("cannot make {}: {e}", d.display()))?; }
    save_exr(&env, sky.w as u32, sky.h as u32, &sky.px)?;
    let a = |v: Vec3| json!([v.x, v.y, v.z]);
    let j: Value = json!({
        "file": std::path::absolute(&o.file).unwrap_or_default().to_string_lossy(), "env": std::path::absolute(&env).unwrap_or_default().to_string_lossy(), "size": [o.size.0, o.size.1],
        "eye": a(c.eye), "right": a(c.right), "up": a(c.up), "fwd": a(c.fwd), "lens_mm": o.lens, "fstop": o.fstop,
        "sun": sky.sun.map(|s| json!({ "dir": a(s.dir), "half_angle": s.half, "light": a(s.light) })),
        "ground": (ground != Ground::None).then(|| json!({ "y": lowest, "color": a(color), "rough": rough })), "samples": o.samples, "bounces": o.bounces,
    });
    reze_files::write(to, j.to_string()).map_err(|e| format!("cannot write {}: {e}", to.display()))
}

fn save_exr(to: &Path, w: u32, h: u32, px: &[Vec3]) -> Res<()> {
    let raw: Vec<f32> = px.iter().flat_map(|p| p.to_array()).collect();
    let bad = |e: std::io::Error| format!("cannot write {}: {e}", to.display());
    let out = reze_files::Out::new(to).map_err(bad)?;
    image::Rgb32FImage::from_raw(w, h, raw).ok_or("picture size")?.save_with_format(out.path(), image::ImageFormat::OpenExr).map_err(|e| format!("cannot write {}: {e}", to.display()))?;
    out.done().map_err(bad)
}

pub fn save_png(to: &Path, w: u32, h: u32, rgb: &[u8]) -> Res<()> {
    let bad = |e: String| format!("cannot write {}: {e}", to.display());
    let mut data = Vec::with_capacity(rgb.len() / 2);
    let mut e = png::Encoder::new(&mut data, w, h);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    e.set_compression(png::Compression::Fast);
    e.set_filter(png::Filter::Sub);
    e.write_header().and_then(|mut wr| wr.write_image_data(rgb)).map_err(|e| bad(e.to_string()))?;
    reze_files::write(to, data).map_err(|e| bad(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fitted_camera_takes_everything_in_and_no_more() {
        let box_ = reze_view::model::Bounds { lo: Vec3::new(-1.0, 0.0, -4.0), hi: Vec3::new(1.0, 3.0, 4.0) }.corners();
        for (az, el) in [(0.0, 0.0), (35.0, 9.0), (120.0, 60.0), (200.0, -20.0)] {
            let c = Camera::fit(&box_, (az, el), None, 50.0, 16.0 / 9.0);
            let seen: Vec<(f32, f32)> = box_.iter().map(|p| { let d = *p - c.eye; let z = d.dot(c.fwd); assert!(z > 0.0); (d.dot(c.right) / z / c.half, d.dot(c.up) / z / c.half * 16.0 / 9.0) }).collect();
            let most = seen.iter().map(|(x, y)| x.abs().max(y.abs())).fold(0.0, f32::max);
            assert!((0.8..=0.881).contains(&most), "{az}:{el} {most}");
        }
    }

    #[test]
    fn options_say_what_is_wrong() {
        let run = |a: &str| options(&a.split(' ').map(String::from).collect::<Vec<_>>()).err().unwrap_or_default();
        assert_eq!(run("a.glb --out b.png --camera 30:10 --env studio"), "");
        assert!(run("a.glb --out b.jpg").contains(".png"));
        assert!(run("a.glb --out b.png --camera 30").contains("AROUND:UP"));
        assert!(run("a.glb --out b.png --env studio --sun 1:20").contains("--sun"));
        assert!(run("a.glb --out b.png --ground photo").contains("light picture"));
    }
}
