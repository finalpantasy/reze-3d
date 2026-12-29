//! The extra lines of each task. Every `[[x]]` entry names a `kind`; an unknown kind fails, never passes.

use crate::checks::{axis, centers, mover, pt, turning, Ctx, Report};
use crate::mesh::{Aabb, Mesh};
use crate::model::{Clip, Path};
use crate::spec::expand;
use glam::DVec3;
use rayon::prelude::*;

struct X<'a> {
    t: &'a toml::Table,
    id: String,
}

impl<'a> X<'a> {
    fn num(&self, k: &str) -> f64 {
        self.t.get(k).and_then(|v| v.as_float().or(v.as_integer().map(|i| i as f64))).unwrap_or(0.0)
    }
    fn s(&self, k: &str) -> &'a str {
        self.t.get(k).and_then(|v| v.as_str()).unwrap_or("")
    }
    /// A name or list of names, braces expanded.
    fn names(&self, k: &str) -> Vec<String> {
        match self.t.get(k) {
            Some(toml::Value::String(s)) => expand(s),
            Some(toml::Value::Array(a)) => a.iter().filter_map(|v| v.as_str()).flat_map(expand).collect(),
            _ => Vec::new(),
        }
    }
}

fn clip_of<'a>(c: &Ctx<'a>, x: &X, r: &mut Report) -> Option<&'a Clip> {
    let name = x.s("clip");
    let clip = c.m.clip(name);
    if clip.is_none() {
        r.fail(&x.id, "no such clip", format!("a clip named {name}"), "animation list");
    }
    clip
}

fn part<'c>(c: &'c Ctx, name: &str, x: &X, r: &mut Report) -> Option<&'c Mesh> {
    let m = c.rest_mesh.get(name).filter(|m| !m.t.is_empty());
    if m.is_none() {
        r.fail(&x.id, "no geometry", "the part", format!("part {name}"));
    }
    m
}

fn near(r: &mut Report, x: &X, got: f64, want: f64, tol: f64, what: &str, at: impl Into<String>) {
    if !((got - want).abs() <= tol + 1e-9) {
        r.fail(&x.id, format!("{what} {got:.4}"), format!("{want} +/- {tol}"), at);
    }
}

/// Largest x and y extent of a surface cut by the plane z = const (only points near `around`).
fn section(mesh: &Mesh, z: f64) -> Option<f64> {
    let mut b = Aabb::EMPTY;
    mesh.slice(DVec3::Z, z).iter().for_each(|s| s.iter().for_each(|&p| b.add(p)));
    (b.max.x >= b.min.x).then(|| b.size().x.max(b.size().y))
}

/// Least-squares slope of y over x.
fn slope(p: &[(f64, f64)]) -> f64 {
    let n = p.len() as f64;
    let (mx, my) = (p.iter().map(|a| a.0).sum::<f64>() / n, p.iter().map(|a| a.1).sum::<f64>() / n);
    let den: f64 = p.iter().map(|a| (a.0 - mx).powi(2)).sum();
    if den > 0.0 { p.iter().map(|a| (a.0 - mx) * (a.1 - my)).sum::<f64>() / den } else { 0.0 }
}

fn is_glass(c: &Ctx, material: Option<usize>) -> bool {
    material.is_some_and(|i| {
        let m = &c.m.materials[i];
        m.alpha_mode == "BLEND" || m.transmission || m.name.to_lowercase().contains("glass")
    })
}

/// The glass triangles of a part (rest pose).
fn glass_of(c: &Ctx, name: &str) -> Mesh {
    let (mut v, mut t) = (Vec::new(), Vec::new());
    for &n in c.parts.get(name).into_iter().flatten() {
        for p in c.m.meshes[c.m.nodes[n].mesh.unwrap()].iter().filter(|p| is_glass(c, p.material)) {
            let base = v.len() as u32;
            v.extend(c.m.world_positions(n, p, &c.rest));
            t.extend(p.tris.iter().map(|t| t.map(|i| i + base)));
        }
    }
    Mesh::new(v, t)
}

/// First thing a ray meets among all parts: (distance, part name).
fn first_hit<'c>(c: &'c Ctx, o: DVec3, d: DVec3) -> Option<(f64, &'c str)> {
    c.rest_mesh.iter().filter_map(|(n, m)| m.ray(o, d).map(|h| (h.0, n.as_str()))).min_by(|a, b| a.0.total_cmp(&b.0))
}

/// Which wall face of `body` a part sits on: the outward direction.
fn outward(part: &Aabb, body: &Aabb) -> DVec3 {
    let p = part.center();
    let s = part.size();
    // A door or window looks out along its thin side; the nearest wall alone would pick the
    // end wall for a door near the corner of a shallow front.
    let thin = if s.x < s.z * 0.5 { Some(DVec3::X) } else if s.z < s.x * 0.5 { Some(DVec3::Z) } else { None };
    [(DVec3::X, body.max.x - p.x), (DVec3::NEG_X, p.x - body.min.x), (DVec3::Z, body.max.z - p.z), (DVec3::NEG_Z, p.z - body.min.z)]
        .into_iter()
        .filter(|d| thin.is_none_or(|t| t.dot(d.0).abs() > 0.5))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap()
        .0
}

/// Glass-first ray grid and recess depth for one window.
fn window(c: &Ctx, x: &X, r: &mut Report, name: &str) {
    let walls = x.s("walls");
    let (Some(body), Some(win)) = (c.bb(walls), c.bb(name)) else {
        r.fail(&x.id, "no geometry", "walls and window", format!("part {name}"));
        return;
    };
    let glass = glass_of(c, name);
    if glass.t.is_empty() {
        r.fail(&x.id, "no glass surface", "a material that is alpha blended, transmissive or named glass", format!("part {name}"));
        return;
    }
    let out = outward(&win, &body);
    let side = DVec3::Y.cross(out).abs();
    let dir = -out;
    let start = |p: DVec3| p + out * (20.0 - (p - body.center()).dot(out));
    let g = glass.bb();
    let (mut hits, mut blocker, mut depth) = (0, String::new(), Vec::new());
    const N: usize = 5;
    for i in 0..N {
        for j in 0..N {
            let (u, v) = ((i as f64 + 0.5) / N as f64 - 0.5, (j as f64 + 0.37) / N as f64 - 0.5);
            let o = start(g.center() + side * (g.size().dot(side) * u) + DVec3::Y * (g.size().y * v));
            if let Some((d, who)) = first_hit(c, o, dir) {
                let glass_at = glass.ray(o, dir).map(|h| h.0);
                if who == name && glass_at.is_some_and(|gd| gd <= d + 1e-5) {
                    hits += 1;
                    depth.push((o + dir * d).dot(out));
                } else {
                    blocker = who.to_string();
                }
            }
        }
    }
    if x.t.contains_key("glass_first") && hits * 2 < N * N {
        r.fail(&x.id, format!("glass first on {hits} of {} rays (others hit {blocker})", N * N), "at least half", format!("part {name} from outside, at {}", pt(win.center())));
        return;
    }
    let Some(walls_mesh) = c.rest_mesh.get(walls) else { return };
    let mut face = Vec::new();
    for (u, v) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
        let p = win.center() + side * (u * (win.size().dot(side) * 0.5 + 0.05)) + DVec3::Y * (v * (win.size().y * 0.5 + 0.05));
        let o = start(p);
        if let Some((d, _)) = walls_mesh.ray(o, dir) {
            face.push((o + dir * d).dot(out));
        }
    }
    face.sort_by(f64::total_cmp);
    depth.sort_by(f64::total_cmp);
    let (Some(&wall), Some(&glass_at)) = (face.get(face.len() / 2), depth.get(depth.len() / 2)) else {
        r.fail(&x.id, "no wall face or glass found", "both", format!("part {name}"));
        return;
    };
    let recess = wall - glass_at;
    let (lo, hi) = (x.num("min"), x.num("max"));
    if !(lo - 0.0005..=hi + 0.0005).contains(&recess) {
        r.fail(&x.id, format!("glass {recess:.3} m behind the wall face"), format!("{lo}..{hi} m"), format!("part {name} at {}", pt(win.center())));
    }
}

/// Angle of the part's circling motion at each time, seen in the y-z plane.
fn orbit(c: &Ctx, clip: &Clip, name: &str, times: &[f64]) -> Vec<f64> {
    let p = centers(c, clip, name, times);
    let mid = p[..p.len() - 1].iter().sum::<DVec3>() / (p.len() - 1) as f64;
    p.iter().map(|q| (q.y - mid.y).atan2(q.z - mid.z)).collect()
}

fn wrap(deg: f64) -> f64 {
    (deg + 180.0).rem_euclid(360.0) - 180.0
}

fn texture_luma(c: &Ctx, tex: usize) -> Option<(u32, u32, Vec<f64>)> {
    let img = c.m.textures.get(tex).copied().flatten()?;
    let bytes = c.m.images.get(img)?.as_ref().ok()?;
    if bytes.starts_with(&[0xff, 0xd8]) {
        use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
        let o = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
        let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes.as_slice()), o);
        let px = d.decode().ok()?;
        let (w, h) = d.dimensions()?;
        let luma = px.chunks_exact(3).map(|p| 0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64).collect();
        return Some((w as u32, h as u32, luma));
    }
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes.as_slice()));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut rd = dec.read_info().ok()?;
    let mut buf = vec![0; rd.output_buffer_size()?];
    let info = rd.next_frame(&mut buf).ok()?;
    let ch = info.color_type.samples();
    let luma = buf[..info.buffer_size()]
        .chunks_exact(ch)
        .map(|p| if ch >= 3 { 0.2126 * p[0] as f64 + 0.7152 * p[1] as f64 + 0.0722 * p[2] as f64 } else { p[0] as f64 })
        .collect();
    Some((info.width, info.height, luma))
}

/// Mean color brightness of the top and bottom quarters of a part.
fn top_and_belly(c: &Ctx, name: &str) -> Option<(f64, f64)> {
    let bb = c.bb(name)?;
    let (mut top, mut low) = ((0.0, 0.0), (0.0, 0.0));
    for &n in c.parts.get(name)? {
        for p in &c.m.meshes[c.m.nodes[n].mesh.unwrap()] {
            let Some(tex) = p.material.and_then(|m| c.m.materials[m].base_texture) else { continue };
            let Some((w, h, luma)) = texture_luma(c, tex) else { continue };
            if p.uvs.len() != p.positions.len() {
                continue;
            }
            let pos = c.m.world_positions(n, p, &c.rest);
            for t in &p.tris {
                // Sample inside each triangle, weighted by its area.
                let q = t.map(|i| pos[i as usize]);
                let area = (q[1] - q[0]).cross(q[2] - q[0]).length();
                for b in [[0.6, 0.2, 0.2], [0.2, 0.6, 0.2], [0.2, 0.2, 0.6]] {
                    let y: f64 = (0..3).map(|k| q[k].y * b[k]).sum();
                    let uv: [f64; 2] = std::array::from_fn(|a| (0..3).map(|k| p.uvs[t[k] as usize][a] * b[k]).sum::<f64>().rem_euclid(1.0));
                    let l = luma[((uv[1] * h as f64) as u32).min(h - 1) as usize * w as usize + ((uv[0] * w as f64) as u32).min(w - 1) as usize];
                    let f = (y - bb.min.y) / bb.size().y.max(1e-9);
                    let slot = if f > 0.75 { &mut top } else if f < 0.25 { &mut low } else { continue };
                    slot.0 += l * area;
                    slot.1 += area;
                }
            }
        }
    }
    (top.1 > 0.0 && low.1 > 0.0).then(|| (top.0 / top.1, low.0 / low.1))
}

fn run_one(c: &Ctx, x: &X, r: &mut Report) {
    match x.s("kind") {
        // wheel radius: half the larger of the y and z extents
        "radius" => {
            for n in x.names("parts") {
                if let Some(m) = part(c, &n, x, r) {
                    let s = m.bb().size();
                    near(r, x, s.y.max(s.z) * 0.5, x.num("value"), x.num("tol"), "radius (m)", format!("part {n}"));
                }
            }
        }
        // at least `min` lamps that really shine on part `b`: lit, within `max` meters, inside the cone
        "lamps" => {
            let Some(b) = part(c, x.s("b"), x, r) else { return };
            let lit = c.m.lamps.iter().filter(|l| {
                let at = c.rest[l.node].transform_point3(DVec3::ZERO);
                let way = c.rest[l.node].transform_vector3(DVec3::NEG_Z).normalize_or_zero();
                let far = l.range.unwrap_or(f64::MAX).min(x.num("max"));
                let hit = |p: DVec3| {
                    let d = p - at;
                    d.length() <= far && l.cone.is_none_or(|a| way.dot(d.normalize_or_zero()) >= a.cos())
                };
                l.power > 0.0 && b.t.iter().any(|t| {
                    let q = t.map(|i| b.v[i as usize]);
                    // a wall may be two big triangles, so look at points spread over each
                    hit(crate::mesh::closest_on_tri(at, q))
                        || (0..=8).any(|i| (0..=8 - i).any(|j| hit(q[0] + (q[1] - q[0]) * (i as f64 / 8.0) + (q[2] - q[0]) * (j as f64 / 8.0))))
                })
            });
            let n = lit.count();
            if (n as f64) < x.num("min") {
                r.fail(&x.id, format!("{n} real lamps shining on it (the file has {})", c.m.lamps.len()), format!("at least {}", x.num("min")), format!("part {}", x.s("b")));
            }
        }
        // the whole file, in megabytes
        "file_mb" => {
            let mb = c.m.bytes as f64 / 1e6;
            if mb > x.num("max") {
                r.fail(&x.id, format!("{mb:.1} MB"), format!("at most {} MB", x.num("max")), "file");
            }
        }
        // the frontmost of the listed parts sit at this z
        "front_z" => {
            let z: Vec<(f64, String)> = x.names("parts").into_iter().filter_map(|n| c.bb(&n).map(|b| (b.center().z, n))).collect();
            match z.iter().max_by(|a, b| a.0.total_cmp(&b.0)) {
                Some((v, n)) => near(r, x, *v, x.num("value"), x.num("tol"), "front axle z (m)", format!("part {n}")),
                None => r.fail(&x.id, "no parts", "wheels", "model"),
            }
        }
        // at least one of the parts uses an alpha-blended material
        "blend" => {
            let found = x.names("parts").iter().any(|n| {
                c.parts.get(n).into_iter().flatten().any(|&i| {
                    c.m.meshes[c.m.nodes[i].mesh.unwrap()].iter().any(|p| p.material.is_some_and(|m| c.m.materials[m].alpha_mode == "BLEND"))
                })
            });
            if !found {
                r.fail(&x.id, "no alpha blend material", "alphaMode BLEND on the windows", x.names("parts").join(", "));
            }
        }
        "windows" => x.names("parts").iter().for_each(|n| window(c, x, r, n)),
        // window rows are one floor height apart
        "floor_height" => {
            let mut y: Vec<f64> = x.names("parts").iter().filter_map(|n| c.bb(n).map(|b| b.center().y)).collect();
            y.sort_by(f64::total_cmp);
            let mut rows: Vec<Vec<f64>> = Vec::new();
            for v in y {
                match rows.last_mut() {
                    Some(row) if v - row.last().unwrap() < 1.0 => row.push(v),
                    _ => rows.push(vec![v]),
                }
            }
            let mean: Vec<f64> = rows.iter().map(|r| r.iter().sum::<f64>() / r.len() as f64).collect();
            if mean.len() < 2 {
                r.fail(&x.id, format!("{} rows of windows", mean.len()), "at least 2 floors", "window_N");
            }
            for w in mean.windows(2) {
                near(r, x, w[1] - w[0], x.num("value"), x.num("tol"), "floor height (m)", format!("window rows at y={:.3} and {:.3}", w[0], w[1]));
            }
        }
        // a door ends up inside the building
        "inward" => {
            let Some(clip) = clip_of(c, x, r) else { return };
            let Some(body) = c.bb(x.s("walls")) else { return };
            for n in x.names("parts") {
                let Some(rest) = c.bb(&n) else { continue };
                let out = outward(&rest, &body);
                let pose = c.m.pose(Some(clip), clip.duration);
                let moved = (c.mesh(&n, &pose).bb().center() - rest.center()).dot(out);
                if moved > -0.05 {
                    r.fail(&x.id, format!("center moved {moved:.3} m outward"), "swinging into the building", format!("part {n}, end of clip {}", clip.name));
                }
            }
        }
        // inner distance between two rails, at the head of the rail
        "gauge" => {
            let (Some(a), Some(b)) = (part(c, x.s("a"), x, r).map(|m| m.bb()), part(c, x.s("b"), x, r).map(|m| m.bb())) else { return };
            let (left, right) = if a.center().x < b.center().x { (x.s("a"), x.s("b")) } else { (x.s("b"), x.s("a")) };
            let edge = |n: &str, sign: f64| {
                let m = &c.rest_mesh[n];
                let top = m.bb().max.y;
                m.v.iter().filter(|p| p.y > top - 0.02).map(|p| p.x * sign).fold(f64::NEG_INFINITY, f64::max) * sign
            };
            near(r, x, edge(right, -1.0) - edge(left, 1.0), x.num("value"), x.num("tol"), "inner gauge (m)", format!("{left} to {right}"));
        }
        // surfaces stay within max_mm of each other (and at least min_mm apart) through the clip
        "gap" => {
            let Some(clip) = clip_of(c, x, r) else { return };
            let (lo, hi) = (x.num("min_mm") / 1000.0, if x.t.contains_key("max_mm") { x.num("max_mm") / 1000.0 } else { f64::INFINITY });
            let times = c.times(clip, 48);
            let pairs: Vec<(String, String)> = x.names("a").into_iter().flat_map(|a| x.names("b").into_iter().map(move |b| (a.clone(), b))).collect();
            let bad: Vec<Option<String>> = pairs
                .par_iter()
                .map(|(a, b)| {
                    if c.bb(a).is_none() || c.bb(b).is_none() {
                        return Some(format!("no geometry|the parts|{a} and {b}"));
                    }
                    for &t in &times {
                        let w = c.m.pose(Some(clip), t);
                        let (ma, mb) = (c.mesh(a, &w), c.mesh(b, &w));
                        let (d, p) = ma.distance(&mb, 0.0, f64::INFINITY);
                        let at = format!("{a} to {b}, clip {} at {t:.3} s near {}", clip.name, pt(p));
                        if d > hi + 1e-6 {
                            return Some(format!("a gap of {:.1} mm|at most {:.1} mm|{at}", d * 1000.0, hi * 1000.0));
                        }
                        if lo > 0.0 && (d < lo - 1e-6 || ma.overlap(&mb, 0.0).0 > 1e-6) {
                            return Some(format!("touching or crossing|always apart|{at}"));
                        }
                    }
                    None
                })
                .collect();
            for b in bad.into_iter().flatten() {
                let mut f = b.splitn(3, '|');
                r.fail(&x.id, f.next().unwrap(), f.next().unwrap(), f.next().unwrap());
            }
        }
        // part b circles `deg` behind part a (positive: a leads), in the direction the wheel turns
        "phase_lead" => {
            let Some(clip) = clip_of(c, x, r) else { return };
            let (a, b) = (x.s("lead"), x.s("follow"));
            if part(c, a, x, r).is_none() || part(c, b, x, r).is_none() {
                return;
            }
            let times = c.times(clip, 48);
            let (pa, pb) = (orbit(c, clip, a, &times), orbit(c, clip, b, &times));
            let sense: f64 = pa.windows(2).map(|w| wrap((w[1] - w[0]).to_degrees())).sum::<f64>().signum();
            let diffs: Vec<f64> = pa.iter().zip(&pb).map(|(a, b)| wrap((a - b).to_degrees()) * sense).collect();
            let mean = diffs.iter().sum::<f64>() / diffs.len() as f64;
            near(r, x, mean, x.num("deg"), x.num("tol"), "crank lead (deg)", format!("{a} against {b}"));
        }
        // lowest point of each wheel is on the top of a rail
        "on_rail" => {
            let top = x.names("rails").iter().filter_map(|n| c.bb(n)).map(|b| b.max.y).fold(f64::NEG_INFINITY, f64::max);
            for n in x.names("parts") {
                if let Some(m) = part(c, &n, x, r) {
                    near(r, x, (m.bb().min.y - top) * 1000.0, 0.0, x.num("tol_mm"), "wheel to rail top (mm)", format!("part {n}"));
                }
            }
        }
        // extent of one part along an axis
        "extent" => {
            if let Some(m) = part(c, x.s("part"), x, r) {
                near(r, x, m.bb().size()[axis(x.s("axis"))], x.num("value"), x.num("tol"), "width (m)", format!("part {}", x.s("part")));
            }
        }
        // dihedral and leading-edge sweep from slices along the span
        "wing" => {
            for n in x.names("parts") {
                let Some(m) = part(c, &n, x, r) else { continue };
                let bb = m.bb();
                let sign = bb.center().x.signum();
                let (mut mid, mut lead) = (Vec::new(), Vec::new());
                for i in 1..10 {
                    let at = bb.min.x + bb.size().x * i as f64 / 10.0;
                    let mut s = Aabb::EMPTY;
                    m.slice(DVec3::X, at).iter().flatten().for_each(|&p| s.add(p));
                    if s.max.x >= s.min.x {
                        mid.push((at * sign, s.center().y));
                        lead.push((at * sign, s.max.z));
                    }
                }
                let at = format!("part {n}");
                near(r, x, slope(&mid).atan().to_degrees(), x.num("dihedral"), x.num("dihedral_tol"), "dihedral (deg)", at.clone());
                near(r, x, (-slope(&lead)).atan().to_degrees(), x.num("sweep"), x.num("sweep_tol"), "leading edge sweep (deg)", at);
            }
        }
        // at the end of the clip every vertex of the parts is inside one of the shells
        "stowed" => {
            let Some(clip) = clip_of(c, x, r) else { return };
            let pose = c.m.pose(Some(clip), clip.duration);
            let shells: Vec<Mesh> = x.names("inside").iter().map(|n| c.mesh(n, &pose)).collect();
            for n in x.names("parts") {
                let m = c.mesh(&n, &pose);
                let out: Vec<DVec3> = m.v.par_iter().filter(|&&p| !shells.iter().any(|s| s.inside(p))).copied().collect();
                if let Some(p) = out.first() {
                    r.fail(&x.id, format!("{} of {} vertices outside", out.len(), m.v.len()), "gear fully inside the body", format!("part {n} near {}, end of clip {}", pt(*p), clip.name));
                }
            }
        }
        // separate glass or recess pieces on each side of the fuselage
        "side_windows" => {
            let n = x.s("part");
            let glass = glass_of(c, n);
            let mut sides = [0usize; 2];
            for tris in glass.components() {
                let bb = glass.submesh(&tris).bb();
                if bb.size().max_element() < 1.0 {
                    sides[(bb.center().x > 0.0) as usize] += 1;
                }
            }
            for (side, got) in [("-x", sides[0]), ("+x", sides[1])] {
                if (got as f64) < x.num("min") {
                    r.fail(&x.id, format!("{got} window pieces"), format!("at least {}", x.num("min")), format!("part {n}, {side} side (glass material)"));
                }
            }
        }
        "turn_ratio" => {
            let Some(clip) = clip_of(c, x, r) else { return };
            let turns = |name: &str| {
                c.node(name).and_then(|n| mover(c, clip, n, Path::Rotation)).map_or(0.0, |n| turning(c, clip, n, Some(axis(x.s(if name == x.s("num") { "num_axis" } else { "den_axis" })))).0)
            };
            let (a, b) = (turns(x.s("num")), turns(x.s("den")));
            near(r, x, if b > 0.0 { a / b } else { 0.0 }, x.num("value"), x.num("value") * 0.05, "turn ratio", format!("{} to {}, clip {}", x.s("num"), x.s("den"), clip.name));
        }
        // count the separate crossings of a half plane through the spool axis (z)
        "windings" => {
            let n = x.s("part");
            let Some(m) = part(c, n, x, r) else { return };
            let axis_at = c.bb(x.s("around")).unwrap_or(m.bb()).center();
            let segs: Vec<[DVec3; 2]> = m.slice(DVec3::X, axis_at.x + 1.3e-6).into_iter().filter(|s| s[0].y + s[1].y > 2.0 * axis_at.y).collect();
            let (mut v, mut t) = (Vec::new(), Vec::new());
            for s in &segs {
                let k = v.len() as u32;
                v.extend([s[0], s[1], s[1]]);
                t.push([k, k + 1, k + 2]);
            }
            let got = Mesh::new(v, t).components().len();
            if (got as f64) < x.num("min") {
                r.fail(&x.id, format!("{got} windings"), format!("at least {}", x.num("min")), format!("part {n}, cut above the axis at x={:.4}", axis_at.x));
            }
        }
        // diameter of a long part along z: stated at both ends and never growing toward +z
        "taper" => {
            let n = x.s("part");
            let Some(m) = part(c, n, x, r) else { return };
            let bb = m.bb();
            let z = |f: f64| bb.min.z + bb.size().z * f;
            let d: Vec<(f64, f64)> = (0..=20).filter_map(|i| {
                let at = z(0.001 + 0.998 * i as f64 / 20.0);
                section(m, at).map(|d| (at, d))
            }).collect();
            let (Some(first), Some(last)) = (d.first(), d.last()) else { return };
            near(r, x, first.1, x.num("start"), x.num("tol"), "diameter at the grip end (m)", format!("part {n}, z={:.3}", first.0));
            near(r, x, last.1, x.num("end"), x.num("tol"), "diameter at the tip end (m)", format!("part {n}, z={:.3}", last.0));
            if let Some(w) = d.windows(2).find(|w| w[1].1 > w[0].1 + 1e-5) {
                r.fail(&x.id, format!("diameter growing from {:.4} to {:.4} m", w[0].1, w[1].1), "decreasing toward the tip", format!("part {n}, z={:.3}", w[1].0));
            }
        }
        // sizes of the listed parts shrink in list order
        "decreasing" => {
            let d: Vec<(String, f64)> = x.names("parts").into_iter().filter_map(|n| c.bb(&n).map(|b| (n, b.size().x))).collect();
            for w in d.windows(2) {
                if w[1].1 >= w[0].1 {
                    r.fail(&x.id, format!("width {:.4} m after {:.4} m", w[1].1, w[0].1), "smaller toward the tip", format!("part {} after {}", w[1].0, w[0].0));
                }
            }
        }
        "one_piece" => {
            let n = x.s("part");
            let Some(m) = part(c, n, x, r) else { return };
            let pieces = m.components().len();
            if pieces != 1 {
                r.fail(&x.id, format!("{pieces} connected pieces"), "1", format!("part {n}"));
            }
            if !m.closed() {
                r.fail(&x.id, "an open surface", "a closed mesh", format!("part {n}"));
            }
            // Rest pose and 24 samples of every clip.
            let mut poses = vec![("rest".to_string(), 0.0, c.rest.clone())];
            for k in &c.m.clips {
                poses.extend((0..24).map(|i| {
                    let t = k.duration * i as f64 / 23.0;
                    (k.name.clone(), t, c.m.pose(Some(k), t))
                }));
            }
            let hit = poses.par_iter().find_map_first(|(k, t, w)| {
                let (d, p) = c.mesh(n, w).self_overlap(0.001);
                (d > 0.001).then(|| (d, format!("part {n}, {k} at {t:.3} s near {}", pt(p))))
            });
            if let Some((d, at)) = hit {
                r.fail(&x.id, format!("self overlap of {:.1} mm", d * 1000.0), "at most 1.0 mm", at);
            }
        }
        "closed_or_double" => {
            for n in x.names("parts") {
                let Some(m) = part(c, &n, x, r) else { continue };
                let double = c.parts[&n].iter().all(|&i| c.m.meshes[c.m.nodes[i].mesh.unwrap()].iter().all(|p| p.material.is_some_and(|m| c.m.materials[m].double_sided)));
                if !m.closed() && !double {
                    r.fail(&x.id, "an open single-sided surface", "closed or double sided", format!("part {n}"));
                }
            }
        }
        "top_darker" => {
            let n = x.s("part");
            match top_and_belly(c, n) {
                Some((top, belly)) => {
                    if !(top <= belly * (1.0 - x.num("min"))) {
                        r.fail(&x.id, format!("top brightness {top:.1}, belly {belly:.1}"), format!("top darker by {:.0}% or more", x.num("min") * 100.0), format!("part {n} base color texture"));
                    }
                }
                None => r.fail(&x.id, "no readable base color texture with UVs", "a texture", format!("part {n}")),
            }
        }
        // tail tip swing and a wave that runs from head (+z) to tail
        "swim" => {
            let Some(clip) = clip_of(c, x, r) else { return };
            let n = x.s("part");
            let Some(rest) = part(c, n, x, r) else { return };
            let tail = x.s("tail");
            let Some(tb) = c.bb(tail) else { return };
            let count = 32;
            let times: Vec<f64> = (0..count).map(|i| clip.duration * i as f64 / count as f64).collect();
            let poses: Vec<Mesh> = times.par_iter().map(|&t| c.mesh(n, &c.m.pose(Some(clip), t))).collect();
            let bb = rest.bb();
            let tip_x: Vec<f64> = times.iter().map(|&t| {
                let m = c.mesh(tail, &c.m.pose(Some(clip), t));
                let back: Vec<f64> = c.rest_mesh[tail].v.iter().zip(&m.v).filter(|(p, _)| p.z < tb.min.z + tb.size().z * 0.02).map(|(_, q)| q.x).collect();
                back.iter().sum::<f64>() / back.len() as f64
            }).collect();
            let (lo, hi) = tip_x.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, &v| (a.0.min(v), a.1.max(v)));
            near(r, x, (hi - lo) * 0.5, x.num("tip"), x.num("tip") * 0.05, "tail tip swing +/- (m)", format!("part {tail}, clip {}", clip.name));
            // Phase of the first harmonic of sideways motion in six bands, head to tail.
            let mut phase = Vec::new();
            for b in 0..6 {
                let (z1, z0) = (bb.max.z - bb.size().z * b as f64 / 6.0, bb.max.z - bb.size().z * (b + 1) as f64 / 6.0);
                let ids: Vec<usize> = (0..rest.v.len()).filter(|&i| rest.v[i].z <= z1 && rest.v[i].z >= z0).collect();
                let (mut re, mut im) = (0.0, 0.0);
                for (k, m) in poses.iter().enumerate() {
                    let dx = ids.iter().map(|&i| m.v[i].x - rest.v[i].x).sum::<f64>() / ids.len().max(1) as f64;
                    let a = std::f64::consts::TAU * k as f64 / count as f64;
                    re += dx * a.cos();
                    im += dx * a.sin();
                }
                if (re * re + im * im).sqrt() * 2.0 / count as f64 > 0.001 {
                    phase.push(im.atan2(re).to_degrees());
                }
            }
            let steps: Vec<f64> = phase.windows(2).map(|w| wrap(w[1] - w[0])).collect();
            let total: f64 = steps.iter().sum();
            if total < 30.0 || steps.iter().any(|&s| s < -5.0) {
                r.fail(&x.id, format!("phase delay of {total:.0} deg from head to tail"), "a wave traveling head to tail (30 deg or more, never backward)", format!("part {n}, clip {}", clip.name));
            }
        }
        // bones animated by the clip
        "bones" => {
            let Some(clip) = clip_of(c, x, r) else { return };
            let joints: std::collections::BTreeSet<usize> = c.m.skins.iter().flat_map(|s| s.joints.iter().copied()).collect();
            let got = joints.iter().filter(|&&j| x.t.get("animated").and_then(|v| v.as_bool()) == Some(false) || clip.channels.iter().any(|ch| ch.node == j)).count();
            if (got as f64) < x.num("min") {
                r.fail(&x.id, format!("{got} bones"), format!("at least {}", x.num("min")), format!("skin in clip {}", clip.name));
            }
        }
        // some node turns by `deg` in the clip (the jaw has no required name)
        "some_turn" => {
            let Some(clip) = clip_of(c, x, r) else { return };
            let best = clip.channels.iter().filter(|ch| ch.path == Path::Rotation).map(|ch| (turning(c, clip, ch.node, None).1, ch.node)).max_by(|a, b| a.0.total_cmp(&b.0));
            let (got, at) = best.map_or((0.0, "no rotating node".into()), |(a, n)| (a, format!("node {}", c.m.nodes[n].name)));
            near(r, x, got, x.num("deg"), x.num("deg") * 0.05, "jaw opening (deg)", format!("{at}, clip {}", clip.name));
        }
        other => {
            if !crate::xscene::run(c, x.t, &x.id, other, r) {
                r.fail(&x.id, format!("unknown rule kind {other:?}"), "a rule the judge knows", "task file");
            }
        }
    }
}

pub fn run(c: &Ctx, r: &mut Report) {
    for t in &c.spec.x {
        let id = t.get("id").and_then(|v| v.as_str()).unwrap_or("X").to_string();
        run_one(c, &X { t, id }, r);
    }
}
