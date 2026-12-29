//! Deterministic bone weight editing: paint, smooth, limit, mirror, and invariant checks.
//!
//! Coordinates follow [`crate`]: meters, +y up, +z forward, +x is the creature's left.

use crate::skin::{place_key, Weights};
use glam::{DMat3, DMat4, DVec3};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// Maximum glTF influences per vertex in `JOINTS_0` / `WEIGHTS_0`.
pub const MAX_INFLUENCES: usize = 4;
/// Maximum number of unmatched vertices recorded as samples in [`MirrorReport`].
pub const MAX_UNMATCHED_SAMPLES: usize = 16;
const EPS: f64 = 1e-5;
const CENTER_EPS: f32 = 1e-6;

/// How [`weight_paint`] combines the target weight with a vertex's current weight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlendMode {
    Set,
    Add,
    Max,
    Mul,
}

impl BlendMode {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "set" => Ok(Self::Set),
            "add" => Ok(Self::Add),
            "max" => Ok(Self::Max),
            "mul" => Ok(Self::Mul),
            other => Err(format!("unknown weight blend mode '{other}' (use set, add, max or mul)")),
        }
    }
}

/// Edge weighting for [`weight_smooth`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmoothKind {
    Cotangent,
    Uniform,
}

impl SmoothKind {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "cotangent" => Ok(Self::Cotangent),
            "uniform" => Ok(Self::Uniform),
            other => Err(format!("unknown weight smooth kernel '{other}' (use cotangent or uniform)")),
        }
    }
}

/// Spatial rule controlling where [`weight_paint`] acts and with what strength in `0..=1`.
#[derive(Clone, Debug, PartialEq)]
pub enum WeightRegion {
    All,
    Sphere { center: DVec3, radius: f64, falloff: f64 },
    Box { lo: DVec3, hi: DVec3, falloff: f64 },
    Ramp { axis: DVec3, from: f64, to: f64 },
    Normal { dir: DVec3, max_angle_rad: f64 },
    Side { sign: i8, falloff: f64 },
    /// Evaluates `inner` after mapping `(pos, normal)` back through `inv = M^-1` so painted
    /// weight regions follow subsequent `move`, `rotate`, `scale`, and `mirror` transforms.
    Transformed { inv: DMat4, normal_mat: DMat3, inner: Box<WeightRegion> },
    And(Vec<WeightRegion>),
    Or(Vec<WeightRegion>),
    Not(Box<WeightRegion>),
}

fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    if (edge1 - edge0).abs() <= 1e-12 {
        return if x >= edge0 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn finite3(v: DVec3, what: &str) -> Result<(), String> {
    if v.is_finite() {
        Ok(())
    } else {
        Err(format!("{what} must be finite"))
    }
}

fn json_vec3(v: &Value, what: &str) -> Result<DVec3, String> {
    let a = v
        .as_array()
        .filter(|a| a.len() == 3)
        .ok_or_else(|| format!("{what} must be a 3-number array"))?;
    let mut out = [0.0; 3];
    for (o, x) in out.iter_mut().zip(a) {
        *o = x.as_f64().ok_or_else(|| format!("{what} entries must be numbers"))?;
    }
    let d = DVec3::from_array(out);
    finite3(d, what)?;
    Ok(d)
}

impl WeightRegion {
    /// Checks for NaN/Inf, negative radii/falloffs, inverted boxes, and zero-length axes.
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::All => Ok(()),
            Self::Sphere { center, radius, falloff } => {
                finite3(*center, "sphere center")?;
                if !radius.is_finite() || *radius <= 0.0 {
                    return Err(format!("sphere radius must be > 0, got {radius}"));
                }
                if !falloff.is_finite() || *falloff < 0.0 {
                    return Err(format!("sphere falloff must be >= 0, got {falloff}"));
                }
                Ok(())
            }
            Self::Box { lo, hi, falloff } => {
                finite3(*lo, "box min")?;
                finite3(*hi, "box max")?;
                if lo.x > hi.x || lo.y > hi.y || lo.z > hi.z {
                    return Err("box min must be <= box max on every axis".into());
                }
                if !falloff.is_finite() || *falloff < 0.0 {
                    return Err(format!("box falloff must be >= 0, got {falloff}"));
                }
                Ok(())
            }
            Self::Ramp { axis, from, to } => {
                finite3(*axis, "ramp axis")?;
                if axis.length_squared() <= 1e-18 {
                    return Err("ramp axis must be non-zero".into());
                }
                if !from.is_finite() || !to.is_finite() {
                    return Err("ramp endpoints must be finite".into());
                }
                Ok(())
            }
            Self::Normal { dir, max_angle_rad } => {
                finite3(*dir, "normal filter dir")?;
                if dir.length_squared() <= 1e-18 {
                    return Err("normal filter dir must be non-zero".into());
                }
                if !max_angle_rad.is_finite() || !(0.0..=std::f64::consts::PI).contains(max_angle_rad) {
                    return Err(format!("normal angle must be in 0..=pi rad, got {max_angle_rad}"));
                }
                Ok(())
            }
            Self::Side { sign, falloff } => {
                if *sign != 1 && *sign != -1 {
                    return Err("side sign must be +1 (left) or -1 (right)".into());
                }
                if !falloff.is_finite() || *falloff < 0.0 {
                    return Err(format!("side falloff must be >= 0, got {falloff}"));
                }
                Ok(())
            }
            Self::And(list) | Self::Or(list) => list.iter().try_for_each(Self::validate),
            Self::Transformed { inv, normal_mat, inner } => {
                if !inv.is_finite() || inv.determinant().abs() <= 1e-18 {
                    return Err("in_space transform must be finite and invertible".into());
                }
                if !normal_mat.is_finite() {
                    return Err("in_space normal transform must be finite".into());
                }
                inner.validate()
            }
            Self::Not(inner) => inner.validate(),
        }
    }

    /// Mask value in `0.0..=1.0` at rest position `pos` and unit normal `normal`.
    pub fn factor(&self, pos: DVec3, normal: DVec3) -> f64 {
        let f = match self {
            Self::All => 1.0,
            Self::Sphere { center, radius, falloff } => {
                let d = pos.distance(*center);
                if *falloff <= 0.0 {
                    if d <= *radius { 1.0 } else { 0.0 }
                } else {
                    1.0 - smoothstep(*radius, *radius + *falloff, d)
                }
            }
            Self::Box { lo, hi, falloff } => {
                let clamped = pos.clamp(*lo, *hi);
                let out_d = pos.distance(clamped);
                if *falloff <= 0.0 {
                    if out_d <= 0.0 { 1.0 } else { 0.0 }
                } else {
                    1.0 - smoothstep(0.0, *falloff, out_d)
                }
            }
            Self::Ramp { axis, from, to } => {
                let p = pos.dot(axis.normalize_or_zero());
                if (to - from).abs() <= 1e-12 {
                    if p >= *from { 1.0 } else { 0.0 }
                } else if to > from {
                    smoothstep(*from, *to, p)
                } else {
                    1.0 - smoothstep(*to, *from, p)
                }
            }
            Self::Normal { dir, max_angle_rad } => {
                let n = normal.normalize_or_zero();
                let d = dir.normalize_or_zero();
                if n.length_squared() <= 1e-18 {
                    0.0
                } else {
                    let cos_a = n.dot(d).clamp(-1.0, 1.0);
                    if cos_a >= max_angle_rad.cos() - 1e-12 { 1.0 } else { 0.0 }
                }
            }
            Self::Side { sign, falloff } => {
                let sx = pos.x * (*sign as f64);
                if *falloff <= 0.0 {
                    if sx >= 0.0 { 1.0 } else { 0.0 }
                } else {
                    smoothstep(-*falloff, *falloff, sx)
                }
            }
            Self::Transformed { inv, normal_mat, inner } => {
                let p0 = inv.transform_point3(pos);
                let n0 = (*normal_mat * normal).normalize_or_zero();
                inner.factor(p0, n0)
            }
            Self::And(list) => list.iter().fold(1.0f64, |acc, r| acc.min(r.factor(pos, normal))),
            Self::Or(list) => list.iter().fold(0.0f64, |acc, r| acc.max(r.factor(pos, normal))),
            Self::Not(inner) => 1.0 - inner.factor(pos, normal),
        };
        f.clamp(0.0, 1.0)
    }

    /// Parses the JSON region format emitted by `reze-script` (`all`, `left`, `right`,
    /// `in_ball`, `in_box`, `ramp`, `facing`, `side`, `and`/`both`, `or`/`any`, `not`).
    pub fn from_json(v: &Value, default_falloff: f64) -> Result<Self, String> {
        if let Some(s) = v.as_str() {
            let r = match s {
                "all" => Self::All,
                "left" | "+x" => Self::Side { sign: 1, falloff: default_falloff },
                "right" | "-x" => Self::Side { sign: -1, falloff: default_falloff },
                other => return Err(format!("unknown weight region '{other}'")),
            };
            r.validate()?;
            return Ok(r);
        }
        let obj = v.as_object().ok_or("weight region must be a string or object")?;
        if obj.len() != 1 {
            return Err("weight region object must have exactly one key".into());
        }
        let (k, x) = obj.iter().next().expect("len checked");
        let r = match k.as_str() {
            "in_ball" => Self::Sphere {
                center: json_vec3(&x["at"], "in_ball.at")?,
                radius: x["r"].as_f64().ok_or("in_ball.r must be a number")?,
                falloff: x["falloff"].as_f64().unwrap_or(default_falloff),
            },
            "in_box" => Self::Box {
                lo: json_vec3(&x["min"], "in_box.min")?,
                hi: json_vec3(&x["max"], "in_box.max")?,
                falloff: x["falloff"].as_f64().unwrap_or(default_falloff),
            },
            "ramp" => Self::Ramp {
                axis: json_vec3(&x["dir"], "ramp.dir")?,
                from: x["from"].as_f64().ok_or("ramp.from must be a number")?,
                to: x["to"].as_f64().ok_or("ramp.to must be a number")?,
            },
            "facing" => Self::Normal {
                dir: json_vec3(&x["dir"], "facing.dir")?,
                max_angle_rad: x["angle"]
                    .as_f64()
                    .ok_or("facing.angle must be degrees")?
                    .to_radians(),
            },
            "side" => {
                let sign = match x["sign"].as_i64() {
                    Some(1) => 1,
                    Some(-1) => -1,
                    _ => return Err("side.sign must be 1 or -1".into()),
                };
                Self::Side {
                    sign,
                    falloff: x["falloff"].as_f64().unwrap_or(default_falloff),
                }
            }
            "in_space" => {
                let arr = x["inv"]
                    .as_array()
                    .filter(|a| a.len() == 16)
                    .ok_or("in_space.inv must be a 16-number array")?;
                let mut cols = [0.0f64; 16];
                for (o, e) in cols.iter_mut().zip(arr) {
                    *o = e.as_f64().ok_or("in_space.inv entries must be numbers")?;
                }
                let inv = DMat4::from_cols_array(&cols);
                if !inv.is_finite() || inv.determinant().abs() <= 1e-18 {
                    return Err("in_space.inv must be finite and invertible".into());
                }
                let normal_mat = DMat3::from_mat4(inv).inverse().transpose();
                let inner = Box::new(Self::from_json(&x["where"], default_falloff)?);
                Self::Transformed { inv, normal_mat, inner }
            }
            "and" | "both" => {
                let arr = x.as_array().ok_or("region 'and' must be an array")?;
                Self::And(arr.iter().map(|e| Self::from_json(e, default_falloff)).collect::<Result<_, _>>()?)
            }
            "or" | "any" => {
                let arr = x.as_array().ok_or("region 'or' must be an array")?;
                Self::Or(arr.iter().map(|e| Self::from_json(e, default_falloff)).collect::<Result<_, _>>()?)
            }
            "not" => Self::Not(Box::new(Self::from_json(x, default_falloff)?)),
            other => {
                return Err(format!(
                    "weight region '{other}' is not supported (use in_ball, in_box, ramp, facing, left, right, and, or, not)"
                ))
            }
        };
        r.validate()?;
        Ok(r)
    }
}

fn find_bone(bone_names: &[&str], name: &str) -> Result<u16, String> {
    let idx = bone_names.iter().position(|b| *b == name).ok_or_else(|| {
        let have = if bone_names.is_empty() {
            "none".into()
        } else {
            bone_names.join(", ")
        };
        format!("unknown bone '{name}' (available: {have})")
    })?;
    u16::try_from(idx).map_err(|_| format!("bone index {idx} exceeds u16"))
}

fn unpack_merge(w: Weights, bone_count: usize, out: &mut Vec<(u16, f32)>) -> Result<(), String> {
    out.clear();
    for k in 0..MAX_INFLUENCES {
        let (j, val) = (w.0[k], w.1[k]);
        if !val.is_finite() || val < 0.0 {
            return Err(format!("invalid vertex weight {val} at slot {k}"));
        }
        if val == 0.0 {
            continue;
        }
        if j as usize >= bone_count {
            return Err(format!("invalid bone index {j} (bone count is {bone_count})"));
        }
        if let Some(e) = out.iter_mut().find(|e| e.0 == j) {
            e.1 += val;
        } else {
            out.push((j, val));
        }
    }
    Ok(())
}

/// Prunes entries below `min_weight`, caps to `max_influences`, and normalizes to `sum == 1.0`.
fn pack_normalized(entries: &mut Vec<(u16, f32)>, max_influences: usize, min_weight: f32) -> Weights {
    entries.retain(|e| e.1.is_finite() && e.1 > 0.0);
    if entries.is_empty() {
        return ([0; 4], [1.0, 0.0, 0.0, 0.0]);
    }
    entries.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let top = entries[0];
    if min_weight > 0.0 {
        entries.retain(|e| e.1 >= min_weight);
        if entries.is_empty() {
            entries.push(top);
        }
    }
    entries.truncate(max_influences.clamp(1, MAX_INFLUENCES));
    let sum: f64 = entries.iter().map(|e| e.1 as f64).sum();
    if sum <= 1e-12 {
        return ([top.0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]);
    }
    let (mut joints, mut ws) = ([0u16; 4], [0.0f32; 4]);
    let mut running = 0.0f64;
    for (k, &(j, val)) in entries.iter().enumerate() {
        joints[k] = j;
        let n = (val as f64 / sum).clamp(0.0, 1.0) as f32;
        ws[k] = n;
        running += n as f64;
    }
    // Absorb f32 rounding residual into the strongest influence so sum stays tight at 1.0.
    let residual = 1.0 - running;
    ws[0] = (ws[0] as f64 + residual).clamp(0.0, 1.0) as f32;
    (joints, ws)
}

/// Pins `bone` to `new_b` and rescales all other influences to sum to `1.0 - new_b`. Where `bone`
/// is alone, `heirs` take what it gives up; false when there are none, and nothing changes.
fn set_pinned_bone(entries: &mut Vec<(u16, f32)>, bone: u16, new_b: f32, heirs: &[(u16, f32)]) -> bool {
    let clamped = new_b.clamp(0.0, 1.0);
    let mut other_sum = 0.0f64;
    let mut found = false;
    for e in entries.iter_mut() {
        if e.0 == bone {
            e.1 = clamped;
            found = true;
        } else {
            other_sum += e.1 as f64;
        }
    }
    if other_sum > 1e-12 {
        let scale = ((1.0 - clamped as f64) / other_sum).max(0.0);
        for e in entries.iter_mut() {
            if e.0 != bone {
                e.1 = (e.1 as f64 * scale) as f32;
            }
        }
        if !found && clamped > 0.0 {
            entries.push((bone, clamped));
        }
    } else if found && clamped < 1.0 - 1e-6 {
        let heirs = || heirs.iter().filter(|h| h.0 != bone && h.1 > 0.0);
        let all: f64 = heirs().map(|h| h.1 as f64).sum();
        entries.clear();
        if all <= 1e-12 {
            entries.push((bone, 1.0));
            return false;
        }
        entries.push((bone, clamped));
        entries.extend(heirs().map(|h| (h.0, ((1.0 - clamped as f64) * h.1 as f64 / all) as f32)));
    } else if clamped > 0.0 {
        entries.clear();
        entries.push((bone, 1.0));
    }
    true
}

/// Verifies glTF skinning invariants across every vertex: finite weights in `0..=1`,
/// valid joint indices, unique active bones, at most 4 influences, and `|sum - 1| <= 1e-5`.
pub fn validate_weights(weights: &[Weights], vertex_count: usize, bone_count: usize) -> Result<(), String> {
    if weights.len() != vertex_count {
        return Err(format!("weight count {} does not match vertex count {vertex_count}", weights.len()));
    }
    if bone_count == 0 {
        return Err("bone count must be > 0".into());
    }
    for (v, &(joints, ws)) in weights.iter().enumerate() {
        let mut sum = 0.0f64;
        let mut active = 0usize;
        for k in 0..MAX_INFLUENCES {
            let (j, w) = (joints[k], ws[k]);
            if !w.is_finite() || !(0.0..=1.0).contains(&w) {
                return Err(format!("vertex {v} slot {k}: weight {w} is not finite in 0..=1"));
            }
            if w > 0.0 {
                if j as usize >= bone_count {
                    return Err(format!("vertex {v} slot {k}: bone index {j} >= {bone_count}"));
                }
                if (0..k).any(|p| ws[p] > 0.0 && joints[p] == j) {
                    return Err(format!("vertex {v}: duplicate active bone index {j}"));
                }
                active += 1;
                sum += w as f64;
            }
        }
        if active > MAX_INFLUENCES {
            return Err(format!("vertex {v}: {active} influences exceeds {MAX_INFLUENCES}"));
        }
        if (sum - 1.0).abs() > EPS {
            return Err(format!("vertex {v}: weights sum to {sum:.7}, expected 1.0"));
        }
    }
    Ok(())
}

/// Assigns or blends skin weight for `bone` inside `region`, keeping vertices top-4 normalized.
/// Vertices with region factor `0.0` are untouched. Returns the number of modified vertices.
/// What a bone gives up where it is alone goes to its parent in `parents` (one entry for each bone).
pub fn weight_paint(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    weights: &mut [Weights],
    bone_names: &[&str],
    parents: &[Option<usize>],
    bone: &str,
    target_weight: f32,
    mode: BlendMode,
    region: &WeightRegion,
) -> Result<usize, String> {
    if positions.len() != normals.len() || positions.len() != weights.len() {
        return Err("positions, normals, and weights must have the same length".into());
    }
    if !target_weight.is_finite() || target_weight < 0.0 {
        return Err(format!("weight must be finite and >= 0, got {target_weight}"));
    }
    if !matches!(mode, BlendMode::Mul) && target_weight > 1.0 {
        return Err(format!("weight for {:?} must be in 0..=1, got {target_weight}", mode));
    }
    region.validate()?;
    let bone_idx = find_bone(bone_names, bone)?;
    let bone_count = bone_names.len();
    let parent = parents.get(bone_idx as usize).copied().flatten().filter(|p| *p < bone_count);
    let heirs: Vec<(u16, f32)> = parent.map(|p| (p as u16, 1.0)).into_iter().collect();
    let mut buf = Vec::with_capacity(MAX_INFLUENCES + 1);
    let mut changed = 0usize;

    for i in 0..positions.len() {
        let p = DVec3::from_array(positions[i].map(f64::from));
        let n = DVec3::from_array(normals[i].map(f64::from));
        let mask = region.factor(p, n) as f32;
        if mask <= 0.0 {
            continue;
        }
        let prev = weights[i];
        unpack_merge(prev, bone_count, &mut buf)?;
        let old_b = buf.iter().find(|e| e.0 == bone_idx).map_or(0.0, |e| e.1);
        let new_b = match mode {
            BlendMode::Set => old_b * (1.0 - mask) + target_weight * mask,
            BlendMode::Add => (old_b + target_weight * mask).clamp(0.0, 1.0),
            BlendMode::Max => {
                let want = old_b.max(target_weight);
                old_b * (1.0 - mask) + want * mask
            }
            BlendMode::Mul => (old_b * (1.0 + (target_weight - 1.0) * mask)).clamp(0.0, 1.0),
        };
        if !set_pinned_bone(&mut buf, bone_idx, new_b, &heirs) {
            return Err(format!(
                "weight_paint can't lower '{bone}' at [{}, {}, {}]: it is the only bone there and has no parent bone to give the rest to; paint another bone there instead",
                positions[i][0], positions[i][1], positions[i][2]
            ));
        }
        let next = pack_normalized(&mut buf, MAX_INFLUENCES, 0.0);
        if next != prev {
            weights[i] = next;
            changed += 1;
        }
    }
    Ok(changed)
}

fn cotangent(a: DVec3, b: DVec3) -> f64 {
    let cross = a.cross(b).length();
    if cross <= 1e-12 {
        0.0
    } else {
        (a.dot(b) / cross).clamp(0.0, 100.0)
    }
}

/// Topology-aware Laplacian smoothing across welded mesh adjacency (`place_key`).
/// Welded coincident vertices stay locked together so UV/normal seams cannot tear.
pub fn weight_smooth(
    positions: &[[f32; 3]],
    indices: &[[u32; 3]],
    weights: &mut [Weights],
    bone_count: usize,
    iters: usize,
    strength: f32,
    bone: Option<u16>,
    kernel: SmoothKind,
) -> Result<usize, String> {
    if positions.len() != weights.len() {
        return Err("positions and weights must have the same length".into());
    }
    if bone_count == 0 {
        return Err("bone count must be > 0".into());
    }
    if !strength.is_finite() || !(0.0..=1.0).contains(&strength) {
        return Err(format!("smooth strength must be in 0..=1, got {strength}"));
    }
    if iters > 500 {
        return Err(format!("smooth iterations must be <= 500, got {iters}"));
    }
    if let Some(b) = bone {
        if b as usize >= bone_count {
            return Err(format!("invalid bone index {b} (bone count is {bone_count})"));
        }
    }
    if iters == 0 || strength == 0.0 || positions.is_empty() {
        return Ok(0);
    }

    // Group coincident vertices so smoothing propagates across seams without tearing them.
    let mut keys: HashMap<[i64; 3], usize> = HashMap::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut vert_group = Vec::with_capacity(positions.len());
    for (i, &pos) in positions.iter().enumerate() {
        let g = *keys.entry(place_key(pos)).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[g].push(i);
        vert_group.push(g);
    }

    let n_groups = groups.len();
    // in order, so the same mesh always adds up to the same bits
    let mut edges: BTreeMap<(usize, usize), f64> = BTreeMap::new();
    for &[i0, i1, i2] in indices {
        for i in [i0, i1, i2] {
            if i as usize >= positions.len() {
                return Err(format!("triangle index {i} out of bounds ({})", positions.len()));
            }
        }
        let g = [vert_group[i0 as usize], vert_group[i1 as usize], vert_group[i2 as usize]];
        let p = [i0, i1, i2].map(|i| DVec3::from_array(positions[i as usize].map(f64::from)));
        let opp_w = match kernel {
            SmoothKind::Uniform => [1.0, 1.0, 1.0],
            SmoothKind::Cotangent => [
                0.5 * cotangent(p[1] - p[0], p[2] - p[0]),
                0.5 * cotangent(p[0] - p[1], p[2] - p[1]),
                0.5 * cotangent(p[0] - p[2], p[1] - p[2]),
            ],
        };
        // Edge opposite corner k connects corners (k+1)%3 and (k+2)%3.
        for k in 0..3 {
            let (a, b) = (g[(k + 1) % 3], g[(k + 2) % 3]);
            if a == b {
                continue;
            }
            let key = (a.min(b), a.max(b));
            *edges.entry(key).or_insert(0.0) += opp_w[k];
        }
    }

    let mut adj: Vec<Vec<(usize, f64)>> = vec![Vec::new(); n_groups];
    for ((a, b), w) in edges {
        adj[a].push((b, w));
        adj[b].push((a, w));
    }

    let mut cur: Vec<Weights> = Vec::with_capacity(n_groups);
    let mut buf: Vec<(u16, f32)> = Vec::with_capacity(32);
    for grp in &groups {
        buf.clear();
        let inv = 1.0 / grp.len() as f32;
        for &v in grp {
            let mut tmp = Vec::with_capacity(MAX_INFLUENCES);
            unpack_merge(weights[v], bone_count, &mut tmp)?;
            for (j, w) in tmp {
                if let Some(e) = buf.iter_mut().find(|e| e.0 == j) {
                    e.1 += w * inv;
                } else {
                    buf.push((j, w * inv));
                }
            }
        }
        cur.push(pack_normalized(&mut buf, MAX_INFLUENCES, 0.0));
    }

    let mut next = cur.clone();
    let mut avg_buf: Vec<(u16, f32)> = Vec::with_capacity(32);
    let mut cur_buf: Vec<(u16, f32)> = Vec::with_capacity(MAX_INFLUENCES);
    for _ in 0..iters {
        for g in 0..n_groups {
            if adj[g].is_empty() {
                next[g] = cur[g];
                continue;
            }
            let w_sum: f64 = adj[g].iter().map(|e| e.1).sum();
            let uniform_fallback = w_sum <= 1e-12;
            let total = if uniform_fallback { adj[g].len() as f64 } else { w_sum };
            avg_buf.clear();
            for &(nb, ew) in &adj[g] {
                let factor = (if uniform_fallback { 1.0 } else { ew } / total) as f32;
                let (js, ws) = cur[nb];
                for k in 0..MAX_INFLUENCES {
                    if ws[k] <= 0.0 {
                        continue;
                    }
                    let add = ws[k] * factor;
                    if let Some(e) = avg_buf.iter_mut().find(|e| e.0 == js[k]) {
                        e.1 += add;
                    } else {
                        avg_buf.push((js[k], add));
                    }
                }
            }
            cur_buf.clear();
            let (js, ws) = cur[g];
            for k in 0..MAX_INFLUENCES {
                if ws[k] > 0.0 {
                    cur_buf.push((js[k], ws[k]));
                }
            }
            if let Some(target_bone) = bone {
                let old_b = cur_buf.iter().find(|e| e.0 == target_bone).map_or(0.0, |e| e.1);
                let avg_b = avg_buf.iter().find(|e| e.0 == target_bone).map_or(0.0, |e| e.1);
                let new_b = old_b * (1.0 - strength) + avg_b * strength;
                // a bone that is alone here shares with the bones next to it
                set_pinned_bone(&mut cur_buf, target_bone, new_b, &avg_buf);
                next[g] = pack_normalized(&mut cur_buf, MAX_INFLUENCES, 0.0);
            } else {
                for e in &mut cur_buf {
                    e.1 *= 1.0 - strength;
                }
                for &(j, w) in &avg_buf {
                    let add = w * strength;
                    if let Some(e) = cur_buf.iter_mut().find(|e| e.0 == j) {
                        e.1 += add;
                    } else {
                        cur_buf.push((j, add));
                    }
                }
                next[g] = pack_normalized(&mut cur_buf, MAX_INFLUENCES, 0.0);
            }
        }
        std::mem::swap(&mut cur, &mut next);
    }

    let mut changed = 0usize;
    for (g, grp) in groups.iter().enumerate() {
        for &v in grp {
            if weights[v] != cur[g] {
                weights[v] = cur[g];
                changed += 1;
            }
        }
    }
    Ok(changed)
}

/// Prunes influences below `min_weight`, caps active count to `max_influences` (1..=4),
/// and re-normalizes every vertex to `sum == 1.0`.
pub fn weight_limit(
    weights: &mut [Weights],
    bone_count: usize,
    max_influences: usize,
    min_weight: f32,
) -> Result<usize, String> {
    if bone_count == 0 {
        return Err("bone count must be > 0".into());
    }
    if max_influences == 0 || max_influences > MAX_INFLUENCES {
        return Err(format!("max_influences must be in 1..={MAX_INFLUENCES}, got {max_influences}"));
    }
    if !min_weight.is_finite() || min_weight < 0.0 || min_weight >= 1.0 {
        return Err(format!("min_weight must be in 0..1, got {min_weight}"));
    }
    let mut buf = Vec::with_capacity(MAX_INFLUENCES);
    let mut changed = 0usize;
    for w in weights.iter_mut() {
        let prev = *w;
        unpack_merge(prev, bone_count, &mut buf)?;
        let next = pack_normalized(&mut buf, max_influences, min_weight);
        if next != prev {
            *w = next;
            changed += 1;
        }
    }
    Ok(changed)
}

fn build_mirror_map(bone_names: &[&str], side_pairs: Option<&[(&str, &str)]>) -> Result<Vec<u16>, String> {
    let mut map: Vec<u16> = (0..bone_names.len()).map(|i| i as u16).collect();
    if let Some(pairs) = side_pairs {
        let mut seen = vec![false; bone_names.len()];
        for &(a, b) in pairs {
            let ia = find_bone(bone_names, a)? as usize;
            let ib = find_bone(bone_names, b)? as usize;
            if ia == ib || seen[ia] || seen[ib] {
                return Err(format!("duplicate or self mirror pair ('{a}', '{b}')"));
            }
            seen[ia] = true;
            seen[ib] = true;
            map[ia] = ib as u16;
            map[ib] = ia as u16;
        }
    } else {
        for (i, &name) in bone_names.iter().enumerate() {
            if let Some(stem) = name.strip_suffix("_l") {
                let other = format!("{stem}_r");
                if let Some(j) = bone_names.iter().position(|n| *n == other) {
                    map[i] = j as u16;
                    map[j] = i as u16;
                }
            }
        }
    }
    Ok(map)
}

fn mirror_entries(w: Weights, map: &[u16], out: &mut Vec<(u16, f32)>) -> Result<(), String> {
    unpack_merge(w, map.len(), out)?;
    for e in out.iter_mut() {
        e.0 = map[e.0 as usize];
    }
    Ok(())
}

/// Report returned by [`weight_mirror_report`] so unmatched points are never skipped silently.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MirrorReport {
    pub from_left: bool,
    pub changed: usize,
    pub unmatched: usize,
    /// Up to [`MAX_UNMATCHED_SAMPLES`] `(vertex_index, position)` pairs that had no match across `x = 0`.
    pub unmatched_vertices: Vec<(usize, [f32; 3])>,
}

impl MirrorReport {
    /// Plain human-readable summary when any destination points had no mirror match.
    pub fn summary(&self) -> Option<String> {
        if self.unmatched == 0 {
            return None;
        }
        let dir = if self.from_left { "+x to -x" } else { "-x to +x" };
        let shown = self.unmatched_vertices.len();
        let samples = self
            .unmatched_vertices
            .iter()
            .map(|(i, p)| format!("#{i} [{:.3}, {:.3}, {:.3}]", p[0], p[1], p[2]))
            .collect::<Vec<_>>()
            .join(", ");
        let more = if self.unmatched > shown {
            format!(", ... ({} more)", self.unmatched - shown)
        } else {
            String::new()
        };
        let noun = if self.unmatched == 1 { "point" } else { "points" };
        Some(format!(
            "weight_mirror ({dir}): {} {noun} had no match across x=0 (samples: {samples}{more})",
            self.unmatched
        ))
    }
}

/// Summary returned by [`apply_edits_report`], including every `weight_mirror` report.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EditReport {
    pub changed: usize,
    pub mirror_reports: Vec<MirrorReport>,
}

/// Symmetrizes vertex weights across the `x = 0` plane (`*_l <-> *_r` by default).
/// When `from_left` is true, copies `+x` weights onto `-x`; otherwise `-x` onto `+x`.
/// Centerline vertices (`|x| <= 1e-6`) average themselves with their bone-swapped copy.
/// Where shapes touch, `normals` (may be empty) tell their points apart.
/// Always reports how many destination points had no match and sample indices/positions.
pub fn weight_mirror_report(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    weights: &mut [Weights],
    bone_names: &[&str],
    side_pairs: Option<&[(&str, &str)]>,
    from_left: bool,
) -> Result<MirrorReport, String> {
    if positions.len() != weights.len() {
        return Err("positions and weights must have the same length".into());
    }
    let map = build_mirror_map(bone_names, side_pairs)?;
    let mut report = MirrorReport { from_left, ..Default::default() };
    if positions.is_empty() {
        return Ok(report);
    }
    let snapshot = weights.to_vec();
    let (mut lo, mut hi) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
    for &p in positions {
        let d = DVec3::from_array(p.map(f64::from));
        lo = lo.min(d);
        hi = hi.max(d);
    }
    let extent = (hi - lo).max_element();
    let tol = (extent * 0.02).max(1e-3);
    let cell_of = |p: DVec3| (p / tol).floor().as_i64vec3().to_array();

    let is_src = |x: f32| if from_left { x > CENTER_EPS } else { x < -CENTER_EPS };
    let is_dst = |x: f32| if from_left { x < -CENTER_EPS } else { x > CENTER_EPS };

    let mut exact: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
    let mut grid: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
    for (i, &p) in positions.iter().enumerate() {
        if is_src(p[0]) {
            exact.entry(place_key(p)).or_default().push(i);
            let d = DVec3::from_array(p.map(f64::from));
            grid.entry(cell_of(d)).or_default().push(i);
        }
    }

    let mut buf = Vec::with_capacity(8);
    let mut swapped = Vec::with_capacity(4);
    for (i, &p) in positions.iter().enumerate() {
        let next = if p[0].abs() <= CENTER_EPS {
            unpack_merge(snapshot[i], bone_names.len(), &mut buf)?;
            mirror_entries(snapshot[i], &map, &mut swapped)?;
            for e in &mut buf {
                e.1 *= 0.5;
            }
            for (j, val) in swapped.drain(..) {
                if let Some(e) = buf.iter_mut().find(|e| e.0 == j) {
                    e.1 += val * 0.5;
                } else {
                    buf.push((j, val * 0.5));
                }
            }
            pack_normalized(&mut buf, MAX_INFLUENCES, 0.0)
        } else if is_dst(p[0]) {
            let mir = [-p[0], p[1], p[2]];
            let alike = |j: usize| match (normals.get(i), normals.get(j)) {
                (Some(a), Some(b)) => a[1] * b[1] + a[2] * b[2] - a[0] * b[0],
                _ => 0.0,
            };
            let here = exact.get(&place_key(mir)).map(|c| c[1..].iter().fold(c[0], |a, &b| if alike(b) > alike(a) + 1e-4 { b } else { a }));
            let found = here.or_else(|| {
                let md = DVec3::from_array(mir.map(f64::from));
                let c = cell_of(md);
                let mut best: Option<(usize, f64)> = None;
                for dz in -1..=1 {
                    for dy in -1..=1 {
                        for dx in -1..=1 {
                            let Some(list) = grid.get(&[c[0] + dx, c[1] + dy, c[2] + dz]) else {
                                continue;
                            };
                            for &cand in list {
                                let cd = DVec3::from_array(positions[cand].map(f64::from));
                                let dist = cd.distance(md);
                                if dist <= tol && best.is_none_or(|b| dist < b.1) {
                                    best = Some((cand, dist));
                                }
                            }
                        }
                    }
                }
                best.map(|b| b.0)
            });
            let Some(src) = found else {
                report.unmatched += 1;
                if report.unmatched_vertices.len() < MAX_UNMATCHED_SAMPLES {
                    report.unmatched_vertices.push((i, p));
                }
                continue;
            };
            mirror_entries(snapshot[src], &map, &mut buf)?;
            pack_normalized(&mut buf, MAX_INFLUENCES, 0.0)
        } else {
            continue;
        };
        if next != snapshot[i] {
            weights[i] = next;
            report.changed += 1;
        }
    }
    Ok(report)
}

/// Symmetrizes vertex weights across the `x = 0` plane (`*_l <-> *_r` by default).
/// Returns the number of modified vertices; use [`weight_mirror_report`] to inspect unmatched points.
pub fn weight_mirror(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    weights: &mut [Weights],
    bone_names: &[&str],
    side_pairs: Option<&[(&str, &str)]>,
    from_left: bool,
) -> Result<usize, String> {
    weight_mirror_report(positions, normals, weights, bone_names, side_pairs, from_left).map(|r| r.changed)
}

/// Applies a sequence of JSON weight edit operations emitted by `reze-script`, returning both
/// the modified vertex count and any `weight_mirror` unmatched-point reports.
pub fn apply_edits_report(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    indices: &[[u32; 3]],
    weights: &mut [Weights],
    bone_names: &[&str],
    parents: &[Option<usize>],
    edits: &[Value],
) -> Result<EditReport, String> {
    let mut report = EditReport::default();
    for edit in edits {
        let op = edit["op"].as_str().ok_or("weight edit is missing 'op'")?;
        report.changed += match op {
            "weight_paint" => {
                let bone = edit["bone"].as_str().ok_or("weight_paint missing 'bone'")?;
                let w = edit["weight"].as_f64().ok_or("weight_paint missing 'weight'")? as f32;
                let mode = BlendMode::parse(edit["mode"].as_str().unwrap_or("set"))?;
                let falloff = edit["falloff"].as_f64().unwrap_or(0.0);
                let region = match edit.get("where") {
                    Some(v) if !v.is_null() => WeightRegion::from_json(v, falloff)?,
                    _ => WeightRegion::All,
                };
                weight_paint(positions, normals, weights, bone_names, parents, bone, w, mode, &region)?
            }
            "weight_smooth" => {
                let iters = edit["iters"].as_u64().ok_or("weight_smooth missing 'iters'")? as usize;
                let strength = edit["strength"].as_f64().ok_or("weight_smooth missing 'strength'")? as f32;
                let bone = match edit["bone"].as_str() {
                    Some(name) => Some(find_bone(bone_names, name)?),
                    None => None,
                };
                let kernel = SmoothKind::parse(edit["kernel"].as_str().unwrap_or("cotangent"))?;
                weight_smooth(positions, indices, weights, bone_names.len(), iters, strength, bone, kernel)?
            }
            "weight_limit" => {
                let max_inf = edit["max_influences"].as_u64().unwrap_or(4) as usize;
                let min_w = edit["min_weight"].as_f64().unwrap_or(0.01) as f32;
                weight_limit(weights, bone_names.len(), max_inf, min_w)?
            }
            "weight_mirror" => {
                let pairs_owned: Option<Vec<(&str, &str)>> = match edit.get("side_pairs") {
                    Some(v) if !v.is_null() => {
                        let arr = v.as_array().ok_or("weight_mirror side_pairs must be an array")?;
                        let mut out = Vec::with_capacity(arr.len());
                        for p in arr {
                            let pair = p
                                .as_array()
                                .filter(|a| a.len() == 2)
                                .ok_or("each mirror side pair must have 2 bone names")?;
                            let a = pair[0].as_str().ok_or("mirror bone name must be a string")?;
                            let b = pair[1].as_str().ok_or("mirror bone name must be a string")?;
                            out.push((a, b));
                        }
                        Some(out)
                    }
                    _ => None,
                };
                let from_left = match edit["from"].as_str().unwrap_or("left") {
                    "left" => true,
                    "right" => false,
                    other => return Err(format!("weight_mirror 'from' must be 'left' or 'right', got '{other}'")),
                };
                let mr = weight_mirror_report(positions, normals, weights, bone_names, pairs_owned.as_deref(), from_left)?;
                let changed = mr.changed;
                report.mirror_reports.push(mr);
                changed
            }
            other => return Err(format!("unknown weight edit op '{other}'")),
        };
    }
    Ok(report)
}

/// Applies a sequence of JSON weight edit operations emitted by `reze-script`. `parents` holds the
/// parent of each bone.
pub fn apply_edits(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    indices: &[[u32; 3]],
    weights: &mut [Weights],
    bone_names: &[&str],
    parents: &[Option<usize>],
    edits: &[Value],
) -> Result<usize, String> {
    apply_edits_report(positions, normals, indices, weights, bone_names, parents, edits).map(|r| r.changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::DMat4;
    use serde_json::json;

    fn dense_weights(w: Weights, n: usize) -> Vec<f32> {
        let mut out = vec![0.0f32; n];
        for k in 0..MAX_INFLUENCES {
            if w.1[k] > 0.0 {
                out[w.0[k] as usize] += w.1[k];
            }
        }
        out
    }

    fn arm_cylinder(rings: usize, segs: usize, radius: f32, half_len: f32) -> (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[u32; 3]>) {
        let mut pos = Vec::new();
        let mut nrm = Vec::new();
        let mut tris = Vec::new();
        for r in 0..=rings {
            let y = -half_len + (2.0 * half_len) * r as f32 / rings as f32;
            for s in 0..segs {
                let a = std::f32::consts::TAU * s as f32 / segs as f32;
                let (c, sn) = (a.cos(), a.sin());
                pos.push([c * radius, y, sn * radius]);
                nrm.push([c, 0.0, sn]);
            }
        }
        for r in 0..rings {
            for s in 0..segs {
                let a = (r * segs + s) as u32;
                let b = (r * segs + (s + 1) % segs) as u32;
                let c = ((r + 1) * segs + s) as u32;
                let d = ((r + 1) * segs + (s + 1) % segs) as u32;
                tris.push([a, c, b]);
                tris.push([b, c, d]);
            }
        }
        (pos, nrm, tris)
    }

    fn lbs_positions(pos: &[[f32; 3]], weights: &[Weights], mats: &[DMat4]) -> Vec<DVec3> {
        pos.iter()
            .zip(weights)
            .map(|(p, (js, ws))| {
                let pd = DVec3::from_array(p.map(f64::from));
                (0..MAX_INFLUENCES)
                    .filter(|&k| ws[k] > 0.0)
                    .map(|k| mats[js[k] as usize].transform_point3(pd) * ws[k] as f64)
                    .sum()
            })
            .collect()
    }

    fn max_edge_stretch(rest: &[[f32; 3]], posed: &[DVec3], tris: &[[u32; 3]]) -> f64 {
        let mut worst = 1.0f64;
        for t in tris {
            for e in 0..3 {
                let (a, b) = (t[e] as usize, t[(e + 1) % 3] as usize);
                let l0 = DVec3::from_array(rest[a].map(f64::from)).distance(DVec3::from_array(rest[b].map(f64::from)));
                if l0 > 1e-6 {
                    worst = worst.max(posed[a].distance(posed[b]) / l0);
                }
            }
        }
        worst
    }

    fn weight_variance(tris: &[[u32; 3]], weights: &[Weights], bones: usize) -> f64 {
        let mut total = 0.0f64;
        let mut count = 0usize;
        for t in tris {
            for e in 0..3 {
                let (a, b) = (dense_weights(weights[t[e] as usize], bones), dense_weights(weights[t[(e + 1) % 3] as usize], bones));
                total += a.iter().zip(&b).map(|(x, y)| (*x as f64 - *y as f64).powi(2)).sum::<f64>();
                count += 1;
            }
        }
        total / count.max(1) as f64
    }

    #[test]
    fn weight_paint_set_add_max_mul_and_invariants() {
        let bones = ["spine", "arm_l", "arm_r"];
        let pos = [[0.0, 0.0, 0.0]; 4];
        let nrm = [[0.0, 1.0, 0.0]; 4];
        let mut w = vec![([0, 2, 0, 0], [0.7, 0.3, 0.0, 0.0]); 4];

        let c = weight_paint(&pos, &nrm, &mut w, &bones, &[], "arm_l", 0.6, BlendMode::Set, &WeightRegion::All).unwrap();
        assert_eq!(c, 4);
        assert!((dense_weights(w[0], 3)[1] - 0.6).abs() < 1e-5);
        assert!((dense_weights(w[0], 3)[0] - 0.28).abs() < 1e-5);
        validate_weights(&w, 4, 3).unwrap();

        weight_paint(&pos, &nrm, &mut w, &bones, &[], "arm_l", 0.2, BlendMode::Add, &WeightRegion::All).unwrap();
        assert!((dense_weights(w[0], 3)[1] - 0.8).abs() < 1e-5);

        weight_paint(&pos, &nrm, &mut w, &bones, &[], "arm_l", 0.5, BlendMode::Max, &WeightRegion::All).unwrap();
        assert!((dense_weights(w[0], 3)[1] - 0.8).abs() < 1e-5);
        weight_paint(&pos, &nrm, &mut w, &bones, &[], "arm_l", 0.9, BlendMode::Max, &WeightRegion::All).unwrap();
        assert!((dense_weights(w[0], 3)[1] - 0.9).abs() < 1e-5);

        weight_paint(&pos, &nrm, &mut w, &bones, &[], "arm_l", 0.5, BlendMode::Mul, &WeightRegion::All).unwrap();
        assert!((dense_weights(w[0], 3)[1] - 0.45).abs() < 1e-5);
        validate_weights(&w, 4, 3).unwrap();
    }

    #[test]
    fn weight_paint_isolates_left_arm_from_torso_and_right_arm() {
        let bones = ["torso", "arm_l", "arm_r"];
        let pos = [
            [0.25, 0.5, 0.0],   // left arm
            [0.02, 0.5, 0.0],   // left torso edge
            [-0.02, 0.5, 0.0],  // right torso edge
            [-0.25, 0.5, 0.0],  // right arm
        ];
        let nrm = [[0.0, 0.0, 1.0]; 4];
        let init = [
            ([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
            ([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
            ([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
            ([0, 2, 0, 0], [0.2, 0.8, 0.0, 0.0]),
        ];
        let mut w = init;
        let region = WeightRegion::And(vec![
            WeightRegion::Sphere { center: DVec3::new(0.25, 0.5, 0.0), radius: 0.15, falloff: 0.0 },
            WeightRegion::Side { sign: 1, falloff: 0.0 },
        ]);
        let changed = weight_paint(&pos, &nrm, &mut w, &bones, &[], "arm_l", 0.95, BlendMode::Set, &region).unwrap();
        assert_eq!(changed, 1);
        assert!((dense_weights(w[0], 3)[1] - 0.95).abs() < 1e-5);
        assert_eq!(w[1], init[1]);
        assert_eq!(w[2], init[2]);
        assert_eq!(w[3], init[3]);
        validate_weights(&w, pos.len(), bones.len()).unwrap();
    }

    #[test]
    fn weight_paint_box_ramp_normal_and_boolean_regions() {
        let bones = ["root", "tip"];
        let pos = [[0.0, 0.0, 0.0], [0.0, 0.5, 0.0], [0.0, 1.0, 0.0], [1.0, 1.0, 0.0]];
        let nrm = [[0.0, 1.0, 0.0], [0.0, 1.0, 0.0], [0.0, 1.0, 0.0], [0.0, -1.0, 0.0]];
        let mut w = vec![([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]); 4];

        let ramp = WeightRegion::Ramp { axis: DVec3::Y, from: 0.0, to: 1.0 };
        weight_paint(&pos, &nrm, &mut w, &bones, &[], "tip", 1.0, BlendMode::Set, &ramp).unwrap();
        assert!((dense_weights(w[0], 2)[1] - 0.0).abs() < 1e-5);
        assert!((dense_weights(w[1], 2)[1] - 0.5).abs() < 1e-5);
        assert!((dense_weights(w[2], 2)[1] - 1.0).abs() < 1e-5);

        let desc = WeightRegion::Ramp { axis: DVec3::Y, from: 1.0, to: 0.0 };
        assert!((desc.factor(DVec3::new(0.0, 0.0, 0.0), DVec3::Y) - 1.0).abs() < 1e-6);
        assert!(desc.factor(DVec3::new(0.0, 1.0, 0.0), DVec3::Y) < 1e-6);

        let rbox = WeightRegion::Box { lo: DVec3::new(-0.1, 0.8, -0.1), hi: DVec3::new(0.1, 1.2, 0.1), falloff: 0.2 };
        assert!((rbox.factor(DVec3::new(0.0, 1.0, 0.0), DVec3::Y) - 1.0).abs() < 1e-6);
        assert!(rbox.factor(DVec3::new(0.2, 1.0, 0.0), DVec3::Y) > 0.0 && rbox.factor(DVec3::new(0.2, 1.0, 0.0), DVec3::Y) < 1.0);

        let up_only = WeightRegion::And(vec![
            WeightRegion::Normal { dir: DVec3::Y, max_angle_rad: 30f64.to_radians() },
            WeightRegion::Not(Box::new(WeightRegion::Sphere { center: DVec3::ZERO, radius: 0.1, falloff: 0.0 })),
        ]);
        assert_eq!(up_only.factor(DVec3::ZERO, DVec3::Y), 0.0);
        assert_eq!(up_only.factor(DVec3::new(0.0, 1.0, 0.0), DVec3::Y), 1.0);
        assert_eq!(up_only.factor(DVec3::new(1.0, 1.0, 0.0), DVec3::NEG_Y), 0.0);
        validate_weights(&w, 4, 2).unwrap();
    }

    #[test]
    fn weight_paint_rejects_bad_inputs() {
        let bones = ["spine", "arm_l"];
        let pos = [[0.0; 3]];
        let nrm = [[0.0, 1.0, 0.0]];
        let mut w = [([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0])];
        assert!(weight_paint(&pos, &nrm, &mut w, &bones, &[], "wing_l", 0.5, BlendMode::Set, &WeightRegion::All).is_err());
        assert!(weight_paint(&pos, &nrm, &mut w, &bones, &[], "arm_l", -0.1, BlendMode::Set, &WeightRegion::All).is_err());
        assert!(weight_paint(&pos, &nrm, &mut w, &bones, &[], "arm_l", 1.2, BlendMode::Set, &WeightRegion::All).is_err());
        assert!(weight_paint(&pos, &nrm, &mut w, &bones, &[], "arm_l", f32::NAN, BlendMode::Mul, &WeightRegion::All).is_err());
        assert!(weight_paint(&pos, &nrm, &mut w, &bones, &[], "arm_l", f32::INFINITY, BlendMode::Add, &WeightRegion::All).is_err());
        assert!(BlendMode::parse("blend").is_err());
        let bad_sphere = WeightRegion::Sphere { center: DVec3::ZERO, radius: -0.2, falloff: 0.0 };
        assert!(weight_paint(&pos, &nrm, &mut w, &bones, &[], "arm_l", 0.5, BlendMode::Set, &bad_sphere).is_err());
        let bad_box = WeightRegion::Box { lo: DVec3::ONE, hi: DVec3::ZERO, falloff: 0.0 };
        assert!(bad_box.validate().is_err());
    }

    #[test]
    fn weight_smooth_reduces_90_deg_bend_stretch_over_25_pct() {
        let (pos, _nrm, tris) = arm_cylinder(12, 16, 0.08, 0.6);
        let mut w: Vec<Weights> = pos
            .iter()
            .map(|p| if p[1] >= 0.0 { ([1, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]) } else { ([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]) })
            .collect();
        let mats = [DMat4::IDENTITY, DMat4::from_rotation_z(std::f64::consts::FRAC_PI_2)];
        let before_pose = lbs_positions(&pos, &w, &mats);
        let before_stretch = max_edge_stretch(&pos, &before_pose, &tris);
        let before_var = weight_variance(&tris, &w, 2);

        weight_smooth(&pos, &tris, &mut w, 2, 10, 0.7, None, SmoothKind::Cotangent).unwrap();
        validate_weights(&w, pos.len(), 2).unwrap();

        let after_pose = lbs_positions(&pos, &w, &mats);
        let after_stretch = max_edge_stretch(&pos, &after_pose, &tris);
        let after_var = weight_variance(&tris, &w, 2);
        let drop = (before_stretch - after_stretch) / before_stretch;
        assert!(drop >= 0.25, "expected >=25% stretch drop, got {:.1}% ({before_stretch:.3} -> {after_stretch:.3})", drop * 100.0);
        assert!(after_var < before_var * 0.5, "variance did not drop enough: {before_var:.4} -> {after_var:.4}");
    }

    #[test]
    fn weight_smooth_uniform_and_single_bone_and_seam_lock() {
        // Two coincident vertices at the joint seam must remain bit-identical after smoothing.
        let pos = [[0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.1, 0.0], [0.1, 0.1, 0.0]];
        let tris = [[0, 2, 3], [1, 3, 4], [2, 4, 3]];
        let mut w = vec![
            ([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
            ([1, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
            ([2, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
            ([1, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
            ([2, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
        ];
        weight_smooth(&pos, &tris, &mut w, 3, 4, 0.6, None, SmoothKind::Uniform).unwrap();
        assert_eq!(w[0], w[1], "coincident seam vertices diverged");
        validate_weights(&w, pos.len(), 3).unwrap();

        weight_smooth(&pos, &tris, &mut w, 3, 3, 0.5, Some(1), SmoothKind::Cotangent).unwrap();
        validate_weights(&w, pos.len(), 3).unwrap();
        assert!(weight_smooth(&pos, &tris, &mut w, 3, 1, 1.5, None, SmoothKind::Uniform).is_err());
        assert!(SmoothKind::parse("gaussian").is_err());
    }

    #[test]
    fn weight_limit_prunes_small_caps_to_4_and_rejects_invalid() {
        let mut w = vec![
            ([0, 1, 2, 3], [0.97, 0.015, 0.01, 0.005]),
            ([0, 1, 2, 3], [0.4, 0.3, 0.2, 0.1]),
            ([0, 1, 2, 3], [0.3, 0.25, 0.25, 0.2]),
        ];
        let changed = weight_limit(&mut w, 4, 2, 0.02).unwrap();
        assert_eq!(changed, 3);
        assert_eq!(w[0].1.iter().filter(|x| **x > 0.0).count(), 1);
        assert_eq!(w[1].1.iter().filter(|x| **x > 0.0).count(), 2);
        assert!((w[1].1[0] - 0.4 / 0.7).abs() < 1e-5);
        assert_eq!(w[2].1.iter().filter(|x| **x > 0.0).count(), 2);
        validate_weights(&w, w.len(), 4).unwrap();

        assert!(weight_limit(&mut w, 4, 0, 0.01).is_err());
        assert!(weight_limit(&mut w, 4, 5, 0.01).is_err());
        assert!(weight_limit(&mut w, 4, 4, -0.01).is_err());
        assert!(weight_limit(&mut w, 4, 4, 1.0).is_err());
    }

    #[test]
    fn weight_mirror_restores_exact_lr_symmetry() {
        let bones = ["spine", "arm_l", "arm_r", "leg_l", "leg_r"];
        let pos = [
            [0.0, 0.5, 0.0],
            [0.3, 0.8, 0.0],
            [-0.3, 0.8, 0.0],
            [0.15, 0.1, 0.0],
            [-0.15, 0.1, 0.0],
        ];
        let mut w = vec![
            ([0, 1, 2, 0], [0.6, 0.3, 0.1, 0.0]),
            ([0, 1, 0, 0], [0.2, 0.8, 0.0, 0.0]),
            ([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]),
            ([3, 0, 0, 0], [0.9, 0.1, 0.0, 0.0]),
            ([4, 0, 0, 0], [0.5, 0.5, 0.0, 0.0]),
        ];
        let changed = weight_mirror(&pos, &[], &mut w, &bones, None, true).unwrap();
        assert_eq!(changed, 3);
        validate_weights(&w, pos.len(), bones.len()).unwrap();

        let center = dense_weights(w[0], bones.len());
        assert!((center[1] - center[2]).abs() < 1e-5, "centerline not symmetric: {center:?}");
        let (la, ra) = (dense_weights(w[1], bones.len()), dense_weights(w[2], bones.len()));
        assert!((la[1] - ra[2]).abs() < 1e-5 && (la[0] - ra[0]).abs() < 1e-5);
        let (ll, rl) = (dense_weights(w[3], bones.len()), dense_weights(w[4], bones.len()));
        assert!((ll[3] - rl[4]).abs() < 1e-5 && (ll[0] - rl[0]).abs() < 1e-5);

        // Mirror right->left with explicit custom pair names.
        let custom_bones = ["core", "wingL", "wingR"];
        let cpos = [[0.4, 0.0, 0.0], [-0.4, 0.0, 0.0]];
        let mut cw = [([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]), ([2, 0, 0, 0], [0.75, 0.25, 0.0, 0.0])];
        weight_mirror(&cpos, &[], &mut cw, &custom_bones, Some(&[("wingL", "wingR")]), false).unwrap();
        let (cl, cr) = (dense_weights(cw[0], 3), dense_weights(cw[1], 3));
        assert!((cl[1] - cr[2]).abs() < 1e-5 && (cl[0] - cr[0]).abs() < 1e-5);
    }

    #[test]
    fn weight_mirror_tolerance_fallback_and_bad_pairs() {
        let bones = ["spine", "arm_l", "arm_r"];
        let pos = [[0.3, 0.5, 0.0], [-0.3002, 0.5001, -0.0001]];
        let mut w = [([1, 0, 0, 0], [0.85, 0.15, 0.0, 0.0]), ([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0])];
        let changed = weight_mirror(&pos, &[], &mut w, &bones, None, true).unwrap();
        assert_eq!(changed, 1);
        assert!((dense_weights(w[1], 3)[2] - 0.85).abs() < 1e-5);
        assert!(weight_mirror(&pos, &[], &mut w, &bones, Some(&[("arm_l", "missing")]), true).is_err());
        assert!(weight_mirror(&pos, &[], &mut w, &bones, Some(&[("arm_l", "arm_l")]), true).is_err());
    }

    #[test]
    fn apply_edits_pipeline_matches_direct_calls() {
        let bones = ["spine", "arm_l", "arm_r"];
        let pos = [[0.3, 0.5, 0.0], [0.0, 0.5, 0.0], [-0.3, 0.5, 0.0]];
        let nrm = [[0.0, 0.0, 1.0]; 3];
        let tris = [[0, 1, 2]];
        let mut w = vec![([0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0]); 3];
        let edits = [
            json!({
                "op": "weight_paint",
                "bone": "arm_l",
                "weight": 0.9,
                "mode": "set",
                "where": {"in_ball": {"at": [0.3, 0.5, 0.0], "r": 0.1}},
                "falloff": 0.0
            }),
            json!({"op": "weight_smooth", "iters": 1, "strength": 0.2, "kernel": "uniform"}),
            json!({"op": "weight_limit", "max_influences": 4, "min_weight": 0.01}),
            json!({"op": "weight_mirror", "from": "left"}),
        ];
        apply_edits(&pos, &nrm, &tris, &mut w, &bones, &[], &edits).unwrap();
        validate_weights(&w, 3, 3).unwrap();
        let (wl, wr) = (dense_weights(w[0], 3), dense_weights(w[2], 3));
        assert!((wl[1] - wr[2]).abs() < 1e-5 && (wl[0] - wr[0]).abs() < 1e-5);
        assert!(apply_edits(&pos, &nrm, &tris, &mut w, &bones, &[], &[json!({"op": "bogus"})]).is_err());
    }
}
