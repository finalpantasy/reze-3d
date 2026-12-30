// Path tracer for `reze film`: light is followed from the camera until it reaches the sky, the sun or a glowing part.
enable wgpu_ray_query;
enable wgpu_binding_array;

/// One shape as packed by reze-view (words), with its own plain places and triangle list for the ray structures.
struct Part { uv0: vec4f, uv1: vec4f, words: u32, stride: u32, flags: u32, material: u32, index: u32, pos: u32, pad: vec2u }
struct Mat {
  base: vec4f,
  glow: vec3f, metal: f32,
  rough: f32, bump: f32, occlusion: f32, cutoff: f32,
  coat: f32, coat_rough: f32, through: f32, ior: f32,
  shine: vec4f,
  flags: u32, second_uv: u32, p0: u32, p1: u32,
  moves: array<vec4f, 16>,
}
/// What the film adds to a material: picture numbers, how pictures repeat, and what solid glass swallows on the way.
struct More { sigma: vec3f, kind: u32, sheen: vec3f, sheen_rough: f32, wrap: u32, p0: u32, p1: u32, p2: u32, pics: array<u32, 8> }
struct SkyCell { end: u32, bounds: u32, pdf: f32 }
struct Glow { a: vec4f, e1: vec3f, material: u32, e2: vec3f, pad: f32, uv0: vec2f, uv1: vec2f, uv2: vec2f, pad2: vec2f }
struct Lamp { pos: vec3f, size: f32, dir: vec3f, spot: u32, color: vec3f, range: f32, outer: f32, inner: f32, pad: vec2f }
struct U {
  eye: vec3f, spread: f32,
  right: vec3f, lens: f32,       // right, up: half the picture at distance 1; lens: radius of the opening in meters
  up: vec3f, focus: f32,
  fwd: vec3f, ground: f32,
  size: vec2u, row0: u32, rows: u32,
  first: u32, count: u32, min_samples: u32, noise: f32,
  bounces: u32, ground_kind: u32, glow_count: u32, lamp_count: u32,
  pdf_size: vec2u, glow_total: f32, sky_up: f32,
  clamp_to: f32, env_height: f32, sun_half: f32, haze: f32,
  sun_dir: vec3f, backdrop: u32,
  sun: vec3f, fade: f32,         // sun: light on a surface facing it
  floor: vec4f,
  middle: vec3f, blades: u32,
  glints: array<vec4f, 4>,       // where a light for reflections alone stands, and the cosine of its half width
  glint_light: vec4f,            // how bright each is; 0: none
}

@group(0) @binding(0) var tlas: acceleration_structure;
@group(0) @binding(1) var<storage, read> pos: array<f32>;
@group(0) @binding(2) var<storage, read> idx: array<u32>;
@group(0) @binding(3) var<storage, read> words: array<u32>;
@group(0) @binding(4) var<storage, read> parts: array<Part>;
@group(0) @binding(5) var<storage, read> mats: array<Mat>;
@group(0) @binding(6) var<storage, read> mores: array<More>;
@group(0) @binding(7) var s_linear: sampler;
@group(0) @binding(8) var textures: binding_array<texture_2d<f32>>;
@group(0) @binding(9) var<storage, read> glows: array<Glow>;
@group(0) @binding(10) var<storage, read> lamps: array<Lamp>;

@group(1) @binding(0) var<uniform> u: U;
@group(1) @binding(1) var env: texture_2d<f32>;
@group(1) @binding(2) var<storage, read> sky_table: array<SkyCell>;
@group(1) @binding(3) var s_env: sampler;

@group(2) @binding(0) var<storage, read_write> film_color: array<vec4f>;   // sum rgb, sum lum^2
@group(2) @binding(1) var<storage, read_write> film_albedo: array<vec4f>;  // sum rgb, samples
@group(2) @binding(2) var<storage, read_write> film_shape: array<vec4f>;   // sum normal, model met
@group(2) @binding(3) var<storage, read_write> halves: array<vec2u>;       // half floats: color, albedo, normal
@group(2) @binding(4) var<storage, read_write> tally: array<atomic<u32>, 4>;

const PI = 3.14159265;
const NONE = 0xffffffffu;
const TANGENT = 1u; const UV0 = 2u; const UV1 = 4u; const COLOR = 8u;
const VOLUME = 1u; const PANE = 2u;
const AIM_GLOW = 3u;
/// Off when there is nothing to aim at: the code costs time even unused.
override LIGHTS: bool = true;
override SHEEN: bool = false;
override OPAQUE_STUDIO: bool = false;

// ---------------------------------------------------------------- random numbers (Owen-scrambled Sobol)
var<private> g_seed: u32;
var<private> g_index: u32;
var<private> g_dim: u32;
var<private> g_pcg: u32;
fn hash(x0: u32) -> u32 { var x = x0; x ^= x >> 16u; x *= 0x21f0aaadu; x ^= x >> 15u; x *= 0xd35a2d97u; x ^= x >> 15u; return x; }
fn lk(x0: u32, seed: u32) -> u32 { var x = x0; x += seed; x ^= x * 0x6c50b47cu; x ^= x * 0xb82f1e52u; x ^= x * 0xc7afe638u; x ^= x * 0x8d22f6e6u; return x; }
fn owen(x: u32, seed: u32) -> u32 { return reverseBits(lk(reverseBits(x), seed)); }
fn rand2() -> vec2f {
  g_dim += 1u;
  let s = hash(g_seed ^ (g_dim * 0x9e3779b9u));
  let i = owen(g_index, s) & 4095u;
  var y = 0u; var v = 0x80000000u;
  for (var k = i; k != 0u; k >>= 1u) { if (k & 1u) != 0u { y ^= v; } v ^= v >> 1u; }
  let a = reverseBits(lk(i, hash(s ^ 0x55u)));
  let b = owen(y, hash(s ^ 0xaau));
  return vec2f(f32(a >> 8u), f32(b >> 8u)) * (1.0 / 16777216.0);
}
fn rand_word() -> u32 { g_pcg = g_pcg * 747796405u + 2891336453u; let w = ((g_pcg >> ((g_pcg >> 28u) + 4u)) ^ g_pcg) * 277803737u; return (w >> 22u) ^ w; }
fn rand1() -> f32 { return f32(rand_word() >> 8u) * (1.0 / 16777216.0); }
/// Even choices for one see-through layer, so panes settle quickly and layers stay independent.
fn rand_layer(id: u32) -> f32 {
  let s = hash(g_seed ^ hash(id + 0x1234567u) ^ (g_dim * 0x9e3779b9u));
  return f32(reverseBits(lk(owen(g_index, s) & 4095u, hash(s ^ 0x55u))) >> 8u) * (1.0 / 16777216.0);
}
fn lum(c: vec3f) -> f32 { return dot(c, vec3f(0.2126, 0.7152, 0.0722)); }
fn most(c: vec3f) -> f32 { return max(c.x, max(c.y, c.z)); }
// Give faint reflections more paths. Dividing by the survival probability
// still preserves their energy, without turning each survivor full white.
fn path_chance(peak: f32) -> f32 {
  return min(sqrt(max(peak, 0.0)), 0.95);
}
fn power2(a: f32, b: f32) -> f32 { return a * a / max(a * a + b * b, 1e-30); }
fn held(c: vec3f, top: f32) -> vec3f { let l = lum(c); if l > top { return c * (top / l); } return c; }
fn basis(n: vec3f) -> mat3x3f {
  let s = select(-1.0, 1.0, n.z >= 0.0);
  let a = -1.0 / (s + n.z); let b = n.x * n.y * a;
  return mat3x3f(vec3f(1.0 + s * n.x * n.x * a, s * b, -s * n.x), vec3f(b, s + n.y * n.y * a, -n.y), n);
}

// ---------------------------------------------------------------- shape data
fn tri_of(p: ptr<function, Part>, t: u32) -> vec3u { let at = (*p).index + t * 3u; return vec3u(idx[at], idx[at + 1u], idx[at + 2u]); }
fn position(p: ptr<function, Part>, v: u32) -> vec3f { let a = ((*p).pos + v) * 3u; return vec3f(pos[a], pos[a + 1u], pos[a + 2u]); }
fn unfold(e: vec2f) -> vec3f {
  var n = vec3f(e, 1.0 - abs(e.x) - abs(e.y));
  let t = max(-n.z, 0.0);
  n.x -= select(-t, t, n.x >= 0.0); n.y -= select(-t, t, n.y >= 0.0);
  return normalize(n);
}
struct Frame { n: vec3f, t: vec4f }
fn frame_at(p: ptr<function, Part>, v: u32) -> Frame {
  let w = words[(*p).words + v * (*p).stride + 2u];
  var f: Frame;
  if ((*p).flags & TANGENT) == 0u { f.n = unfold(unpack2x16unorm(w) * 2.0 - 1.0); return f; }
  f.n = unfold(vec2f(f32(w & 4095u), f32((w >> 12u) & 4095u)) / 4095.0 * 2.0 - 1.0);
  let turn = f32((w >> 24u) & 127u) / 128.0 * 2.0 * PI;
  let b = basis(f.n);
  f.t = vec4f(b[0] * cos(turn) + b[1] * sin(turn), select(1.0, -1.0, (w >> 31u) == 1u));
  return f;
}
fn raw_uv(p: ptr<function, Part>, at: u32, v: u32, r: vec4f) -> vec2f {
  let w = words[(*p).words + v * (*p).stride + at];
  return vec2f(f32(w & 0xffffu), f32(w >> 16u)) * r.zw + r.xy;
}
fn uv_of(p: ptr<function, Part>, which: u32, v: u32) -> vec2f {
  let f = (*p).flags;
  if (which == 1u || (f & UV0) == 0u) && (f & UV1) != 0u { return raw_uv(p, select(3u, 4u, (f & UV0) != 0u), v, (*p).uv1); }
  if (f & UV0) != 0u { return raw_uv(p, 3u, v, (*p).uv0); }
  return vec2f(0.0);
}
fn color_at(p: ptr<function, Part>, v: u32) -> vec4f {
  let f = (*p).flags;
  let at = 3u + select(0u, 1u, (f & UV0) != 0u) + select(0u, 1u, (f & UV1) != 0u);
  let c = unpack4x8unorm(words[(*p).words + v * (*p).stride + at]);
  return vec4f(c.rgb * c.rgb, c.a);
}

struct Uv { a: vec2f, b: vec2f, lod: f32 }
fn read_uv(p: ptr<function, Part>, t: vec3u, w: vec3f, area: f32, width: f32) -> Uv {
  var uv: Uv;
  let u0 = uv_of(p, 0u, t.x); let d1 = uv_of(p, 0u, t.y) - u0; let d2 = uv_of(p, 0u, t.z) - u0;
  uv.a = u0 + d1 * w.y + d2 * w.z; uv.b = uv.a;
  if ((*p).flags & UV1) != 0u { uv.b = uv_of(p, 1u, t.x) * w.x + uv_of(p, 1u, t.y) * w.y + uv_of(p, 1u, t.z) * w.z; }
  uv.lod = 0.5 * log2(max(abs(d1.x * d2.y - d1.y * d2.x), 1e-14) / max(area, 1e-20)) + log2(max(width, 1e-9));
  return uv;
}
fn has(m: u32, k: u32) -> bool { return (mats[m].flags >> k & 1u) == 1u; }
/// Where a place outside the picture reads from: 0 holds the edge, 1 repeats (the sampler does that), 2 mirrors every other copy.
fn wrapped(q: f32, how: u32, edge: f32) -> f32 {
  if how == 1u { return q; }
  let at = select(q, 1.0 - abs(q - 2.0 * floor(q * 0.5) - 1.0), how == 2u);
  return clamp(at, edge, 1.0 - edge);
}
/// Picture k of a material; white where it has none.
fn sample_pic(m: u32, k: u32, uv: Uv) -> vec4f {
  if !has(m, k) { return vec4f(1.0); }
  let t = mores[m].pics[k];
  let c = select(uv.a, uv.b, (mats[m].second_uv >> k & 1u) == 1u);
  let x = mats[m].moves[k * 2u]; let y = mats[m].moves[k * 2u + 1u];
  let size = vec2f(textureDimensions(textures[t]));
  var q = vec2f(dot(x.xy, c) + x.z, dot(y.xy, c) + y.z);
  let lod = max(uv.lod + 0.5 * log2(max(size.x * size.y * abs(x.x * y.y - x.y * y.x), 1e-12)) - 0.5, 0.0);
  let edge = 0.5 / max(size / exp2(ceil(lod)), vec2f(1.0));
  let wrap = mores[m].wrap >> (k * 4u);
  q = vec2f(wrapped(q.x, wrap & 3u, edge.x), wrapped(q.y, wrap >> 2u & 3u, edge.y));
  return textureSampleLevel(textures[t], s_linear, q, lod);
}
fn sharp(uv: Uv) -> Uv { return Uv(uv.a, uv.b, -50.0); }

// ---------------------------------------------------------------- see-through parts met by a ray
fn pane_fresnel(ior: f32, c: f32) -> f32 {
  let r = (ior - 1.0) / (ior + 1.0); let k = 1.0 - c; let one = r * r + (1.0 - r * r) * k * k * k * k * k;
  return 2.0 * one / (1.0 + one);   // both faces of the pane
}
/// How much passes straight through this hit. `shade`: a shadow ray, to which panes and solid glass only give a tint.
fn see_through(part: u32, tri: u32, bary: vec2f, dir_obj: vec3f, shade: bool, sun: bool) -> vec3f {
  var p = parts[part];
  let m = p.material;
  let t = tri_of(&p, tri);
  let w = vec3f(1.0 - bary.x - bary.y, bary);
  let uv = sharp(read_uv(&p, t, w, 1.0, 1.0));
  var c = mats[m].base * sample_pic(m, 0u, uv);
  if (p.flags & COLOR) != 0u { c *= color_at(&p, t.x) * w.x + color_at(&p, t.y) * w.y + color_at(&p, t.z) * w.z; }
  let cut = mats[m].cutoff;
  if cut >= 0.0 { if c.a < cut { return vec3f(1.0); } c.a = 1.0; }
  if cut == -1.0 { c.a = 1.0; }
  let kind = mores[m].kind;
  if (kind & PANE) != 0u {
    if !shade { return vec3f(0.0); }
    let a = position(&p, t.x); let g = cross(position(&p, t.y) - a, position(&p, t.z) - a);
    return pane_tint(c) * (1.0 - pane_fresnel(mats[m].ior, abs(dot(normalize(g), normalize(dir_obj)))));
  }
  var thru = vec3f(1.0 - c.a);
  let through = mats[m].through * sample_pic(m, 7u, uv).r;
  if shade && through > 0.0 {
    let mr = sample_pic(m, 1u, uv);
    let clear = c.a * through * (1.0 - mats[m].metal * mr.b);
    let a = position(&p, t.x); let g = cross(position(&p, t.y) - a, position(&p, t.z) - a);
    let k = abs(dot(normalize(g), normalize(dir_obj)));
    if (kind & VOLUME) != 0u {
      // Only the sun is let through solid glass here: paths that find the sky through it count that in full.
      if sun { thru += clear * sqrt(max(c.rgb, vec3f(0.0))) * (1.0 - pane_fresnel(mats[m].ior, k) * 0.5) * exp(-mores[m].sigma * 0.02) * mix(0.35, 1.0, k); }
    } else if mats[m].rough * mr.g * bends(mats[m].ior) < 0.15 {
      thru += clear * max(c.rgb, vec3f(0.0)) * (1.0 - pane_fresnel(mats[m].ior, k));
    }
  }
  return thru;
}
/// Color of light that went through a pane described by color and alpha.
fn pane_tint(c: vec4f) -> vec3f { return mix(vec3f(1.0), c.rgb, clamp(c.a, 0.0, 1.0)) * (1.0 - clamp(c.a, 0.0, 1.0)); }
fn bends(ior: f32) -> f32 { return clamp(ior * 2.0 - 2.0, 0.0, 1.0); }

// RAYS
struct Hit { t: f32, part: u32, tri: u32, bary: vec2f, to_world: mat4x3f, to_object: mat4x3f, ground: bool, found: bool }
fn grounded(o: vec3f, d: vec3f) -> bool { return u.ground_kind != 0u && o.y > u.ground && d.y < 0.0; }
fn closest(o: vec3f, d: vec3f) -> Hit {
  var h: Hit;
  var tmax = 1e7;
  if grounded(o, d) { h.ground = true; h.found = true; h.t = (u.ground - o.y) / d.y; tmax = min(h.t * 1.00001 + 1e-5, 1e7); }
  var q: ray_query;
  rayQueryInitialize(&q, tlas, RayDesc(0u, 0xffu, 0.0, tmax, o, d));
  while rayQueryProceed(&q) {
    let c = rayQueryGetCandidateIntersection(&q);
    if c.kind == RAY_QUERY_INTERSECTION_TRIANGLE {
      let thru = see_through(c.instance_custom_data, c.primitive_index, c.barycentrics, c.world_to_object * vec4f(d, 0.0), false, false);
      if thru.x <= 0.0 || rand_layer(c.primitive_index * 64u + c.instance_custom_data) >= thru.x { rayQueryConfirmIntersection(&q); }
    }
  }
  let c = rayQueryGetCommittedIntersection(&q);
  if c.kind != RAY_QUERY_INTERSECTION_NONE {
    h.found = true; h.ground = false; h.t = c.t; h.part = c.instance_custom_data; h.tri = c.primitive_index;
    h.bary = c.barycentrics; h.to_world = c.object_to_world; h.to_object = c.world_to_object;
  }
  return h;
}
fn shadow_to(o: vec3f, d: vec3f, far: f32, sun: bool) -> vec3f {
  if grounded(o, d) && (u.ground - o.y) / d.y < far { return vec3f(0.0); }
  var through = vec3f(1.0);
  var q: ray_query;
  rayQueryInitialize(&q, tlas, RayDesc(4u, 0xffu, 0.0, far, o, d));
  while rayQueryProceed(&q) {
    let c = rayQueryGetCandidateIntersection(&q);
    if c.kind == RAY_QUERY_INTERSECTION_TRIANGLE {
      through *= see_through(c.instance_custom_data, c.primitive_index, c.barycentrics, c.world_to_object * vec4f(d, 0.0), true, sun);
      if most(through) < 0.004 { rayQueryConfirmIntersection(&q); through = vec3f(0.0); }
    }
  }
  if rayQueryGetCommittedIntersection(&q).kind != RAY_QUERY_INTERSECTION_NONE { return vec3f(0.0); }
  return through;
}
// END RAYS

// ---------------------------------------------------------------- sky and sun
fn env_uv(d: vec3f) -> vec2f { return vec2f(atan2(d.z, d.x) / (2.0 * PI) + 0.5, acos(clamp(d.y, -1.0, 1.0)) / PI); }
fn sky(d: vec3f) -> vec3f { return textureSampleLevel(env, s_env, env_uv(d), 0.0).rgb; }
fn sky_pdf(d: vec3f) -> f32 {
  let p = min(vec2u(env_uv(d) * vec2f(u.pdf_size)), u.pdf_size - 1u);
  return sky_table[p.y * u.pdf_size.x + p.x].pdf;
}
struct SkySample { d: vec3f, pdf: f32 }
// Use the residual inside each selected interval. Keeping the original
// sample order within a texel matters when a few cells carry most of the light.
struct SkyPick { index: u32, fraction: f32 }
fn sky_cell(base: u32, n: u32, r: f32, jitter: f32) -> SkyPick {
  let ticket = u32(r * 16777216.0);
  let range = sky_table[base + (ticket >> (24u - firstLeadingBit(n)))].bounds;
  var lo = range & 65535u; var hi = range >> 16u;
  while lo < hi {
    let mid = (lo + hi) >> 1u;
    if sky_table[base + mid].end <= ticket { lo = mid + 1u; } else { hi = mid; }
  }
  var start = 0u;
  if lo > 0u { start = sky_table[base + lo - 1u].end; }
  return SkyPick(lo, (f32(ticket - start) + jitter) / f32(sky_table[base + lo].end - start));
}
fn sky_sample() -> SkySample {
  let r = rand2(); let j = rand2();
  let base = u.pdf_size.x * u.pdf_size.y;
  let y = sky_cell(base, u.pdf_size.y, r.y, j.y);
  let row = y.index * u.pdf_size.x;
  let x = sky_cell(row, u.pdf_size.x, r.x, j.x);
  let line = base + y.index;
  let north = select(sky_table[line - 1u].pdf, 1.0, y.index == 0u);
  let z = mix(north, sky_table[line].pdf, y.fraction);
  let radius = sqrt(max(0.0, 1.0 - z * z));
  let phi = ((f32(x.index) + x.fraction) / f32(u.pdf_size.x) - 0.5) * 2.0 * PI;
  return SkySample(vec3f(radius * cos(phi), z, radius * sin(phi)), sky_table[row + x.index].pdf);
}
fn cone(half: f32) -> f32 { let s = sin(half * 0.5); return 4.0 * PI * s * s; }
fn has_sun() -> bool { return !OPAQUE_STUDIO && u.sun_half > 0.0; }
fn sun_pick() -> vec3f {
  let r = rand2(); let s = sin(u.sun_half * 0.5);
  let z = 1.0 - r.x * 2.0 * s * s; let st = sqrt(max(1.0 - z * z, 0.0)); let ph = 2.0 * PI * r.y;
  return basis(u.sun_dir) * vec3f(st * cos(ph), st * sin(ph), z);
}
fn on_sun(d: vec3f) -> bool { return has_sun() && length(d - u.sun_dir) <= 2.0 * sin(u.sun_half * 0.5); }

// ---------------------------------------------------------------- surfaces
struct Surface {
  p: vec3f, ng: vec3f, n: vec3f, nc: vec3f, nd: vec3f,
  base_normal: vec3f, // The smooth normal under a normal map, zero otherwise.
  diffuse: vec3f, a: f32, f0: vec3f, f90: f32, rough: f32,
  coat: f32, ac: f32, trans: f32, at_through: f32, tint: vec3f, ior: f32,
  glow: vec3f, back: bool, kind: u32, sigma: vec3f, unlit: bool,
  albedo: vec3f, ess: f32, ed: vec3f,
  sheen: vec3f, sr: f32, under: f32,
}
/// How much a rough mirror sends back, for f0 and f90. Constants: Karis, "Physically Based Shading on Mobile" (2014), after Lazarov.
fn split_sum(rough: f32, nov: f32) -> vec2f {
  let r = rough * vec4f(-1.0, -0.0275, -0.572, 0.022) + vec4f(1.0, 0.0425, 1.04, -0.04);
  let a = min(r.x * r.x, exp2(-9.28 * nov)) * r.x + r.y;
  return vec2f(-1.04, 1.04) * a + r.zw;
}
/// Part of the light one bounce of the glossy lobe sends back with no color taken (separable Smith GGX, F = 1), at 12 view
/// angles (across) and 12 roughnesses (down), ends included; from numeric sums over visible normals.
fn lobe_albedo(nov: f32, rough: f32) -> f32 {
  var table = array<f32, 144>(
    1.000, 1.000, 1.000, 1.000, 1.000, 1.000, 1.000, 1.000, 1.000, 1.000, 1.000, 1.000,
    0.926, 0.995, 0.999, 0.999, 1.000, 1.000, 1.000, 1.000, 1.000, 1.000, 1.000, 1.000,
    0.888, 0.937, 0.980, 0.991, 0.995, 0.997, 0.998, 0.998, 0.999, 0.999, 0.999, 1.000,
    0.907, 0.880, 0.923, 0.955, 0.972, 0.981, 0.986, 0.989, 0.991, 0.992, 0.993, 0.994,
    0.909, 0.871, 0.873, 0.898, 0.922, 0.940, 0.953, 0.962, 0.968, 0.973, 0.976, 0.978,
    0.899, 0.865, 0.846, 0.849, 0.864, 0.881, 0.897, 0.910, 0.922, 0.931, 0.938, 0.944,
    0.876, 0.846, 0.820, 0.808, 0.808, 0.815, 0.825, 0.837, 0.849, 0.860, 0.870, 0.879,
    0.841, 0.812, 0.783, 0.763, 0.752, 0.747, 0.747, 0.751, 0.757, 0.765, 0.773, 0.782,
    0.794, 0.764, 0.732, 0.706, 0.687, 0.673, 0.664, 0.658, 0.655, 0.655, 0.657, 0.659,
    0.737, 0.704, 0.668, 0.638, 0.613, 0.592, 0.575, 0.562, 0.550, 0.542, 0.535, 0.529,
    0.672, 0.635, 0.596, 0.562, 0.532, 0.507, 0.485, 0.466, 0.449, 0.434, 0.420, 0.409,
    0.602, 0.563, 0.519, 0.482, 0.450, 0.422, 0.397, 0.375, 0.355, 0.338, 0.321, 0.307);
  let p = clamp(vec2f(nov, rough) * 11.0, vec2f(0.0), vec2f(10.999));
  let i = vec2u(p); let f = fract(p); let k = i.y * 12u + i.x;
  return mix(mix(table[k], table[k + 1u], f.x), mix(table[k + 12u], table[k + 13u], f.x), f.y);
}
fn finish(s: ptr<function, Surface>, v: vec3f) {
  let nov = max(dot((*s).n, v), 0.02);
  let ab = split_sum((*s).rough, nov);
  (*s).ed = min(((*s).f0 * ab.x + (*s).f90 * ab.y) / clamp(ab.x + ab.y, 0.05, 1.0), vec3f(1.0));
  (*s).ess = lobe_albedo(nov, (*s).rough);
}
fn bend(n0: vec3f, v: vec3f) -> vec3f { let k = dot(n0, v); if k < 0.02 { return normalize(n0 + v * (0.02 - k)); } return n0; }
/// The nearest normal, toward the flat one, whose mirrored view does not point into the surface.
fn outward(n: vec3f, ng: vec3f, v: vec3f) -> vec3f {
  let iz = dot(v, ng); let low = min(0.9 * iz, 0.01); let nz = dot(n, ng);
  if iz <= 0.0 || 2.0 * dot(n, v) * nz - iz >= low { return n; }
  let side = n - ng * nz; let len = length(side);
  if len < 1e-6 { return n; }
  let x = side / len; let ix = dot(v, x);
  let a = ix * ix + iz * iz; let b = 2.0 * (a + iz * low); let c = (low + iz) * (low + iz);
  let r = sqrt(max(b * b - 4.0 * a * c, 0.0));
  let z2 = clamp(0.25 * select(b - r, b + r, ix < 0.0) / a, 0.0, 1.0);
  return x * sqrt(1.0 - z2) + ng * sqrt(z2);
}
/// Part of the light the sheen lobe sends back, at the middles of 8 view angles (across) by 8 roughnesses (down): the sheen term
/// in `reflect_eval` summed over the half sphere with `sheen_lambda`.
fn sheen_albedo(nov: f32, rough: f32) -> f32 {
  var table = array<f32, 64>(0.970, 0.084, 0.004, 0.000, 0.000, 0.000, 0.000, 0.000, 0.995, 0.399, 0.163, 0.062, 0.020, 0.005, 0.001, 0.000, 0.917, 0.512, 0.302, 0.175, 0.096, 0.049, 0.021, 0.006, 0.877, 0.561, 0.382, 0.259, 0.172, 0.110, 0.065, 0.031, 0.858, 0.589, 0.430, 0.317, 0.230, 0.165, 0.113, 0.070, 0.846, 0.604, 0.460, 0.355, 0.272, 0.209, 0.156, 0.110, 0.832, 0.609, 0.476, 0.378, 0.301, 0.240, 0.189, 0.145, 0.811, 0.604, 0.482, 0.391, 0.318, 0.262, 0.214, 0.172);
  let p = clamp(vec2f(nov, rough) * 8.0 - 0.5, vec2f(0.0), vec2f(6.999));
  let i = vec2u(p); let f = fract(p); let k = i.y * 8u + i.x;
  return mix(mix(table[k], table[k + 1u], f.x), mix(table[k + 8u], table[k + 9u], f.x), f.y);
}
/// Shadowing in cloth. Formula and constants: Estevez and Kulla, "Production Friendly Microfacet Sheen BRDF" (2017).
fn sheen_l(x: f32, p: array<f32, 5>) -> f32 { return p[0] / (1.0 + p[1] * pow(x, p[2])) + p[3] * x + p[4]; }
fn sheen_lambda(c: f32, rough: f32) -> f32 {
  let t = (1.0 - rough) * (1.0 - rough);
  let p = array<f32, 5>(mix(21.5473, 25.3245, t), mix(3.82987, 3.32435, t), mix(0.19823, 0.16801, t), mix(-1.97760, -1.27393, t), mix(-4.32054, -4.85967, t));
  let x = clamp(c, 0.0, 1.0);
  if x < 0.5 { return exp(sheen_l(x, p)); }
  return exp(2.0 * sheen_l(0.5, p) - sheen_l(1.0 - x, p));
}

// RGB retains the sampled Z, including after interpolation. Reconstruct
// it only for two-channel BC5 and the fallback texture (see Model::load).
fn mapped_normal(encoded: vec3f, scale: f32, flags: u32) -> vec3f {
  let xyz = encoded * 2.0 - 1.0;
  let z = select(sqrt(max(1.0 - dot(xyz.xy, xyz.xy), 1e-4)), xyz.z, (flags & 1024u) != 0u);
  let mapped = vec3f(xyz.xy * scale, z);
  if dot(mapped, mapped) < 1e-16 { return vec3f(0.0, 0.0, 1.0); }
  return normalize(mapped);
}

fn surface(h: ptr<function, Hit>, d: vec3f, width: f32, direct: bool) -> Surface {
  var s: Surface;
  var p = parts[(*h).part];
  let m = p.material;
  let t = tri_of(&p, (*h).tri);
  let w = vec3f(1.0 - (*h).bary.x - (*h).bary.y, (*h).bary);
  let a = position(&p, t.x); let e1 = position(&p, t.y) - a; let e2 = position(&p, t.z) - a;
  s.p = (*h).to_world * vec4f(a + e1 * w.y + e2 * w.z, 1.0);
  let go = cross(e1, e2);
  let ti = transpose(mat3x3f((*h).to_object[0], (*h).to_object[1], (*h).to_object[2]));
  let l1 = (*h).to_world * vec4f(e1, 0.0); let l2 = (*h).to_world * vec4f(e2, 0.0);
  let area = length(cross(l1, l2));
  s.back = dot(go, (*h).to_object * vec4f(d, 0.0)) > 0.0;
  let flip = select(1.0, -1.0, s.back);
  s.ng = normalize(ti * go) * flip;
  let v = -d;
  let f0 = frame_at(&p, t.x); let f1 = frame_at(&p, t.y); let f2 = frame_at(&p, t.z);
  var n = s.ng;
  let nw = ti * (f0.n * w.x + f1.n * w.y + f2.n * w.z);
  if dot(nw, nw) > 1e-20 { n = normalize(nw) * flip; }
  if dot(n, s.ng) < 0.0 { n = -n; }
  let uv = read_uv(&p, t, w, area, width);

  // The camera reads the full-size picture and lets its many samples do the averaging.
  var cuv = uv; if direct { cuv.lod = -50.0; }
  var c = mats[m].base * sample_pic(m, 0u, cuv);
  if (p.flags & COLOR) != 0u { c *= color_at(&p, t.x) * w.x + color_at(&p, t.y) * w.y + color_at(&p, t.z) * w.z; }
  let base = max(c.rgb, vec3f(0.0));
  let mr = sample_pic(m, 1u, uv);
  let metal = clamp(mats[m].metal * mr.b, 0.0, 1.0);
  s.rough = clamp(mats[m].rough * mr.g, 0.0, 1.0);
  s.n = n; s.nc = n;
  if has(m, 2u) {
    var tan: vec3f; var sgn = 1.0;
    if (p.flags & TANGENT) != 0u {
      tan = (*h).to_world * vec4f(f0.t.xyz * w.x + f1.t.xyz * w.y + f2.t.xyz * w.z, 0.0);
      sgn = f0.t.w * flip * select(1.0, -1.0, determinant(ti) < 0.0);
    } else {
      let which = mats[m].second_uv >> 2u & 1u;
      let q0 = uv_of(&p, which, t.x); let d1 = uv_of(&p, which, t.y) - q0; let d2 = uv_of(&p, which, t.z) - q0;
      let sg = select(-1.0, 1.0, d1.x * d2.y - d1.y * d2.x >= 0.0);
      tan = (l1 * d2.y - l2 * d1.y) * sg;
      sgn = select(1.0, -1.0, dot(cross(n, tan), (l2 * d1.x - l1 * d2.x) * sg) >= 0.0);
    }
    tan = tan - n * dot(n, tan);
    if dot(tan, tan) > 1e-20 {
      tan = normalize(tan);
      // Always the full-size picture: a shrunk one is flatter, which makes rough ground shine from afar.
      s.base_normal = n;
      let k = mapped_normal(sample_pic(m, 2u, sharp(uv)).rgb, mats[m].bump * flip, mats[m].flags);
      s.n = normalize(tan * k.x + cross(n, tan) * sgn * k.y + n * k.z);
    }
  }
  s.n = bend(s.n, v); s.nd = s.n;
  s.n = outward(s.n, s.ng, v); s.nc = outward(bend(s.nc, v), s.ng, v);
  s.a = max(s.rough * s.rough, 0.0002);
  s.ior = max(mats[m].ior, 1.0);
  let through = s.rough * bends(s.ior);
  s.at_through = max(through * through, 0.0002);
  let r0 = (s.ior - 1.0) / (s.ior + 1.0);
  s.f0 = mix(min(r0 * r0 * mats[m].shine.rgb, vec3f(1.0)) * mats[m].shine.a, base, metal);
  s.f90 = mix(mats[m].shine.a, 1.0, metal);
  s.kind = mores[m].kind;
  s.trans = mats[m].through * sample_pic(m, 7u, uv).r * (1.0 - metal);
  s.tint = base; s.sigma = mores[m].sigma;
  if (s.kind & PANE) != 0u {
    // Glass given as a color with an alpha: what it lets through is tinted, and it mirrors like glass, not `alpha` as much.
    let k = clamp(c.a, 0.0, 1.0);
    s.trans = 1.0 - k; s.tint = mix(vec3f(1.0), base, k);
  }
  s.coat = mats[m].coat * sample_pic(m, 5u, uv).r;
  let cr = mats[m].coat_rough * sample_pic(m, 6u, uv).g;
  s.ac = max(cr * cr, 0.0002);
  s.glow = mats[m].glow * sample_pic(m, 4u, uv).rgb;
  s.unlit = (mats[m].flags & 256u) != 0u;
  if s.unlit { s.glow = base; }
  finish(&s, v);
  s.diffuse = base * (1.0 - metal) * (1.0 - s.trans);
  s.albedo = s.diffuse + s.ed;
  s.diffuse *= max(1.0 - most(s.ed), 0.0);
  s.under = 1.0;
  if SHEEN && any(mores[m].sheen > vec3f(0.0)) {
    s.sheen = mores[m].sheen; s.sr = clamp(mores[m].sheen_rough, 0.07, 1.0);
    let e = sheen_albedo(dot(s.n, v), s.sr);
    s.under = 1.0 - most(s.sheen) * e;
    s.albedo = s.albedo * s.under + s.sheen * e;
  }
  return s;
}

// ---------------------------------------------------------------- the ground
fn cell(p: vec2f) -> f32 { let q = vec2i(floor(p)); return f32(hash(bitcast<u32>(q.x) * 73856093u ^ hash(bitcast<u32>(q.y) * 19349663u)) >> 8u) / 16777216.0; }
/// Smooth noise and its slope.
fn wobble(p: vec2f) -> vec3f {
  let i = floor(p); let f = p - i;
  let w = f * f * f * (f * (f * 6.0 - 15.0) + 10.0); let dw = 30.0 * f * f * (f * (f - 2.0) + 1.0);
  let a = cell(i); let b = cell(i + vec2f(1.0, 0.0)); let c = cell(i + vec2f(0.0, 1.0)); let d = cell(i + 1.0);
  let k = a - b - c + d;
  return vec3f(a + (b - a) * w.x + (c - a) * w.y + k * w.x * w.y, dw * (vec2f(b - a, c - a) + k * w.yx));
}
/// Several sizes of noise summed; sizes finer than `width` fade out. Middle 0.
fn cloudy(p0: vec2f, size: f32, layers: i32, width: f32) -> vec3f {
  var sum = vec3f(0.0); var k = 0.5; var f = 1.0 / size; var p = p0;
  for (var i = 0; i < layers; i++) {
    let seen = clamp(1.5 - width * f * 2.0, 0.0, 1.0);
    if seen <= 0.0 { break; }
    let w = wobble(p * f + f32(i) * 17.3);
    sum += vec3f(w.x - 0.5, w.yz * f) * k * seen; k *= 0.5; f *= 2.07;
  }
  return sum;
}
fn floor_surface(p: vec3f, v: vec3f, width: f32) -> Surface {
  var s: Surface;
  s.p = vec3f(p.x, u.ground, p.z); s.ng = vec3f(0.0, 1.0, 0.0);
  var color = u.floor.rgb; s.rough = u.floor.w;
  var n = s.ng;
  let q = p.xz;
  if u.ground_kind == 3u {          // worn concrete
    let large = cloudy(q, 2.6, 4, width); let mid = cloudy(q + 31.0, 0.22, 5, width); let fine = cloudy(q + 7.0, 0.011, 3, width);
    let stain = smoothstep(0.05, 0.3, cloudy(q + 91.0, 1.3, 5, width).x);
    color *= (1.0 + large.x * 0.3 + mid.x * 0.22 + fine.x * 0.45) * mix(1.0, 0.84, stain);
    s.rough = clamp(s.rough - stain * 0.12 + mid.x * 0.2, 0.18, 1.0);
    let g = mid.yz * 0.0022 + fine.yz * 0.0009;
    n = normalize(vec3f(-g.x, 1.0, -g.y));
    // Sawn joints every 4 m.
    let j = abs(fract(q / 4.0 + 0.5) - 0.5) * 4.0; let e = min(j.x, j.y);
    color *= mix(0.22, 1.0, smoothstep(0.003, 0.0045 + width, e));
  } else if u.ground_kind == 4u {   // asphalt: stones in tar
    let large = cloudy(q, 3.1, 4, width); let stones = cloudy(q + 3.0, 0.016, 3, width); let tar = cloudy(q + 57.0, 0.3, 4, width);
    color *= (1.0 + large.x * 0.5 + tar.x * 0.5) * exp(stones.x * 2.6);
    s.rough = clamp(s.rough + stones.x * 0.3 - max(large.x, 0.0) * 0.3, 0.25, 1.0);
    let g = stones.yz * 0.0045 + tar.yz * 0.002;
    n = normalize(vec3f(-g.x, 1.0, -g.y));
  }
  if (u.ground_kind == 3u || u.ground_kind == 4u) && u.fade > 0.0 {   // the paved yard ends; dry grass from there on
    let edge = length(q - u.middle.xz) + cloudy(q, 3.0, 5, width).x * 5.0 - u.fade;
    let over = smoothstep(-0.4, 0.4 + width, edge);
    if over > 0.0 {
      let patch_ = cloudy(q + 11.0, 23.0, 6, width).x + cloudy(q + 5.0, 1.1, 4, width).x * 0.6; let blade = cloudy(q * vec2f(1.0, 1.7), 0.09, 4, width);
      let grass = mix(vec3f(0.105, 0.125, 0.040), vec3f(0.235, 0.205, 0.095), clamp(patch_ * 1.6 + 0.45, 0.0, 1.0)) * exp(blade.x * 2.0);
      color = mix(color, grass, over); s.rough = mix(s.rough, 1.0, over);
      n = normalize(mix(n, vec3f(-blade.y * 0.03, 1.0, -blade.z * 0.03), over));
    }
  }
  s.nd = bend(n, v); s.n = outward(s.nd, s.ng, v); s.nc = s.n;
  s.a = max(s.rough * s.rough, 0.0002); s.at_through = s.a; s.ac = 0.0002;
  s.ior = 1.5; s.f0 = vec3f(0.04); s.f90 = 1.0; s.under = 1.0; s.tint = vec3f(1.0);
  finish(&s, v);
  s.albedo = color + s.ed;
  s.diffuse = color * max(1.0 - s.ed.x, 0.0);
  return s;
}
/// Photographed ground: the sky picture laid on the floor as seen from the height it was taken at.
fn photo(p: vec3f) -> vec3f { return sky(normalize(vec3f(p.x - u.middle.x, -u.env_height, p.z - u.middle.z))); }
/// Beyond the photographed floor the light picture stands up as a round wall, so trees and houses keep their shape.
fn domed(o: vec3f, d: vec3f) -> vec3f {
  let c = vec3f(u.middle.x, u.ground + u.env_height, u.middle.z);
  let q = o - c; let b = dot(q, d); let k = b * b - dot(q, q) + u.fade * u.fade;
  if k <= 0.0 { return d; }
  return normalize(q + d * (sqrt(k) - b));
}
/// The part of the light that still reaches this place of the ground past the model.
fn ground_shade(at: vec3f) -> vec3f {
  let o = vec3f(at.x, u.ground + 1e-4, at.z);
  var all = u.sky_up; var lit = vec3f(0.0);
  var l: vec3f;
  if rand1() < 0.5 { l = sky_sample().d; }
  else { let xi = rand2(); let r = sqrt(xi.x); let ph = 2.0 * PI * xi.y; l = vec3f(r * cos(ph), sqrt(max(1.0 - xi.x, 0.0)), r * sin(ph)); }
  lit = vec3f(u.sky_up);
  if l.y > 0.0 { lit -= lum(sky(l)) * (1.0 - shadow_to(o, l, 1e6, false)) * l.y / (0.5 * sky_pdf(l) + 0.5 * l.y / PI); }
  if has_sun() && u.sun_dir.y > 0.0 { let e = lum(u.sun) * u.sun_dir.y; all += e; lit += e * shadow_to(o, sun_pick(), 1e6, true); }
  return lit / max(all, 1e-6);
}
/// The painted wall and floor of a photo studio, brightest behind the model.
fn backdrop(d: vec3f) -> vec3f {
  let h = normalize(vec3f(u.fwd.x, 0.0, u.fwd.z) + vec3f(1e-6, 0.0, 0.0));
  let side = acos(clamp(dot(normalize(vec3f(d.x, 0.0, d.z) + vec3f(0.0, 0.0, 1e-6)), h), -1.0, 1.0));
  let r = length(vec2f(side * 0.8, max(d.y, 0.0) * 1.5 - 0.1));
  return u.floor.rgb / PI * u.sky_up * mix(0.16, 1.0, exp(-r * r * 3.2));
}

// ---------------------------------------------------------------- how surfaces scatter light
// Walter et al. 2007 (GGX, Smith shadowing) and Schlick 1994
fn ggx_d(a: f32, noh: f32) -> f32 { let a2 = a * a; let k = noh * noh * (a2 - 1.0) + 1.0; return a2 / (PI * k * k); }
fn ggx_l(a: f32, nov: f32) -> f32 { let a2 = a * a; return 2.0 * nov / (nov + sqrt(a2 + (1.0 - a2) * nov * nov)); }
fn schlick(f0: vec3f, f90: f32, c: f32) -> vec3f { let k = 1.0 - c; let k2 = k * k; return f0 + (vec3f(f90) - f0) * (k2 * k2 * k); }
/// Exact mirror share of clear glass; `eta` is outside over inside index as the ray goes.
fn glass_fresnel(c: f32, eta: f32) -> f32 {
  let k = 1.0 - eta * eta * (1.0 - c * c);
  if k <= 0.0 { return 1.0; }
  let t = sqrt(k); let a = (eta * c - t) / (eta * c + t); let b = (c - eta * t) / (c + eta * t);
  return 0.5 * (a * a + b * b);
}
struct Weights { coat: f32, spec: f32, diff: f32, trans: f32 }
fn weights(s: ptr<function, Surface>, v: vec3f) -> Weights {
  var w: Weights;
  w.coat = (*s).coat * schlick(vec3f(0.04), 1.0, max(dot((*s).nc, v), 0.0)).x;
  let rest = 1.0 - w.coat;
  w.spec = lum((*s).ed) * rest + 0.02;
  w.diff = lum((*s).diffuse) * rest;
  if SHEEN { w.diff += lum((*s).sheen) * sheen_albedo(dot((*s).n, v), (*s).sr) * rest; }
  w.trans = (*s).trans * rest * (1.0 - lum((*s).ed));
  if w.diff > 0.0 { w.diff += 0.02; }
  let k = 1.0 / (w.coat + w.spec + w.diff + w.trans);
  w.coat *= k; w.spec *= k; w.diff *= k; w.trans *= k;
  return w;
}
// Project the lit slope onto the smooth surface under the normal map.
// Chiang, Li and Burley, Taming the Shadow Terminator (2019).
fn relief_shadow(base: vec3f, detail: vec3f, light: vec3f) -> f32 {
  let projected = dot(detail, light) * dot(base, detail);
  if projected <= 0.0 { return 1.0; }
  let t = saturate(dot(base, light) / projected);
  return t * (1.0 + t * (1.0 - t));
}

/// Light sent toward v from direction l (times cosine), and the chance of picking l.
fn reflect_eval(s: ptr<function, Surface>, w: Weights, v: vec3f, l: vec3f) -> vec4f {
  if dot((*s).ng, l) <= 0.0 { return vec4f(0.0); }
  let h = normalize(v + l);
  let voh = max(dot(v, h), 0.0);
  let nol = dot((*s).n, l); let nov = max(dot((*s).n, v), 1e-3);
  let dull = max(dot((*s).nd, l), 0.0) / PI;
  // Visibility changes the diffuse response, not the cosine sampling PDF.
  var f = (*s).diffuse * (dull * relief_shadow((*s).base_normal, (*s).nd, l));
  var pdf = w.diff * dull;
  if nol > 0.0 {
    let noh = max(dot((*s).n, h), 0.0);
    let dd = ggx_d((*s).a, noh); let gv = ggx_l((*s).a, nov);
    f += schlick((*s).f0, (*s).f90, voh) * (dd * gv * ggx_l((*s).a, nol) / (4.0 * nov)) * (1.0 + (*s).f0 * (1.0 / (*s).ess - 1.0));
    pdf += w.spec * dd * gv / (4.0 * nov);
    if SHEEN && any((*s).sheen > vec3f(0.0)) {
      let inv = 1.0 / ((*s).sr * (*s).sr);
      let ds = (2.0 + inv) * pow(max(1.0 - noh * noh, 0.0), inv * 0.5) / (2.0 * PI);
      f = f * (*s).under + (*s).sheen * (ds / ((1.0 + sheen_lambda(nov, (*s).sr) + sheen_lambda(nol, (*s).sr)) * 4.0 * nov));
    }
  }
  if w.coat > 0.0 {
    let ncl = dot((*s).nc, l); let ncv = max(dot((*s).nc, v), 1e-3);
    f *= 1.0 - (*s).coat * schlick(vec3f(0.04), 1.0, ncv).x;
    if ncl > 0.0 {
      let dd = ggx_d((*s).ac, max(dot((*s).nc, h), 0.0)); let gv = ggx_l((*s).ac, ncv);
      f += vec3f((*s).coat * schlick(vec3f(0.04), 1.0, voh).x * dd * gv * ggx_l((*s).ac, ncl) / (4.0 * ncv));
      pdf += w.coat * dd * gv / (4.0 * ncv);
    }
  }
  return vec4f(f, pdf);
}
fn half_vector(n: vec3f, v: vec3f, a: f32, r: vec2f) -> vec3f {
  let b = basis(n); let vl = v * b;
  let vh = normalize(vec3f(a * vl.xy, max(vl.z, 1e-4)));
  let phi = 2.0 * PI * r.x;
  let z = (1.0 - r.y) * (1.0 + vh.z) - vh.z;
  let st = sqrt(clamp(1.0 - z * z, 0.0, 1.0));
  let hh = vec3f(st * cos(phi), st * sin(phi), z) + vh;
  return b * normalize(vec3f(a * hh.xy, max(hh.z, 1e-6)));
}
fn away(p: vec3f, n: vec3f) -> vec3f { let k = max(max(abs(p.x), abs(p.y)), max(abs(p.z), 0.05)); return p + n * k * 2e-5; }

// Pick a uniform lamp index to choose a group in proportion to its length,
// then divide the 24-bit random domain among at most 16 lamps. Return the
// reciprocal probability of the actual interval, including the group chance.
struct LampPick { index: u32, inverse: f32 }
fn pick_lamp(origin: vec3f) -> LampPick {
  var start = 0u;
  if u.lamp_count > 16u {
    let reject = (0u - u.lamp_count) % u.lamp_count;
    var word = rand_word();
    while word < reject { word = rand_word(); }
    start = ((word % u.lamp_count) / 16u) * 16u;
  }
  let count = min(16u, u.lamp_count - start);
  let group_inverse = f32(u.lamp_count) / f32(count);
  let ticket = rand_word() >> 8u;
  if count == 1u { return LampPick(start, group_inverse); }
  var weights: array<f32, 16>;
  var total = 0.0;
  for (var k = 0u; k < count; k++) {
    let lamp = lamps[start + k];
    let d = lamp.pos - origin;
    let weight = clamp(lum(lamp.color) / max(dot(d, d), 1e-4), 0.0, 1e30);
    weights[k] = weight;
    total += weight;
  }
  // Reserve a uniform share so even a very dim lamp remains reachable.
  let tickets = 16777216u;
  let base = 262144u / count;
  var partial = 0.0;
  var left = 0u;
  for (var k = 0u; k < count; k++) {
    partial += weights[k];
    var fraction = f32(k + 1u) / f32(count);
    if total > 0.0 { fraction = min(partial / total, 1.0); }
    var right = (k + 1u) * base + u32(fraction * f32(tickets - base * count));
    if k + 1u == count { right = tickets; }
    if ticket < right { return LampPick(start + k, group_inverse * f32(tickets) / f32(right - left)); }
    left = right;
  }
  return LampPick(start, group_inverse); // The final interval always ends at tickets.
}

/// Light from the sun, one lamp and one glowing triangle, aimed at directly.
fn aimed(s: ptr<function, Surface>, w: Weights, v: vec3f, origin: vec3f, tp: vec3f, top: f32, glow_too: bool) -> vec3f {
  var sum = vec3f(0.0);
  if has_sun() {
    let l = sun_pick();
    let f = reflect_eval(s, w, v, l);
    if most(f.rgb) > 0.0 { sum += held(tp * f.rgb * u.sun * power2(1.0 / cone(u.sun_half), f.w) * shadow_to(origin, l, 1e6, true), top); }
  }
  if LIGHTS && !OPAQUE_STUDIO && u.lamp_count > 0u {
    let choice = pick_lamp(origin);
    let i = choice.index;
    let r = rand2(); let rr = sqrt(r.x) * lamps[i].size; let ph = 2.0 * PI * r.y;
    let axis = origin - lamps[i].pos;
    let normal = normalize(select(axis, vec3f(0.0, 0.0, 1.0), dot(axis, axis) < 1e-20));
    let to = lamps[i].pos + basis(normal) * vec3f(rr * cos(ph), rr * sin(ph), 0.0) - origin;
    let dist = length(to); let l = to / max(dist, 1e-20);
    var k = f32(u.lamp_count) / max(dist * dist, 1e-4);
    if lamps[i].spot == 1u { let x = clamp((dot(-l, lamps[i].dir) - lamps[i].outer) / max(lamps[i].inner - lamps[i].outer, 1e-4), 0.0, 1.0); k *= x * x * (3.0 - 2.0 * x); }
    let c = tp * reflect_eval(s, w, v, l).rgb * lamps[i].color * k;
    // Preserve the old uniform estimator's clamp. Moving the new PDF inside
    // held() would change the expected brightness as selection weights vary.
    if most(c) > 0.0 { sum += held(c * shadow_to(origin, l, dist, true), top) * (choice.inverse / f32(u.lamp_count)); }
  }
  if LIGHTS && glow_too && u.glow_count > 0u {
    let pick = rand1();
    var lo = 0u; var hi = u.glow_count - 1u;
    while lo < hi { let mid = (lo + hi) / 2u; if glows[mid].a.w <= pick { lo = mid + 1u; } else { hi = mid; } }
    let g = glows[lo];
    let r = rand2(); let q = sqrt(r.x); let b = vec2f(q * (1.0 - r.y), q * r.y);
    let to = g.a.xyz + g.e1 * b.x + g.e2 * b.y - origin;
    let dist = length(to); let l = to / max(dist, 1e-20);
    let face = abs(dot(normalize(cross(g.e1, g.e2)), l));
    let f = reflect_eval(s, w, v, l);
    if face > 1e-5 && dist > 1e-6 && most(f.rgb) > 0.0 {
      let pdf = lum(mats[g.material].glow) / u.glow_total * dist * dist / face;
      let at = g.uv0 * (1.0 - b.x - b.y) + g.uv1 * b.x + g.uv2 * b.y;
      let c = tp * f.rgb * mats[g.material].glow * sample_pic(g.material, 4u, Uv(at, at, 0.0)).rgb * (power2(pdf, f.w) / pdf);
      let keep = min(lum(c) * 50.0, 1.0);
      if rand1() < keep { sum += held(c / keep * shadow_to(origin, l, dist * 0.999, false), top); }
    }
  }
  return sum;
}

/// Lights that are only there for mirrors and gloss: they light nothing and are never seen themselves.
fn glint(d: vec3f) -> f32 {
  var sum = 0.0;
  for (var i = 0u; i < 4u; i++) {
    let edge = u.glints[i].w;
    if u.glint_light[i] > 0.0 { sum += u.glint_light[i] * smoothstep(edge, mix(edge, 1.0, 0.3), dot(d, u.glints[i].xyz)); }
  }
  return sum;
}

struct Path { light: vec3f, albedo: vec3f, normal: vec3f, hit: bool }

fn trace(o0: vec3f, d0: vec3f, spread0: f32) -> Path {
  var r: Path;
  r.albedo = vec3f(1.0);
  var o = o0; var d = d0; var tp = vec3f(1.0);
  var width = 0.0; var spread = spread0;
  var last_pdf = 0.0;        // 0: light met directly counts in full
  var first = true;          // still what the camera sees, straight or through glass
  var solid = false;         // went through solid glass: the sun was already let through by the shadow rays
  var shiny = true;          // so far only mirrored, never scattered
  var bounce = 0u;
  var sigma = vec3f(0.0);
  for (var step = 0u; step < u.bounces + 32u; step++) {
    var h = closest(o, d);
    if !h.found {
      var e: vec3f;
      if first && u.backdrop == 1u { e = backdrop(d); } else if !OPAQUE_STUDIO && first && u.ground_kind == 2u { e = sky(domed(o, d)); } else { e = sky(d); }
      if first { r.albedo = min(e, vec3f(1.0)); }   // keeps the noise cleaner off the picture's own detail
      else if last_pdf > 0.0 { e *= power2(last_pdf, sky_pdf(d)); }
      if on_sun(d) && !(solid && bounce > 0u) {
        let q = 1.0 / cone(u.sun_half);
        e += u.sun * q * select(1.0, power2(last_pdf, q), last_pdf > 0.0);
      }
      if shiny && !first { e += glint(d); }
      r.light += held(tp * e, select(u.clamp_to, u.clamp_to * 8.0, bounce <= 1u));
      break;
    }
    width += spread * h.t;
    if any(sigma > vec3f(0.0)) { tp *= exp(-sigma * h.t); }
    let v = -d;
    var s: Surface;
    if !OPAQUE_STUDIO && h.ground {
      let p = o + d * h.t;
      if u.ground_kind == 2u {
        let off = length(p.xz - u.middle.xz) > u.fade;
        if off && !first { r.light += held(tp * sky(d), u.clamp_to * 8.0); break; }
        var shade = vec3f(1.0); var c = vec3f(0.0);
        if off { c = sky(domed(o, d)); } else { shade = ground_shade(p); c = photo(p); }
        r.light += held(tp * c * shade, select(u.clamp_to, u.clamp_to * 8.0, bounce <= 1u));
        if first { r.albedo = min(c, vec3f(1.0)); r.normal = vec3f(0.0, 1.0, 0.0); }
        break;
      }
      // Far ground goes over into haze outdoors, or into the painted wall in the studio.
      let far = length(p.xz - u.middle.xz);
      var gone = 1.0 - exp(-h.t * u.haze);
      if u.backdrop == 1u { gone = select(0.0, smoothstep(u.fade * 0.35, u.fade, far), first); }
      if gone > 0.0 && rand1() < gone {
        var e: vec3f;
        if u.backdrop == 1u { e = backdrop(d); } else { e = sky(normalize(vec3f(d.x, 0.004, d.z))); }
        r.light += held(tp * e, u.clamp_to * 8.0);
        if first { r.albedo = min(e, vec3f(1.0)); }
        break;
      }
      s = floor_surface(p, v, width);
    } else { s = surface(&h, d, width, bounce == 0u); }
    if bounce == 0u && !h.ground { r.hit = true; }
    if any(s.glow > vec3f(0.0)) {
      var c = tp * s.glow;
      if s.unlit { r.light += c; if first { r.normal = s.n; } break; }
      if LIGHTS && u.glow_count > 0u && last_pdf > 0.0 && bounce > 0u && bounce <= AIM_GLOW {
        c *= power2(last_pdf, lum(mats[parts[h.part].material].glow) / u.glow_total * h.t * h.t / max(abs(dot(s.ng, d)), 1e-5));
      }
      r.light += held(c, select(u.clamp_to, 1e6, first));
    }
    var w = weights(&s, v);
    let pick = rand2();
    if (s.kind & VOLUME) != 0u && rand1() < s.trans {
      // Solid clear glass: mirrored or bent by the exact share, both ways.
      let m = half_vector(s.n, v, s.at_through, pick);
      let eta = select(1.0 / s.ior, s.ior, s.back);
      let f = glass_fresnel(max(dot(v, m), 0.0), eta);
      if rand1() < f {
        d = reflect(d, m);
        if dot(d, s.ng) <= 0.0 { d = reflect(d, s.ng); }
        o = away(s.p, s.ng);
        if first && !s.back { first = false; r.albedo = vec3f(1.0); r.normal = s.n; }
      } else {
        let l = refract(d, m, eta);
        if s.back { sigma = vec3f(0.0); } else { tp *= s.tint; sigma = s.sigma; }
        solid = true;
        d = normalize(select(l, d, dot(l, l) < 0.5));
        o = away(s.p, -s.ng);
      }
      last_pdf = 0.0; spread += s.at_through * 0.2;
      if most(tp) < 1e-4 { break; }
      continue;
    }
    if (s.kind & VOLUME) != 0u { w.trans = 0.0; let k = 1.0 / max(w.coat + w.spec + w.diff, 1e-6); w.coat *= k; w.spec *= k; w.diff *= k; s.trans = 0.0; }
    if pick.x < w.trans {
      // A thin pane: the ray goes on as it was, tinted, or blurred when frosted.
      let coat = 1.0 - s.coat * schlick(vec3f(0.04), 1.0, max(dot(s.nc, v), 0.0)).x;
      let k = max(dot(s.n, v), 0.0);
      tp *= s.tint * s.trans * (1.0 - pane_fresnel(s.ior, k)) * coat / w.trans;
      if s.at_through >= 0.0225 {
        if first { r.albedo = min(s.albedo + s.tint * s.trans, vec3f(1.0)); r.normal = s.n; first = false; }
        var l = reflect(-v, half_vector(s.n, v, s.at_through, rand2()));
        l = normalize(l - 2.0 * dot(l, s.n) * s.n);
        if dot(l, s.ng) < 0.0 { d = l; }
        last_pdf = 0.0; spread += s.at_through * 0.2;
      }
      o = away(s.p, -s.ng);
      if most(tp) < 1e-4 { break; }
      continue;
    }
    if first { r.albedo = min(s.albedo, vec3f(1.0)); r.normal = s.n; }
    first = false;
    let origin = away(s.p, s.ng);
    let top = select(u.clamp_to, u.clamp_to * 8.0, bounce == 0u);
    let ls = sky_sample();
    if ls.pdf > 0.0 {
      let f = reflect_eval(&s, w, v, ls.d);
      if most(f.rgb) > 0.0 {
        let c = tp * f.rgb * sky(ls.d) * (power2(ls.pdf, f.w) / ls.pdf);
        if lum(c) > 1e-5 { r.light += held(c * shadow_to(origin, ls.d, 1e6, false), top); }
      }
    }
    r.light += aimed(&s, w, v, origin, tp, top, bounce < AIM_GLOW);
    bounce += 1u;
    if bounce > u.bounces { break; }
    let q = pick.x - w.trans; let xi = rand2();
    var l: vec3f;
    if q < w.coat { l = reflect(d, half_vector(s.nc, v, s.ac, xi)); spread += s.ac * 0.3; }
    else if q < w.coat + w.spec { l = reflect(d, half_vector(s.n, v, s.a, xi)); spread += s.a * 0.3; }
    else {
      shiny = false;
      let rr = sqrt(xi.x); let ph = 2.0 * PI * xi.y;
      l = basis(s.nd) * vec3f(rr * cos(ph), rr * sin(ph), sqrt(max(1.0 - xi.x, 0.0)));
      spread += 0.2;
    }
    let f = reflect_eval(&s, w, v, l);
    if f.w <= 0.0 { break; }
    tp *= f.rgb / f.w;
    last_pdf = f.w; solid = false;
    o = origin; d = l;
    if bounce >= 3u { let keep = path_chance(most(tp)); if rand1() >= keep { break; } tp /= keep; }
  }
  return r;
}

fn tent(x: f32) -> f32 { let t = 2.0 * x; if t < 1.0 { return sqrt(t) - 1.0; } return 1.0 - sqrt(2.0 - t); }
fn broken(v: vec3f) -> bool { return any((bitcast<vec3u>(v) & vec3u(0x7fffffffu)) >= vec3u(0x7f800000u)); }
/// A point in the lens opening: round, or with straight blades, which shape the blur of bright spots.
fn opening(r: vec2f) -> vec2f {
  if u.blades < 3u { let q = sqrt(r.x); return q * vec2f(cos(2.0 * PI * r.y), sin(2.0 * PI * r.y)); }
  let n = f32(u.blades); let k = floor(r.y * n); let f = r.y * n - k; let q = sqrt(r.x);
  let a = 2.0 * PI * (k + 0.27) / n; let b = a + 2.0 * PI / n;
  return q * mix(vec2f(cos(a), sin(a)), vec2f(cos(b), sin(b)), f);
}

fn quiet_pixel(c: vec4f, n: f32) -> bool {
  if n < max(1.0, f32(u.min_samples)) { return false; }
  let mean = lum(c.rgb) / n;
  return sqrt(max(c.w / n - mean * mean, 0.0) / n) < u.noise * (mean + 0.02);
}

fn quiet_patch(px: vec2u) -> bool {
  let low = max(px, vec2u(1u)) - vec2u(1u);
  let high = min(px + vec2u(1u), u.size - vec2u(1u));
  for (var y = low.y; y <= high.y; y++) {
    for (var x = low.x; x <= high.x; x++) {
      if halves[y * u.size.x + x].x == 0u { return false; }
    }
  }
  return true;
}

// Snapshot all rows before drawing any band. The output buffer is otherwise
// unused until prepare(), which overwrites every entry after exposure.
@compute @workgroup_size(8, 8) fn classify(@builtin(global_invocation_id) id: vec3u) {
  if any(id.xy >= u.size) { return; }
  let i = id.y * u.size.x + id.x;
  let quiet = quiet_pixel(film_color[i], film_albedo[i].w);
  halves[i] = vec2u(select(0u, 1u, quiet), 0u);
}

@compute @workgroup_size(8, 8) fn draw(@builtin(global_invocation_id) id: vec3u) {
  let px = vec2u(id.x, id.y + u.row0);
  if px.x >= u.size.x || px.y >= u.size.y || id.y >= u.rows { return; }
  let i = px.y * u.size.x + px.x;
  var c = film_color[i]; var a = film_albedo[i]; var g = film_shape[i];
  if u.first == 0u { c = vec4f(0.0); a = vec4f(0.0); g = vec4f(0.0); }
  if u.first > 0u && u.first >= u.min_samples && u.noise > 0.0 && quiet_patch(px) { return; }
  g_seed = hash(px.x + px.y * 65536u);
  let across = normalize(u.right); let upward = normalize(u.up);
  for (var k = 0u; k < u.count; k++) {
    g_index = u.first + k; g_dim = 0u; g_pcg = hash(g_seed ^ (g_index * 0x2545f491u + 77u));
    let j = rand2();
    let q = (vec2f(px) + 0.5 + vec2f(tent(j.x), tent(j.y)) * 0.75) / vec2f(u.size) * 2.0 - 1.0;
    let raw = u.fwd + u.right * q.x - u.up * q.y;
    var o = u.eye; var d = normalize(raw);
    if u.lens > 0.0 {
      let b = opening(rand2()) * u.lens;
      let off = across * b.x + upward * b.y;
      o += off; d = normalize(raw * u.focus - off);
    }
    let s = trace(o, d, u.spread);
    if broken(s.light) || broken(s.albedo) || broken(s.normal) { atomicAdd(&tally[1], 1u); continue; }
    if s.hit { g.w += 1.0; }
    let l = lum(s.light);
    c += vec4f(s.light, l * l); a += vec4f(s.albedo, 1.0); g += vec4f(s.normal, 0.0);
  }
  film_color[i] = c; film_albedo[i] = a; film_shape[i] = g;
  if g.w > 0.0 { atomicStore(&tally[0], 1u); }
}

/// How far away what a camera ray meets is (centimeters in a tally), for focusing.
@compute @workgroup_size(1) fn reach() {
  g_seed = 1u;
  let q = vec2f(f32(u.first), f32(u.count)) / 65535.0 * 2.0 - 1.0;
  let raw = u.fwd + u.right * q.x - u.up * q.y;
  let h = closest(u.eye, normalize(raw));
  if h.found && !h.ground { atomicStore(&tally[2], bitcast<u32>(h.t / length(raw))); }
}

fn pack_half(c: vec3f) -> vec2u { return vec2u(pack2x16float(c.xy), pack2x16float(vec2f(c.z, 0.0))); }
@compute @workgroup_size(8, 8) fn prepare(@builtin(global_invocation_id) id: vec3u) {
  if id.x >= u.size.x || id.y >= u.size.y { return; }
  let i = id.y * u.size.x + id.x; let all = u.size.x * u.size.y;
  let n = max(film_albedo[i].w, 1.0);
  halves[i] = pack_half(clamp(film_color[i].rgb / n, vec3f(0.0), vec3f(65000.0)));
  halves[all + i] = pack_half(film_albedo[i].rgb / n);
  halves[2u * all + i] = pack_half(film_shape[i].xyz / n);
}
