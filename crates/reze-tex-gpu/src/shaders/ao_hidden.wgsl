// Exact 40-ray (arbitrary `rays`) hemisphere AO occlusion shader matching
// `reze_atlas::mesh::hidden` and `reze_atlas::bvh::Tree::ray` (two-sided Möller-Trumbore,
// barycentric tolerance [-1e-6, 1+1e-6], dist in [0, reach]).
//
// Each output `u32` packs:
//   bits  0..30 = blocked ray count (0..=rays)
//   bit   31    = uncertain flag (1 if any non-definitively-blocked ray passed within the
//                 f32 rounding/grazing margin of a triangle edge, plane, t=0, t=reach, or
//                 exceeded the BVH traversal stack depth) so callers can re-evaluate only
//                 flagged samples in exact f64 on CPU.

const LEAF_BIT: u32 = 0x80000000u;
const UNCERTAIN_BIT: u32 = 0x80000000u;
const GOLDEN_ANGLE: f32 = 2.399963229728653;

struct AoUniforms {
    sample_count: u32,
    rays: u32,
    has_tris: u32,
    _pad: u32,
}

struct AoSampleGpu {
    o_reach: vec4<f32>,
    n_turn: vec4<f32>,
    x_eps: vec4<f32>,
    y_pad: vec4<f32>,
}

struct AoBvhNode {
    lo_a: vec4<f32>,
    hi_b: vec4<f32>,
}

struct AoBvhTri {
    p0: vec4<f32>,
    e1: vec4<f32>,
    e2: vec4<f32>,
}

@group(0) @binding(0) var<uniform> U: AoUniforms;
@group(0) @binding(1) var<storage, read> nodes: array<AoBvhNode>;
@group(0) @binding(2) var<storage, read> tris: array<AoBvhTri>;
@group(0) @binding(3) var<storage, read> samples: array<AoSampleGpu>;
@group(0) @binding(4) var<storage, read_write> out_counts: array<u32>;

fn aabb_hit_conservative(o: vec3<f32>, d: vec3<f32>, lo: vec3<f32>, hi: vec3<f32>, far: f32) -> bool {
    let extent = max(max(abs(lo), abs(hi)), abs(o));
    let pad = max(vec3<f32>(1e-5), extent * 4e-6);
    let blo = lo - pad;
    let bhi = hi + pad;
    var tmin = 0.0;
    var tmax = far + max(1e-5, far * 2e-5);

    if (abs(d.x) < 1e-8) {
        if (o.x < blo.x || o.x > bhi.x) {
            return false;
        }
    } else {
        let inv = 1.0 / d.x;
        let a = (blo.x - o.x) * inv;
        let b = (bhi.x - o.x) * inv;
        tmin = max(tmin, min(a, b));
        tmax = min(tmax, max(a, b));
    }

    if (abs(d.y) < 1e-8) {
        if (o.y < blo.y || o.y > bhi.y) {
            return false;
        }
    } else {
        let inv = 1.0 / d.y;
        let a = (blo.y - o.y) * inv;
        let b = (bhi.y - o.y) * inv;
        tmin = max(tmin, min(a, b));
        tmax = min(tmax, max(a, b));
    }

    if (abs(d.z) < 1e-8) {
        if (o.z < blo.z || o.z > bhi.z) {
            return false;
        }
    } else {
        let inv = 1.0 / d.z;
        let a = (blo.z - o.z) * inv;
        let b = (bhi.z - o.z) * inv;
        tmin = max(tmin, min(a, b));
        tmax = min(tmax, max(a, b));
    }

    return tmin <= tmax + 1e-5;
}

// Returns: 0 = definite miss, 1 = definite hit, 2 = uncertain miss, 3 = uncertain nominal hit.
fn ray_blocked_status(o: vec3<f32>, d: vec3<f32>, far: f32) -> u32 {
    if (U.has_tris == 0u) {
        return 0u;
    }
    let d_len = max(length(d), 1e-12);
    let t_eps = max(3e-5, far * 1e-4);
    var stack: array<u32, 48>;
    var sp: u32 = 1u;
    stack[0] = 0u;
    var maybe_hit = false;
    var nominal_hit = false;

    while (sp > 0u) {
        sp = sp - 1u;
        let ni = stack[sp];
        let node = nodes[ni];
        if (!aabb_hit_conservative(o, d, node.lo_a.xyz, node.hi_b.xyz, far)) {
            continue;
        }
        let a_bits = bitcast<u32>(node.lo_a.w);
        let b_bits = bitcast<u32>(node.hi_b.w);
        if ((b_bits & LEAF_BIT) != 0u) {
            let cnt = b_bits & (~LEAF_BIT);
            for (var i = 0u; i < cnt; i = i + 1u) {
                let tri = tris[a_bits + i];
                let p0 = tri.p0.xyz;
                let e1 = tri.e1.xyz;
                let e2 = tri.e2.xyz;
                let p = cross(d, e2);
                let det = dot(e1, p);
                let det_abs = abs(det);
                let e1_len = length(e1);
                let e2_len = length(e2);
                let area_scale = max(e1_len * e2_len * d_len, 1e-20);
                let s = o - p0;

                if (det_abs < max(1e-12, area_scale * 1e-5)) {
                    // Almost parallel or tiny triangle: mark uncertain only if ray origin is
                    // within a conservative slab of the triangle plane.
                    let nrm = cross(e1, e2);
                    let nrm_len = length(nrm);
                    let tri_extent = max(e1_len, e2_len);
                    let plane_d = select(0.0, abs(dot(s, nrm)) / nrm_len, nrm_len > 1e-20);
                    let origin_d = length(s);
                    if (plane_d <= max(1e-4, far * 2e-3) && origin_d <= far + tri_extent + 1e-4) {
                        maybe_hit = true;
                    }
                    continue;
                }

                let inv_det = 1.0 / det;
                let u = dot(s, p) * inv_det;
                let q = cross(s, e1);
                let v = dot(d, q) * inv_det;
                let dist = dot(e2, q) * inv_det;

                let rel_cond = clamp(area_scale / det_abs, 1.0, 400.0);
                let b_eps = 4e-5 * rel_cond;

                if (u < -1e-6 - b_eps || v < -1e-6 - b_eps || (u + v) > 1.0 + 1e-6 + b_eps
                    || dist < -t_eps || dist > far + t_eps) {
                    continue;
                }

                if (det_abs >= max(1e-10, area_scale * 5e-5)
                    && u >= -1e-6 + b_eps && v >= -1e-6 + b_eps && (u + v) <= 1.0 + 1e-6 - b_eps
                    && dist >= t_eps && dist <= far - t_eps) {
                    return 1u;
                }

                maybe_hit = true;
                if (det_abs >= 1e-14
                    && u >= -1e-6 && v >= -1e-6 && (u + v) <= 1.0 + 1e-6
                    && dist >= 0.0 && dist <= far) {
                    nominal_hit = true;
                }
            }
        } else {
            if (sp + 2u <= 48u) {
                stack[sp] = a_bits;
                stack[sp + 1u] = b_bits;
                sp = sp + 2u;
            } else {
                maybe_hit = true;
            }
        }
    }

    if (nominal_hit) {
        return 3u;
    }
    if (maybe_hit) {
        return 2u;
    }
    return 0u;
}

@compute @workgroup_size(64, 1, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let idx = gid.x;
    if (idx >= U.sample_count) {
        return;
    }
    let s = samples[idx];
    let o = s.o_reach.xyz;
    let reach = s.o_reach.w;
    let n = s.n_turn.xyz;
    let turn = s.n_turn.w;
    let x = s.x_eps.xyz;
    let y = s.y_pad.xyz;
    let rays = U.rays;

    if (rays == 0u || !(reach > 0.0)) {
        out_counts[idx] = 0u;
        return;
    }

    let inv_rays = 1.0 / f32(rays);
    var blocked: u32 = 0u;
    var uncertain: bool = false;

    for (var i = 0u; i < rays; i = i + 1u) {
        let r = sqrt((f32(i) + 0.5) * inv_rays);
        let a = f32(i) * GOLDEN_ANGLE + turn;
        let z = sqrt(max(1.0 - r * r, 0.0));
        let d = x * (r * cos(a)) + y * (r * sin(a)) + n * z;
        let st = ray_blocked_status(o, d, reach);
        if (st == 1u) {
            blocked = blocked + 1u;
        } else if (st == 3u) {
            blocked = blocked + 1u;
            uncertain = true;
        } else if (st == 2u) {
            uncertain = true;
        }
    }

    out_counts[idx] = blocked | select(0u, UNCERTAIN_BIT, uncertain);
}
