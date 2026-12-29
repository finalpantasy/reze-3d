//! Comprehensive unit and integration tests for `reze-svg`.

use reze_export::export_glb_bytes;
use reze_svg::{
    extrude_relief_plaque, extrude_svg_or_path, flatten_doc, parse_path_data, parse_svg,
    parse_svg_or_path, svg_prism_mesh, ExtrudeOptions, FillRule, PathCmd, MAX_DEPTH, MAX_ELEMENTS,
};
use reze_types::{
    AlphaMode, ClearcoatDef, ExportMeshEntry, ExportSceneView, MatId, MaterialDef, MeshData,
    MeshId, NodeDef, PartId,
};
use std::collections::HashMap;
use std::f64::consts::PI;

fn edge_incidence(md: &MeshData) -> (usize, usize) {
    let mut counts: HashMap<([i32; 3], [i32; 3]), usize> = HashMap::new();
    let q = |p: [f32; 3]| {
        [
            (p[0] * 100_000.0).round() as i32,
            (p[1] * 100_000.0).round() as i32,
            (p[2] * 100_000.0).round() as i32,
        ]
    };
    for &[i0, i1, i2] in &md.indices {
        let v = [
            q(md.positions[i0 as usize]),
            q(md.positions[i1 as usize]),
            q(md.positions[i2 as usize]),
        ];
        for (a, b) in [(v[0], v[1]), (v[1], v[2]), (v[2], v[0])] {
            let key = if a < b { (a, b) } else { (b, a) };
            *counts.entry(key).or_insert(0) += 1;
        }
    }
    let open = counts.values().filter(|&&c| c == 1).count();
    let non_manifold = counts.values().filter(|&&c| c > 2).count();
    (open, non_manifold)
}

fn assert_watertight_valid(md: &MeshData, label: &str) {
    md.validate()
        .unwrap_or_else(|e| panic!("{label}: validate failed: {e}"));
    assert!(md.closed, "{label}: closed flag must be true");
    let (open, non_manifold) = edge_incidence(md);
    assert_eq!(open, 0, "{label}: expected 0 open edges, got {open}");
    assert_eq!(
        non_manifold, 0,
        "{label}: expected 0 non-manifold edges, got {non_manifold}"
    );
    let vol = md.signed_volume();
    assert!(
        vol.is_finite() && vol > 0.0,
        "{label}: expected positive signed volume, got {vol}"
    );
}

#[test]
fn parses_all_svg_path_commands_and_packed_arc_flags() {
    let d = "M 10 10 L 30 10 H 50 V 30 l -10 10 h -20 v -10 \
             C 10 30 0 20 10 10 S 30 0 40 10 s 10 10 0 20 \
             Q 50 40 40 50 T 20 50 q -10 0 -10 -10 t 0 -10 \
             A 10 5 30 0110 10 a 5 5 0 10-5 5 Z";
    let cmds = parse_path_data(d).expect("all path commands parse");
    assert!(cmds.iter().any(|c| matches!(c, PathCmd::MoveTo(_))));
    assert!(cmds.iter().any(|c| matches!(c, PathCmd::LineTo(_))));
    assert!(cmds.iter().any(|c| matches!(c, PathCmd::CubicTo(..))));
    assert!(cmds.iter().any(|c| matches!(c, PathCmd::QuadTo(..))));
    let arcs: Vec<_> = cmds
        .iter()
        .filter_map(|c| match c {
            PathCmd::ArcTo { large_arc, sweep, x_axis_rot_deg, .. } => {
                Some((*large_arc, *sweep, *x_axis_rot_deg))
            }
            _ => None,
        })
        .collect();
    assert_eq!(arcs.len(), 2);
    assert_eq!(arcs[0], (false, true, 30.0));
    assert_eq!(arcs[1], (true, false, 0.0));
    assert!(matches!(cmds.last(), Some(PathCmd::Close)));
}

#[test]
fn implicit_repeat_after_moveto_becomes_lineto() {
    let d = "M 0 0 10 0 10 10 0 10 Z";
    let cmds = parse_path_data(d).expect("implicit lineto");
    assert_eq!(cmds.len(), 5);
    assert!(matches!(cmds[0], PathCmd::MoveTo([0.0, 0.0])));
    assert!(matches!(cmds[1], PathCmd::LineTo([10.0, 0.0])));
    assert!(matches!(cmds[2], PathCmd::LineTo([10.0, 10.0])));
    assert!(matches!(cmds[3], PathCmd::LineTo([0.0, 10.0])));
    assert!(matches!(cmds[4], PathCmd::Close));
}

#[test]
fn nested_group_transforms_stack_accurately() {
    let svg = r#"<svg viewBox="0 0 100 100">
        <g transform="translate(10, 20) scale(2, 2)">
            <g transform="rotate(90) skewX(0) skewY(0)">
                <rect x="0" y="0" width="10" height="5"/>
            </g>
        </g>
        <g transform="matrix(1 0 0 1 50 0)">
            <polygon points="0,0 10,0 5,10"/>
        </g>
        <defs><rect x="0" y="0" width="999" height="999"/></defs>
    </svg>"#;
    let doc = parse_svg(svg).expect("parse nested transforms");
    assert_eq!(doc.shapes.len(), 2, "defs must be ignored");
    let contours = flatten_doc(&doc, 0.01).expect("flatten");
    assert_eq!(contours.len(), 2);
    // Rect (0,0)-(10,5) -> rotate 90 -> (0,0), (0,10), (-5,10), (-5,0) -> scale 2 -> (-10..0, 0..20) -> translate (10,20) -> (0..10, 20..40)
    let pts = &contours[0].pts;
    let min_x = pts.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
    let max_x = pts.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max);
    let min_y = pts.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
    let max_y = pts.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max);
    assert!((min_x - 0.0).abs() < 1e-6);
    assert!((max_x - 10.0).abs() < 1e-6);
    assert!((min_y - 20.0).abs() < 1e-6);
    assert!((max_y - 40.0).abs() < 1e-6);
}

#[test]
fn rect_circle_ellipse_polygon_polyline_all_extrude_watertight() {
    let cases = [
        (
            "rect",
            r#"<svg><rect x="0" y="0" width="40" height="20"/></svg>"#,
        ),
        (
            "rounded_rect",
            r#"<svg><rect x="0" y="0" width="40" height="20" rx="5" ry="5"/></svg>"#,
        ),
        ("circle", r#"<svg><circle cx="20" cy="20" r="15"/></svg>"#),
        (
            "ellipse",
            r#"<svg><ellipse cx="20" cy="20" rx="18" ry="10"/></svg>"#,
        ),
        (
            "polygon",
            r#"<svg><polygon points="0,0 30,0 40,20 15,30 -10,20"/></svg>"#,
        ),
        (
            "polyline",
            r#"<svg><polyline points="0,0 20,0 20,15 0,15"/></svg>"#,
        ),
    ];
    for (name, svg) in cases {
        let md = svg_prism_mesh(svg, 0.20, 0.03, 0.002).expect(name);
        assert_watertight_valid(&md, name);
    }
}

#[test]
fn analytical_rect_and_circle_volume_match() {
    let rect_svg = r#"<svg><rect x="0" y="0" width="100" height="50"/></svg>"#;
    let rect = svg_prism_mesh(rect_svg, 0.40, 0.10, 0.0).expect("rect");
    assert_watertight_valid(&rect, "rect_exact");
    // Scaled width = 0.40 => height = 0.20, depth = 0.10 => V = 0.008 m^3
    assert!(
        (rect.signed_volume() - 0.008).abs() < 1e-6,
        "rect volume got {}",
        rect.signed_volume()
    );

    // Beveled rect exact frustum loss: 4 sides + corners removed cleanly -> strictly less than 0.008
    let rect_bev = svg_prism_mesh(rect_svg, 0.40, 0.10, 0.01).expect("rect_bev");
    assert_watertight_valid(&rect_bev, "rect_beveled");
    let expected_bev = 0.008 - 2.0 * (0.01 * 0.01 * 0.5 * (2.0 * (0.40 + 0.20)) - 4.0 * 0.01 * 0.01 * 0.01 / 3.0);
    assert!(
        (rect_bev.signed_volume() - expected_bev).abs() < 1e-4,
        "beveled rect got {}, expected ~{expected_bev}",
        rect_bev.signed_volume()
    );

    let circle_svg = r#"<svg><circle cx="0" cy="0" r="50"/></svg>"#;
    let cyl = svg_prism_mesh(circle_svg, 0.20, 0.05, 0.0).expect("circle");
    assert_watertight_valid(&cyl, "circle_exact");
    let expected_cyl = PI * 0.10 * 0.10 * 0.05;
    assert!(
        (cyl.signed_volume() - expected_cyl).abs() / expected_cyl < 0.005,
        "circle volume got {}, expected {expected_cyl}",
        cyl.signed_volume()
    );
}

#[test]
fn multi_hole_letter_o_annulus_exact_volume() {
    let o_svg = r#"<svg style="fill-rule:evenodd"><circle cx="50" cy="50" r="50"/><circle cx="50" cy="50" r="25"/></svg>"#;
    let md = svg_prism_mesh(o_svg, 0.20, 0.04, 0.0).expect("O");
    assert_watertight_valid(&md, "letter_O");
    let r_out = 0.10;
    let r_in = 0.05;
    let expected = PI * (r_out * r_out - r_in * r_in) * 0.04;
    assert!(
        (md.signed_volume() - expected).abs() / expected < 0.01,
        "O volume got {}, expected {expected}",
        md.signed_volume()
    );
}

#[test]
fn multi_hole_figure_eight_and_letter_b_watertight() {
    // '8' outer contour with two circular holes.
    let eight_svg = r#"<svg fill-rule="evenodd">
        <path d="M 50 0 C 80 0 95 20 80 45 C 100 65 85 100 50 100 C 15 100 0 65 20 45 C 5 20 20 0 50 0 Z"/>
        <circle cx="50" cy="27" r="14"/>
        <circle cx="50" cy="72" r="16"/>
    </svg>"#;
    let md8 = svg_prism_mesh(eight_svg, 0.24, 0.03, 0.002).expect("8");
    assert_watertight_valid(&md8, "figure_8");

    // 'B' vertical spine + two curved cubic lobes and two D-shaped holes.
    let b_svg = r#"<svg fill-rule="evenodd">
        <path d="M 0 0 H 45 C 72 0 76 38 52 46 C 82 52 80 100 48 100 H 0 Z
                 M 18 16 V 39 H 42 C 54 39 54 16 42 16 Z
                 M 18 55 V 84 H 45 C 60 84 60 55 45 55 Z"/>
    </svg>"#;
    let mdb = svg_prism_mesh(b_svg, 0.20, 0.03, 0.002).expect("B");
    assert_watertight_valid(&mdb, "letter_B");
}

#[test]
fn nested_donut_inside_donut_island_evenodd_and_nonzero() {
    // Concentric radii: 50 (solid), 38 (hole), 24 (island), 12 (inner hole).
    let expected = PI * (0.5_f64.powi(2) - 0.38_f64.powi(2) + 0.24_f64.powi(2) - 0.12_f64.powi(2)) * 0.05;

    let evenodd_svg = r#"<svg fill-rule="evenodd">
        <circle cx="0" cy="0" r="50"/>
        <circle cx="0" cy="0" r="38"/>
        <circle cx="0" cy="0" r="24"/>
        <circle cx="0" cy="0" r="12"/>
    </svg>"#;
    let md_eo = svg_prism_mesh(evenodd_svg, 1.0, 0.05, 0.0).expect("nested evenodd");
    assert_watertight_valid(&md_eo, "nested_evenodd");
    assert!(
        (md_eo.signed_volume() - expected).abs() / expected < 0.015,
        "evenodd nested volume got {}, expected {expected}",
        md_eo.signed_volume()
    );

    // NonZero: alternating sweep directions (1=CW, 0=CCW in SVG space).
    let nz_svg = r#"<svg fill-rule="nonzero">
        <path d="M 50 0 A 50 50 0 1 1 -50 0 A 50 50 0 1 1 50 0 Z"/>
        <path d="M 38 0 A 38 38 0 1 0 -38 0 A 38 38 0 1 0 38 0 Z"/>
        <path d="M 24 0 A 24 24 0 1 1 -24 0 A 24 24 0 1 1 24 0 Z"/>
        <path d="M 12 0 A 12 12 0 1 0 -12 0 A 12 12 0 1 0 12 0 Z"/>
    </svg>"#;
    let md_nz = svg_prism_mesh(nz_svg, 1.0, 0.05, 0.0).expect("nested nonzero");
    assert_watertight_valid(&md_nz, "nested_nonzero");
    assert!(
        (md_nz.signed_volume() - expected).abs() / expected < 0.015,
        "nonzero nested volume got {}, expected {expected}",
        md_nz.signed_volume()
    );
}

#[test]
fn nonzero_same_winding_inner_loop_stays_solid() {
    let svg = r#"<svg fill-rule="nonzero">
        <rect x="0" y="0" width="100" height="100"/>
        <rect x="25" y="25" width="50" height="50"/>
    </svg>"#;
    let md = svg_prism_mesh(svg, 1.0, 0.10, 0.0).expect("same winding");
    assert_watertight_valid(&md, "same_winding_solid");
    assert!((md.signed_volume() - 0.10).abs() < 1e-5);
}

#[test]
fn adaptive_tolerance_refines_curve_fidelity() {
    let svg = r#"<svg><circle cx="0" cy="0" r="50"/></svg>"#;
    let coarse = extrude_svg_or_path(
        svg,
        &ExtrudeOptions {
            width_m: Some(1.0),
            depth_m: 0.1,
            bevel_m: 0.0,
            tol_m: Some(0.05),
            ..ExtrudeOptions::default()
        },
    )
    .expect("coarse");
    let fine = extrude_svg_or_path(
        svg,
        &ExtrudeOptions {
            width_m: Some(1.0),
            depth_m: 0.1,
            bevel_m: 0.0,
            tol_m: Some(0.0005),
            ..ExtrudeOptions::default()
        },
    )
    .expect("fine");
    assert!(fine.indices.len() > coarse.indices.len());
    let exact = PI * 0.5 * 0.5 * 0.1;
    assert!((fine.signed_volume() - exact).abs() < (coarse.signed_volume() - exact).abs());
}

#[test]
fn excessive_bevel_clamps_safely_on_narrow_rings() {
    let svg = r#"<svg fill-rule="evenodd"><circle cx="50" cy="50" r="50"/><circle cx="50" cy="50" r="46"/></svg>"#;
    let md = svg_prism_mesh(svg, 0.50, 0.05, 0.25).expect("clamped bevel");
    assert_watertight_valid(&md, "clamped_thin_ring");
}

#[test]
fn relief_plaque_returns_two_watertight_meshes_with_expected_bounds() {
    let svg = r#"<svg fill-rule="evenodd"><circle cx="50" cy="50" r="45"/><circle cx="50" cy="50" r="28"/></svg>"#;
    let (plaque, emblem) = extrude_relief_plaque(svg, 0.40, 0.30, 0.02).expect("relief");
    assert_watertight_valid(&plaque, "relief_plaque");
    assert_watertight_valid(&emblem, "relief_emblem");
    let (plo, phi) = plaque.bounds();
    let (_, ehi) = emblem.bounds();
    assert!((phi[0] - plo[0] - 0.40).abs() < 1e-4);
    assert!((phi[1] - plo[1] - 0.30).abs() < 1e-4);
    assert!((phi[2] - 0.0).abs() < 1e-4);
    assert!((ehi[2] - 0.02).abs() < 1e-4);
}

#[test]
fn svg_y_down_maps_to_3d_y_up() {
    // Wide bar near SVG top (y=0..10), narrow peg at bottom (y=10..50).
    let svg = r#"<svg><path d="M 0 0 H 100 V 10 H 60 V 50 H 40 V 10 H 0 Z"/></svg>"#;
    let md = svg_prism_mesh(svg, 1.0, 0.1, 0.0).expect("t-shape");
    assert_watertight_valid(&md, "y_up_t");
    // Top half (y > 0) must be wider than bottom half (y < 0).
    let top_max_x = md
        .positions
        .iter()
        .filter(|p| p[1] > 0.1)
        .map(|p| p[0].abs())
        .fold(0.0f32, f32::max);
    let bot_max_x = md
        .positions
        .iter()
        .filter(|p| p[1] < -0.1)
        .map(|p| p[0].abs())
        .fold(0.0f32, f32::max);
    assert!(top_max_x > bot_max_x * 2.0, "top={top_max_x} bot={bot_max_x}");
}

#[test]
fn hard_edges_and_smooth_curves_have_expected_normals() {
    let rect = svg_prism_mesh(r#"<svg><rect x="0" y="0" width="10" height="10"/></svg>"#, 1.0, 0.2, 0.0).unwrap();
    for n in &rect.normals {
        let max_axis = n[0].abs().max(n[1].abs()).max(n[2].abs());
        assert!(max_axis > 0.999, "box wall normal must stay axis-aligned, got {n:?}");
    }
    let circle = svg_prism_mesh(r#"<svg><circle cx="0" cy="0" r="10"/></svg>"#, 1.0, 0.2, 0.0).unwrap();
    let radial_ok = circle
        .positions
        .iter()
        .zip(&circle.normals)
        .filter(|(_, n)| n[2].abs() < 0.01)
        .all(|(p, n)| {
            let l = p[0].hypot(p[1]).max(1e-6);
            (p[0] / l * n[0] + p[1] / l * n[1]) > 0.98
        });
    assert!(radial_ok, "circle wall normals must point smoothly radially outward");
}

#[test]
fn rejects_malformed_nan_entity_and_depth_bomb_svgs() {
    assert!(parse_svg_or_path("").is_err());
    assert!(parse_svg("<rect x='0' y='0' width='10' height='10'/>").is_err());
    assert!(parse_svg("<svg><g></svg>").is_err());
    assert!(parse_svg("<svg><path d='M 0 0 L 10 10'/>").is_err());
    assert!(parse_svg("<svg><path d='10 10 L 20 20'/></svg>").is_err());
    assert!(parse_svg("<!DOCTYPE svg [<!ENTITY lol 'x'>]><svg/>").is_err());
    assert!(parse_svg("<svg><rect x='NaN' y='0' width='10' height='10'/></svg>").is_err());
    assert!(parse_svg("<svg><circle cx='0' cy='0' r='inf'/></svg>").is_err());
    assert!(parse_svg("<svg><circle cx='1e12' cy='0' r='5'/></svg>").is_err());
    assert!(parse_svg("<svg><circle cx='0' cy='0' r='-2'/></svg>").is_err());
    assert!(parse_svg("<svg><rect width='-5' height='5'/></svg>").is_err());
    assert!(parse_svg("<svg fill-rule='bogus'><rect width='5' height='5'/></svg>").is_err());
    assert!(parse_svg("<svg><g transform='bogus(1)'/></svg>").is_err());
    assert!(svg_prism_mesh("<svg><rect width='10' height='10'/></svg>", 1.0, 0.0, 0.0).is_err());
    assert!(svg_prism_mesh("<svg><rect width='10' height='10'/></svg>", 1.0, 0.1, -0.01).is_err());
    assert!(svg_prism_mesh("<svg><rect width='10' height='10'/></svg>", f64::NAN, 0.1, 0.0).is_err());

    let mut deep = String::from("<svg>");
    for _ in 0..(MAX_DEPTH + 2) {
        deep.push_str("<g>");
    }
    for _ in 0..(MAX_DEPTH + 2) {
        deep.push_str("</g>");
    }
    deep.push_str("</svg>");
    assert!(parse_svg(&deep).is_err(), "depth bomb must be rejected");

    let mut many = String::from("<svg>");
    for _ in 0..(MAX_ELEMENTS + 2) {
        many.push_str("<g/>");
    }
    many.push_str("</svg>");
    assert!(parse_svg(&many).is_err(), "element cap must be rejected");
}

#[test]
fn inline_svg_with_path_fill_rule_and_xml_header_parses() {
    let svg = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
               <!-- railway crest test -->\n\
               <svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 100 100\" width=\"100mm\" height=\"100mm\">\n\
                 <path fill-rule=\"evenodd\" d=\"M 10,10 L 90,10 L 90,90 L 10,90 Z M 30,30 L 30,70 L 70,70 L 70,30 Z\"/>\n\
               </svg>";
    let doc = parse_svg(svg).expect("xml header + comment + ns");
    assert_eq!(doc.shapes.len(), 1);
    assert_eq!(doc.shapes[0].fill_rule, FillRule::EvenOdd);
    let md = svg_prism_mesh(svg, 0.40, 0.04, 0.004).expect("extrude");
    assert_watertight_valid(&md, "xml_header_square_frame");
}

fn japanese_railway_crest_svg() -> String {
    // Ornate winged locomotive wheel crest with 8 spoke cutouts, nested hub island,
    // rail I-beam silhouette hole, and scalloped outer flange rim.
    let mut s = String::from(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-220 -130 440 260" fill-rule="evenodd">"#,
    );

    // Outer scalloped imperial-rail ring (16 lobes) + inner hollow rim.
    s.push_str(r#"<path d=""#);
    let lobes = 16usize;
    let pts_per_lobe = 8usize;
    let total = lobes * pts_per_lobe;
    for i in 0..total {
        let a = std::f64::consts::TAU * (i as f64) / (total as f64);
        let wave = (a * lobes as f64).cos();
        let r = 92.0 + 6.5 * wave;
        let x = r * a.cos();
        let y = r * a.sin();
        if i == 0 {
            s.push_str(&format!("M {x:.3} {y:.3} "));
        } else {
            s.push_str(&format!("L {x:.3} {y:.3} "));
        }
    }
    s.push_str("Z ");
    // Inner circular cutout ring (creates main outer wheel rim).
    s.push_str(r#"M 76 0 A 76 76 0 1 0 -76 0 A 76 76 0 1 0 76 0 Z "/>"#);

    // 8 radial wheel spokes + middle hub ring with nested island + cutout.
    s.push_str(r#"<path d="M 80 0 A 80 80 0 1 1 -80 0 A 80 80 0 1 1 80 0 Z "#);
    for k in 0..8 {
        let a0 = std::f64::consts::TAU * (k as f64) / 8.0 + 0.14;
        let a1 = std::f64::consts::TAU * ((k + 1) as f64) / 8.0 - 0.14;
        let r_in = 38.0;
        let r_out = 70.0;
        let (x0i, y0i) = (r_in * a0.cos(), r_in * a0.sin());
        let (x0o, y0o) = (r_out * a0.cos(), r_out * a0.sin());
        let (x1o, y1o) = (r_out * a1.cos(), r_out * a1.sin());
        let (x1i, y1i) = (r_in * a1.cos(), r_in * a1.sin());
        s.push_str(&format!(
            "M {x0i:.3} {y0i:.3} L {x0o:.3} {y0o:.3} A {r_out} {r_out} 0 0 1 {x1o:.3} {y1o:.3} L {x1i:.3} {y1i:.3} A {r_in} {r_in} 0 0 0 {x0i:.3} {y0i:.3} Z "
        ));
    }
    // Center bore (creates floating nested island inside hub ring).
    s.push_str(r#"M 22 0 A 22 22 0 1 0 -22 0 A 22 22 0 1 0 22 0 Z "/>"#);

    // Inner hub island with rail cross-section cutout.
    s.push_str(r#"<path d="M 19 0 A 19 19 0 1 1 -19 0 A 19 19 0 1 1 19 0 Z "#);
    s.push_str("M -11 -10 H 11 V -5 H 4 V 6 H 12 V 11 H -12 V 6 H -4 V -5 H -11 Z\"/>");

    // Symmetrical streamlined cubic-Bezier wings via nested <g transform>.
    let wing = r#"<path d="M 74 -34 C 122 -58 175 -56 206 -38 C 185 -22 152 -16 122 -14
                             Q 166 -8 194 0 C 166 10 132 14 108 16
                             Q 144 24 168 34 C 136 42 98 38 72 28 Z
                             M 98 -28 C 124 -36 150 -36 168 -30 C 148 -24 124 -22 98 -22 Z
                             M 94 -4 C 118 -6 142 -4 156 1 C 136 4 114 4 94 2 Z
                             M 88 18 C 106 20 124 23 136 28 C 118 28 100 25 86 22 Z"/>"#;
    s.push_str(wing);
    s.push_str(r#"<g transform="scale(-1, 1)">"#);
    s.push_str(wing);
    s.push_str("</g></svg>");
    s
}

#[test]
fn japanese_railway_crest_extrudes_watertight_with_bevel() {
    let svg = japanese_railway_crest_svg();
    let md = svg_prism_mesh(&svg, 0.80, 0.055, 0.008).expect("crest prism");
    assert_watertight_valid(&md, "railway_crest_prism");
    let (plaque, emblem) = extrude_relief_plaque(&svg, 0.90, 0.56, 0.032).expect("crest relief");
    assert_watertight_valid(&plaque, "railway_crest_plaque");
    assert_watertight_valid(&emblem, "railway_crest_emblem");
}

#[test]
#[ignore = "exports proof GLB when REZE_SVG_EXPORT_PATH is set"]
fn export_railway_crest_glb() {
    let Ok(out_path) = std::env::var("REZE_SVG_EXPORT_PATH") else {
        return;
    };
    let svg = japanese_railway_crest_svg();
    let crest_prism = svg_prism_mesh(&svg, 0.84, 0.052, 0.007).expect("crest prism");
    let (plaque, emblem) = extrude_relief_plaque(&svg, 0.92, 0.58, 0.030).expect("crest relief");
    assert_watertight_valid(&crest_prism, "crest_prism");
    assert_watertight_valid(&plaque, "relief_plaque");
    assert_watertight_valid(&emblem, "relief_emblem");

    let brass = MaterialDef {
        id: "aged_brass".into(),
        base_color: [0.84, 0.62, 0.22, 1.0],
        metallic: 0.92,
        roughness: 0.26,
        clearcoat: Some(ClearcoatDef { factor: 0.35, roughness: 0.14 }),
        alpha_mode: AlphaMode::Opaque,
        ..MaterialDef::default()
    };
    let enamel = MaterialDef {
        id: "railway_navy_enamel".into(),
        base_color: [0.06, 0.09, 0.14, 1.0],
        metallic: 0.22,
        roughness: 0.32,
        clearcoat: Some(ClearcoatDef { factor: 0.8, roughness: 0.06 }),
        alpha_mode: AlphaMode::Opaque,
        ..MaterialDef::default()
    };
    let copper = MaterialDef {
        id: "burnished_copper".into(),
        base_color: [0.76, 0.40, 0.22, 1.0],
        metallic: 0.88,
        roughness: 0.28,
        alpha_mode: AlphaMode::Opaque,
        ..MaterialDef::default()
    };

    let n_prism = NodeDef {
        id: "svg_prism_crest".into(),
        handle: PartId(1),
        parent: None,
        pivot: [0.0; 3],
        translation: [-0.50, 0.29, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        mesh_id: Some("crest_prism".into()),
        material_override: None,
        skin_id: None,
    };
    let n_plaque = NodeDef {
        id: "svg_relief_plaque".into(),
        handle: PartId(2),
        parent: None,
        pivot: [0.0; 3],
        translation: [0.52, 0.29, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        mesh_id: Some("relief_plaque".into()),
        material_override: None,
        skin_id: None,
    };
    let n_emblem = NodeDef {
        id: "svg_relief_emblem".into(),
        handle: PartId(3),
        parent: None,
        pivot: [0.0; 3],
        translation: [0.52, 0.29, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        mesh_id: Some("relief_emblem".into()),
        material_override: None,
        skin_id: None,
    };

    let scene = ExportSceneView {
        attached: None,
        materials: vec![
            (MatId(1), &brass),
            (MatId(2), &enamel),
            (MatId(3), &copper),
        ],
        textures: Vec::new(),
        meshes: vec![
            ExportMeshEntry {
                id: "crest_prism",
                handle: MeshId(1),
                material_id: Some("aged_brass"),
                data: &crest_prism,
            },
            ExportMeshEntry {
                id: "relief_plaque",
                handle: MeshId(2),
                material_id: Some("railway_navy_enamel"),
                data: &plaque,
            },
            ExportMeshEntry {
                id: "relief_emblem",
                handle: MeshId(3),
                material_id: Some("burnished_copper"),
                data: &emblem,
            },
        ],
        nodes: vec![&n_prism, &n_plaque, &n_emblem],
        skeletons: Vec::new(),
        clips: Vec::new(),
    };

    let glb = export_glb_bytes(&scene, true).expect("export glb");
    if let Some(parent) = std::path::Path::new(&out_path).parent() {
        std::fs::create_dir_all(parent).expect("create artifact dir");
    }
    std::fs::write(&out_path, &glb).expect("write glb");
    println!(
        "exported {out_path} ({} bytes): prism={} tris vol={:.6}, plaque={} tris, emblem={} tris",
        glb.len(),
        crest_prism.indices.len(),
        crest_prism.signed_volume(),
        plaque.indices.len(),
        emblem.indices.len()
    );
}

#[test]
fn stroke_only_shapes_are_not_filled() {
    let part = r#"<rect x="0" y="0" width="10" height="10"/>"#;
    let framed = format!(
        r#"<svg viewBox="0 0 40 40"><g fill="none"><rect width="40" height="40"/></g>{part}</svg>"#
    );
    let plain = format!(r#"<svg viewBox="0 0 40 40">{part}</svg>"#);
    let a = reze_svg::svg_prism_mesh(&framed, 0.02, 0.002, 0.0).unwrap();
    let b = reze_svg::svg_prism_mesh(&plain, 0.02, 0.002, 0.0).unwrap();
    assert_eq!(a.bounds(), b.bounds());
}

#[test]
fn crossing_outlines_are_refused() {
    for d in ["M0 0 L10 10 L10 0 L0 6 Z", "M50 20 L68 74 L22 40 L78 40 L32 74 Z"] {
        let e = reze_svg::svg_prism_mesh(d, 0.02, 0.002, 0.0).unwrap_err().to_string();
        assert!(e.contains("cross"), "{e}");
    }
}
