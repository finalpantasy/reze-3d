//! Mesh instances affect the mesh of this node alone, never its children.
//! Keep per-node attributes compact and apply one transform at a time.
use std::collections::HashMap;

use glam::{DMat4, DQuat, DVec3};
use reze_qa::glb::{self, ParsedGlb};
use serde_json::Value;

use super::attributes::{span, Attribute};

pub(super) const EXT: &str = "EXT_mesh_gpu_instancing";

// The checker builds a triangle soup and a tree with two nodes per triangle.
// Refuse an oversized expansion instead of exhausting memory or silently sampling.
const BUDGET: usize = 4_000_000;

#[derive(Default)]
pub(super) struct Layout {
    count: usize,
    translation: Option<usize>,
    rotation: Option<usize>,
    scale: Option<usize>,
    zero_scale: bool,
}

fn triangles(parsed: &ParsedGlb, mesh: usize, vertices: &mut usize) -> Result<usize, String> {
    let primitives = &parsed.root.meshes[mesh].primitives;
    let geometry = |k: usize| {
        let a = parsed
            .root
            .accessors
            .get(k)
            .ok_or("missing instance geometry accessor")?;
        span(parsed, a)?;
        Ok::<_, String>(a)
    };
    let mut total = 0usize;
    for p in primitives {
        let &pos = p
            .attributes
            .get("POSITION")
            .filter(|_| p.mode.unwrap_or(4) == 4)
            .ok_or("expected triangle primitives with POSITION")?;
        let position = geometry(pos)?;
        Attribute::Position.validate(parsed, position)?;
        let count = position.count;
        // primitives() stores one position array per primitive. An index
        // range can reference a much larger pool than its triangle count.
        *vertices = vertices
            .checked_sub(count)
            .ok_or("too many source vertices for instancing")?;
        if let Some(&normal) = p.attributes.get("NORMAL") {
            if geometry(normal)?.count != count {
                return Err("instance normal and position counts differ".into());
            }
        }
        let corners = match p.indices {
            Some(idx) => {
                let a = geometry(idx)?;
                if a.accessor_type != "SCALAR"
                    || !matches!(a.component_type, 5121 | 5123 | 5125)
                    || a.normalized
                {
                    return Err("invalid instance indices".into());
                }
                a.count
            }
            None => count,
        };
        if corners % 3 != 0 {
            return Err("incomplete instance triangles".into());
        }
        total = total
            .checked_add(corners / 3)
            .ok_or("too many instance triangles")?;
    }
    if total == 0 {
        return Err("no instance triangles".into());
    }
    Ok(total)
}

// Charge all active nodes before decoding any mesh. A plain node can refer to
// the same mesh earlier in the scene than one of its instanced placements.
pub(super) fn plan(parsed: &ParsedGlb, order: &[usize]) -> Result<HashMap<usize, Layout>, String> {
    let mut layouts = HashMap::new();
    let mut costs = HashMap::new();
    let mut remaining = BUDGET;
    let mut vertices = BUDGET * 3;
    for &i in order {
        let node = &parsed.root.nodes[i];
        let Some(ext) = node.extensions.as_ref().and_then(|e| e.get(EXT)) else {
            continue;
        };
        let problem = |why: String| format!("{EXT} on node {i}: {why}");
        if node.skin.is_some() {
            return Err(problem("cannot check a skinned mesh".into()));
        }
        let mesh = node
            .mesh
            .filter(|&k| k < parsed.root.meshes.len())
            .ok_or_else(|| problem("missing mesh".into()))?;
        let layout = Layout::parse(parsed, ext).map_err(problem)?;
        let per_copy = match costs.get(&mesh) {
            Some(&n) => n,
            None => {
                let n = triangles(parsed, mesh, &mut vertices).map_err(problem)?;
                costs.insert(mesh, n);
                n
            }
        };
        remaining = per_copy
            .checked_mul(layout.count)
            .and_then(|n| remaining.checked_sub(n))
            .ok_or_else(|| {
                problem(format!(
                    "more than {BUDGET} instanced triangles to check; split the scene"
                ))
            })?;
        layouts.insert(i, layout);
    }
    Ok(layouts)
}

impl Layout {
    fn parse(parsed: &ParsedGlb, ext: &Value) -> Result<Self, String> {
        let attributes = ext
            .get("attributes")
            .and_then(Value::as_object)
            .filter(|a| !a.is_empty())
            .ok_or("expected nonempty attributes")?;
        let mut out = Self::default();
        for (key, value) in attributes {
            let index = value
                .as_u64()
                .and_then(|k| usize::try_from(k).ok())
                .ok_or_else(|| format!("expected an accessor index for {key}"))?;
            let a = parsed
                .root
                .accessors
                .get(index)
                .ok_or_else(|| format!("{key} accessor {index} is missing"))?;
            if a.count == 0 || (out.count != 0 && out.count != a.count) {
                return Err("attributes need the same positive instance count".into());
            }
            out.count = a.count;
            // Custom attributes carry data such as colors, not a transform.
            if key.starts_with('_') {
                continue;
            }
            if a.sparse.is_some() {
                return Err(format!("cannot check sparse {key} instance data"));
            }
            // An omitted bufferView means all zeroes, unlike an omitted
            // attribute (identity scale and rotation).
            if a.buffer_view.is_some() {
                span(parsed, a)?;
            } else if a.byte_offset != 0 || a.extensions.is_some() {
                return Err(format!("unsupported storage for {key}"));
            }
            match key.as_str() {
                "TRANSLATION" | "SCALE"
                    if !a.normalized && a.component_type == 5126 && a.accessor_type == "VEC3" =>
                {
                    if key == "SCALE" {
                        out.scale = a.buffer_view.map(|_| index);
                        out.zero_scale = a.buffer_view.is_none();
                    } else {
                        out.translation = a.buffer_view.map(|_| index);
                    }
                }
                "ROTATION"
                    if a.accessor_type == "VEC4"
                        && matches!(
                            (a.component_type, a.normalized),
                            (5126, false) | (5120 | 5122, true)
                        ) =>
                {
                    if a.buffer_view.is_none() {
                        return Err("zero instance rotation".into());
                    }
                    out.rotation = Some(index);
                }
                _ => {
                    return Err(format!(
                        "unsupported {key} instance attribute or component type"
                    ))
                }
            }
        }
        Ok(out)
    }

    pub(super) fn read(&self, parsed: &ParsedGlb) -> Result<Instances, String> {
        let vec3 = |i| glb::read_vec3_f32(parsed, i);
        let rotation = self
            .rotation
            .map(|i| glb::read_vec4_f32_normalized(parsed, i))
            .transpose()?;
        if rotation
            .iter()
            .flatten()
            .any(|q| DQuat::from_array(q.map(f64::from)).length_squared() < 1e-12)
        {
            return Err("zero instance rotation".into());
        }
        Ok(Instances {
            count: self.count,
            translation: self.translation.map(vec3).transpose()?,
            rotation,
            scale: self.scale.map(vec3).transpose()?,
            zero_scale: self.zero_scale,
        })
    }
}

#[derive(Default)]
pub(super) struct Instances {
    count: usize,
    translation: Option<Vec<[f32; 3]>>,
    rotation: Option<Vec<[f32; 4]>>,
    scale: Option<Vec<[f32; 3]>>,
    zero_scale: bool,
}

impl Instances {
    pub(super) fn worlds(&self, world: DMat4) -> impl Iterator<Item = DMat4> + '_ {
        // An ordinary mesh appears once. An instanced mesh has no extra copy at the origin.
        (0..self.count.max(1)).map(move |i| {
            if self.count == 0 {
                return world;
            }
            let t = self
                .translation
                .as_ref()
                .map_or(DVec3::ZERO, |v| DVec3::from(v[i].map(f64::from)));
            let q = self.rotation.as_ref().map_or(DQuat::IDENTITY, |v| {
                DQuat::from_array(v[i].map(f64::from)).normalize()
            });
            let s = if self.zero_scale {
                DVec3::ZERO
            } else {
                self.scale
                    .as_ref()
                    .map_or(DVec3::ONE, |v| DVec3::from(v[i].map(f64::from)))
            };
            world * DMat4::from_scale_rotation_translation(s, q, t)
        })
    }
}
