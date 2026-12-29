//! Real-asset 40-ray AO benchmark and parity verifier matching `reze_atlas::mesh::hidden`.
//! Reads any glTF 2.0 `.glb` file directly (pure Rust, zero extra crates), extracts world-space
//! triangles and UV-rasterized `AoSample`s, alternates exact `f64` CPU vs cold Vulkan GPU vs
//! warm reusable `AoScene`, and optionally writes a side-by-side CPU | GPU | Diff PNG.

use reze_tex::png_enc::encode_rgb8_png;
use reze_tex_gpu::{
    blocked_counts, blocked_counts_cpu_reference, blocked_counts_with_uncertain, AoSample, AoScene,
    GpuBakeContext,
};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Instant;

#[cfg(windows)]
mod sys {
    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[repr(C)]
    #[allow(non_snake_case)]
    struct ProcessMemoryCounters {
        cb: u32,
        PageFaultCount: u32,
        PeakWorkingSetSize: usize,
        WorkingSetSize: usize,
        QuotaPeakPagedPoolUsage: usize,
        QuotaPagedPoolUsage: usize,
        QuotaPeakNonPagedPoolUsage: usize,
        QuotaNonPagedPoolUsage: usize,
        PagefileUsage: usize,
        PeakPagefileUsage: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn GetProcessTimes(
            h: isize,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn K32GetProcessMemoryInfo(
            h: isize,
            ppsmem_counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }
    fn ft_sec(ft: &FileTime) -> f64 {
        let v = ((ft.high as u64) << 32) | (ft.low as u64);
        v as f64 * 1e-7
    }
    pub fn cpu_time_sec() -> f64 {
        unsafe {
            let mut c = FileTime { low: 0, high: 0 };
            let mut e = FileTime { low: 0, high: 0 };
            let mut k = FileTime { low: 0, high: 0 };
            let mut u = FileTime { low: 0, high: 0 };
            if GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u) != 0 {
                ft_sec(&k) + ft_sec(&u)
            } else {
                0.0
            }
        }
    }
    pub fn peak_ws_mib() -> f64 {
        unsafe {
            let mut pmc = std::mem::zeroed::<ProcessMemoryCounters>();
            pmc.cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;
            if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) != 0 {
                pmc.PeakWorkingSetSize as f64 / (1024.0 * 1024.0)
            } else {
                0.0
            }
        }
    }
}

#[cfg(not(windows))]
mod sys {
    pub fn cpu_time_sec() -> f64 {
        0.0
    }
    pub fn peak_ws_mib() -> f64 {
        0.0
    }
}

fn mat4_mul(a: &[f64; 16], b: &[f64; 16]) -> [f64; 16] {
    let mut out = [0.0; 16];
    for c in 0..4 {
        for r in 0..4 {
            let mut s = 0.0;
            for k in 0..4 {
                s += a[k * 4 + r] * b[c * 4 + k];
            }
            out[c * 4 + r] = s;
        }
    }
    out
}

fn mat4_ident() -> [f64; 16] {
    [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]
}

fn node_matrix(n: &Value) -> [f64; 16] {
    if let Some(arr) = n.get("matrix").and_then(|v| v.as_array()) {
        if arr.len() == 16 {
            let mut m = mat4_ident();
            for (i, v) in arr.iter().enumerate() {
                m[i] = v.as_f64().unwrap_or(0.0);
            }
            return m;
        }
    }
    let t = n
        .get("translation")
        .and_then(|v| v.as_array())
        .map(|a| [a[0].as_f64().unwrap_or(0.0), a[1].as_f64().unwrap_or(0.0), a[2].as_f64().unwrap_or(0.0)])
        .unwrap_or([0.0; 3]);
    let s = n
        .get("scale")
        .and_then(|v| v.as_array())
        .map(|a| [a[0].as_f64().unwrap_or(1.0), a[1].as_f64().unwrap_or(1.0), a[2].as_f64().unwrap_or(1.0)])
        .unwrap_or([1.0; 3]);
    let q = n
        .get("rotation")
        .and_then(|v| v.as_array())
        .map(|a| [a[0].as_f64().unwrap_or(0.0), a[1].as_f64().unwrap_or(0.0), a[2].as_f64().unwrap_or(0.0), a[3].as_f64().unwrap_or(1.0)])
        .unwrap_or([0.0, 0.0, 0.0, 1.0]);
    let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
    let xx = x * x;
    let yy = y * y;
    let zz = z * z;
    let xy = x * y;
    let xz = x * z;
    let yz = y * z;
    let wx = w * x;
    let wy = w * y;
    let wz = w * z;
    [
        (1.0 - 2.0 * (yy + zz)) * s[0],
        (2.0 * (xy + wz)) * s[0],
        (2.0 * (xz - wy)) * s[0],
        0.0,
        (2.0 * (xy - wz)) * s[1],
        (1.0 - 2.0 * (xx + zz)) * s[1],
        (2.0 * (yz + wx)) * s[1],
        0.0,
        (2.0 * (xz + wy)) * s[2],
        (2.0 * (yz - wx)) * s[2],
        (1.0 - 2.0 * (xx + yy)) * s[2],
        0.0,
        t[0],
        t[1],
        t[2],
        1.0,
    ]
}

fn xform_pos(m: &[f64; 16], p: [f64; 3]) -> [f64; 3] {
    [
        m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
        m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
        m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
    ]
}

fn xform_dir(m: &[f64; 16], n: [f64; 3]) -> [f64; 3] {
    let v = [
        m[0] * n[0] + m[4] * n[1] + m[8] * n[2],
        m[1] * n[0] + m[5] * n[1] + m[9] * n[2],
        m[2] * n[0] + m[6] * n[1] + m[10] * n[2],
    ];
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 1e-12 {
        [v[0] / l, v[1] / l, v[2] / l]
    } else {
        [0.0, 1.0, 0.0]
    }
}

fn read_accessor_slice<'a>(
    gltf: &Value,
    bin: &'a [u8],
    acc_idx: usize,
) -> Option<(usize, usize, usize, &'a [u8])> {
    let acc = gltf.get("accessors")?.get(acc_idx)?;
    let count = acc.get("count")?.as_u64()? as usize;
    let comp_type = acc.get("componentType")?.as_u64()? as usize;
    let acc_off = acc.get("byteOffset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let bv_idx = acc.get("bufferView")?.as_u64()? as usize;
    let bv = gltf.get("bufferViews")?.get(bv_idx)?;
    let bv_off = bv.get("byteOffset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let bv_len = bv.get("byteLength")?.as_u64()? as usize;
    let stride = bv.get("byteStride").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let start = bv_off + acc_off;
    let end = (bv_off + bv_len).min(bin.len());
    Some((count, comp_type, stride, &bin[start..end]))
}

fn read_vec3_f32(gltf: &Value, bin: &[u8], acc_idx: usize) -> Vec<[f64; 3]> {
    let Some((count, comp_type, stride, bytes)) = read_accessor_slice(gltf, bin, acc_idx) else {
        return Vec::new();
    };
    if comp_type != 5126 {
        return Vec::new();
    }
    let step = if stride == 0 { 12 } else { stride };
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let o = i * step;
        if o + 12 > bytes.len() {
            break;
        }
        let x = f32::from_le_bytes(bytes[o..o + 4].try_into().unwrap()) as f64;
        let y = f32::from_le_bytes(bytes[o + 4..o + 8].try_into().unwrap()) as f64;
        let z = f32::from_le_bytes(bytes[o + 8..o + 12].try_into().unwrap()) as f64;
        out.push([x, y, z]);
    }
    out
}

fn read_vec2_f32(gltf: &Value, bin: &[u8], acc_idx: usize) -> Vec<[f64; 2]> {
    let Some((count, comp_type, stride, bytes)) = read_accessor_slice(gltf, bin, acc_idx) else {
        return Vec::new();
    };
    if comp_type != 5126 {
        return Vec::new();
    }
    let step = if stride == 0 { 8 } else { stride };
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let o = i * step;
        if o + 8 > bytes.len() {
            break;
        }
        let u = f32::from_le_bytes(bytes[o..o + 4].try_into().unwrap()) as f64;
        let v = f32::from_le_bytes(bytes[o + 4..o + 8].try_into().unwrap()) as f64;
        out.push([u, v]);
    }
    out
}

fn read_indices(gltf: &Value, bin: &[u8], acc_idx: usize) -> Vec<u32> {
    let Some((count, comp_type, stride, bytes)) = read_accessor_slice(gltf, bin, acc_idx) else {
        return Vec::new();
    };
    let elem = match comp_type {
        5121 => 1,
        5123 => 2,
        5125 => 4,
        _ => return Vec::new(),
    };
    let step = if stride == 0 { elem } else { stride };
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let o = i * step;
        if o + elem > bytes.len() {
            break;
        }
        let v = match comp_type {
            5121 => bytes[o] as u32,
            5123 => u16::from_le_bytes(bytes[o..o + 2].try_into().unwrap()) as u32,
            5125 => u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap()),
            _ => 0,
        };
        out.push(v);
    }
    out
}

struct GlbScene {
    tris: Vec<[[f64; 3]; 3]>,
    tri_norms: Vec<[[f64; 3]; 3]>,
    tri_uvs: Vec<[[f64; 2]; 3]>,
}

fn load_glb(path: &PathBuf) -> Result<GlbScene, String> {
    let data = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    if data.len() < 20 || &data[0..4] != b"glTF" {
        return Err("invalid GLB header".into());
    }
    let json_len = u32::from_le_bytes(data[12..16].try_into().unwrap()) as usize;
    let json_type = u32::from_le_bytes(data[16..20].try_into().unwrap());
    if json_type != 0x4E4F_534A || 20 + json_len > data.len() {
        return Err("invalid GLB JSON chunk".into());
    }
    let gltf: Value =
        serde_json::from_slice(&data[20..20 + json_len]).map_err(|e| format!("json: {e}"))?;
    let bin_hdr = 20 + json_len;
    let bin = if bin_hdr + 8 <= data.len() {
        let bin_len = u32::from_le_bytes(data[bin_hdr..bin_hdr + 4].try_into().unwrap()) as usize;
        &data[bin_hdr + 8..(bin_hdr + 8 + bin_len).min(data.len())]
    } else {
        &[]
    };

    let mut scene = GlbScene {
        tris: Vec::new(),
        tri_norms: Vec::new(),
        tri_uvs: Vec::new(),
    };
    let nodes = gltf.get("nodes").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let meshes = gltf.get("meshes").and_then(|v| v.as_array()).cloned().unwrap_or_default();

    fn visit(
        node_idx: usize,
        parent: [f64; 16],
        nodes: &[Value],
        meshes: &[Value],
        gltf: &Value,
        bin: &[u8],
        scene: &mut GlbScene,
    ) {
        let n = &nodes[node_idx];
        let world = mat4_mul(&parent, &node_matrix(n));
        if let Some(mi) = n.get("mesh").and_then(|v| v.as_u64()).map(|v| v as usize) {
            if let Some(prims) = meshes.get(mi).and_then(|m| m.get("primitives")).and_then(|p| p.as_array()) {
                for prim in prims {
                    let attrs = match prim.get("attributes") {
                        Some(a) => a,
                        None => continue,
                    };
                    let Some(pos_idx) = attrs.get("POSITION").and_then(|v| v.as_u64()).map(|v| v as usize) else {
                        continue;
                    };
                    let pos = read_vec3_f32(gltf, bin, pos_idx);
                    let nrm = attrs
                        .get("NORMAL")
                        .and_then(|v| v.as_u64())
                        .map(|i| read_vec3_f32(gltf, bin, i as usize))
                        .unwrap_or_default();
                    let uvs = attrs
                        .get("TEXCOORD_0")
                        .and_then(|v| v.as_u64())
                        .map(|i| read_vec2_f32(gltf, bin, i as usize))
                        .unwrap_or_default();
                    let idxs: Vec<u32> = if let Some(ii) = prim.get("indices").and_then(|v| v.as_u64()) {
                        read_indices(gltf, bin, ii as usize)
                    } else {
                        (0..pos.len() as u32).collect()
                    };
                    for tri in idxs.chunks_exact(3) {
                        let [i0, i1, i2] = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
                        if i0 >= pos.len() || i1 >= pos.len() || i2 >= pos.len() {
                            continue;
                        }
                        let p0 = xform_pos(&world, pos[i0]);
                        let p1 = xform_pos(&world, pos[i1]);
                        let p2 = xform_pos(&world, pos[i2]);
                        let e1 = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
                        let e2 = [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]];
                        let fnrm = [
                            e1[1] * e2[2] - e1[2] * e2[1],
                            e1[2] * e2[0] - e1[0] * e2[2],
                            e1[0] * e2[1] - e1[1] * e2[0],
                        ];
                        let fl = (fnrm[0] * fnrm[0] + fnrm[1] * fnrm[1] + fnrm[2] * fnrm[2]).sqrt();
                        if fl <= 1e-12 {
                            continue;
                        }
                        let fnu = [fnrm[0] / fl, fnrm[1] / fl, fnrm[2] / fl];
                        let n0 = nrm.get(i0).map(|&v| xform_dir(&world, v)).unwrap_or(fnu);
                        let n1 = nrm.get(i1).map(|&v| xform_dir(&world, v)).unwrap_or(fnu);
                        let n2 = nrm.get(i2).map(|&v| xform_dir(&world, v)).unwrap_or(fnu);
                        let u0 = uvs.get(i0).copied().unwrap_or([0.0, 0.0]);
                        let u1 = uvs.get(i1).copied().unwrap_or([0.0, 0.0]);
                        let u2 = uvs.get(i2).copied().unwrap_or([0.0, 0.0]);
                        scene.tris.push([p0, p1, p2]);
                        scene.tri_norms.push([n0, n1, n2]);
                        scene.tri_uvs.push([u0, u1, u2]);
                    }
                }
            }
        }
        if let Some(children) = n.get("children").and_then(|v| v.as_array()) {
            for c in children {
                if let Some(ci) = c.as_u64() {
                    visit(ci as usize, world, nodes, meshes, gltf, bin, scene);
                }
            }
        }
    }

    let root_idx = gltf.get("scene").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    if let Some(roots) = gltf
        .get("scenes")
        .and_then(|s| s.get(root_idx))
        .and_then(|s| s.get("nodes"))
        .and_then(|v| v.as_array())
    {
        for r in roots {
            if let Some(ri) = r.as_u64() {
                visit(ri as usize, mat4_ident(), &nodes, &meshes, &gltf, bin, &mut scene);
            }
        }
    } else {
        for i in 0..nodes.len() {
            visit(i, mat4_ident(), &nodes, &meshes, &gltf, bin, &mut scene);
        }
    }

    Ok(scene)
}

/// Builds a real `grid x grid` UV-rasterized sheet of `AoSample`s matching `reze-atlas/src/sheets.rs`
/// (`turn` formula and `reach` range `[0.05, 0.30]`) and returns `(samples, texel_xy)`.
fn build_sheet_samples(scene: &GlbScene, grid: usize, reach: f64) -> (Vec<AoSample>, Vec<usize>) {
    let mut occupied = vec![false; grid * grid];
    let mut samples = Vec::new();
    let mut pixels = Vec::new();

    for ti in 0..scene.tris.len() {
        let uv = scene.tri_uvs[ti];
        let p = scene.tris[ti];
        let n = scene.tri_norms[ti];
        let q = uv.map(|t| [t[0].rem_euclid(1.0) * grid as f64, t[1].rem_euclid(1.0) * grid as f64]);
        let det = (q[1][0] - q[0][0]) * (q[2][1] - q[0][1]) - (q[2][0] - q[0][0]) * (q[1][1] - q[0][1]);
        if det.abs() < 1e-6 {
            continue;
        }
        let x0 = (q[0][0].min(q[1][0]).min(q[2][0]).floor() as isize).clamp(0, grid as isize - 1) as usize;
        let x1 = (q[0][0].max(q[1][0]).max(q[2][0]).ceil() as isize).clamp(0, grid as isize - 1) as usize;
        let y0 = (q[0][1].min(q[1][1]).min(q[2][1]).floor() as isize).clamp(0, grid as isize - 1) as usize;
        let y1 = (q[0][1].max(q[1][1]).max(q[2][1]).ceil() as isize).clamp(0, grid as isize - 1) as usize;
        // Skip oversized wrapping triangles that span the full unit square redundantly
        if (x1 - x0) > grid / 2 && (y1 - y0) > grid / 2 {
            continue;
        }
        for y in y0..=y1 {
            for x in x0..=x1 {
                let idx = y * grid + x;
                if occupied[idx] {
                    continue;
                }
                let px = x as f64 + 0.5;
                let py = y as f64 + 0.5;
                let b1 = ((px - q[0][0]) * (q[2][1] - q[0][1]) - (py - q[0][1]) * (q[2][0] - q[0][0])) / det;
                let b2 = ((q[1][0] - q[0][0]) * (py - q[0][1]) - (q[1][1] - q[0][1]) * (px - q[0][0])) / det;
                let b0 = 1.0 - b1 - b2;
                if b0 >= 0.0 && b1 >= 0.0 && b2 >= 0.0 {
                    occupied[idx] = true;
                    let pos = [
                        p[0][0] * b0 + p[1][0] * b1 + p[2][0] * b2,
                        p[0][1] * b0 + p[1][1] * b1 + p[2][1] * b2,
                        p[0][2] * b0 + p[1][2] * b1 + p[2][2] * b2,
                    ];
                    let nv = [
                        n[0][0] * b0 + n[1][0] * b1 + n[2][0] * b2,
                        n[0][1] * b0 + n[1][1] * b1 + n[2][1] * b2,
                        n[0][2] * b0 + n[1][2] * b1 + n[2][2] * b2,
                    ];
                    let nl = (nv[0] * nv[0] + nv[1] * nv[1] + nv[2] * nv[2]).sqrt();
                    if nl <= 1e-9 {
                        continue;
                    }
                    let turn = (idx.wrapping_mul(2654435761) % 6283) as f64 / 1000.0;
                    samples.push(AoSample {
                        p: pos,
                        n: [nv[0] / nl, nv[1] / nl, nv[2] / nl],
                        reach,
                        turn,
                    });
                    pixels.push(idx);
                }
            }
        }
    }
    (samples, pixels)
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn save_comparison_png(
    out_path: &PathBuf,
    grid: usize,
    pixels: &[usize],
    cpu_counts: &[u32],
    gpu_counts: &[u32],
    uncertain: &[u32],
    rays: u32,
) -> Result<(), String> {
    let mut unc_mask = vec![false; cpu_counts.len()];
    for &u in uncertain {
        if let Some(slot) = unc_mask.get_mut(u as usize) {
            *slot = true;
        }
    }
    let side = grid * 2;
    let mut rgb = vec![24u8; side * side * 3];
    // 2x2 quad: TL=CPU exact f64, TR=GPU Vulkan, BL=Diff (amplified), BR=Uncertain flag map.
    for y in 0..grid {
        for x in 0..grid {
            let b0 = (y * side + x) * 3;
            let b1 = (y * side + grid + x) * 3;
            let b2 = ((grid + y) * side + x) * 3;
            let b3 = ((grid + y) * side + grid + x) * 3;
            rgb[b0..b0 + 3].copy_from_slice(&[28, 32, 38]);
            rgb[b1..b1 + 3].copy_from_slice(&[28, 32, 38]);
            rgb[b2..b2 + 3].copy_from_slice(&[20, 24, 30]);
            rgb[b3..b3 + 3].copy_from_slice(&[20, 24, 30]);
        }
    }
    for (si, &pidx) in pixels.iter().enumerate() {
        let x = pidx % grid;
        let y = pidx / grid;
        let ao_c = ((1.0 - 0.85 * cpu_counts[si] as f64 / rays as f64) * 255.0).round() as u8;
        let ao_g = ((1.0 - 0.85 * gpu_counts[si] as f64 / rays as f64) * 255.0).round() as u8;
        let diff = cpu_counts[si].abs_diff(gpu_counts[si]);
        let b0 = (y * side + x) * 3;
        let b1 = (y * side + grid + x) * 3;
        let b2 = ((grid + y) * side + x) * 3;
        let b3 = ((grid + y) * side + grid + x) * 3;
        rgb[b0..b0 + 3].copy_from_slice(&[ao_c, ao_c, ao_c]);
        rgb[b1..b1 + 3].copy_from_slice(&[ao_g, ao_g, ao_g]);
        if diff > 0 {
            let amp = (diff * 64).min(255) as u8;
            rgb[b2..b2 + 3].copy_from_slice(&[255, amp / 2, 0]);
        } else {
            rgb[b2..b2 + 3].copy_from_slice(&[18, 42, 24]);
        }
        if unc_mask[si] {
            rgb[b3..b3 + 3].copy_from_slice(&[40, 140, 220]);
        } else {
            rgb[b3..b3 + 3].copy_from_slice(&[24, 36, 28]);
        }
    }
    let png = encode_rgb8_png(side as u32, &rgb).map_err(|e| e.to_string())?;
    std::fs::write(out_path, png).map_err(|e| format!("write {}: {e}", out_path.display()))?;
    Ok(())
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let mut glb_path = None::<PathBuf>;
    let mut out_dir = None::<PathBuf>;
    let mut grid = 512usize;
    let mut runs = 5usize;
    let mut rays = 40u32;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--glb" => {
                glb_path = args.get(i + 1).map(PathBuf::from);
                i += 2;
            }
            "--out" => {
                out_dir = args.get(i + 1).map(PathBuf::from);
                i += 2;
            }
            "--grid" => {
                grid = args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(512);
                i += 2;
            }
            "--runs" => {
                runs = args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(5);
                i += 2;
            }
            "--rays" => {
                rays = args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(40);
                i += 2;
            }
            other => return Err(format!("unknown arg: {other}")),
        }
    }
    let glb_path = glb_path.ok_or("usage: pump_ao_bench --glb <model.glb> [--grid 512] [--runs 5] [--rays 40] [--out dir]")?;

    let t_load = Instant::now();
    let scene = load_glb(&glb_path)?;
    let reach = 0.08;
    let (samples, pixels) = build_sheet_samples(&scene, grid, reach);
    println!(
        "# Real GLB 40-Ray AO Benchmark (matching reze_atlas::mesh::hidden)\nGLB: {} ({} tris, loaded in {:.1} ms)\nSheet grid: {}x{}, covered AO samples: {}, rays: {}, reach: {reach}\n",
        glb_path.display(),
        scene.tris.len(),
        t_load.elapsed().as_secs_f64() * 1000.0,
        grid,
        grid,
        samples.len(),
        rays
    );
    if samples.is_empty() {
        return Err("no UV-covered samples extracted from GLB".into());
    }

    let max_bytes: u64 = 128 * 1024 * 1024;

    // 1. Measure single cold Vulkan startup + BVH build + upload + dispatch + readback.
    let tc0 = sys::cpu_time_sec();
    let tw0 = Instant::now();
    let cold_res = blocked_counts(&scene.tris, &samples, rays, max_bytes)?;
    let cold_wall_ms = tw0.elapsed().as_secs_f64() * 1000.0;
    let cold_cpu_s = sys::cpu_time_sec() - tc0;
    println!(
        "Cold first-call GPU (init+BVH+upload+dispatch+readback): wall={cold_wall_ms:.1} ms, cpu={cold_cpu_s:.3} s, peak_mem={:.1} MiB, out_bytes={}",
        sys::peak_ws_mib(),
        cold_res.len() * 4
    );

    // Build reusable AoScene once for warm runs (separate from one-shot GPU calls).
    let ctx = GpuBakeContext::shared()?;
    println!("Adapter: {}", ctx.adapter_name());
    let t_sc = Instant::now();
    let ao_scene = AoScene::new(ctx, &scene.tris, max_bytes)?;
    let scene_build_ms = t_sc.elapsed().as_secs_f64() * 1000.0;
    println!(
        "AoScene build+upload: {scene_build_ms:.1} ms ({:.2} MiB GPU BVH)\n",
        ao_scene.scene_bytes() as f64 / (1024.0 * 1024.0)
    );

    let mut cpu_wall = Vec::with_capacity(runs);
    let mut cpu_proc = Vec::with_capacity(runs);
    let mut gpu_oneshot_wall = Vec::with_capacity(runs);
    let mut gpu_oneshot_cpu = Vec::with_capacity(runs);
    let mut gpu_warm_wall = Vec::with_capacity(runs);
    let mut gpu_warm_cpu = Vec::with_capacity(runs);

    let mut last_cpu = Vec::new();
    let mut last_gpu = None;

    for r in 0..runs {
        // Alternate execution order across iterations so thermal/load drift hits equally.
        if r % 2 == 0 {
            let c0 = sys::cpu_time_sec();
            let w0 = Instant::now();
            last_cpu = blocked_counts_cpu_reference(&scene.tris, &samples, rays);
            cpu_wall.push(w0.elapsed().as_secs_f64() * 1000.0);
            cpu_proc.push(sys::cpu_time_sec() - c0);

            let c1 = sys::cpu_time_sec();
            let w1 = Instant::now();
            let g1 = blocked_counts_with_uncertain(&scene.tris, &samples, rays, max_bytes)?;
            gpu_oneshot_wall.push(w1.elapsed().as_secs_f64() * 1000.0);
            gpu_oneshot_cpu.push(sys::cpu_time_sec() - c1);
            last_gpu = Some(g1);

            let c2 = sys::cpu_time_sec();
            let w2 = Instant::now();
            let _ = ao_scene.blocked_counts(&samples, rays, max_bytes)?;
            gpu_warm_wall.push(w2.elapsed().as_secs_f64() * 1000.0);
            gpu_warm_cpu.push(sys::cpu_time_sec() - c2);
        } else {
            let c2 = sys::cpu_time_sec();
            let w2 = Instant::now();
            let _ = ao_scene.blocked_counts(&samples, rays, max_bytes)?;
            gpu_warm_wall.push(w2.elapsed().as_secs_f64() * 1000.0);
            gpu_warm_cpu.push(sys::cpu_time_sec() - c2);

            let c1 = sys::cpu_time_sec();
            let w1 = Instant::now();
            let g1 = blocked_counts_with_uncertain(&scene.tris, &samples, rays, max_bytes)?;
            gpu_oneshot_wall.push(w1.elapsed().as_secs_f64() * 1000.0);
            gpu_oneshot_cpu.push(sys::cpu_time_sec() - c1);
            last_gpu = Some(g1);

            let c0 = sys::cpu_time_sec();
            let w0 = Instant::now();
            last_cpu = blocked_counts_cpu_reference(&scene.tris, &samples, rays);
            cpu_wall.push(w0.elapsed().as_secs_f64() * 1000.0);
            cpu_proc.push(sys::cpu_time_sec() - c0);
        }
    }

    let g = last_gpu.unwrap();
    let mut unc_flag = vec![false; samples.len()];
    for &ui in &g.uncertain {
        unc_flag[ui as usize] = true;
    }
    let mut max_diff_all = 0u32;
    let mut max_diff_certain = 0u32;
    let mut diff_count_all = 0usize;
    let mut diff_count_certain = 0usize;
    for i in 0..samples.len() {
        let d = last_cpu[i].abs_diff(g.counts[i]);
        if d > 0 {
            diff_count_all += 1;
            max_diff_all = max_diff_all.max(d);
            if !unc_flag[i] {
                diff_count_certain += 1;
                max_diff_certain = max_diff_certain.max(d);
            }
        }
    }

    // Measure exact CPU refinement cost of uncertain samples.
    let unc_samples: Vec<AoSample> = g.uncertain.iter().map(|&i| samples[i as usize]).collect();
    let cr0 = sys::cpu_time_sec();
    let wr0 = Instant::now();
    let _refined = if unc_samples.is_empty() {
        Vec::new()
    } else {
        blocked_counts_cpu_reference(&scene.tris, &unc_samples, rays)
    };
    let refine_wall_ms = wr0.elapsed().as_secs_f64() * 1000.0;
    let refine_cpu_s = sys::cpu_time_sec() - cr0;

    let cpu_w = median(cpu_wall);
    let cpu_c = median(cpu_proc);
    let g1_w = median(gpu_oneshot_wall);
    let g1_c = median(gpu_oneshot_cpu);
    let gw_w = median(gpu_warm_wall);
    let gw_c = median(gpu_warm_cpu);

    println!("| Path | Runs | Wall med (ms) | CPU med (s) | Wall speedup | CPU speedup | Peak Mem (MiB) | Output (B) |");
    println!("|---|---:|---:|---:|---:|---:|---:|---:|");
    println!(
        "| CPU exact f64 BVH | {runs} | {cpu_w:.1} | {cpu_c:.3} | 1.00x | 1.00x | {:.1} | {} |",
        sys::peak_ws_mib(),
        last_cpu.len() * 4
    );
    println!(
        "| GPU one-shot (BVH+up+run+rb) | {runs} | {g1_w:.1} | {g1_c:.3} | {:.2}x | {:.2}x | {:.1} | {} |",
        cpu_w / g1_w.max(0.001),
        cpu_c / g1_c.max(0.0001),
        sys::peak_ws_mib(),
        g.counts.len() * 4
    );
    println!(
        "| GPU warm AoScene (up+run+rb) | {runs} | {gw_w:.1} | {gw_c:.3} | {:.2}x | {:.2}x | {:.1} | {} |",
        cpu_w / gw_w.max(0.001),
        cpu_c / gw_c.max(0.0001),
        sys::peak_ws_mib(),
        g.counts.len() * 4
    );
    println!(
        "| GPU warm + exact refine | {runs} | {:.1} | {:.3} | {:.2}x | {:.2}x | {:.1} | {} |",
        gw_w + refine_wall_ms,
        gw_c + refine_cpu_s,
        cpu_w / (gw_w + refine_wall_ms).max(0.001),
        cpu_c / (gw_c + refine_cpu_s).max(0.0001),
        sys::peak_ws_mib(),
        g.counts.len() * 4
    );
    println!(
        "\nParity:\n  uncertain samples: {} / {} ({:.3}%)\n  diff count (all): {diff_count_all}, max_diff (all): {max_diff_all}\n  diff count (certain only): {diff_count_certain}, max_diff (certain only): {max_diff_certain}\n  uncertain refine cost: wall={refine_wall_ms:.1} ms, cpu={refine_cpu_s:.3} s",
        g.uncertain.len(),
        samples.len(),
        100.0 * g.uncertain.len() as f64 / samples.len() as f64
    );

    if let Some(dir) = out_dir {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let png_path = dir.join(format!("pump_ao_{grid}_cpu_gpu_diff.png"));
        save_comparison_png(&png_path, grid, &pixels, &last_cpu, &g.counts, &g.uncertain, rays)?;
        println!("Saved comparison PNG: {}", png_path.display());
    }

    Ok(())
}
