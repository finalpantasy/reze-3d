//! Dense attributes used by both rigid mesh placements and the instance planner.
use glam::DVec3;
use reze_qa::glb::{self, GltfAccessor, ParsedGlb};

const QUANTIZED: &str = "KHR_mesh_quantization";

// Check lengths before the typed readers multiply counts by strides or allocate.
pub(super) fn span<'a>(
    parsed: &'a ParsedGlb,
    a: &GltfAccessor,
) -> Result<(&'a [u8], usize), String> {
    if a.count == 0 || a.sparse.is_some() {
        return Err("cannot check empty or sparse accessor data".into());
    }
    let view = a
        .buffer_view
        .and_then(|k| parsed.root.buffer_views.get(k))
        .ok_or("missing accessor bufferView")?;
    let buffer = parsed
        .buffers
        .get(view.buffer)
        .ok_or("missing accessor buffer")?;
    let width = match a.component_type {
        5120 | 5121 => 1,
        5122 | 5123 => 2,
        5125 | 5126 => 4,
        _ => return Err("unsupported accessor component type".into()),
    };
    if a.byte_offset % width != 0 || view.byte_offset % width != 0 {
        return Err("unaligned accessor data".into());
    }
    let element = width
        * match a.accessor_type.as_str() {
            "SCALAR" => 1,
            "VEC3" => 3,
            "VEC4" => 4,
            _ => return Err("invalid accessor type".into()),
        };
    if view
        .byte_stride
        .is_some_and(|s| !(4..=252).contains(&s) || s % 4 != 0 || s < element)
    {
        return Err("invalid stride for accessor data".into());
    }
    let stride = view.byte_stride.unwrap_or(element);
    let end = (a.count - 1)
        .checked_mul(stride)
        .and_then(|n| n.checked_add(element))
        .and_then(|n| n.checked_add(a.byte_offset))
        .ok_or("accessor span overflow")?;
    let data = view
        .byte_offset
        .checked_add(view.byte_length)
        .and_then(|limit| buffer.get(view.byte_offset..limit))
        .and_then(|bytes| bytes.get(a.byte_offset..end))
        .ok_or("accessor data outside its buffer or view")?;
    Ok((data, stride))
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Attribute {
    Position,
    Normal,
}

impl Attribute {
    pub(super) fn validate(self, parsed: &ParsedGlb, a: &GltfAccessor) -> Result<(), String> {
        let supported = match (self, a.component_type, a.normalized) {
            (_, 5126, false) => true,
            (Self::Position, 5120..=5123, _) | (Self::Normal, 5120 | 5122, true) => {
                let root = &parsed.root;
                if !root.extensions_required.iter().any(|s| s == QUANTIZED)
                    || !root.extensions_used.iter().any(|s| s == QUANTIZED)
                {
                    return Err(format!("integer {self:?} requires {QUANTIZED}"));
                }
                true
            }
            _ => false,
        };
        if !supported || a.accessor_type != "VEC3" {
            return Err(format!(
                "unsupported {self:?} format, expected a float or quantized VEC3"
            ));
        }
        Ok(())
    }

    pub(super) fn read(self, parsed: &ParsedGlb, index: usize) -> Result<Vec<DVec3>, String> {
        let a = parsed
            .root
            .accessors
            .get(index)
            .ok_or_else(|| format!("missing {self:?} accessor {index}"))?;
        self.validate(parsed, a)?;
        let (data, stride) = span(parsed, a)?;
        if a.component_type == 5126 {
            return Ok(glb::read_vec3_f32(parsed, index)?
                .into_iter()
                .map(|p| DVec3::from(p.map(f64::from)))
                .collect());
        }
        // A packed VEC3 still needs 4-byte alignment inside the view.
        if a.byte_offset % 4 != 0 || stride % 4 != 0 {
            return Err(format!("unaligned {QUANTIZED} accessor {index}"));
        }
        // A non-normalized integer is already in mesh space. The placement
        // transform includes its scale and offset. Never fit it to min/max.
        let decode = |v: &[u8], i: usize| {
            let short = || [v[i * 2], v[i * 2 + 1]];
            let (value, max) = match a.component_type {
                5120 => (f64::from(v[i] as i8), 127.),
                5121 => (f64::from(v[i]), 255.),
                5122 => (f64::from(i16::from_le_bytes(short())), 32767.),
                5123 => (f64::from(u16::from_le_bytes(short())), 65535.),
                _ => unreachable!(),
            };
            if a.normalized {
                (value / max).max(-1.)
            } else {
                value
            }
        };
        Ok(data
            .chunks(stride)
            .map(|v| {
                let p = DVec3::new(decode(v, 0), decode(v, 1), decode(v, 2));
                match self {
                    Self::Position => p,
                    Self::Normal => p.normalize_or_zero(),
                }
            })
            .collect())
    }
}
