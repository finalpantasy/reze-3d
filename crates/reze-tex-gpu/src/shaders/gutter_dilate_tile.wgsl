// Stage (d): Tile-border-aware 6-pass priority dilation (matching `finish.rs`)
// + Jump-Flooding Algorithm (JFA) gutter dilation + 512x512 interior tile crop.

struct DilateUniforms {
    // [tx0, ty0, size, padded_dim]
    tile_rect: vec4<u32>,
    // [halo, tile_w, tile_h, step_or_max_dist]
    cfg: vec4<u32>,
}

@group(0) @binding(0) var<uniform> U: DilateUniforms;
@group(0) @binding(1) var<storage, read> src_pbr: array<u32>;
@group(0) @binding(2) var<storage, read_write> dst_pbr: array<u32>;
@group(0) @binding(3) var<storage, read> src_jfa: array<u32>;
@group(0) @binding(4) var<storage, read_write> dst_jfa: array<u32>;

fn in_global_bounds(lx: i32, ly: i32) -> bool {
    let padded = i32(U.tile_rect.w);
    if (lx < 0 || ly < 0 || lx >= padded || ly >= padded) {
        return false;
    }
    let halo = i32(U.cfg.x);
    let size = i32(U.tile_rect.z);
    let gx = i32(U.tile_rect.x) - halo + lx;
    let gy = i32(U.tile_rect.y) - halo + ly;
    return gx >= 0 && gy >= 0 && gx < size && gy < size;
}

// Exact 1-step of `finish.rs`'s 4-neighbor priority growth:
// `[(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)]`.
// Running 6 passes inside the 16-pixel halo produces bit-identical results across tile borders.
@compute @workgroup_size(16, 16, 1)
fn dilate_step_4n(@builtin(global_invocation_id) gid: vec3<u32>) {
    let padded = U.tile_rect.w;
    if (gid.x >= padded || gid.y >= padded) {
        return;
    }
    let idx = gid.y * padded + gid.x;
    let base = idx * 3u;
    let w0 = src_pbr[base];
    if ((w0 >> 24u) != 0u || !in_global_bounds(i32(gid.x), i32(gid.y))) {
        dst_pbr[base] = w0;
        dst_pbr[base + 1u] = src_pbr[base + 1u];
        dst_pbr[base + 2u] = src_pbr[base + 2u];
        return;
    }

    let lx = i32(gid.x);
    let ly = i32(gid.y);
    let dirs = array<vec2<i32>, 4>(
        vec2<i32>(-1,  0),
        vec2<i32>( 1,  0),
        vec2<i32>( 0, -1),
        vec2<i32>( 0,  1),
    );
    for (var d = 0u; d < 4u; d = d + 1u) {
        let nx = lx + dirs[d].x;
        let ny = ly + dirs[d].y;
        if (in_global_bounds(nx, ny)) {
            let nb = (u32(ny) * padded + u32(nx)) * 3u;
            let nw0 = src_pbr[nb];
            if ((nw0 >> 24u) != 0u) {
                dst_pbr[base] = nw0;
                dst_pbr[base + 1u] = src_pbr[nb + 1u];
                dst_pbr[base + 2u] = src_pbr[nb + 2u];
                return;
            }
        }
    }

    dst_pbr[base] = 0u;
    dst_pbr[base + 1u] = 0u;
    dst_pbr[base + 2u] = 0u;
}

// Tile-border-aware Jump-Flooding Algorithm (JFA) seed init.
@compute @workgroup_size(16, 16, 1)
fn jfa_init(@builtin(global_invocation_id) gid: vec3<u32>) {
    let padded = U.tile_rect.w;
    if (gid.x >= padded || gid.y >= padded) {
        return;
    }
    let idx = gid.y * padded + gid.x;
    let covered = (src_pbr[idx * 3u] >> 24u) != 0u && in_global_bounds(i32(gid.x), i32(gid.y));
    if (covered) {
        dst_jfa[idx] = (gid.y << 16u) | gid.x;
    } else {
        dst_jfa[idx] = 0xFFFFFFFFu;
    }
}

// Tile-border-aware JFA step (`step_size` in `U.cfg.w`).
@compute @workgroup_size(16, 16, 1)
fn jfa_step(@builtin(global_invocation_id) gid: vec3<u32>) {
    let padded = U.tile_rect.w;
    if (gid.x >= padded || gid.y >= padded) {
        return;
    }
    let idx = gid.y * padded + gid.x;
    let lx = i32(gid.x);
    let ly = i32(gid.y);
    if (!in_global_bounds(lx, ly)) {
        dst_jfa[idx] = 0xFFFFFFFFu;
        return;
    }
    let step = i32(U.cfg.w);
    var best_seed = src_jfa[idx];
    var best_d2: i32 = 0x3FFFFFFF;
    if (best_seed != 0xFFFFFFFFu) {
        let sx = i32(best_seed & 0xFFFFu);
        let sy = i32(best_seed >> 16u);
        let dx = lx - sx;
        let dy = ly - sy;
        best_d2 = dx * dx + dy * dy;
    }
    for (var oy = -1; oy <= 1; oy = oy + 1) {
        for (var ox = -1; ox <= 1; ox = ox + 1) {
            if (ox == 0 && oy == 0) {
                continue;
            }
            let nx = lx + ox * step;
            let ny = ly + oy * step;
            if (in_global_bounds(nx, ny)) {
                let cand = src_jfa[u32(ny) * padded + u32(nx)];
                if (cand != 0xFFFFFFFFu) {
                    let sx = i32(cand & 0xFFFFu);
                    let sy = i32(cand >> 16u);
                    let dx = lx - sx;
                    let dy = ly - sy;
                    let d2 = dx * dx + dy * dy;
                    if (d2 < best_d2) {
                        best_d2 = d2;
                        best_seed = cand;
                    }
                }
            }
        }
    }
    dst_jfa[idx] = best_seed;
}

// Applies JFA seeds within `max_dist` (`U.cfg.w`) into `dst_pbr`.
@compute @workgroup_size(16, 16, 1)
fn jfa_apply(@builtin(global_invocation_id) gid: vec3<u32>) {
    let padded = U.tile_rect.w;
    if (gid.x >= padded || gid.y >= padded) {
        return;
    }
    let idx = gid.y * padded + gid.x;
    let base = idx * 3u;
    let w0 = src_pbr[base];
    if ((w0 >> 24u) != 0u) {
        dst_pbr[base] = w0;
        dst_pbr[base + 1u] = src_pbr[base + 1u];
        dst_pbr[base + 2u] = src_pbr[base + 2u];
        return;
    }
    let seed = src_jfa[idx];
    let max_d = i32(U.cfg.w);
    if (seed != 0xFFFFFFFFu) {
        let sx = i32(seed & 0xFFFFu);
        let sy = i32(seed >> 16u);
        let dx = i32(gid.x) - sx;
        let dy = i32(gid.y) - sy;
        if (dx * dx + dy * dy <= max_d * max_d) {
            let sb = (u32(sy) * padded + u32(sx)) * 3u;
            dst_pbr[base] = src_pbr[sb];
            dst_pbr[base + 1u] = src_pbr[sb + 1u];
            dst_pbr[base + 2u] = src_pbr[sb + 2u];
            return;
        }
    }
    dst_pbr[base] = 0u;
    dst_pbr[base + 1u] = 0u;
    dst_pbr[base + 2u] = 0u;
}

// Crops the interior `tile_w x tile_h` (`<= 512 x 512`) out of the `544 x 544` padded tile
// into `dst_pbr` (row-major `tile_w` stride), filling uncovered background texels with
// `finish.rs`'s exact `[128, 128, 128], [128, 128, 255], [255, 180, 0]`.
@compute @workgroup_size(16, 16, 1)
fn crop_tile(@builtin(global_invocation_id) gid: vec3<u32>) {
    let tile_w = U.cfg.y;
    let tile_h = U.cfg.z;
    if (gid.x >= tile_w || gid.y >= tile_h) {
        return;
    }
    let halo = U.cfg.x;
    let padded = U.tile_rect.w;
    let src_idx = ((gid.y + halo) * padded + (gid.x + halo)) * 3u;
    let dst_idx = (gid.y * tile_w + gid.x) * 3u;
    let w0 = src_pbr[src_idx];
    if ((w0 >> 24u) != 0u) {
        dst_pbr[dst_idx] = w0 & 0x00FFFFFFu;
        dst_pbr[dst_idx + 1u] = src_pbr[src_idx + 1u] & 0x00FFFFFFu;
        dst_pbr[dst_idx + 2u] = src_pbr[src_idx + 2u] & 0x00FFFFFFu;
    } else {
        // empty = [128, 128, 128], [128, 128, 255], [255, 180, 0]
        dst_pbr[dst_idx] = 128u | (128u << 8u) | (128u << 16u);
        dst_pbr[dst_idx + 1u] = 128u | (128u << 8u) | (255u << 16u);
        dst_pbr[dst_idx + 2u] = 255u | (180u << 8u);
    }
}
