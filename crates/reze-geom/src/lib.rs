pub mod bend_split;
pub mod bevel;
pub mod cards;
pub mod bulk;
pub mod detail;
pub mod collision;
pub mod courses;
pub mod csg;
pub mod edit;
pub mod extrude_lathe;
mod arc_split;
mod carry;
mod coarse;
mod flats;
mod fold;
pub mod formula;
mod imported;
mod holes;
pub mod known;
pub mod lod;
pub mod memo;
pub mod modify;
pub mod normals_uv;
pub mod ops;
pub mod outline;
pub mod primitives;
pub mod subdiv;
pub mod surface;
pub mod sweep;
pub mod uv_adapter;

pub use collision::generate_collision_proxy;
pub use lod::generate_lod_chain;

use crate::normals_uv::ensure_valid_normals_and_uvs;
use reze_ops::GeomOp;
use reze_types::{MeshData, RezeError, RezeResult};

/// Evaluate a `GeomOp` tree into a validated `MeshData` with warnings.
pub fn eval_geom_op(op: &GeomOp, closed: bool) -> RezeResult<(MeshData, Vec<String>)> {
    if closed && cards::contains_cards(op) {
        return Err(RezeError::invalid("surface_cards requires closed:false"));
    }
    let mut warnings = Vec::new();
    let mut mesh = eval_inner(op, &mut warnings)?;
    mesh.closed = closed;

    ensure_valid_normals_and_uvs(&mut mesh);
    if mesh.mat_slots.len() != mesh.indices.len() {
        mesh.mat_slots = vec![0; mesh.indices.len()];
    }
    bulk::validate(&mesh)?;
    Ok((mesh, warnings))
}

/// Evaluates every op on all cores. Results keep the order of `ops`, so output never depends on
/// timing.
fn eval_all(ops: &[GeomOp]) -> Vec<RezeResult<(bulk::Batch, Vec<String>)>> {
    use rayon::prelude::*;
    ops.par_iter()
        .map(|op| {
            let mut notes = Vec::new();
            eval_batch(op, &mut notes).map(|batch| (batch, notes))
        })
        .collect()
}

/// One part of a merge. Copies and moves are left to `bulk::join`, which writes them in place.
fn eval_batch(op: &GeomOp, warnings: &mut Vec<String>) -> RezeResult<bulk::Batch> {
    match op {
        GeomOp::Placed { inner, places } => {
            bulk::Batch::placed(eval_inner(inner, warnings)?, places)
        }
        _ => Ok(bulk::Batch::once(eval_inner(op, warnings)?)),
    }
}

/// Shared native text scalar/scope validation for the daemon and geometry evaluator.
pub fn validate_text_input(text: &str, height: f64, depth: f64, spacing: f64) -> RezeResult<()> {
    reze_glyph::validate_native_inputs(text, height, depth, spacing).map_err(RezeError::invalid)
}

pub(crate) fn eval_inner(op: &GeomOp, warnings: &mut Vec<String>) -> RezeResult<MeshData> {
    memo::through(op, warnings, eval_op)
}

/// Cuts, joins or overlaps the two finished sides of a boolean.
fn combined(op: &GeomOp, ml: RezeResult<MeshData>, mr: RezeResult<MeshData>) -> RezeResult<MeshData> {
    let GeomOp::Boolean { kind, lhs, rhs } = op else { unreachable!("only booleans have two sides") };
    // cutting with nothing, or adding nothing, changes nothing
    if mr.as_ref().is_err_and(csg::left_nothing) && *kind != reze_ops::BooleanOp::Intersection {
        return ml;
    }
    if ml.as_ref().is_err_and(csg::left_nothing) && *kind == reze_ops::BooleanOp::Union {
        return mr;
    }
    let (ml, mr) = (ml?, mr?);
    // looks, marks, normals and texture positions come through the cut by themselves
    csg::boolean_csg(*kind, &ml, &mr).map_err(|mut e| {
        for (side, op, role) in [("lhs", lhs, "the shape that is cut"), ("rhs", rhs, "the second shape")] {
            let name = format!("boolean {side} operand");
            if e.message.contains(&name) {
                e.message = e.message.replace(&name, &format!("{name} ({role}: {})", describe(op)));
                if e.message.contains("is not a closed 2-manifold") {
                    e.message += "; it is open there. Close it: give it a wall with shell(), or fill its holes with close_holes()";
                }
            }
        }
        e
    })
}

fn eval_op(op: &GeomOp, warnings: &mut Vec<String>) -> RezeResult<MeshData> {
    match op {
        GeomOp::Box { w, h, d, segs } => primitives::make_box(
            w.as_length_m()?,
            h.as_length_m()?,
            d.as_length_m()?,
            *segs,
        ),
        GeomOp::BoxPro {
            w,
            h,
            d,
            segs,
            corner_radii,
            rim_bevel,
            origin,
        } => {
            let rb = match rim_bevel {
                Some(s) => Some(s.as_length_m()?),
                None => None,
            };
            primitives::make_box_pro(
                w.as_length_m()?,
                h.as_length_m()?,
                d.as_length_m()?,
                *segs,
                corner_radii.as_ref(),
                rb,
                *origin,
                warnings,
            )
        }
        GeomOp::Cylinder { r, h, segs } => {
            primitives::make_cylinder(r.as_length_m()?, h.as_length_m()?, *segs)
        }
        GeomOp::CylinderPro { r, h, segs, origin } => {
            let mut m = primitives::make_cylinder(r.as_length_m()?, h.as_length_m()?, *segs)?;
            primitives::apply_origin(&mut m, *origin);
            Ok(m)
        }
        GeomOp::Cone { r1, r2, h, segs } => {
            primitives::make_cone(r1.as_length_m()?, r2.as_length_m()?, h.as_length_m()?, *segs)
        }
        GeomOp::ConePro {
            r1,
            r2,
            h,
            segs,
            origin,
        } => {
            let mut m = primitives::make_cone(
                r1.as_length_m()?,
                r2.as_length_m()?,
                h.as_length_m()?,
                *segs,
            )?;
            primitives::apply_origin(&mut m, *origin);
            Ok(m)
        }
        GeomOp::Sphere { r, segs } => primitives::make_sphere(r.as_length_m()?, *segs),
        GeomOp::Torus {
            major_r,
            minor_r,
            maj_segs,
            min_segs,
        } => primitives::make_torus(
            major_r.as_length_m()?,
            minor_r.as_length_m()?,
            *maj_segs,
            *min_segs,
        ),
        GeomOp::Text { text, height, depth, spacing, align, font: _ } => {
            let height = height.as_length_m()?;
            let depth = depth.as_length_m()?;
            let spacing = spacing.as_ref().map(|s| s.as_length_m()).transpose()?.unwrap_or(0.0);
            let align = match align {
                reze_ops::TextAlign::Left => reze_glyph::Align::Left,
                reze_ops::TextAlign::Center => reze_glyph::Align::Center,
                reze_ops::TextAlign::Right => reze_glyph::Align::Right,
            };
            let layout = reze_glyph::native_text_geometry(text, height, depth, spacing, align)
                .map_err(RezeError::invalid)?;
            // Recipe is generated solely by the bounded embedded-font implementation,
            // then parsed into native typed extrude/merge operations.
            let generated: GeomOp = serde_json::from_value(layout.recipe)
                .map_err(|e| RezeError::geom(format!("text geometry recipe conversion failed: {e}")))?;
            eval_inner(&generated, warnings)
        }
        GeomOp::ExtrudeProfile {
            outer,
            holes,
            depth,
        } => extrude_lathe::make_extrude(outer, holes, depth.as_length_m()?),
        GeomOp::ExtrudeProfilePro {
            outer,
            holes,
            depth,
            rim_bevel,
            bevel_segs,
            origin,
        } => {
            let rb = match rim_bevel {
                Some(s) => Some(s.as_length_m()?),
                None => None,
            };
            extrude_lathe::make_extrude_pro(
                outer,
                holes,
                depth.as_length_m()?,
                rb,
                *bevel_segs,
                *origin,
                warnings,
            )
        }
        GeomOp::Lathe {
            profile,
            angle,
            segs,
            cap_ends,
        } => extrude_lathe::make_lathe(profile, angle.as_angle_rad()?, *segs, *cap_ends),
        GeomOp::Loft { sections, closed } => sweep::make_loft(sections, *closed),
        GeomOp::Tube {
            path,
            radii,
            radial_segs,
            cap_ends,
        } => sweep::make_tube(path, radii, *radial_segs, *cap_ends),
        GeomOp::LinearArray { inner, count, step } => {
            let base = eval_inner(inner, warnings)?;
            ops::make_linear_array(&base, *count, step)
        }
        GeomOp::PolarArray {
            inner,
            count,
            axis,
            radius,
            total_angle,
            rotate_instances,
        } => {
            let base = eval_inner(inner, warnings)?;
            ops::make_polar_array(
                &base,
                *count,
                *axis,
                radius.as_length_m()?,
                total_angle.as_angle_rad()?,
                *rotate_instances,
            )
        }
        GeomOp::Mirror { inner, axis } => {
            let base = eval_inner(inner, warnings)?;
            Ok(ops::mirror_mesh(&base, *axis))
        }
        GeomOp::Transform {
            inner,
            translation,
            rotation,
            scale,
        } => {
            let base = eval_inner(inner, warnings)?;
            ops::transform_mesh(base, translation, rotation, *scale)
        }
        GeomOp::Merge { ops: sub_ops } => {
            if sub_ops.is_empty() {
                return Err(RezeError::geom("merge requires at least one op"));
            }
            let (mut nothing, mut gone) = (None, 0);
            let mut parts = Vec::with_capacity(sub_ops.len());
            for part in eval_all(sub_ops) {
                let (mesh, notes) = match part {
                    // a piece that a cut took away whole; the others stay
                    Err(e) if csg::left_nothing(&e) => {
                        nothing = Some(e);
                        gone += 1;
                        continue;
                    }
                    part => part?,
                };
                parts.push(mesh);
                warnings.extend(notes);
            }
            if let (true, Some(e)) = (parts.is_empty(), nothing) {
                return Err(e);
            }
            if gone > 0 {
                let all = sub_ops.len();
                warnings.push(format!("CutWarning: {gone} of {all} pieces are cut away whole and left out"));
            }
            bulk::join(parts)
        }
        GeomOp::Placed { .. } => bulk::join(vec![eval_batch(op, warnings)?]),
        GeomOp::Twist {
            inner,
            axis,
            angle,
            range,
        } => {
            let base = eval_inner(inner, warnings)?;
            ops::twist_mesh(&base, *axis, angle.as_angle_rad()?, range.as_ref())
        }
        GeomOp::Taper {
            inner,
            axis,
            factor,
            range,
        } => {
            let base = eval_inner(inner, warnings)?;
            ops::taper_mesh(&base, *axis, *factor, range.as_ref())
        }
        GeomOp::Bend {
            inner,
            axis,
            bend_axis,
            angle,
        } => {
            let base = eval_inner(inner, warnings)?;
            ops::bend_mesh(&base, *axis, *bend_axis, angle.as_angle_rad()?)
        }
        GeomOp::Warp {
            inner,
            mode,
            amplitude,
            frequency,
        } => {
            let base = eval_inner(inner, warnings)?;
            ops::warp_mesh(&base, *mode, amplitude.as_length_m()?, *frequency)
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
            let base = eval_inner(inner, warnings)?;
            let max_edge = max_edge.as_ref().map(|s| s.as_length_m()).transpose()?;
            let max_bend = max_bend.as_ref().map(|s| s.as_length_m()).transpose()?;
            let axes = [x.as_deref(), y.as_deref(), z.as_deref()];
            let coarse = std::cell::Cell::new(None);
            let out = fold::bend(base, max_edge, max_bend, warnings, |m, max_bend, enough| {
                coarse::warp(m, axes, max_edge, max_bend, enough, *crease_deg, &coarse)
            })?;
            if let Some(edge) = coarse.get() {
                warnings.push(format!(
                    "BendWarning: this bend has waves finer than the triangles, so they come out jagged; add max_edge({:.2}mm), or make the waves wider",
                    (edge * 1e3).max(0.01)
                ));
            }
            Ok(out)
        }
        GeomOp::CreaseNormals { inner, angle_deg } => {
            let base = eval_inner(inner, warnings)?;
            normals_uv::apply_crease_normals(&base, *angle_deg)
        }
        GeomOp::ProjectUv { inner, mode, scale } => {
            let mut base = eval_inner(inner, warnings)?;
            normals_uv::apply_project_uv(&mut base, *mode, *scale)?;
            Ok(base)
        }
        GeomOp::UnwrapUv {
            inner,
            angle_threshold_deg,
            tex_size,
            padding_px,
            hidden,
            marked,
        } => {
            let base = eval_inner(inner, warnings)?;
            reze_types::spent::on(reze_types::spent::Work::Uv, || uv_adapter::apply_unwrap_uv_halving(&base, *angle_threshold_deg, *tex_size, *padding_px, reze_uv::Halve { hidden: *hidden, marked: *marked }))
        }
        GeomOp::Bevel {
            inner,
            width,
            segments,
            angle_threshold_deg,
        } => {
            let base = eval_inner(inner, warnings)?;
            let mut out = bevel::bevel_with_charts(
                &base, width.as_length_m()?, *segments, *angle_threshold_deg, imported::from_file(inner), warnings,
            )?;
            edit::carry_tags(&mut out, &[&base]);
            Ok(imported::keep_normals(out, &[(inner, &base)]))
        }
        GeomOp::Boolean { .. } if holes::is_chain(op) => holes::chain(op, warnings, combined),
        GeomOp::Boolean { lhs, rhs, .. } => {
            let mut notes = Vec::new();
            let (ml, mr) = rayon::join(|| eval_inner(lhs, warnings), || eval_inner(rhs, &mut notes));
            warnings.append(&mut notes);
            combined(op, ml, mr)
        }
        GeomOp::SubdivCage {
            vertices,
            faces,
            levels,
            creases,
            closed,
        } => subdiv::eval_subdiv_cage(vertices, faces, *levels, creases, *closed),
        GeomOp::Subdiv {
            inner,
            levels,
            creases,
            preserve_uvs,
        } => {
            let base = eval_inner(inner, warnings)?;
            subdiv::eval_subdiv(&base, *levels, creases, *preserve_uvs)
        }
        GeomOp::SweepProfile {
            profile,
            path,
            scales,
            twists_deg,
            curve_samples,
            cap_ends,
            corner_fillet,
            fillet_segs,
            closed_curve,
            banks,
            span,
        } => {
            if let Some(banks) = banks {
                let outline = profile.iter().map(|p| Ok([p[0].as_length_m()?, p[1].as_length_m()?])).collect::<RezeResult<Vec<_>>>()?;
                return modify::sweep(&outline, &modify::path(path, Some(banks))?, *span);
            }
            let cf = match corner_fillet {
                Some(s) => Some(s.as_length_m()?),
                None => None,
            };
            sweep::make_sweep_profile(
                profile,
                path,
                scales,
                twists_deg,
                *curve_samples,
                *cap_ends,
                cf,
                *fillet_segs,
                *closed_curve,
            )
        }
        GeomOp::ProfileFillet {
            outer,
            holes,
            radius,
            fillet_segs,
            depth,
            rim_bevel,
            bevel_segs,
            origin,
        } => {
            let rb = match rim_bevel {
                Some(s) => Some(s.as_length_m()?),
                None => None,
            };
            extrude_lathe::make_profile_fillet(
                outer,
                holes,
                radius.as_length_m()?,
                *fillet_segs,
                depth.as_length_m()?,
                rb,
                *bevel_segs,
                *origin,
                warnings,
            )
        }
        GeomOp::RouteCable {
            path,
            radius,
            min_bend_radius,
            radial_segs,
            curve_samples,
            clip_positions_t,
            add_fittings,
            add_clips,
        } => {
            let mbr = match min_bend_radius {
                Some(s) => Some(s.as_length_m()?),
                None => None,
            };
            sweep::make_route_cable(
                path,
                radius.as_length_m()?,
                mbr,
                *radial_segs,
                *curve_samples,
                clip_positions_t,
                *add_fittings,
                *add_clips,
            )
        }
        GeomOp::WeightedNormals {
            inner,
            angle_deg,
            area_weighted,
        } => {
            let base = eval_inner(inner, warnings)?;
            normals_uv::apply_weighted_normals(&base, *angle_deg, *area_weighted)
        }
        GeomOp::OutlineSolid {
            corners,
            depth,
            edge,
            max_slice,
            detail,
        } => outline::make_outline_solid(
            corners,
            depth.as_length_m()?,
            edge.as_ref().map_or(Ok(0.0), |e| e.as_length_m())?,
            max_slice.as_ref().map(|s| s.as_length_m()).transpose()?,
            detail.as_ref().map(|s| s.as_length_m()).transpose()?,
        ),
        GeomOp::Skin(s) => surface::make_skin(s),
        GeomOp::Panel(p) => surface::make_panel(&eval_inner(&p.inner, warnings)?, p),
        GeomOp::Shell(s) => {
            let mut inner = s.inner.clone();
            match reze_ops::surface::open_skin(&mut inner) {
                Ok(Some(skin)) => skin.bare = true,
                Ok(None) => {}
                Err(()) => {
                    return Err(RezeError::invalid(
                        "shell: a skin with an \"open\" end must be hollowed before anything is cut from or joined to it; put shell() right after skin()",
                    ))
                }
            }
            surface::make_shell(&eval_inner(&inner, warnings)?, s.thickness)
        }
        GeomOp::File { path, material, unit, up, .. } => imported::load(path, *material, *unit, up.as_deref()),
        GeomOp::Organic { recipe } => reze_organic::build(recipe),
        GeomOp::Edit { of, steps, only } => {
            // Edits need every source separately, including its skin and
            // tangents. Evaluate each shape directly without a throwaway join.
            if let [s] = of.as_slice() {
                let mesh = eval_inner(&s.shape, warnings)?;
                return edit::apply(&[(mesh, s.paint)], steps, only.as_ref());
            }
            use rayon::prelude::*;
            let parts: Vec<_> = of.par_iter().map(|s| {
                let mut notes = Vec::new();
                eval_inner(&s.shape, &mut notes).map(|m| ((m, s.paint), notes))
            }).collect();
            let mut meshes = Vec::with_capacity(parts.len());
            for part in parts {
                let (mesh, mut notes) = part?;
                warnings.append(&mut notes);
                meshes.push(mesh);
            }
            edit::apply(&meshes, steps, only.as_ref())
        }
        GeomOp::Modify { inner, with } => {
            let base = eval_inner(inner, warnings)?;
            // UV-only changes consume the owned buffers without cloning the mesh
            // or running another closedness check on the same triangles.
            if let reze_ops::Modifier::TileUv { count, offset } = with {
                return modify::tile_uv(base, *count, *offset);
            }
            let other = with.other().map(|o| eval_inner(o, warnings)).transpose()?;
            let mut out = modify::apply(&base, other.as_ref(), with, warnings)?;
            // these build new triangles
            use reze_ops::Modifier::*;
            if matches!(with, Remesh { .. } | Decimate { .. } | Slice { .. } | Wireframe { .. }) {
                edit::carry_tags(&mut out, &[&base]);
            }
            out.closed |= base.closed && csg::is_closed(&out);
            Ok(out)
        }
        GeomOp::SurfaceCards { inner, density, length, width, spread, seed, tiles, groom } => {
            let base = eval_inner(inner, warnings)?;
            let options = cards::CardOptions {
                density: *density,
                length: length.as_length_m()?,
                width: width.as_length_m()?,
                spread: *spread,
                seed: *seed,
                tiles: *tiles,
            };
            match groom {
                None => cards::scatter_cards(&base, options),
                Some(g) => cards::scatter_groom_cards(&base, options, *g),
            }
        }
        GeomOp::RawMesh { mesh } => {
            let m = mesh.clone();
            m.validate()?;
            Ok(m)
        }
    }
}

/// A recipe in a few words for a message, such as "slice of bevel of box".
fn describe(op: &GeomOp) -> String {
    let whole = serde_json::to_value(op).unwrap_or_default();
    let (mut at, mut names) = (&whole, Vec::new());
    while names.len() < 5 {
        let Some(name) = at["op"].as_str() else { break };
        match name {
            "transform" => {}
            "modify" => names.push(at["kind"].as_str().unwrap_or(name)),
            _ => names.push(name),
        }
        at = &at["inner"];
    }
    if names.is_empty() { "shape".into() } else { names.join(" of ") }
}
