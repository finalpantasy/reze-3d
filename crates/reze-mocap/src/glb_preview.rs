//! Lightweight pure-JSON+BIN GLB exporter for side-by-side skeletal comparison renders via `rtshot`.

use crate::clip::SourceRig;
use crate::retarget::FkPose;
use crate::{invalid, MocapError};
use glam::{DQuat, DVec3};
use serde_json::{json, Value};
use std::path::Path;

#[derive(Debug, Clone, Copy)]
pub struct PreviewStyle {
    pub limb_color: [f32; 4],
    pub joint_color: [f32; 4],
    pub foot_color: [f32; 4],
    pub radius_m: f32,
}

impl PreviewStyle {
    pub const BASELINE: Self = Self {
        limb_color: [0.85, 0.25, 0.18, 1.0],
        joint_color: [0.95, 0.55, 0.20, 1.0],
        foot_color: [0.95, 0.15, 0.10, 1.0],
        radius_m: 0.032,
    };

    pub const RETARGETED: Self = Self {
        limb_color: [0.12, 0.62, 0.58, 1.0],
        joint_color: [0.22, 0.85, 0.72, 1.0],
        foot_color: [0.10, 0.90, 0.40, 1.0],
        radius_m: 0.032,
    };
}

pub struct PreviewRig<'a> {
    pub rig: &'a SourceRig,
    pub pose: &'a FkPose,
    pub offset: DVec3,
    pub style: PreviewStyle,
    /// Optional world-space sole height offset for drawing crisp flat foot pads.
    pub sole_drop_m: f64,
}

/// Writes a single GLB showing one or more posed skeletons on a checkered reference floor.
pub fn write_comparison_glb(
    rigs: &[PreviewRig<'_>],
    floor_y: f64,
    out_path: impl AsRef<Path>,
) -> Result<(), MocapError> {
    let mut builder = MeshBuilder::new();
    // 0: floor light, 1: floor dark, 2+: per-rig limb/joint/foot
    let mut materials = vec![
        pbr_mat("floor_a", [0.76, 0.77, 0.79, 1.0], 0.88),
        pbr_mat("floor_b", [0.58, 0.60, 0.63, 1.0], 0.88),
    ];

    // Checkered reference floor.
    let tile = 0.5_f64;
    let half_n = 8i32;
    for ix in -half_n..half_n {
        for iz in -half_n..half_n {
            let mat = if (ix + iz).rem_euclid(2) == 0 { 0 } else { 1 };
            let x0 = ix as f64 * tile;
            let z0 = iz as f64 * tile;
            builder.add_box(
                DVec3::new(x0 + 0.5 * tile, floor_y - 0.015, z0 + 0.5 * tile),
                DQuat::IDENTITY,
                DVec3::new(tile * 0.995, 0.03, tile * 0.995),
                mat,
            );
        }
    }

    for (ri, pr) in rigs.iter().enumerate() {
        let m_limb = materials.len();
        materials.push(pbr_mat(&format!("limb_{ri}"), pr.style.limb_color, 0.38));
        let m_joint = materials.len();
        materials.push(pbr_mat(&format!("joint_{ri}"), pr.style.joint_color, 0.32));
        let m_foot = materials.len();
        materials.push(pbr_mat(&format!("foot_{ri}"), pr.style.foot_color, 0.40));

        let r = pr.style.radius_m as f64;
        for (i, bone) in pr.rig.bones.iter().enumerate() {
            let p = pr.pose.positions[i] + pr.offset;
            let is_foot = bone.name.to_ascii_lowercase().contains("foot")
                || bone.name.to_ascii_lowercase().contains("ankle");
            if is_foot {
                let foot_center = p + DVec3::new(0.0, -pr.sole_drop_m * 0.5, 0.05);
                builder.add_box(
                    foot_center,
                    pr.pose.rotations[i],
                    DVec3::new(r * 2.4, pr.sole_drop_m.max(0.035), 0.19),
                    m_foot,
                );
            } else {
                builder.add_octa_ball(p, r * 1.45, m_joint);
            }
            if let Some(pi) = bone.parent_index {
                let pa = pr.pose.positions[pi] + pr.offset;
                builder.add_segment_box(pa, p, r, m_limb);
            }
        }
    }

    write_glb_file(&builder, &materials, out_path)
}

/// Writes a multi-frame strip GLB laying out `frames` along the X axis so motion & foot planting
/// are visible in a single still picture (baseline row at `z = -z_gap`, retarget row at `z = +z_gap`).
#[allow(clippy::too_many_arguments)]
pub fn write_pose_strip_glb(
    rig: &SourceRig,
    baseline_poses: &[FkPose],
    retargeted_poses: &[FkPose],
    frame_indices: &[usize],
    floor_y: f64,
    sole_drop_m: f64,
    spacing_x: f64,
    out_path: impl AsRef<Path>,
) -> Result<(), MocapError> {
    let mut builder = MeshBuilder::new();
    let mut materials = vec![
        pbr_mat("floor_a", [0.80, 0.81, 0.83, 1.0], 0.90),
        pbr_mat("floor_b", [0.60, 0.63, 0.67, 1.0], 0.90),
        pbr_mat("base_limb", PreviewStyle::BASELINE.limb_color, 0.36),
        pbr_mat("base_joint", PreviewStyle::BASELINE.joint_color, 0.30),
        pbr_mat("base_foot", PreviewStyle::BASELINE.foot_color, 0.35),
        pbr_mat("ret_limb", PreviewStyle::RETARGETED.limb_color, 0.36),
        pbr_mat("ret_joint", PreviewStyle::RETARGETED.joint_color, 0.30),
        pbr_mat("ret_foot", PreviewStyle::RETARGETED.foot_color, 0.35),
        pbr_mat("anchor_marker", [0.98, 0.82, 0.12, 1.0], 0.28),
    ];
    let _ = &mut materials;

    let count = frame_indices.len();
    let span_x = (count.saturating_sub(1) as f64) * spacing_x;
    let half_w = span_x * 0.5 + 1.0;
    let tile = 0.5_f64;
    let nx = (half_w / tile).ceil() as i32;
    for ix in -nx..nx {
        for iz in -5..5 {
            let mat = if (ix + iz).rem_euclid(2) == 0 { 0 } else { 1 };
            builder.add_box(
                DVec3::new((ix as f64 + 0.5) * tile, floor_y - 0.015, (iz as f64 + 0.5) * tile),
                DQuat::IDENTITY,
                DVec3::new(tile * 0.995, 0.03, tile * 0.995),
                mat,
            );
        }
    }

    // Draw reference line on floor (anchor line) under both rows.
    builder.add_box(
        DVec3::new(0.0, floor_y + 0.004, -0.75),
        DQuat::IDENTITY,
        DVec3::new(half_w * 1.9, 0.008, 0.02),
        8,
    );
    builder.add_box(
        DVec3::new(0.0, floor_y + 0.004, 0.75),
        DQuat::IDENTITY,
        DVec3::new(half_w * 1.9, 0.008, 0.02),
        8,
    );

    let radius = 0.028_f64;
    for (k, &fi) in frame_indices.iter().enumerate() {
        let x = -0.5 * span_x + (k as f64) * spacing_x;
        for (poses, z_off, m_limb, m_joint, m_foot) in [
            (baseline_poses, -0.75, 2, 3, 4),
            (retargeted_poses, 0.75, 5, 6, 7),
        ] {
            let Some(pose) = poses.get(fi) else { continue };
            let off = DVec3::new(x, 0.0, z_off);
            for (i, bone) in rig.bones.iter().enumerate() {
                let p = pose.positions[i] + off;
                let low = bone.name.to_ascii_lowercase();
                if low.contains("foot") || low.contains("ankle") {
                    builder.add_box(
                        p + DVec3::new(0.0, -sole_drop_m * 0.5, 0.05),
                        pose.rotations[i],
                        DVec3::new(radius * 2.5, sole_drop_m.max(0.032), 0.18),
                        m_foot,
                    );
                } else {
                    builder.add_octa_ball(p, radius * 1.4, m_joint);
                }
                if let Some(pi) = bone.parent_index {
                    builder.add_segment_box(pose.positions[pi] + off, p, radius, m_limb);
                }
            }
        }
    }

    write_glb_file(&builder, &materials, out_path)
}

fn pbr_mat(name: &str, color: [f32; 4], roughness: f32) -> Value {
    json!({
        "name": name,
        "pbrMetallicRoughness": {
            "baseColorFactor": color,
            "metallicFactor": 0.05,
            "roughnessFactor": roughness
        },
        "doubleSided": true
    })
}

struct PrimBuf {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    indices: Vec<u32>,
}

struct MeshBuilder {
    prims: Vec<(usize, PrimBuf)>,
}

impl MeshBuilder {
    fn new() -> Self {
        Self { prims: Vec::new() }
    }

    fn buf_for(&mut self, mat: usize) -> &mut PrimBuf {
        if let Some(pos) = self.prims.iter().position(|(m, _)| *m == mat) {
            return &mut self.prims[pos].1;
        }
        self.prims.push((
            mat,
            PrimBuf {
                positions: Vec::new(),
                normals: Vec::new(),
                indices: Vec::new(),
            },
        ));
        &mut self.prims.last_mut().unwrap().1
    }

    fn add_quad(&mut self, mat: usize, p0: DVec3, p1: DVec3, p2: DVec3, p3: DVec3, n: DVec3) {
        let b = self.buf_for(mat);
        let base = b.positions.len() as u32;
        let nf = [n.x as f32, n.y as f32, n.z as f32];
        for p in [p0, p1, p2, p3] {
            b.positions.push([p.x as f32, p.y as f32, p.z as f32]);
            b.normals.push(nf);
        }
        b.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    fn add_box(&mut self, center: DVec3, rot: DQuat, size: DVec3, mat: usize) {
        let h = size * 0.5;
        let xf = |x: f64, y: f64, z: f64| center + rot * DVec3::new(x, y, z);
        let faces: [(DVec3, DVec3, DVec3, DVec3, DVec3); 6] = [
            (xf(-h.x, -h.y, h.z), xf(h.x, -h.y, h.z), xf(h.x, h.y, h.z), xf(-h.x, h.y, h.z), rot * DVec3::Z),
            (xf(h.x, -h.y, -h.z), xf(-h.x, -h.y, -h.z), xf(-h.x, h.y, -h.z), xf(h.x, h.y, -h.z), rot * -DVec3::Z),
            (xf(h.x, -h.y, h.z), xf(h.x, -h.y, -h.z), xf(h.x, h.y, -h.z), xf(h.x, h.y, h.z), rot * DVec3::X),
            (xf(-h.x, -h.y, -h.z), xf(-h.x, -h.y, h.z), xf(-h.x, h.y, h.z), xf(-h.x, h.y, -h.z), rot * -DVec3::X),
            (xf(-h.x, h.y, h.z), xf(h.x, h.y, h.z), xf(h.x, h.y, -h.z), xf(-h.x, h.y, -h.z), rot * DVec3::Y),
            (xf(-h.x, -h.y, -h.z), xf(h.x, -h.y, -h.z), xf(h.x, -h.y, h.z), xf(-h.x, -h.y, h.z), rot * -DVec3::Y),
        ];
        for (a, b, c, d, n) in faces {
            self.add_quad(mat, a, b, c, d, n.normalize_or_zero());
        }
    }

    fn add_segment_box(&mut self, a: DVec3, b: DVec3, radius: f64, mat: usize) {
        let delta = b - a;
        let len = delta.length();
        if len < 1e-4 {
            return;
        }
        let dir = delta / len;
        let rot = DQuat::from_rotation_arc(DVec3::Y, dir);
        let center = a.lerp(b, 0.5);
        self.add_box(center, rot, DVec3::new(radius * 2.0, len, radius * 2.0), mat);
    }

    fn add_octa_ball(&mut self, center: DVec3, radius: f64, mat: usize) {
        self.add_box(center, DQuat::IDENTITY, DVec3::splat(radius * 1.5), mat);
    }
}

fn write_glb_file(
    builder: &MeshBuilder,
    materials: &[Value],
    out_path: impl AsRef<Path>,
) -> Result<(), MocapError> {
    let mut bin: Vec<u8> = Vec::new();
    let mut buffer_views = Vec::new();
    let mut accessors = Vec::new();
    let mut gltf_prims = Vec::new();

    for (mat, prim) in &builder.prims {
        if prim.indices.is_empty() {
            continue;
        }
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        for p in &prim.positions {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        let pos_off = bin.len();
        for p in &prim.positions {
            for v in p {
                bin.extend_from_slice(&v.to_le_bytes());
            }
        }
        let pos_len = bin.len() - pos_off;
        pad4(&mut bin);
        let pos_bv = buffer_views.len();
        buffer_views.push(json!({"buffer": 0, "byteOffset": pos_off, "byteLength": pos_len, "target": 34962}));
        let pos_acc = accessors.len();
        accessors.push(json!({
            "bufferView": pos_bv,
            "componentType": 5126,
            "count": prim.positions.len(),
            "type": "VEC3",
            "min": lo,
            "max": hi
        }));

        let norm_off = bin.len();
        for n in &prim.normals {
            for v in n {
                bin.extend_from_slice(&v.to_le_bytes());
            }
        }
        let norm_len = bin.len() - norm_off;
        pad4(&mut bin);
        let norm_bv = buffer_views.len();
        buffer_views.push(json!({"buffer": 0, "byteOffset": norm_off, "byteLength": norm_len, "target": 34962}));
        let norm_acc = accessors.len();
        accessors.push(json!({
            "bufferView": norm_bv,
            "componentType": 5126,
            "count": prim.normals.len(),
            "type": "VEC3"
        }));

        let idx_off = bin.len();
        for &i in &prim.indices {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        let idx_len = bin.len() - idx_off;
        pad4(&mut bin);
        let idx_bv = buffer_views.len();
        buffer_views.push(json!({"buffer": 0, "byteOffset": idx_off, "byteLength": idx_len, "target": 34963}));
        let idx_acc = accessors.len();
        accessors.push(json!({
            "bufferView": idx_bv,
            "componentType": 5125,
            "count": prim.indices.len(),
            "type": "SCALAR"
        }));

        gltf_prims.push(json!({
            "attributes": {"POSITION": pos_acc, "NORMAL": norm_acc},
            "indices": idx_acc,
            "material": mat
        }));
    }

    let doc = json!({
        "asset": {"version": "2.0", "generator": "reze-mocap"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"name": "mocap_compare", "mesh": 0}],
        "meshes": [{"name": "mocap_compare", "primitives": gltf_prims}],
        "materials": materials,
        "buffers": [{"byteLength": bin.len()}],
        "bufferViews": buffer_views,
        "accessors": accessors
    });

    let mut json_bytes = serde_json::to_vec(&doc)
        .map_err(|e| invalid(format!("failed to serialize GLB JSON: {e}")))?;
    while json_bytes.len() % 4 != 0 {
        json_bytes.push(b' ');
    }
    while bin.len() % 4 != 0 {
        bin.push(0);
    }

    let total_len = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total_len as u32).to_le_bytes());
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&json_bytes);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(&bin);

    let p = out_path.as_ref();
    if let Some(parent) = p.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| MocapError::Io(format!("cannot create dir '{}': {e}", parent.display())))?;
        }
    }
    std::fs::write(p, out)
        .map_err(|e| MocapError::Io(format!("cannot write '{}': {e}", p.display())))?;
    Ok(())
}

fn pad4(v: &mut Vec<u8>) {
    while v.len() % 4 != 0 {
        v.push(0);
    }
}
