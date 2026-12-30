//! The `reze compare` and `reze measure-ref` commands.
use crate::axes;
use crate::compare::{self, len_text, Report, Size};
use crate::measure::{length, measure, point};
use crate::raster::Cam;
use crate::refpic::{self, Reference};
use crate::scene::{self, Model};
use crate::solve::{self, Lens, Pair, Solved, View};
use glam::{Mat3, Vec2, Vec3};
use rayon::prelude::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

const MAX: usize = 1000;

pub const COMPARE_HELP: &str = "reze compare MODEL.glb --ref PICTURE.png [-o FOLDER] [--json]
  Says what is off against a drawing or photo, in meters and part names. Writes report.txt, report.json, overlay.png, difference.png,
  and side.png: the picture, the model through the same camera, and the overlay.
  --view auto|side|front|top|AZ:EL   where the picture was taken from (AZ 0 = from +z, 90 = from +x). auto tries all
  --lens auto|drawing|photo          drawing = no perspective; auto takes a busy background for a photo
  --size \"length 7m\"                 one real size of the thing (length = z, width = x, height = y)
  --pairs \"x,y=X,Y,Z; x,y=PART\"      picture point = model point in meters, or the middle of a part
  --mask MASK.png                    white = the object; needed when the background is busy
  --compact                          short JSON with the view, change and limits. Omit -o to skip pictures.
  --before OLD.glb|OLD/report.json   also says which differences got better or worse
  --camera OLD/report.json           use the camera found before, or measured from the drawing by measure-ref --axes
Exit code 0 = compared, 1 = camera not found (no numbers given) or bad input.";

pub const MEASURE_HELP: &str = "reze measure-ref PICTURE.png --known \"x,y x,y = 7m\" --points \"wheelbase: x,y x,y; height door: x,y x,y\" [--json]
  Points are picture pixels from the top left. Good for drawings and for photos taken square on.
  --plane \"x,y x,y x,y x,y\"  photo at an angle: the corners, in order, of any real rectangle in the picture (its size may be unknown).
                             The known length and the points must lie on that flat surface;
                             \"height NAME: foot top\" then measures straight up from it.
  Angled drawings without perspective (isometric, dimetric, trimetric): the camera and sizes along x, y and z, before there is a model.
  --axes \"x: x,y x,y; y: x,y x,y; z: x,y x,y\"  an edge along each axis, its positive end second (+y up; right-handed). A second
                             edge on the same axis checks for perspective. --known must run along an axis; several, split by ;,
                             check each other. --points is then optional, edges along x, y or z
  --view front|back|right|left|top|bottom|AZ:EL  instead of --axes, for flat views or a known angle
  --origin \"x,y\" or \"x,y = X,Y,Z\"  where the model's 0,0,0 (or that point, in meters) is; compare needs it
  --seen above|below         refuse if the marks say otherwise
  -o FOLDER                  overlay.png (the axes on the drawing) and report.json, the fixed camera for: compare --camera FOLDER/report.json
                             and, with --origin, for: reze shot MODEL.rz --camera FOLDER/report.json -o same.png
Exit code 1 = refused, with the reason: oblique, perspective, nearly parallel or contradicting marks.";

pub struct Args {
    pub file: PathBuf,
    pub map: BTreeMap<String, String>,
}

pub fn args(a: &[String], takes: &[&str], flags: &[&str], help: &str) -> Result<Args, String> {
    let mut file = None;
    let mut map = BTreeMap::new();
    let mut i = 0;
    while i < a.len() {
        let s = a[i].as_str();
        if s == "--help" || s == "-h" {
            return Err(help.into());
        }
        if flags.contains(&s) {
            map.insert(s.trim_start_matches('-').to_string(), String::new());
        } else if takes.contains(&s) || s == "-o" {
            i += 1;
            let v = a.get(i).ok_or(format!("{s} needs a value\n{help}"))?;
            map.insert(if s == "-o" { "out".into() } else { s.trim_start_matches('-').to_string() }, v.clone());
        } else if s.starts_with('-') && s.len() > 1 {
            return Err(format!("unknown option {s}\n{help}"));
        } else if file.is_none() {
            file = Some(PathBuf::from(s));
        } else {
            return Err(format!("unexpected '{s}'\n{help}"));
        }
        i += 1;
    }
    Ok(Args { file: file.ok_or(help)?, map })
}

fn view(s: &str) -> Result<View, String> {
    Ok(match s {
        "auto" => View::Auto,
        "side" => View::Side,
        "front" => View::Front,
        "top" => View::Top,
        _ => {
            let (a, e) = s.split_once(':').ok_or(format!("--view {s}: use auto, side, front, top or AZ:EL in degrees"))?;
            match (a.parse::<f32>(), e.parse::<f32>()) {
                (Ok(a), Ok(e)) if a.is_finite() && (-90.0..=90.0).contains(&e) => View::From(a, e),
                _ => return Err(format!("--view {s}: use AZ:EL in degrees, for example 35:15")),
            }
        }
    })
}

fn pairs(s: &str, m: &Model, k: f32) -> Result<Vec<Pair>, String> {
    let mut out = Vec::new();
    for one in s.split(';').map(str::trim).filter(|x| !x.is_empty()) {
        let (q, p) = one.split_once('=').ok_or(format!("--pairs '{one}': write x,y=X,Y,Z or x,y=PART"))?;
        let v: Vec<f32> = p.split(',').filter_map(|x| x.trim().trim_end_matches('m').parse().ok()).collect();
        let p = if v.len() == 3 {
            Vec3::new(v[0], v[1], v[2])
        } else {
            let n = p.trim();
            let hit = m.parts.iter().find(|x| x.name == n).ok_or_else(|| {
                let names: Vec<&str> = m.parts.iter().take(20).map(|x| x.name.as_str()).collect();
                format!("--pairs: no part is called '{n}'. Parts: {}", names.join(", "))
            })?;
            (hit.lo + hit.hi) * 0.5
        };
        out.push((point(q)? * k, p));
    }
    Ok(out)
}

pub fn size(s: &str) -> Result<Size, String> {
    let (a, l) = s.trim().split_once(' ').ok_or(format!("--size '{s}': write it like \"length 7m\""))?;
    let axis = match a {
        "length" => 2,
        "width" => 0,
        "height" => 1,
        _ => return Err(format!("--size '{s}': start with length, width or height")),
    };
    Ok(Size { axis, meters: length(l)? })
}

fn v3j(v: Vec3) -> Value {
    json!([v.x, v.y, v.z])
}

/// `k`: pixels of `c` per picture pixel; `size` of the picture that `c` draws.
fn cam_json(c: &Cam, k: f32, size: (usize, usize)) -> Value {
    let (az, el, roll) = c.angles();
    json!({
        "azimuth_deg": az, "elevation_deg": el, "roll_deg": roll,
        "kind": if c.k == 0.0 { "drawing (no perspective)" } else { "photo" },
        "lens_deg": c.fov(size.1 as f32),
        "distance_m": if c.k > 0.0 { json!(1.0 / c.k) } else { Value::Null },
        "picture": [(size.0 as f32 / k).round(), (size.1 as f32 / k).round()],
        "raw": {
            "right": v3j(c.r.row(0)), "down": v3j(c.r.row(1)), "stretch": v3j(c.g), "center": v3j(c.c),
            "shift": [c.shift.x, c.shift.y], "scale": c.s / k, "inv_distance": c.k, "mid": [c.mid.x / k, c.mid.y / k]
        },
    })
}

pub(crate) fn cam_from(v: &Value, k: f32) -> Option<Cam> {
    let r = v.get("camera")?.get("raw")?;
    let list = |s: &str| -> Option<Vec<f32>> { r.get(s)?.as_array()?.iter().map(|x| x.as_f64().map(|x| x as f32)).collect() };
    let v3 = |s: &str| list(s).filter(|a| a.len() == 3).map(|a| Vec3::new(a[0], a[1], a[2]));
    let v2 = |s: &str| list(s).filter(|a| a.len() == 2).map(|a| Vec2::new(a[0], a[1]));
    let n = |s: &str| r.get(s)?.as_f64().map(|x| x as f32);
    let (x, y) = (v3("right")?, v3("down")?);
    Some(Cam {
        r: Mat3::from_cols(x, y, x.cross(y)).transpose(),
        g: v3("stretch")?,
        c: v3("center")?,
        shift: v2("shift")?,
        s: n("scale")? * k,
        k: n("inv_distance")?,
        mid: v2("mid")? * k,
    })
}

pub struct Ask<'a> {
    pub view: View,
    pub lens: Lens,
    pub size: Option<Size>,
    pub pairs: &'a str,
    pub mask: Option<&'a Path>,
    pub camera: Option<Cam>,
    /// That camera is measured off the picture itself (`measure-ref --axes`); whether it also knows where the model goes.
    pub measured: Option<bool>,
}

impl Default for Ask<'_> {
    fn default() -> Self {
        Ask { view: View::Auto, lens: Lens::Auto, size: None, pairs: "", mask: None, camera: None, measured: None }
    }
}

pub fn read_ref(pic: &Path, a: &Ask, need_mask: bool) -> Result<Reference, String> {
    let full = crate::image::load(pic)?;
    let mask = a.mask.map(crate::image::load).transpose()?;
    refpic::read(&full, mask.as_ref(), MAX, need_mask)
}

pub fn find_camera(m: &Model, r: &Reference, a: &Ask) -> Result<Solved, String> {
    let ps = pairs(a.pairs, m, r.k)?;
    if let (Some(cam), Some(placed)) = (a.camera, a.measured) {
        return measured_camera(m, r, cam, placed, &ps);
    }
    if let Some(cam) = a.camera {
        let l = solve::Level::of(r, 1e9);
        let (fit, iou) = solve::judge(m, &cam, &l, r);
        let ok = fit > 0.3 && (iou > 0.8 || r.mask.is_none());
        let sure = if ok { "good" } else { "not solved" };
        return Ok(Solved { cam, fit, iou, deg: 0.0, open: [0.0; 4], near: vec![], scale: 0.0, rival: None, sure, why: "camera taken from an earlier report".into() });
    }
    let square = matches!(a.view, View::Side | View::Front | View::Top);
    // A model measured off a photo as if it were flat fits a flat camera best, and its far parts stay
    // wrong. So a picture with a real place behind the object never gets one unasked.
    let lens = match a.lens {
        Lens::Auto if r.line_art && square => Lens::Drawing,
        Lens::Auto if r.place => Lens::Photo,
        l => l,
    };
    solve::solve(m, r, a.view, lens, &ps)
}

/// A camera that was read off the picture stays as it is, however far off the model still is.
fn measured_camera(m: &Model, r: &Reference, mut cam: Cam, placed: bool, ps: &[Pair]) -> Result<Solved, String> {
    let off = |c: &Cam| ps.iter().map(|(q, p)| *q - c.project(*p).0).collect::<Vec<Vec2>>();
    if !placed {
        if ps.is_empty() {
            return Err("this camera has a direction and a scale but no place: run measure-ref again with --origin \"x,y\" (where the model's 0,0,0 is in the picture), or give one --pairs \"x,y=X,Y,Z\"".into());
        }
        cam.mid += off(&cam).iter().sum::<Vec2>() / ps.len() as f32;
    }
    let (fit, iou) = solve::judge(m, &cam, &solve::Level::of(r, 1e9), r);
    let miss = off(&cam).iter().map(|d| d.length()).fold(0.0, f32::max) / cam.s;
    let mut why = format!("measured from the picture itself; {:.0}% of the model's edges line up", fit * 100.0);
    if miss > 0.02 * m.size {
        why += &format!("; one of the --pairs is {} away from its model point", len_text(miss));
    }
    if r.mask.is_some() && iou < 0.85 {
        why += &format!("; the model covers only {:.0}% of what was taken for the object: look at object.png, and give --mask if that is wrong", iou * 100.0);
    }
    let sure = if r.mask.is_some() && iou < 0.3 { "not solved" } else { "good" };
    if sure == "not solved" {
        why = format!("the measured camera puts the model on only {:.0}% of the object: check --origin, the known length and which way the model faces", iou * 100.0);
    }
    Ok(Solved { cam, fit, iou, deg: 0.0, open: [0.0; 4], near: vec![], scale: 0.0, rival: None, sure, why })
}

/// The differences, or nothing when the camera is not known.
pub fn finish(m: &Model, r: &Reference, s: &Solved, a: &Ask) -> Option<Report> {
    if s.sure == "not solved" {
        return None;
    }
    let see = |cam: Cam| compare::compare(m, r, &Solved { cam, near: vec![], why: String::new(), ..*s }, a.size.as_ref());
    let (mut rep, others) = rayon::join(|| see(s.cam), || s.near.par_iter().map(|c| see(*c)).collect::<Vec<_>>());
    compare::agree(&mut rep, &others);
    Some(rep)
}

fn smallest(m: &Model, r: &Reference, s: &Solved, rep: &Report) -> f32 {
    compare::smallest(m, r, &s.cam) * rep.unit
}

fn put_json(m: &Model, r: &Reference, s: &Solved, rep: Option<&Report>) -> Value {
    let mut o = json!({
        "camera": cam_json(&s.cam, r.k, (r.img.w, r.img.h)),
        "camera_sure": s.sure, "camera_why": s.why,
        "camera_error": {"direction_deg": s.deg, "scale_percent": s.scale * 100.0, "from_deg": {"edges": s.open[0], "one_part_less": s.open[1], "other_starts": s.open[2], "other_proportions": s.open[3]}},
        "camera_also_fits": s.rival.map(|x| json!({"azimuth_deg": x.0, "elevation_deg": x.1, "fit": x.2})),
        "edges_lined_up": s.fit, "outline_overlap": s.iou,
        "reference_kind": if r.line_art { "line drawing" } else { "picture" },
        "notes": m.notes.iter().chain(&r.notes).collect::<Vec<_>>(),
        "fine_print": m.fine_print,
    });
    if let Some(rep) = rep {
        o["outline_error_percent"] = json!(rep.outline_error * 100.0);
        o["smallest_seen_m"] = json!(smallest(m, r, s, rep));
        o["differences"] = rep
            .findings
            .iter()
            .enumerate()
            .map(|(i, f)| {
                json!({
                    "n": i + 1, "key": f.key, "kind": f.kind, "part": f.part, "text": f.text,
                    "size_m": f.size, "signed_m": f.signed, "percent": f.percent, "axis": f.axis.map(|a| ["x", "y", "z"][a]),
                    "box": [v3j(f.lo), v3j(f.hi)], "picture": [f.px.x / r.k, f.px.y / r.k], "sure": f.sure, "or": f.also, "fix": f.fix
                })
            })
            .collect();
    }
    o
}

/// How many differences are listed and numbered.
const SHOWN: usize = 15;
/// The same without an outline, where an edge is easily matched to something behind the object.
const SHOWN_LOOSE: usize = 5;

fn shown(r: &Reference) -> usize {
    if r.mask.is_some() { SHOWN } else { SHOWN_LOOSE }
}

fn camera_line(r: &Reference, s: &Solved) -> String {
    let (az, el, _) = s.cam.angles();
    let kind = if s.cam.k == 0.0 { "drawing without perspective".to_string() } else { format!("photo, lens {:.0} degrees", s.cam.fov(r.img.h as f32)) };
    let mut t = format!("Camera: {} ({kind}; azimuth {az:.1}, elevation {el:.1}; {}", s.sure, s.why);
    if s.deg > 0.0 {
        t += &format!("; if the overall proportions are right, direction within about {:.1} degrees, scale within {:.1}%", (s.deg * 2.0).max(0.1), (s.scale * 200.0).max(0.1));
    }
    t += ")";
    if let Some((a, e, _)) = s.rival {
        t += &format!("\n  Azimuth {a:.0}, elevation {e:.0} fits nearly as well. If that is the true side, run again with --view {a:.0}:{e:.0}");
    }
    t
}

fn text(m: &Model, r: &Reference, s: &Solved, rep: &Report) -> String {
    let mut t = camera_line(r, s) + "\n";
    for n in m.notes.iter().chain(&r.notes) {
        t += &format!("Note: {n}\n");
    }
    if s.sure == "weak" && r.guessed {
        t += "Note: check object.png before trusting the numbers. Where the object has the color of the background, or a shadow is taken along, give --mask.\n";
    }
    if r.mask.is_some() {
        t += &format!("Outlines overlap {:.1}%, mean outline distance {:.2}% of the size.\n", rep.overlap * 100.0, rep.outline_error * 100.0);
    }
    if rep.findings.is_empty() {
        t += &format!("No difference above {} was found.\n", len_text(smallest(m, r, s, rep)));
    } else if r.mask.is_none() {
        t += "The outline of the object is not known, so an edge may be matched to something else in the picture. Take the numbers below as guesses and judge side.png by eye; with --mask they can be trusted more.\n";
        t += &format!("{} differences, largest first (the model against the reference):\n", rep.findings.len());
    } else {
        t += &format!("{} differences, largest first (the model against the reference):\n", rep.findings.len());
    }
    for (i, f) in rep.findings.iter().take(shown(r)).enumerate() {
        t += &format!("{:2}. {} [{}]\n", i + 1, f.text, f.sure);
        if let Some(a) = &f.also {
            t += &format!("    or, seen from here just as likely: {a}\n");
        }
    }
    if rep.findings.len() > shown(r) {
        t += &format!("    and {} smaller ones in report.json\n", rep.findings.len() - shown(r));
    }
    t
}

struct Change {
    word: &'static str,
    text: String,
    before: f64,
    after: f64,
}

/// Which differences shrank and which grew, by their stable names.
fn changes(before: &Value, after: &Value) -> Vec<Change> {
    let list = |v: &Value| -> BTreeMap<String, (f64, String)> {
        let one = |d: &Value| Some((d["key"].as_str()?.to_string(), (d["signed_m"].as_f64()?, d["text"].as_str()?.to_string())));
        v["differences"].as_array().into_iter().flatten().filter_map(one).collect()
    };
    let (a, b) = (list(before), list(after));
    let small = after["smallest_seen_m"].as_f64().unwrap_or(0.0);
    let mut out = Vec::new();
    for (k, (x, t)) in &a {
        out.push(match b.get(k) {
            None => Change { word: "fixed", text: t.clone(), before: *x, after: 0.0 },
            Some((y, t2)) => {
                let d = y.abs() - x.abs();
                let tol = (x.abs() * 0.12).max(small * 0.4);
                let past = x.signum() != y.signum() && y.abs() > small;
                let word = match (d < -tol, d > tol, past) {
                    (true, _, true) => "better, but now past it",
                    (true, _, false) => "better",
                    (_, true, _) => "worse",
                    (_, _, true) => "went past it",
                    _ => "same",
                };
                Change { word, text: t2.clone(), before: *x, after: *y }
            }
        });
    }
    for (k, (y, t)) in &b {
        if !a.contains_key(k) {
            out.push(Change { word: "new", text: t.clone(), before: 0.0, after: *y });
        }
    }
    let step = |c: &Change| (c.after.abs() - c.before.abs()).abs();
    out.sort_by(|p, q| step(q).total_cmp(&step(p)));
    out
}

/// Did the last change help? Text and data.
pub fn before_after(before: &Value, after: &Value) -> (String, Value) {
    let ch = changes(before, after);
    let sum = |v: &Value| v["differences"].as_array().into_iter().flatten().filter_map(|d| d["size_m"].as_f64()).sum::<f64>();
    let (sa, sb) = (sum(before), sum(after));
    let err = |v: &Value| v["outline_error_percent"].as_f64().unwrap_or(0.0);
    let (ea, eb) = (err(before), err(after));
    let score = (sb - sa) / sa.max(sb).max(1e-9) + (eb - ea) / ea.max(eb).max(0.05);
    // Shares below which a value counts as unchanged.
    let way = |a: f64, b: f64, least: f64| if (b - a).abs() < 0.1 * a.max(b).max(least) { 0 } else { (b - a).signum() as i32 };
    let (trend, verdict) = if way(sa, sb, 1e-9) * way(ea, eb, 0.05) < 0 {
        ("mixed", "The change helped in one way and hurt in another")
    } else if score < -0.1 {
        ("improved", "The change helped")
    } else if score > 0.1 {
        ("regressed", "The change made it worse")
    } else {
        ("unchanged", "The change made no clear difference")
    };
    let mut t = format!("{verdict}: all differences together {} -> {}, mean outline distance {ea:.2}% -> {eb:.2}% of the size.\n", len_text(sa as f32), len_text(sb as f32));
    for c in ch.iter().filter(|c| c.word != "same") {
        let now = if c.after == 0.0 { "gone".into() } else { len_text(c.after as f32) };
        t += &format!("  {}: {} -> {now}: {}\n", c.word, len_text(c.before as f32), c.text);
    }
    let same = ch.iter().filter(|c| c.word == "same").count();
    if same > 0 {
        t += &format!("  unchanged: {same}\n");
    }
    let rows: Vec<Value> = ch.iter().map(|c| json!({"what": c.word, "before_m": c.before, "after_m": c.after, "text": c.text})).collect();
    (t, json!({"trend": trend, "verdict": verdict, "total_m": [sa, sb], "outline_error_percent": [ea, eb], "changes": rows}))
}

pub fn exit(r: Result<i32, String>) -> i32 {
    r.unwrap_or_else(|e| {
        eprintln!("{e}");
        1
    })
}

/// A completed CLI job. Hosts can select fields without parsing human output.
pub struct Output {
    pub code: i32,
    pub json: Value,
    pub text: Option<String>,
}

pub(crate) fn display(r: Result<Output, String>) -> i32 {
    exit(r.map(|o| {
        match o.text {
            Some(t) => print!("{t}"),
            None => println!("{}", o.json),
        }
        o.code
    }))
}

/// Summarize the same fit as the full report. A hidden part or a part too small
/// to fit has no reliable placement test, even if the outline matches perfectly.
fn compact(m: &Model, r: &Reference, rep: Option<&Report>, v: &Value) -> Value {
    let Some(rep) = rep else {
        return json!({"trend": "unsolved", "camera_sure": v["camera_sure"], "why": v["camera_why"], "unchecked": "all"});
    };
    let mut counts = vec![0usize; m.parts.len()];
    for (sample, _, _) in &rep.samples {
        counts[m.pieces[sample.piece as usize].part as usize] += 1;
    }
    let mut skipped = m.parts.iter().zip(counts).filter(|(_, n)| *n < compare::MIN_FIT_SAMPLES);
    let names: Vec<_> = skipped.by_ref().take(6).map(|(p, _)| &p.name).collect();
    let top: Vec<_> = rep.findings.iter().take(3).map(|f| {
        let mut row = json!({"text": f.text, "sure": f.sure});
        if let Some(other) = &f.also {
            row["or"] = json!(other);
        }
        row
    }).collect();
    let change = &v["change"];
    let mut out = json!({
        "trend": change["trend"].as_str().unwrap_or("baseline"),
        "camera_sure": v["camera_sure"],
        "azimuth_deg": v["camera"]["azimuth_deg"], "elevation_deg": v["camera"]["elevation_deg"],
        "smallest_seen_m": v["smallest_seen_m"],
        "unchecked": {"part_fit": names, "more": skipped.count(), "outline": r.mask.is_none()},
        "differences": rep.findings.len(), "largest": top,
    });
    if !v["camera_also_fits"].is_null() {
        out["camera_also_fits"] = v["camera_also_fits"].clone();
    }
    if !change.is_null() {
        out["total_m"] = change["total_m"].clone();
    }
    if r.mask.is_some() {
        out["outline_error_percent"] = if change.is_null() { json!([v["outline_error_percent"]]) } else { change["outline_error_percent"].clone() };
    }
    out
}

pub fn compare_cmd(a: &[String]) -> i32 {
    display(compare_run(a))
}

fn read_json(p: &str) -> Result<Value, String> {
    reze_files::used(p);
    let s = std::fs::read_to_string(p).map_err(|e| format!("cannot read {p}: {e}"))?;
    serde_json::from_str(&s).map_err(|e| format!("{p}: {e}"))
}

pub fn compare_run(a: &[String]) -> Result<Output, String> {
    let t0 = Instant::now();
    let a = args(a, &["--ref", "--view", "--size", "--pairs", "--mask", "--lens", "--before", "--camera"], &["--json", "--compact"], COMPARE_HELP)?;
    let get = |k: &str| a.map.get(k).map(String::as_str);
    let pic = PathBuf::from(get("ref").ok_or("compare needs --ref PICTURE.png")?);
    let mask = get("mask").map(PathBuf::from);
    let lens = match get("lens").unwrap_or("auto") {
        "auto" => Lens::Auto,
        "drawing" => Lens::Drawing,
        "photo" => Lens::Photo,
        x => return Err(format!("--lens {x}: use auto, drawing or photo")),
    };
    let mut ask = Ask {
        view: view(get("view").unwrap_or("auto"))?,
        lens,
        size: get("size").map(size).transpose()?,
        pairs: get("pairs").unwrap_or(""),
        mask: mask.as_deref(),
        camera: None,
        measured: None,
    };
    let clock = solve::Clock::new();
    let need_mask = get("pairs").is_none() && get("camera").is_none();
    let (m, r) = rayon::join(|| scene::load(&a.file), || read_ref(&pic, &ask, need_mask));
    let (m, r) = (m?, r?);
    clock.tell("reading");
    let mut old = get("before").filter(|b| b.ends_with(".json")).map(read_json).transpose()?;
    let from = get("camera").map(read_json).transpose()?;
    if let Some(v) = from.as_ref().or(old.as_ref()) {
        ask.camera = Some(cam_from(v, r.k).ok_or("the earlier report holds no camera")?);
        ask.measured = v["camera"]["placed"].as_bool();
    }
    let mut s = find_camera(&m, &r, &ask)?;
    // A repeated MCP comparison can use the same private revision on
    // both sides. Solve and measure it once, retaining both report columns.
    let before = get("before").filter(|b| !b.ends_with(".json"));
    let same = before.is_some_and(|b| b == a.file.as_os_str());
    if let Some(b) = before.filter(|_| !same) {
        // Both versions are judged through the same camera: the one that fits better.
        let mb = scene::load(Path::new(b))?;
        let mut sb = find_camera(&mb, &r, &ask)?;
        let l = solve::Level::of(&r, 1e9);
        if sb.fit > s.fit && sb.sure != "not solved" {
            let (fit, iou) = solve::judge(&m, &sb.cam, &l, &r);
            s = Solved { cam: sb.cam, fit, iou, deg: sb.deg, open: sb.open, near: sb.near.clone(), sure: sb.sure, why: sb.why.clone(), ..s };
        } else {
            let (fit, iou) = solve::judge(&mb, &s.cam, &l, &r);
            sb = Solved { cam: s.cam, fit, iou, deg: s.deg, open: s.open, near: s.near.clone(), sure: s.sure, why: s.why.clone(), ..sb };
        }
        let rb = finish(&mb, &r, &sb, &ask);
        old = Some(put_json(&mb, &r, &sb, rb.as_ref()));
    }
    clock.tell("camera");
    let mut rep = finish(&m, &r, &s, &ask);
    if let (Some(rep), None) = (&mut rep, &ask.camera) {
        compare::doubt(&m, &mut s, rep);
    }
    clock.tell("differences");
    let mut v = put_json(&m, &r, &s, rep.as_ref());
    let mut t = String::new();
    match &rep {
        None => {
            t += &camera_line(&r, &s);
            t += if ask.measured.is_some() { "\nNo numbers are given: the model is not where the camera looks.\n" } else { "\nNo numbers are given, because the camera behind the reference was not found. Try --view side|front|top or AZ:EL, --mask, or 4 or more --pairs.\n" };
        }
        Some(rep) => {
            if let Some(o) = old.as_ref().or_else(|| same.then_some(&v)) {
                let (bt, bv) = before_after(o, &v);
                t += &bt;
                v["change"] = bv;
            }
            t += &text(&m, &r, &s, rep);
        }
    }
    v["ms"] = json!((t0.elapsed().as_secs_f64() * 1000.0).round());
    if let Some(o) = get("out") {
        let dir = Path::new(o);
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot make folder {o}: {e}"))?;
        // Keep the previous comparison intact while preparing every image
        // and both reports. An uncertain match has only the object image.
        let mut files = Vec::new();
        let seen = || compare::object_seen(&r).stage(&dir.join("object.png"));
        t += &format!("What was taken for the object: {} (everything else is tinted pink)\n", dir.join("object.png").display());
        if let Some(rep) = &rep {
            let (over, diff, side) = (dir.join("overlay.png"), dir.join("difference.png"), dir.join("side.png"));
            let (x, (y, z)) = rayon::join(
                || {
                    let o = compare::overlay(&r, rep, shown(&r));
                    Ok::<_, String>((o.stage(&over)?, compare::side(&m, &r, &s.cam, &o).stage(&side)?))
                },
                || rayon::join(|| compare::difference(&m, &r, &s.cam, rep, shown(&r)).stage(&diff), seen),
            );
            let (overlay, side_by_side) = x?;
            files.extend([overlay, side_by_side, y?, z?]);
            clock.tell("pictures");
            t += &format!("Pictures: {} (the reference, the model from the same camera, and the overlay)\n", side.display());
            t += &format!("          {} (green = edge found, red = not where it should be, blue = where it should be)\n", over.display());
            t += &format!("          {} (blue = only the reference, orange = only the model)\n", diff.display());
        } else {
            files.push(seen()?);
        }
        let stage = |n: &str, s: &str| reze_files::staged(dir.join(n), s).map_err(|e| format!("cannot write {n}: {e}"));
        files.push(stage("report.txt", &t)?);
        files.push(stage("report.json", &serde_json::to_string_pretty(&v).unwrap_or_default())?);
        for file in files {
            file.done().map_err(|e| format!("cannot publish comparison in {o}: {e}"))?;
        }
    }
    if get("compact").is_some() {
        return Ok(Output { code: if rep.is_some() { 0 } else { 1 }, json: compact(&m, &r, rep.as_ref(), &v), text: None });
    }
    let text = (!a.map.contains_key("json")).then(|| format!("{t}Took {:.2} s\n", t0.elapsed().as_secs_f64()));
    Ok(Output { code: if rep.is_some() { 0 } else { 1 }, json: v, text })
}

pub fn measure_cmd(a: &[String]) -> i32 {
    display(measure_run(a))
}

pub fn measure_run(a: &[String]) -> Result<Output, String> {
    let a = args(a, &["--known", "--points", "--plane", "--axes", "--view", "--origin", "--seen"], &["--json"], MEASURE_HELP)?;
    let im = crate::image::load(&a.file)?;
    let get = |k: &str| a.map.get(k).map(String::as_str);
    let need = |k: &str| get(k).ok_or(format!("measure-ref needs --{k}\n{MEASURE_HELP}"));
    if get("axes").or(get("view")).is_some() {
        if get("plane").is_some() {
            return Err("--plane is for a photo at an angle; it does not go with --axes or --view".into());
        }
        return axes_run(&a, &im, need("known")?);
    }
    if let Some(k) = ["origin", "seen", "out"].iter().find(|k| get(k).is_some()) {
        return Err(format!("{} goes with --axes or --view", if *k == "out" { "-o".into() } else { format!("--{k}") }));
    }
    let (v, notes) = measure(Vec2::new(im.w as f32, im.h as f32), need("known")?, need("points")?, get("plane"))?;
    let rows: Vec<Value> = v.iter().map(|(n, m)| json!({"name": n, "m": m})).collect();
    let text = (!a.map.contains_key("json")).then(|| {
        v.iter().map(|(n, m)| format!("{n}: {m:.3} m\n"))
            .chain(notes.iter().map(|n| format!("Note: {n}\n"))).collect()
    });
    Ok(Output { code: 0, json: json!({"sizes": rows, "notes": notes}), text })
}

/// The camera of a drawing from its marked axes.
fn axes_run(a: &Args, im: &crate::image::Img, known: &str) -> Result<Output, String> {
    let get = |k: &str| a.map.get(k).map(String::as_str);
    let photo = refpic::read(im, None, MAX, false).is_ok_and(|r| r.place);
    let asked = axes::Asked { axes: get("axes"), view: get("view"), known, points: get("points"), origin: get("origin"), seen: get("seen"), photo };
    let f = axes::find(Vec2::new(im.w as f32, im.h as f32), &asked)?;
    let mut camera = cam_json(&f.cam, 1.0, (im.w, im.h));
    camera["placed"] = json!(f.placed);
    let name = |i: usize| ["x", "y", "z"][i];
    let v = json!({
        "camera": camera, "view": f.kind, "faces_seen": axes::sides(&f.cam),
        "pixels_per_meter": f.cam.s, "shortened": f.short,
        "camera_error": {"direction_deg": f.direction_err, "scale_percent": f.scale_err * 100.0},
        "sizes": f.sizes.iter().map(|s| json!({"name": s.name, "m": s.m, "axis": name(s.axis), "error_m": s.err})).collect::<Vec<_>>(),
        "other_way_round": f.mirrored().map(|m| m.iter().zip(["x", "z"]).map(|(v, n)| json!({"axis": n, "azimuth_deg": v.0, "elevation_deg": v.1})).collect::<Vec<_>>()),
        "checked": f.checked, "not_checked": f.unchecked,
    });
    let mut t = f.text();
    if let Some(o) = get("out") {
        let dir = Path::new(o);
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot make folder {o}: {e}"))?;
        let (over, rep) = (dir.join("overlay.png"), dir.join("report.json"));
        let overlay = f.overlay(im).stage(&over)?;
        let report = reze_files::staged(&rep, serde_json::to_string_pretty(&v).unwrap_or_default())
            .map_err(|e| format!("cannot write report.json: {e}"))?;
        overlay.done().map_err(|e| format!("cannot write overlay.png: {e}"))?;
        report.done().map_err(|e| format!("cannot write report.json: {e}"))?;
        t += &format!("Picture with the axes: {}\nFor compare: --camera {}{}\n", over.display(), rep.display(), if f.placed { "" } else { " and one --pairs, since no --origin was given" });
    }
    Ok(Output { code: 0, json: v, text: (!a.map.contains_key("json")).then_some(t) })
}
