//! skyview OUT.png CLOUDS [HAZE]: the computed sky, the upper half of the round view, to look at while working on it.
use glam::Vec3;
use reze_film::{develop::{develop, Look, Tone}, sky::{From, Sky, Wish}};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let n = |i: usize, or| a.get(i).map_or(or, |v| v.parse().unwrap());
    let t = std::time::Instant::now();
    let s = Sky::new(&Wish { from: From::Sky, sun: Some((-20.0, 32.0)), haze: n(2, 1.0), clouds: n(1, 0.35), turn: 0.0, stops: 0.0, az: 35.0, raw: false }, None).unwrap();
    println!("{:.0} ms", t.elapsed().as_secs_f64() * 1e3);
    // An ordinary 50 mm view, 6 degrees up.
    let (w, h) = (1280, 720);
    let (f, r) = (Vec3::new(0.0, 0.16, 1.0).normalize(), Vec3::NEG_X); let u = r.cross(f);
    let mut px: Vec<Vec3> = (0..w * h).map(|i| {
        let d = f + r * ((i % w) as f32 / w as f32 - 0.5) * 0.9 - u * ((i / w) as f32 / h as f32 - 0.5) * 0.506;
        let d = d.normalize();
        let x = ((d.x.atan2(d.z) / std::f32::consts::TAU + 0.5).fract() * s.w as f32) as usize;
        let y = (d.y.clamp(-1.0, 1.0).acos() / std::f32::consts::PI * s.h as f32) as usize;
        s.px[y.min(s.h - 1) * s.w + x.min(s.w - 1)]
    }).collect();
    let out = develop(w, h, &mut px, &Look { tone: Tone::Film, bloom: 0.0, vignette: 0.0, grain: 0.0, half: 0.36, seed: 0 });
    reze_film::save_png(std::path::Path::new(&a[0]), w as u32, h as u32, &out).unwrap();
}
