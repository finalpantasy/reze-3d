//! Shading and texture coordinates that are broken in the file itself: a corner normal that points
//! against its own face, a normal that is zero or not a number, and a triangle whose three corners
//! lie on one line of the texture.
//!
//! Smooth shading may lean far from a face, so only a normal clearly behind it counts, and only on a
//! triangle big enough for its direction to mean something. Two-sided surfaces (cards, leaves,
//! cloth) bend their normals on purpose and are not judged for direction.

use glam::{DVec2, DVec3};
use rayon::prelude::*;
use reze_qa::glb::{GltfMaterial, GltfPrimitive, GltfRoot};

use crate::load::Model;
use crate::report::Finding;

/// A corner normal is against its face when their cosine is under this, 96 degrees apart. In 86 good
/// models the worst was -0.02 (rims shaded straight sideways); the bevel fault this is for gives -0.2.
const AGAINST: f64 = -0.1;
/// Under this at all three corners the triangle itself is the wrong way round, and `mesh` warns about it.
const TURNED: f64 = -0.3;
/// Heights under this many rounding steps of the stored numbers have no direction worth judging.
const STEPS: f64 = 64.0;
/// Twice the area, in square meters, under which a triangle is empty; `mesh` warns about those.
const NO_AREA: f64 = 2e-11;

/// What is wrong, how often, and one place.
#[derive(Clone, Copy, Default)]
struct Fault {
    count: usize,
    at: DVec3,
}
impl Fault {
    fn add(&mut self, count: usize, at: DVec3) {
        if self.count == 0 {
            self.at = at;
        }
        self.count += count;
    }
}
/// Against the face, without direction, without area in the texture.
type Faults = [Fault; 3];

/// Numbers of one attribute, read where they lie: the model was loaded already, so this only looks.
struct Numbers<'a> {
    data: &'a [u8],
    stride: usize,
    count: usize,
    /// 5126 plain, 5120 to 5123 whole numbers of one or two bytes, signed or not.
    kind: u32,
    /// What a whole number is multiplied by.
    unit: f64,
}
impl Numbers<'_> {
    #[inline]
    fn at<const N: usize>(&self, i: u32) -> Option<[f64; N]> {
        let i = i as usize;
        let b = self.data.get(i.checked_mul(self.stride)?..)?.get(..N * size_of(self.kind)).filter(|_| i < self.count)?;
        Some(std::array::from_fn(|k| match self.kind {
            5126 => f64::from(f32::from_le_bytes([b[k * 4], b[k * 4 + 1], b[k * 4 + 2], b[k * 4 + 3]])),
            5120 => f64::from(b[k] as i8) * self.unit,
            5121 => f64::from(b[k]) * self.unit,
            5122 => f64::from(i16::from_le_bytes([b[k * 2], b[k * 2 + 1]])) * self.unit,
            _ => f64::from(u16::from_le_bytes([b[k * 2], b[k * 2 + 1]])) * self.unit,
        }))
    }
    /// How far apart two neighboring stored numbers near these are.
    fn step(&self, sizes: &[f64; 3]) -> f64 {
        if self.kind == 5126 { step(sizes) } else { self.unit }
    }
}
fn size_of(kind: u32) -> usize {
    match kind {
        5126 => 4,
        5120 | 5121 => 1,
        _ => 2,
    }
}

struct File<'a> {
    root: GltfRoot,
    bin: &'a [u8],
}
impl<'a> File<'a> {
    /// None for what does not lie open inside the file: compressed, sparse or kept elsewhere.
    fn slice(&self, accessor: usize, kind: &str, types: &[u32]) -> Option<(&'a [u8], usize, usize, u32)> {
        let a = self.root.accessors.get(accessor)?;
        let v = self.root.buffer_views.get(a.buffer_view?)?;
        if a.accessor_type != kind || !types.contains(&a.component_type) || a.sparse.is_some() || v.buffer != 0 || self.root.buffers.first()?.uri.is_some() {
            return None;
        }
        let data = self.bin.get(v.byte_offset..)?.get(..v.byte_length)?.get(a.byte_offset..)?;
        Some((data, v.byte_stride.unwrap_or(0), a.count, a.component_type))
    }
    fn numbers(&self, p: &GltfPrimitive, name: &str, n: usize) -> Option<Numbers<'a>> {
        // rounded texture places put small triangles on a line by themselves, so only plain ones are judged
        let (kind, types): (_, &[u32]) = if n == 2 { ("VEC2", &[5126]) } else { ("VEC3", &[5120, 5121, 5122, 5123, 5126]) };
        let accessor = *p.attributes.get(name)?;
        let (data, stride, count, kind) = self.slice(accessor, kind, types)?;
        let unit = match kind {
            _ if !self.root.accessors[accessor].normalized => 1.0,
            5120 => 1.0 / 127.0,
            5121 => 1.0 / 255.0,
            5122 => 1.0 / 32767.0,
            _ => 1.0 / 65535.0,
        };
        Some(Numbers { data, stride: if stride == 0 { n * size_of(kind) } else { stride }, count, kind, unit })
    }
    fn look(&self, p: &GltfPrimitive) -> Faults {
        let mut out = Faults::default();
        let Some(pos) = self.numbers(p, "POSITION", 3).filter(|_| p.mode.unwrap_or(4) == 4) else { return out };
        let material = p.material.and_then(|m| self.root.materials.get(m));
        let normals = self.numbers(p, "NORMAL", 3);
        let one_sided = material.is_none_or(|m| m.double_sided != Some(true));
        let bumpy = material.is_some_and(|m| m.normal_texture.is_some());
        let sheets: Vec<Numbers> = texture_sets(material).iter().filter_map(|k| self.numbers(p, &format!("TEXCOORD_{k}"), 2)).collect();
        let index = match p.indices.map(|i| self.slice(i, "SCALAR", &[5121, 5123, 5125])) {
            None => None,
            Some(None) => return out,
            Some(some) => some,
        };
        let corner = |c: usize| -> Option<u32> {
            let Some((data, stride, _, kind)) = index else { return Some(c as u32) };
            let b = |size: usize| data.get(c * stride.max(size)..)?.get(..size);
            Some(match kind {
                5125 => u32::from_le_bytes(b(4)?.try_into().ok()?),
                5123 => u32::from(u16::from_le_bytes(b(2)?.try_into().ok()?)),
                _ => u32::from(b(1)?[0]),
            })
        };
        let corners = index.map_or(pos.count, |i| i.2);
        for t in 0..corners / 3 {
            let (Some(a), Some(b), Some(c)) = (corner(t * 3), corner(t * 3 + 1), corner(t * 3 + 2)) else { continue };
            let t = [a, b, c];
            let (Some(a), Some(b), Some(c)) = (pos.at(a), pos.at(b), pos.at(c)) else { continue };
            let v = [a, b, c].map(DVec3::from_array);
            let cross = (v[1] - v[0]).cross(v[2] - v[0]);
            let n = normals.as_ref().map(|n| t.map(|i| n.at(i).map_or(DVec3::ZERO, DVec3::from_array)));
            let blank = n.map_or([false; 3], |n| n.map(|n| !(n.length_squared() > 1e-12)));
            let behind = one_sided && n.is_some_and(|n| n.iter().any(|n| cross.dot(*n) < 0.0));
            let flat = sheets.iter().any(|s| match t.map(|i| s.at(i).map(DVec2::from_array)) {
                // one place for all three corners picks a color on purpose, but a normal map needs room
                [Some(a), Some(b), Some(c)] => on_a_line([a, b, c]) && (bumpy || a != b || b != c),
                _ => false,
            });
            if !behind && !flat && blank == [false; 3] {
                continue;
            }
            // false for a triangle that is not a number, too
            let twice = cross.length();
            if !(twice > NO_AREA) {
                continue;
            }
            if let Some(k) = blank.iter().position(|b| *b) {
                out[1].add(blank.iter().filter(|b| **b).count(), v[k]);
            }
            if twice <= longest(v[0].distance_squared(v[1]), v[1].distance_squared(v[2]), v[2].distance_squared(v[0])) * pos.step(&v.map(|p| p.abs().max_element())) * STEPS {
                continue;
            }
            if let Some(n) = n.filter(|_| behind) {
                let lean = n.map(|n| cross.dot(n) / (twice * n.length()));
                let against = lean.map(|c| c < AGAINST);
                if let Some(k) = against.iter().position(|b| *b).filter(|_| lean.iter().any(|c| !(*c < TURNED))) {
                    out[0].add(against.iter().filter(|b| **b).count(), v[k]);
                }
            }
            if flat {
                out[2].add(1, v[0]);
            }
        }
        out
    }
}

fn longest(a: f64, b: f64, c: f64) -> f64 {
    a.max(b).max(c).sqrt()
}
/// How far apart two neighboring stored numbers of this size are.
fn step(sizes: &[f64; 3]) -> f64 {
    sizes.iter().fold(0.0, |m: f64, x| m.max(*x)) * f64::from(f32::EPSILON)
}

/// Three texture places without room between them, as far as the stored numbers can tell.
fn on_a_line(w: [DVec2; 3]) -> bool {
    let long = longest(w[0].distance_squared(w[1]), w[1].distance_squared(w[2]), w[2].distance_squared(w[0]));
    (w[1] - w[0]).perp_dot(w[2] - w[0]).abs() <= long * step(&w.map(|p| p.abs().max_element()))
}

/// The sets of texture coordinates the pictures of a material are read with.
fn texture_sets(m: Option<&GltfMaterial>) -> Vec<usize> {
    let Some(m) = m else { return Vec::new() };
    let pbr = m.pbr_metallic_roughness.as_ref();
    let plain = [pbr.and_then(|p| p.base_color_texture.as_ref()), pbr.and_then(|p| p.metallic_roughness_texture.as_ref()), m.emissive_texture.as_ref()];
    let mut out: Vec<usize> = plain.into_iter().flatten().map(|t| t.tex_coord).collect();
    out.extend(m.normal_texture.as_ref().map(|t| t.tex_coord));
    out.extend(m.occlusion_texture.as_ref().map(|t| t.tex_coord));
    out.sort_unstable();
    out.dedup();
    out
}

/// One line for each kind of fault, with the count and the worst parts. A mesh shown many times counts once.
pub fn check(root: GltfRoot, bin: &[u8], model: &Model) -> Vec<Finding> {
    const NAMED: usize = 4;
    let file = File { root, bin };
    let mut first = std::collections::HashSet::new();
    let shown: Vec<_> = model.shown.iter().filter(|s| first.insert(s.mesh)).collect();
    let jobs: Vec<_> = shown.iter().flat_map(|s| file.root.meshes[s.mesh].primitives.iter().map(move |p| (*s, p))).collect();
    let seen: Vec<_> = jobs.par_iter().map(|(s, p)| (*s, file.look(p))).filter(|s| s.1.iter().any(|f| f.count > 0)).collect();
    let kinds = [
        ("corners", "are shaded from behind: their normals point against their own face", "leave out the last bevel there or make it smaller; in an imported model recalculate the normals"),
        ("corners", "have a normal that is zero or not a number and shade black", "recalculate the normals in the program the model came from"),
        ("triangles", "have no area in the texture, so it smears into lines there", "unwrap the part again, or give those faces a plain paint"),
    ];
    let mut out = Vec::new();
    for (k, (things, wrong, fix)) in kinds.into_iter().enumerate() {
        let mut parts: Vec<(String, Fault)> = Vec::new();
        for (s, f) in seen.iter().map(|s| (s.0, s.1[k])).filter(|s| s.1.count > 0) {
            let (name, at) = (model.part_names[s.part as usize].clone(), s.world.transform_point3(f.at));
            match parts.iter_mut().find(|p| p.0 == name) {
                Some(p) => p.1.count += f.count,
                None => parts.push((name, Fault { at, ..f })),
            }
        }
        parts.sort_by_key(|p| std::cmp::Reverse(p.1.count));
        let Some((worst, first)) = parts.first() else { continue };
        let what = if parts.len() == 1 {
            format!("{} {things} of {worst} {wrong}", first.count)
        } else {
            let total: usize = parts.iter().map(|p| p.1.count).sum();
            let named: Vec<String> = parts.iter().take(NAMED).map(|p| format!("{} {}", p.0, p.1.count)).collect();
            let rest = if parts.len() > NAMED { ", ..." } else { "" };
            format!("{total} {things} in {} parts {wrong}; most in {}{rest}", parts.len(), named.join(", "))
        };
        out.push(Finding { kind: "shading", warning: true, what, fix: fix.into(), a: worst.clone(), at: first.at, ..Finding::default() });
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::{check, Finding, Options};

    /// One mesh on a node moved 1 m along x: `corners` are place, normal and texture place.
    fn glb(corners: &[([f32; 3], [f32; 3], [f32; 2])], material: serde_json::Value) -> Vec<u8> {
        glb_with(corners, material, |_, _| ())
    }
    /// The same, with a last change to the header and the numbers.
    fn glb_with(corners: &[([f32; 3], [f32; 3], [f32; 2])], material: serde_json::Value, change: impl Fn(&mut serde_json::Value, &mut Vec<u8>)) -> Vec<u8> {
        let mut bin: Vec<u8> = Vec::new();
        let mut put = |v: &[f32]| bin.extend(v.iter().flat_map(|x| x.to_le_bytes()));
        corners.iter().for_each(|c| put(&c.0));
        corners.iter().for_each(|c| put(&c.1));
        corners.iter().for_each(|c| put(&c.2));
        let n = corners.len();
        let acc = |view: usize, kind: &str| {
            let wide = vec![9.0; if view == 2 { 2 } else { 3 }];
            let low: Vec<f64> = wide.iter().map(|x| -x).collect();
            serde_json::json!({"bufferView": view, "componentType": 5126, "count": n, "type": kind, "min": low, "max": wide})
        };
        let mut root = serde_json::json!({
            "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0]}],
            "nodes": [{"name": "lid", "translation": [1.0, 0.0, 0.0], "children": [1]}, {"name": "lid__geom", "mesh": 0}],
            "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2}, "material": 0}]}],
            "materials": [material], "textures": [{"source": 0}], "images": [{"uri": "data:image/png;base64,"}],
            "accessors": [acc(0, "VEC3"), acc(1, "VEC3"), acc(2, "VEC2")],
            "bufferViews": [
                {"buffer": 0, "byteOffset": 0, "byteLength": n * 12},
                {"buffer": 0, "byteOffset": n * 12, "byteLength": n * 12},
                {"buffer": 0, "byteOffset": n * 24, "byteLength": n * 8}],
            "buffers": [{"byteLength": n * 32}],
        });
        change(&mut root, &mut bin);
        root["buffers"][0]["byteLength"] = bin.len().into();
        let mut json = serde_json::to_vec(&root).unwrap();
        json.resize(json.len().next_multiple_of(4), b' ');
        let mut out = b"glTF\x02\0\0\0".to_vec();
        out.extend(((28 + json.len() + bin.len()) as u32).to_le_bytes());
        out.extend((json.len() as u32).to_le_bytes());
        out.extend(b"JSON");
        out.extend(json);
        out.extend((bin.len() as u32).to_le_bytes());
        out.extend(b"BIN\0");
        out.extend(bin);
        out
    }
    fn shading(glb: &[u8]) -> Vec<Finding> {
        check(glb, &Options::default()).unwrap().findings.into_iter().filter(|f| f.kind == "shading").collect()
    }
    const UP: [f32; 3] = [0.0, 0.0, 1.0];
    fn textured() -> serde_json::Value {
        serde_json::json!({"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}})
    }
    /// A 100 mm triangle that faces +z.
    fn tri(normals: [[f32; 3]; 3], sheet: [[f32; 2]; 3]) -> Vec<([f32; 3], [f32; 3], [f32; 2])> {
        let at = [[0.0, 0.0, 0.0], [0.1, 0.0, 0.0], [0.0, 0.1, 0.0]];
        (0..3).map(|k| (at[k], normals[k], sheet[k])).collect()
    }
    const FLAT: [[f32; 2]; 3] = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
    const LINE: [[f32; 2]; 3] = [[0.0, 0.0], [0.25, 0.0], [0.125, 0.0]];

    #[test]
    fn shade_the_same_corners_as_the_geometry_loader() {
        let findings = |bytes: &[u8]| shading(bytes).iter().map(Finding::json).collect::<Vec<_>>();
        let behind = [0.978, 0.0, -0.206];
        for normals in [[UP; 3], [UP, UP, behind]] {
            let bytes = glb(&tri(normals, FLAT), textured());
            let expected = findings(&bytes);
            assert_eq!(expected.len(), usize::from(normals[2] == behind));
            let n = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
            // GLB places private chunks after BIN. The shared reader also
            // accepts them before BIN with a review finding. In either case
            // shading should read the same declared geometry as contact checks.
            for at in [bytes.len(), 20 + n] {
                let mut annotated = bytes.clone();
                annotated.splice(at..at, *b"\x0c\0\0\0NOTEartist: Reze");
                let size = annotated.len() as u32;
                annotated[8..12].copy_from_slice(&size.to_le_bytes());
                assert_eq!(findings(&annotated), expected, "metadata at byte {at}");
            }
        }
    }

    #[test]
    fn a_normal_against_its_face_is_named() {
        // cosine -0.206, as in the torus that is beveled twice
        let behind = [0.978, 0.0, -0.206];
        let f = shading(&glb(&tri([UP, UP, behind], FLAT), textured()));
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(f[0].warning && f[0].a == "lid" && f[0].what.starts_with("1 corners of lid"), "{f:?}");
        assert!(f[0].at.distance(glam::DVec3::new(1.0, 0.1, 0.0)) < 1e-6, "{f:?}");
        assert!(shading(&glb(&tri([behind; 3], FLAT), textured()))[0].what.starts_with("3 corners"));
    }

    #[test]
    fn the_torus_that_is_beveled_twice_is_named() {
        // one small face of `torus(0.9m, 0.3m, 6, 8) |> bevel(0.2m, 4) |> bevel(0.3m, 2)`, turned by the second bevel
        let at = [[0.7319, 0.2293, 0.0157], [0.7230, 0.2157, 0.0143], [0.6967, 0.2014, 0.0079]];
        let normals = [[-0.488, 0.792, -0.368], [-0.541, 0.841, -0.025], [-0.531, 0.756, -0.382]];
        let f = shading(&glb(&[0, 1, 2].map(|k| (at[k], normals[k], FLAT[k])), serde_json::json!({})));
        assert!(f.len() == 1 && f[0].what.starts_with("1 corners of lid are shaded from behind"), "{f:?}");
    }

    #[test]
    fn good_shading_stays_quiet() {
        // smooth shading that leans as far as it can, a two-sided card, and a sliver
        let lean = [1.0, 0.0, 0.0];
        assert!(shading(&glb(&tri([UP, lean, lean], FLAT), textured())).is_empty());
        let mut card = textured();
        card["doubleSided"] = true.into();
        assert!(shading(&glb(&tri([UP, [0.0, 0.8, -0.6], UP], FLAT), card)).is_empty());
        let mut sliver = tri([UP, UP, [0.0, 0.0, -1.0]], FLAT);
        sliver[2].0 = [0.05, 2e-7, 0.0];
        assert!(shading(&glb(&sliver, textured())).is_empty());
        // the triangle is the wrong way round: that is what `mesh` says
        assert!(shading(&glb(&tri([[0.0, 0.0, -1.0]; 3], FLAT), textured())).is_empty());
    }

    #[test]
    fn a_normal_without_direction_is_named() {
        for bad in [0.0, f32::NAN] {
            let f = shading(&glb(&tri([UP, [bad; 3], UP], FLAT), textured()));
            assert!(f.len() == 1 && f[0].what.starts_with("1 corners of lid have a normal that is zero"), "{f:?}");
        }
    }

    #[test]
    fn no_area_in_the_texture_is_named_only_where_one_is_used() {
        let f = shading(&glb(&tri([UP; 3], LINE), textured()));
        assert!(f.len() == 1 && f[0].what.starts_with("1 triangles of lid have no area in the texture"), "{f:?}");
        assert!(shading(&glb(&tri([UP; 3], LINE), serde_json::json!({}))).is_empty());
        // one place for all three corners picks a color on purpose; a normal map still needs room
        let dot = [[0.3, 0.3]; 3];
        assert!(shading(&glb(&tri([UP; 3], dot), textured())).is_empty());
        let mut bumpy = textured();
        bumpy["normalTexture"] = serde_json::json!({"index": 0});
        assert_eq!(shading(&glb(&tri([UP; 3], dot), bumpy)).len(), 1);
    }

    const BEHIND: [f32; 3] = [0.978, 0.0, -0.206];

    #[test]
    fn reuse_keeps_material_changes_that_affect_shading() {
        use serde_json::json;
        for (corners, quiet, loud) in [
            (tri([UP, UP, BEHIND], FLAT), json!({"doubleSided": true}), json!({})),
            (tri([UP; 3], LINE), json!({}), textured()),
            (tri([UP; 3], LINE), json!({"pbrMetallicRoughness": {"baseColorTexture": {"index": 0, "texCoord": 1}}}), textured()),
            (tri([UP; 3], [[0.3, 0.3]; 3]), textured(), json!({"normalTexture": {"index": 0}})),
        ] {
            let (a, b) = (glb(&corners, quiet), glb(&corners, loud));
            let (ka, kb) = (crate::check_inputs(&a).unwrap(), crate::check_inputs(&b).unwrap());
            assert_eq!(ka.1, kb.1);
            assert_ne!(ka.0, kb.0);
            assert!(shading(&a).is_empty());
            assert_eq!(shading(&b).len(), 1);
        }
    }

    #[test]
    fn reuse_accepts_paint_changes_but_not_malformed_factors() {
        let paint = |name, color| glb(&tri([UP; 3], FLAT), serde_json::json!({
            "name": name, "pbrMetallicRoughness": {"baseColorFactor": color}
        }));
        let a = paint("red", vec![1, 0, 0, 1]);
        let b = paint("blue", vec![0, 0, 1, 1]);
        assert_eq!(crate::check_inputs(&a).unwrap(), crate::check_inputs(&b).unwrap());
        assert!(crate::check_inputs(&paint("broken", vec![1])).is_none());
        assert!(crate::check_inputs(&a[..a.len() - 1]).is_none());
    }

    #[test]
    fn a_mesh_that_is_not_shown_is_not_judged() {
        let bad = tri([UP, UP, BEHIND], FLAT);
        assert_eq!(shading(&glb(&bad, textured())).len(), 1);
        // the bad mesh only stands in another scene
        let other = glb_with(&bad, textured(), |root, _| {
            root["scenes"] = serde_json::json!([{"nodes": [2]}, {"nodes": [0]}]);
            root["nodes"].as_array_mut().unwrap().push(serde_json::json!({"name": "good", "mesh": 1}));
            root["meshes"].as_array_mut().unwrap().push(serde_json::json!({"primitives": [{"attributes": {"POSITION": 0}}]}));
        });
        assert!(shading(&other).is_empty());
    }

    #[test]
    fn the_place_is_on_the_first_copy() {
        // three copies, moved by what the normals hold: the first by 1 m along z
        let f = shading(&glb_with(&tri([UP, UP, BEHIND], FLAT), textured(), |root, _| {
            root["nodes"][1]["extensions"] = serde_json::json!({"EXT_mesh_gpu_instancing": {"attributes": {"TRANSLATION": 1}}});
            root["extensionsUsed"] = serde_json::json!(["EXT_mesh_gpu_instancing"]);
        }));
        assert!(f.len() == 1 && f[0].what.starts_with("1 corners of lid"), "{f:?}");
        assert!(f[0].at.distance(glam::DVec3::new(1.0, 0.1, 1.0)) < 1e-6, "{f:?}");
    }

    #[test]
    fn rounded_normals_are_judged_too() {
        for (last, faults) in [([124i8, 0, -26], 1), ([0, 0, 0], 1), ([0, 0, 127], 0)] {
            let f = shading(&glb_with(&tri([UP; 3], FLAT), textured(), |root, bin| {
                let from = bin.len();
                for n in [[0, 0, 127], [0, 0, 127], last] {
                    bin.extend(n.iter().map(|x| *x as u8));
                    bin.push(0);
                }
                root["bufferViews"].as_array_mut().unwrap().push(serde_json::json!({"buffer": 0, "byteOffset": from, "byteLength": 12, "byteStride": 4}));
                root["accessors"][1] = serde_json::json!({"bufferView": 3, "componentType": 5120, "normalized": true, "count": 3, "type": "VEC3"});
                root["extensionsUsed"] = serde_json::json!(["KHR_mesh_quantization"]);
                root["extensionsRequired"] = serde_json::json!(["KHR_mesh_quantization"]);
            }));
            assert_eq!(f.len(), faults, "{last:?} {f:?}");
        }
    }
}
