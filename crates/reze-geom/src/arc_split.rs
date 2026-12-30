//! Sample a closed solid at common stations before a deformation. Each cut
//! meets an original edge directly, including both copies of a UV seam.

use std::collections::HashMap;
use std::f64::consts::{PI, TAU};

use glam::DVec3;
use reze_types::{MeshData, RezeError, RezeResult};

use crate::formula::{interpolate_corner, MAX_TRIS};

// The volume of a bent strip approximated by chords scales by sin(step)/step.
// 128 sides per turn keep that error below 0.05%.
const STEP: f64 = PI / 64.;

fn between(cuts: &[f32], a: f32, b: f32) -> &[f32] {
    if a == b {
        return &[];
    }
    let start = cuts.partition_point(|&x| x <= a.min(b));
    let end = cuts.partition_point(|&x| x < a.max(b));
    &cuts[start..end]
}

// Every edge is traversed from low to high, regardless of face winding.
// Cache only the first inserted index. The other points are contiguous.
fn append(
    m: &mut MeshData,
    axis: usize,
    a: u32,
    b: u32,
    cuts: &[f32],
    first: &mut HashMap<(u32, u32), u32>,
    out: &mut Vec<u32>,
) {
    let (p, q) = (m.positions[a as usize], m.positions[b as usize]);
    let stops = between(cuts, p[axis], q[axis]);
    if !stops.is_empty() {
        let &mut start = first.entry((a, b)).or_insert_with(|| {
            let start = m.positions.len() as u32;
            let lo = f64::from(p[axis]);
            for &x in stops {
                let t = (f64::from(x) - lo) / (f64::from(q[axis]) - lo);
                let mix = |p: f32, q: f32| (f64::from(p) * (1. - t) + f64::from(q) * t) as f32;
                let mut point = std::array::from_fn(|k| mix(p[k], q[k]));
                point[axis] = x;
                let (a, b) = (a as usize, b as usize);
                if m.uvs.len() == m.positions.len() {
                    m.uvs
                        .push(std::array::from_fn(|k| mix(m.uvs[a][k], m.uvs[b][k])));
                }
                m.positions.push(point);
                interpolate_corner(m, a, b, t);
            }
            start
        });
        out.extend(start..start + stops.len() as u32);
    }
    out.push(b);
}

// A complete revolution can join only matching rims. Oppositely wound
// internal cap edges cancel, so different cap diagonals are harmless.
fn matching_caps(m: &MeshData, axis: usize, ends: [f32; 2]) -> bool {
    let mut edges = HashMap::new();
    let mut seen = [false; 2];
    for &tri in &m.indices {
        let p = tri.map(|i| m.positions[i as usize]);
        if let Some(end) = ends.iter().position(|&x| p.iter().all(|v| v[axis] == x)) {
            seen[end] = true;
            let [a, b, c] = p.map(|v| [1, 2].map(|j| (v[(axis + j) % 3] + 0.).to_bits()));
            for (a, b) in [(a, b), (b, c), (c, a)] {
                *edges.entry((a.min(b), a.max(b))).or_insert(0) += if a < b { 1 } else { -1 };
            }
        }
    }
    seen == [true; 2] && edges.values().all(|&count| count == 0)
}

// Cap-only corners no longer belong to the joined ring. Keep the side
// corners separate even at the seam, and leave unrelated loose points alone.
fn remove_caps(m: &mut MeshData, mut remove: Vec<bool>) {
    for &i in m.indices.as_flattened() {
        if let Some(flag) = remove.get_mut(i as usize) {
            *flag = false;
        }
    }
    let mut count = 0;
    let shift: Vec<_> = remove
        .iter()
        .map(|&flag| {
            count += u32::from(flag);
            count
        })
        .collect();
    if count == 0 {
        return;
    }
    for i in m.indices.as_flattened_mut() {
        *i -= shift.get(*i as usize).copied().unwrap_or(count);
    }
    fn trim<T>(values: &mut Vec<T>, remove: &[bool]) {
        let mut flags = remove.iter();
        values.retain(|_| !flags.next().copied().unwrap_or(false));
    }
    trim(&mut m.positions, &remove);
    trim(&mut m.normals, &remove);
    trim(&mut m.uvs, &remove);
    trim(&mut m.uvs1, &remove);
    trim(&mut m.colors, &remove);
    trim(&mut m.joints, &remove);
    trim(&mut m.weights, &remove);
}

fn validate_channels(m: &MeshData) -> RezeResult<()> {
    m.validate_uv1()?;
    let n = m.positions.len();
    if [
        m.normals.len(),
        m.uvs.len(),
        m.colors.len(),
        m.joints.len(),
        m.weights.len(),
    ]
    .iter()
    .any(|&len| len != 0 && len != n)
        || m.joints.len() != m.weights.len()
        || !m.mat_slots.is_empty() && m.mat_slots.len() != m.indices.len()
    {
        return Err(RezeError::geom(
            "deformation: inconsistent corner or material counts",
        ));
    }
    Ok(())
}

/// Sample the two phase directions before moving any vertices. Start
/// across the shorter span to avoid long, thin triangles along a seam.
pub(crate) fn wave(
    m: &mut MeshData,
    amplitude: f64,
    frequency: f64,
    retry: bool,
    bend: impl Fn([f64; 3]) -> [f64; 3] + Sync,
) -> RezeResult<()> {
    validate_channels(m)?;
    let checked = m.positions.len();
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    let mut widest = [0_f64; 3];
    let mut height = f64::INFINITY;
    let mut area = 0.;
    for &tri in &m.indices {
        let mut points = [[0.; 3]; 3];
        for (p, id) in points.iter_mut().zip(tri) {
            *p = m
                .positions
                .get(id as usize)
                .ok_or_else(|| RezeError::geom("wave: invalid triangle index"))?
                .map(f64::from);
        }
        for k in 0..3 {
            let [a, b, c] = points.map(|p| p[k]);
            let (left, right) = (a.min(b).min(c), a.max(b).max(c));
            lo[k] = lo[k].min(left);
            hi[k] = hi[k].max(right);
            widest[k] = widest[k].max(right - left);
        }
        let [a, b, c] = points;
        area += ((a[0] - b[0]) * (c[2] - b[2]) - (a[2] - b[2]) * (c[0] - b[0])).abs();
        // For a thickness edge d, the vertical distance between its two
        // perpendicular planes is |d|² / |d.y|, including tilted sheets.
        for i in 0..3 {
            let (p, q) = (points[i], points[(i + 1) % 3]);
            let dy = (p[1] - q[1]).abs();
            if dy > 0. && dy < height {
                let (dx, dz) = (p[0] - q[0], p[2] - q[2]);
                height = height.min(dy + (dx * dx + dz * dz) / dy);
            }
        }
    }
    let span = [0, 1, 2].map(|k| hi[k] - lo[k]);
    // On a cell of phase width d, the height interpolation error is at
    // most |amplitude| d² / 4. Keep each face well within a quarter of
    // the thickness, and limit the slope change on very steep waves.
    let height = height.min(span[1]);
    let count = 32_f64
        .max(8. * (amplitude.abs() / height).sqrt())
        .max(4. * (amplitude * frequency).abs());
    let count = count.log2().ceil().exp2();
    let count = if retry { (2. * count).max(128.) } else { count };
    let density = frequency.abs() * (count / TAU);
    // A triangle fits within one cell. Even allowing for a pitch
    // adjusted by 1%, this projected area cannot fit into MAX_TRIS.
    if area * density * density > 1.03 * MAX_TRIS as f64 {
        return Err(RezeError::geom(format!(
            "wave: frequency exceeds the budget of {MAX_TRIS} triangles"
        )));
    }
    let first = if span[2] <= span[0] { 2 } else { 0 };
    for axis in [first, 2 - first] {
        if widest[axis] == 0. || widest[axis] * density <= 1. {
            continue;
        }
        let n = (span[axis] * density).ceil();
        if !n.is_finite() || n > MAX_TRIS as f64 {
            return Err(RezeError::geom(format!(
                "wave: frequency exceeds the budget of {MAX_TRIS} triangles"
            )));
        }
        let cuts = sampling_planes(m, axis, lo[axis], hi[axis], n as usize)?;
        cut_faces(m, axis, &cuts, &[], true)?;
    }
    // Allow for planes moved slightly to meet existing samples.
    guard_wave(
        m,
        checked,
        bend,
        0.3 * amplitude.abs() * (TAU / count).powi(2),
    )
}

/// Repair a narrow triangle whose longest chord passes its opposite
/// corner. Share the new cut across both copies of a seam.
fn guard_wave(
    m: &mut MeshData,
    mut checked: usize,
    bend: impl Fn([f64; 3]) -> [f64; 3] + Sync,
    limit: f64,
) -> RezeResult<()> {
    let mut y = Vec::<f32>::new();
    for _ in 0..8 {
        if m.positions.len() == checked {
            return Ok(());
        }
        // Cache one component per vertex. Adjacent triangles share the
        // same displacement and do not need to sample the wave again.
        y.extend(
            m.positions[y.len()..]
                .iter()
                .map(|p| bend(p.map(f64::from))[1] as f32),
        );
        let at = |i: usize| {
            [
                f64::from(m.positions[i][0]),
                f64::from(y[i]),
                f64::from(m.positions[i][2]),
            ]
        };
        let Some(marks) = crate::bend_split::chord_cuts(m, &bend, &at, checked, limit)? else {
            return Ok(());
        };
        let mut count = m.indices.len();
        for (tri, mask) in m.indices.iter().zip(&marks) {
            for i in 0..3 {
                if mask[i] {
                    count += 1;
                    if !m.joints.is_empty() && !skin_fits(m, tri[i], tri[(i + 1) % 3]) {
                        return Err(RezeError::geom(
                            "wave: a new corner needs more than four skin influences",
                        ));
                    }
                }
            }
        }
        if count > MAX_TRIS || m.positions.len() > u32::MAX as usize - count {
            return Err(RezeError::geom(format!(
                "wave: needs more than {MAX_TRIS} triangles or too many vertices"
            )));
        }
        checked = m.positions.len();
        crate::formula::split_marked_edges(m, &marks);
    }
    Err(RezeError::geom(
        "wave: cannot resolve narrow triangles at this precision",
    ))
}

/// A steep shear can carry a smooth normal through one of its incident
/// faces, even when the geometric face is correctly oriented. Keep the
/// analytic result everywhere else, including authored back-facing normals.
pub(crate) fn orient_samples(base: &MeshData, m: &mut MeshData) -> RezeResult<()> {
    let vec = |p: [f32; 3]| DVec3::from_array(p.map(f64::from));
    let face = |mesh: &MeshData, tri: [u32; 3]| {
        let [a, b, c] = tri.map(|i| vec(mesh.positions[i as usize]));
        (b - a).cross(c - a)
    };
    let mut affected = HashMap::<u32, Vec<DVec3>>::new();
    for &tri in &m.indices {
        let n = face(m, tri);
        for i in tri {
            if vec(m.normals[i as usize]).dot(n) <= 0. {
                affected.entry(i).or_default();
            }
        }
    }
    if affected.is_empty()
        || (base.normals.len() == base.positions.len()
            && base.indices.iter().any(|&tri| {
                let n = face(base, tri);
                tri.iter()
                    .any(|&i| vec(base.normals[i as usize]).dot(n) <= 0.)
            }))
    {
        return Ok(());
    }
    for &tri in &m.indices {
        for i in tri {
            if let Some(faces) = affected.get_mut(&i) {
                faces.push(face(m, tri).normalize());
            }
        }
    }
    // Project only the affected corners onto the forward side of every
    // incident face. Leave a little margin for storage at f32 precision.
    for (i, faces) in affected {
        let normal = &mut m.normals[i as usize];
        let mut v = vec(*normal);
        for _ in 0..24 {
            let Some(n) = faces.iter().min_by(|a, b| a.dot(v).total_cmp(&b.dot(v))) else {
                break;
            };
            let dot = n.dot(v);
            if dot > 1e-4 {
                break;
            }
            v = (v + *n * (0.1 - dot)).normalize_or_zero();
        }
        *normal = v.as_vec3().to_array();
        if faces.iter().any(|n| n.dot(vec(*normal)) <= 0.) {
            return Err(RezeError::geom(
                "wave: cannot preserve shading on this surface; add segments or reduce amplitude",
            ));
        }
    }
    if !m.tangents.is_empty() {
        m.tangents = crate::uv_adapter::compute_lengyel_tangents(
            &m.positions,
            &m.normals,
            &m.uvs,
            &m.indices,
        );
    }
    Ok(())
}

pub(crate) fn split(
    m: &mut MeshData,
    axis: usize,
    bend: usize,
    lo: f64,
    hi: f64,
    angle: f64,
) -> RezeResult<bool> {
    validate_channels(m)?;
    if angle.abs() > TAU {
        return Err(RezeError::geom(
            "bend: a closed solid cannot wrap through itself beyond one turn",
        ));
    }
    let radius = (hi - lo) / angle;
    let mut widest = 0.;
    for &tri in &m.indices {
        let mut xs = [0.; 3];
        for (x, i) in xs.iter_mut().zip(tri) {
            let p = m
                .positions
                .get(i as usize)
                .ok_or_else(|| RezeError::geom("bend: invalid triangle index"))?;
            if f64::from(p[bend]) / radius >= 1. {
                return Err(RezeError::geom(
                    "bend: material reaches the center of the bend; reduce the angle or thickness",
                ));
            }
            *x = p[axis];
        }
        let [x, y, z] = xs;
        widest = f64::max(
            widest,
            f64::from(x.max(y).max(z)) - f64::from(x.min(y).min(z)),
        );
    }
    let ring = angle.abs() == TAU;
    // A nearly complete turn can round the end face onto the first one.
    // Do not silently seal the gap or keep coincident interior caps.
    if !ring && angle.abs() > 1.5 * PI {
        let s = ((hi - lo) / radius).sin();
        if m.positions.iter().any(|p| {
            f64::from(p[axis]) == hi && (lo + (radius - f64::from(p[bend])) * s) as f32 == lo as f32
        }) {
            return Err(RezeError::geom("bend: the remaining gap is below coordinate precision; widen it or request a full turn"));
        }
    }
    let refine = widest > radius.abs() * STEP;
    if !ring && !refine {
        return Ok(false);
    }
    let ends = [lo as f32, hi as f32];
    if ring && !matching_caps(m, axis, ends) {
        return Err(RezeError::geom(
            "bend: a full turn needs matching end faces",
        ));
    }

    let n = if refine {
        (angle.abs() / STEP).ceil() as usize
    } else {
        1
    };
    let cuts = sampling_planes(m, axis, lo, hi, n)?;
    cut_faces(m, axis, &cuts, if ring { &ends } else { &[] }, false)?;
    Ok(ring)
}

fn sampling_planes(m: &MeshData, axis: usize, lo: f64, hi: f64, n: usize) -> RezeResult<Vec<f32>> {
    // A plane passing within rounding distance of an existing section
    // would create slivers. Move the sampling plane, never the source.
    let pitch = (hi - lo) / n as f64;
    let mut near = vec![(f64::INFINITY, f64::NEG_INFINITY); n - 1];
    for p in &m.positions {
        let x = f64::from(p[axis]);
        let f = (x - lo) / pitch;
        let i = f.round() as usize;
        if i > 0 && i < n && (f - i as f64).abs() < 0.005 {
            let (a, b) = &mut near[i - 1];
            *a = a.min(x);
            *b = b.max(x);
        }
    }
    let cuts: Vec<_> = near
        .into_iter()
        .enumerate()
        .map(|(i, (a, b))| {
            let x = lo + pitch * (i + 1) as f64;
            // For a cluster of slightly different coordinates, as at the
            // poles of a sphere, cut in the clearer gap on either side.
            let reach = pitch * 0.005;
            if a > b {
                x as f32
            } else if a == b {
                a as f32
            } else if a + b > 2. * x {
                ((x - reach + a) * 0.5) as f32
            } else {
                ((x + reach + b) * 0.5) as f32
            }
        })
        .collect();
    if cuts.first() == Some(&(lo as f32))
        || cuts.last() == Some(&(hi as f32))
        || cuts.windows(2).any(|p| p[0] >= p[1])
    {
        return Err(RezeError::geom(
            "deformation: insufficient coordinate precision; move closer to the origin",
        ));
    }
    Ok(cuts)
}

// Any interior point needs every positive influence from both endpoints.
// A four-slot mesh must not silently drop the smaller weights.
fn skin_fits(m: &MeshData, a: u32, b: u32) -> bool {
    let mut ids = [0; 4];
    let mut count = 0;
    for v in [a as usize, b as usize] {
        for (joint, weight) in m.joints[v].into_iter().zip(m.weights[v]) {
            if weight > 0. && !ids[..count].contains(&joint) {
                if count == ids.len() {
                    return false;
                }
                ids[count] = joint;
                count += 1;
            }
        }
    }
    true
}

fn cut_faces(
    m: &mut MeshData,
    axis: usize,
    cuts: &[f32],
    ends: &[f32],
    short_diagonals: bool,
) -> RezeResult<()> {
    let cap = |[x, y, z]: [f32; 3]| x == y && y == z && ends.contains(&x);
    // One extra triangle per cut point. Bound the full result before creating any.
    let mut count = 0;
    for &tri in &m.indices {
        let xyz = tri.map(|i| m.positions[i as usize][axis]);
        if cap(xyz) {
            continue;
        }
        count += 1;
        for (a, b) in [(0, 1), (1, 2), (2, 0)] {
            let added = between(cuts, xyz[a], xyz[b]).len();
            if added != 0 && !m.joints.is_empty() && !skin_fits(m, tri[a], tri[b]) {
                return Err(RezeError::geom(
                    "deformation: a new corner needs more than four skin influences",
                ));
            }
            count += added;
        }
        if count > MAX_TRIS || m.positions.len() > u32::MAX as usize - count {
            return Err(RezeError::geom(format!(
                "deformation: needs more than {MAX_TRIS} triangles or too many vertices"
            )));
        }
    }

    let old = std::mem::take(&mut m.indices);
    let slots = std::mem::take(&mut m.mat_slots);
    let mut remove = if !ends.is_empty() {
        vec![false; m.positions.len()]
    } else {
        Vec::new()
    };
    let mut first = HashMap::new();
    let (mut left, mut right) = (Vec::new(), Vec::new());
    m.indices.reserve_exact(count);
    for (num, tri) in old.into_iter().enumerate() {
        if cap(tri.map(|i| m.positions[i as usize][axis])) {
            for i in tri {
                remove[i as usize] = true;
            }
            continue;
        }
        let mut order = tri;
        let mut reverse = false;
        for (i, j) in [(0, 1), (1, 2), (0, 1)] {
            if m.positions[order[i] as usize][axis] > m.positions[order[j] as usize][axis] {
                order.swap(i, j);
                reverse = !reverse;
            }
        }
        let [a, b, c] = order;
        if between(
            cuts,
            m.positions[a as usize][axis],
            m.positions[c as usize][axis],
        )
        .is_empty()
        {
            m.indices.push(tri);
        } else {
            // Walk both chains of the triangle from A to C in order. The
            // first goes via B, which can lie strictly between two cuts.
            left.clear();
            right.clear();
            append(m, axis, a, b, cuts, &mut first, &mut left);
            append(m, axis, b, c, cuts, &mut first, &mut left);
            append(m, axis, a, c, cuts, &mut first, &mut right);
            let mut emit = |x, y, z| m.indices.push(if reverse { [x, z, y] } else { [x, y, z] });
            let at = |i: u32| m.positions[i as usize][axis];
            let (mut i, mut j) = (0, 0);
            emit(a, left[i], right[j]);
            // A second cutting direction can bias the volume of a thin
            // sheet if every cell is divided the same way. Prefer the
            // shorter diagonal when both sides meet the same plane.
            let distance2 = |a: u32, b: u32| {
                let p = m.positions[a as usize];
                let q = m.positions[b as usize];
                let d = |k: usize| f64::from(p[k]) - f64::from(q[k]);
                d(0) * d(0) + d(1) * d(1) + d(2) * d(2)
            };
            while left[i + 1] != c || right[j + 1] != c {
                let (l, r) = (left[i + 1], right[j + 1]);
                let advance_left = at(l) < at(r)
                    || (at(l) == at(r)
                        && (!short_diagonals || distance2(l, right[j]) < distance2(left[i], r)));
                if r == c || (l != c && advance_left) {
                    emit(left[i], left[i + 1], right[j]);
                    i += 1;
                } else {
                    emit(left[i], right[j + 1], right[j]);
                    j += 1;
                }
            }
            emit(left[i], c, right[j]);
        }
        if let Some(&slot) = slots.get(num) {
            m.mat_slots.resize(m.indices.len(), slot);
        }
    }
    if !ends.is_empty() {
        remove_caps(m, remove);
    }
    debug_assert_eq!(m.indices.len(), count);
    Ok(())
}

// A bend stretches a slice at coordinate y by 1 - y/r. Its exact integral
// on each tetrahedron is the volume times that factor at the centroid.
// Check the stored triangles too. A distant origin can round distinct
// samples together, even if the original strip is representable.
pub(crate) fn check_volume(
    base: &MeshData,
    bent: &MeshData,
    axis: usize,
    curvature: f64,
) -> RezeResult<()> {
    let measure = |mesh: &MeshData, scale: f64| {
        let at = |i: u32| {
            let [x, y, z] = mesh.positions[i as usize];
            [x as f64, y as f64, z as f64]
        };
        let origin = at(mesh.indices.first()?[0]);
        let mut total = 0.;
        for &t in &mesh.indices {
            let [p, q, r] = [at(t[0]), at(t[1]), at(t[2])];
            let [dx, dy, dz] = [q[0] - p[0], q[1] - p[1], q[2] - p[2]];
            let [ex, ey, ez] = [r[0] - p[0], r[1] - p[1], r[2] - p[2]];
            let [x, y, z] = [dy * ez - dz * ey, dz * ex - dx * ez, dx * ey - dy * ex];
            if x == 0. && y == 0. && z == 0. {
                return None;
            }
            let h = (origin[axis] + p[axis] + q[axis] + r[axis]) * 0.25;
            let vol = (p[0] - origin[0]) * x + (p[1] - origin[1]) * y + (p[2] - origin[2]) * z;
            total += vol * (1. - h * scale);
        }
        Some(total)
    };
    if let (Some(want), Some(actual)) = (measure(base, curvature), measure(bent, 0.)) {
        if want > 0. && (actual - want).abs() <= want * 0.001 {
            return Ok(());
        }
    }
    Err(RezeError::geom("deformation: cannot preserve a solid at this precision; move closer to the origin or add segments"))
}
