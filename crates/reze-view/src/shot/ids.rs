//! Pixel-center, opaque geometry IDs. No filtering, lighting, or color conversion.
use super::{Bounds, Camera, Model, Res};
use crate::model::{Placed, Pose, Shape};
use glam::{Mat4, Vec2, Vec3, Vec4};
use serde_json::{json, Value};

// Match gpu::Camera::matrix, including its reversed depth and drawing roll.
// Use the full scene for depth limits even when the camera fits a selected part.
fn matrix(cam: &Camera, scene: Bounds, aspect: f32) -> Mat4 {
    let eye = cam.eye();
    let view =
        Mat4::from_rotation_z(cam.roll.to_radians()) * Mat4::look_at_rh(eye, cam.center, Vec3::Y);
    let reach = scene
        .corners()
        .iter()
        .map(|p| (eye - *p).dot(cam.back()))
        .fold(cam.distance, f32::max);
    let extent = scene.size().length();
    let proj = if let Some(h) = cam.ortho {
        let r = (reach + extent) * 2.;
        Mat4::orthographic_rh(
            -h * 0.5 * aspect,
            h * 0.5 * aspect,
            -h * 0.5,
            h * 0.5,
            r,
            -r,
        )
    } else {
        let near = (cam.distance * 0.02).min(extent * 0.01).max(1e-5);
        let fov = 2. * (cam.pixel(1) / (2. * cam.distance)).atan();
        Mat4::perspective_rh(fov, aspect, (reach * 1.5).max(near * 10.), near)
    };
    proj * view
}

// Same 21-bit positions and normalized joint weights as shader.wgsl::vs.
// Morph changes have already been packed by Model::pose.
fn world(words: &[u32], shape: &Shape, p: &Placed, pose: &Pose, index: usize) -> Vec3 {
    let at = shape.base as usize + index * shape.stride as usize;
    let bits = words[at] as u64 | ((words[at + 1] as u64) << 32);
    let component = |shift: u32| ((bits >> shift) & 0x1fffff) as f32;
    let point = (Vec3::from(shape.origin)
        + Vec3::from(shape.step) * Vec3::new(component(0), component(21), component(42)))
    .extend(1.);
    let apply = |rows: [[f32; 4]; 3]| Vec3::from(rows.map(|r| Vec4::from(r).dot(point)));
    if p.joints == u32::MAX || shape.flags & 16 == 0 {
        return apply(p.rows);
    }
    let j = at + shape.stride as usize - 3;
    let weights = words[j + 2].to_le_bytes().map(f32::from);
    let sum = weights.iter().sum::<f32>().max(1.);
    let mut result = Vec3::ZERO;
    for (k, weight) in weights.into_iter().enumerate() {
        if weight > 0. {
            let joint = (words[j + k / 2] >> (16 * (k % 2))) & 0xffff;
            result += apply(pose.joints[p.joints as usize + joint as usize]) * (weight / sum);
        }
    }
    result
}

struct Raster {
    width: usize,
    height: usize,
    depth: Vec<f32>,
    pixels: Vec<u8>,
}

impl Raster {
    fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            depth: vec![f32::NEG_INFINITY; width * height],
            pixels: vec![0; width * height * 4],
        }
    }

    fn draw(&mut self, tri: [Vec4; 3], id: u32, both: bool, mirrored: bool) {
        // Homogeneous clipping avoids projecting points through the eye.
        // Each half-space adds at most one vertex to a convex polygon.
        let mut vertices = [Vec4::ZERO; 9];
        vertices[..3].copy_from_slice(&tri);
        let mut n = 3;
        for plane in [
            Vec4::Z,
            Vec4::W - Vec4::Z,
            Vec4::W + Vec4::X,
            Vec4::W - Vec4::X,
            Vec4::W + Vec4::Y,
            Vec4::W - Vec4::Y,
        ] {
            if vertices[..n].iter().all(|v| plane.dot(*v) >= 0.) {
                continue;
            }
            let input = vertices;
            let mut prev = input[n - 1];
            let mut a = plane.dot(prev);
            let count = n;
            n = 0;
            for &next in &input[..count] {
                let b = plane.dot(next);
                if (a < 0. && b > 0.) || (a > 0. && b < 0.) {
                    vertices[n] = prev.lerp(next, a / (a - b));
                    n += 1;
                }
                if b >= 0. {
                    vertices[n] = next;
                    n += 1;
                }
                prev = next;
                a = b;
            }
            if n < 3 {
                return;
            }
        }
        let screen = |p: Vec4| {
            let ndc = p.truncate() / p.w;
            Vec3::new(
                (1. + ndc.x) * 0.5 * self.width as f32,
                (1. - ndc.y) * 0.5 * self.height as f32,
                ndc.z,
            )
        };
        let mut v = [Vec3::ZERO; 9];
        for i in 0..n {
            v[i] = screen(vertices[i]);
        }
        for i in 2..n {
            self.fill([v[0], v[i - 1], v[i]], id, both, mirrored);
        }
    }

    fn fill(&mut self, tri: [Vec3; 3], id: u32, both: bool, mirrored: bool) {
        let [a, b, c] = tri.map(Vec3::truncate);
        let area = (b - a).perp_dot(c - a);
        // Y points down on the screen.
        if area == 0. || !area.is_finite() || (!both && (area > 0.) != mirrored) {
            return;
        }
        let lo = a.min(b).min(c).floor();
        let hi = a.max(b).max(c).ceil();
        let z = Vec3::from(tri.map(|v| v.z));
        for y in lo.y as usize..(hi.y as usize).min(self.height) {
            for x in lo.x as usize..(hi.x as usize).min(self.width) {
                let q = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
                let weights = Vec3::new(
                    (b - q).perp_dot(c - q),
                    (c - q).perp_dot(a - q),
                    (a - q).perp_dot(b - q),
                ) / area;
                if weights.min_element() < 0. {
                    continue;
                }
                let depth = weights.dot(z);
                let i = y * self.width + x;
                if depth > self.depth[i] {
                    self.depth[i] = depth;
                    self.pixels[4 * i..4 * i + 4].copy_from_slice(&id.to_le_bytes());
                }
            }
        }
    }
}

// Odd multiplication permutes the 24-bit IDs, reserving black for empty pixels.
fn color(id: u32) -> [u8; 3] {
    let [r, g, b, _] = id.wrapping_mul(0x9e3779).to_le_bytes();
    [r, g, b]
}

pub(super) fn render(
    model: &Model,
    pose: &Pose,
    bounds: Bounds,
    camera: &Camera,
    (w, h): (u32, u32),
) -> Res<(Vec<u8>, Value)> {
    let vp = matrix(camera, bounds, w as f32 / h as f32);
    if !vp.is_finite() {
        return Err("invalid ID camera or scene bounds".into());
    }
    let mut raster = Raster::new(w as usize, h as usize);
    let mut visible = Vec::new();
    for p in &pose.placed {
        if p.node >= 0xffffff {
            return Err("part ID exceeds the 24-bit RGB range".into());
        }
        let id = p.node + 1;
        if visible.len() < id as usize {
            visible.resize(id as usize, false);
        }
        let prim = &model.prims[p.prim as usize];
        let both = model.looks[prim.shape.material as usize].both_sides;
        for run in &prim.runs {
            for start in (run.first..run.first + run.count).step_by(3) {
                let tri = [0, 1, 2].map(|k| {
                    let i = (start + k) as usize;
                    let index = if run.wide {
                        model.long[i]
                    } else {
                        u32::from(model.short[i])
                    };
                    let index = index as usize + run.base_vertex as usize;
                    vp * world(&model.words, &prim.shape, p, pose, index).extend(1.)
                });
                if !tri.iter().all(|v| v.is_finite()) {
                    return Err(format!("non-finite vertex on node {}", p.node));
                }
                raster.draw(tri, id, both, p.mirrored != 0);
            }
        }
    }
    for pixel in raster.pixels.chunks_exact_mut(4) {
        let id = u32::from_le_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]);
        if id > 0 {
            visible[id as usize - 1] = true;
        }
        pixel[..3].copy_from_slice(&color(id));
        pixel[3] = 255;
    }
    let mut legend = Vec::new();
    for (node, seen) in visible.into_iter().enumerate() {
        if !seen {
            continue;
        }
        let name = model.node_name(node);
        let name = if name.is_empty() {
            format!("node {node}")
        } else {
            name.to_owned()
        };
        legend.push(json!({"node": node, "name": name, "path": model.trail(node), "rgb": color(node as u32 + 1)}));
    }
    Ok((raster.pixels, Value::Array(legend)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Limits;
    use std::path::Path;

    #[test]
    fn visible_nodes_have_exact_colors_and_paths() {
        // Two overlapping copies of the same triangle and a mirrored neighbor.
        let gltf = json!({
            "asset":{"version":"2.0"},
            "buffers":[{"byteLength":36,"uri":"data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAA"}],
            "bufferViews":[{"buffer":0,"byteLength":36}],
            "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}],
            "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
            "nodes":[{"name":"group","children":[1,2,3]},
                     {"name":"bolt","mesh":0,"translation":[0,0,1]},
                     {"name":"hidden","mesh":0},
                     {"name":"bolt","mesh":0,"translation":[2,0,0],"scale":[-1,1,1]}],
            "scenes":[{"nodes":[0]}],"scene":0
        });
        let limits = Limits {
            texture_pixels: 1024,
            texture_bytes: 1 << 20,
            model_bytes: 1 << 20,
        };
        let mut model = Model::load(gltf.to_string().into_bytes(), Path::new(""), limits).unwrap();
        let (pose, _) = model.pose(None);
        let bounds = pose.bounds();
        let cam = Camera::fit(bounds, 0., 0., 2., Some(1.5));
        let (pixels, legend) = render(&model, &pose, bounds, &cam, (64, 32)).unwrap();
        assert_eq!(
            legend,
            json!([
                {"node":1,"name":"bolt","path":"group / bolt","rgb":color(2)},
                {"node":3,"name":"bolt","path":"group / bolt","rgb":color(4)}
            ])
        );
        let palette = [[0, 0, 0], color(2), color(4)];
        assert_ne!(color(2), color(4));
        for pixel in pixels.chunks_exact(4) {
            assert_eq!(pixel[3], 255);
            assert!(palette.iter().any(|c| c[..] == pixel[..3]));
        }
        assert_eq!(&pixels[0..4], &[0, 0, 0, 255]);
        for (x, id) in [(15, 2), (48, 4)] {
            let i = (20 * 64 + x) * 4;
            assert_eq!(&pixels[i..i + 3], &color(id));
        }
    }

    #[test]
    fn near_plane_clips_and_back_faces_are_culled() {
        let tri = [
            Vec4::new(-1., -1., 0.5, 1.),
            Vec4::new(1., -1., 0.5, 1.),
            Vec4::new(0., 1., 1.5, 1.),
        ];
        let mut raster = Raster::new(16, 16);
        raster.draw(tri, 1, false, true);
        assert!(raster.pixels.iter().all(|&b| b == 0));
        raster.draw(tri, 2, false, false);
        assert_eq!(raster.pixels[(3 * 16 + 8) * 4], 0);
        assert_eq!(raster.pixels[(12 * 16 + 8) * 4], 2);
        raster.draw(tri.map(|v| Vec4::new(v.x, v.y, 0.1, 1.)), 3, true, false);
        assert_eq!(raster.pixels[(3 * 16 + 8) * 4], 3);
        assert_eq!(raster.pixels[(12 * 16 + 8) * 4], 2);
    }

    #[test]
    fn skin_weights_transform_packed_positions() {
        use crate::model::rows;
        let shape = Shape {
            flags: 16,
            stride: 6,
            step: [1.; 3],
            ..Default::default()
        };
        let p = Placed {
            rows: rows(&Mat4::IDENTITY),
            prim: 0,
            joints: 0,
            node: 0,
            mirrored: 0,
        };
        let pose = Pose {
            joints: vec![
                rows(&Mat4::IDENTITY),
                rows(&Mat4::from_translation(Vec3::Y * 3.)),
            ],
            ..Default::default()
        };
        let words = [1, 0, 0, 1 << 16, 0, 0xAA55];
        assert_eq!(world(&words, &shape, &p, &pose, 0), Vec3::new(1., 2., 0.));
    }
}
