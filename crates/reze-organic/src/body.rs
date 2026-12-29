//! `blend`: rounded shapes melted into one closed skin.

use glam::DVec3;
use rayon::prelude::*;
use reze_types::{MeshData, RezeError, RezeResult};
use serde::{Deserialize, Serialize};

use crate::field::{Field, Near};
use crate::{atlas, grid, tidy};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Melts into what is already there.
    #[default]
    Add,
    /// Cut out of what is already there.
    Carve,
    /// Colors the skin already there where this shape touches it; the form stays. The blend
    /// radius is how wide the edge of the color fades.
    Dye,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StrokeKind {
    Press,
    Raise,
    Pinch,
    Crease,
    Wrinkle,
}

/// Lengths are meters.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "shape", rename_all = "snake_case")]
pub enum ShapeSpec {
    Ball { r: [f64; 3] },
    Block { size: [f64; 3], round: f64 },
    /// x, y, z, radius for each point.
    Limb { points: Vec<[f64; 4]> },
    Fin { thick: f64, round: f64, points: Vec<[f64; 3]> },
    Rock { size: [f64; 3], seed: u64, rough: f64 },
    Stroke { how: StrokeKind, amount: f64, width: f64, count: f64, points: Vec<[f64; 3]> },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Item {
    #[serde(flatten)]
    pub shape: ShapeSpec,
    #[serde(default)]
    pub mode: Mode,
    /// Own melting width; left out, the width of the blend.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>,
    /// Linear color.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tint: Option<[f32; 3]>,
    /// 3x4 matrix, row by row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<[f64; 12]>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BlendRecipe {
    pub radius: f64,
    /// Triangle edge where the skin curves; 0 picks one.
    #[serde(default)]
    pub size: f64,
    /// Triangle edge where it is flat; 0 means twice `size`.
    #[serde(default)]
    pub flat: f64,
    pub items: Vec<Item>,
}

/// A skin while it is being worked on.
pub(crate) struct Skin {
    pub p: Vec<DVec3>,
    pub n: Vec<DVec3>,
    /// Sits on a sharp edge: stays where it is.
    pub fixed: Vec<bool>,
    /// Which list in `near` covers this point.
    pub zone: Vec<u32>,
    pub near: Vec<Near>,
    pub tris: Vec<[u32; 3]>,
}

pub fn build(r: &BlendRecipe) -> RezeResult<MeshData> {
    let bad = |e: String| RezeError::invalid(e);
    if ![r.radius, r.size, r.flat].iter().all(|x| x.is_finite() && *x >= 0.0) {
        return Err(bad("blend: the radius and triangle sizes can't be negative".into()));
    }
    let mut field = Field::new(&r.items, r.radius).map_err(bad)?;
    let long = (field.hi - field.lo).max_element();
    let size = if r.size > 0.0 {
        r.size
    } else {
        (long / 90.0).min(field.thinnest * 0.8).max(long / 260.0)
    };
    field.set_size(size);
    let flat = if r.flat > 0.0 { r.flat.max(size) } else { size * 2.0 };
    let clock = std::time::Instant::now();
    let say = |what: &str, n: usize| {
        if std::env::var_os("REZE_ORGANIC_TIMES").is_some() {
            eprintln!("{:8.1} ms  {what}: {n}", clock.elapsed().as_secs_f64() * 1e3);
        }
    };
    let mut skin = grid::mesh(&field, size * 0.92).map_err(bad)?;
    say("first skin", skin.tris.len());
    tidy::tidy(&mut skin, &field, size, flat);
    say("even triangles", skin.tris.len());
    let mesh = finish(&skin, &field, size);
    say("normals and sheet", mesh.positions.len());
    Ok(mesh)
}

/// Exact normals from the field, split along sharp edges, then a texture sheet.
fn finish(s: &Skin, field: &Field, size: f64) -> MeshData {
    let e = size * 1e-3;
    let colors: Vec<[f32; 3]> = if field.tinted {
        (0..s.p.len())
            .into_par_iter()
            .with_min_len(256)
            .map(|i| field.color(s.p[i], &s.near[s.zone[i] as usize]).map(|c| c.clamp(0.0, 1.0)))
            .collect()
    } else {
        Vec::new()
    };
    // one normal per corner; corners on a sharp edge look a little way into their own triangle
    let corners: Vec<[DVec3; 3]> = s
        .tris
        .par_iter()
        .with_min_len(256)
        .map(|t| {
            let p = t.map(|i| s.p[i as usize]);
            let mid = (p[0] + p[1] + p[2]) / 3.0;
            let face = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
            [0, 1, 2].map(|k| {
                let i = t[k] as usize;
                if !s.fixed[i] {
                    return s.n[i];
                }
                let near = &s.near[s.zone[i] as usize];
                let g = field.slope_at(p[k] + (mid - p[k]) * 0.2, near, e).1.normalize_or_zero();
                if g.dot(face) > 0.3 {
                    g
                } else {
                    face
                }
            })
        })
        .collect();
    let charts = atlas::unwrap(s, size);
    // a new vertex for each different (point, chart, normal group)
    let mut first = vec![u32::MAX; s.p.len()];
    let mut next: Vec<u32> = Vec::new();
    let mut key: Vec<(u32, DVec3, f64)> = Vec::new();
    let mut m = MeshData { closed: true, ..Default::default() };
    let same = 25f64.to_radians().cos();
    for (t, tri) in s.tris.iter().enumerate() {
        let chart = charts.of[t];
        let p = tri.map(|i| s.p[i as usize]);
        let area = (p[1] - p[0]).cross(p[2] - p[0]).length();
        let mut out = [0; 3];
        for k in 0..3 {
            let i = tri[k] as usize;
            let n = corners[t][k];
            let mut at = first[i];
            while at != u32::MAX {
                let (c, sum, _) = key[at as usize];
                if c == chart && (!s.fixed[i] || sum.normalize_or_zero().dot(n) > same) {
                    break;
                }
                at = next[at as usize];
            }
            if at == u32::MAX {
                at = key.len() as u32;
                key.push((chart, DVec3::ZERO, 0.0));
                next.push(first[i]);
                first[i] = at;
                m.positions.push(s.p[i].as_vec3().to_array());
                m.uvs.push(charts.uv(chart, s.p[i]));
                if field.tinted {
                    let c = colors[i];
                    m.colors.push([c[0], c[1], c[2], 1.0]);
                }
            }
            key[at as usize].1 += n * area;
            out[k] = at;
        }
        m.indices.push(out);
    }
    m.normals = key
        .iter()
        .map(|k| k.1.try_normalize().unwrap_or(DVec3::Y).as_vec3().to_array())
        .collect();
    m.mat_slots = vec![0; m.indices.len()];
    m
}
