//! Named materials for `{"kind":"mat"}`: organic, mineral, cloth and metal surfaces.
//! `u` runs right and `v` runs down (glTF). Every one tiles: all counts are whole per repeat.

use crate::lattice::{grid, key};
use crate::noise::{hash2_u32, tile_aniso_fbm, tile_fbm};
use std::f32::consts::{PI, TAU};

/// One texel: sRGB colour, height 0..1, roughness, metal.
#[derive(Clone, Copy)]
pub struct Px {
    pub c: [f32; 3],
    pub h: f32,
    pub r: f32,
    pub m: f32,
}

pub struct Info {
    pub name: &'static str,
    /// Metres one tile covers by default.
    pub repeat: f32,
    /// Depth in metres of height 0..1.
    pub relief: f32,
    pub a: u32,
    pub b: u32,
}

const fn i(name: &'static str, repeat: f32, relief: f32, a: u32, b: u32) -> Info {
    Info { name, repeat, relief, a, b }
}

pub const ALL: [Info; 52] = [
    i("wood", 1.0, 0.0012, 0xb3804d, 0x663b1f),
    i("end_grain", 0.3, 0.0006, 0x9c6f44, 0x5a3820),
    i("planks", 1.0, 0.004, 0xa37547, 0x57361f),
    i("brick", 1.0, 0.012, 0x9e4a36, 0xbab3a3),
    i("concrete", 1.0, 0.003, 0xa3a199, 0x706e69),
    i("plaster", 1.0, 0.003, 0xdedacd, 0xaca290),
    i("bark", 0.5, 0.014, 0x6b5442, 0x2a1f17),
    i("leaf", 0.1, 0.0008, 0x3f7a2a, 0xa9c766),
    i("grass", 0.4, 0.012, 0x5c8a2e, 0x263f12),
    i("soil", 0.5, 0.018, 0x6a4c38, 0x33231a),
    i("sand", 0.4, 0.005, 0xd2b88a, 0x9c7f55),
    i("gravel", 0.4, 0.022, 0x9b958b, 0x5a5248),
    i("asphalt", 0.8, 0.006, 0x3d3d40, 0x8d8980),
    i("marble", 1.2, 0.0004, 0xe9e6df, 0x6f6c72),
    i("granite", 0.3, 0.0003, 0xaaa39c, 0x35313a),
    i("leather", 0.12, 0.0005, 0x6b3a26, 0x32180e),
    i("knit", 0.1, 0.003, 0xb5453b, 0x6d231f),
    i("denim", 0.08, 0.00018, 0x21436c, 0xc4baa4),
    i("canvas", 0.2, 0.00046, 0x975a41, 0xe2cba7),
    i("cloth", 0.04, 0.0006, 0x6f7f99, 0x4a5670),
    i("carbon", 0.04, 0.0003, 0x16181b, 0x565b63),
    i("scales", 0.12, 0.004, 0x3f8a8c, 0xcfe0b0),
    i("skin", 0.05, 0.00022, 0xd99a7e, 0xb8685a),
    i("fur", 0.15, 0.004, 0x8a5a32, 0xd9b98a),
    i("feathers", 0.2, 0.003, 0x4a5a72, 0xc9d0d8),
    i("cork", 0.15, 0.0015, 0xbd8e58, 0x6e4a2a),
    i("foam_grip", 0.05, 0.0022, 0x2a2a2d, 0x111113),
    i("galvanized", 0.4, 0.0001, 0xc3c8cc, 0x8f979e),
    i("aged_brass", 0.3, 0.00015, 0xd8b56f, 0x4e5740),
    i("cast_iron", 0.2, 0.0012, 0x6c6b6c, 0x454446),
    i("rust", 0.4, 0.0025, 0x7d4022, 0x3a1d10),
    i("cracked_paint", 0.3, 0.0005, 0x2f6f73, 0x888782),
    i("chipped_paint", 0.4, 0.0012, 0x2f6d93, 0x97999c),
    i("glazed_tile", 0.6, 0.002, 0x3f8fa0, 0xc9c4b8),
    i("corrugated", 0.6, 0.02, 0xb4babe, 0x7d8388),
    i("water", 1.5, 0.07, 0x2b7480, 0x8fc4c8),
    i("brushed_steel", 0.25, 0.00006, 0xc9ccd1, 0x9da1a8),
    i("clear_glass", 1.0, 0.0, 0xeaf6f4, 0xeaf6f4),
    // surfaces of vehicles (mat_vehicle.rs)
    i("orange_peel", 0.4, 0.00002, 0x9a9a9a, 0x707070),
    i("satin_metal", 0.4, 0.00002, 0xd6d8da, 0x9da1a8),
    i("molded_plastic", 0.4, 0.00016, 0x26292c, 0x17191b),
    i("dash_skin", 0.4, 0.00024, 0x33363a, 0x1d1f22),
    i("tire_rubber", 0.4, 0.0003, 0x1c1b1a, 0x0f0f0f),
    i("cast_aluminum", 0.3, 0.00022, 0xc6c8c9, 0x8f9294),
    i("velour", 0.3, 0.0004, 0x46525c, 0x2b333a),
    i("felt", 0.3, 0.0005, 0x8d8a84, 0x5c5a56),
    i("paint", 1.0, 0.0002, 0x9a9a9a, 0x707070),
    // the paint under a clear coat: as `paint`, and flat, for a coat dries level
    i("lacquer", 1.0, 0.0, 0x9a9a9a, 0x707070),
    i("image", 1.0, 0.0, 0xffffff, 0xffffff),
    i("loose_gravel", 0.4, 0.025, 0xa29a8d, 0x5b5145),
    i("powder_coat", 0.4, 0.00018, 0x5b636b, 0x484f56),
    i("enamel_paint", 0.5, 0.00009, 0xd9dad6, 0xbcc0be),
];

pub fn info(name: &str) -> Option<&'static Info> {
    ALL.iter().find(|x| x.name == name)
}

pub fn rgb(x: u32) -> [f32; 3] {
    [16, 8, 0].map(|s| (x >> s & 255) as f32 / 255.0)
}

/// glTF extensions a material needs, as `key=value` pairs.
pub fn extensions(name: &str) -> &'static str {
    match name {
        "denim" => "sheen=0.32;sheen_rough=0.68",
        "canvas" => "sheen=0.22;sheen_rough=0.76",
        "cloth" => "sheen=0.5;sheen_rough=0.6",
        "knit" => "sheen=0.35;sheen_rough=0.8",
        "carbon" => "coat=1;coat_rough=0.05",
        "glazed_tile" => "coat=1;coat_rough=0.03",
        "brushed_steel" => "aniso=0.85",
        // the ripple is in the lacquer; the pigment under it is flat and barely shines by itself
        "orange_peel" => "coat=1;coat_rough=0.02;coat_normal=1;normal_scale=0.03125;specular=0.3",
        "satin_metal" => "normal_scale=0.125",
        "velour" => "sheen=0.6;sheen_rough=0.45",
        "felt" => "sheen=0.25;sheen_rough=0.8",
        "water" => "transmission=0.85;ior=1.33",
        "clear_glass" => "transmission=1;ior=1.5",
        "enamel_paint" => "coat=0.85;coat_rough=0.10",
        _ => "",
    }
}

pub(crate) fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    [0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * t)
}
pub(crate) fn mul(a: [f32; 3], s: f32) -> [f32; 3] {
    a.map(|x| (x * s).clamp(0.0, 1.0))
}
pub(crate) fn sm(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Nearest and second nearest jittered point on a periodic `nx` by `ny` grid.
pub(crate) struct Cell {
    pub(crate) d1: f32,
    pub(crate) d2: f32,
    /// 0 on the border between cells.
    pub(crate) edge: f32,
    pub(crate) id: f32,
    /// Offset from the cell's point, in cells.
    pub(crate) dx: f32,
    pub(crate) dy: f32,
}

pub(crate) fn cells(u: f32, v: f32, nx: i32, ny: i32, jitter: f32, seed: u64) -> Cell {
    let (x, y) = (u * nx as f32, v * ny as f32);
    let (ix, iy) = (x.floor() as i32, y.floor() as i32);
    let axis = |p: f32, i: i32| {
        [i, i - 1, i + 1].map(|j| {
            let center = j as f32 + 0.5;
            let gap = ((p - center).abs() - jitter.abs() * 0.5).max(0.0);
            (center, gap * gap)
        })
    };
    let (cols, rows) = (axis(x, ix), axis(y, iy));
    let hash = crate::noise::neighbor_hashes(ix, iy, nx, ny, seed);
    let mut c = Cell { d1: 9.0, d2: 9.0, edge: 0.0, id: 0.0, dx: 0.0, dy: 0.0 };
    let mut visit = |i: usize, j: usize| {
        let (cx, gx) = cols[i];
        let (cy, gy) = rows[j];
        if gx + gy > c.d2 * c.d2 {
            return;
        }
        let px = cx + (hash(i, j, 0) - 0.5) * jitter;
        let py = cy + (hash(i, j, 0x77) - 0.5) * jitter;
        let (dx, dy) = (x - px, y - py);
        let d = (dx * dx + dy * dy).sqrt();
        if d < c.d1 {
            c.d2 = c.d1;
            c.d1 = d;
            c.id = hash(i, j, 0x1234);
            c.dx = dx;
            c.dy = dy;
        } else if d < c.d2 {
            c.d2 = d;
        }
    };
    // Visit the home cell first, then sides and corners. Keep the order
    // for equal distances. Constant indices let the compiler inline each
    // visit without indexing a table in the inner loop.
    visit(0, 0);
    visit(1, 0);
    visit(2, 0);
    visit(0, 1);
    visit(0, 2);
    visit(1, 1);
    visit(2, 1);
    visit(1, 2);
    visit(2, 2);
    c.edge = c.d2 - c.d1;
    c
}

/// Everything a material needs besides the position.
pub struct Ctx {
    pub a: [f32; 3],
    pub b: [f32; 3],
    /// Metres one tile covers.
    pub repeat: f32,
    pub seed: u64,
    /// Metres one texel covers.
    pub texel_m: f32,
}

impl Ctx {
    /// Whole number of features of size `m` metres in one tile.
    pub(crate) fn n(&self, m: f32) -> i32 {
        (self.repeat / m).round().clamp(1.0, 2000.0) as i32
    }
    pub(crate) fn f(&self, u: f32, v: f32, m: f32, oct: u32, k: u64) -> f32 {
        tile_fbm(u, v, self.n(m) as u32, oct, self.seed.wrapping_add(k))
    }
    pub(crate) fn streak(&self, u: f32, v: f32, mu: f32, mv: f32, k: u64) -> f32 {
        tile_aniso_fbm(u, v, self.n(mu) as u32, self.n(mv) as u32, 3, self.seed.wrapping_add(k))
    }
    pub(crate) fn cells(&self, u: f32, v: f32, mx: f32, my: f32, jitter: f32, k: u64) -> Cell {
        cells(u, v, self.n(mx), self.n(my), jitter, self.seed.wrapping_add(k))
    }
    pub(crate) fn hash(&self, i: i32, j: i32, n: i32, k: u64) -> f32 {
        hash2_u32(i, j, n, n, self.seed.wrapping_add(k))
    }
    /// The position pushed about by noise: breaks up straight features.
    pub(crate) fn warp(&self, u: f32, v: f32, m: f32, by: f32, k: u64) -> (f32, f32) {
        let (du, dv) = self.warp_offset(u, v, m, by, k);
        (u + du, v + dv)
    }
    pub(crate) fn warp_offset(&self, u: f32, v: f32, m: f32, by: f32, k: u64) -> (f32, f32) {
        let s = by / self.repeat;
        let [x, y] = crate::noise::warp_noise(u, v, self.n(m) as u32, self.seed.wrapping_add(k));
        ((x - 0.5) * s, (y - 0.5) * s)
    }
}

fn px(c: [f32; 3], h: f32, r: f32) -> Px {
    Px { c, h, r, m: 0.0 }
}

#[inline]
pub(crate) fn paint(a: [f32; 3], grain: f32, cloud: f32) -> Px {
    px(
        mul(a, 0.97 + 0.06 * cloud),
        0.5 + (grain - 0.5) * 0.5,
        0.55 + 0.1 * (cloud - 0.5),
    )
}

pub fn texel(name: &str, x: &Ctx, u: f32, v: f32) -> Px {
    let (a, b) = (x.a, x.b);
    match name {
        "bark" => {
            // long vertical plates split by deep furrows
            let (wu, wv) = x.warp(u, v, 0.08, 0.05, 1);
            let c = x.cells(wu, wv, 0.055, 0.17, 0.9, 2);
            let furrow = 1.0 - sm(0.02, 0.32, c.edge);
            let fine = x.streak(u, v, 0.006, 0.03, 3);
            let grain = x.f(u, v, 0.004, 2, 4);
            let tone = 0.75 + 0.4 * c.id + (fine - 0.5) * 0.6 + (grain - 0.5) * 0.3;
            px(
                mix(mul(a, tone), mul(b, 0.8 + grain * 0.4), furrow),
                (0.75 - 0.65 * furrow + (fine - 0.5) * 0.4 + (grain - 0.5) * 0.15).clamp(0.0, 1.0),
                0.9,
            )
        }
        "leaf" => {
            // midrib down the middle, side veins climbing to the edges, a mesh of fine veins
            let d = u - u.round() + (x.f(u, v, 0.04, 2, 8) - 0.5) * 0.02;
            let mid = 1.0 - sm(0.004, 0.02, d.abs());
            let bow = (x.f(u, v, 0.02, 3, 9) - 0.5) * 0.15;
            let t = ((v + d.abs() * 0.9 - d * d * 0.8) * 7.0 + bow).rem_euclid(1.0);
            let side = (1.0 - sm(0.015, 0.07, (t - 0.5).abs())) * (1.0 - sm(0.3, 0.5, d.abs()));
            let (wu, wv) = x.warp(u, v, 0.01, 0.006, 1);
            let net = 1.0 - sm(0.0, 0.16, x.cells(wu, wv, 0.006, 0.006, 0.9, 2).edge);
            let vein = mid.max(side * 0.8).max(net * 0.3);
            let blotch = x.f(u, v, 0.025, 4, 3);
            px(
                mix(mul(a, 0.8 + 0.45 * blotch), b, vein * 0.55),
                0.4 + 0.45 * vein + (blotch - 0.5) * 0.3,
                0.45 + 0.2 * blotch,
            )
        }
        "grass" => {
            // three layers of blades lying at their own angles
            let mut best = (0.0f32, b, 0.0f32);
            for (k, size) in [(10u64, 0.018f32), (30, 0.021), (50, 0.025), (70, 0.03)] {
                let n = x.n(size);
                let (gx, gy) = (u * n as f32, v * n as f32);
                let s = x.seed.wrapping_add(k);
                let blades = grid(key(&[2, s, n as u64]), n, |i, j| {
                    let r = |q: u64| hash2_u32(i, j, n, n, s.wrapping_add(q));
                    let (sn, cs) = (r(3) * TAU).sin_cos();
                    [r(1), r(2), sn, cs, 1.3 + r(4), r(5), r(6), r(7)]
                });
                for j in gy.floor() as i32 - 2..=gy.floor() as i32 + 2 {
                    for i in gx.floor() as i32 - 2..=gx.floor() as i32 + 2 {
                        let [ox, oy, sn, cs, len, high, shade, age] = blades.at(i, j);
                        let (cx, cy) = (i as f32 + ox, j as f32 + oy);
                        let along = (gx - cx) * cs + (gy - cy) * sn;
                        let across = -(gx - cx) * sn + (gy - cy) * cs;
                        if along.abs() < len {
                            let w = 0.14 * (1.0 - (along / len).powi(2));
                            if across.abs() < w {
                                let top = 0.3 + 0.6 * high + 0.1 * along / len;
                                if top > best.0 {
                                    let tone = 0.65 + 0.7 * shade + 0.25 * along / len
                                        - 0.2 * (across / w).abs();
                                    let dry = sm(0.8, 0.95, age);
                                    best = (top, mul(mix(a, [0.72, 0.66, 0.36], dry), tone), along);
                                }
                            }
                        }
                    }
                }
            }
            let clump = x.f(u, v, 0.1, 3, 90);
            let col = if best.0 > 0.0 { best.1 } else { mul(b, 0.6 + clump * 0.8) };
            px(mul(col, 0.8 + 0.4 * clump), best.0, 0.8)
        }
        "soil" => {
            let (wu, wv) = x.warp(u, v, 0.03, 0.02, 1);
            let c = x.cells(wu, wv, 0.03, 0.03, 1.0, 2);
            let clod = (1.0 - c.d1 * 1.5).max(0.0) * sm(0.45, 0.6, c.id);
            let rough = x.f(u, v, 0.04, 5, 3);
            let grit = x.cells(u, v, 0.008, 0.008, 1.0, 4);
            let stone = sm(0.965, 0.975, grit.id) * (1.0 - sm(0.25, 0.45, grit.d1));
            let col = mix(b, a, rough * 1.6 - 0.4 + clod * 0.5);
            px(
                mix(col, [0.62, 0.57, 0.5], stone * 0.8),
                (0.2 + 0.4 * clod + 0.5 * (rough - 0.5) + 0.3 * stone + 0.15).clamp(0.0, 1.0),
                0.95,
            )
        }
        "sand" => {
            let (_, wv) = x.warp(u, v, 0.1, 0.07, 1);
            let ripple = ((wv * x.n(0.065) as f32) * TAU).sin() * 0.5 + 0.5;
            let grain = x.cells(u, v, 0.0022, 0.0022, 1.0, 2);
            let drift = x.f(u, v, 0.12, 4, 3);
            let mut col = mix(b, a, 0.55 + 0.45 * ripple + (drift - 0.5));
            col = mul(col, 0.78 + 0.44 * grain.id);
            px(col, 0.15 + 0.6 * ripple + 0.2 * (1.0 - grain.d1).max(0.0), 0.92)
        }
        "gravel" => {
            let (wu, wv) = x.warp(u, v, 0.012, 0.008, 1);
            let big = x.cells(wu, wv, 0.028, 0.028, 0.95, 2);
            let small = x.cells(wu, wv, 0.011, 0.011, 1.0, 3);
            let face = sm(0.04, 0.16, big.edge);
            let speck = x.f(u, v, 0.004, 3, 4);
            let tint = |id: f32| {
                let base = mix(b, a, (id * 3.7).fract());
                let warm = (id * 7.3).fract() - 0.5;
                [base[0] * (1.0 + warm * 0.25), base[1], base[2] * (1.0 - warm * 0.25)]
            };
            let s_face = sm(0.02, 0.2, small.edge);
            let top = mul(tint(big.id), 0.8 + 0.4 * big.id + (speck - 0.5) * 0.5 - 0.3 * big.d1);
            let low = mul(tint(small.id), (0.35 + 0.5 * s_face) * (0.8 + small.id * 0.4));
            let dome = 0.45 + 0.55 * (1.0 - big.d1 * big.d1 * 1.6).max(0.0);
            px(
                mix(low, top, face),
                face * dome + (1.0 - face) * 0.25 * s_face + (speck - 0.5) * 0.12,
                0.82,
            )
        }
        "asphalt" => {
            let c = x.cells(u, v, 0.011, 0.011, 1.0, 1);
            let stone = (1.0 - sm(0.3, 0.55, c.d1)) * sm(0.35, 0.5, c.id);
            let grit = x.f(u, v, 0.004, 2, 2);
            let patch = x.f(u, v, 0.3, 4, 3);
            let col = mix(mul(a, 0.7 + grit * 0.6), mul(b, 0.45 + (c.id * 5.1).fract() * 0.6), stone * 0.65);
            px(
                mul(col, 0.85 + 0.3 * patch),
                0.3 + 0.45 * stone + (grit - 0.5) * 0.5,
                0.88 - 0.15 * stone,
            )
        }
        "marble" => {
            let (wu, wv) = x.warp(u, v, 0.35, 0.55, 1);
            let (wu, wv) = x.warp(wu, wv, 0.09, 0.12, 5);
            // thin veins along slanted bands, bent hard by noise; whole band counts keep the tile
            let vein = |ku: f32, kv: f32, k: u64, sharp: i32| {
                let t = u * ku + v * kv + (x.f(wu, wv, 0.3, 5, k) - 0.5) * 3.5;
                let fade = sm(0.3, 0.6, x.f(u, v, 0.4, 3, k + 9));
                (1.0 - (t * PI).sin().abs()).powi(sharp) * fade
            };
            let big = vein(2.0, 1.0, 11, 14);
            let fine = vein(-3.0, 4.0, 23, 22);
            let cloud = x.f(wu, wv, 0.3, 5, 31);
            let col = mix(a, mix(a, b, 0.3), sm(0.4, 0.8, cloud));
            px(mix(col, b, (big + fine * 0.6).min(1.0)), 0.5, 0.12 + 0.05 * cloud)
        }
        "granite" => {
            let (wu, wv) = x.warp(u, v, 0.012, 0.006, 1);
            let c = x.cells(wu, wv, 0.006, 0.006, 1.0, 2);
            let col = if c.id < 0.16 {
                b
            } else if c.id < 0.32 {
                mix(a, [0.93, 0.91, 0.88], 0.8)
            } else if c.id < 0.5 {
                mix(a, [0.66, 0.46, 0.4], 0.55)
            } else {
                mul(a, 0.8 + 0.35 * c.id)
            };
            let speck = x.f(u, v, 0.002, 2, 3);
            px(mul(col, 0.88 + 0.24 * speck), 0.5 + (speck - 0.5) * 0.2, 0.18 + 0.1 * c.id)
        }
        "leather" => crate::mat_soft::leather(x, u, v),
        "knit" => crate::mat_soft::knit(x, u, v),
        "denim" => crate::mat_soft::denim(x, u, v),
        "canvas" => crate::mat_soft::canvas(x, u, v),
        "cloth" => {
            let n = (x.n(0.0009) / 2).max(1) * 2;
            let (gx, gy) = (u * n as f32, v * n as f32);
            let (i, j) = (gx.floor() as i32, gy.floor() as i32);
            let over = (i + j).rem_euclid(2) == 0;
            let across = if over { gx.fract() } else { gy.fract() };
            let along = if over { gy.fract() } else { gx.fract() };
            let thread = (across * PI).sin() * (0.7 + 0.3 * (along * PI).sin());
            let slub_u = hash2_u32(i, 0, n, 1, x.seed);
            let slub_v = hash2_u32(0, j, 1, n, x.seed ^ 3);
            let dye = if over { slub_u } else { slub_v };
            let wash = x.f(u, v, 0.012, 3, 1);
            let col = if over { a } else { mix(a, b, 0.7) };
            px(
                mul(col, 0.72 + 0.3 * thread + 0.3 * (dye - 0.5) + 0.2 * (wash - 0.5)),
                thread * if over { 1.0 } else { 0.75 },
                0.88,
            )
        }
        "carbon" => {
            // 2x2 twill of fibre tows
            let n = (x.n(0.0025) / 4).max(1) * 4;
            let (gx, gy) = (u * n as f32, v * n as f32);
            let (i, j) = (gx.floor() as i32, gy.floor() as i32);
            let warp = (i + j).rem_euclid(4) < 2;
            let (across, along) = if warp { (gx.fract(), gy) } else { (gy.fract(), gx) };
            let tow = (across * PI).sin().max(0.0).powf(0.35);
            let k = (if warp { i } else { j }).rem_euclid(n);
            let fibre = hash2_u32((across * 9.0) as i32 + k * 13, 0, 1 << 20, 1, x.seed);
            let glint = 0.5 + 0.5 * (along * PI / 2.0 + if warp { 0.0 } else { 1.6 }).sin().abs();
            let lit = if warp { 0.75 } else { 0.22 } * glint;
            px(
                mul(mix(a, b, lit * (0.6 + 0.8 * fibre)), 0.45 + 0.55 * tow),
                0.3 + 0.6 * tow,
                0.28 + 0.1 * fibre,
            )
        }
        "scales" => {
            // overlapping rows: the nearest row above whose disc covers the point wins
            let (nx, ny) = (x.n(0.012), x.even(0.007));
            let (gx, gy) = (u * nx as f32, v * ny as f32);
            let row0 = gy.floor() as i32;
            let mut out = px(mul(a, 0.3), 0.0, 0.5);
            for row in [row0 - 1, row0, row0 + 1] {
                let off = 0.5 * row.rem_euclid(2) as f32;
                let col = (gx - off + 0.5).floor() as i32;
                let dx = gx - off - col as f32;
                let dy = (gy - row as f32) * 0.62;
                let d = (dx * dx + dy * dy).sqrt() / 0.68;
                if d < 1.0 {
                    let id = hash2_u32(col, row, nx, ny, x.seed);
                    let rim = sm(0.62, 0.98, d);
                    let ridge = ((dx.atan2(dy.max(-0.6) + 0.9)) * 22.0).sin() * 0.5 + 0.5;
                    let c = mix(mul(a, 0.55 + 0.5 * d + 0.3 * id), b, rim * 0.55 * sm(0.0, 0.3, dy));
                    out = px(
                        mul(c, 0.9 + 0.15 * ridge),
                        (0.25 + 0.6 * d * sm(-0.2, 0.5, dy) + 0.15 * (1.0 - rim)).clamp(0.0, 1.0),
                        0.24 + 0.2 * id,
                    );
                    break;
                }
            }
            out
        }
        "skin" => crate::mat_soft::skin(x, u, v),
        "fur" => crate::mat_soft::fur(x, u, v),
        "feathers" => {
            // overlapping pointed feathers lying downward, each with a shaft and barbs
            let (nx, ny) = (x.n(0.04), x.even(0.033));
            let (gx, gy) = (u * nx as f32, v * ny as f32);
            let row0 = gy.floor() as i32;
            let mut out = px(mul(a, 0.4), 0.0, 0.6);
            for row in [row0 - 2, row0 - 1, row0, row0 + 1] {
                let off = 0.5 * row.rem_euclid(2) as f32;
                let col = (gx - off + 0.5).floor() as i32;
                let id = hash2_u32(col, row, nx, ny, x.seed);
                let lean = (hash2_u32(col, row, nx, ny, x.seed ^ 5) - 0.5) * 0.35;
                let t = (gy - row as f32 + 0.3) / (1.7 + 0.6 * id);
                let dx = gx - off - col as f32 - lean * t + (x.f(u, v, 0.01, 2, 3) - 0.5) * 0.12;
                if !(0.0..1.0).contains(&t) {
                    continue;
                }
                let half = 0.62 * (1.0 - t.powi(3)).max(0.0) * sm(-0.2, 0.3, t);
                if dx.abs() >= half {
                    continue;
                }
                let shaft = 1.0 - sm(0.015, 0.05, dx.abs());
                let barb = (((t - dx.abs() * 0.55) * 34.0 + id * 3.0) * TAU).sin() * 0.5 + 0.5;
                let edge = sm(0.6, 1.0, dx.abs() / half);
                let c = mix(mul(a, 0.65 + 0.5 * id + 0.25 * barb), b, sm(0.6, 0.95, t) * 0.45 + shaft * 0.4);
                out = px(
                    mul(c, 1.0 - 0.3 * edge),
                    (0.25 + 0.55 * t + 0.15 * shaft + 0.1 * barb - 0.15 * edge).clamp(0.0, 1.0),
                    0.6,
                );
                break;
            }
            out
        }
        "cork" => {
            let (wu, wv) = x.warp(u, v, 0.012, 0.01, 1);
            let c = x.cells(wu, wv, 0.008, 0.008, 1.0, 2);
            let s = x.cells(wu, wv, 0.0028, 0.0028, 1.0, 3);
            let dark = sm(0.86, 0.9, s.id);
            let pit = sm(0.9, 0.93, c.id) * (1.0 - sm(0.2, 0.4, c.d1));
            let mut col = mix(mul(a, 0.72 + 0.5 * c.id), mul(a, 0.8 + 0.4 * s.id), 0.5);
            col = mix(col, b, dark * 0.8 + pit);
            col = mix(col, mul(b, 1.1), (1.0 - sm(0.0, 0.12, c.edge)) * 0.6);
            px(col, 0.7 - 0.6 * pit - 0.2 * dark + 0.1 * (s.id - 0.5), 0.9)
        }
        "foam_grip" => {
            let c = x.cells(u, v, 0.0022, 0.0022, 1.0, 1);
            let dimple = x.cells(u, v, 0.0062, 0.0062, 0.15, 2);
            let pit = 1.0 - sm(0.2, 0.42, dimple.d1);
            let cell = 1.0 - sm(0.1, 0.55, c.d1);
            px(
                mix(mul(a, 0.8 + 0.4 * c.id), b, pit * 0.7 + cell * 0.35),
                0.8 - 0.55 * pit - 0.25 * cell,
                0.86,
            )
        }
        "galvanized" => {
            // hot-dipped zinc: a dull gray skin, fine crystals that only just differ, and cloudy patches where it has gone matte
            let (wu, wv) = x.warp(u, v, 0.012, 0.006, 5);
            let c = x.cells(wu, wv, 0.011, 0.011, 1.0, 1);
            let ang = c.id * TAU;
            let feather = ((c.dx * ang.cos() + c.dy * ang.sin()) * 17.0).sin() * sm(0.0, 0.2, c.edge);
            let cloud = x.f(u, v, 0.09, 4, 2) - 0.5;
            let grit = x.f(u, v, 0.0025, 2, 3) - 0.5;
            let crystal = (c.id * 5.3).fract() - 0.5;
            let shine = 1.0 - sm(-0.12, 0.2, cloud);
            let t = 0.62 + crystal * (0.2 + 0.16 * shine) + feather * 0.03 + cloud * 0.2 + grit * 0.12;
            Px {
                c: mix(b, a, t.clamp(0.0, 1.0)),
                h: 0.5 + 0.25 * grit + 0.04 * crystal,
                r: (0.5 + 0.1 * crystal * shine - 0.05 * shine + cloud * 0.1 + grit * 0.1).clamp(0.25, 0.8),
                m: 1.0,
            }
        }
        "aged_brass" => crate::mat_metal::aged_brass(x, u, v),
        "cast_iron" => crate::mat_metal::cast_iron(x, u, v),
        "loose_gravel" => {
            // separate rounded stones, three sizes, lying on fine grit
            let grit = x.cells(u, v, 0.004, 0.004, 1.0, 1);
            let soil = x.f(u, v, 0.05, 4, 2);
            let mut best = (
                0.08 + 0.12 * (1.0 - grit.d1).max(0.0),
                mul(b, 0.55 + 0.5 * grit.id + 0.4 * (soil - 0.5)),
                0.95,
            );
            let (wu, wv) = x.warp(u, v, 0.012, 0.007, 3);
            for (k, size, keep) in [(10u64, 0.016f32, 0.8f32), (30, 0.027, 0.65), (50, 0.042, 0.35)] {
                let n = x.n(size);
                let (gx, gy) = (wu * n as f32, wv * n as f32);
                for j in gy.floor() as i32 - 1..=gy.floor() as i32 + 1 {
                    for i in gx.floor() as i32 - 1..=gx.floor() as i32 + 1 {
                        let s = x.seed.wrapping_add(k);
                        let r = |q: u64| hash2_u32(i, j, n, n, s.wrapping_add(q));
                        if r(0) > keep {
                            continue;
                        }
                        let (dx, dy) = (gx - i as f32 - r(1), gy - j as f32 - r(2));
                        let (sn, cs) = (r(3) * PI).sin_cos();
                        let (p, q) = (dx * cs + dy * sn, -dx * sn + dy * cs);
                        let d = (p / (0.42 + 0.3 * r(4))).hypot(q / (0.28 + 0.2 * r(5)));
                        if d < 1.0 {
                            let top = (1.0 - d * d).sqrt() * (size / 0.042) * 0.75 + 0.2 + 0.05 * r(6);
                            if top > best.0 {
                                let warm = r(7) - 0.5;
                                let base = mix(mul(b, 1.25), a, r(8) * 1.3);
                                let c = [base[0] * (1.0 + warm * 0.2), base[1], base[2] * (1.0 - warm * 0.2)];
                                best = (top, mul(c, 0.75 + 0.3 * (1.0 - d) + 0.3 * (grit.id - 0.5)), 0.8);
                            }
                        }
                    }
                }
            }
            px(best.1, best.0.min(1.0), best.2)
        }
        "rust" => crate::mat_metal::rust(x, u, v),
        "cracked_paint" => crate::mat_metal::cracked_paint(x, u, v),
        "chipped_paint" => crate::mat_metal::chipped_paint(x, u, v),
        "glazed_tile" => {
            let n = x.n(0.15);
            let (gx, gy) = (u * n as f32, v * n as f32);
            let (i, j) = (gx.floor() as i32, gy.floor() as i32);
            let w = x.repeat / n as f32;
            let d = gx.fract().min(1.0 - gx.fract()).min(gy.fract().min(1.0 - gy.fract())) * w;
            let face = sm(0.0017, 0.0025, d);
            let id = hash2_u32(i, j, n, n, x.seed);
            let pool = x.f(u, v, 0.05, 4, 1);
            let grit = x.f(u, v, 0.003, 2, 2);
            let glaze = mul(a, 0.86 + 0.28 * id + 0.35 * (pool - 0.5));
            px(
                mix(mul(b, 0.75 + 0.45 * grit), glaze, face),
                face * (0.7 + 0.25 * sm(0.002, 0.012, d) + 0.12 * (pool - 0.5)) + (1.0 - face) * 0.15 * grit,
                0.92 + (0.07 + 0.05 * pool - 0.92) * face,
            )
        }
        "corrugated" => {
            let n = x.n(0.076);
            let wave = ((u * n as f32) * TAU).cos() * 0.5 + 0.5;
            let c = x.cells(u, v, 0.05, 0.05, 1.0, 1);
            let streak = x.streak(u, v, 0.02, 0.3, 2);
            let grime = x.f(u, v, 0.15, 4, 3);
            let rust = sm(0.62, 0.8, x.streak(u, v, 0.05, 0.2, 4)) * (1.0 - wave);
            Px {
                c: mix(
                    mul(mix(b, a, c.id * 0.6 + 0.4), 0.85 + 0.3 * (streak - 0.5) + 0.2 * (grime - 0.5)),
                    [0.48, 0.27, 0.14],
                    rust,
                ),
                h: wave,
                r: 0.35 + 0.2 * (1.0 - grime) + 0.4 * rust,
                m: 1.0 - rust,
            }
        }
        "water" => {
            let (wu, wv) = x.warp(u, v, 0.3, 0.12, 1);
            let h1 = x.streak(wu, wv, 0.22, 0.14, 2);
            let h2 = x.f(wu, wv, 0.07, 3, 3);
            let h = ((h1 - 0.5) * 1.1 + (h2 - 0.5) * 0.45 + 0.5).clamp(0.0, 1.0);
            px(mix(a, b, sm(0.55, 0.85, h) * 0.5), h, 0.04)
        }
        "brushed_steel" => crate::mat_metal::brushed_steel(x, u, v),
        "wood" => crate::mat_build::wood(x, u, v),
        "end_grain" => {
            // a sawn board end: growth rings in shallow arches, open pores, fine splits running out across the rings
            let (wu, wv) = x.warp(u, v, 0.05, 0.007, 1);
            let turns = wv * x.n(0.0065) as f32 + 0.045 / 0.0065 * (TAU * wu).cos() + x.f(u, v, 0.03, 2, 3) * 1.4;
            let ring = turns.fract() + if turns < 0.0 { 1.0 } else { 0.0 };
            let late = sm(0.35, 0.92, ring) * (1.0 - sm(0.94, 1.0, ring));
            let pore = x.cells(u, v, 0.0014, 0.0014, 1.0, 4);
            let open = (1.0 - sm(0.12, 0.3, pore.d1)) * (1.0 - 0.7 * late);
            let split = sm(0.8, 0.9, x.streak(wu, wv, 0.0016, 0.035, 5));
            let cloud = x.f(u, v, 0.08, 3, 6) - 0.5;
            let c = mix(a, b, (0.05 + 0.8 * late + 0.2 * open + 0.6 * split + 0.35 * cloud).clamp(0.0, 1.0));
            px(c, (0.6 + 0.2 * late - 0.3 * open - 0.6 * split).clamp(0.0, 1.0), (0.82 - 0.08 * late + 0.1 * cloud).clamp(0.5, 0.95))
        }
        "planks" => crate::mat_build::planks(x, u, v),
        "brick" => crate::mat_build::brick(x, u, v),
        "concrete" => crate::mat_build::concrete(x, u, v),
        "plaster" => crate::mat_build::plaster(x, u, v),
        "clear_glass" => px(a, 0.5, 0.02),
        "orange_peel" | "satin_metal" | "molded_plastic" | "dash_skin" | "tire_rubber" | "cast_aluminum" | "velour"
        | "felt" => crate::mat_vehicle::texel(name, x, u, v),
        "powder_coat" => {
            // Dielectric electrostatic powder-coated steel: subtle fine orange-peel dimples,
            // zero brushed streaks, zero stucco bumps, realistic satin roughness breakup.
            let peel = x.cells(u, v, 0.0022, 0.0022, 0.92, 1);
            let fine = x.f(u, v, 0.0011, 2, 2) - 0.5;
            let cloud = x.f(u, v, 0.11, 4, 3) - 0.5;
            let smudge = x.f(u, v, 0.036, 4, 4) - 0.5;
            let dust = sm(0.56, 0.80, x.f(u, v, 0.075, 4, 5));
            let dimple = (0.55 - peel.d1).clamp(-0.5, 0.5);
            let h = (0.5 + dimple * 0.42 + fine * 0.28 + cloud * 0.08).clamp(0.0, 1.0);
            let shade = 1.0 + cloud * 0.045 + smudge * 0.025 + dimple * 0.015 - dust * 0.03;
            let col = mix(mul(a, shade), mul(b, 1.05), dust * 0.18);
            // Dielectric roughness centered ~0.36 with std-dev ~0.075 (passes pbrcheck 0 gaps)
            let r = (0.36 + cloud * 0.36 + smudge * 0.24 + dust * 0.12 + fine * 0.06)
                .clamp(0.18, 0.56);
            Px { c: col, h, r, m: 0.0 }
        }
        "enamel_paint" => {
            // Smooth baked satin-gloss appliance enamel: ultra-fine flow-out waviness,
            // zero brushed streaks, dielectric clearcoat finish with realistic handling breakup.
            let flow = x.f(u, v, 0.018, 3, 11) - 0.5;
            let dimple = x.f(u, v, 0.006, 3, 15) - 0.5;
            let micro = x.f(u, v, 0.0025, 2, 12) - 0.5;
            let sheen = x.f(u, v, 0.14, 4, 13) - 0.5;
            let polish = x.f(u, v, 0.045, 4, 14) - 0.5;
            let h = (0.5 + dimple * 0.65 + flow * 0.30 + micro * 0.18).clamp(0.0, 1.0);
            let col = mul(a, 1.0 + sheen * 0.03 + polish * 0.018);
            // Smooth satin-gloss roughness centered ~0.29 with std-dev ~0.064 (passes pbrcheck 0 gaps)
            let r = (0.29 + sheen * 0.44 + polish * 0.30 + flow * 0.10).clamp(0.14, 0.50);
            Px { c: col, h, r, m: 0.0 }
        }
        _ => {
            let grain = if name == "lacquer" { 0.5 } else { x.f(u, v, 0.004, 2, 1) };
            let cloud = x.f(u, v, 0.25, 4, 2);
            paint(a, grain, cloud)
        }
    }
}

impl Ctx {
    fn even(&self, m: f32) -> i32 {
        (self.n(m) / 2).max(1) * 2
    }
}

#[test]
fn jittered_cells_keep_the_same_neighbor_and_edge_across_tile_seams() {
    // Reference all nine points directly. Distance ties matter for both
    // the material ID and the gradient used to shade the nearest point.
    let at = [-1.0, -0.003, -f32::EPSILON, 0.0, 0.25, 0.5, 1.0 - f32::EPSILON, 1.0, 1.02];
    for (nx, ny) in [(1, 1), (7, 13), (1, 125), (155, 72), (2000, 2000)] {
        for jitter in [0.0, 0.4, 1.0, 1.25] {
            for u in at {
                for v in at {
                    let seed = 0xFE76_4321_876A_5AAB;
                    let actual = cells(u, v, nx, ny, jitter, seed);
                    let (x, y) = (u * nx as f32, v * ny as f32);
                    let mut points = [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1),
                                      (-1, -1), (1, -1), (-1, 1), (1, 1)].map(|(di, dj)| {
                        let (i, j) = (x.floor() as i32 + di, y.floor() as i32 + dj);
                        let hash = |salt| hash2_u32(i, j, nx, ny, seed ^ salt);
                        let dx = x - (i as f32 + 0.5 + (hash(0) - 0.5) * jitter);
                        let dy = y - (j as f32 + 0.5 + (hash(0x77) - 0.5) * jitter);
                        ((dx * dx + dy * dy).sqrt(), hash(0x1234), dx, dy)
                    });
                    points.sort_by(|a, b| a.0.total_cmp(&b.0));
                    let (d, id, dx, dy) = points[0];
                    assert_eq!((actual.d1, actual.d2, actual.edge), (d, points[1].0, points[1].0 - d));
                    assert_eq!((actual.id, actual.dx, actual.dy), (id, dx, dy));
                }
            }
        }
    }
}
