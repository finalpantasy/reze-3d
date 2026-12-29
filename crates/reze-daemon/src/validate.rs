use reze_ops::GeomOp;
use reze_protocol::{parse_wire_request, JointInput, Request, RotationInput};
use reze_scene::reze_expr;
use reze_types::{ClipPath, ClipTrack, ErrorCode, ScalarInput};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::time::Instant;

#[derive(Debug, Clone, Serialize)]
pub struct LintError {
    pub line: usize,
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LintWarning {
    pub line: usize,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
struct SymTable {
    textures: BTreeSet<String>,
    materials: BTreeSet<String>,
    meshes: BTreeSet<String>,
    nodes: BTreeMap<String, Option<String>>,
    skeletons: BTreeMap<String, BTreeSet<String>>,
    clips: BTreeSet<String>,
    params: BTreeMap<String, Value>,
    used_textures: BTreeSet<String>,
    used_materials: BTreeSet<String>,
    used_meshes: BTreeSet<String>,
    dynamic_scene_state: bool,
}

impl SymTable {
    fn check_ref(
        &self,
        kind: &str,
        id: &str,
        line: usize,
        strict_refs: bool,
        errors: &mut Vec<LintError>,
        warnings: &mut Vec<LintWarning>,
    ) -> bool {
        let found = match kind {
            "texture" => self.textures.contains(id),
            "material" => self.materials.contains(id),
            "mesh" => self.meshes.contains(id),
            "node" => self.nodes.contains_key(id),
            "skeleton" => self.skeletons.contains_key(id),
            "clip" => self.clips.contains(id),
            _ => false,
        };
        if found {
            return true;
        }
        if self.dynamic_scene_state && !strict_refs {
            warnings.push(LintWarning {
                line,
                message: format!(
                    "dynamic scene state from import_glb/load_scene: unresolved {kind} '{id}'"
                ),
            });
            false
        } else {
            errors.push(LintError {
                line,
                code: ErrorCode::NotFound,
                message: format!("{kind} '{id}' not found"),
            });
            false
        }
    }

    fn check_node_or_joint_ref(
        &self,
        target: &str,
        line: usize,
        strict_refs: bool,
        errors: &mut Vec<LintError>,
        warnings: &mut Vec<LintWarning>,
    ) {
        if let Some((sid, jname)) = target.split_once("::") {
            let ok = self
                .skeletons
                .get(sid)
                .map(|js| js.contains(jname))
                .unwrap_or(false);
            if !ok {
                if self.dynamic_scene_state && !strict_refs {
                    warnings.push(LintWarning {
                        line,
                        message: format!(
                            "dynamic scene state from import_glb/load_scene: unresolved joint '{target}'"
                        ),
                    });
                } else {
                    errors.push(LintError {
                        line,
                        code: ErrorCode::NotFound,
                        message: format!("unknown node or joint '{target}'"),
                    });
                }
            }
        } else {
            self.check_ref("node", target, line, strict_refs, errors, warnings);
        }
    }

    fn check_dup(
        &self,
        kind: &str,
        id: &str,
        line: usize,
        errors: &mut Vec<LintError>,
    ) -> bool {
        let exists = match kind {
            "texture" => self.textures.contains(id),
            "material" => self.materials.contains(id),
            "mesh" => self.meshes.contains(id),
            "node" => self.nodes.contains_key(id),
            "skeleton" => self.skeletons.contains_key(id),
            "clip" => self.clips.contains(id),
            _ => false,
        };
        if exists {
            errors.push(LintError {
                line,
                code: ErrorCode::DuplicateId,
                message: format!("duplicate {kind} id '{id}'"),
            });
            true
        } else {
            false
        }
    }

    fn would_create_cycle(&self, child: &str, parent: Option<&str>) -> bool {
        let mut cur = parent;
        let mut steps = 0usize;
        let limit = self.nodes.len() + 2;
        while let Some(pid) = cur {
            if pid == child {
                return true;
            }
            steps += 1;
            if steps > limit {
                return true;
            }
            cur = self.nodes.get(pid).and_then(|p| p.as_deref());
        }
        false
    }

    fn delete_node_cascade(&mut self, root_id: &str) {
        let mut to_remove = vec![root_id.to_string()];
        let mut idx = 0;
        while idx < to_remove.len() {
            let cur = to_remove[idx].clone();
            for (nid, parent) in &self.nodes {
                if parent.as_deref() == Some(cur.as_str()) && !to_remove.contains(nid) {
                    to_remove.push(nid.clone());
                }
            }
            idx += 1;
        }
        for nid in to_remove {
            self.nodes.remove(&nid);
        }
    }
}

fn check_vec3_len(v: &[ScalarInput; 3]) -> Result<(), (ErrorCode, String)> {
    for s in v {
        s.as_length_m().map_err(|e| (e.code, e.message))?;
    }
    Ok(())
}

fn check_rot(r: Option<&RotationInput>) -> Result<(), (ErrorCode, String)> {
    match r {
        None => Ok(()),
        Some(RotationInput::Quat(q)) => {
            reze_types::units::normalize_quat(*q).map_err(|e| (e.code, e.message))?;
            Ok(())
        }
        Some(RotationInput::Euler(e)) => {
            for a in e {
                a.as_angle_rad().map_err(|er| (er.code, er.message))?;
            }
            Ok(())
        }
        Some(RotationInput::AxisAngle { axis, angle }) => {
            let rad = angle.as_angle_rad().map_err(|e| (e.code, e.message))?;
            reze_types::units::axis_angle_to_quat(*axis, rad).map_err(|e| (e.code, e.message))?;
            Ok(())
        }
    }
}

fn check_geom_op_scalars(op: &GeomOp) -> Result<(), (ErrorCode, String)> {
    let err = |e: reze_types::RezeError| (e.code, e.message);
    match op {
        GeomOp::Box { w, h, d, .. } => {
            w.as_length_m().map_err(err)?;
            h.as_length_m().map_err(err)?;
            d.as_length_m().map_err(err)?;
        }
        GeomOp::BoxPro {
            w,
            h,
            d,
            rim_bevel,
            ..
        } => {
            w.as_length_m().map_err(err)?;
            h.as_length_m().map_err(err)?;
            d.as_length_m().map_err(err)?;
            if let Some(b) = rim_bevel {
                b.as_length_m().map_err(err)?;
            }
        }
        GeomOp::Cylinder { r, h, .. } | GeomOp::CylinderPro { r, h, .. } => {
            r.as_length_m().map_err(err)?;
            h.as_length_m().map_err(err)?;
        }
        GeomOp::Cone { r1, r2, h, .. } | GeomOp::ConePro { r1, r2, h, .. } => {
            r1.as_length_m().map_err(err)?;
            r2.as_length_m().map_err(err)?;
            h.as_length_m().map_err(err)?;
        }
        GeomOp::Sphere { r, .. } => {
            r.as_length_m().map_err(err)?;
        }
        GeomOp::Torus {
            major_r, minor_r, ..
        } => {
            major_r.as_length_m().map_err(err)?;
            minor_r.as_length_m().map_err(err)?;
        }
        GeomOp::Text { text, height, depth, spacing, .. } => {
            let h = height.as_length_m().map_err(err)?;
            let d = depth.as_length_m().map_err(err)?;
            let s = spacing.as_ref().map(|v| v.as_length_m()).transpose().map_err(err)?.unwrap_or(0.0);
            reze_geom::validate_text_input(text, h, d, s).map_err(err)?;
        }
        GeomOp::ExtrudeProfile {
            outer,
            holes,
            depth,
        } => {
            for p in outer {
                p[0].as_length_m().map_err(err)?;
                p[1].as_length_m().map_err(err)?;
            }
            for h in holes {
                for p in h {
                    p[0].as_length_m().map_err(err)?;
                    p[1].as_length_m().map_err(err)?;
                }
            }
            depth.as_length_m().map_err(err)?;
        }
        GeomOp::ExtrudeProfilePro {
            outer,
            holes,
            depth,
            rim_bevel,
            ..
        } => {
            for p in outer {
                p[0].as_length_m().map_err(err)?;
                p[1].as_length_m().map_err(err)?;
            }
            for h in holes {
                for p in h {
                    p[0].as_length_m().map_err(err)?;
                    p[1].as_length_m().map_err(err)?;
                }
            }
            depth.as_length_m().map_err(err)?;
            if let Some(b) = rim_bevel {
                b.as_length_m().map_err(err)?;
            }
        }
        GeomOp::Lathe { profile, angle, .. } => {
            for p in profile {
                p[0].as_length_m().map_err(err)?;
                p[1].as_length_m().map_err(err)?;
            }
            angle.as_angle_rad().map_err(err)?;
        }
        GeomOp::Loft { sections, .. } => {
            for sec in sections {
                for p in sec {
                    check_vec3_len(p)?;
                }
            }
        }
        GeomOp::Tube { path, radii, .. } => {
            for p in path {
                check_vec3_len(p)?;
            }
            for r in radii {
                r.as_length_m().map_err(err)?;
            }
        }
        GeomOp::LinearArray { inner, step, .. } => {
            check_geom_op_scalars(inner)?;
            check_vec3_len(step)?;
        }
        GeomOp::PolarArray {
            inner,
            radius,
            total_angle,
            ..
        } => {
            check_geom_op_scalars(inner)?;
            radius.as_length_m().map_err(err)?;
            total_angle.as_angle_rad().map_err(err)?;
        }
        GeomOp::FormulaWarp {
            inner,
            x,
            y,
            z,
            max_edge,
            max_bend,
            crease_deg,
        } => {
            check_geom_op_scalars(inner)?;
            reze_geom::formula::compile_axes([x.as_deref(), y.as_deref(), z.as_deref()])
                .map_err(err)?;
            if let Some(e) = max_edge {
                if e.as_length_m().map_err(err)? <= 0.0 {
                    return Err((
                        ErrorCode::InvalidParameter,
                        "formula_warp: max_edge must be positive".into(),
                    ));
                }
            }
            if let Some(e) = max_bend {
                if e.as_length_m().map_err(err)? < 0.0 {
                    return Err((
                        ErrorCode::InvalidParameter,
                        "formula_warp: max_bend can't be negative".into(),
                    ));
                }
            }
            if !(0.0..=180.0).contains(crease_deg) {
                return Err((
                    ErrorCode::InvalidParameter,
                    "formula_warp: crease_deg must be in [0, 180]".into(),
                ));
            }
        }
        GeomOp::Mirror { inner, .. }
        | GeomOp::CreaseNormals { inner, .. }
        | GeomOp::ProjectUv { inner, .. }
        | GeomOp::UnwrapUv { inner, .. }
        | GeomOp::Subdiv { inner, .. } => check_geom_op_scalars(inner)?,
        GeomOp::Transform {
            inner,
            translation,
            rotation,
            ..
        } => {
            check_geom_op_scalars(inner)?;
            check_vec3_len(translation)?;
            for a in rotation {
                a.as_angle_rad().map_err(err)?;
            }
        }
        GeomOp::Merge { ops } => {
            for sub in ops {
                check_geom_op_scalars(sub)?;
            }
        }
        GeomOp::Twist {
            inner,
            angle,
            range,
            ..
        } => {
            check_geom_op_scalars(inner)?;
            angle.as_angle_rad().map_err(err)?;
            if let Some([a, b]) = range {
                a.as_length_m().map_err(err)?;
                b.as_length_m().map_err(err)?;
            }
        }
        GeomOp::Taper { inner, range, .. } => {
            check_geom_op_scalars(inner)?;
            if let Some([a, b]) = range {
                a.as_length_m().map_err(err)?;
                b.as_length_m().map_err(err)?;
            }
        }
        GeomOp::Bend { inner, angle, .. } => {
            check_geom_op_scalars(inner)?;
            angle.as_angle_rad().map_err(err)?;
        }
        GeomOp::Warp {
            inner, amplitude, ..
        } => {
            check_geom_op_scalars(inner)?;
            amplitude.as_length_m().map_err(err)?;
        }
        GeomOp::Bevel { inner, width, .. } => {
            check_geom_op_scalars(inner)?;
            width.as_length_m().map_err(err)?;
        }
        GeomOp::Boolean { lhs, rhs, .. } => {
            check_geom_op_scalars(lhs)?;
            check_geom_op_scalars(rhs)?;
        }
        GeomOp::SubdivCage { vertices, .. } => {
            for v in vertices {
                check_vec3_len(v)?;
            }
        }
        GeomOp::SweepProfile {
            profile,
            path,
            corner_fillet,
            ..
        } => {
            for p in profile {
                p[0].as_length_m().map_err(err)?;
                p[1].as_length_m().map_err(err)?;
            }
            for p in path {
                check_vec3_len(p)?;
            }
            if let Some(cf) = corner_fillet {
                cf.as_length_m().map_err(err)?;
            }
        }
        GeomOp::ProfileFillet {
            outer,
            holes,
            radius,
            depth,
            rim_bevel,
            ..
        } => {
            for p in outer {
                p[0].as_length_m().map_err(err)?;
                p[1].as_length_m().map_err(err)?;
            }
            for h in holes {
                for p in h {
                    p[0].as_length_m().map_err(err)?;
                    p[1].as_length_m().map_err(err)?;
                }
            }
            radius.as_length_m().map_err(err)?;
            depth.as_length_m().map_err(err)?;
            if let Some(b) = rim_bevel {
                b.as_length_m().map_err(err)?;
            }
        }
        GeomOp::RouteCable {
            path,
            radius,
            min_bend_radius,
            ..
        } => {
            for p in path {
                check_vec3_len(p)?;
            }
            radius.as_length_m().map_err(err)?;
            if let Some(mbr) = min_bend_radius {
                mbr.as_length_m().map_err(err)?;
            }
        }
        GeomOp::WeightedNormals { inner, .. } => {
            check_geom_op_scalars(inner)?;
        }
        GeomOp::Organic { .. } => {}
        GeomOp::OutlineSolid {
            corners,
            depth,
            edge,
            max_slice,
            detail,
        } => {
            for c in corners {
                check_vec3_len(c)?;
            }
            depth.as_length_m().map_err(err)?;
            for s in [edge, max_slice, detail].into_iter().flatten() {
                s.as_length_m().map_err(err)?;
            }
        }
        GeomOp::Skin(_) => {}
        GeomOp::Panel(p) => check_geom_op_scalars(&p.inner)?,
        GeomOp::Shell(s) => check_geom_op_scalars(&s.inner)?,
        GeomOp::Edit { of, steps, .. } => {
            for s in reze_ops::edit::edit_shapes(of, steps) {
                check_geom_op_scalars(s)?;
            }
        }
        GeomOp::Placed { inner, .. } => check_geom_op_scalars(inner)?,
        GeomOp::Modify { inner, with } => {
            check_geom_op_scalars(inner)?;
            if let Some(o) = with.other() {
                check_geom_op_scalars(o)?;
            }
        }
        GeomOp::SurfaceCards { inner, density, length, width, spread, seed, tiles, groom } => {
            check_geom_op_scalars(inner)?;
            reze_geom::cards::validate_options(reze_geom::cards::CardOptions {
                density: *density,
                length: length.as_length_m().map_err(err)?,
                width: width.as_length_m().map_err(err)?,
                spread: *spread,
                seed: *seed,
                tiles: *tiles,
            }).map_err(err)?;
            if let Some(g) = groom { reze_geom::cards::validate_groom(*g).map_err(err)?; }
        }
        GeomOp::RawMesh { .. } | GeomOp::File { .. } => {}
    }
    Ok(())
}

fn check_clip_tracks_scalars(
    duration_s: Option<f64>,
    tracks: &[ClipTrack],
) -> Result<(), (ErrorCode, String)> {
    if let Some(dur) = duration_s {
        if !dur.is_finite() || dur <= 0.0 {
            return Err((
                ErrorCode::InvalidParameter,
                "clip duration_s must be positive and finite".into(),
            ));
        }
    }
    let mut seen: Vec<(&str, ClipPath)> = Vec::new();
    for tr in tracks {
        if seen.iter().any(|(n, p)| *n == tr.node_id && *p == tr.path) {
            return Err((
                ErrorCode::InvalidParameter,
                format!(
                    "clip has two tracks for the same property of '{}'",
                    tr.node_id
                ),
            ));
        }
        seen.push((tr.node_id.as_str(), tr.path));
        if tr.keyframes.is_empty() {
            return Err((
                ErrorCode::InvalidParameter,
                format!("clip track for '{}' has empty keyframes", tr.node_id),
            ));
        }
        let mut prev_t = -1.0f64;
        for kf in &tr.keyframes {
            if !kf.time_s.is_finite() || kf.time_s < 0.0 || kf.time_s <= prev_t {
                return Err((
                    ErrorCode::InvalidParameter,
                    "clip keyframe times must be strictly increasing >= 0".into(),
                ));
            }
            if let Some(dur) = duration_s {
                if kf.time_s > dur + 1e-9 {
                    return Err((
                        ErrorCode::InvalidParameter,
                        format!(
                            "clip keyframe at {} s is past duration_s {dur}",
                            kf.time_s
                        ),
                    ));
                }
            }
            prev_t = kf.time_s;
            if kf.value.iter().any(|v| !v.is_finite()) {
                return Err((
                    ErrorCode::InvalidParameter,
                    "non-finite keyframe value".into(),
                ));
            }
            match tr.path {
                ClipPath::Translation | ClipPath::Scale if kf.value.len() != 3 => {
                    return Err((
                        ErrorCode::InvalidParameter,
                        "translation/scale keyframe must have 3 values".into(),
                    ));
                }
                ClipPath::Rotation => {
                    if kf.value.len() != 4 {
                        return Err((
                            ErrorCode::InvalidParameter,
                            "rotation keyframe must have 4 values".into(),
                        ));
                    }
                    reze_types::units::normalize_quat([
                        kf.value[0],
                        kf.value[1],
                        kf.value[2],
                        kf.value[3],
                    ])
                    .map_err(|e| (e.code, e.message))?;
                }
                ClipPath::AxisAngle => {
                    if kf.value.len() != 4 {
                        return Err((
                            ErrorCode::InvalidParameter,
                            "axis_angle keyframe must have 4 values".into(),
                        ));
                    }
                    reze_types::units::axis_angle_to_quat(
                        [kf.value[0], kf.value[1], kf.value[2]],
                        kf.value[3],
                    )
                    .map_err(|e| (e.code, e.message))?;
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn check_scale_vec3(s: &[f64; 3]) -> Result<(), (ErrorCode, String)> {
    for &c in s {
        if !c.is_finite() || c.abs() < 1e-9 {
            return Err((
                ErrorCode::InvalidParameter,
                "scale must be finite and non-zero".into(),
            ));
        }
    }
    Ok(())
}

fn check_non_empty_id(kind: &str, id: &str) -> Result<(), (ErrorCode, String)> {
    if id.trim().is_empty() {
        return Err((
            ErrorCode::InvalidParameter,
            format!("{kind} id cannot be empty"),
        ));
    }
    Ok(())
}

fn check_material_ranges(
    base_color: Option<&[f32; 4]>,
    metallic: Option<f32>,
    roughness: Option<f32>,
    emissive: Option<&[f32; 3]>,
) -> Result<(), (ErrorCode, String)> {
    if let Some(bc) = base_color {
        for &v in bc {
            if !v.is_finite() || !(0.0..=1.0).contains(&v) {
                return Err((
                    ErrorCode::InvalidParameter,
                    format!("base_color must be finite within 0..1, got {v}"),
                ));
            }
        }
    }
    if let Some(m) = metallic {
        if !m.is_finite() || !(0.0..=1.0).contains(&m) {
            return Err((
                ErrorCode::InvalidParameter,
                format!("metallic must be finite within 0..1, got {m}"),
            ));
        }
    }
    if let Some(r) = roughness {
        if !r.is_finite() || !(0.0..=1.0).contains(&r) {
            return Err((
                ErrorCode::InvalidParameter,
                format!("roughness must be finite within 0..1, got {r}"),
            ));
        }
    }
    if let Some(em) = emissive {
        for &v in em {
            if !v.is_finite() || v < 0.0 {
                return Err((
                    ErrorCode::InvalidParameter,
                    format!("glow (emissive) must be finite and 0 or more, got {v}"),
                ));
            }
        }
    }
    Ok(())
}

fn check_request_scalars(req: &Request) -> Result<(), (ErrorCode, String)> {
    let err = |e: reze_types::RezeError| (e.code, e.message);
    match req {
        Request::CreateTexture { id, .. } => check_non_empty_id("texture", id)?,
        Request::CreateImportedMaterial { material } => {
            check_non_empty_id("material", &material.id)?;
            material.validate_imported().map_err(|e|(ErrorCode::InvalidParameter,e))?;
        }
        Request::CreateMaterial {
            id,
            base_color,
            metallic,
            roughness,
            emissive,
            ..
        }
        | Request::CreateMaterialUpsert {
            id,
            base_color,
            metallic,
            roughness,
            emissive,
            ..
        } => {
            check_non_empty_id("material", id)?;
            check_material_ranges(
                Some(base_color),
                Some(*metallic),
                Some(*roughness),
                Some(emissive),
            )?;
        }
        Request::UpdateMaterial { patch, .. } => {
            check_material_ranges(
                patch.base_color.as_ref(),
                patch.metallic,
                patch.roughness,
                patch.emissive.as_ref(),
            )?;
        }
        Request::PbrPreset { id, base_color, .. } => {
            check_non_empty_id("material", id)?;
            if let Some(bc) = base_color {
                for &v in bc {
                    if !v.is_finite() {
                        return Err((
                            ErrorCode::InvalidParameter,
                            "non-finite base_color in pbr_preset".into(),
                        ));
                    }
                }
            }
        }
        Request::CreateMesh { id, recipe, closed, .. }
        | Request::CreateMeshEx { id, recipe, closed, .. }
        | Request::CreateMeshUpsert { id, recipe, closed, .. } => {
            check_non_empty_id("mesh", id)?;
            check_geom_op_scalars(recipe)?;
            if *closed && reze_geom::cards::contains_cards(recipe) {
                return Err((ErrorCode::InvalidParameter, "surface_cards requires closed:false".into()));
            }
        }
        Request::EditMesh { recipe, closed, .. } => {
            check_geom_op_scalars(recipe)?;
            if *closed == Some(true) && reze_geom::cards::contains_cards(recipe) {
                return Err((ErrorCode::InvalidParameter, "surface_cards requires closed:false".into()));
            }
        }
        Request::CreateNode {
            id,
            pivot,
            translation,
            rotation,
            scale,
            ..
        } => {
            check_non_empty_id("node", id)?;
            check_vec3_len(pivot)?;
            check_vec3_len(translation)?;
            check_rot(rotation.as_ref())?;
            check_scale_vec3(scale)?;
        }
        Request::CreateNodeEx {
            id,
            pivot,
            translation,
            rotation,
            scale,
            attach,
            ..
        } => {
            check_non_empty_id("node", id)?;
            check_vec3_len(pivot)?;
            check_vec3_len(translation)?;
            check_rot(rotation.as_ref())?;
            check_scale_vec3(scale)?;
            if let Some(att) = attach {
                check_vec3_len(&att.offset)?;
            }
        }
        Request::TransformNode {
            translation,
            rotation,
            scale,
            pivot,
            ..
        } => {
            if let Some(t) = translation {
                check_vec3_len(t)?;
            }
            if let Some(p) = pivot {
                check_vec3_len(p)?;
            }
            check_rot(rotation.as_ref())?;
            if let Some(s) = scale {
                check_scale_vec3(s)?;
            }
        }
        Request::CreateSkeleton { id, joints } => {
            check_non_empty_id("skeleton", id)?;
            for j in joints {
                if j.name.trim().is_empty() {
                    return Err((
                        ErrorCode::InvalidParameter,
                        "joint name cannot be empty".into(),
                    ));
                }
                check_vec3_len(&j.translation)?;
                check_rot(j.rotation.as_ref())?;
                check_scale_vec3(&j.scale)?;
            }
        }
        Request::CreateClip {
            id,
            duration_s,
            tracks,
        }
        | Request::CreateClipUpsert {
            id,
            duration_s,
            tracks,
        } => {
            check_non_empty_id("clip", id)?;
            check_clip_tracks_scalars(Some(*duration_s), tracks)?;
        }
        Request::UpdateClip {
            duration_s, tracks, ..
        } => {
            if let Some(d) = duration_s {
                if !d.is_finite() || *d <= 0.0 {
                    return Err((
                        ErrorCode::InvalidParameter,
                        "clip duration_s must be positive and finite".into(),
                    ));
                }
            }
            if let Some(trs) = tracks {
                check_clip_tracks_scalars(*duration_s, trs)?;
            }
        }
        Request::RenderPreview { width, height, .. } => {
            if *width == 0 || *height == 0 {
                return Err((
                    ErrorCode::InvalidParameter,
                    "render_preview width and height must be > 0".into(),
                ));
            }
        }
        Request::QueryRaycast {
            origin,
            dir,
            max_dist,
        } => {
            check_vec3_len(origin)?;
            if !dir.iter().all(|c| c.is_finite()) {
                return Err((
                    ErrorCode::InvalidParameter,
                    "raycast dir must be finite".into(),
                ));
            }
            let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
            if len < 1e-12 {
                return Err((
                    ErrorCode::InvalidParameter,
                    "raycast dir cannot be zero".into(),
                ));
            }
            if let Some(m) = max_dist {
                if !m.is_finite() || *m <= 0.0 {
                    return Err((
                        ErrorCode::InvalidParameter,
                        "raycast max_dist must be positive and finite".into(),
                    ));
                }
            }
        }
        Request::SnapContact {
            node_id,
            target,
            gap,
            ..
        } => {
            if node_id == target {
                return Err((
                    ErrorCode::InvalidParameter,
                    "snap_contact node_id and target must differ".into(),
                ));
            }
            gap.as_length_m().map_err(err)?;
        }
        Request::PolarInstancedArray {
            count,
            radius,
            start_angle,
            total_angle,
            offset,
            ..
        } => {
            if *count == 0 {
                return Err((
                    ErrorCode::InvalidParameter,
                    "polar_instanced_array count must be >= 1".into(),
                ));
            }
            radius.as_length_m().map_err(err)?;
            start_angle.as_angle_rad().map_err(err)?;
            total_angle.as_angle_rad().map_err(err)?;
            check_vec3_len(offset)?;
        }
        Request::BoltCircle {
            count,
            radius_bolt,
            bolt_r,
            bolt_h,
            center_offset,
            ..
        } => {
            if *count == 0 {
                return Err((
                    ErrorCode::InvalidParameter,
                    "bolt_circle count must be >= 1".into(),
                ));
            }
            radius_bolt.as_length_m().map_err(err)?;
            bolt_r.as_length_m().map_err(err)?;
            bolt_h.as_length_m().map_err(err)?;
            check_vec3_len(center_offset)?;
        }
        Request::HingeAssembly {
            pivot,
            width,
            ear_radius,
            pin_radius,
            pin_length,
            ear_gap,
            plate_thickness,
            ..
        } => {
            check_vec3_len(pivot)?;
            width.as_length_m().map_err(err)?;
            ear_radius.as_length_m().map_err(err)?;
            pin_radius.as_length_m().map_err(err)?;
            if let Some(v) = pin_length {
                v.as_length_m().map_err(err)?;
            }
            if let Some(v) = ear_gap {
                v.as_length_m().map_err(err)?;
            }
            if let Some(v) = plate_thickness {
                v.as_length_m().map_err(err)?;
            }
        }
        Request::TrunnionMount {
            center,
            span,
            shaft_radius,
            collar_radius,
            bearing_width,
            inner_reach,
            pod_radius,
            ..
        } => {
            check_vec3_len(center)?;
            span.as_length_m().map_err(err)?;
            shaft_radius.as_length_m().map_err(err)?;
            collar_radius.as_length_m().map_err(err)?;
            bearing_width.as_length_m().map_err(err)?;
            if let Some(v) = inner_reach {
                v.as_length_m().map_err(err)?;
            }
            if let Some(v) = pod_radius {
                v.as_length_m().map_err(err)?;
            }
        }
        Request::RecessedBezel {
            translation,
            rotation,
            outer_radius,
            inner_radius,
            depth,
            rim_bevel,
            optic_depth,
            ..
        } => {
            check_vec3_len(translation)?;
            check_rot(rotation.as_ref())?;
            outer_radius.as_length_m().map_err(err)?;
            inner_radius.as_length_m().map_err(err)?;
            depth.as_length_m().map_err(err)?;
            if let Some(v) = rim_bevel {
                v.as_length_m().map_err(err)?;
            }
            if let Some(v) = optic_depth {
                v.as_length_m().map_err(err)?;
            }
        }
        Request::BoltedFlange {
            center,
            outer_radius,
            inner_radius,
            thickness,
            bolt_circle_radius,
            bolt_radius,
            bolt_height,
            ..
        } => {
            check_vec3_len(center)?;
            outer_radius.as_length_m().map_err(err)?;
            if let Some(v) = inner_radius {
                v.as_length_m().map_err(err)?;
            }
            thickness.as_length_m().map_err(err)?;
            bolt_circle_radius.as_length_m().map_err(err)?;
            bolt_radius.as_length_m().map_err(err)?;
            bolt_height.as_length_m().map_err(err)?;
        }
        Request::CoiledHose {
            start,
            end,
            coil_radius,
            wire_radius,
            sag,
            ..
        } => {
            check_vec3_len(start)?;
            check_vec3_len(end)?;
            coil_radius.as_length_m().map_err(err)?;
            wire_radius.as_length_m().map_err(err)?;
            if let Some(v) = sag {
                v.as_length_m().map_err(err)?;
            }
        }
        Request::RouteCable {
            path,
            radius,
            min_bend_radius,
            ..
        } => {
            for p in path {
                check_vec3_len(p)?;
            }
            radius.as_length_m().map_err(err)?;
            if let Some(mbr) = min_bend_radius {
                mbr.as_length_m().map_err(err)?;
            }
        }
        Request::WheelAssembly {
            center,
            tire_radius,
            rim_radius,
            width,
            ..
        } => {
            check_vec3_len(center)?;
            tire_radius.as_length_m().map_err(err)?;
            rim_radius.as_length_m().map_err(err)?;
            width.as_length_m().map_err(err)?;
        }
        Request::ClevisLinkage {
            anchor_a,
            anchor_b,
            offset_a,
            offset_b,
            rod_radius,
            clevis_width,
            ear_radius,
            pin_radius,
            link_length,
            ..
        } => {
            check_vec3_len(anchor_a)?;
            check_vec3_len(anchor_b)?;
            if let Some(o) = offset_a {
                check_vec3_len(o)?;
            }
            if let Some(o) = offset_b {
                check_vec3_len(o)?;
            }
            rod_radius.as_length_m().map_err(err)?;
            clevis_width.as_length_m().map_err(err)?;
            ear_radius.as_length_m().map_err(err)?;
            pin_radius.as_length_m().map_err(err)?;
            if let Some(ll) = link_length {
                ll.as_length_m().map_err(err)?;
            }
        }
        Request::Solve2BoneIk {
            root,
            target,
            pole,
            len_a,
            len_b,
            aim_axis,
            ..
        } => {
            check_vec3_len(root)?;
            check_vec3_len(target)?;
            check_vec3_len(pole)?;
            let la = len_a.as_length_m().map_err(err)?;
            let lb = len_b.as_length_m().map_err(err)?;
            if !la.is_finite() || !lb.is_finite() || la <= 1e-4 || lb <= 1e-4 {
                return Err((
                    ErrorCode::InvalidParameter,
                    "solve_2bone_ik len_a and len_b must be > 1e-4 m".into(),
                ));
            }
            if let Some(ax) = aim_axis {
                if !ax.iter().all(|c| c.is_finite()) {
                    return Err((
                        ErrorCode::InvalidParameter,
                        "solve_2bone_ik aim_axis must be finite".into(),
                    ));
                }
                let len = (ax[0] * ax[0] + ax[1] * ax[1] + ax[2] * ax[2]).sqrt();
                if len < 1e-9 {
                    return Err((
                        ErrorCode::InvalidParameter,
                        "solve_2bone_ik aim_axis cannot be zero".into(),
                    ));
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn check_skeleton_joints(
    id: &str,
    joints: &[JointInput],
    line: usize,
    errors: &mut Vec<LintError>,
) -> Option<BTreeSet<String>> {
    if joints.is_empty() {
        errors.push(LintError {
            line,
            code: ErrorCode::InvalidParameter,
            message: format!("skeleton '{id}' must contain at least one joint"),
        });
        return None;
    }
    let mut name_to_idx: std::collections::HashMap<&str, usize> =
        std::collections::HashMap::with_capacity(joints.len());
    let mut names = BTreeSet::new();
    for (idx, j) in joints.iter().enumerate() {
        if !names.insert(j.name.clone()) {
            errors.push(LintError {
                line,
                code: ErrorCode::DuplicateId,
                message: format!("duplicate joint '{}' in skeleton '{id}'", j.name),
            });
        } else {
            name_to_idx.insert(j.name.as_str(), idx);
        }
    }
    let mut parent_indices: Vec<Option<usize>> = Vec::with_capacity(joints.len());
    for (idx, j) in joints.iter().enumerate() {
        if let Some(ref p) = j.parent {
            if let Some(&pi) = name_to_idx.get(p.as_str()) {
                if pi == idx {
                    errors.push(LintError {
                        line,
                        code: ErrorCode::CycleDetected,
                        message: format!("joint '{}' cannot be its own parent", j.name),
                    });
                }
                parent_indices.push(Some(pi));
            } else {
                errors.push(LintError {
                    line,
                    code: ErrorCode::NotFound,
                    message: format!("joint '{}' references unknown parent '{p}'", j.name),
                });
                parent_indices.push(None);
            }
        } else {
            parent_indices.push(None);
        }
    }
    // Detect multi-node cycles in skeleton joint hierarchy (e.g. a -> b -> a)
    for i in 0..joints.len() {
        let mut cur = parent_indices[i];
        let mut steps = 0usize;
        while let Some(pi) = cur {
            if pi == i {
                if parent_indices[i] != Some(i) {
                    errors.push(LintError {
                        line,
                        code: ErrorCode::CycleDetected,
                        message: format!(
                            "cycle detected in skeleton '{id}' joint hierarchy involving '{}'",
                            joints[i].name
                        ),
                    });
                }
                break;
            }
            steps += 1;
            if steps > joints.len() {
                errors.push(LintError {
                    line,
                    code: ErrorCode::CycleDetected,
                    message: format!(
                        "cycle detected in skeleton '{id}' joint hierarchy involving '{}'",
                        joints[i].name
                    ),
                });
                break;
            }
            cur = parent_indices[pi];
        }
    }
    Some(names)
}

fn lint_request(
    sym: &mut SymTable,
    batch_cp: &mut Option<SymTable>,
    req: &Request,
    line: usize,
    strict_refs: bool,
    errors: &mut Vec<LintError>,
    warnings: &mut Vec<LintWarning>,
) {
    if let Err((code, msg)) = check_request_scalars(req) {
        errors.push(LintError {
            line,
            code,
            message: msg,
        });
    }

    match req {
        Request::BeginBatch => {
            if batch_cp.is_some() {
                errors.push(LintError {
                    line,
                    code: ErrorCode::BatchNesting,
                    message: "nested begin_batch is forbidden".into(),
                });
            } else {
                *batch_cp = Some(sym.clone());
            }
        }
        Request::Commit => {
            if batch_cp.take().is_none() {
                errors.push(LintError {
                    line,
                    code: ErrorCode::NoActiveBatch,
                    message: "no active batch to commit".into(),
                });
            }
        }
        Request::Rollback => {
            if let Some(cp) = batch_cp.take() {
                *sym = cp;
            } else {
                errors.push(LintError {
                    line,
                    code: ErrorCode::NoActiveBatch,
                    message: "no active batch to roll back".into(),
                });
            }
        }
        Request::Batch { ops } => {
            if batch_cp.is_some() {
                errors.push(LintError {
                    line,
                    code: ErrorCode::BatchNesting,
                    message: "nested batch inside active begin_batch is forbidden".into(),
                });
                return;
            }
            let cp = sym.clone();
            let err_before = errors.len();
            let mut dummy_cp = None;
            for sub in ops {
                if matches!(
                    sub,
                    Request::BeginBatch
                        | Request::Commit
                        | Request::Rollback
                        | Request::Batch { .. }
                        | Request::BatchEx { .. }
                        | Request::Shutdown
                ) {
                    errors.push(LintError {
                        line,
                        code: ErrorCode::BatchNesting,
                        message: "batch control ops cannot be nested inside batch".into(),
                    });
                    break;
                }
                lint_request(sym, &mut dummy_cp, sub, line, strict_refs, errors, warnings);
            }
            if errors.len() > err_before {
                *sym = cp;
            }
        }
        Request::BatchEx { ops, validate_only } => {
            if batch_cp.is_some() {
                errors.push(LintError {
                    line,
                    code: ErrorCode::BatchNesting,
                    message: "nested batch inside active begin_batch is forbidden".into(),
                });
                return;
            }
            let cp = sym.clone();
            let err_before = errors.len();
            let mut dummy_cp = None;
            for sub in ops {
                if matches!(
                    sub,
                    Request::BeginBatch
                        | Request::Commit
                        | Request::Rollback
                        | Request::Batch { .. }
                        | Request::BatchEx { .. }
                        | Request::Shutdown
                ) {
                    errors.push(LintError {
                        line,
                        code: ErrorCode::BatchNesting,
                        message: "batch control ops cannot be nested inside batch".into(),
                    });
                    break;
                }
                lint_request(sym, &mut dummy_cp, sub, line, strict_refs, errors, warnings);
            }
            if *validate_only || errors.len() > err_before {
                *sym = cp;
            }
        }
        Request::SetParam { name, value } => {
            sym.params.insert(name.clone(), value.clone());
            if let Err(e) = reze_expr::validate_params_acyclic(&sym.params) {
                errors.push(LintError {
                    line,
                    code: e.code,
                    message: e.message,
                });
            }
        }
        Request::SetParams { params } => {
            for (k, v) in params {
                sym.params.insert(k.clone(), v.clone());
            }
            if let Err(e) = reze_expr::validate_params_acyclic(&sym.params) {
                errors.push(LintError {
                    line,
                    code: e.code,
                    message: e.message,
                });
            }
        }
        Request::CreateTexture { id, .. } => {
            if !sym.check_dup("texture", id, line, errors) {
                sym.textures.insert(id.clone());
            }
        }
        Request::UpdateTexture { id, .. } => {
            if sym.check_ref("texture", id, line, strict_refs, errors, warnings) {
                sym.used_textures.insert(id.clone());
            }
        }
        Request::CreateImportedMaterial { material } => {
            if !sym.check_dup("material", &material.id, line, errors) { sym.materials.insert(material.id.clone()); }
        }
        Request::CreateMaterial { id, texture_id, .. } => {
            if let Some(tid) = texture_id {
                if !tid.starts_with("file:") && sym.check_ref("texture", tid, line, strict_refs, errors, warnings) {
                    sym.used_textures.insert(tid.clone());
                }
            }
            if !sym.check_dup("material", id, line, errors) {
                sym.materials.insert(id.clone());
            }
        }
        Request::CreateMaterialUpsert { id, texture_id, .. } => {
            if let Some(tid) = texture_id {
                if !tid.starts_with("file:") && sym.check_ref("texture", tid, line, strict_refs, errors, warnings) {
                    sym.used_textures.insert(tid.clone());
                }
            }
            sym.materials.insert(id.clone());
        }
        Request::UpdateMaterial { id, patch } => {
            sym.check_ref("material", id, line, strict_refs, errors, warnings);
            if let Some(Some(tid)) = &patch.texture_id {
                if !tid.starts_with("file:") && sym.check_ref("texture", tid, line, strict_refs, errors, warnings) {
                    sym.used_textures.insert(tid.clone());
                }
            }
        }
        Request::PbrPreset { id, .. } => {
            warnings.push(LintWarning {
                line,
                message: "pbr_preset fails strict pbrcheck without --flat-ok; use create_texture + create_material".into(),
            });
            if !sym.check_dup("material", id, line, errors) {
                sym.materials.insert(id.clone());
            }
        }
        Request::CreateMesh {
            id, material_id, ..
        } => {
            if let Some(mid) = material_id {
                if sym.check_ref("material", mid, line, strict_refs, errors, warnings) {
                    sym.used_materials.insert(mid.clone());
                }
            }
            if !sym.check_dup("mesh", id, line, errors) {
                sym.meshes.insert(id.clone());
            }
        }
        Request::CreateMeshEx {
            id,
            material_id,
            validate_only,
            ..
        } => {
            if let Some(mid) = material_id {
                if sym.check_ref("material", mid, line, strict_refs, errors, warnings) {
                    sym.used_materials.insert(mid.clone());
                }
            }
            let dup = sym.check_dup("mesh", id, line, errors);
            if !*validate_only && !dup {
                sym.meshes.insert(id.clone());
            }
        }
        Request::CreateMeshUpsert {
            id,
            material_id,
            validate_only,
            ..
        } => {
            if let Some(mid) = material_id {
                if sym.check_ref("material", mid, line, strict_refs, errors, warnings) {
                    sym.used_materials.insert(mid.clone());
                }
            }
            if !*validate_only {
                sym.meshes.insert(id.clone());
            }
        }
        Request::EditMesh { id, .. } | Request::ApplyKernelSculpt { mesh_id: id } => {
            sym.check_ref("mesh", id, line, strict_refs, errors, warnings);
        }
        Request::CreateNode {
            id,
            parent,
            mesh_id,
            material_override,
            ..
        } => {
            if let Some(p) = parent {
                sym.check_ref("node", p, line, strict_refs, errors, warnings);
                if sym.would_create_cycle(id, Some(p)) {
                    errors.push(LintError {
                        line,
                        code: ErrorCode::CycleDetected,
                        message: format!("cycle detected creating node '{id}' under '{p}'"),
                    });
                }
            }
            if let Some(mid) = mesh_id {
                if sym.check_ref("mesh", mid, line, strict_refs, errors, warnings) {
                    sym.used_meshes.insert(mid.clone());
                }
            }
            if let Some(mat) = material_override {
                if sym.check_ref("material", mat, line, strict_refs, errors, warnings) {
                    sym.used_materials.insert(mat.clone());
                }
            }
            if !sym.check_dup("node", id, line, errors) {
                sym.nodes.insert(id.clone(), parent.clone());
            }
        }
        Request::CreateNodeEx {
            id,
            parent,
            mesh_id,
            material_override,
            attach,
            ..
        } => {
            if let Some(p) = parent {
                sym.check_ref("node", p, line, strict_refs, errors, warnings);
                if sym.would_create_cycle(id, Some(p)) {
                    errors.push(LintError {
                        line,
                        code: ErrorCode::CycleDetected,
                        message: format!("cycle detected creating node '{id}' under '{p}'"),
                    });
                }
            }
            if let Some(mid) = mesh_id {
                if sym.check_ref("mesh", mid, line, strict_refs, errors, warnings) {
                    sym.used_meshes.insert(mid.clone());
                }
            }
            if let Some(mat) = material_override {
                if sym.check_ref("material", mat, line, strict_refs, errors, warnings) {
                    sym.used_materials.insert(mat.clone());
                }
            }
            if let Some(att) = attach {
                sym.check_ref("node", &att.to, line, strict_refs, errors, warnings);
            }
            if !sym.check_dup("node", id, line, errors) {
                sym.nodes.insert(id.clone(), parent.clone());
            }
        }
        Request::TransformNode { id, .. } => {
            sym.check_ref("node", id, line, strict_refs, errors, warnings);
        }
        Request::DeleteNode { id } => {
            if sym.check_ref("node", id, line, strict_refs, errors, warnings) {
                sym.delete_node_cascade(id);
            }
        }
        Request::ReparentNode { id, parent } => {
            let has_node = sym.check_ref("node", id, line, strict_refs, errors, warnings);
            if let Some(p) = parent {
                sym.check_ref("node", p, line, strict_refs, errors, warnings);
                if sym.would_create_cycle(id, Some(p)) {
                    errors.push(LintError {
                        line,
                        code: ErrorCode::CycleDetected,
                        message: format!("reparenting '{id}' under '{p}' creates a cycle"),
                    });
                    return;
                }
            }
            if has_node {
                sym.nodes.insert(id.clone(), parent.clone());
            }
        }
        Request::CreateSkeleton { id, joints } => {
            if !sym.check_dup("skeleton", id, line, errors) {
                if let Some(jnames) = check_skeleton_joints(id, joints, line, errors) {
                    sym.skeletons.insert(id.clone(), jnames);
                }
            }
        }
        Request::BindSkin {
            node_id,
            mesh_id,
            skeleton_id,
            ..
        } => {
            sym.check_ref("node", node_id, line, strict_refs, errors, warnings);
            if let Some(mid) = mesh_id {
                if sym.check_ref("mesh", mid, line, strict_refs, errors, warnings) {
                    sym.used_meshes.insert(mid.clone());
                }
            }
            sym.check_ref("skeleton", skeleton_id, line, strict_refs, errors, warnings);
        }
        Request::CreateClip { id, tracks, .. } => {
            for tr in tracks {
                sym.check_node_or_joint_ref(&tr.node_id, line, strict_refs, errors, warnings);
            }
            if !sym.check_dup("clip", id, line, errors) {
                sym.clips.insert(id.clone());
            }
        }
        Request::CreateClipUpsert { id, tracks, .. } => {
            for tr in tracks {
                sym.check_node_or_joint_ref(&tr.node_id, line, strict_refs, errors, warnings);
            }
            sym.clips.insert(id.clone());
        }
        Request::UpdateClip {
            id,
            duration_s,
            tracks,
            upsert,
        } => {
            if let Some(trs) = tracks {
                for tr in trs {
                    sym.check_node_or_joint_ref(&tr.node_id, line, strict_refs, errors, warnings);
                }
            }
            if !sym.clips.contains(id) {
                if *upsert {
                    if duration_s.is_none() || tracks.is_none() {
                        errors.push(LintError {
                            line,
                            code: ErrorCode::InvalidParameter,
                            message: "update_clip with upsert=true on a new clip requires duration_s and tracks".into(),
                        });
                    } else {
                        sym.clips.insert(id.clone());
                    }
                } else {
                    sym.check_ref("clip", id, line, strict_refs, errors, warnings);
                }
            }
        }
        Request::AttachLight { node, .. } | Request::AttachCamera { node, .. } => {
            sym.check_ref("node", node, line, strict_refs, errors, warnings);
        }
        Request::DeleteClip { id } => {
            if sym.check_ref("clip", id, line, strict_refs, errors, warnings) {
                sym.clips.remove(id);
            }
        }
        Request::GenerateLodChain {
            mesh_id,
            out_prefix,
            ..
        } => {
            if sym.check_ref("mesh", mesh_id, line, strict_refs, errors, warnings) {
                sym.used_meshes.insert(mesh_id.clone());
            }
            let pfx = out_prefix.as_deref().unwrap_or(mesh_id.as_str());
            for li in 0..3 {
                sym.meshes.insert(format!("{pfx}_lod{li}"));
            }
        }
        Request::GenerateCollisionProxy {
            target,
            out_mesh_id,
            ..
        } => {
            if !sym.nodes.contains_key(target) && !sym.meshes.contains(target) {
                if sym.dynamic_scene_state && !strict_refs {
                    warnings.push(LintWarning {
                        line,
                        message: format!(
                            "dynamic scene state from import_glb/load_scene: unresolved target '{target}'"
                        ),
                    });
                } else {
                    errors.push(LintError {
                        line,
                        code: ErrorCode::NotFound,
                        message: format!("collision proxy target '{target}' not found"),
                    });
                }
            }
            if let Some(omid) = out_mesh_id {
                sym.meshes.insert(omid.clone());
            } else {
                sym.meshes.insert(format!("{target}_collision"));
            }
        }
        Request::QueryBbox { target: Some(t), .. }
        | Request::Inspect { target: Some(t) }
        | Request::InspectEx { target: Some(t), .. } => {
            if !sym.nodes.contains_key(t) && !sym.meshes.contains(t) {
                if sym.dynamic_scene_state && !strict_refs {
                    warnings.push(LintWarning {
                        line,
                        message: format!("unresolved target '{t}'"),
                    });
                } else {
                    errors.push(LintError {
                        line,
                        code: ErrorCode::NotFound,
                        message: format!("target '{t}' not found"),
                    });
                }
            }
        }
        Request::InspectPart { id } => {
            sym.check_ref("node", id, line, strict_refs, errors, warnings);
        }
        Request::QueryClearance { a, b, clip_id, .. } => {
            sym.check_ref("node", a, line, strict_refs, errors, warnings);
            sym.check_ref("node", b, line, strict_refs, errors, warnings);
            if let Some(cid) = clip_id {
                sym.check_ref("clip", cid, line, strict_refs, errors, warnings);
            }
        }
        Request::SnapContact {
            node_id, target, ..
        } => {
            sym.check_ref("node", node_id, line, strict_refs, errors, warnings);
            sym.check_ref("node", target, line, strict_refs, errors, warnings);
            let mut cur = sym.nodes.get(target).and_then(|p| p.as_deref());
            let mut steps = 0usize;
            while let Some(pid) = cur {
                if pid == node_id {
                    errors.push(LintError {
                        line,
                        code: ErrorCode::InvalidParameter,
                        message: format!(
                            "snap_contact cannot snap '{node_id}' onto its own descendant '{target}'"
                        ),
                    });
                    break;
                }
                steps += 1;
                if steps > sym.nodes.len() + 1 {
                    break;
                }
                cur = sym.nodes.get(pid).and_then(|p| p.as_deref());
            }
        }
        Request::RenderPreview { clip_id, .. } => {
            if let Some(cid) = clip_id {
                sym.check_ref("clip", cid, line, strict_refs, errors, warnings);
            }
        }
        Request::PolarInstancedArray {
            id_prefix,
            parent,
            mesh_id,
            count,
            material_override,
            ..
        } => {
            if let Some(p) = parent {
                sym.check_ref("node", p, line, strict_refs, errors, warnings);
            }
            if sym.check_ref("mesh", mesh_id, line, strict_refs, errors, warnings) {
                sym.used_meshes.insert(mesh_id.clone());
            }
            if let Some(m) = material_override {
                if sym.check_ref("material", m, line, strict_refs, errors, warnings) {
                    sym.used_materials.insert(m.clone());
                }
            }
            for i in 0..*count {
                let nid = format!("{id_prefix}_{i}");
                if !sym.check_dup("node", &nid, line, errors) {
                    sym.nodes.insert(nid, parent.clone());
                }
            }
        }
        Request::BoltCircle {
            id_prefix,
            parent,
            count,
            material_id,
            ..
        } => {
            if let Some(p) = parent {
                sym.check_ref("node", p, line, strict_refs, errors, warnings);
            }
            if let Some(m) = material_id {
                if sym.check_ref("material", m, line, strict_refs, errors, warnings) {
                    sym.used_materials.insert(m.clone());
                }
            }
            let mid = format!("{id_prefix}_bolt_mesh");
            if !sym.check_dup("mesh", &mid, line, errors) {
                sym.meshes.insert(mid);
                sym.used_meshes.insert(format!("{id_prefix}_bolt_mesh"));
            }
            for i in 0..*count {
                let nid = format!("{id_prefix}_{i}");
                if !sym.check_dup("node", &nid, line, errors) {
                    sym.nodes.insert(nid, parent.clone());
                }
            }
        }
        Request::HingeAssembly {
            id_prefix,
            parent,
            material_ear,
            material_pin,
            create_hinge_node,
            ..
        } => {
            if let Some(p) = parent {
                sym.check_ref("node", p, line, strict_refs, errors, warnings);
            }
            for m in [material_ear, material_pin].into_iter().flatten() {
                if sym.check_ref("material", m, line, strict_refs, errors, warnings) {
                    sym.used_materials.insert(m.clone());
                }
            }
            let mut m_ids = vec![
                format!("{id_prefix}_ear_mesh"),
                format!("{id_prefix}_pin_mesh"),
            ];
            let mut n_ids = vec![
                format!("{id_prefix}_ear_l"),
                format!("{id_prefix}_ear_r"),
                format!("{id_prefix}_pin"),
            ];
            if *create_hinge_node {
                m_ids.push(format!("{id_prefix}_hinge_mesh"));
                n_ids.push(format!("{id_prefix}_hinge"));
            }
            for mid in m_ids {
                if !sym.check_dup("mesh", &mid, line, errors) {
                    sym.meshes.insert(mid.clone());
                    sym.used_meshes.insert(mid);
                }
            }
            for nid in n_ids {
                if !sym.check_dup("node", &nid, line, errors) {
                    sym.nodes.insert(nid, parent.clone());
                }
            }
        }
        Request::TrunnionMount {
            id_prefix,
            parent,
            material_shaft,
            material_cap,
            ..
        } => {
            if let Some(p) = parent {
                sym.check_ref("node", p, line, strict_refs, errors, warnings);
            }
            for m in [material_shaft, material_cap].into_iter().flatten() {
                if sym.check_ref("material", m, line, strict_refs, errors, warnings) {
                    sym.used_materials.insert(m.clone());
                }
            }
            for mid in [
                format!("{id_prefix}_shaft_mesh"),
                format!("{id_prefix}_cap_mesh"),
            ] {
                if !sym.check_dup("mesh", &mid, line, errors) {
                    sym.meshes.insert(mid.clone());
                    sym.used_meshes.insert(mid);
                }
            }
            for nid in [
                format!("{id_prefix}_shaft_r"),
                format!("{id_prefix}_cap_r"),
                format!("{id_prefix}_shaft_l"),
                format!("{id_prefix}_cap_l"),
            ] {
                if !sym.check_dup("node", &nid, line, errors) {
                    sym.nodes.insert(nid, parent.clone());
                }
            }
        }
        Request::RecessedBezel {
            id_prefix,
            parent,
            material_bezel,
            material_optic,
            ..
        } => {
            if let Some(p) = parent {
                sym.check_ref("node", p, line, strict_refs, errors, warnings);
            }
            for m in [material_bezel, material_optic].into_iter().flatten() {
                if sym.check_ref("material", m, line, strict_refs, errors, warnings) {
                    sym.used_materials.insert(m.clone());
                }
            }
            for mid in [
                format!("{id_prefix}_bezel_mesh"),
                format!("{id_prefix}_optic_mesh"),
            ] {
                if !sym.check_dup("mesh", &mid, line, errors) {
                    sym.meshes.insert(mid.clone());
                    sym.used_meshes.insert(mid);
                }
            }
            let root = id_prefix.clone();
            if !sym.check_dup("node", &root, line, errors) {
                sym.nodes.insert(root.clone(), parent.clone());
            }
            for nid in [
                format!("{id_prefix}_bezel"),
                format!("{id_prefix}_optic"),
            ] {
                if !sym.check_dup("node", &nid, line, errors) {
                    sym.nodes.insert(nid, Some(root.clone()));
                }
            }
        }
        Request::BoltedFlange {
            id_prefix,
            parent,
            bolt_count,
            material_flange,
            material_bolt,
            ..
        } => {
            if let Some(p) = parent {
                sym.check_ref("node", p, line, strict_refs, errors, warnings);
            }
            for m in [material_flange, material_bolt].into_iter().flatten() {
                if sym.check_ref("material", m, line, strict_refs, errors, warnings) {
                    sym.used_materials.insert(m.clone());
                }
            }
            for mid in [
                format!("{id_prefix}_flange_mesh"),
                format!("{id_prefix}_bolt_mesh"),
            ] {
                if !sym.check_dup("mesh", &mid, line, errors) {
                    sym.meshes.insert(mid.clone());
                    sym.used_meshes.insert(mid);
                }
            }
            let root = id_prefix.clone();
            if !sym.check_dup("node", &root, line, errors) {
                sym.nodes.insert(root.clone(), parent.clone());
            }
            let flange_n = format!("{id_prefix}_flange");
            if !sym.check_dup("node", &flange_n, line, errors) {
                sym.nodes.insert(flange_n, Some(root.clone()));
            }
            for i in 0..*bolt_count {
                let nid = format!("{id_prefix}_bolt_{i}");
                if !sym.check_dup("node", &nid, line, errors) {
                    sym.nodes.insert(nid, Some(root.clone()));
                }
            }
        }
        Request::CoiledHose {
            id_prefix,
            parent,
            add_couplers,
            material_hose,
            material_coupler,
            ..
        } => {
            if let Some(p) = parent {
                sym.check_ref("node", p, line, strict_refs, errors, warnings);
            }
            for m in [material_hose, material_coupler].into_iter().flatten() {
                if sym.check_ref("material", m, line, strict_refs, errors, warnings) {
                    sym.used_materials.insert(m.clone());
                }
            }
            let mut m_ids = vec![format!("{id_prefix}_hose_mesh")];
            if *add_couplers {
                m_ids.push(format!("{id_prefix}_coupler_mesh"));
            }
            for mid in m_ids {
                if !sym.check_dup("mesh", &mid, line, errors) {
                    sym.meshes.insert(mid.clone());
                    sym.used_meshes.insert(mid);
                }
            }
            let root = id_prefix.clone();
            if !sym.check_dup("node", &root, line, errors) {
                sym.nodes.insert(root.clone(), parent.clone());
            }
            let mut n_ids = vec![format!("{id_prefix}_hose")];
            if *add_couplers {
                n_ids.push(format!("{id_prefix}_coupler_start"));
                n_ids.push(format!("{id_prefix}_coupler_end"));
            }
            for nid in n_ids {
                if !sym.check_dup("node", &nid, line, errors) {
                    sym.nodes.insert(nid, Some(root.clone()));
                }
            }
        }
        Request::RouteCable {
            id_prefix,
            parent,
            material_hose,
            material_fitting,
            material_clip,
            ..
        } => {
            if let Some(p) = parent {
                sym.check_ref("node", p, line, strict_refs, errors, warnings);
            }
            for m in [material_hose, material_fitting, material_clip]
                .into_iter()
                .flatten()
            {
                if sym.check_ref("material", m, line, strict_refs, errors, warnings) {
                    sym.used_materials.insert(m.clone());
                }
            }
            let root = id_prefix.clone();
            if !sym.check_dup("node", &root, line, errors) {
                sym.nodes.insert(root, parent.clone());
            }
        }
        Request::BakeMeshTextures {
            mesh_id,
            out_texture_id,
            out_material_id,
            base_texture_id,
            ..
        } => {
            if sym.check_ref("mesh", mesh_id, line, strict_refs, errors, warnings) {
                sym.used_meshes.insert(mesh_id.clone());
            }
            if let Some(bt) = base_texture_id {
                if sym.check_ref("texture", bt, line, strict_refs, errors, warnings) {
                    sym.used_textures.insert(bt.clone());
                }
            }
            if !sym.check_dup("texture", out_texture_id, line, errors) {
                sym.textures.insert(out_texture_id.clone());
            }
            if let Some(om) = out_material_id {
                sym.materials.insert(om.clone());
            }
        }
        Request::WheelAssembly {
            id_prefix,
            parent,
            lug_count,
            material_tire,
            material_rim,
            material_lug,
            ..
        } => {
            if let Some(p) = parent {
                sym.check_ref("node", p, line, strict_refs, errors, warnings);
            }
            for m in [material_tire, material_rim, material_lug]
                .into_iter()
                .flatten()
            {
                if sym.check_ref("material", m, line, strict_refs, errors, warnings) {
                    sym.used_materials.insert(m.clone());
                }
            }
            let mut m_ids = vec![
                format!("{id_prefix}_tire_mesh"),
                format!("{id_prefix}_rim_mesh"),
            ];
            if *lug_count > 0 {
                m_ids.push(format!("{id_prefix}_lug_mesh"));
            }
            for mid in m_ids {
                if !sym.check_dup("mesh", &mid, line, errors) {
                    sym.meshes.insert(mid.clone());
                    sym.used_meshes.insert(mid);
                }
            }
            let root = id_prefix.clone();
            if !sym.check_dup("node", &root, line, errors) {
                sym.nodes.insert(root.clone(), parent.clone());
            }
            for nid in [format!("{id_prefix}_tire"), format!("{id_prefix}_rim")] {
                if !sym.check_dup("node", &nid, line, errors) {
                    sym.nodes.insert(nid, Some(root.clone()));
                }
            }
            for i in 0..*lug_count {
                let nid = format!("{id_prefix}_lug_{i}");
                if !sym.check_dup("node", &nid, line, errors) {
                    sym.nodes.insert(nid, Some(root.clone()));
                }
            }
        }
        Request::ClevisLinkage {
            id_prefix,
            parent,
            node_a,
            node_b,
            material_rod,
            material_pin,
            clip_id,
            rod_node_parent,
            ..
        } => {
            if let Some(p) = parent {
                sym.check_ref("node", p, line, strict_refs, errors, warnings);
            }
            if let Some(rp) = rod_node_parent {
                sym.check_ref("node", rp, line, strict_refs, errors, warnings);
            }
            if let Some(na) = node_a {
                sym.check_ref("node", na, line, strict_refs, errors, warnings);
            }
            if let Some(nb) = node_b {
                sym.check_ref("node", nb, line, strict_refs, errors, warnings);
            }
            if let Some(cid) = clip_id {
                sym.check_ref("clip", cid, line, strict_refs, errors, warnings);
            }
            for m in [material_rod, material_pin].into_iter().flatten() {
                if sym.check_ref("material", m, line, strict_refs, errors, warnings) {
                    sym.used_materials.insert(m.clone());
                }
            }
            for mid in [
                format!("{id_prefix}_rod_mesh"),
                format!("{id_prefix}_pin_mesh"),
            ] {
                if !sym.check_dup("mesh", &mid, line, errors) {
                    sym.meshes.insert(mid.clone());
                    sym.used_meshes.insert(mid);
                }
            }
            let eff_parent = rod_node_parent.clone().or_else(|| parent.clone());
            let rod_n = format!("{id_prefix}_rod");
            if !sym.check_dup("node", &rod_n, line, errors) {
                sym.nodes.insert(rod_n.clone(), eff_parent);
            }
            for nid in [format!("{id_prefix}_pin_a"), format!("{id_prefix}_pin_b")] {
                if !sym.check_dup("node", &nid, line, errors) {
                    sym.nodes.insert(nid, Some(rod_n.clone()));
                }
            }
        }
        Request::Solve2BoneIk {
            node_a,
            node_b,
            end_node,
            clip_id,
            time_s,
            ..
        } => {
            for t in [node_a, node_b, end_node].into_iter().flatten() {
                sym.check_node_or_joint_ref(t, line, strict_refs, errors, warnings);
            }
            if let Some(cid) = clip_id {
                sym.check_ref("clip", cid, line, strict_refs, errors, warnings);
                match time_s {
                    None => errors.push(LintError {
                        line,
                        code: ErrorCode::InvalidParameter,
                        message: "solve_2bone_ik with clip_id requires time_s".into(),
                    }),
                    Some(t) if !t.is_finite() || *t < 0.0 => errors.push(LintError {
                        line,
                        code: ErrorCode::InvalidParameter,
                        message: format!("solve_2bone_ik invalid time_s {t}"),
                    }),
                    _ => {}
                }
            }
        }
        Request::ExportGlb { path, .. } => {
            if let Err(e) = reze_export::reject_usd_glb_target(std::path::Path::new(path)) {
                errors.push(LintError {
                    line,
                    code: e.code,
                    message: e.message,
                });
            }
        }
        Request::LoadScene { .. } | Request::ReplayLog { .. } | Request::ImportGlb { .. } => {
            sym.dynamic_scene_state = true;
        }
        _ => {}
    }
}

fn lint_raw_value(
    sym: &mut SymTable,
    batch_cp: &mut Option<SymTable>,
    val: &Value,
    raw_line: &str,
    line: usize,
    strict_refs: bool,
    errors: &mut Vec<LintError>,
    warnings: &mut Vec<LintWarning>,
) {
    let op_str = val.get("op").and_then(|v| v.as_str()).unwrap_or("");
    if (op_str == "batch" || op_str == "batch_ex") && raw_line.contains('$') {
        if batch_cp.is_some() {
            errors.push(LintError {
                line,
                code: ErrorCode::BatchNesting,
                message: "nested batch inside active begin_batch is forbidden".into(),
            });
            return;
        }
        let validate_only = val
            .get("validate_only")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let Some(ops_arr) = val.get("ops").and_then(|v| v.as_array()) else {
            errors.push(LintError {
                line,
                code: ErrorCode::ParseError,
                message: "batch requires ops array".into(),
            });
            return;
        };
        let cp = sym.clone();
        let err_before = errors.len();
        let mut dummy_cp = None;
        for sub_val in ops_arr {
            let sub_op = sub_val.get("op").and_then(|v| v.as_str()).unwrap_or("");
            if matches!(
                sub_op,
                "begin_batch" | "commit" | "rollback" | "batch" | "batch_ex" | "shutdown"
            ) {
                errors.push(LintError {
                    line,
                    code: ErrorCode::BatchNesting,
                    message: "batch control ops cannot be nested inside batch".into(),
                });
                break;
            }
            let sub_str = serde_json::to_string(sub_val).unwrap_or_default();
            lint_raw_value(
                sym,
                &mut dummy_cp,
                sub_val,
                &sub_str,
                line,
                strict_refs,
                errors,
                warnings,
            );
        }
        if validate_only || errors.len() > err_before {
            *sym = cp;
        }
        return;
    }

    let is_path_op = matches!(
        op_str,
        "import_glb"
            | "load_scene"
            | "save_scene"
            | "export_glb"
            | "export_lod_chain"
            | "replay_log"
            | "render_preview"
            | "reload_kernel"
    );
    if !raw_line.contains('$') || op_str == "set_param" || op_str == "set_params" || is_path_op {
        match parse_wire_request(raw_line) {
            Ok(parsed) => {
                lint_request(
                    sym,
                    batch_cp,
                    &parsed.request,
                    line,
                    strict_refs,
                    errors,
                    warnings,
                );
            }
            Err(e) => {
                errors.push(LintError {
                    line,
                    code: e.code,
                    message: e.message,
                });
            }
        }
        return;
    }

    // Line contains `$`: check undefined param refs & evaluate expression syntax cleanly
    let mut clean_val = val.clone();
    if let Some(obj) = clean_val.as_object_mut() {
        for key in ["expected_rev", "base_rev"] {
            if let Some(v) = obj.remove(key) {
                if !v.is_null() && v.as_u64().is_none() {
                    errors.push(LintError {
                        line,
                        code: ErrorCode::ParseError,
                        message: format!("'{key}' must be a non-negative integer"),
                    });
                    return;
                }
            }
        }
    }

    let mut refs = BTreeSet::new();
    reze_expr::collect_param_refs(&clean_val, &mut refs);
    for r in &refs {
        if !sym.params.contains_key(r) {
            errors.push(LintError {
                line,
                code: ErrorCode::ExprError,
                message: format!("undefined parameter '${r}'"),
            });
            return;
        }
    }

    let resolved_val = match reze_expr::eval_expr_json(&clean_val, &sym.params) {
        Ok(v) => v,
        Err(e) => {
            errors.push(LintError {
                line,
                code: e.code,
                message: e.message,
            });
            return;
        }
    };
    match serde_json::from_value::<Request>(resolved_val) {
        Ok(req) => {
            lint_request(sym, batch_cp, &req, line, strict_refs, errors, warnings);
        }
        Err(e) => {
            errors.push(LintError {
                line,
                code: ErrorCode::ParseError,
                message: format!("invalid request: {e}"),
            });
        }
    }
}

pub fn validate_script_text(text: &str, strict_refs: bool) -> Value {
    let t0 = Instant::now();
    let mut sym = SymTable::default();
    let mut batch_cp: Option<SymTable> = None;
    let mut errors: Vec<LintError> = Vec::new();
    let mut warnings: Vec<LintWarning> = Vec::new();
    let mut lines_checked = 0usize;
    let mut ops_checked = 0usize;
    let mut last_line = 0usize;

    for (idx, raw_line) in text.lines().enumerate() {
        let line_num = idx + 1;
        lines_checked += 1;
        last_line = line_num;
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        ops_checked += 1;
        let val: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                errors.push(LintError {
                    line: line_num,
                    code: ErrorCode::ParseError,
                    message: format!("malformed JSON: {e}"),
                });
                continue;
            }
        };
        lint_raw_value(
            &mut sym,
            &mut batch_cp,
            &val,
            trimmed,
            line_num,
            strict_refs,
            &mut errors,
            &mut warnings,
        );
    }

    if batch_cp.is_some() {
        errors.push(LintError {
            line: last_line.max(1),
            code: ErrorCode::ParseError,
            message: "unexpected EOF inside uncommitted begin_batch".into(),
        });
    }

    if strict_refs {
        for tid in &sym.textures {
            if !sym.used_textures.contains(tid) {
                warnings.push(LintWarning {
                    line: last_line.max(1),
                    message: format!("unused texture '{tid}'"),
                });
            }
        }
        for mid in &sym.materials {
            if !sym.used_materials.contains(mid) {
                warnings.push(LintWarning {
                    line: last_line.max(1),
                    message: format!("unused material '{mid}'"),
                });
            }
        }
        for mid in &sym.meshes {
            if !sym.used_meshes.contains(mid) {
                warnings.push(LintWarning {
                    line: last_line.max(1),
                    message: format!("unused mesh '{mid}'"),
                });
            }
        }
    }

    let elapsed_ms = (t0.elapsed().as_secs_f64() * 1000.0 * 1000.0).round() / 1000.0;
    json!({
        "ok": errors.is_empty(),
        "lines_checked": lines_checked,
        "ops_checked": ops_checked,
        "elapsed_ms": elapsed_ms,
        "errors": errors,
        "warnings": warnings,
    })
}

pub fn cmd_validate_script(args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("validate-script requires <script.jsonl> [--strict-refs] [--json]");
        return 2;
    }
    let mut script_path: Option<String> = None;
    let mut strict_refs = false;
    let mut as_json = false;
    for arg in args {
        match arg.as_str() {
            "--strict-refs" => strict_refs = true,
            "--json" => as_json = true,
            s if s.starts_with('-') => {
                eprintln!("unknown validate-script option: {s}");
                return 2;
            }
            s => {
                if script_path.is_some() {
                    eprintln!("unexpected positional argument: {s}");
                    return 2;
                }
                script_path = Some(s.to_string());
            }
        }
    }
    let Some(path) = script_path else {
        eprintln!("validate-script requires <script.jsonl>");
        return 2;
    };

    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => {
            let err_out = json!({
                "ok": false,
                "lines_checked": 0,
                "ops_checked": 0,
                "elapsed_ms": 0.0,
                "errors": [{
                    "line": 0,
                    "code": ErrorCode::IoError,
                    "message": format!("failed reading '{path}': {e}"),
                }],
                "warnings": [],
            });
            println!(
                "{}",
                if as_json {
                    serde_json::to_string(&err_out).unwrap_or_default()
                } else {
                    serde_json::to_string_pretty(&err_out).unwrap_or_default()
                }
            );
            return 1;
        }
    };

    let report = validate_script_text(&text, strict_refs);
    println!(
        "{}",
        if as_json {
            serde_json::to_string(&report).unwrap_or_default()
        } else {
            serde_json::to_string_pretty(&report).unwrap_or_default()
        }
    );
    if report["ok"].as_bool() == Some(true) {
        0
    } else {
        1
    }
}

#[cfg(test)]
mod formula_warp_tests {
    use super::validate_script_text;

    fn run(x: &str) -> String {
        let script = format!(
            "{}\n{}",
            r#"{"op":"set_param","name":"k","value":0.2}"#,
            r#"{"op":"create_mesh","id":"m","recipe":{"op":"formula_warp","inner":{"op":"box","w":1,"h":1,"d":1},"x":"FX","max_edge":"60 mm"}}"#
                .replace("FX", x)
        );
        validate_script_text(&script, true).to_string()
    }

    #[test]
    fn validates_formulas_and_params() {
        let ok = run("x*(1-y*$k)");
        assert!(ok.contains("\"ok\":true"), "{ok}");
        assert!(run("x+q").contains("unknown name 'q'"));
        assert!(run("(x").contains("missing ')'"));
        assert!(run("x*$nope").contains("undefined parameter"));
    }
}

#[cfg(test)]
mod text_recipe_tests {
    use super::validate_script_text;
    #[test]
    fn text_recipe_length_scope_and_font_validation() {
        let valid = r#"{"op":"create_mesh","id":"letters","recipe":{"op":"text","text":"AOR B8","height":"40 mm","depth":"3 mm","spacing":"1 mm","align":"center"}}"#;
        let ok=validate_script_text(valid,true);
        assert_eq!(ok["ok"],true,"{ok}");
        for bad in [
            valid.replace("40 mm","40 deg"),
            valid.replace("40 mm","0 mm"),
            valid.replace("1 mm","-1 mm"),
            valid.replace("AOR B8"," "),
            valid.replace("\"align\":\"center\"","\"font\":\"custom.ttf\""),
        ] {
            let out=validate_script_text(&bad,true);
            assert_eq!(out["ok"],false,"{out}");
        }
    }
}
