use reze_scene::SceneStore;
use serde_json::{json, Value};

const MM: f64 = 0.001;
const MICRON: f64 = 1e-6;
const GAP_TOLERANCE_MM: f64 = 1e-8;

fn apply(scene: &mut SceneStore, request: Value) -> Option<Value> {
    let operation = serde_json::from_value(request.clone()).expect("valid fixture request");
    let reply = scene.apply(operation);
    assert!(reply.ok, "{request}: {:?}", reply.message);
    reply.data
}

fn create_box(scene: &mut SceneStore, side_m: f64) {
    let _ = apply(
        scene,
        json!({"op":"create_mesh", "id":"cube", "closed":true,
               "recipe":{"op":"box", "w":side_m, "h":side_m, "d":side_m}}),
    );
}

fn create_node(scene: &mut SceneStore, id: &str, mesh: &str, x_m: f64, scale: [f64; 3]) {
    let _ = apply(
        scene,
        json!({"op":"create_node", "id":id, "mesh_id":mesh,
               "translation":[x_m, 0.0, 0.0], "scale":scale}),
    );
}

fn assert_pair(scene: &mut SceneStore, expected_hit: bool, expected_gap_mm: f64, collapsed: u64) {
    let replies = [("a", "b"), ("b", "a")].map(|(a, b)| {
        let data = apply(scene, json!({"op":"query_clearance", "a":a, "b":b}))
            .expect("QueryClearance result");
        (a, b, data)
    });
    assert!(
        replies.iter().all(|(_, _, data)| {
            data["interpenetrating"].as_bool() == Some(expected_hit)
                && data["gap_mm"]
                    .as_f64()
                    .is_some_and(|gap| (gap - expected_gap_mm).abs() <= GAP_TOLERANCE_MM)
                && data["collapsed_triangles"].as_u64().unwrap_or(0) == collapsed
        }),
        "expected interpenetrating={expected_hit}, gap={expected_gap_mm} mm, \
         collapsed_triangles={collapsed}. Actual replies {replies:#?}"
    );
}

fn aligned_cubes(side_m: f64, signed_separation_m: f64, mirrored: bool) -> SceneStore {
    let mut scene = SceneStore::new();
    create_box(&mut scene, 1.0);
    // The unit box has exact f32 coordinates at ±0.5. Scaling the nodes makes the
    // nominal touch an exact shared face in the f64 world coordinates.
    let x_scale = if mirrored { -side_m } else { side_m };
    let scale = [x_scale, side_m, side_m];
    create_node(&mut scene, "a", "cube", 0.0, scale);
    create_node(&mut scene, "b", "cube", side_m + signed_separation_m, scale);
    scene
}

#[test]
fn aligned_boxes_overlap_by_five_microns() {
    // Their X intervals overlap by 5 µm and the Y and Z intervals both overlap
    // by 20 mm, so the intersection has positive volume.
    let mut scene = aligned_cubes(20.0 * MM, -5.0 * MICRON, false);
    assert_pair(&mut scene, true, 0.0, 0);
}

#[test]
fn aligned_boxes_touch_or_are_five_microns_apart() {
    // Their Y and Z intervals coincide. X determines both contact and distance.
    let mut touch = aligned_cubes(20.0 * MM, 0.0, false);
    assert_pair(&mut touch, false, 0.0, 0);
    let mut separated = aligned_cubes(20.0 * MM, 5.0 * MICRON, false);
    assert_pair(&mut separated, false, 0.005, 0);
}

#[test]
fn mirrored_aligned_boxes_overlap_by_ten_millimeters() {
    // Reflecting a centered cube preserves its world intervals. The intersection
    // is a 10 mm by 20 mm by 20 mm box regardless of the resulting winding.
    let mut scene = aligned_cubes(20.0 * MM, -10.0 * MM, true);
    assert_pair(&mut scene, true, 0.0, 0);
}

#[test]
fn mirrored_aligned_boxes_touch_or_are_ten_millimeters_apart() {
    let mut touch = aligned_cubes(20.0 * MM, 0.0, true);
    assert_pair(&mut touch, false, 0.0, 0);
    let mut separated = aligned_cubes(20.0 * MM, 10.0 * MM, true);
    assert_pair(&mut separated, false, 10.0, 0);
}

#[test]
fn valid_four_micron_boxes_report_the_five_micron_gap() {
    // Each triangle's cross product has nonzero magnitude (4 µm)^2. The cube
    // centers are 9 µm apart along X, so the face separation is 5 µm.
    let mut scene = aligned_cubes(4.0 * MICRON, 5.0 * MICRON, false);
    assert_pair(&mut scene, false, 0.005, 0);
}

fn two_meter_boxes_with_optional_point(world_point: Option<[f32; 3]>) -> SceneStore {
    let mut scene = SceneStore::new();
    create_box(&mut scene, 2.0);
    let a_mesh = if let Some([x, y, z]) = world_point {
        let mut mesh = (*scene.state.meshes["cube"].data).clone();
        let vertex = u32::try_from(mesh.positions.len()).unwrap();
        // Put this disconnected local vertex at the requested world point after
        // translating A by 3 m. It has no area and shares no cube vertex.
        mesh.positions.push([x - 3.0, y, z]);
        mesh.normals.push([1.0, 0.0, 0.0]);
        mesh.uvs.push([0.0, 0.0]);
        mesh.indices.push([vertex; 3]);
        mesh.mat_slots.push(0);
        let _ = apply(
            &mut scene,
            json!({"op":"create_mesh", "id":"cube_with_point", "closed":true,
                   "recipe":{"op":"raw_mesh", "mesh":mesh}}),
        );
        "cube_with_point"
    } else {
        "cube"
    };
    create_node(&mut scene, "a", a_mesh, 3.0, [1.0; 3]);
    create_node(&mut scene, "b", "cube", 0.0, [1.0; 3]);
    scene
}

#[test]
fn two_meter_control_boxes_are_one_meter_apart() {
    // A's solid X interval is [2, 4] m and B's is [-1, 1] m.
    let mut scene = two_meter_boxes_with_optional_point(None);
    assert_pair(&mut scene, false, 1_000.0, 0);
}

#[test]
fn disconnected_collapsed_triangle_inside_b_does_not_prove_containment() {
    // The point is inside B, but A's closed solid is still exactly 1 m from B.
    let mut scene = two_meter_boxes_with_optional_point(Some([0.0, 0.0, 0.0]));
    assert_pair(&mut scene, false, 1_000.0, 1);
}

#[test]
fn disconnected_collapsed_triangle_on_b_does_not_prove_contact() {
    // The point is in the interior of B's +X face and away from its triangle
    // seam. It cannot change the 1 m separation between the closed solids.
    let mut scene = two_meter_boxes_with_optional_point(Some([1.0, 0.25, 0.125]));
    assert_pair(&mut scene, false, 1_000.0, 1);
}
