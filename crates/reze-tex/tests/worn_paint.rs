//! Worn paint, measured on a standing sheet: what stays clean, what lies inside what, and what runs down.

use reze_tex::{bake_mesh_raw_maps, recipes::RawMaps, MeshBakeOptions};
use reze_types::MeshData;
use serde_json::{json, Value};

const SIZE: usize = 512;

/// A plate 0.6 m square and 10 mm thick, standing on y = 0. Its front fills the left half of the
/// texture, top up; the other sides share the right half.
fn plate() -> MeshData {
    let mut m = MeshData::default();
    let half = [0.3f32, 0.3, 0.005];
    for side in 0..6 {
        let (k, s) = ([2, 2, 0, 0, 1, 1][side], if side % 2 == 0 { 1.0f32 } else { -1.0 });
        // u to the right and v up, seen from outside
        let (u, v) = match k {
            2 => ([s, 0.0, 0.0], [0.0, 1.0, 0.0]),
            0 => ([0.0, 0.0, -s], [0.0, 1.0, 0.0]),
            _ => ([1.0, 0.0, 0.0], [0.0, 0.0, -s]),
        };
        let mut n = [0.0f32; 3];
        n[k] = s;
        let base = m.positions.len() as u32;
        for (a, b) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            m.positions.push([0, 1, 2].map(|i| (n[i] + a * u[i] + b * v[i]) * half[i] + if i == 1 { 0.3 } else { 0.0 }));
            m.normals.push(n);
            let (x, y) = ((a + 1.0) / 2.0, (1.0 - b) / 2.0);
            m.uvs.push(if side == 0 { [x * 0.5, y] } else { [0.52 + 0.46 * x, (side as f32 - 1.0 + 0.05 + 0.9 * y) / 5.0] });
        }
        m.indices.extend([[base, base + 1, base + 2], [base, base + 2, base + 3]]);
    }
    m.mat_slots = vec![0; m.indices.len()];
    m
}

fn bake(base: Value, layers: Value) -> RawMaps {
    let recipe = json!({"kind": "finish", "base": base, "layers": layers});
    let opts = MeshBakeOptions { base_recipe: serde_json::from_value(recipe).expect("a recipe"), size: SIZE as u32, ..Default::default() };
    bake_mesh_raw_maps(&plate(), &opts).expect("a bake")
}

fn paint() -> Value {
    json!({"kind": "mat", "name": "paint", "repeat": 0.5, "rough": 0.45, "metal": 0.0, "colors": [[0.25, 0.42, 0.32]]})
}

fn worn(amount: f32, more: Value) -> Value {
    let mut l = json!({"kind": "worn", "amount": amount, "coat": {"mask": {"times": [0.5, "all"]}}});
    for (k, v) in more.as_object().expect("fields") {
        l[k] = v.clone();
    }
    json!([l])
}

/// Texels of the front, with how far from its rim they are in metres, and their height.
fn front(m: &RawMaps) -> Vec<(f32, f32, [i32; 3], [u8; 3])> {
    let mut out = Vec::new();
    for y in 0..SIZE {
        for x in 0..SIZE / 2 {
            let i = (y * SIZE + x) * 3;
            let (a, b) = ((x as f32 + 0.5) / (SIZE / 2) as f32 * 0.6, 0.6 - (y as f32 + 0.5) / SIZE as f32 * 0.6);
            let rim = a.min(0.6 - a).min(b).min(0.6 - b);
            out.push((rim, b, [0, 1, 2].map(|k| m.albedo_rgb[i + k] as i32), [m.orm_rgb[i], m.orm_rgb[i + 1], m.orm_rgb[i + 2]]));
        }
    }
    out
}

fn middle(mut v: Vec<i32>) -> i32 {
    v.sort_unstable();
    v[v.len() / 2]
}

#[test]
fn paint_in_fair_condition_keeps_its_color_between_the_marks() {
    let (clean, used) = (front(&bake(paint(), json!([]))), front(&bake(paint(), worn(0.3, json!({})))));
    for k in 0..3 {
        let of = |v: &[(f32, f32, [i32; 3], [u8; 3])]| middle(v.iter().filter(|t| t.0 > 0.06).map(|t| t.2[k]).collect());
        assert!((of(&clean) - of(&used)).abs() <= 2, "channel {k}: {} was {}", of(&used), of(&clean));
    }
}

#[test]
fn rust_gathers_at_the_rim() {
    let (clean, used) = (front(&bake(paint(), json!([]))), front(&bake(paint(), worn(0.8, json!({})))));
    // brown: red has gained on green
    let brown = |test: &dyn Fn(f32, f32) -> bool| {
        let all: Vec<_> = clean.iter().zip(&used).filter(|(c, _)| test(c.0, c.1)).collect();
        all.iter().filter(|(c, u)| (u.2[0] - u.2[1]) - (c.2[0] - c.2[1]) > 25).count() as f32 / all.len() as f32
    };
    let rim = brown(&|rim, _| rim < 0.006);
    let face = brown(&|rim, _| rim > 0.12);
    assert!(rim > 0.3 && rim > 3.0 * face, "rim {rim} face {face}");
}

#[test]
fn what_is_not_metal_below_never_turns_to_metal_or_rust() {
    let wood = json!({"color": [0.7, 0.6, 0.45]});
    let plastic = json!({"kind": "mat", "name": "dyed_cloth", "repeat": 0.5, "rough": 0.5, "metal": 0.0, "colors": [[0.3, 0.3, 0.32]]});
    for m in [bake(paint(), worn(0.9, wood)), bake(plastic, worn(0.9, json!({})))] {
        assert!(m.orm_rgb.chunks_exact(3).all(|p| p[2] == 0));
    }
}

#[test]
fn touch_rubs_to_bright_metal_and_a_number_wears_a_copy_differently() {
    let bright = |m: &RawMaps| front(m).iter().filter(|t| t.3[2] > 200).count();
    let plain = bake(paint(), worn(0.6, json!({})));
    let held = bake(paint(), worn(0.6, json!({"coat": {"mask": "all"}})));
    assert!(bright(&held) > 3 * bright(&plain).max(100), "{} and {}", bright(&held), bright(&plain));
    let copy = bake(paint(), worn(0.6, json!({"coat": {"mask": {"times": [0.5, "all"]}, "marks": 2}})));
    let other = plain.albedo_rgb.iter().zip(&copy.albedo_rgb).filter(|(a, b)| a.abs_diff(**b) > 12).count();
    assert!(other > 1000, "{other}");
}
