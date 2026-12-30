use reze_script::{compile_shared_in, Share};
use serde_json::Value;

fn commands(source: &str, share: Share) -> Vec<Value> {
    compile_shared_in(source, &[], std::path::Path::new("."), share, false).unwrap().commands
}

fn count(c: &[Value], op: &str) -> usize {
    c.iter().filter(|c| c["op"] == op).count()
}

#[test]
fn one_material_on_parts_of_different_sizes_is_one_set() {
    let source = "fn iron(m) = m |> texture(\"cast_iron\", 35cm)\nshow iron(box(10cm,10cm,10cm))\nshow iron(box(3m,1m,1m) |> move(4m,0m,0m))\n";
    assert_eq!(count(&commands(source, Share::Off), "create_texture"), 2);
    let one = commands(source, Share::Auto);
    assert_eq!(count(&one, "create_texture"), 1);
    assert_eq!(count(&one, "create_material"), 1);
    // another feature size is another look
    let two = format!("{source}show box(1m,1m,1m) |> move(8m,0m,0m) |> texture(\"cast_iron\", 10cm)\n");
    assert_eq!(count(&commands(&two, Share::Auto), "create_texture"), 2);
}

#[test]
fn equal_parts_share_one_mesh() {
    let source = "let pad = box(10cm,4cm,30cm) |> paint(\"#222222\", 0.8)\npart a at (1m,0m,0m) on body = pad |> move(1m,0m,0m)\npart b at (2m,0m,0m) on body = pad |> rotate_y(90deg) |> move(2m,0m,0m)\npart c at (3m,0m,0m) on body = pad |> move(3m,0m,0m)\n";
    let source = format!("show box(1m,1m,1m)\n{source}");
    assert_eq!(count(&commands(&source, Share::Off), "create_mesh"), 4);
    let c = commands(&source, Share::Auto);
    assert_eq!(count(&c, "create_mesh"), 2);
    let turned = c.iter().find(|c| c["op"] == "create_node" && c["id"].as_str().is_some_and(|i| i.starts_with("b_") )).unwrap();
    assert!(turned["rotation"].is_array(), "{turned}");
}

#[test]
fn track_links_share_one_mesh() {
    let source = "show box(1m,1m,1m)\nlet pad = box(10cm,3cm,30cm) |> paint(\"#222222\", 0.8)\ntrack run on body x round (1m, 0.3m, -0.8m) 0.2m, (1m, 0.3m, 0.8m) 0.2m links 20 within 6cm = pad\n";
    assert_eq!(count(&commands(source, Share::Auto), "create_mesh"), 2);
}

fn per_meter(v: &Value, found: &mut Vec<f64>) {
    if let Some(p) = v["texture"]["per_meter"].as_f64() {
        found.push(p);
    }
    match v {
        Value::Object(o) => o.values().for_each(|x| per_meter(x, found)),
        Value::Array(a) => a.iter().for_each(|x| per_meter(x, found)),
        _ => {}
    }
}

#[test]
fn chosen_faces_wear_a_texture_at_its_own_size() {
    let ends = "show box(60cm,9cm,14cm) |> faces(\"+x\") |> texture_sel(\"end_grain\", 30cm, \"#a5764a\", \"#5a3820\")\n";
    let whole = "show box(14cm,9cm,2cm) |> move(1m,0m,0m) |> texture(\"end_grain\", 30cm, \"#a5764a\", \"#5a3820\")\n";
    for source in [ends.to_string(), format!("{whole}{ends}"), format!("{ends}{whole}")] {
        for share in [Share::Off, Share::Auto] {
            let c = commands(&source, share);
            let mut ids: Vec<_> = c.iter().filter(|c| c["op"] == "create_material").map(|c| c["id"].to_string()).collect();
            let all = ids.len();
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len(), all, "two materials of one name: {ids:?}");
            // the picture covers as many meters as the faces give it, so rings keep their size
            let mut on_faces = Vec::new();
            c.iter().for_each(|c| per_meter(c, &mut on_faces));
            assert!(!on_faces.is_empty());
            for p in on_faces {
                let drawn = |c: &&Value| c["op"] == "create_texture" && (c["recipe"]["repeat"].as_f64().unwrap() * p - 1.0).abs() < 1e-3;
                assert!(c.iter().any(|c| drawn(&c)), "{p} a meter has no picture of that size");
            }
        }
    }
    assert_eq!(count(&commands(&format!("{whole}{ends}"), Share::Auto), "create_texture"), 1);
    // the end of a long beam stays as sharp as that of a short one
    let long = commands(&ends.replace("60cm", "6m"), Share::Auto);
    assert_eq!(long.iter().find(|c| c["op"] == "create_texture").unwrap()["recipe"]["repeat"], 0.3);
}

#[test]
fn fitting_the_longer_tile_cannot_override_an_explicit_size() {
    let sizes = |script: &str| {
        let mut sizes: Vec<_> = commands(script, Share::Auto).iter().filter(|c| c["op"] == "create_texture").map(|c| {
            assert!(c.get("fit").is_none() && c.get("keep_size").is_none(), "{c}");
            c["size"].as_u64().unwrap()
        }).collect();
        sizes.sort_unstable();
        sizes
    };
    let little = r#"box(10cm,10cm,5cm) |> texture("rust", 30cm)"#;
    let big = r#"box(2m,1m,5cm) |> texture("rust", 30cm) |> move(3m,0m,0m)"#;
    let ordinary = sizes(&format!("show ({little}) + ({big})"));
    assert_eq!(ordinary.len(), 1, "automatic sharing should remain available");
    let mut want = vec![ordinary[0], 4096];
    want.sort_unstable();
    assert_eq!(sizes(&format!("show ({little} |> res(4096)) + ({big})")), want);
    let mut capped = sizes(&format!("show {little}"));
    capped.push(256);
    capped.sort_unstable();
    assert_eq!(sizes(&format!("show ({little}) + ({big} |> res(256))")), capped);
}
