// Stage (a): 544x544 padded-tile UV bin-accelerated exact barycentric rasterizer
// with 4x rotated-grid supersampled coverage.

struct RasterUniforms {
    // [tx0, ty0, size, padded_dim]
    tile_rect: vec4<u32>,
    // [halo, mode (0 = Finish, 1 = Legacy), flags (bit1 = ssaa), grid_dim (128)]
    cfg: vec4<u32>,
}

@group(0) @binding(0) var<uniform> U: RasterUniforms;
@group(0) @binding(1) var<storage, read> render_tris: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> uv_bin_heads: array<u32>;
@group(0) @binding(3) var<storage, read> uv_bin_tris: array<u32>;
@group(0) @binding(4) var<storage, read_write> tile_hits: array<vec4<u32>>;

fn edge_fn(a: vec2<f32>, b: vec2<f32>, p: vec2<f32>) -> f32 {
    return (a.x - p.x) * (b.y - p.y) - (b.x - p.x) * (a.y - p.y);
}

@compute @workgroup_size(16, 16, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let padded = U.tile_rect.w;
    if (gid.x >= padded || gid.y >= padded) {
        return;
    }
    let out_idx = gid.y * padded + gid.x;
    let size = U.tile_rect.z;
    let halo = i32(U.cfg.x);
    let gx = i32(U.tile_rect.x) - halo + i32(gid.x);
    let gy = i32(U.tile_rect.y) - halo + i32(gid.y);
    if (gx < 0 || gy < 0 || gx >= i32(size) || gy >= i32(size)) {
        tile_hits[out_idx] = vec4<u32>(0xFFFFFFFFu, 0u, 0u, 0u);
        return;
    }

    let grid_dim = U.cfg.w;
    let bx = min((u32(gx) * grid_dim) / size, grid_dim - 1u);
    let by = min((u32(gy) * grid_dim) / size, grid_dim - 1u);
    let head_idx = (by * grid_dim + bx) * 2u;
    let start = uv_bin_heads[head_idx];
    let count = uv_bin_heads[head_idx + 1u];

    let sf = f32(size);
    let p = vec2<f32>(f32(gx) + 0.5, f32(gy) + 0.5);
    let near_limit = select(1.0, 0.02, U.cfg.y == 1u);

    var best_ti: u32 = 0xFFFFFFFFu;
    var best_b1: f32 = 0.0;
    var best_b2: f32 = 0.0;
    var best_near: f32 = near_limit;

    for (var i = 0u; i < count; i = i + 1u) {
        let ti = uv_bin_tris[start + i];
        let base = ti * 12u;
        let uv01 = render_tris[base + 8u];
        let uv2a = render_tris[base + 9u];
        if (uv2a.w == 0.0) {
            continue;
        }
        let t0 = uv01.xy * sf;
        let t1 = uv01.zw * sf;
        let t2 = uv2a.xy * sf;
        let area = (t1.x - t0.x) * (t2.y - t0.y) - (t2.x - t0.x) * (t1.y - t0.y);
        if (abs(area) < 1e-9) {
            continue;
        }
        // Match CPU finish.rs bounding-box clipping (1 px padding) so tiny corner triangles
        // cannot paint diagonal gutter texels outside their triangle's raster box.
        let x0 = max(floor(min(t0.x, min(t1.x, t2.x)) - 1.0), 0.0);
        let x1 = min(ceil(max(t0.x, max(t1.x, t2.x)) + 1.0), sf);
        let y0 = max(floor(min(t0.y, min(t1.y, t2.y)) - 1.0), 0.0);
        let y1 = min(ceil(max(t0.y, max(t1.y, t2.y)) + 1.0), sf);
        if (f32(gx) < x0 || f32(gx) >= x1 || f32(gy) < y0 || f32(gy) >= y1) {
            continue;
        }
        let inv_area = 1.0 / area;
        let b0 = edge_fn(t1, t2, p) * inv_area;
        let b1 = edge_fn(t2, t0, p) * inv_area;
        let b2 = 1.0 - b0 - b1;
        let outside = max(-min(b0, min(b1, b2)), 0.0);
        let near = outside * sqrt(abs(area));
        if (near < best_near) {
            best_near = near;
            best_ti = ti;
            best_b1 = b1;
            best_b2 = b2;
        }
    }

    var cov_word: u32 = 0u;
    if (best_ti != 0xFFFFFFFFu) {
        // Compute 4x rotated-grid supersampled coverage count (1..=4) for diagnostics/AA
        var ss_hits: u32 = 0u;
        let base = best_ti * 12u;
        let uv01 = render_tris[base + 8u];
        let uv2a = render_tris[base + 9u];
        let t0 = uv01.xy * sf;
        let t1 = uv01.zw * sf;
        let t2 = uv2a.xy * sf;
        let area = (t1.x - t0.x) * (t2.y - t0.y) - (t2.x - t0.x) * (t1.y - t0.y);
        let inv_a = 1.0 / area;
        let offs = array<vec2<f32>, 4>(
            vec2<f32>(-0.125, -0.375),
            vec2<f32>( 0.375, -0.125),
            vec2<f32>(-0.375,  0.125),
            vec2<f32>( 0.125,  0.375),
        );
        for (var s = 0u; s < 4u; s = s + 1u) {
            let sp = p + offs[s];
            let sb0 = edge_fn(t1, t2, sp) * inv_a;
            let sb1 = edge_fn(t2, t0, sp) * inv_a;
            let sb2 = 1.0 - sb0 - sb1;
            if (min(sb0, min(sb1, sb2)) >= 0.0) {
                ss_hits = ss_hits + 1u;
            }
        }
        cov_word = max(ss_hits, 1u);
    }

    tile_hits[out_idx] = vec4<u32>(
        best_ti,
        bitcast<u32>(best_b1),
        bitcast<u32>(best_b2),
        cov_word,
    );
}
