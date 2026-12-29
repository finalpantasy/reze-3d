//! Broad `.rz` corpus generator derived from `docs/words.md`.
//!
//! Emits both valid scripts (including analytical bounding-box size checks)
//! and nearly-valid / adversarial scripts covering primitives, booleans,
//! modifiers, local editing, smooth bodies, organic blends, routes, looks,
//! coat masks, units, math, loops, parts, motion, and degenerate mutations.

use crate::fixtures::FixtureSet;
use crate::gen::{self, Rng};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseKind {
    Valid,
    AnalyticalSize,
    NearlyValid,
    Adversarial,
}

#[derive(Debug, Clone)]
pub struct SizeExpect {
    pub size: [f64; 3],
    pub rel_tol: f64,
    pub abs_tol: f64,
    pub min: Option<[f64; 3]>,
    pub max: Option<[f64; 3]>,
}

#[derive(Debug, Clone)]
pub struct CorpusCase {
    pub family: &'static str,
    pub kind: CaseKind,
    pub script: String,
    pub expect_closed: bool,
    pub expect_nonempty: bool,
    pub expect_size: Option<SizeExpect>,
    pub expect_ship: bool,
}

fn rfmt(v: f64) -> String {
    let r = (v * 1e6).round() / 1e6;
    if r == 0.0 {
        "0".to_string()
    } else {
        format!("{r}")
    }
}

fn between(r: &mut Rng, a: f64, b: f64) -> f64 {
    let raw = r.below(1_000_000) as f64 / 1_000_000.0;
    a + (b - a) * raw
}

fn choose<'a>(r: &mut Rng, items: &'a [&'a str]) -> &'a str {
    items[r.below(items.len() as u64) as usize]
}

fn len_in_unit(r: &mut Rng, meters: f64) -> String {
    match r.below(5) {
        0 => format!("{}mm", rfmt(meters * 1000.0)),
        1 => format!("{}cm", rfmt(meters * 100.0)),
        2 => format!("{}in", rfmt(meters / 0.0254)),
        3 => format!("{}ft", rfmt(meters / 0.3048)),
        _ => format!("{}m", rfmt(meters)),
    }
}

/// Exact analytical size cases: if any of these disagree with the output GLB,
/// that is a silent wrong answer (highest severity).
fn gen_analytical_size(r: &mut Rng) -> CorpusCase {
    let w = (between(r, 0.05, 4.0) * 100.0).round() / 100.0;
    let h = (between(r, 0.05, 4.0) * 100.0).round() / 100.0;
    let d = (between(r, 0.05, 4.0) * 100.0).round() / 100.0;
    let (script, family, size, min, max, rel_tol, abs_tol) = match r.below(20) {
        0 => (
            format!(
                "show box({}, {}, {})\n",
                len_in_unit(r, w),
                len_in_unit(r, h),
                len_in_unit(r, d)
            ),
            "size_box_units",
            [w, h, d],
            Some([-w / 2.0, -h / 2.0, -d / 2.0]),
            Some([w / 2.0, h / 2.0, d / 2.0]),
            1e-3,
            1e-4,
        ),
        1 => (
            format!("show box({w}m, {h}m, {d}m) |> rotate_x(90deg)\n"),
            "size_rotate_x90",
            [w, d, h],
            None,
            None,
            1e-3,
            1e-4,
        ),
        2 => (
            format!("show box({w}m, {h}m, {d}m) |> rotate_y(90deg)\n"),
            "size_rotate_y90",
            [d, h, w],
            None,
            None,
            1e-3,
            1e-4,
        ),
        3 => (
            format!("show box({w}m, {h}m, {d}m) |> rotate_z(90deg)\n"),
            "size_rotate_z90",
            [h, w, d],
            None,
            None,
            1e-3,
            1e-4,
        ),
        4 => {
            let sx = (between(r, 0.25, 3.0) * 20.0).round() / 20.0;
            let sy = (between(r, 0.25, 3.0) * 20.0).round() / 20.0;
            let sz = (between(r, 0.25, 3.0) * 20.0).round() / 20.0;
            (
                format!("show box({w}m, {h}m, {d}m) |> scale({sx}, {sy}, {sz})\n"),
                "size_scale_nonuniform",
                [w * sx, h * sy, d * sz],
                None,
                None,
                1e-3,
                1e-4,
            )
        }
        5 => {
            let tx = (between(r, -5.0, 5.0) * 10.0).round() / 10.0;
            let ty = (between(r, -5.0, 5.0) * 10.0).round() / 10.0;
            let tz = (between(r, -5.0, 5.0) * 10.0).round() / 10.0;
            (
                format!("show box({w}m, {h}m, {d}m) |> move({tx}m, {ty}m, {tz}m)\n"),
                "size_move_bounds",
                [w, h, d],
                Some([tx - w / 2.0, ty - h / 2.0, tz - d / 2.0]),
                Some([tx + w / 2.0, ty + h / 2.0, tz + d / 2.0]),
                1e-3,
                1e-4,
            )
        }
        6 => {
            let rad = (between(r, 0.05, 2.0) * 100.0).round() / 100.0;
            let sides = [8, 12, 16, 24, 32, 48][r.below(6) as usize];
            (
                format!("show cylinder({rad}m, {h}m, {sides})\n"),
                "size_cylinder",
                [2.0 * rad, h, 2.0 * rad],
                None,
                None,
                2e-3,
                5e-4,
            )
        }
        7 => {
            let rad = (between(r, 0.05, 2.0) * 100.0).round() / 100.0;
            let sides = [16, 24, 32, 48][r.below(4) as usize];
            (
                format!("show sphere({rad}m, {sides})\n"),
                "size_sphere",
                [2.0 * rad, 2.0 * rad, 2.0 * rad],
                None,
                None,
                1.5e-2,
                2e-3,
            )
        }
        8 => {
            let big_r = (between(r, 0.2, 2.0) * 100.0).round() / 100.0;
            let tube_r = (big_r * between(r, 0.1, 0.4) * 100.0).round() / 100.0;
            let major = [16, 24, 32][r.below(3) as usize];
            let minor = [8, 12, 16][r.below(3) as usize];
            (
                format!("show torus({big_r}m, {tube_r}m, {major}, {minor})\n"),
                "size_torus",
                [2.0 * (big_r + tube_r), 2.0 * tube_r, 2.0 * (big_r + tube_r)],
                None,
                None,
                2e-2,
                2e-3,
            )
        }
        9 => {
            let r1 = (between(r, 0.1, 2.0) * 100.0).round() / 100.0;
            let r2 = (between(r, 0.0, r1) * 100.0).round() / 100.0;
            let sides = [8, 12, 16, 24, 32][r.below(5) as usize];
            (
                format!("show cone({r1}m, {r2}m, {h}m, {sides})\n"),
                "size_cone",
                [2.0 * r1.max(r2), h, 2.0 * r1.max(r2)],
                None,
                None,
                2e-3,
                5e-4,
            )
        }
        10 => {
            let off = w;
            (
                format!("show box({w}m, {h}m, {d}m) |> move({off}m, 0m, 0m) |> mirror(\"x\")\n"),
                "size_mirror_x",
                [3.0 * w, h, d],
                Some([-1.5 * w, -h / 2.0, -d / 2.0]),
                Some([1.5 * w, h / 2.0, d / 2.0]),
                1e-3,
                1e-4,
            )
        }
        11 => {
            let nx = 2 + r.below(3) as usize;
            let ny = 1 + r.below(3) as usize;
            let sx = w + 0.5;
            let sy = h + 0.3;
            (
                format!("show box({w}m, {h}m, {d}m) |> grid({nx}, {ny}, 1, {sx}m, {sy}m, 1m)\n"),
                "size_grid",
                [
                    (nx - 1) as f64 * sx + w,
                    (ny - 1) as f64 * sy + h,
                    d,
                ],
                None,
                None,
                1e-3,
                1e-4,
            )
        }
        12 => {
            let cut_y = (between(r, -h * 0.3, h * 0.3) * 100.0).round() / 100.0;
            let expected_h = h / 2.0 - cut_y;
            (
                format!("show box({w}m, {h}m, {d}m) |> slice(\"+y\", {cut_y}m)\n"),
                "size_slice_plus_y",
                [w, expected_h, d],
                Some([-w / 2.0, cut_y, -d / 2.0]),
                Some([w / 2.0, h / 2.0, d / 2.0]),
                1e-3,
                2e-4,
            )
        }
        13 => {
            let ext = (between(r, 0.05, 1.0) * 100.0).round() / 100.0;
            (
                format!("show box({w}m, {h}m, {d}m) |> faces(\"+y\") |> extrude({ext}m)\n"),
                "size_face_extrude",
                [w, h + ext, d],
                None,
                None,
                1e-3,
                2e-4,
            )
        }
        14 => {
            let push = (between(r, 0.05, 1.0) * 100.0).round() / 100.0;
            (
                format!("show box({w}m, {h}m, {d}m) |> faces(\"+y\") |> push({push}m)\n"),
                "size_face_push",
                [w, h + push, d],
                None,
                None,
                1e-3,
                2e-4,
            )
        }
        15 => {
            let ih = h * 0.5;
            let iw = w * 0.4;
            let id_ = d * 0.4;
            (
                format!("show box({w}m, {h}m, {d}m) - box({iw}m, {ih}m, {id_}m)\n"),
                "size_interior_cut",
                [w, h, d],
                None,
                None,
                1e-3,
                2e-4,
            )
        }
        16 => {
            let bw = (w.min(h).min(d) * 0.1 * 1000.0).round() / 1000.0;
            let steps = 1 + r.below(4);
            (
                format!("show box({w}m, {h}m, {d}m) |> bevel({bw}m, {steps})\n"),
                "size_bevel_bounds",
                [w, h, d],
                None,
                None,
                2e-3,
                5e-4,
            )
        }
        17 => {
            let gap = (between(r, 0.0, 0.5) * 100.0).round() / 100.0;
            let h2 = (between(r, 0.1, 2.0) * 100.0).round() / 100.0;
            let w2 = (between(r, 0.05_f64.min(w), w) * 100.0).round() / 100.0;
            (
                format!("let a = box({w}m, {h}m, {d}m)\nlet b = box({w2}m, {h2}m, {d}m)\nshow stack(a, b, toward: \"up\", gap: {gap}m)\n"),
                "size_stack",
                [w, h + gap + h2, d],
                None,
                None,
                1e-3,
                2e-4,
            )
        }
        18 => {
            let mm = (w * 1000.0).round();
            let cm = (h * 100.0).round();
            let inches = (d / 0.0254 * 10.0).round() / 10.0;
            (
                format!("let x = {mm}mm * sin(90deg)\nlet y = {cm}cm * cos(0deg)\nlet z = sqrt(1) * {inches}in\nshow box(x, y, z)\n"),
                "size_unit_math",
                [mm / 1000.0, cm / 100.0, inches * 0.0254],
                None,
                None,
                1e-3,
                2e-4,
            )
        }
        _ => {
            let ox = w * 0.25;
            let iw = w * 0.5;
            let ih = h * 0.5;
            let id_ = d * 0.5;
            (
                format!("show (box({w}m, {h}m, {d}m)) |> common(box({iw}m, {ih}m, {id_}m) |> move({ox}m, 0m, 0m))\n"),
                "size_common_overlap",
                [iw, ih, id_],
                Some([ox - iw / 2.0, -ih / 2.0, -id_ / 2.0]),
                Some([ox + iw / 2.0, ih / 2.0, id_ / 2.0]),
                2e-3,
                5e-4,
            )
        }
    };
    CorpusCase {
        family,
        kind: CaseKind::AnalyticalSize,
        script,
        expect_closed: true,
        expect_nonempty: true,
        expect_size: Some(SizeExpect {
            size,
            rel_tol,
            abs_tol,
            min,
            max,
        }),
        expect_ship: true,
    }
}

/// Valid scripts covering every major family from `docs/words.md`.
fn gen_valid_word(id: u64, r: &mut Rng) -> CorpusCase {
    let bucket = r.below(20);
    let (family, script, expect_closed, expect_nonempty, expect_ship) = match bucket {
        0 => {
            // coil, strand, text3d, nothing, hull, lathe, tube
            match r.below(6) {
                0 => {
                    let turns = 2 + r.below(6);
                    let sides = [8, 12, 16][r.below(3) as usize];
                    (
                        "word_coil",
                        format!("show coil(10cm, 15mm, 40cm, {turns}, {sides})\n"),
                        true,
                        true,
                        true,
                    )
                }
                1 => (
                    "word_strand",
                    "show strand(1cm, [0m, 1m, 0m], [1.5m, 1m, 0.2m], sag: 15cm)\n".to_string(),
                    false,
                    true,
                    false,
                ),
                2 => {
                    let word = choose(r, &["RZ", "TEST", "A1", "OPEN", "88"]);
                    (
                        "word_text3d",
                        format!("show text3d(\"{word}\", 20cm, 4cm)\n"),
                        true,
                        true,
                        true,
                    )
                }
                3 => (
                    "word_hull",
                    "show hull(30cm, 2cm, -20cm,-15cm,0m, 20cm,-15cm,0m, 25cm,15cm,2cm, -10cm,25cm,0m)\n".to_string(),
                    true,
                    true,
                    true,
                ),
                4 => (
                    "word_lathe",
                    "show lathe(24, 0m,0m, 15cm,0m, 20cm,15cm, 10cm,30cm, 14cm,45cm, 0m,45cm)\n".to_string(),
                    true,
                    true,
                    true,
                ),
                _ => (
                    "word_nothing",
                    "show nothing() + box(20cm, 20cm, 20cm)\n".to_string(),
                    true,
                    true,
                    true,
                ),
            }
        }
        1 => {
            // shell, smooth, crease, bevel
            let op = match r.below(4) {
                0 => "show box(40cm, 30cm, 25cm) |> bevel(2cm, 3) |> shell(4mm)\n".to_string(),
                1 => "show sphere(30cm, 24) |> remesh(6cm) |> smooth(0.5, 4)\n".to_string(),
                2 => "show cylinder(20cm, 40cm, 16) |> bevel(1cm, 2) |> crease(35deg)\n".to_string(),
                _ => "let b = skin(0m, 0m, oval(30cm,30cm), oval(25cm,25cm) |> move(0m,0m,40cm))\nshow opening(shell(b, 8mm), oval(10cm,10cm) |> move(0m,0m,1m), 2mm, 8mm)\n".to_string(),
            };
            ("word_soften_hollow", op, true, true, true)
        }
        2 => {
            // ring, grid, along, scatter, for
            let op = match r.below(5) {
                0 => {
                    let k = 3 + r.below(10);
                    format!("show cylinder(4cm, 20cm, 12) |> ring({k}, 40cm)\n")
                }
                1 => "show box(10cm, 10cm, 10cm) |> grid(3, 2, 2, 25cm, 20cm, 25cm)\n".to_string(),
                2 => "show box(5cm, 8cm, 3cm) |> along(5, 0m,0m,0m, 0m,0m,1m, 1m,0m,2m)\n".to_string(),
                3 => "let ground = box(2m, 10cm, 2m)\nshow ground + (sphere(5cm, 10) |> scatter(ground, 12, 7, 0.6, 1.3, 15deg))\n".to_string(),
                _ => {
                    let n = 3 + r.below(6);
                    format!("show for i in 0..{n}: box(8cm, 20cm + i*4cm, 8cm) |> move(i*18cm, 0m, 0m)\n")
                }
            };
            ("word_copy_loop", op, true, true, true)
        }
        3 => {
            // twist, taper, wrap, bend_along, lattice, shrinkwrap, lump, displace, warp
            let op = match r.below(9) {
                0 => "show box(20cm, 1m, 20cm) |> twist(60deg/1m)\n".to_string(),
                1 => "show cylinder(20cm, 80cm, 16) |> taper(0.3/1m)\n".to_string(),
                2 => "show box(60cm, 20cm, 4cm) |> wrap(80cm)\n".to_string(),
                3 => "show box(10cm, 10cm, 1m) |> move(0m, 0m, 50cm) |> bend_along(0m,0m,0m, 0m,0m,1m, 80cm,0m,1.8m)\n".to_string(),
                4 => "show box(1m, 1m, 1m) |> lattice(2, 3, 2, 1, 1, 1, 20cm, 0m, 0m)\n".to_string(),
                5 => "let t = sphere(40cm, 24)\nshow (box(30cm, 30cm, 30cm) |> remesh(10cm)) |> shrinkwrap(t, 5mm)\n".to_string(),
                6 => "show sphere(30cm, 24) |> lump(2cm, 15cm)\n".to_string(),
                7 => "show sphere(30cm, 20) |> displace(3cm, 12cm, 3)\n".to_string(),
                _ => "show box(40cm, 80cm, 20cm) |> warp(x + 0.1*sin(y*3), y, z)\n".to_string(),
            };
            ("word_deform", op, true, true, true)
        }
        4 => {
            // route, rail, sweep, point_on, length
            let op = match r.below(3) {
                0 => "let line = route([0m,0m,0m], [0m,1m,3m], [2m,2m,6m, 20deg])\nshow rail(line, 4cm)\n".to_string(),
                1 => "let line = route([0m,0m,0m], [0m,1m,2m], [2m,1.5m,4m])\nshow sweep(line, [[-5cm,0cm],[5cm,0cm],[5cm,15cm],[-5cm,15cm]])\n".to_string(),
                _ => "let line = route([0m,0m,0m], [0m,0m,3m], [2m,1m,6m])\nlet p = point_on(line, length(line)/2, x: 0m, y: 0m)\nshow rail(line, 3cm) + (sphere(12cm, 12) |> move(p))\n".to_string(),
            };
            ("word_route_rail", op, true, true, true)
        }
        5 => {
            // decimate, remesh, wireframe, repair, weld, close_holes, remove_inner, fix_facing, drop_slivers
            let op = match r.below(7) {
                0 => "show sphere(30cm, 24) |> decimate(0.4)\n".to_string(),
                1 => "show box(60cm, 60cm, 60cm) |> remesh(15cm)\n".to_string(),
                2 => "show box(60cm, 60cm, 60cm) |> wireframe(3cm)\n".to_string(),
                3 => "show (box(40cm, 40cm, 40cm) + (box(40cm, 40cm, 40cm) |> move(20cm, 0m, 0m))) |> repair()\n".to_string(),
                4 => "show box(40cm, 40cm, 40cm) |> weld(0.1mm) |> drop_slivers()\n".to_string(),
                5 => "show box(40cm, 40cm, 40cm) |> fix_facing() |> remove_inner()\n".to_string(),
                _ => "show box(40cm, 40cm, 40cm) |> faces(\"+y\") |> delete() |> close_holes()\n".to_string(),
            };
            ("word_repair_mesh", op, true, true, true)
        }
        6 | 7 => {
            // Local editing: faces, edges, points, rules, ops
            let op = match r.below(18) {
                0 => "show box(1m, 1m, 1m) |> faces(\"+y\") |> inset(10cm) |> extrude(-20cm)\n",
                1 => "show box(1m, 1m, 1m) |> faces(\"+y\" or \"-y\") |> inset_each(10cm) |> push(5cm)\n",
                2 => "show box(1m, 1m, 1m) |> faces(\"+y\") |> extrude(20cm, 0.6)\n",
                3 => "show box(1m, 1m, 1m) |> faces(\"+y\") |> extrude(20cm, 10deg)\n",
                4 => "show box(1m, 1m, 1m) |> faces(\"+z\" or \"-z\") |> inset(20cm) |> bridge()\n",
                5 => "show box(1m, 1m, 1m) |> edges(border(\"+y\")) |> bevel_edges(5cm, 3)\n",
                6 => "show box(1m, 1m, 1m) |> edges(between(\"+y\", \"+z\")) |> loop_cut(2)\n",
                7 => "show box(1m, 1m, 1m) |> edges(sharp(60deg, 180deg)) |> bevel_edges(3cm, 2)\n",
                8 => "show box(1m, 1m, 1m) |> faces(all()) |> knife(\"+y\", 0m)\n",
                9 => "show box(1m, 1m, 1m) |> faces(\"+y\") |> divide(25cm) |> points(highest() and in_ball(0m, 50cm, 0m, 30cm)) |> move_sel(0m, 10cm, 0m, 40cm)\n",
                10 => "show box(1m, 1m, 1m) |> faces(\"+y\") |> stamp_rect(0m, 0m, 0m, 40cm, 40cm, 5cm) |> extrude(-10cm)\n",
                11 => "show box(1m, 1m, 1m) |> faces(\"+z\") |> stamp_circle(0m, 0m, 0m, 20cm, 16) |> extrude(-10cm)\n",
                12 => "show box(3m, 2m, 40cm) |> faces(\"+z\") |> stamp_grid(2, 1, 0m, 0m, 0m, 60cm, 80cm, 1m, 1m, 2cm) |> extrude(-10cm) |> glass_sel(\"#304050\", 0.2, 0.05)\n",
                13 => "show box(1m, 1m, 1m) |> faces(largest(all(), 1)) |> mark(\"top\") |> faces(marked(\"top\")) |> paint_sel(\"#cc3322\", 0.4, 0)\n",
                14 => "show box(1m, 1m, 1m) |> faces(\"+y\") |> delete() |> edges(open()) |> fill()\n",
                15 => "show box(1m, 1m, 1m) |> faces(connected(highest())) |> divide(50cm) |> dissolve()\n",
                16 => "show box(1m, 1m, 1m) |> faces(\"+y\") |> scale_sel(0.7) |> turn_sel(\"y\", 15deg) |> flatten(\"+y\")\n",
                _ => "show box(1m, 1m, 1m) |> faces(in_box(-60cm, 40cm, -60cm, 60cm, 60cm, 60cm)) |> only(2cm)\n",
            };
            let closed = !op.contains("glass_sel") && !op.contains("paint_sel");
            ("word_local_edit", op.to_string(), closed, true, true)
        }
        8 | 9 => {
            // Looks, paint, coat masks, weathering
            let op = match r.below(14) {
                0 => "show box(60cm, 60cm, 60cm) |> paint(\"#35526e\", 0.45) |> weathered(0.45)\n",
                1 => "show box(60cm, 60cm, 60cm) |> lacquer(\"#1f7f80\", 0.12) |> res(256)\n",
                2 => "show box(60cm, 60cm, 60cm) |> powder_coat(\"#d03020\", 0.35) |> grime(0.3)\n",
                3 => "show box(60cm, 60cm, 60cm) |> enamel_paint(\"#203060\", 0.2) |> wear(0.2)\n",
                4 => "show box(60cm, 60cm, 60cm) |> glass(\"#eef4f4\", 0.1, 0.02)\n",
                5 => "show box(60cm, 60cm, 60cm) |> dark_glass()\n",
                6 => "show box(60cm, 60cm, 60cm) |> texture(\"wood\", 40cm, \"#8a5a33\", \"#5f3a1e\") |> dust(0.25)\n",
                7 => "show box(60cm, 60cm, 60cm) |> texture(\"brushed_steel\", 30cm) |> rust(0.3) |> dirt(0.2) |> wet(0.3)\n",
                8 => "show box(80cm, 80cm, 80cm) |> paint(\"#d0cfc8\", 0.5) |> coat(ramp(\"up\", -20cm, 20cm), rust(0.5)) |> res(256)\n",
                9 => "show box(80cm, 80cm, 80cm) |> paint(\"#d0cfc8\", 0.5) |> coat(stripe(15cm, \"up\", 0m), paint(\"#b02020\", 0.3)) |> res(256)\n",
                10 => "show box(80cm, 80cm, 80cm) |> paint(\"#d0cfc8\", 0.5) |> coat(noise(15cm, 0.4) * (1 - curved(4cm)), grime(0.5)) |> res(256)\n",
                11 => "show box(60cm, 60cm, 60cm) |> clear_glass()\n",
                12 => "show box(80cm, 80cm, 80cm) |> paint(\"#d0cfc8\", 0.5) |> coat(chips(1cm, near(\"edges\", 4cm)), rust(0.5)) |> shade(0.4) |> res(256)\n",
                _ => "show box(80cm, 80cm, 80cm) |> paint(\"#d0cfc8\", 0.5) |> coat(near(\"edges\", 4cm) + spots(2cm, 6cm, facing(\"+y\", 45deg)), paint(\"#222222\", 0.6)) |> res(256)\n",
            };
            ("word_looks_coat", op.to_string(), true, true, true)
        }
        10 => {
            // Smooth bodies: oval, outline, half, airfoil, skin, wing, cage, panel, opening, mid
            let op = match r.below(6) {
                0 => "show skin(5cm, 5cm, oval(40cm, 30cm, 2.5), oval(50cm, 40cm, 3.0) |> move(0m, 0m, 60cm), oval(30cm, 25cm) |> move(0m, 0m, 1.2m))\n",
                1 => "show skin(0m, 0m, outline(0.03, -20cm,-15cm,4cm, 20cm,-15cm,4cm, 20cm,15cm,4cm, -20cm,15cm,4cm), mid(outline(0.03, -20cm,-15cm,4cm, 20cm,-15cm,4cm, 20cm,15cm,4cm, -20cm,15cm,4cm), oval(30cm,25cm), 0.5) |> move(0m,0m,50cm))\n",
                2 => "show skin(4cm, 4cm, half(0.03, 20cm,10cm,3cm, 30cm,30cm,6cm, 15cm,50cm,4cm), half(0.03, 20cm,10cm,3cm, 30cm,30cm,6cm, 15cm,50cm,4cm) |> move(0m,0m,80cm))\n",
                3 => "show wing(\"2412\", 2m, 80cm, 30cm, 15deg, 4deg, -2deg, \"0010\")\n",
                4 => "show cage(2, \"0 3 2 1, 4 5 6 7, 0 1 5 4, 1 2 6 5, 2 3 7 6, 3 0 4 7\", \"0-1 1-2 2-3 3-0\", 0m,0m,0m, 1m,0m,0m, 1m,1m,0m, 0m,1m,0m, 0m,0m,1m, 1m,0m,1m, 1m,1m,1m, 0m,1m,1m)\n",
                _ => "let b = skin(5cm, 5cm, oval(80cm, 60cm, 3), oval(80cm, 60cm, 3) |> move(0m, 0m, 1.2m))\nlet p = outline(0, -15cm,-15cm,3cm, 15cm,-15cm,3cm, 15cm,15cm,3cm, -15cm,15cm,3cm) |> rotate_y(90deg) |> move(1m, 0m, 60cm)\nshow opening(b, p, 4mm, 2cm) + panel(b, p, 4mm, 2cm)\n",
            };
            ("word_smooth_body", op.to_string(), true, true, true)
        }
        11 => {
            // Organic blend: ball, limb, fin, block, melt, sharp, carve, tint, dye
            let op = match r.below(4) {
                0 => "show blend(3cm, 2cm) {\n  ball(15cm)\n  limb(0m,0m,0m,10cm, 0m,25cm,10cm,6cm)\n}\n",
                1 => "show blend(2cm, 2cm) {\n  block(40cm, 20cm, 30cm, 4cm)\n  ball(8cm) |> move(0m, 10cm, 0m) |> carve(1cm)\n}\n",
                2 => "show blend(2cm, 2cm) {\n  ball(15cm) |> tint(\"#d0a080\")\n  fin(3cm, 1cm, 0m,0m,0m, 18cm,10cm,0m, 15cm,25cm,0m, 0m,18cm,0m) |> mirror(\"x\")\n} |> paint(\"#ffffff\", 0.7)\n",
                _ => "show blend(2cm, 2cm) {\n  limb(0m,0m,-15cm,10cm, 0m,0m,15cm,12cm)\n  ball(4cm) |> move(0m, 11cm, 0m) |> dye(\"#222222\", 2cm)\n} |> paint(\"#ffffff\", 0.7)\n",
            };
            ("word_organic_blend", op.to_string(), true, true, true)
        }
        12 => {
            // Place by contact, queries, names, pick/without, change, fn, if
            let op = match r.below(6) {
                0 => "let base = box(1m, 20cm, 1m)\nlet top = box(40cm, 30cm, 40cm)\nshow base + place(top, on: base, at: spot(base, 0.5, 1, 0.5), facing: \"up\")\n",
                1 => "let g = box(2m, 10cm, 2m)\nlet w = box(20cm, 1m, 1m) |> move(-80cm, 50cm, 0m)\nlet b = box(30cm, 40cm, 30cm) |> rest_on(g) |> slide(\"right\", to: w)\nshow g + w + b\n",
                2 => "let a = box(60cm, 40cm, 60cm)\nlet b = box(30cm, 20cm, 30cm) |> align(a, \"left top\", inset: 5cm)\nshow a + b\n",
                3 => "let p = cylinder(3cm, 40cm, 10) |> aim([0m, 0m, 0m], [40cm, 40cm, 20cm])\nshow box(40cm, 10cm, 40cm) + p\n",
                4 => "fn leg(h = 40cm, r = 3cm) = cylinder(r, h, 10)\nlet a = name(leg(50cm), \"leg\", 0) + name(leg(50cm) |> move(40cm, 0m, 0m), \"leg\", 1)\nshow a |> change(\"leg_*\", paint(\"#aa3322\", 0.5))\n",
                _ => "let a = box(40cm, 40cm, 40cm)\nlet b = box(20cm, 20cm, 20cm) |> move(30cm, 0m, 0m)\nlet d = distance(a, b)\nlet c = if touches(a, b) then box(10cm, 10cm, 10cm) else box(15cm, 15cm, 15cm)\nshow a + (c |> move(0m, max_y(a) + 10cm + d, 0m))\n",
            };
            ("word_scene_place", op.to_string(), true, true, true)
        }
        13 => {
            // Motion: hinge, slide, spin, clip, drive, socket, touch, flex
            let op = match r.below(5) {
                0 => "let body = box(40cm, 40cm, 40cm)\npart arm at (20cm, 0m, 0m) on body hinge z 0deg..60deg = box(40cm, 8cm, 8cm) |> move(22cm, 0m, 0m)\nshow body\nclip swing(2s) { arm 0s: 0deg, 1s: 45deg smooth, 2s: 0deg smooth }\n",
                1 => "let body = box(40cm, 40cm, 40cm)\npart drawer at (0m, 0m, 20cm) on body slide z 0m..20cm = box(30cm, 15cm, 10cm) |> move(0m, 0m, 6cm)\nshow body\nclip open(2s) { drawer 0s: 0m, 2s: 15cm smooth }\n",
                2 => "let body = box(40cm, 40cm, 40cm)\npart wheel at (22cm, 0m, 0m) on body spin x = cylinder(15cm, 6cm, 16) |> rotate_z(90deg)\npart wheel2 at (-22cm, 0m, 0m) on body spin x = cylinder(15cm, 6cm, 16) |> rotate_z(90deg)\ndrive wheel2 = gears(wheel, 12, 24)\nshow body\nclip spin_it(2s) { wheel spin 1turn }\n",
                3 => "let body = box(40cm, 40cm, 40cm)\npart door at (20cm, 0m, 20cm) on body hinge y 0deg..90deg = box(20cm, 30cm, 2cm) |> move(10cm, 0m, 0m)\nsocket SOCKET_TOP at (0m, 20cm, 0m) on body facing up\ntouch body door within 2cm\nshow body\n",
                _ => "let body = box(40cm, 40cm, 40cm)\npart arm at (20cm, 0m, 0m) on body hinge z 0deg..30deg = box(30cm, 6cm, 6cm) |> move(17cm, 0m, 0m)\npart cable on body = tube(1cm, 4cm, 0m,20cm,0m, 10cm,30cm,0m, 25cm,10cm,0m)\nflex cable from body at (0m, 20cm, 0m) to arm at (25cm, 10cm, 0m)\nshow body\nclip move_arm(2s) { arm 0s: 0deg, 2s: 25deg smooth }\n",
            };
            ("word_motion", op.to_string(), true, true, true)
        }
        14 => {
            // Lights, glow, neon, camera
            let op = match r.below(3) {
                0 => "show box(40cm, 40cm, 40cm) + (bulb(\"#ffd9a0\", 800, range: 4m) |> move(0m, 1m, 0m)) + camera(from: [2m, 1.5m, 3m], to: [0m, 0m, 0m], angle: 40deg, name: \"main\")\n",
                1 => "show box(40cm, 40cm, 40cm) + spot_light(\"#ffffff\", 1200, 40deg, from: [1m, 2m, 1m], to: [0m, 0m, 0m]) + sun(\"#fff4e0\", 3, from: [5m, 10m, 5m], to: [0m, 0m, 0m])\n",
                _ => "show (box(30cm, 30cm, 30cm) |> glow(\"#ffcc00\", 2.0)) + (cylinder(5cm, 40cm, 12) |> move(40cm, 0m, 0m) |> neon(\"#00ffff\", 3.0))\n",
            };
            ("word_lights_cam", op.to_string(), true, true, true)
        }
        15 => {
            // Units & math expressions
            let a = (between(r, 0.1, 2.0) * 100.0).round() / 100.0;
            let ang = (between(r, -180.0, 180.0)).round();
            (
                "word_math_expr",
                format!(
                    "let x = clamp(abs({a}m * cos({ang}deg)) + 10cm, 5cm, 2m)\n\
                     let y = min(max(20cm, hypot(10cm, 20cm)), 1m) + 1mm * round(pow(2, 3))\n\
                     let z = floor(5.9) * 5cm + 10cm * atan2(1, 1) / 1rad\n\
                     show box(x, y, z)\n"
                ),
                true,
                true,
                true,
            )
        }
        16..=18 => {
            // Original structured random CSG/bevel/warp tree from gen.rs
            let s = gen::script(id.wrapping_mul(2654435761).wrapping_add(17));
            ("word_random_tree", s.text(), true, false, false)
        }
        _ => {
            // Part reuse & built-in parts library
            let op = match r.below(3) {
                0 => "use \"parts\"\nshow box(40cm, 6cm, 40cm) + place(bolt(12mm, 30mm), on: box(40cm, 6cm, 40cm), at: [0m, 3cm, 0m], facing: \"up\")\n",
                1 => "use \"parts\"\nshow cylinder(5cm, 40cm, 16) + rope_round(5cm, 8mm, 4)\n",
                _ => "show box(40cm, 40cm, 40cm) |> paint(\"#884422\", 0.5)\npart lid at (0m, 25cm, 0m) = box(42cm, 4cm, 42cm) |> bevel(5mm, 2)\n",
            };
            ("word_parts_lib", op.to_string(), true, true, true)
        }
    };
    CorpusCase {
        family,
        kind: CaseKind::Valid,
        script,
        expect_closed,
        expect_nonempty,
        expect_size: None,
        expect_ship,
    }
}

/// Nearly-valid and adversarial scripts to probe crashes, hangs, NaN, open meshes,
/// precision blowups, and degenerate geometry handling.
fn gen_nearly_valid(r: &mut Rng) -> CorpusCase {
    let (family, script, kind) = match r.below(24) {
        0 => ("adv_zero_dim", "show box(0m, 1m, 1m)\n".to_string(), CaseKind::NearlyValid),
        1 => ("adv_zero_cyl", "show cylinder(0m, 1m, 12)\n".to_string(), CaseKind::NearlyValid),
        2 => ("adv_zero_sphere", "show sphere(0m, 12)\n".to_string(), CaseKind::NearlyValid),
        3 => (
            "adv_tiny_dim",
            format!("show box({}m, {}m, {}m)\n", choose(r, &["0.000001", "0.00001", "0.0001"]), "0.001", "0.001"),
            CaseKind::Adversarial,
        ),
        4 => (
            "adv_huge_dim",
            format!("show box({}m, {}m, 1m)\n", choose(r, &["10000", "100000", "1000000"]), "1000"),
            CaseKind::Adversarial,
        ),
        5 => ("adv_neg_dim", "show box(-1m, 1m, 1m)\n".to_string(), CaseKind::NearlyValid),
        6 => ("adv_neg_bevel", "show box(1m, 1m, 1m) |> bevel(-1cm, 2)\n".to_string(), CaseKind::NearlyValid),
        7 => ("adv_huge_bevel", "show box(10cm, 10cm, 10cm) |> bevel(50cm, 4)\n".to_string(), CaseKind::NearlyValid),
        8 => ("adv_zero_scale", "show box(1m, 1m, 1m) |> scale(0)\n".to_string(), CaseKind::NearlyValid),
        9 => ("adv_neg_scale", "show box(1m, 1m, 1m) |> scale(-1, 1, 1)\n".to_string(), CaseKind::Adversarial),
        10 => ("adv_lathe_zero", "show lathe(12, 0m, 0m, 0m, 0.5m, 0m, 1m)\n".to_string(), CaseKind::NearlyValid),
        11 => ("adv_lathe_dup", "show lathe(12, 0.2m, 0m, 0.2m, 0m, 0.2m, 0.5m, 0.2m, 0.5m)\n".to_string(), CaseKind::Adversarial),
        12 => ("adv_prism_collinear", "show prism(1m, 0m, 0m,0m,0m, 1m,0m,0m, 2m,0m,0m)\n".to_string(), CaseKind::NearlyValid),
        13 => ("adv_prism_selfcross", "show prism(1m, 0m, 0m,0m,0m, 1m,1m,0m, 1m,0m,0m, 0m,1m,0m)\n".to_string(), CaseKind::NearlyValid),
        14 => ("adv_self_cut", "show box(1m, 1m, 1m) - box(1m, 1m, 1m)\n".to_string(), CaseKind::Adversarial),
        15 => (
            "adv_coplanar_cut",
            format!(
                "show box(1m, 1m, 1m) - (box(1m, 1m, 1m) |> move({}m, 0m, 0m))\n",
                choose(r, &["0.00001", "0.000001", "0.0001", "0.99999"])
            ),
            CaseKind::Adversarial,
        ),
        16 => (
            "adv_thin_twist_cut",
            format!(
                "show (box({}m, 1m, 3m) |> twist({}deg/1m)) - box(1m, 1m, 1m)\n",
                choose(r, &["0.001", "0.01", "0.05"]),
                choose(r, &["15", "90", "360"])
            ),
            CaseKind::Adversarial,
        ),
        17 => (
            "adv_extreme_angle",
            format!("show box(1m, 1m, 1m) |> rotate_y({}deg) |> twist({}deg/1m)\n", choose(r, &["3600", "-1080", "90.0001"]), choose(r, &["720", "-360"])),
            CaseKind::Adversarial,
        ),
        18 => ("adv_far_origin", "show (box(1m, 1m, 1m) |> move(10000m, 0m, 0m)) - (box(0.5m, 2m, 0.5m) |> move(10000.2m, 0m, 0m))\n".to_string(), CaseKind::Adversarial),
        19 => ("adv_skin_mismatch", "show skin(0m, 0m, oval(1m,1m), outline(0, -1m,-1m,0m, 1m,-1m,0m, 1m,1m,0m) |> move(0m,0m,1m))\n".to_string(), CaseKind::NearlyValid),
        20 => ("adv_math_domain", choose(r, &[
            "show box(1m / 0, 1m, 1m)\n",
            "show box(sqrt(-1) * 1m, 1m, 1m)\n",
            "show box(asin(2) / 1rad * 1m, 1m, 1m)\n",
            "show box(acos(5) / 1rad * 1m, 1m, 1m)\n",
        ]).to_string(), CaseKind::NearlyValid),
        21 => ("adv_syntax_err", choose(r, &[
            "show box(1m, 2m)\n",
            "show box(1m, 2m, 3m, 4m, 5m)\n",
            "show unknown_word(1m)\n",
            "show box(1m, 2m, 3m\n",
            "try show box(1m, 1m, 1m)\n",
            "show box(\"red\", 1m, 1m)\n",
        ]).to_string(), CaseKind::NearlyValid),
        22 => ("adv_double_bevel", "show box(4cm, 1cm, 4cm) |> bevel(2mm, 4) |> bevel(1mm, 4) |> bevel(0.5mm, 4)\n".to_string(), CaseKind::Adversarial),
        _ => ("adv_deep_cuts", {
            let mut s = "show box(2m, 2m, 2m)".to_string();
            for i in 0..10 {
                let x = -0.8 + i as f64 * 0.16;
                s += &format!(" - (cylinder(0.06m, 2.5m, 12) |> move({x:.2}m, 0m, 0m))");
            }
            s += "\n";
            s
        }, CaseKind::Adversarial),
    };
    CorpusCase {
        family,
        kind,
        script,
        expect_closed: true,
        expect_nonempty: false,
        expect_size: None,
        expect_ship: false,
    }
}

/// Targeted Phase-3 stress categories: very large/small dimensions, deep nesting,
/// odd units, long/Unicode names, long-seam cuts & joins, thinning small lumpy shapes,
/// and FBX/USD/`.blend`/rigged imports.
fn gen_stress_category(idx: u64, r: &mut Rng, fixtures: Option<&FixtureSet>) -> CorpusCase {
    let bucket = r.below(9);
    let (family, script, kind, expect_closed, expect_nonempty, expect_ship) = match bucket {
        0 => {
            // Very large dimensions & high segment counts (capped to avoid host OOM)
            let s = match r.below(6) {
                0 => format!("show box({}m, {}m, {}m)\n", choose(r, &["500", "2000", "10000", "50000"]), choose(r, &["200", "1000"]), choose(r, &["100", "500"])),
                1 => format!("show cylinder({}m, {}m, {})\n", choose(r, &["50", "250"]), choose(r, &["100", "800"]), choose(r, &["64", "96", "128"])),
                2 => format!("show sphere({}m, {})\n", choose(r, &["100", "500"]), choose(r, &["64", "96"])),
                3 => format!("show torus({}m, {}m, {}, {})\n", choose(r, &["200", "1000"]), choose(r, &["5", "20"]), choose(r, &["64", "96"]), choose(r, &["16", "24"])),
                4 => "show box(5000m, 5000m, 5000m) |> move(20000m, 0m, -20000m)\n".to_string(),
                _ => "show (box(1000m, 50m, 1000m)) - (cylinder(100m, 100m, 64) |> move(250m, 0m, 0m))\n".to_string(),
            };
            ("stress_very_large", s, CaseKind::Adversarial, true, true, false)
        }
        1 => {
            // Very small sub-mm dimensions
            let s = match r.below(6) {
                0 => format!("show box({}mm, {}mm, {}mm)\n", choose(r, &["0.05", "0.1", "0.25", "0.5"]), choose(r, &["0.05", "0.2", "0.5"]), choose(r, &["0.05", "0.3", "0.5"])),
                1 => format!("show sphere({}mm, {})\n", choose(r, &["0.05", "0.1", "0.4"]), choose(r, &["6", "12", "24"])),
                2 => format!("show cylinder({}mm, {}mm, 12) |> move(0mm, 0mm, {}mm)\n", choose(r, &["0.05", "0.2"]), choose(r, &["0.2", "0.8"]), choose(r, &["0.0", "0.1"])),
                3 => format!("show sphere({}m, 6) |> mirror(\"{}\")\n", choose(r, &["0.0002", "0.0004", "0.0008"]), choose(r, &["x", "y", "z"])),
                4 => "show box(0.2mm, 0.2mm, 0.2mm) |> bevel(0.02mm, 2)\n".to_string(),
                _ => "show (box(0.5mm, 0.5mm, 0.5mm)) - (box(0.2mm, 0.8mm, 0.2mm) |> move(0.1mm, 0mm, 0mm))\n".to_string(),
            };
            ("stress_very_small", s, CaseKind::Adversarial, true, true, false)
        }
        2 => {
            // Deeply nested expressions, transforms, and boolean trees
            let depth = 10 + r.below(14) as usize;
            let s = match r.below(3) {
                0 => {
                    let mut expr = "10cm".to_string();
                    for _ in 0..depth {
                        expr = format!("({expr} + 1mm)");
                    }
                    format!("let x = {expr}\nshow box(x, 20cm, 20cm)\n")
                }
                1 => {
                    let mut expr = "box(40cm, 40cm, 40cm)".to_string();
                    for i in 0..depth {
                        match i % 4 {
                            0 => expr = format!("{expr} |> move(1cm, 0m, 0m)"),
                            1 => expr = format!("{expr} |> rotate_y(15deg)"),
                            2 => expr = format!("{expr} |> rotate_x(10deg)"),
                            _ => expr = format!("{expr} |> scale(1.01)"),
                        }
                    }
                    format!("show {expr}\n")
                }
                _ => {
                    let mut expr = "box(2m, 1m, 1m)".to_string();
                    let cuts = 6 + r.below(10) as usize;
                    for i in 0..cuts {
                        let x = -0.8 + i as f64 * (1.6 / cuts as f64);
                        if i % 3 == 0 {
                            expr = format!("({expr}) + (box(0.15m, 0.2m, 0.2m) |> move({x:.3}m, 0.45m, 0m))");
                        } else {
                            expr = format!("({expr}) - (cylinder(0.04m, 1.4m, 10) |> move({x:.3}m, 0m, 0m))");
                        }
                    }
                    format!("show {expr}\n")
                }
            };
            ("stress_deep_nesting", s, CaseKind::Adversarial, true, true, false)
        }
        3 => {
            // Odd units & mixed unit arithmetic (valid odd units + nearly-valid unknown units)
            let s = match r.below(8) {
                0 => ("odd_units_valid", "show box(1ft, 18in, 250mm) |> rotate_x(0.25turn) |> rotate_y(-1.570796rad) |> rotate_z(2turns)\n".to_string(), CaseKind::Valid, true),
                1 => ("odd_units_valid", "let w = 2ft - 6in + 10cm - 25mm\nlet h = 10in + 0.5ft\nshow box(w, h, 30cm)\n".to_string(), CaseKind::Valid, true),
                2 => ("odd_units_valid", "show box(1m, 1m, 1m) |> rotate_z(-720deg) |> scale(1e-2, 1e-2, 1e-2) |> scale(100, 100, 100)\n".to_string(), CaseKind::Valid, true),
                3 => ("odd_units_valid", "show box(5cm, 5cm, 5cm) |> twist(0.5turn/1m) |> rotate_y(3.14159rad)\n".to_string(), CaseKind::Valid, true),
                4 => ("odd_units_bad", "show box(2yd, 1m, 1m)\n".to_string(), CaseKind::NearlyValid, false),
                5 => ("odd_units_bad", "show box(500um, 1mm, 1mm)\n".to_string(), CaseKind::NearlyValid, false),
                6 => ("odd_units_bad", "show box(1m + 30deg, 1m, 1m)\n".to_string(), CaseKind::NearlyValid, false),
                _ => ("odd_units_bad", "show box(10px, 10px, 10px) |> rotate_x(50grad)\n".to_string(), CaseKind::NearlyValid, false),
            };
            return CorpusCase {
                family: s.0,
                kind: s.2,
                script: s.1,
                expect_closed: s.3,
                expect_nonempty: s.3,
                expect_size: None,
                expect_ship: false,
            };
        }
        4 => {
            // Very long names & Unicode identifiers / part names / marks / sockets
            let long_ascii = "part_".to_string() + &"x".repeat(180);
            let s = match r.below(5) {
                0 => format!("let {long_ascii} = box(30cm, 30cm, 30cm)\nshow name({long_ascii}, \"{long_ascii}\")\n"),
                1 => format!("show box(40cm, 40cm, 40cm)\npart {long_ascii} at (0m, 30cm, 0m) = box(20cm, 10cm, 20cm)\n"),
                2 => "let pièce_α = box(30cm, 30cm, 30cm)\nshow name(pièce_α, \"部品_テスト_Ω\")\n".to_string(),
                3 => "show box(40cm, 40cm, 40cm) |> faces(\"+y\") |> mark(\"日本語_марка_café_🔧\")\n".to_string(),
                _ => format!("let body = box(40cm, 40cm, 40cm)\nsocket S_{} at (0m, 20cm, 0m) on body facing up\nshow body\n", "a".repeat(150)),
            };
            ("stress_long_unicode_names", s, CaseKind::Adversarial, true, true, false)
        }
        5 => {
            // Long-seam cuts and joins (thin overlapping slabs, grazing cylinders, coplanar faces, repeated cuts)
            let s = match r.below(6) {
                0 => {
                    let eps = choose(r, &["0.0", "0.0001", "0.001", "0.005"]);
                    format!("show (box(2m, 0.02m, 0.5m)) + (box(2m, 0.02m, 0.5m) |> move(0m, {eps}m, 0.25m))\n")
                }
                1 => {
                    let off = choose(r, &["0.5", "0.499", "0.501", "0.4999"]);
                    format!("show (box(1m, 1m, 1m)) - (cylinder(0.2m, 1m, 24) |> move({off}m, 0m, 0m))\n")
                }
                2 => {
                    let mut expr = "box(3m, 0.2m, 0.4m)".to_string();
                    let n = 8 + r.below(10) as usize;
                    for i in 0..n {
                        let x = -1.2 + i as f64 * (2.4 / n as f64);
                        expr = format!("({expr}) - (box(0.08m, 0.2m, 0.2m) |> move({x:.4}m, 0m, 0.1m))");
                    }
                    format!("show {expr}\n")
                }
                3 => {
                    // Stacked coplanar thin plates
                    let mut expr = "box(1m, 0.01m, 1m)".to_string();
                    for i in 1..6 {
                        expr = format!("({expr}) + (box(1m, 0.01m, 1m) |> move({:.3}m, {:.3}m, 0m))", i as f64 * 0.15, i as f64 * 0.01);
                    }
                    format!("show {expr}\n")
                }
                4 => "show (box(2m, 0.01m, 1m)) - (box(2m, 0.01m, 0.5m) |> move(0m, 0m, 0.25m))\n".to_string(),
                _ => {
                    // Grazing tangential cylinder along long slab edge
                    let z = choose(r, &["0.2", "0.1995", "0.2005"]);
                    format!("show (box(2m, 0.3m, 0.4m)) + (cylinder(0.15m, 2m, 24) |> rotate_z(90deg) |> move(0m, 0m, {z}m))\n")
                }
            };
            ("stress_long_seam", s, CaseKind::Adversarial, true, false, false)
        }
        6 => {
            // Thinning triangles on small lumpy shapes (known remesh.rs fold source — report only!)
            let rad = choose(r, &["0.05", "0.08", "0.12", "0.2"]);
            let lump_a = choose(r, &["0.01", "0.02", "0.03"]);
            let lump_b = choose(r, &["0.03", "0.05", "0.08"]);
            let edge = choose(r, &["0.015", "0.02", "0.03", "0.05"]);
            let s = match r.below(4) {
                0 => format!("show sphere({rad}m, 24) |> lump({lump_a}m, {lump_b}m) |> remesh({edge}m)\n"),
                1 => format!("show sphere({rad}m, 24) |> displace({lump_a}m, {lump_b}m, 3) |> remesh({edge}m)\n"),
                2 => format!("show sphere({rad}m, 24) |> lump({lump_a}m, {lump_b}m) |> decimate({})\n", choose(r, &["0.15", "0.25", "0.4"])),
                _ => format!("show (box({rad}m, {rad}m, {rad}m) |> lump({lump_a}m, {lump_b}m)) |> remesh({edge}m) |> decimate(0.3)\n"),
            };
            ("stress_lumpy_thin", s, CaseKind::Adversarial, true, true, false)
        }
        7 => {
            // FBX / USD / .blend / OBJ / STL / PLY imports (valid, corrupt, missing)
            if let Some(fx) = fixtures {
                let (path, expect_c, expect_n) = match r.below(15) {
                    0 => (fx.valid_fbx.as_deref().unwrap_or(&fx.valid_obj), true, true),
                    1 => (fx.valid_usda.as_path(), true, true),
                    2 => (fx.valid_obj.as_path(), true, true),
                    3 => (fx.valid_stl.as_path(), true, true),
                    4 => (fx.valid_ply.as_path(), true, true),
                    5 => (fx.valid_static_glb.as_path(), true, true),
                    6 => (fx.corrupt_fbx_magic.as_path(), false, false),
                    7 => (fx.corrupt_fbx_trunc.as_path(), false, false),
                    8 => (fx.corrupt_usda.as_path(), false, false),
                    9 => (fx.corrupt_usdc.as_path(), false, false),
                    10 => (fx.corrupt_usdz.as_path(), false, false),
                    11 => (fx.corrupt_blend_magic.as_path(), false, false),
                    12 => (fx.corrupt_blend_trunc.as_path(), false, false),
                    13 => (fx.corrupt_blend_dna.as_path(), false, false),
                    _ => match r.below(3) {
                        0 => (fx.missing_fbx.as_path(), false, false),
                        1 => (fx.missing_usd.as_path(), false, false),
                        _ => (fx.missing_blend.as_path(), false, false),
                    },
                };
                let p = FixtureSet::rz_path(path);
                let s = match r.below(3) {
                    0 => format!("show import(\"{p}\")\n"),
                    1 => format!("show import(\"{p}\") |> move(10cm, 0m, 0m) |> scale(1.2)\n"),
                    _ => format!("show import(\"{p}\", 1m)\n"),
                };
                let fam = if expect_n { "stress_import_valid" } else { "stress_import_bad" };
                return CorpusCase {
                    family: fam,
                    kind: if expect_n { CaseKind::Valid } else { CaseKind::NearlyValid },
                    script: s,
                    expect_closed: expect_c,
                    expect_nonempty: expect_n,
                    expect_size: None,
                    expect_ship: false,
                };
            }
            let _ = idx;
            ("stress_import_bad", "show import(\"nonexistent_file.fbx\")\n".to_string(), CaseKind::NearlyValid, false, false, false)
        }
        _ => {
            // Rigged GLB imports (valid, deep nested, broken)
            if let Some(fx) = fixtures {
                let (path, expect_c, expect_n) = match r.below(8) {
                    0 => (fx.valid_rigged_glb.as_path(), false, true),
                    1 => (fx.deep_rigged_glb.as_path(), false, true),
                    2 => (fx.broken_rigged_bad_joint.as_path(), false, false),
                    3 => (fx.broken_rigged_nan_weight.as_path(), false, false),
                    4 => (fx.broken_rigged_no_ibm.as_path(), false, false),
                    5 => (fx.broken_rigged_cycle.as_path(), false, false),
                    6 => (fx.missing_glb.as_path(), false, false),
                    _ => (fx.valid_rigged_glb.as_path(), false, true),
                };
                let p = FixtureSet::rz_path(path);
                let s = match r.below(4) {
                    0 => format!("show import(\"{p}\")\n"),
                    1 => format!("show import(\"{p}\", rig: false)\n"),
                    2 => format!("show import(\"{p}\") |> move(20cm, 10cm, 0m)\n"),
                    _ => format!("show import(\"{p}\") |> still()\n"),
                };
                let fam = if expect_n { "stress_import_rig_valid" } else { "stress_import_rig_bad" };
                return CorpusCase {
                    family: fam,
                    kind: if expect_n { CaseKind::Valid } else { CaseKind::NearlyValid },
                    script: s,
                    expect_closed: expect_c,
                    expect_nonempty: expect_n,
                    expect_size: None,
                    expect_ship: false,
                };
            }
            ("stress_nearly_valid", "show box(1m, 1m, 1m) |> unknown_step(1m)\n".to_string(), CaseKind::NearlyValid, false, false, false)
        }
    };
    CorpusCase {
        family,
        kind,
        script,
        expect_closed,
        expect_nonempty,
        expect_size: None,
        expect_ship,
    }
}

/// Generates case `id` deterministically from `seed`.
/// Mix: ~20% analytical size checks, ~40% valid word-list scripts, ~15% nearly-valid/adversarial, ~25% Phase-3 stress categories.
#[cfg(test)]
pub fn case(seed: u64, idx: u64) -> CorpusCase {
    case_with_fixtures(seed, idx, None)
}

pub fn case_with_fixtures(seed: u64, idx: u64, fixtures: Option<&FixtureSet>) -> CorpusCase {
    let mut r = Rng::new(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(idx.wrapping_mul(0xBF58_476D_1CE4_E5B9)));
    match r.below(20) {
        0..=3 => gen_analytical_size(&mut r),
        4..=11 => gen_valid_word(idx, &mut r),
        12..=14 => gen_nearly_valid(&mut r),
        _ => gen_stress_category(idx, &mut r, fixtures),
    }
}

/// Core words listed in `docs/words.md` (used for automated coverage testing).
#[cfg(test)]
pub const TRACKED_WORDS: &[&str] = &[
    "box", "cylinder", "cone", "sphere", "torus", "prism", "hull", "lathe", "tube", "coil",
    "strand", "text3d", "nothing", "common", "slice", "bevel", "shell", "smooth", "crease",
    "move", "rotate_x", "rotate_y", "rotate_z", "scale", "mirror", "ring", "grid", "along",
    "scatter", "twist", "taper", "wrap", "bend_along", "lattice", "shrinkwrap", "lump",
    "displace", "warp", "route", "rail", "sweep", "point_on", "length", "repair", "weld",
    "close_holes", "remove_inner", "fix_facing", "drop_slivers", "decimate", "remesh", "wireframe",
    "faces", "edges", "points", "push", "inset", "inset_each", "extrude", "bevel_edges", "bridge",
    "knife", "loop_cut", "divide", "dissolve", "delete", "fill", "only", "stamp_rect",
    "stamp_circle", "stamp_grid", "move_sel", "scale_sel", "turn_sel", "flatten", "paint_sel",
    "glass_sel", "mark", "paint", "lacquer", "powder_coat", "enamel_paint", "glass", "dark_glass", "clear_glass",
    "texture", "res", "weathered", "grime", "wear", "dirt", "rust", "wet", "dust", "shade", "coat",
    "ramp", "near", "curved", "noise", "stripe", "spots", "chips", "bulb", "spot_light", "sun", "neon",
    "glow", "camera", "max_y", "spot", "distance", "touches", "place", "rest_on", "slide",
    "align", "stack", "aim", "name", "change", "oval", "outline", "half", "skin", "wing", "cage",
    "panel", "opening", "mid", "blend", "ball", "limb", "fin", "block", "carve", "tint", "dye",
    "hinge", "spin", "clip", "drive", "gears", "flex", "socket", "touch", "sin", "cos", "asin",
    "acos", "atan2", "sqrt", "hypot", "pow", "abs", "min", "max", "floor", "round", "clamp",
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn corpus_covers_tracked_words() {
        let mut combined = String::new();
        for i in 0..6000 {
            combined.push_str(&case(42, i).script);
            combined.push('\n');
        }
        let mut missing = Vec::new();
        let mut seen = BTreeSet::new();
        for &w in TRACKED_WORDS {
            // Word boundary-ish match: followed by '(' or whitespace
            let pat = format!("{w}(");
            let pat_sp = format!("{w} ");
            if combined.contains(&pat) || combined.contains(&pat_sp) || combined.contains(&format!(" {w} ")) {
                seen.insert(w);
            } else {
                missing.push(w);
            }
        }
        assert!(
            missing.is_empty(),
            "missing words ({}/{} covered): {missing:?}",
            seen.len(),
            TRACKED_WORDS.len()
        );
    }

    #[test]
    fn analytical_cases_have_positive_expected_sizes() {
        let mut found = 0;
        for i in 0..200 {
            let c = case(7, i);
            if let Some(exp) = &c.expect_size {
                found += 1;
                for d in exp.size {
                    assert!(d.is_finite() && d > 0.0, "bad expected size on {}: {exp:?}", c.family);
                }
            }
        }
        assert!(found >= 25);
    }
}
