//! Every modifier step, from script text to a finished mesh.

use reze_geom::{eval_geom_op, modify::is_watertight};
use reze_ops::GeomOp;
use reze_types::MeshData;

fn meshes(src: &str) -> Vec<MeshData> {
    let commands = reze_script::compile(src, &[]).unwrap_or_else(|e| panic!("{e}\n{src}"));
    commands
        .iter()
        .filter(|c| c["op"] == "create_mesh")
        .map(|c| {
            let op: GeomOp = serde_json::from_value(c["recipe"].clone()).expect("recipe parses");
            eval_geom_op(&op, true).unwrap_or_else(|e| panic!("{e}\n{src}")).0
        })
        .collect()
}

fn one(src: &str) -> MeshData {
    let mut m = meshes(src);
    assert_eq!(m.len(), 1);
    m.remove(0)
}

fn closed(src: &str) -> MeshData {
    let m = one(src);
    assert!(is_watertight(&m), "not watertight: {src}");
    m
}

fn size(m: &MeshData) -> [f32; 3] {
    let (lo, hi) = m.bounds();
    [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]]
}

fn near(a: f32, b: f32, within: f32) {
    assert!((a - b).abs() <= within, "{a} is not {b} (within {within})");
}

#[test]
fn copies() {
    let m = closed("show box(10cm,10cm,10cm) |> grid(3,2,4, 20cm)");
    assert_eq!(m.indices.len(), 12 * 24);
    near(size(&m)[0], 0.5, 1e-4);
    near(size(&m)[2], 0.7, 1e-4);
    let m = closed("show box(10cm,10cm,10cm) |> ring(8, 1m)");
    assert_eq!(m.indices.len(), 12 * 8);
    near(size(&m)[0], 2.1, 1e-4);
    let m = closed("show box(2cm,2cm,10cm) |> along(20cm, 0m,0m,0m, 0m,0m,1m)");
    assert_eq!(m.indices.len(), 12 * 6);
    near(size(&m)[2], 1.1, 1e-3);
    // turned with the curve: on a path along +x the long side lies along x
    let m = closed("show box(2cm,2cm,10cm) |> along(2, 0m,0m,0m, 1m,0m,0m)");
    near(size(&m)[0], 1.1, 1e-3);
    near(size(&m)[2], 0.02, 1e-3);
    let m = closed("show sphere(2cm, 8) |> scatter(box(2m,10cm,2m), 40, 7, 0.5, 1.5, 10deg)");
    assert_eq!(m.indices.len(), one("show sphere(2cm, 8)").indices.len() * 40);
    let again = one("show sphere(2cm, 8) |> scatter(box(2m,10cm,2m), 40, 7, 0.5, 1.5, 10deg)");
    assert_eq!(m.positions, again.positions);
}

#[test]
fn bend_along_keeps_length() {
    let m = closed("show box(10cm,10cm,1m) |> move(0m,0m,50cm) |> bend_along(0m,0m,0m, 0m,0m,50cm, 50cm,0m,1m)");
    let s = size(&m);
    assert!(s[0] > 0.2 && s[2] < 1.05, "{s:?}");
}

#[test]
fn decimate_and_remesh() {
    let full = one("show sphere(1m, 96)").indices.len();
    let m = closed("show sphere(1m, 96) |> decimate(0.1)");
    assert!(m.indices.len() <= full / 9, "{} of {full}", m.indices.len());
    near(size(&m)[0], 2.0, 0.05);
    let m = closed("show sphere(1m, 96) |> decimate(500)");
    assert!(m.indices.len() <= 550);
    let m = closed("show box(1m,50cm,30cm) |> remesh(5cm)");
    near(size(&m)[0], 1.0, 1e-4);
    near(size(&m)[1], 0.5, 1e-4);
    near(m.signed_volume() as f32, 0.15, 1e-4);
    let long = m
        .indices
        .iter()
        .flat_map(|t| (0..3).map(move |k| (t[k], t[(k + 1) % 3])))
        .map(|(a, b)| {
            let (p, q) = (m.positions[a as usize], m.positions[b as usize]);
            (0..3).map(|k| (p[k] - q[k]).powi(2)).sum::<f32>().sqrt()
        })
        .fold(0.0, f32::max);
    assert!(long < 0.09, "longest edge {long}");
    closed("show cylinder(30cm, 1m, 48) - cylinder(15cm, 2m, 48) |> remesh(4cm)");
}

#[test]
fn moving_points() {
    let m = closed("show box(1m,1m,1m) |> remesh(10cm) |> smooth(0.5, 10)");
    assert!(size(&m)[0] <= 1.0 && m.signed_volume() < 0.99);
    let m = closed("show sphere(50cm, 48) |> displace(5cm, 20cm, 3)");
    assert!(size(&m)[0] > 1.0 && size(&m)[0] < 1.11);
    let m = closed("show box(1m,1m,1m) |> lattice(2,2,2, 1,1,1, 50cm,0m,0m)");
    near(m.bounds().1[0], 1.0, 1e-4);
    near(m.bounds().0[0], -0.5, 1e-4);
    let m = closed("show box(2m,2m,2m) |> shrinkwrap(sphere(50cm, 64), 10cm)");
    for p in &m.positions {
        near(p.iter().map(|v| v * v).sum::<f32>().sqrt(), 0.6, 0.01);
    }
}

#[test]
fn unsupported_names_cannot_silently_change_modifiers() {
    for src in [
        r#"show box(1m,1m,1m) |> slice("x", at: 0.25m)"#,
        "show box(1m,1m,1m) |> smooth(1, times: 4)",
        "show nothing(extra: 1)",
    ] {
        let e = reze_script::compile(src, &[]).unwrap_err();
        assert!(e.contains("without names"), "{e}");
    }
    reze_script::compile(r#"show box(1m,1m,1m) |> slice("x", 0.25m)"#, &[]).unwrap();
}

#[test]
fn slice_caps_the_cut() {
    let m = closed("show box(1m,1m,1m) |> slice(\"-y\", 0m)");
    near(m.signed_volume() as f32, 0.5, 1e-5);
    near(m.bounds().1[1], 0.0, 1e-5);
    // a cut through a ring leaves a cap with a hole in it
    let m = closed("show cylinder(50cm, 1m, 64) - cylinder(25cm, 3m, 64) |> slice(0m,40cm,0m, 1,2,0)");
    assert!(m.signed_volume() > 0.0);
    closed("show torus(50cm, 10cm) |> slice(\"+x\")");
}

#[test]
fn wireframe_is_one_closed_frame() {
    let m = closed("show box(1m,1m,1m) |> wireframe(5cm)");
    let s = size(&m);
    near(s[0], 1.05, 1e-3);
    assert!(m.signed_volume() < 0.1, "{}", m.signed_volume());
    closed("show sphere(50cm, 12) |> wireframe(2cm)");
}

#[test]
fn faces_push_inset_extrude() {
    let m = closed("show box(1m,1m,1m) |> faces(\"+y\") |> extrude(50cm)");
    near(m.signed_volume() as f32, 1.5, 1e-5);
    let m = closed("show box(1m,1m,1m) |> faces(\"+y\") |> inset(20cm) |> extrude(50cm)");
    near(m.signed_volume() as f32, 1.0 + 0.6 * 0.6 * 0.5, 1e-5);
    let m = closed("show box(1m,1m,1m) |> faces(\"+y\") |> inset(20cm) |> push(-30cm)");
    near(m.signed_volume() as f32, 1.0 - 0.3 / 3.0 * (1.0 + 0.36 + 0.6), 1e-5);
    let m = closed("show box(1m,1m,1m) |> faces(\"+x\") |> push(10cm)");
    near(m.signed_volume() as f32, 1.1, 1e-5);
    let m = closed("show cylinder(50cm, 1m, 32) |> faces(\"+y\") |> inset(10cm) |> extrude(-20cm)");
    assert!(m.signed_volume() > 0.5);
    closed("show box(1m,1m,1m) |> faces(-1m,0m,-1m, 1m,1m,1m) |> push(1cm)");
    closed("show sphere(50cm, 32) |> faces(\"+y\", 50deg) |> inset(3cm) |> extrude(10cm)");
}

#[test]
fn errors_say_what_to_do() {
    let fail = |s: &str| reze_script::compile(s, &[]).unwrap_err();
    assert!(fail("show box(1m,1m,1m) |> inset(2cm)").contains("faces("));
    assert!(fail("show box(1m,1m,1m) |> remesh(2)").contains("length"));
    let op = reze_script::compile("show box(1m,1m,1m) |> faces(\"+y\") |> inset(2m)", &[]).unwrap();
    let recipe = op.iter().find(|c| c["op"] == "create_mesh").unwrap()["recipe"].clone();
    let e = eval_geom_op(&serde_json::from_value(recipe).unwrap(), true).unwrap_err();
    assert!(e.to_string().contains("too wide"), "{e}");
}

#[test]
fn wireframe_keeps_the_edges_of_fine_surfaces() {
    // (points near the poles are closer than the watertight check can tell apart)
    let m = one("show sphere(1m, 317) |> wireframe(3mm)");
    assert!(m.indices.len() > 500_000, "{}", m.indices.len());
}

#[test]
fn a_sliced_shape_can_be_cut_and_can_cut() {
    for src in [
        "show (box(4cm,4cm,4cm) |> slice(\"-y\",1cm)) - box(2cm,2cm,9cm)",
        "show box(9cm,2cm,2cm) - (box(4cm,4cm,4cm) |> slice(\"-y\",1cm))",
    ] {
        assert!(closed(src).indices.len() > 12, "{src}");
    }
}

#[test]
fn bevel_steps_are_whole_numbers_up_to_the_limit() {
    let make = |n: &str| format!("show box(10cm,10cm,10cm) |> bevel(5mm,steps:{n})");
    let [a, b] = ["16", "32"].map(|n| one(&make(n)).indices.len());
    assert!(b > a, "{a} {b}");
    for n in ["16.8", "33", "0.5"] {
        let e = reze_script::compile(&make(n), &[]).err().map(|e| e.to_string()).unwrap_or_default();
        assert!(e.contains("1 to 32") && e.contains(n), "{n}: {e}");
    }
}

#[test]
fn any_number_of_cuts_on_one_shape() {
    // every ball overlaps the next, so each one is a cut of its own
    let at_once = "show box(2m,20cm,20cm) - (for i in 0..150: sphere(3cm, 12) |> move(i*1.2cm - 90cm, 10cm, (i%2)*1cm))";
    let mut one_by_one = String::from("let b0 = box(2m,20cm,20cm)\n");
    for i in 0..150 {
        let x = i as f64 * 1.2 - 90.0;
        one_by_one += &format!("let b{} = b{i} - (sphere(3cm, 12) |> move({x}cm, 10cm, {}cm))\n", i + 1, i % 2);
    }
    one_by_one += "show b150";
    for src in [at_once, &one_by_one] {
        for c in reze_script::compile(src, &[]).unwrap() {
            // the program reads its commands from text
            serde_json::from_str::<serde_json::Value>(&c.to_string()).expect("the recipe can be read back");
        }
        assert!(closed(src).indices.len() > 1000);
    }
}

fn volume(m: &MeshData) -> f64 {
    m.indices.iter().map(|t| {
        let [a, b, c] = t.map(|i| glam::DVec3::from_array(m.positions[i as usize].map(f64::from)));
        a.dot(b.cross(c)) / 6.0
    }).sum()
}

#[test]
fn slicing_a_cut_shape_leaves_no_empty_triangles() {
    let whole = "(sphere(0.20m, 48) |> move(0m, 0.70m, 0m)) |> common(cylinder(0.15m, 0.40m, 64) |> move(0m, 0.50m, 0m))";
    let parts = ["+y", "-y"].map(|side| {
        let m = closed(&format!("show {whole} |> slice(\"{side}\", 0.80m)"));
        let empty: Vec<_> = m.indices.iter().map(|t| t.map(|i| glam::DVec3::from_array(m.positions[i as usize].map(f64::from))))
            .filter(|[a, b, c]| (*b - *a).cross(*c - *a).length() < 2e-11).collect();
        for t in empty.iter().take(6) {
            println!("{side} {t:?}");
        }
        assert_eq!(empty.len(), 0, "{side}");
        volume(&m)
    });
    let all = volume(&closed(&format!("show {whole}")));
    assert!((parts[0] + parts[1] - all).abs() < all * 1e-6, "{parts:?} {all}");
}

#[test]
fn hundreds_of_cuts_line_by_line() {
    let mut src = String::from("let b = box(4m,20cm,4m)\n");
    for i in 0..700 {
        src += &format!("let b = b - (box(3cm,1m,3cm) |> move({}cm, 0m, {}cm))\n", (i % 60) * 6 - 180, i / 60 * 6 - 180);
    }
    for c in reze_script::compile(&(src.clone() + "show b"), &[]).unwrap() {
        serde_json::from_str::<serde_json::Value>(&c.to_string()).expect("the recipe can be read back");
    }
    let v = volume(&closed(&(src + "show b")));
    assert!((v - (3.2 - 700.0 * 0.03 * 0.03 * 0.2)).abs() < 1e-4, "{v}");
}

#[test]
fn an_opening_goes_through_a_wall_seen_at_a_slant() {
    let src = "let b = skin(2cm,2cm, half(0.02, 90cm,0m,25cm, 90cm,1.7m,10cm), half(0.02, 90cm,0m,25cm, 90cm,1.7m,10cm) |> move(0m,0m,1m))
let o = outline(0, -30cm,20cm,5cm, 84cm,20cm,5cm, 84cm,80cm,5cm, -30cm,80cm,5cm) |> rotate_x(90deg) |> move(0m,-1m,0m)
show opening(shell(b, 36mm), o, 5mm, 42mm)";
    let whole = closed(&src.replace("opening(shell(b, 36mm), o, 5mm, 42mm)", "shell(b, 36mm)"));
    let m = closed(src);
    // a hole right through takes out its area times the wall
    let gone = volume(&whole) - volume(&m);
    assert!(gone > 1.14 * 0.6 * 0.036 * 0.9, "{gone}");
}

#[test]
fn an_opening_across_a_hole_says_so() {
    let make = |second: &str| {
        let src = format!("let b = box(2m,2m,20cm)
fn o(y) = outline(0, -50cm,y,2cm, 50cm,y,2cm, 50cm,y + 40cm,2cm, -50cm,y + 40cm,2cm) |> move(0m,0m,2m)
show opening(opening(b, o(0m), 2mm, 1cm), {second}, 2mm, 1cm)");
        let c = reze_script::compile(&src, &[]).unwrap().into_iter().find(|c| c["op"] == "create_mesh").unwrap();
        let op: GeomOp = serde_json::from_value(c["recipe"].clone()).unwrap();
        eval_geom_op(&op, true).err().map(|e| e.to_string()).unwrap_or_default()
    };
    let e = make("o(39cm)");
    let by: f64 = e.split("by ").nth(1).and_then(|s| s.split(' ').next()).and_then(|s| s.parse().ok()).unwrap_or(0.0);
    assert!(e.contains("crosses a hole") && (8.0..14.0).contains(&by), "{e}");
    assert_eq!(make("o(45cm)"), "");
    assert!(make("o(80cm)").contains("past the edge"), "{}", make("o(80cm)"));
}

#[test]
fn a_curved_cutter_cuts() {
    // a kettle's wall and the port for its spout
    let bent = "bend_along(50mm,65mm,0mm, 67mm,67mm,0mm, 90mm,73mm,0mm, 109mm,103mm,0mm, 133mm,130mm,0mm, 137mm,135mm,0mm, 140mm,137mm,0mm)";
    let port = |ends: &str| format!("skin({ends}, oval(22mm,22mm), oval(19mm,19mm) |> move(0mm,0mm,25mm), oval(14mm,14mm) |> move(0mm,0mm,50mm), oval(9mm,9mm) |> move(0mm,0mm,75mm), oval(6mm,6mm) |> move(0mm,0mm,100mm)) |> {bent}");
    let wall = "lathe(64, 66mm,0mm, 68mm,0mm, 68mm,130mm, 66mm,130mm, 66mm,0mm)";
    let before = volume(&closed(&format!("show {wall}")));
    let after = volume(&closed(&format!("show {wall} - ({})", port("0mm,0mm"))));
    assert!(after < before * 0.999 && after > before * 0.9, "{before} {after}");

    // a bend, a remesh and a displacement keep a closed solid closed
    for cutter in [
        "box(10cm,10cm,1m) |> move(0m,0m,50cm) |> bend_along(0m,0m,0m, 0m,0m,50cm, 50cm,0m,1m)",
        "sphere(20cm, 24) |> remesh(2cm) |> move(0m,0m,50cm)",
        "sphere(20cm, 24) |> displace(2mm, 5cm, 4) |> move(0m,0m,50cm)",
    ] {
        let v = volume(&closed(&format!("show box(1m,1m,1m) - ({cutter})")));
        assert!(v > 0.9 && v < 0.999, "{cutter}: {v}");
    }

    let c = reze_script::compile(&format!("show {wall} - (lathe(16, 9mm,0mm, 9mm,100mm) |> faces(\"+y\") |> delete())"), &[]).unwrap();
    let op: GeomOp = serde_json::from_value(c.iter().find(|c| c["op"] == "create_mesh").unwrap()["recipe"].clone()).unwrap();
    let e = eval_geom_op(&op, true).unwrap_err().to_string();
    assert!(e.contains("(the second shape: ") && e.contains("close_holes()"), "{e}");
}

/// A hole that runs off a door is the opening's fault, and the message says where and how far.
#[test]
fn an_opening_past_the_edge_of_a_panel_is_named() {
    let src = "let b = box(1m, 1m, 1m) |> bevel(20cm, 8)
fn o(w, h) = outline(0, 0m-w,0m-h,1cm, w,0m-h,1cm, w,h,1cm, 0m-w,h,1cm) |> move(0m, 0m, 3m)
show opening(panel(b, o(10cm, 5cm), 0.5mm, 8mm), o(9cm, 5.1cm), 0.5mm, 3cm)";
    let c = reze_script::compile(src, &[]).unwrap().into_iter().find(|c| c["op"] == "create_mesh").unwrap();
    let op: GeomOp = serde_json::from_value(c["recipe"].clone()).unwrap();
    let e = eval_geom_op(&op, true).expect_err("the hole runs off the door").to_string();
    let by: f64 = e.split("about ").nth(1).and_then(|s| s.split(' ').next()).and_then(|s| s.parse().ok()).unwrap_or(0.0);
    assert!(e.contains("opening: the hole reaches past the edge") && e.contains("near (") && (0.5..2.0).contains(&by), "{e}");
}

/// A note from inside a used file has the script's line and the line in that file.
#[test]
fn a_note_from_a_used_file_says_which_line() {
    let dir = std::env::temp_dir().join(format!("reze-note-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("inner.rz"), "# a pipe\n\n\nshow tube(5cm, 40cm, 0m,0m,0m, 0m,30cm,0m, 30cm,30cm,0m)\n").unwrap();
    let c = reze_script::compile_shared_in("use \"inner.rz\"\nshow inner", &[], &dir, reze_script::Share::Off, false).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(c.notes.iter().any(|n| n.starts_with("line 1: ") && n.ends_with("(line 4 of inner.rz)")), "{:?}", c.notes);
}

/// A user's function beats the built-in helper of the same name in any order; two user files are told apart.
#[test]
fn a_users_function_wins_over_the_parts_helpers() {
    let dir = std::env::temp_dir().join(format!("reze-names-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("red.rz"), "fn body(m) = m |> paint(\"#ff0000\", 0.5)\n").unwrap();
    std::fs::write(dir.join("blue.rz"), "fn body(m) = m |> paint(\"#0000ff\", 0.5)\n").unwrap();
    let run = |s: &str| {
        let c = reze_script::compile_shared_in(s, &[], &dir, reze_script::Share::Off, false).unwrap();
        (format!("{:?}", c.commands), c.notes)
    };
    for uses in ["use \"red.rz\"\nuse \"parts\"", "use \"parts\"\nuse \"red.rz\""] {
        let (made, notes) = run(&format!("{uses}\nshow body(box(1m, 1m, 1m))"));
        let (red, none) = run("use \"red.rz\"\nshow body(box(1m, 1m, 1m))");
        assert!(made == red && notes == none && notes.is_empty(), "{uses}: {notes:?}");
        // the parts go on using their own helpers
        assert_eq!(run(&format!("{uses}\nshow disc_wheel()")).0, run("use \"parts\"\nshow disc_wheel()").0);
    }
    let (made, notes) = run("use \"red.rz\"\nuse \"blue.rz\"\nshow body(box(1m, 1m, 1m))");
    let blue = run("use \"blue.rz\"\nshow body(box(1m, 1m, 1m))").0;
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(made, blue);
    assert!(notes.len() == 1 && notes[0].starts_with("line 2: both red.rz and blue.rz define 'body'"), "{notes:?}");
}

/// Triangles of the built shape that face against their shading, and triangles without area.
fn flawed(src: &str) -> (usize, usize) {
    let c = reze_script::compile(src, &[]).unwrap().into_iter().find(|c| c["op"] == "create_mesh").unwrap();
    let (m, _) = eval_geom_op(&serde_json::from_value(c["recipe"].clone()).unwrap(), true).unwrap();
    let (mut back, mut flat) = (0, 0);
    for t in &m.indices {
        let [a, b, c] = t.map(|i| glam::Vec3::from(m.positions[i as usize]));
        let cross = (b - a).cross(c - a);
        flat += (cross.length() < 2e-11) as usize;
        back += t.iter().all(|i| cross.normalize_or_zero().dot(glam::Vec3::from(m.normals[*i as usize])) < -0.3) as usize;
    }
    (back, flat)
}

/// The upper half of a truck cab, `e` inside its skin.
const CAB: &str = "
fn sec(e, h, f, a, da, b, db, m, r, ra, rb) = half(0.010, a - e*0.45, da + e - f, ra - e*0.4, b - e*0.88, db + e*0.5 - f, rb - e*0.4, m - e, 0m, 90cm, r - e, 94cm - e, 9cm - e*0.6) |> move(0m, 0m, h)
fn cab(e) = skin(0m, 5cm,
  sec(e, 58cm + e, 1.345m, 94cm,0mm, 1.125m,16cm, 1.188m,1.165m, 24cm,16cm), sec(e, 1.17m, 1.347m, 94cm,0mm, 1.125m,16cm, 1.188m,1.165m, 24cm,16cm),
  sec(e, 1.70m, 1.341m, 96cm,3mm, 1.140m,16.5cm, 1.190m,1.170m, 24cm,16cm), sec(e, 1.98m, 1.322m, 98cm,8mm, 1.148m,16.5cm, 1.190m,1.172m, 22cm,16cm),
  sec(e, 2.20m, 1.240m, 1.00m,14mm, 1.140m,16cm, 1.184m,1.170m, 20cm,15cm), sec(e, 2.55m, 1.100m, 99cm,16mm, 1.120m,15cm, 1.166m,1.158m, 20cm,15cm),
  sec(e, 2.92m, 95cm, 97cm,18mm, 1.095m,14.5cm, 1.140m,1.140m, 20cm,15cm), sec(e, 3.12m - e*0.4, 86cm, 95cm,20mm, 1.075m,14.5cm, 1.110m,1.110m, 20cm,15cm),
  sec(e, 3.31m - e*0.7, 75cm, 92cm,24mm, 1.040m,14.5cm, 1.075m,1.080m, 20cm,15cm), sec(e, 3.42m - e, 60cm, 87cm,30mm, 98cm,14cm, 1.020m,1.035m, 20cm,14cm),
  sec(e, 3.495m - e, 36cm, 77cm,40mm, 88cm,13cm, 92cm,95cm, 18cm,12cm)) |> rotate_x(-90deg)
";

/// A rounded end after sections whose slopes differ a lot between neighbors must not fold through itself.
#[test]
fn a_domed_end_does_not_fold_through_itself() {
    assert_eq!(flawed(&format!("{CAB}show cab(8mm)")).0, 0, "triangles facing the wrong way");
}

/// Straight edges of an outline leave rows of points in one line on a curved body.
#[test]
fn a_hole_in_a_curved_body_has_no_backward_slivers() {
    let o = "fn latch() = outline(0, -24.8cm,1.532m,1.2cm, -1.6cm,1.532m,1.2cm, -1.6cm,1.628m,1.2cm, -24.8cm,1.628m,1.2cm) |> rotate_y(90deg) |> move(3m, 0m, 0m)\n\
             fn door() = outline(0, -1.062m,1.197m,3cm, 1cm,1.397m,3cm, 1cm,2.912m,5cm, -76cm,2.912m,10cm, -1.030m,2.11m,60cm) |> rotate_y(90deg) |> move(3m, 0m, 0m)\n";
    for shape in ["opening(cab(0m), latch(), 1mm, 2.6cm)", "opening(panel(cab(0m), door(), 5mm, 4cm), latch(), 1mm, 2.6cm)"] {
        assert_eq!(flawed(&format!("{CAB}{o}show {shape}")), (0, 0), "{shape}: backwards, without area");
    }
}

/// Flat faces with holes come as long thin triangles. On a bent panel those must not show as scratches.
#[test]
fn a_bent_panel_with_two_holes_shades_smoothly() {
    let src = "warp step() = [x, y, z + 4mm*sin(90deg*min(max((x - 5cm)/10cm, 0), 1))]
warp round() = [z*sin(x*1rad/50cm) + 50cm*sin(x*1rad/50cm), y, z*cos(x*1rad/50cm) + 50cm*cos(x*1rad/50cm)]
let upper = prism(6cm, 0m, -30cm,2cm,18mm, -3cm,10cm,30mm, -1cm,32cm,18mm, -20cm,30cm,18mm)
let lower = prism(6cm, 0m, -31cm,-20cm,12mm, -7cm,-15cm,15mm, -5cm,-3cm,10mm, -29cm,-10cm,12mm)
let groove = box(2.4mm, 2m, 2.4mm) |> rotate_y(45deg) |> move(-36cm, 0m, 1cm)
show box(80cm, 70cm, 2cm) - upper - lower - groove |> step() |> round() |> max_edge(1cm)";
    let start = std::time::Instant::now();
    let m = closed(src);
    let took = start.elapsed();
    let empty = flawed(src).1;
    // the painted side right of the step is a cylinder about the y axis, 51.4 cm in radius
    let (mut worst, mut seen, mut long) = (0.0f32, 0, 0.0f32);
    for t in &m.indices {
        let p = t.map(|i| glam::Vec3::from(m.positions[i as usize]));
        long = (0..3).map(|e| p[e].distance(p[(e + 1) % 3])).fold(long, f32::max);
        for (p, i) in p.iter().zip(t) {
            let out = glam::vec3(p.x, 0.0, p.z);
            let n = glam::Vec3::from(m.normals[*i as usize]);
            let left = p.x < 0.0 && p.x > -0.33 && (out.length() - 0.51).abs() < 1e-5;
            if (left || (p.x > 0.17 && (out.length() - 0.514).abs() < 1e-5)) && n.dot(out) > 0.4 && p.y.abs() < 0.349 {
                worst = worst.max(n.angle_between(out).to_degrees());
                seen += 1;
            }
        }
    }
    let n = m.indices.len();
    println!("worst normal {worst:.3} deg over {seen} corners, {n} triangles, {empty} without area, longest edge {long:.4} m, {took:?}");
    assert_eq!(empty, 0, "triangles without area");
    assert!(seen > 5000 && worst < 1.0, "a normal is {worst} deg off the true surface ({seen} looked at)");
    // the second bend may stretch an edge a little after the first cut, never past the limit it is given
    assert!(long < 0.0106, "longest edge {long}");
}

/// A function named like a used file is told apart from the shape of that file; an open lathe outline
/// is mentioned inside a used file too.
#[test]
fn a_function_named_like_a_used_file_is_mentioned() {
    let dir = std::env::temp_dir().join(format!("reze-clash-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("dash.rz"), "fn dash() = box(1m, 1m, 1m)\nshow dash()\n").unwrap();
    std::fs::write(dir.join("ring.rz"), "# a ring\nshow lathe(32, 5cm,0m, 6cm,0m, 6cm,4cm, 5cm,4cm)\n").unwrap();
    let notes = |s: &str| reze_script::compile_shared_in(s, &[], &dir, reze_script::Share::Off, false).unwrap().notes;
    let clash = notes("# a car\nuse \"dash.rz\"\nfn dash(x) = box(x, 1m, 1m)\nshow dash\n");
    let quiet = ["use \"dash.rz\"\nshow dash", "use \"dash.rz\" as d\nfn dash(x) = box(x, 1m, 1m)\nshow d + dash(1m)"].map(notes);
    let open = notes("use \"ring.rz\"\nshow ring");
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(clash.len() == 1 && clash[0].starts_with("line 2: 'dash' is two things") && clash[0].contains("rename the function"), "{clash:?}");
    assert_eq!(quiet, [Vec::<String>::new(), Vec::new()]);
    assert!(open.len() == 1 && open[0].contains("outline is open") && open[0].ends_with("(line 2 of ring.rz)"), "{open:?}");
}

/// Corners of an outline can come from a `for` list, as `[x, y]` or `[x, y, r]`.
#[test]
fn outline_takes_a_list_of_corners() {
    let skin = |o: &str| format!("fn o(h) = {o} |> move(0m, 0m, h)\nshow skin(0m, 0m, o(0m), o(10cm))");
    let written = |r: &str| {
        let corners: Vec<String> = (0..12).map(|i| format!("5cm*cos({i}*30deg), 5cm*sin({i}*30deg), {r}")).collect();
        closed(&skin(&format!("outline(0, {})", corners.join(", "))))
    };
    let ring = "5cm*cos(i*30deg), 5cm*sin(i*30deg)";
    let same = |list: &str, r: &str| {
        let (a, b) = (closed(&skin(list)), written(r));
        assert!(a.positions == b.positions && a.indices == b.indices, "{list}");
    };
    same(&format!("outline(0, for i in 0..12: [{ring}])"), "0mm");
    same(&format!("outline(0, for i in 0..12: [{ring}, 3mm])"), "3mm");
    same(&format!("outline(0, for i in 0..12: [[{ring}], 3mm])"), "3mm");
    // points written one by one, sharp or with a radius after each
    let square = closed(&skin("outline(0, 0m,0m,0m, 9cm,0m,0m, 9cm,9cm,0m, 0m,9cm,0m)"));
    assert_eq!(closed(&skin("outline(0, [0m,0m], [9cm,0m], [9cm,9cm], [0m,9cm])")).positions, square.positions);
    assert_eq!(closed(&skin("outline(0, [0m,0m],0m, [9cm,0m],0m, [9cm,9cm],0m, [0m,9cm],0m)")).positions, square.positions);
    closed(&skin("half(0, [9cm,0m], [9cm,9cm])"));
}

/// `pow` in a warp takes any power above 0: points and shading follow the exact surface.
#[test]
fn a_warp_can_use_any_positive_power() {
    // z drops by 0.3 * |x|^2.4, on a slab 1 m wide
    for warp in ["warp nose(k) = [x, y, z - pow(abs(x), 2.4)*k]\n", "warp nose(k) = [x, y, z - pow(abs(x)/1m, 2.4)*k*1m*1m]\n"] {
        let m = closed(&format!("{warp}show box(1m, 20cm, 10cm) |> nose(0.3/1m) |> max_edge(2cm)"));
        let mut top = 0;
        for (p, n) in m.positions.iter().zip(&m.normals) {
            let x = p[0] as f64;
            let drop = 0.3 * x.abs().powf(2.4);
            let flat = p[2] as f64 + drop;
            assert!(flat > -0.0501 && flat < 0.0501, "{p:?}");
            // away from the rim, the slope of the top is that of the curve
            if (flat - 0.05).abs() < 1e-5 && x.abs() < 0.47 && p[1].abs() < 0.09 && n[2] > 0.5 {
                let slope = 0.72 * x.abs().powf(1.4) * x.signum();
                let want = glam::Vec3::new(slope as f32, 0.0, 1.0).normalize();
                assert!(want.dot(glam::Vec3::from(*n)) > 0.9999, "{p:?} {n:?} {want:?}");
                top += 1;
            }
        }
        assert!(top > 100, "{top}");
    }
    let bad = |power: &str| {
        let s = format!("warp nose() = [x, y, z - pow(x/1m, {power})*1cm]\nshow box(1m, 20cm, 10cm) |> nose() |> max_edge(20cm)");
        let made = reze_script::compile(&s, &[])?;
        let mesh = made.iter().find(|c| c["op"] == "create_mesh").expect("a mesh");
        let op: GeomOp = serde_json::from_value(mesh["recipe"].clone()).expect("recipe parses");
        eval_geom_op(&op, true).map(|_| ()).map_err(|e| e.to_string())
    };
    assert!(bad("2.4").unwrap_err().contains("pow(abs(x), 2.4)"));
    assert!(bad("0-2").unwrap_err().contains("above 0"));
    assert_eq!(bad("3"), Ok(()));
}

/// A thin ring with rounded edges keeps clean shading through a bend, however it is cut up.
#[test]
fn a_bent_ring_shades_like_the_true_surface() {
    let ring = "prism(7mm, 1.5mm, 0cm,0cm,2cm, 25cm,6cm,2cm, 26cm,36cm,2cm, 6cm,36cm,2cm) - prism(5cm, 0m, 1.2cm,1.4cm,1.4cm, 23.8cm,6.9cm,1.4cm, 24.7cm,34.8cm,1.4cm, 6.9cm,34.8cm,1.4cm)";
    for edge in ["", " |> max_edge(5mm)", " |> max_edge(15mm)"] {
        let m = closed(&format!("warp bow() = [x, y, z - x*x*1.1/1m - y*y*0.6/1m]\nshow ({ring}) |> bow(){edge}"));
        let (mut seen, mut worst) = (0, 1.0f32);
        for t in &m.indices {
            let p = t.map(|i| m.positions[i as usize]);
            // triangles of the wide front face
            if !p.iter().all(|p| (p[2] + p[0] * p[0] * 1.1 + p[1] * p[1] * 0.6 - 0.0035).abs() < 1e-5) {
                continue;
            }
            for i in t {
                let (p, n) = (m.positions[*i as usize], glam::Vec3::from(m.normals[*i as usize]));
                worst = worst.min(n.dot(glam::Vec3::new(2.2 * p[0], 1.2 * p[1], 1.0).normalize()));
                seen += 1;
            }
        }
        assert!(seen > 60, "{seen}");
        assert!(worst > 0.9995, "{edge}: {worst}");
    }
    // a fold in the formula stays a hard edge, each side with its own shading
    let m = closed("warp roof() = [x, y, z - abs(x)]\nshow box(20cm, 20cm, 2cm) |> roof() |> max_edge(5cm)");
    for t in &m.indices {
        let p = t.map(|i| glam::Vec3::from(m.positions[i as usize]));
        let face = (p[1] - p[0]).cross(p[2] - p[0]).normalize();
        assert!(t.iter().all(|i| face.dot(glam::Vec3::from(m.normals[*i as usize])) > 0.999), "{p:?}");
    }
}

/// Even triangles larger than a rounding leave the rounding in place.
#[test]
fn remesh_keeps_rounded_edges() {
    let m = closed("show box(20cm, 12cm, 4cm) |> bevel(3mm, 3) |> remesh(6mm)");
    let inner = glam::Vec3::new(0.097, 0.057, 0.017);
    let off = m.indices.iter().map(|t| {
        let mid = t.iter().map(|i| glam::Vec3::from(m.positions[*i as usize])).sum::<glam::Vec3>() / 3.0;
        ((mid.abs() - inner).max(glam::Vec3::ZERO).length() - 0.003).abs()
    });
    let worst = off.fold(0.0, f32::max);
    assert!(worst < 0.0005, "{} mm off", worst * 1000.0);
    // and the flat parts are still evened out
    assert!(m.indices.len() < 9000, "{}", m.indices.len());
}

/// Very fine triangles on a bent panel with holes: closed, even, on the old surface, holes kept.
#[test]
fn remesh_of_a_fine_bent_panel_with_holes() {
    let src = "warp arch() = [x, y, z - 0.6*x*x/1m]
let holes = (cylinder(4cm, 20cm, 64) |> rotate_x(90deg) |> move(-7cm,0cm,-10cm)) + (cylinder(3cm, 20cm, 64) |> rotate_x(90deg) |> move(8cm,1cm,-10cm))
show box(30cm, 18cm, 2cm) - holes |> arch() |> max_edge(1cm) |> remesh(3mm)";
    let m = closed(src);
    let again = one(src);
    assert!(m.positions == again.positions && m.normals == again.normals && m.indices == again.indices);
    let (mut thin, mut worst) = (0, 0f32);
    for t in &m.indices {
        let p = t.map(|i| glam::Vec3::from(m.positions[i as usize]));
        let least = (0..3)
            .map(|k| (p[(k + 1) % 3] - p[k]).angle_between(p[(k + 2) % 3] - p[k]).to_degrees())
            .fold(180.0, f32::min);
        thin += (least < 20.0) as usize;
        // unbent again, the middle of a triangle lies on a flat side or on the wall of a hole
        let q = (p[0] + p[1] + p[2]) / 3.0;
        let z = q.z + 0.6 * q.x * q.x;
        let wall = |x: f32, y: f32, r: f32| ((q.x - x).hypot(q.y - y) - r).abs();
        let off = [(z.abs() - 0.01).abs(), (q.x.abs() - 0.15).abs(), (q.y.abs() - 0.09).abs(), wall(-0.07, 0.0, 0.04), wall(0.08, 0.01, 0.03)];
        worst = worst.max(off.into_iter().fold(1.0, f32::min));
    }
    println!("{} triangles, {thin} thin, {} mm off", m.indices.len(), worst * 1000.0);
    assert!(thin * 200 < m.indices.len(), "{thin} thin of {}", m.indices.len());
    assert!(worst < 0.0002, "{} mm off", worst * 1000.0);
    // the area of the sides makes about 30 000 even triangles
    assert!((28_000..34_000).contains(&m.indices.len()), "{}", m.indices.len());
}

#[test]
fn tiling_a_lathe_changes_only_uv0_and_keeps_whole_wraps() {
    let src = "show lathe(64, 112mm,0mm, 120mm,0mm, 120mm,54mm, 112mm,54mm, 112mm,0mm)";
    let before = one(src);
    for (args, shift) in [("6,1", [0., 0.]), ("6,1,-0.25,0.375", [-0.25, 0.375])] {
        let after = one(&format!("{src} |> tile_uv({args})"));
        let mut expected = before.clone();
        for uv in &mut expected.uvs {
            uv[0] = uv[0] * 6. + shift[0];
            uv[1] += shift[1];
        }
        assert_eq!(after, expected);
        let coords = &after.uvs;
        assert!(coords.iter().any(|uv| uv[0] == shift[0]));
        assert!(coords.iter().any(|uv| uv[0] == 6. + shift[0]));
    }
}

#[test]
fn tile_counts_cannot_open_seams_or_collapse_an_axis() {
    for args in ["", "1", "1,0", "-1,2", "1,1.5", "1m,2", "1,2,0.1", "1,2,0,1mm"] {
        let src = format!("show box(1m,1m,1m) |> tile_uv({args})");
        let err = reze_script::compile(&src, &[]).unwrap_err();
        assert!(err.contains("tile_uv"), "{src}: {err}");
    }
}
