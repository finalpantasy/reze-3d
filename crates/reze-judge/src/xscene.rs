//! Extra rules of the scene-like tasks: dog, tree, boat, street, crane.

use crate::checks::{pt, Ctx, Report};
use crate::mesh::{Aabb, Mesh};
use crate::spec::expand;
use glam::DVec3;
use rayon::prelude::*;

fn num(t: &toml::Table, k: &str) -> f64 {
    t.get(k).and_then(|v| v.as_float().or(v.as_integer().map(|i| i as f64))).unwrap_or(0.0)
}

fn names(t: &toml::Table, k: &str) -> Vec<String> {
    match t.get(k) {
        Some(toml::Value::String(s)) => expand(s),
        Some(toml::Value::Array(a)) => a.iter().filter_map(|v| v.as_str()).flat_map(expand).collect(),
        _ => Vec::new(),
    }
}

/// Returns false for a kind it does not know.
pub fn run(c: &Ctx, t: &toml::Table, id: &str, kind: &str, r: &mut Report) -> bool {
    let s = |k: &str| t.get(k).and_then(|v| v.as_str()).unwrap_or("");
    let one = s("part");
    let mesh = c.rest_mesh.get(one);
    let needs_part = matches!(kind, "feet" | "stretch" | "diameter_at" | "limbs" | "attached" | "alpha_mask" | "sway" | "thickness" | "keel" | "symmetry" | "lattice");
    if needs_part && mesh.is_none_or(|m| m.t.is_empty()) {
        r.fail(id, "no geometry", "the part", format!("part {one}"));
        return true;
    }
    let clip = c.m.clip(s("clip"));
    if t.contains_key("clip") && clip.is_none() {
        r.fail(id, "no such clip", format!("a clip named {}", s("clip")), "animation list");
        return true;
    }
    match kind {
        // four feet: on the ground 55-75% of the clip, and no sliding against the stated ground speed
        "feet" => {
            let (clip, rest) = (clip.unwrap(), mesh.unwrap());
            let Some(speed) = clip.extras.get("ground_speed").and_then(|v| v.as_f64()) else {
                r.fail(id, "no ground_speed", "clip extras {\"ground_speed\": meters per second}", format!("clip {}", clip.name));
                return true;
            };
            let low: Vec<usize> = (0..rest.v.len()).filter(|&i| rest.v[i].y < rest.bb().min.y + 0.02).collect();
            let mid = rest.bb().center();
            const N: usize = 60;
            let poses: Vec<Mesh> = (0..N).into_par_iter().map(|i| c.mesh(one, &c.m.pose(Some(clip), clip.duration * i as f64 / N as f64))).collect();
            for (name, sx, sz) in [("front left", 1.0, 1.0), ("front right", -1.0, 1.0), ("rear left", 1.0, -1.0), ("rear right", -1.0, -1.0)] {
                let ids: Vec<usize> = low.iter().copied().filter(|&i| (rest.v[i].x - mid.x) * sx > 0.0 && (rest.v[i].z - mid.z) * sz > 0.0).collect();
                let at = format!("{name} foot, clip {}", clip.name);
                if ids.is_empty() {
                    r.fail(id, "no vertices near the ground", "a foot", at);
                    continue;
                }
                let foot: Vec<(f64, f64)> = poses
                    .iter()
                    .map(|m| {
                        let y = ids.iter().map(|&i| m.v[i].y).fold(f64::INFINITY, f64::min);
                        (y, ids.iter().map(|&i| m.v[i].z).sum::<f64>() / ids.len() as f64)
                    })
                    .collect();
                let down = |i: usize| foot[i].0.abs() <= 0.01;
                let share = (0..N).filter(|&i| down(i)).count() as f64 / N as f64;
                if !(num(t, "min") - 0.005..=num(t, "max") + 0.005).contains(&share) {
                    r.fail(id, format!("on the ground {:.0}% of the clip", share * 100.0), format!("{:.0}-{:.0}%", num(t, "min") * 100.0, num(t, "max") * 100.0), at.clone());
                }
                // A planted foot moves backward at the ground speed; add up the difference per stance.
                let dt = clip.duration / N as f64;
                let start = (0..N).find(|&i| !down(i)).unwrap_or(0);
                let (mut slip, mut worst) = (0.0f64, 0.0f64);
                for k in 1..=N {
                    let (a, b) = ((start + k - 1) % N, (start + k) % N);
                    if down(a) && down(b) {
                        slip += foot[b].1 - foot[a].1 + speed * dt;
                        worst = worst.max(slip.abs());
                    } else {
                        slip = 0.0;
                    }
                }
                if worst > num(t, "slide") {
                    r.fail(id, format!("foot slides {worst:.3} m"), format!("under {} m", num(t, "slide")), at);
                }
            }
        }
        "stretch" => {
            let rest = mesh.unwrap();
            for k in &c.m.clips {
                let worst = (0..24)
                    .into_par_iter()
                    .map(|i| {
                        let m = c.mesh(one, &c.m.pose(Some(k), k.duration * i as f64 / 23.0));
                        let mut w = (0.0, DVec3::ZERO);
                        for tri in &rest.t {
                            for e in 0..3 {
                                let (a, b) = (tri[e] as usize, tri[(e + 1) % 3] as usize);
                                let l = rest.v[a].distance(rest.v[b]);
                                if l > 1e-6 {
                                    let f = m.v[a].distance(m.v[b]) / l;
                                    if f > w.0 {
                                        w = (f, rest.v[a]);
                                    }
                                }
                            }
                        }
                        w
                    })
                    .reduce(|| (0.0, DVec3::ZERO), |a, b| if a.0 >= b.0 { a } else { b });
                if worst.0 > num(t, "max") {
                    r.fail(id, format!("an edge at {:.2}x its rest length", worst.0), format!("at most {}x", num(t, "max")), format!("part {one} near {}, clip {}", pt(worst.1), k.name));
                }
            }
        }
        "diameter_at" => {
            let mut b = Aabb::EMPTY;
            mesh.unwrap().slice(DVec3::Y, num(t, "y")).iter().flatten().for_each(|&p| b.add(p));
            let got = if b.max.x >= b.min.x { b.size().x.max(b.size().z) } else { 0.0 };
            if (got - num(t, "value")).abs() > num(t, "tol") {
                r.fail(id, format!("diameter {got:.3} m"), format!("{} +/- {}", num(t, "value"), num(t, "tol")), format!("part {one} at y={}", num(t, "y")));
            }
        }
        // separate pieces of the limb part that reach into the trunk
        "limbs" => {
            let (limbs, trunk) = (mesh.unwrap(), c.rest_mesh.get(s("trunk")));
            let Some(trunk) = trunk else { return true };
            let got = limbs.components().iter().filter(|p| limbs.submesh(p).distance(trunk, 0.001, f64::INFINITY).0 <= 0.001).count();
            if (got as f64) < num(t, "min") {
                r.fail(id, format!("{got} limbs on the trunk"), format!("at least {}", num(t, "min")), format!("part {one}"));
            }
        }
        // every piece has a point inside the trunk or another piece
        "attached" => {
            let m = mesh.unwrap();
            let mut pieces: Vec<Mesh> = m.components().iter().map(|p| m.submesh(p)).collect();
            let own = pieces.len();
            pieces.extend(c.rest_mesh.get(s("trunk")).map(|k| Mesh::new(k.v.clone(), k.t.clone())));
            let loose: Vec<DVec3> = (0..own)
                .into_par_iter()
                .filter(|&i| !pieces[i].v.iter().any(|&p| pieces.iter().enumerate().any(|(j, o)| j != i && o.inside(p))))
                .map(|i| pieces[i].bb().center())
                .collect();
            if let Some(p) = loose.first() {
                r.fail(id, format!("{} branches not starting inside a parent", loose.len()), "0", format!("part {one} near {}", pt(*p)));
            }
        }
        "alpha_mask" => {
            let ok = c.parts[one].iter().all(|&n| c.m.meshes[c.m.nodes[n].mesh.unwrap()].iter().all(|p| p.material.is_some_and(|m| c.m.materials[m].alpha_mode == "MASK")));
            if !ok {
                r.fail(id, "leaf material without alpha mask", "alphaMode MASK", format!("part {one}"));
            }
        }
        // the crown (top of the part) moves; the base of the trunk stays
        "sway" => {
            let (clip, rest) = (clip.unwrap(), mesh.unwrap());
            let trunk = c.rest_mesh.get(s("trunk"));
            let (mut crown, mut base) = (0.0f64, 0.0f64);
            let top = rest.bb().min.y + rest.bb().size().y * 0.75;
            for i in 0..24 {
                let w = c.m.pose(Some(clip), clip.duration * i as f64 / 23.0);
                for (a, b) in rest.v.iter().zip(&c.mesh(one, &w).v).filter(|(a, _)| a.y > top) {
                    crown = crown.max(a.distance(*b));
                }
                if let Some(k) = trunk {
                    for (a, b) in k.v.iter().zip(&c.mesh(s("trunk"), &w).v).filter(|(a, _)| a.y < k.bb().min.y + 0.1) {
                        base = base.max(a.distance(*b));
                    }
                }
            }
            if !(0.10..=0.25).contains(&crown) {
                r.fail(id, format!("crown moves {crown:.3} m"), "0.10..0.25 m", format!("part {one}, clip {}", clip.name));
            }
            if base >= 0.005 {
                r.fail(id, format!("trunk base moves {base:.4} m"), "under 0.005 m", format!("clip {}", clip.name));
            }
        }
        "triangles" => {
            for n in names(t, "parts") {
                match c.rest_mesh.get(&n) {
                    Some(m) if m.t.len() as f64 <= num(t, "max") => {}
                    Some(m) => r.fail(id, format!("{} triangles", m.t.len()), format!("at most {}", num(t, "max")), format!("node {n}")),
                    None => r.fail(id, "no such node", "a LOD mesh in this file", format!("node {n}")),
                }
            }
        }
        // closed, and at least `min` thick behind sampled triangle centers
        "thickness" => {
            let m = mesh.unwrap();
            if !m.closed() {
                r.fail(id, "an open surface", "a closed hull", format!("part {one}"));
            }
            let step = (m.t.len() / 2000).max(1);
            let thin: Vec<(f64, DVec3)> = (0..m.t.len())
                .into_par_iter()
                .step_by(step)
                .filter_map(|i| {
                    let [a, b, d] = m.tri(i as u32);
                    let n = (b - a).cross(d - a).normalize_or_zero();
                    let p = (a + b + d) / 3.0;
                    m.ray(p - n * 1e-6, -n).filter(|h| h.0 + 1e-6 < num(t, "min") - 1e-5).map(|h| (h.0, p))
                })
                .collect();
            if let Some((d, p)) = thin.iter().min_by(|a, b| a.0.total_cmp(&b.0)) {
                r.fail(id, format!("{:.1} mm thick ({} thin samples)", d * 1000.0, thin.len()), format!("at least {:.1} mm", num(t, "min") * 1000.0), format!("part {one} near {}", pt(*p)));
            }
        }
        "keel" => {
            let hull = mesh.unwrap().bb().min.y;
            let skip = names(t, "except");
            for (n, m) in &c.rest_mesh {
                if n != one && !skip.contains(n) && m.bb().min.y < hull - 0.001 {
                    r.fail(id, format!("{:.1} mm below the keel", (hull - m.bb().min.y) * 1000.0), "keel is the lowest point", format!("part {n}"));
                }
            }
        }
        "symmetry" => {
            let m = mesh.unwrap();
            let tol = num(t, "tol_mm") / 1000.0;
            let worst = m
                .v
                .par_iter()
                .map(|&p| (m.distance_to_point(DVec3::new(-p.x, p.y, p.z), f64::INFINITY), p))
                .reduce(|| (0.0, DVec3::ZERO), |a, b| if a.0 >= b.0 { a } else { b });
            if worst.0 > tol {
                r.fail(id, format!("{:.1} mm left/right difference", worst.0 * 1000.0), format!("at most {:.1} mm", tol * 1000.0), format!("part {one} near {}", pt(worst.1)));
            }
        }
        // repeated props use one mesh
        "instances" => {
            let list = names(t, "parts");
            let mesh_of = |n: &String| c.parts.get(n).map(|v| v.iter().filter_map(|&i| c.m.nodes[i].mesh).collect::<Vec<_>>());
            if let Some(n) = list.iter().find(|n| mesh_of(n) != list.first().and_then(mesh_of)) {
                r.fail(id, "a separate mesh", format!("the same mesh as {}", list[0]), format!("part {n}"));
            }
        }
        "draw_calls" => {
            let got: usize = c.m.order.iter().filter_map(|&n| c.m.nodes[n].mesh).map(|m| c.m.meshes[m].len()).sum();
            if got as f64 > num(t, "max") {
                r.fail(id, format!("{got} draw calls"), format!("at most {}", num(t, "max")), "mesh primitives in the scene");
            }
        }
        // a straight free strip on the sidewalk
        "lane" => {
            let Some(walk) = c.bb(s("walk")) else { return true };
            let (long, cross) = if walk.size().x >= walk.size().z { (0, 2) } else { (2, 0) };
            let allowed = names(t, "except");
            let mut taken: Vec<(f64, f64)> = Vec::new();
            for (n, m) in &c.rest_mesh {
                if n == s("walk") || allowed.contains(n) {
                    continue;
                }
                for i in 0..m.t.len() as u32 {
                    let mut b = Aabb::EMPTY;
                    m.tri(i).iter().for_each(|&p| b.add(p));
                    if b.max.y > walk.max.y + 0.02 && b.min.y < walk.max.y + 2.0 && b.max[long] > walk.min[long] && b.min[long] < walk.max[long] {
                        taken.push((b.min[cross], b.max[cross]));
                    }
                }
            }
            taken.sort_by(|a, b| a.0.total_cmp(&b.0));
            let (mut at, mut free) = (walk.min[cross], 0.0f64);
            for (lo, hi) in taken {
                free = free.max(lo.min(walk.max[cross]) - at);
                at = at.max(hi);
            }
            free = free.max(walk.max[cross] - at);
            if free < num(t, "width") - 1e-6 {
                r.fail(id, format!("widest free strip {free:.2} m"), format!("{} m", num(t, "width")), format!("part {}", s("walk")));
            }
        }
        // the bottom of each prop rests on one of the ground parts
        "grounded" => {
            let ground = names(t, "on");
            for n in names(t, "parts") {
                let Some(b) = c.bb(&n) else { continue };
                let o = DVec3::new(b.center().x, b.min.y + 0.5, b.center().z);
                let y = ground.iter().filter_map(|g| c.rest_mesh.get(g)).filter_map(|m| m.ray(o, DVec3::NEG_Y)).map(|h| o.y - h.0).fold(f64::NEG_INFINITY, f64::max);
                let y = if y.is_finite() { y } else { 0.0 };
                if (b.min.y - y).abs() > num(t, "tol_mm") / 1000.0 {
                    r.fail(id, format!("feet {:.1} mm from the ground", (b.min.y - y) * 1000.0), format!("within {} mm", num(t, "tol_mm")), format!("part {n}"));
                }
            }
        }
        // at least `min` nodes switch by scale in the clip
        "scale_switch" => {
            let got = clip.map_or(0, |k| k.channels.iter().filter(|ch| ch.path == crate::model::Path::Scale && ch.values.iter().any(|v| (0..3).any(|a| (v[a] - ch.values[0][a]).abs() > 0.5))).count());
            if (got as f64) < num(t, "min") {
                r.fail(id, format!("{got} nodes switching by scale"), format!("at least {}", num(t, "min")), format!("clip {}", s("clip")));
            }
        }
        // rays through a section of the part mostly pass
        "lattice" => {
            let m = mesh.unwrap();
            let b = m.bb();
            for (d, side) in [(DVec3::X, 2usize), (DVec3::Z, 0)] {
                let ax = if t.get("along").and_then(|v| v.as_str()) == Some("z") { if side == 0 { continue } else { (2usize, 1usize) } } else { (1usize, side) };
                const N: usize = 60;
                let pass = (0..N * N)
                    .into_par_iter()
                    .filter(|&k| {
                        let mut o = b.center();
                        o[ax.0] = b.min[ax.0] + b.size()[ax.0] * ((k / N) as f64 + 0.5) / N as f64;
                        o[ax.1] = b.min[ax.1] + b.size()[ax.1] * ((k % N) as f64 + 0.5) / N as f64;
                        m.ray(o - d * (b.size().length() + 1.0), d).is_none()
                    })
                    .count();
                let share = pass as f64 / (N * N) as f64;
                if share < num(t, "min") {
                    r.fail(id, format!("{:.0}% of rays pass", share * 100.0), format!("at least {:.0}%", num(t, "min") * 100.0), format!("part {one} seen along {}", if d.x > 0.0 { "x" } else { "z" }));
                }
            }
        }
        // b stays straight under a
        "under" => {
            let Some(k) = clip else { return true };
            for i in 0..=24 {
                let time = k.duration * i as f64 / 24.0;
                let w = c.m.pose(Some(k), time);
                let (a, b) = (c.mesh(s("a"), &w).bb().center(), c.mesh(s("b"), &w).bb().center());
                let off = ((a.x - b.x).powi(2) + (a.z - b.z).powi(2)).sqrt();
                if !(off <= num(t, "tol_mm") / 1000.0) {
                    r.fail(id, format!("{:.1} mm off vertical", off * 1000.0), format!("within {} mm", num(t, "tol_mm")), format!("{} under {}, clip {} at {time:.2} s", s("b"), s("a"), k.name));
                    break;
                }
            }
        }
        _ => return false,
    }
    true
}
