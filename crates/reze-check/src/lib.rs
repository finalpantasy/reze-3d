//! Finds what is wrong with a moving model: parts that pass through each other, things that hang
//! in the air, joints that come apart and limits that are passed, in the rest pose and through
//! every clip. Works on any .glb; one made from a script also carries its joints (see [`attach`]).

mod held;
mod hit;
mod holes;
mod joints;
mod load;
mod loose;
pub mod making;
mod overlap;
mod pieces;
mod report;
mod shading;
mod skin;
mod solid;
mod sweep;
mod tube_fold;

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use glam::DVec3;
use rayon::prelude::*;

use hit::{Allowed, Hit, Moving, Pair, Scan};
use load::{put, Clip, Model, STILL};
pub use holes::{holes, Holes};
pub use load::{attach, attach_json, check_inputs};
pub use pieces::pieces;
pub use report::{Depth, Finding, Report};
pub use solid::closest;
use solid::{Solid, View};

pub struct Options {
    /// Overlap up to this deep is ignored, in meters.
    pub tol: f64,
    /// Parts this close count as attached, in meters.
    pub gap: f64,
    /// The same for a fixed `part X on Y`, which nothing keeps a running clearance for.
    pub fixed_gap: f64,
    /// List every loose piece, not only the first dozen.
    pub all: bool,
}
impl Default for Options {
    fn default() -> Self {
        Options { tol: 5e-4, gap: 2e-3, fixed_gap: 5e-4, all: false }
    }
}

enum Rule {
    Free,
    Near(Vec<Allowed>),
    Any,
}

pub fn check(glb: &[u8], o: &Options) -> Result<Report, String> {
    check_counted(glb, o).map(|(report, _)| report)
}

/// Return the same bounded report and the number of findings its rows
/// represent. A single summary row can stand for many loose or fixed pieces.
pub fn check_counted(glb: &[u8], o: &Options) -> Result<(Report, usize), String> {
    let start = std::time::Instant::now();
    // stored numbers are rounded: a part drawn exactly this far away still counts as attached
    let o = &Options { tol: o.tol, gap: o.gap + 5e-5, fixed_gap: o.fixed_gap + 5e-5, all: o.all };
    let (mut model, root, bin) = load::with_shading(glb)?;
    let loaded = start.elapsed();
    // Only overlap::check and allowed_overlaps need to split triangles again
    // in source order. Without part or contact notes, transfer all groups.
    let owned = (model.notes.parts.is_empty() && model.notes.touch.is_empty())
        .then(|| std::mem::take(&mut model.soups));
    // On one worker, free the header before building the acceleration structures.
    let (shading, solids): (_, Vec<Solid>) = rayon::join(
        || shading::check(root, bin, &model),
        || match owned {
            Some(soups) => soups.into_par_iter().map(Solid::new).collect(),
            None => model.soups.par_iter().map(Solid::new).collect(),
        },
    );
    let trees = start.elapsed();
    let mut report = Report {
        triangles: solids.iter().map(|s| s.tris.len()).sum::<usize>() + model.skins.iter().map(|s| s.tris.len()).sum::<usize>(),
        // bones only carry the skin
        moving_parts: model.movers.iter().zip(&solids[1..]).filter(|(m, s)| m.note.is_some() || !s.is_empty()).count(),
        bones: model.skins.iter().map(|s| s.bones.len()).sum(),
        clips: model.clips.len(),
        skipped: model.skipped.clone(),
        ..Report::default()
    };
    let n = solids.len();
    let mover = |g: usize| g.checked_sub(1);
    let group = |part: &str| model.mover_of(part).map_or(0, |m| m + 1);

    // which pairs may touch, and where
    let mut rules: Vec<(usize, usize, Rule)> = Vec::new();
    for a in 0..n {
        for b in a + 1..n {
            if solids[a].is_empty() || solids[b].is_empty() {
                continue;
            }
            let mut near = Vec::new();
            let mut any = false;
            for t in &model.notes.touch {
                let (x, y) = (group(&t.a), group(&t.b));
                if (x, y) != (a, b) && (x, y) != (b, a) {
                    continue;
                }
                match (t.near, t.within) {
                    (Some(p), Some(w)) => near.push(Allowed {
                        on_b: group(t.on.as_deref().unwrap_or(&t.a)) == b,
                        near: p.into(),
                        axis: t.axis.map(DVec3::from),
                        within: w,
                    }),
                    _ => any = true,
                }
            }
            rules.push((a, b, if any { Rule::Any } else if near.is_empty() { Rule::Free } else { Rule::Near(near) }));
        }
    }
    let link_of = |n: &str| model.notes.tracks.iter().find(|t| t.links.iter().any(|l| l.name == n));
    for t in &model.notes.touch {
        let same = link_of(&t.a).filter(|x| link_of(&t.b).is_some_and(|y| x.name == y.name));
        let how = t.within.map_or(String::new(), |w| format!(" within {} mm", report::mm(w * 1e3, 0)));
        let line = same.map_or_else(|| format!("{} / {}{how}", t.a, t.b), |t| format!("links of {}, each with the next{how}", t.name));
        if !report.allowed.contains(&line) {
            report.allowed.push(line);
        }
    }
    report.pairs = rules.len();
    let mut pairs: Vec<(usize, usize, Pair)> = Vec::new();
    for &(a, b, ref r) in &rules {
        let allowed: &[Allowed] = match r {
            Rule::Any => continue,
            Rule::Free => &[],
            Rule::Near(v) => v,
        };
        pairs.push((a, b, Pair { a: &solids[a], b: &solids[b], allowed, tol: o.tol }));
    }

    let (rest, ((islands, joined), floating, cuts)) = rayon::join(
        || {
            pairs
                .par_iter()
                .map(|(_, _, p)| {
                    if View::new(STILL).apart(&p.a.nodes[0], &p.b.nodes[0], 0.0) {
                        return None;
                    }
                    p.overlap(STILL, 0.0).or_else(|| p.swallowed())
                })
                .collect::<Vec<Option<Hit>>>()
        },
        || {
            // a skin holds what sits on it, but is not judged itself
            let (mut found, joined) = loose::islands_of(&solids.iter().collect::<Vec<_>>(), o.gap);
            let bodies: Vec<Solid> = skin::at_rest(&model).into_par_iter().map(Solid::new).collect();
            if !bodies.is_empty() && !found.is_empty() {
                let all: Vec<&Solid> = solids.iter().chain(&bodies).collect();
                let still_alone = loose::islands(&all, o.gap);
                found.retain(|i| still_alone.iter().any(|k| k.groups == i.groups && k.lo == i.lo && k.hi == i.hi));
            }
            let parts = if model.notes.parts.is_empty() { Vec::new() } else { held::parts(&solids) };
            ((found, joined), held::check(&model, &solids, &parts, &bodies, o), overlap::check(&model, &parts, o))
        },
    );
    report.depths = allowed_overlaps(&model, o);
    model.soups.clear();
    let who = |g: usize, p: DVec3| part_near(&model, &solids[g], g, p);
    report.depths.extend(cuts.depths);
    let mut extra = floating.extra;
    report.findings.extend(floating.findings);
    report.findings.extend(cuts.findings);
    report.findings.extend(mesh_flaws(&model));
    report.findings.extend(shading);
    report.findings.extend(tube_fold::check(&solids, &model.part_names));
    for ((a, b, p), h) in pairs.iter().zip(&rest) {
        let Some(h) = h else { continue };
        let (x, y) = (who(*a, h.at), who(*b, h.at));
        report.findings.push(Finding {
            kind: "crossing",
            what: format!("{x} and {y} pass through each other, at least {} mm deep", report::mm(h.depth * 1e3, 1)),
            fix: rest_fix(&model, *a, *b, &x, &y, p, h),
            a: x,
            b: Some(y),
            depth_mm: h.depth * 1e3,
            at: h.at,
            ..Finding::default()
        });
    }

    let jobs: Vec<(usize, usize)> = (0..model.clips.len()).flat_map(|c| (0..pairs.len()).map(move |p| (c, p))).collect();
    let crossings: Vec<[Option<Finding>; 2]> = jobs
        .par_iter()
        .map(|&(c, k)| {
            let (a, b, p) = &pairs[k];
            let clip = &model.clips[c];
            let moving = Moving::new(&model, clip, mover(*a), mover(*b));
            if moving.path.is_empty() {
                return [None, None];
            }
            let (hit, unproven) = through_clip(clip, &moving, p);
            let (unresolved, show_crossing) = moving_report_choice(hit, unproven, rest[k]);
            let sized = moving.resized.first().map(|&m| model.movers[m].name.as_str());
            let unknown = unresolved.map(|t| {
                let mut f = moving_unknown_finding(
                &clip.name, group_name(&model, *a, p.a), group_name(&model, *b, p.b), t, hit.is_some());
                if let Some(part) = sized {
                    // a proof at the wrong size would prove nothing, so its end is no error either
                    f.warning = true;
                    f.what = format!("{} and {} are not proven clear: {part} changes size, which was not followed, and the proof ran out even at the size it has at rest", f.a, f.b.as_deref(
            ).unwrap_or_default());
                }
                f.what += &posed_words(moving.posed.get().map_or(&[], Vec::as_slice));
                f
            });
            let Some((first, worst)) = hit.filter(|_| show_crossing) else {
                return [unknown, None];
            };
            let on_b = put(load::undo(moving.b_in_a(worst.t)), worst.at);
            let (x, y) = (who(*a, worst.at), who(*b, on_b));
            let (what, fix) = match sized {
                Some(part) => (format!("{x} and {y} pass through each other, at least {:.1} mm deep, with {part} at the size it has at rest", worst.depth * 1e3),
                    clip_fix(&model, clip, &moving, &first, &worst)),
                None => moving_crossing_words(&x, &y, worst.depth, unresolved.is_some(),
                    || clip_fix(&model, clip, &moving, &first, &worst)),
            };
            let f = Finding { kind: "crossing", a: x, b: Some(y), clip: Some(clip.name.clone()),
                time: Some(first.t), time_is_witness: unresolved.is_some() || sized.is_some(), worst: Some(worst.t), depth_mm: worst.depth * 1e3,
                at: put(moving.world_of_a(worst.t), worst.at), what, fix, ..Finding::default() };
            [unknown, Some(f)]
        })
        .collect();
    // a pair that is told about needs no word on its size as well
    let fine: Vec<bool> = jobs.iter().zip(&crossings).map(|(&(_, k), f)| rest[k].is_none() && f.iter().all(Option::is_none)).collect();
    report.findings.extend(crossings.into_iter().flatten().flatten());
    for (c, clip) in model.clips.iter().enumerate() {
        report.findings.extend(resized_warnings(&model, clip, &pairs, &fine[c * pairs.len()..]));
        joints::check(&model, &solids, clip, &mut report.findings);
    }
    contact_kept(&model, &solids, o, &mut report.findings);
    skin::check(&model, &solids, o, &mut report.findings, &mut report.skipped);
    for t in model.notes.tracks.iter().filter(|t| t.slack > 1e-3) {
        report.findings.push(Finding {
            kind: "joint",
            warning: true,
            a: t.name.clone(),
            depth_mm: t.slack * 1e3,
            at: model.mover_of(&t.name).map_or(DVec3::ZERO, |m| model.movers[m].pivot),
            what: format!("the pins of a link of {} come {:.1} mm closer together on the tightest wheel than on a straight run", t.name, t.slack * 1e3),
            fix: "use more, shorter links or a bigger wheel".into(),
            ..Finding::default()
        });
    }

    // whole parts that hang in the air fail; loose bits inside a part are only pointed out
    let alone: Vec<usize> = (1..n)
        .filter(|&g| {
            let pieces: usize = islands.iter().filter(|i| i.groups == [g]).map(|i| i.pieces).sum();
            !solids[g].is_empty() && pieces == solids[g].first.len()
        })
        .collect();
    for &g in &alone {
        let i = islands.iter().find(|i| i.groups == [g]).expect("alone");
        let name = group_name(&model, g, &solids[g]);
        report.findings.push(Finding {
            kind: "floating",
            what: format!("{name} touches nothing, the nearest surface is {} mm away", report::mm(i.gap * 1e3, 1)),
            fix: format!("move {name} to within {} mm of what holds it, or add the pin or bracket that does", report::mm(o.gap * 1e3, 0)),
            a: name,
            depth_mm: i.gap * 1e3,
            at: (i.lo + i.hi) / 2.0,
            ..Finding::default()
        });
    }
    // what a floating part is made of was told above
    let told = |i: &loose::Island| floating.boxes.iter().any(|b| b.0.distance(i.lo) < 1e-9 && b.1.distance(i.hi) < 1e-9);
    let bits: Vec<_> = islands.iter().filter(|i| !(i.groups.len() == 1 && alone.contains(&i.groups[0])) && !told(i)).collect();
    for (k, i) in bits.iter().enumerate() {
        let name = model.part_names.get(solids[i.group].part[i.tri] as usize).cloned().unwrap_or_default();
        let size = (i.hi - i.lo) * 1e3;
        if k == 12 && !o.all {
            extra += bits.len() - k - 1;
            report.findings.push(Finding {
                kind: "loose",
                warning: true,
                a: name,
                at: (i.lo + i.hi) / 2.0,
                what: format!("{} more loose pieces", bits.len() - k),
                fix: "fix the ones above first; reze check FILE --json lists every one".into(),
                ..Finding::default()
            });
            break;
        }
        let nearest = if i.gap.is_nan() {
            "not measured how far off".into()
        } else {
            format!("{} mm from the nearest surface (measured at {})", report::mm(i.gap * 1e3, 1), report::coordinates(i.near))
        };
        report.findings.push(Finding {
            kind: "loose",
            warning: true,
            what: format!("a {} mm piece of {name} touches nothing, {nearest}", report::dimensions(size, 0)),
            fix: "move it until it touches, or make what holds it longer".into(),
            a: name,
            depth_mm: i.gap * 1e3,
            at: (i.lo + i.hi) / 2.0,
            ..Finding::default()
        });
    }
    let unmeasured = almost(&model, &solids, &joined, o, &mut report.findings, &mut extra);
    if unmeasured > 0 {
        report.skipped.push(format!("{unmeasured} more pieces that stop short of what holds them were not measured"));
    }
    report.findings.sort_by_key(|f| (f.warning, f.clip.is_some()));
    if std::env::var_os("REZE_CHECK_TIMES").is_some() {
        eprintln!("load {:?}, trees {:?}", loaded, trees);
    }
    report.ms = start.elapsed().as_secs_f64() * 1e3;
    let total = report.findings.len() + extra;
    Ok((report, total))
}

/// Pieces that stop just short of what holds them. `--gap` is the room something that moves needs;
/// inside a part and between fixed parts nothing moves, so there it is a slip that shows as a line of light.
fn almost(model: &Model, solids: &[Solid], joined: &loose::Joined, o: &Options, out: &mut Vec<Finding>, extra: &mut usize) -> usize {
    let reach = loose::Reach { gap: o.gap, own: o.fixed_gap.min(o.gap) };
    if reach.own >= reach.gap {
        return 0;
    }
    let (mut near, unmeasured) = loose::hanging(&solids.iter().collect::<Vec<_>>(), reach, joined);
    let name = |p: u32| model.part_names.get(p as usize).map_or("", |n| n.as_str());
    // `touch A B` lets a piece of A stay off B, and nothing else; with a place, only there
    near.retain(|i| {
        let pair = |t: &&load::TouchNote| i.parts.iter().any(|&p| (t.a == name(p) && t.b == name(i.to)) || (t.b == name(p) && t.a == name(i.to)));
        !model.notes.touch.iter().filter(pair).any(|t| {
            let within = t.within.unwrap_or(o.gap);
            // without a place the script writes where the part itself stands
            let placed = t.near.filter(|p| !model.notes.parts.iter().any(|n| n.name == t.a && n.at == *p));
            match placed {
                Some(p) => Allowed { on_b: false, near: p.into(), axis: t.axis.map(DVec3::from), within }.off(i.near) <= within,
                None => i.gap <= within + 5e-5,
            }
        })
    });
    let told: std::collections::HashSet<u32> = near.iter().map(|i| i.id).collect();
    const SHOWN: usize = 6;
    for (k, i) in near.iter().enumerate() {
        let a = name(i.parts[0]).to_string();
        if k == SHOWN && !o.all {
            *extra += near.len() - k - 1;
            out.push(Finding {
                kind: "gap",
                warning: true,
                a,
                at: (i.lo + i.hi) / 2.0,
                what: format!("{} more pieces stop just short of what holds them", near.len() - k),
                fix: "fix the ones above first; reze check FILE --json lists every one".into(),
                ..Finding::default()
            });
            break;
        }
        let size = report::dimensions((i.hi - i.lo) * 1e3, 1);
        let with: Vec<&str> = i.parts[1..].iter().take(3).map(|&p| name(p)).collect();
        let with = if with.is_empty() { String::new() } else { format!(" with {}", with.join(", ")) };
        out.push(Finding {
            kind: "gap",
            warning: true,
            what: format!("a {size} mm piece of {a}{with} hangs {} mm off {}", report::mm(i.gap * 1e3, 2), if i.parts == [i.to] { "the rest of it" } else { name(i.to) }),
            fix: if told.contains(&i.off) {
                "it hangs off another piece that hangs: close that gap first, then check again".into()
            } else {
                let [x, y, z] = i.push.to_array().map(|m| report::mm(m * 1e3, 2));
                format!("move {} by ({x}mm, {y}mm, {z}mm), a little more to sink it in", if with.is_empty() { "it" } else { "all of these together" })
            },
            a,
            depth_mm: i.gap * 1e3,
            at: i.near,
            ..Finding::default()
        });
    }
    unmeasured
}

/// What `within` lets through: for every two parts it lets overlap, the deepest overlap, at rest
/// and at nine moments of every clip.
fn allowed_overlaps(model: &Model, o: &Options) -> Vec<Depth> {
    let group = |part: &str| model.mover_of(part).map_or(0, |m| m + 1);
    // the pairs of groups that have a `within`, with all of its allowed places
    let mut zones: std::collections::BTreeMap<(usize, usize), Vec<Allowed>> = Default::default();
    for t in &model.notes.touch {
        let (Some(p), Some(w)) = (t.near, t.within) else { continue };
        let (x, y) = (group(&t.a), group(&t.b));
        let (a, b) = (x.min(y), x.max(y));
        if a == b {
            continue;
        }
        let on_b = group(t.on.as_deref().unwrap_or(&t.a)) == b;
        zones.entry((a, b)).or_default().push(Allowed { on_b, near: p.into(), axis: t.axis.map(DVec3::from), within: w });
    }
    if zones.is_empty() {
        return Vec::new();
    }
    // one solid for every part of the groups concerned, since one group can hold many
    let mut used: Vec<usize> = zones.keys().flat_map(|k| [k.0, k.1]).collect();
    used.sort_unstable();
    used.dedup();
    let split: std::collections::HashMap<usize, Vec<(u32, Solid, DVec3, DVec3)>> = used
        .par_iter()
        .map(|&g| {
            let mut soups: std::collections::BTreeMap<u32, load::Soup> = Default::default();
            for (t, &p) in model.soups[g].tris.iter().zip(&model.soups[g].part) {
                let s = soups.entry(p).or_default();
                s.tris.push(*t);
                s.part.push(p);
            }
            let parts = soups.into_iter().map(|(p, s)| {
                let solid = Solid::new(s);
                let (lo, hi) = (solid.nodes[0].mid - solid.nodes[0].half, solid.nodes[0].mid + solid.nodes[0].half);
                (p, solid, lo, hi)
            });
            (g, parts.collect())
        })
        .collect();
    let jobs: Vec<_> = zones
        .iter()
        .flat_map(|(&(a, b), allowed)| {
            let other = &split[&b];
            split[&a].iter().flat_map(move |x| other.iter().map(move |y| (a, b, allowed, x, y)))
        })
        .collect();
    jobs.par_iter()
        .filter_map(|&(a, b, allowed, x, y)| {
            let shut = Pair { a: &x.1, b: &y.1, allowed, tol: o.tol };
            let open = Pair { allowed: &[], ..shut };
            // the deepest overlap that is deeper than what the check itself sees there
            let look = |b_in_a: load::Rigid, t: f64| {
                let h = open.overlap(b_in_a, t).or_else(|| (t == 0.0).then(|| open.swallowed()).flatten())?;
                let seen = shut.overlap(b_in_a, t).map_or(0.0, |s| s.depth);
                (h.depth > seen + 1e-4).then_some(h)
            };
            let apart = |v: &View| v.apart(&x.1.nodes[0], &y.1.nodes[0], 0.0);
            let mut worst = if apart(&View::new(STILL)) { None } else { look(STILL, 0.0).map(|h| (h, None)) };
            for clip in &model.clips {
                let moving = Moving::new(model, clip, a.checked_sub(1), b.checked_sub(1));
                if moving.path.is_empty() {
                    continue;
                }
                for k in 0..=8 {
                    let t = clip.length * k as f64 / 8.0;
                    if moving.off(t) {
                        continue;
                    }
                    let at = moving.b_in_a(t);
                    if apart(&View::new(at)) {
                        continue;
                    }
                    if let Some(h) = look(at, t) {
                        if worst.as_ref().is_none_or(|(w, _): &(Hit, _)| h.depth > w.depth + 1e-4) {
                            worst = Some((Hit { at: put(moving.world_of_a(t), h.at), ..h }, Some(clip.name.clone())));
                        }
                    }
                }
            }
            let (h, clip) = worst?;
            let name = |p: u32| model.part_names[p as usize].clone();
            Some(Depth { a: name(x.0), b: name(y.0), depth_mm: h.depth * 1e3, time: clip.as_ref().map(|_| h.t), clip, at: h.at })
        })
        .collect()
}


/// A run of adjacent zero-joint windows with identical relative pose. Only a completed
/// clear stock scan can stand in for the rest. The proof belongs to this pair and clip.
struct StationaryRun {
    first: usize,
    end: usize,
    /// The work a clear proof took; None when there is no such proof.
    clear: std::sync::OnceLock<Option<u64>>,
}
fn stationary_runs(keys: impl Iterator<Item = Option<[u64; 7]>>) -> Vec<StationaryRun> {
    let mut keys = keys.enumerate().peekable();
    // Stream the keys; no per-window vectors, and no allocation if there is no repeat.
    let mut runs = Vec::new();
    while let Some((first, Some(bits))) = keys.by_ref().find(|(_, key)| key.is_some()) {
        let mut end = first + 1;
        while keys.peek().is_some_and(|(_, key)| *key == Some(bits)) {
            keys.next();
            end += 1;
        }
        if end - first >= 2 {
            runs.push(StationaryRun { first, end, clear: std::sync::OnceLock::new() });
        }
    }
    runs
}
fn stationary_run(runs: &[StationaryRun], window: usize) -> Option<&StationaryRun> {
    runs.get(runs.partition_point(|r| r.end <= window)).filter(|r| r.first <= window)
}

// The regular time grid is at most 256 intervals. Clips with additional jumps
// may exceed this scratch size; they simply use the original unbounded path.
const GLANCE_STACK_CUTS: usize = 257;

fn glance_pose_key(t: f64, (q, p): load::Rigid) -> Option<[u64; 7]> {
    let q = q.to_array();
    let p = p.to_array();
    let v = [q[0], q[1], q[2], q[3], p[0], p[1], p[2]];
    (t.is_finite() && v.iter().all(|x| x.is_finite())).then(|| v.map(f64::to_bits))
}

fn glance_start_indices(cuts: &[f64], poses: &[load::Rigid], starts: &mut [usize]) -> usize {
    let mut n = 0;
    let mut prior = None;
    for (k, (&t, &pose)) in cuts.iter().zip(poses).enumerate() {
        let key = glance_pose_key(t, pose);
        // An invalid key never stands in for another cut, even if the previous key was invalid too.
        if key.is_none() || key != prior {
            starts[n] = k;
            n += 1;
        }
        prior = key;
    }
    n
}

/// Restore all original cut slots. Work backward so expanding a run cannot
/// overwrite the representative of an earlier run. Only the time changes.
fn expand_glance_hits(cuts: &[f64], starts: &[usize], shown: &mut Vec<Option<Hit>>) {
    shown.resize(cuts.len(), None);
    for i in (0..starts.len()).rev() {
        let hit = shown[i];
        let end = starts.get(i + 1).copied().unwrap_or(cuts.len());
        for k in starts[i]..end {
            shown[k] = hit.map(|h| Hit { t: cuts[k], ..h });
        }
    }
}

/// Repeated adjacent exact poses have identical glance results except for time.
/// Keep this bounded stack frame out of the fallback and the main clip scanner.
#[inline(never)]
fn bounded_glances(cuts: &[f64], moving: &Moving, p: &Pair) -> Vec<Option<Hit>> {
    let mut poses = [STILL; GLANCE_STACK_CUTS];
    let poses = &mut poses[..cuts.len()];
    for (&t, pose) in cuts.iter().zip(poses.iter_mut()) {
        *pose = moving.b_in_a(t);
    }
    let mut starts = [0usize; GLANCE_STACK_CUTS];
    let n = glance_start_indices(cuts, poses, &mut starts);
    if n == cuts.len() {
        // No repeat: no grouping heap allocation or second pose evaluation.
        return cuts.par_iter().zip(poses.par_iter()).map(|(&t, &pose)| p.glance(pose, t)).collect();
    }
    let starts = &starts[..n];
    let mut shown = Vec::with_capacity(cuts.len());
    starts.par_iter().map(|&k| p.glance(poses[k], cuts[k])).collect_into_vec(&mut shown);
    expand_glance_hits(cuts, starts, &mut shown);
    shown
}

// Conservative upper bound on additional BVH-node visits per pair/clip.
// The stock surface scanner and its ordering/cancellation remain untouched.
const STEP_WITNESS_WORK: usize = 16_000_000;

/// The first confirmed and deepest observed crossing, plus any unresolved interval.
/// A known witness and earlier uncertainty can coexist.
fn through_clip(clip: &Clip, moving: &Moving, p: &Pair) -> (Option<(Hit, Hit)>, Option<f64>) {
    through_clip_step_budget(clip, moving, p, STEP_WITNESS_WORK)
}

/// What one stretch gave.
struct Stretch {
    hit: Option<Hit>,
    unknown: Option<f64>,
    /// The hit of its first try.
    soon: Option<Hit>,
    work: u64,
}
impl Stretch {
    fn clear(work: u64) -> Self {
        Stretch { hit: None, unknown: None, soon: None, work }
    }
}
/// Poses looked at in a stretch that is not proven.
const STRETCH_POSES: usize = 16;

/// A cheap witness-time predictor for one pure, two-key continuous slide.
/// Use the midpoint of the swept root AABB overlap, then test the actual
/// native pose. Failure to predict a witness is not a new clearance proof.
fn slide_interior_sample(clip: &Clip, moving: &Moving, p: &Pair, end: load::Rigid) -> Option<f64> {
    let [m] = moving.path.as_slice() else { return None; };
    let tr = clip.travel[*m].as_ref()?;
    if tr.shift.step || tr.shift.t.as_slice() != [0.0, clip.length]
        || tr.shift.v.len() != 2 || tr.shift.v.iter().any(|v| !v.is_finite())
        || tr.shift.rate.len() != 1 || !tr.shift.rate[0].is_finite() || tr.shift.rate[0] <= 0.0
        || tr.turn.step || tr.turn.rate.iter().any(|&r| r != 0.0)
        || tr.turn.v.iter().any(|q| *q != glam::DQuat::IDENTITY)
    {
        return None;
    }
    let begin = moving.b_in_a(0.0);
    glance_pose_key(0.0, begin)?;
    if begin.0.to_array().map(f64::to_bits) != end.0.to_array().map(f64::to_bits) {
        return None;
    }
    let view = View::new(begin);
    let (a, b) = (&p.a.nodes[0], &p.b.nodes[0]);
    if !view.apart(a, b, 0.0) {
        return None;
    }
    let c = put(begin, b.mid) - a.mid;
    let d = put(end, b.mid) - a.mid - c;
    let e = a.half + view.spread(b.half);
    if !c.is_finite() || !d.is_finite() || !e.is_finite() {
        return None;
    }
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    for i in 0..3 {
        if d[i] == 0.0 {
            if c[i].abs() > e[i] {
                return None;
            }
        } else {
            let u = (-e[i] - c[i]) / d[i];
            let v = (e[i] - c[i]) / d[i];
            if !u.is_finite() || !v.is_finite() {
                return None;
            }
            lo = lo.max(u.min(v));
            hi = hi.min(u.max(v));
            if lo >= hi {
                return None;
            }
        }
    }
    let t = (lo + (hi - lo) / 2.0) * clip.length;
    (t.is_finite() && t > 0.0 && t < clip.length).then_some(t)
}


// Small optional predictor for disconnected pieces after the ninth root sample
// completes without a witness. Neither a missing box nor a missing candidate
// supplies a clearance proof. Bound all preparatory tree visits as part of work.
const COMPONENT_PIECES: usize = 8;
const COMPONENT_BOX_VISITS: usize = 256;
const COMPONENT_CANDIDATES: usize = 4;
type ComponentBounds = [Option<(DVec3, DVec3)>; COMPONENT_PIECES];

fn closed_component_boxes(s: &Solid, work: &mut usize, limit: usize) -> Option<ComponentBounds> {
    if s.closed.len() > COMPONENT_PIECES || s.closed.len() != s.first.len() || s.is_empty() {
        return None;
    }
    let mut bounds: ComponentBounds = [None; COMPONENT_PIECES];
    if !s.closed.iter().any(|&v| v) {
        return Some(bounds);
    }
    let mut stack = [0u32; COMPONENT_BOX_VISITS + 1];
    let mut len = 1usize;
    let mut visits = 0usize;
    while len > 0 {
        if visits >= limit.min(COMPONENT_BOX_VISITS) || *work == 0 {
            return None; // partial unions never leave the function
        }
        visits += 1;
        *work -= 1;
        len -= 1;
        let k = stack[len];
        let n = s.nodes.get(k as usize)?;
        if n.piece == solid::MIXED {
            if n.count <= 1 || len + 2 > stack.len() { return None; }
            let (l, r) = solid::kids(&s.nodes, k);
            stack[len] = l;
            stack[len + 1] = r;
            len += 2;
        } else {
            let i = n.piece as usize;
            if *s.closed.get(i)? {
                let (lo, hi) = (n.mid - n.half, n.mid + n.half);
                if !lo.is_finite() || !hi.is_finite() || (hi-lo).min_element() < 0.0 {
                    return None;
                }
                bounds[i] = Some(match bounds[i] {
                    Some((a,b)) => (a.min(lo), b.max(hi)),
                    None => (lo,hi),
                });
            }
        }
    }
    if s.closed.iter().enumerate().any(|(i,&v)| v && bounds[i].is_none()) {
        return None;
    }
    Some(bounds)
}

// Midpoint of the interval during which an open piece's actual native
// representative point lies within a candidate closed component box. Both
// endpoints are expressed in the closed solid's own frame, even when mirrored.
fn component_point_time(start: DVec3, end: DVec3, bounds: (DVec3,DVec3), length: f64) -> Option<f64> {
    let (a,b) = bounds;
    let d = end-start;
    if !start.is_finite() || !d.is_finite() || !a.is_finite() || !b.is_finite() { return None; }
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    for i in 0..3 {
        if d[i] == 0.0 {
            if start[i] < a[i] || start[i] > b[i] { return None; }
        } else {
            let u=(a[i]-start[i])/d[i];
            let v=(b[i]-start[i])/d[i];
            if !u.is_finite() || !v.is_finite() { return None; }
            lo=lo.max(u.min(v)); hi=hi.min(u.max(v));
            if lo >= hi { return None; }
        }
    }
    let t=(lo+(hi-lo)/2.)*length;
    (t.is_finite() && t>0. && t<length).then_some(t)
}

fn component_slide_times(clip: &Clip, moving: &Moving, p: &Pair, end: load::Rigid, tried: f64, work: &mut usize)
    -> Option<([f64; COMPONENT_CANDIDATES],usize)>
{
    if p.a.closed.len() > COMPONENT_PIECES || p.b.closed.len() > COMPONENT_PIECES
        || (p.a.closed.len() <= 1 && p.b.closed.len() <= 1)
    { return None; }
    let begin = moving.b_in_a(0.);
    glance_pose_key(0.,begin)?;
    glance_pose_key(clip.length,end)?;
    if begin.0.to_array().map(f64::to_bits) != end.0.to_array().map(f64::to_bits) {return None;}
    let inverse_begin=load::undo(begin);
    let inverse_end=load::undo(end);
    let a=closed_component_boxes(p.a,work,COMPONENT_BOX_VISITS)?;
    let b=closed_component_boxes(p.b,work,COMPONENT_BOX_VISITS)?;
    let mut times=[0.0f64; COMPONENT_PIECES*COMPONENT_PIECES];
    let mut n=0usize;
    // A closed, B open: put B representative in A; A open, B closed: undo
    // relative pose and put A representative in B. No transformed box spread.
    for (open,boxes,g0,g1) in [(p.b,&a,begin,end),(p.a,&b,inverse_begin,inverse_end)] {
        for (i,&closed) in open.closed.iter().enumerate() {
            if closed {continue;}
            let v=open.tris.get(*open.first.get(i)? as usize)?[0];
            let start=put(g0,v); let stop=put(g1,v);
            for bounds in boxes.iter().flatten() {
                if let Some(t)=component_point_time(start,stop,*bounds,clip.length) {
                    if t.to_bits()==tried.to_bits(){continue;}
                    if n==times.len(){return None;}
                    times[n]=t;n+=1;
                }
            }
        }
    }
    times[..n].sort_unstable_by(f64::total_cmp);
    let mut out=[0.0f64;COMPONENT_CANDIDATES];
    let mut count=0;
    for &t in &times[..n] {
        if count>0 && out[count-1].to_bits()==t.to_bits(){continue;}
        out[count]=t;count+=1;
        if count==out.len(){break;}
    }
    Some((out,count))
}

// Optional probes must have enough remaining budget for the existing native
// representative work bound. Planning or reservation refusal is not new
// uncertainty, and does not replace the previous ninth result.
fn component_query_bound(p: &Pair)->usize {
    [(p.a,p.b),(p.b,p.a)].into_iter()
        .filter(|(_,other)|other.closed.iter().any(|&c|c))
        .fold(0usize, |sum,(own,other)|
            sum.saturating_add(own.first.len().saturating_mul(1usize.saturating_add(other.nodes.len().saturating_mul(4)))))
}

// Source-only optional candidate planner. No clearance inference: segment events
// only generate times for the existing exact native representative witness.
const RAY_PLAN_VISITS: usize = 4096;
const RAY_PLAN_EVENTS: usize = 64;
fn ray_segment_box(start:DVec3,d:DVec3,n:&solid::Node)->Option<bool>{
    let lo=n.mid-n.half;let hi=n.mid+n.half;
    if !lo.is_finite()||!hi.is_finite()||!lo.cmple(hi).all(){return None;}
    let(mut enter,mut exit)=(0.0f64,1.0f64);
    for i in 0..3{
        if d[i]==0.{if start[i]<lo[i]||start[i]>hi[i]{return Some(false);}}
        else{
            let a=(lo[i]-start[i])/d[i];let b=(hi[i]-start[i])/d[i];
            if !a.is_finite()||!b.is_finite(){return None;}
            enter=enter.max(a.min(b));exit=exit.min(a.max(b));
            if enter>exit{return Some(false);} // triangle leaves can be zero thickness
        }
    }
    Some(true)
}
fn ray_single_component_times(clip:&Clip,moving:&Moving,p:&Pair,end:load::Rigid,tried:f64,work:&mut usize)
    ->Option<([f64;COMPONENT_CANDIDATES],usize)>
{
    // Disjoint planner lanes: never grant four additional native queries after
    // component sampling. Start with exactly one open and one closed piece.
    let (open,closed,flip)=match(p.a.closed.as_slice(),p.b.closed.as_slice()){
        ([true],[false])=>(p.b,p.a,false),([false],[true])=>(p.a,p.b,true),_=>return None,
    };
    let begin=moving.b_in_a(0.);
    glance_pose_key(0.,begin)?;glance_pose_key(clip.length,end)?;
    if begin.0.to_array().map(f64::to_bits)!=end.0.to_array().map(f64::to_bits){return None;}
    let (g0,g1)=if flip{(load::undo(begin),load::undo(end))}else{(begin,end)};
    let v=open.tris.get(*open.first.first()? as usize)?[0];
    let start=put(g0,v);let d=put(g1,v)-start;
    if !start.is_finite()||!d.is_finite()||d==DVec3::ZERO{return None;}
    // No allocation; depth of this balanced binary tree is much less than 64
    // for any u32 triangle count. Refuse rather than use a partial event stream.
    let mut stack=[0u32;64];let mut sp=1usize;
    let mut events=[0.0f64;RAY_PLAN_EVENTS];let(mut count,mut visits)=(0usize,0usize);
    while sp>0{
        if *work==0||visits==RAY_PLAN_VISITS{return None;}
        *work-=1;visits+=1;sp-=1;let k=stack[sp];let n=closed.nodes.get(k as usize)?;
        if !ray_segment_box(start,d,n)?{continue;}
        if n.count>1{
            if sp+2>stack.len(){return None;}
            let(a,b)=solid::kids(&closed.nodes,k);stack[sp]=b;stack[sp+1]=a;sp+=2;continue;
        }
        if n.count!=1||n.piece!=0{return None;}
        let t=closed.tris.get(n.start as usize)?;
        let e1=t[1]-t[0];let e2=t[2]-t[0];let h=d.cross(e2);let det=e1.dot(h);
        // Same determinant and triangle-coordinate equations as Solid::winding;
        // use segment fraction, not winding count or intersection sign.
        if !det.is_finite(){return None;}if det.abs()<1e-18{continue;}
        let s=start-t[0];let u=s.dot(h)/det;let q=s.cross(e1);
        let v=d.dot(q)/det;let f=e2.dot(q)/det;
        if !u.is_finite()||!v.is_finite()||!f.is_finite(){return None;}
        if u>=0.&&v>=0.&&u+v<=1.&&f>0.&&f<1.{
            if count==events.len(){return None;}
            events[count]=f;count+=1;
        }
    }
    events[..count].sort_unstable_by(f64::total_cmp);
    let mut n=0usize;
    for i in 0..count{if n==0||events[i].to_bits()!=events[n-1].to_bits(){events[n]=events[i];n+=1;}}
    let mut out=[0.0f64;COMPONENT_CANDIDATES];let mut m=0usize;
    for e in events[..n].windows(2){
        let t0=e[0]*clip.length;let t1=e[1]*clip.length;
        let t=t0+(t1-t0)/2.;
        if t.is_finite()&&t>t0&&t<t1&&t>0.&&t<clip.length&&t.to_bits()!=tried.to_bits(){
            out[m]=t;m+=1;if m==out.len(){break;}
        }
    }
    Some((out,m))
}

fn component_interior_witness(clip:&Clip,moving:&Moving,p:&Pair,end:load::Rigid,tried:f64,work:&mut usize)
    -> (Option<Hit>,Option<f64>)
{
    let plan = if p.a.closed.len()==1 && p.b.closed.len()==1 {
        ray_single_component_times(clip,moving,p,end,tried,work)
    } else {
        component_slide_times(clip,moving,p,end,tried,work)
    };
    let Some((times,n))=plan else {return (None,None);};
    let bound=component_query_bound(p);
    let mut unknown:Option<f64>=None;
    for &t in &times[..n] {
        if bound>*work {break;}
        let pose=moving.b_in_a(t);
        if glance_pose_key(t,pose).is_none()
            || View::new(pose).apart(&p.a.nodes[0],&p.b.nodes[0],0.)
        {continue;}
        let (hit,unproven)=p.step_swallowed(pose,t,work);
        if hit.is_some(){return (hit,Some(0.));}
        if unproven{unknown=Some(unknown.map_or(t,|u|u.min(t)));}
    }
    (None,unknown)
}

fn through_clip_step_budget(clip: &Clip, moving: &Moving, p: &Pair, mut work: usize) -> (Option<(Hit, Hit)>, Option<f64>) {
    let switches = moving.switches();
    let (surface, mut unknown) = through_clip_surface(clip, moving, p);
    // Ordinary continuous clips keep the original path and allocation behavior.
    if clip.length > 0.0 && clip.jumps.is_empty() && switches.is_empty() {
        // An open panel can enter a closed body parallel to a face. Its only
        // boundary contact is coplanar, which gives the surface scanner no
        // crossing edges. Check a bounded representative at the final pose,
        // only if no surface witness was found and the pair could be of that
        // kind. This is a final-pose witness, not a complete volume sweep.
        if surface.is_none() && !p.a.is_empty() && !p.b.is_empty() {
            let t = clip.length;
            let pose = moving.b_in_a(t);
            let mixed = || {
                (p.a.closed.iter().any(|&c| !c) && p.b.closed.iter().any(|&c| c))
                    || (p.b.closed.iter().any(|&c| !c) && p.a.closed.iter().any(|&c| c))
            };
            if glance_pose_key(t, pose).is_some() {
                let final_apart = View::new(pose).apart(&p.a.nodes[0], &p.b.nodes[0], 0.0);
                // Keep the existing final-pose check. If both endpoints are
                // apart, at most one predicted interior pose of a pure slide
                // may instead be checked. This is not a general volume sweep.
                let candidate = if !final_apart {
                    mixed().then_some((t, pose))
                } else {
                    slide_interior_sample(clip, moving, p, pose).and_then(|t| {
                        let at = moving.b_in_a(t);
                        (glance_pose_key(t, at).is_some()
                            && !View::new(at).apart(&p.a.nodes[0], &p.b.nodes[0], 0.0)
                            && mixed()).then_some((t, at))
                    })
                };
                if let Some((t, at)) = candidate {
                    let (witness, unproven) = p.step_swallowed(at, t, &mut work);
                    if let Some(h) = witness {
                        // Positive exact pose, not a proof of earliest onset.
                        return (Some((h, h)), Some(0.0));
                    }
                    if unproven {
                        unknown = Some(unknown.map_or(t, |u| u.min(t)));
                    } else if final_apart {
                        // The root predictor was eligible and its exact probe
                        // completed without a witness. Try a few component
                        // candidates within the same remaining work budget.
                        let (hit,extra_unknown)=component_interior_witness(clip,moving,p,pose,t,&mut work);
                        if let Some(h)=hit {return (Some((h,h)),Some(0.));}
                        if let Some(at)=extra_unknown {unknown=Some(unknown.map_or(at,|u|u.min(at)));}
                    }
                }
            }
        }
        return (surface, unknown);
    }
    let mut first = surface.map(|x| x.0);
    let mut worst = surface.map(|x| x.1);
    // Only relevant STEP channels, not unrelated jumps or the continuous sample
    // grid. Keep distinct exact key times even if the stock grid coalesces them.
    let mut cuts = switches;
    if clip.length <= 0.0 {
        cuts.push(0.0);
    } else {
        for &m in &moving.path {
            let Some(tr) = &clip.travel[m] else { continue; };
            for (times, step) in [(&tr.shift.t, tr.shift.step), (&tr.turn.t, tr.turn.step)] {
                if step {
                    cuts.push(0.0);
                    cuts.extend(times.iter().copied().filter(|t| t.is_finite() && *t >= 0.0 && *t <= clip.length));
                }
            }
        }
    }
    cuts.sort_by(f64::total_cmp);
    cuts.dedup();
    let mut prior = None;
    for t in cuts {
        if moving.off(t) {
            prior = None;
            continue;
        }
        let pose = moving.b_in_a(t);
        let key = glance_pose_key(t, pose);
        if key.is_some() && key == prior {
            continue;
        }
        prior = key;
        let (hit, unproven) = if key.is_none() { (None, true) } else { p.step_swallowed(pose, t, &mut work) };
        if unproven {
            unknown = Some(unknown.map_or(t, |u| u.min(t)));
        }
        if let Some(h) = hit {
            if first.is_none_or(|f| h.t < f.t) {
                first = Some(h);
            }
            if worst.is_none_or(|w| h.depth > w.depth) {
                worst = Some(h);
            }
        }
    }
    (first.zip(worst), unknown)
}

fn through_clip_surface(clip: &Clip, moving: &Moving, p: &Pair) -> (Option<(Hit, Hit)>, Option<f64>) {
    let parts = (clip.length * 4.0).ceil().clamp(8.0, 256.0) as usize;
    let mut cuts: Vec<f64> = (0..=parts).map(|k| clip.length * k as f64 / parts as f64).collect();
    cuts.extend(&clip.jumps);
    cuts.extend(moving.switches());
    cuts.sort_by(f64::total_cmp);
    if clip.jumps.is_empty() {
        cuts.dedup_by(|a, b| *a - *b < 1e-9);
    } else {
        // STEP is discontinuous at each exact key, even if two distinct
        // valid f32 times are less than a nanosecond apart. Removing one
        // can discard an entire pose. Only coalesce equal times here.
        cuts.dedup();
    }
    if clip.length <= 0.0 {
        // A single-key moving clip has only its exact pose, with no Scan
        // interval to recover contacts omitted by the fixed-pose cap.
        if moving.off(0.0) {
            return (None, None);
        }
        let (hit, omitted) = p.moving_static_pose_overlap(moving.b_in_a(0.0), 0.0);
        return (hit.map(|h| (h, h)), omitted.then_some(0.0));
    }
    let outline = moving.outline(p);
    let outline = outline.as_ref().map(|(own_a, o)| (*own_a, o));
    // A relevant STEP key at the exact final cut has no following scan
    // interval. Check that one pose separately if its quick look truncated.
    let terminal_step = !clip.jumps.is_empty() && cuts.last() == Some(&clip.length) && !moving.off(clip.length)
        && moving.path.iter().any(|&m| clip.travel[m].as_ref().is_some_and(|tr| {
            (tr.shift.step && tr.shift.t.last() == Some(&clip.length))
                || (tr.turn.step && tr.turn.t.last() == Some(&clip.length))
        }));
    let regular = if terminal_step { &cuts[..cuts.len() - 1] } else { &cuts[..] };
    // a look at the start of each stretch: a bad crossing shows here at once, and nothing after it matters
    let mut shown: Vec<Option<Hit>> = if regular.len() <= GLANCE_STACK_CUTS {
        bounded_glances(regular, moving, p)
    } else {
        regular.par_iter().map(|&t| p.glance(moving.b_in_a(t), t)).collect()
    };
    for (h, _) in shown.iter_mut().zip(regular).filter(|(h, t)| h.is_some() && moving.off(**t)) {
        *h = None;
    }
    let terminal_unknown = if terminal_step {
        let t = clip.length;
        let pose = moving.b_in_a(t);
        // An earlier cut already witnessed a crossing: the terminal cap
        // cannot hide onset, and the stock worst-pose sampling remains.
        let (hit, omitted) = if shown.iter().any(Option::is_some) {
            (p.glance(pose, t), false)
        } else {
            p.terminal_step_glance(pose, t)
        };
        shown.push(hit);
        omitted.then_some(t)
    } else {
        None
    };
    let early = shown.iter().position(Option::is_some).unwrap_or(usize::MAX);
    let best = AtomicUsize::new(early);
    // Windows at/after an already shown first hit will stop anyway.
    let stationary = stationary_runs(cuts.windows(2).take(early).map(|w| moving.stationary_window_key(w[0], w[1])));
    // A stretch that spends its whole budget leaves the pair unproven, so the stretches from this
    // one on only get a first try. So do all of a part that changes size: its real size is not looked at.
    let settled = AtomicUsize::new(if moving.resized.is_empty() { usize::MAX } else { 0 });
    let found: Vec<Stretch> = cuts
        .par_windows(2)
        .enumerate()
        .map(|(k, w)| {
            if moving.off(w[0]) {
                return Stretch::clear(0);
            }
            let stop = || best.load(Relaxed) < k || early == k;
            let late = || settled.load(Relaxed) <= k;
            if let Some(run) = stationary_run(&stationary, k) {
                if stop() {
                    return Stretch::clear(0);
                }
                if let Some(work) = *run.clear.get_or_init(|| {
                    // Never certify a canceled scan. This zero-joint scan has the same
                    // view, traversal and budget in every window in the run.
                    let never = || false;
                    let mut proof = Scan { pair: p, moving, outline, work: 0, gave_up: None, stop: &never, late: &never, soon: None };
                    let hit = proof.first_hit(cuts[run.first], cuts[run.first + 1]);
                    (hit.is_none() && proof.gave_up.is_none()).then_some(proof.work)
                }) {
                    return Stretch::clear(work);
                }
                // A hit or budget exhaustion is not a clearance proof: retain the original scan.
            }
            let mut scan = Scan { pair: p, moving, outline, work: 0, gave_up: None, stop: &stop, late: &late, soon: None };
            let begun = std::time::Instant::now();
            let hit = scan.first_hit(w[0], w[1]);
            if std::env::var_os("REZE_CHECK_TIMES").is_some() && begun.elapsed().as_millis() > 20 {
                eprintln!("{} {}-{}: {} steps, {:?}", moving.names(), w[0], w[1], scan.work, begun.elapsed());
            }
            if scan.soon.is_some() {
                best.fetch_min(k, Relaxed);
            } else if hit.is_some() || scan.spent() {
                settled.fetch_min(k + 1, Relaxed);
            }
            Stretch { hit, unknown: scan.gave_up, soon: scan.soon, work: scan.work }
        })
        .collect();
    let settled = settled.load(Relaxed);
    // How far a later stretch got past its first try depends on the other threads: leave that out,
    // so that the report is the same on every run.
    let open = |k: usize| k >= settled && found[k].work > hit::FIRST_TRY;
    let found_in = |k: usize| if open(k) { found[k].soon } else { found[k].hit };
    let k = (0..found.len()).find(|&k| found_in(k).is_some()).unwrap_or(usize::MAX).min(early);
    // Poses can still show a crossing in what was left open, never that there is none.
    let posed = (0..found.len().min(k)).into_par_iter().filter(|&k| open(k)).find_map_first(|k| {
        let (t0, t1) = (cuts[k], cuts[k + 1]);
        let poses = if moving.stationary_window_key(t0, t1).is_some() { 1 } else { STRETCH_POSES };
        (0..poses).map(|i| t0 + (t1 - t0) * i as f64 / poses as f64).find_map(|t| p.terminal_step_glance(moving.b_in_a(t), t).0)
    });
    let mut ranges: Vec<(f64, f64)> = Vec::new();
    for k in (0..found.len().min(k)).filter(|&k| open(k) && posed.is_none_or(|h| cuts[k] <= h.t)) {
        match ranges.last_mut() {
            Some(r) if r.1 == cuts[k] => r.1 = cuts[k + 1],
            _ => ranges.push((cuts[k], cuts[k + 1])),
        }
    }
    let _ = moving.posed.set(ranges);
    let unknown_in = |k: usize| if open(k) { Some(cuts[k]) } else { found[k].unknown };
    let earliest_unknown = (0..found.len()).filter_map(unknown_in).chain(terminal_unknown).min_by(f64::total_cmp);
    let in_stretch = || (k < found.len()).then(|| found_in(k)).flatten();
    let Some(first) = posed.or_else(in_stretch).or_else(|| shown.get(k).copied().flatten()) else {
        return (None, earliest_unknown);
    };
    // An exhausted earlier sub-stretch is not certified by finding a later
    // crossing. Keep an equal-time unknown too: the witnessed time is not
    // proof of the earliest onset.
    let earlier_unknown = unresolved_onset(Some(first), earliest_unknown);
    let worst = (0..=48)
        .into_par_iter()
        .filter_map(|k| {
            let t = first.t + (clip.length - first.t) * (k as f64 / 48.0);
            if moving.off(t) { None } else { p.overlap(moving.b_in_a(t), t) }
        })
        .collect::<Vec<_>>()
        .into_iter()
        .fold(first, |m, h| if h.depth > m.depth { h } else { m });
    (Some((first, worst)), earlier_unknown)
}

// Report selection is deliberately separate from geometry and budget handling:
// an earlier/equal unknown and a confirmed witness may both be true.
fn unresolved_onset(first: Option<Hit>, unknown: Option<f64>) -> Option<f64> {
    unknown.filter(|&t| first.is_none_or(|f| t <= f.t))
}

fn moving_report_choice(hit: Option<(Hit, Hit)>, unknown: Option<f64>, rest: Option<Hit>) -> (Option<f64>, bool) {
    let unresolved = unresolved_onset(hit.map(|(first, _)| first), unknown);
    let show_crossing = hit.is_some_and(|(_, worst)| !rest.is_some_and(|r| worst.depth < r.depth * 1.5 + 2e-3));
    // Rest suppression applies only to a redundant confirmed crossing.
    (unresolved, show_crossing)
}

fn moving_unknown_finding(clip: &str, x: String, y: String, t: f64, has_witness: bool) -> Finding {
    let (what, fix) = if has_witness {
        (format!("{x} and {y} have an unresolved motion interval before or at a confirmed crossing; the earliest crossing time is unproven"),
         "investigate the unresolved interval; a later confirmed crossing does not prove the earlier motion was clear".into())
    } else {
        (format!("{x} and {y} slide so close together that a crossing could not be ruled out"),
         format!("leave a clear gap of 1 mm or more, or allow it with 'touch {x} {y}'"))
    };
    Finding { kind: "unproven", a: x, b: Some(y), clip: Some(clip.into()),
        time: Some(t), what, fix, ..Finding::default() }
}

/// Names the seconds of a clip that were only looked at in single poses.
fn posed_words(ranges: &[(f64, f64)]) -> String {
    const SHOWN: usize = 8;
    let show = |t: f64| format!("{:?}", (t * 100.0).round() / 100.0);
    let mut all: Vec<String> = ranges.iter().take(SHOWN).map(|r| format!("{}-{} s", show(r.0), show(r.1))).collect();
    if let Some(r) = ranges.last().filter(|_| ranges.len() > SHOWN) {
        all.push(format!("{} more until {} s", ranges.len() - SHOWN, show(r.1)));
    }
    let Some(last) = all.pop() else { return String::new() };
    let all = if all.is_empty() { last } else { format!("{} and {last}", all.join(", ")) };
    format!("; {all} were only looked at in single poses")
}

/// Pairs that are fine as long as a part keeps the size it has at rest: one warning for each such part of a clip.
fn resized_warnings(model: &Model, clip: &Clip, pairs: &[(usize, usize, Pair)], fine: &[bool]) -> Vec<Finding> {
    let mut with: Vec<Vec<String>> = vec![Vec::new(); model.movers.len()];
    for ((a, b, p), _) in pairs.iter().zip(fine).filter(|((_, _, p), fine)| **fine && !p.a.is_empty() && !p.b.is_empty()) {
        let (ma, mb) = (a.checked_sub(1), b.checked_sub(1));
        for m in Moving::new(model, clip, ma, mb).resized {
            let (g, solid) = if model.chain(ma).contains(&m) { (*b, p.b) } else { (*a, p.a) };
            with[m].push(group_name(model, g, solid));
        }
    }
    let told = |(m, with): (usize, Vec<String>)| {
        let name = &model.movers[m].name;
        (!with.is_empty()).then(|| Finding {
            kind: "unproven",
            warning: true,
            a: name.clone(),
            clip: Some(clip.name.clone()),
            time: Some(0.0),
            at: model.movers[m].pivot,
            what: format!("{name} changes size, which was not followed: at the size it has at rest it stays clear of {}, at its real size that is not proven", with.join(", ")),
            fix: format!("look at those places in the clip, move {name} without changing its size, or allow contact with 'touch {name} {}'", with[0]),
            ..Finding::default()
        })
    };
    with.into_iter().enumerate().filter_map(told).collect()
}

fn moving_crossing_words(x: &str, y: &str, worst_depth: f64, unresolved: bool, proven_fix: impl FnOnce() -> String) -> (String, String) {
    if unresolved {
        (format!("{x} and {y} have a confirmed crossing, at least {:.1} mm deep; the first reported time is a witness, not a proven onset", worst_depth * 1e3),
         format!("investigate the earlier unresolved interval and leave {:.0} mm more room at the confirmed crossing", (worst_depth * 1e3).ceil() + 1.0))
    } else {
        (format!("{x} and {y} pass through each other, at least {:.1} mm deep", worst_depth * 1e3),
         proven_fix())
    }
}

#[cfg(test)]
mod moving_uncertainty_reporting_tests {
    use super::*;

    // Pure result-selection/message contract only. These Hit values are
    // fixtures, not a claim that any artificial geometry crosses.
    fn witness(t: f64, depth: f64) -> Hit { Hit { t, depth, at: DVec3::ZERO } }

    #[test]
    fn earlier_equal_unknown_survives_known_and_rest_suppression() {
        let first = witness(0.5, 0.25);
        let worst = witness(0.75, 0.25);
        for u in [0.0, 0.5] {
            assert_eq!(moving_report_choice(Some((first, worst)), Some(u), None), (Some(u), true));
            assert_eq!(moving_report_choice(Some((first, worst)), Some(u), Some(witness(0.0, 0.25))), (Some(u), false));
        }
        assert_eq!(moving_report_choice(Some((first, worst)), Some(0.75), None), (None, true));
        assert_eq!(moving_report_choice(Some((first, worst)), None, None), (None, true));
        assert_eq!(moving_report_choice(None, Some(0.0), Some(witness(0.0, 0.25))), (Some(0.0), false));
        assert_eq!(moving_report_choice(None, None, None), (None, false));
        // Rest overlap much shallower than worst must not suppress the known
        // crossing, even when early motion remains unproven.
        assert_eq!(moving_report_choice(Some((first, worst)), Some(0.0), Some(witness(0.0, 0.01))), (Some(0.0), true));
    }

    #[test]
    fn unknown_and_witness_messages_do_not_promise_onset() {
        let u = moving_unknown_finding("motion", "fixed".into(), "slider".into(), 0.0, true);
        assert_eq!(u.kind, "unproven");assert!(!u.warning);assert_eq!(u.time, Some(0.0));
        assert_eq!(u.what, "fixed and slider have an unresolved motion interval before or at a confirmed crossing; the earliest crossing time is unproven");
        assert_eq!(u.fix, "investigate the unresolved interval; a later confirmed crossing does not prove the earlier motion was clear");
        assert!(!u.time_is_witness);
        let j=u.json();assert!(j.get("time_is_witness").is_none());assert_eq!(j["kind"],"unproven");assert_eq!(j["severity"],"error");
        assert_eq!(j["clip"],"motion");assert_eq!(j["time_s"],0.0);assert_eq!(j["message"],u.what);
        let (what,fix)=moving_crossing_words("fixed","slider",0.25,true,|| panic!("unproven onset must never call the proven timing fix"));
        assert_eq!(what,"fixed and slider have a confirmed crossing, at least 250.0 mm deep; the first reported time is a witness, not a proven onset");
        assert_eq!(fix,"investigate the earlier unresolved interval and leave 251 mm more room at the confirmed crossing");

        // Exact old wording/ordinary proven timing advice remains untouched.
        let u=moving_unknown_finding("motion","fixed".into(),"slider".into(),0.0,false);
        assert_eq!(u.what,"fixed and slider slide so close together that a crossing could not be ruled out");
        assert_eq!(u.fix,"leave a clear gap of 1 mm or more, or allow it with 'touch fixed slider'");
        let mut called=0;
        let (what,fix)=moving_crossing_words("fixed","slider",0.25,false,||{called+=1;"original timing advice".into()});
        assert_eq!(called,1);
        assert_eq!(what,"fixed and slider pass through each other, at least 250.0 mm deep");
        assert_eq!(fix,"original timing advice");
    }
    #[test]
    fn unresolved_witness_text_does_not_reintroduce_onset() {
        let (what,fix)=moving_crossing_words("fixed","slider",0.25,true,||
            panic!("unproven onset must never call the proven timing fix"));
        let f=Finding { kind:"crossing", a:"fixed".into(), b:Some("slider".into()),
            clip:Some("motion".into()), time:Some(0.5), time_is_witness:true, worst:Some(0.75),
            depth_mm:250.0, what, fix, ..Finding::default() };
        let rendered=f.text();
        println!("DOT_WITNESS_TEXT {rendered}");
        assert!(rendered.contains("witness")&&rendered.contains("not a proven onset"));
        assert!(rendered.contains("in clip motion witness at 0.50 s, worst at 0.75 s"));
        assert!(!rendered.contains("from 0.50 s"),"formatter reintroduced onset: {rendered}");
        let (what,fix)=moving_crossing_words("fixed","slider",0.25,false,||"ordinary timing advice".into());
        let proven=Finding { what, fix, time_is_witness:false, ..f.clone() };
        assert!(proven.text().contains("from 0.50 s, worst at 0.75 s"));
        assert!(proven.json().get("time_is_witness").is_none());
        assert_eq!(proven.json(),serde_json::json!({"kind":"crossing","severity":"error","a":"fixed","b":"slider","clip":"motion","time_s":0.5,"worst_time_s":0.75,"depth_mm":250.0,"over_deg":0.0,"at":[0.0,0.0,0.0],"message":"fixed and slider pass through each other, at least 250.0 mm deep","fix":"ordinary timing advice"}));
        for worst in [Some(0.5),None,Some(0.501)] {
            let same=Finding{worst,..f.clone()};
            assert!(same.text().contains("in clip motion witness at 0.50 s"));
            assert!(!same.text().contains("worst at"));
            assert_eq!(same.json()["time_is_witness"],true);
        }
        let mut report=Report::default();
        report.findings.push(f);
        assert!(!report.text().contains("from 0.50 s"));
        assert_eq!(report.json()["findings"][0]["time_s"],0.5);
        assert_eq!(report.json()["findings"][0]["worst_time_s"],0.75);
        assert_eq!(report.json()["findings"][0]["time_is_witness"],true);
    }

}

fn group_name(model: &Model, g: usize, solid: &Solid) -> String {
    match g.checked_sub(1) {
        Some(m) => model.movers[m].name.clone(),
        None if model.notes.parts.iter().any(|p| p.name == "body") => "body".into(),
        None => solid.source_first_part.map_or("the fixed parts".into(), |p| model.part_names[p as usize].clone()),
    }
}

/// The name of the part whose surface is nearest, since one group can hold several parts.
fn part_near(model: &Model, s: &Solid, g: usize, p: DVec3) -> String {
    let same = s.part.windows(2).all(|w| w[0] == w[1]);
    if same {
        return s.part.first().map_or_else(|| group_name(model, g, s), |&k| model.part_names[k as usize].clone());
    }
    let best = (0..s.tris.len()).min_by(|&a, &b| {
        let d = |k: usize| solid::closest(p, &s.tris[k]).distance_squared(p);
        d(a).total_cmp(&d(b))
    });
    best.map_or_else(|| group_name(model, g, s), |k| model.part_names[s.part[k] as usize].clone())
}

#[test]
fn fixed_group_name_uses_input_order_after_releasing_soup() {
    let model = Model {
        notes: Default::default(),
        part_names: vec!["left".into(), "right".into()],
        movers: vec![],
        soups: vec![],
        clips: vec![],
        skipped: vec![],
        skins: vec![],
        flaws: vec![],
        shown: vec![],
    };
    let mut soup = load::Soup::default();
    for i in (0..64).rev() {
        let x = DVec3::X * i as f64;
        soup.tris.push([x, x + DVec3::Y, x + DVec3::Z]);
        soup.part.push(u32::from(i >= 32));
    }
    let borrowed = Solid::new(&soup);
    let owned = Solid::new(soup);
    assert_eq!(owned.tris, borrowed.tris);
    assert_eq!(owned.part, borrowed.part);
    assert_eq!(owned.part[0], 0, "fixture should reorder triangles");
    for solid in [&owned, &borrowed] {
        assert_eq!(group_name(&model, 0, solid), "right");
        assert_eq!(part_near(&model, solid, 0, DVec3::ZERO), "left");
    }
    assert_eq!(group_name(&model, 0, &Solid::default()), "the fixed parts");
}

/// The joint point two groups share, if one hangs on the other.
fn shared(model: &Model, a: usize, b: usize) -> Option<usize> {
    let up = |g: usize| model.movers[g - 1].parent.map_or(0, |m| m + 1);
    if b > 0 && up(b) == a {
        Some(b)
    } else if a > 0 && up(a) == b {
        Some(a)
    } else {
        None
    }
}

fn rest_fix(model: &Model, a: usize, b: usize, x: &str, y: &str, p: &Pair, h: &Hit) -> String {
    let apart = format!("move them {:.1} mm apart", h.depth * 1e3 + 0.5);
    if let Some(c) = shared(model, a, b) {
        let m = &model.movers[c - 1];
        if let Some(note) = &m.note {
            let size = p.a.nodes[0].radius.min(p.b.nodes[0].radius);
            // the smallest reach round the joint that covers all of the overlap
            for k in 1..=16 {
                let mm = (size * 0.5e3 * k as f64 / 16.0 / 5.0).ceil() * 5.0;
                let near = [Allowed { on_b: c == b, near: DVec3::from(note.at), axis: note.axis.map(DVec3::from).filter(|_| note.kind != "slide"), within: mm / 1e3 }];
                if (Pair { allowed: &near, ..*p }).overlap(STILL, 0.0).is_none() {
                    return format!("{apart}; only if this is the pin in its hole, write 'within {mm:.0}mm' after the joint of {}", m.name);
                }
            }
        }
    }
    format!("{apart}, or if they are meant to meet add 'touch {x} {y}'")
}

fn clip_fix(model: &Model, clip: &Clip, moving: &Moving, first: &Hit, worst: &Hit) -> String {
    let mut movers: Vec<(String, String, f64, bool)> = moving
        .path
        .iter()
        .filter_map(|&m| {
            let (v, rate, slide) = joints::value(model, clip, m, first.t)?;
            let led = model.movers[m].note.as_ref().is_some_and(|n| n.led);
            Some((model.movers[m].name.clone(), joints::show(v, slide), rate, led))
        })
        .collect();
    movers.sort_by(|a, b| a.3.cmp(&b.3).then(b.2.total_cmp(&a.2)));
    let at: Vec<String> = movers.iter().map(|m| format!("{} is at {}", m.0, m.1)).collect();
    let cut = format!("leave {:.0} mm more room there", (worst.depth * 1e3).ceil() + 1.0);
    match movers.first() {
        Some((name, _, _, true)) => {
            format!("{} when they meet; {name} follows other parts, so move those less, or {cut}", at.join(", "))
        }
        Some((name, v, rate, _)) if *rate > 0.0 && first.t > 1e-3 => {
            format!("{} when they meet; stop {name} before {v}, change when it moves, or {cut}", at.join(", "))
        }
        Some(_) => format!("{} when they meet; change those values or {cut}", at.join(", ")),
        None => cut,
    }
}

/// Sliding parts and rams must stay in touch with what held them at rest.
fn contact_kept(model: &Model, solids: &[Solid], o: &Options, out: &mut Vec<Finding>) {
    let found: Vec<Finding> = model
        .clips
        .par_iter()
        .flat_map_iter(|clip| {
            let mut out = Vec::new();
            let mut watch: Vec<(usize, Vec<usize>)> = Vec::new();
            let near = |a: usize, b: usize| touching(solids, a, b, o.gap);
            for (m, mover) in model.movers.iter().enumerate() {
                let slides = clip.travel[m].as_ref().is_some_and(|t| t.shift.v.iter().any(|v| v.length() > 1e-6));
                if slides && !solids[m + 1].is_empty() && mover.note.as_ref().is_none_or(|n| n.kind == "slide") {
                    let held: Vec<usize> = (0..solids.len()).filter(|&g| g != m + 1 && near(m + 1, g)).collect();
                    // a whole vehicle driving off touches only what travels with it
                    if held.iter().any(|&g| model.chain(g.checked_sub(1)).contains(&m)) {
                        continue;
                    }
                    watch.push((m + 1, held));
                }
            }
            for r in &model.notes.rams {
                if let (Some(a), Some(b)) = (model.mover_of(&r.a), model.mover_of(&r.b)) {
                    if near(a + 1, b + 1) {
                        watch.push((b + 1, vec![a + 1]));
                    }
                }
            }
            for (g, held) in watch.into_iter().filter(|w| !w.1.is_empty()) {
                let lost = (0..=32).map(|k| clip.length * k as f64 / 32.0).find(|&t| {
                    !model.is_off(clip, g.checked_sub(1), t) && held.iter().all(|&h| {
                        let moving = Moving::new(model, clip, g.checked_sub(1), h.checked_sub(1));
                        !solid::touching(&solids[g], &solids[h], &View::new(moving.b_in_a(t)), o.gap)
                    })
                });
                if let Some(t) = lost {
                    let (a, b) = (group_name(model, g, &solids[g]), group_name(model, held[0], &solids[held[0]]));
                    out.push(Finding {
                        kind: "floating",
                        what: format!("{a} comes off {b}"),
                        fix: format!("move {a} less far, or make {a} or {b} longer"),
                        clip: Some(clip.name.clone()),
                        time: Some(t),
                        at: put(model.pose(clip, Some(g - 1), t), solids[g].nodes[0].mid),
                        a,
                        b: Some(b),
                        ..Finding::default()
                    });
                }
            }
            out
        })
        .collect();
    out.extend(found);
}

fn touching(solids: &[Solid], a: usize, b: usize, gap: f64) -> bool {
    solid::touching(&solids[a], &solids[b], &View::new(STILL), gap)
}

/// One line for each kind of broken triangle, however many parts have some: the count and the worst parts.
fn mesh_flaws(model: &Model) -> Vec<Finding> {
    const NAMED: usize = 4;
    let mut out = Vec::new();
    for flipped in [true, false] {
        let mut found: Vec<&load::Flaw> = model.flaws.iter().filter(|f| f.flipped == flipped).collect();
        found.sort_by_key(|f| std::cmp::Reverse(f.count));
        let Some(worst) = found.first() else { continue };
        let (what, fix) = if flipped {
            ("face the wrong way", "a shape folds through itself there: give a tube longer straight legs than its bend, or make the bend or wall smaller")
        } else {
            ("have no area", "make each corner radius of a prism 0m or larger than its edge, and move faces that lie in the same plane a few mm apart")
        };
        let name = |f: &load::Flaw| model.part_names.get(f.part as usize).cloned().unwrap_or_default();
        let what = if found.len() == 1 {
            format!("{} triangles of {} {what}", worst.count, name(worst))
        } else {
            let total: usize = found.iter().map(|f| f.count).sum();
            let named: Vec<String> = found.iter().take(NAMED).map(|f| format!("{} {}", name(f), f.count)).collect();
            let rest = if found.len() > NAMED { ", ..." } else { "" };
            format!("{total} triangles in {} parts {what}, most in {}{rest}", found.len(), named.join(", "))
        };
        out.push(Finding { kind: "mesh", warning: true, what, fix: fix.into(), a: name(worst), at: worst.at, ..Finding::default() });
    }
    out
}

#[cfg(test)]
mod stationary_runs_tests {
    use super::*;
    #[test]
    fn stationary_runs_are_adjacent_exact_and_allocate_only_on_repeat() {
        let a = [0; 7];
        let mut b = a;
        b[6] = (-0.0f64).to_bits();
        let keys = [Some(a), Some(a), Some(b), Some(a), Some(a), None, Some(a), None, Some(b), Some(b)];
        let runs = stationary_runs(keys.into_iter());
        assert_eq!(runs.iter().map(|r| (r.first, r.end)).collect::<Vec<_>>(), vec![(0, 2), (3, 5), (8, 10)]);
        assert_eq!((0..keys.len()).map(|k| stationary_run(&runs, k).map(|r| r.first)).collect::<Vec<_>>(),
                   vec![Some(0), Some(0), None, Some(3), Some(3), None, None, None, Some(8), Some(8)]);
        assert!(stationary_run(&runs, keys.len()).is_none());
        assert!(runs.iter().all(|r| r.clear.get().is_none()));
        assert_eq!(stationary_runs(std::iter::empty()).capacity(), 0);
        assert_eq!(stationary_runs([Some(a), None, Some(a), Some(b)].into_iter()).capacity(), 0);
        assert_eq!(stationary_runs(keys.into_iter().take(1)).capacity(), 0);
    }

    #[test]
    fn rest_fix_leads_with_move_apart_before_within() {
        let cube = |center: DVec3, half: f64, part: u32| {
            let c = |i: usize| center + DVec3::new([-half, half][i & 1], [-half, half][i >> 1 & 1], [-half, half][i >> 2 & 1]);
            let mut s = load::Soup::default();
            for f in [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]] {
                for t in [[f[0], f[1], f[2]], [f[0], f[2], f[3]]] {
                    s.tris.push(t.map(c));
                    s.part.push(part);
                }
            }
            s
        };
        let soup_a = cube(DVec3::new(0.0, 0.0, 0.0), 0.02, 0);
        let soup_b = cube(DVec3::new(0.0383, 0.0, 0.0), 0.02, 1);
        let a = Solid::new(&soup_a);
        let b = Solid::new(&soup_b);
        let model = Model {
            notes: load::Notes::default(),
            part_names: vec!["body".into(), "lid".into()],
            movers: vec![load::Mover {
                node: 1,
                parent: None,
                name: "lid".into(),
                pivot: DVec3::new(0.02, 0.0, 0.0),
                note: Some(load::PartNote {
                    name: "lid".into(),
                    parent: Some("body".into()),
                    kind: "hinge".into(),
                    at: [0.02, 0.0, 0.0],
                    axis: Some([1.0, 0.0, 0.0]),
                    led: false,
                    min: Some(0.0),
                    max: Some(1.5),
                }),
            }],
            soups: vec![soup_a, soup_b],
            clips: Vec::new(),
            skipped: Vec::new(),
            skins: Vec::new(),
            flaws: Vec::new(),
            shown: Vec::new(),
        };
        let p = Pair { a: &a, b: &b, allowed: &[], tol: 0.0 };
        let h = Hit { t: 0.0, depth: 0.0017, at: DVec3::new(0.019, 0.0, 0.0) };
        let fix = rest_fix(&model, 0, 1, "body", "lid", &p, &h);
        assert!(fix.starts_with("move them 2.2 mm apart; only if this is the pin in its hole, write 'within "), "{fix}");
    }
}

#[cfg(test)]
mod adjacent_glance_tests {
    use super::*;
    use glam::DQuat;
    fn bits(h: Option<Hit>) -> Option<[u64; 5]> {
        h.map(|h| [h.t.to_bits(), h.depth.to_bits(), h.at.x.to_bits(), h.at.y.to_bits(), h.at.z.to_bits()])
    }

    #[test]
    fn exact_adjacent_and_nonfinite_keys() {
        let signed = (DQuat::IDENTITY, DVec3::new(-0., 0., 0.));
        let near = (DQuat::IDENTITY, DVec3::new(f64::from_bits(1), 0., 0.));
        let invalid = (DQuat::IDENTITY, DVec3::splat(f64::INFINITY));
        let poses = [STILL, STILL, signed, STILL, invalid, invalid, STILL, near];
        let cuts = [-0., 0.25, 0.5, 0.75, 1., 1.25, 1.5, 1.75];
        let mut starts = [0; 8];
        let n = glance_start_indices(&cuts, &poses, &mut starts);
        assert_eq!(&starts[..n], &[0, 2, 3, 4, 5, 6, 7]);
        assert_ne!(glance_pose_key(0., STILL), glance_pose_key(0., signed));
        assert_ne!(glance_pose_key(0., STILL), glance_pose_key(0., near));
        assert!(glance_pose_key(f64::NAN, STILL).is_none());
        let n = glance_start_indices(&[0., f64::NAN, f64::NAN], &[STILL; 3], &mut starts);
        assert_eq!(&starts[..n], &[0, 1, 2]);
        let n = glance_start_indices(&[], &[], &mut starts);
        assert_eq!(n, 0);
    }

    #[test]
    fn in_place_expansion_preserves_every_result_bit() {
        let cuts = [-0., 0.25, 0.5, 0.75, 1., 1.25, 1.5];
        let starts = [0, 2, 3, 6];
        let a = Hit { t: 42., depth: f64::from_bits(0x3ff0000000000001), at: DVec3::new(-0., 2., 3.) };
        let b = Hit { t: 42., depth: 4., at: DVec3::new(5., -0., 7.) };
        let mut shown = Vec::with_capacity(cuts.len());
        shown.extend([Some(a), None, Some(b), Some(a)]);
        let capacity = shown.capacity();
        expand_glance_hits(&cuts, &starts, &mut shown);
        assert_eq!(shown.capacity(), capacity);
        let expected = [Some(a), Some(a), None, Some(b), Some(b), Some(b), Some(a)];
        for (k, h) in shown.into_iter().enumerate() {
            assert_eq!(bits(h), bits(expected[k].map(|h| Hit { t: cuts[k], ..h })));
        }
    }

    #[test]
    fn original_glance_positive_and_negative_retime() {
        let v = |x, y, z| DVec3::new(x, y, z);
        let a = Solid::new(&load::Soup { tris: vec![[DVec3::ZERO, DVec3::X, DVec3::Y]], part: vec![0] });
        let b = Solid::new(&load::Soup { tris: vec![[v(0.25, 0.25, -1.), v(0.25, 0.25, 1.), v(0.5, 0.25, 0.)]], part: vec![0] });
        let p = Pair { a: &a, b: &b, allowed: &[], tol: 0.0005 };
        let far = (DQuat::IDENTITY, DVec3::splat(100.));
        let first = p.glance(STILL, 0.);
        assert!(first.is_some());
        assert!(p.glance(far, 0.).is_none());
        let cuts = [-0., 0.25, 0.5, 0.75, 1.];
        let poses = [STILL, STILL, far, far, STILL];
        let mut starts = [0; 5];
        let n = glance_start_indices(&cuts, &poses, &mut starts);
        assert_eq!(&starts[..n], &[0, 2, 4]);
        let mut shown = starts[..n].iter().map(|&k| p.glance(poses[k], cuts[k])).collect();
        expand_glance_hits(&cuts, &starts[..n], &mut shown);
        for (k, h) in shown.into_iter().enumerate() {
            assert_eq!(bits(h), bits(p.glance(poses[k], cuts[k])));
        }
    }
}


// Test-only native Model/Solid fixture. The two closed cubes have genuinely
// occupied volume (not a cavity), no rest overlap, and origin outside either.
#[cfg(test)]
mod moving_step_containment_tests {
    use super::*;
    use crate::load::{Course, Mover, Soup, Travel};

    const JUMP: f64 = 0.5;
    const TOL: f64 = 0.0005;
    fn cube(center:DVec3, half:f64,part:u32)->Soup{
        let c=|i:usize|center+DVec3::new([-half,half][i&1],[-half,half][i>>1&1],[-half,half][i>>2&1]);
        let mut s=Soup::default();
        // Outward winding, shared corners by coordinates; same closed-cube construction
        // as the existing native loose fixture, copied here without modifying that lane.
        for f in [[0,2,3,1],[4,5,7,6],[0,1,5,4],[2,6,7,3],[0,4,6,2],[1,3,7,5]]{
            for t in [[f[0],f[1],f[2]],[f[0],f[2],f[3]]]{s.tris.push(t.map(c));s.part.push(part);}
        }
        s
    }
    fn model(step:bool,shift:f64)->Model{
        let delta=DVec3::new(shift,0.,0.);
        let (t,v,rate,jumps)=if step{
            (vec![0.,JUMP,1.],vec![DVec3::ZERO,delta,delta],vec![0.,0.],vec![0.,JUMP,1.])
        }else{(vec![0.,1.],vec![DVec3::ZERO,delta],vec![shift.abs()],Vec::new())};
        let travel=Travel{shift:Course{t,v,rate,step},way:Some(-DVec3::X),..Travel::default()};
        Model{notes:load::Notes::default(),part_names:vec!["outer-solid".into(),"moving-solid".into()],
            movers:vec![Mover{node:1,parent:None,name:"moving-solid".into(),pivot:DVec3::new(14.,0.,0.),note:None}],
            soups:vec![cube(DVec3::new(10.,0.,0.),1.,0),cube(DVec3::new(14.,0.,0.),0.25,1)],
            clips:vec![Clip{name:if step{"jump".into()}else{"continuous".into()},length:1.,repeats:false,travel:vec![Some(travel)],jumps}],
            skipped:Vec::new(),skins:Vec::new(),flaws:Vec::new(),shown:Vec::new()}
    }
    fn solids(m:&Model)->(Solid,Solid){
        let a=Solid::new(&m.soups[0]);let b=Solid::new(&m.soups[1]);
        assert_eq!((a.tris.len(),b.tris.len()),(12,12));assert_eq!((a.first.len(),b.first.len()),(1,1));
        assert_eq!(a.closed,vec![true]);assert_eq!(b.closed,vec![true]);
        assert!(!a.inside(DVec3::ZERO)&&!b.inside(DVec3::ZERO));
        (a,b)
    }
    fn check_post_containment(m:&Model,a:&Solid,b:&Solid)->Hit{
        let clip=&m.clips[0];let moving=Moving::new(m,clip,None,Some(0));
        let before=moving.b_in_a(f64::from_bits(JUMP.to_bits()-1));
        let at=moving.b_in_a(JUMP);
        assert_eq!(before,STILL);assert_eq!(at.1,DVec3::new(-4.,0.,0.));assert_eq!(moving.b_in_a(1.),at);
        let view=View::new(at);assert!(!a.inside(DVec3::ZERO)&&!b.inside(put(view.to_b,DVec3::ZERO)));
        assert!(View::new(STILL).apart(&a.nodes[0],&b.nodes[0],0.));
        assert!(!view.apart(&a.nodes[0],&b.nodes[0],0.));
        // Independent analytic bound: every B corner is <= 0.25m from A center
        // on every coordinate, at least 0.75m inside its nearest outer face.
        let mut shifted=Soup::default();
        for (tri,&part) in m.soups[1].tris.iter().zip(&m.soups[1].part){
            let t=tri.map(|x|put(at,x));
            for x in t{
                assert!((x-DVec3::new(10.,0.,0.)).abs().max_element()<=0.25);
                assert!(a.inside(x));assert!(a.distance(x,f64::MAX,|_|false)>=0.75-1e-12);
            }
            shifted.tris.push(t);shifted.part.push(part);
        }
        // All B triangles are inside A by convexity; surfaces are disjoint.
        // A pre-existing stock rest containment predicate on transformed geometry
        // independently certifies the occupied volume collision.
        let shifted_b=Solid::new(&shifted);
        let rest=Pair{a,b:&shifted_b,allowed:&[],tol:TOL};
        let witness=rest.swallowed().expect("transformed stock rest witness must certify enclosed occupied volume");
        assert!(witness.depth>=0.75-1e-12);assert!(witness.depth>TOL);
        witness
    }

    #[test]
    fn enclosed_step_reports_crossing(){
        let m=model(true,-4.);let(a,b)=solids(&m);let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
        let witness=check_post_containment(&m,&a,&b);assert!(witness.depth>=0.75-1e-12);
        let p=Pair{a:&a,b:&b,allowed:&[],tol:TOL};
        let (hit,unknown)=through_clip(clip,&moving,&p);
        let(first,worst)=hit.expect("fully enclosed occupied volume must be detected at discontinuous pose cut");
        assert_eq!(first.t,JUMP);assert!(first.depth>TOL&&worst.depth>=first.depth&&unknown.is_none());
        let allow=[Allowed{on_b:false,near:DVec3::new(10.,0.,0.),axis:None,within:4.}];
        let (permitted,pu)=through_clip(clip,&moving,&Pair{allowed:&allow,..p});assert!(permitted.is_none()&&pu.is_none());
    }
    #[test]
    fn step_containment_pose_and_budget_controls(){
        use glam::DQuat;
        let mut m=model(true,-4.);
        let tr=m.clips[0].travel[0].as_mut().unwrap();
        tr.turn=Course{t:vec![0.,JUMP,1.],v:vec![DQuat::IDENTITY,DQuat::from_rotation_z(std::f64::consts::FRAC_PI_4),DQuat::from_rotation_z(std::f64::consts::FRAC_PI_4)],step:true,rate:vec![0.,0.]};
        let(a,b)=solids(&m);let clip=&m.clips[0];
        let moving=Moving::new(&m,clip,None,Some(0));
        let pose=moving.b_in_a(JUMP);
        let p=Pair{a:&a,b:&b,allowed:&[],tol:TOL};
        for tri in &b.tris { for &v in tri {
            let x=put(pose,v);
            assert!((x-DVec3::new(10.,0.,0.)).abs().max_element()<0.36);
            assert!(a.inside(x));
        }}
        let (hit,unknown)=through_clip(clip,&moving,&p);
        let(first,worst)=hit.unwrap();
        assert_eq!(first.t,JUMP);assert!(first.depth>0.64&&worst.depth>=first.depth&&unknown.is_none());
        assert!(a.inside(first.at));
        assert!(b.distance(put(load::undo(pose),first.at),f64::MAX,|_|false)<1e-10);
        // reverse ownership: origin remains outside, B contains A and witness is in A local frame.
        let reversed=Moving::new(&m,clip,Some(0),None);
        let rp=Pair{a:&b,b:&a,allowed:&[],tol:TOL};
        let(rh,ru)=through_clip(clip,&reversed,&rp);
        let(rf,rw)=rh.unwrap();assert_eq!(rf.t,JUMP);assert!(rf.depth>0.64&&rw.depth>=rf.depth&&ru.is_none());
        assert!(a.inside(put(load::undo(reversed.b_in_a(JUMP)),rf.at)));
        assert!(b.distance(rf.at,f64::MAX,|_|false)<1e-10);
        // B-frame permission exercises inverse transform, reverse permission uses A local frame.
        let allow=[Allowed{on_b:true,near:DVec3::new(14.,0.,0.),axis:None,within:4.}];
        let (h,u)=through_clip(clip,&moving,&Pair{allowed:&allow,..p});assert!(h.is_none()&&u.is_none());
        let ar=[Allowed{on_b:false,..allow[0]}];
        let (h,u)=through_clip(clip,&reversed,&Pair{allowed:&ar,..rp});assert!(h.is_none()&&u.is_none());
        let (h,u)=through_clip_step_budget(clip,&moving,&p,1);assert!(h.is_none()&&u==Some(JUMP));
        // Multi-piece B: first far piece then enclosed then another later far piece.
        let mut multi=model(true,-4.);
        let mut merged=cube(DVec3::new(40.,0.,0.),0.25,1);
        for center in [14.,50.] {
            let c=cube(DVec3::new(center,0.,0.),0.25,1);
            merged.tris.extend(c.tris);merged.part.extend(c.part);
        }
        multi.soups[1]=merged;
        let ma=Solid::new(&multi.soups[0]);let mb=Solid::new(&multi.soups[1]);
        assert_eq!(mb.first.len(),3);
        let mm=Moving::new(&multi,&multi.clips[0],None,Some(0));
        let mp=Pair{a:&ma,b:&mb,allowed:&[],tol:TOL};
        let(h,u)=through_clip(&multi.clips[0],&mm,&mp);
        assert_eq!(h.unwrap().0.t,JUMP);assert!(u.is_none());
        // Zero-duration, already shifted static clip.
        let mut stat=model(true,-4.);
        stat.clips[0].length=0.;
        stat.clips[0].travel[0].as_mut().unwrap().shift.v[0]=DVec3::new(-4.,0.,0.);
        let(sa,sb)=solids(&stat);let sm=Moving::new(&stat,&stat.clips[0],None,Some(0));
        let(h,u)=through_clip(&stat.clips[0],&sm,&Pair{a:&sa,b:&sb,allowed:&[],tol:TOL});
        assert_eq!(h.unwrap().0.t,0.);assert!(u.is_none());
        // Continuous passage is unchanged byte/field-wise by comparison to stock path.
        let c=model(false,-4.);let(ca,cb)=solids(&c);let cm=Moving::new(&c,&c.clips[0],None,Some(0));
        let cp=Pair{a:&ca,b:&cb,allowed:&[],tol:TOL};
        let stock=through_clip_surface(&c.clips[0],&cm,&cp);
        let fixed=through_clip(&c.clips[0],&cm,&cp);
        let sig=|r:(Option<(Hit,Hit)>,Option<f64>)|(r.0.map(|(x,y)|(x.t,x.depth,x.at,y.t,y.depth,y.at)),r.1);
        assert_eq!(sig(stock),sig(fixed));
        let broad = [Allowed { on_b: false, near: DVec3::new(10., 0., 0.), axis: None, within: 4. }];
        let (h, u) = through_clip(&c.clips[0], &cm, &Pair { allowed: &broad, ..cp });
        assert!(h.is_none() && u.is_none());
        let f = model(true, -1.);
        let (fa, fb) = solids(&f);
        let fm = Moving::new(&f, &f.clips[0], None, Some(0));
        let (h, u) = through_clip(&f.clips[0], &fm, &Pair { a: &fa, b: &fb, allowed: &[], tol: TOL });
        assert!(h.is_none() && u.is_none());
    }

}

#[cfg(test)]
mod dot_step_exact_cut_tests {
    use super::*;
    use serde_json::{json, Value};

    // Real GLB binary accessors and regular native load path. Every sampler
    // time is a strictly increasing FLOAT32; exact duplicate times can occur
    // across translation/rotation channels, not within one sampler.
    fn glb(times: [f32; 4], shifts_z: [f32; 4], how: &str, rotation_channel: bool) -> Vec<u8> {
        assert!(times.iter().all(|t|t.is_finite() && *t>=0.));
        assert!(times.windows(2).all(|w|w[0]<w[1]));
        let mut bin=Vec::<u8>::new();
        let mut views=Vec::<Value>::new();
        let mut accessors=Vec::<Value>::new();
        let mut add=|words:&[f32],count:usize,kind:&str,minmax:Option<(Value,Value)>|{
            let offset=bin.len();
            for &f in words {bin.extend(f.to_le_bytes());}
            let vi=views.len();
            views.push(json!({"buffer":0,"byteOffset":offset,"byteLength":bin.len()-offset}));
            let ai=accessors.len();
            let mut acc=json!({"bufferView":vi,"componentType":5126,"count":count,"type":kind});
            if let Some((lo,hi))=minmax {acc["min"]=lo;acc["max"]=hi;}
            accessors.push(acc);
            ai
        };
        // One horizontal sheet and another vertical sheet, initially 10m away.
        // At translation -10m, crossing line is strictly inside both triangles.
        let a=add(&[0.,0.,0., 1.,0.,0., 0.,1.,0.],3,"VEC3",
            Some((json!([0.,0.,0.]),json!([1.,1.,0.]))));
        let b=add(&[0.25,0.25,9.98, 0.25,0.25,10.02, 0.5,0.25,10.02],3,"VEC3",
            Some((json!([0.25,0.25,9.98f32]),json!([0.5,0.25,10.02f32]))));
        let input=add(&times,4,"SCALAR",Some((json!([times[0]]),json!([times[3]]))));
        let translations=shifts_z.map(|z|[0f32,0.,z]).into_iter().flatten().collect::<Vec<_>>();
        let output=add(&translations,4,"VEC3",None);
        let mut samplers=vec![json!({"input":input,"output":output,"interpolation":how})];
        let mut channels=vec![json!({"sampler":0,"target":{"node":1,"path":"translation"}})];
        if rotation_channel {
            let rotations=[0f32,0.,0.,1.].repeat(4);
            let rotation=add(&rotations,4,"VEC4",None);
            samplers.push(json!({"input":input,"output":rotation,"interpolation":how}));
            channels.push(json!({"sampler":1,"target":{"node":1,"path":"rotation"}}));
        }
        let root=json!({
            "asset":{"version":"2.0"},
            "scene":0,"scenes":[{"nodes":[0,1]}],
            "nodes":[{"name":"fixed-sheet","mesh":0},{"name":"moving-sheet","mesh":1}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":a},"mode":4}]},
                      {"primitives":[{"attributes":{"POSITION":b},"mode":4}]}],
            "buffers":[{"byteLength":bin.len()}],"bufferViews":views,"accessors":accessors,
            "animations":[{"name":"pulse","samplers":samplers,"channels":channels}]
        });
        let mut j=serde_json::to_vec(&root).unwrap();
        while j.len()%4!=0 {j.push(b' ');}
        assert_eq!(bin.len()%4,0);
        let total=(12+8+j.len()+8+bin.len()) as u32;
        let mut out=Vec::new();
        out.extend(b"glTF");out.extend(2u32.to_le_bytes());out.extend(total.to_le_bytes());
        out.extend((j.len()as u32).to_le_bytes());out.extend(b"JSON");out.extend(j);
        out.extend((bin.len()as u32).to_le_bytes());out.extend(b"BIN\0");out.extend(bin);
        assert_eq!(out.len(),total as usize);
        out
    }

    fn load_sheets(bytes:&[u8], times:[f32;4], step:bool)->(Model,Solid,Solid){
        let model=load::load(bytes).expect("real GLB loader");
        assert_eq!(model.movers.len(),1);assert_eq!(model.movers[0].name,"moving-sheet");
        assert_eq!(model.soups.len(),2);assert_eq!(model.clips.len(),1);
        let clip=&model.clips[0];
        assert_eq!(clip.length,1.0);
        let expected:Vec<f64>=times.into_iter().map(f64::from).collect();
        let tr=clip.travel[0].as_ref().unwrap();
        assert_eq!(tr.shift.t,expected);
        assert_eq!(tr.shift.step,step);
        if step {
            assert_eq!(clip.jumps,expected);
            assert!(tr.shift.rate.iter().all(|&r|r==0.));
        } else {assert!(clip.jumps.is_empty());}
        let a=Solid::new(&model.soups[0]);let b=Solid::new(&model.soups[1]);
        assert_eq!((a.tris.len(),b.tris.len()),(1,1));
        assert_eq!(a.closed,vec![false]);assert_eq!(b.closed,vec![false]);
        assert!(View::new(STILL).apart(&a.nodes[0],&b.nodes[0],0.));
        (model,a,b)
    }

    fn positive_step(bytes:&[u8],times:[f32;4]){
        let (model,a,b)=load_sheets(bytes,times,true);
        let t=f64::from(times[1]);let exit=f64::from(times[2]);
        let clip=&model.clips[0];let moving=Moving::new(&model,clip,None,Some(0));
        assert_eq!(moving.path,vec![0]);
        assert_eq!(moving.b_in_a(f64::from_bits(t.to_bits()-1)),STILL);
        assert_eq!(moving.b_in_a(t).1,-10.*DVec3::Z);
        assert_eq!(moving.b_in_a(f64::from_bits(exit.to_bits()-1)).1,-10.*DVec3::Z);
        assert_eq!(moving.b_in_a(exit),STILL);
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        let witness=p.glance(moving.b_in_a(t),t).expect("independent native exact-key surface witness");
        assert_eq!(witness.t.to_bits(),t.to_bits());assert!(witness.depth>0.015);
        assert!(p.glance(moving.b_in_a(f64::from_bits(t.to_bits()-1)),t).is_none());
        assert!(p.glance(moving.b_in_a(exit),exit).is_none());
        // Neither sheet contains volume, so the earlier STEP containment
        // patch cannot be the reason this surface witness is found.
        let (contain,u)=p.step_swallowed(moving.b_in_a(t),t,&mut 16_000_000usize);
        assert!(contain.is_none()&&!u);

        // Full public checker must see the moving collision, not just the
        // direct native pose query. Keep the ordered raw floating-time bits.
        let report=check(bytes,&Options::default()).unwrap();
        let f=report.findings.iter().find(|f|f.kind=="crossing"&&f.clip.as_deref()==Some("pulse"));
        let (hit,unknown)=through_clip(clip,&moving,&p);
        eprintln!("DOT_STEP_EXACT t_bits={} exit_bits={} direct_depth={} clip_hit={:?} unknown={:?} reported={:?}",
            t.to_bits(),exit.to_bits(),witness.depth,hit,unknown,f.map(|f|(f.time,f.depth_mm)));
        let (first,worst)=hit.expect("distinct STEP surface cut must not disappear");
        assert_eq!(first.t.to_bits(),t.to_bits());
        assert!(first.depth>0.015&&worst.depth>=first.depth&&unknown.is_none());
        let f=f.expect("public moving report must preserve the exact-key collision");
        assert_eq!(f.time.unwrap().to_bits(),t.to_bits());
        assert!(f.depth_mm>15.);
        assert!(!report.findings.iter().any(|f|f.kind=="unproven"&&f.clip.as_deref()==Some("pulse")));
    }

    #[test]
    fn distinct_float32_subnanosecond_step_keys_are_surface_cuts(){
        // 2^-31 and 2^-30 seconds are positive, exactly representable f32,
        // and both below the old 1ns epsilon from the regular cut at zero.
        let t=f32::from_bits(0x3000_0000);
        let exit=f32::from_bits(0x3080_0000);
        assert_eq!(f64::from(t),2f64.powi(-31));
        assert_eq!(f64::from(exit),2f64.powi(-30));
        assert!(t>0.&&exit>t&&f64::from(exit)<1e-9);
        let times=[0.,t,exit,1.];
        positive_step(&glb(times,[0.,-10.,0.,0.],"STEP",false),times);
    }

    #[test]
    fn ordinary_step_duplicate_channel_and_grid_keys_remain_clear_or_confirmed(){
        // The two legal target channels share exact times; their sampler
        // input is strictly increasing. Loader jumps dedup exact duplicates,
        // and every jump also coincides with a regular surface grid cut.
        let times=[0.,0.25,0.5,1.];
        positive_step(&glb(times,[0.,-10.,0.,0.],"STEP",true),times);
        let bytes=glb(times,[0.,-1.,0.,0.],"STEP",true);
        let (m,a,b)=load_sheets(&bytes,times,true);
        let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        let (h,u)=through_clip(clip,&moving,&p);assert!(h.is_none()&&u.is_none());
        // Also exercise duplicate entries at the scanner boundary independently
        // of loader dedup, as defensive future-input coverage.
        let mut clip=Clip{name:clip.name.clone(),length:clip.length,repeats:clip.repeats,
            travel:vec![],jumps:clip.jumps.clone()};
        // We only need an owned clone with the actual loaded travel; move it
        // from a second real load instead of fabricating rate/pose state.
        let mut another=load::load(&bytes).unwrap();
        clip.travel=another.clips.remove(0).travel;
        clip.jumps.extend([0.,0.25,0.25,0.5,1.]);
        let moving=Moving::new(&m,&clip,None,Some(0));
        let (h,u)=through_clip(&clip,&moving,&p);assert!(h.is_none()&&u.is_none());
    }

    #[test]
    fn continuous_no_step_clear_and_crossing_controls(){
        let times=[0.,0.25,0.5,1.];
        for (shift,crosses) in [(-1.,false),(-10.,true)]{
            let bytes=glb(times,[0.,shift,0.,0.],"LINEAR",false);
            let (m,a,b)=load_sheets(&bytes,times,false);
            let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
            let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
            assert_eq!(p.glance(moving.b_in_a(0.25),0.25).is_some(),crosses);
            let (hit,unknown)=through_clip(clip,&moving,&p);
            assert_eq!(hit.is_some(),crosses);assert!(unknown.is_none());
            if let Some((first,worst))=hit {
                assert!(first.t>0.&&first.t<=0.25&&first.depth>p.tol&&worst.depth>=first.depth);
            }
        }
    }
}

#[cfg(test)]
mod dot_terminal_step_glance_tests {
    use super::*;
    use serde_json::{json, Value};

    // Actual glTF2 GLB binary FLOAT32 POSITION/time/translation accessors.
    // Single A sheet, B leaves spatially sorted, 2 touches per ordinary leaf.
    fn fixture(shallow:usize,deep:Option<bool>,three:bool,times:&[f32],z:&[f32],how:&str)->Vec<u8>{
        assert_eq!(times.len(),z.len());assert!(times.windows(2).all(|w|w[0]<w[1]));
        let a=[-2f32,-2.,0., 2.,-2.,0., 0.,2.,0.];
        let mut b=Vec::<f32>::new();
        let mut tri=|x:f32,d:f32,third_on:bool|{
            b.extend([x,-0.1,10.-d, x,0.1,10.+d, x+0.1,0.,if third_on {10.} else {10.+d}]);
        };
        for i in 0..shallow {tri(0.3+i as f32*0.00001,0.0001,false);}
        if let Some(right)=deep {tri(if right {0.85} else {-0.5},0.02,false);}
        if three {tri(0.75,0.0001,true);}
        assert!(!b.is_empty());
        let mut bin=Vec::<u8>::new();let mut views=Vec::<Value>::new();let mut acc=Vec::<Value>::new();
        let mut add=|v:&[f32],count:usize,ty:&str,minmax:Option<(Value,Value)>|{
            let off=bin.len();for &f in v {bin.extend(f.to_le_bytes());}
            let vi=views.len();views.push(json!({"buffer":0,"byteOffset":off,"byteLength":bin.len()-off}));
            let ai=acc.len();let mut item=json!({"bufferView":vi,"componentType":5126,"count":count,"type":ty});
            if let Some((lo,hi))=minmax {item["min"]=lo;item["max"]=hi;}
            acc.push(item);ai
        };
        let mm=|v:&[f32]|{
            let mut lo=[f32::INFINITY;3];let mut hi=[f32::NEG_INFINITY;3];
            for p in v.chunks_exact(3){for i in 0..3{lo[i]=lo[i].min(p[i]);hi[i]=hi[i].max(p[i]);}}
            (json!(lo),json!(hi))
        };
        let pa=add(&a,3,"VEC3",Some(mm(&a)));
        let pb=add(&b,b.len()/3,"VEC3",Some(mm(&b)));
        let input=add(times,times.len(),"SCALAR",Some((json!([times[0]]),json!([times[times.len()-1]]))));
        let translations=z.iter().flat_map(|&x|[0f32,0.,x]).collect::<Vec<_>>();
        let output=add(&translations,z.len(),"VEC3",None);
        let root=json!({
            "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0,1]}],
            "nodes":[{"name":"fixed-sheet","mesh":0},{"name":"moving-sheet","mesh":1}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":pa},"mode":4}]},
                      {"primitives":[{"attributes":{"POSITION":pb},"mode":4}]}],
            "buffers":[{"byteLength":bin.len()}],"bufferViews":views,"accessors":acc,
            "animations":[{"name":"terminal","samplers":[{"input":input,"output":output,"interpolation":how}],
                "channels":[{"sampler":0,"target":{"node":1,"path":"translation"}}]}]
        });
        let mut j=serde_json::to_vec(&root).unwrap();while j.len()%4!=0{j.push(b' ');}
        let total=(12+8+j.len()+8+bin.len())as u32;
        let mut out=Vec::new();out.extend(b"glTF");out.extend(2u32.to_le_bytes());out.extend(total.to_le_bytes());
        out.extend((j.len()as u32).to_le_bytes());out.extend(b"JSON");out.extend(j);
        out.extend((bin.len()as u32).to_le_bytes());out.extend(b"BIN\0");out.extend(bin);
        assert_eq!(out.len(),total as usize);out
    }

    fn loaded(bytes:&[u8], expected:usize)->(Model,Solid,Solid){
        let m=load::load(bytes).expect("actual native glTF loader");
        assert_eq!(m.movers.len(),1);assert_eq!(m.soups.len(),2);assert_eq!(m.clips.len(),1);
        assert_eq!(m.clips[0].length,1.);
        let a=Solid::new(&m.soups[0]);let b=Solid::new(&m.soups[1]);
        assert_eq!((a.tris.len(),b.tris.len()),(1,expected));
        assert!(a.closed.iter().all(|&c|!c)&&b.closed.iter().all(|&c|!c));
        assert!(View::new(STILL).apart(&a.nodes[0],&b.nodes[0],0.));
        (m,a,b)
    }

    fn verify_native_leaf_order(a:&Solid,b:&Solid,pose:load::Rigid,shallow:usize,deep:Option<bool>,three:bool){
        let v=View::new(pose);let mut contacts=Vec::new();
        // A is one leaf. B's grow_tree assigns start indices in left-to-right
        // leaf order, and Pair::meet pushes left then right, pops right first.
        // Every fixture leaf really overlaps A; no cap, no copied answer.
        for tri in b.tris.iter().rev(){
            let t=v.tri(tri);assert!(!solid::tris_apart(&a.tris[0],&t,1e-9));
            solid::pierce(&a.tris[0],&t,|_,d|contacts.push(d));
        }
        let n=2*shallow+if deep.is_some(){2}else{0}+if three{3}else{0};
        assert_eq!(contacts.len(),n);
        match deep {
            Some(false)=>{assert!(contacts[..2*shallow].iter().all(|&d|d>=0.&&d<0.0005));
                assert!(contacts[2*shallow..].iter().all(|&d|d>0.01));}
            Some(true)=>{assert!(contacts[..2].iter().all(|&d|d>0.01));
                assert!(contacts[2..].iter().all(|&d|d>=0.&&d<0.0005));}
            None=>assert!(contacts.iter().all(|&d|d>=0.&&d<0.0005))
        }
    }

    #[test]
    fn terminal_step_glance_cap_hidden_crossing_finds_native_full_witness(){
        let bytes=fixture(201,Some(false),false,&[0.,1.],&[0.,-10.],"STEP");
        let (m,a,b)=loaded(&bytes,202);let clip=&m.clips[0];
        assert_eq!(clip.jumps,vec![0.,1.]);assert_eq!(clip.travel[0].as_ref().unwrap().shift.rate,vec![0.]);
        let moving=Moving::new(&m,clip,None,Some(0));assert_eq!(moving.path,vec![0]);
        let before=moving.b_in_a(f64::from_bits(1f64.to_bits()-1));
        let pose=moving.b_in_a(1.);assert_eq!(before,STILL);assert_eq!(pose.1,-10.*DVec3::Z);
        verify_native_leaf_order(&a,&b,pose,201,Some(false),false);
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        assert!(p.glance(before,1.).is_none());
        assert!(p.glance(pose,1.).is_none(),"stock 400-touch glance must demonstrate miss");
        let full=p.overlap(pose,1.).expect("independent full native overlap detects hidden crossing");
        assert!(full.depth>0.015);assert_eq!(full.t,1.);
        let (contained,u)=p.step_swallowed(pose,1.,&mut 16_000_000usize);
        assert!(contained.is_none()&&!u);
        let (hit,unknown)=through_clip(clip,&moving,&p);
        eprintln!("DOT_TERMINAL_STEP direct_full={:?} clip_hit={:?} unknown={:?}",full,hit,unknown);
        let (first,worst)=hit.expect("final STEP has no following interval to recover missed glance");
        assert_eq!(first.t,1.);assert_eq!(first.depth.to_bits(),full.depth.to_bits());
        assert_eq!(first.at.to_array().map(f64::to_bits),full.at.to_array().map(f64::to_bits));
        assert!(worst.depth>=first.depth&&unknown.is_none());
        // Modest 202 triangles: public report too, not just internal predicate.
        let report=check(&bytes,&Options::default()).unwrap();
        let f=report.findings.iter().find(|f|f.kind=="crossing"&&f.clip.as_deref()==Some("terminal"))
            .expect("public moving report must include terminal crossing");
        assert_eq!(f.time,Some(1.));assert!(f.depth_mm>15.&&!f.time_is_witness);
    }

    #[test]
    fn terminal_step_exact_and_overshot_glance_capacity_clear(){
        // 200 * 2 =400, and 199 * 2 + 3 =401 with the final ordinary
        // leaf growing a 399-entry list by two. No untested leaf in either.
        for (n,three) in [(200,false),(199,true)]{
            let bytes=fixture(n,None,three,&[0.,1.],&[0.,-10.],"STEP");
            let (m,a,b)=loaded(&bytes,n+if three{1}else{0});let clip=&m.clips[0];
            let moving=Moving::new(&m,clip,None,Some(0));let pose=moving.b_in_a(1.);
            verify_native_leaf_order(&a,&b,pose,n,None,three);
            let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
            assert!(p.glance(pose,1.).is_none());assert!(p.overlap(pose,1.).is_none());
            let (h,u)=through_clip(clip,&moving,&p);assert!(h.is_none()&&u.is_none());
        }
    }

    #[test]
    fn terminal_step_full_cap_omission_is_unknown_and_keeps_collected_hit(){
        // 20,001 shallow leaves + deep leaf. Full overlap cap40k will
        // omit valid leaves. No public loose/island analysis: isolated
        // moving-clearance native load and check only.
        for right in [false,true]{
            let bytes=fixture(20_001,Some(right),false,&[0.,1.],&[0.,-10.],"STEP");
            let (m,a,b)=loaded(&bytes,20_002);let clip=&m.clips[0];
            let moving=Moving::new(&m,clip,None,Some(0));let pose=moving.b_in_a(1.);
            verify_native_leaf_order(&a,&b,pose,20_001,Some(right),false);
            let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
            assert_eq!(p.overlap(pose,1.).is_some(),right);
            let (h,u)=through_clip(clip,&moving,&p);
            eprintln!("DOT_TERMINAL_FULL_CAP right={} hit={:?} unknown={:?}",right,h,u);
            if right {assert!(h.is_some_and(|(f,w)|f.t==1.&&w.depth>0.01));}
            else {assert!(h.is_none());}
            assert_eq!(u,Some(1.),"terminal omitted leaf is not a clear pose");
            let (onset,show)=moving_report_choice(h,u,None);
            assert_eq!(onset,Some(1.));assert_eq!(show,right);
        }
    }

    #[test]
    fn terminal_step_ordinary_positive_and_earlier_positive_no_late_uncertainty(){
        // Ordinary small final positive (no cap).
        let bytes=fixture(2,Some(false),false,&[0.,1.],&[0.,-10.],"STEP");
        let (m,a,b)=loaded(&bytes,3);let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        let direct=p.glance(moving.b_in_a(1.),1.).unwrap();
        let (h,u)=through_clip(clip,&moving,&p);let (f,_)=h.unwrap();
        assert_eq!(f.t,1.);assert_eq!(f.depth.to_bits(),direct.depth.to_bits());assert!(u.is_none());
        // Earlier confirmed cut means terminal cap does not invalidate onset.
        let bytes=fixture(201,Some(true),false,&[0.,0.5,1.],&[0.,-10.,-10.],"STEP");
        let (m,a,b)=loaded(&bytes,202);let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        let (h,u)=through_clip(clip,&moving,&p);assert!(h.is_some_and(|(f,_)|f.t==0.5));assert!(u.is_none());
        // No jumps: unchanged continuous branch; final shift crosses normally.
        let bytes=fixture(2,Some(false),false,&[0.,1.],&[0.,-10.],"LINEAR");
        let (m,a,b)=loaded(&bytes,3);let clip=&m.clips[0];assert!(clip.jumps.is_empty());
        let moving=Moving::new(&m,clip,None,Some(0));let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        let (h,u)=through_clip(clip,&moving,&p);assert!(h.is_some_and(|(f,_)|f.t>0.&&f.t<=1.));assert!(u.is_none());
    }

    // These controls reuse the verified real GLB fixture and native leaf-order
    // proof above, but use a single exact FLOAT32 key at time zero.
    fn loaded_zero(bytes:&[u8], expected:usize, step:bool, z:f64)->(Model,Solid,Solid){
        let m=load::load(bytes).expect("real single-key GLB animation must load");
        assert_eq!(m.movers.len(),1);assert_eq!(m.soups.len(),2);assert_eq!(m.clips.len(),1);
        let clip=&m.clips[0];assert_eq!(clip.length.to_bits(),0f64.to_bits());
        let tr=clip.travel[0].as_ref().unwrap();
        assert_eq!(tr.shift.t,vec![0.]);assert_eq!(tr.shift.v,vec![DVec3::Z*z]);
        assert!(tr.shift.rate.is_empty());assert_eq!(tr.shift.step,step);
        if step {assert_eq!(clip.jumps,vec![0.]);} else {assert!(clip.jumps.is_empty());}
        let moving=Moving::new(&m,clip,None,Some(0));assert_eq!(moving.path,vec![0]);
        assert_eq!(moving.b_in_a(0.).1,DVec3::Z*z);
        let a=Solid::new(&m.soups[0]);let b=Solid::new(&m.soups[1]);
        assert_eq!((a.tris.len(),b.tris.len()),(1,expected));
        assert!(a.closed.iter().all(|c|!*c)&&b.closed.iter().all(|c|!*c));
        assert!(View::new(STILL).apart(&a.nodes[0],&b.nodes[0],0.));
        (m,a,b)
    }

    #[test]
    fn dot_zero_length_clip_cap_deep_omitted_is_unresolved(){
        // Exactly 40,000 shallow contacts, then the first skipped eligible
        // leaf has two genuine 20mm intersections.
        let bytes=fixture(20_000,Some(false),false,&[0.],&[-10.],"STEP");
        let (m,a,b)=loaded_zero(&bytes,20_001,true,-10.);
        let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));let pose=moving.b_in_a(0.);
        verify_native_leaf_order(&a,&b,pose,20_000,Some(false),false);
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        assert!(p.overlap(pose,0.).is_none(),"stock 40k overlap cap must demonstrate the miss");
        // Native full overlap of the exact original deep leaf alone verifies
        // the skipped collision without relying on the proposed fix.
        let lone=Solid::new(&load::Soup{tris:vec![b.tris[0]],part:vec![0]});
        let witness=Pair{a:&a,b:&lone,allowed:&[],tol:0.0005}.overlap(pose,0.).expect("deep leaf witness");
        assert!(witness.depth>0.015&&witness.t==0.);
        let (contained,cu)=p.step_swallowed(pose,0.,&mut 16_000_000usize);
        assert!(contained.is_none()&&!cu);
        let (hit,unknown)=through_clip(clip,&moving,&p);
        eprintln!("DOT_ZERO_LENGTH_CAP witness={:?} clip_hit={:?} unknown={:?}",witness,hit,unknown);
        assert!(hit.is_none());assert_eq!(unknown,Some(0.),"omitted static-pose leaf cannot be certified clear");
        assert_eq!(moving_report_choice(hit,unknown,None),(Some(0.),false));
    }

    #[test]
    fn dot_zero_length_clip_cap_preserves_existing_hit_and_equal_unknown(){
        // Legal single-key LINEAR clip as well; zero length is independent
        // of interpolation and the already-fixed terminal STEP path.
        let bytes=fixture(20_000,Some(true),false,&[0.],&[-10.],"LINEAR");
        let (m,a,b)=loaded_zero(&bytes,20_001,false,-10.);
        let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));let pose=moving.b_in_a(0.);
        verify_native_leaf_order(&a,&b,pose,20_000,Some(true),false);
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        let direct=p.overlap(pose,0.).expect("collected first deep leaf");assert!(direct.depth>0.015);
        let (hit,unknown)=through_clip(clip,&moving,&p);
        eprintln!("DOT_ZERO_LENGTH_CAP positive={:?} unknown={:?}",hit,unknown);
        let (first,worst)=hit.expect("preserve confirmed contact after omission");
        for h in [first,worst]{
            assert_eq!(h.t.to_bits(),direct.t.to_bits());
            assert_eq!(h.depth.to_bits(),direct.depth.to_bits());
            assert_eq!(h.at.to_array().map(f64::to_bits),direct.at.to_array().map(f64::to_bits));
        }
        assert_eq!(unknown,Some(0.));
        let (onset,show)=moving_report_choice(hit,unknown,None);
        assert_eq!(onset,Some(0.));assert!(show);
        let u=moving_unknown_finding(&clip.name,"fixed-sheet".into(),"moving-sheet".into(),onset.unwrap(),true);
        assert_eq!(u.kind,"unproven");assert_eq!(u.time,Some(0.));
        assert!(u.what.contains("earliest crossing time is unproven"));
        let (what,_)=moving_crossing_words("fixed-sheet","moving-sheet",worst.depth,onset.is_some(),||panic!("cannot promise proven onset"));
        assert!(what.contains("witness, not a proven onset"));
    }

    #[test]
    fn dot_zero_length_clip_cap_exact_and_last_leaf_overshoot_clear(){
        // Exactly 40,000, and 39,998+3=40,001; every leaf tested, so neither
        // reaching capacity nor the last test overshooting it is omission.
        for (n,three) in [(20_000,false),(19_999,true)]{
            let bytes=fixture(n,None,three,&[0.],&[-10.],"STEP");
            let (m,a,b)=loaded_zero(&bytes,n+if three{1}else{0},true,-10.);
            let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));let pose=moving.b_in_a(0.);
            verify_native_leaf_order(&a,&b,pose,n,None,three);
            let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
            let (h,u)=through_clip(clip,&moving,&p);assert!(h.is_none()&&u.is_none());
        }
    }

    #[test]
    fn dot_zero_length_clip_cap_small_valid_step_and_linear_report(){
        for (how,step) in [("STEP",true),("LINEAR",false)]{
            for (z,crosses) in [(-1.,false),(-10.,true)]{
                let bytes=fixture(2,Some(false),false,&[0.],&[z],how);
                let (m,a,b)=loaded_zero(&bytes,3,step,f64::from(z));let clip=&m.clips[0];
                let moving=Moving::new(&m,clip,None,Some(0));let pose=moving.b_in_a(0.);
                let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};let direct=p.overlap(pose,0.);
                assert_eq!(direct.is_some(),crosses);
                let (h,u)=through_clip(clip,&moving,&p);assert_eq!(h.is_some(),crosses);assert!(u.is_none());
                if let Some((f,w))=h{
                    let d=direct.unwrap();
                    for v in [f,w]{
                        assert_eq!(v.t.to_bits(),d.t.to_bits());
                        assert_eq!(v.depth.to_bits(),d.depth.to_bits());
                        assert_eq!(v.at.to_array().map(f64::to_bits),d.at.to_array().map(f64::to_bits));
                    }
                }
                // Small public-check proof that one-key clips are not skipped.
                let r=check(&bytes,&Options::default()).unwrap();
                let f=r.findings.iter().find(|f|f.kind=="crossing"&&f.clip.as_deref()==Some("terminal"));
                assert_eq!(f.is_some(),crosses);
                if let Some(f)=f {assert_eq!(f.time,Some(0.));assert!(!f.time_is_witness&&f.depth_mm>15.);}
            }
        }
    }
}

#[cfg(test)]
mod dot_continuous_plane_entry_tests {
    use super::*;
    use serde_json::{json,Value};

    // Actual GLB 2.0 FLOAT32 unindexed triangles, two native mesh groups.
    fn cube(x:f32,half:f32)->Vec<f32>{
        let point=|i:usize|[x+[-half,half][i&1],[-half,half][i>>1&1],[-half,half][i>>2&1]];
        let mut v=Vec::new();
        for f in [[0,2,3,1],[4,5,7,6],[0,1,5,4],[2,6,7,3],[0,4,6,2],[1,3,7,5]]{
            for tri in [[f[0],f[1],f[2]],[f[0],f[2],f[3]]]{
                for i in tri{v.extend(point(i));}
            }
        }
        v
    }
    fn glb(closed:bool,shift:f32)->Vec<u8>{
        // Occupied cube A spans x=9..11; B starts at x=14. Open plate's
        // entire y/z silhouette is strictly in the +X face interior.
        let a=cube(10.,1.);
        let b=if closed {cube(14.,0.25)} else {vec![14.,-0.25,-0.25,14.,0.25,-0.25,14.,0.,0.25]};
        let mut bin=Vec::<u8>::new();let mut views=Vec::<Value>::new();let mut acc=Vec::<Value>::new();
        let mut add=|v:&[f32],count:usize,ty:&str,mm:Option<(Value,Value)>|{
            let off=bin.len();for &f in v{bin.extend(f.to_le_bytes());}
            let vi=views.len();views.push(json!({"buffer":0,"byteOffset":off,"byteLength":bin.len()-off}));
            let ai=acc.len();let mut item=json!({"bufferView":vi,"componentType":5126,"count":count,"type":ty});
            if let Some((lo,hi))=mm{item["min"]=lo;item["max"]=hi;}acc.push(item);ai
        };
        let mm=|v:&[f32]|{
            let mut lo=[f32::INFINITY;3];let mut hi=[f32::NEG_INFINITY;3];
            for p in v.chunks_exact(3){for i in 0..3{lo[i]=lo[i].min(p[i]);hi[i]=hi[i].max(p[i]);}}
            (json!(lo),json!(hi))
        };
        let pa=add(&a,a.len()/3,"VEC3",Some(mm(&a)));
        let pb=add(&b,b.len()/3,"VEC3",Some(mm(&b)));
        let input=add(&[0.,1.],2,"SCALAR",Some((json!([0.]),json!([1.]))));
        let output=add(&[0.,0.,0.,shift,0.,0.],2,"VEC3",None);
        let root=json!({
            "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0,1]}],
            "nodes":[{"name":"occupied-cube","mesh":0},{"name":"moving-panel","mesh":1}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":pa},"mode":4}]},
                      {"primitives":[{"attributes":{"POSITION":pb},"mode":4}]}],
            "buffers":[{"byteLength":bin.len()}],"bufferViews":views,"accessors":acc,
            "animations":[{"name":"linear-entry","samplers":[{"input":input,"output":output,"interpolation":"LINEAR"}],
                "channels":[{"sampler":0,"target":{"node":1,"path":"translation"}}]}]
        });
        let mut j=serde_json::to_vec(&root).unwrap();while j.len()%4!=0{j.push(b' ');}
        let total=(12+8+j.len()+8+bin.len())as u32;let mut out=Vec::new();
        out.extend(b"glTF");out.extend(2u32.to_le_bytes());out.extend(total.to_le_bytes());
        out.extend((j.len()as u32).to_le_bytes());out.extend(b"JSON");out.extend(j);
        out.extend((bin.len()as u32).to_le_bytes());out.extend(b"BIN\0");out.extend(bin);
        assert_eq!(out.len(),total as usize);out
    }
    fn loaded(bytes:&[u8],closed:bool,shift:f64)->(Model,Solid,Solid){
        let m=load::load(bytes).expect("actual GLB loader");
        assert_eq!(m.movers.len(),1);assert_eq!(m.soups.len(),2);assert_eq!(m.clips.len(),1);
        let clip=&m.clips[0];assert_eq!(clip.length,1.);assert!(clip.jumps.is_empty());
        let tr=clip.travel[0].as_ref().unwrap();
        assert_eq!(tr.shift.t,vec![0.,1.]);assert_eq!(tr.shift.v,vec![DVec3::ZERO,DVec3::X*shift]);
        assert_eq!(tr.shift.rate,vec![shift.abs()]);assert!(!tr.shift.step);
        let a=Solid::new(&m.soups[0]);let b=Solid::new(&m.soups[1]);
        assert_eq!((a.tris.len(),b.tris.len()),(12,if closed{12}else{1}));
        assert_eq!(a.closed,vec![true]);assert_eq!(b.closed,vec![closed]);
        assert!(View::new(STILL).apart(&a.nodes[0],&b.nodes[0],0.));
        assert!(!a.inside(DVec3::ZERO)&&!b.inside(DVec3::ZERO));
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        assert!(p.overlap(STILL,0.).is_none()&&p.swallowed().is_none());
        (m,a,b)
    }
    fn final_witness(m:&Model,a:&Solid,b:&Solid)->Hit{
        let clip=&m.clips[0];let moving=Moving::new(m,clip,None,Some(0));
        assert_eq!(moving.path,vec![0]);
        let pose=moving.b_in_a(1.);assert_eq!(pose.1,-4.*DVec3::X);
        let v=View::new(pose);
        assert!(!v.apart(&a.nodes[0],&b.nodes[0],0.));
        let mut shifted=load::Soup::default();
        for (tri,&part) in m.soups[1].tris.iter().zip(&m.soups[1].part){
            let t=tri.map(|x|put(pose,x));
            // Analytic cube containment independent of native winding.
            for x in t{
                assert!((x-DVec3::new(10.,0.,0.)).abs().max_element()<=0.25);
                assert!(a.inside(x));
                assert!(a.distance(x,f64::MAX,|_|false)>=0.75-1e-12);
            }
            shifted.tris.push(t);shifted.part.push(part);
        }
        let shifted=Solid::new(&shifted);
        let q=Pair{a,b:&shifted,allowed:&[],tol:0.0005};
        let witness=q.swallowed().expect("stock rest witness on exact transformed final geometry");
        assert!(witness.depth>=0.75-1e-12);
        witness
    }

    #[test]
    fn continuous_open_plane_coplanar_entry_not_false_clear(){
        let bytes=glb(false,-4.);
        let (m,a,b)=loaded(&bytes,false,-4.);
        let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        // Geometry: every point of B has x=14-4t and |y|,|z|<=0.25,
        // so only x=11 outer face can meet it, exactly at t=.75. That
        // contact is entirely coplanar. No side-face crossing is possible.
        assert_eq!(moving.b_in_a(0.75).1,-3.*DVec3::X);
        for t in [0.,0.25,0.5,f64::from_bits(0.75f64.to_bits()-1),0.75,
                  f64::from_bits(0.75f64.to_bits()+1),0.875,1.]{
            let v=View::new(moving.b_in_a(t));
            let tri=v.tri(&b.tris[0]);
            assert!(tri.iter().all(|x|x.y.abs()<=0.25&&x.z.abs()<=0.25));
            let mut touches=0;
            for a in &a.tris{solid::pierce(a,&tri,|_,_|touches+=1);}
            assert_eq!(touches,0,"native edge intersection guard at {t}");
            assert!(p.glance(moving.b_in_a(t),t).is_none());
        }
        let witness=final_witness(&m,&a,&b);
        // Existing exact fixed-pose representative predicate gives an
        // independently bounded positive result, not a new geometry oracle.
        let mut work=STEP_WITNESS_WORK;
        let (fixed,u)=p.step_swallowed(moving.b_in_a(1.),1.,&mut work);
        let fixed=fixed.expect("exact final positive representative");assert!(!u&&fixed.depth>=0.75-1e-12);
        assert_eq!(fixed.depth.to_bits(),witness.depth.to_bits());
        let surface=through_clip_surface(clip,&moving,&p);
        assert!(surface.0.is_none()&&surface.1.is_none(),"surface-only guard must show gap");
        let (hit,unknown)=through_clip(clip,&moving,&p);
        let report=check(&bytes,&Options::default()).unwrap();
        eprintln!("DOT_CONTINUOUS_PLANE witness={:?} bounded={:?} clip_hit={:?} unknown={:?}",witness,fixed,hit,unknown);
        let (first,worst)=hit.expect("continuous fully embedded open panel is not clear");
        assert_eq!(first.t,1.);assert!(first.depth>=0.75-1e-12&&worst.depth>=first.depth);
        // End pose witness is not proof of earliest onset, even though
        // the prior surface-only search returned no explicit uncertainty.
        assert_eq!(unknown,Some(0.));
        let f=report.findings.iter().find(|f|f.kind=="crossing"&&f.clip.as_deref()==Some("linear-entry")).unwrap();
        assert_eq!(f.time,Some(1.));assert!(f.time_is_witness&&f.depth_mm>=750.-1e-9);
        assert!(report.findings.iter().any(|f|f.kind=="unproven"&&f.clip.as_deref()==Some("linear-entry")&&f.time==Some(0.)));
    }

    #[test]
    fn continuous_final_pose_far_and_permitted_are_clear_closed_surface_stays_positive(){
        // A negative open plate stops outside the cube, never enters.
        let bytes=glb(false,-2.5);let (m,a,b)=loaded(&bytes,false,-2.5);
        let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        assert!(View::new(moving.b_in_a(1.)).apart(&a.nodes[0],&b.nodes[0],0.));
        let (h,u)=through_clip_step_budget(clip,&moving,&p,0);assert!(h.is_none()&&u.is_none());
        // Entire contact is within an explicitly allowed zone (including
        // root box); no additional uncertainty even with zero witness budget.
        let bytes=glb(false,-4.);let (m,a,b)=loaded(&bytes,false,-4.);
        let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
        let allow=[Allowed{on_b:false,near:DVec3::new(10.,0.,0.),axis:None,within:3.}];
        let p=Pair{a:&a,b:&b,allowed:&allow,tol:0.0005};
        let (h,u)=through_clip_step_budget(clip,&moving,&p,0);assert!(h.is_none()&&u.is_none());
        // Ordinary closed object crosses the surface during movement;
        // existing surface witness stays valid, no final-coverage fallback.
        let bytes=glb(true,-4.);let (m,a,b)=loaded(&bytes,true,-4.);
        let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        assert!(final_witness(&m,&a,&b).depth>=0.75-1e-12);
        let (h,u)=through_clip_step_budget(clip,&moving,&p,0);
        assert!(h.is_some_and(|(f,w)|f.t>0.&&f.t<1.&&f.depth>p.tol&&w.depth>=f.depth));
        assert!(u.is_none());
    }

    #[test]
    fn continuous_open_final_pose_exhausted_budget_not_clear(){
        let bytes=glb(false,-4.);let (m,a,b)=loaded(&bytes,false,-4.);
        let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        assert!(final_witness(&m,&a,&b).depth>=0.75-1e-12);
        let (h,u)=through_clip_step_budget(clip,&moving,&p,0);
        assert!(h.is_none());assert_eq!(u,Some(1.),"budget-refused exact final pose must not certify clear");
    }

    #[test]
    fn dot_transient_plane_entry_through_and_out_not_false_clear(){
        // Same verified real GLB builder as the final-containment fixture,
        // two FLOAT32 LINEAR keys; completely transits occupied volume.
        let bytes=glb(false,-6.);
        let (m,a,b)=loaded(&bytes,false,-6.);
        let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
        assert_eq!(moving.path,vec![0]);
        assert!(View::new(moving.b_in_a(0.)).apart(&a.nodes[0],&b.nodes[0],0.));
        assert!(View::new(moving.b_in_a(1.)).apart(&a.nodes[0],&b.nodes[0],0.));
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        // x(t)=14-6t, y/z strictly within cube face. At t=.5 crosses
        // +X face (x=11) and at 5/6 crosses -X face (x=9), both coplanar.
        assert_eq!(moving.b_in_a(0.5).1,-3.*DVec3::X);
        assert!((moving.b_in_a(5./6.).1.x+5.).abs()<1e-12);
        for t in [0.,0.25,f64::from_bits(0.5f64.to_bits()-1),0.5,
            f64::from_bits(0.5f64.to_bits()+1),0.625,2./3.,0.75,5./6.,0.875,1.]{
            let v=View::new(moving.b_in_a(t));
            let tri=v.tri(&b.tris[0]);
            assert!(tri.iter().all(|x|x.y.abs()<=0.25&&x.z.abs()<=0.25));
            let mut contacts=0;
            for tri_a in &a.tris {solid::pierce(tri_a,&tri,|_,_|contacts+=1);}
            assert_eq!(contacts,0,"no edge piercing at {t}");
            assert!(p.glance(moving.b_in_a(t),t).is_none());
        }
        let t=2./3.;
        let pose=moving.b_in_a(t);
        assert!((pose.1.x+4.).abs()<1e-12);
        let mut shifted=load::Soup::default();
        for (tri,&part) in m.soups[1].tris.iter().zip(&m.soups[1].part){
            let tri=tri.map(|x|put(pose,x));
            for x in tri{
                assert!((x-DVec3::new(10.,0.,0.)).abs().max_element()<=0.25+1e-12);
                assert!(a.inside(x));assert!(a.distance(x,f64::MAX,|_|false)>=0.75-1e-12);
            }
            shifted.tris.push(tri);shifted.part.push(part);
        }
        let shifted=Solid::new(&shifted);
        let q=Pair{a:&a,b:&shifted,allowed:&[],tol:0.0005};
        let witness=q.swallowed().expect("independent transformed native rest containment");
        assert!(witness.depth>=0.75-1e-12);
        let mut work=STEP_WITNESS_WORK;
        let (fixed,u)=p.step_swallowed(pose,t,&mut work);
        assert!(fixed.is_some_and(|h|h.depth>=0.75-1e-12)&&!u);
        // Eighth repair checks only the final pose when no surface witness.
        // Final native exact query itself is clear, and both endpoints are apart.
        let (end,end_u)=p.step_swallowed(moving.b_in_a(1.),1.,&mut work);
        assert!(end.is_none()&&!end_u);
        let surface=through_clip_surface(clip,&moving,&p);
        assert!(surface.0.is_none()&&surface.1.is_none());
        let (hit,unknown)=through_clip(clip,&moving,&p);
        let report=check(&bytes,&Options::default()).unwrap();
        eprintln!("DOT_TRANSIENT_PLANE independent={:?} clip_hit={:?} unknown={:?}",witness,hit,unknown);
        let (first,worst)=hit.expect("fully embedded intermediate pose must not be false clear");
        // Endpoint x14→8: conservative root contact interval [1/2,5/6];
        // its midpoint is 2/3, up to one last-bit rounding of arithmetic.
        assert!((first.t-t).abs()<1e-12);
        assert!(first.depth>=0.75-1e-12&&worst.depth>=first.depth);
        let mut work=STEP_WITNESS_WORK;
        let direct=p.step_swallowed(moving.b_in_a(first.t),first.t,&mut work).0.unwrap();
        assert_eq!(first.t.to_bits(),direct.t.to_bits());
        assert_eq!(first.depth.to_bits(),direct.depth.to_bits());
        assert_eq!(first.at.to_array().map(f64::to_bits),direct.at.to_array().map(f64::to_bits));
        assert_eq!(unknown,Some(0.));
        let f=report.findings.iter().find(|f|f.kind=="crossing"&&f.clip.as_deref()==Some("linear-entry")).unwrap();
        assert_eq!(f.time.unwrap().to_bits(),first.t.to_bits());
        assert!(f.time_is_witness&&f.depth_mm>=750.-1e-9);
        assert!(report.findings.iter().any(|f|f.kind=="unproven"&&f.clip.as_deref()==Some("linear-entry")&&f.time==Some(0.)));
    }

    #[test]
    fn dot_transient_plane_entry_budget_and_existing_controls(){
        // Same real x14→8 case: refuse an interior exact representative
        // under explicit budget zero without fabricating a positive.
        let bytes=glb(false,-6.);let (m,a,b)=loaded(&bytes,false,-6.);
        let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        let (h,u)=through_clip_step_budget(clip,&moving,&p,0);
        assert!(h.is_none());assert!(u.is_some_and(|t|(t-2./3.).abs()<1e-12));
        // The same transit is explicitly allowed across the entire occupied
        // cube and panel root. No new uncertainty even with budget zero.
        let allow=[Allowed{on_b:false,near:DVec3::new(10.,0.,0.),axis:None,within:3.}];
        let p=Pair{a:&a,b:&b,allowed:&allow,tol:0.0005};
        let (h,u)=through_clip_step_budget(clip,&moving,&p,0);assert!(h.is_none()&&u.is_none());
        // Both endpoint boxes apart but swept root interval empty.
        let bytes=glb(false,-2.5);let (m,a,b)=loaded(&bytes,false,-2.5);
        let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        let (h,u)=through_clip_step_budget(clip,&moving,&p,0);assert!(h.is_none()&&u.is_none());
        // Existing closed-body continuous surface path still finds an actual
        // collision on the through-and-out transit without interior budget.
        let bytes=glb(true,-6.);let (m,a,b)=loaded(&bytes,true,-6.);
        let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        let (h,u)=through_clip_step_budget(clip,&moving,&p,0);
        assert!(h.is_some_and(|(f,w)|f.t>0.&&f.t<1.&&f.depth>p.tol&&w.depth>=f.depth));assert!(u.is_none());
    }

    // Repack the real fixture's JSON and BIN for two further geometry tests.
    // This deliberately uses native load afterward, never fabricates Model.
    fn transient_variant(reverse:bool,offcenter:bool)->Vec<u8>{
        use serde_json::json;
        let bytes=glb(false,if reverse {6.} else {-6.});
        let n=u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let mut root:serde_json::Value=serde_json::from_slice(&bytes[20..20+n]).unwrap();
        let mut bin=bytes[20+n+8..].to_vec();
        if reverse {root["animations"][0]["channels"][0]["target"]["node"]=json!(0);}
        if offcenter {
            let acc=root["meshes"][1]["primitives"][0]["attributes"]["POSITION"].as_u64().unwrap()as usize;
            let view=root["accessors"][acc]["bufferView"].as_u64().unwrap()as usize;
            let off=root["bufferViews"][view]["byteOffset"].as_u64().unwrap()as usize;
            let pts=[14f32,0.9,1.3,14.,1.3,0.9,14.,1.3,1.3];
            for (i,f) in pts.into_iter().enumerate(){bin[off+4*i..off+4*i+4].copy_from_slice(&f.to_le_bytes());}
            root["accessors"][acc]["min"]=json!([14.,0.9f32,0.9f32]);
            root["accessors"][acc]["max"]=json!([14.,1.3f32,1.3f32]);
        }
        let mut j=serde_json::to_vec(&root).unwrap();while j.len()%4!=0{j.push(b' ');}
        let total=(12+8+j.len()+8+bin.len())as u32;
        let mut out=Vec::new();out.extend(b"glTF");out.extend(2u32.to_le_bytes());out.extend(total.to_le_bytes());
        out.extend((j.len()as u32).to_le_bytes());out.extend(b"JSON");out.extend(j);
        out.extend((bin.len()as u32).to_le_bytes());out.extend(b"BIN\0");out.extend(bin);
        assert_eq!(out.len(),total as usize);out
    }

    #[test]
    fn dot_transient_plane_entry_reverse_motion_and_offcenter_root_false_positive_guard(){
        // Root box overlap alone is not penetration. The whole off-center
        // triangle has y+z >=2.2 (cube has y+z<=2), so the exact swept
        // root overlap produces no actual containment witness.
        let bytes=transient_variant(false,true);
        let (m,a,b)=loaded(&bytes,false,-6.);
        let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
        assert!(b.tris.iter().flatten().all(|x|x.y+x.z>2.1));
        let t=2./3.;let pose=moving.b_in_a(t);
        assert!(!View::new(pose).apart(&a.nodes[0],&b.nodes[0],0.));
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        let mut work=STEP_WITNESS_WORK;
        let (h,u)=p.step_swallowed(pose,t,&mut work);assert!(h.is_none()&&!u);
        let (h,u)=through_clip(clip,&moving,&p);assert!(h.is_none()&&u.is_none());

        // Reverse which physical group is animated: cube +6m through
        // fixed open panel, native grouping puts A=open, B=closed.
        let bytes=transient_variant(true,false);
        let m=load::load(&bytes).unwrap();
        assert_eq!(m.movers.len(),1);assert_eq!(m.movers[0].name,"occupied-cube");
        let clip=&m.clips[0];assert!(clip.jumps.is_empty());assert_eq!(clip.length,1.);
        assert_eq!(clip.travel[0].as_ref().unwrap().shift.v,vec![DVec3::ZERO,6.*DVec3::X]);
        let a=Solid::new(&m.soups[0]);let b=Solid::new(&m.soups[1]);
        assert_eq!(a.closed,vec![false]);assert_eq!(b.closed,vec![true]);
        let moving=Moving::new(&m,clip,None,Some(0));assert_eq!(moving.path,vec![0]);
        assert!(View::new(moving.b_in_a(0.)).apart(&a.nodes[0],&b.nodes[0],0.));
        assert!(View::new(moving.b_in_a(1.)).apart(&a.nodes[0],&b.nodes[0],0.));
        let pose=moving.b_in_a(t);
        let shifted=Solid::new(&load::Soup{tris:m.soups[1].tris.iter().map(|tri|tri.map(|x|put(pose,x))).collect(),part:m.soups[1].part.clone()});
        let q=Pair{a:&a,b:&shifted,allowed:&[],tol:0.0005};
        let independent=q.swallowed().expect("reverse physical mover exact inside witness");
        assert!(independent.depth>=0.75-1e-12);
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        assert!(p.glance(pose,t).is_none());
        let (surface,u)=through_clip_surface(clip,&moving,&p);assert!(surface.is_none()&&u.is_none());
        let (h,u)=through_clip(clip,&moving,&p);
        eprintln!("DOT_TRANSIENT_REVERSE independent={:?} hit={:?} unknown={:?}",independent,h,u);
        let (f,w)=h.expect("reverse moving closed body transiently contains panel");
        assert!((f.t-t).abs()<1e-12&&f.depth>=0.75-1e-12&&w.depth>=f.depth);
        assert_eq!(u,Some(0.));
    }

    fn gap_glb(reverse:bool,offcenter:bool,rotated:bool)->Vec<u8>{
        // Occupied cube A spans x=9..11; B starts at x=14. Open plate's
        // entire y/z silhouette is strictly in the +X face interior.
        let mut a=cube(7.,1.);a.extend(cube(13.,1.));
        let b=if offcenter{vec![16.,0.9,1.3,16.,1.3,0.9,16.,1.3,1.3]}else{vec![16.,-0.25,-0.25,16.,0.25,-0.25,16.,0.,0.25]};let shift=if reverse{12.}else{-12.};
        let mut bin=Vec::<u8>::new();let mut views=Vec::<Value>::new();let mut acc=Vec::<Value>::new();
        let mut add=|v:&[f32],count:usize,ty:&str,mm:Option<(Value,Value)>|{
            let off=bin.len();for &f in v{bin.extend(f.to_le_bytes());}
            let vi=views.len();views.push(json!({"buffer":0,"byteOffset":off,"byteLength":bin.len()-off}));
            let ai=acc.len();let mut item=json!({"bufferView":vi,"componentType":5126,"count":count,"type":ty});
            if let Some((lo,hi))=mm{item["min"]=lo;item["max"]=hi;}acc.push(item);ai
        };
        let mm=|v:&[f32]|{
            let mut lo=[f32::INFINITY;3];let mut hi=[f32::NEG_INFINITY;3];
            for p in v.chunks_exact(3){for i in 0..3{lo[i]=lo[i].min(p[i]);hi[i]=hi[i].max(p[i]);}}
            (json!(lo),json!(hi))
        };
        let pa=add(&a,a.len()/3,"VEC3",Some(mm(&a)));
        let pb=add(&b,b.len()/3,"VEC3",Some(mm(&b)));
        let input=add(&[0.,1.],2,"SCALAR",Some((json!([0.]),json!([1.]))));
        let output=add(&[0.,0.,0.,shift,0.,0.],2,"VEC3",None);
        let mut root=json!({
            "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0,1]}],
            "nodes":[{"name":"occupied-cube","mesh":0},{"name":"moving-panel","mesh":1}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":pa},"mode":4}]},
                      {"primitives":[{"attributes":{"POSITION":pb},"mode":4}]}],
            "buffers":[{"byteLength":bin.len()}],"bufferViews":views,"accessors":acc,
            "animations":[{"name":"gap-transit","samplers":[{"input":input,"output":output,"interpolation":"LINEAR"}],
                "channels":[{"sampler":0,"target":{"node":(if reverse{0}else{1}),"path":"translation"}}]}]
        });
        if rotated {
            let q=[(std::f64::consts::PI/8.).sin(),0.,0.,(std::f64::consts::PI/8.).cos()];
            root["nodes"].as_array_mut().unwrap().push(json!({"name":"static-45-degree-parent","children":[0,1],"rotation":q}));
            root["scenes"][0]["nodes"]=json!([2]);
        }
        let mut j=serde_json::to_vec(&root).unwrap();while j.len()%4!=0{j.push(b' ');}
        let total=(12+8+j.len()+8+bin.len())as u32;let mut out=Vec::new();
        out.extend(b"glTF");out.extend(2u32.to_le_bytes());out.extend(total.to_le_bytes());
        out.extend((j.len()as u32).to_le_bytes());out.extend(b"JSON");out.extend(j);
        out.extend((bin.len()as u32).to_le_bytes());out.extend(b"BIN\0");out.extend(bin);
        assert_eq!(out.len(),total as usize);out
    }

    fn gap_transit_oracle(reverse:bool)->(Vec<u8>,Model,Solid,Solid){
        let bytes=gap_glb(reverse,false,false);let m=load::load(&bytes).expect("real GLB");
        assert_eq!(m.soups.len(),2);assert_eq!(m.movers.len(),1);
        assert_eq!(m.clips.len(),1);let clip=&m.clips[0];assert_eq!(clip.length,1.);assert!(clip.jumps.is_empty());
        let tr=clip.travel[0].as_ref().unwrap();
        assert_eq!(tr.shift.t,vec![0.,1.]);assert_eq!(tr.shift.v,vec![DVec3::ZERO,DVec3::X*(if reverse{12.}else{-12.})]);
        let a=Solid::new(&m.soups[0]);let b=Solid::new(&m.soups[1]);
        if reverse{assert_eq!(a.closed,vec![false]);assert_eq!(b.closed,vec![true,true]);assert_eq!((a.tris.len(),b.tris.len()),(1,24));}
        else{assert_eq!(a.closed,vec![true,true]);assert_eq!(b.closed,vec![false]);assert_eq!((a.tris.len(),b.tris.len()),(24,1));}
        let moving=Moving::new(&m,clip,None,Some(0));assert_eq!(moving.path,vec![0]);
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        assert!(View::new(moving.b_in_a(0.)).apart(&a.nodes[0],&b.nodes[0],0.));
        assert!(View::new(moving.b_in_a(1.)).apart(&a.nodes[0],&b.nodes[0],0.));
        let mid=slide_interior_sample(clip,&moving,&p,moving.b_in_a(1.)).unwrap();
        assert!((mid-0.5).abs()<1e-12);
        let mut work=STEP_WITNESS_WORK;
        let (h,u)=p.step_swallowed(moving.b_in_a(mid),mid,&mut work);
        assert!(h.is_none()&&!u,"gap midpoint not an actual witness");
        for t in [0.,1./6.,0.25,1./3.,0.5,2./3.,0.75,5./6.,1.]{
            let view=View::new(moving.b_in_a(t));let mut contacts=0;
            for ta in &a.tris{for tb in &b.tris{solid::pierce(ta,&view.tri(tb),|_,_|contacts+=1);}}
            assert_eq!(contacts,0,"no surface piercing at {t}");
            assert!(p.glance(moving.b_in_a(t),t).is_none());
        }
        for t in [0.25,0.75]{
            let pose=moving.b_in_a(t);
            let shifted=Solid::new(&load::Soup{tris:m.soups[1].tris.iter().map(|tri|tri.map(|x|put(pose,x))).collect(),part:m.soups[1].part.clone()});
            let q=Pair{a:&a,b:&shifted,allowed:&[],tol:0.0005};
            let independent=q.swallowed().expect("independent transformed actual GLB native rest containment");
            assert!(independent.depth>=0.75-1e-12);
            let mut work=STEP_WITNESS_WORK;
            let (direct,u)=p.step_swallowed(pose,t,&mut work);
            assert!(direct.is_some_and(|x|x.depth>=0.75-1e-12)&&!u);
        }
        let surface=through_clip_surface(clip,&moving,&p);assert!(surface.0.is_none()&&surface.1.is_none(),"surface-only path misses coplanar transient");
        (bytes,m,a,b)
    }

    #[test]
    fn dot_component_gap_oracle_controls(){
        for reverse in [false,true]{let _=gap_transit_oracle(reverse);}
    }

    #[test]
    fn dot_component_gap_transit_not_false_clear(){
        for reverse in [false,true]{
            let (bytes,m,a,b)=gap_transit_oracle(reverse);
            let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
            let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
            let (hit,u)=through_clip(clip,&moving,&p);
            let (first,worst)=hit.expect("component gap: actual embedded pose missed by root midpoint");
            assert!((first.t-0.25).abs()<1e-12);
            assert!(first.depth>=0.75-1e-12&&worst.depth>=first.depth);
            assert_eq!(u,Some(0.0));
            let mut work=STEP_WITNESS_WORK;
            let (h,v)=p.step_swallowed(moving.b_in_a(first.t),first.t,&mut work);
            let direct=h.unwrap();assert!(!v);
            assert_eq!(first.t.to_bits(),direct.t.to_bits());
            assert_eq!(first.depth.to_bits(),direct.depth.to_bits());
            assert_eq!(first.at.to_array().map(f64::to_bits),direct.at.to_array().map(f64::to_bits));
            let r=check(&bytes,&Options::default()).unwrap();
            let f=r.findings.iter().find(|f|f.kind=="crossing"&&f.clip.as_deref()==Some("gap-transit")).expect("public report");
            assert_eq!(f.time.unwrap().to_bits(),first.t.to_bits());assert!(f.time_is_witness);
            assert!(r.findings.iter().any(|f|f.kind=="unproven"&&f.clip.as_deref()==Some("gap-transit")&&f.time==Some(0.)));
        }
    }

    #[test]
    fn dot_component_gap_no_false_positive_and_existing_budget(){
        for reverse in [false,true]{
            for rotated in [false,true]{
            let bytes=gap_glb(reverse,true,rotated);let m=load::load(&bytes).unwrap();
            let a=Solid::new(&m.soups[0]);let b=Solid::new(&m.soups[1]);let clip=&m.clips[0];
            let moving=Moving::new(&m,clip,None,Some(0));let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
            // The unrotated off-center panel overlaps the root AABB but is
            // geometrically outside both cubes. A 45-degree static X rotation
            // separates even their AABBs: panel z'=(y+z)/sqrt(2) >= 1.55,
            // cube max z'=sqrt(2). Motion is still along X in both directions.
            let predicted=slide_interior_sample(clip,&moving,&p,moving.b_in_a(1.));
            if rotated {
                let(open,closed)=if reverse{(&a,&b)}else{(&b,&a)};
                let lo=open.tris.iter().flatten().map(|p|p.z).fold(f64::INFINITY,f64::min);
                let hi=closed.tris.iter().flatten().map(|p|p.z).fold(f64::NEG_INFINITY,f64::max);
                assert!(lo>hi+0.1,"rotated geometry should be provably apart: {lo} vs {hi}");
                assert!(predicted.is_none(),"no root interval after rotation");
                for t in [0.,0.5,1.] {
                    assert!(View::new(moving.b_in_a(t)).apart(&a.nodes[0],&b.nodes[0],0.));
                }
                let mut work=STEP_WITNESS_WORK;
                let(h,u)=p.step_swallowed(moving.b_in_a(0.5),0.5,&mut work);
                assert!(h.is_none()&&!u);assert_eq!(work,STEP_WITNESS_WORK);
                eprintln!("DOT_COMPONENT_OFFCENTER reverse={} rotated=true predictor=refused z_gap={}",reverse,lo-hi);
            }else{
                let mid=predicted.expect("unrotated root AABBs overlap");
                assert!((mid-0.5).abs()<1e-12);assert!(!View::new(moving.b_in_a(mid)).apart(&a.nodes[0],&b.nodes[0],0.));
                eprintln!("DOT_COMPONENT_OFFCENTER reverse={} rotated=false predictor=admitted t={}",reverse,mid);
            }
            let (h,u)=through_clip(clip,&moving,&p);assert!(h.is_none()&&u.is_none());
            }
            let (_,m,a,b)=gap_transit_oracle(reverse);let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
            let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
            let (h,u)=through_clip_step_budget(clip,&moving,&p,0);assert!(h.is_none());assert!(u.is_some_and(|t|(t-0.5).abs()<1e-12));
            // Explicit whole-root allowance is respected for all poses, even zero budget.
            let allow=[Allowed{on_b:false,near:DVec3::new(10.,0.,0.),axis:None,within:30.}];
            let p=Pair{allowed:&allow,..p};let (h,u)=through_clip_step_budget(clip,&moving,&p,0);assert!(h.is_none()&&u.is_none());
            let (h,u)=through_clip(clip,&moving,&p);assert!(h.is_none()&&u.is_none());
        }
    }

    #[test]
    fn dot_component_gap_planner_bounds_budget_and_cap(){
        for reverse in [false,true]{
            let (_,m,a,b)=gap_transit_oracle(reverse);let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
            let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};let end=moving.b_in_a(1.);
            let closed=if reverse{&b}else{&a};let mut work=1;
            assert!(closed_component_boxes(closed,&mut work,1).is_none());assert_eq!(work,0);
            let mut work=STEP_WITNESS_WORK;
            let (times,n)=component_slide_times(clip,&moving,&p,end,0.5,&mut work).unwrap();
            assert_eq!(n,2);assert!((times[0]-0.25).abs()<1e-12&&(times[1]-0.75).abs()<1e-12);
            assert!(STEP_WITNESS_WORK-work<=2*COMPONENT_BOX_VISITS);
            let prep=STEP_WITNESS_WORK-work;
            let mut work=0;let (h,u)=component_interior_witness(clip,&moving,&p,end,0.5,&mut work);
            assert!(h.is_none()&&u.is_none());assert_eq!(work,0);
            let mut work=10;let (h,u)=component_interior_witness(clip,&moving,&p,end,0.5,&mut work);
            assert!(h.is_none()&&u.is_none()&&work<=10,"optional reservation refusal must not invent uncertainty");
            assert_eq!(component_query_bound(&p),189);
            let mut work=STEP_WITNESS_WORK;let(h,u)=component_interior_witness(clip,&moving,&p,end,0.5,&mut work);
            assert!(h.is_some_and(|x|(x.t-0.25).abs()<1e-12&&x.depth>=0.75-1e-12));assert_eq!(u,Some(0.));
            assert!(STEP_WITNESS_WORK-work<=2*COMPONENT_BOX_VISITS+4*component_query_bound(&p));
            eprintln!("DOT_COMPONENT_GAP_WORK reverse={} prep_nodes={} retained={} bound={} total_planner_and_query_work={}",reverse,prep,n,component_query_bound(&p),STEP_WITNESS_WORK-work);
        }
    }

    #[test]
    fn dot_component_gap_synthetic_tree_exact_visit_cap(){
        // Test-only tree metadata with two alternating component IDs. Every
        // nonleaf is MIXED, so native preorder DFS must visit exactly 2N-1.
        fn tree(n:u32,start:u32,out:&mut Vec<solid::Node>){
            out.push(solid::Node{mid:DVec3::ZERO,half:DVec3::ONE,radius:3f64.sqrt(),start,count:n,
                piece:if n==1{start%2}else{solid::MIXED}});
            if n>1{let left=n/2;tree(left,start,out);tree(n-left,start+left,out);}
        }
        for leaf_count in [128u32,129]{
            let mut s=Solid::default();s.closed=vec![true,true];s.first=vec![0,1];
            s.tris=vec![[DVec3::ZERO;3];leaf_count as usize];
            tree(leaf_count,0,&mut s.nodes);let mut work=256;
            let b=closed_component_boxes(&s,&mut work,COMPONENT_BOX_VISITS);
            if leaf_count==128{assert!(b.is_some());assert_eq!(work,1);}else{assert!(b.is_none());assert_eq!(work,0);}
            s.closed.resize(9,true);s.first.resize(9,0);let mut work=256;
            assert!(closed_component_boxes(&s,&mut work,COMPONENT_BOX_VISITS).is_none());assert_eq!(work,256);
        }
    }

    #[test]
    fn dot_component_gap_exact_four_candidate_cap(){
        let (_,m,_a,b)=gap_transit_oracle(false);let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
        // Six disjoint actual cube meshes; geometry tree built natively; no
        // need to fabricate a model or to call an expensive containment query.
        let a_tris= [6.5f32,8.,9.5,11.,12.5,14.].into_iter().flat_map(|x|{
            cube(x,0.25).chunks_exact(9).map(|v|std::array::from_fn(|i|DVec3::new(v[i*3] as f64,v[i*3+1] as f64,v[i*3+2] as f64))).collect::<Vec<[DVec3;3]>>()
        }).collect::<Vec<_>>();
        let a=Solid::new(&load::Soup{part:vec![0;a_tris.len()],tris:a_tris});assert_eq!(a.closed,vec![true;6]);
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};let mut work=STEP_WITNESS_WORK;
        let (times,n)=component_slide_times(clip,&moving,&p,moving.b_in_a(1.),0.5,&mut work).unwrap();
        assert_eq!(n,4);
        for (t,x) in times.into_iter().zip([14.,12.5,11.,9.5]){assert!((t-(16.-x)/12.).abs()<1e-12);}
        assert!(STEP_WITNESS_WORK-work<=2*COMPONENT_BOX_VISITS);
    }

    fn ray_u_glb(reverse:bool,negative:bool)->Vec<u8>{
        let a=ray_u_mesh();
        // First point deliberately lies strictly within an exposed face's grid square,
        // not on a cell edge or face diagonal. Negative transit crosses the gap in Z.
        let b=if negative {vec![10.125,0.25,2.,10.25,0.375,2.,10.375,0.125,2.]}
            else {vec![16.,0.125,0.25,16.,0.375,0.25,16.,0.25,0.375]};
        let sign=if reverse{1.}else{-1.};
        let shift=if negative{[0.,0.,4.*sign]}else{[12.*sign,0.,0.]};
        let mut bin=Vec::<u8>::new();let mut views=Vec::<Value>::new();let mut acc=Vec::<Value>::new();
        let mut add=|v:&[f32],count:usize,ty:&str,mm:Option<(Value,Value)>|{
            let off=bin.len();for &f in v{bin.extend(f.to_le_bytes());}
            let vi=views.len();views.push(json!({"buffer":0,"byteOffset":off,"byteLength":bin.len()-off}));
            let ai=acc.len();let mut item=json!({"bufferView":vi,"componentType":5126,"count":count,"type":ty});
            if let Some((lo,hi))=mm{item["min"]=lo;item["max"]=hi;}acc.push(item);ai
        };
        let mm=|v:&[f32]|{
            let mut lo=[f32::INFINITY;3];let mut hi=[f32::NEG_INFINITY;3];
            for p in v.chunks_exact(3){for i in 0..3{lo[i]=lo[i].min(p[i]);hi[i]=hi[i].max(p[i]);}}
            (json!(lo),json!(hi))
        };
        let pa=add(&a,a.len()/3,"VEC3",Some(mm(&a)));
        let pb=add(&b,b.len()/3,"VEC3",Some(mm(&b)));
        let input=add(&[0.,1.],2,"SCALAR",Some((json!([0.]),json!([1.]))));
        let output=add(&[0.,0.,0.,shift[0],shift[1],shift[2]],2,"VEC3",None);
        let root=json!({
            "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0,1]}],
            "nodes":[{"name":"u-enclosure","mesh":0},{"name":"moving-panel","mesh":1}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":pa},"mode":4}]},
                      {"primitives":[{"attributes":{"POSITION":pb},"mode":4}]}],
            "buffers":[{"byteLength":bin.len()}],"bufferViews":views,"accessors":acc,
            "animations":[{"name":"u-transit","samplers":[{"input":input,"output":output,"interpolation":"LINEAR"}],
                "channels":[{"sampler":0,"target":{"node":(if reverse{0}else{1}),"path":"translation"}}]}]
        });
        let mut j=serde_json::to_vec(&root).unwrap();while j.len()%4!=0{j.push(b' ');}
        let total=(12+8+j.len()+8+bin.len())as u32;let mut out=Vec::new();
        out.extend(b"glTF");out.extend(2u32.to_le_bytes());out.extend(total.to_le_bytes());
        out.extend((j.len()as u32).to_le_bytes());out.extend(b"JSON");out.extend(j);
        out.extend((bin.len()as u32).to_le_bytes());out.extend(b"BIN\0");out.extend(bin);
        assert_eq!(out.len(),total as usize);out
    }

    fn ray_u_mesh()->Vec<f32>{
        let mut cells=std::collections::BTreeSet::new();
        for x in 6..14 { for y in -1..3 {for z in -1..1 {
            if x<8 || x>=12 || y>=2 {cells.insert([x,y,z]);}
        }}}
        assert_eq!(cells.len(),40);
        let mut tris=vec![];
        for &c in &cells {for axis in 0..3 { for sign in [-1,1] {
            let mut neighbor=c;neighbor[axis]+=sign;
            if cells.contains(&neighbor){continue;}
            let mut a=c;if sign>0{a[axis]+=1;}
            let (u,v)=((axis+1)%3,(axis+2)%3);
            let mut b=a;b[u]+=1;
            let mut d=a;d[v]+=1;
            let mut e=b;e[v]+=1;
            // u cross v points in +axis for all cyclic axes; reverse negative faces.
            let faces=if sign>0{[[a,b,e],[a,e,d]]}else{[[a,e,b],[a,d,e]]};
            for face in faces{for point in face{tris.extend(point.map(|x|x as f32));}}
        }}}
        assert_eq!(tris.len(),200*9);
        tris
    }

    fn ray_u_oracle(reverse:bool,negative:bool)->(Vec<u8>,Model,Solid,Solid){
        let bytes=ray_u_glb(reverse,negative);let m=load::load(&bytes).expect("real U GLB");
        assert_eq!(m.soups.len(),2);assert_eq!(m.movers.len(),1);assert_eq!(m.clips.len(),1);
        let clip=&m.clips[0];assert_eq!(clip.length,1.);assert!(clip.jumps.is_empty());
        let a=Solid::new(&m.soups[0]);let b=Solid::new(&m.soups[1]);
        let(open,closed)=if reverse{(&a,&b)}else{(&b,&a)};
        assert_eq!(closed.closed,vec![true]);assert_eq!(closed.tris.len(),200);assert_eq!(closed.nodes.len(),399);assert_eq!(closed.nodes[0].piece,0);
        assert_eq!(open.closed,vec![false]);assert_eq!(open.tris.len(),1);
        let moving=Moving::new(&m,clip,None,Some(0));assert_eq!(moving.path,vec![0]);
        let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};
        for t in [0.,1.]{assert!(View::new(moving.b_in_a(t)).apart(&a.nodes[0],&b.nodes[0],0.));}
        let mid=slide_interior_sample(clip,&moving,&p,moving.b_in_a(1.)).unwrap();assert!((mid-0.5).abs()<1e-12);
        assert!(!View::new(moving.b_in_a(mid)).apart(&a.nodes[0],&b.nodes[0],0.));
        let mut work=STEP_WITNESS_WORK;let (h,u)=p.step_swallowed(moving.b_in_a(mid),mid,&mut work);assert!(h.is_none()&&!u);
        assert!(component_slide_times(clip,&moving,&p,moving.b_in_a(1.),mid,&mut work).is_none(),"single component predictor refuses");
        for t in [0.25,0.75]{
            let pose=moving.b_in_a(t);let shifted=Solid::new(&load::Soup{tris:m.soups[1].tris.iter().map(|tri|tri.map(|x|put(pose,x))).collect(),part:m.soups[1].part.clone()});
            let q=Pair{a:&a,b:&shifted,allowed:&[],tol:0.0005};let independent=q.swallowed();
            let mut work=STEP_WITNESS_WORK;let (direct,uncertain)=p.step_swallowed(pose,t,&mut work);
            assert!(!uncertain);assert!(p.glance(pose,t).is_none());
            if negative {assert!(direct.is_none()&&independent.is_none());}
            else{assert!(independent.is_some_and(|x|x.depth>=0.5));assert!(direct.is_some_and(|x|x.depth>=0.5));}
        }
        let (h,u)=through_clip_surface(clip,&moving,&p);assert!(h.is_none()&&u.is_none(),"coplanar/no surface-only witness");
        (bytes,m,a,b)
    }

    #[test]
    fn dot_ray_u_oracle_controls(){for reverse in [false,true]{for negative in [false,true]{let _=ray_u_oracle(reverse,negative);}}}

    #[test]
    fn dot_ray_u_transit_not_false_clear(){
        for reverse in [false,true]{
            let (bytes,m,a,b)=ray_u_oracle(reverse,false);let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
            let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};let (h,u)=through_clip(clip,&moving,&p);
            let (first,worst)=h.expect("U-shaped connected enclosure: actual interior witness missed by root/component midpoint");
            assert!((first.t-0.25).abs()<1e-12&&first.depth>=0.5&&worst.depth>=first.depth);assert_eq!(u,Some(0.));
            let mut work=STEP_WITNESS_WORK;let(direct,unproven)=p.step_swallowed(moving.b_in_a(first.t),first.t,&mut work);assert!(!unproven);
            let d=direct.unwrap();assert_eq!(first.t.to_bits(),d.t.to_bits());assert_eq!(first.depth.to_bits(),d.depth.to_bits());assert_eq!(first.at.to_array().map(f64::to_bits),d.at.to_array().map(f64::to_bits));
            let r=check(&bytes,&Options::default()).unwrap();let f=r.findings.iter().find(|f|f.kind=="crossing"&&f.clip.as_deref()==Some("u-transit")).expect("public report");
            assert_eq!(f.time.unwrap().to_bits(),first.t.to_bits());assert!(f.time_is_witness);assert!(r.findings.iter().any(|f|f.kind=="unproven"&&f.clip.as_deref()==Some("u-transit")&&f.time==Some(0.)));
        }
    }

    #[test]
    fn dot_ray_u_gap_and_budget_controls(){
        for reverse in [false,true]{
            let (_,m,a,b)=ray_u_oracle(reverse,true);let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
            let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};let(h,u)=through_clip(clip,&moving,&p);assert!(h.is_none()&&u.is_none());
            let (_,m,a,b)=ray_u_oracle(reverse,false);let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
            let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};let(h,u)=through_clip_step_budget(clip,&moving,&p,0);assert!(h.is_none()&&u.is_some_and(|v|(v-0.5).abs()<1e-12));
            let allow=[Allowed{on_b:false,near:DVec3::new(10.,0.,0.),axis:None,within:30.}];let p=Pair{allowed:&allow,..p};let(h,u)=through_clip(clip,&moving,&p);assert!(h.is_none()&&u.is_none());
        }
    }


    #[test]
    fn dot_ray_u_planner_exact_visit_budget(){
        for reverse in [false,true]{
            let (_,m,a,b)=ray_u_oracle(reverse,false);let clip=&m.clips[0];let moving=Moving::new(&m,clip,None,Some(0));
            let p=Pair{a:&a,b:&b,allowed:&[],tol:0.0005};let end=moving.b_in_a(1.);
            let mut work=STEP_WITNESS_WORK;let (times,n)=ray_single_component_times(clip,&moving,&p,end,0.5,&mut work).unwrap();
            let visits=STEP_WITNESS_WORK-work;assert!(visits>0&&visits<=399);assert_eq!(n,2);
            assert!((times[0]-0.25).abs()<1e-12&&(times[1]-0.75).abs()<1e-12);
            let mut exact=visits;let(t,n)=ray_single_component_times(clip,&moving,&p,end,0.5,&mut exact).unwrap();assert_eq!(exact,0);assert_eq!(n,2);assert_eq!(t.map(f64::to_bits),times.map(f64::to_bits));
            let mut short=visits-1;assert!(ray_single_component_times(clip,&moving,&p,end,0.5,&mut short).is_none());assert_eq!(short,0);
            let mut work=STEP_WITNESS_WORK;let (hit,u)=component_interior_witness(clip,&moving,&p,end,0.5,&mut work);assert!(hit.is_some_and(|h|(h.t-0.25).abs()<1e-12));assert_eq!(u,Some(0.));
            assert_eq!(component_query_bound(&p),1597);assert!(STEP_WITNESS_WORK-work<=visits+1597);
            eprintln!("DOT_RAY_U_WORK reverse={} planner_visits={} charged_total={}",reverse,visits,STEP_WITNESS_WORK-work);
        }
        let leaf=solid::Node{mid:DVec3::ZERO,half:DVec3::new(0.,1.,1.),radius:2f64.sqrt(),start:0,count:1,piece:0};
        assert_eq!(ray_segment_box(DVec3::new(-1.,0.,0.),DVec3::new(2.,0.,0.),&leaf),Some(true));
        assert_eq!(ray_segment_box(DVec3::new(-1.,2.,0.),DVec3::new(2.,0.,0.),&leaf),Some(false));
    }

}
