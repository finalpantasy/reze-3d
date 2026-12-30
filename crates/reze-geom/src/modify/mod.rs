//! Modifiers and edit tools on finished meshes. All distances are meters.

mod banked;
mod wrap_on;
pub use curve::Spots;
pub(crate) mod curve;
mod edit;
mod remesh;
mod surface;
mod topo;

pub(crate) use banked::sweep;
pub use curve::Path;
pub use topo::is_watertight;

use crate::surface::Ground;
use reze_ops::{Modifier, Select};
use reze_types::{MeshData, RezeError, RezeResult, ScalarInput};

/// The answer of a slice that takes everything.
pub(crate) const SLICED_AWAY: &str = "slice: nothing is left on the side you kept";

/// No step may make more triangles than this.
const MAX_TRIS: usize = 5_000_000;

fn bad(m: impl Into<String>) -> RezeError {
    RezeError::invalid(m.into())
}

fn len(s: &ScalarInput) -> RezeResult<f64> {
    s.as_length_m()
}

fn point(p: &[ScalarInput; 3]) -> RezeResult<glam::DVec3> {
    Ok(glam::DVec3::new(len(&p[0])?, len(&p[1])?, len(&p[2])?))
}

/// The line through `points`: a route when banks (degrees) are given.
pub(crate) fn path(points: &[[ScalarInput; 3]], banks: Option<&[f64]>) -> RezeResult<Path> {
    let Some(banks) = banks else { return Path::new(points) };
    let points = points.iter().map(point).collect::<RezeResult<Vec<_>>>()?;
    let banks: Vec<f64> = banks.iter().map(|b| b.to_radians()).collect();
    Path::banked(&points, &banks)
}

fn positive(s: &ScalarInput, what: &str) -> RezeResult<f64> {
    let v = len(s)?;
    if v > 0.0 && v.is_finite() {
        Ok(v)
    } else {
        Err(bad(format!("{what} must be more than zero, got {v} m")))
    }
}

fn budget(tris: usize, what: &str) -> RezeResult<()> {
    if tris > MAX_TRIS {
        Err(bad(format!(
            "{what} would make {tris} triangles (limit {MAX_TRIS}); use fewer copies or a larger size"
        )))
    } else {
        Ok(())
    }
}

/// Positive independent scales preserve tangent directions and handedness.
/// Integer multiples of a tile still meet along the same repeating seams.
pub(crate) fn tile_uv(
    mut mesh: MeshData,
    count: [u32; 2],
    offset: [f64; 2],
) -> RezeResult<MeshData> {
    mesh.validate_uv1()?;
    if mesh.indices.is_empty() || mesh.uvs.len() != mesh.positions.len() || mesh.uvs.is_empty() {
        return Err(bad("tile_uv needs an existing UV0 coordinate at each vertex"));
    }
    if count.contains(&0) || count.iter().any(|&n| n > (1 << 24)) {
        return Err(bad("tile_uv needs positive whole counts representable in UV0"));
    }
    for uv in &mut mesh.uvs {
        for k in 0..2 {
            let value = (uv[k] as f64 * count[k] as f64 + offset[k]) as f32;
            if !value.is_finite() {
                return Err(bad("tile_uv produced a non-finite coordinate"));
            }
            uv[k] = value;
        }
    }
    Ok(mesh)
}

pub fn apply(
    base: &MeshData,
    other: Option<&MeshData>,
    with: &Modifier,
    warnings: &mut Vec<String>,
) -> RezeResult<MeshData> {
    base.validate_uv1()?;
    let unsupported=match with{
        Modifier::Decimate{..}=>Some("decimate"),
        Modifier::Remesh{..}=>Some("remesh"),
        Modifier::Slice{..}=>Some("slice with new cap"),
        Modifier::Wireframe{..}=>Some("wireframe"),
        Modifier::Faces{..}=>Some("modifier faces (topology edit)"),
        _=>None,
    };
    if let Some(name)=unsupported{base.refuse_uv1(name)?;}
    if base.indices.is_empty() {
        return Err(bad("the shape to modify is empty"));
    }
    let need = || other.ok_or_else(|| bad("this step needs a second shape"));
    match with {
        Modifier::Along {
            points,
            count,
            spacing,
            on,
        } => {
            let spacing = spacing.as_ref().map(|s| positive(s, "along: spacing")).transpose()?;
            let path = Path::new(points)?;
            if on.is_none() {
                return curve::along(base, &path, *count, spacing, None);
            }
            let ground = Ground::new(need()?);
            curve::along(base, &path.on(&ground)?, *count, spacing, Some(&ground))
        }
        Modifier::BendAlong { points, on, banks } => {
            let path = path(points, banks.as_deref())?;
            if on.is_none() {
                return curve::bend_along(base, &path);
            }
            let ground = Ground::new(need()?);
            curve::lay(base, &path.on(&ground)?, &ground)
        }
        Modifier::Ring { count, radius } => curve::ring(base, *count, len(radius)?),
        Modifier::Grid { count, spacing } => {
            let s = point(spacing)?;
            curve::grid(base, *count, s)
        }
        Modifier::Scatter {
            count,
            seed,
            scale,
            tilt,
            ..
        } => curve::scatter(base, need()?, *count, *seed, *scale, tilt.as_angle_rad()?),
        Modifier::Decimate { ratio, triangles } => {
            remesh::decimate(base, *ratio, *triangles, warnings)
        }
        Modifier::Remesh { size } => remesh::remesh(base, positive(size, "remesh: size")?),
        Modifier::Smooth { strength, times } => surface::smooth(base, *strength, *times),
        Modifier::Displace { amount, size, seed } => {
            surface::displace(base, len(amount)?, positive(size, "displace: noise size")?, *seed)
        }
        Modifier::Lattice {
            divisions,
            moves,
            bounds,
        } => surface::lattice(base, *divisions, moves, *bounds),
        Modifier::Shrinkwrap { offset, .. } => surface::shrinkwrap(base, need()?, len(offset)?),
        Modifier::WrapOn { from, .. } => wrap_on::wrap_on(base, need()?, glam::DVec3::from_array(*from)),
        Modifier::Slice { point: p, normal } => {
            edit::slice(base, point(p)?, glam::DVec3::from_array(*normal))
        }
        Modifier::TileUv { count, offset } => tile_uv(base.clone(), *count, *offset),
        Modifier::Wireframe { thickness } => {
            edit::wireframe(base, positive(thickness, "wireframe: thickness")?, warnings)
        }
        Modifier::Faces { select, edits } => {
            let select = match select {
                Select::Direction { toward, angle } => edit::Pick::Toward(
                    glam::DVec3::from_array(*toward),
                    angle
                        .as_ref()
                        .map(|a| a.as_angle_rad())
                        .transpose()?
                        .unwrap_or(30f64.to_radians()),
                ),
                Select::Inside { min, max } => edit::Pick::Inside(point(min)?, point(max)?),
            };
            edit::faces(base, select, edits)
        }
    }
}
