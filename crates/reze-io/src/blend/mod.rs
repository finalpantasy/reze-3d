// A few lines follow Rust3D (crates/r3d-io/src/blend/nodes.rs), commit 086a3a6. Licence: MIT OR Apache-2.0 (see THIRD-PARTY.md).
//! `.blend` without Blender: meshes, materials with their pictures, and the object tree.
//! The container reader is in `file.rs`; field names are the ones each file describes itself with.
//! Everything not carried over is named in the model's warnings.

mod bump;
mod color;
mod file;
mod mesh;
mod scalar;

use std::{collections::{BTreeMap, HashMap}, path::Path, rc::Rc};

use glam::{DMat2, DMat4, DQuat, DVec2, DVec3};

use reze_types::{ImportedSampler, ImportedTextureRole as Role, ImportedTextureTransform as Transform};

use crate::{Material, Model, Node, TextureFiles, TextureSettings};
use color::Space;
use file::{At, File};

/// Warnings gathered by kind, so a thousand objects give one line.
#[derive(Default)]
struct Lost(BTreeMap<String, Vec<String>>);
impl Lost {
    fn add(&mut self, what: impl Into<String>, who: &str) {
        let list = self.0.entry(what.into()).or_default();
        if !list.iter().any(|n| n == who) {
            list.push(who.into());
        }
    }
    fn into_warnings(self) -> impl Iterator<Item = String> {
        self.0.into_iter().map(|(what, who)| {
            let shown = who.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
            let more = if who.len() > 5 { format!(" and {} more", who.len() - 5) } else { String::new() };
            format!("{what}: {shown}{more}")
        })
    }
}

fn v3(a: &At, path: &str, or: f64) -> DVec3 {
    a.floats::<3>(path).map_or(DVec3::splat(or), |v| DVec3::new(v[0] as f64, v[1] as f64, v[2] as f64))
}
fn quat(a: &At, path: &str) -> DQuat {
    // stored w, x, y, z
    let q = a.floats::<4>(path).map_or(DQuat::IDENTITY, |q| DQuat::from_xyzw(q[1] as f64, q[2] as f64, q[3] as f64, q[0] as f64));
    if q.length_squared() > 1e-12 { q.normalize() } else { DQuat::IDENTITY }
}

/// The object's own transform: rotation mode, and the "delta" transforms on top.
fn basis(a: &At) -> DMat4 {
    let euler = |v: DVec3, mode: i64| {
        let order: [usize; 3] = match mode { 2 => [0, 2, 1], 3 => [1, 0, 2], 4 => [1, 2, 0], 5 => [2, 0, 1], 6 => [2, 1, 0], _ => [0, 1, 2] };
        order.iter().fold(DQuat::IDENTITY, |q, &k| {
            let mut axis = DVec3::ZERO;
            axis[k] = 1.0;
            DQuat::from_axis_angle(axis, v[k]) * q
        })
    };
    let mode = a.i("rotmode");
    let (turn, delta) = match mode {
        0 => (quat(a, "quat"), quat(a, "dquat")),
        -1 => {
            let axis = v3(a, "rotAxis", 0.0).try_normalize().unwrap_or(DVec3::Y);
            (DQuat::from_axis_angle(axis, a.f("rotAngle") as f64), DQuat::IDENTITY)
        }
        m => (euler(v3(a, "rot", 0.0), m), euler(v3(a, "drot", 0.0), m)),
    };
    let scale = v3(a, if a.has("size") { "size" } else { "scale" }, 1.0);
    let more = if a.has("dscale") { v3(a, "dscale", 1.0) } else { DVec3::ONE };
    DMat4::from_scale_rotation_translation(scale * more, delta * turn, v3(a, "loc", 0.0) + v3(a, "dloc", 0.0))
}

/// The socket of a node by its identifier.
fn socket<'a>(node: &At<'a>, name: &str) -> Option<At<'a>> {
    node.list("inputs").into_iter().find(|s| s.str("identifier") == name)
}

struct Inputs<'a> {
    sockets: HashMap<u64, At<'a>>,
    uv: Rc<mesh::UvLayers>,
}

/// Follow reroutes without walking past a cycle. Keep the final link so the
/// caller can distinguish outputs of the same node, e.g. Green from Blue.
fn source<'a>(links: &Inputs<'a>, input: u64) -> Option<(At<'a>, At<'a>)> {
    source_with_budget(links, input, &mut links.sockets.len())
}

fn source_with_budget<'a>(links: &Inputs<'a>, mut input: u64, remaining: &mut usize) -> Option<(At<'a>, At<'a>)> {
    while *remaining > 0 {
        *remaining -= 1;
        let link = *links.sockets.get(&input)?;
        let node = link.ptr("fromnode")?;
        if node.str("idname") != "NodeReroute" {
            return Some((node, link));
        }
        input = node.list("inputs").first()?.address_of();
    }
    None
}

/// Blender gives a renderer-specific output priority over an "All" output.
/// Among outputs for the same renderer, the active one has flag bit 6 set.
fn surface<'a>(nodes: &[At<'a>], links: &Inputs<'a>, target: i64) -> Option<At<'a>> {
    let output = nodes.iter()
        .filter(|n| n.str("idname") == "ShaderNodeOutputMaterial")
        .filter(|n| n.i("custom1") == 0 || n.i("custom1") == target)
        .min_by_key(|n| (n.i("custom1") != target, n.i("flag") & 64 == 0))?;
    let (p, _) = source(links, socket(output, "Surface")?.address_of())?;
    (p.str("idname") == "ShaderNodeBsdfPrincipled").then_some(p)
}

fn uv_index(links: &Inputs, node: &At, link: &At) -> Option<u32> {
    if node.i("flag") & 512 != 0 || node.i("custom1") != 0 // muted or from instancer
        || !link.ptr("fromsock").is_some_and(|s| s.str("identifier") == "UV")
    {
        return None;
    }
    match node.str("idname").as_str() {
        "ShaderNodeTexCoord" => links.uv.render,
        "ShaderNodeUVMap" => links.uv.index(&node.ptr("storage")?.str("uv_map")),
        _ => None,
    }
}

/// Follow each Mapping and reroute with one traversal budget. The chain
/// runs from the UV source to the image, so compose in reverse as we walk.
fn texture_mapping(links: &Inputs, texture: &At) -> Result<(u32, Option<Transform>), ()> {
    let Some(input) = socket(texture, "Vector").filter(|s| links.sockets.contains_key(&s.address_of())) else {
        return Ok((links.uv.render.ok_or(())?, None));
    };
    let mut input = input.address_of();
    let mut remaining = links.sockets.len();
    let mut linear = DMat2::IDENTITY;
    let mut origin = DVec2::ZERO;
    let mut signs = DVec2::ONE;
    let index = loop {
        let (map, link) = source_with_budget(links, input, &mut remaining).ok_or(())?;
        if let Some(index) = uv_index(links, &map, &link) {
            break index;
        }
        if map.i("flag") & 512 != 0 || link.ptr("fromsock").ok_or(())?.str("identifier") != "Vector" {
            return Err(());
        }
        let (step, shift, scale) = match map.str("idname").as_str() {
            "ShaderNodeMapping" => {
                input = socket(&map, "Vector").ok_or(())?.address_of();
                fixed_mapping(links, &map)?
            }
            "ShaderNodeVectorMath" => {
                let (operand, scale, shift) = vector_mapping(links, &map)?;
                input = operand;
                (DMat2::from_diagonal(scale), shift, scale)
            }
            _ => return Err(()),
        };
        origin += linear * shift;
        linear *= step;
        signs *= scale.signum();
    };
    if linear == DMat2::IDENTITY && origin == DVec2::ZERO {
        return Ok((index, None));
    }
    // KHR_texture_transform has no shear. Check the final axes, since
    // an intermediate shear can be canceled by a later inverse mapping.
    let (u, v) = (linear.x_axis, linear.y_axis);
    let x = u.length().copysign(signs.x);
    let y = v.length().copysign(signs.y);
    if u.dot(v).abs() > 4. * f32::EPSILON as f64 * (x * y).abs() {
        return Err(());
    }
    // A Point or Vector mapping may intentionally collapse one axis.
    let axis = if x != 0. {
        u / x
    } else if y != 0. {
        DVec2::new(v.y, -v.x) / y
    } else {
        DVec2::X
    };
    let rotation = axis.y.atan2(axis.x) as f32;
    let scale = [x as f32, y as f32];
    // Blender uses (u, 1-v). Account for the rotated and scaled V axis
    // when moving the origin to the texture's top left.
    let (s, c) = (rotation as f64).sin_cos();
    let offset = [(origin.x - s * scale[1] as f64) as f32, (1.0 - origin.y - c * scale[1] as f64) as f32];
    if !offset.iter().chain(&scale).all(|x| x.is_finite()) {
        return Err(());
    }
    if offset == [0.0; 2] && rotation == 0.0 && scale == [1.0; 2] {
        return Ok((index, None));
    }
    Ok((index, Some(Transform { offset, rotation, scale, tex_coord: None })))
}

fn fixed_vector(links: &Inputs, input: At<'_>) -> Option<[f32; 3]> {
    if links.sockets.contains_key(&input.address_of()) {
        return None;
    }
    let v = input.ptr("default_value")?.floats::<3>("value")?;
    v.iter().all(|x| x.is_finite()).then_some(v)
}

/// Vector Math can put the UVs in any operand. Follow exactly one live
/// vector and reduce the other operands to a fixed scale and offset.
fn vector_mapping(links: &Inputs, map: &At) -> Result<(u64, DVec2, DVec2), ()> {
    let op = map.i("custom1");
    let count = match op {
        0..=3 => 2, // Add, Subtract, Multiply, Divide
        10 => 1, // Scale
        26 => 3, // Multiply Add
        _ => return Err(()),
    };
    let mut source = None;
    let mut values = [DVec2::ZERO; 3];
    for (i, name) in ["Vector", "Vector_001", "Vector_002"].into_iter().take(count).enumerate() {
        let input = socket(map, name).ok_or(())?;
        if links.sockets.contains_key(&input.address_of()) {
            if source.replace((i, input.address_of())).is_some() {
                return Err(());
            }
        } else {
            let [x, y, _] = fixed_vector(links, input).ok_or(())?;
            values[i] = DVec2::new(x as f64, y as f64);
        }
    }
    let (slot, input) = source.ok_or(())?;
    let (scale, shift) = match (op, slot) {
        (0, i) => (DVec2::ONE, values[1 - i]),
        (1, 0) => (DVec2::ONE, -values[1]),
        (1, 1) => (-DVec2::ONE, values[0]),
        (2, i) => (values[1 - i], DVec2::ZERO),
        (3, 0) if values[1].x != 0. && values[1].y != 0. => (values[1].recip(), DVec2::ZERO),
        (10, 0) => {
            let k = constant(links, socket(map, "Scale").ok_or(())?).ok_or(())?;
            (DVec2::splat(k as f64), DVec2::ZERO)
        }
        (26, 2) => (DVec2::ONE, values[0] * values[1]),
        (26, i) => (values[1 - i], values[2]),
        _ => return Err(()),
    };
    Ok((input, scale, shift))
}

fn fixed_mapping(links: &Inputs, map: &At) -> Result<(DMat2, DVec2, DVec2), ()> {
    let fixed = |id| fixed_vector(links, socket(map, id)?);
    let [rx, ry, rotation] = fixed("Rotation").ok_or(())?;
    let [sx, sy, _] = fixed("Scale").ok_or(())?;
    if rx != 0.0 || ry != 0.0 {
        return Err(());
    }
    let mode = map.i("custom1");
    let location = if mode == 2 {
        DVec2::ZERO // Vector ignores translation, even if the hidden socket is linked.
    } else {
        let [x, y, _] = fixed("Location").ok_or(())?;
        DVec2::new(x as f64, y as f64)
    };
    let scale = DVec2::new(sx as f64, sy as f64);
    let rotate = DMat2::from_angle(rotation as f64);
    match mode {
        0 | 2 => Ok((rotate * DMat2::from_diagonal(scale), location, scale)),
        1 if sx != 0. && sy != 0. => {
            // Texture maps the other way: S^-1 R^-1 (uv - location).
            let inverse = DMat2::from_diagonal(scale.recip()) * rotate.transpose();
            Ok((inverse, -inverse * location, scale))
        }
        _ => Err(()),
    }
}

/// A flat image lookup with representable UV mapping.
fn image_source<'a>(links: &Inputs<'a>, input: u64, output: &str) -> Option<At<'a>> {
    let (texture, link) = source(links, input)?;
    if texture.str("idname") != "ShaderNodeTexImage" || texture.i("flag") & 512 != 0
        || link.ptr("fromsock")?.str("identifier") != output
        || texture.ptr("storage").is_some_and(|s| s.i("projection") != 0)
        || texture_mapping(links, &texture).is_err()
    {
        return None;
    }
    Some(texture)
}

/// Only follow the Value output of an active, unclamped Math node.
fn math_inputs<'a>(links: &Inputs<'a>, input: u64, operation: i64) -> Option<(At<'a>, At<'a>)> {
    let (node, link) = source(links, input)?;
    if node.str("idname") != "ShaderNodeMath" || node.i("custom1") != operation
        || node.i("custom2") & 1 != 0 || node.i("flag") & 512 != 0
        || link.ptr("fromsock")?.str("identifier") != "Value"
    {
        return None;
    }
    Some((socket(&node, "Value")?, socket(&node, "Value_001")?))
}

fn constant(links: &Inputs, input: At<'_>) -> Option<f32> {
    if links.sockets.contains_key(&input.address_of()) {
        return None;
    }
    let value = input.ptr("default_value")?;
    let v = value.f("value");
    (value.name() == "bNodeSocketValueFloat" && v.is_finite()).then_some(v)
}

/// KHR_materials_clearcoat represents a colorless layer with IOR 1.5.
/// Keep fixed coats without silently approximating a tinted or mapped layer.
fn fixed_coat(links: &Inputs, p: &At, weight: At<'_>) -> Option<reze_types::ClearcoatDef> {
    let factor = constant(links, weight)?;
    let rough = socket(p, "Coat Roughness").or_else(|| socket(p, "Clearcoat Roughness"))?;
    let roughness = constant(links, rough)?;
    if !(0.0..=1.0).contains(&factor) || !(0.0..=1.0).contains(&roughness) {
        return None;
    }
    if socket(p, "Coat IOR").is_some_and(|s| constant(links, s) != Some(1.5)) {
        return None;
    }
    if let Some(tint) = socket(p, "Coat Tint") {
        let [r, g, b, _] = tint.ptr("default_value")?.floats::<4>("value")?;
        if links.sockets.contains_key(&tint.address_of()) || [r, g, b] != [1.0; 3] {
            return None;
        }
    }
    let normal = socket(p, "Coat Normal").or_else(|| socket(p, "Clearcoat Normal"));
    if normal.is_some_and(|s| links.sockets.contains_key(&s.address_of())) {
        return None;
    }
    Some(reze_types::ClearcoatDef { factor, roughness })
}

/// The glTF importer puts a Math Multiply between a channel and the BSDF
/// for each non-unit scalar factor. Only one operand may vary across the mesh.
fn scaled_input(links: &Inputs, input: u64) -> Option<(u64, f32)> {
    let Some((a, b)) = math_inputs(links, input, 2) else { return Some((input, 1.0)); };
    let (channel, factor) = if links.sockets.contains_key(&a.address_of()) {
        (a, constant(links, b)?)
    } else {
        (b, constant(links, a)?)
    };
    Some((channel.address_of(), factor))
}

/// Blender imports MASK as 1 - (alpha < cutoff). Preserve equality at the
/// threshold, including a zero cutoff. A Greater Than node would differ there.
fn alpha_clip(links: &Inputs, input: u64) -> Option<(u64, f32)> {
    let (one, test) = math_inputs(links, input, 1)?; // Subtract
    if constant(links, one)? != 1.0 {
        return None;
    }
    let (alpha, limit) = math_inputs(links, test.address_of(), 15)?; // Less Than
    let cutoff = constant(links, limit)?;
    (cutoff >= 0.0).then_some((alpha.address_of(), cutoff))
}

/// A color Mix with a constant factor. Blender stores both the operation and
/// the socket identifiers differently on the older MixRGB node.
fn color_mix<'a>(links: &Inputs<'a>, input: u64, mode: i64) -> Option<(At<'a>, At<'a>, f32)> {
    let (node, link) = source(links, input)?;
    if node.i("flag") & 512 != 0 {
        return None;
    }
    let (factor, a, b, result) = match node.str("idname").as_str() {
        "ShaderNodeMix" => {
            let mix = node.ptr("storage")?;
            if mix.i("data_type") != 2 || mix.i("blend_type") != mode || mix.i("clamp_result") != 0 {
                return None;
            }
            ("Factor_Float", "A_Color", "B_Color", "Result_Color")
        }
        "ShaderNodeMixRGB" if node.i("custom1") == mode && node.i("custom2") == 0 => {
            ("Fac", "Color1", "Color2", "Color")
        }
        _ => return None,
    };
    let factor = socket(&node, factor)?;
    if link.ptr("fromsock")?.str("identifier") != result {
        return None;
    }
    let f = constant(links, factor)?;
    if !(0.0..=1.0).contains(&f) {
        return None;
    }
    Some((socket(&node, a)?, socket(&node, b)?, f))
}

/// Multiply computes A * ((1 - f) + f * B). The image may be on the
/// second input only at full influence, when there is no additive term.
fn tinted_image<'a>(links: &Inputs<'a>, input: u64) -> Option<(At<'a>, [f32; 3])> {
    let (a, b, f) = color_mix(links, input, 2)?;
    let (map, tint) = match (links.sockets.contains_key(&a.address_of()), links.sockets.contains_key(&b.address_of())) {
        (true, false) => (a, b),
        (false, true) if f == 1.0 => (b, a),
        _ => return None,
    };
    let image = image_source(links, map.address_of(), "Color")?.ptr("id")?;
    Space::source(&image)?;
    let [r, g, b, _] = tint.ptr("default_value")?.floats::<4>("value")?;
    let rgb = [r, g, b].map(|v| (1.0 - f) + f * v);
    rgb.iter().all(|v| (0.0..=1.0).contains(v)).then_some((map, rgb))
}

fn same_lookup(links: &Inputs, color: At, opacity: At, image: At) -> Option<()> {
    if color.address_of() != opacity.address_of() {
        let c = color.ptr("storage")?;
        let a = opacity.ptr("storage")?;
        if image.i("source") != 1 || image.address_of() != opacity.ptr("id")?.address_of()
            || c.i("interpolation") != a.i("interpolation") || c.i("extension") != a.i("extension")
            || texture_mapping(links, &color).ok()? != texture_mapping(links, &opacity).ok()?
        {
            return None;
        }
    }
    Some(())
}

/// Cycles associates straight color with opacity when the image's Alpha
/// output is unused. It can combine identical lookups on separate nodes.
fn color_alpha(links: &Inputs, node: At, image: At, target: Space) -> color::Alpha {
    if target != Space::Srgb || !image.has("alpha_mode") || image.i("alpha_mode") != 0
        || !matches!(image.str("colorspace_settings.name").as_str(), "sRGB" | "Linear" | "Linear Rec.709")
    {
        return color::Alpha::Independent;
    }
    let mut alpha = color::Alpha::Unlinked;
    for link in links.sockets.values() {
        let Some(other) = link.ptr("fromnode") else { continue; };
        if other.key("id") != image.address_of()
            || !link.ptr("fromsock").is_some_and(|s| s.str("identifier") == "Alpha")
            || same_lookup(links, node, other, image).is_none()
        {
            continue;
        }
        // Only bleed edge colors behind a direct opacity input. Alpha may
        // instead carry roughness, height or unrelated channel data.
        if link.ptr("tosock").is_some_and(|s| s.str("identifier") == "Alpha") {
            return color::Alpha::Linked;
        }
        alpha = color::Alpha::Independent;
    }
    alpha
}

/// A glTF base texture supplies both color and opacity. Separate Blender
/// lookups are equivalent only for the same still image and sampling settings.
fn image_alpha(links: &Inputs, base: u64, alpha: u64) -> Option<(&'static str, f32, f32)> {
    let clip = alpha_clip(links, alpha);
    let (alpha, factor) = scaled_input(links, clip.map_or(alpha, |(input, _)| input))?;
    if !(0.0..=1.0).contains(&factor) {
        return None;
    }
    let color = image_source(links, base, "Color")?;
    let opacity = image_source(links, alpha, "Alpha")?;
    let image = color.ptr("id")?;
    same_lookup(links, color, opacity, image)?;
    match image.i("alpha_mode") {
        0 | 2 => Some(match clip { // straight or channel-packed
            Some((_, cutoff)) => ("MASK", factor, cutoff),
            None => ("BLEND", factor, 0.5),
        }),
        3 if factor == 1.0 && clip.is_none() => Some(("OPAQUE", 1.0, 0.5)), // ignored alpha
        _ => None,
    }
}

/// Only Separate Color in RGB mode and its legacy equivalent expose raw RGB.
fn channel<'a>(links: &Inputs<'a>, input: u64, modern: &str, legacy: &str) -> Option<At<'a>> {
    let (split, link) = source(links, input)?;
    if split.i("flag") & 512 != 0 { // muted node
        return None;
    }
    let output = link.ptr("fromsock")?.str("identifier");
    let name = match split.str("idname").as_str() {
        "ShaderNodeSeparateColor" if output == modern && split.ptr("storage")?.i("mode") == 0 => "Color",
        "ShaderNodeSeparateRGB" if output == legacy => "Image",
        _ => return None,
    };
    image_source(links, socket(&split, name)?.address_of(), "Color")
}

fn data_texture(texture: At<'_>) -> Option<At<'_>> {
    let image = texture.ptr("id")?;
    Space::source(&image)?;
    Some(texture)
}

/// glTF tangent normals have one scale. Keep Blender's fixed Strength on a
/// direct image, without treating object or world normals as tangent data.
fn normal_scale(links: &Inputs, input: u64) -> Option<f32> {
    let (node, link) = source(links, input)?;
    if node.str("idname") != "ShaderNodeNormalMap" {
        return Some(1.0);
    }
    let map = node.ptr("storage")?;
    if node.i("flag") & 512 != 0 || link.ptr("fromsock")?.str("identifier") != "Normal"
        || map.i("space") != 0
    {
        return None;
    }
    let strength = constant(links, socket(&node, "Strength")?)?;
    let color = socket(&node, "Color")?;
    let texture = data_texture(image_source(links, color.address_of(), "Color")?)?;
    let tangent_uv = links.uv.index(&map.str("uv_map"))?;
    (strength >= 0.0 && tangent_uv == texture_mapping(links, &texture).ok()?.0).then_some(strength)
}

/// glTF occlusion is a mix between white and the red channel. Blender's
/// importer encodes strength by inserting a Mix Color node before the group.
fn occlusion_image<'a>(links: &Inputs<'a>, input: u64) -> Option<(At<'a>, f32)> {
    let (input, strength) = if let Some((a, b, f)) = color_mix(links, input, 0) {
        let (map, constant, strength) = match (links.sockets.contains_key(&a.address_of()), links.sockets.contains_key(&b.address_of())) {
            (false, true) => (b, a, f),
            (true, false) => (a, b, 1.0 - f),
            _ => return None,
        };
        let [r, g, b, _] = constant.ptr("default_value")?.floats::<4>("value")?;
        if [r, g, b] != [1.0; 3] {
            return None;
        }
        (map.address_of(), strength)
    } else {
        (input, 1.0)
    };
    let texture = channel(links, input, "Red", "R").or_else(|| image_source(links, input, "Color"))?;
    Some((data_texture(texture)?, strength))
}

/// A Blender image carries pixels; the Image Texture node owns its sampling.
fn sampler(texture: &At, lost: &mut Lost, material: &str) -> Option<ImportedSampler> {
    let storage = texture.ptr("storage")?;
    let wrap = match storage.i("extension") {
        0 => 10497, // Repeat
        1 => 33071, // Extend
        3 => 33648, // Mirror
        _ => {
            lost.add("unsupported picture extensions such as Clip use repeat wrapping", material);
            10497
        }
    };
    picture_sampler(wrap, storage.i("interpolation"), lost, material)
}

fn picture_sampler(wrap: u32, interpolation: i64, lost: &mut Lost, material: &str) -> Option<ImportedSampler> {
    let (mag, min) = match interpolation {
        0 => (9729, 9987), // Linear
        1 => (9728, 9984), // Closest
        _ => {
            lost.add("unsupported picture interpolation uses linear filtering", material);
            (9729, 9987)
        }
    };
    // Keep existing default repeat/linear bindings implicit.
    (wrap != 10497 || mag != 9729).then_some(ImportedSampler {
        wrap_s: wrap, wrap_t: wrap, mag_filter: Some(mag), min_filter: Some(min),
    })
}

struct Picture {
    tex_coord: u32,
    sampler: Option<ImportedSampler>,
    index: usize,
    transform: Option<Transform>,
}

impl Picture {
    fn bind(self, settings: &mut Vec<TextureSettings>, role: Role) -> usize {
        if self.tex_coord != 0 || self.sampler.is_some() || self.transform.is_some() {
            settings.push(TextureSettings { role, tex_coord: self.tex_coord, sampler: self.sampler, transform: self.transform });
        }
        self.index
    }
}

struct Reader<'a> {
    model: Model,
    lost: Lost,
    materials: HashMap<(u64, Rc<mesh::UvLayers>), usize>,
    textures: TextureFiles,
    packed_images: HashMap<u64, usize>,
    pictures: color::Pictures,
    bumps: HashMap<usize, bump::Bump>,
    packed_maps: scalar::Cache,
    _file: std::marker::PhantomData<&'a File>,
}

impl<'a> Reader<'a> {
    fn texture(&mut self, links: &Inputs<'a>, node: &At<'a>, material: &str, target: Space) -> Option<Picture> {
        let fallback = (links.uv.render.unwrap_or(0), None);
        let (tex_coord, transform) = if node.ptr("storage").is_some_and(|s| s.i("projection") != 0) {
            self.lost.add("picture projections other than flat are read as flat", material);
            fallback
        } else {
            texture_mapping(links, node).unwrap_or_else(|()| {
                self.lost.add("unsupported texture mapping uses the default UVs", material);
                fallback
            })
        };
        let image = node.ptr("id")?;
        let alpha = color_alpha(links, *node, image, target);
        if target == Space::Srgb {
            if let Some(storage) = node.ptr("storage").filter(|s| {
                s.i("extension") == 2 && s.i("projection") == 0 && matches!(s.i("interpolation"), 0 | 1)
            }) {
                if let Some((index, adjusted)) = self.clipped_color(&image, material, transform, alpha) {
                    let sampler = picture_sampler(33071, storage.i("interpolation"), &mut self.lost, material);
                    return Some(Picture { tex_coord, index, transform: Some(adjusted), sampler });
                }
            }
        }
        let sampler = sampler(node, &mut self.lost, material);
        Some(Picture { tex_coord, index: self.image_for(&image, material, target, alpha)?, transform, sampler })
    }

    /// The picture that feeds a socket, through normal map and similar pass-through nodes.
    fn picture(&mut self, links: &Inputs<'a>, socket: &At<'a>, material: &str, target: Space) -> Option<Picture> {
        let mut at = socket.address_of();
        for _ in 0..8 {
            let (node, _) = source(links, at)?;
            let kind = node.str("idname");
            match kind.as_str() {
                "ShaderNodeTexImage" => return self.texture(links, &node, material, target),
                "ShaderNodeNormalMap" => at = self::socket(&node, "Color")?.address_of(),
                _ => break,
            }
        }
        self.lost.add("material inputs made by other nodes are not baked, the fixed value is used", material);
        None
    }

    /// Keep the input next to the texture so a separately linked alpha can
    /// still be checked against this image lookup after removing its tint.
    fn color_picture(&mut self, links: &Inputs<'a>, input: At<'a>, material: &str) -> Option<(Picture, u64, [f32; 3])> {
        let (map, rgb) = tinted_image(links, input.address_of()).unwrap_or((input, [1.0; 3]));
        Some((self.picture(links, &map, material, Space::Srgb)?, map.address_of(), rgb))
    }

    fn image(&mut self, a: &At<'a>, material: &str) -> Option<usize> {
        // A single packed image can feed several sockets on several materials.
        // Distinct image datablocks can have the same name in linked files.
        let key = a.address_of();
        if let Some(&i) = self.packed_images.get(&key) {
            return Some(i);
        }
        let name = a.id();
        let packed = a.list("packedfiles").first().and_then(|p| p.ptr("packedfile")).or_else(|| a.ptr("packedfile"));
        if let Some(p) = packed {
            // DATA blocks include alignment padding after the original file.
            let data = p.raw("data");
            let size = if p.has("size") { usize::try_from(p.i("size")).ok() } else { Some(data.len()) };
            let Some(bytes) = size.filter(|&n| n > 0).and_then(|n| data.get(..n)) else {
                self.lost.add(format!("packed picture '{name}' has an invalid byte count"), material);
                return None;
            };
            let i = self.model.texture_bytes(name, bytes.to_vec())?;
            self.packed_images.insert(key, i);
            return Some(i);
        }
        let stored = a.str(if a.has("filepath") { "filepath" } else { "name" });
        let path = a.file(&stored);
        if stored.is_empty() || !path.is_file() {
            self.lost.add(format!("picture '{name}' was not found (neither packed nor beside the file)"), material);
            return None;
        }
        self.textures.load(&mut self.model, &path)
    }

    /// Blender keeps ambient occlusion on a disconnected glTF metadata group.
    /// Never treat an arbitrary group or an unconnected input as a map.
    fn occlusion(&mut self, nodes: &[At<'a>], links: &Inputs<'a>, material: &str) -> Option<(Picture, f32)> {
        let mut inputs = nodes.iter()
            .filter(|n| n.str("idname") == "ShaderNodeGroup" && n.i("flag") & 512 == 0)
            .filter(|n| n.ptr("id").is_some_and(|g| matches!(g.id().as_str(), "glTF Material Output" | "glTF Settings")))
            .flat_map(|n| n.list("inputs"))
            .filter(|s| s.str("name") == "Occlusion" && links.sockets.contains_key(&s.address_of()));
        let input = inputs.next()?;
        if inputs.next().is_none() {
            if let Some((texture, strength)) = occlusion_image(links, input.address_of()) {
                return Some((self.texture(links, &texture, material, Space::Linear)?, strength));
            }
        }
        self.lost.add("ambiguous or unsupported pictures on Occlusion are not carried over", material);
        None
    }

    fn material(&mut self, a: &At<'a>, target: i64, uv: &Rc<mesh::UvLayers>) -> usize {
        let key = (a.address_of(), Rc::clone(uv));
        if let Some(&i) = self.materials.get(&key) {
            return i;
        }
        let name = a.id();
        let mut m = Material { name: name.clone(), double_sided: a.i("blend_flag") & 4 == 0, ..Default::default() };
        m.base_color = [a.f("r"), a.f("g"), a.f("b"), 1.0];
        m.metallic = a.f("metallic");
        if a.has("roughness") {
            m.roughness = a.f("roughness");
        }
        let tree = a.ptr("nodetree").filter(|_| a.i("use_nodes") != 0 || a.version() >= 500);
        if let Some(tree) = tree {
            let nodes = tree.list("nodes");
            let sockets = tree.list("links").into_iter()
                .filter(|l| l.i("flag") & 16 == 0) // muted links do not feed their inputs
                .map(|l| (l.key("tosock"), l)).collect();
            let links = Inputs { sockets, uv: Rc::clone(uv) };
            match surface(&nodes, &links, target) {
                None => self.lost.add("materials without a Principled surface on the selected output keep only their viewport color", &name),
                Some(p) => {
                    let linked = |s: &At| links.sockets.contains_key(&s.address_of());
                    let color = |s: &At| s.ptr("default_value").and_then(|v| v.floats::<4>("value"));
                    let number = |s: &At| s.ptr("default_value").map(|v| v.f("value"));
                    let mut strength = 1.0;
                    let mut emission = [0.0f32; 3];
                    let mut maps = [None; 2];
                    let mut settings = Vec::new();
                    let mut base_input = None;
                    let mut alpha_input = None;
                    for s in p.list("inputs") {
                        let id = s.str("identifier");
                        let is = linked(&s);
                        match id.as_str() {
                            "Base Color" => {
                                if let Some(c) = color(&s) {
                                    m.base_color = c;
                                }
                                if is {
                                    if let Some((texture, input, [r, g, b])) = self.color_picture(&links, s, &name) {
                                        m.base_texture = Some(texture.bind(&mut settings, Role::BaseColor));
                                        base_input = Some(input);
                                        m.base_color = [r, g, b, 1.0];
                                    }
                                }
                            }
                            "Metallic" => m.metallic = number(&s).unwrap_or(m.metallic),
                            "Roughness" => m.roughness = number(&s).unwrap_or(m.roughness),
                            "Coat" | "Coat Weight" | "Clearcoat" if is || number(&s) != Some(0.0) => {
                                m.clearcoat = fixed_coat(&links, &p, s);
                                if m.clearcoat.is_none() {
                                    self.lost.add("unsupported coat inputs are not carried over", &name);
                                }
                            }
                            "Alpha" => m.base_color[3] = number(&s).unwrap_or(1.0),
                            "Emission Strength" => strength = number(&s).unwrap_or(1.0),
                            "Emission Color" | "Emission" => {
                                if let Some(c) = color(&s) {
                                    emission = [c[0], c[1], c[2]];
                                }
                                if is {
                                    if let Some((texture, _, rgb)) = self.color_picture(&links, s, &name) {
                                        m.emissive_texture = Some(texture.bind(&mut settings, Role::Emissive));
                                        emission = rgb;
                                    }
                                }
                            }
                            "Normal" if is => {
                                let Some(s) = self.normal_input(&links, s, &name) else {
                                    continue;
                                };
                                m.normal_texture = self.picture(&links, &s, &name, Space::Linear)
                                    .map(|p| p.bind(&mut settings, Role::Normal));
                                if let Some(scale) = normal_scale(&links, s.address_of()) {
                                    m.normal_scale = scale;
                                } else {
                                    self.lost.add("unsupported Normal Map settings use the default tangent scale", &name);
                                }
                            }
                            _ => {}
                        }
                        if is {
                            match id.as_str() {
                                "Roughness" => maps[0] = Some(s.address_of()),
                                "Metallic" => maps[1] = Some(s.address_of()),
                                "Alpha" => alpha_input = Some(s.address_of()),
                                "Emission Strength" => self.lost.add(format!("pictures on {id} are not carried over"), &name),
                                _ => {}
                            }
                        }
                        let unsupported = matches!(id.as_str(), "Transmission" | "Transmission Weight" | "Sheen" | "Sheen Weight" | "Subsurface" | "Subsurface Weight");
                        if unsupported && (is || number(&s).is_some_and(|v| v > 0.0)) {
                            self.lost.add(format!("{id} is not carried over"), &name);
                        }
                    }
                    if let Some(alpha) = alpha_input {
                        if let Some((mode, factor, cutoff)) = base_input.and_then(|base| image_alpha(&links, base, alpha)) {
                            m.alpha = mode;
                            m.alpha_cutoff = cutoff;
                            m.base_color[3] = factor;
                        } else {
                            self.lost.add("pictures on Alpha are not carried over", &name);
                        }
                    }
                    if let Some((p, [roughness, metallic])) = self.metal_rough(&links, maps, [m.roughness, m.metallic], &name) {
                        m.metal_rough_texture = Some(p.bind(&mut settings, Role::MetallicRoughness));
                        m.roughness = roughness.unwrap_or(m.roughness);
                        m.metallic = metallic.unwrap_or(m.metallic);
                    }
                    if m.metal_rough_texture.is_none() {
                        for (input, id) in maps.into_iter().zip(["Roughness", "Metallic"]) {
                            if input.is_some() {
                                self.lost.add(format!("pictures on {id} are not carried over"), &name);
                            }
                        }
                    }
                    if let Some((picture, amount)) = self.occlusion(&nodes, &links, &name) {
                        m.occlusion_texture = Some(picture.bind(&mut settings, Role::Occlusion));
                        m.occlusion_strength = amount;
                    }
                    m.texture_settings = settings.into_boxed_slice();
                    m.emissive = emission.map(|c| c * strength);
                }
            }
        }
        if m.alpha != "MASK" && m.base_color[3] < 1.0 {
            m.alpha = "BLEND";
        }
        self.model.materials.push(m);
        self.materials.insert(key, self.model.materials.len() - 1);
        self.model.materials.len() - 1
    }
}

pub fn load(path: &Path) -> Result<Model, String> {
    reze_files::used(path);
    let file = File::open(path).map_err(|e| format!("cannot read .blend: {e:#}"))?;
    let mut r = Reader {
        model: Model { format: "blend", ..Default::default() },
        lost: Lost::default(),
        materials: HashMap::new(),
        textures: TextureFiles::default(),
        packed_images: HashMap::new(),
        pictures: color::Pictures::default(),
        bumps: HashMap::new(),
        packed_maps: HashMap::new(),
        _file: std::marker::PhantomData,
    };
    r.model.warnings.extend(file.notes.iter().cloned());
    let scene = file.ids("SC").next();
    let target = scene.map_or(0, |s| match s.str("r.engine").as_str() {
        "BLENDER_EEVEE" | "BLENDER_EEVEE_NEXT" => 1,
        "CYCLES" => 2,
        _ => 0,
    });
    let scale = scene.map_or(1.0, |s| s.f("unit.scale_length") as f64);
    let scale = if scale > 0.0 { scale } else { 1.0 };
    r.model.units = format!("1 file unit = {} m, turned from Z up to Y up", (scale * 1e6).round() / 1e6);

    let objects: Vec<At> = file.ids("OB").collect();
    let index: HashMap<u64, usize> = objects.iter().enumerate().map(|(i, o)| (o.address_of(), i)).collect();
    let mut meshes: HashMap<(u64, Vec<u64>), Option<usize>> = HashMap::new();
    for (i, o) in objects.iter().enumerate() {
        let name = o.id();
        let kind = o.i("type");
        let data = o.ptr("data");
        let mut local = basis(o);
        let parent = index.get(&o.key("parent")).copied().filter(|&p| p != i);
        if parent.is_some() {
            if let Some(m) = o.floats::<16>("parentinv") {
                local = DMat4::from_cols_array(&m.map(f64::from)) * local;
            }
            if o.i("partype") & 15 >= 4 {
                r.lost.add("parented to a bone or vertex: placed relative to the parent object only", &name);
            }
        }
        let mut node = Node { name: name.clone(), parent, ..Default::default() };
        node.set_matrix(local);
        if !node.matrix().abs_diff_eq(local, 1e-4) {
            r.lost.add("sheared transforms cannot be kept", &name);
        }
        match (kind, &data) {
            (1, Some(d)) => {
                // materials sit on the mesh, unless the object says it has its own
                let count = d.i("totcol").clamp(0, 32767) as usize;
                let own = o.raw("matbits");
                let on_object = o.pointers("mat", count);
                let on_mesh = d.pointers("mat", count);
                let materials = (0..count).map(|k| {
                    let from = if own.get(k).is_some_and(|b| *b != 0) { &on_object } else { &on_mesh };
                    from.get(k).copied().flatten()
                });
                let ids = materials.clone().map(|m| m.map_or(0, |a| a.address_of())).collect();
                let key = (d.address_of(), ids);
                node.mesh = match meshes.get(&key) {
                    Some(m) => *m,
                    None => {
                        let raw = mesh::read_raw(d, &mut r.lost, &d.id());
                        let uv = Rc::new(raw.uv_layers());
                        let slots: Vec<_> = materials.map(|m| m.map(|a| r.material(&a, target, &uv))).collect();
                        let made = mesh::read(d, raw, &slots, scale as f32, &mut r.lost).map_err(|e| format!("mesh '{}': {e}", d.id()))?;
                        let at = made.map(|m| {
                            r.model.meshes.push(m);
                            r.model.meshes.len() - 1
                        });
                        meshes.insert(key, at);
                        at
                    }
                };
            }
            (0, _) => {}
            (k, _) => {
                let what = match k { 2 => "curve", 3 => "surface", 4 => "text", 5 => "metaball", 10 => "light", 11 => "camera", 25 => "armature", _ => "other" };
                r.lost.add(format!("{what} objects come over as empty nodes"), &name);
            }
        }
        for m in o.list("modifiers") {
            let called = m.str(if m.has("modifier.name") { "modifier.name" } else { "name" });
            r.lost.add(format!("modifier '{called}' is not applied"), &name);
        }
        if !o.list("constraints").is_empty() {
            r.lost.add("constraints are not applied", &name);
        }
        if o.ptr("instance_collection").or_else(|| o.ptr("dup_group")).is_some() {
            r.lost.add("collection instances are not expanded", &name);
        }
        if o.ptr("adt").is_some_and(|a| a.ptr("action").is_some()) {
            r.lost.add("animation is not carried over", &name);
        }
        if o.i(if o.has("visibility_flag") { "visibility_flag" } else { "restrictflag" }) & 1 != 0 {
            r.lost.add("hidden objects are included", &name);
        }
        // translation in metres
        node.translation = node.translation.map(|v| v * scale);
        r.model.nodes.push(node);
    }
    if objects.is_empty() {
        r.model.warnings.push("the file has no objects".into());
    }
    let used: std::collections::HashSet<u64> = meshes.keys().map(|k| k.0).collect();
    for m in file.ids("ME").filter(|m| !used.contains(&m.address_of())) {
        r.lost.add("meshes no object shows are left out", &m.id());
    }
    if !r.bumps.is_empty() {
        // Convert Blender distances to tangent normals only after checking
        // the triangle indices and the parent chains of the placed meshes.
        r.model.check()?;
        r.bake_bumps(scale);
    }
    r.pictures.finish(&mut r.model);
    let Reader { mut model, lost, .. } = r;
    model.warnings.extend(lost.into_warnings());
    model.add_root(1.0, true);
    Ok(model)
}
