//! One passing model for each of tasks 1, 2, 5 and 7.

use crate::common::*;
use std::f32::consts::TAU;

/// Wheel triangles scale with `seg`.
pub fn truck(seg: usize) -> Scene {
    let mut s = Scene::new();
    let mut chassis = vec![bx([-0.5, 0.6, -3.45], [0.5, 1.05, 3.45], TEXTURED)];
    chassis.push(bx([-0.851, 0.45, 2.3], [0.851, 0.62, 2.5], PLAIN));
    chassis.push(bx([-0.601, 0.45, -2.1], [0.601, 0.62, -1.9], PLAIN));
    s.part("chassis", None, [0.0; 3], chassis);
    s.part("cab", None, [0.0; 3], vec![bx([-1.1, 1.05, 1.0], [1.1, 2.6, 3.45], PLAIN)]);
    s.part("cargo_box", None, [0.0; 3], vec![bx([-1.15, 1.05, -3.45], [1.15, 3.2, 0.95], PLAIN)]);
    for (name, side) in [("door_l", 1.0f32), ("door_r", -1.0)] {
        let x = |a: f32, b: f32| ((a * side).min(b * side), (a * side).max(b * side));
        let (a, b) = x(1.1, 1.14);
        let (c, d) = x(1.14, 1.142);
        s.part(name, None, [1.1 * side, 1.2, 2.8], vec![bx([a, 1.2, 1.6], [b, 2.4, 2.8], PLAIN), bx([c, 1.8, 1.7], [d, 2.3, 2.7], GLASS)]);
    }
    s.part("rear_door_l", None, [1.15, 1.05, -3.5], vec![bx([0.002, 1.05, -3.5], [1.15, 3.2, -3.45], PLAIN)]);
    s.part("rear_door_r", None, [-1.15, 1.05, -3.5], vec![bx([-1.15, 1.05, -3.5], [-0.002, 3.2, -3.45], PLAIN)]);
    let wheels = [(1.0, 2.4, 0.3), (-1.0, 2.4, 0.3), (0.7, -2.0, 0.2), (0.9, -2.0, 0.2), (-0.7, -2.0, 0.2), (-0.9, -2.0, 0.2)];
    for (i, (x, z, w)) in wheels.iter().enumerate() {
        let c = [*x, 0.5, *z];
        s.part(&format!("wheel_{}", i + 1), None, c, vec![cyl(c, 0, 0.5, -w / 2.0, w / 2.0, seg, PLAIN)]);
    }
    for (name, side) in [("mirror_l", 1.0f32), ("mirror_r", -1.0)] {
        let (a, b) = ((1.1 * side).min(1.25 * side), (1.1 * side).max(1.25 * side));
        s.part(name, None, [0.0; 3], vec![bx([a, 2.1, 3.0], [b, 2.3, 3.1], PLAIN)]);
    }
    for (name, x) in [("headlight_l", 0.7), ("headlight_r", -0.7)] {
        s.part(name, None, [0.0; 3], vec![bx([x - 0.15, 1.2, 3.45], [x + 0.15, 1.4, 3.5], PLAIN)]);
    }
    s.part("steering_wheel", None, [0.0; 3], vec![torus([0.5, 1.8, 2.9], 2, 0.2, 0.02, 24)]);
    for (name, x) in [("seat_l", 0.5), ("seat_r", -0.5)] {
        s.part(name, None, [0.0; 3], vec![bx([x - 0.25, 1.2, 1.4], [x + 0.25, 2.0, 2.0], PLAIN)]);
    }
    for i in 1..=6 {
        s.channel("drive", turn(&format!("wheel_{i}"), 0, 2.0, 8, |f| 360.0 * f));
    }
    for (name, deg) in [("door_l", -70.0), ("door_r", 70.0), ("rear_door_l", -250.0), ("rear_door_r", 250.0)] {
        s.channel("doors", turn(name, 1, 3.0, 12, move |f| deg * f));
    }
    s
}

/// The front wall: a grid of cells with the openings left out; only outer faces are written.
fn front_wall(holes: &[[f32; 4]]) -> Prim {
    let cuts = |lo: f32, hi: f32, a: usize, b: usize| {
        let mut c: Vec<f32> = holes.iter().flat_map(|h| [h[a], h[b]]).chain([lo, hi]).collect();
        c.sort_by(f32::total_cmp);
        c.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
        c
    };
    let (xs, ys) = (cuts(-4.5, 4.5, 0, 1), cuts(0.0, 9.5, 2, 3));
    let solid = |i: isize, j: isize| {
        if i < 0 || j < 0 || i as usize >= xs.len() - 1 || j as usize >= ys.len() - 1 {
            return false;
        }
        let (x, y) = ((xs[i as usize] + xs[i as usize + 1]) / 2.0, (ys[j as usize] + ys[j as usize + 1]) / 2.0);
        !holes.iter().any(|h| x > h[0] && x < h[1] && y > h[2] && y < h[3])
    };
    let mut out = Prim { mat: PLAIN, ..Default::default() };
    for i in 0..xs.len() as isize - 1 {
        for j in 0..ys.len() as isize - 1 {
            if !solid(i, j) {
                continue;
            }
            let cell = bx([xs[i as usize], ys[j as usize], 3.4], [xs[i as usize + 1], ys[j as usize + 1], 3.7], PLAIN);
            // face order of bx: -x, +x, -y, +y, -z, +z
            let open = [!solid(i - 1, j), !solid(i + 1, j), !solid(i, j - 1), !solid(i, j + 1), true, true];
            let base = out.v.len() as u32;
            out.v.extend(&cell.v);
            for (f, pair) in cell.t.chunks(2).enumerate() {
                if open[f] {
                    out.t.extend(pair.iter().map(|t| t.map(|v| v + base)));
                }
            }
        }
    }
    out
}

pub struct Building {
    pub recess: f32,
    pub upper_row: f32,
    pub door_width: f32,
}

impl Default for Building {
    fn default() -> Self {
        Building { recess: 0.15, upper_row: 7.5, door_width: 0.99 }
    }
}

pub fn building(b: Building) -> Scene {
    let mut s = Scene::new();
    let mut holes: Vec<(String, [f32; 4])> = Vec::new();
    for (row, y) in [4.5, b.upper_row].into_iter().enumerate() {
        for i in 0..7 {
            let x = -3.6 + 1.2 * i as f32;
            holes.push((format!("window_{}", row * 7 + i + 1), [x - 0.4, x + 0.4, y - 0.7, y + 0.7]));
        }
    }
    holes.push(("shop_window_1".into(), [-4.0, -2.0, 0.5, 2.5]));
    holes.push(("shop_window_2".into(), [-1.5, 0.5, 0.5, 2.5]));
    let mut all: Vec<[f32; 4]> = holes.iter().map(|h| h.1).collect();
    all.push([1.2, 2.2, 0.0, 2.2]);
    all.push([3.0, 4.0, 0.0, 2.2]);
    let walls = vec![
        front_wall(&all),
        bx([-4.5, 0.0, -4.0], [-4.2, 9.5, 3.4], TEXTURED),
        bx([4.2, 0.0, -4.0], [4.5, 9.5, 3.4], PLAIN),
        bx([-4.2, 0.0, -4.0], [4.2, 9.5, -3.7], PLAIN),
    ];
    s.part("walls", None, [0.0; 3], walls);
    s.part("roof", None, [0.0; 3], vec![bx([-4.5, 9.5, -4.0], [4.5, 10.5, 3.7], PLAIN)]);
    for (name, x) in [("door_shop", 1.2), ("door_side", 3.0)] {
        s.part(name, None, [x, 0.0, 3.5], vec![bx([x, 0.0, 3.5], [x + b.door_width, 2.19, 3.55], PLAIN)]);
    }
    let front = 3.7 - b.recess;
    for (name, h) in &holes {
        s.part(name, None, [0.0; 3], vec![bx([h[0], h[2], front - 0.02], [h[1], h[3], front], GLASS)]);
    }
    s.part("awning", None, [0.0; 3], vec![bx([-4.1, 2.7, 3.7], [0.6, 2.9, 4.0], PLAIN)]);
    s.part("sign", None, [0.0; 3], vec![bx([0.8, 2.9, 3.7], [3.0, 3.4, 3.75], PLAIN)]);
    s.part("chimney", None, [0.0; 3], vec![bx([2.0, 10.5, -1.0], [2.6, 11.0, -0.4], PLAIN)]);
    s.part("drainpipe", None, [0.0; 3], vec![bx([4.3, 0.0, 3.7], [4.4, 9.5, 3.8], PLAIN)]);
    for name in ["door_shop", "door_side"] {
        s.channel("open", turn(name, 1, 2.0, 8, |f| 90.0 * f));
    }
    s
}

pub struct Reel {
    pub rotor_turns: f32,
    pub slide: f32,
    pub windings: usize,
}

impl Default for Reel {
    fn default() -> Self {
        Reel { rotor_turns: 10.0, slide: 0.008, windings: 28 }
    }
}

pub fn reel(o: Reel) -> Scene {
    let mut s = Scene::new();
    let axle = [0.0, -0.09, 0.0];
    s.part("foot", None, [0.0; 3], vec![bx([-0.006, -0.01, -0.03], [0.006, 0.0, 0.03], PLAIN)]);
    s.part("body", None, [0.0; 3], vec![bx([-0.015, -0.135, -0.06], [0.015, -0.01, 0.0], TEXTURED), cyl(axle, 2, 0.004, 0.0, 0.03, 16, PLAIN)]);
    s.part("rotor", None, axle, vec![tube(axle, 2, 0.006, 0.0235, 0.0002, 0.008, 48)]);
    s.part("spool", None, axle, vec![tube(axle, 2, 0.0045, 0.022, 0.02, 0.055, 48)]);
    let step = 0.028 / o.windings as f32;
    let line = (0..o.windings).map(|i| torus([0.0, -0.09, 0.022 + step * i as f32], 2, 0.02245, 0.0004, 32)).collect();
    s.part("line", Some("spool"), axle, line);
    s.part("drag_knob", Some("spool"), axle, vec![cyl(axle, 2, 0.006, 0.0551, 0.065, 16, PLAIN)]);
    let hinge = [0.0, -0.09, 0.004];
    let bail = vec![
        bx([0.024, -0.091, 0.004], [0.026, -0.089, 0.06], PLAIN),
        bx([-0.026, -0.091, 0.004], [-0.024, -0.089, 0.06], PLAIN),
        bx([-0.024, -0.091, 0.058], [0.024, -0.089, 0.06], PLAIN),
    ];
    s.part("bail", Some("rotor"), hinge, bail);
    s.part("roller", Some("bail"), [0.0, -0.09, 0.059], vec![bx([0.026, -0.0915, 0.055], [0.029, -0.0885, 0.06], PLAIN)]);
    let crank = [0.015, -0.06, -0.03];
    s.part("handle", None, crank, vec![bx([0.0152, -0.09, -0.033], [0.019, -0.057, -0.027], PLAIN), bx([-0.0375, -0.064, -0.034], [-0.0152, -0.056, -0.026], PLAIN)]);
    s.part("knob", Some("handle"), [0.019, -0.09, -0.03], vec![bx([0.019, -0.094, -0.034], [0.0375, -0.086, -0.026], PLAIN)]);
    s.channel("retrieve", turn("handle", 0, 2.0, 16, |f| 720.0 * f));
    let turns = o.rotor_turns;
    s.channel("retrieve", turn("rotor", 2, 2.0, 80, move |f| 360.0 * turns * f));
    let a = o.slide;
    s.channel("retrieve", slide("spool", 2.0, 40, move |f| [0.0, -0.09, a * (f * 2.0 * TAU).sin()]));
    s.channel("cast_open", turn("bail", 0, 0.5, 8, |f| 150.0 * f));
    s
}

pub struct Fish {
    pub rings: usize,
    pub wave_sign: f32,
    pub jaw: f32,
    pub animated_joints: usize,
}

impl Default for Fish {
    fn default() -> Self {
        Fish { rings: 40, wave_sign: 1.0, jaw: 25.0, animated_joints: 10 }
    }
}

const JOINTS: usize = 10;

fn joint_z(i: usize) -> f32 {
    0.2 - 0.04 * i as f32
}

pub fn fish(o: Fish) -> Scene {
    let mut s = Scene::new();
    s.images[0] = png_of(16, 16, |_, y| if y < 8 { 60 } else { 200 });
    let (z0, z1) = (-0.165f32, 0.225f32);
    let n = o.rings;
    let mut body = loft(n, 16, false, true, TEXTURED, |i, a| {
        let f = i as f32 / (n - 1) as f32;
        let u = 2.0 * f - 1.0;
        let r = (1.0 - u * u).max(0.0).sqrt().max(if f < 0.5 { 0.18 } else { 0.12 });
        [0.035 * r * a.cos(), 0.07 * r * a.sin(), z0 + (z1 - z0) * f]
    });
    body.uv = body.v.iter().map(|p| [(p[2] - z0) / (z1 - z0), (0.5 - p[1] / 0.14).clamp(0.01, 0.99)]).collect();
    for p in &body.v {
        let f = ((0.2 - p[2]) / 0.04).clamp(0.0, (JOINTS - 1) as f32);
        let a = (f.floor() as usize).min(JOINTS - 2);
        let w = f - a as f32;
        body.joints.push([a as u16, a as u16 + 1, 0, 0]);
        body.weights.push([1.0 - w, w, 0.0, 0.0]);
    }
    for i in 0..JOINTS {
        let parent = (i > 0).then(|| format!("spine_{}", i - 1));
        s.part(&format!("spine_{i}"), parent.as_deref(), [0.0, 0.0, joint_z(i)], vec![]);
        s.joints.push(format!("spine_{i}"));
    }
    s.node("body", None, [0.0; 3], vec![body]).skinned = true;
    s.part("jaw", Some("spine_0"), [0.0, -0.02, 0.19], vec![]);
    let fin = |s: &mut Scene, name: &str, joint: usize, lo: V3, hi: V3| {
        s.part(name, Some(&format!("spine_{joint}")), [0.0, 0.0, joint_z(joint)], vec![bx(lo, hi, PLAIN)]);
    };
    fin(&mut s, "eye_l", 1, [0.018, 0.012, 0.155], [0.032, 0.026, 0.17]);
    fin(&mut s, "eye_r", 1, [-0.032, 0.012, 0.155], [-0.018, 0.026, 0.17]);
    fin(&mut s, "fin_dorsal", 4, [-0.001, 0.055, -0.02], [0.001, 0.09, 0.06]);
    fin(&mut s, "fin_anal", 7, [-0.001, -0.09, -0.1], [0.001, -0.04, -0.06]);
    fin(&mut s, "fin_pec_l", 3, [0.028, -0.012, 0.08], [0.045, -0.01, 0.11]);
    fin(&mut s, "fin_pec_r", 3, [-0.045, -0.012, 0.08], [-0.028, -0.01, 0.11]);
    fin(&mut s, "fin_pelvic_l", 4, [0.006, -0.09, 0.04], [0.008, -0.055, 0.07]);
    fin(&mut s, "fin_pelvic_r", 4, [-0.008, -0.09, 0.04], [-0.006, -0.055, 0.07]);
    fin(&mut s, "fin_tail", 9, [-0.001, -0.06, -0.225], [0.001, 0.06, -0.16]);
    let sign = o.wave_sign;
    let world = move |i: usize, f: f32| {
        let amp = (0.05 * (i as f32 / 9.0).powi(2)).max(0.003);
        amp * (TAU * f - sign * 0.35 * i as f32).sin()
    };
    for i in 0..o.animated_joints {
        let rest_z = if i == 0 { 0.2 } else { -0.04 };
        s.channel("swim", slide(&format!("spine_{i}"), 1.0, 32, move |f| [world(i, f) - if i == 0 { 0.0 } else { world(i - 1, f) }, 0.0, rest_z]));
    }
    let jaw = o.jaw;
    s.channel("bite", turn("jaw", 0, 0.4, 8, move |f| jaw * (f * std::f32::consts::PI).sin()));
    s
}
