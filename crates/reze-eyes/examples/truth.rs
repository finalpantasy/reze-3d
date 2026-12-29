//! How often is `reze compare` right about where it stands, and does it know? Pictures of known models
//! from known cameras, as photos (with shade on the ground) and as drawings; the model is the
//! same, or has a size well off or two sizes a little off. The answers are then held against what is known. Limits are chosen on
//! the models marked `tune` only; the ones marked `held` are for the final count.
//!
//!     truth REZE.EXE SCRIPTS_FOLDER OUT_FOLDER [words of the cases to run]
//!
//! Models and pictures stay in OUT_FOLDER, so a second run only measures the comparing.
use rayon::prelude::*;
use reze_eyes::cli::{find_camera, finish, read_ref, Ask};
use reze_eyes::compare::{doubt, Size};
use reze_eyes::scene::{load, Model};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Half, script, the sizes to change, and how many turns about its height look the same.
const MODELS: [(&str, &str, &[&str], u32); 18] = [
    ("tune", "chair", &["seat_h=52cm", "seat_h=47cm,d=44cm"], 1),
    ("tune", "street_sign", &["h=2.5m", "r=36.5cm"], 1),
    ("tune", "stool", &["h=77cm"], 3),
    ("tune", "table", &["h=85cm", "w=1.66m,h=72cm"], 2),
    ("tune", "hammer", &[], 1),
    ("tune", "garden_rail", &[], 2),
    ("tune", "stairs", &["run=32cm", "run=29cm,w=1.05m"], 1),
    ("tune", "sofa", &["d=95cm", "w=1.76m,d=81cm"], 1),
    ("tune", "drawer_unit", &[], 1),
    ("held", "bookshelf", &["d=38cm", "d=32cm,h=1.76m"], 1),
    ("held", "shop_sign", &["board_w=72cm", "board_w=63cm,board_h=33cm"], 1),
    ("held", "desk_lamp", &[], 1),
    ("held", "walking_table", &[], 2),
    ("held", "window", &["h=1.5m", "w=1.25m,h=1.27m"], 2),
    ("held", "fence", &["gap=15.6cm"], 2),
    ("held", "porch", &[], 1),
    ("held", "crate", &["t=5.6cm"], 4),
    ("held", "pipe_manifold", &[], 1),
];
const CAMERAS: [(i32, i32); 3] = [(35, 20), (-40, 32), (15, 5)];
const KINDS: [&str; 2] = ["shade", "drawing"];

struct Case {
    name: String,
    same: bool,
    drawing: bool,
    held: bool,
    sure: &'static str,
    off: f32,
    said: f32,
    fit: f32,
    overlap: f32,
    lines: usize,
    ms: f64,
    first: String,
}

impl Case {
    /// Called certain while the camera is more than twice as far off as was said, and by enough to matter.
    fn lie(&self) -> bool {
        self.sure == "good" && self.off > (2.0 * self.said).max(1.0)
    }
}

fn run(exe: &Path, args: &[&str]) {
    let o = Command::new(exe).args(args).output().unwrap();
    assert!(o.status.success(), "{}: {}{}", args.join(" "), String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
}

/// Degrees between two viewing directions.
fn apart(a: (f32, f32), b: (f32, f32)) -> f32 {
    let v = |(az, el): (f32, f32)| {
        let ((sa, ca), (se, ce)) = (az.to_radians().sin_cos(), el.to_radians().sin_cos());
        glam::Vec3::new(sa * ce, se, ca * ce)
    };
    v(a).dot(v(b)).clamp(-1.0, 1.0).acos().to_degrees()
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [exe, scripts, out, only @ ..] = &a[..] else {
        eprintln!("truth REZE.EXE SCRIPTS_FOLDER OUT_FOLDER [words]");
        std::process::exit(2);
    };
    let (exe, scripts, out) = (PathBuf::from(exe), PathBuf::from(scripts), PathBuf::from(out));
    std::fs::create_dir_all(&out).unwrap();
    let text = |p: &Path| p.to_string_lossy().into_owned();
    let glb = |name: &str, set: &str| out.join(format!("{name}-{}.glb", set.replace(['=', ','], "-")));
    let mut jobs = Vec::new();
    for (half, name, sets, turns) in MODELS {
        for kind in KINDS {
            for cam in CAMERAS {
                for set in std::iter::once("").chain(sets.iter().copied()) {
                    let id = format!("{half}-{name}-{}-{kind}-{}-{}", if set.is_empty() { "same" } else { set }, cam.0, cam.1).replace(['=', ','], "-");
                    if only.iter().all(|w| id.contains(w.as_str())) {
                        jobs.push((id, name, set, turns, kind, cam, half == "held"));
                    }
                }
            }
        }
    }
    let mut models: HashMap<(&str, &str), Model> = HashMap::new();
    for (_, name, set, ..) in &jobs {
        for set in ["", *set] {
            models.entry((name, set)).or_insert_with(|| {
                let to = glb(name, set);
                if !to.exists() {
                    let (src, to) = (text(&scripts.join(format!("{name}.rz"))), text(&to));
                    let mut line = vec!["make", &src, "-o", &to, "--textures", "1k"];
                    line.extend(set.split(',').filter(|s| !s.is_empty()).flat_map(|s| ["--set", s]));
                    run(&exe, &line);
                }
                load(&to).unwrap()
            });
        }
    }
    let shot = |name: &str, kind: &str, cam: (i32, i32)| out.join(format!("{name}-{kind}_az{}_el{}.png", cam.0, cam.1));
    let mut shots: Vec<(&str, &str)> = jobs.iter().filter(|j| !shot(j.1, j.4, j.5).exists()).map(|j| (j.1, j.4)).collect();
    shots.dedup();
    let pool = |n: usize| rayon::ThreadPoolBuilder::new().num_threads(n).build().unwrap();
    pool(3).install(|| {
        shots.par_iter().for_each(|(name, kind)| {
            let (from, to) = (text(&glb(name, "")), text(&out.join(format!("{name}-{kind}.png"))));
            let views = CAMERAS.map(|c| format!("{}:{}", c.0, c.1)).join(",");
            let high = format!("{}", models[&(*name, "")].size * 1.15);
            let mut line = vec!["shot", &from, "-o", &to, "--views", &views, "--size", "900x700", "--quality", "1"];
            match *kind {
                "drawing" => line.extend(["--no-ground", "--ortho", &high]),
                _ => {}
            }
            run(&exe, &line);
        })
    });
    let t0 = std::time::Instant::now();
    let cases: Vec<Case> = pool(8).install(|| {
        jobs.par_iter()
            .map(|(id, name, set, turns, kind, cam, held)| {
                let (truth, m) = (&models[&(*name, "")], &models[&(*name, *set)]);
                let ask = Ask { size: Some(Size { axis: 1, meters: truth.hi.y - truth.lo.y }), ..Ask::default() };
                let r = read_ref(&shot(name, kind, *cam), &ask, true).unwrap();
                let t = std::time::Instant::now();
                let mut s = find_camera(m, &r, &ask).unwrap();
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                let mut rep = finish(m, &r, &s, &ask);
                if let Some(rep) = &mut rep {
                    doubt(m, &mut s, rep);
                }
                let (az, el, _) = s.cam.angles();
                let off = (0..*turns).map(|i| apart((az + 360.0 / *turns as f32 * i as f32, el), (cam.0 as f32, cam.1 as f32))).fold(360.0, f32::min);
                let found = rep.map(|r| r.findings).unwrap_or_default();
                Case {
                    name: id.clone(),
                    same: set.is_empty(),
                    drawing: *kind == "drawing",
                    held: *held,
                    sure: s.sure,
                    off,
                    said: s.deg * 2.0,
                    fit: s.fit,
                    overlap: s.iou,
                    lines: found.iter().filter(|f| f.sure == "good").count(),
                    ms,
                    first: format!("{}; {}", s.why, found.first().map_or(String::new(), |f| format!("[{}] {}", f.sure, f.text))),
                }
            })
            .collect()
    });
    for c in &cases {
        println!("{:<46} {}{:<10} off {:5.1} said {:4.1} lines {:.2} overlap {:.3} {:5.0} ms | {:2} sure | {}", c.name, if c.lie() { "LIE " } else { "    " }, c.sure, c.off, c.said, c.fit, c.overlap, c.ms, c.lines, c.first);
    }
    println!("\n{} cases in {:.0} s", cases.len(), t0.elapsed().as_secs_f64());
    println!("{:<34} cases  good  ..of them right  ..off over twice what was said  weak (within 1 degree)  not solved  sure lines on the same model  ms", "");
    for held in [false, true] {
        for drawing in [false, true] {
            for same in [true, false] {
                let of: Vec<&Case> = cases.iter().filter(|c| c.same == same && c.drawing == drawing && c.held == held).collect();
                let count = |f: &dyn Fn(&Case) -> bool| of.iter().filter(|c| f(c)).count();
                println!(
                    "{:<34} {:5} {:5} {:17} {:31} {:12} ({:3}) {:17} {:30} {:6.0}",
                    format!("{}, {}, {}", if held { "held" } else { "tune" }, if drawing { "drawing" } else { "photo" }, if same { "same model" } else { "sizes off" }),
                    of.len(),
                    count(&|c| c.sure == "good"),
                    count(&|c| c.sure == "good" && !c.lie()),
                    count(&Case::lie),
                    count(&|c| c.sure == "weak"),
                    count(&|c| c.sure == "weak" && c.off <= 1.0),
                    count(&|c| c.sure == "not solved"),
                    if same { of.iter().map(|c| c.lines).sum::<usize>() } else { 0 },
                    of.iter().map(|c| c.ms).sum::<f64>() / of.len().max(1) as f64,
                );
            }
        }
    }
}
