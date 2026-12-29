//! Lays a scanned brick picture on walls course by course. The box projection repeats the
//! picture in a grid and cuts bricks anywhere at a corner; here every course takes its own row
//! of the scan and its own place along it (cut in the bed joint, so no seam shows), and at an
//! outside corner a whole brick on one wall returns as a brick end on the other, changing over
//! every course. Only upright faces that still have the plain box projection are laid.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use reze_types::{Course, Courses, MeshData};

/// About half a mortar joint, in metres: what is left off where a brick ends at a corner.
const HALF_JOINT: f64 = 0.006;
/// Walls that turn less than this (cosine, 30 degrees) are one bent wall, not a corner.
const BENT: f64 = 0.87;
/// A face less wide than this between two walls is their rounded edge, in metres.
const NARROW: f64 = 0.05;

#[derive(Clone, Copy)]
struct Wall {
    /// Number of its plane, by first triangle.
    plane: usize,
    /// Outward normal and the direction that runs right seen from outside (x, z).
    n: [f64; 2],
    right: [f64; 2],
    offset: f64,
}

/// An outside corner as one wall sees it.
#[derive(Clone, Copy)]
struct Corner {
    s: f64,
    /// 1 when the wall runs right from the corner, -1 when it runs left.
    side: f64,
    y: [f64; 2],
}

/// Position, then normal, colour and second texture coordinate in a row.
#[derive(Clone, Copy)]
struct Vert {
    p: [f64; 3],
    rest: [f64; 9],
}

/// A stretch of one course: texture u is `s * scale + shift`.
#[derive(Clone, Copy)]
struct Run {
    from: f64,
    to: f64,
    scale: f64,
    shift: f64,
    /// The row of the scan it shows.
    row: usize,
}

fn hash(a: u64, b: u64) -> u64 {
    let mut x = a.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ b.wrapping_add(0xD1B5_4A32_D192_ED03);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

fn wall_of(p: [[f64; 3]; 3]) -> Option<Wall> {
    let e = |i: usize| [0, 1, 2].map(|k| p[i][k] - p[0][k]);
    let (a, b) = (e(1), e(2));
    let c = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let len = (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt();
    let flat = c[0].hypot(c[2]);
    if len < 1e-12 || c[1].abs() > 0.05 * len {
        return None;
    }
    let n = [c[0] / flat, c[2] / flat];
    Some(Wall { plane: 0, n, right: [n[1], -n[0]], offset: p[0][0] * n[0] + p[0][2] * n[1] })
}

/// Whether a face still has the upright box projection at `k` texture units per metre. A look
/// turned or stretched after it was laid on (a soldier course) is meant that way.
fn plainly_mapped(p: [[f64; 3]; 3], uv: [[f32; 2]; 3], k: f64) -> bool {
    let near = |a: f64, b: f64| (a - b).abs() < 2e-3 * k.max(1.0);
    let step = |i: usize, c: usize| f64::from(uv[i][c]) - f64::from(uv[0][c]);
    [1, 2].iter().all(|&i| near(step(i, 1), (p[0][1] - p[i][1]) * k))
        && [0, 2].iter().any(|&axis| {
            [k, -k].iter().any(|k| [1, 2].iter().all(|&i| near(step(i, 0), (p[i][axis] - p[0][axis]) * k)))
        })
}

/// Gives every wall the number and directions of the first wall in the same plane.
fn number_planes(walls: &mut [Option<Wall>]) {
    let mut found: Vec<Wall> = Vec::new();
    let mut near: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
    let cell = |w: &Wall| [w.n[0] * 100.0, w.n[1] * 100.0, w.offset * 100.0].map(|x| x.floor() as i64);
    for wall in walls.iter_mut().flatten() {
        let [a, b, c] = cell(wall);
        let around = (0..27).map(|i| [a + i % 3 - 1, b + i / 3 % 3 - 1, c + i / 9 - 1]);
        let same = around.filter_map(|at| near.get(&at)).flatten().copied().find(|&i| {
            let f = &found[i];
            (f.n[0] - wall.n[0]).hypot(f.n[1] - wall.n[1]) < 2e-3 && (f.offset - wall.offset).abs() < 1e-3
        });
        let i = same.unwrap_or_else(|| {
            near.entry([a, b, c]).or_default().push(found.len());
            found.push(Wall { plane: found.len(), ..*wall });
            found.len() - 1
        });
        *wall = found[i];
    }
}

fn along(w: &Wall, p: [f64; 3]) -> f64 {
    p[0] * w.right[0] + p[2] * w.right[1]
}

/// Upright edges where a wall plane stops.
struct Edge {
    wall: Wall,
    at: [f64; 2],
    y: [f64; 2],
    side: f64,
}

fn upright_edges(mesh: &MeshData, walls: &[Option<Wall>]) -> Vec<Edge> {
    let q = |p: [f32; 3]| p.map(|x| (f64::from(x) * 2000.0).round() as i64);
    // an edge two triangles of one plane share is inside the wall
    let mut seen: BTreeMap<(usize, [[i64; 3]; 2]), (u32, Edge)> = BTreeMap::new();
    for (tri, wall) in mesh.indices.iter().zip(walls) {
        let Some(wall) = wall else { continue };
        for i in 0..3 {
            let [a, b, c] = [i, (i + 1) % 3, (i + 2) % 3].map(|k| mesh.positions[tri[k] as usize]);
            if (a[0] - b[0]).hypot(a[2] - b[2]) > 1e-3 || (a[1] - b[1]).abs() < 1e-4 {
                continue;
            }
            let mut key = [q(a), q(b)];
            key.sort_unstable();
            let inward = along(wall, c.map(f64::from)) - along(wall, a.map(f64::from));
            let edge = Edge {
                wall: *wall,
                at: [f64::from(a[0]), f64::from(a[2])],
                y: [f64::from(a[1].min(b[1])), f64::from(a[1].max(b[1]))],
                side: inward.signum(),
            };
            seen.entry((wall.plane, key)).or_insert((0, edge)).0 += 1;
        }
    }
    seen.into_values().filter(|(n, _)| *n == 1).map(|(_, e)| e).collect()
}

/// The outside corners of every wall plane: two planes that end on the same upright line, each
/// running back behind the other. Then the planes that are facets of a bent wall.
fn corners(edges: &[Edge], narrow: impl Fn(&Wall) -> bool) -> (BTreeMap<usize, Vec<Corner>>, BTreeSet<usize>) {
    let mut near: HashMap<[i64; 2], Vec<usize>> = HashMap::new();
    let cell = |p: [f64; 2]| p.map(|x| (x * 100.0).floor() as i64);
    for (i, e) in edges.iter().enumerate() {
        near.entry(cell(e.at)).or_default().push(i);
    }
    let mut out: BTreeMap<usize, Vec<Corner>> = BTreeMap::new();
    let mut bent = BTreeSet::new();
    for a in edges {
        let [cx, cz] = cell(a.at);
        for i in 0..9 {
            for &j in near.get(&[cx + i % 3 - 1, cz + i / 3 - 1]).into_iter().flatten() {
                let b = &edges[j];
                let turn = a.wall.n[0] * b.wall.n[0] + a.wall.n[1] * b.wall.n[1];
                let y = [a.y[0].max(b.y[0]), a.y[1].min(b.y[1])];
                let gap = (a.at[0] - b.at[0]).hypot(a.at[1] - b.at[1]);
                if gap > 0.004 || a.wall.plane == b.wall.plane || y[1] - y[0] < 0.01 {
                    continue;
                }
                let rounded = narrow(&a.wall) != narrow(&b.wall);
                if turn > BENT && a.side != b.side && !rounded {
                    bent.insert(a.wall.plane);
                }
                // wall A runs away from the corner to behind wall B
                let behind = a.side * (a.wall.right[0] * b.wall.n[0] + a.wall.right[1] * b.wall.n[1]);
                if (turn.abs() <= BENT || turn > BENT && rounded) && behind < 0.0 {
                    out.entry(a.wall.plane).or_default().push(Corner {
                        s: along(&a.wall, [a.at[0], 0.0, a.at[1]]),
                        side: a.side,
                        y,
                    });
                }
            }
        }
    }
    for list in out.values_mut() {
        list.sort_by(|a, b| a.s.total_cmp(&b.s).then(a.side.total_cmp(&b.side)).then(a.y[0].total_cmp(&b.y[0])));
    }
    (out, bent)
}

/// The part of a convex polygon where `d` is not negative. The cut point is worked out from the
/// same end of an edge whichever triangle asks, so neighbours stay joined.
fn clip(poly: &[Vert], d: impl Fn(&Vert) -> f64) -> Vec<Vert> {
    let mut out = Vec::new();
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
        let (da, db) = (d(&a), d(&b));
        if da >= 0.0 {
            out.push(a);
        }
        if (da > 0.0 && db < 0.0) || (da < 0.0 && db > 0.0) {
            let swap = b.p.partial_cmp(&a.p) == Some(std::cmp::Ordering::Less);
            let (x, y, dx, dy) = if swap { (b, a, db, da) } else { (a, b, da, db) };
            let t = dx / (dx - dy);
            let mix = |u: f64, v: f64| u + (v - u) * t;
            out.push(Vert {
                p: std::array::from_fn(|k| mix(x.p[k], y.p[k])),
                rest: std::array::from_fn(|k| mix(x.rest[k], y.rest[k])),
            });
        }
    }
    out
}

/// The rows of the scan by kind: whole bricks and brick ends, for a scan laid with a course of ends
/// between courses of whole ones. Any other has all its rows in both.
fn kinds(rows: &[&Course], whole: f32) -> [Vec<usize>; 2] {
    let ends = |r: &usize| {
        let mut spans: Vec<f64> = (0..rows[*r].joints.len()).map(|i| brick(&rows[*r].joints, i)).map(|(a, b)| b - a).collect();
        spans.sort_by(f64::total_cmp);
        spans[spans.len() / 2] < 0.72 * f64::from(whole)
    };
    let (short, long): (Vec<usize>, Vec<usize>) = (0..rows.len()).partition(ends);
    if short.len().min(long.len()) * 4 < rows.len() {
        return [(0..rows.len()).collect(), (0..rows.len()).collect()];
    }
    [long, short]
}

/// Which of `n` rows comes `k`th: all in a shuffled order, then in another. It depends on nothing
/// but `k`, so walls of different parts share their courses.
fn row_of(k: i64, n: usize) -> usize {
    let count = n as i64;
    let shuffled = |block: i64| {
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by_key(|&r| hash(block as u64, r as u64));
        order
    };
    let block = k.div_euclid(count);
    let mut order = shuffled(block);
    if n > 2 && order[0] == shuffled(block - 1)[n - 1] {
        order.swap(0, 1);
    }
    order[k.rem_euclid(count) as usize]
}

/// The brick from joint `i` of a row to the next, always past the joint.
fn brick(joints: &[f32], i: usize) -> (f64, f64) {
    let (a, b) = (f64::from(joints[i]), f64::from(joints[(i + 1) % joints.len()]));
    (a, a + if b > a { b - a } else { b - a + 1.0 })
}

/// One course of one wall as it is laid.
struct Layer<'a> {
    rows: &'a [&'a Course],
    /// The rows of the kind this course is made of, and the one it starts with.
    kind: &'a [usize],
    row: usize,
    /// Texture units per metre.
    k: f64,
    /// A whole brick, and what stands at a corner on this course: that, or a brick end.
    whole: f64,
    corner: f64,
    /// The quarter brick after a brick end, which keeps upright joints from lining up when all
    /// the course is ends.
    closer: f64,
    /// Without a corner to start from: how far this course is pushed along.
    push: f64,
    seed: u64,
}

impl Layer<'_> {
    fn joints(&self, row: usize) -> &[f32] {
        &self.rows[row].joints
    }

    fn run(&self, row: usize, from: f64, to: f64, u: f64, scale: f64) -> Run {
        Run { from, to, scale, shift: u - from * scale, row }
    }

    /// A corner brick that ends at the corner on one side and in the middle of a joint on the other.
    fn corner(&self, from: f64, to: f64, corner_left: bool, pick: u64) -> Run {
        let (len, trim) = ((to - from) * self.k, HALF_JOINT * self.k);
        let bricks: Vec<(f64, f64)> = (0..self.joints(self.row).len())
            .map(|i| brick(self.joints(self.row), i))
            .map(|(a, b)| if corner_left { (a + trim, b) } else { (a, b - trim) })
            .collect();
        let fits: Vec<&(f64, f64)> = bricks.iter().filter(|(a, b)| (0.88..=1.14).contains(&((b - a) / len))).collect();
        if !fits.is_empty() {
            let (a, b) = *fits[(pick % fits.len() as u64) as usize];
            return self.run(self.row, from, to, a, (b - a) / (to - from));
        }
        // no brick of that length in the row: a part of the longest
        let (a, b) = bricks.into_iter().max_by(|x, y| (x.1 - x.0).total_cmp(&(y.1 - y.0))).unwrap_or((0.0, len));
        self.run(self.row, from, to, if corner_left { b - len } else { a }, self.k)
    }

    /// Whole bricks from joint to joint between two places, drawn out or in a little to fit. `ends`
    /// is left off at both ends, `slack` the most the bricks may change.
    fn bricks(&self, from: f64, to: f64, ends: f64, slack: f64, pick: u64) -> Option<Run> {
        let want = (to - from) * self.k + 2.0 * ends;
        let joints = self.joints(self.row);
        let mut close = Vec::new();
        let mut best: Option<(f64, f64, f64)> = None;
        for a in joints.iter().map(|j| f64::from(*j)) {
            for b in joints.iter().map(|j| f64::from(*j)) {
                let part = (b - a).rem_euclid(1.0);
                let got = part + (want - part).round().max(0.0);
                if got <= 2.0 * ends + 1e-3 {
                    continue;
                }
                let off = (got / want - 1.0).abs();
                if off < 0.015 {
                    close.push((off, a, got));
                }
                if best.is_none_or(|b| off < b.0) {
                    best = Some((off, a, got));
                }
            }
        }
        let (off, a, got) = if close.is_empty() { best? } else { close[(pick % close.len() as u64) as usize] };
        (off <= slack).then(|| self.run(self.row, from, to, a + ends, (got - 2.0 * ends) / (to - from)))
    }

    /// A few whole bricks from any row of the same kind, as many as go into `most` metres, starting
    /// at `from`.
    fn few(&self, from: f64, most: f64, pick: u64) -> Run {
        let row = self.kind[(pick % self.kind.len() as u64) as usize];
        let joints = self.joints(row);
        let n = joints.len();
        let first = ((pick >> 8) % n as u64) as usize;
        let start = f64::from(joints[first]);
        let mut end = brick(joints, first).1;
        for i in 1..n {
            let (a, b) = brick(joints, (first + i) % n);
            if end + (b - a) - start > most * self.k {
                break;
            }
            end += b - a;
        }
        self.run(row, from, from + (end - start) / self.k, start, self.k)
    }

    /// The runs of the course. `here` are the wall's corners on it, left to right, and `span` is
    /// where the wall begins and ends.
    fn runs(&self, here: &[Corner], span: (f64, f64)) -> Vec<Run> {
        let (len, closer) = (self.corner, self.closer);
        let start = f64::from(self.joints(self.row)[0]);
        let mut out = Vec::new();
        for i in 0..=here.len() {
            let left = i.checked_sub(1).map(|i| here[i]);
            let right = here.get(i).copied();
            let (mut a, mut b) = (left.map_or(span.0, |c| c.s), right.map_or(span.1, |c| c.s));
            if b - a < 1e-6 {
                continue;
            }
            let (left, right) = (left.filter(|c| c.side > 0.0), right.filter(|c| c.side < 0.0));
            let pick = |j: u64| hash(self.seed, hash(i as u64, j));
            if left.is_some() && right.is_some() {
                // a narrow face, such as the side of a window: no room for bricks between the corners
                if b - a < 2.0 * (len + closer) + 0.3 * self.whole {
                    let trim = HALF_JOINT * self.k;
                    let run = self.bricks(a, b, trim, 0.3, pick(0));
                    out.push(run.unwrap_or_else(|| self.run(self.row, a, b, start + trim, self.k)));
                    continue;
                }
            }
            if left.is_some() {
                out.push(self.corner(a, a + len, true, pick(1)));
                a += len;
                if closer > 0.0 {
                    out.push(self.run(self.row, a, a + closer, start, self.k));
                    a += closer;
                }
            } else if i == 0 && right.is_none() {
                a -= self.push;
            }
            if right.is_some() {
                out.push(self.corner(b - len, b, false, pick(2)));
                b -= len;
                if closer > 0.0 {
                    out.push(self.run(self.row, b - closer, b, start - closer * self.k, self.k));
                    b -= closer;
                }
            }
            // a few bricks at a time from here and there, so no streak or patch is long; the last
            // stretch is made to fit
            let mut j = 3;
            while b - a > 9.0 * self.whole {
                let run = self.few(a, (2.0 + (pick(j) >> 32) as f64 % 1000.0 / 400.0) * self.whole, pick(j));
                a = run.to;
                out.push(run);
                j += 1;
            }
            out.push(match right {
                Some(_) => self.bricks(a, b, 0.0, 0.08, pick(j)).unwrap_or_else(|| {
                    // cut where the wall starts, or beside the brick at the left corner
                    self.run(self.row, a, b, start - (b - a) * self.k, self.k)
                }),
                None => Run { to: b, ..self.few(a, b - a, pick(j)) },
            });
        }
        out
    }
}

/// The mesh with its upright faces cut into courses and mapped by `courses`, or `None` when
/// nothing on it is to be laid. `per_meter` is texture units per metre, `lift` the height of the
/// mesh above the ground.
pub fn lay(mesh: &MeshData, courses: &Courses, per_meter: f32, lift: f64) -> Option<MeshData> {
    let count = mesh.positions.len();
    let k = f64::from(per_meter);
    if mesh.uvs.len() != count || mesh.normals.len() != count || !mesh.joints.is_empty() || !(k > 0.0) {
        return None;
    }
    let tall = |r: &Course| f64::from(r.v1 - r.v0);
    let mean = courses.rows.iter().map(tall).sum::<f64>() / courses.rows.len().max(1) as f64;
    // every course is as high as the mean one, so odd rows would show
    let rows: Vec<&Course> =
        courses.rows.iter().filter(|r| !r.joints.is_empty() && (tall(r) / mean - 1.0).abs() < 0.2).collect();
    if rows.is_empty() || !(mean > 1e-4) {
        return None;
    }
    let kinds = kinds(&rows, courses.stretcher);
    let high = mean / k;
    let corner_points = |t: &[u32; 3]| t.map(|i| mesh.positions[i as usize].map(f64::from));
    let mut walls: Vec<Option<Wall>> = mesh.indices.iter().map(|t| wall_of(corner_points(t))).collect();
    number_planes(&mut walls);
    // where each plane begins and ends, with a little to spare
    let mut spans: HashMap<usize, (f64, f64)> = HashMap::new();
    for (t, wall) in mesh.indices.iter().zip(&walls) {
        let Some(wall) = wall else { continue };
        let span = spans.entry(wall.plane).or_insert((f64::MAX, f64::MIN));
        for s in corner_points(t).map(|p| along(wall, p)) {
            *span = (span.0.min(s - 1e-3), span.1.max(s + 1e-3));
        }
    }
    let narrow = |w: &Wall| spans[&w.plane].1 - spans[&w.plane].0 < NARROW;
    let (corners, bent) = corners(&upright_edges(mesh, &walls), narrow);
    for (t, wall) in mesh.indices.iter().zip(&mut walls) {
        let plain = |w: &Wall| {
            !bent.contains(&w.plane) && plainly_mapped(corner_points(t), t.map(|i| mesh.uvs[i as usize]), k)
        };
        *wall = wall.filter(plain);
    }
    if walls.iter().all(Option::is_none) {
        return None;
    }

    let has_c = mesh.colors.len() == count;
    let has_second = mesh.uvs1.len() == count;
    // no tangents: the old ones belong to the old mapping, and the writer works out missing ones
    let mut out = MeshData { closed: mesh.closed, ..Default::default() };
    let mut seen: HashMap<[u32; 14], u32> = HashMap::new();
    let mut emit = |out: &mut MeshData, v: &Vert, uv: [f32; 2]| -> u32 {
        let p = v.p.map(|x| x as f32);
        let r = v.rest.map(|x| x as f32);
        let mut key = [0u32; 14];
        for (slot, x) in key.iter_mut().zip(p.iter().chain(&r).chain(&uv)) {
            *slot = x.to_bits();
        }
        *seen.entry(key).or_insert_with(|| {
            out.positions.push(p);
            out.normals.push([r[0], r[1], r[2]]);
            out.uvs.push(uv);
            if has_c {
                out.colors.push([r[3], r[4], r[5], r[6]]);
            }
            if has_second {
                out.uvs1.push([r[7], r[8]]);
            }
            out.positions.len() as u32 - 1
        })
    };
    let mut known: HashMap<(usize, i64), Vec<Run>> = HashMap::new();
    for (ti, (tri, wall)) in mesh.indices.iter().zip(&walls).enumerate() {
        let verts = tri.map(|i| {
            let i = i as usize;
            let mut rest = [0.0; 9];
            rest[..3].copy_from_slice(&mesh.normals[i].map(f64::from));
            if has_c {
                rest[3..7].copy_from_slice(&mesh.colors[i].map(f64::from));
            }
            if has_second {
                rest[7..].copy_from_slice(&mesh.uvs1[i].map(f64::from));
            }
            Vert { p: mesh.positions[i].map(f64::from), rest }
        });
        let slot = mesh.mat_slots.get(ti).copied();
        let Some(wall) = wall else {
            let ids = [0, 1, 2].map(|c| emit(&mut out, &verts[c], mesh.uvs[tri[c] as usize]));
            out.indices.push(ids);
            out.mat_slots.extend(slot);
            continue;
        };
        let ends = |f: &dyn Fn(&Vert) -> f64, poly: &[Vert]| {
            poly.iter().map(f).fold((f64::MAX, f64::MIN), |(a, b), x| (a.min(x), b.max(x)))
        };
        let (low, top) = ends(&|v| v.p[1] + lift, &verts);
        // the plane by where it is, not by its number, so a change elsewhere leaves it as it was
        let place = |x: f64| (x * 100.0).round() as i64 as u64;
        let plane = hash(place(wall.n[0]) ^ place(wall.n[1]).rotate_left(20), place(wall.offset));
        for course in (low / high).floor() as i64..=(top / high).floor() as i64 {
            let (y0, y1) = (course as f64 * high - lift, (course + 1) as f64 * high - lift);
            let band = clip(&clip(&verts, |v| v.p[1] - y0), |v| y1 - v.p[1]);
            if band.len() < 3 {
                continue;
            }
            let course_runs = known.entry((wall.plane, course)).or_insert_with(|| {
                let mid = (y0 + y1) / 2.0;
                let mut here: Vec<Corner> = corners
                    .get(&wall.plane)
                    .into_iter()
                    .flatten()
                    .filter(|c| c.y[0] - 1e-4 <= mid && mid <= c.y[1] + 1e-4)
                    .copied()
                    .collect();
                here.dedup_by(|a, b| (a.s - b.s).abs() < 2e-3 && a.side == b.side);
                // walls at right angles take turns, so a brick end shows where the other wall has a
                // whole brick; ends and whole bricks change over on the next course
                let heading = wall.n[0].atan2(wall.n[1]).to_degrees() + 45.0 + 0.5;
                let whole_now = (course + (heading / 90.0).floor() as i64).rem_euclid(2) == 0;
                let kind = &kinds[usize::from(!whole_now)];
                let nth = if kind.len() == rows.len() { course } else { course.div_euclid(2) };
                let (whole, end) = (f64::from(courses.stretcher) / k, f64::from(courses.header) / k);
                let of_ends = !whole_now && kind.len() < rows.len();
                let layer = Layer {
                    rows: &rows,
                    kind,
                    row: kind[row_of(nth, kind.len())],
                    k,
                    whole,
                    corner: if whole_now { whole } else { end },
                    closer: if of_ends { whole / 4.0 } else { 0.0 },
                    push: if whole_now { 0.0 } else if of_ends { whole / 4.0 } else { end },
                    seed: hash(course as u64, plane),
                };
                layer.runs(&here, spans[&wall.plane])
            });
            let (left, right) = ends(&|v| along(wall, v.p), &band);
            for run in course_runs.iter().filter(|r| r.to > left && r.from < right) {
                let piece = clip(&clip(&band, |v| along(wall, v.p) - run.from), |v| run.to - along(wall, v.p));
                if piece.len() < 3 {
                    continue;
                }
                let row = rows[run.row];
                // whole tiles off, to keep the numbers small
                let (start, _) = ends(&|v| along(wall, v.p), &piece);
                let shift = run.shift - (start * run.scale + run.shift).floor();
                let ids: Vec<u32> = piece
                    .iter()
                    .map(|v| {
                        let u = along(wall, v.p) * run.scale + shift;
                        let w = f64::from(row.v0) + (y1 - v.p[1]) / high * tall(row);
                        emit(&mut out, v, [u as f32, w as f32])
                    })
                    .collect();
                for i in 1..ids.len() - 1 {
                    let t = [ids[0], ids[i], ids[i + 1]];
                    if t[0] != t[1] && t[1] != t[2] && t[0] != t[2] {
                        out.indices.push(t);
                        out.mat_slots.extend(slot);
                    }
                }
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ten courses of ten bricks, 100 mm long and high at one texture unit per metre.
    fn courses() -> Courses {
        let row = |i: usize| Course {
            v0: i as f32 * 0.1,
            v1: (i + 1) as f32 * 0.1,
            joints: (0..10).map(|j| j as f32 * 0.1 + i as f32 * 0.003).collect(),
        };
        Courses { rows: (0..10).map(row).collect(), stretcher: 0.1, header: 0.05 }
    }

    fn quad(m: &mut MeshData, p: [[f32; 3]; 4], n: [f32; 3]) {
        let i = m.positions.len() as u32;
        m.positions.extend(p);
        m.normals.extend([n; 4]);
        m.uvs.extend(p.map(|p| if n[2].abs() > n[0].abs() { [p[0], -p[1]] } else { [p[2], -p[1]] }));
        m.indices.extend([[i, i + 1, i + 2], [i, i + 2, i + 3]]);
    }

    /// The front (+z) and right (+x) walls of a 1 m block.
    fn block() -> MeshData {
        let mut m = MeshData::default();
        quad(&mut m, [[0., 0., 1.], [1., 0., 1.], [1., 1., 1.], [0., 1., 1.]], [0., 0., 1.]);
        quad(&mut m, [[1., 0., 1.], [1., 0., 0.], [1., 1., 0.], [1., 1., 1.]], [1., 0., 0.]);
        m
    }

    /// The triangles of the faces that look along `axis` and lie in course `course`.
    fn in_course(m: &MeshData, axis: usize, course: usize) -> Vec<[usize; 3]> {
        let (lo, hi) = (course as f32 * 0.1, (course + 1) as f32 * 0.1);
        let all = m.indices.iter().map(|t| t.map(|i| i as usize));
        all.filter(|t| {
            let y = t.iter().map(|&i| m.positions[i][1]).sum::<f32>() / 3.0;
            m.normals[t[0]][axis] > 0.5 && y > lo && y < hi
        })
        .collect()
    }

    fn area(m: &MeshData) -> f64 {
        let at = |i: u32| glam::DVec3::from(m.positions[i as usize].map(f64::from));
        m.indices.iter().map(|t| (at(t[1]) - at(t[0])).cross(at(t[2]) - at(t[0])).length() / 2.0).sum()
    }

    #[test]
    fn corner_bricks_change_over_and_courses_are_level() {
        let m = lay(&block(), &courses(), 1.0, 0.0).unwrap();
        // the cut nearest the corner is a brick away on one wall and half that on the other
        let reach = |axis: usize, course: usize| {
            let along = 2 - axis;
            let points = in_course(&m, axis, course).into_iter().flatten();
            let far = points.map(|i| 1.0 - m.positions[i][along]).filter(|d| *d > 1e-3);
            (far.fold(1.0, f32::min) * 1000.0).round() as i32
        };
        for course in 1..8 {
            let (a, b) = (reach(2, course), reach(0, course));
            assert_eq!((a.min(b), a.max(b)), (50, 100), "course {course}");
            assert_ne!(a, reach(2, course + 1), "course {course}");
        }
        // both walls are cut at the bed joints, and nothing is lost or doubled
        for axis in [0, 2] {
            for course in 0..10 {
                for t in in_course(&m, axis, course) {
                    let inside = |i: &usize| (course as f32 * 0.1 - 1e-4..=(course + 1) as f32 * 0.1 + 1e-4).contains(&m.positions[*i][1]);
                    assert!(t.iter().all(inside));
                }
            }
        }
        assert!((area(&m) - 2.0).abs() < 1e-5, "{}", area(&m));
    }

    #[test]
    fn courses_of_ends_and_whole_bricks_stay_in_turn() {
        // every other row of the scan is brick ends
        let mut c = courses();
        for i in [1, 3, 5, 7, 9] {
            c.rows[i].joints = (0..20).map(|j| j as f32 * 0.05).collect();
        }
        let m = lay(&block(), &c, 1.0, 0.0).unwrap();
        let ends = |axis: usize, course: usize| {
            let v = in_course(&m, axis, course).into_iter().flatten().map(|i| m.uvs[i][1]).fold(1.0, f32::min);
            (v * 10.0).round() as i32 % 2 == 1
        };
        for course in 0..9 {
            assert_ne!(ends(0, course), ends(2, course), "the other wall turns ends to whole bricks, course {course}");
            assert_ne!(ends(0, course), ends(0, course + 1), "course {course}");
        }
        // and no row follows itself
        for n in [4, 9, 42] {
            assert!((-50..50).all(|k| row_of(k, n) != row_of(k + 1, n)), "{n} rows");
        }
    }

    #[test]
    fn no_place_of_the_scan_comes_back_in_a_grid() {
        // a wall of 9 by 3 tiles: count the pieces that show the same place as one tile further
        let mut m = MeshData::default();
        quad(&mut m, [[0., 0., 1.], [9., 0., 1.], [9., 3., 1.], [0., 3., 1.]], [0., 0., 1.]);
        let m = lay(&m, &courses(), 1.0, 0.0).unwrap();
        let place = |i: u32| {
            let ([x, y, _], [u, v]) = (m.positions[i as usize], m.uvs[i as usize]);
            [(u - x).rem_euclid(1.0), (v + y).rem_euclid(1.0)].map(|a| (a * 100.0).round() as i32)
        };
        let mut seen: BTreeMap<[i32; 2], usize> = BTreeMap::new();
        for t in &m.indices {
            *seen.entry(place(t[0])).or_default() += 1;
        }
        let most = seen.values().max().unwrap();
        assert!(most * 12 < m.indices.len(), "{most} of {} faces share one place", m.indices.len());
    }

    #[test]
    fn no_brick_is_cut_between_two_corners() {
        // 1.03 m does not hold a whole number of 100 mm bricks
        let mut m = MeshData::default();
        quad(&mut m, [[0., 0., 1.], [1.03, 0., 1.], [1.03, 1., 1.], [0., 1., 1.]], [0., 0., 1.]);
        quad(&mut m, [[1.03, 0., 1.], [1.03, 0., 0.], [1.03, 1., 0.], [1.03, 1., 1.]], [1., 0., 0.]);
        quad(&mut m, [[0., 0., 0.], [0., 0., 1.], [0., 1., 1.], [0., 1., 0.]], [-1., 0., 0.]);
        let c = courses();
        let m = lay(&m, &c, 1.0, 0.0).unwrap();
        for course in 0..10 {
            for t in in_course(&m, 2, course) {
                for i in t {
                    let ([x, y, _], [u, _]) = (m.positions[i], m.uvs[i]);
                    // only the ends of cuts, which are on the bed joints
                    let diagonal = (x - 1.03 * y).abs() < 1e-3;
                    if diagonal || !(1e-3..1.029).contains(&x) || (y * 10.0 - (y * 10.0).round()).abs() > 1e-3 {
                        continue;
                    }
                    let off = |j: &f32| ((u - j + 0.5).rem_euclid(1.0) - 0.5).abs();
                    let near = c.rows.iter().flat_map(|r| &r.joints).map(off).fold(1.0, f32::min);
                    assert!(near < 0.002, "course {course}: cut at x {x}, u {u}, {near} from a joint");
                }
            }
        }
    }

    #[test]
    fn walls_of_two_meshes_share_their_courses() {
        // the same wall as one mesh from the ground, and as one that starts 23 cm up
        let part = |low: f32| {
            let mut m = MeshData::default();
            quad(&mut m, [[0., low, 1.], [1., low, 1.], [1., 1., 1.], [0., 1., 1.]], [0., 0., 1.]);
            m
        };
        let whole = lay(&part(0.0), &courses(), 1.0, 0.0).unwrap();
        let mut upper = part(0.23);
        upper.positions.iter_mut().for_each(|p| p[1] -= 0.23);
        let upper = lay(&upper, &courses(), 1.0, 0.23).unwrap();
        let top = |m: &MeshData| {
            let i = m.positions.iter().position(|p| p[0] == 0.0 && p[1] == m.positions.iter().map(|p| p[1]).fold(0.0, f32::max));
            m.uvs[i.unwrap()]
        };
        let (a, b) = (top(&whole), top(&upper));
        assert!((a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4, "{a:?} {b:?}");
    }

    #[test]
    fn turned_bent_and_moving_shapes_keep_their_mapping() {
        // laid on its side after the scan went on
        let mut turned = block();
        turned.uvs.iter_mut().for_each(|t| t.swap(0, 1));
        assert!(lay(&turned, &courses(), 1.0, 0.0).is_none());
        // a round tower of 24 facets
        let mut tower = MeshData::default();
        for i in 0..24 {
            let at = |i: i32| (i as f32 * std::f32::consts::TAU / 24.0).sin_cos();
            let ((x0, z0), (x1, z1)) = (at(i), at(i + 1));
            let n = [(x0 + x1) / 2.0, 0.0, (z0 + z1) / 2.0];
            quad(&mut tower, [[x0, 0., z0], [x1, 0., z1], [x1, 1., z1], [x0, 1., z0]], n);
        }
        assert!(lay(&tower, &courses(), 1.0, 0.0).is_none());
        let mut skinned = block();
        skinned.joints = vec![[0; 4]; skinned.positions.len()];
        assert!(lay(&skinned, &courses(), 1.0, 0.0).is_none());
    }

    #[test]
    fn a_rounded_edge_does_not_stop_the_courses() {
        // the front wall, three strips of a rounded edge 1 cm wide, and the right wall
        let mut m = MeshData::default();
        let r = 0.01f32;
        let at = |i: usize| (i as f32 * std::f32::consts::FRAC_PI_2 / 3.0).sin_cos();
        quad(&mut m, [[0., 0., r], [1., 0., r], [1., 1., r], [0., 1., r]], [0., 0., 1.]);
        for i in 0..3 {
            let ((s0, c0), (s1, c1)) = (at(i), at(i + 1));
            let ([x0, z0], [x1, z1]) = ([1.0 + r * s0, r * c0], [1.0 + r * s1, r * c1]);
            quad(&mut m, [[x0, 0., z0], [x1, 0., z1], [x1, 1., z1], [x0, 1., z0]], [s0 + s1, 0., c0 + c1]);
        }
        quad(&mut m, [[1. + r, 0., 0.], [1. + r, 0., -1.], [1. + r, 1., -1.], [1. + r, 1., 0.]], [1., 0., 0.]);
        let m = lay(&m, &courses(), 1.0, 0.0).unwrap();
        for axis in [0, 2] {
            assert!((0..10).all(|c| in_course(&m, axis, c).len() >= 4), "axis {axis}");
        }
    }

    #[test]
    fn the_same_wall_is_laid_the_same_twice() {
        assert_eq!(lay(&block(), &courses(), 1.0, 0.4), lay(&block(), &courses(), 1.0, 0.4));
    }
}
