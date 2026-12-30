// The film's rays without ray tracing cores: `closest` and `shadow_to` by walking our own tree.
// It takes the place of the part of film.wgsl between "RAYS" and "END RAYS" (see tree.rs, which makes the lists).
// The tree is the compressed eight-way one of Ylitie, Karras and Laine (2017), 80 bytes a knot, as the obvhs library builds it.
// Knots and leaves are pictures of whole numbers, 8192 wide: old cards keep those close by where they do not keep buffers.
// A knot is 5 of its places. A leaf is 3: a corner and the triangle, a corner and the placed shape (one flat tree only), a corner.
/// Rows into the shape's own space; part, first knot, 1 when nothing shines through; rows back into the world.
struct Placed { in0: vec4f, in1: vec4f, in2: vec4f, at: vec4u, out0: vec4f, out1: vec4f, out2: vec4f }
@group(0) @binding(0) var knots: texture_2d<u32>;
fn word(t: texture_2d<u32>, i: u32) -> vec4u { return textureLoad(t, vec2u(i & 8191u, i >> 13u), 0); }
@group(0) @binding(11) var leaves: texture_2d<u32>;
@group(0) @binding(12) var<storage, read> placed: array<Placed>;
/// One tree over everything in the world's space, instead of a tree of placed shapes over a tree for each shape.
override FLAT: bool = false;

struct Hit { t: f32, part: u32, tri: u32, bary: vec2f, to_world: mat4x3f, to_object: mat4x3f, ground: bool, found: bool }
struct Walk { t: f32, tri: u32, shape: u32, bary: vec2f, through: vec3f }

/// Some direction square to d.
fn beside(d: vec3f) -> vec3f { return select(vec3f(0.0, -d.z, d.y), vec3f(-d.z, 0.0, d.x), abs(d.x) > abs(d.y)); }
fn grounded(o: vec3f, d: vec3f) -> bool { return !OPAQUE_STUDIO && u.ground_kind != 0u && o.y > u.ground && d.y < 0.0; }
fn turned_over(d: vec3f) -> vec3f { return 1.0 / select(d, select(vec3f(1e-20), vec3f(-1e-20), d < vec3f(0.0)), abs(d) < vec3f(1e-20)); }
fn octant(d: vec3f) -> u32 { let k = select(vec3u(0x04040404u, 0x02020202u, 0x01010101u), vec3u(0u), d < vec3f(0.0)); return k.x | k.y | k.z; }

/// Which children of a knot the ray meets: the high 8 bits are knots in the order to visit, the low 24 are triangles.
fn four(meta4: u32, oct: u32, nx: u32, fx: u32, ny: u32, fy: u32, nz: u32, fz: u32, by: vec3f, at: vec3f, far: f32) -> u32 {
  let inner = (((meta4 & (meta4 << 1u)) & 0x10101010u) >> 4u) * 0xffu;
  let place = unpack4xU8((meta4 ^ (oct & inner)) & 0x1f1f1f1fu);
  let bits = unpack4xU8((meta4 >> 5u) & 0x07070707u);
  let near4 = max(max(vec4f(unpack4xU8(nx)) * by.x + at.x, vec4f(unpack4xU8(ny)) * by.y + at.y), max(vec4f(unpack4xU8(nz)) * by.z + at.z, vec4f(0.0)));
  let far4 = min(min(vec4f(unpack4xU8(fx)) * by.x + at.x, vec4f(unpack4xU8(fy)) * by.y + at.y), min(vec4f(unpack4xU8(fz)) * by.z + at.z, vec4f(far)));
  let m = select(vec4u(0u), bits << place, near4 <= far4 * 1.0000005);
  return m.x | m.y | m.z | m.w;
}

/// `shade`: a shadow ray, which gathers what every see-through layer lets pass and ends at the first solid one.
fn walk(o0: vec3f, d0: vec3f, far: f32, shade: bool, sun: bool) -> Walk {
  var w = Walk(far, NONE, NONE, vec2f(0.0), vec3f(1.0));
  var stack: array<vec2u, 40>;
  var sp = 0u;
  var floor_sp = NONE;   // where the stack stood when a placed shape was entered; NONE among the placed shapes
  var shape = NONE;
  var solid = false;
  var o = o0; var d = d0; var inv = turned_over(d0); var neg = d0 < vec3f(0.0); var oct = octant(d0);
  var side = beside(d0); var up = cross(side, d0); var along = d0 / dot(d0, d0);
  var knot = vec2u(0u, 0x80000000u);
  var tris = vec2u(0u);
  loop {
    if (knot.y & 0xff000000u) != 0u {
      let bit = firstLeadingBit(knot.y);
      let mask = knot.y;
      knot.y &= ~(1u << bit);
      if (knot.y & 0xff000000u) != 0u { stack[sp] = knot; sp += 1u; }
      let slot = (bit - 24u) ^ (oct & 0xffu);
      let k = knot.x + countOneBits(mask & ~(0xffffffffu << slot));
      let b = word(knots, k * 5u); let c = word(knots, k * 5u + 1u); let x = word(knots, k * 5u + 2u); let y = word(knots, k * 5u + 3u); let z = word(knots, k * 5u + 4u);
      let by = vec3f(bitcast<f32>((b.w & 0xffu) << 23u), bitcast<f32>((b.w >> 8u & 0xffu) << 23u), bitcast<f32>((b.w >> 16u & 0xffu) << 23u)) * inv;
      let at = (bitcast<vec3f>(b.xyz) - o) * inv;
      let nx = select(x.xy, x.zw, neg.x); let fx = select(x.zw, x.xy, neg.x);
      let ny = select(y.xy, y.zw, neg.y); let fy = select(y.zw, y.xy, neg.y);
      let nz = select(z.xy, z.zw, neg.z); let fz = select(z.zw, z.xy, neg.z);
      let hits = four(c.z, oct, nx.x, fx.x, ny.x, fy.x, nz.x, fz.x, by, at, w.t) | four(c.w, oct, nx.y, fx.y, ny.y, fy.y, nz.y, fz.y, by, at, w.t);
      knot = vec2u(c.x, (hits & 0xff000000u) | (b.w >> 24u));
      tris = vec2u(c.y, hits & 0x00ffffffu);
    }
    while tris.y != 0u {
      let bit = firstLeadingBit(tris.y);
      tris.y &= ~(1u << bit);
      let at = tris.x + bit;
      if !FLAT && floor_sp == NONE {
        // A placed shape: go on inside it, in its own space.
        if tris.y != 0u { stack[sp] = tris; sp += 1u; }
        if (knot.y & 0xff000000u) != 0u { stack[sp] = knot; sp += 1u; }
        floor_sp = sp; shape = at;
        let p0 = placed[at].in0; let p1 = placed[at].in1; let p2 = placed[at].in2; let info = placed[at].at;
        solid = info.z == 1u;
        o = vec3f(dot(p0.xyz, o0) + p0.w, dot(p1.xyz, o0) + p1.w, dot(p2.xyz, o0) + p2.w);
        d = vec3f(dot(p0.xyz, d0), dot(p1.xyz, d0), dot(p2.xyz, d0));
        inv = turned_over(d); neg = d < vec3f(0.0); oct = octant(d);
        side = beside(d); up = cross(side, d); along = d / dot(d, d);
        knot = vec2u(info.y, 0x80000000u);
        tris.y = 0u;
        break;
      }
      let la = word(leaves, at * 3u); let lb = word(leaves, at * 3u + 1u); let lc = word(leaves, at * 3u + 2u);
      // Corners as seen along the ray: a corner gives the same numbers in every triangle that has it, which leaves no gaps.
      let c0 = bitcast<vec3f>(la.xyz) - o; let c1 = bitcast<vec3f>(lb.xyz) - o; let c2 = bitcast<vec3f>(lc.xyz) - o;
      let p0 = vec2f(dot(c0, side), dot(c0, up)); let p1 = vec2f(dot(c1, side), dot(c1, up)); let p2 = vec2f(dot(c2, side), dot(c2, up));
      let a = vec3f(p1.x * p2.y - p1.y * p2.x, p2.x * p0.y - p2.y * p0.x, p0.x * p1.y - p0.y * p1.x);
      if !(all(a >= vec3f(0.0)) || all(a <= vec3f(0.0))) { continue; }
      let sum = a.x + a.y + a.z;
      let bary = a.yz / sum;
      let t = (a.x * dot(c0, along) + a.y * dot(c1, along) + a.z * dot(c2, along)) / sum;
      if sum == 0.0 || !(t > 0.0 && t < w.t) { continue; }
      let tri = la.w;
      if FLAT { shape = lb.w; solid = placed[shape].at.z == 1u; }
      if !OPAQUE_STUDIO && !solid {
        let part = placed[shape].at.x;
        var way = d;
        if FLAT { way = vec3f(dot(placed[shape].in0.xyz, d0), dot(placed[shape].in1.xyz, d0), dot(placed[shape].in2.xyz, d0)); }
        let thru = see_through(part, tri, bary, way, shade, sun);
        if shade {
          w.through *= thru;
          if most(w.through) >= 0.004 { continue; }
        } else if thru.x > 0.0 && rand_layer(tri * 64u + part) < thru.x { continue; }
      }
      w.t = t; w.tri = tri; w.shape = shape; w.bary = bary;
      if shade { w.through = vec3f(0.0); return w; }
    }
    if (knot.y & 0xff000000u) == 0u {
      if sp == 0u { break; }
      if !FLAT && sp == floor_sp {
        floor_sp = NONE; o = o0; d = d0; inv = turned_over(d0); neg = d0 < vec3f(0.0); oct = octant(d0);
        side = beside(d0); up = cross(side, d0); along = d0 / dot(d0, d0);
      }
      sp -= 1u;
      let next = stack[sp];
      // Placed shapes left over from a knot come back as a list of their own.
      if (next.y & 0xff000000u) != 0u { knot = next; } else { tris = next; knot = vec2u(0u); }
    }
  }
  return w;
}

fn closest(o: vec3f, d: vec3f) -> Hit {
  var h: Hit;
  var tmax = 1e7;
  if grounded(o, d) { h.ground = true; h.found = true; h.t = (u.ground - o.y) / d.y; tmax = min(h.t * 1.00001 + 1e-5, 1e7); }
  let w = walk(o, d, tmax, false, false);
  if w.shape != NONE {
    h.found = true; h.ground = false; h.t = w.t; h.tri = w.tri; h.bary = w.bary; h.part = placed[w.shape].at.x;
    h.to_object = transpose(mat3x4f(placed[w.shape].in0, placed[w.shape].in1, placed[w.shape].in2));
    h.to_world = transpose(mat3x4f(placed[w.shape].out0, placed[w.shape].out1, placed[w.shape].out2));
  }
  return h;
}
fn shadow_to(o: vec3f, d: vec3f, far: f32, sun: bool) -> vec3f {
  if grounded(o, d) && (u.ground - o.y) / d.y < far { return vec3f(0.0); }
  return walk(o, d, far, true, sun).through;
}
