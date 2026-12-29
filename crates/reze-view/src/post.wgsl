struct Post { weight: f32, exposure: f32, text: f32, p: f32 }
@group(0) @binding(0) var<uniform> u: Post;
@group(0) @binding(1) var t: texture_2d<f32>;
@group(0) @binding(2) var t_text: texture_2d<f32>;

@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
  return vec4f(vec2f(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0, 0.0, 1.0);
}
@fragment fn fs_copy(@builtin(position) p: vec4f) -> @location(0) vec4f {
  return vec4f(textureLoad(t, vec2i(p.xy), 0).rgb, 1.0);
}

// Tone curve: camera-like, with bright colors fading to white. The 24 grays are 0.6 stops apart from 2^-9 and, like
// the two color mixes, were fitted to pictures of test cards from our reference renderer.
const GRAYS = array<f32, 24>(0.0098, 0.0176, 0.0307, 0.0498, 0.0742, 0.1035, 0.1398, 0.1841, 0.2378, 0.3037, 0.3827, 0.4708, 0.5607, 0.6401, 0.7096, 0.7701, 0.8216, 0.8653, 0.9025, 0.9343, 0.9614, 0.9852, 0.9988, 1.0);
fn gray(v: f32) -> f32 {
  let x = (log2(max(v, 1e-9)) + 9.0) / 0.6;
  if x < 0.0 { return 0.0098 * exp2(x * 0.375); }
  let i = i32(min(x, 22.0)); let f = min(x - f32(i), 1.0);
  var g = GRAYS;
  let b = g[i]; let c = g[i + 1]; let a = select(2.0 * b - c, g[max(i - 1, 0)], i > 0); let d = g[min(i + 2, 23)];
  return b + 0.5 * f * (c - a + f * (2.0 * a - 5.0 * b + 4.0 * c - d + f * (3.0 * (b - c) + d - a)));
}
fn tone(light: vec3f) -> vec3f {
  let into = mat3x3f(0.6390, 0.1015, 0.0864, 0.2816, 0.7931, 0.1628, 0.0794, 0.1054, 0.7508);
  let out = mat3x3f(1.5299, -0.1465, -0.1592, -0.4185, 1.1623, -0.1785, -0.1114, -0.0158, 1.3377);
  let c = into * max(light, vec3f(0.0));
  let y = vec3f(gray(c.r), gray(c.g), gray(c.b));
  let l = select(pow((y + 0.055) / 1.055, vec3f(2.4)), y / 12.92, y <= vec3f(0.04045));
  let o = clamp(out * l, vec3f(0.0), vec3f(1.0));
  return select(1.055 * pow(o, vec3f(1.0 / 2.4)) - 0.055, o * 12.92, o <= vec3f(0.0031308));
}
@fragment fn fs_show(@builtin(position) p: vec4f) -> @location(0) vec4f {
  var c = tone(textureLoad(t, vec2i(p.xy), 0).rgb * u.weight * u.exposure);
  c += (fract(52.9829189 * fract(dot(floor(p.xy), vec2f(0.06711056, 0.00583715)))) - 0.5) / 255.0;
  let size = vec2f(textureDimensions(t_text));
  if u.text > 0.0 && all(p.xy < size) {
    let o = textureLoad(t_text, vec2i(p.xy), 0);
    c = c * (1.0 - o.a) + o.rgb;
  }
  return vec4f(c, 1.0);
}
