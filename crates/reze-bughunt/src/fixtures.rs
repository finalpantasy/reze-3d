//! Deterministic tiny file fixtures (FBX, USD, `.blend`, OBJ, STL, PLY, and rigged GLBs)
//! written into a scratch directory so `reze-bughunt cli` can fuzz `import()` end-to-end
//! without external downloads or Python.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::json;

#[derive(Debug, Clone)]
pub struct FixtureSet {
    pub valid_obj: PathBuf,
    pub valid_stl: PathBuf,
    pub valid_ply: PathBuf,
    pub valid_usda: PathBuf,
    pub valid_fbx: Option<PathBuf>,
    pub valid_static_glb: PathBuf,
    pub valid_rigged_glb: PathBuf,
    pub deep_rigged_glb: PathBuf,
    pub broken_rigged_bad_joint: PathBuf,
    pub broken_rigged_nan_weight: PathBuf,
    pub broken_rigged_no_ibm: PathBuf,
    pub broken_rigged_cycle: PathBuf,
    pub corrupt_fbx_magic: PathBuf,
    pub corrupt_fbx_trunc: PathBuf,
    pub corrupt_usda: PathBuf,
    pub corrupt_usdc: PathBuf,
    pub corrupt_usdz: PathBuf,
    pub corrupt_blend_magic: PathBuf,
    pub corrupt_blend_trunc: PathBuf,
    pub corrupt_blend_dna: PathBuf,
    pub missing_fbx: PathBuf,
    pub missing_usd: PathBuf,
    pub missing_blend: PathBuf,
    pub missing_glb: PathBuf,
}

impl FixtureSet {
    /// Returns a `.rz`-safe path string using forward slashes.
    pub fn rz_path(p: &Path) -> String {
        p.to_string_lossy().replace('\\', "/")
    }
}

fn pack_glb(j: &serde_json::Value, mut bin: Vec<u8>) -> Vec<u8> {
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let mut jb = serde_json::to_vec(j).unwrap();
    while jb.len() % 4 != 0 {
        jb.push(b' ');
    }
    let has_bin = !bin.is_empty();
    let total = 12 + 8 + jb.len() + if has_bin { 8 + bin.len() } else { 0 };
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(jb.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&jb);
    if has_bin {
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(b"BIN\0");
        out.extend_from_slice(&bin);
    }
    out
}

fn unit_cube_data() -> (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<u16>) {
    let mut p = Vec::new();
    let mut n = Vec::new();
    let mut idx = Vec::new();
    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        ([0.0, 0.0, 1.0], [[-0.2, 0.0, 0.2], [0.2, 0.0, 0.2], [0.2, 0.6, 0.2], [-0.2, 0.6, 0.2]]),
        ([0.0, 0.0, -1.0], [[0.2, 0.0, -0.2], [-0.2, 0.0, -0.2], [-0.2, 0.6, -0.2], [0.2, 0.6, -0.2]]),
        ([1.0, 0.0, 0.0], [[0.2, 0.0, 0.2], [0.2, 0.0, -0.2], [0.2, 0.6, -0.2], [0.2, 0.6, 0.2]]),
        ([-1.0, 0.0, 0.0], [[-0.2, 0.0, -0.2], [-0.2, 0.0, 0.2], [-0.2, 0.6, 0.2], [-0.2, 0.6, -0.2]]),
        ([0.0, 1.0, 0.0], [[-0.2, 0.6, 0.2], [0.2, 0.6, 0.2], [0.2, 0.6, -0.2], [-0.2, 0.6, -0.2]]),
        ([0.0, -1.0, 0.0], [[-0.2, 0.0, -0.2], [0.2, 0.0, -0.2], [0.2, 0.0, 0.2], [-0.2, 0.0, 0.2]]),
    ];
    for (fnorm, quad) in faces {
        let b = p.len() as u16;
        for v in quad {
            p.push(v);
            n.push(fnorm);
        }
        idx.extend_from_slice(&[b, b + 1, b + 2, b, b + 2, b + 3]);
    }
    (p, n, idx)
}

fn push_bytes(bin: &mut Vec<u8>, bytes: &[u8]) -> (usize, usize) {
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let off = bin.len();
    bin.extend_from_slice(bytes);
    (off, bytes.len())
}

fn push_f32_slice(bin: &mut Vec<u8>, vals: &[f32]) -> (usize, usize) {
    let mut b = Vec::with_capacity(vals.len() * 4);
    for v in vals {
        b.extend_from_slice(&v.to_le_bytes());
    }
    push_bytes(bin, &b)
}

fn push_u16_slice(bin: &mut Vec<u8>, vals: &[u16]) -> (usize, usize) {
    let mut b = Vec::with_capacity(vals.len() * 2);
    for v in vals {
        b.extend_from_slice(&v.to_le_bytes());
    }
    push_bytes(bin, &b)
}

fn identity_mat4() -> [f32; 16] {
    [
        1.0, 0.0, 0.0, 0.0,
        0.0, 1.0, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        0.0, 0.0, 0.0, 1.0,
    ]
}

fn build_static_glb() -> Vec<u8> {
    let (pos, norm, idx) = unit_cube_data();
    let mut bin = Vec::new();
    let pf: Vec<f32> = pos.iter().flatten().copied().collect();
    let nf: Vec<f32> = norm.iter().flatten().copied().collect();
    let (p_off, p_len) = push_f32_slice(&mut bin, &pf);
    let (n_off, n_len) = push_f32_slice(&mut bin, &nf);
    let (i_off, i_len) = push_u16_slice(&mut bin, &idx);
    let j = json!({
        "asset": { "version": "2.0" },
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "name": "cube", "mesh": 0 }],
        "meshes": [{
            "name": "cube_mesh",
            "primitives": [{
                "attributes": { "POSITION": 0, "NORMAL": 1 },
                "indices": 2,
                "mode": 4
            }]
        }],
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": [
            { "buffer": 0, "byteOffset": p_off, "byteLength": p_len },
            { "buffer": 0, "byteOffset": n_off, "byteLength": n_len },
            { "buffer": 0, "byteOffset": i_off, "byteLength": i_len }
        ],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": pos.len(), "type": "VEC3",
              "min": [-0.2, 0.0, -0.2], "max": [0.2, 0.6, 0.2] },
            { "bufferView": 1, "componentType": 5126, "count": norm.len(), "type": "VEC3" },
            { "bufferView": 2, "componentType": 5123, "count": idx.len(), "type": "SCALAR" }
        ]
    });
    pack_glb(&j, bin)
}

#[derive(Clone, Copy)]
enum RigVariant {
    Valid,
    Deep(usize),
    BadJointIndex,
    NanWeight,
    MissingIbm,
    Cycle,
}

fn build_rigged_glb(variant: RigVariant) -> Vec<u8> {
    let (pos, norm, idx) = unit_cube_data();
    let vcount = pos.len();
    let mut bin = Vec::new();
    let pf: Vec<f32> = pos.iter().flatten().copied().collect();
    let nf: Vec<f32> = norm.iter().flatten().copied().collect();
    let (p_off, p_len) = push_f32_slice(&mut bin, &pf);
    let (n_off, n_len) = push_f32_slice(&mut bin, &nf);
    let (i_off, i_len) = push_u16_slice(&mut bin, &idx);

    let mut joints_raw = Vec::with_capacity(vcount * 4);
    let mut weights_raw = Vec::with_capacity(vcount * 4);
    for (vi, p) in pos.iter().enumerate() {
        let upper = p[1] > 0.3;
        match variant {
            RigVariant::BadJointIndex if vi == 0 => {
                joints_raw.extend_from_slice(&[99u16, 0, 0, 0]);
                weights_raw.extend_from_slice(&[1.0f32, 0.0, 0.0, 0.0]);
            }
            RigVariant::NanWeight if vi == 0 => {
                joints_raw.extend_from_slice(&[0u16, 1, 0, 0]);
                weights_raw.extend_from_slice(&[f32::NAN, 0.5, 0.0, 0.0]);
            }
            RigVariant::Deep(levels) => {
                let j = if upper { (levels - 1) as u16 } else { 0u16 };
                joints_raw.extend_from_slice(&[j, 0, 0, 0]);
                weights_raw.extend_from_slice(&[1.0f32, 0.0, 0.0, 0.0]);
            }
            _ => {
                if upper {
                    joints_raw.extend_from_slice(&[0u16, 1, 0, 0]);
                    weights_raw.extend_from_slice(&[0.25f32, 0.75, 0.0, 0.0]);
                } else {
                    joints_raw.extend_from_slice(&[0u16, 0, 0, 0]);
                    weights_raw.extend_from_slice(&[1.0f32, 0.0, 0.0, 0.0]);
                }
            }
        }
    }
    let (j_off, j_len) = push_u16_slice(&mut bin, &joints_raw);
    let (w_off, w_len) = push_f32_slice(&mut bin, &weights_raw);

    let joint_count = match variant {
        RigVariant::Deep(levels) => levels,
        _ => 2,
    };
    let mut ibm_vals = Vec::with_capacity(joint_count * 16);
    for ji in 0..joint_count {
        let mut m = identity_mat4();
        m[13] = -(ji as f32) * 0.02;
        ibm_vals.extend_from_slice(&m);
    }
    let (ibm_off, ibm_len) = push_f32_slice(&mut bin, &ibm_vals);

    let (t_off, t_len) = push_f32_slice(&mut bin, &[0.0f32, 0.5, 1.0]);
    let rots: [f32; 12] = [
        0.0, 0.0, 0.0, 1.0,
        0.0, 0.0, 0.258_819, 0.965_926,
        0.0, 0.0, 0.0, 1.0,
    ];
    let (r_off, r_len) = push_f32_slice(&mut bin, &rots);

    // Build nodes: 0..joint_count are joints, joint_count is the skinned mesh node
    let mut nodes = Vec::new();
    let mut joint_indices = Vec::new();
    for ji in 0..joint_count {
        joint_indices.push(ji);
        let mut node = json!({
            "name": format!("bone_{ji}"),
            "translation": [0.0, if ji == 0 { 0.0 } else { 0.02 }, 0.0],
        });
        if ji + 1 < joint_count {
            node["children"] = json!([ji + 1]);
        } else if matches!(variant, RigVariant::Cycle) {
            node["children"] = json!([0]);
        }
        nodes.push(node);
    }
    let mesh_node_idx = nodes.len();
    nodes.push(json!({
        "name": "skinned_body",
        "mesh": 0,
        "skin": 0
    }));

    let mut buffer_views = vec![
        json!({ "buffer": 0, "byteOffset": p_off, "byteLength": p_len }),
        json!({ "buffer": 0, "byteOffset": n_off, "byteLength": n_len }),
        json!({ "buffer": 0, "byteOffset": i_off, "byteLength": i_len }),
        json!({ "buffer": 0, "byteOffset": j_off, "byteLength": j_len }),
        json!({ "buffer": 0, "byteOffset": w_off, "byteLength": w_len }),
        json!({ "buffer": 0, "byteOffset": t_off, "byteLength": t_len }),
        json!({ "buffer": 0, "byteOffset": r_off, "byteLength": r_len }),
    ];
    let mut accessors = vec![
        json!({ "bufferView": 0, "componentType": 5126, "count": vcount, "type": "VEC3",
                "min": [-0.2, 0.0, -0.2], "max": [0.2, 0.6, 0.2] }),
        json!({ "bufferView": 1, "componentType": 5126, "count": vcount, "type": "VEC3" }),
        json!({ "bufferView": 2, "componentType": 5123, "count": idx.len(), "type": "SCALAR" }),
        json!({ "bufferView": 3, "componentType": 5123, "count": vcount, "type": "VEC4" }),
        json!({ "bufferView": 4, "componentType": 5126, "count": vcount, "type": "VEC4" }),
        json!({ "bufferView": 5, "componentType": 5126, "count": 3, "type": "SCALAR",
                "min": [0.0], "max": [1.0] }),
        json!({ "bufferView": 6, "componentType": 5126, "count": 3, "type": "VEC4" }),
    ];
    let mut skin = json!({
        "name": "armature",
        "skeleton": 0,
        "joints": joint_indices
    });
    if !matches!(variant, RigVariant::MissingIbm) {
        buffer_views.push(json!({ "buffer": 0, "byteOffset": ibm_off, "byteLength": ibm_len }));
        accessors.push(json!({ "bufferView": 7, "componentType": 5126, "count": joint_count, "type": "MAT4" }));
        skin["inverseBindMatrices"] = json!(7);
    }

    let anim_target = joint_count - 1;
    let j = json!({
        "asset": { "version": "2.0" },
        "scene": 0,
        "scenes": [{ "nodes": [0, mesh_node_idx] }],
        "nodes": nodes,
        "meshes": [{
            "name": "skinned_mesh",
            "primitives": [{
                "attributes": {
                    "POSITION": 0,
                    "NORMAL": 1,
                    "JOINTS_0": 3,
                    "WEIGHTS_0": 4
                },
                "indices": 2,
                "mode": 4
            }]
        }],
        "skins": [skin],
        "animations": [{
            "name": "nod",
            "samplers": [{ "input": 5, "output": 6, "interpolation": "LINEAR" }],
            "channels": [{ "sampler": 0, "target": { "node": anim_target, "path": "rotation" } }]
        }],
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": buffer_views,
        "accessors": accessors
    });
    pack_glb(&j, bin)
}

fn minimal_obj() -> &'static str {
    "\
v -0.25 0.0 -0.25
v  0.25 0.0 -0.25
v  0.25 0.0  0.25
v -0.25 0.0  0.25
v -0.25 0.5 -0.25
v  0.25 0.5 -0.25
v  0.25 0.5  0.25
v -0.25 0.5  0.25
f 1 2 3
f 1 3 4
f 5 7 6
f 5 8 7
f 1 6 2
f 1 5 6
f 2 7 3
f 2 6 7
f 3 8 4
f 3 7 8
f 4 5 1
f 4 8 5
"
}

fn minimal_stl() -> &'static str {
    "\
solid tiny
  facet normal 0 0 -1
    outer loop
      vertex 0 0 0
      vertex 0 0.4 0
      vertex 0.4 0 0
    endloop
  endfacet
  facet normal 0 -1 0
    outer loop
      vertex 0 0 0
      vertex 0.4 0 0
      vertex 0 0 0.4
    endloop
  endfacet
  facet normal -1 0 0
    outer loop
      vertex 0 0 0
      vertex 0 0 0.4
      vertex 0 0.4 0
    endloop
  endfacet
  facet normal 0.577 0.577 0.577
    outer loop
      vertex 0.4 0 0
      vertex 0 0.4 0
      vertex 0 0 0.4
    endloop
  endfacet
endsolid tiny
"
}

fn minimal_ply() -> &'static str {
    "\
ply
format ascii 1.0
element vertex 4
property float x
property float y
property float z
element face 4
property list uchar int vertex_indices
end_header
0 0 0
0.4 0 0
0 0.4 0
0 0 0.4
3 0 2 1
3 0 1 3
3 0 3 2
3 1 2 3
"
}

fn minimal_usda() -> &'static str {
    r#"#usda 1.0
(
    upAxis = "Y"
    metersPerUnit = 1
)

def Mesh "TinyTet"
{
    int[] faceVertexCounts = [3, 3, 3, 3]
    int[] faceVertexIndices = [0, 2, 1, 0, 1, 3, 0, 3, 2, 1, 2, 3]
    point3f[] points = [(0, 0, 0), (0.4, 0, 0), (0, 0.4, 0), (0, 0, 0.4)]
}
"#
}

pub fn create_fixtures(reze: &Path, root: &Path) -> Result<FixtureSet, String> {
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let w = |name: &str, bytes: &[u8]| -> Result<PathBuf, String> {
        let p = root.join(name);
        std::fs::write(&p, bytes).map_err(|e| e.to_string())?;
        Ok(p)
    };

    let valid_obj = w("valid_box.obj", minimal_obj().as_bytes())?;
    let valid_stl = w("valid_tet.stl", minimal_stl().as_bytes())?;
    let valid_ply = w("valid_tet.ply", minimal_ply().as_bytes())?;
    let valid_usda = w("valid_tet.usda", minimal_usda().as_bytes())?;
    let valid_static_glb = w("valid_static.glb", &build_static_glb())?;

    // Try generating a real binary FBX 7.4 via `reze convert`
    let fbx_candidate = root.join("valid_box.fbx");
    let valid_fbx = Command::new(reze)
        .args(["convert"])
        .arg(&valid_static_glb)
        .arg(&fbx_candidate)
        .output()
        .ok()
        .filter(|o| o.status.success() && fbx_candidate.exists())
        .map(|_| fbx_candidate);

    let valid_rigged_glb = w("valid_rigged.glb", &build_rigged_glb(RigVariant::Valid))?;
    let deep_rigged_glb = w("deep_rigged.glb", &build_rigged_glb(RigVariant::Deep(24)))?;
    let broken_rigged_bad_joint = w("broken_rigged_bad_joint.glb", &build_rigged_glb(RigVariant::BadJointIndex))?;
    let broken_rigged_nan_weight = w("broken_rigged_nan_weight.glb", &build_rigged_glb(RigVariant::NanWeight))?;
    let broken_rigged_no_ibm = w("broken_rigged_no_ibm.glb", &build_rigged_glb(RigVariant::MissingIbm))?;
    let broken_rigged_cycle = w("broken_rigged_cycle.glb", &build_rigged_glb(RigVariant::Cycle))?;

    let corrupt_fbx_magic = w("corrupt_magic.fbx", b"NOT_AN_FBX_FILE_AT_ALL_0000")?;
    let mut trunc_fbx = b"Kaydara FBX Binary  \0\x1a\0".to_vec();
    trunc_fbx.extend_from_slice(&7400u32.to_le_bytes());
    trunc_fbx.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
    let corrupt_fbx_trunc = w("corrupt_trunc.fbx", &trunc_fbx)?;

    let corrupt_usda = w("corrupt.usda", b"#usda 1.0\ndef Mesh \"Bad\" { point3f[] points = [(NaN, 0, 1) }\n")?;
    let corrupt_usdc = w("corrupt.usdc", b"PXR-USDC\0\x08\0\0\0\0\0\0BADGARBAGE")?;
    let corrupt_usdz = w("corrupt.usdz", b"PK\x03\x04CORRUPT_ZIP_PAYLOAD")?;

    let corrupt_blend_magic = w("corrupt_magic.blend", b"NOT_A_BLEND_FILE")?;
    let corrupt_blend_trunc = w("corrupt_trunc.blend", b"BLENDER-v306REND\0\0\0\0")?;
    let mut bad_dna = b"BLENDER-v306".to_vec();
    bad_dna.extend_from_slice(b"DNA1\x10\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0SDNANAME");
    bad_dna.extend_from_slice(&[0xFF; 16]);
    let corrupt_blend_dna = w("corrupt_dna.blend", &bad_dna)?;

    Ok(FixtureSet {
        valid_obj,
        valid_stl,
        valid_ply,
        valid_usda,
        valid_fbx,
        valid_static_glb,
        valid_rigged_glb,
        deep_rigged_glb,
        broken_rigged_bad_joint,
        broken_rigged_nan_weight,
        broken_rigged_no_ibm,
        broken_rigged_cycle,
        corrupt_fbx_magic,
        corrupt_fbx_trunc,
        corrupt_usda,
        corrupt_usdc,
        corrupt_usdz,
        corrupt_blend_magic,
        corrupt_blend_trunc,
        corrupt_blend_dna,
        missing_fbx: root.join("does_not_exist.fbx"),
        missing_usd: root.join("does_not_exist.usda"),
        missing_blend: root.join("does_not_exist.blend"),
        missing_glb: root.join("does_not_exist.glb"),
    })
}
