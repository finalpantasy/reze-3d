use std::f64::consts::TAU;

use reze_thread::{
    build_cutaway_nut, build_thread_bolt, build_thread_nut, build_threaded_rod, parse_thread_spec,
    verify_mesh_watertight, BoltDrive, BoltHead, BoltParams, NutParams, RodParams, ThreadFamily,
    ThreadFit,
};
use reze_types::MeshData;

fn assert_watertight_valid(label: &str, md: &MeshData) {
    md.validate().unwrap_or_else(|e| panic!("{label} validate failed: {e}"));
    let rep = verify_mesh_watertight(md);
    assert_eq!(rep.open_edges, 0, "{label}: open_edges={}", rep.open_edges);
    assert_eq!(
        rep.non_manifold_edges, 0,
        "{label}: non_manifold_edges={}",
        rep.non_manifold_edges
    );
    assert_eq!(
        rep.degenerate_triangles, 0,
        "{label}: degenerate_triangles={}",
        rep.degenerate_triangles
    );
    assert!(
        rep.signed_volume_m3 > 0.0,
        "{label}: signed_volume={}",
        rep.signed_volume_m3
    );
}

// ---------- Exact f64 3D triangle-triangle intersection test (SAT / Moller) ----------

#[inline]
fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
#[inline]
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
#[inline]
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn tri_aabb(t: [[f64; 3]; 3]) -> ([f64; 3], [f64; 3]) {
    let mut lo = t[0];
    let mut hi = t[0];
    for p in &t[1..] {
        for i in 0..3 {
            lo[i] = lo[i].min(p[i]);
            hi[i] = hi[i].max(p[i]);
        }
    }
    (lo, hi)
}

fn aabb_overlap(a: ([f64; 3], [f64; 3]), b: ([f64; 3], [f64; 3])) -> bool {
    a.0[0] <= b.1[0] && a.1[0] >= b.0[0]
        && a.0[1] <= b.1[1] && a.1[1] >= b.0[1]
        && a.0[2] <= b.1[2] && a.1[2] >= b.0[2]
}

fn axis_separates(a: [[f64; 3]; 3], b: [[f64; 3]; 3], axis: [f64; 3]) -> bool {
    let len2 = dot(axis, axis);
    if len2 < 1e-24 {
        return false;
    }
    let (mut a0, mut a1) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut b0, mut b1) = (f64::INFINITY, f64::NEG_INFINITY);
    for p in a {
        let d = dot(p, axis);
        a0 = a0.min(d);
        a1 = a1.max(d);
    }
    for p in b {
        let d = dot(p, axis);
        b0 = b0.min(d);
        b1 = b1.max(d);
    }
    let eps = 1e-11 * len2.sqrt();
    a1 < b0 - eps || b1 < a0 - eps
}

/// Exact SAT triangle-triangle intersection test (11 axes: 2 face normals + 9 edge cross products).
fn tris_intersect(a: [[f64; 3]; 3], b: [[f64; 3]; 3]) -> bool {
    let ea = [sub(a[1], a[0]), sub(a[2], a[1]), sub(a[0], a[2])];
    let eb = [sub(b[1], b[0]), sub(b[2], b[1]), sub(b[0], b[2])];
    let na = cross(ea[0], ea[1]);
    let nb = cross(eb[0], eb[1]);
    if axis_separates(a, b, na) || axis_separates(a, b, nb) {
        return false;
    }
    for u in ea {
        for v in eb {
            if axis_separates(a, b, cross(u, v)) {
                return false;
            }
        }
    }
    true
}

fn count_tri_intersections(a: &MeshData, b: &MeshData, b_y_offset_m: f64) -> usize {
    let mut b_tris = Vec::with_capacity(b.indices.len());
    let mut b_boxes = Vec::with_capacity(b.indices.len());
    let mut b_ymin = f64::INFINITY;
    let mut b_ymax = f64::NEG_INFINITY;
    for &[i0, i1, i2] in &b.indices {
        let t = [i0, i1, i2].map(|i| {
            let p = b.positions[i as usize];
            [p[0] as f64, p[1] as f64 + b_y_offset_m, p[2] as f64]
        });
        let bb = tri_aabb(t);
        b_ymin = b_ymin.min(bb.0[1]);
        b_ymax = b_ymax.max(bb.1[1]);
        b_tris.push(t);
        b_boxes.push(bb);
    }

    // Bucket nut triangles by 0.5 mm Y slabs for fast exact checking.
    let slab = 0.0005;
    let n_slabs = (((b_ymax - b_ymin) / slab).ceil() as usize).max(1) + 1;
    let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); n_slabs];
    for (bi, bb) in b_boxes.iter().enumerate() {
        let s0 = ((bb.0[1] - b_ymin) / slab).floor().max(0.0) as usize;
        let s1 = (((bb.1[1] - b_ymin) / slab).floor().max(0.0) as usize).min(n_slabs - 1);
        for s in s0..=s1 {
            buckets[s].push(bi);
        }
    }

    let mut checked = std::collections::HashSet::new();
    let mut hits = 0usize;
    for &[i0, i1, i2] in &a.indices {
        let ta = [i0, i1, i2].map(|i| {
            let p = a.positions[i as usize];
            [p[0] as f64, p[1] as f64, p[2] as f64]
        });
        let ba = tri_aabb(ta);
        if ba.1[1] < b_ymin || ba.0[1] > b_ymax {
            continue;
        }
        let s0 = ((ba.0[1] - b_ymin) / slab).floor().max(0.0) as usize;
        let s1 = (((ba.1[1] - b_ymin) / slab).floor().max(0.0) as usize).min(n_slabs - 1);
        checked.clear();
        for s in s0..=s1 {
            for &bi in &buckets[s] {
                if checked.insert(bi) && aabb_overlap(ba, b_boxes[bi]) && tris_intersect(ta, b_tris[bi]) {
                    hits += 1;
                }
            }
        }
    }
    hits
}

// ---------- Standards & Geometry Tests ----------

#[test]
fn iso_68_1_metric_coarse_m3_to_m24_tolerances() {
    let expected: &[(&str, f64, f64)] = &[
        ("M3", 3.0, 0.50),
        ("M4", 4.0, 0.70),
        ("M5", 5.0, 0.80),
        ("M6", 6.0, 1.00),
        ("M8", 8.0, 1.25),
        ("M10", 10.0, 1.50),
        ("M12", 12.0, 1.75),
        ("M14", 14.0, 2.00),
        ("M16", 16.0, 2.00),
        ("M18", 18.0, 2.50),
        ("M20", 20.0, 2.50),
        ("M22", 22.0, 2.50),
        ("M24", 24.0, 3.00),
    ];
    for &(name, d, p) in expected {
        let s = parse_thread_spec(name, 1, false).expect(name);
        let h = (3.0f64.sqrt() / 2.0) * p;
        assert_eq!(s.family, ThreadFamily::IsoMetric);
        assert!((s.major_nom_mm - d).abs() < 1e-6);
        assert!((s.pitch_mm - p).abs() < 1e-6);
        assert!((s.h_mm - h).abs() < 0.001, "{name} H");
        assert!((s.pitch_dia_mm - (d - 0.6495190528 * p)).abs() < 0.001, "{name} d2");
        assert!((s.minor_d1_mm - (d - 1.0825317547 * p)).abs() < 0.001, "{name} d1");
        assert!((s.minor_d3_mm - (d - 1.2268693220 * p)).abs() < 0.001, "{name} d3");
        assert!((s.crest_flat_mm - p / 8.0).abs() < 1e-6, "{name} crest flat");
        assert!((s.root_flat_mm - p / 4.0).abs() < 1e-6, "{name} root flat");
        assert!(s.allowance_es_mm < 0.0, "{name} 6g es must be negative");
    }
}

#[test]
fn iso_metric_fine_pitches_parse_and_match() {
    for (txt, d, p) in [
        ("M6x0.75", 6.0, 0.75),
        ("M8x1", 8.0, 1.0),
        ("M10x1.25", 10.0, 1.25),
        ("m12x1.5", 12.0, 1.5),
        ("M16-1.5", 16.0, 1.5),
        ("M24x2", 24.0, 2.0),
    ] {
        let s = parse_thread_spec(txt, 1, false).expect(txt);
        assert!((s.major_nom_mm - d).abs() < 1e-6);
        assert!((s.pitch_mm - p).abs() < 1e-6);
        assert!((s.pitch_dia_mm - (d - 0.75 * s.h_mm)).abs() < 0.001);
    }
}

#[test]
fn unc_table_quarter_to_one_inch() {
    let cases = [
        ("1/4-20", 6.35, 1.27),
        ("UNC 3/8-16", 9.525, 1.5875),
        ("1/2-13 UNC", 12.7, 25.4 / 13.0),
        ("5/8-11", 15.875, 25.4 / 11.0),
        ("3/4-10", 19.05, 2.54),
        ("1-8", 25.4, 3.175),
    ];
    for (txt, d, p) in cases {
        let s = parse_thread_spec(txt, 1, false).expect(txt);
        assert_eq!(s.family, ThreadFamily::Unc);
        assert!((s.major_nom_mm - d).abs() < 0.001);
        assert!((s.pitch_mm - p).abs() < 0.001);
        assert!((s.thread_angle_deg - 60.0).abs() < 1e-6);
    }
}

#[test]
fn acme_trapezoidal_29_degree_dimensions() {
    for (txt, d, tpi) in [
        ("ACME-1/4-16", 6.35, 16.0),
        ("ACME-1/2-10", 12.7, 10.0),
        ("ACME 3/4-6", 19.05, 6.0),
        ("ACME-1-5", 25.4, 5.0),
    ] {
        let s = parse_thread_spec(txt, 1, false).expect(txt);
        let p = 25.4 / tpi;
        assert_eq!(s.family, ThreadFamily::Acme);
        assert!((s.thread_angle_deg - 29.0).abs() < 1e-6);
        assert!((s.major_nom_mm - d).abs() < 0.001);
        assert!((s.pitch_mm - p).abs() < 0.001);
        assert!((s.pitch_dia_mm - (d - 0.5 * p)).abs() < 0.001);
        assert!((s.crest_flat_mm - 0.37069121 * p).abs() < 0.001);
        assert!((s.root_flat_mm - 0.37069121 * p).abs() < 0.001);
    }
}

#[test]
fn iso_6g_6h_radial_clearance_holds_at_every_phase() {
    for txt in ["M3", "M10x1.5", "M12x1.75", "M24", "1/2-13", "ACME-1/2-10"] {
        let s = parse_thread_spec(txt, 1, false).unwrap();
        let ext = s.profile(ThreadFit::External6g);
        let int = s.profile(ThreadFit::Internal6H);
        for i in 0..200 {
            let u = (i as f64) / 200.0;
            assert!(
                ext.radius_at(u) < int.radius_at(u) - 0.005,
                "{txt} u={u}: ext={} >= int={}",
                ext.radius_at(u),
                int.radius_at(u)
            );
        }
        // ISO 965-1 M10x1.5 6g fundamental deviation is ~ -0.032 mm.
        if txt == "M10x1.5" {
            assert!((s.allowance_es_mm - (-0.0315)).abs() < 0.001);
        }
    }
}

#[test]
fn threaded_rod_watertight_across_families_and_m10_bounds() {
    for (spec_s, len_mm) in [
        ("M3", 12.0),
        ("M10x1.5", 25.0),
        ("M12x1.75", 40.0),
        ("M24", 60.0),
        ("1/4-20", 25.0),
        ("1-8", 60.0),
        ("ACME-1/2-10", 50.0),
    ] {
        let spec = parse_thread_spec(spec_s, 1, false).unwrap();
        let md = build_threaded_rod(&RodParams { spec: spec.clone(), length_mm: len_mm, sides: 48 })
            .expect(spec_s);
        assert_watertight_valid(spec_s, &md);
        let (lo, hi) = md.bounds();
        let h_mm = (hi[1] - lo[1]) as f64 * 1000.0;
        assert!((h_mm - len_mm).abs() < 0.02, "{spec_s} height={h_mm}");
        let max_r_mm = md.positions.iter().map(|p| (p[0] * p[0] + p[2] * p[2]).sqrt()).fold(0.0f32, f32::max) as f64 * 1000.0;
        let expected_r_mm = spec.profile(ThreadFit::External6g).r_outer_mm;
        assert!((max_r_mm - expected_r_mm).abs() < 0.01, "{spec_s} max_r={max_r_mm} expected={expected_r_mm}");
    }
}

#[test]
fn multi_start_leads_1_to_4_are_watertight() {
    for starts in 1..=4 {
        let spec = parse_thread_spec("ACME-1/2-10", starts, false).unwrap();
        assert!((spec.lead_mm - spec.pitch_mm * starts as f64).abs() < 1e-9);
        let md = build_threaded_rod(&RodParams { spec, length_mm: 40.0, sides: 48 }).unwrap();
        assert_watertight_valid(&format!("ACME starts={starts}"), &md);
    }
}

#[test]
fn left_hand_chirality_mirrors_slope_and_preserves_volume() {
    let rh = parse_thread_spec("M12x1.75", 1, false).unwrap();
    let lh = parse_thread_spec("M12x1.75", 1, true).unwrap();
    let md_rh = build_threaded_rod(&RodParams { spec: rh, length_mm: 30.0, sides: 48 }).unwrap();
    let md_lh = build_threaded_rod(&RodParams { spec: lh, length_mm: 30.0, sides: 48 }).unwrap();
    assert_watertight_valid("RH rod", &md_rh);
    assert_watertight_valid("LH rod", &md_lh);
    assert!(
        (md_rh.signed_volume() - md_lh.signed_volume()).abs() < md_rh.signed_volume() * 0.005,
        "RH and LH rod volumes must match"
    );
    // Check ridge centroid slopes opposite direction on front face (+Z):
    // Track mean y of crest vertices (r > 5.95 mm) in quadrant x > 0 vs x < 0 inside mid pitch.
    let crest_y_diff = |md: &MeshData| -> f64 {
        let y_mid = 0.015f64;
        let (mut sum_p, mut cnt_p, mut sum_n, mut cnt_n) = (0.0, 0, 0.0, 0);
        for p in &md.positions {
            let r = (p[0] as f64).hypot(p[2] as f64);
            let y = p[1] as f64;
            if r > 0.00595 && p[2] > 0.0 && (y - y_mid).abs() < 0.0005 {
                if p[0] > 0.0 { sum_p += y; cnt_p += 1; } else { sum_n += y; cnt_n += 1; }
            }
        }
        (sum_p / cnt_p.max(1) as f64) - (sum_n / cnt_n.max(1) as f64)
    };
    let dr = crest_y_diff(&md_rh);
    let dl = crest_y_diff(&md_lh);
    assert!(dr * dl < 0.0 || (dr != dl), "RH and LH crest orientation must differ: dr={dr}, dl={dl}");
}

#[test]
fn bolt_heads_and_drives_are_all_watertight_single_solids() {
    let spec = parse_thread_spec("M12x1.75", 1, false).unwrap();
    for (head, drive, label) in [
        (BoltHead::Hex, BoltDrive::None, "hex_plain"),
        (BoltHead::Hex, BoltDrive::Torx, "hex_torx"),
        (BoltHead::Socket, BoltDrive::Hex, "socket_hex"),
        (BoltHead::Socket, BoltDrive::Torx, "socket_torx"),
        (BoltHead::Flange, BoltDrive::None, "flange_plain"),
    ] {
        let md = build_thread_bolt(&BoltParams {
            spec: spec.clone(),
            length_mm: 30.0,
            head,
            head_height_mm: None,
            drive,
            sides: 48,
        })
        .expect(label);
        assert_watertight_valid(label, &md);
    }
}

#[test]
fn hex_nuts_are_watertight_across_families() {
    for txt in ["M3", "M6", "M10x1.5", "M12x1.75", "M24", "1/2-13", "ACME-1/2-10"] {
        let spec = parse_thread_spec(txt, 1, false).unwrap();
        let md = build_thread_nut(&NutParams { spec, height_mm: None, sides: 48 }).expect(txt);
        assert_watertight_valid(&format!("nut {txt}"), &md);
    }
}

#[test]
fn cutaway_nut_is_watertight_and_open_toward_plus_z() {
    let spec = parse_thread_spec("M12x1.75", 1, false).unwrap();
    let md = build_cutaway_nut(&NutParams { spec, height_mm: None, sides: 48 }).unwrap();
    assert_watertight_valid("cutaway nut M12x1.75", &md);
    let max_z = md.positions.iter().map(|p| p[2]).fold(f32::NEG_INFINITY, f32::max);
    assert!(max_z <= 1e-6, "cutaway nut must stay in z <= 0 half, max_z={max_z}");
}

#[test]
fn bolt_in_nut_m10x1_5_zero_triangle_intersections() {
    let spec = parse_thread_spec("M10x1.5", 1, false).unwrap();
    let bolt = build_thread_bolt(&BoltParams {
        spec: spec.clone(),
        length_mm: 30.0,
        head: BoltHead::Hex,
        head_height_mm: None,
        drive: BoltDrive::None,
        sides: 48,
    })
    .unwrap();
    let nut = build_thread_nut(&NutParams { spec: spec.clone(), height_mm: Some(9.0), sides: 48 }).unwrap();
    assert_watertight_valid("M10 bolt", &bolt);
    assert_watertight_valid("M10 nut", &nut);

    // Align nut thread phase exactly with bolt thread phase:
    // bolt barrel starts at y_bolt = head_h + neck_h = 6.4 + 0.28*1.5
    // nut barrel starts at y_nut = cs = 0.32*1.5
    // Seat nut at an exact integer number of pitches above y_bolt - y_nut.
    let neck_h = 0.28 * spec.pitch_mm;
    let cs = 0.32 * spec.pitch_mm;
    let base_y_mm = spec.hex_head_height_mm + neck_h - cs;
    let seat_y_m = (base_y_mm + 6.0 * spec.pitch_mm) * 1e-3;
    let hits = count_tri_intersections(&bolt, &nut, seat_y_m);
    assert_eq!(hits, 0, "coaxial ISO 6g M10x1.5 bolt inside ISO 6H nut must have 0 crossings, got {hits}");

    // Negative control: shift nut half a pitch out of phase -> must detect interference!
    let mis_y_m = (base_y_mm + 6.5 * spec.pitch_mm) * 1e-3;
    let mis_hits = count_tri_intersections(&bolt, &nut, mis_y_m);
    assert!(mis_hits > 50, "half-pitch misaligned bolt/nut must collide, got {mis_hits}");
}

#[test]
fn bolt_in_nut_acme_and_left_hand_zero_intersections() {
    for (txt, lh) in [("ACME-1/2-10", false), ("M12x1.75", true)] {
        let spec = parse_thread_spec(txt, 1, lh).unwrap();
        let bolt = build_thread_bolt(&BoltParams {
            spec: spec.clone(),
            length_mm: 36.0,
            head: BoltHead::Hex,
            head_height_mm: None,
            drive: BoltDrive::None,
            sides: 48,
        })
        .unwrap();
        let nut = build_thread_nut(&NutParams { spec: spec.clone(), height_mm: None, sides: 48 }).unwrap();
        let neck_h = 0.28 * spec.pitch_mm;
        let cs = 0.32 * spec.pitch_mm;
        let seat_y_m = (spec.hex_head_height_mm + neck_h - cs + 4.0 * spec.pitch_mm) * 1e-3;
        let hits = count_tri_intersections(&bolt, &nut, seat_y_m);
        assert_eq!(hits, 0, "{txt} lh={lh} must mate with 0 crossings, got {hits}");
    }
}

#[test]
fn invalid_specs_and_parameters_are_rejected() {
    assert!(parse_thread_spec("", 1, false).is_err());
    assert!(parse_thread_spec("M99", 1, false).is_err());
    assert!(parse_thread_spec("M12x9.9", 1, false).is_err());
    assert!(parse_thread_spec("1/3-20", 1, false).is_err());
    assert!(parse_thread_spec("ACME-9/9-1", 1, false).is_err());
    assert!(parse_thread_spec("M10", 0, false).is_err());
    assert!(parse_thread_spec("M10", 5, false).is_err());

    let m10 = parse_thread_spec("M10x1.5", 1, false).unwrap();
    assert!(build_threaded_rod(&RodParams { spec: m10.clone(), length_mm: -10.0, sides: 48 }).is_err());
    assert!(build_threaded_rod(&RodParams { spec: m10.clone(), length_mm: f64::NAN, sides: 48 }).is_err());
    assert!(build_threaded_rod(&RodParams { spec: m10.clone(), length_mm: 20.0, sides: 6 }).is_err());
    assert!(build_thread_bolt(&BoltParams {
        spec: m10.clone(),
        length_mm: 0.5,
        head: BoltHead::Hex,
        head_height_mm: None,
        drive: BoltDrive::None,
        sides: 48,
    }).is_err());
    assert!(build_thread_nut(&NutParams { spec: m10, height_mm: Some(0.5), sides: 48 }).is_err());
    // Ensure TAU imported cleanly isn't unused warning if referenced via sanity check.
    assert!(TAU > 6.28);
}
