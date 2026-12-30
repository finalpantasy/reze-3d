use crate::{parse_rot, parse_vec3_len, MeshEntry, SceneStore};
use glam::{DMat3, DMat4, DQuat, DVec3};
use reze_geom::eval_geom_op;
use reze_ops::{Axis, GeomOp, OriginMode};
use reze_protocol::RotationInput;
use reze_types::units::{normalize_f64, normalize_quat};
use reze_types::{
    ClipInterpolation, ClipKeyframe, ClipPath, ClipTrack, MeshId, NodeDef, PartId, RezeError,
    RezeResult, ScalarInput,
};
use serde_json::json;
use std::f64::consts::{FRAC_PI_2, TAU};
use std::sync::Arc;

const CLEARANCE_M: f64 = 0.00065; // 0.65 mm nominal (> 0.5 mm guarantee)

#[inline]
fn bore_circumradius(inner_r: f64, segs: usize) -> f64 {
    let cos_half = (std::f64::consts::PI / (segs.max(6) as f64)).cos();
    (inner_r + CLEARANCE_M) / cos_half + 0.0001
}

fn validate_prefix_and_mats(
    store: &SceneStore,
    id_prefix: &str,
    parent: Option<&str>,
    mats: &[Option<&str>],
) -> RezeResult<()> {
    if id_prefix.trim().is_empty() {
        return Err(RezeError::invalid("macro id_prefix cannot be empty"));
    }
    if let Some(p) = parent {
        if !store.state.nodes.contains_key(p) {
            return Err(RezeError::not_found(format!("parent node '{p}' not found")));
        }
    }
    for m in mats.iter().flatten() {
        if !store.state.materials.contains_key(*m) {
            return Err(RezeError::not_found(format!("material '{m}' not found")));
        }
    }
    Ok(())
}

fn register_mesh(
    store: &mut SceneStore,
    mesh_id: String,
    recipe: GeomOp,
    material_id: Option<String>,
    changed_meshes: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> RezeResult<()> {
    let (data, mut w) = eval_geom_op(&recipe, true)?;
    warnings.append(&mut w);
    let handle = store.state.mesh_ids.insert_with(mesh_id.clone(), MeshId)?;
    store.state.meshes.insert(
        mesh_id.clone(),
        MeshEntry {
            id: mesh_id.clone(),
            handle,
            closed: true,
            material_id,
            recipe: recipe.into(),
            data: Arc::new(data),
        },
    );
    store.state.dirty_meshes.insert(mesh_id.clone());
    changed_meshes.push(mesh_id);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn register_node(
    store: &mut SceneStore,
    node_id: String,
    parent: Option<String>,
    pivot: [f64; 3],
    translation: [f64; 3],
    rotation: [f64; 4],
    mesh_id: Option<String>,
    material_override: Option<String>,
    changed_nodes: &mut Vec<String>,
) -> RezeResult<()> {
    store
        .state
        .would_create_cycle(&node_id, parent.as_deref())?;
    let handle = store.state.node_ids.insert_with(node_id.clone(), PartId)?;
    let n_tr = [
        normalize_f64(translation[0])?,
        normalize_f64(translation[1])?,
        normalize_f64(translation[2])?,
    ];
    let n_piv = [
        normalize_f64(pivot[0])?,
        normalize_f64(pivot[1])?,
        normalize_f64(pivot[2])?,
    ];
    let n_rot = normalize_quat(rotation)?;
    store.state.nodes.insert(
        node_id.clone(),
        NodeDef {
            id: node_id.clone(),
            handle,
            parent,
            pivot: n_piv,
            translation: n_tr,
            rotation: n_rot,
            scale: [1.0, 1.0, 1.0],
            mesh_id,
            material_override,
            skin_id: None,
        },
    );
    store.state.dirty_nodes.insert(node_id.clone());
    changed_nodes.push(node_id);
    Ok(())
}

fn s(v: f64) -> ScalarInput {
    ScalarInput::Number(v)
}

fn pt2(x: f64, y: f64) -> [ScalarInput; 2] {
    [s(x), s(y)]
}

fn pt3(x: f64, y: f64, z: f64) -> [ScalarInput; 3] {
    [s(x), s(y), s(z)]
}

/// Euler XYZ [rx, ry, rz] (radians) to orient local +Z to `axis`.
fn euler_z_to_axis(axis: Axis) -> [ScalarInput; 3] {
    match axis {
        Axis::Z => [s(0.0), s(0.0), s(0.0)],
        Axis::X => [s(0.0), s(FRAC_PI_2), s(0.0)],
        Axis::Y => [s(-FRAC_PI_2), s(0.0), s(0.0)],
    }
}

/// Euler XYZ [rx, ry, rz] (radians) to orient local +Y to `axis`.
fn euler_y_to_axis(axis: Axis) -> [ScalarInput; 3] {
    match axis {
        Axis::Y => [s(0.0), s(0.0), s(0.0)],
        Axis::X => [s(0.0), s(0.0), s(-FRAC_PI_2)],
        Axis::Z => [s(FRAC_PI_2), s(0.0), s(0.0)],
    }
}

fn axis_vec(axis: Axis) -> DVec3 {
    match axis {
        Axis::X => DVec3::X,
        Axis::Y => DVec3::Y,
        Axis::Z => DVec3::Z,
    }
}

fn circle_ring_2d(r: f64, segs: usize, ccw: bool) -> Vec<[ScalarInput; 2]> {
    let mut pts = Vec::with_capacity(segs);
    for i in 0..segs {
        let th = if ccw {
            (i as f64 / segs as f64) * TAU
        } else {
            -(i as f64 / segs as f64) * TAU
        };
        pts.push(pt2(r * th.cos(), r * th.sin()));
    }
    pts
}

/// Build a D-shaped clevis lug outer profile (semi-circle on +Y/+X, flat mounting base at x=-base_ext).
fn clevis_ear_outer_2d(ear_r: f64, base_ext: f64, arc_segs: usize) -> Vec<[ScalarInput; 2]> {
    let mut pts = Vec::with_capacity(arc_segs + 4);
    pts.push(pt2(-base_ext, -ear_r));
    pts.push(pt2(0.0, -ear_r));
    for i in 1..arc_segs {
        let th = -FRAC_PI_2 + (i as f64 / arc_segs as f64) * std::f64::consts::PI;
        pts.push(pt2(ear_r * th.cos(), ear_r * th.sin()));
    }
    pts.push(pt2(0.0, ear_r));
    pts.push(pt2(-base_ext, ear_r));
    pts
}

fn dimension(value: f64, lo: f64, hi: f64, part: &str) -> RezeResult<f64> {
    if !value.is_finite() || !lo.is_finite() || !hi.is_finite() || lo > hi {
        return Err(RezeError::invalid(format!(
            "{part} has no usable dimension (minimum {lo} m, maximum {hi} m)"
        )));
    }
    Ok(value.clamp(lo, hi))
}

fn hex_bolt_recipe(bolt_r: f64, bolt_h: f64, axis: Axis) -> RezeResult<GeomOp> {
    let washer_r = (bolt_r * 1.42).max(bolt_r + 0.001);
    let washer_h = dimension(bolt_h * 0.22, 0.0008, bolt_h * 0.4, "bolt washer")?;
    let head_h = (bolt_h - washer_h).max(0.001);
    let bevel_w = (bolt_r * 0.14).min(head_h * 0.28).min(0.0015);
    let hex_pts: Vec<[ScalarInput; 2]> = (0..6)
        .map(|i| {
            let th = (i as f64 / 6.0) * TAU;
            pt2(bolt_r * th.cos(), bolt_r * th.sin())
        })
        .collect();

    let washer_lathe = GeomOp::Lathe {
        profile: vec![
            pt2(0.0, 0.0),
            pt2(washer_r, 0.0),
            pt2(washer_r, washer_h * 0.72),
            pt2((washer_r - bevel_w * 0.6).max(bolt_r), washer_h),
            pt2(0.0, washer_h),
            pt2(0.0, 0.0),
        ],
        angle: ScalarInput::Text("360 deg".into()),
        segs: 24,
        cap_ends: true,
    };

    let hex_head = GeomOp::Transform {
        inner: Box::new(GeomOp::ExtrudeProfilePro {
            outer: hex_pts,
            holes: vec![],
            depth: s(head_h),
            rim_bevel: Some(s(bevel_w)),
            bevel_segs: 1,
            origin: OriginMode::Center,
        }),
        translation: pt3(0.0, washer_h + head_h * 0.5 + 0.00005, 0.0),
        rotation: [s(-FRAC_PI_2), s(0.0), s(0.0)],
        scale: [1.0, 1.0, 1.0],
    };

    let merged = GeomOp::Merge {
        ops: vec![washer_lathe, hex_head],
    };
    Ok(if axis == Axis::Y {
        merged
    } else {
        GeomOp::Transform {
            inner: Box::new(merged),
            translation: pt3(0.0, 0.0, 0.0),
            rotation: euler_y_to_axis(axis),
            scale: [1.0, 1.0, 1.0],
        }
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_hinge_assembly(
    store: &mut SceneStore,
    id_prefix: &str,
    parent: Option<&str>,
    pivot: &[ScalarInput; 3],
    axis: Axis,
    width: &ScalarInput,
    ear_radius: &ScalarInput,
    pin_radius: &ScalarInput,
    pin_length: Option<&ScalarInput>,
    ear_gap: Option<&ScalarInput>,
    plate_thickness: Option<&ScalarInput>,
    material_ear: Option<&str>,
    material_pin: Option<&str>,
    create_hinge_node: bool,
    changed_meshes: &mut Vec<String>,
    changed_nodes: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> RezeResult<Option<serde_json::Value>> {
    validate_prefix_and_mats(store, id_prefix, parent, &[material_ear, material_pin])?;
    let piv = parse_vec3_len(pivot)?;
    let w = width.as_length_m()?;
    let ear_r = ear_radius.as_length_m()?;
    let pin_r = pin_radius.as_length_m()?;
    if w <= 0.001 || ear_r <= 0.001 || pin_r <= 0.0005 {
        return Err(RezeError::invalid(
            "hinge_assembly dimensions must be positive",
        ));
    }
    let bore_r = bore_circumradius(pin_r, 24);
    if ear_r <= bore_r + 0.0015 {
        return Err(RezeError::invalid(
            "hinge_assembly ear_radius must exceed pin_radius + 2.2 mm",
        ));
    }

    let plate_t = match plate_thickness {
        Some(v) => v.as_length_m()?,
        None => dimension(w * 0.24, 0.003, ear_r * 0.75, "hinge plate")?,
    };
    if plate_t <= 0.001 {
        return Err(RezeError::invalid(
            "hinge_assembly plate_thickness must be > 1 mm",
        ));
    }
    let inner_span = (w - 2.0 * plate_t).max(0.002);
    let (gap, leaf_t) = match ear_gap {
        Some(v) => {
            let g = v.as_length_m()?;
            if g <= 0.0 {
                return Err(RezeError::invalid(
                    "hinge_assembly ear_gap must be positive",
                ));
            }
            if create_hinge_node && 2.0 * g < inner_span - 0.001 {
                let clr = g.max(CLEARANCE_M);
                (inner_span, inner_span - 2.0 * clr)
            } else {
                let clr = CLEARANCE_M;
                let g_eff = g.max(2.0 * clr + 0.001);
                (g_eff, (g_eff - 2.0 * clr).max(0.001))
            }
        }
        None => {
            let clr = CLEARANCE_M;
            let g_eff = inner_span.max(2.0 * clr + 0.001);
            (g_eff, (g_eff - 2.0 * clr).max(0.001))
        }
    };

    let cap_h_default = (pin_r * 0.45).clamp(0.002, 0.008);
    let ear_outer_half = gap * 0.5 + plate_t;
    let cap_in_half = ear_outer_half + CLEARANCE_M;
    let min_span = 2.0 * (cap_in_half + 0.0015);
    let total_pin_len = match pin_length {
        Some(v) => v.as_length_m()?.max(min_span),
        None => (2.0 * (cap_in_half + cap_h_default)).max(min_span),
    };
    let cap_h = (total_pin_len * 0.5 - cap_in_half).max(0.0015);

    let ear_bevel = (plate_t * 0.14)
        .min((ear_r - bore_r) * 0.18)
        .min(bore_r * 0.07)
        .max(0.0003);
    let base_ext = ear_r * 1.15;

    let ear_local = GeomOp::ExtrudeProfilePro {
        outer: clevis_ear_outer_2d(ear_r, base_ext, 16),
        holes: vec![circle_ring_2d(bore_r, 24, false)],
        depth: s(plate_t),
        rim_bevel: Some(s(ear_bevel)),
        bevel_segs: 1,
        origin: OriginMode::Center,
    };
    let ear_recipe = if axis == Axis::Z {
        ear_local
    } else {
        GeomOp::Transform {
            inner: Box::new(ear_local),
            translation: pt3(0.0, 0.0, 0.0),
            rotation: euler_z_to_axis(axis),
            scale: [1.0, 1.0, 1.0],
        }
    };

    let ear_mesh_id = format!("{id_prefix}_ear_mesh");
    register_mesh(
        store,
        ear_mesh_id.clone(),
        ear_recipe,
        material_ear.map(str::to_string),
        changed_meshes,
        warnings,
    )?;

    // Pin shaft with chamfered end caps sitting strictly outside ear outer faces (>= 0.6 mm axial gap)
    let shaft_half = total_pin_len * 0.5 - cap_h;
    let cap_r = (pin_r + (ear_r - bore_r).min(pin_r * 0.45).max(0.0012)).min(ear_r * 0.92);
    let cap_bevel = (cap_h * 0.35).min((cap_r - pin_r) * 0.5);
    let ear_outer_half = gap * 0.5 + plate_t;
    let cap_in_half = (ear_outer_half + CLEARANCE_M).min(shaft_half);
    let pin_lathe = GeomOp::Lathe {
        profile: vec![
            pt2(0.0, -total_pin_len * 0.5),
            pt2((cap_r - cap_bevel).max(pin_r), -total_pin_len * 0.5),
            pt2(cap_r, -total_pin_len * 0.5 + cap_bevel),
            pt2(cap_r, -cap_in_half),
            pt2(pin_r, -cap_in_half),
            pt2(pin_r, cap_in_half),
            pt2(cap_r, cap_in_half),
            pt2(cap_r, total_pin_len * 0.5 - cap_bevel),
            pt2((cap_r - cap_bevel).max(pin_r), total_pin_len * 0.5),
            pt2(0.0, total_pin_len * 0.5),
            pt2(0.0, -total_pin_len * 0.5),
        ],
        angle: ScalarInput::Text("360 deg".into()),
        segs: 24,
        cap_ends: true,
    };
    let pin_recipe = if axis == Axis::Y {
        pin_lathe
    } else {
        GeomOp::Transform {
            inner: Box::new(pin_lathe),
            translation: pt3(0.0, 0.0, 0.0),
            rotation: euler_y_to_axis(axis),
            scale: [1.0, 1.0, 1.0],
        }
    };
    let pin_mesh_id = format!("{id_prefix}_pin_mesh");
    register_mesh(
        store,
        pin_mesh_id.clone(),
        pin_recipe,
        material_pin.map(str::to_string),
        changed_meshes,
        warnings,
    )?;

    let ax = axis_vec(axis);
    let piv_v = DVec3::from_array(piv);
    let ear_offset = gap * 0.5 + plate_t * 0.5;
    let ear_l_pos = piv_v - ax * ear_offset;
    let ear_r_pos = piv_v + ax * ear_offset;

    let mut created_nodes = Vec::new();
    let ear_l_id = format!("{id_prefix}_ear_l");
    register_node(
        store,
        ear_l_id.clone(),
        parent.map(str::to_string),
        [0.0; 3],
        ear_l_pos.to_array(),
        [0.0, 0.0, 0.0, 1.0],
        Some(ear_mesh_id.clone()),
        None,
        changed_nodes,
    )?;
    created_nodes.push(ear_l_id);

    let ear_r_id = format!("{id_prefix}_ear_r");
    register_node(
        store,
        ear_r_id.clone(),
        parent.map(str::to_string),
        [0.0; 3],
        ear_r_pos.to_array(),
        [0.0, 0.0, 0.0, 1.0],
        Some(ear_mesh_id.clone()),
        None,
        changed_nodes,
    )?;
    created_nodes.push(ear_r_id);

    let pin_id = format!("{id_prefix}_pin");
    register_node(
        store,
        pin_id.clone(),
        parent.map(str::to_string),
        [0.0; 3],
        piv,
        [0.0, 0.0, 0.0, 1.0],
        Some(pin_mesh_id.clone()),
        None,
        changed_nodes,
    )?;
    created_nodes.push(pin_id);

    let mut created_meshes = vec![ear_mesh_id, pin_mesh_id];
    if create_hinge_node {
        let leaf_bevel = (leaf_t * 0.14)
            .min((ear_r - bore_r) * 0.18)
            .min(bore_r * 0.07)
            .max(0.0003);
        let leaf_local = GeomOp::ExtrudeProfilePro {
            outer: clevis_ear_outer_2d(ear_r, base_ext, 16),
            holes: vec![circle_ring_2d(bore_r, 24, false)],
            depth: s(leaf_t),
            rim_bevel: Some(s(leaf_bevel)),
            bevel_segs: 1,
            origin: OriginMode::Center,
        };
        let leaf_recipe = GeomOp::Transform {
            inner: Box::new(leaf_local),
            translation: pt3(0.0, 0.0, 0.0),
            // Flip +180 deg around Z relative to ears so tang extends opposite side without overlap
            rotation: match axis {
                Axis::Z => [s(0.0), s(0.0), s(std::f64::consts::PI)],
                Axis::X => [s(0.0), s(FRAC_PI_2), s(std::f64::consts::PI)],
                Axis::Y => [s(-FRAC_PI_2), s(0.0), s(std::f64::consts::PI)],
            },
            scale: [1.0, 1.0, 1.0],
        };
        let leaf_mesh_id = format!("{id_prefix}_hinge_mesh");
        register_mesh(
            store,
            leaf_mesh_id.clone(),
            leaf_recipe,
            material_ear.map(str::to_string),
            changed_meshes,
            warnings,
        )?;
        created_meshes.push(leaf_mesh_id.clone());

        let hinge_node_id = format!("{id_prefix}_hinge");
        register_node(
            store,
            hinge_node_id.clone(),
            parent.map(str::to_string),
            [0.0; 3],
            piv,
            [0.0, 0.0, 0.0, 1.0],
            Some(leaf_mesh_id),
            None,
            changed_nodes,
        )?;
        created_nodes.push(hinge_node_id);
    }

    Ok(Some(json!({
        "macro": "hinge_assembly",
        "id_prefix": id_prefix,
        "pivot": piv,
        "meshes": created_meshes,
        "nodes": created_nodes,
    })))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_trunnion_mount(
    store: &mut SceneStore,
    id_prefix: &str,
    parent: Option<&str>,
    center: &[ScalarInput; 3],
    span: &ScalarInput,
    axis: Axis,
    shaft_radius: &ScalarInput,
    collar_radius: &ScalarInput,
    bearing_width: &ScalarInput,
    inner_reach: Option<&ScalarInput>,
    pod_radius: Option<&ScalarInput>,
    material_shaft: Option<&str>,
    material_cap: Option<&str>,
    changed_meshes: &mut Vec<String>,
    changed_nodes: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> RezeResult<Option<serde_json::Value>> {
    validate_prefix_and_mats(store, id_prefix, parent, &[material_shaft, material_cap])?;
    let ctr = parse_vec3_len(center)?;
    let span_m = span.as_length_m()?;
    let shaft_r = shaft_radius.as_length_m()?;
    let collar_r = collar_radius.as_length_m()?;
    let bear_w = bearing_width.as_length_m()?;
    if span_m <= 0.004 || shaft_r <= 0.0005 || collar_r <= shaft_r || bear_w <= 0.002 {
        return Err(RezeError::invalid(
            "trunnion_mount requires positive span/bearing_width and collar_radius > shaft_radius",
        ));
    }

    let half_span = span_m * 0.5;
    let bore_r = bore_circumradius(shaft_r, 24);
    let cap_outer_r = (collar_r * 1.15).max(bore_r + 0.004);
    let collar_len = dimension(bear_w * 0.45, 0.002, span_m * 0.18, "trunnion collar")?;
    let max_reach = half_span - collar_len;

    let ir_opt = match inner_reach {
        Some(v) => {
            let r = v.as_length_m()?;
            if r < 0.0 {
                return Err(RezeError::invalid(
                    "trunnion_mount inner_reach must be >= 0",
                ));
            }
            Some(r)
        }
        None => None,
    };
    let pr_opt = match pod_radius {
        Some(v) => {
            let r = v.as_length_m()?;
            if r < 0.0 || r >= half_span {
                return Err(RezeError::invalid(
                    "trunnion_mount pod_radius must be in [0, span/2)",
                ));
            }
            Some(r)
        }
        None => None,
    };
    let reach = match (ir_opt, pr_opt) {
        (None, None) => 0.0,
        (Some(ir), None) => ir,
        (None, Some(pr)) => (max_reach - pr).max(0.0),
        (Some(ir), Some(pr)) => {
            if max_reach - ir < pr - 1e-6 {
                return Err(RezeError::invalid(
                    "trunnion_mount inner_reach exceeds available space to pod_radius",
                ));
            }
            ir
        }
    };
    if reach > max_reach + 1e-9 {
        return Err(RezeError::invalid(
            "trunnion_mount inner_reach exceeds half_span - collar_len (shafts would cross center)",
        ));
    }
    let reach = reach.min(max_reach);

    let shaft_len = reach + collar_len + bear_w; // reaches from inboard face through bearing cap bore
    let shaft_bevel = (shaft_r * 0.12).min(0.0015);
    let collar_bevel = (collar_len * 0.18).min((collar_r - shaft_r) * 0.35);

    // Local Y-aligned shaft: optional inner journal in [0, reach], shoulder collar in [reach, reach + collar_len], outer journal in [reach + collar_len, shaft_len]
    let profile = if reach > 1e-6 {
        let inner_bevel = shaft_bevel.min(reach * 0.35);
        vec![
            pt2(0.0, 0.0),
            pt2((shaft_r - inner_bevel).max(0.0004), 0.0),
            pt2(shaft_r, inner_bevel),
            pt2(shaft_r, reach),
            pt2((collar_r - collar_bevel).max(shaft_r), reach),
            pt2(collar_r, reach + collar_bevel),
            pt2(collar_r, reach + collar_len - collar_bevel),
            pt2((collar_r - collar_bevel).max(shaft_r), reach + collar_len),
            pt2(shaft_r, reach + collar_len),
            pt2(shaft_r, shaft_len - shaft_bevel),
            pt2((shaft_r - shaft_bevel).max(0.0004), shaft_len),
            pt2(0.0, shaft_len),
            pt2(0.0, 0.0),
        ]
    } else {
        vec![
            pt2(0.0, 0.0),
            pt2((collar_r - collar_bevel).max(shaft_r), 0.0),
            pt2(collar_r, collar_bevel),
            pt2(collar_r, collar_len - collar_bevel),
            pt2((collar_r - collar_bevel).max(shaft_r), collar_len),
            pt2(shaft_r, collar_len),
            pt2(shaft_r, shaft_len - shaft_bevel),
            pt2((shaft_r - shaft_bevel).max(0.0004), shaft_len),
            pt2(0.0, shaft_len),
            pt2(0.0, 0.0),
        ]
    };

    let shaft_lathe = GeomOp::Lathe {
        profile,
        angle: ScalarInput::Text("360 deg".into()),
        segs: 24,
        cap_ends: true,
    };
    let shaft_recipe = if axis == Axis::Y {
        shaft_lathe
    } else {
        GeomOp::Transform {
            inner: Box::new(shaft_lathe),
            translation: pt3(0.0, 0.0, 0.0),
            rotation: euler_y_to_axis(axis),
            scale: [1.0, 1.0, 1.0],
        }
    };
    let shaft_mesh_id = format!("{id_prefix}_shaft_mesh");
    register_mesh(
        store,
        shaft_mesh_id.clone(),
        shaft_recipe,
        material_shaft.map(str::to_string),
        changed_meshes,
        warnings,
    )?;

    // Bolted bearing cap: octagonal housing with bore hole (bore_r = shaft_r + 0.6 mm) + twin flange bolts
    let cap_bevel = (bear_w * 0.14)
        .min((cap_outer_r - bore_r) * 0.18)
        .min(bore_r * 0.07)
        .max(0.0003);
    let oct_pts: Vec<[ScalarInput; 2]> = (0..8)
        .map(|i| {
            let th = (i as f64 / 8.0) * TAU + std::f64::consts::FRAC_PI_8;
            let rx = if i == 0 || i == 3 || i == 4 || i == 7 {
                cap_outer_r * 1.25
            } else {
                cap_outer_r
            };
            pt2(rx * th.cos(), cap_outer_r * th.sin())
        })
        .collect();
    let cap_housing = GeomOp::ExtrudeProfilePro {
        outer: oct_pts,
        holes: vec![circle_ring_2d(bore_r, 24, false)],
        depth: s(bear_w),
        rim_bevel: Some(s(cap_bevel)),
        bevel_segs: 1,
        origin: OriginMode::Center,
    };
    let bolt_r = (cap_outer_r * 0.16).clamp(0.0012, 0.005);
    let bolt_h = (bear_w * 0.28).clamp(0.0015, 0.006);
    let bolt_offset_x = cap_outer_r * 0.92;
    let bolt_proto = hex_bolt_recipe(bolt_r, bolt_h, Axis::Z)?;
    let cap_with_bolts = GeomOp::Merge {
        ops: vec![
            cap_housing,
            GeomOp::Transform {
                inner: Box::new(bolt_proto.clone()),
                translation: pt3(bolt_offset_x, 0.0, bear_w * 0.5 + 0.0001),
                rotation: [s(0.0), s(0.0), s(0.0)],
                scale: [1.0, 1.0, 1.0],
            },
            GeomOp::Transform {
                inner: Box::new(bolt_proto),
                translation: pt3(-bolt_offset_x, 0.0, bear_w * 0.5 + 0.0001),
                rotation: [s(0.0), s(0.0), s(0.0)],
                scale: [1.0, 1.0, 1.0],
            },
        ],
    };
    let cap_recipe = if axis == Axis::Z {
        cap_with_bolts
    } else {
        GeomOp::Transform {
            inner: Box::new(cap_with_bolts),
            translation: pt3(0.0, 0.0, 0.0),
            rotation: euler_z_to_axis(axis),
            scale: [1.0, 1.0, 1.0],
        }
    };
    let cap_mesh_id = format!("{id_prefix}_cap_mesh");
    register_mesh(
        store,
        cap_mesh_id.clone(),
        cap_recipe,
        material_cap.map(str::to_string),
        changed_meshes,
        warnings,
    )?;

    let ctr_v = DVec3::from_array(ctr);
    let ax = axis_vec(axis);
    let shaft_start = half_span - collar_len - reach;
    let cap_center = half_span + CLEARANCE_M + bear_w * 0.5;

    // Flip -axis shaft 180 deg around perpendicular axis
    let flip_q = match axis {
        Axis::X => DQuat::from_rotation_y(std::f64::consts::PI).to_array(),
        Axis::Y => DQuat::from_rotation_x(std::f64::consts::PI).to_array(),
        Axis::Z => DQuat::from_rotation_y(std::f64::consts::PI).to_array(),
    };

    let mut nodes = Vec::new();
    for (sfx, sign, rot_q) in [
        ("r", 1.0, [0.0, 0.0, 0.0, 1.0]),
        ("l", -1.0, flip_q),
    ] {
        let s_id = format!("{id_prefix}_shaft_{sfx}");
        register_node(
            store,
            s_id.clone(),
            parent.map(str::to_string),
            [0.0; 3],
            (ctr_v + ax * (sign * shaft_start)).to_array(),
            rot_q,
            Some(shaft_mesh_id.clone()),
            None,
            changed_nodes,
        )?;
        nodes.push(s_id);

        let c_id = format!("{id_prefix}_cap_{sfx}");
        register_node(
            store,
            c_id.clone(),
            parent.map(str::to_string),
            [0.0; 3],
            (ctr_v + ax * (sign * cap_center)).to_array(),
            rot_q,
            Some(cap_mesh_id.clone()),
            None,
            changed_nodes,
        )?;
        nodes.push(c_id);
    }

    Ok(Some(json!({
        "macro": "trunnion_mount",
        "id_prefix": id_prefix,
        "meshes": [shaft_mesh_id, cap_mesh_id],
        "nodes": nodes,
    })))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_recessed_bezel(
    store: &mut SceneStore,
    id_prefix: &str,
    parent: Option<&str>,
    translation: &[ScalarInput; 3],
    rotation: Option<&RotationInput>,
    outer_radius: &ScalarInput,
    inner_radius: &ScalarInput,
    depth: &ScalarInput,
    rim_bevel: Option<&ScalarInput>,
    optic_depth: Option<&ScalarInput>,
    material_bezel: Option<&str>,
    material_optic: Option<&str>,
    changed_meshes: &mut Vec<String>,
    changed_nodes: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> RezeResult<Option<serde_json::Value>> {
    validate_prefix_and_mats(store, id_prefix, parent, &[material_bezel, material_optic])?;
    let tr = parse_vec3_len(translation)?;
    let rot = parse_rot(rotation)?;
    let r_out = outer_radius.as_length_m()?;
    let r_in = inner_radius.as_length_m()?;
    let dep = depth.as_length_m()?;
    if r_out <= r_in + 0.001 || r_in <= CLEARANCE_M + 0.001 || dep <= 0.002 {
        return Err(RezeError::invalid(
            "recessed_bezel requires outer_radius > inner_radius + 1 mm and depth > 2 mm",
        ));
    }

    let bev = match rim_bevel {
        Some(v) => v.as_length_m()?,
        None => ((r_out - r_in) * 0.28).min(dep * 0.25).max(0.0004),
    }
    .min((r_out - r_in) * 0.45)
    .min(dep * 0.4);

    let rec_depth = match optic_depth {
        Some(v) => v.as_length_m()?,
        None => dep * 0.35,
    };
    let rec_depth = dimension(rec_depth, 0.0008, dep - 0.0015, "bezel recess")?;

    // Bezel ring oriented along +Z (front rim at z = +dep/2, back at z = -dep/2)
    let hz = dep * 0.5;
    let bezel_lathe = GeomOp::Lathe {
        profile: vec![
            pt2(r_in, -hz),
            pt2(r_out, -hz),
            pt2(r_out, hz - bev),
            pt2((r_out - bev).max(r_in + bev * 0.5), hz),
            pt2((r_in + bev * 0.6).min(r_out - bev * 0.5), hz),
            pt2(r_in, hz - bev * 0.6),
            pt2(r_in, -hz),
        ],
        angle: ScalarInput::Text("360 deg".into()),
        segs: 36,
        cap_ends: true,
    };
    let bezel_recipe = GeomOp::Transform {
        inner: Box::new(bezel_lathe),
        translation: pt3(0.0, 0.0, 0.0),
        rotation: [s(FRAC_PI_2), s(0.0), s(0.0)],
        scale: [1.0, 1.0, 1.0],
    };
    let bezel_mesh_id = format!("{id_prefix}_bezel_mesh");
    register_mesh(
        store,
        bezel_mesh_id.clone(),
        bezel_recipe,
        material_bezel.map(str::to_string),
        changed_meshes,
        warnings,
    )?;

    // Recessed optic disc with slight convex crown, radial clearance >= 0.65 mm inside bore
    let inner_inradius = r_in * (std::f64::consts::PI / 36.0).cos();
    let optic_r = (inner_inradius - CLEARANCE_M).max(0.0005);
    let optic_t = dimension(dep - rec_depth, 0.0015, dep * 0.5, "bezel optic")?;
    let dome = (optic_t * 0.25).min(optic_r * 0.12);
    let optic_lathe = GeomOp::Lathe {
        profile: vec![
            pt2(0.0, -optic_t * 0.5),
            pt2(optic_r, -optic_t * 0.5),
            pt2(optic_r, optic_t * 0.5 - dome),
            pt2(optic_r * 0.65, optic_t * 0.5),
            pt2(0.0, optic_t * 0.5 + dome * 0.5),
        ],
        angle: ScalarInput::Text("360 deg".into()),
        segs: 32,
        cap_ends: true,
    };
    let optic_recipe = GeomOp::Transform {
        inner: Box::new(optic_lathe),
        translation: pt3(0.0, 0.0, 0.0),
        rotation: [s(FRAC_PI_2), s(0.0), s(0.0)],
        scale: [1.0, 1.0, 1.0],
    };
    let optic_mesh_id = format!("{id_prefix}_optic_mesh");
    register_mesh(
        store,
        optic_mesh_id.clone(),
        optic_recipe,
        material_optic.map(str::to_string),
        changed_meshes,
        warnings,
    )?;

    let root_id = id_prefix.to_string();
    register_node(
        store,
        root_id.clone(),
        parent.map(str::to_string),
        [0.0; 3],
        tr,
        rot,
        None,
        None,
        changed_nodes,
    )?;

    let bezel_node_id = format!("{id_prefix}_bezel");
    register_node(
        store,
        bezel_node_id.clone(),
        Some(root_id.clone()),
        [0.0; 3],
        [0.0; 3],
        [0.0, 0.0, 0.0, 1.0],
        Some(bezel_mesh_id.clone()),
        None,
        changed_nodes,
    )?;

    let optic_z = hz - rec_depth - optic_t * 0.5;
    let optic_node_id = format!("{id_prefix}_optic");
    register_node(
        store,
        optic_node_id.clone(),
        Some(root_id.clone()),
        [0.0; 3],
        [0.0, 0.0, optic_z],
        [0.0, 0.0, 0.0, 1.0],
        Some(optic_mesh_id.clone()),
        None,
        changed_nodes,
    )?;

    Ok(Some(json!({
        "macro": "recessed_bezel",
        "id_prefix": id_prefix,
        "meshes": [bezel_mesh_id, optic_mesh_id],
        "nodes": [root_id, bezel_node_id, optic_node_id],
    })))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_bolted_flange(
    store: &mut SceneStore,
    id_prefix: &str,
    parent: Option<&str>,
    center: &[ScalarInput; 3],
    axis: Axis,
    outer_radius: &ScalarInput,
    inner_radius: Option<&ScalarInput>,
    thickness: &ScalarInput,
    bolt_circle_radius: &ScalarInput,
    bolt_radius: &ScalarInput,
    bolt_height: &ScalarInput,
    bolt_count: u32,
    material_flange: Option<&str>,
    material_bolt: Option<&str>,
    changed_meshes: &mut Vec<String>,
    changed_nodes: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> RezeResult<Option<serde_json::Value>> {
    validate_prefix_and_mats(store, id_prefix, parent, &[material_flange, material_bolt])?;
    if bolt_count == 0 {
        return Err(RezeError::invalid("bolted_flange bolt_count must be >= 1"));
    }
    let ctr = parse_vec3_len(center)?;
    let r_out = outer_radius.as_length_m()?;
    let r_in = match inner_radius {
        Some(v) => v.as_length_m()?,
        None => 0.0,
    };
    let thick = thickness.as_length_m()?;
    let bcr = bolt_circle_radius.as_length_m()?;
    let br = bolt_radius.as_length_m()?;
    let bh = bolt_height.as_length_m()?;
    if r_out <= r_in + 0.002 || thick <= 0.001 || bcr <= r_in || bcr >= r_out || br <= 0.0005 || bh <= 0.0008 {
        return Err(RezeError::invalid(
            "bolted_flange radii/thickness/bolt dimensions invalid",
        ));
    }

    let bev = (thick * 0.16).min((r_out - r_in) * 0.25).min(0.002);
    let hy = thick * 0.5;
    let flange_profile = if r_in > 1e-6 {
        vec![
            pt2(r_in + bev, -hy),
            pt2(r_out - bev, -hy),
            pt2(r_out, -hy + bev),
            pt2(r_out, hy - bev),
            pt2(r_out - bev, hy),
            pt2(r_in + bev, hy),
            pt2(r_in, hy - bev),
            pt2(r_in, -hy + bev),
            pt2(r_in + bev, -hy),
        ]
    } else {
        vec![
            pt2(0.0, -hy),
            pt2(r_out - bev, -hy),
            pt2(r_out, -hy + bev),
            pt2(r_out, hy - bev),
            pt2(r_out - bev, hy),
            pt2(0.0, hy),
            pt2(0.0, -hy),
        ]
    };

    let flange_lathe = GeomOp::Lathe {
        profile: flange_profile,
        angle: ScalarInput::Text("360 deg".into()),
        segs: 48,
        cap_ends: true,
    };
    let flange_recipe = if axis == Axis::Y {
        flange_lathe
    } else {
        GeomOp::Transform {
            inner: Box::new(flange_lathe),
            translation: pt3(0.0, 0.0, 0.0),
            rotation: euler_y_to_axis(axis),
            scale: [1.0, 1.0, 1.0],
        }
    };
    let flange_mesh_id = format!("{id_prefix}_flange_mesh");
    register_mesh(
        store,
        flange_mesh_id.clone(),
        flange_recipe,
        material_flange.map(str::to_string),
        changed_meshes,
        warnings,
    )?;

    let bolt_mesh_id = format!("{id_prefix}_bolt_mesh");
    let bolt_recipe = hex_bolt_recipe(br, bh, axis)?;
    register_mesh(
        store,
        bolt_mesh_id.clone(),
        bolt_recipe,
        material_bolt.map(str::to_string),
        changed_meshes,
        warnings,
    )?;

    let root_id = id_prefix.to_string();
    register_node(
        store,
        root_id.clone(),
        parent.map(str::to_string),
        [0.0; 3],
        ctr,
        [0.0, 0.0, 0.0, 1.0],
        None,
        None,
        changed_nodes,
    )?;

    let flange_node_id = format!("{id_prefix}_flange");
    register_node(
        store,
        flange_node_id.clone(),
        Some(root_id.clone()),
        [0.0; 3],
        [0.0; 3],
        [0.0, 0.0, 0.0, 1.0],
        Some(flange_mesh_id.clone()),
        None,
        changed_nodes,
    )?;

    let mut nodes = vec![root_id.clone(), flange_node_id];
    let ax = axis_vec(axis);
    let bolt_lift = hy + CLEARANCE_M;
    let (u_ax, v_ax) = match axis {
        Axis::Y => (DVec3::X, DVec3::Z),
        Axis::X => (DVec3::Y, DVec3::Z),
        Axis::Z => (DVec3::X, DVec3::Y),
    };
    for i in 0..bolt_count {
        let th = (i as f64 / bolt_count as f64) * TAU;
        let p = u_ax * (bcr * th.cos()) + v_ax * (bcr * th.sin()) + ax * bolt_lift;
        let q = match axis {
            Axis::Y => DQuat::from_rotation_y(th),
            Axis::X => DQuat::from_rotation_x(th),
            Axis::Z => DQuat::from_rotation_z(th),
        };
        let b_id = format!("{id_prefix}_bolt_{i}");
        register_node(
            store,
            b_id.clone(),
            Some(root_id.clone()),
            [0.0; 3],
            p.to_array(),
            q.to_array(),
            Some(bolt_mesh_id.clone()),
            None,
            changed_nodes,
        )?;
        nodes.push(b_id);
    }

    Ok(Some(json!({
        "macro": "bolted_flange",
        "id_prefix": id_prefix,
        "meshes": [flange_mesh_id, bolt_mesh_id],
        "nodes": nodes,
    })))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_coiled_hose(
    store: &mut SceneStore,
    id_prefix: &str,
    parent: Option<&str>,
    start: &[ScalarInput; 3],
    end: &[ScalarInput; 3],
    coil_radius: &ScalarInput,
    wire_radius: &ScalarInput,
    turns: u32,
    sag: Option<&ScalarInput>,
    radial_segs: u32,
    add_couplers: bool,
    material_hose: Option<&str>,
    material_coupler: Option<&str>,
    changed_meshes: &mut Vec<String>,
    changed_nodes: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> RezeResult<Option<serde_json::Value>> {
    validate_prefix_and_mats(store, id_prefix, parent, &[material_hose, material_coupler])?;
    let p_start = DVec3::from_array(parse_vec3_len(start)?);
    let p_end = DVec3::from_array(parse_vec3_len(end)?);
    let delta = p_end - p_start;
    let total_dist = delta.length();
    let coil_r = coil_radius.as_length_m()?;
    let wire_r = wire_radius.as_length_m()?;
    let sag_m = match sag {
        Some(v) => v.as_length_m()?,
        None => (total_dist * 0.08).min(0.06),
    };
    if total_dist < 0.01 || wire_r <= 0.0004 || coil_r < 0.0 || turns == 0 {
        return Err(RezeError::invalid(
            "coiled_hose requires |end-start| >= 10 mm, wire_radius > 0.4 mm, turns >= 1",
        ));
    }

    let dir = delta / total_dist;
    let ref_up = if dir.y.abs() < 0.9 { DVec3::Y } else { DVec3::X };
    let u_perp = dir.cross(ref_up).normalize();
    let v_perp = dir.cross(u_perp).normalize();

    let lead = dimension(
        total_dist * 0.14, wire_r * 3.0, (total_dist * 0.25).min(0.05), "hose lead",
    )?;
    let steps = (turns as usize * 28).clamp(64, 320);
    let mut path_pts = Vec::with_capacity(steps + 5);

    path_pts.push(pt3(p_start.x, p_start.y, p_start.z));
    let lead_mid_in = p_start + dir * (lead * 0.5);
    path_pts.push(pt3(lead_mid_in.x, lead_mid_in.y, lead_mid_in.z));
    let lead_in = p_start + dir * lead;
    path_pts.push(pt3(lead_in.x, lead_in.y, lead_in.z));

    let coil_span = total_dist - 2.0 * lead;
    for i in 1..steps {
        let t = i as f64 / steps as f64;
        let axial = lead + coil_span * t;
        // C1-smooth Hann window: env(0)=0, env'(0)=0 prevents sharp bends/folds at coupler exit
        let s_t = (std::f64::consts::PI * t).sin();
        let env = s_t * s_t;
        let th = t * (turns as f64) * TAU;
        let radial = (u_perp * th.cos() + v_perp * th.sin()) * (coil_r * env);
        let catenary = DVec3::new(0.0, -sag_m * env, 0.0);
        let pt = p_start + dir * axial + radial + catenary;
        path_pts.push(pt3(pt.x, pt.y, pt.z));
    }
    let lead_out = p_end - dir * lead;
    path_pts.push(pt3(lead_out.x, lead_out.y, lead_out.z));
    let lead_mid_out = p_end - dir * (lead * 0.5);
    path_pts.push(pt3(lead_mid_out.x, lead_mid_out.y, lead_mid_out.z));
    path_pts.push(pt3(p_end.x, p_end.y, p_end.z));

    let hose_recipe = GeomOp::Tube {
        path: path_pts,
        radii: vec![s(wire_r)],
        radial_segs: radial_segs.max(8),
        cap_ends: true,
    };
    let hose_mesh_id = format!("{id_prefix}_hose_mesh");
    register_mesh(
        store,
        hose_mesh_id.clone(),
        hose_recipe,
        material_hose.map(str::to_string),
        changed_meshes,
        warnings,
    )?;

    let root_id = id_prefix.to_string();
    register_node(
        store,
        root_id.clone(),
        parent.map(str::to_string),
        [0.0; 3],
        [0.0; 3],
        [0.0, 0.0, 0.0, 1.0],
        None,
        None,
        changed_nodes,
    )?;

    let hose_node_id = format!("{id_prefix}_hose");
    register_node(
        store,
        hose_node_id.clone(),
        Some(root_id.clone()),
        [0.0; 3],
        [0.0; 3],
        [0.0, 0.0, 0.0, 1.0],
        Some(hose_mesh_id.clone()),
        None,
        changed_nodes,
    )?;

    let mut meshes = vec![hose_mesh_id];
    let mut nodes = vec![root_id.clone(), hose_node_id];

    if add_couplers {
        // Hollow annular brass ferrule collar around each straight lead-in with >= 0.65 mm radial bore gap
        let c_len = (lead * 0.85).clamp(0.008, 0.028);
        let r_in = bore_circumradius(wire_r, 24);
        let r_mid = r_in + (wire_r * 0.65).max(0.0025);
        let r_nut = r_mid + (wire_r * 0.35).max(0.0015);
        let bev = (r_nut - r_mid).min(c_len * 0.12).max(0.0004);
        let hex_h = c_len * 0.44;
        let sleeve = GeomOp::Lathe {
            profile: vec![
                pt2(r_in, hex_h),
                pt2(r_mid, hex_h),
                pt2(r_mid, c_len - bev),
                pt2((r_mid - bev).max(r_in + 0.0005), c_len),
                pt2(r_in, c_len),
                pt2(r_in, hex_h),
            ],
            angle: ScalarInput::Text("360 deg".into()),
            segs: 24,
            cap_ends: true,
        };
        let hex_outer: Vec<[ScalarInput; 2]> = (0..6)
            .map(|i| {
                let th = (i as f64 / 6.0) * TAU;
                pt2(r_nut * th.cos(), r_nut * th.sin())
            })
            .collect();
        let hex_collar = GeomOp::Transform {
            inner: Box::new(GeomOp::ExtrudeProfilePro {
                outer: hex_outer,
                holes: vec![circle_ring_2d(r_in, 24, false)],
                depth: s(hex_h),
                rim_bevel: Some(s(bev.min(hex_h * 0.25))),
                bevel_segs: 1,
                origin: OriginMode::Center,
            }),
            translation: pt3(0.0, hex_h * 0.5, 0.0),
            rotation: [s(-FRAC_PI_2), s(0.0), s(0.0)],
            scale: [1.0, 1.0, 1.0],
        };
        let coupler_recipe = GeomOp::Merge {
            ops: vec![sleeve, hex_collar],
        };
        let coupler_mesh_id = format!("{id_prefix}_coupler_mesh");
        register_mesh(
            store,
            coupler_mesh_id.clone(),
            coupler_recipe,
            material_coupler.map(str::to_string),
            changed_meshes,
            warnings,
        )?;
        meshes.push(coupler_mesh_id.clone());

        let q_start = DQuat::from_rotation_arc(DVec3::Y, dir);
        let q_end = DQuat::from_rotation_arc(DVec3::Y, -dir);
        let c_start_id = format!("{id_prefix}_coupler_start");
        register_node(
            store,
            c_start_id.clone(),
            Some(root_id.clone()),
            [0.0; 3],
            p_start.to_array(),
            q_start.to_array(),
            Some(coupler_mesh_id.clone()),
            None,
            changed_nodes,
        )?;
        nodes.push(c_start_id);

        let c_end_id = format!("{id_prefix}_coupler_end");
        register_node(
            store,
            c_end_id.clone(),
            Some(root_id),
            [0.0; 3],
            p_end.to_array(),
            q_end.to_array(),
            Some(coupler_mesh_id),
            None,
            changed_nodes,
        )?;
        nodes.push(c_end_id);
    }

    Ok(Some(json!({
        "macro": "coiled_hose",
        "id_prefix": id_prefix,
        "meshes": meshes,
        "nodes": nodes,
    })))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_wheel_assembly(
    store: &mut SceneStore,
    id_prefix: &str,
    parent: Option<&str>,
    center: &[ScalarInput; 3],
    axis: Axis,
    tire_radius: &ScalarInput,
    rim_radius: &ScalarInput,
    width: &ScalarInput,
    lug_count: u32,
    material_tire: Option<&str>,
    material_rim: Option<&str>,
    material_lug: Option<&str>,
    changed_meshes: &mut Vec<String>,
    changed_nodes: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> RezeResult<Option<serde_json::Value>> {
    validate_prefix_and_mats(
        store,
        id_prefix,
        parent,
        &[material_tire, material_rim, material_lug],
    )?;
    let ctr = parse_vec3_len(center)?;
    let r_tire = tire_radius.as_length_m()?;
    let r_rim = rim_radius.as_length_m()?;
    let w = width.as_length_m()?;
    if r_tire <= r_rim + 0.005 || r_rim <= 0.01 || w <= 0.008 {
        return Err(RezeError::invalid(
            "wheel_assembly requires tire_radius > rim_radius + 5 mm, rim_radius > 10 mm, width > 8 mm",
        ));
    }

    let hw = w * 0.5;
    let bead_r = bore_circumradius(r_rim, 48); // >= 0.65 mm clearance from rim outer lip
    let mid_r = bead_r + (r_tire - bead_r) * 0.45;
    let shoulder_r = r_tire - (r_tire - bead_r) * 0.10;
    let tread_w = hw * 0.72;
    let sidewall_w = hw * 0.94;

    // Profiled tire carcass (closed annular ring around Y, monotonic sidewall/tread transitions)
    let tire_lathe = GeomOp::CreaseNormals {
        angle_deg: 35.0,
        inner: Box::new(GeomOp::Lathe {
            profile: vec![
                pt2(bead_r, -hw * 0.90),
                pt2(mid_r, -hw),
                pt2(shoulder_r, -sidewall_w),
                pt2(r_tire, -tread_w),
                pt2(r_tire, tread_w),
                pt2(shoulder_r, sidewall_w),
                pt2(mid_r, hw),
                pt2(bead_r, hw * 0.90),
                pt2(bead_r, -hw * 0.90),
            ],
            angle: ScalarInput::Text("360 deg".into()),
            segs: 48,
            cap_ends: true,
        }),
    };
    let tire_recipe = if axis == Axis::Y {
        tire_lathe
    } else {
        GeomOp::Transform {
            inner: Box::new(tire_lathe),
            translation: pt3(0.0, 0.0, 0.0),
            rotation: euler_y_to_axis(axis),
            scale: [1.0, 1.0, 1.0],
        }
    };
    let tire_mesh_id = format!("{id_prefix}_tire_mesh");
    register_mesh(
        store,
        tire_mesh_id.clone(),
        tire_recipe,
        material_tire.map(str::to_string),
        changed_meshes,
        warnings,
    )?;

    // Deep-dish machined rim + hub boss (orthogonal stepped barrel, zero diagonal ripple)
    let rim_lip_w = hw * 0.84;
    let barrel_r = r_rim * 0.86;
    let hub_r = r_rim * 0.36;
    let bore_r = r_rim * 0.12;
    let hub_face_y = hw * 0.42;
    let rim_lathe = GeomOp::CreaseNormals {
        angle_deg: 35.0,
        inner: Box::new(GeomOp::Lathe {
            profile: vec![
                pt2(bore_r, -hw * 0.25),
                pt2(hub_r, -hw * 0.25),
                pt2(hub_r, -hw * 0.14),
                pt2(barrel_r, -hw * 0.14),
                pt2(barrel_r, -rim_lip_w),
                pt2(r_rim, -rim_lip_w),
                pt2(r_rim, -rim_lip_w * 0.78),
                pt2(barrel_r, -rim_lip_w * 0.72),
                pt2(barrel_r, rim_lip_w * 0.72),
                pt2(r_rim, rim_lip_w * 0.78),
                pt2(r_rim, rim_lip_w),
                pt2(barrel_r, rim_lip_w),
                pt2(barrel_r, hw * 0.14),
                pt2(hub_r, hw * 0.14),
                pt2(hub_r, hub_face_y),
                pt2(bore_r, hub_face_y),
                pt2(bore_r, -hw * 0.25),
            ],
            angle: ScalarInput::Text("360 deg".into()),
            segs: 48,
            cap_ends: true,
        }),
    };
    let rim_recipe = if axis == Axis::Y {
        rim_lathe
    } else {
        GeomOp::Transform {
            inner: Box::new(rim_lathe),
            translation: pt3(0.0, 0.0, 0.0),
            rotation: euler_y_to_axis(axis),
            scale: [1.0, 1.0, 1.0],
        }
    };
    let rim_mesh_id = format!("{id_prefix}_rim_mesh");
    register_mesh(
        store,
        rim_mesh_id.clone(),
        rim_recipe,
        material_rim.map(str::to_string),
        changed_meshes,
        warnings,
    )?;

    // Root rotating wheel node
    let root_id = id_prefix.to_string();
    register_node(
        store,
        root_id.clone(),
        parent.map(str::to_string),
        [0.0; 3],
        ctr,
        [0.0, 0.0, 0.0, 1.0],
        None,
        None,
        changed_nodes,
    )?;

    let tire_node_id = format!("{id_prefix}_tire");
    register_node(
        store,
        tire_node_id.clone(),
        Some(root_id.clone()),
        [0.0; 3],
        [0.0; 3],
        [0.0, 0.0, 0.0, 1.0],
        Some(tire_mesh_id.clone()),
        None,
        changed_nodes,
    )?;

    let rim_node_id = format!("{id_prefix}_rim");
    register_node(
        store,
        rim_node_id.clone(),
        Some(root_id.clone()),
        [0.0; 3],
        [0.0; 3],
        [0.0, 0.0, 0.0, 1.0],
        Some(rim_mesh_id.clone()),
        None,
        changed_nodes,
    )?;

    let mut meshes = vec![tire_mesh_id, rim_mesh_id];
    let mut nodes = vec![root_id.clone(), tire_node_id, rim_node_id];

    if lug_count > 0 {
        let lug_r = (r_rim * 0.048).clamp(0.0025, 0.015);
        let lug_h = (w * 0.08).clamp(0.003, 0.025);
        let lug_mesh_id = format!("{id_prefix}_lug_mesh");
        register_mesh(
            store,
            lug_mesh_id.clone(),
            hex_bolt_recipe(lug_r, lug_h, axis)?,
            material_lug.map(str::to_string),
            changed_meshes,
            warnings,
        )?;
        meshes.push(lug_mesh_id.clone());

        let lug_circle_r = r_rim * 0.23;
        let ax = axis_vec(axis);
        let (u_ax, v_ax) = match axis {
            Axis::Y => (DVec3::X, DVec3::Z),
            Axis::X => (DVec3::Y, DVec3::Z),
            Axis::Z => (DVec3::X, DVec3::Y),
        };
        let lug_y = hub_face_y + CLEARANCE_M;
        for i in 0..lug_count {
            let th = (i as f64 / lug_count as f64) * TAU;
            let p = u_ax * (lug_circle_r * th.cos())
                + v_ax * (lug_circle_r * th.sin())
                + ax * lug_y;
            let q = match axis {
                Axis::Y => DQuat::from_rotation_y(th),
                Axis::X => DQuat::from_rotation_x(th),
                Axis::Z => DQuat::from_rotation_z(th),
            };
            let lid = format!("{id_prefix}_lug_{i}");
            register_node(
                store,
                lid.clone(),
                Some(root_id.clone()),
                [0.0; 3],
                p.to_array(),
                q.to_array(),
                Some(lug_mesh_id.clone()),
                None,
                changed_nodes,
            )?;
            nodes.push(lid);
        }
    }

    Ok(Some(json!({
        "macro": "wheel_assembly",
        "id_prefix": id_prefix,
        "meshes": meshes,
        "nodes": nodes,
    })))
}

fn clevis_rod_quat(dir_raw: DVec3, ax: DVec3) -> RezeResult<DQuat> {
    let dir_plane = (dir_raw - ax * dir_raw.dot(ax))
        .try_normalize()
        .ok_or_else(|| {
            RezeError::invalid("clevis_linkage anchor vector is parallel to pin axis")
        })?;
    let u_x = dir_plane;
    let u_y = ax.cross(u_x).normalize();
    let u_z = u_x.cross(u_y).normalize();
    Ok(DQuat::from_mat3(&DMat3::from_cols(u_x, u_y, u_z)).normalize())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_clevis_linkage(
    store: &mut SceneStore,
    id_prefix: &str,
    parent: Option<&str>,
    anchor_a: &[ScalarInput; 3],
    anchor_b: &[ScalarInput; 3],
    node_a: Option<&str>,
    node_b: Option<&str>,
    offset_a: Option<&[ScalarInput; 3]>,
    offset_b: Option<&[ScalarInput; 3]>,
    axis: Axis,
    rod_radius: &ScalarInput,
    clevis_width: &ScalarInput,
    ear_radius: &ScalarInput,
    pin_radius: &ScalarInput,
    link_length: Option<&ScalarInput>,
    material_rod: Option<&str>,
    material_pin: Option<&str>,
    clip_id: Option<&str>,
    samples: u32,
    rod_node_parent: Option<&str>,
    changed_meshes: &mut Vec<String>,
    changed_nodes: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> RezeResult<Option<serde_json::Value>> {
    validate_prefix_and_mats(store, id_prefix, parent, &[material_rod, material_pin])?;
    let eff_rod_parent = rod_node_parent.or(parent);
    if let Some(rp) = eff_rod_parent {
        if !store.state.nodes.contains_key(rp) {
            return Err(RezeError::not_found(format!(
                "rod_node_parent '{rp}' not found"
            )));
        }
    }
    if let Some(na) = node_a {
        if !store.state.nodes.contains_key(na) {
            return Err(RezeError::not_found(format!("node_a '{na}' not found")));
        }
    }
    if let Some(nb) = node_b {
        if !store.state.nodes.contains_key(nb) {
            return Err(RezeError::not_found(format!("node_b '{nb}' not found")));
        }
    }

    let a_in = parse_vec3_len(anchor_a)?;
    let b_in = parse_vec3_len(anchor_b)?;
    let rod_r = rod_radius.as_length_m()?;
    let cw = clevis_width.as_length_m()?;
    let ear_r = ear_radius.as_length_m()?;
    let pin_r = pin_radius.as_length_m()?;

    if rod_r <= 0.0005 || cw <= 0.002 || pin_r <= 0.0005 {
        return Err(RezeError::invalid(
            "clevis_linkage requires rod_radius > 0.5 mm, clevis_width > 2 mm, pin_radius > 0.5 mm",
        ));
    }
    let bore_r = bore_circumradius(pin_r, 24);
    if ear_r <= bore_r + 0.0015 {
        return Err(RezeError::invalid(
            "clevis_linkage ear_radius must exceed bore_circumradius(pin_radius) + 1.5 mm",
        ));
    }

    let ear_t = (cw * 0.24)
        .min((cw - 2.0 * CLEARANCE_M - 0.0006) * 0.5)
        .max(0.0005);
    let inner_gap = cw - 2.0 * ear_t;
    if inner_gap < 2.0 * CLEARANCE_M + 0.0004 {
        return Err(RezeError::invalid(
            "clevis_linkage clevis_width too narrow for lug + 0.65 mm clearance",
        ));
    }
    let lug_w = (inner_gap - 2.0 * CLEARANCE_M).clamp(0.0004, cw);

    let world_mats_rest = store.compute_world_matrices();
    let parent_wm_rest = parent
        .and_then(|p| world_mats_rest.get(p).copied())
        .unwrap_or(DMat4::IDENTITY);
    let rod_parent_wm_rest = eff_rod_parent
        .and_then(|p| world_mats_rest.get(p).copied())
        .unwrap_or(DMat4::IDENTITY);
    let a_rest_world = parent_wm_rest.transform_point3(DVec3::from_array(a_in));
    let b_rest_world = parent_wm_rest.transform_point3(DVec3::from_array(b_in));
    let a_rest_local = rod_parent_wm_rest.inverse().transform_point3(a_rest_world);
    let b_rest_local = rod_parent_wm_rest.inverse().transform_point3(b_rest_world);

    let rest_delta = b_rest_local - a_rest_local;
    let rest_dist = rest_delta.length();
    let eff_link_len = match link_length {
        Some(ll) => ll.as_length_m()?,
        None => rest_dist,
    };
    if !eff_link_len.is_finite() || eff_link_len < 2.0 * ear_r + 0.001 {
        return Err(RezeError::invalid(
            "clevis_linkage link_length must be >= 2 * ear_radius + 1 mm",
        ));
    }
    let tol = (eff_link_len * 0.01).max(0.001);
    if (rest_dist - eff_link_len).abs() > tol {
        return Err(RezeError::invalid(format!(
            "clevis_linkage rest distance {:.6} m violates link_length {:.6} m (tol {:.6} m)",
            rest_dist, eff_link_len, tol
        )));
    }
    let ax = axis_vec(axis);
    let rest_oop = rest_delta.dot(ax).abs();
    if rest_oop > tol {
        return Err(RezeError::invalid(format!(
            "clevis_linkage rest out-of-plane deviation {:.6} m exceeds tol {:.6} m",
            rest_oop, tol
        )));
    }
    let q_rest = clevis_rod_quat(rest_delta, ax)?;

    let rod_mesh_id = format!("{id_prefix}_rod_mesh");
    let pin_mesh_id = format!("{id_prefix}_pin_mesh");
    let rod_node_id = format!("{id_prefix}_rod");
    let pin_a_id = format!("{id_prefix}_pin_a");
    let pin_b_id = format!("{id_prefix}_pin_b");
    for mid in [&rod_mesh_id, &pin_mesh_id] {
        if store.state.meshes.contains_key(mid) {
            return Err(RezeError::duplicate(format!("duplicate id '{mid}'")));
        }
    }
    for nid in [&rod_node_id, &pin_a_id, &pin_b_id] {
        if store.state.nodes.contains_key(nid) {
            return Err(RezeError::duplicate(format!("duplicate id '{nid}'")));
        }
    }

    // Validate full animated stroke BEFORE mutating scene or clip
    let n_samples = samples.max(2) as usize;
    let mut anim_tracks: Option<(Vec<ClipKeyframe>, Vec<ClipKeyframe>)> = None;
    if let Some(cid) = clip_id {
        let clip = store
            .state
            .clips
            .get(cid)
            .ok_or_else(|| RezeError::not_found(format!("clip '{cid}' not found")))?
            .clone();
        let off_a = match offset_a {
            Some(o) => DVec3::from_array(parse_vec3_len(o)?),
            None => DVec3::ZERO,
        };
        let off_b = match offset_b {
            Some(o) => DVec3::from_array(parse_vec3_len(o)?),
            None => DVec3::ZERO,
        };
        let mut trans_kfs = Vec::with_capacity(n_samples);
        let mut rot_kfs = Vec::with_capacity(n_samples);
        let mut prev_q: Option<DQuat> = None;

        for k in 0..n_samples {
            let t_k = (k as f64 / (n_samples - 1) as f64) * clip.duration_s;
            let wm_t = crate::ik::compute_posed_world_mats_for_clip(&store.state, Some(&clip), t_k);
            let parent_wm_t = parent
                .and_then(|p| wm_t.get(p).copied())
                .unwrap_or(DMat4::IDENTITY);
            let rod_parent_wm_t = eff_rod_parent
                .and_then(|p| wm_t.get(p).copied())
                .unwrap_or(DMat4::IDENTITY);

            let a_world_t = match node_a {
                Some(na) => wm_t
                    .get(na)
                    .copied()
                    .unwrap_or(DMat4::IDENTITY)
                    .transform_point3(off_a),
                None => parent_wm_t.transform_point3(DVec3::from_array(a_in)),
            };
            let b_world_t = match node_b {
                Some(nb) => wm_t
                    .get(nb)
                    .copied()
                    .unwrap_or(DMat4::IDENTITY)
                    .transform_point3(off_b),
                None => parent_wm_t.transform_point3(DVec3::from_array(b_in)),
            };

            let a_local_t = rod_parent_wm_t.inverse().transform_point3(a_world_t);
            let b_local_t = rod_parent_wm_t.inverse().transform_point3(b_world_t);
            let delta_t = b_local_t - a_local_t;
            let dist_t = delta_t.length();

            if (dist_t - eff_link_len).abs() > tol {
                return Err(RezeError::invalid(format!(
                    "clevis_linkage rigid length violated at t={t_k:.4}s: |b-a|={dist_t:.6}m vs link_length={eff_link_len:.6}m (tol={tol:.6}m)"
                )));
            }
            let oop_t = delta_t.dot(ax).abs();
            if oop_t > tol {
                return Err(RezeError::invalid(format!(
                    "clevis_linkage out-of-plane deviation at t={t_k:.4}s: {oop_t:.6}m > tol {tol:.6}m"
                )));
            }

            let mut q_t = clevis_rod_quat(delta_t, ax)?;
            if let Some(pq) = prev_q {
                if pq.dot(q_t) < 0.0 {
                    q_t = -q_t;
                }
            }
            prev_q = Some(q_t);

            let t_arr = [
                normalize_f64(a_local_t.x)?,
                normalize_f64(a_local_t.y)?,
                normalize_f64(a_local_t.z)?,
            ];
            let q_arr = normalize_quat(q_t.to_array())?;
            trans_kfs.push(ClipKeyframe {
                time_s: t_k,
                value: t_arr.to_vec(),
            });
            rot_kfs.push(ClipKeyframe {
                time_s: t_k,
                value: q_arr.to_vec(),
            });
        }
        anim_tracks = Some((trans_kfs, rot_kfs));
    }

    // Build canonical rod mesh: anchor_a at (0,0,0), anchor_b at (eff_link_len,0,0), pin bore along Z
    let tang_ext = (ear_r * 0.98).max(bore_r + 0.0008);
    let ear_bevel = (ear_t * 0.14)
        .min((ear_r - bore_r) * 0.18)
        .min(bore_r * 0.07)
        .max(0.00025);
    let ear_prof = GeomOp::ExtrudeProfilePro {
        outer: clevis_ear_outer_2d(ear_r, tang_ext, 16),
        holes: vec![circle_ring_2d(bore_r, 24, false)],
        depth: s(ear_t),
        rim_bevel: Some(s(ear_bevel)),
        bevel_segs: 1,
        origin: OriginMode::Center,
    };
    let ear_z = inner_gap * 0.5 + ear_t * 0.5;
    let ear_l = GeomOp::Transform {
        inner: Box::new(ear_prof.clone()),
        translation: pt3(0.0, 0.0, -ear_z),
        rotation: [s(0.0), s(0.0), s(std::f64::consts::PI)],
        scale: [1.0, 1.0, 1.0],
    };
    let ear_r_part = GeomOp::Transform {
        inner: Box::new(ear_prof),
        translation: pt3(0.0, 0.0, ear_z),
        rotation: [s(0.0), s(0.0), s(std::f64::consts::PI)],
        scale: [1.0, 1.0, 1.0],
    };

    let lug_bevel = (lug_w * 0.14)
        .min((ear_r - bore_r) * 0.18)
        .min(bore_r * 0.07)
        .max(0.0002);
    let lug_part = GeomOp::Transform {
        inner: Box::new(GeomOp::ExtrudeProfilePro {
            outer: clevis_ear_outer_2d(ear_r, tang_ext, 16),
            holes: vec![circle_ring_2d(bore_r, 24, false)],
            depth: s(lug_w),
            rim_bevel: Some(s(lug_bevel)),
            bevel_segs: 1,
            origin: OriginMode::Center,
        }),
        translation: pt3(eff_link_len, 0.0, 0.0),
        rotation: [s(0.0), s(0.0), s(0.0)],
        scale: [1.0, 1.0, 1.0],
    };

    let mut rod_parts = vec![ear_l, ear_r_part, lug_part];
    let span_start = tang_ext + 0.00005;
    let span_end = eff_link_len - tang_ext - 0.00005;
    let mid_len = span_end - span_start;
    let shaft_r = rod_r.min(ear_r * 0.9);
    if mid_len > 0.006 {
        let collar_w = dimension(mid_len * 0.22, 0.002, ear_r * 0.6, "clevis collar")?;
        let collar_h = (shaft_r * 2.0).max(ear_r * 1.4).min(ear_r * 2.0);
        let collar_bev = (collar_w * 0.16).min(0.001);
        rod_parts.push(GeomOp::BoxPro {
            w: s(collar_w),
            h: s(collar_h),
            d: s(cw),
            segs: [1, 1, 1],
            corner_radii: None,
            rim_bevel: Some(s(collar_bev)),
            origin: OriginMode::Center,
        });
        // Translate collar to span_start + collar_w * 0.5
        let collar = rod_parts.pop().expect("collar");
        rod_parts.push(GeomOp::Transform {
            inner: Box::new(collar),
            translation: pt3(span_start + collar_w * 0.5, 0.0, 0.0),
            rotation: [s(0.0), s(0.0), s(0.0)],
            scale: [1.0, 1.0, 1.0],
        });

        let shaft_start = span_start + collar_w + 0.00005;
        let shaft_len = span_end - shaft_start;
        if shaft_len > 0.0005 {
            rod_parts.push(GeomOp::Transform {
                inner: Box::new(GeomOp::CylinderPro {
                    r: s(shaft_r),
                    h: s(shaft_len),
                    segs: 20,
                    origin: OriginMode::Center,
                }),
                translation: pt3((shaft_start + span_end) * 0.5, 0.0, 0.0),
                rotation: [s(0.0), s(0.0), s(-FRAC_PI_2)],
                scale: [1.0, 1.0, 1.0],
            });
        }
    } else if mid_len > 0.0002 {
        rod_parts.push(GeomOp::Transform {
            inner: Box::new(GeomOp::BoxPro {
                w: s(mid_len),
                h: s((shaft_r * 2.0).min(ear_r * 1.8)),
                d: s(lug_w),
                segs: [1, 1, 1],
                corner_radii: None,
                rim_bevel: None,
                origin: OriginMode::Center,
            }),
            translation: pt3((span_start + span_end) * 0.5, 0.0, 0.0),
            rotation: [s(0.0), s(0.0), s(0.0)],
            scale: [1.0, 1.0, 1.0],
        });
    }

    let rod_recipe = GeomOp::UnwrapUv {
        inner: Box::new(GeomOp::Merge { ops: rod_parts }),
        angle_threshold_deg: 45.0,
        tex_size: 512,
        padding_px: 4,
        hidden: false,
        marked: false,
    };
    register_mesh(
        store,
        rod_mesh_id.clone(),
        rod_recipe,
        material_rod.map(str::to_string),
        changed_meshes,
        warnings,
    )?;

    // Chamfered pin along local Z with retaining end-caps outside +/- (cw/2 + CLEARANCE_M)
    let cap_in_half = cw * 0.5 + CLEARANCE_M;
    let cap_h = (pin_r * 0.45).clamp(0.0015, 0.008);
    let total_pin_len = 2.0 * (cap_in_half + cap_h);
    let cap_r = (pin_r + (ear_r - bore_r).min(pin_r * 0.45).max(0.0012)).min(ear_r * 0.92);
    let cap_bevel = (cap_h * 0.35).min((cap_r - pin_r) * 0.5);
    let pin_lathe = GeomOp::Lathe {
        profile: vec![
            pt2(0.0, -total_pin_len * 0.5),
            pt2((cap_r - cap_bevel).max(pin_r), -total_pin_len * 0.5),
            pt2(cap_r, -total_pin_len * 0.5 + cap_bevel),
            pt2(cap_r, -cap_in_half),
            pt2(pin_r, -cap_in_half),
            pt2(pin_r, cap_in_half),
            pt2(cap_r, cap_in_half),
            pt2(cap_r, total_pin_len * 0.5 - cap_bevel),
            pt2((cap_r - cap_bevel).max(pin_r), total_pin_len * 0.5),
            pt2(0.0, total_pin_len * 0.5),
            pt2(0.0, -total_pin_len * 0.5),
        ],
        angle: ScalarInput::Text("360 deg".into()),
        segs: 24,
        cap_ends: true,
    };
    let pin_recipe = GeomOp::UnwrapUv {
        inner: Box::new(GeomOp::Transform {
            inner: Box::new(pin_lathe),
            translation: pt3(0.0, 0.0, 0.0),
            rotation: [s(FRAC_PI_2), s(0.0), s(0.0)],
            scale: [1.0, 1.0, 1.0],
        }),
        angle_threshold_deg: 45.0,
        tex_size: 512,
        padding_px: 4,
        hidden: false,
        marked: false,
    };
    register_mesh(
        store,
        pin_mesh_id.clone(),
        pin_recipe,
        material_pin.map(str::to_string),
        changed_meshes,
        warnings,
    )?;

    register_node(
        store,
        rod_node_id.clone(),
        eff_rod_parent.map(str::to_string),
        [0.0; 3],
        a_rest_local.to_array(),
        q_rest.to_array(),
        Some(rod_mesh_id.clone()),
        None,
        changed_nodes,
    )?;
    register_node(
        store,
        pin_a_id.clone(),
        Some(rod_node_id.clone()),
        [0.0; 3],
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
        Some(pin_mesh_id.clone()),
        None,
        changed_nodes,
    )?;
    register_node(
        store,
        pin_b_id.clone(),
        Some(rod_node_id.clone()),
        [0.0; 3],
        [eff_link_len, 0.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
        Some(pin_mesh_id.clone()),
        None,
        changed_nodes,
    )?;

    if let (Some(cid), Some((trans_kfs, rot_kfs))) = (clip_id, anim_tracks) {
        if let Some(clip) = store.state.clips.get_mut(cid) {
            clip.tracks.retain(|tr| {
                !(tr.node_id == rod_node_id
                    && matches!(tr.path, ClipPath::Translation | ClipPath::Rotation))
            });
            clip.tracks.push(ClipTrack {
                node_id: rod_node_id.clone(),
                path: ClipPath::Translation,
                interpolation: ClipInterpolation::Linear,
                keyframes: trans_kfs,
            });
            clip.tracks.push(ClipTrack {
                node_id: rod_node_id.clone(),
                path: ClipPath::Rotation,
                interpolation: ClipInterpolation::Linear,
                keyframes: rot_kfs,
            });
        }
    }

    Ok(Some(json!({
        "macro": "clevis_linkage",
        "id_prefix": id_prefix,
        "link_length_m": normalize_f64(eff_link_len)?,
        "meshes": [rod_mesh_id, pin_mesh_id],
        "nodes": [rod_node_id, pin_a_id, pin_b_id],
        "clip_id": clip_id,
        "samples": if clip_id.is_some() { Some(n_samples) } else { None },
    })))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_route_cable(
    store: &mut SceneStore,
    id_prefix: &str,
    parent: Option<&str>,
    path: &[[ScalarInput; 3]],
    radius: &ScalarInput,
    min_bend_radius: Option<&ScalarInput>,
    radial_segs: u32,
    curve_samples: u32,
    clip_positions_t: &[f64],
    add_fittings: bool,
    add_clips: bool,
    material_hose: Option<&str>,
    material_fitting: Option<&str>,
    material_clip: Option<&str>,
    changed_meshes: &mut Vec<String>,
    changed_nodes: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> RezeResult<Option<serde_json::Value>> {
    validate_prefix_and_mats(
        store,
        id_prefix,
        parent,
        &[material_hose, material_fitting, material_clip],
    )?;
    let hose_r = radius.as_length_m()?;
    let mbr = match min_bend_radius {
        Some(v) => Some(v.as_length_m()?),
        None => None,
    };
    let spine = reze_geom::sweep::build_cable_spine(
        path,
        hose_r,
        mbr,
        curve_samples,
        add_fittings,
    )?;

    let spine_pts: Vec<[ScalarInput; 3]> = spine
        .points
        .iter()
        .map(|p| pt3(p.x, p.y, p.z))
        .collect();
    let hose_recipe = GeomOp::Tube {
        path: spine_pts,
        radii: vec![s(hose_r)],
        radial_segs: radial_segs.max(6),
        cap_ends: true,
    };
    let hose_mesh_id = format!("{id_prefix}_hose_mesh");
    register_mesh(
        store,
        hose_mesh_id.clone(),
        hose_recipe,
        material_hose.map(str::to_string),
        changed_meshes,
        warnings,
    )?;

    let root_id = id_prefix.to_string();
    register_node(
        store,
        root_id.clone(),
        parent.map(str::to_string),
        [0.0; 3],
        [0.0; 3],
        [0.0, 0.0, 0.0, 1.0],
        None,
        None,
        changed_nodes,
    )?;

    let hose_node_id = format!("{id_prefix}_hose");
    register_node(
        store,
        hose_node_id.clone(),
        Some(root_id.clone()),
        [0.0; 3],
        [0.0; 3],
        [0.0, 0.0, 0.0, 1.0],
        Some(hose_mesh_id.clone()),
        None,
        changed_nodes,
    )?;

    let mut meshes = vec![hose_mesh_id];
    let mut nodes = vec![root_id.clone(), hose_node_id];

    if add_fittings {
        let c_len = spine.fitting_len;
        let r_in = bore_circumradius(hose_r, 24);
        let r_mid = r_in + (hose_r * 0.55).max(0.0022);
        let r_nut = r_mid + (hose_r * 0.32).max(0.0014);
        let bev = (r_nut - r_mid).min(c_len * 0.12).max(0.0004);
        let hex_h = c_len * 0.44;

        let sleeve = GeomOp::Lathe {
            profile: vec![
                pt2(r_in, hex_h),
                pt2(r_mid, hex_h),
                pt2(r_mid, c_len - bev),
                pt2((r_mid - bev).max(r_in + 0.0005), c_len),
                pt2(r_in, c_len),
                pt2(r_in, hex_h),
            ],
            angle: ScalarInput::Text("360 deg".into()),
            segs: 24,
            cap_ends: true,
        };
        let hex_outer: Vec<[ScalarInput; 2]> = (0..6)
            .map(|i| {
                let th = (i as f64 / 6.0) * TAU;
                pt2(r_nut * th.cos(), r_nut * th.sin())
            })
            .collect();
        let hex_collar = GeomOp::Transform {
            inner: Box::new(GeomOp::ExtrudeProfilePro {
                outer: hex_outer,
                holes: vec![circle_ring_2d(r_in, 24, false)],
                depth: s(hex_h),
                rim_bevel: Some(s(bev.min(hex_h * 0.25))),
                bevel_segs: 1,
                origin: OriginMode::Center,
            }),
            translation: pt3(0.0, hex_h * 0.5, 0.0),
            rotation: [s(-FRAC_PI_2), s(0.0), s(0.0)],
            scale: [1.0, 1.0, 1.0],
        };
        let fitting_recipe = GeomOp::Merge {
            ops: vec![sleeve, hex_collar],
        };
        let fitting_mesh_id = format!("{id_prefix}_fitting_mesh");
        register_mesh(
            store,
            fitting_mesh_id.clone(),
            fitting_recipe,
            material_fitting.map(str::to_string),
            changed_meshes,
            warnings,
        )?;
        meshes.push(fitting_mesh_id.clone());

        let n_pts = spine.points.len();
        let q_start = reze_geom::sweep::quat_from_y_to(spine.frames[0].0);
        let q_end = reze_geom::sweep::quat_from_y_to(-spine.frames[n_pts - 1].0);

        let f_start_id = format!("{id_prefix}_fitting_start");
        register_node(
            store,
            f_start_id.clone(),
            Some(root_id.clone()),
            [0.0; 3],
            spine.points[0].to_array(),
            q_start.to_array(),
            Some(fitting_mesh_id.clone()),
            None,
            changed_nodes,
        )?;
        nodes.push(f_start_id);

        let f_end_id = format!("{id_prefix}_fitting_end");
        register_node(
            store,
            f_end_id.clone(),
            Some(root_id.clone()),
            [0.0; 3],
            spine.points[n_pts - 1].to_array(),
            q_end.to_array(),
            Some(fitting_mesh_id),
            None,
            changed_nodes,
        )?;
        nodes.push(f_end_id);
    }

    let mut resolved_ts = Vec::new();
    if add_clips {
        resolved_ts = reze_geom::sweep::resolve_cable_clip_ts(
            clip_positions_t,
            spine.total_len,
            spine.fitting_len,
            hose_r,
            add_fittings,
        )?;
        let clip_w = (hose_r * 1.4).clamp(0.008, 0.022);
        let defl = (clip_w * 0.5).powi(2) / (2.0 * spine.eff_min_bend);
        let r_clip_in = bore_circumradius(hose_r + defl + 0.0002, 24);
        let r_clip_out = r_clip_in + (hose_r * 0.45).max(0.002);
        let tab_x = r_clip_out + (hose_r * 1.2).max(0.008);
        let tab_y = r_clip_out * 0.55;
        let bolt_r = (tab_y * 0.42).clamp(0.0015, 0.005);

        let mut clip_outer: Vec<[ScalarInput; 2]> = Vec::new();
        for i in 0..=20 {
            let th = (i as f64 / 20.0) * (TAU - 1.16) + 0.58;
            clip_outer.push(pt2(r_clip_out * th.cos(), r_clip_out * th.sin()));
        }
        clip_outer.push(pt2(tab_x, -tab_y));
        clip_outer.push(pt2(tab_x, tab_y));

        let tab_cx = (r_clip_out + tab_x) * 0.5;
        let bolt_hole: Vec<[ScalarInput; 2]> = (0..12)
            .map(|i| {
                let th = -(i as f64 / 12.0) * TAU;
                pt2(tab_cx + bolt_r * th.cos(), bolt_r * th.sin())
            })
            .collect();

        let clip_recipe = GeomOp::ProfileFillet {
            outer: clip_outer,
            holes: vec![circle_ring_2d(r_clip_in, 24, false), bolt_hole],
            radius: s((hose_r * 0.3).clamp(0.001, 0.004)),
            fillet_segs: 2,
            depth: s(clip_w),
            rim_bevel: Some(s((clip_w * 0.12).min(0.0012))),
            bevel_segs: 1,
            origin: OriginMode::Center,
        };
        let clip_mesh_id = format!("{id_prefix}_clip_mesh");
        register_mesh(
            store,
            clip_mesh_id.clone(),
            clip_recipe,
            material_clip.map(str::to_string),
            changed_meshes,
            warnings,
        )?;
        meshes.push(clip_mesh_id.clone());

        for (ci, &t) in resolved_ts.iter().enumerate() {
            let (p, tv, nv, bv) = spine.sample_at_t(t);
            let q = DQuat::from_mat3(&DMat3::from_cols(nv, bv, tv)).normalize();
            let cid = format!("{id_prefix}_clip_{ci}");
            register_node(
                store,
                cid.clone(),
                Some(root_id.clone()),
                [0.0; 3],
                p.to_array(),
                q.to_array(),
                Some(clip_mesh_id.clone()),
                None,
                changed_nodes,
            )?;
            nodes.push(cid);
        }
    }

    Ok(Some(json!({
        "macro": "route_cable",
        "id_prefix": id_prefix,
        "meshes": meshes,
        "nodes": nodes,
        "clip_t": resolved_ts,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reze_protocol::{parse_wire_request, Request};

    #[test]
    fn all_six_joinery_macros_build_manifold_zero_self_clash_parts() {
        let mut store = SceneStore::new();
        assert!(store
            .apply(Request::PbrPreset {
                id: "steel".into(),
                preset: "steel".into(),
                base_color: None,
            })
            .ok);
        assert!(store
            .apply(Request::PbrPreset {
                id: "brass".into(),
                preset: "brass".into(),
                base_color: None,
            })
            .ok);

        let lines = [
            r#"{"op":"hinge_assembly","id_prefix":"hg","pivot":[0,0.2,0],"axis":"x","width":"40 mm","ear_radius":"14 mm","pin_radius":"5 mm","material_ear":"steel","material_pin":"brass","create_hinge_node":true}"#,
            r#"{"op":"trunnion_mount","id_prefix":"tr","center":[0.2,0.2,0],"span":"60 mm","axis":"x","shaft_radius":"6 mm","collar_radius":"10 mm","bearing_width":"12 mm","material_shaft":"steel","material_cap":"brass"}"#,
            r#"{"op":"recessed_bezel","id_prefix":"bz","translation":[-0.2,0.2,0],"outer_radius":"25 mm","inner_radius":"18 mm","depth":"12 mm","material_bezel":"steel","material_optic":"brass"}"#,
            r#"{"op":"bolted_flange","id_prefix":"bf","center":[0,0,0],"axis":"y","outer_radius":"95 mm","inner_radius":"20 mm","thickness":"20 mm","bolt_circle_radius":"78 mm","bolt_radius":"6 mm","bolt_height":"8 mm","bolt_count":8,"material_flange":"steel","material_bolt":"brass"}"#,
            r#"{"op":"coiled_hose","id_prefix":"ch","start":[0.4,0.1,0],"end":[0.4,0.3,0.15],"coil_radius":"12 mm","wire_radius":"3 mm","turns":5,"add_couplers":true,"material_hose":"steel","material_coupler":"brass"}"#,
            r#"{"op":"wheel_assembly","id_prefix":"wh","center":[-0.5,0.5,0],"axis":"x","tire_radius":"260 mm","rim_radius":"150 mm","width":"160 mm","lug_count":6,"material_tire":"steel","material_rim":"brass","material_lug":"steel"}"#,
        ];

        for line in lines {
            let parsed = parse_wire_request(line).unwrap();
            let resp = store.apply_wire(parsed);
            assert!(resp.ok, "macro failed for {line}: {:?}", resp.message);
        }

        // Check zero self-clashes between subparts within each macro
        let pairs = [
            ("hg_ear_l", "hg_pin"),
            ("hg_ear_r", "hg_pin"),
            ("hg_ear_l", "hg_hinge"),
            ("hg_hinge", "hg_pin"),
            ("tr_shaft_l", "tr_cap_l"),
            ("tr_shaft_r", "tr_cap_r"),
            ("bz_bezel", "bz_optic"),
            ("bf_flange", "bf_bolt_0"),
            ("ch_hose", "ch_coupler_start"),
            ("ch_hose", "ch_coupler_end"),
            ("wh_tire", "wh_rim"),
            ("wh_rim", "wh_lug_0"),
        ];
        for (a, b) in pairs {
            let qc = store.apply(Request::QueryClearance {
                a: a.into(),
                b: b.into(),
                clip_id: None,
                time_s: None,
            });
            assert!(qc.ok, "query_clearance {a} vs {b} failed: {:?}", qc.message);
            let d = qc.data.unwrap();
            assert_eq!(
                d["interpenetrating"], false,
                "unexpected self-clash between {a} and {b}: {d}"
            );
            let gap_mm = d["gap_mm"].as_f64().unwrap();
            assert!(
                gap_mm >= 0.45,
                "expected >= 0.5 mm clearance between {a} and {b}, got {gap_mm} mm"
            );
        }
    }

    #[test]
    fn route_cable_macro_builds_manifold_zero_clash_hose_fittings_and_clips() {
        let mut store = SceneStore::new();
        for id in ["rubber", "brass", "steel"] {
            assert!(store
                .apply(Request::PbrPreset {
                    id: id.into(),
                    preset: id.into(),
                    base_color: None,
                })
                .ok);
        }

        let wire = r#"{"op":"route_cable","id_prefix":"rc","path":[[0.0,0.0,0.0],[0.0,0.35,0.0],[0.35,0.35,0.15]],"radius":"9 mm","min_bend_radius":"50 mm","clip_positions_t":[0.35,0.72],"material_hose":"rubber","material_fitting":"brass","material_clip":"steel"}"#;
        let parsed = parse_wire_request(wire).unwrap();
        let resp = store.apply_wire(parsed);
        assert!(resp.ok, "route_cable failed: {:?}", resp.message);

        // Verify separate hose, fitting, and clip meshes with distinct materials
        assert_eq!(store.state.meshes["rc_hose_mesh"].material_id.as_deref(), Some("rubber"));
        assert_eq!(store.state.meshes["rc_fitting_mesh"].material_id.as_deref(), Some("brass"));
        assert_eq!(store.state.meshes["rc_clip_mesh"].material_id.as_deref(), Some("steel"));

        for m_id in ["rc_hose_mesh", "rc_fitting_mesh", "rc_clip_mesh"] {
            let m = &store.state.meshes[m_id];
            assert!(m.data.closed, "{m_id} must be closed");
            assert!(m.data.signed_volume() > 0.0, "{m_id} must have positive volume");
        }

        // Verify zero clash (>= 0.5 mm clearance) between hose, fittings, and clips
        for (a, b) in [
            ("rc_hose", "rc_fitting_start"),
            ("rc_hose", "rc_fitting_end"),
            ("rc_hose", "rc_clip_0"),
            ("rc_hose", "rc_clip_1"),
            ("rc_fitting_start", "rc_clip_0"),
            ("rc_fitting_end", "rc_clip_1"),
        ] {
            let qc = store.apply(Request::QueryClearance {
                a: a.into(),
                b: b.into(),
                clip_id: None,
                time_s: None,
            });
            assert!(qc.ok, "query_clearance {a} vs {b} failed: {:?}", qc.message);
            let d = qc.data.unwrap();
            assert_eq!(d["interpenetrating"], false, "clash between {a} and {b}: {d}");
            let gap_mm = d["gap_mm"].as_f64().unwrap();
            assert!(
                gap_mm >= 0.5,
                "expected >= 0.5 mm gap between {a} and {b}, got {gap_mm} mm"
            );
        }

        // Also test auto-spaced clips (clip_positions_t omitted)
        let wire_auto = r#"{"op":"route_cable","id_prefix":"rc2","path":[[0,0,0],[0,0.4,0],[0.3,0.5,0.2]],"radius":"8 mm","min_bend_radius":"45 mm","material_hose":"rubber","material_fitting":"brass","material_clip":"steel"}"#;
        let resp2 = store.apply_wire(parse_wire_request(wire_auto).unwrap());
        assert!(resp2.ok, "route_cable auto clips failed: {:?}", resp2.message);
        for (a, b) in [
            ("rc2_hose", "rc2_clip_0"),
            ("rc2_hose", "rc2_clip_1"),
            ("rc2_hose", "rc2_fitting_start"),
            ("rc2_hose", "rc2_fitting_end"),
        ] {
            let qc = store.apply(Request::QueryClearance {
                a: a.into(),
                b: b.into(),
                clip_id: None,
                time_s: None,
            });
            assert!(qc.ok, "query_clearance {a} vs {b} failed: {:?}", qc.message);
            let d = qc.data.unwrap();
            assert_eq!(d["interpenetrating"], false, "clash between {a} and {b}: {d}");
            assert!(d["gap_mm"].as_f64().unwrap() >= 0.5);
        }
    }
}
