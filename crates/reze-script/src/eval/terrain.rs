//! A repeatable patch of land. Sampling density can change without moving the pad or reseeding the hills.

use super::{ask::Args, color, heights::grid_mesh, plain_look, random_unit, Piece, Res, Run, Val, LENGTH, PLAIN};
use serde_json::json;

fn smooth(t: f64) -> f64 {
    t * t * (3.0 - 2.0 * t)
}

/// Interpolate a seeded value at each lattice corner, rotating successive octaves to soften grid lines.
fn relief(mut x: f64, mut z: f64, seed: u32) -> f64 {
    let mix = |a, b, t| a + (b - a) * t;
    let mut height = 0.0;
    for weight in [0.60, 0.25, 0.10, 0.05] {
        let (i, j) = (x.floor(), z.floor());
        // All four octaves stay well inside signed 16-bit coordinates.
        let corner = |i: f64, j: f64| {
            let key = (u64::from(i as i16 as u16) << 16) | u64::from(j as i16 as u16);
            random_unit((u64::from(seed) << 32) | key) - 0.5
        };
        let row = |j| mix(corner(i, j), corner(i + 1.0, j), smooth(x - i));
        height += weight * mix(row(j), row(j + 1.0), smooth(z - j));
        (x, z) = (1.6 * x - 1.2 * z + 3.7, 1.2 * x + 1.6 * z - 8.9);
    }
    height
}

#[derive(Clone, Copy)]
struct Strip {
    lo: f64,
    hi: f64,
    falloff: f64,
}

impl Strip {
    fn distance(self, v: f64) -> f64 {
        (self.lo - v).max(v - self.hi).max(0.0)
    }
}

/// Split rows and columns at the exact pad edges. Otherwise a coarse triangle can span the
/// transition, leaving a prop floating even when every sample inside the pad is level.
fn axis(span: f64, step: f64, pad: Option<Strip>) -> Res<Vec<f64>> {
    let edge = span / 2.0;
    let mut points = vec![-edge];
    let mut to = |end: f64, minimum: usize| {
        let start = *points.last().unwrap();
        if end > start {
            let n = minimum.max(((end - start) / step).ceil() as usize);
            points.extend((1..n).map(|i| start + (end - start) * i as f64 / n as f64));
            points.push(end);
        }
    };
    if let Some(s) = pad {
        let tol = span * f32::EPSILON as f64;
        if s.lo < -edge - tol || s.hi > edge + tol {
            return Err("terrain: the pad must fit within the land, including its x and z offsets".into());
        }
        // Keep three intervals through each shoulder even on a sparse grid.
        let snap = |v: f64| if v <= -edge + tol { -edge } else if v >= edge - tol { edge } else { v };
        if snap(s.lo) as f32 >= snap(s.hi) as f32 {
            return Err("terrain: the pad is too narrow for this span".into());
        }
        to(snap(s.lo - s.falloff), 1);
        to(snap(s.lo), 3);
        to(snap(s.hi), 1);
        to(snap(s.hi + s.falloff), 3);
    }
    to(edge, 1);
    if points.windows(2).any(|w| w[1] as f32 <= w[0] as f32) {
        return Err("terrain: the pad or its falloff is too small for this span".into());
    }
    Ok(points)
}

/// Shade the existing grid directly. A generic tint pass can subdivide it far past the requested budget.
fn shade(mesh: &mut reze_types::MeshData, grass: &str, soil: &str, high: f64) -> Res<()> {
    let read = |s| color(s, true).map_err(|e| format!("terrain: {e}"));
    let (grass, soil) = (read(grass)?, read(soil)?);
    for (p, n) in mesh.positions.iter().zip(&mesh.normals) {
        let elevation = if high > 0.0 { (f64::from(p[1]) / high + 0.5).clamp(0.0, 1.0) } else { 0.5 };
        let cover = smooth(((f64::from(n[1]) - 0.6) / 0.4).clamp(0.0, 1.0));
        let channel = |k: usize| {
            let earth = soil[k] * (0.55 + 0.45 * elevation);
            let leaf = grass[k] * (0.45 + 0.55 * elevation);
            (earth + cover * (leaf - earth)) as f32
        };
        mesh.colors.push([channel(0), channel(1), channel(2), 1.0]);
    }
    Ok(())
}

pub(super) fn make(run: &mut Run, mut args: Args<'_>) -> Res<Val> {
    let wide = args.num(0, LENGTH)?;
    let high = args.num(1, LENGTH)?;
    let deep = args.num(2, LENGTH)?;
    let seed = args.num(3, PLAIN)?;
    let cells = args.num(4, PLAIN)?;
    let pad = args.point_or(5)?;
    let short = wide.min(deep);
    let long = wide.max(deep);
    if ![wide, high, deep].iter().all(|v| v.is_finite()) || short <= 0.0 || high < 0.0 {
        return Err("terrain: width and depth must be positive and height cannot be negative".into());
    }
    if !(0.0..=u32::MAX as f64).contains(&seed) || seed.fract() != 0.0 {
        return Err("terrain: seed must be a whole number from 0 to 4294967295".into());
    }
    if !(4.0..=128.0).contains(&cells) || cells.fract() != 0.0 {
        return Err("terrain: cells must be a whole number from 4 to 128".into());
    }
    let (px, pz, level) = if let Some(p) = pad {
        let x = args.num_or(6, LENGTH, 0.0)?;
        let z = args.num_or(7, LENGTH, 0.0)?;
        let falloff = args.num_or(8, LENGTH, short / 8.0)?;
        if !p.is_finite() || !x.is_finite() || !z.is_finite() || p.x <= 0.0 || p.z <= 0.0 {
            return Err("terrain: pad needs [positive width, elevation, positive depth]".into());
        }
        if !falloff.is_finite() || falloff <= 0.0 {
            return Err("terrain: falloff must be a positive length".into());
        }
        let strip = |center: f64, size: f64| Some(Strip { lo: center - size / 2.0, hi: center + size / 2.0, falloff });
        (strip(x, p.x), strip(z, p.z), p.y)
    } else {
        if args.v.iter().skip(6).take(3).any(|v| !matches!(v, Val::Unset)) {
            return Err("terrain: x, z and falloff need a pad such as pad: [21m, 0m, 18m]".into());
        }
        (None, None, 0.0)
    };
    let bottom = (-high / 2.0).min(level) - short / 50.0;
    let step = long / cells;
    if !(short as f32).is_normal() || !(long as f32).is_finite() || !(bottom as f32).is_finite()
        || !(level as f32).is_finite() || bottom as f32 >= level as f32 {
        return Err("terrain: dimensions are outside the mesh precision range".into());
    }
    let xs = axis(wide, step, px)?;
    let zs = axis(deep, step, pz)?;
    let mut top = Vec::with_capacity(xs.len() * zs.len());
    for &z in &zs {
        for &x in &xs {
            let natural = high * relief(3.0 * x / long, 3.0 * z / long, seed as u32);
            let y = match (px, pz) {
                (Some(a), Some(b)) => {
                    let t = a.distance(x).hypot(b.distance(z)) / a.falloff;
                    if t >= 1.0 { natural } else { level + smooth(t) * (natural - level) }
                }
                _ => natural,
            };
            top.push([x as f32, y as f32, z as f32]);
        }
    }
    let point = |i: usize, j: usize| top[j * xs.len() + i];
    let mut mesh = grid_mesh([xs.len(), zs.len()], [wide, deep], bottom as f32, point);
    // Smoothstep has zero slope where the grade meets the pad, even next to a coarse shoulder.
    if let (Some(a), Some(b)) = (px, pz) {
        for (j, &z) in zs.iter().enumerate() {
            for (i, &x) in xs.iter().enumerate() {
                if a.distance(x) == 0.0 && b.distance(z) == 0.0 {
                    mesh.normals[j * xs.len() + i] = [0.0, 1.0, 0.0];
                }
            }
        }
    }
    if mesh.normals.iter().any(|n| !n.iter().all(|v| v.is_finite()) || *n == [0.0; 3]) {
        return Err("terrain: the grade is too steep for the mesh precision".into());
    }
    let look = match (args.text_or(9)?, args.text_or(10)?) {
        (None, None) => None,
        (grass, soil) => {
            shade(&mut mesh, grass.as_deref().unwrap_or("#92ac57"), soil.as_deref().unwrap_or("#92593c"), high)?;
            Some(run.look(plain_look("paint", "#ffffff", &[0.92])?))
        }
    };
    let (lo, hi) = mesh.bounds();
    let mut piece = Piece::new(json!({"op": "raw_mesh", "mesh": mesh}), lo.map(f64::from), hi.map(f64::from));
    piece.material = look;
    Ok(Val::Shape(vec![piece].into()))
}
