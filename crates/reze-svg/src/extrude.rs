//! Even-odd / non-zero hole nesting, `earcutr` triangulation, safe miter bevels, and watertight 3D extrusion.

use crate::flatten::{flatten_doc, flatten_doc_with_shape_ids, signed_area_2d, Contour};
use crate::parser::{parse_svg_or_path, FillRule};
use glam::{Vec2, Vec3};
use reze_types::{MeshData, RezeError, RezeResult};

const CREASE_COS: f32 = 0.788_010_75; // cos(38 deg)

#[derive(Debug, Clone)]
pub struct ExtrudeOptions {
    /// Target bounding-box width in meters (`None` keeps parsed SVG units).
    pub width_m: Option<f64>,
    /// Extrusion thickness along Z in meters (`> 0`).
    pub depth_m: f64,
    /// Front and back 45-degree chamfer bevel size in meters (`>= 0`).
    pub bevel_m: f64,
    /// Adaptive curve flattening tolerance in output meters (`None` picks `span / 1200`).
    pub tol_m: Option<f64>,
    /// Center X and Y around origin (after flipping SVG Y-down to 3D Y-up).
    pub center_xy: bool,
    /// Center Z around origin (`[-depth/2, +depth/2]`); if `false`, `[0, depth]`.
    pub center_z: bool,
    /// Override per-shape `fill-rule` attributes when set.
    pub fill_rule: Option<FillRule>,
}

impl Default for ExtrudeOptions {
    fn default() -> Self {
        Self {
            width_m: None,
            depth_m: 0.02,
            bevel_m: 0.0,
            tol_m: None,
            center_xy: true,
            center_z: true,
            fill_rule: None,
        }
    }
}

/// Parse an inline SVG document or raw path `d`, flatten, nest holes, and extrude.
/// Crossing sub-outlines of one path are unsupported and are refused.
/// Independent SVG elements may overlap, preserving the existing separate-solid
/// behavior; this is not a union of filled SVG geometry.
pub fn extrude_svg_or_path(svg_or_d: &str, opts: &ExtrudeOptions) -> RezeResult<MeshData> {
    if !opts.depth_m.is_finite() || opts.depth_m <= 0.0 {
        return Err(RezeError::invalid("svg: depth must be finite and > 0"));
    }
    if !opts.bevel_m.is_finite() || opts.bevel_m < 0.0 {
        return Err(RezeError::invalid("svg: bevel must be finite and >= 0"));
    }
    if let Some(w) = opts.width_m {
        if !w.is_finite() || w <= 0.0 {
            return Err(RezeError::invalid("svg: width must be finite and > 0"));
        }
    }

    let doc = parse_svg_or_path(svg_or_d)?;
    if doc.shapes.is_empty() {
        return Err(RezeError::geom("svg: document contains no drawable shapes"));
    }

    // First coarse pass determines exact SVG extent so `tol_m` scales cleanly with `width_m`.
    let coarse_tol = match doc.view_box {
        Some([_, _, vw, vh]) => (vw.max(vh) / 200.0).max(1e-6),
        None => 0.25,
    };
    let coarse = flatten_doc(&doc, coarse_tol)?;
    if coarse.is_empty() {
        return Err(RezeError::geom("svg: no closed non-degenerate contours found"));
    }
    let (cmin, cmax) = contour_bounds(&coarse);
    let raw_w = (cmax[0] - cmin[0]).max(1e-9);
    let raw_h = (cmax[1] - cmin[1]).max(1e-9);
    let scale = opts.width_m.map_or(1.0, |w| w / raw_w);
    let target_span = raw_w.max(raw_h) * scale;
    let out_tol = opts.tol_m.unwrap_or_else(|| (target_span / 1200.0).max(1e-6));
    let svg_tol = (out_tol / scale.max(1e-9)).max(1e-9);

    let (contours, shape_ids) = flatten_doc_with_shape_ids(&doc, svg_tol)?;
    extrude_contours_with_shape_ids(&contours, opts, Some(&shape_ids))
}

/// Build a watertight chamfered backing plaque (`width × height`, `z ∈ [-depth, 0]`)
/// and a raised SVG emblem (`z ∈ [0, depth]`) uniformly fitted inside the plaque.
/// The emblem uses the same same-path crossing refusal and separate-element
/// overlap policy as `extrude_svg_or_path`.
pub fn extrude_relief_plaque(
    svg_or_d: &str,
    width_m: f64,
    height_m: f64,
    depth_m: f64,
) -> RezeResult<(MeshData, MeshData)> {
    if !width_m.is_finite() || width_m <= 0.0
        || !height_m.is_finite() || height_m <= 0.0
        || !depth_m.is_finite() || depth_m <= 0.0
    {
        return Err(RezeError::invalid("svg_relief: width, height, and depth must be finite and > 0"));
    }
    let doc = parse_svg_or_path(svg_or_d)?;
    if doc.shapes.is_empty() {
        return Err(RezeError::geom("svg_relief: document contains no drawable shapes"));
    }

    let coarse_tol = match doc.view_box {
        Some([_, _, vw, vh]) => (vw.max(vh) / 200.0).max(1e-6),
        None => 0.25,
    };
    let coarse = flatten_doc(&doc, coarse_tol)?;
    if coarse.is_empty() {
        return Err(RezeError::geom("svg_relief: no closed non-degenerate contours found"));
    }
    let (cmin, cmax) = contour_bounds(&coarse);
    let raw_w = (cmax[0] - cmin[0]).max(1e-9);
    let raw_h = (cmax[1] - cmin[1]).max(1e-9);
    let margin = 0.84;
    let fit_scale = ((width_m * margin) / raw_w).min((height_m * margin) / raw_h);
    let emblem_w = raw_w * fit_scale;
    let out_tol = (width_m.max(height_m) / 1200.0).max(1e-6);
    let svg_tol = (out_tol / fit_scale.max(1e-9)).max(1e-9);
    let (contours, shape_ids) = flatten_doc_with_shape_ids(&doc, svg_tol)?;

    let plaque_bevel = (depth_m * 0.22).min(width_m.min(height_m) * 0.04);
    let hw = width_m * 0.5;
    let hh = height_m * 0.5;
    let plaque_ring = vec![[-hw, -hh], [hw, -hh], [hw, hh], [-hw, hh]];
    let mut plaque = MeshBuild::default();
    let uv_span = width_m.max(height_m);
    emit_group(
        &mut plaque,
        &plaque_ring,
        &[],
        -depth_m,
        0.0,
        plaque_bevel,
        [-hw, -hh],
        uv_span,
    )?;
    let plaque_mesh = plaque.finish()?;

    let emblem_bevel = (depth_m * 0.16).min(emblem_w.min(raw_h * fit_scale) * 0.02);
    let emblem_mesh = extrude_contours_with_shape_ids(
        &contours,
        &ExtrudeOptions {
            width_m: Some(emblem_w),
            depth_m,
            bevel_m: emblem_bevel,
            tol_m: Some(out_tol),
            center_xy: true,
            center_z: false,
            fill_rule: None,
        },
        Some(&shape_ids),
    )?;

    Ok((plaque_mesh, emblem_mesh))
}

struct PolygonGroup {
    outer: Vec<[f64; 2]>,
    holes: Vec<Vec<[f64; 2]>>,
}

/// Convert SVG contours (Y-down) into right-handed 3D Y-up space, resolve even-odd / non-zero hole
/// nesting (including nested island-inside-hole-inside-outer), and extrude to a watertight `MeshData`.
///
/// Bare contours carry no source-path identity. Preserve the legacy behavior
/// here: self-crossing outlines are refused, but separate contours may overlap.
/// Use `extrude_svg_or_path` or `extrude_relief_plaque` to reject crossings
/// between sub-outlines of one known path. Neither mode performs polygon union.
pub fn extrude_contours(contours: &[Contour], opts: &ExtrudeOptions) -> RezeResult<MeshData> {
    extrude_contours_with_shape_ids(contours, opts, None)
}

fn extrude_contours_with_shape_ids(
    contours: &[Contour],
    opts: &ExtrudeOptions,
    shape_ids: Option<&[usize]>,
) -> RezeResult<MeshData> {
    if contours.is_empty() {
        return Err(RezeError::geom("svg: no contours to extrude"));
    }
    if !opts.depth_m.is_finite() || opts.depth_m <= 0.0 {
        return Err(RezeError::invalid("svg: depth must be finite and > 0"));
    }
    if !opts.bevel_m.is_finite() || opts.bevel_m < 0.0 {
        return Err(RezeError::invalid("svg: bevel must be finite and >= 0"));
    }

    let (min_s, max_s) = contour_bounds(contours);
    let raw_w = (max_s[0] - min_s[0]).max(1e-9);
    let scale = opts.width_m.map_or(1.0, |w| w / raw_w);
    let cx = if opts.center_xy { (min_s[0] + max_s[0]) * 0.5 } else { 0.0 };
    let cy = if opts.center_xy { (min_s[1] + max_s[1]) * 0.5 } else { 0.0 };

    if contours.iter().any(|c| crosses_itself(&c.pts)) {
        return Err(RezeError::geom(
            "svg: an outline crosses itself; draw its outer edge instead",
        ));
    }

    // Map SVG (x, y-down) -> 3D (x, -y-up).
    let mut rings: Vec<(Vec<[f64; 2]>, f64, FillRule)> = Vec::with_capacity(contours.len());
    let mut retained_contours = Vec::with_capacity(contours.len());
    for (i, c) in contours.iter().enumerate() {
        let pts: Vec<[f64; 2]> = c
            .pts
            .iter()
            .map(|p| [(p[0] - cx) * scale, -(p[1] - cy) * scale])
            .collect();
        let area = signed_area_2d(&pts);
        if pts.len() >= 3 && area.abs() > 1e-14 {
            rings.push((pts, area, opts.fill_rule.unwrap_or(c.fill_rule)));
            retained_contours.push(i);
        }
    }
    if rings.is_empty() {
        return Err(RezeError::geom("svg: all contours collapsed to zero area"));
    }

    // Inspect only sub-outlines of one known source element. Independent
    // elements retain the previous overlap and global nesting behavior.
    // Check original SVG coordinates before the grouping step loses identity.
    if let Some(ids) = shape_ids {
        debug_assert_eq!(ids.len(), contours.len());
        let mut checked = 0usize;
        let mut start = 0;
        // Shape IDs from flatten_doc_with_shape_ids are monotonically ordered,
        // even after removing degenerate contours.
        while start < retained_contours.len() {
            let shape_id = ids[retained_contours[start]];
            let len = retained_contours[start..].partition_point(|&i| ids[i] == shape_id);
            reject_crossing_contours(
                contours,
                &retained_contours[start..start + len],
                &mut checked,
            )?;
            start += len;
        }
    }
    let groups = build_polygon_groups(rings);
    if groups.is_empty() {
        return Err(RezeError::geom("svg: no solid regions remain after fill-rule resolution"));
    }

    let (mut gmin, mut gmax) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for g in &groups {
        for p in &g.outer {
            gmin[0] = gmin[0].min(p[0]);
            gmin[1] = gmin[1].min(p[1]);
            gmax[0] = gmax[0].max(p[0]);
            gmax[1] = gmax[1].max(p[1]);
        }
    }
    let uv_span = (gmax[0] - gmin[0]).max(gmax[1] - gmin[1]).max(1e-9);
    let (z0, z1) = if opts.center_z {
        (-opts.depth_m * 0.5, opts.depth_m * 0.5)
    } else {
        (0.0, opts.depth_m)
    };

    let mut mesh = MeshBuild::default();
    for g in &groups {
        emit_group(&mut mesh, &g.outer, &g.holes, z0, z1, opts.bevel_m, gmin, uv_span)?;
    }
    mesh.finish()
}

/// True when two edges of one outline properly cross. Touching is not counted.
/// Sorted by left end, so only edges that overlap in x are compared.
fn crosses_itself(pts: &[[f64; 2]]) -> bool {
    let mut edges: Vec<([f64; 2], [f64; 2])> = (0..pts.len())
        .map(|i| (pts[i], pts[(i + 1) % pts.len()]))
        .map(|(a, b)| if a[0] <= b[0] { (a, b) } else { (b, a) })
        .collect();
    edges.sort_by(|p, q| p.0[0].total_cmp(&q.0[0]));
    let side = |a: [f64; 2], b: [f64; 2], p: [f64; 2]| {
        let (u, v) = ([b[0] - a[0], b[1] - a[1]], [p[0] - a[0], p[1] - a[1]]);
        let cross = u[0] * v[1] - u[1] * v[0];
        let slack = 1e-9 * (u[0].hypot(u[1]) * v[0].hypot(v[1]));
        if cross > slack { 1 } else if cross < -slack { -1 } else { 0 }
    };
    edges.iter().enumerate().any(|(i, &(a, b))| {
        edges[i + 1..]
            .iter()
            .take_while(|(c, _)| c[0] < b[0])
            .any(|&(c, d)| side(a, b, c) * side(a, b, d) < 0 && side(c, d, a) * side(c, d, b) < 0)
    })
}

// A contour contact is a crossing only when the two boundaries pass through
// each other. Preserve legacy tangencies and shared boundary runs; this is
// not a polygon union or a general overlap resolver: collinear overlapping runs
// retain legacy shared-boundary behavior.
#[derive(Clone, Copy)]
struct ContourEdge {
    contour: usize,
    start: usize,
    a: [f64; 2],
    b: [f64; 2],
    min_x: f64,
    max_x: f64,
    min_y: f64,
    max_y: f64,
}

impl ContourEdge {
    fn new(contour: usize, start: usize, pts: &[[f64; 2]]) -> Self {
        let a = pts[start];
        let b = pts[(start + 1) % pts.len()];
        Self {
            contour,
            start,
            a,
            b,
            min_x: a[0].min(b[0]),
            max_x: a[0].max(b[0]),
            min_y: a[1].min(b[1]),
            max_y: a[1].max(b[1]),
        }
    }

    fn interval(&self, axis: usize) -> (f64, f64) {
        if axis == 0 { (self.min_x, self.max_x) } else { (self.min_y, self.max_y) }
    }

    fn vertices(self, pts: &[[f64; 2]]) -> [(usize, [f64; 2]); 2] {
        [(self.start, self.a), ((self.start + 1) % pts.len(), self.b)]
    }
}

fn delta(a: [f64; 2], b: [f64; 2]) -> [f64; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn cross_2d(u: [f64; 2], v: [f64; 2]) -> f64 {
    u[0] * v[1] - u[1] * v[0]
}

/// Same angular tolerance as the existing self-crossing check.
fn contour_side(a: [f64; 2], b: [f64; 2], p: [f64; 2]) -> i32 {
    let u = delta(b, a);
    let v = delta(p, a);
    let c = cross_2d(u, v);
    let slack = 1e-9 * u[0].hypot(u[1]) * v[0].hypot(v[1]);
    if c > slack { 1 } else if c < -slack { -1 } else { 0 }
}

/// An actual vertex on the open segment, not an arbitrary point within the
/// angular tolerance. Small roundoff on the determinant is allowed; the
/// dominant-axis bounds remain strict to distinguish shared vertices.
fn on_open_segment(p: [f64; 2], e: ContourEdge) -> bool {
    let u = delta(e.b, e.a);
    let v = delta(p, e.a);
    let c = cross_2d(u, v);
    let slack = 8.0 * f64::EPSILON * ((u[0] * v[1]).abs() + (u[1] * v[0]).abs());
    if c.abs() > slack {
        return false;
    }
    let k = usize::from(u[1].abs() > u[0].abs());
    p[k] > e.a[k].min(e.b[k]) && p[k] < e.a[k].max(e.b[k])
}

fn incident_rays(pts: &[[f64; 2]], i: usize) -> [[f64; 2]; 2] {
    [
        delta(pts[(i + pts.len() - 1) % pts.len()], pts[i]),
        delta(pts[(i + 1) % pts.len()], pts[i]),
    ]
}

/// At a shared vertex, alternating incident rays mean a true penetration.
/// A common outgoing direction or zero edge is not a strict crossing.
fn rays_alternate(a: [[f64; 2]; 2], b: [[f64; 2]; 2]) -> bool {
    let mut rays = [(a[0], false), (a[1], false), (b[0], true), (b[1], true)];
    if rays.iter().any(|(r, _)| *r == [0.0, 0.0]) {
        return false;
    }
    rays.sort_by(|(u, _), (v, _)| u[1].atan2(u[0]).total_cmp(&v[1].atan2(v[0])));
    (0..4).all(|i| {
        let (u, from_b) = rays[i];
        let (v, next_from_b) = rays[(i + 1) % 4];
        let dot = u[0] * v[0] + u[1] * v[1];
        let slack = 1e-9 * u[0].hypot(u[1]) * v[0].hypot(v[1]);
        from_b != next_from_b && !(dot > 0.0 && cross_2d(u, v).abs() <= slack)
    })
}

fn contour_crossing(
    a: ContourEdge,
    b: ContourEdge,
    contours: &[Contour],
) -> Option<[f64; 2]> {
    let sa = contour_side(a.a, a.b, b.a);
    let sb = contour_side(a.a, a.b, b.b);
    let sc = contour_side(b.a, b.b, a.a);
    let sd = contour_side(b.a, b.b, a.b);
    if sa * sb < 0 && sc * sd < 0 {
        let ab = delta(a.b, a.a);
        let cd = delta(b.b, b.a);
        let t = cross_2d(delta(b.a, a.a), cd) / cross_2d(ab, cd);
        return Some([a.a[0] + t * ab[0], a.a[1] + t * ab[1]]);
    }
    let ap = &contours[a.contour].pts;
    let bp = &contours[b.contour].pts;
    // A vertex may cross an edge even when neither of its incident segments
    // has a strict interior/interior intersection.
    for (edge, other, pts) in [(a, b, ap), (b, a, bp)] {
        for (i, p) in edge.vertices(pts) {
            if on_open_segment(p, other)
                && contour_side(other.a, other.b, pts[(i + pts.len() - 1) % pts.len()])
                    * contour_side(other.a, other.b, pts[(i + 1) % pts.len()]) < 0
            {
                return Some(p);
            }
        }
    }
    for (i, p) in a.vertices(ap) {
        for (j, q) in b.vertices(bp) {
            if p == q && rays_alternate(incident_rays(ap, i), incident_rays(bp, j)) {
                return Some(p);
            }
        }
    }
    None
}

/// Exact number of inclusive interval pairs on an axis, irrespective of
/// contour membership or the other axis. Sorting endpoints first avoids
/// spending the comparison budget merely to discover a poor sweep axis.
fn projected_pairs(edges: &[ContourEdge], axis: usize) -> usize {
    let (mut starts, mut ends): (Vec<_>, Vec<_>) =
        edges.iter().map(|e| e.interval(axis)).unzip();
    starts.sort_unstable_by(f64::total_cmp);
    ends.sort_unstable_by(f64::total_cmp);
    let mut ended = 0;
    let mut pairs = 0usize;
    for (i, &start) in starts.iter().enumerate() {
        while ended < ends.len() && ends[ended] < start {
            ended += 1;
        }
        pairs = pairs.saturating_add(i - ended);
    }
    pairs
}

/// Sweep the axis with fewer overlapping edge projections. Inclusive bounds
/// preserve endpoint crossings. Count sweep comparisons, including same-contour
/// and other-axis rejected candidates, to bound this inter-contour check on
/// dense input. Existing self-crossing validation runs separately before this
/// cap. Refuse instead of silently declaring unchecked contours safe.
fn reject_crossing_contours(
    contours: &[Contour],
    retained: &[usize],
    checked: &mut usize,
) -> RezeResult<()> {
    if retained.len() < 2 {
        return Ok(());
    }
    const MAX_CROSSING_COMPARISONS: usize = 16_000_000;
    let mut edges = Vec::new();
    for &i in retained {
        let pts = &contours[i].pts;
        if pts.iter().flatten().any(|x| !x.is_finite()) {
            return Err(RezeError::geom("svg: non-finite contour crossing coordinates"));
        }
        for j in 0..pts.len() {
            if pts[j] != pts[(j + 1) % pts.len()] {
                edges.push(ContourEdge::new(i, j, pts));
            }
        }
    }
    let axis = usize::from(projected_pairs(&edges, 1) < projected_pairs(&edges, 0));
    edges.sort_by(|a, b| {
        a.interval(axis).0.total_cmp(&b.interval(axis).0)
            .then(a.contour.cmp(&b.contour))
            .then(a.start.cmp(&b.start))
    });
    for (i, &a) in edges.iter().enumerate() {
        for &b in &edges[i + 1..] {
            if b.interval(axis).0 > a.interval(axis).1 {
                break;
            }
            *checked += 1;
            if *checked > MAX_CROSSING_COMPARISONS {
                return Err(RezeError::geom("svg: same-path outline crossing comparison budget exceeded"));
            }
            if a.contour == b.contour || a.interval(1-axis).1 < b.interval(1-axis).0
                || b.interval(1-axis).1 < a.interval(1-axis).0
            {
                continue;
            }
            if let Some([x, y]) = contour_crossing(a, b, contours) {
                return Err(RezeError::geom(format!(
                    "svg: outlines {} and {} of the same path cross at ({x:.9}, {y:.9}); draw as separate shapes or merge in the drawing",
                    a.contour + 1, b.contour + 1
                )));
            }
        }
    }
    Ok(())
}

fn contour_bounds(contours: &[Contour]) -> ([f64; 2], [f64; 2]) {
    let mut mn = [f64::INFINITY; 2];
    let mut mx = [f64::NEG_INFINITY; 2];
    for c in contours {
        for p in &c.pts {
            mn[0] = mn[0].min(p[0]);
            mn[1] = mn[1].min(p[1]);
            mx[0] = mx[0].max(p[0]);
            mx[1] = mx[1].max(p[1]);
        }
    }
    (mn, mx)
}

fn ring_bbox(pts: &[[f64; 2]]) -> ([f64; 2], [f64; 2]) {
    let mut mn = [f64::INFINITY; 2];
    let mut mx = [f64::NEG_INFINITY; 2];
    for p in pts {
        mn[0] = mn[0].min(p[0]);
        mn[1] = mn[1].min(p[1]);
        mx[0] = mx[0].max(p[0]);
        mx[1] = mx[1].max(p[1]);
    }
    (mn, mx)
}

fn bbox_contains(outer: ([f64; 2], [f64; 2]), inner: ([f64; 2], [f64; 2])) -> bool {
    const EPS: f64 = 1e-9;
    outer.0[0] <= inner.0[0] + EPS
        && outer.0[1] <= inner.0[1] + EPS
        && outer.1[0] >= inner.1[0] - EPS
        && outer.1[1] >= inner.1[1] - EPS
}

fn test_point(pts: &[[f64; 2]]) -> [f64; 2] {
    // Pick midpoint of longest edge (safer than vertex when corners graze).
    let n = pts.len();
    let mut best = pts[0];
    let mut best_d2 = -1.0;
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let d2 = (b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2);
        if d2 > best_d2 {
            best_d2 = d2;
            best = [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];
        }
    }
    best
}

fn point_in_poly(p: [f64; 2], poly: &[[f64; 2]]) -> bool {
    let mut inside = false;
    let n = poly.len();
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        if (a[1] > p[1]) != (b[1] > p[1]) {
            let x_int = (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0];
            if p[0] < x_int {
                inside = !inside;
            }
        }
    }
    inside
}

/// Resolve outer vs hole loops for both `EvenOdd` and `NonZero` rules, supporting nested islands.
fn build_polygon_groups(mut rings: Vec<(Vec<[f64; 2]>, f64, FillRule)>) -> Vec<PolygonGroup> {
    // Largest |area| first guarantees every enclosing contour precedes its children.
    rings.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
    let n = rings.len();
    let bboxes: Vec<_> = rings.iter().map(|r| ring_bbox(&r.0)).collect();
    let mut parents: Vec<Vec<usize>> = vec![Vec::new(); n];

    for i in 0..n {
        let probe = test_point(&rings[i].0);
        for j in 0..i {
            if rings[j].1.abs() <= rings[i].1.abs() * (1.0 + 1e-12) {
                continue;
            }
            if bbox_contains(bboxes[j], bboxes[i]) && point_in_poly(probe, &rings[j].0) {
                parents[i].push(j);
            }
        }
    }

    // Track emitted outer groups so each hole attaches to its immediate enclosing outer ring.
    let mut is_outer = vec![false; n];
    let mut group_for_outer: Vec<Option<usize>> = vec![None; n];
    let mut groups: Vec<PolygonGroup> = Vec::new();

    for i in 0..n {
        let rule = rings[i].2;
        let orig_sign = if rings[i].1 >= 0.0 { 1i32 } else { -1i32 };
        let kind: Option<bool> = match rule {
            FillRule::EvenOdd => Some(parents[i].len() % 2 == 0),
            FillRule::NonZero => {
                // Only consider non-degenerate outer/hole parents matching winding sum.
                let w_out: i32 = parents[i]
                    .iter()
                    .map(|&j| if rings[j].1 >= 0.0 { 1 } else { -1 })
                    .sum();
                let out_filled = w_out != 0;
                let in_filled = (w_out + orig_sign) != 0;
                if out_filled == in_filled {
                    None
                } else {
                    Some(!out_filled && in_filled)
                }
            }
        };

        match kind {
            Some(true) => {
                let mut outer = rings[i].0.clone();
                if signed_area_2d(&outer) < 0.0 {
                    outer.reverse();
                }
                is_outer[i] = true;
                group_for_outer[i] = Some(groups.len());
                groups.push(PolygonGroup { outer, holes: Vec::new() });
            }
            Some(false) => {
                // Attach to the innermost enclosing outer ring (largest index == smallest area).
                let Some(outer_idx) = parents[i].iter().rev().copied().find(|&j| is_outer[j]) else {
                    continue;
                };
                if let Some(gi) = group_for_outer[outer_idx] {
                    let mut hole = rings[i].0.clone();
                    if signed_area_2d(&hole) > 0.0 {
                        hole.reverse();
                    }
                    groups[gi].holes.push(hole);
                }
            }
            None => {}
        }
    }
    groups
}

/// Compute inward unit-offset direction per vertex (miter-limited) for CCW outers and CW holes.
fn miter_offsets(ring: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let n = ring.len();
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let p_prev = ring[(i + n - 1) % n];
        let p_curr = ring[i];
        let p_next = ring[(i + 1) % n];
        let e1 = Vec2::new((p_curr[0] - p_prev[0]) as f32, (p_curr[1] - p_prev[1]) as f32);
        let e2 = Vec2::new((p_next[0] - p_curr[0]) as f32, (p_next[1] - p_curr[1]) as f32);
        let u1 = if e1.length_squared() > 1e-18 { e1.normalize() } else { Vec2::X };
        let u2 = if e2.length_squared() > 1e-18 { e2.normalize() } else { Vec2::X };
        // Left-hand normal (-y, x) points inward for CCW outer and outward-into-solid for CW hole.
        let n1 = Vec2::new(-u1.y, u1.x);
        let n2 = Vec2::new(-u2.y, u2.x);
        let m = n1 + n2;
        let ml = m.length();
        if ml < 1e-4 {
            out.push([n1.x as f64, n1.y as f64]);
        } else {
            let dir = m / ml;
            let denom = dir.dot(n1).max(0.4); // miter limit = 2.5
            let scale = (1.0 / denom).min(2.5);
            out.push([(dir.x * scale) as f64, (dir.y * scale) as f64]);
        }
    }
    out
}

fn apply_offset(ring: &[[f64; 2]], offs: &[[f64; 2]], dist: f64) -> Vec<[f64; 2]> {
    ring.iter()
        .zip(offs.iter())
        .map(|(p, o)| [p[0] + o[0] * dist, p[1] + o[1] * dist])
        .collect()
}

fn safe_bevel_distance(
    outer: &[[f64; 2]],
    holes: &[Vec<[f64; 2]>],
    outer_offs: &[[f64; 2]],
    hole_offs: &[Vec<[f64; 2]>],
    depth: f64,
    requested: f64,
) -> f64 {
    if requested <= 1e-9 {
        return 0.0;
    }
    let mut b = requested.min(depth * 0.45);

    // Prevent any edge from inverting under vertex miter offsets.
    for (ring, offs) in std::iter::once((outer, outer_offs.to_vec()))
        .chain(holes.iter().zip(hole_offs.iter()).map(|(h, o)| (h.as_slice(), o.clone())))
    {
        let m = ring.len();
        for i in 0..m {
            let j = (i + 1) % m;
            let dp = [ring[j][0] - ring[i][0], ring[j][1] - ring[i][1]];
            let doff = [offs[j][0] - offs[i][0], offs[j][1] - offs[i][1]];
            let dp2 = dp[0] * dp[0] + dp[1] * dp[1];
            let denom = -(dp[0] * doff[0] + dp[1] * doff[1]);
            if denom > 1e-12 {
                b = b.min(0.42 * dp2 / denom);
            }
        }
    }

    // Halve until inset outer stays positive, inset holes stay negative & inside outer,
    // and `earcutr` succeeds cleanly without collapsing thin spokes/filigree.
    let outer_area = signed_area_2d(outer);
    for _ in 0..14 {
        if b <= 1e-6 {
            return 0.0;
        }
        let o_in = apply_offset(outer, outer_offs, b);
        if signed_area_2d(&o_in) <= outer_area * 0.05 {
            b *= 0.5;
            continue;
        }
        let mut ok = true;
        let mut h_ins = Vec::with_capacity(holes.len());
        for (h, ho) in holes.iter().zip(hole_offs.iter()) {
            let hi = apply_offset(h, ho, b);
            let ha = signed_area_2d(&hi);
            // Hole grows into solid so signed area becomes more negative, never flips positive.
            if ha >= -1e-12 || !hi.iter().all(|&p| point_in_poly(p, &o_in)) {
                ok = false;
                break;
            }
            h_ins.push(hi);
        }
        if ok && triangulate_group(&o_in, &h_ins).is_ok() {
            // Confirm no inset hole vertex crosses outside another hole bbox/self-overlap.
            let mut holes_ok = true;
            'pair: for i in 0..h_ins.len() {
                for j in (i + 1)..h_ins.len() {
                    if h_ins[i].iter().any(|&p| point_in_poly(p, &h_ins[j])) {
                        holes_ok = false;
                        break 'pair;
                    }
                }
            }
            if holes_ok && !has_adjacent_flip(&o_in, outer) && !holes_flip(&h_ins, holes) {
                return b;
            }
        }
        b *= 0.5;
    }
    0.0
}

fn has_adjacent_flip(inset: &[[f64; 2]], orig: &[[f64; 2]]) -> bool {
    let n = orig.len();
    for i in 0..n {
        let j = (i + 1) % n;
        let d0 = [orig[j][0] - orig[i][0], orig[j][1] - orig[i][1]];
        let d1 = [inset[j][0] - inset[i][0], inset[j][1] - inset[i][1]];
        if d0[0] * d1[0] + d0[1] * d1[1] <= 0.0 {
            return true;
        }
    }
    false
}

fn holes_flip(insets: &[Vec<[f64; 2]>], origs: &[Vec<[f64; 2]>]) -> bool {
    insets.iter().zip(origs.iter()).any(|(a, b)| has_adjacent_flip(a, b))
}

fn triangulate_group(outer: &[[f64; 2]], holes: &[Vec<[f64; 2]>]) -> RezeResult<(Vec<[f64; 2]>, Vec<usize>)> {
    let mut flat = Vec::with_capacity((outer.len() + holes.iter().map(Vec::len).sum::<usize>()) * 2);
    let mut pts = Vec::with_capacity(outer.len() + holes.iter().map(Vec::len).sum::<usize>());
    for &p in outer {
        flat.push(p[0]);
        flat.push(p[1]);
        pts.push(p);
    }
    let mut hole_indices = Vec::with_capacity(holes.len());
    for h in holes {
        hole_indices.push(pts.len());
        for &p in h {
            flat.push(p[0]);
            flat.push(p[1]);
            pts.push(p);
        }
    }
    let tris = earcutr::earcut(&flat, &hole_indices, 2)
        .map_err(|e| RezeError::geom(format!("svg: earcut triangulation failed: {e:?}")))?;
    if tris.len() < 3 {
        return Err(RezeError::geom("svg: earcut produced no triangles"));
    }
    Ok((pts, tris))
}

#[allow(clippy::too_many_arguments)]
fn emit_group(
    mesh: &mut MeshBuild,
    outer: &[[f64; 2]],
    holes: &[Vec<[f64; 2]>],
    z0: f64,
    z1: f64,
    bevel_req: f64,
    uv_min: [f64; 2],
    uv_span: f64,
) -> RezeResult<()> {
    let outer_offs = miter_offsets(outer);
    let hole_offs: Vec<Vec<[f64; 2]>> = holes.iter().map(|h| miter_offsets(h)).collect();
    let b = safe_bevel_distance(outer, holes, &outer_offs, &hole_offs, z1 - z0, bevel_req);

    let (cap_outer, cap_holes): (Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>) = if b > 0.0 {
        (
            apply_offset(outer, &outer_offs, b),
            holes
                .iter()
                .zip(hole_offs.iter())
                .map(|(h, ho)| apply_offset(h, ho, b))
                .collect(),
        )
    } else {
        (outer.to_vec(), holes.to_vec())
    };

    let (cap_pts, cap_tris) = triangulate_group(&cap_outer, &cap_holes)?;
    let inv_span = (1.0 / uv_span.max(1e-9)) as f32;

    // Front cap (+Z)
    let fbase = mesh.positions.len() as u32;
    for p in &cap_pts {
        mesh.positions.push([p[0] as f32, p[1] as f32, z1 as f32]);
        mesh.normals.push([0.0, 0.0, 1.0]);
        mesh.uvs.push([((p[0] - uv_min[0]) as f32) * inv_span, ((p[1] - uv_min[1]) as f32) * inv_span]);
    }
    for tri in cap_tris.chunks_exact(3) {
        let (a, b_, c) = (cap_pts[tri[0]], cap_pts[tri[1]], cap_pts[tri[2]]);
        let cross = (b_[0] - a[0]) * (c[1] - a[1]) - (b_[1] - a[1]) * (c[0] - a[0]);
        if cross >= 0.0 {
            mesh.push_tri(fbase + tri[0] as u32, fbase + tri[1] as u32, fbase + tri[2] as u32);
        } else {
            mesh.push_tri(fbase + tri[0] as u32, fbase + tri[2] as u32, fbase + tri[1] as u32);
        }
    }

    // Back cap (-Z)
    let bbase = mesh.positions.len() as u32;
    for p in &cap_pts {
        mesh.positions.push([p[0] as f32, p[1] as f32, z0 as f32]);
        mesh.normals.push([0.0, 0.0, -1.0]);
        mesh.uvs.push([((p[0] - uv_min[0]) as f32) * inv_span, ((p[1] - uv_min[1]) as f32) * inv_span]);
    }
    for tri in cap_tris.chunks_exact(3) {
        let (a, b_, c) = (cap_pts[tri[0]], cap_pts[tri[1]], cap_pts[tri[2]]);
        let cross = (b_[0] - a[0]) * (c[1] - a[1]) - (b_[1] - a[1]) * (c[0] - a[0]);
        if cross >= 0.0 {
            mesh.push_tri(bbase + tri[0] as u32, bbase + tri[2] as u32, bbase + tri[1] as u32);
        } else {
            mesh.push_tri(bbase + tri[0] as u32, bbase + tri[1] as u32, bbase + tri[2] as u32);
        }
    }

    // Side walls + optional back/front 45-deg chamfer bands.
    let rings_iter = std::iter::once((outer, cap_outer.as_slice()))
        .chain(holes.iter().zip(cap_holes.iter()).map(|(h, ch)| (h.as_slice(), ch.as_slice())));
    for (main_r, inset_r) in rings_iter {
        if b > 0.0 {
            emit_band(mesh, inset_r, z0, main_r, z0 + b, z0, inv_span);
            emit_band(mesh, main_r, z0 + b, main_r, z1 - b, z0, inv_span);
            emit_band(mesh, main_r, z1 - b, inset_r, z1, z0, inv_span);
        } else {
            emit_band(mesh, main_r, z0, main_r, z1, z0, inv_span);
        }
    }

    Ok(())
}

/// Stitch one closed ring band from `(ra, za)` up to `(rb, zb)` with hard edges at corners >= 38 deg
/// and smooth normals across curved segments, preserving exact quantized positions for watertightness.
fn emit_band(
    mesh: &mut MeshBuild,
    ra: &[[f64; 2]],
    za: f64,
    rb: &[[f64; 2]],
    zb: f64,
    z_origin: f64,
    inv_span: f32,
) {
    let m = ra.len();
    let mut face_n = Vec::with_capacity(m);
    let mut arc = vec![0.0f32; m + 1];
    for i in 0..m {
        let j = (i + 1) % m;
        let a0 = Vec3::new(ra[i][0] as f32, ra[i][1] as f32, za as f32);
        let b0 = Vec3::new(rb[i][0] as f32, rb[i][1] as f32, zb as f32);
        let a1 = Vec3::new(ra[j][0] as f32, ra[j][1] as f32, za as f32);
        // Outward winding matches `[b0, a0, a1, b1]`: `(a0 - b0) × (a1 - b0)`.
        let n = (a0 - b0).cross(a1 - b0);
        let n = if n.length_squared() > 1e-18 { n.normalize() } else { Vec3::X };
        face_n.push(n);
        arc[i + 1] = arc[i] + ((ra[j][0] - ra[i][0]).hypot(ra[j][1] - ra[i][1]) as f32);
    }
    let va = ((za - z_origin) as f32) * inv_span;
    let vb = ((zb - z_origin) as f32) * inv_span;

    for i in 0..m {
        let j = (i + 1) % m;
        let n_curr = face_n[i];
        let n_prev = face_n[(i + m - 1) % m];
        let n_next = face_n[j];
        let n_start = if n_curr.dot(n_prev) >= CREASE_COS {
            let s = n_curr + n_prev;
            if s.length_squared() > 1e-12 { s.normalize() } else { n_curr }
        } else {
            n_curr
        };
        let n_end = if n_curr.dot(n_next) >= CREASE_COS {
            let s = n_curr + n_next;
            if s.length_squared() > 1e-12 { s.normalize() } else { n_curr }
        } else {
            n_curr
        };
        let u0 = arc[i] * inv_span;
        let u1 = arc[i + 1] * inv_span;
        let base = mesh.positions.len() as u32;
        mesh.positions.push([rb[i][0] as f32, rb[i][1] as f32, zb as f32]);
        mesh.normals.push(n_start.to_array());
        mesh.uvs.push([u0, vb]);
        mesh.positions.push([ra[i][0] as f32, ra[i][1] as f32, za as f32]);
        mesh.normals.push(n_start.to_array());
        mesh.uvs.push([u0, va]);
        mesh.positions.push([ra[j][0] as f32, ra[j][1] as f32, za as f32]);
        mesh.normals.push(n_end.to_array());
        mesh.uvs.push([u1, va]);
        mesh.positions.push([rb[j][0] as f32, rb[j][1] as f32, zb as f32]);
        mesh.normals.push(n_end.to_array());
        mesh.uvs.push([u1, vb]);
        mesh.push_tri(base, base + 1, base + 2);
        mesh.push_tri(base, base + 2, base + 3);
    }
}

#[derive(Default)]
struct MeshBuild {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    indices: Vec<[u32; 3]>,
}

impl MeshBuild {
    #[inline]
    fn push_tri(&mut self, a: u32, b: u32, c: u32) {
        self.indices.push([a, b, c]);
    }

    fn finish(self) -> RezeResult<MeshData> {
        let md = MeshData {
            mat_slots: vec![0; self.indices.len()],
            positions: self.positions,
            normals: self.normals,
            uvs: self.uvs,
            indices: self.indices,
            closed: true,
            ..Default::default()
        };
        md.validate()?;
        Ok(md)
    }
}
