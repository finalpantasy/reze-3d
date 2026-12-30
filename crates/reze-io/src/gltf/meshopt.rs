//! Meshopt compresses entire buffer views. Decode each once, before parallel
//! accessor reads. Keep the source addresses intact for lossless GLB repacks.
use super::{json, list, Cow, Value};

const EXT: &str = "EXT_meshopt_compression";
const KHR: &str = "KHR_meshopt_compression";

pub(super) fn codec(v: &Value) -> Result<Option<&'static str>, String> {
    let ext = &v["extensions"];
    match (ext.get(EXT), ext.get(KHR)) {
        (Some(_), Some(_)) => Err(format!("both {EXT} and {KHR} on the same buffer or view")),
        (Some(_), None) => Ok(Some(EXT)),
        (None, Some(_)) => Ok(Some(KHR)),
        _ => Ok(None),
    }
}

/// Required compression may use a URI-less fallback buffer without
/// allocating it. The optional fallback flag is not needed in that case.
pub(super) fn placeholder(root: &Value, i: usize, glb: bool) -> bool {
    (i != 0 || !glb)
        && root["buffers"][i].get("uri").is_none()
        && list(root, "extensionsRequired").iter().any(|k| k == EXT || k == KHR)
}

fn number(v: &Value, key: &str) -> Result<usize, String> {
    v[key].as_u64().and_then(|i| usize::try_from(i).ok()).ok_or_else(|| format!("invalid {key}"))
}

fn offset(v: &Value) -> Result<usize, String> {
    if v.get("byteOffset").is_some() {
        number(v, "byteOffset")
    } else {
        Ok(0)
    }
}

fn range(v: &Value, buffer_size: usize) -> Result<std::ops::Range<usize>, String> {
    let start = offset(v)?;
    let end = start
        .checked_add(number(v, "byteLength")?)
        .filter(|&n| n <= buffer_size)
        .ok_or("range outside its declared buffer")?;
    Ok(start..end)
}

struct Stream<'a> {
    src: &'a [u8],
    count: usize,
    stride: usize,
    mode: &'a str,
    filter: &'a str,
}

impl<'a> Stream<'a> {
    fn checked(view: &'a Value, name: &str, src: &'a [u8], remaining: &mut usize) -> Result<Self, String> {
        let m = &view["extensions"][name];
        let (count, stride) = (number(m, "count")?, number(m, "byteStride")?);
        let size = number(view, "byteLength")?;
        if size == 0
            || count.checked_mul(stride) != Some(size)
            || (view.get("byteStride").is_some() && number(view, "byteStride")? != stride)
        {
            return Err("count and stride disagree with the parent bufferView".into());
        }
        *remaining = remaining.checked_sub(size).ok_or("decoded meshopt byte budget exceeded")?;
        let mode = m["mode"].as_str().ok_or("missing mode")?;
        let filter = match m.get("filter") {
            None => "NONE",
            Some(v) => v.as_str().ok_or("invalid filter")?,
        };
        let valid = match filter {
            "NONE" => true,
            "OCTAHEDRAL" => matches!(stride, 4 | 8),
            "QUATERNION" => stride == 8,
            "EXPONENTIAL" => stride % 4 == 0,
            "COLOR" => name == KHR && matches!(stride, 4 | 8),
            _ => false,
        };
        if !valid || mode != "ATTRIBUTES" && filter != "NONE" {
            return Err(format!("invalid {mode} filter {filter} with stride {stride}"));
        }
        // Check the header, block overhead and tail before allocating. Even
        // an all-zero attribute block needs a header or control bytes.
        let header = *src.first().ok_or("missing header")?;
        let min = match mode {
            "ATTRIBUTES" if stride <= 256 && stride % 4 == 0 => {
                let block = ((8192 / stride) & !15).min(256);
                let (overhead, tail) = match header {
                    0xa0 => (stride, stride.max(32)),
                    0xa1 if name == KHR => (stride / 4, (stride + stride / 4).max(24)),
                    _ => return Err("invalid attribute header".into()),
                };
                1 + count.div_ceil(block) * overhead + tail
            }
            "TRIANGLES" if matches!(stride, 2 | 4) && count % 3 == 0 && header == 0xe1 => 17 + count / 3,
            "INDICES" if matches!(stride, 2 | 4) && header == 0xd1 => 5 + count,
            _ => return Err(format!("invalid {mode} count, stride or header")),
        };
        if src.len() < min {
            return Err(format!("{mode} stream too short for {count} items"));
        }
        Ok(Self { src, count, stride, mode, filter })
    }

    fn decode(&self, scratch: usize) -> Result<Vec<u8>, String> {
        let Self { src, count, stride, mode, filter } = *self;
        let bad = |e| format!("damaged {mode} stream: {e:?}");
        if mode == "ATTRIBUTES" {
            let mut out = vec![0; count * stride];
            meshoptimizer::decode_vertex_buffer(&mut out, count, stride, src, src.len()).map_err(bad)?;
            match filter {
                "OCTAHEDRAL" => meshoptimizer::decode_filter_oct(&mut out, count, stride),
                "QUATERNION" => meshoptimizer::decode_filter_quat(&mut out, count, stride),
                "EXPONENTIAL" => meshoptimizer::decode_filter_exp(&mut out, count, stride),
                "COLOR" => meshoptimizer::decode_filter_color(&mut out, count, stride),
                _ => Ok(()),
            }
            .map_err(bad)?;
            return Ok(out);
        }
        let decode = |indices: &mut [u32]| {
            if mode == "TRIANGLES" {
                meshoptimizer::decode_index_buffer(indices, count, src, src.len())
            } else {
                meshoptimizer::decode_index_sequence(indices, count, src, src.len())
            }
        };
        let mut out = vec![0u8; count * stride];
        if stride == 4 && cfg!(target_endian = "little") {
            if let Ok(indices) = bytemuck::try_cast_slice_mut(&mut out) {
                decode(indices).map_err(bad)?;
                return Ok(out);
            }
        }
        // The codec's u16 output truncates large indices. Check before
        // narrowing so damaged input cannot silently refer to another point.
        if count > scratch / 4 {
            return Err("decoded meshopt index scratch budget exceeded".into());
        }
        let mut indices = vec![0u32; count];
        decode(&mut indices).map_err(bad)?;
        for (bytes, i) in out.chunks_exact_mut(stride).zip(indices) {
            if stride == 2 && i > u16::MAX.into() {
                return Err("index exceeds its byteStride".into());
            }
            bytes.copy_from_slice(&i.to_le_bytes()[..stride]);
        }
        Ok(out)
    }
}

pub(super) fn unpack(
    root: &Value,
    buffers: &[Cow<'_, [u8]>],
    glb: bool,
    remaining: &mut usize,
) -> Result<Vec<Option<Vec<u8>>>, String> {
    let views = list(root, "bufferViews");
    let used = list(root, "extensionsUsed");
    let required = list(root, "extensionsRequired");
    if !used.iter().chain(required).any(|k| k == EXT || k == KHR) {
        return Ok(Vec::new());
    }
    let mut fallback = Vec::with_capacity(buffers.len());
    for (i, b) in list(root, "buffers").iter().enumerate() {
        let marked = match codec(b)? {
            Some(name) => {
                let ext = b["extensions"][name].as_object().ok_or("invalid meshopt buffer extension")?;
                match ext.get("fallback") {
                    Some(Value::Bool(true)) => Some(name),
                    Some(Value::Bool(false)) | None => None,
                    _ => return Err(format!("{name} buffer {i} has an invalid fallback flag")),
                }
            }
            None => None,
        };
        let empty = placeholder(root, i, glb);
        let size = number(b, "byteLength")?;
        if !empty && buffers[i].len() < size {
            return Err(format!("{EXT} buffer {i} is shorter than declared"));
        }
        fallback.push((marked, empty, size));
    }
    let mut jobs = Vec::new();
    for (i, v) in views.iter().enumerate() {
        let name = codec(v)?;
        let parent = number(v, "buffer")?;
        let &(marked, empty, size) = fallback.get(parent).ok_or("missing meshopt fallback buffer")?;
        if (marked.is_some() && marked != name)
            || (empty && !name.is_some_and(|n| required.iter().any(|k| k == n)))
        {
            return Err(format!("{EXT} view {i} has no matching compressed source"));
        }
        let Some(name) = name else { continue };
        let mut check = || -> Result<_, String> {
            if !used.iter().any(|v| v == name) {
                return Err("not declared in extensionsUsed".into());
            }
            range(v, size)?;
            let m = &v["extensions"][name];
            let b = number(m, "buffer")?;
            let &(marker, missing, len) = fallback.get(b).ok_or("missing source buffer")?;
            if marker.is_some() || missing {
                return Err("source is itself a fallback buffer".into());
            }
            let src = &buffers[b][range(m, len)?];
            Stream::checked(v, name, src, remaining)
        };
        let stream = check().map_err(|e| format!("{name} view {i}: {e}"))?;
        // Only earlier views and this destination are live when its index decoder runs.
        jobs.push((i, name, stream, *remaining));
    }
    if jobs.is_empty() {
        return Err(format!("no buffer views use the declared {EXT} or {KHR}"));
    }
    let mut data = vec![None; views.len()];
    for (i, name, stream, scratch) in jobs {
        data[i] = Some(stream.decode(scratch).map_err(|e| format!("{name} view {i}: {e}"))?);
    }
    Ok(data)
}

/// Strict static capture validates the other extensions after decoding.
pub(super) fn consumed(root: &mut Value) {
    for key in ["extensionsUsed", "extensionsRequired"] {
        if let Some(names) = root.get_mut(key).and_then(Value::as_array_mut) {
            names.retain(|n| n != EXT && n != KHR);
        }
    }
    for v in root["bufferViews"].as_array_mut().into_iter().flatten() {
        if let Some(ext) = v.get_mut("extensions").and_then(Value::as_object_mut) {
            if (ext.remove(EXT).is_some() || ext.remove(KHR).is_some()) && ext.is_empty() {
                v.as_object_mut().unwrap().remove("extensions");
            }
        }
    }
}

pub(super) fn move_range(v: &mut Value, id: usize, start: usize) -> Result<(), String> {
    v["byteOffset"] = json!(start.checked_add(offset(v)?).ok_or("buffer offset overflow")?);
    v["buffer"] = json!(id);
    Ok(())
}

/// Physical buffers are concatenated in the BIN chunk. A compressed view
/// and its fallback have separate addresses; placeholders stay URI-less.
pub(super) fn relocate(root: &mut Value, starts: &[usize], glb: bool) -> Result<Vec<Value>, String> {
    let mut extra = Vec::new();
    let mut addresses = Vec::new();
    for (i, &start) in starts.iter().enumerate() {
        if placeholder(root, i, glb) {
            extra.push(root["buffers"][i].clone());
            addresses.push((extra.len(), 0));
        } else {
            addresses.push((0, start));
        }
    }
    let relocate = |v: &mut Value| -> Result<(), String> {
        let b = number(v, "buffer")?;
        let &(id, start) = addresses.get(b).ok_or("missing buffer")?;
        move_range(v, id, start)
    };
    for v in root["bufferViews"].as_array_mut().into_iter().flatten() {
        if let Some(name) = codec(v)? {
            relocate(v)?;
            relocate(&mut v["extensions"][name])?;
        }
    }
    Ok(extra)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_view_is_charged_even_when_it_reuses_an_encoded_range() {
        let mut src = [0u8; 37];
        src[0] = 0xa0;
        let view = json!({"buffer":1,"byteLength":4,"extensions":{(EXT):{
            "buffer":0,"byteLength":src.len(),"count":1,"byteStride":4,"mode":"ATTRIBUTES"
        }}});
        let root = json!({"extensionsUsed":[EXT],"extensionsRequired":[EXT],
            "buffers":[{"byteLength":src.len()},{"byteLength":4}],"bufferViews":[view,view]});
        let buffers = [Cow::Borrowed(&src[..]), Cow::Borrowed(&[][..])];
        let mut remaining = 7;
        assert!(unpack(&root, &buffers, true, &mut remaining).unwrap_err().contains("budget"));
        let mut remaining = 8;
        let views = unpack(&root, &buffers, true, &mut remaining).unwrap();
        assert_eq!(views, vec![Some(vec![0; 4]); 2]);
        assert_eq!(remaining, 0);
    }
}
