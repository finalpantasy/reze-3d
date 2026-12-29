//! Known changes are planted in small models; the reports must name them and
//! get their size about right, from a camera they are not told.
use glam::{Vec2, Vec3};
use reze_eyes::cli::{find_camera, finish, Ask};
use reze_eyes::compare::{self, Report};
use reze_eyes::image::Img;
use reze_eyes::raster::{draw, edges, picture, Cam, Look};
use reze_eyes::scene::{from_bytes, Model};
use reze_eyes::solve::View;
use reze_eyes::{look, measure, refpic};

#[derive(Clone)]
struct Part {
    name: &'static str,
    color: [f32; 3],
    pos: Vec<Vec3>,
    tris: Vec<[u32; 3]>,
}

fn block(name: &'static str, color: [f32; 3], c: [f32; 3], s: [f32; 3]) -> Part {
    let (c, s) = (Vec3::from(c), Vec3::from(s) * 0.5);
    let mut p = Part { name, color, pos: vec![], tris: vec![] };
    for a in 0..3 {
        for d in [-1.0f32, 1.0] {
            let (u, v) = ((a + 1) % 3, (a + 2) % 3);
            let b = p.pos.len() as u32;
            for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let mut q = Vec3::ZERO;
                q[a] = d;
                q[u] = x * d;
                q[v] = y;
                p.pos.push(c + q * s);
            }
            p.tris.extend([[b, b + 1, b + 2], [b, b + 2, b + 3]]);
        }
    }
    p
}

/// A wheel: round about x.
fn wheel(name: &'static str, c: [f32; 3], r: f32, w: f32) -> Part {
    let (c, n) = (Vec3::from(c), 32u32);
    let mut p = Part { name, color: [0.05, 0.05, 0.05], pos: vec![c - Vec3::X * w * 0.5, c + Vec3::X * w * 0.5], tris: vec![] };
    for i in 0..n {
        let a = i as f32 / n as f32 * std::f32::consts::TAU;
        for x in [-0.5, 0.5] {
            p.pos.push(c + Vec3::new(x * w, r * a.cos(), r * a.sin()));
        }
    }
    for i in 0..n {
        let (a, b) = (2 + i * 2, 2 + (i + 1) % n * 2);
        p.tris.extend([[a, b, b + 1], [a, b + 1, a + 1], [0, b, a], [1, a + 1, b + 1]]);
    }
    p
}

/// A closed soft body; `hump` lifts its back.
fn soft(name: &'static str, hump: f32) -> Part {
    let (n, k) = (64u32, 40u32);
    let mut p = Part { name, color: [0.45, 0.35, 0.22], pos: vec![], tris: vec![] };
    for j in 0..=k {
        let t = j as f32 / k as f32 * std::f32::consts::PI;
        for i in 0..n {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            let mut q = Vec3::new(0.5 * t.sin() * a.cos(), 0.5 * t.sin() * a.sin(), 1.1 * t.cos());
            q.y += 0.1 * q.z * q.z * q.z + hump * (0.5 + q.y) / (1.0 + ((q.z + 0.3) / 0.3).powi(2));
            q.x *= 1.0 - 0.3 * q.z;
            p.pos.push(q + Vec3::Y * 0.9);
        }
    }
    for j in 0..k {
        for i in 0..n {
            let (a, b) = (j * n + i, j * n + (i + 1) % n);
            p.tris.extend([[a, a + n, b + n], [a, b + n, b]]);
        }
    }
    p
}

fn glb(parts: &[Part]) -> Vec<u8> {
    let mut bin: Vec<u8> = vec![];
    let (mut views, mut acc, mut mesh, mut node, mut mat) = (vec![], vec![], vec![], vec![], vec![]);
    for (i, p) in parts.iter().enumerate() {
        for (data, ty, ct, n) in [
            (p.pos.iter().flat_map(|v| v.to_array()).flat_map(f32::to_le_bytes).collect::<Vec<u8>>(), "VEC3", 5126, p.pos.len()),
            (p.tris.iter().flatten().flat_map(|v| v.to_le_bytes()).collect(), "SCALAR", 5125, p.tris.len() * 3),
        ] {
            views.push(serde_json::json!({"buffer": 0, "byteOffset": bin.len(), "byteLength": data.len()}));
            acc.push(serde_json::json!({"bufferView": views.len() - 1, "componentType": ct, "count": n, "type": ty}));
            bin.extend(data);
        }
        mat.push(serde_json::json!({"pbrMetallicRoughness": {"baseColorFactor": [p.color[0], p.color[1], p.color[2], 1.0]}}));
        mesh.push(serde_json::json!({"primitives": [{"attributes": {"POSITION": i * 2}, "indices": i * 2 + 1, "material": i}]}));
        node.push(serde_json::json!({"name": p.name, "mesh": i}));
    }
    let j = serde_json::json!({"asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": (0..parts.len()).collect::<Vec<_>>()}],
        "nodes": node, "meshes": mesh, "materials": mat, "accessors": acc, "bufferViews": views, "buffers": [{"byteLength": bin.len()}]});
    let mut j = j.to_string().into_bytes();
    while j.len() % 4 != 0 {
        j.push(b' ');
    }
    let mut o = b"glTF".to_vec();
    for v in [2, (28 + j.len() + bin.len()) as u32, j.len() as u32, 0x4E4F_534A] {
        o.extend(v.to_le_bytes());
    }
    o.extend(j);
    o.extend((bin.len() as u32).to_le_bytes());
    o.extend(0x004E_4942u32.to_le_bytes());
    o.extend(bin);
    o
}

fn model(parts: &[Part]) -> Model {
    from_bytes(&glb(parts)).expect("test model reads")
}

/// A small truck, 5 m long. Arguments are the planted changes.
fn truck(roof_up: f32, wheel_dz: f32, window: f32) -> Vec<Part> {
    let mut v = vec![
        block("frame", [0.7, 0.4, 0.05], [0.0, 0.8, 0.0], [1.6, 0.5, 5.0]),
        block("cab", [0.75, 0.72, 0.66], [0.0, 1.65, 1.4], [1.7, 1.2, 1.5]),
        block("roof", [0.05, 0.08, 0.1], [0.0, 2.35 + roof_up, 1.4], [1.9, 0.2, 1.7]),
        block("window", [0.02, 0.05, 0.12], [0.84, 1.8, 1.4], [0.08, 0.6, 0.9 * window]),
        block("tank", [0.3, 0.06, 0.04], [0.0, 1.6, -1.2], [1.4, 1.1, 2.2]),
    ];
    for (n, x, z) in [("wheel_fl", 0.9, 1.5), ("wheel_fr", -0.9, 1.5), ("wheel_rl", 0.9, -1.5 + wheel_dz), ("wheel_rr", -0.9, -1.5 + wheel_dz)] {
        v.push(wheel(n, [x, 0.5, z], 0.5, 0.3));
    }
    v
}

fn photo(m: &Model, cam: Cam, w: usize, h: usize) -> Img {
    picture(m, &Look { cam, w, h, mark: &|_| false })
}

/// Black lines on white, like a printed side view.
fn drawing(m: &Model, cam: Cam, w: usize, h: usize) -> Img {
    let b = draw(m, &cam, w, h);
    let mut o = Img::new(w, h, [255; 4]);
    for s in edges(m, &cam, &b, 0.5, true) {
        o.dot(s.q.x - 0.5, s.q.y - 0.5, 1.0, [20, 20, 20]);
    }
    o
}

fn run(m: &Model, pic: &Img, ask: &Ask) -> Report {
    let r = refpic::read(pic, None, 1000, true).expect("reference reads");
    let s = find_camera(m, &r, ask).expect("camera search runs");
    assert_ne!(s.sure, "not solved", "{}", s.why);
    finish(m, &r, &s, ask).expect("report")
}

fn all(r: &Report) -> String {
    r.findings.iter().map(|f| format!("\n  {}", f.text)).collect()
}

fn check(r: &Report, part: &str, axis: usize, want: f32, slack: f32) {
    let hit = r.findings.iter().filter(|f| f.part.starts_with(part) && f.axis == Some(axis)).max_by(|a, b| a.size.total_cmp(&b.size));
    let f = hit.unwrap_or_else(|| panic!("no finding for {part}; got{}", all(r)));
    assert!((f.signed - want).abs() <= slack * want.abs(), "{part}: planted {want}, reported {}; all{}", f.signed, all(r));
}

fn unknown_photo() -> Cam {
    Cam { shift: Vec2::new(0.1, -0.05), ..Cam::look(Vec3::new(0.0, 1.2, 0.0), 57.0, 14.0, 150.0, 1.0 / 9.0, Vec2::new(500.0, 350.0)) }
}

#[test]
fn same_model_has_nothing_to_report() {
    let m = model(&truck(0.0, 0.0, 1.0));
    let r = run(&m, &photo(&m, unknown_photo(), 1000, 700), &Ask::default());
    assert!(r.findings.iter().all(|f| f.size < 0.05), "{}", all(&r));
}

#[test]
fn photo_from_an_unknown_camera() {
    let pic = photo(&model(&truck(0.0, 0.0, 1.0)), unknown_photo(), 1000, 700);
    let r = run(&model(&truck(0.12, -0.15, 1.0)), &pic, &Ask::default());
    check(&r, "roof", 1, 0.12, 0.4);
    check(&r, "wheel_rl", 2, -0.15, 0.4);
}

#[test]
fn side_drawing_names_roof_wheel_and_window() {
    let cam = Cam::look(Vec3::new(0.0, 1.2, 0.0), 90.0, 0.0, 170.0, 0.0, Vec2::new(500.0, 300.0));
    let pic = drawing(&model(&truck(0.0, 0.0, 1.0)), cam, 1000, 600);
    let ask = Ask { view: View::Side, ..Default::default() };
    let r = run(&model(&truck(0.1, -0.11, 0.85)), &pic, &ask);
    check(&r, "roof", 1, 0.1, 0.25);
    check(&r, "wheel_rl", 2, -0.11, 0.25);
    let w = r.findings.iter().find(|f| f.part == "window").unwrap_or_else(|| panic!("window missing{}", all(&r)));
    let p = w.percent.expect("a size change");
    assert!((-19.0..-11.0).contains(&p), "planted -15%, reported {p}");
}

#[test]
fn soft_shape_bulge() {
    let cam = Cam::look(Vec3::new(0.0, 0.9, 0.0), 78.0, 8.0, 330.0, 1.0 / 6.0, Vec2::new(500.0, 350.0));
    let pic = photo(&model(&[soft("body", 0.0)]), cam, 1000, 700);
    let r = run(&model(&[soft("body", 0.1)]), &pic, &Ask::default());
    check(&r, "body", 1, 0.1, 0.4);
}

#[test]
fn a_different_thing_gets_no_numbers() {
    let cam = unknown_photo();
    let pic = photo(&model(&[soft("body", 0.0)]), Cam { s: 300.0, ..cam }, 1000, 700);
    let r = refpic::read(&pic, None, 1000, true).unwrap();
    let ask = Ask::default();
    let m = model(&truck(0.0, 0.0, 1.0));
    let s = find_camera(&m, &r, &ask).unwrap();
    assert_eq!(s.sure, "not solved", "fit {} overlap {}", s.fit, s.iou);
    assert!(finish(&m, &r, &s, &ask).is_none());
}

#[test]
fn busy_background_asks_for_a_mask() {
    let mut pic = Img::new(400, 300, [0; 4]);
    for (i, p) in pic.px.iter_mut().enumerate() {
        let v = ((i as u32).wrapping_mul(2654435761) >> 24) as u8;
        *p = [v, v.wrapping_mul(3), 255 - v, 255];
    }
    let e = refpic::read(&pic, None, 1000, true).err().expect("refused");
    assert!(e.contains("--mask"), "{e}");
}

#[test]
fn measuring_a_drawing_and_a_tilted_plane() {
    let pic = Vec2::new(1000.0, 700.0);
    let (v, _) = measure::measure(pic, "100,100 800,100 = 7m", "a: 100,200 400,200", None).unwrap();
    assert!((v[0].1 - 3.0).abs() < 1e-3);
    // A 4 x 3 m floor seen at an angle, with a 2 m post on it.
    let cam = Cam::look(Vec3::ZERO, 33.0, 28.0, 120.0, 1.0 / 8.0, pic * 0.5);
    let p = |x: f32, y: f32, z: f32| {
        let q = cam.project(Vec3::new(x, y, z)).0;
        format!("{},{}", q.x, q.y)
    };
    let plane = [p(-2.0, 0.0, -1.5), p(2.0, 0.0, -1.5), p(2.0, 0.0, 1.5), p(-2.0, 0.0, 1.5)].join(" ");
    let known = format!("{} {} = 4m", p(-2.0, 0.0, -1.5), p(2.0, 0.0, -1.5));
    let ask = format!("deep: {} {}; height post: {} {}", p(1.0, 0.0, -1.0), p(1.0, 0.0, 1.0), p(0.5, 0.0, 0.5), p(0.5, 2.0, 0.5));
    let (v, notes) = measure::measure(pic, &known, &ask, Some(&plane)).unwrap();
    assert!((v[0].1 - 2.0).abs() < 0.03 && (v[1].1 - 2.0).abs() < 0.05, "{v:?} {notes:?}");
}

#[test]
fn look_check_finds_planted_faults() {
    let clean = look::look(&model(&truck(0.0, 0.0, 1.0)), &[]);
    assert!(clean.iter().all(|i| !["flicker", "floating", "ripple"].contains(&i.kind)), "{:?}", clean.iter().map(|i| &i.text).collect::<Vec<_>>());
    let mut t = truck(0.0, 0.0, 1.0);
    t.push(block("lamp", [0.9, 0.9, 0.2], [0.5, 3.1, 1.4], [0.2, 0.2, 0.2]));
    t.push(block("sticker", [0.9, 0.1, 0.1], [0.3, 1.6, -1.2], [0.8, 0.5, 1.0]));
    t[7] = wheel("wheel_rl", [0.9, 0.5, -1.35], 0.5, 0.3);
    let found = look::look(&model(&t), &[]);
    let has = |k: &str, p: &str| found.iter().any(|i| i.kind == k && i.text.contains(p));
    let list: Vec<_> = found.iter().map(|i| (i.kind, &i.text)).collect();
    assert!(has("floating", "lamp"), "{list:#?}");
    assert!(has("flicker", "sticker"), "{list:#?}");
    assert!(has("symmetry", "wheel_r"), "{list:#?}");
}

#[test]
fn a_mask_makes_a_busy_photo_work() {
    let (cam, m) = (unknown_photo(), model(&truck(0.0, 0.0, 1.0)));
    let mut pic = photo(&m, cam, 1000, 700);
    let b = draw(&m, &cam, 1000, 700);
    let mut mask = Img::new(1000, 700, [0, 0, 0, 255]);
    for i in 0..pic.px.len() {
        if b.tri[i] == u32::MAX {
            let v = 60 + ((i as u32 / 7).wrapping_mul(2654435761) >> 25) as u8;
            pic.px[i] = [v, v / 2, 200 - v, 255];
        } else {
            mask.px[i] = [255; 4];
        }
    }
    let r = refpic::read(&pic, Some(&mask), 1000, true).unwrap();
    let (m, ask) = (model(&truck(0.12, -0.15, 1.0)), Ask::default());
    let s = find_camera(&m, &r, &ask).unwrap();
    let rep = finish(&m, &r, &s, &ask).unwrap_or_else(|| panic!("{}", s.why));
    check(&rep, "roof", 1, 0.12, 0.4);
    check(&rep, "wheel_rl", 2, -0.15, 0.4);
}

/// A plate with two blocks a good way behind it, and the same as someone reads it off the photo who
/// forgets that far things look smaller.
#[test]
fn a_model_read_flat_off_a_photo_is_told_about_its_far_parts() {
    let plate = || block("plate", [0.3, 0.35, 0.4], [0.0, 1.0, 0.0], [2.0, 1.2, 0.1]);
    let bar = || block("bar", [0.7, 0.3, 0.1], [0.0, 0.2, 0.1], [1.2, 0.4, 0.3]);
    let far = |x: f32, half: f32| [
        block("left", [0.8, 0.8, 0.7], [x, 1.0, -0.9], [half * 2.0, half * 2.0, 0.2]),
        block("right", [0.8, 0.8, 0.7], [-x, 1.0, -0.9], [half * 2.0, half * 2.0, 0.2]),
    ];
    let cam = Cam::look(Vec3::new(0.0, 1.0, 0.0), 0.0, 3.0, 260.0, 1.0 / 4.0, Vec2::new(500.0, 350.0));
    let real = model(&[vec![plate(), bar()], far(1.2, 0.45).into()].concat());
    let mut pic = photo(&real, cam, 1000, 700);
    let b = draw(&real, &cam, 1000, 700);
    let mut mask = Img::new(1000, 700, [0, 0, 0, 255]);
    for i in 0..pic.px.len() {
        if b.tri[i] == u32::MAX {
            let v = 60 + ((i as u32 / 7).wrapping_mul(2654435761) >> 25) as u8;
            pic.px[i] = [v, v / 2, 200 - v, 255];
        } else {
            // The grain of a camera.
            let g = ((i as u32).wrapping_mul(2654435761) >> 29) as u8;
            pic.px[i] = [0, 1, 2, 3].map(|c| if c < 3 { pic.px[i][c].saturating_add(g) } else { 255 });
            mask.px[i] = [255; 4];
        }
    }
    let shrink = 4.0 / 4.9;
    let flat = model(&[vec![plate(), bar()], far(1.2 * shrink, 0.45 * shrink).into()].concat());
    let r = refpic::read(&pic, Some(&mask), 1000, true).unwrap();
    let ask = Ask { view: View::Front, ..Ask::default() };
    let s = find_camera(&flat, &r, &ask).unwrap();
    assert!(s.cam.k > 0.0, "{}", s.why);
    let rep = finish(&flat, &r, &s, &ask).unwrap_or_else(|| panic!("{}", s.why));
    assert!(rep.findings.iter().any(|f| f.size > 0.05 && (f.text.contains("left") || f.text.contains("right"))), "{}", all(&rep));
}

#[test]
fn the_picture_and_the_model_are_shown_from_one_camera() {
    let (cam, m) = (unknown_photo(), model(&truck(0.0, 0.0, 1.0)));
    let pic = photo(&m, cam, 700, 500);
    let r = refpic::read(&pic, None, 1000, true).unwrap();
    let over = Img::new(700, 500, [9, 9, 9, 255]);
    let far = |a: &[[u8; 4]], b: &[[u8; 4]]| {
        a.iter().zip(b).map(|(p, q)| (0..3).map(|c| p[c].abs_diff(q[c]) as f64).sum::<f64>()).sum::<f64>() / a.len() as f64
    };
    // a wide picture: the three below each other, 6 pixels apart
    let s = compare::side(&m, &r, &cam, &over);
    assert_eq!((s.w, s.h), (700, 1512));
    let tile = |n: usize| &s.px[n * 506 * 700..(n * 506 + 500) * 700];
    assert_eq!(tile(0), &pic.px[..]);
    assert_eq!(tile(2), &over.px[..]);
    assert!(far(tile(0), tile(1)) < 12.0, "the same model looks the same: {}", far(tile(0), tile(1)));
    let other = Cam::look(cam.c, 200.0, 40.0, cam.s, cam.k, cam.mid);
    assert!(far(tile(0), &compare::side(&m, &r, &other, &over).px[506 * 700..1006 * 700]) > 12.0);
}

#[test]
fn a_change_that_helps_and_hurts_is_called_mixed() {
    let rep = |size: f64, outline: f64| serde_json::json!({"differences": [{"key": "body|place|x", "size_m": size, "text": "body is off"}], "outline_error_percent": outline});
    let said = |a: (f64, f64), b: (f64, f64)| reze_eyes::cli::before_after(&rep(a.0, a.1), &rep(b.0, b.1)).0;
    assert!(said((0.10, 2.0), (0.25, 0.4)).starts_with("The change helped in one way and hurt in another"));
    assert!(said((0.10, 2.0), (0.02, 0.4)).starts_with("The change helped:"));
    assert!(said((0.10, 2.0), (0.10, 2.0)).starts_with("The change made no clear difference"));
    assert!(said((0.02, 0.4), (0.10, 2.0)).starts_with("The change made it worse"));
    for (size, outline, expected) in [(0.25, 0.4, "mixed"), (0.02, 0.4, "improved"), (0.10, 2.0, "unchanged"), (0.25, 3.0, "regressed")] {
        let (_, change) = reze_eyes::cli::before_after(&rep(0.10, 2.0), &rep(size, outline));
        assert_eq!(change["trend"], expected);
    }
}

#[test]
fn a_camera_measured_off_a_drawing_goes_into_compare() {
    use reze_eyes::cli::{compare_run, measure_run};
    let dir = std::env::temp_dir().join(format!("reze-eyes-axes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let at = |n: &str| dir.join(n).to_string_lossy().into_owned();
    // the drawing shows the true truck; the model on hand has its roof 30 cm too high
    let cam = Cam { mid: Vec2::new(500.0, 420.0), ..Cam::look(Vec3::ZERO, 40.0, 30.0, 130.0, 0.0, Vec2::ZERO) };
    drawing(&model(&truck(0.0, 0.0, 1.0)), cam, 1000, 800).save(&dir.join("ref.png")).unwrap();
    std::fs::write(dir.join("model.glb"), glb(&truck(0.3, 0.0, 1.0))).unwrap();
    let px = |p: [f32; 3]| {
        let q = cam.project(Vec3::from(p)).0.round();
        format!("{},{}", q.x, q.y)
    };
    let low = [0.8, 0.55, 2.5];
    let axes = format!("x: {} {}; y: {} {}; z: {} {}", px([-0.8, 0.55, 2.5]), px(low), px([0.7, 1.05, -2.3]), px([0.7, 2.15, -2.3]), px([0.8, 0.55, -2.5]), px(low));
    let known = format!("{} {} = 5m", px([0.8, 0.55, -2.5]), px(low));
    let run = |more: &[&str]| {
        let mut a: Vec<String> = [&at("ref.png"), "--axes", &axes, "--known", &known, "-o", &at("cam"), "--json"].map(String::from).to_vec();
        a.extend(more.iter().map(|s| s.to_string()));
        measure_run(&a).expect("measures").json
    };
    let compare = |more: &[&str]| {
        let mut a: Vec<String> = [&at("model.glb"), "--ref", &at("ref.png"), "--camera", &at("cam/report.json"), "--json"].map(String::from).to_vec();
        a.extend(more.iter().map(|s| s.to_string()));
        compare_run(&a).map(|o| o.json)
    };
    // no place yet: said, not guessed; one pair gives it
    run(&[]);
    assert!(compare(&[]).err().unwrap().contains("--origin"));
    let pair = format!("{}=0.8,0.55,2.5", px(low));
    let by_pair = compare(&["--pairs", &pair]).unwrap();
    let v = run(&["--origin", &px([0.0; 3])]);
    assert!((v["camera"]["azimuth_deg"].as_f64().unwrap() - 40.0).abs() < 1.0 && (v["camera"]["elevation_deg"].as_f64().unwrap() - 30.0).abs() < 1.0, "{v}");
    for r in [by_pair, compare(&[]).unwrap()] {
        assert_eq!(r["camera_sure"], "good", "{r}");
        let roof = r["differences"].as_array().unwrap().iter().find(|d| d["part"].as_str().unwrap().starts_with("roof") && d["axis"] == "y").unwrap_or_else(|| panic!("{r:#}"));
        assert!((roof["signed_m"].as_f64().unwrap() - 0.3).abs() < 0.06, "{roof}");
    }
    // Interior fittings have no visible edges. An otherwise good comparison
    // cannot establish that their placement is right.
    let mut parts = truck(0.3, 0.0, 1.0);
    parts.insert(0, block("seat", [0.2; 3], [0.0, 1.5, 1.4], [0.25; 3]));
    std::fs::write(dir.join("model.glb"), glb(&parts)).unwrap();
    let brief = compare(&["--compact"]).unwrap();
    assert_eq!(brief["trend"], "baseline");
    assert_eq!(brief["unchecked"]["part_fit"][0], "seat", "{brief}");
    assert!(brief["largest"].as_array().unwrap().len() <= 3);
    assert!(brief["largest"][0]["text"].as_str().unwrap().contains("roof"), "{brief}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A sofa, `d` deep, in the way someone measures it a little wrong.
fn sofa(d: f32) -> Vec<Part> {
    let cloth = [0.25, 0.3, 0.45];
    vec![
        block("base", cloth, [0.0, 0.22, 0.0], [1.34, 0.24, d]),
        block("back", cloth, [0.0, 0.5, 0.1 - d * 0.5], [1.34, 0.7, 0.2]),
        block("arm_l", cloth, [0.76, 0.35, 0.0], [0.18, 0.5, d]),
        block("arm_r", cloth, [-0.76, 0.35, 0.0], [0.18, 0.5, d]),
    ]
}

/// A wrong size can hide in the camera while the edges line up. Then it may not say it is certain and close.
#[test]
fn a_camera_bent_by_a_wrong_size_says_so() {
    let mut told = String::new();
    let mut bad = 0;
    for k in [0.0, 0.12] {
        let truth = model(&sofa(0.85));
        let cam = Cam::look((truth.lo + truth.hi) * 0.5, 35.0, 20.0, 520.0 / truth.size, k, Vec2::new(450.0, 350.0));
        let r = refpic::read(&photo(&truth, cam, 900, 700), None, 1000, true).unwrap();
        for d in [0.85, 0.95] {
            let s = find_camera(&model(&sofa(d)), &r, &Ask::default()).unwrap();
            let off = s.cam.back().angle_between(cam.back()).to_degrees();
            told += &format!("\n  {d} deep, lens {k}: {}, {off:.1} off, said {:.1} ({})", s.sure, s.deg * 2.0, s.why);
            bad += usize::from(s.sure == "good" && off > (s.deg * 4.0).max(1.0));
            // And the right model keeps its good camera.
            bad += usize::from(d == 0.85 && s.sure != "good");
        }
    }
    assert_eq!(bad, 0, "{told}");
}

/// A move that turns around when seen from another camera that fits as well is not a sure one.
#[test]
fn a_line_that_flips_between_cameras_is_unclear() {
    let m = model(&truck(0.0, 0.0, 1.0));
    let see = |dz: f32| run(&model(&truck(0.12, dz, 1.0)), &photo(&m, unknown_photo(), 1000, 700), &Ask::default());
    let (mut a, b) = (see(-0.15), see(0.15));
    let of = |r: &Report, part: &str| r.findings.iter().find(|f| f.part == part && f.axis.is_some()).map(|f| (f.sure, f.also.clone(), f.text.clone())).unwrap_or_else(|| panic!("{part} missing{}", all(r)));
    let roof = of(&a, "roof");
    compare::agree(&mut a, &[b]);
    let wheel = of(&a, "wheel_rl");
    assert_eq!(wheel.0, "direction unclear");
    assert!(wheel.1.is_some_and(|t| t.contains("forward") != wheel.2.contains("forward")), "{}", all(&a));
    assert_eq!(of(&a, "roof"), roof, "the roof is the same from both");
}
