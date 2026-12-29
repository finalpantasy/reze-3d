// Corners are unpacked here from one list of words (see model.rs), so 12 to 36 bytes hold a whole corner.
const PI = 3.14159265;

struct Eye {
  vp: mat4x4f,
  back: mat4x4f,       // from picture to world
  at: vec4f,           // eye; w: 1 when all rays are parallel
  look: vec4f,         // direction of view for parallel rays; w: size of one shadow dot in meters
  floor: vec4f,        // height, 1 if there is a floor, light it sends back (gray), seen gray
  area: vec4f,         // floor shade map: corner x, z and 1/size
  up: vec4f,           // light on open flat ground; w: shadow slots in use
  part: vec4u,         // first light, lights in this pass, flags (1 clay, 4 an earlier pass is there to mirror) and from bit 8 the pass number, node under the mouse + 1
}
struct Shape { origin: vec3f, flags: u32, step: vec3f, material: u32, uv0: vec4f, uv1: vec4f, base: u32, stride: u32, p0: u32, p1: u32 }
struct Placed { r0: vec4f, r1: vec4f, r2: vec4f, prim: u32, joints: u32, node: u32, mirrored: u32 }
struct Rows { r0: vec4f, r1: vec4f, r2: vec4f }
struct Mat {
  base: vec4f,
  glow: vec3f, metal: f32,
  rough: f32, bump: f32, occlusion: f32, cutoff: f32,
  coat: f32, coat_rough: f32, through: f32, ior: f32,
  shine: vec4f,
  flags: u32, second_uv: u32, p0: u32, p1: u32,
  moves: array<vec4f, 16>,
}
struct Lamp { vp: mat4x4f, dir: vec4f, light: vec4f }

@group(0) @binding(0) var<uniform> eye: Eye;
@group(0) @binding(1) var<storage, read> words: array<u32>;
@group(0) @binding(2) var<storage, read> shapes: array<Shape>;
@group(0) @binding(3) var<storage, read> placed: array<Placed>;
@group(0) @binding(4) var<storage, read> joints: array<Rows>;
@group(0) @binding(5) var<storage, read> mats: array<Mat>;

@group(1) @binding(0) var t_base: texture_2d<f32>;
@group(1) @binding(1) var t_metal: texture_2d<f32>;
@group(1) @binding(2) var t_normal: texture_2d<f32>;
@group(1) @binding(3) var t_occlusion: texture_2d<f32>;
@group(1) @binding(4) var t_glow: texture_2d<f32>;
@group(1) @binding(5) var t_coat: texture_2d<f32>;
@group(1) @binding(6) var t_coat_rough: texture_2d<f32>;
@group(1) @binding(7) var t_through: texture_2d<f32>;
@group(1) @binding(8) var s_base: sampler;
@group(1) @binding(9) var s_metal: sampler;
@group(1) @binding(10) var s_normal: sampler;
@group(1) @binding(11) var s_occlusion: sampler;
@group(1) @binding(12) var s_glow: sampler;
@group(1) @binding(13) var s_coat: sampler;
@group(1) @binding(14) var s_coat_rough: sampler;
@group(1) @binding(15) var s_through: sampler;

@group(2) @binding(0) var<storage, read> lamps: array<Lamp>;
@group(2) @binding(1) var t_shadow: texture_depth_2d_array;
@group(2) @binding(2) var s_shadow: sampler_comparison;
@group(2) @binding(3) var t_sky: texture_2d_array<f32>;
@group(2) @binding(4) var s_sky: sampler;
@group(2) @binding(5) var t_floor: texture_2d<f32>;

@group(3) @binding(0) var t_before: texture_2d<f32>;
@group(3) @binding(1) var t_far: texture_depth_2d;

struct V {
  @builtin(position) @invariant clip: vec4f,
  @location(0) world: vec3f,
  @location(1) normal: vec3f,
  @location(2) tangent: vec4f,
  @location(3) uv: vec4f,
  @location(4) color: vec4f,
  @location(5) @interpolate(flat) who: vec2u,   // material, slot in `placed`
}

fn unfold(p: vec2f) -> vec3f {
  var n = vec3f(p, 1.0 - abs(p.x) - abs(p.y));
  let t = max(-n.z, 0.0);
  n.x += select(t, -t, n.x >= 0.0);
  n.y += select(t, -t, n.y >= 0.0);
  return normalize(n);
}

fn place(s: Shape, at: u32) -> vec3f {
  let a = words[at]; let b = words[at + 1u];
  return s.origin + s.step * vec3f(f32(a & 0x1fffffu), f32((a >> 21u) | ((b & 0x3ffu) << 11u)), f32((b >> 10u) & 0x1fffffu));
}
fn uv_at(w: u32, r: vec4f) -> vec2f { return r.xy + r.zw * vec2f(f32(w & 0xffffu), f32(w >> 16u)); }
fn shifted(r0: vec4f, r1: vec4f, r2: vec4f, p: vec4f) -> vec3f { return vec3f(dot(r0, p), dot(r1, p), dot(r2, p)); }

fn rows_of(p: Placed, s: Shape, at: u32) -> Rows {
  if p.joints == 0xffffffffu || (s.flags & 16u) == 0u { return Rows(p.r0, p.r1, p.r2); }
  let j = at + s.stride - 3u;
  let id = vec4u(words[j] & 0xffffu, words[j] >> 16u, words[j + 1u] & 0xffffu, words[j + 1u] >> 16u) + p.joints;
  var w = unpack4x8unorm(words[j + 2u]);
  w /= max(w.x + w.y + w.z + w.w, 0.001);
  var o = Rows(vec4f(0.0), vec4f(0.0), vec4f(0.0));
  for (var k = 0; k < 4; k++) {
    if w[k] == 0.0 { continue; }
    let m = joints[id[k]];
    o.r0 += m.r0 * w[k]; o.r1 += m.r1 * w[k]; o.r2 += m.r2 * w[k];
  }
  return o;
}

@vertex fn vs(@builtin(vertex_index) i: u32, @builtin(instance_index) n: u32) -> V {
  let p = placed[n];
  let s = shapes[p.prim];
  let at = s.base + i * s.stride;
  let m = rows_of(p, s, at);
  var o: V;
  o.world = shifted(m.r0, m.r1, m.r2, vec4f(place(s, at), 1.0));
  o.clip = eye.vp * vec4f(o.world, 1.0);
  let q = words[at + 2u];
  var normal: vec3f;
  o.tangent = vec4f(0.0);
  if (s.flags & 1u) != 0u {
    normal = unfold(vec2f(f32(q & 0xfffu), f32((q >> 12u) & 0xfffu)) / 4095.0 * 2.0 - 1.0);
    let g = select(-1.0, 1.0, normal.z >= 0.0);
    let a = -1.0 / (g + normal.z); let b = normal.x * normal.y * a;
    let e = vec3f(1.0 + g * normal.x * normal.x * a, g * b, -g * normal.x);
    let f = vec3f(b, g + normal.y * normal.y * a, -normal.y);
    let turn = f32((q >> 24u) & 127u) / 128.0 * 2.0 * PI;
    let t = e * cos(turn) + f * sin(turn);
    o.tangent = vec4f(shifted(m.r0, m.r1, m.r2, vec4f(t, 0.0)), select(1.0, -1.0, (q >> 31u) != 0u));
    // the cross product of a mirrored part points the other way
    if p.mirrored != 0u { o.tangent.w = -o.tangent.w; }
  } else {
    normal = unfold(vec2f(f32(q & 0xffffu), f32(q >> 16u)) / 65535.0 * 2.0 - 1.0);
  }
  // Normals turn by the cofactors, which stays right under uneven scale and mirroring.
  let c0 = cross(m.r1.xyz, m.r2.xyz); let c1 = cross(m.r2.xyz, m.r0.xyz); let c2 = cross(m.r0.xyz, m.r1.xyz);
  o.normal = vec3f(dot(c0, normal), dot(c1, normal), dot(c2, normal)) * select(1.0, -1.0, p.mirrored != 0u);
  o.normal = o.normal / max(length(o.normal), 1e-30);
  var next = at + 3u;
  o.uv = vec4f(0.0);
  if (s.flags & 2u) != 0u { o.uv = uv_at(words[next], s.uv0).xyxy; next += 1u; }
  if (s.flags & 4u) != 0u { let v = uv_at(words[next], s.uv1); o.uv.z = v.x; o.uv.w = v.y; next += 1u; }
  o.color = vec4f(1.0);
  if (s.flags & 8u) != 0u { let c = unpack4x8unorm(words[next]); o.color = vec4f(c.rgb * c.rgb, c.a); }
  o.who = vec2u(s.material, n);
  return o;
}

// Depth only.
@vertex fn vs_depth(@builtin(vertex_index) i: u32, @builtin(instance_index) n: u32) -> @builtin(position) vec4f {
  let p = placed[n];
  let s = shapes[p.prim];
  let at = s.base + i * s.stride;
  let m = rows_of(p, s, at);
  return eye.vp * vec4f(shifted(m.r0, m.r1, m.r2, vec4f(place(s, at), 1.0)), 1.0);
}

fn spot(i: V, k: u32) -> vec2f {
  let uv = select(i.uv.xy, i.uv.zw, ((mats[i.who.x].second_uv >> k) & 1u) != 0u);
  let a = mats[i.who.x].moves[k * 2u]; let b = mats[i.who.x].moves[k * 2u + 1u];
  return vec2f(dot(a.xy, uv) + a.z, dot(b.xy, uv) + b.z);
}
fn has(i: V, k: u32) -> bool { return ((mats[i.who.x].flags >> k) & 1u) != 0u; }

fn scatter(p: vec2f) -> f32 { return fract(52.9829189 * fract(dot(p, vec2f(0.06711056, 0.00583715)))); }

// Shadows of cut-out and see-through parts: holes where the picture is clear, thinned out where it is half clear.
@fragment fn fs_shadow(i: V) {
  var a = mats[i.who.x].base.a * i.color.a;
  if has(i, 0u) { a *= textureSampleLevel(t_base, s_base, spot(i, 0u), 0.0).a; }
  let cut = mats[i.who.x].cutoff;
  if cut >= 0.0 { if a < cut - 0.0005 { discard; } a = 1.0; }
  if cut == -1.0 { a = 1.0; }
  var through = mats[i.who.x].through;
  if has(i, 7u) { through *= textureSampleLevel(t_through, s_through, spot(i, 7u), 0.0).r; }
  // Transmission applies to the dielectric component only. Fully metallic
  // texels cannot transmit light, even when a transmission map is present.
  // Preserve the existing approximate stochastic shadow model otherwise.
  if through > 0.0 {
    var metal = mats[i.who.x].metal;
    if has(i, 1u) { metal *= textureSampleLevel(t_metal, s_metal, spot(i, 1u), 0.0).b; }
    through *= 1.0 - clamp(metal, 0.0, 1.0);
  }
  a *= 1.0 - 0.9 * through;
  if a < scatter(i.clip.xy + f32(eye.part.x) * 5.588) { discard; }
}

fn sky_at(d: vec3f, rough: f32) -> vec4f {
  let uv = vec2f(atan2(d.z, d.x) / (2.0 * PI) + 0.5, acos(clamp(d.y, -1.0, 1.0)) / PI);
  let l = clamp(rough, 0.0, 1.0) * 7.0; let l0 = floor(l);
  return mix(textureSampleLevel(t_sky, s_sky, uv, i32(l0), 0.0), textureSampleLevel(t_sky, s_sky, uv, i32(min(l0 + 1.0, 7.0)), 0.0), l - l0);
}

fn lit(k: u32, p: vec3f) -> f32 {
  let q = lamps[k].vp * vec4f(p, 1.0);
  if any(abs(q.xy) >= vec2f(1.0)) { return 1.0; }
  return textureSampleCompareLevel(t_shadow, s_shadow, q.xy * vec2f(0.5, -0.5) + 0.5, i32(k), min(q.z, 1.0));
}

// How much of the open light reaches the floor where a ray from `p` meets it.
fn floor_shade(p: vec3f, d: vec3f) -> f32 {
  if d.y > -0.001 { return 1.0; }
  let q = p + d * (max(p.y - eye.floor.x, 0.0) / -d.y);
  let uv = (q.xz - eye.area.xy) * eye.area.zw;
  if any(uv < vec2f(0.0)) || any(uv > vec2f(1.0)) { return 1.0; }
  return textureSampleLevel(t_floor, s_sky, uv, 0.0).r;
}

struct Got { all: vec3f, open: vec3f, clear: f32 }

fn lum(c: vec3f) -> f32 { return dot(c, vec3f(0.2126, 0.7152, 0.0722)); }

// Light on a surface from this pass's directions: with shadows, without them, and how much of the light around `r`
// is not blocked.
fn gather(p: vec3f, n: vec3f, face: vec3f, r: vec3f, rough: f32) -> Got {
  var g: Got;
  let tight = clamp(2.0 / max(rough * rough * rough * rough, 0.0001) - 2.0, 1.0, 400.0);
  let origin = p + face * eye.look.w * 1.5;
  var near = 0.0; var sum = 0.0;
  for (var k = eye.part.x; k < eye.part.x + eye.part.y; k++) {
    let d = lamps[k].dir.xyz;
    let c = dot(n, d);
    if dot(face, d) <= 0.0 { sum += 0.0; continue; }
    var v = lit(k, origin + d * eye.look.w);
    var e = lamps[k].light.rgb;
    let w = pow(max(dot(r, d), 0.0), tight) * lum(e);
    if d.y < 0.0 { if eye.floor.y == 0.0 { v = 1.0; } else { v *= floor_shade(p, d); } }
    sum += w; near += w * v;
    if c <= 0.0 { continue; }
    g.open += e * c; g.all += e * c * v;
  }
  let one = 1.0 / f32(eye.part.y);
  g.open *= one; g.all *= one;
  // For a sharp mirror image the single best direction of all is a better guide than this pass's few.
  var best = 0u; var most = -2.0;
  for (var k = 0u; k < u32(eye.up.w); k++) { let c = dot(r, lamps[k].dir.xyz); if c > most { most = c; best = k; } }
  let sharp = lit(best, origin + lamps[best].dir.xyz * eye.look.w);
  g.clear = mix(sharp, near / max(sum, 1e-6), select(0.0, smoothstep(0.15, 0.5, rough), sum > 1e-5));
  return g;
}

struct Surface { n: vec3f, face: vec3f, smooth_n: vec3f, base: vec4f, metal: f32, rough: f32, glow: vec3f, shade: f32, coat: f32, coat_rough: f32, through: f32 }

// Stable directions from screen-space derivatives without dividing by the
// UV determinant. Only its sign is required; common scale is immaterial.
fn frame_max2(v: vec2f) -> f32 { return max(abs(v.x), abs(v.y)); }
fn frame_max3(v: vec3f) -> f32 { return max(max(abs(v.x),abs(v.y)),abs(v.z)); }
fn frame_unit(v: vec3f) -> vec3f {
  let m=frame_max3(v);
  if !(m > 0.0 && m < 3.402823e38) { return vec3f(0.0); }
  let q=v/m;
  let l=dot(q,q);
  if !(l > 0.0 && l <= 3.001) { return vec3f(0.0); }
  return q*inverseSqrt(l);
}
struct FrameDirections { u: vec3f, v: vec3f, valid: bool }
fn frame_directions(dx: vec2f, dy: vec2f, px: vec3f, py: vec3f) -> FrameDirections {
  let uv_scale=max(frame_max2(dx),frame_max2(dy));
  let p_scale=max(frame_max3(px),frame_max3(py));
  let bad=FrameDirections(vec3f(0.0),vec3f(0.0),false);
  if !(uv_scale > 0.0 && uv_scale < 3.402823e38 && p_scale > 0.0 && p_scale < 3.402823e38) { return bad; }
  let x=dx/uv_scale; let y=dy/uv_scale;
  let qx=px/p_scale; let qy=py/p_scale;
  let det=x.x*y.y-y.x*x.y;
  // Singular or extremely ill-conditioned UV derivatives have no stable
  // tangent directions. Refuse reorientation and retain the authored frame.
  if !(abs(det)>1e-8) { return bad; }
  let sign_uv=select(-1.0,1.0,det>0.0);
  let u=frame_unit((y.y*qx-x.y*qy)*sign_uv);
  let v=frame_unit((x.x*qy-y.x*qx)*sign_uv);
  if !(dot(u,u)>0.5 && dot(v,v)>0.5 && dot(cross(u,v),cross(u,v))>1e-12) { return bad; }
  return FrameDirections(u,v,true);
}
struct AuthoredFrame { t: vec3f, b: vec3f }
fn normal_reframe(t: vec3f, b: vec3f, nn: vec3f, w: f32,
                  original: FrameDirections, effective: FrameDirections) -> AuthoredFrame {
  let old=AuthoredFrame(t,b);
  if !original.valid || !effective.valid { return old; }
  // Express effective dP/du in the original frame (U forward, V *up*).
  // This follows Khronos Sample Renderer's getTangentFrame convention,
  // including relative mirror parity rather than absolute UV winding.
  let perp=frame_unit(original.u*dot(original.u,original.v)-original.v);
  if !(dot(perp,perp)>0.5) { return old; }
  let a=dot(effective.u,original.u); let p=dot(effective.u,perp);
  let parity=dot(cross(effective.u,effective.v),cross(perp,original.u));
  if !(abs(parity)>1e-6) { return old; }
  let mirrored=parity<0.0;
  // Exact identity and numerically indistinguishable identity return old
  // tangent bits. Handles baked fallback UVs and equal UV sets.
  if a>0.0 && abs(p)<=1e-6 && !mirrored { return old; }
  let nt=frame_unit(a*t+p*b);
  if !(dot(nt,nt)>0.5) { return old; }
  let nb=cross(nn,nt)*w*select(1.0,-1.0,mirrored);
  return AuthoredFrame(nt,nb);
}

fn surface(i: V, front: bool) -> Surface {
  let m = &mats[i.who.x];
  var s: Surface;
  s.base = (*m).base * i.color;
  if has(i, 0u) { let uv = spot(i, 0u); s.base *= textureSampleGrad(t_base, s_base, uv, dpdx(uv), dpdy(uv)); }
  s.metal = (*m).metal; s.rough = (*m).rough;
  // Viewer-only bit14: exact host proof for identical MR/AO texture, sampler,
  // effective UV and transform. Keep both bindings and stock fallback.
  var orm_red = 1.0;
  if has(i, 1u) { let uv = spot(i, 1u); let t = textureSampleGrad(t_metal, s_metal, uv, dpdx(uv), dpdy(uv)); s.rough *= t.g; s.metal *= t.b; orm_red = t.r; }
  s.shade = 1.0;
  if has(i, 3u) {
    var ao = orm_red;
    if ((*m).flags & 16384u) == 0u { let uv = spot(i, 3u); ao = textureSampleGrad(t_occlusion, s_occlusion, uv, dpdx(uv), dpdy(uv)).r; }
    s.shade = 1.0 + (*m).occlusion * (ao - 1.0);
  }
  s.glow = (*m).glow;
  if has(i, 4u) { let uv = spot(i, 4u); s.glow *= textureSampleGrad(t_glow, s_glow, uv, dpdx(uv), dpdy(uv)).rgb; }
  s.coat = (*m).coat; s.coat_rough = (*m).coat_rough;
  if has(i, 5u) { let uv = spot(i, 5u); s.coat *= textureSampleGrad(t_coat, s_coat, uv, dpdx(uv), dpdy(uv)).r; }
  if has(i, 6u) { let uv = spot(i, 6u); s.coat_rough *= textureSampleGrad(t_coat_rough, s_coat_rough, uv, dpdx(uv), dpdy(uv)).g; }
  s.through = (*m).through;
  if has(i, 7u) { let uv = spot(i, 7u); s.through *= textureSampleGrad(t_through, s_through, uv, dpdx(uv), dpdy(uv)).r; }

  let turn = select(-1.0, 1.0, front);
  let px = dpdx(i.world); let py = dpdy(i.world);
  var n = normalize(i.normal) * turn;
  s.smooth_n = n;
  // The true side of the triangle, for shadows; it faces the eye.
  var f = cross(px, py);
  let view = eye_dir(i.world);
  f = select(n, normalize(f), dot(f, f) > 1e-30);
  if dot(f, view) < 0.0 { f = -f; }
  s.face = f;
  if has(i, 2u) {
    let uv = spot(i, 2u);
    let ux = dpdx(uv); let uy = dpdy(uv);
    // Derivatives evaluated before tangent-availability branching.
    let ref_second=((*m).flags & 2048u)!=0u;
    let ref_uv=select(i.uv.xy,i.uv.zw,ref_second);
    let rx=dpdx(ref_uv); let ry=dpdy(ref_uv);
    let normal_sample = textureSampleGrad(t_normal, s_normal, uv, ux, uy).rgb * 2.0 - 1.0;
    let xy = normal_sample.xy;
    // glTF RGB encodes XYZ; normalize AFTER applying normal scale.
    // Two-channel BC5 (and legacy failed-decode fallback) reconstructs Z.
    let rgb_normal = ((*m).flags & 1024u) != 0u;
    let z = select(max(sqrt(max(1.0 - dot(xy, xy), 0.0)), 0.02), normal_sample.z, rgb_normal);
    var t: vec3f; var b: vec3f;
    if i.tangent.w != 0.0 {
      t = normalize(i.tangent.xyz - n * dot(n, i.tangent.xyz));
      b = cross(normalize(i.normal), t) * i.tangent.w;
      let shape_flags=shapes[placed[i.who.y].prim].flags;
      let ref_present=(shape_flags & select(2u,4u,ref_second))!=0u;
      // An extension may supply a valid effective UV even if the optional
      // fallback set is not present. In that case keep the authored frame.
      if ((*m).flags & 4096u)!=0u && ref_present {
        let frame=normal_reframe(t,b,normalize(i.normal),i.tangent.w,
          frame_directions(rx,ry,px,py),frame_directions(ux,uy,px,py));
        t=frame.t; b=frame.b;
      }
    } else {
      // Directions of the picture on the surface, from how both change over the screen.
      let cy = cross(py, n); let cx = cross(n, px);
      t = cy * ux.x + cx * uy.x; b = cy * ux.y + cx * uy.y;
      let k = inverseSqrt(max(max(dot(t, t), dot(b, b)), 1e-30));
      let flip = select(1.0, -1.0, dot(cross(px, py), n) < 0.0);
      t *= k * flip; b *= -k * flip;
    }
    let mapped = t * xy.x * (*m).bump + b * xy.y * (*m).bump + n * z;
    if rgb_normal {
      // Numerically empty malformed sample retains the underlying surface
      // normal. Positive-Z glTF normals retain actual sampled Z.
      if dot(mapped, mapped) > 1e-30 { n = normalize(mapped); }
    } else {
      n = normalize(mapped);
    }
  }
  s.n = n;
  s.rough = clamp(s.rough, 0.02, 1.0); s.metal = clamp(s.metal, 0.0, 1.0);
  s.coat_rough = clamp(s.coat_rough, 0.02, 1.0);
  if (eye.part.z & 1u) != 0u { s.base = vec4f(0.42, 0.42, 0.42, 1.0); s.metal = 0.0; s.rough = 0.65; s.glow = vec3f(0.0); s.coat = 0.0; s.through = 0.0; s.shade = 1.0; }
  return s;
}

fn eye_dir(p: vec3f) -> vec3f { return select(normalize(eye.at.xyz - p), -eye.look.xyz, eye.at.w != 0.0); }

// Mirror light of a rough surface: scale and offset for its color, fitted by Karis, "Physically Based Shading on Mobile" (2014).
fn gloss(nv: f32, rough: f32) -> vec2f {
  let r = rough * vec4f(-1.0, -0.0275, -0.572, 0.022) + vec4f(1.0, 0.0425, 1.04, -0.04);
  let a = min(r.x * r.x, exp2(-9.28 * nv)) * r.x + r.y;
  return vec2f(-1.04, 1.04) * a + r.zw;
}

// The model's reflection in itself: follows the ray over the picture made so far. w: how sure the hit is.
fn itself(p: vec3f, r: vec3f, face: vec3f, seed: f32) -> vec4f {
  if (eye.part.z & 4u) == 0u { return vec4f(0.0); }
  let size = vec2f(textureDimensions(t_before));
  let start = p + face * eye.look.w;
  let a = eye.vp * vec4f(start, 1.0);
  // As far as the shadows reach is as far as the model goes.
  var reach = eye.look.w * 700.0;
  var b = eye.vp * vec4f(start + r * reach, 1.0);
  if b.w < a.w * 0.1 { reach *= 0.9 * a.w / (a.w - b.w); b = eye.vp * vec4f(start + r * reach, 1.0); }
  let steps = 28.0;
  var before = 0.0;
  for (var k = 0.0; k < steps; k += 1.0) {
    let f = (k + seed) / steps;
    let t = f * f;
    var c = mix(a, b, t);
    var n = c.xyz / c.w;
    if any(abs(n.xy) >= vec2f(1.0)) || n.z <= 0.0 { return vec4f(0.0); }
    var z = textureLoad(t_far, vec2i((n.xy * vec2f(0.5, -0.5) + 0.5) * size), 0);
    if z > n.z {
      // Went behind something between the last two steps: halve in on it.
      var lo = before; var hi = t;
      for (var j = 0; j < 6; j++) {
        let mid = (lo + hi) * 0.5;
        c = mix(a, b, mid); n = c.xyz / c.w;
        z = textureLoad(t_far, vec2i((n.xy * vec2f(0.5, -0.5) + 0.5) * size), 0);
        if z > n.z { hi = mid; } else { lo = mid; }
      }
      c = mix(a, b, hi); n = c.xyz / c.w;
      let at = vec2i((n.xy * vec2f(0.5, -0.5) + 0.5) * size);
      let q = eye.back * vec4f(n.xy, textureLoad(t_far, at, 0), 1.0);
      let gap = distance(q.xyz / q.w, start + r * reach * hi);
      if gap < reach * max(hi * 0.06, 0.006) {
        let edge = smoothstep(1.0, 0.85, max(abs(n.x), abs(n.y)));
        return vec4f(min(textureLoad(t_before, at, 0).rgb, vec3f(8.0)), edge);
      }
    }
    before = t;
  }
  return vec4f(0.0);
}

// The sky, the floor or the model's own dim surroundings, as seen along `r`.
fn seen(p: vec3f, r: vec3f, rough: f32, clear: f32, near: vec3f) -> vec3f {
  let s = sky_at(r, rough);
  var down = eye.up.rgb * eye.floor.z / PI;
  if eye.floor.y != 0.0 { down *= floor_shade(p, normalize(vec3f(r.x, min(r.y, -0.02), r.z))); }
  return mix(near, s.rgb, clear) + down * s.a * mix(0.35, 1.0, clear);
}

struct Shaded { light: vec3f, mirror: vec3f, behind: vec3f }

fn shade(i: V, s: Surface) -> Shaded {
  let m = &mats[i.who.x];
  let v = eye_dir(i.world);
  var n = s.n;
  // A bumped normal may not face away from the eye.
  let away = dot(n, v);
  if away < 0.02 { n = normalize(n + v * (0.02 - away)); }
  let nv = clamp(dot(n, v), 0.001, 1.0);
  var r = reflect(-v, n);
  let under = dot(r, s.face);
  if under < 0.0 { r = normalize(r - s.face * under * 1.05); }
  let g = gather(i.world, n, s.face, r, s.rough);
  let f = pow(((*m).ior - 1.0) / ((*m).ior + 1.0), 2.0);
  let f0 = mix(min(f * (*m).shine.rgb, vec3f(1.0)) * (*m).shine.w, s.base.rgb, s.metal);
  let ab = gloss(nv, s.rough);
  let one = f0 * ab.x + ab.y * mix((*m).shine.w, 1.0, s.metal);
  // Light that bounces between the tiny facets comes back too.
  let many = one * (1.0 + f0 * (1.0 / max(ab.x + ab.y, 0.05) - 1.0));
  // KHR_materials_specular: colored dielectric reflectance removes a scalar
  // share of diffuse/transmitted energy, not its inverse RGB tint. Retain
  // existing uncolored and mixed-metal paths; a separate dielectric integral
  // would be needed to extend this narrowly scoped fix to mixed metal.
  var remaining = vec3f(1.0) - min(many, vec3f(1.0));
  if s.metal == 0.0 && ((*m).shine.r != (*m).shine.g || (*m).shine.g != (*m).shine.b) {
    remaining = vec3f(1.0 - min(max(many.r, max(many.g, many.b)), 1.0));
  }
  // Shaded places get back some light from their own walls, more on bright ones.
  let open = clamp(lum(g.all) / max(lum(g.open), 1e-5), 0.0, 1.0);
  let a = 2.0404 * s.base.rgb - 0.3324; let b = -4.7951 * s.base.rgb + 0.6417; let c = 2.7552 * s.base.rgb + 0.6903;
  let bounced = max(vec3f(open), ((open * a + b) * open + c) * open) - open;
  let e = (g.all + g.open * bounced) * s.shade;
  let near = (g.all * 0.6 + g.open * 0.1) / PI * mix(vec3f(0.35), s.base.rgb, 0.4);
  var o: Shaded;
  o.light = s.base.rgb * (1.0 - s.metal) * (1.0 - s.through) * remaining * e / PI;
  let seed = fract(scatter(i.clip.xy) + f32(eye.part.z >> 8u) * 0.61803399);
  var self_seen = vec4f(0.0);
  let sharp = 1.0 - smoothstep(0.25, 0.5, s.rough);
  if sharp > 0.0 && max(many.r, max(many.g, many.b)) > 0.03 {
    // Rough metal smears the image: aim a little beside the exact ray, another way in each pass.
    let turn = 6.2832 * fract(seed * 7.31); let off = s.rough * s.rough * sqrt(fract(seed * 3.17));
    let side = normalize(cross(r, select(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), abs(r.y) > 0.9)));
    self_seen = itself(i.world, normalize(r + (side * cos(turn) + cross(r, side) * sin(turn)) * off), s.face, seed) * vec4f(1.0, 1.0, 1.0, sharp);
  }
  o.mirror = many * mix(seen(i.world, r, s.rough, g.clear, near), self_seen.rgb, self_seen.w) * mix(1.0, s.shade, 0.7);
  o.behind = s.base.rgb * (1.0 - s.metal) * s.through * remaining;
  // Emission originates below the clearcoat, like the base BRDF.
  o.light += s.glow;
  if s.coat > 0.0 {
    let cn = s.smooth_n; let cv = clamp(dot(cn, v), 0.001, 1.0);
    let cab = gloss(cv, s.coat_rough);
    let cf = s.coat * (0.04 * cab.x + cab.y);
    let cr = reflect(-v, cn);
    var coat_seen = vec4f(0.0);
    if s.coat_rough < 0.35 { coat_seen = itself(i.world, cr, s.face, seed); }
    o.light *= 1.0 - cf; o.behind *= 1.0 - cf;
    o.mirror = o.mirror * (1.0 - cf) + cf * mix(seen(i.world, cr, s.coat_rough, g.clear, near), coat_seen.rgb, coat_seen.w);
  }
  if ((*m).flags & 256u) != 0u && (eye.part.z & 1u) == 0u { o.light = s.base.rgb; o.mirror = vec3f(0.0); }
  if eye.part.w == placed[i.who.y].node + 1u { o.light += vec3f(0.05, 0.16, 0.30) * (0.4 + 0.6 * pow(1.0 - nv, 2.0)); }
  return o;
}

@fragment fn fs_blend(i: V, @builtin(front_facing) front: bool) -> @location(0) vec4f {
  let s = surface(i, front == (placed[i.who.y].mirrored == 0u));
  let a = clamp(s.base.a, 0.0, 1.0);
  let o = shade(i, s);
  return vec4f(min(o.light + o.mirror, vec3f(64.0)) * a, a);
}

@fragment fn fs_solid(i: V, @builtin(front_facing) front: bool) -> @location(0) vec4f {
  let s = surface(i, front == (placed[i.who.y].mirrored == 0u));
  let o = shade(i, s);
  return vec4f(min(o.light + o.mirror, vec3f(64.0)), 1.0);
}
fn apply_mask(i: V, s: Surface) {
  var a = s.base.a; var cut = mats[i.who.x].cutoff - 0.0005;
  // Explicit no-mip minification samples continuous level-zero alpha.
  // The coverage heuristic is only valid for the mipped sampler path.
  if has(i, 0u) && cut > 0.0 && (mats[i.who.x].flags & 8192u) == 0u {
    // Far away the picture's alpha tells how much of it is solid there (texture.rs): each pass keeps another part.
    let size = vec2f(textureDimensions(t_base)); let uv = spot(i, 0u) * size;
    let x = dpdx(uv); let y = dpdy(uv);
    let far = clamp(0.5 * log2(max(max(dot(x, x), dot(y, y)), 1e-12)), 0.0, 1.0);
    let part = 0.004 + 0.992 * fract(scatter(i.clip.xy) + f32(eye.part.z >> 8u) * 0.61803399);
    // Even an opaque texel cannot pass if the material and vertex alpha
    // fall short together. Check before replacing the cutoff with coverage.
    // Clay mode deliberately replaces the surface with opaque gray.
    if (eye.part.z & 1u) == 0u && mats[i.who.x].base.a * i.color.a < cut { discard; }
    a = mix(a, a / max(mats[i.who.x].base.a, 1e-4), far); cut = mix(cut, part, far);
  }
  if a < cut { discard; }
}
@fragment fn fs_cut(i: V, @builtin(front_facing) front: bool) -> @location(0) vec4f {
  let s = surface(i, front == (placed[i.who.y].mirrored == 0u));
  apply_mask(i, s);
  let o = shade(i, s);
  return vec4f(min(o.light + o.mirror, vec3f(64.0)), 1.0);
}
// See-through parts in two steps: first what is behind is dimmed, then the part's own light is added.
@fragment fn fs_dim(i: V, @builtin(front_facing) front: bool) -> @location(0) vec4f {
  let s = surface(i, front == (placed[i.who.y].mirrored == 0u));
  if mats[i.who.x].cutoff >= 0.0 { apply_mask(i, s); }
  let a = select(clamp(s.base.a, 0.0, 1.0), 1.0, mats[i.who.x].cutoff > -2.0);
  if s.through <= 0.0 { return vec4f(vec3f(1.0 - a), 1.0); }
  let o = shade(i, s);
  return vec4f(mix(vec3f(1.0), o.behind, a), 1.0);
}
@fragment fn fs_add(i: V, @builtin(front_facing) front: bool) -> @location(0) vec4f {
  let s = surface(i, front == (placed[i.who.y].mirrored == 0u));
  if mats[i.who.x].cutoff >= 0.0 { apply_mask(i, s); }
  let a = select(clamp(s.base.a, 0.0, 1.0), 1.0, mats[i.who.x].cutoff > -2.0);
  let o = shade(i, s);
  return vec4f(min(o.light + o.mirror, vec3f(64.0)) * a, 1.0);
}
@fragment fn fs_wire(i: V) -> @location(0) vec4f { return vec4f(0.01, 0.012, 0.016, 0.75); }
@fragment fn fs_name(i: V) -> @location(0) vec4u {
  let cut = mats[i.who.x].cutoff;
  if cut != -1.0 {
    var a = mats[i.who.x].base.a * i.color.a;
    if has(i, 0u) { a *= textureSampleLevel(t_base, s_base, spot(i, 0u), 0.0).a; }
    if (cut >= 0.0 && a < cut - 0.0005) || (cut == -2.0 && a <= 0.0) { discard; }
  }
  return vec4u(placed[i.who.y].node + 1u, 0u, 0u, 0u);
}

struct Full { @builtin(position) clip: vec4f, @location(0) at: vec2f }
@vertex fn vs_full(@builtin(vertex_index) i: u32) -> Full {
  let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0;
  return Full(vec4f(p, 0.0, 1.0), p);
}

// The floor is one even gray without a horizon; only the shade under the model shows it is there.
fn shade_on_floor(p: vec3f) -> f32 {
  var all = 0.0; var got = 0.0;
  for (var k = eye.part.x; k < eye.part.x + eye.part.y; k++) {
    let d = lamps[k].dir.xyz;
    if d.y <= 0.0 { continue; }
    let e = lum(lamps[k].light.rgb) * d.y;
    all += e; got += e * lit(k, p + vec3f(0.0, eye.look.w, 0.0));
  }
  return select(1.0, got / all, all > 0.0);
}
@fragment fn fs_floor(i: Full) -> @location(0) vec4f {
  var c = vec3f(eye.floor.w);
  if eye.floor.y == 0.0 { return vec4f(c, 1.0); }
  let a4 = eye.back * vec4f(i.at, 1.0, 1.0); let b4 = eye.back * vec4f(i.at, 0.5, 1.0);
  let a = a4.xyz / a4.w; let d = b4.xyz / b4.w - a;
  if d.y * (eye.floor.x - a.y) <= 0.0 { return vec4f(c, 1.0); }
  let p = a + d * ((eye.floor.x - a.y) / d.y);
  if a.y < eye.floor.x { return vec4f(c, 1.0); }
  return vec4f(c * shade_on_floor(p), 1.0);
}
@fragment fn fs_floor_map(i: Full) -> @location(0) vec4f {
  let uv = i.at * vec2f(0.5, -0.5) + 0.5;
  let p = eye.area.xy + uv / eye.area.zw;
  return vec4f(shade_on_floor(vec3f(p.x, eye.floor.x, p.y)), 0.0, 0.0, 1.0);
}
