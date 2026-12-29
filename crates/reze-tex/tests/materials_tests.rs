use reze_tex::{mat, recipes::generate_raw_maps, texture_memory};
use reze_types::TextureRecipe;

fn recipe(name: &str) -> TextureRecipe {
    serde_json::from_value(serde_json::json!({"kind": "mat", "name": name, "repeat": mat::info(name).unwrap().repeat}))
        .unwrap()
}

#[test]
fn every_named_material_is_deterministic_and_has_detail() {
    for m in mat::ALL.iter().filter(|m| m.name != "image") {
        let a = generate_raw_maps(128, &recipe(m.name));
        let b = generate_raw_maps(128, &recipe(m.name));
        assert!(a.albedo_rgb == b.albedo_rgb && a.normal_rgb == b.normal_rgb, "{}", m.name);
        let first = &a.albedo_rgb[..3];
        if m.name != "clear_glass" {
            assert!(a.albedo_rgb.chunks(3).any(|p| p != first), "{} is one flat colour", m.name);
        }
    }
}

#[test]
fn hidden_recipe_textures_cost_nothing() {
    let commands = [
        serde_json::json!({"op": "create_texture", "id": "a", "size": 512}),
        serde_json::json!({"op": "create_texture", "id": "~b", "size": 64}),
        serde_json::json!({"op": "bake_mesh_textures", "size": 256}),
    ];
    assert_eq!(texture_memory(&commands), (2, (512 * 512 + 256 * 256) * 16));
}

#[test]
fn budget_keeps_labels_and_updates_bake_gutters() {
    use serde_json::json;
    let mut commands = [
        json!({"op":"create_texture","id":"~paint","size":64}),
        json!({"op":"create_texture","id":"light","size":1024,"recipe":{"name":"paint","emissive_strength":3}}),
        json!({"op":"create_mesh","id":"body","recipe":{"op":"unwrap_uv","tex_size":512}}),
        json!({"op":"bake_mesh_textures","mesh_id":"body","base_texture_id":"~paint","size":512}),
        json!({"op":"create_texture","id":"label","size":512,"recipe":{"name":"decal_plate"}}),
    ];
    let original = commands.clone();
    assert!(reze_tex::fit_texture_budget(&mut commands, 1).is_err());
    assert_eq!(commands, original);
    reze_tex::fit_texture_budget(&mut commands, 5 << 20).unwrap();
    assert_eq!(texture_memory(&commands), (2, 5 << 20));
    assert_eq!(commands[2]["recipe"]["tex_size"], 256);
    assert_eq!(commands[3]["size"], 256);
    for i in [0, 1, 4] {
        assert_eq!(commands[i], original[i]);
    }
    let fitted = commands.clone();
    reze_tex::fit_texture_budget(&mut commands, 64 << 20).unwrap();
    assert_eq!(commands, fitted);
}

/// `cargo test --release -p reze-tex --test materials_tests time_each -- --ignored --nocapture`
/// prints, per material at 1024 and 4096: milliseconds of wall time and of processor time.
/// Processor time over the core count is the wall time on an idle machine.
/// `TIME_ONLY=skin,fur` picks some.
#[test]
#[ignore]
fn time_each_material() {
    let only = std::env::var("TIME_ONLY").unwrap_or_default();
    for m in mat::ALL.iter().filter(|m| m.name != "image") {
        if !only.is_empty() && !only.split(',').any(|n| n == m.name) {
            continue;
        }
        let [a, b] = [1024, 4096].map(|size| {
            let (t, c) = (std::time::Instant::now(), cpu_ms());
            let raw = generate_raw_maps(size, &recipe(m.name));
            let out = (t.elapsed().as_secs_f64() * 1e3, cpu_ms() - c);
            drop(raw);
            out
        });
        println!("TIME {:14} wall {:8.1} {:8.1} cpu {:9.0} {:9.0}", m.name, a.0, b.0, a.1, b.1);
    }
}

/// Processor milliseconds this process has used, over all its threads.
#[cfg(windows)]
fn cpu_ms() -> f64 {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn GetProcessTimes(p: isize, born: *mut u64, ended: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    }
    let (mut born, mut ended, mut kernel, mut user) = (0, 0, 0, 0);
    // SAFETY: the handle is this process and the four pointers are to live u64s (FILETIME).
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut born, &mut ended, &mut kernel, &mut user) };
    (kernel + user) as f64 / 1e4
}
#[cfg(not(windows))]
fn cpu_ms() -> f64 {
    0.0
}

#[test]
fn budget_keeps_every_card_of_a_sheet() {
    use serde_json::json;
    let mut commands = [
        json!({"op":"create_texture","id":"leaves","size":256,"recipe":{"name":"card_atlas","card_kind":"leaf","tiles":4,"base_color":[0.2,0.4,0.1]}}),
        json!({"op":"create_texture","id":"bark","size":256,"recipe":{"name":"bark"}}),
    ];
    reze_tex::fit_texture_budget(&mut commands, 3 << 19).unwrap();
    assert_eq!((commands[0]["size"].as_u64(), commands[1]["size"].as_u64()), (Some(256), Some(128)));
    assert!(reze_tex::fit_texture_budget(&mut commands, 1 << 20).is_err());
}
