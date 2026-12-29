//! The camera of a drawing is found from marked edges alone. The marks come from a known box seen by a
//! known camera, so the truth is known.
use glam::{Vec2, Vec3};
use reze_eyes::axes::{find, Asked, Found};
use reze_eyes::raster::Cam;

const PIC: Vec2 = Vec2::new(1000.0, 800.0);
/// Width, height and depth of the box.
const BOX: Vec3 = Vec3::new(1.2, 0.8, 2.0);

fn cam(az: f32, el: f32) -> Cam {
    Cam::look(BOX * 0.5, az, el, 260.0, 0.0, PIC * 0.5)
}

/// Marks that are off by up to `off` pixels, another way at each call.
struct Hand {
    off: f32,
    n: u32,
}

impl Hand {
    fn at(&mut self, q: Vec2) -> String {
        self.n = self.n.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let q = q + Vec2::from_angle((self.n >> 16) as f32) * self.off;
        format!("{:.1},{:.1}", q.x, q.y)
    }
    fn edge(&mut self, see: &dyn Fn(Vec3) -> Vec2, a: Vec3, b: Vec3) -> String {
        format!("{} {}", self.at(see(a)), self.at(see(b)))
    }
    fn axes(&mut self, see: &dyn Fn(Vec3) -> Vec2) -> String {
        ["x", "y", "z"].iter().zip([Vec3::X, Vec3::Y, Vec3::Z]).map(|(n, a)| format!("{n}: {}; ", self.edge(see, Vec3::ZERO, a * BOX))).collect()
    }
}

fn ask<'a>(axes: &'a str, known: &'a str) -> Asked<'a> {
    Asked { axes: Some(axes), view: None, known, points: None, origin: None, seen: None, photo: false }
}

fn refused(a: &Asked) -> String {
    find(PIC, a).map(|f| f.text()).expect_err("must be refused")
}

fn near(found: &Found, az: f32, el: f32, slack: f32) {
    let (a, e, roll) = found.cam.angles();
    let turn = (a - az + 180.0).rem_euclid(360.0) - 180.0;
    assert!(turn.abs() < slack && (e - el).abs() < slack && roll.abs() < slack, "wanted {az}:{el}, got {a}:{e} roll {roll}\n{}", found.text());
}

#[test]
fn known_angles_and_sizes_come_back() {
    // isometric, the usual 7 and 42 degree dimetric, a symmetric dimetric, trimetrics, from below and from behind
    let views = [(45.0, 35.264, "isometric"), (-45.0, 35.264, "isometric"), (20.7, 19.47, "dimetric"), (45.0, 20.0, "dimetric"), (25.0, 30.0, "trimetric"), (-60.0, 50.0, "trimetric"), (150.0, 30.0, "trimetric"), (35.0, -28.0, "trimetric")];
    for (az, el, kind) in views {
        let c = cam(az, el);
        let see = |p: Vec3| c.project(p).0;
        for (off, angle, size) in [(0.0, 0.05, 0.001), (1.5, 2.0, 0.025)] {
            let mut h = Hand { off, n: 7 };
            let axes = h.axes(&see);
            let known = format!("{} = 80cm", h.edge(&see, Vec3::ZERO, Vec3::Y * BOX));
            let points = format!("width: {}; depth: {}; tall: {}", h.edge(&see, Vec3::Y * BOX, BOX * (Vec3::X + Vec3::Y)), h.edge(&see, BOX, BOX * (Vec3::X + Vec3::Y)), h.edge(&see, BOX, BOX * (Vec3::X + Vec3::Z)));
            let f = find(PIC, &Asked { points: Some(&points), ..ask(&axes, &known) }).unwrap_or_else(|e| panic!("{az}:{el} off {off}: {e}"));
            near(&f, az, el, angle);
            for (s, (axis, want)) in f.sizes.iter().zip([(0, BOX.x), (2, BOX.z), (1, BOX.y)]) {
                assert_eq!(s.axis, axis, "{}", f.text());
                assert!((s.m / want - 1.0).abs() < size && (s.m - want).abs() <= s.err * 1.5 + 1e-3, "{az}:{el} off {off}: {want}\n{}", f.text());
            }
            if off == 0.0 {
                assert_eq!(f.kind, kind, "{}", f.text());
            }
        }
    }
}

#[test]
fn the_view_from_the_other_side_is_named_and_can_be_ruled_out() {
    let c = cam(30.0, 25.0);
    let see = |p: Vec3| c.project(p).0;
    let mut h = Hand { off: 0.0, n: 1 };
    let axes = h.axes(&see);
    let known = format!("{} = 0.8m", h.edge(&see, Vec3::ZERO, Vec3::Y * BOX));
    let f = find(PIC, &Asked { seen: Some("above"), ..ask(&axes, &known) }).unwrap();
    let other = f.mirrored().unwrap();
    assert!((other[0].0 - 150.0).abs() < 0.1 && (other[0].1 + 25.0).abs() < 0.1 && (other[1].0 + 30.0).abs() < 0.1, "{other:?}");
    // x marked from its far end: the same lines, seen from below
    let far = h.edge(&see, Vec3::X * BOX, Vec3::ZERO);
    let wrong = format!("x: {far}; {}", axes.split_once(';').unwrap().1);
    let f = find(PIC, &ask(&wrong, &known)).unwrap();
    near(&f, other[0].0, other[0].1, 0.1);
    assert!(f.text().contains("from below") && f.text().contains("NOT checked: from above or below"), "{}", f.text());
    assert!(refused(&Asked { seen: Some("above"), ..ask(&wrong, &known) }).contains("wrong end"));
}

#[test]
fn oblique_drawings_are_refused() {
    // a flat front, the depth slanted and halved: cabinet, cavalier and a steeper one
    for (deg, half) in [(45.0f32, 0.5), (45.0, 1.0), (30.0, 0.7), (63.0, 0.5)] {
        let back = Vec2::from_angle(-deg.to_radians()) * half;
        let see = |p: Vec3| Vec2::new(500.0, 400.0) + (Vec2::new(p.x, -p.y) - back * p.z) * 150.0;
        for off in [0.0, 1.0] {
            let mut h = Hand { off, n: 3 };
            let axes = h.axes(&see);
            let known = format!("{} = 1.2m", h.edge(&see, Vec3::ZERO, Vec3::X * BOX));
            let e = refused(&ask(&axes, &known));
            assert!(e.contains("oblique"), "{deg} {half}: {e}");
        }
    }
    // stretched one way: the directions alone look fine, a second length tells
    let c = cam(35.0, 30.0);
    let see = |p: Vec3| c.project(p).0 * Vec2::new(1.0, 0.8);
    let mut h = Hand { off: 0.0, n: 5 };
    let axes = h.axes(&see);
    let (up, wide) = (h.edge(&see, Vec3::ZERO, Vec3::Y * BOX), h.edge(&see, Vec3::ZERO, Vec3::X * BOX));
    let one = find(PIC, &ask(&axes, &format!("{up} = 0.8m"))).unwrap();
    assert!(one.text().contains("NOT checked: whether the drawing is stretched"), "{}", one.text());
    let e = refused(&ask(&axes, &format!("{up} = 0.8m; {wide} = 1.2m")));
    assert!(e.contains("do not agree"), "{e}");
}

#[test]
fn perspective_and_bad_marks_are_refused() {
    let see = |p: Vec3| Cam { k: 1.0 / 5.0, ..cam(40.0, 30.0) }.project(p).0;
    let mut h = Hand { off: 0.0, n: 9 };
    let axes = h.axes(&see);
    let known = format!("{} = 0.8m", h.edge(&see, Vec3::ZERO, Vec3::Y * BOX));
    let far = format!("{axes}x: {}", h.edge(&see, BOX * (Vec3::Y + Vec3::Z), BOX));
    let e = refused(&ask(&far, &known));
    assert!(e.contains("perspective"), "{e}");
    assert!(refused(&Asked { photo: true, ..ask(&axes, &known) }).contains("photo"));

    // the same second edge in a true drawing is a check that is passed
    let c = cam(40.0, 30.0);
    let see = |p: Vec3| c.project(p).0;
    let axes = h.axes(&see);
    let known = format!("{} = 0.8m", h.edge(&see, Vec3::ZERO, Vec3::Y * BOX));
    let two = format!("{axes}x: {}", h.edge(&see, BOX * (Vec3::Y + Vec3::Z), BOX));
    let f = find(PIC, &ask(&two, &known)).unwrap();
    assert!(f.checked[0].contains("parallel") && !f.text().contains("NOT checked: perspective"), "{}", f.text());

    let e = refused(&ask("x: 100,400 400,410; y: 100,400 100,100; z: 100,400 400,402", "100,400 100,100 = 1m"));
    assert!(e.contains("nearly parallel"), "{e}");
    let e = refused(&ask("x: 500,400 800,300; y: 500,400 440,100; z: 500,400 800,200", "500,400 440,100 = 1m"));
    assert!(e.contains("no parallel view"), "{e}");
    assert!(refused(&ask("x: 500,400 800,500; y: 500,400 500,100", "500,400 500,100 = 1m")).contains("no z edge"));
    // a length that runs along none of the axes
    assert!(refused(&ask(&two, "300,300 700,310 = 1m")).contains("does not run along"));
}

#[test]
fn flat_views_need_only_a_name_and_a_length() {
    let flat = Asked { axes: None, view: Some("right"), points: Some("tall: 200,600 200,200; long: 200,600 900,600"), ..ask("", "200,650 700,650 = 2m") };
    let f = find(PIC, &flat).unwrap();
    assert!((f.sizes[0].m - 1.6).abs() < 1e-3 && (f.sizes[1].m - 2.8).abs() < 1e-3 && f.sizes[1].axis == 2 && f.kind == "flat view", "{}", f.text());
    let e = refused(&Asked { points: Some("x width: 200,600 900,600"), ..flat });
    assert!(e.contains("points at the viewer"), "{e}");
    // one drawing stretched to another width
    assert!(refused(&Asked { known: "200,650 700,650 = 2m; 200,600 200,200 = 2m", points: None, ..flat }).contains("do not agree"));
}

struct Rand(u64);
impl Rand {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
    fn between(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.next()
    }
}

/// A view turned in the picture as well: level lines rise by `roll` degrees.
fn rolled(az: f32, el: f32, roll: f32) -> Cam {
    let c = cam(az, el);
    let (s, k) = roll.to_radians().sin_cos();
    let (right, down) = (c.r.row(0), c.r.row(1));
    let (x, y) = (right * k + down * s, down * k - right * s);
    Cam { r: glam::Mat3::from_cols(x, y, x.cross(y)).transpose(), ..c }
}

fn turn_between(a: &Cam, b: &Cam) -> f32 {
    let t = a.r * b.r.transpose();
    ((t.x_axis.x + t.y_axis.y + t.z_axis.z - 1.0) * 0.5).clamp(-1.0, 1.0).acos().to_degrees()
}

/// 200 views, two edges per axis, every mark 1 pixel off in some direction. Views that are refused on
/// purpose (an axis pair nearly parallel or nearly square in the picture) are not tried.
#[test]
fn random_views_are_right_or_refused() {
    let mut r = Rand(7);
    let (mut done, mut skipped, mut refused) = (0, 0, Vec::new());
    let (mut turns, mut sizes, mut wrong) = (Vec::new(), Vec::new(), Vec::new());
    while done < 200 {
        let (az, el, roll) = (r.between(-180.0, 180.0), r.between(-75.0, 75.0), r.between(-30.0, 30.0));
        let c = rolled(az, el, roll);
        let u = [0, 1, 2].map(|i| c.r.col(i).truncate());
        let flat = [(0, 1), (1, 2), (0, 2)].iter().any(|(a, b)| {
            let gap = u[*a].perp_dot(u[*b]).abs().atan2(u[*a].dot(u[*b]).abs()).to_degrees();
            !(5.0..=87.0).contains(&gap)
        });
        if flat || u.iter().any(|u| u.length() < 0.2) {
            skipped += 1;
            continue;
        }
        done += 1;
        let see = |p: Vec3| c.project(p).0;
        let mut mark = |p: Vec3| {
            let q = see(p) + Vec2::from_angle(r.between(0.0, std::f32::consts::TAU));
            format!("{:.2},{:.2}", q.x, q.y)
        };
        let mut axes = String::new();
        for (i, name) in ["x", "y", "z"].iter().enumerate() {
            for other in [0.0, 1.0] {
                let mut a = Vec3::ZERO;
                a[(i + 1) % 3] = other * BOX[(i + 1) % 3];
                let mut b = a;
                b[i] = BOX[i];
                axes += &format!("{name}: {} {}; ", mark(a), mark(b));
            }
        }
        // the axis drawn longest gives the length, the other two are measured
        let long = (0..3).max_by(|a, b| (u[*a].length() * BOX[*a]).total_cmp(&(u[*b].length() * BOX[*b]))).unwrap();
        let mut edge = |i: usize| {
            let mut b = Vec3::ZERO;
            b[i] = BOX[i];
            format!("{} {}", mark(Vec3::ZERO), mark(b))
        };
        let known = format!("{} = {}m", edge(long), BOX[long]);
        let points = [(long + 1) % 3, (long + 2) % 3].map(|i| format!("{} side: {}", ["x", "y", "z"][i], edge(i))).join("; ");
        let mut a = ask(&axes, &known);
        a.points = Some(&points);
        let view = format!("{az:.1}:{el:.1} roll {roll:.1}");
        match find(PIC, &a) {
            Err(e) => refused.push(format!("{view}: {e}")),
            Ok(f) => {
                let turn = turn_between(&f.cam, &c);
                turns.push(turn);
                if turn > (3.0 * f.direction_err).max(2.0) {
                    wrong.push(format!("{view}: camera {turn:.1} degrees off, said {:.1}", f.direction_err));
                }
                for (n, s) in f.sizes.iter().enumerate() {
                    let off = (s.m - BOX[(long + 1 + n) % 3]).abs();
                    sizes.push(off / BOX[(long + 1 + n) % 3]);
                    if off > (3.0 * s.err).max(0.03 * s.m) {
                        wrong.push(format!("{view}: {} is {:.3} m, off {off:.3}, said {:.3}", s.name, s.m, s.err));
                    }
                }
            }
        }
    }
    let worst = |v: &[f32]| v.iter().fold(0.0f32, |a, b| a.max(*b));
    println!("answered {} of 200 ({skipped} flat or parallel views not tried): worst camera {:.2} deg, worst size {:.1}%, wrong {}", turns.len(), worst(&turns), worst(&sizes) * 100.0, wrong.len());
    refused.iter().for_each(|x| println!("refused {x}"));
    wrong.iter().for_each(|x| println!("WRONG {x}"));
    assert!(wrong.is_empty() && turns.len() > 150, "answered {}, wrong: {wrong:#?}", turns.len());
}

#[test]
fn a_known_length_off_its_edge_is_told() {
    let c = cam(45.0, 30.0);
    let see = |p: Vec3| c.project(p).0;
    let mut h = Hand { off: 0.0, n: 1 };
    let axes = h.axes(&see);
    let good = format!("{} = {}m", h.edge(&see, Vec3::ZERO, Vec3::X * BOX), BOX.x);
    // the second length is marked over half of the edge it names
    let bad = format!("{} = {}m", h.edge(&see, Vec3::ZERO, Vec3::Z * BOX * 0.5), BOX.z);
    let both = format!("{good}; {bad}");
    let why = refused(&ask(&axes, &both));
    assert!(why.contains("do not agree"), "{why}");
}
