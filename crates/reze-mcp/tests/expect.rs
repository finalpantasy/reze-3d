use reze_mcp::Server;
use serde_json::{json, Value};

const STOOL: &str = "# expect all: size x 40cm\n# expect all: bottom 0\n# expect leg*: count 2\n# expect leg*: bottom 0\n# expect leg*: spread x 30cm +-2mm\n# expect seat: top 45cm\n# expect seat: gap leg* 0\n# expect seat: size x 40cm\npart seat = box(40cm, 4cm, 30cm) |> move(0, 43cm, 0)\npart leg_left = box(4cm, 41cm, 4cm) |> move(-15cm, 20.5cm, 0)\npart leg_right = box(4cm, 41cm, 4cm) |> move(15cm, 20.5cm, 0)\n";

fn call(s: &mut Server, name: &str, args: Value) -> String {
    let line = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}}).to_string();
    let answer: Value = serde_json::from_str(&s.handle_line(&line).unwrap()).unwrap();
    answer["result"]["content"][0]["text"].as_str().unwrap().to_string()
}

#[test]
fn expectations_are_measured_and_edits_say_what_changed() {
    let dir = std::env::temp_dir().join(format!("reze-expect-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("stool.glb");
    let mut s = Server::default();
    let made = call(&mut s, "make", json!({"script": STOOL, "out": out.to_str().unwrap(), "picture": false}));
    assert!(made.contains("expect: 8 of 8 hold"), "{made}");
    let edited = call(&mut s, "edit", json!({"name": "leg_right", "code": "box(4cm, 39cm, 4cm) |> move(15cm, 21.5cm, 0)", "picture": false}));
    assert!(edited.contains("expect: 7 of 8 hold"), "{edited}");
    assert!(edited.contains("line 4: expect leg*: bottom 0 -> leg_right: measured 0.02 m"), "{edited}");
    assert!(edited.contains("leg_right: size y -20 mm, moved y +10 mm"), "{edited}");
    assert!(edited.contains("2 parts as before"), "{edited}");
    let checked = call(&mut s, "check", json!({}));
    assert!(checked.starts_with("expect: 7 of 8 hold"), "{checked}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_wrong_expectation_says_what_is_wrong() {
    let dir = std::env::temp_dir().join(format!("reze-expect-bad-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("a.glb");
    let mut s = Server::default();
    let script = "# expect lidd: top 1m\n# expect lid: top 12\n# expect lid: tall 1m\n# expect lid: size y 20cm\n# we expect nothing of this line: none\npart lid = box(10cm, 10cm, 10cm)\nshow lid\n";
    let made = call(&mut s, "make", json!({"script": script, "out": out.to_str().unwrap(), "picture": false}));
    for said in [
        "expect: 0 of 4 hold",
        "no part is called 'lidd'; did you mean 'lid'?",
        "'12' needs a unit",
        "there is no check 'tall'",
        "measured 0.1 m, want 0.2 m (-100 mm, allowed 1 mm)",
    ] {
        assert!(made.contains(said), "{said}\n{made}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// What `make` says of a script with these `expect` lines.
fn made(name: &str, script: &str) -> String {
    let dir = std::env::temp_dir().join(format!("reze-expect-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let said = call(&mut Server::default(), "make", json!({"script": script, "out": dir.join("a.glb").to_str().unwrap(), "picture": false}));
    let _ = std::fs::remove_dir_all(dir);
    said
}

#[test]
fn holes_that_go_through_are_counted() {
    // a cylinder stands on its base, so it has to start below the plate
    let plate = |up: &str| format!(
        "# expect plate: holes 2\npart plate = box(100mm, 10mm, 40mm) - (cylinder(4mm, 30mm) |> move(-30mm, -10mm, 0mm)) - (cylinder(4mm, 30mm) |> move(30mm, {up}, 0mm))\n"
    );
    let good = made("through", &plate("-10mm"));
    assert!(good.contains("expect: 1 of 1 hold"), "{good}");
    let blind = made("blind", &plate("0mm"));
    assert!(blind.contains("found 1 holes that go through, want 2"), "{blind}");
    let hollow = made("hollow", "# expect a: sealed 0\npart a = box(40mm,40mm,40mm) - box(10mm,10mm,10mm)\n");
    assert!(hollow.contains("found 1 sealed hollows, want 0"), "{hollow}");
    let round = made("torus", "# expect a: holes 1\npart a = torus(10cm, 2cm, 32, 16)\n");
    assert!(round.contains("expect: 1 of 1 hold"), "{round}");
}

#[test]
fn walls_and_volume_are_measured() {
    let ask = |wall: &str, volume: &str| made("wall", &format!("# expect a: wall >= {wall}\n# expect a: volume {volume}\npart a = box(40mm,40mm,40mm) - (box(36mm,40mm,36mm) |> move(y: 2mm))\n"));
    // 64 cm3 less 36 x 38 x 36 mm
    let good = ask("2mm", "14.75cm3");
    assert!(good.contains("expect: 2 of 2 hold"), "{good}");
    let bad = ask("3mm", "20cm3 +-1cm3");
    assert!(bad.contains("thinnest 2 mm at") && bad.contains("want at least 3 mm"), "{bad}");
    assert!(bad.contains("measured 14.75 cm3, want 20 cm3 (allowed 1 cm3)"), "{bad}");
    let odd = made("odd", "# expect a: wall 2mm\n# expect a: volume 3\npart a = box(1cm,1cm,1cm)\n");
    assert!(odd.contains("write `wall >= 2mm`") && odd.contains("'3' is not a volume such as 12cm3"), "{odd}");
}

#[test]
fn a_cut_that_misses_is_told() {
    let said = made("missed", "part a = box(40mm,40mm,40mm) - (cylinder(4mm,60mm) |> move(x: 100mm))\n");
    assert!(said.contains("this cut removes nothing"), "{said}");
}

#[test]
fn a_thin_leaf_keeps_its_thickness_tolerance_and_edit_delta() {
    let out = std::env::temp_dir().join(format!("reze-leaf-{}.glb", std::process::id()));
    let mut s = Server::default();
    let script = "# expect body: size z 0.04mm +-0.001mm\nlet thickness = 0.025mm\nshow box(20mm,10mm,thickness)";
    let made = call(&mut s, "make", json!({"script":script, "out":out, "picture":false}));
    let note = "measured 0.000025 m, want 0.00004 m (-0.015 mm, allowed 0.001 mm)";
    assert!(made.contains("size x y z: 0.02 0.01 0.000025 m") && made.contains(note), "{made}");
    let checked = call(&mut s, "check", json!({}));
    assert!(checked.contains(note), "{checked}");
    let part = call(&mut s, "measure", json!({"part":"body"}));
    assert!(part.contains("from (-0.01, -0.005, -0.0000125) to (0.01, 0.005, 0.0000125)"), "{part}");
    let edit = call(&mut s, "edit", json!({"name":"thickness", "code":"0.04mm", "picture":false}));
    assert!(edit.contains("expect: 1 of 1 hold") && edit.contains("size z +0.015 mm"), "{edit}");
    std::fs::remove_file(out).unwrap();
}

#[test]
fn a_small_clearance_has_distinct_endpoints() {
    let out = std::env::temp_dir().join(format!("reze-fit-{}.glb", std::process::id()));
    let mut s = Server::default();
    let script = "part left = box(1mm,1mm,1mm)\npart right = box(1mm,1mm,1mm) |> move(x:1.02mm)";
    call(&mut s, "make", json!({"script":script, "out":out, "picture":false}));
    let gap = call(&mut s, "measure", json!({"gap":["left","right"]}));
    assert!(gap.contains("gap 0.00002 m, from (0.0005,") && gap.contains("to (0.00052,"), "{gap}");
    assert!(gap.contains("x 0.00002 apart"), "{gap}");
    let at = call(&mut s, "measure", json!({"at":[0.00051,0.,0.]}));
    assert_eq!(at.matches("0.00001 m from its surface").count(), 2, "{at}");
    std::fs::remove_file(out).unwrap();
}
