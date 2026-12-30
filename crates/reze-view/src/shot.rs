//! `reze shot`: pictures without a window.

use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::json;

use crate::gltf::Res;
use crate::gpu::{self, Camera, Gpu, Look, Scene, Target};
use crate::model::{Bounds, Limits, Model};
use crate::sky::{Light, Sky};
use crate::text::Picture;
use crate::Compile;

mod hdr;
mod ids;

/// Options that `shot` and `view` share.
#[derive(Clone)]
pub struct Options {
    pub file: PathBuf,
    pub size: (u32, u32),
    pub views: Vec<(f32, f32)>,
    pub clip: Option<String>,
    pub at: f32,
    pub zoom: Option<String>,
    pub ortho: Option<f32>,
    pub look: Look,
    pub light: Light,
    pub vram: u64,
    pub texture_pixels: u32,
    pub card: Option<String>,
    pub times: bool,
}

pub const SHOT_HELP: &str = "reze shot FILE.rz|.glb|.gltf -o PICTURE.png [options]
  --views 35:25,215:20   where to look from: degrees around from the front (+Z), degrees up. Default 35:25
  --size 1280x720        16x16 to 8192x8192
  --sheet                all views in one picture, with their names
  --clip NAME --at 0.5   one moment of an animation, in seconds (name or number from 0)
  --zoom PART            close up: a part's name or words of it, or x,y,z,radius in meters
  --ortho METERS         parallel rays; the height the picture covers
  --camera FILE.json     the view, scale and picture size of a drawing (report.json of reze measure-ref --axes --origin .. -o FOLDER)
  --light studio|day     soft studio (default), or open sky with a sun
  --env FILE.hdr         light from a Radiance panorama's upper half, scaled by --bright
  --passes id            exact RGB per part on black, names and RGB in JSON output
  --sun AROUND:UP        where the sun or key light stands      --bright 1.0  how strong all light is
  --clay | --wire        shapes only in gray | triangle edges on top
  --no-ground            no shade under the model
  --quality 1..8         passes per picture, times 16 (default 4)
  --vram MB              most card memory to use (default 1000)
  --texture-max 512|1k|2k|4k|8k|16k  longest texture edge (default 4k, subject to card and memory limits)
  --card NAME            part of a GPU's name, or software for a CPU Vulkan driver (slow)
  --times                where the time went, on stderr
  --notes                every note about the model's pictures, one line each
  --bench N              also draw N frames of one pass and tell their time";


pub(crate) fn number(what: &str, v: &str, lo: f32, hi: f32) -> Res<f32> {
    v.trim().parse::<f32>().ok().filter(|n| (lo..=hi).contains(n)).ok_or(format!("{what} needs a number from {lo} to {hi}, not '{v}'"))
}

fn angles(what: &str, v: &str) -> Res<(f32, f32)> {
    let (a, e) = v.split_once(':').ok_or(format!("{what} needs AROUND:UP in degrees, like 35:25, not '{v}'"))?;
    Ok((number(what, a, -3600.0, 3600.0)?, number(what, e, -90.0, 90.0)?))
}

pub(crate) fn size(v: &str) -> Res<(u32, u32)> {
    let side = |s: &str| s.parse::<u32>().ok().filter(|n| (16..=8192).contains(n));
    v.split_once('x').and_then(|(w, h)| Some((side(w)?, side(h)?))).ok_or(format!("--size needs WIDTHxHEIGHT from 16x16 to 8192x8192, not '{v}'"))
}

/// Reads the shared options; `own` gets the others and says whether it knew them.
pub(crate) fn options(args: &[String], mut own: impl FnMut(&str, &mut dyn FnMut() -> Res<String>) -> Res<bool>) -> Res<Options> {
    let mut o = Options {
        file: PathBuf::new(),
        size: (1280, 720),
        views: Vec::new(),
        clip: None,
        at: 0.0,
        zoom: None,
        ortho: None,
        look: Look { floor: true, ..Default::default() },
        light: Light::default(),
        vram: 1000 << 20,
        texture_pixels: 4096,
        card: None,
        times: false,
    };
    let mut args = args.iter();
    while let Some(a) = args.next() {
        let mut value = || args.next().cloned().ok_or(format!("{a} needs a value"));
        if own(a, &mut value)? {
            continue;
        }
        match a.as_str() {
            "--views" | "--view" => o.views = value()?.split(',').map(|v| angles(a, v)).collect::<Res<_>>()?,
            "--size" => o.size = size(&value()?)?,
            "--clip" => o.clip = Some(value()?),
            "--at" => o.at = number(a, &value()?, 0.0, 1e6)?,
            "--zoom" => o.zoom = Some(value()?),
            "--ortho" => o.ortho = Some(number(a, &value()?, 1e-4, 1e6)?),
            "--clay" => o.look.clay = true,
            "--wire" => o.look.wire = true,
            "--no-ground" => o.look.floor = false,
            "--light" => o.light.day = match value()?.as_str() {
                "studio" => false,
                "day" => true,
                v => return Err(format!("--light is studio or day, not '{v}'")),
            },
            "--sun" => o.light.sun = Some(angles(a, &value()?)?),
            "--bright" => o.light.strength = number(a, &value()?, 0.0, 100.0)?,
            "--vram" => o.vram = (number(a, &value()?, 150.0, 1e6)? as u64) << 20,
            "--texture-max" => o.texture_pixels = match value()?.as_str() {
                "512" => 512, "1k" => 1024, "2k" => 2048, "4k" => 4096,
                "8k" => 8192, "16k" => 16384,
                v => return Err(format!("--texture-max takes 512, 1k, 2k, 4k, 8k or 16k, not '{v}'")),
            },
            "--card" => o.card = Some(value()?),
            "--times" => o.times = true,
            _ if a.starts_with('-') => return Err(format!("unknown option {a}")),
            _ if o.file.as_os_str().is_empty() => o.file = a.into(),
            _ => return Err(format!("one file at a time; '{a}' is a second one")),
        }
    }
    if o.file.as_os_str().is_empty() {
        return Err("give a file: .rz, .glb or .gltf".into());
    }
    if o.views.is_empty() {
        o.views.push((35.0, 25.0));
    }
    Ok(o)
}

/// Shadow size and what is left for the model, for the memory limit.
/// Available means additional usable bytes per the OS process budget, never
/// the physical card's total free memory. Unknown uses configured --vram only.
pub(crate) fn budget_with_available(o: &Options, available: Option<u64>) -> Res<(u32, Limits)> {
    let allowance = available.map_or(o.vram, |n| n.min(o.vram));
    for edge in [1024, 512, 256] {
        let used = gpu::overhead(edge, o.size.0, o.size.1);
        if used + (40 << 20) <= allowance && (used < allowance / 2 || edge == 256) {
            return Ok((edge, Limits { texture_pixels: o.texture_pixels, texture_bytes: allowance - used, model_bytes: allowance - used }));
        }
    }
    Err(format!("card allowance {} MB is too little for {}x{}; configured --vram {} MB; need at least {} MB", allowance >> 20, o.size.0, o.size.1, o.vram >> 20, (gpu::overhead(256,o.size.0,o.size.1) >> 20)+41))
}
pub(crate) fn budget(o:&Options)->Res<(u32,Limits)> { budget_with_available(o,None) }

pub(crate) fn headroom(gpu:&Gpu)->Option<u64> {
    gpu.memory().map(|(current,budget)| budget.saturating_sub(current))
}
fn smaller_available(a:Option<u64>,b:Option<u64>)->Option<u64> {
    match (a,b) { (Some(a),Some(b))=>Some(a.min(b)), (a,None)|(None,a)=>a }
}
pub(crate) fn budget_note(o:&Options,available:Option<u64>,limits:Limits)->String {
    match available {
        Some(n)=>format!("OS process VRAM headroom={} bytes; configured={} bytes; model allowance={} bytes; requested texture max={}",n,o.vram,limits.texture_bytes,o.texture_pixels),
        None=>format!("OS VRAM headroom unavailable; configured={} bytes; model allowance={} bytes; requested texture max={}",o.vram,limits.texture_bytes,o.texture_pixels),
    }
}
/// Same model buffers requested by GPU::load, including its 80-byte minimum
/// and sixteen-byte rounding. Texture payload sizes are exact; Vulkan heap
/// metadata, staging and future allocations are not physical-memory guarantees.
pub(crate) fn model_allocation(model:&mut Model, moment:Option<(usize,f32)>)->(u64,u64) {
    use crate::model::{Material,Shape,Placed};
    let (pose,_)=model.pose(moment);
    let pad=|n:usize| (n.max(80) as u64).next_multiple_of(16);
    let nontex=[
        pad(model.words.len()*4),pad(model.short.len()*2),pad(model.long.len()*4),
        pad(model.materials.len()*std::mem::size_of::<Material>()),
        pad(model.prims.len()*std::mem::size_of::<Shape>()),
        pad(pose.placed.len()*std::mem::size_of::<Placed>()),
        pad(pose.joints.len()*48),
    ].into_iter().fold(0u64,u64::saturating_add);
    let tex=model.textures.iter().map(|t|t.bytes()).fold(0u64,u64::saturating_add);
    (nontex,tex)
}
/// Preflight before allocating the next frame's sky/targets. The definitive
/// upload guard also lives in GPU::load, including thumbnail callers.
pub(crate) fn check_gpu_texture_support(gpu:&Gpu,model:&Model)->Res<()>{
    gpu.check_texture_support(model)
}
pub(crate) fn check_model_allocation(model:&mut Model,moment:Option<(usize,f32)>,allowance:u64)->Res<()>{
    let (nontex,tex)=model_allocation(model,moment);
    if nontex.saturating_add(tex)>allowance {
        return Err(format!("model needs {} buffer bytes + {tex} texture bytes; only {allowance} model bytes available; lower --texture-max or free card memory",nontex));
    }
    Ok(())
}
/// Candidate may have been decoded against an older/larger allowance. Retry
/// once with only the space remaining after actual geometry/material/pose buffers.
pub(crate) fn fit_model(mut model:Model,o:&Options,compile:Compile,limits:Limits,
    get_moment:impl Fn(&Model)->Res<Option<(usize,f32)>>)->Res<(Model,Option<(usize,f32)>)> {
    let at=get_moment(&model)?;
    let (nontex,tex)=model_allocation(&mut model,at);
    if nontex.saturating_add(tex)<=limits.texture_bytes { return Ok((model,at)); }
    if nontex>=limits.texture_bytes {
        return Err(format!("model buffers alone need {nontex} bytes; only {} model bytes available; free card memory",limits.texture_bytes));
    }
    let retry=Limits{texture_bytes:limits.texture_bytes-nontex,..limits};
    drop(model);
    let mut model=load(&o.file,compile,retry)?;
    let at=get_moment(&model)?;
    check_model_allocation(&mut model,at,limits.texture_bytes)?;
    model.notes.push(format!("texture budget reduced after counting model buffers: {} bytes; model allowance {} bytes",retry.texture_bytes,limits.texture_bytes));
    Ok((model,at))
}
/// New buffers coexist with the current scene until a successful replacement.
pub(crate) fn reload_budget(o:&Options,edge:u32,size:(u32,u32),old_scene_bytes:u64,available:Option<u64>)->Res<Limits>{
    let occupied=old_scene_bytes.saturating_add(gpu::overhead(edge,size.0,size.1));
    let configured=o.vram.saturating_sub(occupied);
    let remaining=available.map_or(configured,|n|n.min(configured));
    if remaining==0 { return Err(format!("no room for replacement model while previous scene is retained; {} bytes configured, {} bytes estimated occupied",o.vram,occupied)); }
    Ok(Limits{texture_pixels:o.texture_pixels,texture_bytes:remaining,model_bytes:remaining})
}

pub(crate) fn moment(m: &Model, clip: &Option<String>, at: f32) -> Res<Option<(usize, f32)>> {
    m.clip_moment(clip.as_deref(), at, false)
}

/// The box to look at closely, and the names it covers.
pub(crate) fn zoom(s: &Scene, want: &str) -> Res<(Bounds, Vec<String>)> {
    zoom_parts(&s.model, &s.pose, want)
}

fn zoom_parts(model: &Model, pose: &crate::model::Pose, want: &str) -> Res<(Bounds, Vec<String>)> {
    let n: Vec<f32> = want.split(',').filter_map(|v| v.trim().parse().ok()).collect();
    if n.len() == 4 && want.split(',').count() == 4 {
        let (c, r) = (glam::Vec3::new(n[0], n[1], n[2]), n[3].abs().max(1e-4));
        return Ok((Bounds { lo: c - r, hi: c + r }, Vec::new()));
    }
    let hit = model.find(want);
    let mut b = Bounds::EMPTY;
    let mut names: Vec<String> = Vec::new();
    for (p, own) in pose.placed.iter().zip(&pose.boxes) {
        if hit[p.node as usize] && !own.is_empty() {
            b = b.join(*own);
            names.push(model.node_name(p.node as usize).to_string());
        }
    }
    names.dedup();
    if b.is_empty() {
        let mut all = model.names();
        all.dedup();
        let more = if all.len() > 40 { format!(" and {} more", all.len() - 40) } else { String::new() };
        return Err(format!("no part named '{want}'; the file has: {}{more}", all[..all.len().min(40)].join(", ")));
    }
    Ok((b, names))
}

/// What shadows must cover around a close-up.
pub(crate) fn around(b: Bounds) -> Bounds {
    let g = b.size().length() * 0.8;
    Bounds { lo: b.lo - g, hi: b.hi + g }
}

/// Start the card first so its current process-memory allowance can inform
/// model decoding; sky creation remains parallel.
pub(crate) fn open(o: &Options, compile: Compile) -> Res<(Gpu, Scene, u32, Limits)> {
    open_with_sky(o, compile, None)
}

fn card_options(o: &Options, max_edge: u32) -> Options {
    Options { texture_pixels: o.texture_pixels.min(max_edge), ..o.clone() }
}

fn open_with_sky(o: &Options, compile: Compile, env: Option<&Path>) -> Res<(Gpu, Scene, u32, Limits)> {
    let t = Instant::now();
    let tell = |what: &str| if o.times { eprintln!("{:8.1} ms  {what}", t.elapsed().as_secs_f64() * 1e3) };
    budget(o)?; // reject an invalid configured allowance without opening a card
    let (gpu, sky) = std::thread::scope(|s| {
        let card = s.spawn(|| {
            let g = Gpu::start_told(o.card.as_deref(), &tell);
            tell("card ready");
            g
        });
        let sky = s.spawn(|| {
            let sky = match env {
                Some(path) => hdr::load(path, o.light.strength)?,
                None => Sky::new(&o.light),
            };
            tell("sky ready");
            Ok::<_, String>(sky)
        });
        (card.join().unwrap(), sky.join().unwrap())
    });
    let sky = sky?;
    let mut gpu=gpu?;
    // Apply the adapter limit before choosing source mips, including on a
    // retry after counting geometry. Do not change the output frame size.
    let requested = o.texture_pixels;
    let o = &card_options(o, gpu.device.limits().max_texture_dimension_2d);
    let available=headroom(&gpu);
    let (_,first)=budget_with_available(o,available)?;
    let model=load(&o.file,compile,first)?;
    tell("model ready");
    // The OS budget may change while images decode. Never authorize an upload
    // from a stale larger observation.
    let available=smaller_available(available,headroom(&gpu));
    let (_,limits)=budget_with_available(o,available)?;
    let (mut model,at)=fit_model(model,o,compile,limits,|m|moment(m,&o.clip,o.at))?;
    let available=smaller_available(available,headroom(&gpu));
    let (edge,limits)=budget_with_available(o,available)?;
    check_model_allocation(&mut model,at,limits.texture_bytes)?;
    check_gpu_texture_support(&gpu,&model)?;
    if requested > limits.texture_pixels {
        model.notes.push(format!("texture max {requested} reduced to {} by the card's dimension limit", limits.texture_pixels));
    }
    model.notes.push(budget_note(o,available,limits));
    gpu.set_sky(sky, edge);
    let scene = gpu.load(model, at, None)?;
    tell("model on the card");
    Ok((gpu, scene, edge, limits))
}

pub(crate) fn load(file: &Path, compile: Compile, limits: Limits) -> Res<Model> {
    let bytes = crate::read(file, compile)?;
    let model = Model::load(bytes, file.parent().unwrap_or(Path::new("")), limits).map_err(|e| format!("{}: {e}", file.display()))?;
    let need = model.geometry_bytes() + model.texture_bytes();
    if need > limits.model_bytes {
        return Err(format!("this model needs about {} MB of card memory; --vram leaves {} MB for it", need.div_ceil(1 << 20), limits.model_bytes >> 20));
    }
    Ok(model)
}

pub fn cmd_shot(args: &[String], compile: Compile) -> i32 {
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{SHOT_HELP}");
        return if args.is_empty() { 2 } else { 0 };
    }
    match shot(args, compile) {
        Ok(lines) => {
            lines.iter().for_each(|l| println!("{l}"));
            leave(0)
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// Ends the process at once. The usual way out lets the graphics driver tidy up first, which can take seconds;
/// Windows takes back the card memory either way.
pub fn leave(code: i32) -> i32 {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    #[cfg(windows)]
    // SAFETY: ends only this process; the pictures are written and nothing else is open.
    unsafe {
        let _ = windows::Win32::System::Threading::TerminateProcess(windows::Win32::System::Threading::GetCurrentProcess(), code as u32);
    }
    code
}

const GAP: u32 = 4;

fn sheet_layout(count: usize, (w, h): (u32, u32)) -> Res<(u32, u32, u32)> {
    let bad = "sheet too large; reduce --size or use fewer views";
    let n = u32::try_from(count).map_err(|_| bad)?;
    if n == 0 {
        return Err("a sheet needs a view".into());
    }
    let across = (n as f64).sqrt().ceil() as u32;
    let side = |tiles: u32, pixels: u32| {
        pixels.checked_add(GAP)?.checked_mul(tiles)?.checked_sub(GAP)
    };
    let width = side(across, w).ok_or(bad)?;
    let height = side(n.div_ceil(across), h).ok_or(bad)?;
    // Picture::paste and Picture::text compute byte offsets in u32.
    width.checked_mul(height).and_then(|n| n.checked_mul(4)).ok_or(bad)?;
    Ok((across, width, height))
}

#[test]
fn sheets_include_gaps_and_fit_byte_offsets() {
    assert_eq!(sheet_layout(2, (1280, 720)).unwrap(), (2, 2564, 720));
    assert!(sheet_layout(12, (8192, 8192)).is_ok());
    assert!(sheet_layout(16, (8192, 8192)).is_err());
    assert!(sheet_layout(64, (8192, 8192)).is_err());
}

/// The view of a drawing without perspective, as `measure-ref --axes` writes it.
struct Drawing {
    size: (u32, u32),
    az: f32,
    el: f32,
    roll: f32,
    /// Height of the picture in meters.
    height: f32,
    /// The model point in the middle of the picture.
    middle: glam::Vec3,
}

impl Drawing {
    fn read(file: &Path) -> Res<Drawing> {
        let text = std::fs::read_to_string(file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
        Drawing::from(&text).ok_or(format!("{}: not a camera of a drawing with a place in it (run measure-ref --axes with --origin and -o)", file.display()))
    }
    fn from(text: &str) -> Option<Drawing> {
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        let c = v.get("camera")?;
        if c.get("placed").and_then(|p| p.as_bool()) == Some(false) {
            return None;
        }
        let raw = c.get("raw")?;
        let list = |v: &serde_json::Value, n: usize| -> Option<Vec<f32>> {
            let a: Vec<f32> = v.as_array()?.iter().map(|x| x.as_f64().map(|x| x as f32)).collect::<Option<_>>()?;
            (a.len() == n).then_some(a)
        };
        let v3 = |k: &str| list(raw.get(k)?, 3).map(|a| glam::Vec3::new(a[0], a[1], a[2]));
        let (right, down, center) = (v3("right")?, v3("down")?, v3("center")?);
        let (pic, mid, shift) = (list(c.get("picture")?, 2)?, list(raw.get("mid")?, 2)?, list(raw.get("shift")?, 2)?);
        let s = raw.get("scale")?.as_f64()? as f32;
        let side = |v: f32| (16.0..=8192.0).contains(&v).then_some(v.round() as u32);
        if raw.get("inv_distance")?.as_f64()? != 0.0 || !(s > 0.0) {
            return None;
        }
        let back = down.cross(right).normalize();
        let flat = glam::Vec3::new(back.z, 0.0, -back.x).normalize_or(glam::Vec3::X);
        let middle = center + right * ((pic[0] * 0.5 - mid[0]) / s - shift[0]) + down * ((pic[1] * 0.5 - mid[1]) / s - shift[1]);
        Some(Drawing {
            size: (side(pic[0])?, side(pic[1])?),
            az: back.x.atan2(back.z).to_degrees(),
            el: back.y.clamp(-1.0, 1.0).asin().to_degrees(),
            roll: flat.dot(-down).atan2(flat.dot(right)).to_degrees(),
            height: pic[1] / s,
            middle,
        })
    }
    fn camera(&self, model: Bounds) -> Camera {
        let distance = model.size().length() + model.center().distance(self.middle) + 1e-3;
        Camera { center: self.middle, az: self.az, el: self.el, distance, ortho: Some(self.height), roll: self.roll }
    }
}

fn cameras(o: &Options, whole: Bounds, drawing: Option<&Drawing>) -> Vec<Camera> {
    if let Some(d) = drawing {
        return vec![d.camera(whole)];
    }
    let aspect = o.size.0 as f32 / o.size.1 as f32;
    o.views.iter().map(|&(a, e)| Camera::fit(whole, a, e, aspect, o.ortho)).collect()
}

fn tag(v: &(f32, f32)) -> String {
    format!("az{}_el{}", v.0, v.1)
}

fn output_path(out: &Path, v: &(f32, f32), count: usize) -> PathBuf {
    let stem = out.file_stem().unwrap_or_default().to_string_lossy();
    if count == 1 { out.to_owned() } else { out.with_file_name(format!("{stem}_{}.png", tag(v))) }
}

fn id_shot(o: &Options, compile: Compile, drawing: Option<&Drawing>, out: &Path) -> Res<Vec<String>> {
    let limits = Limits { texture_pixels: o.texture_pixels, texture_bytes: o.vram, model_bytes: o.vram };
    let mut model = load(&o.file, compile, limits)?;
    let at = moment(&model, &o.clip, o.at)?;
    let (pose, _) = model.pose(at);
    if pose.placed.is_empty() {
        return Err("there is nothing to show: no shapes with triangles are in the scene".into());
    }
    let bounds = pose.bounds();
    let whole = match &o.zoom {
        Some(z) => zoom_parts(&model, &pose, z)?.0,
        None => bounds,
    };
    let (w, h) = o.size;
    let mut lines = Vec::new();
    for (v, cam) in o.views.iter().zip(cameras(o, whole, drawing)) {
        let to = output_path(out, v, o.views.len());
        let (pixels, parts) = ids::render(&model, &pose, bounds, &cam, o.size)?;
        save(&to, w, h, &pixels)?;
        lines.push(json!({
            "file": to.to_string_lossy().replace('\\', "/"), "view": tag(v),
            "width": w, "height": h, "pass": "id", "background": [0, 0, 0],
            "parts": parts, "notes": model.notes,
        }).to_string());
    }
    Ok(lines)
}

/// Draw the requested pictures and return one JSON record per file without printing or exiting.
pub fn shot(args: &[String], compile: Compile) -> Res<Vec<String>> {
    let start = Instant::now();
    let (mut out, mut sheet, mut quality, mut bench, mut every) = (None, false, 4, 0, false);
    let mut seen = None;
    let mut env = None;
    let mut id = false;
    let mut incompatible = None;
    let mut preset = false;
    let mut o = options(args, |a, value| {
        if matches!(a, "--light" | "--sun") {
            preset = true;
        }
        if matches!(a, "--light" | "--sun" | "--bright" | "--env" | "--clay" | "--wire" |
            "--sheet" | "--quality" | "--bench" | "--card") {
            incompatible = Some(a.to_owned());
        }
        match a {
            "--env" => {
                let path = PathBuf::from(value()?);
                if env.is_some() || !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("hdr")) {
                    return Err("--env needs one Radiance FILE.hdr".into());
                }
                env = Some(path);
            }
            "--passes" => {
                if id || value()? != "id" {
                    return Err("--passes accepts only a single id pass".into());
                }
                id = true;
            }
            "-o" | "--out" => out = Some(PathBuf::from(value()?)),
            "--sheet" => sheet = true,
            "--notes" => every = true,
            "--camera" => seen = Some(Drawing::read(Path::new(&value()?))?),
            "--quality" => quality = number(a, &value()?, 1.0, 8.0)? as usize,
            "--bench" => bench = number(a, &value()?, 1.0, 10000.0)? as usize,
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    if id {
        if let Some(flag) = incompatible {
            return Err(format!("--passes id cannot be combined with {flag}"));
        }
    }
    if env.is_some() && preset {
        return Err("--env replaces --light and --sun; use --bright to scale the panorama".into());
    }
    if let Some(d) = &seen {
        o.size = d.size;
        o.views = vec![(d.az, d.el)];
        o.look.floor = false;
    }
    let out = out.ok_or("say where the picture goes: -o PICTURE.png")?;
    if !out.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) {
        return Err(format!("{}: pictures are written as .png", out.display()));
    }
    // before the long part; what the model brings along is checked when it is saved
    reze_files::used(&o.file);
    if let Some(path) = &env {
        reze_files::used(path);
    }
    reze_files::check(&out).map_err(|e| e.to_string())?;
    if id {
        return id_shot(&o, compile, seen.as_ref(), &out);
    }
    let (across, width, height) = if sheet {
        sheet_layout(o.views.len(), o.size)?
    } else {
        (1, o.size.0, o.size.1)
    };
    let tell = |what: &str| if o.times { eprintln!("{:8.1} ms  {what}", start.elapsed().as_secs_f64() * 1e3) };
    let (mut gpu, scene, edge, limits) = open_with_sky(&o, compile, env.as_deref())?;
    let (whole, names) = match &o.zoom {
        Some(z) => zoom(&scene, z)?,
        None => (scene.bounds, Vec::new()),
    };
    let near = o.zoom.as_ref().map(|_| around(whole));
    let (w, h) = o.size;
    let cams = cameras(&o, whole, seen.as_ref());
    // One set of light directions for every 8 passes; each set is a full redraw of the shadows, so very
    // heavy models get fewer.
    let passes = quality * 16;
    let sets = if scene.triangles > 3_000_000 { quality } else { quality * 2 };
    let mut pictures = Vec::new();
    let mut targets: Vec<Target> = Vec::new();
    // Views wait side by side for the next set of shadows, as many as fit.
    let each = w as u64 * h as u64 * 24;
    let allowance=limits.texture_bytes.saturating_add(gpu::overhead(edge,w,h));
    let extra=limits.texture_bytes.saturating_sub(scene.bytes);
    let group = (((allowance/4).min(extra)/each + 1) as usize).clamp(1, 8);
    for part in cams.chunks(group) {
        targets.iter_mut().for_each(|t| t.done = 0);
        while targets.len() < part.len() {
            targets.push(gpu.target(w, h));
        }
        for set in 0..sets {
            gpu.light(&scene, set, near, &o.look);
            for (c, t) in part.iter().zip(&mut targets) {
                gpu.draw(&scene, c, &o.look, t, passes / sets);
            }
        }
        for t in &targets[..part.len()] {
            pictures.push(gpu.read(t)?);
        }
    }
    gpu.check()?;
    tell("pictures drawn");
    let memory = gpu.memory();
    let mut files = Vec::new();
    if sheet {
        files.push((out.clone(), o.views.iter().map(tag).collect::<Vec<_>>().join(",")));
        let (gap, scale) = (GAP, (h / 300).clamp(1, 4));
        let mut p = Picture::new(width, height, [20, 20, 20, 255]);
        for (i, px) in pictures.iter().enumerate() {
            let (x, y) = (i as u32 % across * (w + gap), i as u32 / across * (h + gap));
            p.paste(x, y, w, px);
            p.text(x + 8 * scale, y + 8 * scale, scale, [240, 240, 240, 255], &format!("{}:{}", o.views[i].0, o.views[i].1));
        }
        save(&out, p.width, p.height, &p.px)?;
    } else {
        for (v, px) in o.views.iter().zip(&pictures) {
            let to = output_path(&out, v, o.views.len());
            save(&to, w, h, px)?;
            files.push((to, tag(v)));
        }
    }
    tell("saved");
    let mut frame = None;
    if bench > 0 {
        let t = &mut targets[0];
        let times: Vec<f64> = (0..bench).map(|i| {
            let from = Instant::now();
            t.done = 0;
            let c = Camera { az: cams[0].az + i as f32 * 0.5, ..cams[0] };
            gpu.draw(&scene, &c, &o.look, t, 1);
            gpu.wait()?;
            Ok(from.elapsed().as_secs_f64() * 1e3)
        }).collect::<Res<_>>()?;
        let mut sorted = times;
        sorted.sort_by(f64::total_cmp);
        frame = Some(sorted[sorted.len() / 2]);
    }
    let round = |v: f32| (v as f64 * 1e4).round() / 1e4;
    let size = scene.bounds.size();
    let (model_mb, notes, triangles) = (scene.bytes >> 20, if every { scene.model.notes.clone() } else { brief_notes(&scene.model.notes) }, scene.triangles);
    let card = gpu.name.clone();
    // The process ends right after this; closing the card tidily first would only cost time.
    std::mem::forget((gpu, scene, targets));
    let ms = (start.elapsed().as_secs_f64() * 1e4).round() / 10.0;
    Ok(files.into_iter().map(|(f, view)| {
        let mut j = json!({
            "file": f.to_string_lossy().replace('\\', "/"),
            "view": view,
            "width": width,
            "height": height,
            "size": [round(size.x), round(size.y), round(size.z)],
            "triangles": triangles,
            "ms": ms,
            "model_mb": model_mb,
            "card": card,
        });
        if let Some((m, _)) = memory {
            j["vram_mb"] = json!(m >> 20);
        }
        if let Some(f) = frame {
            j["frame_ms"] = json!((f * 100.0).round() / 100.0);
        }
        if !names.is_empty() {
            j["parts"] = json!(names.iter().take(20).collect::<Vec<_>>());
        }
        if !notes.is_empty() {
            j["notes"] = json!(notes);
        }
        j.to_string()
    }).collect())
}

/// The notes that matter to someone who looks at the picture: what is missing or replaced word for word,
/// how the model's own pictures were loaded in a line each way.
pub fn brief_notes(notes: &[String]) -> Vec<String> {
    let (mut whole, mut less, mut rest) = (0, std::collections::BTreeMap::<&str, usize>::new(), Vec::new());
    for n in notes {
        let causes = n.strip_prefix("picture ").and_then(|n| n.split_once(" causes=")).map(|(_, c)| c);
        match causes {
            Some("native-resolution" | "source-ktx") => whole += 1,
            Some(c) if !c.contains("substitution") => *less.entry(c).or_default() += 1,
            None if ["OS process VRAM headroom", "OS VRAM headroom", "texture allocation:"].iter().any(|s| n.starts_with(s)) => {}
            _ => rest.push(n.clone()),
        }
    }
    for (why, n) in less {
        rest.push(format!("{n} pictures of the model loaded smaller or packed ({why}); --notes tells which"));
    }
    if whole > 0 {
        rest.push(format!("{whole} pictures of the model at full size"));
    }
    rest
}

pub(crate) fn save(to: &Path, w: u32, h: u32, px: &[u8]) -> Res<()> {
    let bad = |e: String| format!("cannot write {}: {e}", to.display());
    if let Some(d) = to.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(d).map_err(|e| bad(e.to_string()))?;
    }
    let rgb: Vec<u8> = px.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
    let mut data = Vec::new();
    let mut e = png::Encoder::new(&mut data, w, h);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    e.set_compression(png::Compression::Fast);
    e.write_header().and_then(|mut wr| wr.write_image_data(&rgb)).map_err(|e| bad(e.to_string()))?;
    reze_files::write(to, data).map_err(|e| bad(e.to_string()))
}

#[cfg(test)]
mod texture_budget_tests {
    use super::*;
    fn opt(args: &[&str]) -> Res<Options> {
        options(&args.iter().map(|s|s.to_string()).collect::<Vec<_>>(), |_,_|Ok(false))
    }
    #[test]
    #[ignore="actual uploaded fixture, CPU-only model budget retry"]
    fn real_4k_model_retries_for_changed_allowance(){
        let path=std::env::var("REZE_VIEW_4K_FIXTURE").unwrap();
        let o=opt(&[&path]).unwrap();
        fn unused(_: &Path)->Res<Vec<u8>>{Err("unexpected script compile".into())}
        let original=load(&o.file,unused,Limits{texture_pixels:4096,texture_bytes:837<<20,model_bytes:837<<20}).unwrap();
        assert_eq!(original.textures[0].width,4096);
        let (mut reduced,at)=fit_model(original,&o,unused,Limits{texture_pixels:4096,texture_bytes:32<<20,model_bytes:32<<20},|_|Ok(None)).unwrap();
        assert_eq!(reduced.textures[0].width,2048);
        assert!(reduced.notes.iter().any(|n|n.contains("budget reduced after counting model buffers")));
        check_model_allocation(&mut reduced,at,32<<20).unwrap();
        assert!(check_model_allocation(&mut reduced,at,1).is_err());
        println!("reduced texture notes: {:?}",reduced.notes);
    }
    #[test]
    fn observed_headroom_reduces_allowance_not_requested_edge(){
        let o=opt(&["a.glb"]).unwrap();
        let (_,full)=budget(&o).unwrap();
        let (edge,small)=budget_with_available(&o,Some(200<<20)).unwrap();
        assert_eq!(small.texture_pixels,4096);
        assert!(small.texture_bytes<full.texture_bytes);
        assert_eq!(small.texture_bytes+(gpu::overhead(edge,o.size.0,o.size.1)),200<<20);
        assert!(budget_with_available(&o,Some(10<<20)).is_err());
        let low=reload_budget(&o,edge,o.size,500<<20,Some(65<<20)).unwrap();
        assert_eq!(low.texture_bytes,65<<20);
        assert!(reload_budget(&o,edge,o.size,1000<<20,None).is_err());
    }
    #[test]
    fn high_resolution_request_respects_card_before_decode() {
        let original = opt(&["a.glb", "--texture-max", "16k", "--size", "1024x512"]).unwrap();
        let available = card_options(&original, 8192);
        let (edge, limits) = budget(&available).unwrap();
        assert_eq!(limits.texture_pixels, 8192);
        assert_eq!(original.texture_pixels, 16384);
        assert_eq!(available.size, original.size);
        assert_eq!(reload_budget(&available, edge, available.size, 10 << 20, None).unwrap().texture_pixels, 8192);
        assert_eq!(card_options(&available, 16384).texture_pixels, 8192);
    }
    #[test]
    fn texture_cap_is_independent_of_screen_size() {
        let o=opt(&["a.glb"]).unwrap();
        assert_eq!(o.size,(1280,720));
        assert_eq!(budget(&o).unwrap().1.texture_pixels,4096);
        let o=opt(&["a.glb","--size","640x480","--texture-max","2k"]).unwrap();
        assert_eq!(budget(&o).unwrap().1.texture_pixels,2048);
        for (label, size) in [("8k", 8192), ("16k", 16384)] {
            let o = opt(&["a.glb", "--size", "320x240", "--texture-max", label]).unwrap();
            assert_eq!(budget(&o).unwrap().1.texture_pixels, size);
            let reduced = reload_budget(&o, 512, o.size, 200 << 20, Some(60 << 20)).unwrap();
            assert_eq!(reduced.texture_pixels, size);
            assert_eq!(reduced.texture_bytes, 60 << 20);
        }
        assert!(opt(&["a.glb", "--texture-max", "32k"]).is_err());
        assert!(opt(&["a.glb", "--size", "16384x1024"]).is_err());
    }
}

#[cfg(test)]
mod pass_tests {
    use super::*;

    fn triangle(_: &Path) -> Res<Vec<u8>> {
        Ok(json!({
            "asset":{"version":"2.0"},
            "buffers":[{"byteLength":36,"uri":"data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAA"}],
            "bufferViews":[{"buffer":0,"byteLength":36}],
            "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
            "nodes":[{"name":"panel","mesh":0}],
            "scenes":[{"nodes":[0]}],"scene":0
        }).to_string().into_bytes())
    }

    #[test]
    fn id_command_writes_only_legend_colors() {
        let to = std::env::temp_dir().join(format!("reze-shot-id-{}-{}.png", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let args = ["model.rz", "--passes", "id", "--size", "32x32", "--view", "0:0",
                    "--zoom", "panel", "-o", to.to_str().unwrap()].map(String::from);
        let lines = shot(&args, triangle).unwrap();
        let bytes = std::fs::read(&to).unwrap();
        std::fs::remove_file(to).unwrap();
        let record: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(record["pass"], "id");
        assert_eq!(record["parts"][0]["name"], "panel");
        let color = record["parts"][0]["rgb"].clone();
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!(info.color_type, png::ColorType::Rgb);
        assert_eq!((info.width, info.height), (32, 32));
        assert!(pixels.chunks_exact(3).any(|p| json!(p) == color));
        assert!(pixels.chunks_exact(3).all(|p| p == [0, 0, 0] || json!(p) == color));
    }

    #[test]
    fn rejects_unsupported_combinations_before_opening_the_card() {
        for (tail, why) in [
            ("--env a.exr", "--env"),
            ("--env a.hdr --sun 0:0", "--sun"),
            ("--light studio --env a.hdr", "--light"),
            ("--passes normal", "--passes"),
            ("--passes id --sheet", "--sheet"),
            ("--wire --passes id", "--wire"),
            ("--passes id --env a.hdr", "--env"),
        ] {
            let args = format!("model.rz -o test.png {tail}")
                .split_whitespace().map(String::from).collect::<Vec<_>>();
            assert!(shot(&args, triangle).unwrap_err().contains(why), "{tail}");
        }
    }
}

#[cfg(test)]
mod note_tests {
    use super::brief_notes;

    #[test]
    fn notes_are_summed_up_but_missing_things_stay() {
        let said = |s: &[&str]| brief_notes(&s.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let good = "picture 0 Color: source=8x8 loaded=8x8 form=Rgba8 mips=4 bytes=340 requested-max=4096 causes=native-resolution";
        let small = "picture 1 Color: source=8x8 loaded=4x4 form=Rgba8 mips=3 bytes=84 requested-max=4 causes=cap-reduction";
        let bad = "picture 2 Data: source=unknown loaded=1x1 form=Rgba8 mips=1 bytes=4 requested-max=4 causes=substitution; error=broken";
        let lines = "3 groups of lines or points are not shown";
        assert_eq!(said(&[good, good, "texture allocation: 680 bytes of 9 budget, requested max 4096, effective max 4096"]), ["2 pictures of the model at full size"]);
        assert_eq!(said(&[small, bad, lines, small]), [bad, lines, "2 pictures of the model loaded smaller or packed (cap-reduction); --notes tells which"]);
        assert!(said(&[]).is_empty());
    }
}
