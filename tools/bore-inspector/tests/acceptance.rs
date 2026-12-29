mod support;

use glam::{Quat, Vec3};
use serde_json::Value;
use std::process::{Command, Output};
use support::{
    box_mesh, disk_mesh, sleeve_mesh, translation_m, webbed_sleeve_mesh, GlbBuilder, TempGlb,
};

const TOLERANCE_MM: f32 = 0.05;

fn glb_with_mesh(mesh: support::Mesh) -> TempGlb {
    let mut fixture = GlbBuilder::default();
    let mesh = fixture.add_mesh(mesh);
    let node = fixture.add_mesh_node(mesh, Vec3::ZERO);
    fixture.add_root(node);
    TempGlb::new(&fixture.finish())
}

fn inspect(file: &TempGlb, extra_args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_bore-inspector"))
        .arg(file.path())
        .arg("--json")
        .args(extra_args)
        .output()
        .expect("run bore-inspector CLI")
}

fn report(output: &Output) -> Value {
    assert!(
        output.status.success() || output.status.code() == Some(1),
        "unexpected exit {}\nstderr: {}\nstdout: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "invalid JSON report ({error})\nstderr: {}\nstdout: {}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn only_bore(report: &Value) -> Value {
    let bores = report["bores"]
        .as_array()
        .expect("report has a top-level bores array");
    assert_eq!(bores.len(), 1, "expected one bore, got {bores:#?}");
    bores[0].clone()
}

fn only_bore_from_output(output: &Output) -> Value {
    let document = report(output);
    only_bore(&document)
}

fn assert_kind(bore: &Value, expected: &str) {
    assert_eq!(bore["kind"].as_str(), Some(expected), "bore {bore:#?}");
}

fn number(value: &Value) -> f32 {
    value.as_f64().expect("numeric JSON field") as f32
}

fn assert_close(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() <= TOLERANCE_MM,
        "expected {expected:.4} mm, got {actual:.4} mm"
    );
}

fn vector(value: &Value) -> Vec3 {
    let components = value.as_array().expect("3D JSON vector");
    assert_eq!(components.len(), 3);
    Vec3::new(
        number(&components[0]),
        number(&components[1]),
        number(&components[2]),
    )
}

fn assert_axis(bore: &Value, expected: Vec3) {
    let axis = vector(&bore["axis"]).normalize();
    assert!(
        axis.dot(expected.normalize()).abs() >= 0.999,
        "axis {axis:?} does not align with {expected:?}"
    );
}

fn assert_endpoint_pair(bore: &Value, first: Vec3, second: Vec3) {
    let start = vector(&bore["start_mm"]);
    let end = vector(&bore["end_mm"]);
    let direct = start.distance(first) <= TOLERANCE_MM && end.distance(second) <= TOLERANCE_MM;
    let reversed = start.distance(second) <= TOLERANCE_MM && end.distance(first) <= TOLERANCE_MM;
    assert!(
        direct || reversed,
        "expected endpoints {first:?} and {second:?}, got {start:?} and {end:?}"
    );
}

fn assert_section_diameter(bore: &Value, expected: f32) {
    let sections = bore["sections"].as_array().expect("bore sections array");
    assert!(
        sections.iter().any(|section| {
            section["diameter_mm"]
                .as_f64()
                .map(|diameter| (diameter as f32 - expected).abs() <= TOLERANCE_MM)
                .unwrap_or(false)
        }),
        "section diameter {expected} mm missing from {sections:#?}"
    );
}

fn assert_first_obstruction_thickness(bore: &Value, expected: f32) {
    let obstructions = bore["obstructions"]
        .as_array()
        .expect("bore obstructions array");
    assert!(!obstructions.is_empty(), "expected a bore obstruction");
    assert_close(number(&obstructions[0]["thickness_mm"]), expected);
}

#[test]
fn outward_wound_open_sleeve_is_a_clear_through_bore() {
    let file = glb_with_mesh(sleeve_mesh(15.0, 30.0, &[(0.0, 9.0), (30.0, 9.0)]));
    let output = inspect(&file, &[]);
    assert_eq!(output.status.code(), Some(0));
    let bore = only_bore_from_output(&output);
    assert_kind(&bore, "through");
    assert_close(number(&bore["diameter_mm"]), 18.0);
    assert_close(number(&bore["length_mm"]), 30.0);
    assert_axis(&bore, Vec3::Z);
    assert_endpoint_pair(&bore, Vec3::ZERO, Vec3::new(0.0, 0.0, 30.0));

    let required = inspect(&file, &["--require-through", "18"]);
    assert_eq!(required.status.code(), Some(0));
    let report = report(&required);
    assert_kind(&only_bore(&report), "through");
}

#[test]
fn closed_floor_is_reported_as_a_blind_bore() {
    let file = glb_with_mesh(sleeve_mesh(15.0, 30.0, &[(0.0, 9.0), (18.0, 9.0)]));
    let output = inspect(&file, &[]);
    assert_eq!(output.status.code(), Some(0));
    let bore = only_bore_from_output(&output);
    assert_kind(&bore, "blind");
    assert_close(number(&bore["diameter_mm"]), 18.0);
    assert_close(number(&bore["length_mm"]), 18.0);
    assert_axis(&bore, Vec3::Z);
    assert_close(vector(&bore["start_mm"]).distance(Vec3::ZERO), 0.0);
    assert_close(
        vector(&bore["end_mm"]).distance(Vec3::new(0.0, 0.0, 18.0)),
        0.0,
    );
}

#[test]
fn separate_three_mm_cap_in_eighteen_mm_bore_is_obstructed() {
    let mut fixture = GlbBuilder::default();
    let sleeve = fixture.add_mesh(sleeve_mesh(15.0, 30.0, &[(0.0, 9.0), (30.0, 9.0)]));
    let cap = fixture.add_mesh(disk_mesh(9.0, 14.0, 17.0));
    let sleeve_node = fixture.add_mesh_node(sleeve, Vec3::ZERO);
    let cap_node = fixture.add_mesh_node(cap, Vec3::ZERO);
    fixture.add_root(sleeve_node);
    fixture.add_root(cap_node);
    let file = TempGlb::new(&fixture.finish());

    let output = inspect(&file, &[]);
    assert_eq!(output.status.code(), Some(0));
    let bore = only_bore_from_output(&output);
    assert_kind(&bore, "obstructed");
    assert_close(number(&bore["diameter_mm"]), 18.0);
    assert_first_obstruction_thickness(&bore, 3.0);

    let required = inspect(&file, &["--require-through", "18"]);
    assert_eq!(required.status.code(), Some(1));
}

#[test]
fn three_mm_cap_in_same_mesh_is_obstructed() {
    let mut sleeve = sleeve_mesh(15.0, 30.0, &[(0.0, 9.0), (30.0, 9.0)]);
    sleeve.append(&disk_mesh(9.0, 14.0, 17.0));
    let file = glb_with_mesh(sleeve);
    let output = inspect(&file, &[]);
    assert_eq!(output.status.code(), Some(0));
    let bore = only_bore_from_output(&output);
    assert_kind(&bore, "obstructed");
    assert_first_obstruction_thickness(&bore, 3.0);
}

#[test]
fn integral_three_mm_web_is_obstructed() {
    let file = glb_with_mesh(webbed_sleeve_mesh(15.0, 9.0, 30.0));
    let output = inspect(&file, &[]);
    assert_eq!(output.status.code(), Some(0));
    let bore = only_bore_from_output(&output);
    assert_kind(&bore, "obstructed");
    assert_first_obstruction_thickness(&bore, 3.0);
}

#[test]
fn stepped_bore_reports_its_minimum_diameter_and_sections() {
    let file = glb_with_mesh(sleeve_mesh(
        15.0,
        30.0,
        &[(0.0, 9.0), (15.0, 9.0), (15.0, 6.0), (30.0, 6.0)],
    ));
    let output = inspect(&file, &[]);
    assert_eq!(output.status.code(), Some(0));
    let bore = only_bore_from_output(&output);
    assert_kind(&bore, "through");
    assert_close(number(&bore["diameter_mm"]), 12.0);
    assert_close(number(&bore["length_mm"]), 30.0);
    assert_section_diameter(&bore, 18.0);
    assert_section_diameter(&bore, 12.0);
}

#[test]
fn beveled_mouths_keep_axial_length_and_minimum_bore_diameter() {
    let file = glb_with_mesh(sleeve_mesh(
        15.0,
        30.0,
        &[(0.0, 9.0), (2.0, 8.0), (28.0, 8.0), (30.0, 9.0)],
    ));
    let output = inspect(&file, &[]);
    assert_eq!(output.status.code(), Some(0));
    let bore = only_bore_from_output(&output);
    assert_kind(&bore, "through");
    assert_close(number(&bore["diameter_mm"]), 16.0);
    assert_close(number(&bore["length_mm"]), 30.0);
    assert_endpoint_pair(&bore, Vec3::ZERO, Vec3::new(0.0, 0.0, 30.0));
    assert_section_diameter(&bore, 16.0);
}

#[test]
fn hierarchy_transform_is_applied_to_bore_axis_and_endpoints() {
    let mut fixture = GlbBuilder::default();
    let mesh = fixture.add_mesh(sleeve_mesh(15.0, 30.0, &[(0.0, 9.0), (30.0, 9.0)]));
    let rotation = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
    let mesh_node = fixture.add_node(serde_json::json!({
        "mesh": mesh,
        "translation": translation_m(Vec3::new(3.0, 2.0, 4.0)),
        "rotation": rotation.to_array()
    }));
    let parent = fixture.add_node(serde_json::json!({
        "translation": translation_m(Vec3::new(100.0, 20.0, -40.0)),
        "children": [mesh_node]
    }));
    fixture.add_root(parent);
    let file = TempGlb::new(&fixture.finish());

    let output = inspect(&file, &[]);
    assert_eq!(output.status.code(), Some(0));
    let bore = only_bore_from_output(&output);
    assert_kind(&bore, "through");
    assert_close(number(&bore["diameter_mm"]), 18.0);
    assert_close(number(&bore["length_mm"]), 30.0);
    assert_axis(&bore, Vec3::X);
    assert_endpoint_pair(
        &bore,
        Vec3::new(103.0, 22.0, -36.0),
        Vec3::new(133.0, 22.0, -36.0),
    );
}

#[test]
fn unrelated_nearby_solid_does_not_obstruct_the_bore() {
    let mut fixture = GlbBuilder::default();
    let sleeve = fixture.add_mesh(sleeve_mesh(15.0, 30.0, &[(0.0, 9.0), (30.0, 9.0)]));
    let nearby = fixture.add_mesh(box_mesh(
        Vec3::new(16.5, 0.0, 15.0),
        Vec3::new(0.8, 1.5, 2.0),
    ));
    let sleeve_node = fixture.add_mesh_node(sleeve, Vec3::ZERO);
    let nearby_node = fixture.add_mesh_node(nearby, Vec3::ZERO);
    fixture.add_root(sleeve_node);
    fixture.add_root(nearby_node);
    let file = TempGlb::new(&fixture.finish());

    let output = inspect(&file, &[]);
    assert_eq!(output.status.code(), Some(0));
    let bore = only_bore_from_output(&output);
    assert_kind(&bore, "through");
}

#[test]
fn off_axis_small_fin_is_reported_as_an_obstruction() {
    let mut fixture = GlbBuilder::default();
    let sleeve = fixture.add_mesh(sleeve_mesh(15.0, 30.0, &[(0.0, 9.0), (30.0, 9.0)]));
    let fin = fixture.add_mesh(box_mesh(
        Vec3::new(6.5, 0.0, 16.0),
        Vec3::new(0.25, 3.0, 1.0),
    ));
    let sleeve_node = fixture.add_mesh_node(sleeve, Vec3::ZERO);
    let fin_node = fixture.add_mesh_node(fin, Vec3::ZERO);
    fixture.add_root(sleeve_node);
    fixture.add_root(fin_node);
    let file = TempGlb::new(&fixture.finish());

    let output = inspect(&file, &[]);
    assert_eq!(output.status.code(), Some(0));
    let bore = only_bore_from_output(&output);
    assert_kind(&bore, "obstructed");
    assert_first_obstruction_thickness(&bore, 2.0);
}

#[test]
fn solid_cylinder_has_no_detected_bores() {
    let file = glb_with_mesh(disk_mesh(15.0, 0.0, 30.0));
    let output = inspect(&file, &[]);
    assert_eq!(output.status.code(), Some(0));
    let report = report(&output);
    assert!(
        report["bores"].as_array().is_some_and(Vec::is_empty),
        "solid cylinder should have no bores: {report:#?}"
    );

    let required = inspect(&file, &["--require-through", "18"]);
    assert_eq!(required.status.code(), Some(1));
}

#[test]
fn two_node_sleeve_assembly_reports_blind_depth_and_floor_thickness() {
    let mut fixture = GlbBuilder::default();
    let front_tube = fixture.add_mesh(sleeve_mesh(15.0, 18.0, &[(0.0, 9.0), (18.0, 9.0)]));
    let rear_blind_tube = fixture.add_mesh(sleeve_mesh(15.0, 24.0, &[(0.0, 9.0), (21.0, 9.0)]));
    let front_node = fixture.add_mesh_node(front_tube, Vec3::ZERO);
    let rear_node = fixture.add_mesh_node(rear_blind_tube, Vec3::new(0.0, 0.0, 18.0));
    fixture.add_root(front_node);
    fixture.add_root(rear_node);
    let file = TempGlb::new(&fixture.finish());

    let output = inspect(&file, &[]);
    assert_eq!(output.status.code(), Some(0));
    let report = report(&output);
    let bore = only_bore(&report);
    assert_kind(&bore, "blind");
    assert_close(number(&bore["diameter_mm"]), 18.0);
    assert_close(number(&bore["length_mm"]), 39.0);
    assert_first_obstruction_thickness(&bore, 3.0);
}

// A separate plug reaches the exit of the hole, but the original wall
// continues behind it. Report the actual plug rather than a machined floor.
#[test]
fn flush_plug_and_other_matching_passage_do_not_give_a_false_pass() {
    let mut scene = GlbBuilder::default();
    let sleeve = scene.add_mesh(sleeve_mesh(15., 42., &[(0., 9.), (42., 9.)]));
    let cap = scene.add_mesh(disk_mesh(9., 39., 42.));
    for (mesh, x) in [(sleeve, 0.), (cap, 0.), (sleeve, 40.)] {
        let id = scene.add_mesh_node(mesh, Vec3::new(x, 0., 0.));
        scene.add_root(id);
    }
    let file = TempGlb::new(&scene.finish());
    let out = inspect(&file, &["--require-through", "18", "--count", "2"]);
    assert_eq!(out.status.code(), Some(1));
    let r = report(&out);
    assert_eq!(r["requirement"]["matched"], 2);
    assert_kind(&r["bores"][0], "obstructed");
    assert_first_obstruction_thickness(&r["bores"][0], 3.);
    assert_eq!(
        inspect(
            &file,
            &[
                "--require-through",
                "18",
                "--at",
                "40,0,10",
                "--count",
                "1",
                "--length",
                "42"
            ]
        )
        .status
        .code(),
        Some(0)
    );
    for args in [
        &["--require-through", "18", "--at", "10,0,1"][..],
        &["--require-through", "18", "--at", "40,0,10", "--count", "3"],
        &[
            "--require-through",
            "18",
            "--at",
            "40,0,10",
            "--length",
            "20",
        ],
    ] {
        assert_eq!(inspect(&file, args).status.code(), Some(1));
    }
}

#[test]
fn unrelated_coaxial_plates_off_the_ends_do_not_extend_or_block() {
    let mut m = sleeve_mesh(15., 30., &[(0., 9.), (30., 9.)]);
    m.append(&disk_mesh(22., -3., -0.02));
    m.append(&disk_mesh(22., 30.02, 34.));
    let b = only_bore_from_output(&inspect(&glb_with_mesh(m), &[]));
    assert_kind(&b, "through");
    assert_close(number(&b["length_mm"]), 30.);
}

#[test]
fn partial_blockage_within_a_chamfer_is_detected() {
    let mut m = sleeve_mesh(14., 30., &[(0., 9.), (4., 5.), (30., 5.)]);
    // Radius 7.5 at z=1 lies inside the flared mouth, outside the straight bore.
    m.append(&box_mesh(Vec3::new(7.5, 0., 1.), Vec3::new(0.1, 0.1, 0.2)));
    let b = only_bore_from_output(&inspect(&glb_with_mesh(m), &[]));
    assert_kind(&b, "obstructed");
    assert_first_obstruction_thickness(&b, 0.4);
    assert_close(number(&b["obstructions"][0]["axis_clearance_mm"]), 7.4);
}

#[test]
fn depth_is_on_axis_between_oblique_rims() {
    for (depth, kind) in [(20., "through"), (16., "blind")] {
        let mut m = sleeve_mesh(12., 20., &[(0., 4.), (depth, 4.)]);
        m.shear_rims();
        // The puck lies in the axial bounding box of the tilted mouth,
        // yet has positive separation from the mouth at every point.
        m.append(&disk_mesh(0.7, -2., -1.8));
        let b = only_bore_from_output(&inspect(&glb_with_mesh(m), &[]));
        assert_kind(&b, kind);
        assert_close(number(&b["length_mm"]), depth);
        assert_endpoint_pair(&b, Vec3::ZERO, depth * Vec3::Z);
        if kind == "blind" {
            assert_first_obstruction_thickness(&b, 4.)
        }
    }
}

#[test]
fn submillimeter_web_at_arbitrary_station_cannot_fall_between_samples() {
    let mut m = sleeve_mesh(15., 33., &[(0., 9.), (33., 9.)]);
    m.append(&disk_mesh(9.1, 3.137, 3.152));
    let b = only_bore_from_output(&inspect(&glb_with_mesh(m), &[]));
    assert_kind(&b, "obstructed");
    assert!((number(&b["obstructions"][0]["thickness_mm"]) - 0.015).abs() < 1e-4);
}

#[test]
fn malformed_file_or_bad_arguments_exit_two_and_emit_json() {
    let file = TempGlb::new(b"not a glb");
    for args in [
        &[][..],
        &["--require-through", "NaN"],
        &["--count", "2"],
        &["--require-through", "0"],
        &["--unknown"],
    ] {
        let out = inspect(&file, args);
        assert_eq!(out.status.code(), Some(2));
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["ok"], false);
        assert!(v["error"].is_string());
    }
}

#[test]
fn pointed_floor_keeps_the_land_depth_and_detects_a_stop_inside_the_cone() {
    let mut m = sleeve_mesh(12., 20., &[(0., 6.), (2., 4.), (14., 4.), (16., 0.)]);
    let b = only_bore_from_output(&inspect(&glb_with_mesh(m.clone()), &[]));
    assert_kind(&b, "blind");
    assert_close(number(&b["diameter_mm"]), 8.);
    assert_close(number(&b["length_mm"]), 16.);
    assert_first_obstruction_thickness(&b, 4.);
    assert_eq!(b["sections"].as_array().unwrap().len(), 3);
    assert_close(number(&b["sections"][1]["from_mm"]), 2.);
    assert_close(number(&b["sections"][1]["to_mm"]), 14.);
    assert_close(number(&b["sections"][2]["end_diameter_mm"]), 0.);

    // In the tapered portion the local radius falls from 4 to 0.
    m.append(&box_mesh(Vec3::new(1., 0., 15.), Vec3::splat(0.1)));
    let b = only_bore_from_output(&inspect(&glb_with_mesh(m), &[]));
    assert_kind(&b, "obstructed");
    assert_first_obstruction_thickness(&b, 0.2);
    assert_close(number(&b["obstructions"][0]["axis_clearance_mm"]), 0.9);
    assert_eq!(b["obstructions"][1]["floor"], true);
}

#[test]
fn tapered_exits_and_waists_restrict_the_nominal_diameter() {
    for profile in [
        &[(0., 9.), (10., 9.), (13., 6.)][..],
        &[(0., 6.), (3., 9.), (13., 9.)],
        &[(0., 9.), (10., 9.), (13., 6.), (16., 9.), (26., 9.)],
    ] {
        let length = profile.last().unwrap().0;
        let file = glb_with_mesh(sleeve_mesh(15., length, profile));
        let out = inspect(&file, &["--require-through", "18"]);
        assert_eq!(out.status.code(), Some(1));
        let b = only_bore_from_output(&out);
        assert_kind(&b, "through");
        assert_close(number(&b["length_mm"]), length);
        assert_close(number(&b["diameter_mm"]), 12.);
        assert_close(
            number(&b["inscribed_diameter_mm"]),
            12. * (std::f32::consts::PI / 64.).cos(),
        );
        assert_eq!(
            inspect(&file, &["--require-through", "12"]).status.code(),
            Some(0)
        );
    }
}

#[test]
fn overlapping_bevels_form_one_relief_but_a_fin_inside_it_still_blocks() {
    for pinned in [false, true] {
        let mut scene = GlbBuilder::default();
        let a = scene.add_mesh(sleeve_mesh(15., 20., &[(0., 9.), (18., 9.), (20., 11.)]));
        let b = scene.add_mesh(sleeve_mesh(14., 20., &[(0., 11.), (2., 9.), (20., 9.)]));
        for (mesh, z) in [(a, 0.), (b, 18.)] {
            let node = scene.add_mesh_node(mesh, Vec3::Z * z);
            scene.add_root(node);
        }
        if pinned {
            // Entirely outside the straight 9 mm radius, inside both flares.
            let stop = scene.add_mesh(box_mesh(Vec3::new(9.6, 0., 19.), Vec3::splat(0.1)));
            let node = scene.add_mesh_node(stop, Vec3::ZERO);
            scene.add_root(node);
        }
        let file = TempGlb::new(&scene.finish());
        let out = inspect(&file, &["--require-through", "18", "--count", "1"]);
        let b = only_bore_from_output(&out);
        assert_eq!(out.status.code(), Some(i32::from(pinned)));
        assert_close(number(&b["length_mm"]), 38.);
        assert_eq!(b["sections"].as_array().unwrap().len(), 4);
        assert_close(number(&b["sections"][1]["end_diameter_mm"]), 20.);
        assert_close(number(&b["sections"][2]["from_mm"]), 19.);
        if pinned {
            assert_kind(&b, "obstructed");
            assert_eq!(b["obstructions"].as_array().unwrap().len(), 1);
            assert_first_obstruction_thickness(&b, 0.2);
            assert_close(number(&b["obstructions"][0]["axis_clearance_mm"]), 9.5);
        } else {
            assert_kind(&b, "through");
        }
    }
}
