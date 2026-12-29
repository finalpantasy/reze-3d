//! Batch Vulkan compute AO occlusion API matching `reze_atlas::mesh::hidden`
//! and `reze_atlas::bvh::Tree::ray` exactly.
//!
//! Features:
//! - Public `AoSample { p, n, reach, turn }` matching `mesh::hidden`.
//! - Reusable `AoScene` handle so callers baking multiple sheets/patches avoid
//!   rebuilding or re-uploading the BVH per call.
//! - Pre-allocation `max_bytes` budget enforcement (refuses cleanly before any
//!   device allocation when the scene or minimum sample chunk exceeds budget).
//! - Automatic sample chunking when a large batch would exceed `max_bytes`.
//! - Per-sample conservative uncertainty flag (`AoBatchResult::uncertain`) for
//!   optional exact `f64` CPU refinement on grazing rays.
//! - Scene-center `f64` origin shift before `f32` packing to preserve precision.
//! - Zero hidden CPU fallback inside GPU methods; absent/busy/unsupported Vulkan
//!   or over-budget conditions return `Err(String)`.

use crate::bvh_uv::BVH_LEAF_BIT;
use crate::context::GpuBakeContext;
use bytemuck::{Pod, Zeroable};
use rayon::prelude::*;
use std::f64::consts::TAU;
use std::sync::{mpsc, Arc};

const UNCERTAIN_BIT: u32 = 0x8000_0000;
const LEAF_MAX_TRIS: usize = 6;
const MIN_CHUNK_SAMPLES: usize = 256;

/// One hemisphere AO query sample matching `reze_atlas::mesh::hidden`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AoSample {
    pub p: [f64; 3],
    pub n: [f64; 3],
    pub reach: f64,
    pub turn: f64,
}

/// Output of a GPU batch AO query.
///
/// - `counts[i]`: blocked ray count (`0..=rays`) for `samples[i]`.
/// - `uncertain`: ascending indices `i` where at least one non-definitively-hit ray
///   passed near a triangle edge, grazing angle, `t = 0`, `t = reach`, or exceeded
///   the BVH traversal stack depth. Re-evaluating only those indices in exact `f64`
///   on the CPU yields bit-exact agreement with `reze_atlas::mesh::hidden`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AoBatchResult {
    pub counts: Vec<u32>,
    pub uncertain: Vec<u32>,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct AoUniforms {
    sample_count: u32,
    rays: u32,
    has_tris: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct AoSampleGpu {
    o_reach: [f32; 4],
    n_turn: [f32; 4],
    x_eps: [f32; 4],
    y_pad: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct AoBvhNode {
    lo_a: [f32; 4],
    hi_b: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct AoBvhTri {
    p0: [f32; 4],
    e1: [f32; 4],
    e2: [f32; 4],
}

/// Conservative upper-bound GPU byte estimate for an `AoScene` with `tri_count` triangles
/// (before building the BVH or allocating any Vulkan buffers).
pub fn estimate_ao_scene_bytes(tri_count: usize) -> u64 {
    let tris = tri_count.max(1) as u64;
    // Median-split tree with leaf <= 6 has at most ~2 * ceil(tris / 3) nodes, bounded safely by tris.
    let est_nodes = tris.saturating_mul(2).max(1);
    let node_bytes = est_nodes
        .saturating_mul(std::mem::size_of::<AoBvhNode>() as u64)
        .max(64);
    let tri_bytes = tris
        .saturating_mul(std::mem::size_of::<AoBvhTri>() as u64)
        .max(64);
    node_bytes.saturating_add(tri_bytes).saturating_add(64)
}

/// Conservative upper-bound GPU byte estimate for a one-shot `blocked_counts` call.
pub fn estimate_ao_batch_bytes(tri_count: usize, sample_count: usize) -> u64 {
    let scene = estimate_ao_scene_bytes(tri_count);
    let s = sample_count.max(1) as u64;
    let sample_bytes = s.saturating_mul(std::mem::size_of::<AoSampleGpu>() as u64);
    // Input samples + GPU output u32 + staging readback u32
    let out_bytes = s.saturating_mul(8);
    scene.saturating_add(sample_bytes).saturating_add(out_bytes)
}

/// Reusable Vulkan BVH scene handle for batch `hidden()` AO queries.
pub struct AoScene {
    ctx: Arc<GpuBakeContext>,
    shift: [f64; 3],
    has_tris: bool,
    nodes_buf: wgpu::Buffer,
    tris_buf: wgpu::Buffer,
    scene_bytes: u64,
}

impl Drop for AoScene {
    fn drop(&mut self) {
        self.nodes_buf.destroy();
        self.tris_buf.destroy();
    }
}

#[inline]
fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Matches `glam::DVec3::any_orthonormal_pair` (Duff et al. 2017).
#[inline]
fn any_orthonormal_pair(n: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let sign = 1.0f64.copysign(n[2]);
    let a = -1.0 / (sign + n[2]);
    let b = n[0] * n[1] * a;
    (
        [1.0 + sign * n[0] * n[0] * a, sign * b, -sign * n[0]],
        [b, sign + n[1] * n[1] * a, -n[1]],
    )
}

fn build_ao_bvh(triangles: &[[[f64; 3]; 3]]) -> ([f64; 3], bool, Vec<AoBvhNode>, Vec<AoBvhTri>) {
    if triangles.is_empty() {
        return (
            [0.0; 3],
            false,
            vec![AoBvhNode {
                lo_a: [0.0, 0.0, 0.0, f32::from_bits(0)],
                hi_b: [0.0, 0.0, 0.0, f32::from_bits(BVH_LEAF_BIT)],
            }],
            vec![AoBvhTri::zeroed()],
        );
    }

    // Filter degenerate triangles identically to `reze_atlas::bvh::Tree::ray` (`det.abs() < 1e-14`)
    // and compute scene bounds in f64 to center coordinates before converting to f32.
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    let mut valid: Vec<[[f64; 3]; 3]> = Vec::with_capacity(triangles.len());
    for &tri in triangles {
        let e1 = sub3(tri[1], tri[0]);
        let e2 = sub3(tri[2], tri[0]);
        let area_v = cross3(e1, e2);
        if dot3(area_v, area_v) <= 0.0 || !tri.iter().flatten().all(|x| x.is_finite()) {
            continue;
        }
        for p in tri {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        valid.push(tri);
    }

    if valid.is_empty() {
        return (
            [0.0; 3],
            false,
            vec![AoBvhNode {
                lo_a: [0.0, 0.0, 0.0, f32::from_bits(0)],
                hi_b: [0.0, 0.0, 0.0, f32::from_bits(BVH_LEAF_BIT)],
            }],
            vec![AoBvhTri::zeroed()],
        );
    }

    let shift = [
        0.5 * (lo[0] + hi[0]),
        0.5 * (lo[1] + hi[1]),
        0.5 * (lo[2] + hi[2]),
    ];

    let mut nodes = Vec::with_capacity((valid.len() / 2) + 4);
    nodes.push(AoBvhNode::zeroed());
    split_ao_bvh(&mut nodes, 0, &mut valid, 0, shift);

    let tris: Vec<AoBvhTri> = valid
        .into_iter()
        .map(|tri| {
            let p0 = sub3(tri[0], shift);
            let e1 = sub3(tri[1], tri[0]);
            let e2 = sub3(tri[2], tri[0]);
            AoBvhTri {
                p0: [p0[0] as f32, p0[1] as f32, p0[2] as f32, 0.0],
                e1: [e1[0] as f32, e1[1] as f32, e1[2] as f32, 0.0],
                e2: [e2[0] as f32, e2[1] as f32, e2[2] as f32, 0.0],
            }
        })
        .collect();

    (shift, true, nodes, tris)
}

fn split_ao_bvh(
    nodes: &mut Vec<AoBvhNode>,
    at: usize,
    work: &mut [[[f64; 3]; 3]],
    base: u32,
    shift: [f64; 3],
) {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    let mut clo = [f64::INFINITY; 3];
    let mut chi = [f64::NEG_INFINITY; 3];

    for tri in work.iter() {
        for k in 0..3 {
            let mut sum = 0.0;
            for p in tri {
                let v = p[k] - shift[k];
                lo[k] = lo[k].min(v);
                hi[k] = hi[k].max(v);
                sum += v;
            }
            clo[k] = clo[k].min(sum);
            chi[k] = chi[k].max(sum);
        }
    }

    if work.len() <= LEAF_MAX_TRIS {
        nodes[at] = AoBvhNode {
            lo_a: [lo[0] as f32, lo[1] as f32, lo[2] as f32, f32::from_bits(base)],
            hi_b: [
                hi[0] as f32,
                hi[1] as f32,
                hi[2] as f32,
                f32::from_bits((work.len() as u32) | BVH_LEAF_BIT),
            ],
        };
        return;
    }

    let axis = (0..3)
        .max_by(|&a, &b| (chi[a] - clo[a]).total_cmp(&(chi[b] - clo[b])))
        .unwrap_or(0);
    let mid = work.len() / 2;
    work.select_nth_unstable_by(mid, |a, b| {
        let ca = a[0][axis] + a[1][axis] + a[2][axis];
        let cb = b[0][axis] + b[1][axis] + b[2][axis];
        ca.total_cmp(&cb)
    });

    let left_id = nodes.len() as u32;
    let right_id = left_id + 1;
    nodes.push(AoBvhNode::zeroed());
    nodes.push(AoBvhNode::zeroed());

    nodes[at] = AoBvhNode {
        lo_a: [lo[0] as f32, lo[1] as f32, lo[2] as f32, f32::from_bits(left_id)],
        hi_b: [hi[0] as f32, hi[1] as f32, hi[2] as f32, f32::from_bits(right_id)],
    };

    let (left, right) = work.split_at_mut(mid);
    split_ao_bvh(nodes, left_id as usize, left, base, shift);
    split_ao_bvh(nodes, right_id as usize, right, base + mid as u32, shift);
}

fn pack_sample_gpu(s: &AoSample, shift: [f64; 3]) -> AoSampleGpu {
    let off = (s.reach * 0.004).max(2e-4);
    let ox = (s.p[0] + s.n[0] * off) - shift[0];
    let oy = (s.p[1] + s.n[1] * off) - shift[1];
    let oz = (s.p[2] + s.n[2] * off) - shift[2];
    let (x, y) = any_orthonormal_pair(s.n);
    let turn = s.turn.rem_euclid(TAU);
    AoSampleGpu {
        o_reach: [ox as f32, oy as f32, oz as f32, s.reach as f32],
        n_turn: [s.n[0] as f32, s.n[1] as f32, s.n[2] as f32, turn as f32],
        x_eps: [x[0] as f32, x[1] as f32, x[2] as f32, 0.0],
        y_pad: [y[0] as f32, y[1] as f32, y[2] as f32, 0.0],
    }
}

impl AoScene {
    /// Builds and uploads a reusable Vulkan BVH for `triangles`.
    /// Checks `max_bytes` against exact buffer sizes **before** allocating on the GPU.
    /// Fails cleanly with `Err(String)` if over budget or if Vulkan fails; zero CPU fallback.
    pub fn new(
        ctx: Arc<GpuBakeContext>,
        triangles: &[[[f64; 3]; 3]],
        max_bytes: u64,
    ) -> Result<Self, String> {
        let pre_est = estimate_ao_scene_bytes(triangles.len());
        if max_bytes == 0 || pre_est > max_bytes {
            // Refine estimate only if triangles is non-empty and pre_est is slightly above?
            // No: enforce strictly before building/allocating!Wait: if pre_est fails because
            // node estimate is 2*tris (actual is ~tris/3), check exact BVH size only if budget
            // could plausibly hold the triangle buffer itself!
            let min_tri_bytes = (triangles.len().max(1) as u64)
                .saturating_mul(std::mem::size_of::<AoBvhTri>() as u64)
                .max(64)
                .saturating_add(64);
            if max_bytes == 0 || min_tri_bytes > max_bytes {
                return Err(format!(
                    "AO scene exceeds max_bytes budget (minimum {min_tri_bytes} B > {max_bytes} B)"
                ));
            }
        }

        let (shift, has_tris, nodes, tris) = build_ao_bvh(triangles);
        let node_bytes = (nodes.len() * std::mem::size_of::<AoBvhNode>())
            .max(64)
            .next_multiple_of(16) as u64;
        let tri_bytes = (tris.len() * std::mem::size_of::<AoBvhTri>())
            .max(64)
            .next_multiple_of(16) as u64;
        let scene_bytes = node_bytes.saturating_add(tri_bytes);

        if scene_bytes > max_bytes {
            return Err(format!(
                "AO scene exceeds max_bytes budget ({scene_bytes} B > {max_bytes} B)"
            ));
        }

        // Ensure AO pipeline compiles cleanly before uploading scene buffers.
        let _ = ctx.ao_pipeline()?;

        let (nodes_buf, b0) = ctx
            .upload_ao_buffer("ao_bvh_nodes", bytemuck::cast_slice(&nodes))
            .map_err(|e| e.to_string())?;
        let (tris_buf, b1) = match ctx.upload_ao_buffer("ao_bvh_tris", bytemuck::cast_slice(&tris)) {
            Ok(v) => v,
            Err(e) => {
                nodes_buf.destroy();
                return Err(e.to_string());
            }
        };

        Ok(Self {
            ctx,
            shift,
            has_tris,
            nodes_buf,
            tris_buf,
            scene_bytes: (b0 as u64).saturating_add(b1 as u64),
        })
    }

    pub fn scene_bytes(&self) -> u64 {
        self.scene_bytes
    }

    /// Evaluates `samples` against this scene on Vulkan, automatically chunking so total
    /// resident GPU bytes (`scene_bytes + chunk_bytes`) never exceed `max_bytes`.
    /// Never falls back to CPU on error.
    pub fn blocked_counts(
        &self,
        samples: &[AoSample],
        rays: u32,
        max_bytes: u64,
    ) -> Result<AoBatchResult, String> {
        let u_bytes = std::mem::size_of::<AoUniforms>().max(64).next_multiple_of(16) as u64;
        let base_bytes = self.scene_bytes.saturating_add(u_bytes);
        if base_bytes > max_bytes {
            return Err(format!(
                "AO batch exceeds max_bytes budget (scene+uniforms {base_bytes} B > {max_bytes} B)"
            ));
        }
        if samples.is_empty() || rays == 0 {
            return Ok(AoBatchResult {
                counts: vec![0u32; samples.len()],
                uncertain: Vec::new(),
            });
        }

        // Per-sample bytes: AoSampleGpu (64B) + output u32 (4B) + staging u32 (4B) = 72B.
        const BYTES_PER_SAMPLE: u64 = 72;
        let avail = max_bytes - base_bytes;
        let max_chunk_by_budget = (avail / BYTES_PER_SAMPLE) as usize;
        if max_chunk_by_budget == 0 {
            return Err(format!(
                "AO batch exceeds max_bytes budget (only {avail} B free for samples, need >= {BYTES_PER_SAMPLE} B)"
            ));
        }
        let chunk_cap = max_chunk_by_budget.min(524_288).max(1);
        // Keep device storage alignment healthy when budget allows.
        let chunk_len = if samples.len() <= chunk_cap {
            samples.len()
        } else {
            chunk_cap.max(MIN_CHUNK_SAMPLES.min(max_chunk_by_budget))
        };

        let (bgl, pipe) = self.ctx.ao_pipeline()?;
        let device = self.ctx.device();
        let queue = self.ctx.queue();

        let sample_alloc = (chunk_len * std::mem::size_of::<AoSampleGpu>())
            .max(64)
            .next_multiple_of(16) as u64;
        let out_alloc = (chunk_len * 4).max(64).next_multiple_of(16) as u64;
        let needed_total = base_bytes
            .saturating_add(sample_alloc)
            .saturating_add(out_alloc.saturating_mul(2));
        if needed_total > max_bytes {
            return Err(format!(
                "AO batch aligned buffers exceed max_bytes budget ({needed_total} B > {max_bytes} B)"
            ));
        }

        use wgpu::BufferUsages as U;
        let ubuf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ao_uniforms"),
            size: u_bytes,
            usage: U::UNIFORM | U::COPY_DST,
            mapped_at_creation: false,
        });
        let samples_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ao_samples"),
            size: sample_alloc,
            usage: U::STORAGE | U::COPY_DST,
            mapped_at_creation: false,
        });
        let out_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ao_out_counts"),
            size: out_alloc,
            usage: U::STORAGE | U::COPY_SRC,
            mapped_at_creation: false,
        });
        let stage_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ao_stage_counts"),
            size: out_alloc,
            usage: U::COPY_DST | U::MAP_READ,
            mapped_at_creation: false,
        });

        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ao_bg"),
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: ubuf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.nodes_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.tris_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: samples_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: out_buf.as_entire_binding(),
                },
            ],
        });

        let mut counts = Vec::with_capacity(samples.len());
        let mut uncertain = Vec::new();
        let mut packed: Vec<AoSampleGpu> = Vec::with_capacity(chunk_len);

        let result: Result<(), String> = (|| {
            for (chunk_idx, slice) in samples.chunks(chunk_len).enumerate() {
                let global_base = chunk_idx * chunk_len;
                let n = slice.len();
                packed.clear();
                let shift = self.shift;
                packed.par_extend(slice.par_iter().map(|s| pack_sample_gpu(s, shift)));

                let u = AoUniforms {
                    sample_count: n as u32,
                    rays,
                    has_tris: u32::from(self.has_tris),
                    _pad: 0,
                };
                queue.write_buffer(&ubuf, 0, bytemuck::bytes_of(&u));
                queue.write_buffer(&samples_buf, 0, bytemuck::cast_slice(&packed));

                let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("ao_enc"),
                });
                {
                    let mut cpass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                        label: Some("ao_hidden"),
                        timestamp_writes: None,
                    });
                    cpass.set_pipeline(&pipe);
                    cpass.set_bind_group(0, &bg, &[]);
                    cpass.dispatch_workgroups((n as u32).div_ceil(64), 1, 1);
                }
                let copy_bytes = (n * 4) as u64;
                enc.copy_buffer_to_buffer(&out_buf, 0, &stage_buf, 0, copy_bytes);
                let sub_idx = queue.submit([enc.finish()]);

                let (tx, rx) = mpsc::channel();
                stage_buf
                    .slice(..copy_bytes)
                    .map_async(wgpu::MapMode::Read, move |res| {
                        let _ = tx.send(res.is_ok());
                    });

                device
                    .poll(wgpu::PollType::Wait {
                        submission_index: Some(sub_idx),
                        timeout: Some(std::time::Duration::from_secs(30)),
                    })
                    .map_err(|e| format!("Vulkan AO poll failed: {e}"))?;

                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
                loop {
                    let _ = device.poll(wgpu::PollType::Poll);
                    self.ctx.check_health_str()?;
                    match rx.recv_timeout(std::time::Duration::from_micros(250)) {
                        Ok(true) => break,
                        Ok(false) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                            return Err("failed to map AO readback buffer from Vulkan device".into());
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if std::time::Instant::now() >= deadline {
                                return Err("timed out waiting for Vulkan AO readback mapping".into());
                            }
                        }
                    }
                }

                {
                    let view = stage_buf
                        .slice(..copy_bytes)
                        .get_mapped_range()
                        .map_err(|e| format!("failed to read mapped AO buffer: {e}"))?;
                    let raw: &[u32] = bytemuck::cast_slice(&view);
                    for (local_i, &word) in raw.iter().enumerate() {
                        if (word & UNCERTAIN_BIT) != 0 {
                            uncertain.push((global_base + local_i) as u32);
                        }
                        counts.push(word & !UNCERTAIN_BIT);
                    }
                }
                stage_buf.unmap();
            }
            self.ctx.check_health_str()?;
            Ok(())
        })();

        ubuf.destroy();
        samples_buf.destroy();
        out_buf.destroy();
        stage_buf.destroy();

        result?;
        Ok(AoBatchResult { counts, uncertain })
    }
}

/// One-shot batch AO occlusion query returning `(counts, uncertain)` using Vulkan only.
/// Checks `max_bytes` before device allocations. No hidden CPU fallback.
pub fn blocked_counts_with_uncertain(
    triangles: &[[[f64; 3]; 3]],
    samples: &[AoSample],
    rays: u32,
    max_bytes: u64,
) -> Result<AoBatchResult, String> {
    let min_scene = (triangles.len().max(1) as u64)
        .saturating_mul(std::mem::size_of::<AoBvhTri>() as u64)
        .max(64)
        .saturating_add(64);
    if max_bytes == 0 || min_scene > max_bytes {
        return Err(format!(
            "AO budget too small before Vulkan init (minimum {min_scene} B > {max_bytes} B)"
        ));
    }
    let ctx = GpuBakeContext::shared()?;
    let scene = AoScene::new(ctx, triangles, max_bytes)?;
    scene.blocked_counts(samples, rays, max_bytes)
}

/// Occlusion for a batch of points, in one call.
/// Checks `max_bytes` before device allocations. No hidden CPU fallback.
pub fn blocked_counts(
    triangles: &[[[f64; 3]; 3]],
    samples: &[AoSample],
    rays: u32,
    max_bytes: u64,
) -> Result<Vec<u32>, String> {
    Ok(blocked_counts_with_uncertain(triangles, samples, rays, max_bytes)?.counts)
}

/// Exact `f64` CPU reference matching `reze_atlas::bvh::Tree::ray` and `reze_atlas::mesh::hidden`
/// line-for-line. Provided strictly for parity verification, benchmarks, and optional caller-side
/// refinement of `AoBatchResult::uncertain` — NEVER invoked as a hidden fallback.
pub fn blocked_counts_cpu_reference(
    triangles: &[[[f64; 3]; 3]],
    samples: &[AoSample],
    rays: u32,
) -> Vec<u32> {
    let tree = RefTree::new(triangles);
    samples
        .par_iter()
        .map(|s| tree.hidden_count(s.p, s.n, s.reach, rays, s.turn))
        .collect()
}

struct RefNode {
    lo: [f64; 3],
    hi: [f64; 3],
    first: u32,
    count: u32,
}

struct RefTree {
    nodes: Vec<RefNode>,
    tris: Vec<[[f64; 3]; 3]>,
}

impl RefTree {
    fn new(triangles: &[[[f64; 3]; 3]]) -> Self {
        let tris = triangles.to_vec();
        let mut t = Self {
            nodes: Vec::new(),
            tris,
        };
        if !t.tris.is_empty() {
            let n = t.tris.len();
            t.build(0, n);
        }
        t
    }

    fn build(&mut self, from: usize, to: usize) {
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for tri in &self.tris[from..to] {
            for p in tri {
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
        }
        let at = self.nodes.len();
        self.nodes.push(RefNode {
            lo,
            hi,
            first: from as u32,
            count: (to - from) as u32,
        });
        if to - from <= 4 {
            return;
        }
        let d = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
        let axis = if d[0] >= d[1] && d[0] >= d[2] {
            0
        } else if d[1] >= d[2] {
            1
        } else {
            2
        };
        let mid = (from + to) / 2;
        self.tris[from..to].select_nth_unstable_by(mid - from, |a, b| {
            let ca = a[0][axis] + a[1][axis] + a[2][axis];
            let cb = b[0][axis] + b[1][axis] + b[2][axis];
            ca.total_cmp(&cb)
        });
        self.build(from, mid);
        self.nodes[at].first = self.nodes.len() as u32;
        self.nodes[at].count = 0;
        self.build(mid, to);
    }

    fn blocked(&self, o: [f64; 3], d: [f64; 3], far: f64) -> bool {
        if self.nodes.is_empty() {
            return false;
        }
        let inv = [1.0 / d[0], 1.0 / d[1], 1.0 / d[2]];
        let mut stack = [0u32; 64];
        let mut sp = 1usize;
        while sp > 0 {
            sp -= 1;
            let i = stack[sp];
            let n = &self.nodes[i as usize];
            let a = [
                (n.lo[0] - o[0]) * inv[0],
                (n.lo[1] - o[1]) * inv[1],
                (n.lo[2] - o[2]) * inv[2],
            ];
            let b = [
                (n.hi[0] - o[0]) * inv[0],
                (n.hi[1] - o[1]) * inv[1],
                (n.hi[2] - o[2]) * inv[2],
            ];
            let enter = a[0].min(b[0]).max(a[1].min(b[1])).max(a[2].min(b[2])).max(0.0);
            let leave = a[0].max(b[0]).min(a[1].max(b[1])).min(a[2].max(b[2]));
            if enter > leave + 1e-9 || enter > far {
                continue;
            }
            if n.count == 0 {
                if sp + 2 <= stack.len() {
                    stack[sp] = i + 1;
                    stack[sp + 1] = n.first;
                    sp += 2;
                    continue;
                }
                return self.blocked_vec(o, d, far);
            }
            for tri in &self.tris[n.first as usize..(n.first + n.count) as usize] {
                let e1 = sub3(tri[1], tri[0]);
                let e2 = sub3(tri[2], tri[0]);
                let p = cross3(d, e2);
                let det = dot3(e1, p);
                if det.abs() < 1e-14 {
                    continue;
                }
                let s = sub3(o, tri[0]);
                let u = dot3(s, p) / det;
                let q = cross3(s, e1);
                let v = dot3(d, q) / det;
                let dist = dot3(e2, q) / det;
                if u >= -1e-6 && v >= -1e-6 && u + v <= 1.0 + 1e-6 && dist >= 0.0 && dist <= far {
                    return true;
                }
            }
        }
        false
    }

    fn blocked_vec(&self, o: [f64; 3], d: [f64; 3], far: f64) -> bool {
        let inv = [1.0 / d[0], 1.0 / d[1], 1.0 / d[2]];
        let mut stack = Vec::with_capacity(32);
        stack.push(0u32);
        while let Some(i) = stack.pop() {
            let n = &self.nodes[i as usize];
            let a = [
                (n.lo[0] - o[0]) * inv[0],
                (n.lo[1] - o[1]) * inv[1],
                (n.lo[2] - o[2]) * inv[2],
            ];
            let b = [
                (n.hi[0] - o[0]) * inv[0],
                (n.hi[1] - o[1]) * inv[1],
                (n.hi[2] - o[2]) * inv[2],
            ];
            let enter = a[0].min(b[0]).max(a[1].min(b[1])).max(a[2].min(b[2])).max(0.0);
            let leave = a[0].max(b[0]).min(a[1].max(b[1])).min(a[2].max(b[2]));
            if enter > leave + 1e-9 || enter > far {
                continue;
            }
            if n.count == 0 {
                stack.push(i + 1);
                stack.push(n.first);
                continue;
            }
            for tri in &self.tris[n.first as usize..(n.first + n.count) as usize] {
                let e1 = sub3(tri[1], tri[0]);
                let e2 = sub3(tri[2], tri[0]);
                let p = cross3(d, e2);
                let det = dot3(e1, p);
                if det.abs() < 1e-14 {
                    continue;
                }
                let s = sub3(o, tri[0]);
                let u = dot3(s, p) / det;
                let q = cross3(s, e1);
                let v = dot3(d, q) / det;
                let dist = dot3(e2, q) / det;
                if u >= -1e-6 && v >= -1e-6 && u + v <= 1.0 + 1e-6 && dist >= 0.0 && dist <= far {
                    return true;
                }
            }
        }
        false
    }

    fn hidden_count(&self, p: [f64; 3], n: [f64; 3], reach: f64, rays: u32, turn: f64) -> u32 {
        let (x, y) = any_orthonormal_pair(n);
        let off = (reach * 0.004).max(2e-4);
        let o = [p[0] + n[0] * off, p[1] + n[1] * off, p[2] + n[2] * off];
        let mut blocked = 0u32;
        for i in 0..rays {
            let r = ((i as f64 + 0.5) / rays as f64).sqrt();
            let a = i as f64 * 2.399963229728653 + turn;
            let (sa, ca) = a.sin_cos();
            let nz = (1.0 - r * r).sqrt();
            let d = [
                x[0] * (r * ca) + y[0] * (r * sa) + n[0] * nz,
                x[1] * (r * ca) + y[1] * (r * sa) + n[1] * nz,
                x[2] * (r * ca) + y[2] * (r * sa) + n[2] * nz,
            ];
            blocked += self.blocked(o, d, reach) as u32;
        }
        blocked
    }
}
