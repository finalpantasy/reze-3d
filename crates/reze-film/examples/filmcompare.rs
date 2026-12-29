//! filmcompare A.exr B.exr OUT.png [--strict]: develops two light pictures the same way, side by side, and tells how far apart
//! they are in screen steps (0 to 255). --strict also counts pixel by pixel instead of over 4x4 blocks.

use std::path::Path;

use glam::Vec3;
use reze_film::develop::{develop, Look, Tone};

fn read(f: &str) -> (usize, usize, Vec<Vec3>) {
    let i = image::ImageReader::open(f).unwrap().decode().unwrap().into_rgb32f();
    (i.width() as usize, i.height() as usize, i.into_raw().chunks_exact(3).map(Vec3::from_slice).collect())
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let ((w, h, mut p), (w2, h2, mut q)) = (read(&a[0]), read(&a[1]));
    assert_eq!((w, h), (w2, h2), "the pictures differ in size");
    let mean = |p: &[Vec3]| p.iter().map(|c| c.min(Vec3::splat(4.0))).sum::<Vec3>() / p.len() as f32;
    let (ma, mb) = (mean(&p), mean(&q));
    let look = Look { tone: Tone::Film, bloom: 0.0, vignette: 0.0, grain: 0.0, half: 0.36, seed: 0 };
    let (x, y) = (develop(w, h, &mut p, &look), develop(w, h, &mut q, &look));
    let block = if a.iter().any(|v| v == "--strict") { 1 } else { 4 };
    let (mut sum, mut square, mut n) = (0f64, 0f64, 0f64);
    for by in 0..h / block { for bx in 0..w / block { for k in 0..3 {
        let part = |v: &[u8]| (0..block * block).map(|i| v[((by * block + i / block) * w + bx * block + i % block) * 3 + k] as f64).sum::<f64>() / (block * block) as f64;
        let d = part(&x) - part(&y);
        sum += d.abs(); square += d * d; n += 1.0;
    } } }
    let mut both = Vec::with_capacity(w * h * 6);
    for r in 0..h { both.extend_from_slice(&x[r * w * 3..(r + 1) * w * 3]); both.extend_from_slice(&y[r * w * 3..(r + 1) * w * 3]); }
    reze_film::save_png(Path::new(&a[2]), w as u32 * 2, h as u32, &both).unwrap();
    println!("mean difference {:.2} steps, root mean square {:.2}, light {:.3} {:.3} {:.3} against {:.3} {:.3} {:.3}", sum / n, (square / n).sqrt(), ma.x, ma.y, ma.z, mb.x, mb.y, mb.z);
}
