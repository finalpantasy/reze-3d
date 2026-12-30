//! Layers replace the original UVs. They must keep the length of one tile.
use serde_json::Value;

fn recipe(steps: &str) -> Value {
    let source = format!("show box(120mm,60mm,3mm) |> {steps}");
    let commands = reze_script::compile(&source, &[]).unwrap_or_else(|e| panic!("{source}\n{e}"));
    let texture = commands
        .iter()
        .find(|cmd| cmd["op"] == "create_texture")
        .expect("texture");
    assert!(texture.get("repeat_m").is_none());
    texture["recipe"].clone()
}

#[test]
fn woven_tiles_of_different_lengths_do_not_collapse_into_one_bake() {
    let finish = |tile: &str, color: &str| {
        recipe(&format!(
            r#"texture("woven_fabric",{tile},"{color}") |> seamless() |> wear(0.2)"#
        ))
    };
    let small = finish("20mm", "#924d31");
    let large = finish("20cm", "#924d31");
    assert_eq!(small["repeat_m"], 0.02);
    assert_eq!(large["repeat_m"], 0.2);
    assert_eq!(small["base"], large["base"]);
    assert_eq!(small["layers"][0]["kind"], "wear");

    let dyed = finish("20mm", "#e0a584");
    assert_ne!(small["base"]["base_color"], dyed["base"]["base_color"]);
    assert_eq!(small["repeat_m"], dyed["repeat_m"]);
}

#[test]
fn the_same_look_at_a_new_scale_is_a_different_coat() {
    let r = recipe(
        r#"texture("woven_fabric",20cm) |> coat(ramp("up",0mm,20mm), texture("woven_fabric",20mm))"#,
    );
    let coat = &r["layers"][0]["coat"]["look"];
    assert_eq!(r["base"], coat["base"]);
    assert_eq!(r["repeat_m"], 0.2);
    assert_eq!(coat["repeat_m"], 0.02);
}

#[test]
fn only_write_scale_when_it_would_be_lost() {
    let finish =
        |kind: &str, tile: &str| recipe(&format!(r#"texture("{kind}",{tile}) |> seamless()"#));
    assert_eq!(finish("checker", "20mm")["repeat_m"], 0.02);
    let default = recipe(r#"texture("woven_fabric") |> seamless()"#);
    assert_eq!(default, finish("woven_fabric", "20cm"));
    let cloth = finish("cloth", "50mm");
    let stone = finish("stone", "50mm");
    assert_eq!(cloth["base"]["repeat"], 0.15);
    assert_eq!(stone["base"]["scale"], 0.15);
    for r in [
        cloth,
        stone,
        finish("woven_fabric", "1m"),
        recipe(r#"texture("woven_fabric",20mm)"#),
    ] {
        assert!(r.get("repeat_m").is_none(), "{r}");
    }
}

#[test]
fn bakes_share_a_definition_only_at_the_same_scale() {
    let commands = reze_script::compile(
        r#"let panel = box(120mm,60mm,3mm)
part coarse = panel |> texture("woven_fabric",20cm) |> seamless()
part fine = panel |> move(0m,80mm,0m) |> texture("woven_fabric",20mm) |> seamless()
part twin = panel |> move(0m,160mm,0m) |> texture("woven_fabric",20mm) |> seamless()"#,
        &[],
    )
    .unwrap();
    assert_eq!(
        commands
            .iter()
            .filter(|c| c["op"] == "create_texture")
            .count(),
        2
    );
    let base = |mesh: &str| {
        let bake = commands
            .iter()
            .find(|c| c["op"] == "bake_mesh_textures" && c["mesh_id"] == mesh);
        &bake.expect("mesh bake")["base_texture_id"]
    };
    assert_eq!(base("fine_woven"), base("twin_woven"));
    assert_ne!(base("fine_woven"), base("coarse_woven"));
}
