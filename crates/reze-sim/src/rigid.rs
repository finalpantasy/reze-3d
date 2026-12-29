//! Rigid parts falling onto the ground or into containers, with rapier.

use rapier3d::parry::query;
use rapier3d::prelude::*;

use crate::{Mesh, Pose as Key};

/// Gap rapier keeps around each part while falling.
const SKIN: f32 = 0.0003;
/// Part size, in meters, that rapier's own tolerances suit.
const USUAL: f32 = 0.25;

/// Middle part size as a share of the usual one: 1 from 25 cm up, 0.1 for 2.5 cm.
fn fineness(bodies: &[Body]) -> f32 {
    let mut sizes: Vec<f32> = bodies
        .iter()
        .map(|b| {
            let mut points = b.meshes.iter().flat_map(|m| m.v.iter().copied());
            let first = points.next().unwrap_or(Vector::ZERO);
            let (lo, hi) = points.fold((first, first), |(lo, hi), p| (lo.min(p), hi.max(p)));
            (hi - lo).max_element()
        })
        .collect();
    sizes.sort_by(f32::total_cmp);
    let unit = sizes.get(sizes.len() / 2).map_or(1.0, |s| s / USUAL);
    if unit.is_finite() { unit.clamp(0.01, 1.0) } else { 1.0 }
}

/// One falling part: one or more meshes that stay together.
pub struct Body {
    pub meshes: Vec<Mesh>,
}

pub struct Fall {
    /// Middle of each body at the start.
    pub centers: Vec<Vector>,
    /// For each body, its pose 30 times a second; the last one is where it rests.
    pub keys: Vec<Vec<Key>>,
    /// Time of the final pose, including a partial 30 Hz interval.
    pub end_s: f64,
}

fn hulls(b: &Body, center: Vector) -> Result<Vec<SharedShape>, String> {
    b.meshes
        .iter()
        .map(|m| {
            let local: Vec<Vector> = m.v.iter().map(|p| *p - center).collect();
            SharedShape::convex_hull(&local).ok_or_else(|| "a part is flat or empty and cannot fall".to_string())
        })
        .collect()
}

/// Drops `bodies` onto `still` shapes and the ground for up to `seconds`.
///
/// Rapier looks ahead 2 cm and allows overlaps of 5 mm, more than a marble is wide. So small parts fall
/// enlarged to a usual size, under gravity enlarged as much, which is the same motion; the result is shrunk back.
pub fn drop(bodies: &[Body], still: &[Mesh], seconds: f32) -> Result<Fall, String> {
    let unit = fineness(bodies);
    if unit == 1.0 {
        return drop_at(bodies, still, seconds, 1.0);
    }
    let larger = |m: &Mesh| Mesh { v: m.v.iter().map(|p| *p / unit).collect(), t: m.t.clone() };
    let bodies: Vec<Body> = bodies.iter().map(|b| Body { meshes: b.meshes.iter().map(larger).collect() }).collect();
    let still: Vec<Mesh> = still.iter().map(larger).collect();
    let mut fall = drop_at(&bodies, &still, seconds, unit)?;
    fall.centers.iter_mut().for_each(|c| *c *= unit);
    fall.keys.iter_mut().flatten().for_each(|k| k.at *= unit);
    Ok(fall)
}

/// `unit` is the real size of one simulated meter.
fn drop_at(bodies: &[Body], still: &[Mesh], seconds: f32, unit: f32) -> Result<Fall, String> {
    if bodies.len() > 2000 {
        return Err("drop: more than 2000 parts".into());
    }
    let mut world = PhysicsWorld::new();
    world.gravity = Vector::new(0.0, -9.81 / unit, 0.0);
    // small parts fall through their own size sooner, so they take shorter steps
    let pace = (1.0 / unit).sqrt();
    let fine = pace.ceil() as usize;
    world.integration_parameters.dt = 1.0 / (120 * fine) as f32;
    world.integration_parameters.num_solver_iterations = 8;
    let ground = ColliderBuilder::new(SharedShape::halfspace(Vector::Y)).friction(0.7);
    world.colliders.insert(ground);
    let mut fixed = Vec::new();
    for m in still {
        let m = m.welded();
        if m.t.is_empty() {
            continue;
        }
        let shape = SharedShape::trimesh_with_flags(m.v, m.t, TriMeshFlags::FIX_INTERNAL_EDGES)
            .map_err(|e| format!("a shape to land on is not usable: {e}"))?;
        world.colliders.insert(ColliderBuilder::new(shape.clone()).friction(0.7).contact_skin(SKIN));
        fixed.push(shape);
    }
    let mut centers = Vec::new();
    let mut shapes = Vec::new();
    let mut handles = Vec::new();
    for b in bodies {
        let all = Mesh { v: b.meshes.iter().flat_map(|m| m.v.iter().copied()).collect(), t: Vec::new() };
        let (lo, hi) = all.bounds();
        let center = (lo + hi) * 0.5;
        let parts = hulls(b, center)?;
        let body = world.bodies.insert(
            RigidBodyBuilder::dynamic().translation(center).ccd_enabled(true).linear_damping(0.05).angular_damping(0.2),
        );
        for s in &parts {
            let c = ColliderBuilder::new(s.clone()).friction(0.7).restitution(0.05).density(500.0).contact_skin(SKIN);
            world.colliders.insert_with_parent(c, body, &mut world.bodies);
        }
        centers.push(center);
        shapes.push(parts);
        handles.push(body);
    }
    let mut keys: Vec<Vec<Key>> = vec![Vec::new(); bodies.len()];
    let record = |world: &PhysicsWorld, keys: &mut Vec<Vec<Key>>| {
        for (k, h) in keys.iter_mut().zip(&handles) {
            let p = world.bodies[*h].position();
            k.push(Key { at: p.translation, turn: p.rotation });
        }
    };
    record(&world, &mut keys);
    let steps = (seconds.clamp(0.1, 30.0) * 120.0).round() as usize;
    let mut still_for = 0;
    let mut elapsed = 0;
    for step in 1..=steps {
        elapsed = step;
        for _ in 0..fine {
            world.step();
        }
        if step % 4 == 0 || step == steps {
            record(&world, &mut keys);
        }
        let quiet = handles.iter().all(|h| {
            let b = &world.bodies[*h];
            b.is_sleeping() || (b.linvel().length() < 0.01 * pace && b.angvel().length() < 0.05 * pace)
        });
        still_for = if quiet { still_for + 1 } else { 0 };
        if still_for > 60 && step % 4 == 0 {
            break;
        }
    }
    // push out whatever the solver left overlapping
    let mut poses: Vec<Key> = keys.iter().map(|k| k[k.len() - 1]).collect();
    separate(&mut poses, &shapes, &fixed);
    for (k, p) in keys.iter_mut().zip(&poses) {
        let last = k.len() - 1;
        let shift = p.at - k[last].at;
        for (i, key) in k.iter_mut().enumerate().skip(last.saturating_sub(15)) {
            key.at += shift * ((i + 15).saturating_sub(last) as f32 / 15.0).min(1.0);
        }
    }
    Ok(Fall { centers, keys, end_s: elapsed as f64 / 120.0 })
}

fn pose_of(k: &Key) -> Pose {
    Pose::from_parts(k.at, k.turn)
}

fn separate(poses: &mut [Key], shapes: &[Vec<SharedShape>], fixed: &[SharedShape]) {
    // from the bottom up: each part is pushed out of the ground and of the parts already done
    let mut order: Vec<usize> = (0..poses.len()).collect();
    order.sort_by(|&a, &b| poses[a].at.y.total_cmp(&poses[b].at.y));
    for (done, &i) in order.iter().enumerate() {
        for _ in 0..60 {
            let mut moved = false;
            for other in order[..done].iter().copied().map(Some).chain([None]) {
                let (list, place): (&[SharedShape], Pose) = match other {
                    Some(j) => (&shapes[j], pose_of(&poses[j])),
                    None => (fixed, Pose::IDENTITY),
                };
                for a in &shapes[i] {
                    for b in list {
                        let at = pose_of(&poses[i]);
                        let Ok(Some(c)) = query::contact(&at, &**a, &place, &**b, 0.0) else { continue };
                        if c.dist < -0.0002 {
                            poses[i].at += c.normal1 * (c.dist - 0.0001);
                            moved = true;
                        }
                    }
                }
            }
            let at = pose_of(&poses[i]);
            let low = shapes[i]
                .iter()
                .filter_map(|s| s.as_convex_polyhedron())
                .flat_map(|h| h.points().iter())
                .map(|p| (at * *p).y)
                .fold(f32::MAX, f32::min);
            if low < 0.0 {
                poses[i].at.y -= low - 0.0001;
                moved = true;
            }
            if !moved {
                break;
            }
        }
    }
}

/// Whether the convex shells of two meshes overlap or are within half a millimeter.
pub fn touching(a: &Mesh, b: &Mesh) -> bool {
    let (Some(x), Some(y)) = (SharedShape::convex_hull(&a.v), SharedShape::convex_hull(&b.v)) else {
        return false;
    };
    matches!(query::contact(&Pose::IDENTITY, &*x, &Pose::IDENTITY, &*y, 0.0005), Ok(Some(_)))
}
