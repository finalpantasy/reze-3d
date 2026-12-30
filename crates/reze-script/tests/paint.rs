//! Masks and coats from the script side.

use reze_script::{compile, show_mask};
use serde_json::Value;

fn made(s: &str) -> Vec<Value> {
    compile(s, &[]).unwrap_or_else(|e| panic!("{s}\n{e}"))
}
fn layers(s: &str) -> Vec<Value> {
    let all = made(s);
    let t = all.iter().find(|c| c["op"] == "create_texture" && c["recipe"]["kind"] == "finish").expect("a baked look");
    t["recipe"]["layers"].as_array().expect("layers").clone()
}
fn wrong(s: &str) -> String {
    compile(s, &[]).err().unwrap_or_else(|| panic!("should fail: {s}"))
}

#[test]
fn eight_k_is_local_to_the_selected_finish_and_its_unwrap() {
    let script = r#"let cloth = box(1m,1m,1m) |> finish("seat_cloth")"#;
    let tile = made(&format!("{script}\nshow cloth + (cloth |> res(8192) |> move(2m,0m,0m))"));
    let mut sizes: Vec<_> = tile.iter().filter(|c| c["op"] == "create_texture")
        .map(|c| c["size"].as_u64().unwrap()).collect();
    sizes.sort_unstable();
    assert_eq!(sizes.len(), 2);
    assert!(sizes[0] <= 4096);
    assert_eq!(sizes[1], 8192);
    let baked = made(&format!("{script}\nshow cloth |> seamless() |> res(8192)"));
    assert!(baked.iter().any(|c| c["op"] == "bake_mesh_textures" && c["size"] == 8192));
    assert!(baked.iter().any(|c| c["op"] == "create_mesh" && c["recipe"]["tex_size"] == 8192));
    for bad in [8191.0, 8192.5, 16384.0] {
        assert!(wrong(&format!("{script}\nshow cloth |> res({bad})")).contains("8192"));
    }
}

#[test]
fn any_look_goes_through_a_mask() {
    for look in [
        "paint(\"#c02020\", 0.3)", "lacquer(\"#c02020\")", "texture(\"rust\", 30cm)", "dirt(0.7)", "shade(0.7)", "grime(0.4)", "wear(0.5)", "rust(0.5, \"#803010\")",
        "paint(\"#c02020\") |> wear(0.4)", "paint(\"#c02020\"), dust(0.4)",
    ] {
        let l = layers(&format!("show box(1m,1m,1m) |> paint(\"#dddddd\") |> coat(stripe(12cm, \"up\", 20cm), {look})"));
        assert_eq!(l.len(), 1, "{look}");
        assert!(l[0]["coat"]["mask"]["stripe"].is_object(), "{look}: {}", l[0]);
        assert_eq!(l[0]["kind"] == "coat", !l[0]["coat"]["look"].is_null(), "{look}");
    }
}

#[test]
fn own_functions_are_steps_too() {
    let l = layers("fn rusty(s, a) = s |> rust(a) |> dirt(a)\nshow box(1m,1m,1m) |> paint(\"#dddddd\") |> coat(noise(20cm), rusty(0.4))");
    assert_eq!(l.len(), 2);
    assert!(l.iter().all(|l| l["coat"]["mask"]["noise"].is_object()));
}

#[test]
fn masks_join() {
    let l = layers("let a = ramp(\"up\", 0m, 1m)\nlet b = facing(\"+y\", 40deg)\nshow box(1m,1m,1m) |> paint(\"#dddddd\") |> coat((a + b) * (1 - a) - 0.5*b, dirt())");
    let m = l[0]["coat"]["mask"].to_string();
    assert_eq!(m.matches("ramp").count(), 2, "{m}");
    assert_eq!(m.matches("facing").count(), 2, "{m}");
    assert!(m.contains("times") && m.contains("any") && m.contains("both") && m.contains("not"), "{m}");
    // numbers add: 0.2 + a at a = 0.5 is 0.7
    let l = layers("show box(1m,1m,1m) |> paint(\"#dddddd\") |> coat(0.2 + ramp(\"up\", 0m, 1m), dirt())");
    let m = &l[0]["coat"]["mask"];
    let (out, more) = (m["not"]["times"][0].as_f64().unwrap(), m["not"]["times"][1]["not"]["times"][0].as_f64().unwrap());
    assert!((1.0 - out * (1.0 - more * 0.5) - 0.7).abs() < 1e-6, "{m}");
}

#[test]
fn a_loop_of_masks_is_a_mask() {
    let on = |m: &str| layers(&format!("let many = for i in 0..3: scratch(1mm, [0m,0m,i*5mm], [10cm,1cm,i*5mm])\nshow box(1m,1m,1m) |> paint(\"#dddddd\") |> coat({m}, paint(\"#222222\"))"))[0]["coat"]["mask"].clone();
    let by_hand = "scratch(1mm, [0m,0m,0m], [10cm,1cm,0m])";
    let all = on("many");
    assert_eq!(all["any"].as_array().map(Vec::len), Some(3), "{all}");
    assert_eq!(all["any"][0], on(by_hand));
    assert_eq!(on("0.75 * many")["times"][1], all);
    assert_eq!(on("1 - many")["not"], all);
    assert_eq!(on("many * facing(\"up\", 30deg)")["both"][0], all);
    assert_eq!(on("many + many")["any"].as_array().map(Vec::len), Some(6));
    let e = wrong("show box(1m,1m,1m) |> paint(\"#dddddd\") |> coat([1m, 2m], dirt())");
    assert!(e.contains("this should be a mask"), "{e}");
}

#[test]
fn streaks_take_a_list_of_points() {
    let on = |p: &str| layers(&format!("show box(1m,1m,1m) |> paint(\"#dddddd\") |> coat(streaks({p}, 9cm, 1cm), dirt())"))[0]["coat"]["mask"].clone();
    let apart = on("[10cm,50cm,0m], [20cm,50cm,0m]");
    assert_eq!(on("[[10cm,50cm,0m], [20cm,50cm,0m]]"), apart);
    assert_eq!(on("for i in 1..3: [i*10cm,50cm,0m]"), apart);
    assert_eq!(on("0m - [0m-10cm,0m-50cm,0m], [20cm,50cm,0m]"), apart);
}

#[test]
fn letters_face_the_way_the_point_looks() {
    let l = layers("let b = box(1m,1m,1m)\nshow b |> paint(\"#dddddd\") |> coat(letters(\"7\", 20cm, on(b, \"-x\", from: [3m, 40cm, 0m])), paint(\"#111111\"))");
    let m = &l[0]["coat"]["mask"]["letters"];
    assert_eq!((m["dir"][0].as_f64(), m["at"][0].as_f64()), (Some(1.0), Some(0.5)), "{m}");
}

#[test]
fn paint_moves_with_the_shape() {
    let coat = "coat(ramp(\"up\", 0m, 10cm), paint(\"#c02020\"))";
    let still = layers(&format!("show box(1m,1m,1m) |> paint(\"#dddddd\") |> {coat}"));
    assert!(still[0]["coat"]["frame"].is_null());
    let moved = layers(&format!("show box(1m,1m,1m) |> paint(\"#dddddd\") |> {coat} |> move(0m, 3m, 0m)"));
    assert_eq!(moved[0]["coat"]["frame"][7], -3.0);
    // a part has its origin at its pivot
    let part = layers(&format!("part lid at (0m, 2m, 0m) = box(1m,1m,1m) |> paint(\"#dddddd\") |> {coat}"));
    assert_eq!(part[0]["coat"]["frame"][7], 2.0);
    // two coats with a move between them
    let two = layers(&format!("show box(1m,1m,1m) |> paint(\"#dddddd\") |> {coat} |> move(0m, 3m, 0m) |> {coat}"));
    assert_eq!(two[0]["coat"]["frame"][7], -3.0);
    assert!(two[1]["coat"]["frame"].is_null());
}

#[test]
fn a_coat_leaves_the_shape_alone() {
    let mesh = |s: &str| made(s).iter().find(|c| c["op"] == "create_mesh").expect("mesh")["recipe"].clone();
    let plain = mesh("show box(1m,1m,1m) |> paint(\"#dddddd\") |> dirt()");
    assert_eq!(plain, mesh("show box(1m,1m,1m) |> paint(\"#dddddd\") |> coat(noise(9cm), texture(\"rust\", 30cm)) |> dirt()"));
}

#[test]
fn mistakes_say_what_to_write() {
    let on = |s: &str| wrong(&format!("show box(1m,1m,1m) |> paint(\"#dddddd\") |> {s}"));
    assert!(on("coat(noise(9cm))").contains("needs a look"));
    assert!(on("coat(paint(\"#ffffff\"), noise(9cm))").contains("line 1"));
    assert!(on("coat(stripe(12cm), paint(\"#ffffff\"))").contains("two or more points"));
    assert!(on("coat(noise(3), dirt())").contains("a length"));
    assert!(on("coat(sharp(), dirt())").contains("chooses whole faces"));
    assert!(on("coat(noise(3cm), text(\"A\", 3cm))").contains("letters("));
    assert!(on("coat(noise(3cm), move(1m,0m,0m))").contains("change nothing"));
    assert!(on("coat(letters(\"A\", 3cm, [0m,0m,0m]), dirt())").contains("which way"));
    assert!(wrong("show box(1m,1m,1m) |> coat(noise(3cm), dirt())").contains("paint or texture the shape first"));
    assert!(wrong("let a = noise(3cm) / 2\nshow box(1m,1m,1m)").contains("0.5 * mask"));
}

#[test]
fn crossing_signal_parts_leave_masked_coat_available() {
    let body = r##"show box(30cm,60cm,3cm) |> paint("#e2a90f",0.42) |> coat(stripe(10cm,"up",0cm), paint("#1a1b1d",0.45))"##;
    let expected = layers(body);
    assert_eq!(layers(&format!("use \"parts\" as hw\n{body}")), expected);
    assert_eq!(layers(&format!("use \"parts\"\n{body}")), expected);
    // The stock helper still coats a whole part when passed a color.
    made("use \"parts\"\nshow coat(box(1m,1m,1m), \"#eeeeee\")");
}

#[test]
fn own_names_win_over_the_new_words() {
    made("fn coat(s) = s |> lacquer(\"#b8bcbd\", 0.15)\nfn stripe(w) = box(w, 1m, 1cm)\nlet noise = 3cm\nshow coat(stripe(noise))");
}

#[test]
fn a_mask_can_be_shown() {
    let s = "let roof = ramp(\"up\", 40cm, 45cm)\nshow box(1m,1m,1m) |> paint(\"#dddddd\") |> coat(roof, dirt()) |> move(0m,1m,0m)\nshow box(1m,1m,1m) |> move(4m,0m,0m)";
    let c = show_mask(s, &[], ".".as_ref(), "roof").expect("shown").commands;
    let t: Vec<&Value> = c.iter().filter(|c| c["op"] == "create_texture").collect();
    assert_eq!(t.len(), 2, "one look with the mask, one plain grey");
    let coat = &t.iter().find(|t| t["recipe"]["layers"][0].is_object()).expect("mask look")["recipe"]["layers"][0]["coat"];
    assert_eq!(coat["frame"][7], -1.0, "where the mask was written");
    let e = show_mask(s, &[], ".".as_ref(), "rof").err().expect("unknown name");
    assert!(e.contains("roof"), "{e}");
    assert!(show_mask(s, &[], ".".as_ref(), "stripe(10cm, \"up\", 20cm)").is_ok());
}

fn looks_of(script: &str) -> (Value, Value) {
    let c = made(script);
    let one = |op: &str| c.iter().find(|c| c["op"] == op).unwrap_or_else(|| panic!("no {op}")).clone();
    (one("create_texture")["recipe"].clone(), one("create_material"))
}

/// The grey grain sets get their colour from the material, which a coat has to leave white.
#[test]
fn a_coat_on_grain_keeps_the_color() {
    let (recipe, material) =
        looks_of("show box(20cm,20cm,20cm) |> paint(\"#c01010\") |> grain(\"leather\", 20cm) |> coat(ramp(\"up\", 0m, 0m), paint(\"#1020e0\"))");
    assert_eq!(material["base_color"], serde_json::json!([1.0, 1.0, 1.0, 1.0]));
    assert_eq!(recipe["base"]["name"], "dyed_leather");
    let dye = recipe["base"]["colors"][0].as_array().expect("a colour");
    assert!(dye[0].as_f64() > Some(0.4) && dye[1].as_f64() < Some(0.05), "{dye:?}");
}

#[test]
fn shiny_and_matt_each_keep_their_shine() {
    let on = |under: &str, over: &str| looks_of(&format!("show box(20cm,20cm,20cm) |> {under} |> coat(ramp(\"up\", 0m, 0m), {over})"));
    let rough = |v: &Value| v["rough"].as_f64().expect("rough");
    let (r, m) = on("paint(\"#dddddd\", 0.8)", "lacquer(\"#c01010\", 0.3)");
    assert!(m["clearcoat"].is_null());
    assert!(rough(&r["base"]) == 0.8 && rough(&r["layers"][0]["coat"]["look"]) < 0.1, "{r}");
    let (r, m) = on("lacquer(\"#c01010\", 0.3)", "paint(\"#404040\", 0.9)");
    assert!(m["clearcoat"].is_null(), "a clear coat would make the matt paint shine");
    assert!(rough(&r["base"]) < 0.1 && rough(&r["layers"][0]["coat"]["look"]) == 0.9, "{r}");
    // a metallic lacquer must not turn into a mirror
    let (r, m) = on("lacquer(\"#c01010\", 0.3, 1)", "paint(\"#404040\", 0.9)");
    assert!(!m["clearcoat"].is_null() && rough(&r["base"]) == 0.3, "{r}");
}

#[test]
fn m24_reg_paint_words_reject_negative_soft_and_negative_least() {
    let on = |s: &str| wrong(&format!("show box(1m,1m,1m) |> paint(\"#dddddd\") |> coat({s}, dirt())"));
    assert!(on("stripe(5cm, \"up\", 50cm, soft: -10cm)").contains("stripe:"));
    assert!(on("spots(2cm, 5cm, least: -4cm)").contains("spots:"));
    assert!(on("noise(5cm, soft: -1)").contains("noise:"));
    assert!(on("chips(0mm)").contains("chips:"));
}

/// A finish is a paint and a relief in one word, with the values of the real thing.
#[test]
fn a_finish_is_paint_and_relief_in_one_word() {
    let (recipe, m) = looks_of("show box(1m,1m,1m) |> finish(\"car_paint\", \"#ffae00\")");
    assert_eq!(recipe["name"], "tint_orange_peel");
    assert!(m["clearcoat"]["factor"] == 1.0 && m["metallic"] == 0.0, "{m}");
    let (recipe, m) = looks_of("show box(1m,1m,1m) |> finish(\"chrome\")");
    assert_eq!(recipe["name"], "tint_satin_metal");
    assert!(m["metallic"] == 1.0 && m["roughness"].as_f64() < Some(0.1), "{m}");
    let (_, m) = looks_of("show box(1m,1m,1m) |> finish(\"tire_rubber\", \"#202020\", 0.6)");
    assert_eq!(m["roughness"], 0.8);
    let e = wrong("show box(1m,1m,1m) |> finish(\"car_pant\")");
    assert!(e.contains("car_pant") && e.contains("car_paint"), "{e}");
}

/// Two parts with one finish share its pictures; a part asked to be sharper gets its own.
#[test]
fn finishes_share_pictures_unless_the_size_differs() {
    let sets = |s: &str| made(s).iter().filter(|c| c["op"] == "create_texture").count();
    let two = "let a = box(1m,1m,1m) |> finish(\"molded_plastic\", \"#26292c\")\nlet b = box(1m,1m,1m) |> finish(\"molded_plastic\", \"#808080\")";
    assert_eq!(sets(&format!("{two}\nshow a + (b |> move(2m,0m,0m))")), 1);
    assert_eq!(sets(&format!("{two}\nshow a + (b |> res(4096) |> move(2m,0m,0m))")), 2);
}

#[test]
fn chips_gather_on_edges_unless_told_where() {
    let on = |s: &str| Value::Array(layers(&format!("show box(1m,1m,1m) |> paint(\"#dddddd\") |> coat({s}, paint(\"#333333\"))"))).to_string();
    let by_itself = on("chips(8mm)");
    assert!(by_itself.contains("\"chips\"") && by_itself.contains("\"edges\""), "{by_itself}");
    let told = on("chips(8mm, 0.3 * facing(\"up\", 30deg), seed: 4)");
    assert!(told.contains("\"chips\"") && told.contains("\"facing\"") && !told.contains("\"edges\""), "{told}");
}

#[test]
fn clear_glass_is_one_word() {
    for (word, long) in [("clear_glass()", "texture(\"clear_glass\", 1m)"), ("clear_glass(\"#e0f0ea\")", "texture(\"clear_glass\", 1m, \"#e0f0ea\")")] {
        assert_eq!(made(&format!("show sphere(10cm) |> {word}")), made(&format!("show sphere(10cm) |> {long}")));
    }
}

#[test]
fn masks_near_a_shape_carry_its_triangles() {
    let s = "let knob = box(10cm,10cm,10cm) |> paint(\"#444444\")\nlet other = box(10cm,10cm,20cm) |> paint(\"#555555\")\nshow (box(1m,1m,1m) |> paint(\"#dddddd\")) |> coat(near(knob, 1cm) * (1 - near(other, 2cm)), dirt()) |> coat(near(knob, 3cm), dirt())";
    let l = layers(s);
    let text: Vec<String> = l.iter().map(Value::to_string).collect();
    assert!(text.iter().all(|t| !t.contains("\"held\"")), "{text:?}");
    let lists = |t: &str| t.matches("\"part\":{\"p\":[").count();
    assert_eq!(text.iter().map(|t| lists(t)).collect::<Vec<_>>(), [2, 1]);
    assert_eq!(made(s), made(s));
}

#[test]
fn the_line_being_read_is_known() {
    // other tests of this file read scripts at the same time, so only that there is one
    made("let a = 1m\nshow box(a,a,a)");
    assert!(reze_script::line_now() > 0);
}

#[test]
fn worn_says_how_much_each_place_is_used() {
    let on = |s: &str| layers(&format!("let m = ramp(\"up\", 0m, 1m)\nshow box(1m,1m,1m) |> paint(\"#dddddd\") |> {s}"));
    let l = on("worn(0.5)");
    assert_eq!((l.len(), l[0]["kind"].as_str(), l[0]["amount"].as_f64()), (1, Some("worn"), Some(0.5)));
    // a half as a rule, the whole where it is touched
    assert_eq!(l[0]["coat"]["mask"]["times"][0].as_f64(), Some(0.5));
    let touched = on("worn(0.6, \"#803010\", touch: m)");
    assert!(touched[0]["color"].is_array());
    assert_eq!(touched[0]["coat"]["mask"]["not"]["times"][0].as_f64(), Some(0.5));
    assert!(touched[0]["coat"]["mask"].to_string().contains("ramp"));
    // held to a place by a coat, which scales that share
    let held = on("coat(facing(\"up\", 30deg), worn(0.5, touch: m))");
    assert_eq!(held.len(), 1);
    assert!(held[0]["coat"]["look"].is_null());
    let both = held[0]["coat"]["mask"]["both"].to_string();
    assert!(both.contains("facing") && both.contains("ramp"), "{both}");
    // the paint moves with the shape
    let moved = on("worn(0.5, touch: m) |> move(0m, 2m, 0m)");
    assert!((moved[0]["coat"]["frame"][7].as_f64().expect("a frame") + 1.5).abs() < 0.51, "{}", moved[0]);
    for (s, says) in [("worn(3)", "0 to 1"), ("worn(0.5, tuch: m)", "tuch"), ("worn(0.5, touch: 3)", "touch")] {
        let e = wrong(&format!("let m = ramp(\"up\", 0m, 1m)\nshow box(1m,1m,1m) |> paint(\"#dddddd\") |> {s}"));
        assert!(e.contains(says), "{e}");
    }
    // a script's own worn() still wins
    let own = layers("fn worn(s, a) = s |> dirt(a)\nshow box(1m,1m,1m) |> paint(\"#dddddd\") |> worn(0.3)");
    assert_eq!(own[0]["kind"], "dirt");
}

#[test]
fn a_tint_in_lacquer_leaves_its_clear_coat_alone() {
    let on = |mask: &str| looks_of(&format!("show box(20cm,20cm,20cm) |> lacquer(\"#151a24\", 0.22) |> coat({mask}, paint(\"#2a303a\", 0.45))"));
    let rough = |v: &Value| v["rough"].as_f64().expect("rough");
    for mask in ["noise(7cm, 0.45, soft: 1) * 0.35", "noise(7cm) * 0.8 * (ramp(\"up\", 5cm, 1cm) * 0.5)"] {
        let (r, m) = on(mask);
        assert_eq!(m["clearcoat"]["factor"], 1.0, "{mask}: {m}");
        assert!(rough(&r["base"]) == 0.22 && r["base"]["name"] == "lacquer", "{mask}: {r}");
    }
    // as thick as paint gets somewhere: the lacquer shines round it, not over it
    for mask in ["noise(7cm)", "noise(7cm) * 0.6", "1 - noise(7cm) * 0.5"] {
        let (r, m) = on(mask);
        assert!(m["clearcoat"].is_null(), "{mask}: {m}");
        assert!(rough(&r["base"]) < 0.1 && r["base"]["name"] == "lacquer", "{mask}: {r}");
    }
    // other paint is made as it was
    let (r, _) = looks_of("show box(20cm,20cm,20cm) |> paint(\"#151a24\", 0.22) |> coat(noise(7cm) * 0.35, paint(\"#2a303a\", 0.45))");
    assert_eq!(r["base"]["name"], "paint");
}

#[test]
fn denim_accepts_a_physical_repeat_and_two_yarn_colors() {
    let all = made(r##"show box(8cm,8cm,1cm) |> texture("denim",8cm,"#134063","#d5ceb2")"##);
    let tex = all.iter().find(|c| c["op"] == "create_texture").unwrap();
    assert_eq!(tex["recipe"]["name"], "denim");
    assert_eq!(tex["recipe"]["colors"].as_array().unwrap().len(), 2);
    assert!((tex["recipe"]["repeat"].as_f64().unwrap() - 0.08).abs() < 1.0e-6);
}

#[test]
fn resolution_survives_finish_layers_and_sets_the_uv_margin() {
    let check = |script: &str, size: u32| {
        let commands = made(script);
        let bake = commands.iter().find(|c| c["op"] == "bake_mesh_textures").unwrap();
        let mesh = commands.iter().find(|c| c["op"] == "create_mesh" && c["id"] == bake["mesh_id"]).unwrap();
        assert_eq!(bake["size"], size, "{script}");
        assert_eq!(mesh["recipe"]["tex_size"], size, "{script}");
    };
    let small = r##"show box(12cm,10cm,1cm) |> enamel_paint("#2f6f73")"##;
    check(&format!("{small} |> res(4096) |> wear(0.46)"), 4096);
    check(&format!("{small} |> wear(0.46) |> res(1024) |> dirt() |> grime()"), 1024);
    check(&format!("{small} |> res(4096) |> wear(0.46) |> res(512) |> grime()"), 512);
    check(&format!(r#"{small} |> res(4096) |> dirt() |> res(512) |> text("A", 1cm)"#), 512);
    check(&format!("{small} |> res(4096) |> dirt(0.0) |> wear(0.0)"), 4096);
    check(&format!("{small} |> wear(0.46)"), 256);
    check(r#"show box(2m,1m,5cm) |> texture("rust", 30cm) |> res(256) |> dirt()"#, 256);
}

#[test]
fn the_word_index_shows_a_working_coat_in_mask_then_look_order() {
    let index = include_str!("../../../docs/words.md");
    let row = index.lines().find(|l| l.starts_with("**Paint by place:**")).unwrap();
    let example = row.split('`').find(|s| s.starts_with("coat(")).expect("an example coat");
    let steps = layers(&format!("show box(20cm,20cm,20cm) |> paint(\"#356864\") |> {example}"));
    assert_eq!(steps.len(), 1);
    assert!(steps[0]["coat"]["mask"].is_object());
}

#[test]
fn a_reversed_coat_points_to_the_argument_order() {
    for look in ["paint(\"#f2c243\")", "lacquer(\"#abcd12\")", "texture(\"wood\", 3cm)"] {
        let e = wrong(&format!("show box(20cm,20cm,20cm) |> paint(\"#356864\") |> coat({look}, facing(\"up\", 50deg))"));
        assert!(e.contains("mask first") && e.contains("coat(mask, paint("), "{e}");
    }
    let e = wrong("show box(20cm,20cm,20cm) |> paint(\"#356864\") |> coat(missing_mask, dirt())");
    assert!(e.contains("missing_mask") && !e.contains("mask first"), "{e}");
}
