//! Looks over a finished film for frames that went wrong: broken light, one flat color, or a thing that is
//! there for one frame only.

use serde_json::{json, Value};

const ACROSS: usize = 64;
const DOWN: usize = 36;
/// How far a place must leave both frames beside it, of 255.
const LEAP: f32 = 14.0;
/// Places that must leave at once, of `ACROSS * DOWN`.
const PLACES: usize = 4;

/// What is kept of a frame: a very small copy, and the pixels whose light is not a number.
pub struct Glance {
    small: Vec<[f32; 3]>,
    broken: usize,
    flat: bool,
}

/// `light` holds four half floats for each pixel, `rgb` the developed picture.
pub fn glance(w: usize, h: usize, light: &[u8], rgb: &[u8]) -> Glance {
    // not a number; past the brightest number is only very bright
    let bad = |c: &[u8]| c[1] & 0x7C == 0x7C && (c[1] & 3 != 0 || c[0] != 0);
    let broken = light.chunks_exact(8).take(w * h).filter(|p| bad(&p[0..2]) || bad(&p[2..4]) || bad(&p[4..6])).count();
    let mut sums = vec![([0u32; 3], 0u32); ACROSS * DOWN];
    let (mut lo, mut hi) = ([255u8; 3], [0u8; 3]);
    for (y, row) in rgb.chunks_exact(w * 3).enumerate() {
        let line = y * DOWN / h * ACROSS;
        for (x, p) in row.chunks_exact(3).enumerate() {
            let s = &mut sums[line + x * ACROSS / w];
            for i in 0..3 {
                s.0[i] += p[i] as u32;
                (lo[i], hi[i]) = (lo[i].min(p[i]), hi[i].max(p[i]));
            }
            s.1 += 1;
        }
    }
    let small = sums.iter().map(|(s, n)| s.map(|v| v as f32 / (*n).max(1) as f32)).collect();
    Glance { small, broken, flat: (0..3).all(|i| hi[i] - lo[i] <= 2) }
}

/// Places of `b` that neither the frame before nor the one after can explain, and where the middle of them is.
fn leaps(a: &Glance, b: &Glance, c: &Glance) -> (usize, usize) {
    let mut found = Vec::new();
    for (at, ((a, b), c)) in a.small.iter().zip(&b.small).zip(&c.small).enumerate() {
        if (0..3).any(|i| (b[i] - b[i].clamp(a[i].min(c[i]), a[i].max(c[i]))).abs() > LEAP) {
            found.push(at);
        }
    }
    let middle = |of: fn(usize) -> usize, most: usize| found.iter().map(|p| of(*p)).sum::<usize>() * 3 / (found.len().max(1) * most);
    (found.len(), middle(|p| p / ACROSS, DOWN) * 3 + middle(|p| p % ACROSS, ACROSS))
}

const WHERE: [&str; 9] = ["top left", "top", "top right", "left", "middle", "right", "bottom left", "bottom", "bottom right"];

/// The frames to look at again, counted from 1. `moving`: something was asked to move.
pub fn over(film: &[Glance], fps: f32, moving: bool) -> Value {
    let second = |n: usize| ((n as f32 / fps * 100.0).round() / 100.0) as f64;
    let mut bad: Vec<(usize, String)> = Vec::new();
    for (n, g) in film.iter().enumerate() {
        if g.broken > 0 {
            bad.push((n, format!("{} pixels without a real color", g.broken)));
        }
        if g.flat {
            let c = g.small[0].map(|v| v.round() as u8);
            bad.push((n, format!("one flat color, #{:02x}{:02x}{:02x}", c[0], c[1], c[2])));
        }
    }
    // Something quick leaves its places in every frame: only a frame far above the others is wrong. A wrong frame also makes
    // the two beside it look odd, so the worst goes first and its neighbors are then judged without it.
    let mut left: Vec<usize> = (0..film.len()).filter(|n| !bad.iter().any(|b| b.0 == *n)).collect();
    if left.len() >= 5 {
        let look = |left: &[usize], i: usize| leaps(&film[left[i - 1]], &film[left[i]], &film[left[i + 1]]);
        let mut all: Vec<(usize, usize)> = (0..left.len()).map(|i| if i == 0 || i + 1 == left.len() { (0, 0) } else { look(&left, i) }).collect();
        let mut sorted: Vec<usize> = all[1..all.len() - 1].iter().map(|a| a.0).collect();
        sorted.sort_unstable();
        let usual = sorted[sorted.len() / 2];
        while let Some(i) = (1..all.len().saturating_sub(1)).max_by_key(|i| all[*i].0).filter(|i| all[*i].0 >= PLACES && all[*i].0 > usual * 3) {
            bad.push((left[i], format!("unlike the frames before and after it, {}", WHERE[all[i].1.min(8)])));
            left.remove(i);
            all.remove(i);
            for k in [i - 1, i] {
                if k > 0 && k + 1 < left.len() {
                    all[k] = look(&left, k);
                }
            }
        }
    }
    bad.sort_by_key(|b| b.0);
    let mut j = json!({
        "frames": film.len(),
        "seconds": second(film.len()),
        "bad": bad.iter().map(|(n, why)| json!({ "frame": n + 1, "second": second(*n), "why": why })).collect::<Vec<_>>(),
    });
    if moving && film.len() > 1 && film.windows(2).all(|w| w[0].small == w[1].small) {
        j["still"] = json!("nothing moves in the whole film");
    }
    j
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 320;
    const H: usize = 180;

    /// A gray wall with a light square at `x`, `y`.
    fn frame(x: usize, y: usize, side: usize) -> Vec<u8> {
        (0..W * H).flat_map(|p| {
            let (px, py) = (p % W, p / W);
            let inside = (x..x + side).contains(&px) && (y..y + side).contains(&py);
            if inside { [230, 210, 60] } else { [70 + (px / 8) as u8, 80, 90] }
        }).collect()
    }
    fn see(rgb: &[u8]) -> Glance {
        glance(W, H, &vec![0; W * H * 8], rgb)
    }
    fn bad(film: &[Glance]) -> Vec<(u64, String)> {
        over(film, 24.0, true)["bad"].as_array().unwrap().iter().map(|b| (b["frame"].as_u64().unwrap(), b["why"].as_str().unwrap().into())).collect()
    }

    #[test]
    fn a_good_film_is_left_alone_slow_or_quick() {
        for step in [1, 6, 25] {
            let film: Vec<_> = (0..12).map(|n| see(&frame(n * step, 60, 40))).collect();
            assert_eq!(bad(&film), [], "step {step}");
        }
        // a cut is no fault: what comes after stays
        let film: Vec<_> = (0..12).map(|n| see(&frame(if n < 6 { 20 } else { 220 }, 60, 40))).collect();
        assert_eq!(bad(&film), []);
    }

    #[test]
    fn one_frame_with_something_missing_is_named_with_its_place() {
        let mut film: Vec<_> = (0..24).map(|n| see(&frame(200 + n * 2, 110, 50))).collect();
        film[12] = see(&frame(0, 0, 0));
        let found = bad(&film);
        assert_eq!(found, [(13, "unlike the frames before and after it, bottom right".to_string())]);
        assert_eq!(over(&film, 24.0, true)["bad"][0]["second"], 0.5);
    }

    #[test]
    fn flat_and_broken_frames_are_named_even_first_and_last() {
        let mut film: Vec<_> = (0..6).map(|n| see(&frame(n * 4, 60, 40))).collect();
        film[0] = see(&vec![0; W * H * 3]);
        let mut light = vec![0; W * H * 8];
        light[8 * 700 + 3] = 0x7E;
        light[8 * 900 + 1] = 0xFE;
        light[8 * 901 + 1] = 0x7C;
        film[5] = glance(W, H, &light, &frame(20, 60, 40));
        assert_eq!(bad(&film), [(1, "one flat color, #000000".to_string()), (6, "2 pixels without a real color".to_string())]);
    }

    #[test]
    fn a_film_that_should_move_and_does_not_says_so() {
        let film: Vec<_> = (0..6).map(|_| see(&frame(30, 60, 40))).collect();
        assert!(over(&film, 24.0, true)["still"].is_string() && over(&film, 24.0, false)["still"].is_null());
    }
}
