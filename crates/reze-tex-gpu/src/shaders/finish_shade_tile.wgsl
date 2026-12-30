// Stage (b) + (c): Full `finish` recipe & BVH compute shader for one 544x544 padded tile.
// Implements:
// - Exact 64-bit `splitmix64` via `vec2<u32>` limb arithmetic (zero `SHADER_INT64`/`SHADER_F64` needed!)
// - Dual-mode source tile sampler (`TILE_FMT_RAW9` lossless + `TILE_FMT_BC4X4` 48B 4x4 block codec)
// - Static flat BVH traversal: 1-ray stamp occlusion check, cosine-weighted hemisphere cavity AO,
//   `Mask::Part` inside-parity (`holds`) + closest-point (`nearest`), and `Mask::Curved` (`blend`)
// - Full RPN mask VM supporting all 16 `Mask` variants (`All`, `Ramp`, `Facing`, `InBox`, `InBall`,
//   `Point`, `Part`, `Lines`, `Curved`, `Noise`, `Stripe`, `Streaks`, `Spots`, `Letters`, `Not`,
//   `Times`, `Any`, `Both`) + `Coat` 3x4 frames + finite-difference `depth_m` normal bevels
// - All 9 `finish` layer kinds (`wear`, `dirt` with scanned brick/mortar contrast preservation,
//   `rust` with `run_down` + `mat_metal::rust`, `dust`, `vary`, `wet`, `lake`, `river`, `puddle`)
// - Legacy `bake.rs` non-Finish mode (`mode == 1u`): cavity AO + dihedral curvature edge wear + mud.

const LEAF_BIT: u32 = 0x80000000u;
const NONE_U32: u32 = 0xFFFFFFFFu;
const PI: f32 = 3.141592653589793;

struct ShadeUniforms {
    tile_rect: vec4<u32>,
    mode_cfg: vec4<u32>,
    lo_diag: vec4<f32>,
    hi_ao: vec4<f32>,
    rust_a: vec4<f32>,
    rust_b: vec4<f32>,
    legacy_a: vec4<f32>,
    legacy_b: vec4<f32>,
    seed_bvh: vec4<u32>,
    pack_a: vec4<u32>,
    pack_b: vec4<u32>,
    pack_c: vec4<u32>,
}

@group(0) @binding(0) var<uniform> U: ShadeUniforms;
@group(0) @binding(1) var<storage, read> render_tris: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> bvh_nodes: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read> bvh_tris: array<vec4<f32>>;
@group(0) @binding(4) var<storage, read> tile_hits: array<vec4<u32>>;
@group(0) @binding(5) var<storage, read> tile_atlas: array<u32>;
@group(0) @binding(6) var<storage, read> scene_pack: array<u32>;
@group(0) @binding(7) var<storage, read> pictures: array<u32>;
@group(0) @binding(8) var<storage, read_write> pbr_a: array<u32>;
@group(0) @binding(9) var<storage, read_write> pbr_b: array<u32>;
@group(0) @binding(10) var<storage, read_write> pbr_saved: array<u32>;
@group(0) @binding(11) var<storage, read_write> mask_stack: array<f32>;

// ---- Basic math helpers ----

fn lerp1(a: f32, b: f32, t: f32) -> f32 {
    return a + (b - a) * t;
}

fn lerp3(a: vec3<f32>, b: vec3<f32>, t: f32) -> vec3<f32> {
    return a + (b - a) * t;
}

fn sm(e0: f32, e1: f32, x: f32) -> f32 {
    let t = clamp((x - e0) / (e1 - e0), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

fn norm3(a: vec3<f32>) -> vec3<f32> {
    let l2 = dot(a, a);
    if (l2 > 1e-38) {
        return a * inverseSqrt(l2);
    }
    return vec3<f32>(0.0, 1.0, 0.0);
}

fn wrap01(x: f32) -> f32 {
    let r = x - floor(x);
    return select(r, 0.0, r >= 1.0);
}

fn rem_i32(x: i32, m: i32) -> i32 {
    let r = x % m;
    return select(r, r + m, r < 0);
}

fn to_byte(v: f32) -> u32 {
    return u32( floor(clamp(v, 0.0, 1.0) * 255.0 + 0.5) );
}

fn sp_f32(idx: u32) -> f32 {
    return bitcast<f32>(scene_pack[idx]);
}

fn sp_vec3(idx: u32) -> vec3<f32> {
    return vec3<f32>(sp_f32(idx), sp_f32(idx + 1u), sp_f32(idx + 2u));
}

// ---- Exact 64-bit integer arithmetic (`vec2<u32>` = `[lo, hi]`) for bit-exact `splitmix64` ----

fn add64(a: vec2<u32>, b: vec2<u32>) -> vec2<u32> {
    let lo = a.x + b.x;
    let carry = select(0u, 1u, lo < a.x);
    return vec2<u32>(lo, a.y + b.y + carry);
}

fn shr64(a: vec2<u32>, s: u32) -> vec2<u32> {
    if (s == 0u) {
        return a;
    }
    if (s < 32u) {
        return vec2<u32>((a.x >> s) | (a.y << (32u - s)), a.y >> s);
    }
    return vec2<u32>(a.y >> (s - 32u), 0u);
}

fn mul32_64(a: u32, b: u32) -> vec2<u32> {
    let a0 = a & 0xFFFFu;
    let a1 = a >> 16u;
    let b0 = b & 0xFFFFu;
    let b1 = b >> 16u;
    let p00 = a0 * b0;
    let p01 = a0 * b1;
    let p10 = a1 * b0;
    let p11 = a1 * b1;
    let mid = (p00 >> 16u) + (p01 & 0xFFFFu) + (p10 & 0xFFFFu);
    let lo = (p00 & 0xFFFFu) | ((mid & 0xFFFFu) << 16u);
    let hi = p11 + (p01 >> 16u) + (p10 >> 16u) + (mid >> 16u);
    return vec2<u32>(lo, hi);
}

fn mul64(a: vec2<u32>, b: vec2<u32>) -> vec2<u32> {
    let p = mul32_64(a.x, b.x);
    return vec2<u32>(p.x, p.y + a.x * b.y + a.y * b.x);
}

fn i32_to_u64(v: i32) -> vec2<u32> {
    return vec2<u32>(bitcast<u32>(v), select(0u, 0xFFFFFFFFu, v < 0));
}

fn splitmix64(x_in: vec2<u32>) -> vec2<u32> {
    var x = add64(x_in, vec2<u32>(0x7F4A7C15u, 0x9E3779B9u));
    x = mul64(x ^ shr64(x, 30u), vec2<u32>(0x1CE4E5B9u, 0xBF58476Du));
    x = mul64(x ^ shr64(x, 27u), vec2<u32>(0x133111EBu, 0x94D049BBu));
    return x ^ shr64(x, 31u);
}

fn unit64(k: vec2<u32>) -> f32 {
    let h = splitmix64(k);
    return f32(h.y >> 8u) * (1.0 / 16777216.0);
}

// ---- 3D and 2D periodic noise matching `finish.rs` & `noise.rs` ----

fn noise3(p: vec3<f32>, seed: vec2<u32>) -> f32 {
    let f = floor(p);
    let r = p - f;
    let t = r * r * (vec3<f32>(3.0) - r * 2.0);
    let ix = i32(f.x);
    let iy = i32(f.y);
    let iz = i32(f.z);
    let kx = vec2<u32>(0x6659FD93u, 0xD6E8FEB8u);
    let ky = vec2<u32>(0x27F8862Du, 0xA5A3564Eu);
    let kz = vec2<u32>(0x876A68E5u, 0x9E6C63D0u);
    let x0 = mul64(i32_to_u64(ix), kx);
    let x1 = mul64(i32_to_u64(ix + 1), kx);
    let y0 = mul64(i32_to_u64(iy), ky);
    let y1 = mul64(i32_to_u64(iy + 1), ky);
    let z0 = mul64(i32_to_u64(iz), kz);
    let z1 = mul64(i32_to_u64(iz + 1), kz);
    let a = lerp1(unit64(seed ^ x0 ^ y0 ^ z0), unit64(seed ^ x1 ^ y0 ^ z0), t.x);
    let b = lerp1(unit64(seed ^ x0 ^ y1 ^ z0), unit64(seed ^ x1 ^ y1 ^ z0), t.x);
    let c = lerp1(unit64(seed ^ x0 ^ y0 ^ z1), unit64(seed ^ x1 ^ y0 ^ z1), t.x);
    let d = lerp1(unit64(seed ^ x0 ^ y1 ^ z1), unit64(seed ^ x1 ^ y1 ^ z1), t.x);
    return lerp1(lerp1(a, b, t.y), lerp1(c, d, t.y), t.z);
}

fn fbm3(p: vec3<f32>, m: f32, oct: u32, seed: vec2<u32>) -> f32 {
    var sum = 0.0;
    var all = 0.0;
    var amp = 1.0;
    var freq = 1.0 / m;
    for (var o = 0u; o < oct; o = o + 1u) {
        sum = sum + noise3(p * freq, add64(seed, vec2<u32>(o * 101u, 0u))) * amp;
        all = all + amp;
        amp = amp * 0.55;
        freq = freq * 2.03;
    }
    return sum / all;
}

fn hash2_tile(x: i32, y: i32, px: i32, py: i32, seed: vec2<u32>) -> f32 {
    let wx = vec2<u32>(u32(rem_i32(x, max(px, 1))), 0u);
    let wy = vec2<u32>(u32(rem_i32(y, max(py, 1))), 0u);
    let hx = mul64(wx, vec2<u32>(0x6659FD93u, 0xD6E8FEB8u));
    let hy = mul64(wy, vec2<u32>(0x27F8862Du, 0xA5A3564Eu));
    return unit64(seed ^ hx ^ hy);
}

fn tile_noise_xy(u: f32, v: f32, fx: i32, fy: i32, seed: vec2<u32>) -> f32 {
    let x = wrap01(u) * f32(fx);
    let y = wrap01(v) * f32(fy);
    let x0 = i32(floor(x));
    let y0 = i32(floor(y));
    let rx = x - f32(x0);
    let ry = y - f32(y0);
    let tx = rx * rx * (3.0 - 2.0 * rx);
    let ty = ry * ry * (3.0 - 2.0 * ry);
    let a = lerp1(hash2_tile(x0, y0, fx, fy, seed), hash2_tile(x0 + 1, y0, fx, fy, seed), tx);
    let b = lerp1(hash2_tile(x0, y0 + 1, fx, fy, seed), hash2_tile(x0 + 1, y0 + 1, fx, fy, seed), tx);
    return lerp1(a, b, ty);
}

fn tile_fbm_gen(u: f32, v: f32, nx: i32, ny: i32, oct: u32, step: vec2<u32>, seed: vec2<u32>) -> f32 {
    var sum = 0.0;
    var all = 0.0;
    var amp = 0.5;
    var fx = max(nx, 1);
    var fy = max(ny, 1);
    let n_oct = max(oct, 1u);
    for (var o = 0u; o < n_oct; o = o + 1u) {
        let off = mul64(vec2<u32>(o + 1u, 0u), step);
        sum = sum + tile_noise_xy(u, v, fx, fy, add64(seed, off)) * amp;
        all = all + amp;
        amp = amp * 0.5;
        fx = fx * 2;
        fy = fy * 2;
    }
    return clamp(sum / all, 0.0, 1.0);
}

// ---- `mat_metal::rust` procedural material for the `rust` layer ----

const RUST_REPEAT: f32 = 0.4;

fn rust_count(m: f32) -> i32 {
    return clamp(i32(floor(RUST_REPEAT / m + 0.5)), 1, 2000);
}

fn rust_seed_at(k: u32) -> vec2<u32> {
    return add64(vec2<u32>(U.seed_bvh.x, U.seed_bvh.y), vec2<u32>(k, 0u));
}

fn rust_f(u: f32, v: f32, m: f32, oct: u32, k: u32) -> f32 {
    let n = rust_count(m);
    return tile_fbm_gen(u, v, n, n, oct, vec2<u32>(0x27220A95u, 0x517CC1B7u), rust_seed_at(k));
}

fn rust_streak(u: f32, v: f32, mu: f32, mv: f32, k: u32) -> f32 {
    return tile_fbm_gen(
        u, v, rust_count(mu), rust_count(mv), 3u,
        vec2<u32>(0x7F4A7C15u, 0x9E3779B9u), rust_seed_at(k),
    );
}

fn rust_warp(u: f32, v: f32, m: f32, by_amt: f32, k: u32) -> vec2<f32> {
    let s = by_amt / RUST_REPEAT;
    return vec2<f32>(
        u + (rust_f(u, v, m, 3u, k) - 0.5) * s,
        v + (rust_f(u, v, m, 3u, k + 1u) - 0.5) * s,
    );
}

struct CellRes {
    d1: f32,
    d2: f32,
    edge: f32,
    id: f32,
}

fn rust_cells(u: f32, v: f32, m: f32, k: u32) -> CellRes {
    let n = rust_count(m);
    let seed = rust_seed_at(k);
    let x = u * f32(n);
    let y = v * f32(n);
    let ix = i32(floor(x));
    let iy = i32(floor(y));
    let offs = array<vec2<i32>, 9>(
        vec2<i32>(0, 0), vec2<i32>(-1, 0), vec2<i32>(1, 0), vec2<i32>(0, -1), vec2<i32>(0, 1),
        vec2<i32>(-1, -1), vec2<i32>(1, -1), vec2<i32>(-1, 1), vec2<i32>(1, 1),
    );
    var c = CellRes(9.0, 9.0, 0.0, 0.0);
    for (var q = 0u; q < 9u; q = q + 1u) {
        let i = ix + offs[q].x;
        let j = iy + offs[q].y;
        let lx = max(abs(x - (f32(i) + 0.5)) - 0.5, 0.0);
        let ly = max(abs(y - (f32(j) + 0.5)) - 0.5, 0.0);
        if (lx * lx + ly * ly > c.d2 * c.d2) {
            continue;
        }
        let px = f32(i) + 0.5 + (hash2_tile(i, j, n, n, seed) - 0.5);
        let py = f32(j) + 0.5 + (hash2_tile(i, j, n, n, seed ^ vec2<u32>(0x77u, 0u)) - 0.5);
        let dx = x - px;
        let dy = y - py;
        let d = sqrt(dx * dx + dy * dy);
        if (d < c.d1) {
            c.d2 = c.d1;
            c.d1 = d;
            c.id = hash2_tile(i, j, n, n, seed ^ vec2<u32>(0x1234u, 0u));
        } else if (d < c.d2) {
            c.d2 = d;
        }
    }
    c.edge = c.d2 - c.d1;
    return c;
}

struct RustPx {
    c: vec3<f32>,
    h: f32,
    r: f32,
}

fn eval_rust_mat(u: f32, v: f32, octaves: u32) -> RustPx {
    let w = rust_warp(u, v, 0.03, 0.007, 1u);
    let s = rust_warp(w.x, w.y, 0.003, 0.0006, 30u);
    let field = rust_f(w.x, w.y, 0.13, 6u, 2u);
    let blot = rust_f(s.x, s.y, 0.025, 5u, 3u);
    let flake = rust_cells(s.x, s.y, 0.006, 4u);
    let crumb = rust_cells(s.x, s.y, 0.0017, 5u);
    let micro = rust_f(u, v, 0.0016, octaves, 6u) - 0.5;
    let run = rust_streak(w.x, v, 0.012, 0.09, 7u) - 0.5;
    let pin = rust_cells(s.x, s.y, 0.0032, 11u);
    let pinhole = sm(0.7, 0.85, pin.id) * (1.0 - sm(0.15, 0.45, pin.d1 + micro * 0.5));
    let deep = sm(0.62, 0.7, rust_f(s.x, s.y, 0.006, 5u, 8u))
        * sm(0.45, 0.62, rust_f(w.x, w.y, 0.07, 3u, 9u));
    let fresh = sm(0.56, 0.7, rust_f(s.x, s.y, 0.04, 6u, 10u));
    let lifted = sm(0.55, 0.8, flake.id) * sm(0.05, 0.2, flake.edge) * sm(0.42, 0.6, blot);
    let t = clamp(0.5 + (field - 0.5) * 1.5 + (blot - 0.5) * 0.55 + run * 0.3, 0.0, 1.0);
    var c = lerp3(U.rust_b.xyz, U.rust_a.xyz, clamp(t, 0.0, 1.0));
    c = lerp3(c, vec3<f32>(0.55, 0.3, 0.12), clamp(fresh * (0.3 + 0.35 * crumb.id), 0.0, 1.0));
    c = clamp(c * (1.0 + 0.18 * (crumb.id - 0.5) + 0.36 * micro + 0.05 * lifted), vec3<f32>(0.0), vec3<f32>(1.0));
    c = lerp3(c, vec3<f32>(0.19, 0.095, 0.05), clamp(pinhole * 0.3, 0.0, 1.0));
    c = lerp3(c, vec3<f32>(0.14, 0.075, 0.045), clamp(deep * 0.35, 0.0, 1.0));
    let speck = sm(0.93, 0.96, crumb.id) * (1.0 - sm(0.2, 0.5, crumb.d1));
    c = lerp3(c, vec3<f32>(0.8, 0.55, 0.28), clamp(speck * 0.4, 0.0, 1.0));
    let h = clamp(
        0.5 + 0.12 * lifted + 0.14 * (0.7 - crumb.d1) + 0.3 * micro + 0.25 * (blot - 0.5) - 0.18 * deep - 0.12 * pinhole,
        0.0, 1.0,
    );
    let r = clamp(0.78 + 0.16 * fresh - 0.22 * sm(0.5, 0.2, t) + 0.3 * micro - 0.1 * lifted, 0.4, 0.97);
    return RustPx(c, h, r);
}

// ---- Source Tile Atlas Sampling (`RAW9` + `BC4X4`) ----

struct TileTap {
    c: vec3<f32>,
    n: vec3<f32>,
    o: vec3<f32>,
}

fn load_atlas_byte(word_base: u32, byte_off: u32) -> f32 {
    let w = tile_atlas[word_base + (byte_off >> 2u)];
    let b = (w >> ((byte_off & 3u) * 8u)) & 0xFFu;
    return f32(b) * (1.0 / 255.0);
}

fn decode_tile_texel(tile_id: u32, x: u32, y: u32) -> TileTap {
    let d_off = U.pack_a.x + tile_id * 4u;
    let word_base = scene_pack[d_off];
    let sz = scene_pack[d_off + 1u];
    let fmt = scene_pack[d_off + 2u];
    let blocks_x = scene_pack[d_off + 3u];
    if (fmt == 0u) {
        let boff = (y * sz + x) * 9u;
        return TileTap(
            vec3<f32>(load_atlas_byte(word_base, boff), load_atlas_byte(word_base, boff + 1u), load_atlas_byte(word_base, boff + 2u)),
            vec3<f32>(load_atlas_byte(word_base, boff + 3u), load_atlas_byte(word_base, boff + 4u), load_atlas_byte(word_base, boff + 5u)),
            vec3<f32>(load_atlas_byte(word_base, boff + 6u), load_atlas_byte(word_base, boff + 7u), load_atlas_byte(word_base, boff + 8u)),
        );
    }
    let bx = x >> 2u;
    let by = y >> 2u;
    let ki = ((y & 3u) << 2u) | (x & 3u);
    let blk = word_base + (by * blocks_x + bx) * 13u;
    var ch: array<f32, 8>;
    for (var c = 0u; c < 8u; c = c + 1u) {
        let mm = (tile_atlas[blk + (c >> 1u)] >> ((c & 1u) * 16u)) & 0xFFFFu;
        let mn = f32(mm & 0xFFu);
        let mx = f32((mm >> 8u) & 0xFFu);
        if (c == 3u || c == 4u) {
            let bit = select(48u, 0u, c == 3u) + ki * 3u;
            let wi = bit >> 5u;
            let sh = bit & 31u;
            var q = (tile_atlas[blk + 10u + wi] >> sh) & 7u;
            if (sh > 29u) {
                q = (q | (tile_atlas[blk + 11u + wi] << (32u - sh))) & 7u;
            }
            ch[c] = (mn + (mx - mn) * (f32(q) * (1.0 / 7.0))) * (1.0 / 255.0);
        } else {
            let src_w = select(7u + (c - 5u), 4u + c, c < 3u);
            let q = f32((tile_atlas[blk + src_w] >> (ki * 2u)) & 3u);
            ch[c] = (mn + (mx - mn) * (q * (1.0 / 3.0))) * (1.0 / 255.0);
        }
    }
    let nx = ch[3] * 2.0 - 1.0;
    let ny = ch[4] * 2.0 - 1.0;
    let nz = sqrt(max(1.0 - nx * nx - ny * ny, 0.0)) * 0.5 + 0.5;
    return TileTap(
        vec3<f32>(ch[0], ch[1], ch[2]),
        vec3<f32>(ch[3], ch[4], nz),
        vec3<f32>(ch[5], ch[6], ch[7]),
    );
}

fn wrap_coord(i: i32, s: i32) -> u32 {
    return u32(rem_i32(i, s));
}

fn tap_tile(tile_id: u32, u: f32, v: f32) -> TileTap {
    let sz_u = scene_pack[U.pack_a.x + tile_id * 4u + 1u];
    let s = i32(sz_u);
    let x = wrap01(u) * f32(s) - 0.5;
    let y = wrap01(v) * f32(s) - 0.5;
    let x0 = floor(x);
    let y0 = floor(y);
    let tx = x - x0;
    let ty = y - y0;
    let i0 = wrap_coord(i32(x0), s);
    let i1 = wrap_coord(i32(x0) + 1, s);
    let j0 = wrap_coord(i32(y0), s);
    let j1 = wrap_coord(i32(y0) + 1, s);
    let a = decode_tile_texel(tile_id, i0, j0);
    let b = decode_tile_texel(tile_id, i1, j0);
    let c = decode_tile_texel(tile_id, i0, j1);
    let d = decode_tile_texel(tile_id, i1, j1);
    return TileTap(
        lerp3(lerp3(a.c, b.c, tx), lerp3(c.c, d.c, tx), ty),
        lerp3(lerp3(a.n, b.n, tx), lerp3(c.n, d.n, tx), ty),
        lerp3(lerp3(a.o, b.o, tx), lerp3(c.o, d.o, tx), ty),
    );
}

fn load_pic_px(pic_off: u32, p_idx: u32, alpha_only: bool) -> vec4<f32> {
    if (alpha_only) {
        let w = pictures[pic_off + (p_idx >> 2u)];
        let a = f32((w >> ((p_idx & 3u) * 8u)) & 0xFFu);
        return vec4<f32>(255.0, 255.0, 255.0, a);
    }
    let rw = pictures[pic_off + p_idx];
    return vec4<f32>(f32(rw & 255u), f32((rw >> 8u) & 255u), f32((rw >> 16u) & 255u), f32(rw >> 24u));
}

fn sample_picture(pic_off: u32, w: u32, h: u32, u: f32, v: f32, alpha_only: bool) -> vec4<f32> {
    let sw = i32(w);
    let sh = i32(h);
    let x = wrap01(u) * f32(sw) - 0.5;
    let y = wrap01(v) * f32(sh) - 0.5;
    let x0 = floor(x);
    let y0 = floor(y);
    let tx = x - x0;
    let ty = y - y0;
    let i0 = wrap_coord(i32(x0), sw);
    let i1 = wrap_coord(i32(x0) + 1, sw);
    let j0 = wrap_coord(i32(y0), sh) * w;
    let j1 = wrap_coord(i32(y0) + 1, sh) * w;
    let p0 = load_pic_px(pic_off, j0 + i0, alpha_only);
    let p1 = load_pic_px(pic_off, j0 + i1, alpha_only);
    let p2 = load_pic_px(pic_off, j1 + i0, alpha_only);
    let p3 = load_pic_px(pic_off, j1 + i1, alpha_only);
    let top = p0 * (1.0 - tx) + p1 * tx;
    let bot = p2 * (1.0 - tx) + p3 * tx;
    return (top * (1.0 - ty) + bot * ty) * (1.0 / 255.0);
}

// ---- Flat BVH Queries (Occlusion, Cavity AO, `holds`, `nearest`, `blend_bend`) ----

fn ray_aabb(orig: vec3<f32>, inv_d: vec3<f32>, lo: vec3<f32>, hi: vec3<f32>, t_max: f32) -> bool {
    let t0 = (lo - orig) * inv_d;
    let t1 = (hi - orig) * inv_d;
    let tmin = max(max(min(t0.x, t1.x), min(t0.y, t1.y)), max(min(t0.z, t1.z), 0.0));
    let tmax = min(min(max(t0.x, t1.x), max(t0.y, t1.y)), min(max(t0.z, t1.z), t_max));
    return tmax >= tmin - 1e-6;
}

// 1-ray BVH any-hit occlusion query (prevents projected text/stamp bleed-through & traces AO rays).
fn bvh_any_hit(root_node: u32, has_tris: u32, orig: vec3<f32>, dir: vec3<f32>, t_max: f32, skip_tri: u32) -> bool {
    if (has_tris == 0u) {
        return false;
    }
    let safe_d = vec3<f32>(
        select(dir.x, select(-1e-8, 1e-8, dir.x >= 0.0), abs(dir.x) < 1e-8),
        select(dir.y, select(-1e-8, 1e-8, dir.y >= 0.0), abs(dir.y) < 1e-8),
        select(dir.z, select(-1e-8, 1e-8, dir.z >= 0.0), abs(dir.z) < 1e-8),
    );
    let inv_d = 1.0 / safe_d;
    var stack: array<u32, 32>;
    var sp: u32 = 1u;
    stack[0] = root_node;
    while (sp > 0u) {
        sp = sp - 1u;
        let ni = stack[sp];
        let n0 = bvh_nodes[ni * 2u];
        let n1 = bvh_nodes[ni * 2u + 1u];
        if (!ray_aabb(orig, inv_d, n0.xyz, n1.xyz, t_max)) {
            continue;
        }
        let a_bits = bitcast<u32>(n0.w);
        let b_bits = bitcast<u32>(n1.w);
        if ((b_bits & LEAF_BIT) != 0u) {
            let cnt = b_bits & (~LEAF_BIT);
            for (var i = 0u; i < cnt; i = i + 1u) {
                let tb = (a_bits + i) * 4u;
                let orig_id = bitcast<u32>(bvh_tris[tb + 3u].w);
                if (orig_id == skip_tri) {
                    continue;
                }
                let p0 = bvh_tris[tb].xyz;
                let e1 = bvh_tris[tb + 1u].xyz;
                let e2 = bvh_tris[tb + 2u].xyz;
                let h = cross(dir, e2);
                let det = dot(e1, h);
                if (abs(det) < 1e-10) {
                    continue;
                }
                let inv_det = 1.0 / det;
                let s = orig - p0;
                let u = dot(s, h) * inv_det;
                if (u < 0.0 || u > 1.0) {
                    continue;
                }
                let q = cross(s, e1);
                let v = dot(dir, q) * inv_det;
                if (v < 0.0 || u + v > 1.0) {
                    continue;
                }
                let t = dot(e2, q) * inv_det;
                if (t > 0.0 && t < t_max) {
                    return true;
                }
            }
        } else if (sp + 2u <= 32u) {
            stack[sp] = a_bits;
            stack[sp + 1u] = b_bits;
            sp = sp + 2u;
        }
    }
    return false;
}

fn bvh_cavity_ao(p: vec3<f32>, n: vec3<f32>, skip_tri: u32, num_rays: u32, max_dist: f32) -> f32 {
    if (num_rays == 0u || U.seed_bvh.w == 0u) {
        return 1.0;
    }
    let up_ref = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 1.0, 0.0), abs(n.y) < 0.9);
    let t1 = norm3(cross(up_ref, n));
    let t2 = cross(n, t1);
    let eps = max(U.lo_diag.w * 2.5e-4, 1e-4);
    let orig = p + n * eps;
    var occ = 0.0;
    let nr = f32(num_rays);
    for (var i = 0u; i < num_rays; i = i + 1u) {
        let u1 = (f32(i) + 0.5) / nr;
        let phi = f32(i) * 2.39996323;
        let r = sqrt(u1);
        let z = sqrt(max(1.0 - u1, 0.02));
        let dir = norm3(t1 * (r * cos(phi)) + t2 * (r * sin(phi)) + n * z);
        if (bvh_any_hit(0u, U.seed_bvh.w, orig, dir, max_dist, skip_tri)) {
            occ = occ + 1.0;
        }
    }
    return clamp(1.0 - (occ / nr) * 0.85, 0.15, 1.0);
}

fn bvh_holds(root_node: u32, has_tris: u32, p: vec3<f32>) -> bool {
    if (has_tris == 0u) {
        return false;
    }
    let d = norm3(vec3<f32>(0.5773, 0.7071, 0.4082));
    let inv_d = 1.0 / d;
    var hits: u32 = 0u;
    var stack: array<u32, 32>;
    var sp: u32 = 1u;
    stack[0] = root_node;
    while (sp > 0u) {
        sp = sp - 1u;
        let ni = stack[sp];
        let n0 = bvh_nodes[ni * 2u];
        let n1 = bvh_nodes[ni * 2u + 1u];
        if (!ray_aabb(p, inv_d, n0.xyz, n1.xyz, 1e30)) {
            continue;
        }
        let a_bits = bitcast<u32>(n0.w);
        let b_bits = bitcast<u32>(n1.w);
        if ((b_bits & LEAF_BIT) != 0u) {
            let cnt = b_bits & (~LEAF_BIT);
            for (var i = 0u; i < cnt; i = i + 1u) {
                let tb = (a_bits + i) * 4u;
                let a = bvh_tris[tb].xyz;
                let e1 = bvh_tris[tb + 1u].xyz;
                let e2 = bvh_tris[tb + 2u].xyz;
                let s = p - a;
                let h = cross(d, e2);
                let det = dot(e1, h);
                if (det == 0.0) {
                    continue;
                }
                let u = dot(s, h) / det;
                let q = cross(s, e1);
                let v = dot(d, q) / det;
                if (u >= 0.0 && v >= 0.0 && u + v <= 1.0 && dot(e2, q) / det > 0.0) {
                    hits = hits + 1u;
                }
            }
        } else if (sp + 2u <= 32u) {
            stack[sp] = a_bits;
            stack[sp + 1u] = b_bits;
            sp = sp + 2u;
        }
    }
    return (hits & 1u) == 1u;
}

fn closest_on_tri(p: vec3<f32>, a: vec3<f32>, ab: vec3<f32>, ac: vec3<f32>) -> vec3<f32> {
    let b = a + ab;
    let c = a + ac;
    let ap = p - a;
    let d1 = dot(ab, ap);
    let d2 = dot(ac, ap);
    if (d1 <= 0.0 && d2 <= 0.0) {
        return a;
    }
    let bp = p - b;
    let d3 = dot(ab, bp);
    let d4 = dot(ac, bp);
    if (d3 >= 0.0 && d4 <= d3) {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if (vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0) {
        return a + ab * (d1 / max(d1 - d3, 1e-30));
    }
    let cp = p - c;
    let d5 = dot(ab, cp);
    let d6 = dot(ac, cp);
    if (d6 >= 0.0 && d5 <= d6) {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if (vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0) {
        return a + ac * (d2 / max(d2 - d6, 1e-30));
    }
    let va = d3 * d6 - d5 * d4;
    if (va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0) {
        return b + (c - b) * ((d4 - d3) / max((d4 - d3) + (d5 - d6), 1e-30));
    }
    let k = 1.0 / max(va + vb + vc, 1e-30);
    return a + ab * (vb * k) + ac * (vc * k);
}

fn aabb_gap2(p: vec3<f32>, lo: vec3<f32>, hi: vec3<f32>) -> f32 {
    let g = max(max(lo - p, p - hi), vec3<f32>(0.0));
    return dot(g, g);
}

fn bvh_nearest(root_node: u32, has_tris: u32, p: vec3<f32>, far: f32, use_like: bool, like_n: vec3<f32>) -> vec2<f32> {
    if (has_tris == 0u) {
        return vec2<f32>(far, 0.0);
    }
    var best_d2 = far * far;
    var best_q = p;
    var best_tb: u32 = NONE_U32;
    var stack: array<u32, 32>;
    var sp: u32 = 1u;
    stack[0] = root_node;
    while (sp > 0u) {
        sp = sp - 1u;
        let ni = stack[sp];
        let n0 = bvh_nodes[ni * 2u];
        let n1 = bvh_nodes[ni * 2u + 1u];
        if (aabb_gap2(p, n0.xyz, n1.xyz) > best_d2) {
            continue;
        }
        let a_bits = bitcast<u32>(n0.w);
        let b_bits = bitcast<u32>(n1.w);
        if ((b_bits & LEAF_BIT) != 0u) {
            let cnt = b_bits & (~LEAF_BIT);
            for (var i = 0u; i < cnt; i = i + 1u) {
                let tb = (a_bits + i) * 4u;
                if (use_like && dot(bvh_tris[tb + 3u].xyz, like_n) < 0.0) {
                    continue;
                }
                let q = closest_on_tri(p, bvh_tris[tb].xyz, bvh_tris[tb + 1u].xyz, bvh_tris[tb + 2u].xyz);
                let diff = p - q;
                let d2 = dot(diff, diff);
                if (d2 <= best_d2) {
                    best_d2 = d2;
                    best_q = q;
                    best_tb = tb;
                }
            }
        } else if (sp + 2u <= 32u) {
            let ga = aabb_gap2(p, bvh_nodes[a_bits * 2u].xyz, bvh_nodes[a_bits * 2u + 1u].xyz);
            let gb = aabb_gap2(p, bvh_nodes[b_bits * 2u].xyz, bvh_nodes[b_bits * 2u + 1u].xyz);
            if (ga < gb) {
                stack[sp] = b_bits;
                stack[sp + 1u] = a_bits;
            } else {
                stack[sp] = a_bits;
                stack[sp + 1u] = b_bits;
            }
            sp = sp + 2u;
        }
    }
    if (best_tb == NONE_U32) {
        return vec2<f32>(far, 0.0);
    }
    let t0 = bvh_tris[best_tb];
    let t1 = bvh_tris[best_tb + 1u];
    let t2 = bvh_tris[best_tb + 2u];
    let x = cross(t1.xyz, t2.xyz);
    let k = 1.0 / max(dot(x, x), 1e-30);
    let rel = best_q - t0.xyz;
    let wb = dot(cross(rel, t2.xyz), x) * k;
    let wc = dot(cross(t1.xyz, rel), x) * k;
    return vec2<f32>(sqrt(best_d2), t0.w * (1.0 - wb - wc) + t1.w * wb + t2.w * wc);
}

// ---- `ShadedPoint` + f16/octahedral tile state storage ----

struct ShadedPoint {
    c: vec3<f32>,
    r: f32,
    m: f32,
    ao: f32,
    n: vec3<f32>,
}

fn oct_wrap(v: vec2<f32>) -> vec2<f32> {
    let s = vec2<f32>(select(-1.0, 1.0, v.x >= 0.0), select(-1.0, 1.0, v.y >= 0.0));
    return (vec2<f32>(1.0) - abs(v.yx)) * s;
}

fn encode_oct(n_in: vec3<f32>) -> vec2<f32> {
    let n = n_in / max(abs(n_in.x) + abs(n_in.y) + abs(n_in.z), 1e-9);
    var xy = n.xy;
    if (n.z < 0.0) {
        xy = oct_wrap(xy);
    }
    return clamp(xy, vec2<f32>(-1.0), vec2<f32>(1.0));
}

fn decode_oct(e: vec2<f32>) -> vec3<f32> {
    var n = vec3<f32>(e.x, e.y, 1.0 - abs(e.x) - abs(e.y));
    if (n.z < 0.0) {
        let w = oct_wrap(n.xy);
        n.x = w.x;
        n.y = w.y;
    }
    return norm3(n);
}

fn pack_u10x3(a: f32, b: f32, c: f32) -> u32 {
    let x = u32(floor(clamp(a, 0.0, 1.0) * 1023.0 + 0.5));
    let y = u32(floor(clamp(b, 0.0, 1.0) * 1023.0 + 0.5));
    let z = u32(floor(clamp(c, 0.0, 1.0) * 1023.0 + 0.5));
    return x | (y << 10u) | (z << 20u);
}

fn unpack_u10x3(w: u32) -> vec3<f32> {
    return vec3<f32>(
        f32(w & 0x3FFu),
        f32((w >> 10u) & 0x3FFu),
        f32((w >> 20u) & 0x3FFu),
    ) * (1.0 / 1023.0);
}

fn pack_u16x2(a: f32, b: f32) -> u32 {
    let x = u32(floor(clamp(a, 0.0, 1.0) * 65535.0 + 0.5));
    let y = u32(floor(clamp(b, 0.0, 1.0) * 65535.0 + 0.5));
    return x | (y << 16u);
}

fn unpack_u16x2(w: u32) -> vec2<f32> {
    return vec2<f32>(f32(w & 0xFFFFu), f32(w >> 16u)) * (1.0 / 65535.0);
}

fn store_sp_a(idx: u32, q: ShadedPoint) {
    let b = idx * 3u;
    let oct = encode_oct(q.n) * 0.5 + vec2<f32>(0.5);
    pbr_a[b] = pack_u10x3(q.c.x, q.c.y, q.c.z);
    pbr_a[b + 1u] = pack_u10x3(q.r, q.m, q.ao);
    pbr_a[b + 2u] = pack_u16x2(oct.x, oct.y);
}

fn load_sp_buf(which: u32, idx: u32) -> ShadedPoint {
    let b = idx * 3u;
    var w0 = 0u;
    var w1 = 0u;
    var w2 = 0u;
    if (which == 0u) {
        w0 = pbr_a[b]; w1 = pbr_a[b + 1u]; w2 = pbr_a[b + 2u];
    } else if (which == 1u) {
        w0 = pbr_b[b]; w1 = pbr_b[b + 1u]; w2 = pbr_b[b + 2u];
    } else {
        w0 = pbr_saved[b]; w1 = pbr_saved[b + 1u]; w2 = pbr_saved[b + 2u];
    }
    let c = unpack_u10x3(w0);
    let rma = unpack_u10x3(w1);
    let oct = unpack_u16x2(w2) * 2.0 - vec2<f32>(1.0);
    return ShadedPoint(c, rma.x, rma.y, rma.z, decode_oct(oct));
}

struct HitGeom {
    valid: bool,
    idx: u32,
    ti: u32,
    bary: vec3<f32>,
    p: vec3<f32>,
    n: vec3<f32>,
}

fn load_hit_geom(gid: vec3<u32>) -> HitGeom {
    let padded = U.tile_rect.w;
    if (gid.x >= padded || gid.y >= padded) {
        return HitGeom(false, 0u, NONE_U32, vec3<f32>(0.0), vec3<f32>(0.0), vec3<f32>(0.0, 1.0, 0.0));
    }
    let idx = gid.y * padded + gid.x;
    let hit = tile_hits[idx];
    let ti = hit.x;
    if (ti == NONE_U32) {
        return HitGeom(false, idx, NONE_U32, vec3<f32>(0.0), vec3<f32>(0.0), vec3<f32>(0.0, 1.0, 0.0));
    }
    let b1 = bitcast<f32>(hit.y);
    let b2 = bitcast<f32>(hit.z);
    let b0 = 1.0 - b1 - b2;
    let tb = ti * 12u;
    let p = render_tris[tb].xyz * b0 + render_tris[tb + 1u].xyz * b1 + render_tris[tb + 2u].xyz * b2;
    let n = norm3(render_tris[tb + 3u].xyz * b0 + render_tris[tb + 4u].xyz * b1 + render_tris[tb + 5u].xyz * b2);
    return HitGeom(true, idx, ti, vec3<f32>(b0, b1, b2), p, n);
}

// ---- Spatial hash helpers ----

fn lookup_grid_cell(slot_mask: u32, table_off: u32, q: vec3<i32>) -> u32 {
    let k = bitcast<vec3<u32>>(q);
    var h = (k.x * 73856093u) ^ (k.y * 19349663u) ^ (k.z * 83492791u);
    h = (h ^ (h >> 15u)) & slot_mask;
    for (var probe = 0u; probe <= slot_mask; probe = probe + 1u) {
        let e = table_off + h * 4u;
        let found = scene_pack[e + 3u];
        if (found == NONE_U32) {
            return NONE_U32;
        }
        if (scene_pack[e] == k.x && scene_pack[e + 1u] == k.y && scene_pack[e + 2u] == k.z) {
            return found;
        }
        h = (h + 1u) & slot_mask;
    }
    return NONE_U32;
}

fn near_sharp_edge(grid_id: u32, p: vec3<f32>) -> f32 {
    if (grid_id == NONE_U32) {
        return 0.0;
    }
    let gh = U.pack_b.x + grid_id * 8u;
    if (scene_pack[gh + 6u] == 0u) {
        return 0.0;
    }
    let cell = sp_f32(gh);
    let slot_mask = scene_pack[gh + 1u];
    let table_off = scene_pack[gh + 2u];
    let list_off = scene_pack[gh + 3u];
    let item_off = scene_pack[gh + 4u];
    let c = vec3<i32>(floor(p / cell));
    var best = cell * cell;
    for (var ck = 0u; ck < 27u; ck = ck + 1u) {
        let dx = i32(ck % 3u) - 1;
        let dy = i32((ck / 3u) % 3u) - 1;
        let dz = i32(ck / 9u) - 1;
        let rel = lookup_grid_cell(slot_mask, table_off, c + vec3<i32>(dx, dy, dz));
        if (rel == NONE_U32) {
            continue;
        }
        let ls = list_off + rel;
        let many = scene_pack[ls];
        for (var i = 1u; i <= many; i = i + 1u) {
            let it = item_off + scene_pack[ls + i] * 7u;
            let a = sp_vec3(it);
            let d = sp_vec3(it + 3u);
            let d2 = sp_f32(it + 6u);
            let t = clamp(dot(p - a, d) / d2, 0.0, 1.0);
            let off = p - (a + d * t);
            best = min(best, dot(off, off));
        }
    }
    return 1.0 - sqrt(best) / cell;
}

fn over_surface(d: f32, n: vec3<f32>, m: vec3<f32>) -> f32 {
    let half = acos(clamp(dot(n, m), -1.0, 1.0)) * 0.5;
    if (half < 0.02) {
        return d;
    }
    return d * half / sin(half);
}

fn mask_edge(d: f32, soft: f32, px: f32) -> f32 {
    if (soft > px) {
        return sm(-soft * 0.5, soft * 0.5, d);
    }
    return clamp(d / max(px, 1e-9) + 0.5, 0.0, 1.0);
}

fn aslant(p: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        0.80 * p.x + 0.36 * p.y + 0.48 * p.z,
       -0.60 * p.x + 0.48 * p.y + 0.64 * p.z,
       -0.80 * p.y + 0.60 * p.z,
    );
}

struct MaskFramePt {
    p: vec3<f32>,
    n: vec3<f32>,
    px: f32,
}

fn apply_mask_frame(mask_id: u32, p_world: vec3<f32>, n_world: vec3<f32>) -> MaskFramePt {
    let mh = U.pack_b.y + mask_id * 16u;
    var p = p_world;
    var n = n_world;
    if (scene_pack[mh] != 0u) {
        let r0 = vec4<f32>(sp_f32(mh + 1u), sp_f32(mh + 2u), sp_f32(mh + 3u), sp_f32(mh + 4u));
        let r1 = vec4<f32>(sp_f32(mh + 5u), sp_f32(mh + 6u), sp_f32(mh + 7u), sp_f32(mh + 8u));
        let r2 = vec4<f32>(sp_f32(mh + 9u), sp_f32(mh + 10u), sp_f32(mh + 11u), sp_f32(mh + 12u));
        p = vec3<f32>(
            dot(r0.xyz, p_world) + r0.w,
            dot(r1.xyz, p_world) + r1.w,
            dot(r2.xyz, p_world) + r2.w,
        );
        let co0 = cross(r1.xyz, r2.xyz);
        let co1 = cross(r2.xyz, r0.xyz);
        let co2 = cross(r0.xyz, r1.xyz);
        let flip = select(1.0, -1.0, dot(r0.xyz, co0) < 0.0);
        n = norm3(vec3<f32>(dot(co0, n_world) * flip, dot(co1, n_world) * flip, dot(co2, n_world) * flip));
    }
    return MaskFramePt(p, n, sp_f32(mh + 13u));
}

// ---- Pass 1: `cs_base_ao` (triplanar base + optional BVH cavity AO) ----

@compute @workgroup_size(16, 16, 1)
fn cs_base_ao(@builtin(global_invocation_id) gid: vec3<u32>) {
    let g = load_hit_geom(gid);
    if (!g.valid) {
        return;
    }
    let sh = U.pack_a.y + U.pack_c.z * 16u;
    let tile_id = scene_pack[sh];
    let repeat = sp_f32(sh + 1u);
    var w = abs(g.n);
    w = w * w;
    w = w * w;
    w = w * w;
    w = w / max(w.x + w.y + w.z, 1e-9);
    var c = vec3<f32>(0.0);
    var orm = vec3<f32>(0.0);
    var bend = vec3<f32>(0.0);
    for (var axis = 0; axis < 3; axis = axis + 1) {
        if (w[axis] < 0.01) {
            continue;
        }
        let s = select(1.0, -1.0, g.n[axis] < 0.0);
        var t = vec3<f32>(s, 0.0, 0.0);
        var up = vec3<f32>(0.0, 1.0, 0.0);
        if (axis == 0) {
            t = vec3<f32>(0.0, 0.0, -s);
        } else if (axis == 1) {
            t = vec3<f32>(1.0, 0.0, 0.0);
            up = vec3<f32>(0.0, 0.0, -s);
        }
        let got = tap_tile(tile_id, dot(g.p, t) / repeat, -dot(g.p, up) / repeat);
        c = c + got.c * w[axis];
        orm = orm + got.o * w[axis];
        let tn = got.n * 2.0 - vec3<f32>(1.0);
        let z = max(tn.z, 0.2);
        bend = bend + (t * (tn.x / z) + up * (tn.y / z)) * w[axis];
    }
    var ao = orm.x;
    if ((U.mode_cfg.z & 4u) != 0u && U.hi_ao.w > 0.0 && U.mode_cfg.w > 0u) {
        let r_ao = bvh_cavity_ao(g.p, g.n, g.ti, U.mode_cfg.w, U.lo_diag.w * 0.35);
        ao = clamp(ao * lerp1(1.0, r_ao, U.hi_ao.w), 0.15, 1.0);
    }
    store_sp_a(g.idx, ShadedPoint(c, orm.y, orm.z, ao, norm3(g.n + bend)));
}

// ---- Pass 2: `cs_stamps` (projected stamps slice with 1-ray BVH occlusion) ----

@compute @workgroup_size(16, 16, 1)
fn cs_stamps(@builtin(global_invocation_id) gid: vec3<u32>) {
    let g = load_hit_geom(gid);
    if (!g.valid) {
        return;
    }
    let from_idx = U.pack_c.z;
    let to_idx = U.pack_c.w;
    if (from_idx >= to_idx) {
        return;
    }
    let stamp_occ = (U.mode_cfg.z & 1u) != 0u;
    let stamps_start = U.mode_cfg.y;
    var q = load_sp_buf(0u, g.idx);
    let mid = (U.lo_diag.xyz + U.hi_ao.xyz) * 0.5;
    let eps = max(U.lo_diag.w * 2.5e-4, 1e-4);
    let max_t = U.lo_diag.w * 2.0;
    for (var idx = from_idx; idx < to_idx; idx = idx + 1u) {
        let sb = U.pack_a.w + (stamps_start + idx) * 20u;
        let sn = sp_vec3(sb);
        let facing = dot(g.n, sn);
        if (facing < 0.35) {
            continue;
        }
        let d = g.p - mid;
        let u = (dot(d, sp_vec3(sb + 3u)) - sp_f32(sb + 9u)) / sp_f32(sb + 11u) + 0.5;
        let v = 0.5 - (dot(d, sp_vec3(sb + 6u)) - sp_f32(sb + 10u)) / sp_f32(sb + 12u);
        if (!(u >= 0.0 && u < 1.0) || !(v >= 0.0 && v < 1.0)) {
            continue;
        }
        if (stamp_occ && bvh_any_hit(0u, U.seed_bvh.w, g.p + sn * eps, sn, max_t, g.ti)) {
            continue;
        }
        let sflags = scene_pack[sb + 16u];
        let samp = sample_picture(scene_pack[sb + 13u], scene_pack[sb + 14u], scene_pack[sb + 15u], u, v, (sflags & 2u) != 0u);
        let a = samp.w * sm(0.35, 0.55, facing);
        let ink = select(samp.xyz, sp_vec3(sb + 17u), (sflags & 1u) != 0u);
        q.c = lerp3(q.c, ink, a);
        q.r = lerp1(q.r, 0.45, a);
        q.m = lerp1(q.m, 0.0, a);
    }
    store_sp_a(g.idx, q);
}

// ---- Pass 3: `cs_layer_basic` (`wear`, `dirt`, `dust`, `vary`, `wet`) ----

@compute @workgroup_size(16, 16, 1)
fn cs_layer_basic(@builtin(global_invocation_id) gid: vec3<u32>) {
    let g = load_hit_geom(gid);
    if (!g.valid) {
        return;
    }
    let sh = U.pack_a.y + U.pack_c.z * 16u;
    let lb = U.pack_a.z + U.pack_c.w * 12u;
    let kind = scene_pack[lb];
    let a = sp_f32(lb + 1u);
    if (a == 0.0) {
        return;
    }
    let layer_idx = U.mode_cfg.y;
    let seed = vec2<u32>(7000u + layer_idx * 977u, 0u);
    let flags = scene_pack[sh + 2u];
    let painted = (flags & 1u) != 0u;
    let scanned = (flags & 2u) != 0u;
    let has_col = scene_pack[lb + 2u] != 0u;
    let col = sp_vec3(lb + 3u);
    let low = 1.0 - clamp((g.p.y - U.lo_diag.y) / max(U.hi_ao.y - U.lo_diag.y, 1e-4), 0.0, 1.0);
    var q = load_sp_buf(0u, g.idx);

    if (kind == 0u) { // wear
        let edge = max(near_sharp_edge(scene_pack[sh + 7u], g.p), 0.0);
        let chips = fbm3(g.p, 0.012, 4u, seed) * 0.5
            + fbm3(g.p, 0.0035, 3u, add64(seed, vec2<u32>(5u, 0u))) * 0.5;
        let patches = fbm3(g.p, 0.09, 5u, add64(seed, vec2<u32>(1u, 0u)));
        let st = fbm3(vec3<f32>(g.p.x * 14.0 + g.p.y * 6.0, g.p.y, g.p.z * 14.0 - g.p.y * 6.0), 0.05, 2u, add64(seed, vec2<u32>(2u, 0u)));
        let scratch = (1.0 - sm(0.0, 0.012, abs(st - 0.5)))
            * sm(0.55, 0.7, fbm3(g.p, 0.1, 2u, add64(seed, vec2<u32>(3u, 0u))));
        let edge_pow = select(0.0, pow(max(edge, 1e-12), 1.6), edge > 0.0);
        let at_edge = sm(0.95, 1.05, edge_pow * (0.6 + a) + (chips - 0.5) * 2.4);
        let at_patch = sm(0.0, 0.015, patches - (0.88 - 0.25 * a) + (chips - 0.5) * 0.25);
        let solid = !painted && q.m < 0.5 && !has_col && scanned;
        let k = select(max(max(at_edge, at_patch), scratch * a * 0.7), at_edge, solid);
        let metal_under = !has_col && q.m < 0.5 && painted;
        var under = col;
        if (!has_col) {
            if (metal_under || q.m >= 0.5) {
                under = lerp3(vec3<f32>(0.40, 0.385, 0.37), vec3<f32>(0.64, 0.645, 0.655), sm(0.75, 1.0, edge));
            } else {
                under = min(q.c * select(1.25, 1.12, solid) + vec3<f32>(select(0.14, 0.035, solid)), vec3<f32>(1.0));
            }
        }
        let grain = 0.85 + 0.3 * fbm3(g.p, 0.004, 2u, add64(seed, vec2<u32>(4u, 0u)));
        q.c = lerp3(q.c, under * grain, k);
        if (metal_under || q.m >= 0.5) {
            q.m = lerp1(q.m, 1.0, k);
            q.r = lerp1(q.r, 0.34, k);
        } else {
            q.r = lerp1(q.r, 0.75, k);
        }
        q.c = q.c * (1.0 - 0.3 * sm(0.0, 0.5, k) * (1.0 - sm(0.5, 1.0, k)));
    } else if (kind == 1u) { // dirt
        let hollow = max(near_sharp_edge(scene_pack[sh + 8u], g.p), 0.0);
        let big = fbm3(g.p, 0.16, 5u, seed);
        let fine = fbm3(g.p, 0.008, 3u, add64(seed, vec2<u32>(1u, 0u)));
        let ao_weight = select(1.4, 0.45, scanned);
        let v = hollow * 0.9 + low * low * low * 0.7 + (big - 0.5) * 0.7 + (1.0 - q.ao) * ao_weight + (fine - 0.5) * 0.7 + max(-g.n.y, 0.0) * 0.3;
        let k = sm(0.85 - 0.8 * a, 1.35 - 0.8 * a, v) * (0.55 + 0.45 * sm(0.3, 0.7, fine));
        let dirt_c = select(vec3<f32>(0.27, 0.20, 0.13), col, has_col) * (0.7 + 0.6 * fine);
        if (scanned) {
            let stained = vec3<f32>(
                q.c.x * lerp1(1.0, min(dirt_c.x * 2.2, 0.95), k),
                q.c.y * lerp1(1.0, min(dirt_c.y * 2.2, 0.95), k),
                q.c.z * lerp1(1.0, min(dirt_c.z * 2.2, 0.95), k),
            );
            q.c = lerp3(stained, dirt_c, k * 0.25);
        } else {
            q.c = lerp3(q.c, dirt_c, k);
        }
        q.r = lerp1(q.r, 0.95, k);
        q.m = lerp1(q.m, 0.0, k);
        q.ao = q.ao * (1.0 - 0.3 * hollow * a);
    } else if (kind == 3u) { // dust
        let hollow = max(near_sharp_edge(scene_pack[sh + 8u], g.p), 0.0);
        let up = sm(0.55, 0.92, g.n.y);
        let soft = fbm3(g.p, 0.09, 4u, seed) - 0.5;
        let fine = fbm3(g.p, 0.0025, 2u, add64(seed, vec2<u32>(1u, 0u)));
        let ledge = max(q.n.y, 0.0) * (1.0 - up);
        let v = up * 1.05 + ledge * 1.4 + (1.0 - q.ao) * (0.5 + up) + hollow * 0.3 + soft * 0.7;
        let k = sm(0.75 - 0.65 * a, 1.45 - 0.65 * a, v) * (0.5 + 0.5 * sm(0.25, 0.7, fine)) * 0.9;
        q.c = lerp3(q.c, select(vec3<f32>(0.64, 0.59, 0.51), col, has_col) * (0.85 + 0.3 * fine), k);
        q.r = lerp1(q.r, 0.97, k);
        q.m = lerp1(q.m, 0.0, k);
    } else if (kind == 4u) { // vary
        let big = fbm3(g.p, 0.22, 4u, seed) - 0.5;
        let small = fbm3(g.p, 0.035, 3u, add64(seed, vec2<u32>(1u, 0u))) - 0.5;
        q.r = clamp(q.r + a * (big * 0.55 + small * 0.25), 0.04, 1.0);
        q.c = min(q.c * (1.0 + a * (big * 0.16 + small * 0.08)), vec3<f32>(1.0));
    } else if (kind == 5u) { // wet
        let pool = sm(0.52, 0.62, fbm3(g.p, 0.2, 4u, seed) + max(g.n.y, 0.0) * 0.08 + low * 0.08);
        let k = a * (0.55 + 0.45 * pool);
        q.c = q.c * (1.0 - 0.55 * k);
        q.r = lerp1(q.r, 0.04, a * (0.75 + 0.25 * pool));
        q.n = norm3(lerp3(q.n, g.n, a * pool * 0.9));
    }
    store_sp_a(g.idx, q);
}

// ---- Pass 4: `cs_layer_rust` (`rust` + `run_down_rust` + `eval_rust_mat`) ----

@compute @workgroup_size(16, 16, 1)
fn cs_layer_rust(@builtin(global_invocation_id) gid: vec3<u32>) {
    let g = load_hit_geom(gid);
    if (!g.valid) {
        return;
    }
    let sh = U.pack_a.y + U.pack_c.z * 16u;
    let lb = U.pack_a.z + U.pack_c.w * 12u;
    let a = sp_f32(lb + 1u);
    if (a == 0.0) {
        return;
    }
    let out_gid = scene_pack[sh + 7u];
    let in_gid = scene_pack[sh + 8u];
    let rust_oct = scene_pack[sh + 9u];
    let edge = max(near_sharp_edge(out_gid, g.p), 0.0);
    let hollow = max(near_sharp_edge(in_gid, g.p), 0.0);
    let low = 1.0 - clamp((g.p.y - U.lo_diag.y) / max(U.hi_ao.y - U.lo_diag.y, 1e-4), 0.0, 1.0);
    let has_col = scene_pack[lb + 2u] != 0u;
    let col = sp_vec3(lb + 3u);
    let seed = vec2<u32>(7000u + U.mode_cfg.y * 977u, 0u);
    let s1 = add64(seed, vec2<u32>(1u, 0u));
    let s2 = add64(seed, vec2<u32>(2u, 0u));
    var q = load_sp_buf(0u, g.idx);

    let big = fbm3(g.p, 0.11, 5u, seed);
    let fine = fbm3(g.p, 0.01, 4u, s1);
    let v = edge * 0.3 + hollow * 0.45 + low * low * 0.25 + (big - 0.5) * 2.2 + (fine - 0.5) * 1.1;
    let k = sm(0.62 - 0.62 * a, 0.68 - 0.62 * a, v);

    var stain = 0.0;
    if (abs(g.n.y) <= 0.7 && k < 1.0 && g.p.y < U.hi_ao.y) {
        let column = fbm3(vec3<f32>(g.p.x, g.p.y * 0.05, g.p.z), 0.011, 3u, s2);
        let thread = sm(0.5, 0.68, column);
        if (thread > 0.0) {
            // World-space sources, including the upper rim, match finish/effects.rs.
            let drift = fbm3(vec3<f32>(g.p.x, 0.0, g.p.z), 0.05, 2u, add64(s2, vec2<u32>(1u, 0u)));
            let long_v = 0.08 + 0.45 * drift;
            let first = floor(g.p.y / 0.035 - drift) + 1.0;
            let bias = (a - 0.5) * 0.12;
            var best = 0.0;
            for (var i = 0; i < 16; i = i + 1) {
                let y = min((first + f32(i) + drift) * 0.035, U.hi_ao.y);
                let h = y - g.p.y;
                let t = h / long_v;
                let weight = 1.0 - t * t;
                if (best >= weight) { break; }
                let o = vec3<f32>(g.p.x, y, g.p.z);
                let cloud = fbm3(o, 0.11, 3u, seed);
                if (cloud + 0.16 + bias > 0.65) {
                    let spot = cloud + max(near_sharp_edge(out_gid, o), 0.0) * 0.16 + bias;
                    best = max(best, sm(0.65, 0.75, spot) * weight * sm(0.0, 0.01, h));
                }
                if (y >= U.hi_ao.y) { break; }
            }
            stain = best * thread * (1.0 - k);
        }
    }

    q.c = lerp3(q.c, lerp3(vec3<f32>(0.62, 0.36, 0.17), vec3<f32>(0.33, 0.16, 0.07), stain), min(stain * 1.1, 0.88));
    q.r = lerp1(q.r, 0.72, stain);
    q.m = lerp1(q.m, 0.0, stain);
    if (k > 0.0) {
        let ax = select(g.p.x, g.p.z, abs(g.n.x) > abs(g.n.z));
        let by_c = select(g.p.y, g.p.z, abs(g.n.y) > 0.7);
        let rt = eval_rust_mat(ax / RUST_REPEAT, by_c / RUST_REPEAT, rust_oct);
        q.c = lerp3(q.c, select(rt.c, col * (0.6 + 0.8 * rt.h), has_col), k);
        q.r = lerp1(q.r, rt.r, k);
        q.m = lerp1(q.m, 0.0, k);
        var gr = vec3<f32>(
            fbm3(vec3<f32>(g.p.x + 0.0015, g.p.y, g.p.z), 0.01, 4u, s1) - fine,
            fbm3(vec3<f32>(g.p.x, g.p.y + 0.0015, g.p.z), 0.01, 4u, s1) - fine,
            fbm3(vec3<f32>(g.p.x, g.p.y, g.p.z + 0.0015), 0.01, 4u, s1) - fine,
        );
        gr = gr - g.n * dot(gr, g.n);
        q.n = norm3(q.n - gr * (2.2 * k));
    }
    store_sp_a(g.idx, q);
}

// ---- Pass 5: `cs_layer_water` (`lake`, `river`, `puddle`) ----

fn shore_distance(x: f32, z: f32, lo: vec2<f32>) -> f32 {
    let sh_off = U.pack_c.y;
    let step = vec2<f32>(sp_f32(sh_off), sp_f32(sh_off + 1u));
    let gx = clamp((x - lo.x) / step.x, 0.0, 382.999);
    let gz = clamp((z - lo.y) / step.y, 0.0, 382.999);
    let ix = u32(gx);
    let iz = u32(gz);
    let tx = gx - f32(ix);
    let tz = gz - f32(iz);
    let base = sh_off + 2u;
    let a00 = sp_f32(base + iz * 384u + ix);
    let a10 = sp_f32(base + iz * 384u + ix + 1u);
    let a01 = sp_f32(base + (iz + 1u) * 384u + ix);
    let a11 = sp_f32(base + (iz + 1u) * 384u + ix + 1u);
    return lerp1(lerp1(a00, a10, tx), lerp1(a01, a11, tx), tz);
}

fn water_wave_h(a: f32, c: f32, river: bool, puddle: bool, seed: vec2<u32>) -> f32 {
    let squash = select(0.75, 0.28, river);
    var qx = a * squash;
    var qz = c;
    let w = noise3(vec3<f32>(qx * 2.3, 0.3, qz * 2.3), add64(seed, vec2<u32>(9u, 0u))) - 0.5;
    qx = qx + w * 0.12;
    qz = qz + w * 0.18;
    let gust = 0.35 + 1.3 * noise3(vec3<f32>(a * 0.9, 0.7, c * 0.9), add64(seed, vec2<u32>(5u, 0u)));
    let o1 = noise3(vec3<f32>(qx / select(0.42, 0.11, puddle), 0.5, qz / select(0.42, 0.11, puddle)), add64(seed, vec2<u32>(1u, 0u))) - 0.5;
    let o2 = noise3(vec3<f32>(qx / select(0.15, 0.035, puddle), 0.5, qz / select(0.15, 0.035, puddle)), add64(seed, vec2<u32>(2u, 0u))) - 0.5;
    if (puddle) {
        return o1 * 0.0007 + o2 * 0.00022 * gust;
    }
    let o3 = noise3(vec3<f32>(qx / 0.052, 0.5, qz / 0.052), add64(seed, vec2<u32>(3u, 0u))) - 0.5;
    let o4 = noise3(vec3<f32>(qx / 0.019, 0.5, qz / 0.019), add64(seed, vec2<u32>(4u, 0u))) - 0.5;
    return (o1 * 0.04 + o2 * 0.016 * gust + o3 * 0.0048 * gust) * select(1.0, 1.35, river) + o4 * 0.0011 * gust;
}

@compute @workgroup_size(16, 16, 1)
fn cs_layer_water(@builtin(global_invocation_id) gid: vec3<u32>) {
    let g = load_hit_geom(gid);
    if (!g.valid || g.n.y <= 0.7) {
        return;
    }
    let sh = U.pack_a.y + U.pack_c.z * 16u;
    if ((scene_pack[sh + 2u] & 4u) == 0u) {
        return;
    }
    let lb = U.pack_a.z + U.pack_c.w * 12u;
    let kind = scene_pack[lb];
    let depth = sp_f32(lb + 1u) * 10.0;
    if (depth == 0.0) {
        return;
    }
    let has_col = scene_pack[lb + 2u] != 0u;
    let col = sp_vec3(lb + 3u);
    let flow = scene_pack[sh + 10u];
    let shore_lo = vec2<f32>(sp_f32(sh + 13u), sp_f32(sh + 14u));
    let seed = vec2<u32>(7000u + U.mode_cfg.y * 977u, 0u);
    let river = kind == 7u;
    let puddle = kind == 8u;
    let d = shore_distance(g.p.x, g.p.z, shore_lo);
    let along_v = select(g.p.x, g.p.z, flow != 0u);
    let across_v = select(g.p.z, g.p.x, flow != 0u);
    let e = 0.004;
    let h = water_wave_h(along_v, across_v, river, puddle, seed);
    let calm = 0.35 + 0.65 * sm(0.0, 0.18, d);
    let s0 = (water_wave_h(along_v + e, across_v, river, puddle, seed) - h) / e * calm;
    let s1 = (water_wave_h(along_v, across_v + e, river, puddle, seed) - h) / e * calm;
    let steep = select(1.7, 1.0, puddle);
    let wnrm = norm3(vec3<f32>(-select(s0, s1, flow != 0u) * steep, 1.0, -select(s1, s0, flow != 0u) * steep));
    let silt = fbm3(g.p, 0.21, 4u, add64(seed, vec2<u32>(20u, 0u))) - 0.5;
    let stone = fbm3(g.p, 0.028, 3u, add64(seed, vec2<u32>(21u, 0u))) - 0.5;
    let grit = noise3(g.p / 0.006, add64(seed, vec2<u32>(22u, 0u))) - 0.5;
    if (puddle) {
        let edge = d + (fbm3(g.p, 0.045, 4u, add64(seed, vec2<u32>(30u, 0u))) - 0.5) * 0.11 + grit * 0.01;
        let wk = sm(0.09, 0.13, edge);
        let mud = vec3<f32>(0.42, 0.33, 0.23) * (1.0 + stone * 1.1 + grit * 0.7);
        let pool = select(vec3<f32>(0.23, 0.19, 0.14), col, has_col) * (1.0 + silt * 0.5);
        let damp = sm(0.01, 0.08, edge);
        let fnrm = select(norm3(vec3<f32>(stone * 0.5 + grit * 0.4, 1.0, grit * 0.5 - stone * 0.3)), wnrm, wk > 0.5);
        store_sp_a(g.idx, ShadedPoint(clamp(lerp3(mud * (1.0 - 0.4 * damp), pool, wk), vec3<f32>(0.0), vec3<f32>(1.0)), lerp1(0.85 - 0.6 * damp + grit * 0.2, 0.03, wk), 0.0, 1.0, fnrm));
        return;
    }
    let under = clamp(d * 0.55 + silt * min(depth, 0.7) * 0.4 + stone * 0.05, 0.0, depth);
    let bed = vec3<f32>(0.66, 0.58, 0.40) * (1.0 + stone * 0.9 + grit * 0.45 + silt * 0.3);
    let clear_c = select(vec3<f32>(0.16, 0.46, 0.47), vec3<f32>(0.27, 0.42, 0.31), river);
    let deep_c = select(select(vec3<f32>(0.05, 0.20, 0.30), vec3<f32>(0.12, 0.23, 0.18), river), col, has_col);
    var color = lerp3(bed, clear_c, clamp(1.0 - exp(-under / 0.34), 0.0, 1.0));
    color = lerp3(color, deep_c, sm(0.15, 0.9, under / max(depth, 0.05)));
    var rough = 0.035 + 0.05 * sm(0.4, 0.8, fbm3(vec3<f32>(along_v * 0.4, 0.0, across_v), 0.6, 3u, add64(seed, vec2<u32>(23u, 0u))));
    let wide = select(0.085, 0.11, river);
    let ragged = d + (fbm3(g.p, 0.09, 4u, add64(seed, vec2<u32>(40u, 0u))) - 0.5) * wide * 3.2 + grit * 0.012;
    let lace = fbm3(g.p, 0.022, 3u, add64(seed, vec2<u32>(41u, 0u)));
    let holes = noise3(g.p / 0.008, add64(seed, vec2<u32>(42u, 0u)));
    var foam = max((1.0 - sm(wide * 0.3, wide, ragged)) * sm(0.36, 0.56, lace * 0.7 + holes * 0.3), (1.0 - sm(0.004, 0.018, ragged)) * 0.9);
    if (river) {
        let strk = fbm3(vec3<f32>(along_v * 0.22, 0.0, across_v * 1.4 + silt * 0.3), 0.16, 4u, add64(seed, vec2<u32>(43u, 0u)));
        foam = max(foam, sm(0.62, 0.74, strk) * sm(0.45, 0.7, lace * 0.6 + holes * 0.4) * 0.8);
    }
    let white = 0.86 + grit * 0.2;
    color = lerp3(color, vec3<f32>(white, white * 1.02, white * 1.02), clamp(foam, 0.0, 1.0));
    store_sp_a(g.idx, ShadedPoint(clamp(color, vec3<f32>(0.0), vec3<f32>(1.0)), lerp1(rough, 0.85, foam), 0.0, 1.0, wnrm));
}

// ---- Pass 6a: `cs_mask_simple` (one RPN op per dispatch on `mask_stack`) ----

@compute @workgroup_size(16, 16, 1)
fn cs_mask_simple(@builtin(global_invocation_id) gid: vec3<u32>) {
    let g = load_hit_geom(gid);
    if (!g.valid) {
        return;
    }
    let padded = U.tile_rect.w;
    let plane = padded * padded;
    let sp = U.mode_cfg.w;
    let pc = U.pack_c.z;
    let mask_id = U.pack_c.w;
    let op = scene_pack[pc];
    if (op == 14u) { // OP_NOT
        let idx = (sp - 1u) * plane + g.idx;
        mask_stack[idx] = 1.0 - mask_stack[idx];
        return;
    }
    if (op == 15u) { // OP_TIMES
        let idx = (sp - 1u) * plane + g.idx;
        mask_stack[idx] = clamp(sp_f32(pc + 1u) * mask_stack[idx], 0.0, 1.0);
        return;
    }
    if (op == 16u) { // OP_ANY2
        let a = mask_stack[(sp - 2u) * plane + g.idx];
        let b = mask_stack[(sp - 1u) * plane + g.idx];
        mask_stack[(sp - 2u) * plane + g.idx] = 1.0 - (1.0 - a) * (1.0 - b);
        return;
    }
    if (op == 17u) { // OP_BOTH2
        let a = mask_stack[(sp - 2u) * plane + g.idx];
        let b = mask_stack[(sp - 1u) * plane + g.idx];
        mask_stack[(sp - 2u) * plane + g.idx] = a * b;
        return;
    }
    let fp = apply_mask_frame(mask_id, g.p, g.n);
    var v = 0.0;
    if (op == 0u) { // OP_ALL
        v = 1.0;
    } else if (op == 1u) { // OP_RAMP
        let x = dot(fp.p, sp_vec3(pc + 1u));
        let f0 = sp_f32(pc + 4u);
        let f1 = sp_f32(pc + 5u);
        if (abs(f1 - f0) < fp.px) {
            v = clamp(0.5 + (x - f0) / max(fp.px, 1e-9), 0.0, 1.0);
        } else {
            let t = clamp((x - f0) / (f1 - f0), 0.0, 1.0);
            v = t * t * (3.0 - 2.0 * t);
        }
    } else if (op == 2u) { // OP_FACING
        let ang = sp_f32(pc + 4u);
        let turned = acos(clamp(dot(fp.n, sp_vec3(pc + 1u)), -1.0, 1.0)) * (180.0 / PI);
        let w = max(ang * 0.25, 3.0);
        v = 1.0 - sm(ang - w, ang + w, turned);
    } else if (op == 3u) { // OP_IN_BOX
        let m3 = min(fp.p - sp_vec3(pc + 1u), sp_vec3(pc + 4u) - fp.p);
        v = mask_edge(min(m3.x, min(m3.y, m3.z)), 0.0, fp.px);
    } else if (op == 4u) { // OP_IN_BALL
        v = mask_edge(sp_f32(pc + 4u) - length(fp.p - sp_vec3(pc + 1u)), 0.0, fp.px);
    } else if (op == 5u) { // OP_POINT
        let base_pt = U.pack_c.x + scene_pack[pc + 1u] * 3u;
        let pts_cnt = scene_pack[pc + 2u];
        let reach = sp_f32(pc + 3u);
        var best_d = 1e30;
        if (pts_cnt == 1u) {
            best_d = length(fp.p - sp_vec3(base_pt));
        } else {
            for (var i = 0u; i + 1u < pts_cnt; i = i + 1u) {
                let w0 = sp_vec3(base_pt + i * 3u);
                let dv = sp_vec3(base_pt + (i + 1u) * 3u) - w0;
                let t = clamp(dot(fp.p - w0, dv) / max(dot(dv, dv), 1e-20), 0.0, 1.0);
                best_d = min(best_d, length(fp.p - (w0 + dv * t)));
            }
        }
        v = max(1.0 - best_d / reach, 0.0);
    } else if (op == 9u) { // OP_NOISE
        let sz = sp_f32(pc + 1u);
        let nv = fbm3(aslant(fp.p), sz, 4u, vec2<u32>(scene_pack[pc + 4u], scene_pack[pc + 5u]));
        let w = max(max(sp_f32(pc + 3u) * 0.2, fp.px / sz * 0.5), 1e-4);
        let lvl = sp_f32(pc + 2u);
        v = sm(lvl - w, lvl + w, nv);
    }
    mask_stack[sp * plane + g.idx] = v;
}

// ---- Pass 6b: `cs_mask_bvh` (`OP_PART` = 6, `OP_CURVED` = 8) ----

@compute @workgroup_size(16, 16, 1)
fn cs_mask_bvh(@builtin(global_invocation_id) gid: vec3<u32>) {
    let g = load_hit_geom(gid);
    if (!g.valid) {
        return;
    }
    let plane = U.tile_rect.w * U.tile_rect.w;
    let sp = U.mode_cfg.w;
    let pc = U.pack_c.z;
    let fp = apply_mask_frame(U.pack_c.w, g.p, g.n);
    let op = scene_pack[pc];
    let root_n = scene_pack[pc + 1u];
    let has_t = scene_pack[pc + 2u];
    let arg = sp_f32(pc + 3u);
    var v = 0.0;
    if (op == 6u) {
        if (bvh_holds(root_n, has_t, fp.p)) {
            v = 1.0;
        } else {
            let nr = bvh_nearest(root_n, has_t, fp.p, arg, false, fp.n);
            v = select(0.0, 1.0 - nr.x / arg, nr.x < arg);
        }
    } else {
        let nr = bvh_nearest(root_n, has_t, fp.p, 0.01, true, fp.n);
        v = sm(0.6, 1.4, select(0.0, nr.y * arg, nr.x < 0.01));
    }
    mask_stack[sp * plane + g.idx] = v;
}

// ---- Pass 6c: `cs_mask_grid` (`OP_LINES`=7, `OP_STRIPE`=10, `OP_STREAKS`=11, `OP_SPOTS`=12) ----

@compute @workgroup_size(16, 16, 1)
fn cs_mask_grid(@builtin(global_invocation_id) gid: vec3<u32>) {
    let g = load_hit_geom(gid);
    if (!g.valid) {
        return;
    }
    let plane = U.tile_rect.w * U.tile_rect.w;
    let sp = U.mode_cfg.w;
    let pc = U.pack_c.z;
    let fp = apply_mask_frame(U.pack_c.w, g.p, g.n);
    let op = scene_pack[pc];
    let grid_id = scene_pack[pc + 1u];
    let gh = U.pack_b.x + grid_id * 8u;
    let cell = sp_f32(gh);
    let slot_mask = scene_pack[gh + 1u];
    let table_off = scene_pack[gh + 2u];
    let list_off = scene_pack[gh + 3u];
    let item_off = scene_pack[gh + 4u];
    let stride = scene_pack[gh + 5u];
    let c = vec3<i32>(floor(fp.p / cell));

    var a0 = 0.0;
    var a1 = 0.0;
    var a2 = 0.0;
    var seed = vec2<u32>(0u, 0u);
    if (op == 7u) {
        a0 = sp_f32(pc + 2u);
    } else if (op == 10u) {
        a0 = sp_f32(pc + 2u);
        a1 = sp_f32(pc + 3u);
        a2 = sp_f32(pc + 4u);
    } else if (op == 11u) {
        a0 = sp_f32(pc + 2u);
        seed = vec2<u32>(scene_pack[pc + 3u], scene_pack[pc + 4u]);
    } else {
        seed = vec2<u32>(scene_pack[pc + 2u], scene_pack[pc + 3u]);
    }

    var best = select(0.0, a0, op == 7u);
    var round_v = 0.0;
    var cut = 1.0;
    var film = 0.0;
    var ragged = 1.0;
    if (op == 10u && a1 > 0.0) {
        ragged = 1.0 + a1 * (fbm3(fp.p, a2 * 1.2, 3u, vec2<u32>(41u, 0u)) - 0.5) * 2.4;
    }
    let s9 = add64(seed, vec2<u32>(9u, 0u));

    for (var ck = 0u; ck < 27u; ck = ck + 1u) {
        let dx = i32(ck % 3u) - 1;
        let dy = i32((ck / 3u) % 3u) - 1;
        let dz = i32(ck / 9u) - 1;
        let rel = lookup_grid_cell(slot_mask, table_off, c + vec3<i32>(dx, dy, dz));
        if (rel == NONE_U32) {
            continue;
        }
        let ls = list_off + rel;
        let many = scene_pack[ls];
        for (var i = 1u; i <= many; i = i + 1u) {
            let it = item_off + scene_pack[ls + i] * stride;
            if (op == 12u) {
                let sn = sp_vec3(it + 3u);
                if (dot(fp.n, sn) < 0.0) {
                    continue;
                }
                let sat = sp_vec3(it);
                let sr = sp_f32(it + 6u);
                let dist = over_surface(length(fp.p - sat), fp.n, sn);
                if (dist < sr * 1.5) {
                    let r = sr * (1.0 + (fbm3(fp.p, sr * 1.3, 2u, s9) - 0.5) * 1.1);
                    best = max(best, mask_edge(r - dist, sr * 0.22, fp.px));
                }
                continue;
            }
            let gn = sp_vec3(it + 6u);
            if (dot(fp.n, gn) < -0.3) {
                continue;
            }
            let a = sp_vec3(it);
            let d = sp_vec3(it + 3u);
            let l2 = sp_f32(it + 14u);
            let free = dot(fp.p - a, d) / l2;
            let t = clamp(free, 0.0, 1.0);
            let dist = over_surface(length(fp.p - (a + d * t)), fp.n, gn);
            if (op == 7u) {
                best = min(best, dist);
            } else if (op == 10u) {
                let end_flags = scene_pack[it + 13u];
                let w = lerp1(sp_f32(it + 11u), sp_f32(it + 12u), t);
                let kv = mask_edge(w * ragged - dist, a0, fp.px);
                if (free < 0.0 && (end_flags & 1u) != 0u) {
                    let stop = mask_edge(free * sqrt(l2), a0, fp.px);
                    cut = min(cut, stop);
                    best = max(best, min(kv, stop));
                } else if (free > 1.0 && (end_flags & 2u) != 0u) {
                    let stop = mask_edge((1.0 - free) * sqrt(l2), a0, fp.px);
                    cut = min(cut, stop);
                    best = max(best, min(kv, stop));
                } else if (free == t) {
                    best = max(best, kv);
                } else {
                    round_v = max(round_v, kv);
                }
            } else {
                let w = lerp1(sp_f32(it + 11u), sp_f32(it + 12u), t);
                if (dist >= w) {
                    continue;
                }
                let sv = lerp1(sp_f32(it + 9u), sp_f32(it + 10u), t);
                let ratio = dist / w;
                let across = 1.0 - ratio * ratio;
                if (sv >= 2.0) {
                    film = max(film, across * across * (1.0 - sm(0.2, 1.0, sv - 2.0)) * 0.5);
                } else {
                    best = max(best, sm(0.0, 0.6, across) * (1.0 - sm(0.35, 1.0, sv)));
                }
            }
        }
    }

    var out_v = best;
    if (op == 7u) {
        out_v = 1.0 - best / a0;
    } else if (op == 10u) {
        out_v = max(best, min(round_v, cut));
        if (a1 > 0.0 && out_v > 0.0) {
            out_v = out_v * (1.0 - a1 * sm(0.60, 0.72, fbm3(fp.p, a2 * 5.0, 3u, vec2<u32>(43u, 0u))));
        }
    } else if (op == 11u) {
        if (best == 0.0 && film == 0.0) {
            out_v = 0.0;
        } else {
            let drawn = fbm3(vec3<f32>(fp.p.x, fp.p.y * 0.06, fp.p.z), a0 * 0.10, 3u, seed);
            out_v = clamp(1.0 - (1.0 - best * (0.7 + 0.45 * drawn)) * (1.0 - film * (0.45 + 1.1 * drawn)), 0.0, 1.0);
        }
    }
    mask_stack[sp * plane + g.idx] = out_v;
}

// ---- Pass 6d: `cs_mask_letters` (`OP_LETTERS` = 13) ----

@compute @workgroup_size(16, 16, 1)
fn cs_mask_letters(@builtin(global_invocation_id) gid: vec3<u32>) {
    let g = load_hit_geom(gid);
    if (!g.valid) {
        return;
    }
    let plane = U.tile_rect.w * U.tile_rect.w;
    let sp = U.mode_cfg.w;
    let pc = U.pack_c.z;
    let fp = apply_mask_frame(U.pack_c.w, g.p, g.n);
    let lh = U.pack_b.w + scene_pack[pc + 1u] * 16u;
    let at = sp_vec3(lh);
    let dir = sp_vec3(lh + 3u);
    let deep = sp_f32(lh + 12u);
    let d = fp.p - at;
    if (dot(fp.n, dir) < 0.25 || abs(dot(d, dir)) > deep) {
        mask_stack[sp * plane + g.idx] = 0.0;
        return;
    }
    let right = sp_vec3(lh + 6u);
    let up = sp_vec3(lh + 9u);
    let bar_w = sp_f32(lh + 13u);
    let g_cnt = scene_pack[lh + 14u];
    let g_off = scene_pack[lh + 15u];
    let q = vec2<f32>(dot(d, right), dot(d, up));
    var best = 0.0;
    for (var gi = 0u; gi < g_cnt; gi = gi + 1u) {
        let gh = g_off + gi * 8u;
        let lo = vec2<f32>(sp_f32(gh), sp_f32(gh + 1u));
        let hi = vec2<f32>(sp_f32(gh + 2u), sp_f32(gh + 3u));
        if (q.x < lo.x - fp.px || q.x > hi.x + fp.px || q.y < lo.y - fp.px || q.y > hi.y + fp.px) {
            continue;
        }
        let seg_off = scene_pack[gh + 4u];
        let seg_cnt = scene_pack[gh + 5u];
        let bar_off = scene_pack[gh + 6u];
        let bar_cnt = scene_pack[gh + 7u];
        var far2 = 1e30;
        var inside_hit = false;
        for (var si = 0u; si < seg_cnt; si = si + 1u) {
            let sb = seg_off + si * 4u;
            let a = vec2<f32>(sp_f32(sb), sp_f32(sb + 1u));
            let b = vec2<f32>(sp_f32(sb + 2u), sp_f32(sb + 3u));
            let e = b - a;
            let f = q - a;
            let t = clamp(dot(e, f) / max(dot(e, e), 1e-20), 0.0, 1.0);
            let diff = f - e * t;
            far2 = min(far2, dot(diff, diff));
            if ((a.y > q.y) != (b.y > q.y)) {
                let x_cross = a.x + (q.y - a.y) / (b.y - a.y) * (b.x - a.x);
                if (q.x < x_cross) {
                    inside_hit = !inside_hit;
                }
            }
        }
        let dist = sqrt(far2);
        var signed_d = select(-dist, dist, inside_hit);
        for (var bi = 0u; bi < bar_cnt; bi = bi + 1u) {
            let bb = bar_off + bi * 3u;
            let bx = sp_f32(bb);
            if (q.y > sp_f32(bb + 1u) && q.y < sp_f32(bb + 2u)) {
                signed_d = min(signed_d, abs(q.x - bx) - bar_w);
            }
        }
        best = max(best, mask_edge(signed_d, 0.0, fp.px));
    }
    mask_stack[sp * plane + g.idx] = best;
}

// ---- Pass 7: `cs_coat_blend` (blends `before` + `on` via `mask_stack[0]` + bevel normal) ----

@compute @workgroup_size(16, 16, 1)
fn cs_coat_blend(@builtin(global_invocation_id) gid: vec3<u32>) {
    let g = load_hit_geom(gid);
    if (!g.valid) {
        return;
    }
    let before_which = U.mode_cfg.y; // 1 = pbr_b, 2 = pbr_saved
    let lb = U.pack_a.z + U.pack_c.w * 12u;
    let depth_m = sp_f32(lb + 9u);
    let coat_px = sp_f32(lb + 10u);
    let k = mask_stack[g.idx];
    let before = load_sp_buf(before_which, g.idx);
    if (k <= 0.0) {
        store_sp_a(g.idx, before);
        return;
    }
    let on = load_sp_buf(0u, g.idx);
    // Plain paint on lacquer keeps the relief beneath it. Depth still raises the edge.
    var n = before.n;
    if ((scene_pack[lb + 6u] & 2u) == 0u) {
        n = norm3(lerp3(before.n, on.n, k));
    }
    var out = ShadedPoint(
        lerp3(before.c, on.c, k),
        lerp1(before.r, on.r, k),
        lerp1(before.m, on.m, k),
        lerp1(before.ao, on.ao, k),
        n,
    );
    if (depth_m != 0.0) {
        let padded = i32(U.tile_rect.w);
        let lx = i32(gid.x);
        let ly = i32(gid.y);
        let has_xm = lx > 0 && tile_hits[u32(ly * padded + lx - 1)].x == g.ti;
        let has_xp = lx + 1 < padded && tile_hits[u32(ly * padded + lx + 1)].x == g.ti;
        let has_ym = ly > 0 && tile_hits[u32((ly - 1) * padded + lx)].x == g.ti;
        let has_yp = ly + 1 < padded && tile_hits[u32((ly + 1) * padded + lx)].x == g.ti;
        if ((has_xm || has_xp) && (has_ym || has_yp)) {
            let xm_i = u32(ly * padded + max(lx - 1, 0));
            let xp_i = u32(ly * padded + min(lx + 1, padded - 1));
            let ym_i = u32(max(ly - 1, 0) * padded + lx);
            let yp_i = u32(min(ly + 1, padded - 1) * padded + lx);
            let mx0 = select(k, mask_stack[xm_i], has_xm);
            let mx1 = select(k, mask_stack[xp_i], has_xp);
            let my0 = select(k, mask_stack[ym_i], has_ym);
            let my1 = select(k, mask_stack[yp_i], has_yp);
            let dkdx = (mx1 - mx0) / select(1.0, 2.0, has_xm && has_xp);
            let dkdy = (my1 - my0) / select(1.0, 2.0, has_ym && has_yp);
            let tb = g.ti * 12u;
            let p_at = fn_pos_at(tb, g.ti, select(g.idx, xm_i, has_xm));
            let p_xp = fn_pos_at(tb, g.ti, select(g.idx, xp_i, has_xp));
            let p_ym = fn_pos_at(tb, g.ti, select(g.idx, ym_i, has_ym));
            let p_yp = fn_pos_at(tb, g.ti, select(g.idx, yp_i, has_yp));
            let ex = (p_xp - p_at) / select(1.0, 2.0, has_xm && has_xp);
            let ey = (p_yp - p_ym) / select(1.0, 2.0, has_ym && has_yp);
            let scale_d = depth_m / max(coat_px, 1e-6);
            let grad = norm3(ex) * clamp(dkdx * scale_d * coat_px / max(length(ex), 1e-6), -1.2, 1.2)
                + norm3(ey) * clamp(dkdy * scale_d * coat_px / max(length(ey), 1e-6), -1.2, 1.2);
            let grad_t = grad - g.n * dot(grad, g.n);
            out.n = norm3(out.n - grad_t);
        }
    }
    store_sp_a(g.idx, out);
}

fn fn_pos_at(tb: u32, ti: u32, idx: u32) -> vec3<f32> {
    let h = tile_hits[idx];
    if (h.x != ti) {
        return vec3<f32>(0.0);
    }
    let b1 = bitcast<f32>(h.y);
    let b2 = bitcast<f32>(h.z);
    let b0 = 1.0 - b1 - b2;
    return render_tris[tb].xyz * b0 + render_tris[tb + 1u].xyz * b1 + render_tris[tb + 2u].xyz * b2;
}

// ---- Pass 8: `cs_pack_tangent` (world `ShadedPoint` in `pbr_a` -> packed `u8[3]` in `pbr_b`) ----

@compute @workgroup_size(16, 16, 1)
fn cs_pack_tangent(@builtin(global_invocation_id) gid: vec3<u32>) {
    let padded = U.tile_rect.w;
    if (gid.x >= padded || gid.y >= padded) {
        return;
    }
    let idx = gid.y * padded + gid.x;
    let out_base = idx * 3u;
    let g = load_hit_geom(gid);
    if (!g.valid) {
        pbr_b[out_base] = 0u;
        pbr_b[out_base + 1u] = 0u;
        pbr_b[out_base + 2u] = 0u;
        return;
    }
    let q = load_sp_buf(0u, idx);
    let tb = g.ti * 12u;
    let t0 = render_tris[tb + 6u].xyz;
    let up0 = render_tris[tb + 7u].xyz;
    let t = norm3(t0 - g.n * dot(t0, g.n));
    var up2 = cross(g.n, t);
    if (dot(up2, up0) < 0.0) {
        up2 = -up2;
    }
    let tn = norm3(vec3<f32>(dot(q.n, t), dot(q.n, up2), max(dot(q.n, g.n), 0.3)));
    pbr_b[out_base] = (1u << 24u) | to_byte(q.c.x) | (to_byte(q.c.y) << 8u) | (to_byte(q.c.z) << 16u);
    pbr_b[out_base + 1u] = to_byte(tn.x * 0.5 + 0.5) | (to_byte(tn.y * 0.5 + 0.5) << 8u) | (to_byte(tn.z * 0.5 + 0.5) << 16u);
    pbr_b[out_base + 2u] = to_byte(q.ao) | (to_byte(clamp(q.r, 0.03, 1.0)) << 8u) | (to_byte(q.m) << 16u);
}

// ---- Legacy `bake.rs` non-Finish Weathering Mode (`main_legacy`) ----

@compute @workgroup_size(16, 16, 1)
fn main_legacy(@builtin(global_invocation_id) gid: vec3<u32>) {
    let padded = U.tile_rect.w;
    if (gid.x >= padded || gid.y >= padded) {
        return;
    }
    let idx = gid.y * padded + gid.x;
    let out_base = idx * 3u;
    let g = load_hit_geom(gid);
    if (!g.valid) {
        pbr_b[out_base] = 0u;
        pbr_b[out_base + 1u] = 0u;
        pbr_b[out_base + 2u] = 0u;
        return;
    }
    let halo = i32(U.mode_cfg.x);
    let size = U.tile_rect.z;
    let gx = u32(clamp(i32(U.tile_rect.x) - halo + i32(gid.x), 0, i32(size) - 1));
    let gy = u32(clamp(i32(U.tile_rect.y) - halo + i32(gid.y), 0, i32(size) - 1));
    let base_px = decode_tile_texel(0u, gx, gy);
    var alb = base_px.c;
    var nrm = norm3(base_px.n * 2.0 - vec3<f32>(1.0));
    var ao = base_px.o.x;
    var rg = base_px.o.y;
    var met: u32 = select(0u, 255u, base_px.o.z > 0.5);

    let tb = g.ti * 12u;
    let ec = render_tris[tb + 10u];
    let vc = render_tris[tb + 11u];
    let e_conv = max(max(ec.x * (1.0 - min(g.bary.z * 3.0, 1.0)), ec.y * (1.0 - min(g.bary.x * 3.0, 1.0))), ec.z * (1.0 - min(g.bary.y * 3.0, 1.0)));
    let convex = clamp(max(e_conv, (g.bary.x * vc.x + g.bary.y * vc.y + g.bary.z * vc.z) * 0.65), 0.0, 1.0);
    let concave = clamp(max(ec.w * 0.7, vc.w), 0.0, 1.0);

    let px_uv = 1.0 / f32(size);
    let u = (f32(gx) + 0.5) * px_uv;
    let v = (f32(gy) + 0.5) * px_uv;
    let seed = vec2<u32>(U.seed_bvh.x, U.seed_bvh.y);
    let step_iso = vec2<u32>(0x27220A95u, 0x517CC1B7u);
    let step_ani = vec2<u32>(0x7F4A7C15u, 0x9E3779B9u);

    let hw_amt = U.legacy_a.w;
    if (hw_amt > 1e-4) {
        let h_above = max(g.p.y - U.rust_b.w, 0.0);
        if (h_above < U.legacy_b.z) {
            let grad = pow(1.0 - clamp(h_above / U.legacy_b.z, 0.0, 1.0), 1.5);
            if (grad * 1.5 * hw_amt > 0.02) {
                let splatter = tile_fbm_gen(u, v, 14, 14, 3u, step_iso, seed ^ vec2<u32>(0x606u, 0u));
                let mud_t = clamp(grad * (0.45 + 0.75 * splatter) * hw_amt * 1.25, 0.0, 0.90);
                if (mud_t > 0.02) {
                    let fine_dust = tile_fbm_gen(u, v, 48, 48, 2u, step_iso, seed ^ vec2<u32>(0x707u, 0u));
                    alb = lerp3(alb, clamp(U.legacy_a.xyz * (0.86 + 0.28 * fine_dust), vec3<f32>(0.05), vec3<f32>(0.95)), mud_t);
                    rg = lerp1(rg, clamp(0.84 + 0.12 * (fine_dust - 0.5), 0.68, 0.96), mud_t);
                    ao = clamp(ao * (1.0 - 0.14 * mud_t), 0.24, 1.0);
                    if (mud_t > 0.45) { met = 0u; }
                    nrm = norm3(vec3<f32>(nrm.x - (fine_dust - 0.5) * 0.28 * mud_t, nrm.y - (splatter - 0.5) * 0.28 * mud_t, max(nrm.z, 0.15)));
                }
            }
        }
    }

    let cao_amt = U.legacy_b.y;
    if (cao_amt > 1e-4) {
        let occ = clamp(max(1.0 - bvh_cavity_ao(g.p, g.n, g.ti, U.mode_cfg.w, U.lo_diag.w * 0.35), concave * 0.65), 0.0, 1.0);
        ao = clamp(ao * clamp(1.0 - occ * cao_amt * 0.72, 0.25, 1.0), 0.22, 1.0);
        if (occ * cao_amt * 1.20 > 0.18) {
            let grime_t = sm(0.18, 0.65, occ * cao_amt * (0.65 + 0.55 * tile_fbm_gen(u, v, 12, 12, 3u, step_iso, seed ^ vec2<u32>(0x404u, 0u))));
            if (grime_t > 0.02) {
                alb = lerp3(alb, vec3<f32>(0.09, 0.08, 0.07), grime_t * 0.68);
                rg = lerp1(rg, 0.78, grime_t * 0.60);
                if (grime_t > 0.55) { met = 0u; }
            }
        }
    }

    let ew_amt = U.legacy_b.x;
    if (ew_amt > 1e-4 && convex > 0.04) {
        if ((0.45 + 0.75 * ew_amt) * convex * 1.25 > 0.24) {
            let chip = tile_fbm_gen(u, v, 28, 28, 3u, step_iso, seed ^ vec2<u32>(0x101u, 0u));
            let wear_t = sm(0.24, 0.48, convex * (0.55 + 0.70 * chip) * (0.45 + 0.75 * ew_amt));
            if (wear_t > 0.02) {
                let scratch = tile_fbm_gen(u, v, 6, 96, 2u, step_ani, seed ^ vec2<u32>(0x303u, 0u));
                alb = lerp3(alb, clamp(vec3<f32>(0.76, 0.78, 0.81) * (0.92 + 0.16 * scratch), vec3<f32>(0.45), vec3<f32>(1.0)), wear_t);
                rg = lerp1(rg, clamp(0.22 + 0.12 * (1.0 - scratch), 0.12, 0.40), wear_t);
                if (wear_t > 0.5) { met = 255u; }
            }
        }
    }

    pbr_b[out_base] = (1u << 24u) | to_byte(alb.x) | (to_byte(alb.y) << 8u) | (to_byte(alb.z) << 16u);
    pbr_b[out_base + 1u] = to_byte(nrm.x * 0.5 + 0.5) | (to_byte(nrm.y * 0.5 + 0.5) << 8u) | (to_byte(nrm.z * 0.5 + 0.5) << 16u);
    pbr_b[out_base + 2u] = to_byte(ao) | (to_byte(clamp(rg, 0.03, 1.0)) << 8u) | (met << 16u);
}
