//! Pairs that slide too close to prove, and parts that change size in a clip.

use reze_check::{check, Finding, Options, Report};
use serde_json::{json, Value};

/// A .glb being put together: its numbers, and where each run of them is.
#[derive(Default)]
struct File {
    data: Vec<u8>,
    views: Vec<Value>,
    lists: Vec<Value>,
}
impl File {
    fn add(&mut self, v: &[f32], kind: &str, wide: usize) -> usize {
        self.views.push(json!({"buffer": 0, "byteOffset": self.data.len(), "byteLength": v.len() * 4}));
        v.iter().for_each(|x| self.data.extend(x.to_le_bytes()));
        let side = |k: usize, f: fn(f32, f32) -> f32| v.iter().skip(k).step_by(wide).copied().reduce(f).unwrap();
        let (lo, hi): (Vec<f32>, Vec<f32>) = (0..wide).map(|k| (side(k, f32::min), side(k, f32::max))).unzip();
        self.lists.push(json!({"bufferView": self.lists.len(), "componentType": 5126, "count": v.len() / wide, "type": kind, "min": lo, "max": hi}));
        self.lists.len() - 1
    }
}

/// Boxes as x, y, z from and to.
fn boxes(all: &[[f32; 6]]) -> Vec<f32> {
    let mut out = Vec::new();
    for b in all {
        let c = |i: usize| [b[(i & 1) * 3], b[(i >> 1 & 1) * 3 + 1], b[(i >> 2 & 1) * 3 + 2]];
        for [p, q, r, s] in [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]] {
            [p, q, r, p, r, s].map(c).iter().for_each(|p| out.extend(p));
        }
    }
    out
}

type Key<'a> = (&'a str, usize, Vec<f32>);

/// `fixed` stands still and `mover` follows the keys: path, numbers per key, and time with numbers for each.
fn model(fixed: &[[f32; 6]], mover: &[[f32; 6]], keys: &[Key]) -> Vec<u8> {
    let mut f = File::default();
    let meshes: Vec<Value> = [fixed, mover]
        .iter()
        .map(|b| json!({"primitives": [{"attributes": {"POSITION": f.add(&boxes(b), "VEC3", 3)}}]}))
        .collect();
    let (mut samplers, mut channels) = (Vec::new(), Vec::new());
    for (path, wide, v) in keys {
        let times: Vec<f32> = v.chunks(wide + 1).map(|k| k[0]).collect();
        let values: Vec<f32> = v.chunks(wide + 1).flat_map(|k| k[1..].to_vec()).collect();
        channels.push(json!({"sampler": samplers.len(), "target": {"node": 1, "path": path}}));
        samplers.push(json!({"input": f.add(&times, "SCALAR", 1), "output": f.add(&values, if *wide == 3 { "VEC3" } else { "VEC4" }, *wide)}));
    }
    let root = json!({
        "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0, 1]}],
        "nodes": [{"name": "fixed", "mesh": 0}, {"name": "mover", "mesh": 1}],
        "meshes": meshes, "accessors": f.lists, "bufferViews": f.views, "buffers": [{"byteLength": f.data.len()}],
        "animations": [{"name": "go", "samplers": samplers, "channels": channels}]
    });
    let mut text = serde_json::to_vec(&root).unwrap();
    text.resize(text.len().next_multiple_of(4), b' ');
    let mut out = Vec::new();
    for v in [0x46546c67u32, 2, (28 + text.len() + f.data.len()) as u32, text.len() as u32, 0x4e4f534a] {
        out.extend(v.to_le_bytes());
    }
    out.extend(text);
    out.extend((f.data.len() as u32).to_le_bytes());
    out.extend(b"BIN\0");
    out.extend(f.data);
    out
}

const TABLE: [f32; 6] = [-1.0, -1.0, -0.1, 1.0, 1.0, 0.0];
const PLATE: [f32; 6] = [-0.5, -0.5, 0.0, 0.5, 0.5, 0.1];
/// The gap the plate is rubbed along with, too small to prove.
const RUB: f32 = 2e-6;

/// A box cut into 20 by 20, so that every moment of the rub has many triangles to look at.
fn tiles(b: [f32; 6]) -> Vec<[f32; 6]> {
    let side = |k: usize, i: usize| b[k] + (b[k + 3] - b[k]) * i as f32 / 20.0;
    (0..400).map(|i| (i % 20, i / 20)).map(|(i, j)| [side(0, i), side(1, j), b[2], side(0, i + 1), side(1, j + 1), b[5]]).collect()
}

/// Slides and turns at once, a hair above the table, at the start of the clip; then does as `after` says.
/// Two seconds, so the stretches are a quarter of a second.
fn rubbing(after: &[[f32; 4]], more: &[Key]) -> Vec<u8> {
    let slide: Vec<f32> = [[0.0, 0.0, 0.0, RUB], [0.24, 0.3, 0.0, RUB], [0.3, 0.3, 0.0, 0.3]].iter().chain(after).flatten().copied().collect();
    let turn = |t: f32, a: f32| [t, 0.0, 0.0, (a / 2.0).sin(), (a / 2.0).cos()];
    let keys = [&[("translation", 3, slide), ("rotation", 4, [turn(0.0, 0.0), turn(2.0, 1.5)].concat())], more].concat();
    model(&tiles(TABLE), &tiles(PLATE), &keys)
}

fn report(glb: &[u8]) -> Report {
    check(glb, &Options::default()).unwrap()
}
fn of<'a>(r: &'a Report, kind: &str) -> Vec<&'a Finding> {
    r.findings.iter().filter(|f| f.kind == kind && f.clip.is_some()).collect()
}
fn told(r: &Report) -> Vec<String> {
    r.findings.iter().map(|f| f.json().to_string()).collect()
}
/// The pair is not proven from somewhere in its first stretch on.
fn gave_up_at_once(r: &Report) -> bool {
    let open = of(r, "unproven");
    open.len() == 1 && open[0].b.is_some() && open[0].time.is_some_and(|t| t < 0.25)
}

#[test]
fn a_crossing_after_the_stretch_that_gave_up_is_still_found() {
    // a dip of 10 ms that no sampled pose sees
    let r = report(&rubbing(&[[1.38, 0.3, 0.0, 0.3], [1.384, 0.3, 0.0, -0.05], [1.388, 0.3, 0.0, 0.3], [2.0, 0.3, 0.0, 0.3]], &[]));
    let hits = of(&r, "crossing");
    assert_eq!(hits.len(), 1, "{:?}", told(&r));
    assert!(hits[0].time.is_some_and(|t| (1.38..1.39).contains(&t)) && hits[0].time_is_witness);
    assert!(gave_up_at_once(&r), "{:?}", told(&r));
}

#[test]
fn a_crossing_in_a_later_stretch_that_is_not_proven_either_is_still_found() {
    let r = report(&rubbing(&SINKS, &[]));
    let hits = of(&r, "crossing");
    assert_eq!(hits.len(), 1, "{:?}", told(&r));
    assert!(hits[0].time.is_some_and(|t| (1.15..1.22).contains(&t)) && hits[0].time_is_witness);
    assert!(gave_up_at_once(&r), "{:?}", told(&r));
}

/// Rubs again from 1.0 s and only then sinks in, and is out before the next stretch starts.
const SINKS: [[f32; 4]; 7] = [
    [0.98, 0.3, 0.0, 0.3],
    [1.0, 0.3, 0.0, RUB],
    [1.15, -0.3, 0.0, RUB],
    [1.17, -0.3, 0.0, -0.05],
    [1.2, -0.3, 0.0, -0.05],
    [1.22, -0.3, 0.0, 0.3],
    [2.0, -0.3, 0.0, 0.3],
];
fn grows() -> Key<'static> {
    ("scale", 3, vec![0.0, 1.0, 1.0, 1.0, 2.0, 1.0, 1.0, 1.5])
}

/// Rubs again from 1.0 to 1.7 s.
const AGAIN: [[f32; 4]; 5] = [[0.98, 0.3, 0.0, 0.3], [1.0, 0.3, 0.0, RUB], [1.7, -0.3, 0.0, RUB], [1.72, 0.3, 0.0, 0.3], [2.0, 0.3, 0.0, 0.3]];

#[test]
fn a_pair_that_gave_up_is_not_proven_and_reads_the_same_every_time() {
    let glb = rubbing(&AGAIN, &[]);
    let first = report(&glb);
    assert!(of(&first, "crossing").is_empty(), "{:?}", told(&first));
    assert!(gave_up_at_once(&first), "{:?}", told(&first));
    assert!(!of(&first, "unproven")[0].warning);
    let what = &of(&first, "unproven")[0].what;
    assert!(what.ends_with("; 1.0-1.75 s were only looked at in single poses"), "{what}");
    for _ in 0..3 {
        assert_eq!(told(&report(&glb)), told(&first));
    }
}

#[test]
fn a_part_that_changes_size_is_a_warning_when_its_rest_size_is_fine() {
    let up = |t: f32, z: f32| [t, 0.0, 0.0, z];
    let grows = ("scale", 3, vec![0.0, 1.0, 1.0, 1.0, 2.0, 1.0, 1.0, 5.0]);
    // it really grows into the ceiling, which the size at rest never meets
    let room = [TABLE, [-1.0, -1.0, 0.7, 1.0, 1.0, 0.8]];
    let lifts = ("translation", 3, [up(0.0, 0.2), up(2.0, 0.3)].concat());
    for keys in [vec![grows.clone()], vec![lifts.clone(), grows.clone()]] {
        let r = report(&model(&room, &[PLATE], &keys));
        // it fails no model that passes without the change of size
        assert_eq!(r.errors(), report(&model(&room, &[PLATE], &keys[..keys.len() - 1])).errors(), "{:?}", told(&r));
        let open = of(&r, "unproven");
        assert_eq!(open.len(), 1, "{:?}", told(&r));
        assert_eq!((open[0].a.as_str(), open[0].time, open[0].warning), ("mover", Some(0.0), true));
        assert!(open[0].what.contains("changes size") && open[0].what.contains("fixed"), "{}", open[0].what);
        assert!(r.skipped.iter().any(|s| s.contains("mover changes size in clip go")), "{:?}", r.skipped);
    }
    // one size all through the clip, but not the one at rest
    let other = ("scale", 3, vec![0.0, 1.0, 1.0, 5.0, 2.0, 1.0, 1.0, 5.0]);
    assert_eq!(of(&report(&model(&room, &[PLATE], &[other])), "unproven").len(), 1);
    // the size at rest all through the clip is no change
    let same = ("scale", 3, vec![0.0, 1.0, 1.0, 1.0, 2.0, 1.0, 1.0, 1.0]);
    let r = report(&model(&room, &[PLATE], &[lifts, same]));
    assert!(of(&r, "unproven").is_empty() && r.skipped.is_empty(), "{:?}", told(&r));
}

#[test]
fn a_part_that_changes_size_is_a_warning_when_its_proof_ran_out() {
    let r = report(&rubbing(&AGAIN, &[grows()]));
    assert!(gave_up_at_once(&r) && of(&r, "unproven")[0].warning, "{:?}", told(&r));
    let what = &of(&r, "unproven")[0].what;
    assert!(what.contains("mover changes size, which was not followed, and the proof ran out even at the size it has at rest"), "{what}");
    assert!(what.ends_with("; 0.0-0.25 s and 1.0-1.75 s were only looked at in single poses"), "{what}");
    assert_eq!((&r.json()["not_proven"], &r.compact(0, 1)["not_proven"]), (&json!(1), &json!(1)));
    assert!(r.text().contains(" 1 NOT PROVEN, "), "{}", r.text());
}

#[test]
fn a_part_that_changes_size_and_crosses_in_a_sampled_pose_is_an_error() {
    let r = report(&rubbing(&SINKS, &[grows()]));
    let hits = of(&r, "crossing");
    assert_eq!(hits.len(), 1, "{:?}", told(&r));
    assert!(!hits[0].warning && hits[0].time.is_some_and(|t| (1.15..1.22).contains(&t)), "{:?}", told(&r));
    assert!(gave_up_at_once(&r) && of(&r, "unproven")[0].warning, "{:?}", told(&r));
}

#[test]
fn a_part_that_changes_size_keeps_its_crossings() {
    let keys = |z: f32| ("translation", 3, vec![0.0, 0.0, 0.0, 0.3, 0.38, 0.0, 0.0, 0.3, 0.384, 0.0, 0.0, z, 0.388, 0.0, 0.0, 0.3, 2.0, 0.0, 0.0, 0.3]);
    let r = report(&model(&[TABLE], &[PLATE], &[keys(-0.05), grows()]));
    let hits = of(&r, "crossing");
    assert_eq!(hits.len(), 1, "{:?}", told(&r));
    assert!(!hits[0].warning && hits[0].time_is_witness && hits[0].what.contains("with mover at the size it has at rest"), "{}", hits[0].what);
    assert!(of(&r, "unproven").is_empty(), "{:?}", told(&r));
}
