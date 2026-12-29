//! Limits, pulled-apart joints, rams out of travel and loops that jump.

use std::f64::consts::{PI, TAU};

use glam::{DQuat, DVec3};

use crate::load::{after, put, undo, turned, Clip, LinkNote, Model, PartNote};
use crate::report::Finding;
use crate::solid::Solid;

/// Joints may be off by this much, in meters and radians.
const PULL: f64 = 5e-4;
const LEAN: f64 = 2e-3;

/// The joint's number at a moment: an angle or a distance from the pose as drawn.
pub fn value(model: &Model, clip: &Clip, m: usize, t: f64) -> Option<(f64, f64, bool)> {
    let note = model.movers[m].note.as_ref()?;
    let axis = DVec3::from(note.axis?);
    let tr = clip.travel[m].as_ref()?;
    Some(if note.kind == "slide" {
        (tr.shift_at(t).dot(axis), tr.shift.top_rate(t, t + 1e-3), true)
    } else {
        (unwrapped_angle(tr, axis, t), tr.turn.top_rate(t, t + 1e-3), false)
    })
}
fn angle(q: DQuat, axis: DVec3) -> f64 {
    let a = 2.0 * q.xyz().dot(axis).atan2(q.w);
    a - TAU * ((a + PI) / TAU).floor()
}
fn unwrapped_angle(tr: &crate::load::Travel, axis: DVec3, t: f64) -> f64 {
    if tr.turn.t.is_empty() {
        return angle(tr.turn_at(t), axis);
    }
    let mut sum = 0.0;
    let mut last = 0.0;
    let mut seen = 0usize;
    for (&kt, &q) in tr.turn.t.iter().zip(&tr.turn.v) {
        if kt > t && seen > 0 {
            break;
        }
        let v = angle(q, axis);
        let d = v - last;
        sum += d - TAU * (d / TAU).round();
        last = v;
        seen += 1;
        if kt >= t {
            return sum;
        }
    }
    let v = angle(tr.turn_at(t), axis);
    let d = v - last;
    sum + (d - TAU * (d / TAU).round())
}
pub fn show(v: f64, slide: bool) -> String {
    if slide {
        format!("{:.1} mm", v * 1e3)
    } else {
        format!("{:.1} deg", v.to_degrees())
    }
}

struct Worst {
    first: Option<f64>,
    t: f64,
    by: f64,
    at: DVec3,
}
impl Worst {
    fn new() -> Worst {
        Worst { first: None, t: 0.0, by: 0.0, at: DVec3::ZERO }
    }
    fn add(&mut self, t: f64, by: f64, slack: f64, at: DVec3) {
        if by > slack {
            self.first.get_or_insert(t);
            if by > self.by {
                (self.t, self.by, self.at) = (t, by, at);
            }
        }
    }
}

pub fn check(model: &Model, solids: &[Solid], clip: &Clip, out: &mut Vec<Finding>) {
    for (m, mover) in model.movers.iter().enumerate() {
        if let (Some(note), Some(tr)) = (&mover.note, &clip.travel[m]) {
            one_joint(model, clip, m, note, tr, out);
        }
    }
    let every = moments(model, clip);
    let still = |m: Option<usize>| model.chain(m).iter().all(|&m| clip.travel[m].is_none());
    for p in &model.notes.pins {
        let (a, b) = (model.mover_of(&p.a), model.mover_of(&p.b));
        if still(a) && still(b) {
            continue;
        }
        let at = DVec3::from(p.at);
        let mut w = Worst::new();
        for &t in &every {
            let (x, y) = (put(model.pose(clip, a, t), at), put(model.pose(clip, b, t), at));
            w.add(t, x.distance(y), PULL, x);
        }
        if let Some(first) = w.first {
            out.push(pulled(&p.a, &p.b, clip, first, &w, "the shared pin comes apart", format!("write 'pin {} {} at (..)' in the script so both are solved together", p.a, p.b)));
        }
    }
    for r in &model.notes.rams {
        let (Some(a), Some(b)) = (model.mover_of(&r.a), model.mover_of(&r.b)) else { continue };
        if still(Some(a)) && still(Some(b)) {
            continue;
        }
        let (pa, pb) = (model.movers[a].pivot, model.movers[b].pivot);
        let (mut bent, mut long, mut short) = (Worst::new(), Worst::new(), Worst::new());
        for &t in &every {
            let (ga, gb) = (model.pose(clip, Some(a), t), model.pose(clip, Some(b), t));
            let (x, y) = (put(ga, pa), put(gb, pb));
            let d = y - x;
            for g in [ga, gb] {
                let aim = g.0 * (pb - pa).normalize_or_zero();
                bent.add(t, (d - aim * d.dot(aim)).length().max(if d.dot(aim) < 0.0 { d.length() } else { 0.0 }), PULL * 2.0, y);
            }
            long.add(t, d.length() - r.max.unwrap_or(f64::MAX), 1e-4, y);
            short.add(t, r.min.unwrap_or(0.0) - d.length(), 1e-4, y);
        }
        if let Some(first) = bent.first {
            out.push(pulled(&r.a, &r.b, clip, first, &bent, "the rod and the barrel are out of line", format!("let 'ram {} {}' turn both parts", r.a, r.b)));
        }
        for (w, word, fix) in [(&long, "longer", "use a longer ram, move a pin, or move less"), (&short, "shorter", "use a shorter ram, move a pin, or move less")] {
            if let Some(first) = w.first {
                out.push(Finding {
                    kind: "limit",
                    a: r.a.clone(),
                    b: Some(r.b.clone()),
                    clip: Some(clip.name.clone()),
                    time: Some(first),
                    worst: Some(w.t),
                    depth_mm: w.by * 1e3,
                    at: w.at,
                    what: format!("ram {} / {} gets {:.1} mm {word} than it can", r.a, r.b, w.by * 1e3),
                    fix: fix.into(),
                    ..Finding::default()
                });
            }
        }
    }
    if clip.repeats && clip.length > 0.0 {
        let mut w = (0.0, 0.0, String::new(), DVec3::ZERO);
        for (m, mover) in model.movers.iter().enumerate() {
            let Some(tr) = &clip.travel[m] else { continue };
            if takes_over(model, clip, m) || looks_same(model, solids, clip, m) {
                continue;
            }
            let (o, q) = (tr.shift_at(0.0).distance(tr.shift_at(clip.length)), turned(tr.turn_at(0.0), tr.turn_at(clip.length)));
            if (o > PULL || q > LEAN) && (o > w.0 || q > w.1) {
                w = (o, q, mover.name.clone(), mover.pivot);
            }
        }
        if !w.2.is_empty() {
            out.push(Finding {
                kind: "loop",
                a: w.2.clone(),
                clip: Some(clip.name.clone()),
                time: Some(clip.length),
                depth_mm: w.0 * 1e3,
                at: w.3,
                what: format!("clip {} loops, but {} jumps by {:.1} deg and {:.1} mm when it starts again", clip.name, w.2, w.1.to_degrees(), w.0 * 1e3),
                fix: "end every track on the value it starts with, or on whole turns for a spin".into(),
                ..Finding::default()
            });
        }
    }
}

/// Whether link `m` ends the loop exactly where another link of its track began.
fn takes_over(model: &Model, clip: &Clip, m: usize) -> bool {
    let name = &model.movers[m].name;
    let Some((track, me)) = model.notes.tracks.iter().find_map(|t| Some((t, t.links.iter().find(|l| l.name == *name)?))) else {
        return false;
    };
    let place = |m: usize, l: &LinkNote, t: f64| {
        let tr = clip.travel[m].as_ref();
        let (q, o) = tr.map_or((DQuat::IDENTITY, DVec3::ZERO), |tr| (tr.turn_at(t), tr.shift_at(t)));
        (q * DQuat::from_array(l.turn), model.movers[m].pivot + o)
    };
    let end = place(m, me, clip.length);
    track.links.iter().any(|l| {
        model.mover_of(&l.name).is_some_and(|k| {
            let start = place(k, l, 0.0);
            start.1.distance(end.1) <= PULL && turned(start.0, end.0) <= LEAN
        })
    })
}

/// A drum or a toothed wheel that ends the loop turned onto itself does not show a jump.
fn looks_same(model: &Model, solids: &[Solid], clip: &Clip, m: usize) -> bool {
    let (Some(tr), s, p) = (&clip.travel[m], &solids[m + 1], model.movers[m].pivot) else { return false };
    if s.is_empty() || model.movers.iter().any(|k| k.parent == Some(m)) {
        return false;
    }
    let pose = |t: f64| {
        let q = tr.turn_at(t);
        (q, p + tr.shift_at(t) - q * p)
    };
    let jump = after(undo(pose(0.0)), pose(clip.length));
    let reach = s.points.iter().map(|x| x.distance(p)).fold(0.0, f64::max);
    let slack = (reach * 0.01).max(PULL);
    s.points.iter().all(|x| s.distance(put(jump, *x), slack, |_| false) < slack)
}

fn pulled(a: &str, b: &str, clip: &Clip, first: f64, w: &Worst, what: &str, fix: String) -> Finding {
    Finding {
        kind: "joint",
        a: a.into(),
        b: Some(b.into()),
        clip: Some(clip.name.clone()),
        time: Some(first),
        worst: Some(w.t),
        depth_mm: w.by * 1e3,
        at: w.at,
        what: format!("{a} and {b}: {what}, up to {:.1} mm", w.by * 1e3),
        fix,
        ..Finding::default()
    }
}

fn one_joint(model: &Model, clip: &Clip, m: usize, note: &PartNote, tr: &crate::load::Travel, out: &mut Vec<Finding>) {
    if matches!(note.kind.as_str(), "track" | "link" | "ride") {
        return;
    }
    let name = &note.name;
    let on = note.parent.clone();
    let place = |t: f64| put(model.pose(clip, model.movers[m].parent, t), model.movers[m].pivot);
    let axis = note.axis.map(DVec3::from);
    let (mut away, mut lean) = (Worst::new(), Worst::new());
    for (t, o) in tr.shift.t.iter().zip(&tr.shift.v) {
        let off = match (note.kind.as_str(), axis) {
            ("slide", Some(a)) => (*o - a * o.dot(a)).length(),
            _ => o.length(),
        };
        away.add(*t, off, PULL, place(*t));
    }
    for (t, q) in tr.turn.t.iter().zip(&tr.turn.v) {
        let off = match (note.kind.as_str(), axis) {
            ("hinge" | "spin", Some(a)) => (*q * a).angle_between(a),
            ("ball", _) => 0.0,
            _ => turned(*q, DQuat::IDENTITY),
        };
        lean.add(*t, off, LEAN, place(*t));
    }
    let mut say = |w: &Worst, what: String, fix: String, mm: f64| {
        if let Some(first) = w.first {
            out.push(Finding {
                kind: "joint",
                a: name.clone(),
                b: on.clone(),
                clip: Some(clip.name.clone()),
                time: Some(first),
                worst: Some(w.t),
                depth_mm: mm,
                at: w.at,
                what,
                fix,
                ..Finding::default()
            });
        }
    };
    let kind = &note.kind;
    let (mm, deg) = (away.by * 1e3, lean.by.to_degrees());
    say(&away, format!("{name} leaves its {kind} by {mm:.1} mm"), "only move it along or about its joint, or change the joint on its part line".into(), mm);
    say(&lean, format!("{name} turns {deg:.1} deg in a way its {kind} does not allow"), "only turn it about its joint's axis, or change the joint on its part line".into(), 0.0);

    // limits, following turns past a full circle
    let slide = kind == "slide";
    let steps: Vec<(f64, f64)> = match (kind.as_str(), axis) {
        ("slide", Some(a)) => tr.shift.t.iter().zip(&tr.shift.v).map(|(t, o)| (*t, o.dot(a))).collect(),
        ("hinge", Some(a)) => {
            let mut sum = 0.0;
            let mut last = 0.0;
            tr.turn
                .t
                .iter()
                .zip(&tr.turn.v)
                .map(|(t, q)| {
                    let v = angle(*q, a);
                    let d: f64 = v - last;
                    sum += d - TAU * (d / TAU).round();
                    last = v;
                    (*t, sum)
                })
                .collect()
        }
        ("ball", _) => tr.turn.t.iter().zip(&tr.turn.v).map(|(t, q)| (*t, turned(*q, DQuat::IDENTITY))).collect(),
        _ => return,
    };
    let slack = if slide { 1e-4 } else { 1e-3 };
    for (limit, sign) in [(note.max, 1.0), (note.min, -1.0)] {
        let Some(limit) = limit else { continue };
        let mut w = Worst::new();
        let mut before: Option<(f64, f64)> = None;
        for &(t, v) in &steps {
            let over = (v - limit) * sign;
            // the limit is passed between two keys, so say when
            let start = match before {
                Some((t0, o)) if o <= 0.0 && over > slack => t0 + (t - t0) * (-o / (over - o)),
                _ => t,
            };
            w.add(start, over, slack, place(t));
            if w.by == over {
                w.t = t;
            }
            before = Some((t, over));
        }
        if let Some(first) = w.first {
            let to = limit + w.by * sign;
            out.push(Finding {
                kind: "limit",
                a: name.clone(),
                b: on.clone(),
                clip: Some(clip.name.clone()),
                time: Some(first),
                worst: Some(w.t),
                depth_mm: if slide { w.by * 1e3 } else { 0.0 },
                over_deg: if slide { 0.0 } else { w.by.to_degrees() },
                at: w.at,
                what: format!("{name} goes to {}, past its limit of {}", show(to, slide), show(limit, slide)),
                fix: format!("keep {name} at {} or widen the limit on its part line", show(limit, slide)),
                ..Finding::default()
            });
        }
    }
}

/// Every key of the clip and the points halfway.
pub fn moments(model: &Model, clip: &Clip) -> Vec<f64> {
    let mut t: Vec<f64> = vec![0.0, clip.length];
    for m in 0..model.movers.len() {
        if let Some(tr) = &clip.travel[m] {
            t.extend(tr.shift.t.iter().chain(&tr.turn.t));
        }
    }
    t.sort_by(f64::total_cmp);
    t.dedup_by(|a, b| *a - *b < 1e-6);
    let mids: Vec<f64> = t.windows(2).map(|w| (w[0] + w[1]) / 2.0).collect();
    t.extend(mids);
    t.sort_by(f64::total_cmp);
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load::{Clip, Course, Model, Mover, Notes, PartNote, Travel};

    #[test]
    fn value_keeps_unwrapped_negative_angle_past_180_deg() {
        let axis = DVec3::Y;
        let q0 = DQuat::from_axis_angle(axis, 0.0);
        let q1 = DQuat::from_axis_angle(axis, (-120.0f64).to_radians());
        let q2 = DQuat::from_axis_angle(axis, (-250.0f64).to_radians());
        let tr = Travel {
            turn: Course {
                t: vec![0.0, 0.5, 1.0],
                v: vec![q0, q1, q2],
                step: false,
                rate: vec![1.0, 1.0],
            },
            ..Travel::default()
        };
        let model = Model {
            notes: Notes::default(),
            flaws: Vec::new(),
            shown: Vec::new(),
            part_names: Vec::new(),
            movers: vec![Mover {
                node: 0,
                parent: None,
                name: "door".into(),
                pivot: DVec3::ZERO,
                note: Some(PartNote {
                    name: "door".into(),
                    parent: None,
                    kind: "hinge".into(),
                    at: [0.0; 3],
                    axis: Some([0.0, 1.0, 0.0]),
                    led: false,
                    min: None,
                    max: None,
                }),
            }],
            soups: Vec::new(),
            clips: Vec::new(),
            skipped: Vec::new(),
            skins: Vec::new(),
        };
        let clip = Clip {
            name: "open".into(),
            length: 1.0,
            repeats: false,
            travel: vec![Some(tr)],
            jumps: Vec::new(),
        };

        // At t = 0.5 + 0.5 * (128.3 / 130.0), the door is at -248.3 deg (raw angle() wraps to +111.7 deg).
        let t = 0.5 + 0.5 * (128.3 / 130.0);
        let raw_deg = angle(clip.travel[0].as_ref().unwrap().turn_at(t), axis).to_degrees();
        assert!((raw_deg - 111.7).abs() < 0.2, "sanity check: raw angle wraps to +111.7 deg, got {raw_deg:.1}");
        let (v, _, slide) = value(&model, &clip, 0, t).expect("hinge value");
        assert!(!slide);
        assert!(
            (v.to_degrees() - (-248.3)).abs() < 0.2,
            "expected -248.3 deg, got {:.1} deg ({})",
            v.to_degrees(),
            show(v, slide)
        );
        assert_eq!(show(v, slide), "-248.3 deg");
    }
}
