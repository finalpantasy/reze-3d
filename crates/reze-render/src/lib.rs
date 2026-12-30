mod shot;
pub use shot::{render_shots, Shot};

use glam::{Mat4, Quat, Vec2, Vec3, Vec4};
use rayon::prelude::*;
use reze_types::{
    AlphaMode, ClipDef, ClipInterpolation, ClipPath, ClipTrack, ExportSceneView,
    GeneratedTextureMaps, MeshData, NodeDef, RezeError, RezeResult, SkeletonDef,
};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderMode {
    Sheet2x2,
    Pbr,
    Normal,
    Wireframe,
    Depth,
    Clash,
}

#[derive(Debug, Clone, Default)]
pub struct RenderReport {
    pub width: u32,
    pub height: u32,
    pub clash_triangles: usize,
    pub render_ms: f64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RenderCullStats {
    pub input_tris: usize,
    pub frustum_culled: usize,
    pub backface_culled: usize,
    pub projected_tris: usize,
}

fn srgb_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut arr = [0.0f32; 256];
        for (i, slot) in arr.iter_mut().enumerate() {
            let c = i as f32 / 255.0;
            *slot = if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            };
        }
        arr
    })
}

const MAX_DECODED_TEX_CACHE: usize = 32;

struct DecodedTexCacheState {
    entries: HashMap<String, Arc<DecodedTex>>,
    order: Vec<String>,
}

fn decoded_tex_cache() -> &'static Mutex<DecodedTexCacheState> {
    static CACHE: OnceLock<Mutex<DecodedTexCacheState>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(DecodedTexCacheState {
            entries: HashMap::new(),
            order: Vec::new(),
        })
    })
}

fn get_or_decode_tex(maps: &GeneratedTextureMaps) -> RezeResult<Arc<DecodedTex>> {
    if !maps.content_hash.is_empty() {
        if let Ok(guard) = decoded_tex_cache().lock() {
            if let Some(hit) = guard.entries.get(&maps.content_hash) {
                return Ok(Arc::clone(hit));
            }
        }
    }
    let decoded = Arc::new(DecodedTex::from_maps(maps)?);
    if !maps.content_hash.is_empty() {
        if let Ok(mut guard) = decoded_tex_cache().lock() {
            if !guard.entries.contains_key(&maps.content_hash) {
                if guard.order.len() >= MAX_DECODED_TEX_CACHE {
                    let evict = guard.order.remove(0);
                    guard.entries.remove(&evict);
                }
                guard.order.push(maps.content_hash.clone());
                guard
                    .entries
                    .insert(maps.content_hash.clone(), Arc::clone(&decoded));
            }
        }
    }
    Ok(decoded)
}

struct DecodedTex {
    width: u32,
    height: u32,
    pot: bool,
    w_mask: usize,
    h_mask: usize,
    albedo: Vec<[u8; 4]>,
    normal: Vec<[u8; 3]>,
    orm: Vec<[u8; 3]>,
}

impl DecodedTex {
    fn from_maps(maps: &GeneratedTextureMaps) -> RezeResult<Self> {
        let (r_alb, (r_nrm, r_orm)) = rayon::join(
            || decode_png_rgba(&maps.albedo_png),
            || {
                rayon::join(
                    || decode_png_rgba(&maps.normal_png),
                    || decode_png_rgba(&maps.orm_png),
                )
            },
        );
        let (aw, ah, albedo) = r_alb?;
        let (nw, nh, normal_rgba) = r_nrm?;
        let (ow, oh, orm_rgba) = r_orm?;
        if aw != nw || ah != nh || aw != ow || ah != oh || aw == 0 || ah == 0 {
            return Err(RezeError::texture(
                "decoded texture maps have mismatched or zero dimensions",
            ));
        }
        let normal = normal_rgba.into_iter().map(|p| [p[0], p[1], p[2]]).collect();
        let orm = orm_rgba.into_iter().map(|p| [p[0], p[1], p[2]]).collect();
        let pot = aw.is_power_of_two() && ah.is_power_of_two();
        Ok(Self {
            width: aw,
            height: ah,
            pot,
            w_mask: (aw as usize).saturating_sub(1),
            h_mask: (ah as usize).saturating_sub(1),
            albedo,
            normal,
            orm,
        })
    }

    #[inline]
    fn bilinear_coords(&self, u: f32, v: f32) -> (usize, usize, usize, usize, f32, f32) {
        let u = if u.is_finite() { u } else { 0.0 };
        let v = if v.is_finite() { v } else { 0.0 };
        let uu = u.rem_euclid(1.0);
        let vv = v.rem_euclid(1.0);
        let fx = uu * self.width as f32 - 0.5;
        let fy = vv * self.height as f32 - 0.5;
        let x0f = fx.floor();
        let y0f = fy.floor();
        let tx = fx - x0f;
        let ty = fy - y0f;
        let (x0, x1, y0, y1) = if self.pot {
            let xi0 = (x0f as isize) as usize & self.w_mask;
            let xi1 = (xi0 + 1) & self.w_mask;
            let yi0 = (y0f as isize) as usize & self.h_mask;
            let yi1 = (yi0 + 1) & self.h_mask;
            (xi0, xi1, yi0, yi1)
        } else {
            let w = self.width as isize;
            let h = self.height as isize;
            let xi0 = (x0f as isize).rem_euclid(w) as usize;
            let xi1 = (xi0 + 1) % (w as usize);
            let yi0 = (y0f as isize).rem_euclid(h) as usize;
            let yi1 = (yi0 + 1) % (h as usize);
            (xi0, xi1, yi0, yi1)
        };
        let w = self.width as usize;
        let i00 = y0 * w + x0;
        let i10 = y0 * w + x1;
        let i01 = y1 * w + x0;
        let i11 = y1 * w + x1;
        (i00, i10, i01, i11, tx, ty)
    }

    /// Base-color alpha is linear, independent of the RGB transfer curve.
    #[inline]
    fn sample_alpha_bilinear(&self, u: f32, v: f32) -> f32 {
        let (i00, i10, i01, i11, tx, ty) = self.bilinear_coords(u, v);
        let a00 = self.albedo[i00][3] as f32;
        let a10 = self.albedo[i10][3] as f32;
        let a01 = self.albedo[i01][3] as f32;
        let a11 = self.albedo[i11][3] as f32;
        // Interpolation preserves constant alpha exactly, including 255 at cutoff 1.
        let a0 = a00 + (a10 - a00) * tx;
        let a1 = a01 + (a11 - a01) * tx;
        (a0 + (a1 - a0) * ty) / 255.0
    }

    #[inline]
    fn sample_all_bilinear(&self, u: f32, v: f32, lut: &[f32; 256]) -> (Vec3, f32, [f32; 3], [f32; 3]) {
        let (i00, i10, i01, i11, tx, ty) = self.bilinear_coords(u, v);
        let w00 = (1.0 - tx) * (1.0 - ty);
        let w10 = tx * (1.0 - ty);
        let w01 = (1.0 - tx) * ty;
        let w11 = tx * ty;
        const INV255: f32 = 1.0 / 255.0;

        let a00 = self.albedo[i00];
        let a10 = self.albedo[i10];
        let a01 = self.albedo[i01];
        let a11 = self.albedo[i11];
        let alb_lin = Vec3::new(
            lut[a00[0] as usize] * w00
                + lut[a10[0] as usize] * w10
                + lut[a01[0] as usize] * w01
                + lut[a11[0] as usize] * w11,
            lut[a00[1] as usize] * w00
                + lut[a10[1] as usize] * w10
                + lut[a01[1] as usize] * w01
                + lut[a11[1] as usize] * w11,
            lut[a00[2] as usize] * w00
                + lut[a10[2] as usize] * w10
                + lut[a01[2] as usize] * w01
                + lut[a11[2] as usize] * w11,
        );
        let alpha = (a00[3] as f32 * w00
            + a10[3] as f32 * w10
            + a01[3] as f32 * w01
            + a11[3] as f32 * w11)
            * INV255;

        let n00 = self.normal[i00];
        let n10 = self.normal[i10];
        let n01 = self.normal[i01];
        let n11 = self.normal[i11];
        let nrm = [
            (n00[0] as f32 * w00 + n10[0] as f32 * w10 + n01[0] as f32 * w01 + n11[0] as f32 * w11)
                * INV255,
            (n00[1] as f32 * w00 + n10[1] as f32 * w10 + n01[1] as f32 * w01 + n11[1] as f32 * w11)
                * INV255,
            (n00[2] as f32 * w00 + n10[2] as f32 * w10 + n01[2] as f32 * w01 + n11[2] as f32 * w11)
                * INV255,
        ];

        let o00 = self.orm[i00];
        let o10 = self.orm[i10];
        let o01 = self.orm[i01];
        let o11 = self.orm[i11];
        let orm = [
            (o00[0] as f32 * w00 + o10[0] as f32 * w10 + o01[0] as f32 * w01 + o11[0] as f32 * w11)
                * INV255,
            (o00[1] as f32 * w00 + o10[1] as f32 * w10 + o01[1] as f32 * w01 + o11[1] as f32 * w11)
                * INV255,
            (o00[2] as f32 * w00 + o10[2] as f32 * w10 + o01[2] as f32 * w01 + o11[2] as f32 * w11)
                * INV255,
        ];
        (alb_lin, alpha, nrm, orm)
    }
}

/// Bilinearly sample an RGBA8 image at normalized texture coordinates `(u, v)` with wrap addressing.
#[inline]
pub fn sample_rgba_bilinear(tex: &[[u8; 4]], width: u32, height: u32, u: f32, v: f32) -> [f32; 4] {
    if tex.is_empty() || width == 0 || height == 0 {
        return [0.0; 4];
    }
    let uu = u.rem_euclid(1.0);
    let vv = v.rem_euclid(1.0);
    let fx = uu * width as f32 - 0.5;
    let fy = vv * height as f32 - 0.5;
    let x0f = fx.floor();
    let y0f = fy.floor();
    let tx = fx - x0f;
    let ty = fy - y0f;
    let w = width as isize;
    let h = height as isize;
    let x0 = (x0f as isize).rem_euclid(w) as usize;
    let x1 = (x0 + 1) % (w as usize);
    let y0 = (y0f as isize).rem_euclid(h) as usize;
    let y1 = (y0 + 1) % (h as usize);
    let wu = width as usize;
    let p00 = tex[y0 * wu + x0];
    let p10 = tex[y0 * wu + x1];
    let p01 = tex[y1 * wu + x0];
    let p11 = tex[y1 * wu + x1];
    let w00 = (1.0 - tx) * (1.0 - ty);
    let w10 = tx * (1.0 - ty);
    let w01 = (1.0 - tx) * ty;
    let w11 = tx * ty;
    const INV255: f32 = 1.0 / 255.0;
    [
        (p00[0] as f32 * w00 + p10[0] as f32 * w10 + p01[0] as f32 * w01 + p11[0] as f32 * w11)
            * INV255,
        (p00[1] as f32 * w00 + p10[1] as f32 * w10 + p01[1] as f32 * w01 + p11[1] as f32 * w11)
            * INV255,
        (p00[2] as f32 * w00 + p10[2] as f32 * w10 + p01[2] as f32 * w01 + p11[2] as f32 * w11)
            * INV255,
        (p00[3] as f32 * w00 + p10[3] as f32 * w10 + p01[3] as f32 * w01 + p11[3] as f32 * w11)
            * INV255,
    ]
}

fn decode_png_rgba(bytes: &[u8]) -> RezeResult<(u32, u32, Vec<[u8; 4]>)> {
    if reze_tex::picture::is_jpeg(bytes) {
        let p = reze_tex::picture::Picture::decode(bytes, "texture")?;
        return Ok((p.w as u32, p.h as u32, p.rgba));
    }
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| RezeError::texture(format!("PNG decode header failed: {e}")))?;
    let mut buf = vec![0u8; reader.output_buffer_size().unwrap_or(0)];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| RezeError::texture(format!("PNG decode frame failed: {e}")))?;
    let w = info.width;
    let h = info.height;
    let data = &buf[..info.buffer_size()];
    let mut out = Vec::with_capacity((w * h) as usize);
    match info.color_type {
        png::ColorType::Rgba => {
            for c in data.chunks_exact(4) {
                out.push([c[0], c[1], c[2], c[3]]);
            }
        }
        png::ColorType::Rgb => {
            for c in data.chunks_exact(3) {
                out.push([c[0], c[1], c[2], 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for c in data.chunks_exact(2) {
                out.push([c[0], c[0], c[0], c[1]]);
            }
        }
        png::ColorType::Grayscale => {
            for &g in data {
                out.push([g, g, g, 255]);
            }
        }
        other => {
            return Err(RezeError::texture(format!(
                "unsupported PNG color type {other:?}"
            )));
        }
    }
    Ok((w, h, out))
}

#[derive(Clone)]
struct RenderTri {
    pos: [Vec3; 3],
    nrm: [Vec3; 3],
    uv: [Vec2; 3],
    tan_idx: u32,
    mat_idx: u32,
    node_idx: u32,
    clash: bool,
}

impl RenderTri {
    const ZERO: Self = Self {
        pos: [Vec3::ZERO; 3],
        nrm: [Vec3::Y; 3],
        uv: [Vec2::ZERO; 3],
        tan_idx: u32::MAX,
        mat_idx: 0,
        node_idx: 0,
        clash: false,
    };
}

#[derive(Clone)]
struct MatEntry {
    base_color: [f32; 4],
    base_lin: Vec3,
    metallic: f32,
    roughness: f32,
    emissive: [f32; 3],
    alpha_mode: AlphaMode,
    double_sided: bool,
    tex_idx: Option<usize>,
}

impl Default for MatEntry {
    fn default() -> Self {
        let base_color = [0.76, 0.78, 0.80, 1.0];
        Self {
            base_color,
            base_lin: Vec3::new(
                srgb_to_linear(base_color[0]),
                srgb_to_linear(base_color[1]),
                srgb_to_linear(base_color[2]),
            ),
            metallic: 0.1,
            roughness: 0.55,
            emissive: [0.0; 3],
            alpha_mode: AlphaMode::Opaque,
            double_sided: false,
            tex_idx: None,
        }
    }
}

#[inline]
fn safe_quat(x: f32, y: f32, z: f32, w: f32) -> Quat {
    let q = Quat::from_xyzw(x, y, z, w);
    let len_sq = q.length_squared();
    if !len_sq.is_finite() || len_sq <= 1e-12 {
        Quat::IDENTITY
    } else {
        q / len_sq.sqrt()
    }
}

#[inline]
fn safe_vec3(x: f32, y: f32, z: f32, fallback: Vec3) -> Vec3 {
    if x.is_finite() && y.is_finite() && z.is_finite() {
        Vec3::new(x, y, z)
    } else {
        fallback
    }
}

#[inline]
fn safe_mat4_inverse(m: Mat4) -> Mat4 {
    let det = m.determinant();
    if !det.is_finite() || det.abs() <= 1e-12 {
        Mat4::IDENTITY
    } else {
        m.inverse()
    }
}

fn eval_clip_tracks_trs(
    tracks: Option<&[&ClipTrack]>,
    base_t: Vec3,
    base_r: Quat,
    base_s: Vec3,
    duration_s: f64,
    time_s: f64,
) -> (Vec3, Quat, Vec3) {
    let mut t = base_t;
    let mut r = base_r;
    let mut s = base_s;
    let Some(tracks) = tracks else {
        return (t, r, s);
    };
    let clamped_t = time_s.clamp(0.0, duration_s.max(0.0));
    for tr in tracks {
        if tr.keyframes.is_empty() {
            continue;
        }
        let kfs = &tr.keyframes;
        let idx = if clamped_t <= kfs[0].time_s || kfs.len() == 1 {
            0
        } else if clamped_t >= kfs[kfs.len() - 1].time_s {
            kfs.len() - 1
        } else {
            kfs.partition_point(|k| k.time_s <= clamped_t)
                .saturating_sub(1)
        };
        let next = (idx + 1).min(kfs.len() - 1);
        let alpha = if tr.interpolation == ClipInterpolation::Step || next == idx {
            0.0f32
        } else {
            let dt = kfs[next].time_s - kfs[idx].time_s;
            if dt > 1e-12 {
                ((clamped_t - kfs[idx].time_s) / dt).clamp(0.0, 1.0) as f32
            } else {
                0.0
            }
        };
        let v0 = &kfs[idx].value;
        let v1 = &kfs[next].value;
        match tr.path {
            ClipPath::Translation if v0.len() >= 3 && v1.len() >= 3 => {
                let a = Vec3::new(v0[0] as f32, v0[1] as f32, v0[2] as f32);
                let b = Vec3::new(v1[0] as f32, v1[1] as f32, v1[2] as f32);
                t = a.lerp(b, alpha);
            }
            ClipPath::Scale if v0.len() >= 3 && v1.len() >= 3 => {
                let a = Vec3::new(v0[0] as f32, v0[1] as f32, v0[2] as f32);
                let b = Vec3::new(v1[0] as f32, v1[1] as f32, v1[2] as f32);
                s = a.lerp(b, alpha);
            }
            ClipPath::Rotation if v0.len() >= 4 && v1.len() >= 4 => {
                let qa = safe_quat(v0[0] as f32, v0[1] as f32, v0[2] as f32, v0[3] as f32);
                let qb = safe_quat(v1[0] as f32, v1[1] as f32, v1[2] as f32, v1[3] as f32);
                let sl = qa.slerp(qb, alpha);
                r = safe_quat(sl.x, sl.y, sl.z, sl.w);
            }
            ClipPath::AxisAngle if v0.len() >= 4 && v1.len() >= 4 => {
                let qa = reze_types::axis_angle_to_quat([v0[0], v0[1], v0[2]], v0[3])
                    .map(|q| safe_quat(q[0] as f32, q[1] as f32, q[2] as f32, q[3] as f32))
                    .unwrap_or(Quat::IDENTITY);
                let qb = reze_types::axis_angle_to_quat([v1[0], v1[1], v1[2]], v1[3])
                    .map(|q| safe_quat(q[0] as f32, q[1] as f32, q[2] as f32, q[3] as f32))
                    .unwrap_or(Quat::IDENTITY);
                let sl = qa.slerp(qb, alpha);
                r = safe_quat(sl.x, sl.y, sl.z, sl.w);
            }
            _ => {}
        }
    }
    (t, r, s)
}

fn build_clip_track_index<'a>(clip: Option<&'a ClipDef>) -> (HashMap<&'a str, Vec<&'a ClipTrack>>, f64) {
    let Some(c) = clip else {
        return (HashMap::new(), 0.0);
    };
    let mut map: HashMap<&'a str, Vec<&'a ClipTrack>> = HashMap::with_capacity(c.tracks.len());
    for tr in &c.tracks {
        map.entry(tr.node_id.as_str()).or_default().push(tr);
    }
    (map, c.duration_s)
}

fn compute_node_world_mats(
    nodes: &[&NodeDef],
    clip_tracks: &HashMap<&str, Vec<&ClipTrack>>,
    duration_s: f64,
    time_s: f64,
) -> Vec<Mat4> {
    let mut by_id: HashMap<&str, usize> = HashMap::with_capacity(nodes.len());
    for (i, n) in nodes.iter().enumerate() {
        by_id.insert(n.id.as_str(), i);
    }
    let mut mats = vec![Mat4::IDENTITY; nodes.len()];
    let mut state = vec![0u8; nodes.len()]; // 0=unvisited, 1=visiting, 2=done

    fn local_mat(
        n: &NodeDef,
        clip_tracks: &HashMap<&str, Vec<&ClipTrack>>,
        duration_s: f64,
        time_s: f64,
    ) -> Mat4 {
        let base_t = safe_vec3(
            n.translation[0] as f32,
            n.translation[1] as f32,
            n.translation[2] as f32,
            Vec3::ZERO,
        );
        let base_r = safe_quat(
            n.rotation[0] as f32,
            n.rotation[1] as f32,
            n.rotation[2] as f32,
            n.rotation[3] as f32,
        );
        let base_s = safe_vec3(
            n.scale[0] as f32,
            n.scale[1] as f32,
            n.scale[2] as f32,
            Vec3::ONE,
        );
        let tracks = clip_tracks.get(n.id.as_str()).map(Vec::as_slice);
        let (t, r, s) = eval_clip_tracks_trs(tracks, base_t, base_r, base_s, duration_s, time_s);
        let piv = safe_vec3(
            n.pivot[0] as f32,
            n.pivot[1] as f32,
            n.pivot[2] as f32,
            Vec3::ZERO,
        );
        let t = safe_vec3(t.x, t.y, t.z, Vec3::ZERO);
        let s = safe_vec3(s.x, s.y, s.z, Vec3::ONE);
        Mat4::from_translation(t + piv)
            * Mat4::from_quat(r)
            * Mat4::from_scale(s)
            * Mat4::from_translation(-piv)
    }

    fn resolve(
        idx: usize,
        nodes: &[&NodeDef],
        by_id: &HashMap<&str, usize>,
        clip_tracks: &HashMap<&str, Vec<&ClipTrack>>,
        duration_s: f64,
        time_s: f64,
        mats: &mut [Mat4],
        state: &mut [u8],
    ) -> Mat4 {
        match state[idx] {
            2 => return mats[idx],
            1 => return Mat4::IDENTITY,
            _ => {}
        }
        state[idx] = 1;
        let n = nodes[idx];
        let lm = local_mat(n, clip_tracks, duration_s, time_s);
        let wm = match n.parent.as_deref().and_then(|pid| by_id.get(pid).copied()) {
            Some(pidx) => resolve(pidx, nodes, by_id, clip_tracks, duration_s, time_s, mats, state) * lm,
            None => lm,
        };
        mats[idx] = wm;
        state[idx] = 2;
        wm
    }

    for i in 0..nodes.len() {
        resolve(i, nodes, &by_id, clip_tracks, duration_s, time_s, &mut mats, &mut state);
    }
    mats
}

fn compute_skeleton_skin_mats<'a>(
    skeletons: &[(reze_types::SkelId, &'a SkeletonDef)],
    clip_tracks: &HashMap<&str, Vec<&ClipTrack>>,
    duration_s: f64,
    time_s: f64,
) -> HashMap<&'a str, Vec<Mat4>> {
    let mut out = HashMap::with_capacity(skeletons.len());
    let has_tracks = !clip_tracks.is_empty();
    let mut key_buf = String::new();
    for (_, sk) in skeletons {
        let jcount = sk.joints.len();
        let mut locals = Vec::with_capacity(jcount);
        for j in &sk.joints {
            let bt = safe_vec3(
                j.translation[0] as f32,
                j.translation[1] as f32,
                j.translation[2] as f32,
                Vec3::ZERO,
            );
            let br = safe_quat(
                j.rotation[0] as f32,
                j.rotation[1] as f32,
                j.rotation[2] as f32,
                j.rotation[3] as f32,
            );
            let bs = safe_vec3(
                j.scale[0] as f32,
                j.scale[1] as f32,
                j.scale[2] as f32,
                Vec3::ONE,
            );
            let (t, r, s) = if has_tracks {
                key_buf.clear();
                key_buf.push_str(&sk.id);
                key_buf.push_str("::");
                key_buf.push_str(&j.name);
                let tracks = clip_tracks.get(key_buf.as_str()).map(Vec::as_slice);
                eval_clip_tracks_trs(tracks, bt, br, bs, duration_s, time_s)
            } else {
                (bt, br, bs)
            };
            locals.push(Mat4::from_scale_rotation_translation(s, r, t));
        }

        let mut worlds = vec![Mat4::IDENTITY; jcount];
        let mut computed = vec![false; jcount];
        fn resolve_j(
            idx: usize,
            sk: &SkeletonDef,
            locals: &[Mat4],
            worlds: &mut [Mat4],
            computed: &mut [bool],
            depth: usize,
        ) -> Mat4 {
            if computed[idx] {
                return worlds[idx];
            }
            if depth > sk.joints.len() + 1 {
                return Mat4::IDENTITY;
            }
            let w = match sk.joints[idx].parent_index {
                Some(p) if p < sk.joints.len() => {
                    resolve_j(p, sk, locals, worlds, computed, depth + 1) * locals[idx]
                }
                _ => locals[idx],
            };
            worlds[idx] = w;
            computed[idx] = true;
            w
        }
        for i in 0..jcount {
            resolve_j(i, sk, &locals, &mut worlds, &mut computed, 0);
        }
        let skin_mats: Vec<Mat4> = worlds
            .into_iter()
            .zip(sk.joints.iter())
            .map(|(w, j)| w * Mat4::from_cols_array(&j.inverse_bind_matrix))
            .collect();
        out.insert(sk.id.as_str(), skin_mats);
    }
    out
}

fn fallback_vertex_normals(mdata: &MeshData) -> Vec<Vec3> {
    let vcount = mdata.positions.len();
    let mut acc = vec![Vec3::ZERO; vcount];
    for tri in &mdata.indices {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        if i0 >= vcount || i1 >= vcount || i2 >= vcount {
            continue;
        }
        let p0 = Vec3::from_array(mdata.positions[i0]);
        let p1 = Vec3::from_array(mdata.positions[i1]);
        let p2 = Vec3::from_array(mdata.positions[i2]);
        let fnrm = (p1 - p0).cross(p2 - p0);
        acc[i0] += fnrm;
        acc[i1] += fnrm;
        acc[i2] += fnrm;
    }
    acc.into_iter()
        .map(|n| n.normalize_or(Vec3::Y))
        .collect()
}

#[inline]
fn ortho_tangent_for_normal(n: Vec3) -> Vec3 {
    let ref_v = if n.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
    (ref_v - n * n.dot(ref_v)).normalize_or(Vec3::X)
}

struct WorldPose<'a> {
    nodes: Vec<Mat4>,
    skins: HashMap<&'a str, Vec<Mat4>>,
}

fn world_pose<'a>(view: &ExportSceneView<'a>, clip: Option<&ClipDef>, time_s: f64) -> WorldPose<'a> {
    let (tracks, duration) = build_clip_track_index(clip);
    WorldPose {
        nodes: compute_node_world_mats(&view.nodes, &tracks, duration, time_s),
        skins: compute_skeleton_skin_mats(&view.skeletons, &tracks, duration, time_s),
    }
}

fn build_world_triangles(
    view: &ExportSceneView<'_>,
    clip: Option<&ClipDef>,
    time_s: f64,
    tex_index: &HashMap<&str, usize>,
    frusta: &[FrustumPlanes],
) -> RezeResult<(Vec<RenderTri>, Vec<MatEntry>, Vec<[Vec4; 3]>)> {
    build_posed_triangles(view, world_pose(view, clip, time_s), tex_index, frusta)
}

fn build_posed_triangles(
    view: &ExportSceneView<'_>,
    pose: WorldPose<'_>,
    tex_index: &HashMap<&str, usize>,
    frusta: &[FrustumPlanes],
) -> RezeResult<(Vec<RenderTri>, Vec<MatEntry>, Vec<[Vec4; 3]>)> {
    let mut mats = Vec::with_capacity(view.materials.len() + 1);
    let default_mat_idx = 0usize;
    mats.push(MatEntry::default());
    let mut mat_map: HashMap<&str, usize> = HashMap::with_capacity(view.materials.len());
    for (_, m) in &view.materials {
        let idx = mats.len();
        mats.push(MatEntry {
            base_color: m.base_color,
            base_lin: Vec3::new(
                srgb_to_linear(m.base_color[0]),
                srgb_to_linear(m.base_color[1]),
                srgb_to_linear(m.base_color[2]),
            ),
            metallic: m.metallic,
            roughness: m.roughness,
            emissive: m.emissive,
            alpha_mode: m.alpha_mode,
            double_sided: m.double_sided,
            tex_idx: m
                .texture_id
                .as_deref()
                .and_then(|tid| tex_index.get(tid).copied()),
        });
        mat_map.insert(m.id.as_str(), idx);
    }

    // Validate mesh indices up front and precompute fallback normals once per unique mesh
    struct PreppedMesh<'a> {
        data: &'a MeshData,
        def_mat: Option<&'a str>,
        fallback_nrms: Option<Vec<Vec3>>,
        bounds: Option<([f32; 3], [f32; 3])>,
    }
    let prepped_meshes: Vec<(&str, PreppedMesh<'_>)> = view
        .meshes
        .par_iter()
        .map(|m| {
            let vcount = m.data.positions.len();
            for (ti, tri) in m.data.indices.iter().enumerate() {
                if tri[0] as usize >= vcount
                    || tri[1] as usize >= vcount
                    || tri[2] as usize >= vcount
                {
                    return Err(RezeError::geom(format!(
                        "mesh '{}' triangle {ti} vertex index {:?} out of bounds ({vcount})",
                        m.id, tri
                    )));
                }
            }
            let has_degen_nrm = m.data.normals.len() != vcount
                || m.data
                    .normals
                    .iter()
                    .any(|nr| Vec3::from_array(*nr).length_squared() < 1e-8);
            let fallback_nrms = if has_degen_nrm {
                Some(fallback_vertex_normals(m.data))
            } else {
                None
            };
            Ok((
                m.id,
                PreppedMesh {
                    data: m.data,
                    def_mat: m.material_id,
                    fallback_nrms,
                    bounds: (!frusta.is_empty()).then(|| m.data.bounds()),
                },
            ))
        })
        .collect::<RezeResult<Vec<_>>>()?;
    let mesh_map: HashMap<&str, PreppedMesh<'_>> = prepped_meshes.into_iter().collect();

    let WorldPose { nodes: world_mats, skins: skin_mats } = pose;

    // Precompute exact triangle counts per node so we can allocate `tris` once and fill in parallel
    let mut node_tri_counts = Vec::with_capacity(view.nodes.len());
    let mut total_tris = 0usize;
    let mut total_explicit_tan_tris = 0usize;
    for (node_idx, n) in view.nodes.iter().enumerate() {
        let (tc, etc) = n
            .mesh_id
            .as_deref()
            .and_then(|mid| mesh_map.get(mid))
            .map(|pm| {
                // Skinning can move vertices beyond the rigid mesh bounds.
                if n.skin_id.is_none() {
                    if let Some(bounds) = pm.bounds {
                        if !instance_visible(bounds, world_mats[node_idx], frusta) {
                            return (0, 0);
                        }
                    }
                }
                let c = pm.data.indices.len();
                let ec = if pm.data.tangents.is_empty() { 0 } else { c };
                (c, ec)
            })
            .unwrap_or((0, 0));
        node_tri_counts.push((tc, etc));
        total_tris += tc;
        total_explicit_tan_tris += etc;
    }

    let mut tris = vec![RenderTri::ZERO; total_tris];
    let mut explicit_tans = vec![[Vec4::ZERO; 3]; total_explicit_tan_tris];

    let mut tri_slices: Vec<(usize, &NodeDef, &mut [RenderTri], &mut [[Vec4; 3]], usize)> =
        Vec::with_capacity(view.nodes.len());
    let mut rem_tris = tris.as_mut_slice();
    let mut rem_tans = explicit_tans.as_mut_slice();
    let mut tan_offset = 0usize;
    for (node_idx, (n, &(tc, etc))) in view.nodes.iter().zip(node_tri_counts.iter()).enumerate() {
        let (t_slice, r_t) = rem_tris.split_at_mut(tc);
        rem_tris = r_t;
        let (e_slice, r_e) = rem_tans.split_at_mut(etc);
        rem_tans = r_e;
        tri_slices.push((node_idx, *n, t_slice, e_slice, tan_offset));
        tan_offset += etc;
    }

    tri_slices.into_par_iter().for_each(
        |(node_idx, n, out_tris, out_tans, base_tan_off)| {
            if out_tris.is_empty() {
                return;
            }
            let Some(ref mesh_id) = n.mesh_id else {
                return;
            };
            let Some(pmesh) = mesh_map.get(mesh_id.as_str()) else {
                return;
            };
            let mdata = pmesh.data;
            let mat_idx = n
                .material_override
                .as_deref()
                .or(pmesh.def_mat)
                .and_then(|mid| mat_map.get(mid).copied())
                .unwrap_or(default_mat_idx) as u32;

            let wm = world_mats[node_idx];
            let nrm_mat = safe_mat4_inverse(wm).transpose();
            let vcount = mdata.positions.len();
            let joint_mats = n
                .skin_id
                .as_deref()
                .and_then(|sid| skin_mats.get(sid))
                .filter(|_| mdata.joints.len() == vcount && mdata.weights.len() == vcount);

            let has_explicit_tangents = !mdata.tangents.is_empty();
            let has_uvs = mdata.uvs.len() == vcount;
            let mut wpos = Vec::with_capacity(vcount);
            let mut wnrm = Vec::with_capacity(vcount);
            let mut wtan = if has_explicit_tangents {
                Vec::with_capacity(vcount)
            } else {
                Vec::new()
            };

            for vi in 0..vcount {
                let p0 = Vec3::from_array(mdata.positions[vi]);
                let n0 = match &pmesh.fallback_nrms {
                    Some(fb) => {
                        let vn = mdata
                            .normals
                            .get(vi)
                            .copied()
                            .map(Vec3::from_array)
                            .unwrap_or(Vec3::ZERO);
                        if vn.length_squared() < 1e-8 {
                            fb[vi]
                        } else {
                            vn.normalize()
                        }
                    }
                    None => Vec3::from_array(mdata.normals[vi]).normalize_or(Vec3::Y),
                };

                if let Some(jm) = joint_mats {
                    let j = mdata.joints[vi];
                    let w = mdata.weights[vi];
                    let mut m_skin = Mat4::ZERO;
                    for k in 0..4 {
                        let wk = w[k];
                        if wk > 0.0 && wk.is_finite() {
                            if let Some(&mk) = jm.get(j[k] as usize) {
                                m_skin += mk * wk;
                            }
                        }
                    }
                    let p = m_skin.transform_point3(p0);
                    let n_mat = safe_mat4_inverse(m_skin).transpose();
                    let n_dir = n_mat.transform_vector3(n0).normalize_or(Vec3::Y);
                    wpos.push(p);
                    wnrm.push(n_dir);
                    if has_explicit_tangents {
                        let t0 = if vi < mdata.tangents.len()
                            && Vec3::new(
                                mdata.tangents[vi][0],
                                mdata.tangents[vi][1],
                                mdata.tangents[vi][2],
                            )
                            .length_squared()
                                >= 1e-6
                        {
                            mdata.tangents[vi]
                        } else {
                            let ot = ortho_tangent_for_normal(n0);
                            [ot.x, ot.y, ot.z, 1.0]
                        };
                        let t_dir = m_skin
                            .transform_vector3(Vec3::new(t0[0], t0[1], t0[2]))
                            .normalize_or(ortho_tangent_for_normal(n_dir));
                        wtan.push(Vec4::new(t_dir.x, t_dir.y, t_dir.z, t0[3]));
                    }
                } else {
                    let p = wm.transform_point3(p0);
                    let n_dir = nrm_mat.transform_vector3(n0).normalize_or(Vec3::Y);
                    wpos.push(p);
                    wnrm.push(n_dir);
                    if has_explicit_tangents {
                        let t0 = if vi < mdata.tangents.len()
                            && Vec3::new(
                                mdata.tangents[vi][0],
                                mdata.tangents[vi][1],
                                mdata.tangents[vi][2],
                            )
                            .length_squared()
                                >= 1e-6
                        {
                            mdata.tangents[vi]
                        } else {
                            let ot = ortho_tangent_for_normal(n0);
                            [ot.x, ot.y, ot.z, 1.0]
                        };
                        let t_dir = wm
                            .transform_vector3(Vec3::new(t0[0], t0[1], t0[2]))
                            .normalize_or(ortho_tangent_for_normal(n_dir));
                        wtan.push(Vec4::new(t_dir.x, t_dir.y, t_dir.z, t0[3]));
                    }
                }
            }

            let nid_u32 = node_idx as u32;
            for (ti, tri) in mdata.indices.iter().enumerate() {
                let i0 = tri[0] as usize;
                let i1 = tri[1] as usize;
                let i2 = tri[2] as usize;
                let uv_tri = if has_uvs {
                    [
                        Vec2::from_array(mdata.uvs[i0]),
                        Vec2::from_array(mdata.uvs[i1]),
                        Vec2::from_array(mdata.uvs[i2]),
                    ]
                } else {
                    [
                        Vec2::from_array(mdata.uvs.get(i0).copied().unwrap_or([0.0, 0.0])),
                        Vec2::from_array(mdata.uvs.get(i1).copied().unwrap_or([0.0, 0.0])),
                        Vec2::from_array(mdata.uvs.get(i2).copied().unwrap_or([0.0, 0.0])),
                    ]
                };
                let tan_idx = if has_explicit_tangents {
                    out_tans[ti] = [wtan[i0], wtan[i1], wtan[i2]];
                    (base_tan_off + ti) as u32
                } else {
                    u32::MAX
                };

                out_tris[ti] = RenderTri {
                    pos: [wpos[i0], wpos[i1], wpos[i2]],
                    nrm: [wnrm[i0], wnrm[i1], wnrm[i2]],
                    uv: uv_tri,
                    tan_idx,
                    mat_idx,
                    node_idx: nid_u32,
                    clash: false,
                };
            }
        },
    );

    Ok((tris, mats, explicit_tans))
}

#[derive(Clone)]
struct BvhNode {
    min: Vec3,
    max: Vec3,
    left: usize,
    right: usize,
    tri_start: usize,
    tri_count: usize,
}

struct TriBvh {
    nodes: Vec<BvhNode>,
    indices: Vec<usize>,
}

impl TriBvh {
    fn build(tris: &[RenderTri], tri_slice: &[usize]) -> Self {
        let mut indices = tri_slice.to_vec();
        let mut nodes = Vec::new();
        if !indices.is_empty() {
            let mut tri_mins = Vec::with_capacity(indices.len());
            let mut tri_maxs = Vec::with_capacity(indices.len());
            let mut tri_centroids = Vec::with_capacity(indices.len());
            for (local_i, &ti) in indices.iter().enumerate() {
                let t = &tris[ti];
                tri_mins.push(t.pos[0].min(t.pos[1]).min(t.pos[2]));
                tri_maxs.push(t.pos[0].max(t.pos[1]).max(t.pos[2]));
                tri_centroids.push((t.pos[0] + t.pos[1] + t.pos[2]) * (1.0 / 3.0));
                let _ = local_i;
            }
            let mut local_perm: Vec<usize> = (0..indices.len()).collect();
            Self::build_node(
                &mut nodes,
                &mut local_perm,
                0,
                indices.len(),
                &tri_mins,
                &tri_maxs,
                &tri_centroids,
            );
            let orig_indices = indices;
            indices = local_perm.into_iter().map(|li| orig_indices[li]).collect();
        }
        Self { nodes, indices }
    }

    fn build_node(
        nodes: &mut Vec<BvhNode>,
        local_perm: &mut [usize],
        start: usize,
        end: usize,
        tri_mins: &[Vec3],
        tri_maxs: &[Vec3],
        tri_centroids: &[Vec3],
    ) -> usize {
        let mut bmin = Vec3::splat(f32::INFINITY);
        let mut bmax = Vec3::splat(f32::NEG_INFINITY);
        let mut cmin = Vec3::splat(f32::INFINITY);
        let mut cmax = Vec3::splat(f32::NEG_INFINITY);
        for &li in &local_perm[start..end] {
            bmin = bmin.min(tri_mins[li]);
            bmax = bmax.max(tri_maxs[li]);
            let c = tri_centroids[li];
            cmin = cmin.min(c);
            cmax = cmax.max(c);
        }
        let count = end - start;
        let idx = nodes.len();
        nodes.push(BvhNode {
            min: bmin,
            max: bmax,
            left: 0,
            right: 0,
            tri_start: start,
            tri_count: count,
        });
        if count <= 8 {
            return idx;
        }
        let ext = cmax - cmin;
        let axis = if ext.x >= ext.y && ext.x >= ext.z {
            0
        } else if ext.y >= ext.z {
            1
        } else {
            2
        };
        if ext[axis] <= 1e-7 {
            return idx;
        }
        let mid = start + count / 2;
        local_perm[start..end].select_nth_unstable_by(count / 2, |&a, &b| {
            tri_centroids[a][axis].total_cmp(&tri_centroids[b][axis])
        });
        let left = Self::build_node(
            nodes,
            local_perm,
            start,
            mid,
            tri_mins,
            tri_maxs,
            tri_centroids,
        );
        let right = Self::build_node(
            nodes,
            local_perm,
            mid,
            end,
            tri_mins,
            tri_maxs,
            tri_centroids,
        );
        nodes[idx].left = left;
        nodes[idx].right = right;
        nodes[idx].tri_count = 0;
        idx
    }
}

#[inline]
fn aabb_overlap(a_min: Vec3, a_max: Vec3, b_min: Vec3, b_max: Vec3) -> bool {
    const EPS: f32 = 1e-5;
    a_max.x > b_min.x + EPS
        && a_min.x < b_max.x - EPS
        && a_max.y > b_min.y + EPS
        && a_min.y < b_max.y - EPS
        && a_max.z > b_min.z + EPS
        && a_min.z < b_max.z - EPS
}

#[inline]
fn sat_axis_separates(axis: Vec3, a: [Vec3; 3], b: [Vec3; 3]) -> bool {
    let len_sq = axis.length_squared();
    if len_sq < 1e-16 {
        return false;
    }
    let pa0 = a[0].dot(axis);
    let pa1 = a[1].dot(axis);
    let pa2 = a[2].dot(axis);
    let min_a = pa0.min(pa1).min(pa2);
    let max_a = pa0.max(pa1).max(pa2);

    let pb0 = b[0].dot(axis);
    let pb1 = b[1].dot(axis);
    let pb2 = b[2].dot(axis);
    let min_b = pb0.min(pb1).min(pb2);
    let max_b = pb0.max(pb1).max(pb2);

    let eps = 1e-5 * len_sq.sqrt();
    max_a <= min_b + eps || max_b <= min_a + eps
}

fn tri_tri_intersect_sat(a: [Vec3; 3], b: [Vec3; 3]) -> bool {
    let ea = [a[1] - a[0], a[2] - a[1], a[0] - a[2]];
    let eb = [b[1] - b[0], b[2] - b[1], b[0] - b[2]];
    let na = ea[0].cross(a[2] - a[0]);
    let nb = eb[0].cross(b[2] - b[0]);
    if sat_axis_separates(na, a, b) || sat_axis_separates(nb, a, b) {
        return false;
    }
    for u in ea {
        for v in eb {
            if sat_axis_separates(u.cross(v), a, b) {
                return false;
            }
        }
    }
    if na.cross(nb).length_squared() <= 1e-12 * na.length_squared() * nb.length_squared() {
        for u in ea {
            if sat_axis_separates(na.cross(u), a, b) {
                return false;
            }
        }
        for v in eb {
            if sat_axis_separates(nb.cross(v), a, b) {
                return false;
            }
        }
    }
    true
}

fn find_clashing_triangles(tris: &[RenderTri]) -> Vec<usize> {
    if tris.is_empty() {
        return Vec::new();
    }
    let max_nid = tris.iter().map(|t| t.node_idx as usize).max().unwrap_or(0);
    let mut node_aabb = vec![(Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY), 0usize); max_nid + 1];
    for t in tris {
        let e = &mut node_aabb[t.node_idx as usize];
        e.0 = e.0.min(t.pos[0]).min(t.pos[1]).min(t.pos[2]);
        e.1 = e.1.max(t.pos[0]).max(t.pos[1]).max(t.pos[2]);
        e.2 += 1;
    }

    let mut active_nodes: Vec<(usize, Vec3, Vec3)> = node_aabb
        .iter()
        .enumerate()
        .filter(|(_, (_, _, cnt))| *cnt > 0)
        .map(|(nid, (mn, mx, _))| (nid, *mn, *mx))
        .collect();
    // Sweep-and-prune on min.x to find overlapping node AABB pairs
    active_nodes.sort_unstable_by(|a, b| a.1.x.total_cmp(&b.1.x));

    let mut raw_pairs: Vec<(usize, usize)> = Vec::new();
    let mut needs_bvh = vec![false; max_nid + 1];
    for i in 0..active_nodes.len() {
        let (ni, a_min, a_max) = active_nodes[i];
        for j in (i + 1)..active_nodes.len() {
            let (nj, b_min, b_max) = active_nodes[j];
            if b_min.x >= a_max.x - 1e-5 {
                break;
            }
            if aabb_overlap(a_min, a_max, b_min, b_max) {
                needs_bvh[ni] = true;
                needs_bvh[nj] = true;
                raw_pairs.push((ni, nj));
            }
        }
    }
    if raw_pairs.is_empty() {
        return Vec::new();
    }

    let mut bvh_slot = vec![usize::MAX; max_nid + 1];
    let mut needed_nids = Vec::new();
    for (nid, &needed) in needs_bvh.iter().enumerate() {
        if needed {
            bvh_slot[nid] = needed_nids.len();
            needed_nids.push(nid);
        }
    }
    let mut by_slot: Vec<Vec<usize>> = needed_nids
        .iter()
        .map(|&nid| Vec::with_capacity(node_aabb[nid].2))
        .collect();
    for (ti, t) in tris.iter().enumerate() {
        let slot = bvh_slot[t.node_idx as usize];
        if slot != usize::MAX {
            by_slot[slot].push(ti);
        }
    }

    let bvhs: Vec<TriBvh> = by_slot
        .par_iter()
        .map(|indices| TriBvh::build(tris, indices))
        .collect();

    let colliding_flags: Vec<usize> = raw_pairs
        .par_iter()
        .map_init(
            || Vec::with_capacity(64),
            |stack, &(ni, nj)| {
                let ba = &bvhs[bvh_slot[ni]];
                let bb = &bvhs[bvh_slot[nj]];
                let mut hits = Vec::new();
                stack.clear();
                stack.push((0usize, 0usize));
                while let Some((na_idx, nb_idx)) = stack.pop() {
                    let na = &ba.nodes[na_idx];
                    let nb = &bb.nodes[nb_idx];
                    if !aabb_overlap(na.min, na.max, nb.min, nb.max) {
                        continue;
                    }
                    if na.tri_count > 0 && nb.tri_count > 0 {
                        for &ta_i in &ba.indices[na.tri_start..na.tri_start + na.tri_count] {
                            let ta = &tris[ta_i];
                            let ta_min = ta.pos[0].min(ta.pos[1]).min(ta.pos[2]);
                            let ta_max = ta.pos[0].max(ta.pos[1]).max(ta.pos[2]);
                            for &tb_i in &bb.indices[nb.tri_start..nb.tri_start + nb.tri_count] {
                                let tb = &tris[tb_i];
                                let tb_min = tb.pos[0].min(tb.pos[1]).min(tb.pos[2]);
                                let tb_max = tb.pos[0].max(tb.pos[1]).max(tb.pos[2]);
                                if aabb_overlap(ta_min, ta_max, tb_min, tb_max)
                                    && tri_tri_intersect_sat(ta.pos, tb.pos)
                                {
                                    hits.push(ta_i);
                                    hits.push(tb_i);
                                }
                            }
                        }
                    } else if na.tri_count == 0
                        && (nb.tri_count > 0
                            || (na.max - na.min).length_squared()
                                >= (nb.max - nb.min).length_squared())
                    {
                        stack.push((na.left, nb_idx));
                        stack.push((na.right, nb_idx));
                    } else {
                        stack.push((na_idx, nb.left));
                        stack.push((na_idx, nb.right));
                    }
                }
                hits
            },
        )
        .flatten()
        .collect();

    colliding_flags
}

#[derive(Clone, Copy)]
enum ShadingPass {
    Pbr,
    Normal,
    Wireframe,
    Depth,
    Clash,
}

struct Camera {
    eye: Vec3,
    vp: Mat4,
    radius: f32,
}

fn build_camera(center: Vec3, radius: f32, dir: Vec3, dist_scale: f32, aspect: f32) -> Camera {
    let center = if center.is_finite() { center } else { Vec3::ZERO };
    let r = if radius.is_finite() { radius.max(0.05) } else { 1.0 };
    let fov_y = 38.0_f32.to_radians();
    let dist = (r / (0.5 * fov_y).sin()) * dist_scale;
    let d = dir.normalize_or(Vec3::new(0.6, 0.4, 0.8));
    let eye = center + d * dist;
    let up = if d.y.abs() > 0.98 { Vec3::Z } else { Vec3::Y };
    let view = Mat4::look_at_rh(eye, center, up);
    let near = (dist - r * 2.5).max(0.005);
    let far = dist + r * 3.5;
    let proj = Mat4::perspective_rh(fov_y, aspect.max(0.1), near, far);
    Camera {
        eye,
        vp: proj * view,
        radius: r,
    }
}

const TRI_CHUNK_SIZE: usize = 64;
const BIN_CHUNK_SIZE: usize = 4096;

#[derive(Clone, Copy)]
struct TriChunkBound {
    min: Vec3,
    max: Vec3,
    start: usize,
    end: usize,
}

fn build_tri_chunk_bounds(tris: &[RenderTri]) -> Vec<TriChunkBound> {
    if tris.is_empty() {
        return Vec::new();
    }
    tris.par_chunks(TRI_CHUNK_SIZE)
        .enumerate()
        .map(|(ci, chunk)| {
            let mut mn = Vec3::splat(f32::INFINITY);
            let mut mx = Vec3::splat(f32::NEG_INFINITY);
            for t in chunk {
                mn = mn.min(t.pos[0]).min(t.pos[1]).min(t.pos[2]);
                mx = mx.max(t.pos[0]).max(t.pos[1]).max(t.pos[2]);
            }
            let start = ci * TRI_CHUNK_SIZE;
            TriChunkBound {
                min: mn,
                max: mx,
                start,
                end: start + chunk.len(),
            }
        })
        .collect()
}

// Bound the posed instance in world space, including rotations, reflections
// and nonuniform parent scales.
fn instance_bounds(
    (lo, hi): ([f32; 3], [f32; 3]),
    world: Mat4,
) -> Option<(Vec3, Vec3)> {
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for x in [lo[0], hi[0]] {
        for y in [lo[1], hi[1]] {
            for z in [lo[2], hi[2]] {
                let p = world.transform_point3(Vec3::new(x, y, z));
                if !p.is_finite() {
                    return None;
                }
                min = min.min(p);
                max = max.max(p);
            }
        }
    }
    Some((min, max))
}

fn instance_visible(
    bounds: ([f32; 3], [f32; 3]),
    world: Mat4,
    frusta: &[FrustumPlanes],
) -> bool {
    // Keep uncertain cases for normal projection.
    let Some((min, max)) = instance_bounds(bounds, world) else { return true };
    frusta.iter().any(|f| f.aabb_visible(min, max))
}

#[derive(Clone, Copy)]
struct FrustumPlanes([Vec4; 6]);

impl FrustumPlanes {
    #[inline]
    fn from_vp(vp: &Mat4) -> Self {
        let r0 = vp.row(0);
        let r1 = vp.row(1);
        let r2 = vp.row(2);
        let r3 = vp.row(3);
        let raw = [
            r3 + r0, // Left:   x + w >= 0
            r3 - r0, // Right:  w - x >= 0
            r3 + r1, // Bottom: y + w >= 0
            r3 - r1, // Top:    w - y >= 0
            r3 + r2, // Near:   z + w >= 0 (conservative for [0,1] and [-1,1])
            r3 - r2, // Far:    w - z >= 0
        ];
        let mut planes = [Vec4::ZERO; 6];
        for (i, p) in raw.into_iter().enumerate() {
            let nlen = Vec3::new(p.x, p.y, p.z).length();
            planes[i] = if nlen > 1e-12 && nlen.is_finite() {
                p / nlen
            } else {
                Vec4::ZERO
            };
        }
        Self(planes)
    }

    #[inline]
    fn aabb_visible(&self, bmin: Vec3, bmax: Vec3) -> bool {
        const EPS: f32 = 1e-4;
        for p in self.0 {
            if p == Vec4::ZERO {
                continue;
            }
            let px = if p.x >= 0.0 { bmax.x } else { bmin.x };
            let py = if p.y >= 0.0 { bmax.y } else { bmin.y };
            let pz = if p.z >= 0.0 { bmax.z } else { bmin.z };
            if p.x * px + p.y * py + p.z * pz + p.w < -EPS {
                return false;
            }
        }
        true
    }
}

struct ProjectedTri {
    sx: [f32; 3],
    sy: [f32; 3],
    sz: [f32; 3],
    inv_w: [f32; 3],
    inv_area: f32,
    db0_dx: f32,
    db0_dy: f32,
    db1_dx: f32,
    db1_dy: f32,
    db2_dx: f32,
    db2_dy: f32,
    dz_dx: f32,
    e01: f32,
    e12: f32,
    e20: f32,
    mn_x: u32,
    mx_x: u32,
    mn_y: u32,
    mx_y: u32,
    tx0: u32,
    tx1: u32,
    ty0: u32,
    ty1: u32,
    tri_idx: u32,
    is_blend: bool,
}

const TILE_SIZE: u32 = 32;

// 2x rotated-grid supersampling (RGSS) subpixel offsets
const RGSS_OFFSETS: [(f32, f32); 2] = [(-0.25, 0.25), (0.25, -0.25)];

#[inline]
fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn linear_to_srgb(c: f32) -> f32 {
    let x = c.clamp(0.0, 1.0);
    if x <= 0.0031308 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

// Quantize the display curve with the renderer's actual f32 cutoffs. The
// steepest segment advances by less than one byte per 1/4096 linear step.
// A coarse lookup and one comparison therefore give the exact rounded byte.
struct DisplayCurve {
    low: [u8; 4096],
    next: [f32; 256],
}

impl DisplayCurve {
    fn get() -> &'static Self {
        static CURVE: OnceLock<DisplayCurve> = OnceLock::new();
        CURVE.get_or_init(|| {
            let code = |x| (linear_to_srgb(x) * 255.0).round() as u8;
            let mut next = [f32::INFINITY; 256];
            let low = std::array::from_fn(|i| {
                let start = i as f32 / 4096.0;
                let end = (i + 1) as f32 / 4096.0;
                let base = code(start);
                if base != code(end) {
                    let (mut a, mut b) = (start.to_bits(), end.to_bits());
                    while b - a > 1 {
                        let mid = a + (b - a) / 2;
                        if code(f32::from_bits(mid)) == base {
                            a = mid;
                        } else {
                            b = mid;
                        }
                    }
                    next[base as usize] = f32::from_bits(b);
                }
                base
            });
            Self { low, next }
        })
    }

    #[inline]
    fn byte(&self, x: f32) -> u8 {
        let x = x.clamp(0.0, 1.0);
        let base = self.low[((x * 4096.0) as usize).min(4095)];
        base + u8::from(x >= self.next[base as usize])
    }
}

#[inline]
fn studio_backdrop_rgb(y: u32, vp_h: u32) -> [u8; 4] {
    let t = y as f32 / vp_h.max(1) as f32;
    // Neutral light studio backdrop strictly in rgb(212..236)
    let base = 235.0 - 21.0 * t;
    let r = base.round().clamp(212.0, 236.0) as u8;
    let g = (base + 0.5).round().clamp(212.0, 236.0) as u8;
    let b = (base + 1.5).round().clamp(212.0, 236.0) as u8;
    [r, g, b, 255]
}

#[inline]
fn viewport_backdrop_rgb(y: u32, vp_h: u32, pass: ShadingPass) -> [u8; 4] {
    match pass {
        ShadingPass::Clash | ShadingPass::Depth => {
            let t = y as f32 / vp_h.max(1) as f32;
            let v = (58.0 - 14.0 * t).round() as u8;
            [v, v + 3, v + 8, 255]
        }
        _ => studio_backdrop_rgb(y, vp_h),
    }
}

fn studio_lights() -> &'static [(Vec3, Vec3); 3] {
    static LIGHTS: OnceLock<[(Vec3, Vec3); 3]> = OnceLock::new();
    LIGHTS.get_or_init(|| {
        [
            // Warm key
            (Vec3::new(0.58, 0.72, 0.42).normalize(), Vec3::new(2.55, 2.42, 2.18)),
            // Cool rim / back
            (Vec3::new(-0.68, 0.42, -0.60).normalize(), Vec3::new(1.10, 1.24, 1.50)),
            // Soft fill
            (Vec3::new(-0.52, 0.20, 0.76).normalize(), Vec3::new(0.72, 0.78, 0.86)),
        ]
    })
}

fn clay_key_dir() -> Vec3 {
    static DIR: OnceLock<Vec3> = OnceLock::new();
    *DIR.get_or_init(|| Vec3::new(0.55, 0.72, 0.42).normalize())
}

#[inline]
fn shade_pbr(
    p_world: Vec3,
    n_world: Vec3,
    uv: Vec2,
    tan: Vec4,
    eye: Vec3,
    mat: &MatEntry,
    textures: &[Arc<DecodedTex>],
    lut: &[f32; 256],
    ao_ssao: f32,
) -> [u8; 4] {
    let mut base_lin = mat.base_lin;
    let mut alpha = mat.base_color[3];
    let mut metallic = mat.metallic.clamp(0.0, 1.0);
    let mut roughness = mat.roughness.clamp(0.04, 1.0);
    let mut ao = 1.0f32;
    let mut n = n_world.normalize_or(Vec3::Y);

    if let Some(tidx) = mat.tex_idx {
        if let Some(tex) = textures.get(tidx) {
            let (alb_lin, alb_a, nrm_px, orm) = tex.sample_all_bilinear(uv.x, uv.y, lut);
            base_lin *= alb_lin;
            alpha *= alb_a;
            ao = orm[0];
            roughness = (roughness * orm[1]).clamp(0.04, 1.0);
            metallic = (metallic * orm[2]).clamp(0.0, 1.0);

            let ts_n = Vec3::new(
                nrm_px[0] * 2.0 - 1.0,
                nrm_px[1] * 2.0 - 1.0,
                nrm_px[2] * 2.0 - 1.0,
            )
            .normalize_or(Vec3::Z);
            let t_vec = Vec3::new(tan.x, tan.y, tan.z);
            let t_ortho = (t_vec - n * n.dot(t_vec))
                .normalize_or(ortho_tangent_for_normal(n));
            let b_vec = n.cross(t_ortho).normalize_or(Vec3::Z) * tan.w;
            n = (t_ortho * ts_n.x + b_vec * ts_n.y + n * ts_n.z).normalize_or(n);
        }
    }

    let v = (eye - p_world).normalize_or(Vec3::Z);
    if mat.double_sided && n.dot(v) < 0.0 {
        n = -n;
    }
    let n_dot_v = n.dot(v).max(1e-4);
    // Use aligned lanes for independent color operations. Keep geometry
    // and all dot products in their existing three-component precision.
    use glam::Vec3A;
    let base_lin = Vec3A::from(base_lin);
    let f0 = Vec3A::splat(0.04).lerp(base_lin, metallic);
    let diffuse_albedo = base_lin * (1.0 - metallic);
    let a = roughness * roughness;
    let a2 = a * a;
    let k_smith = ((roughness + 1.0) * (roughness + 1.0)) / 8.0;

    let g1_v = n_dot_v / (n_dot_v * (1.0 - k_smith) + k_smith);
    let lights = studio_lights();
    let mut color = Vec3A::ZERO;
    for &(l_dir, l_rad) in lights {
        let n_dot_l = n.dot(l_dir).max(0.0);
        if n_dot_l <= 0.0 {
            continue;
        }
        let h = (v + l_dir).normalize_or(n);
        let n_dot_h = n.dot(h).max(0.0);
        let h_dot_v = h.dot(v).max(0.0);

        let denom = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
        let ndf = a2 / (std::f32::consts::PI * denom * denom + 1e-6);
        let g1_l = n_dot_l / (n_dot_l * (1.0 - k_smith) + k_smith);
        let g = g1_v * g1_l;
        let fresnel = f0 + (Vec3A::ONE - f0) * (1.0 - h_dot_v).powi(5);
        let spec = (ndf * g * fresnel) / (4.0 * n_dot_v * n_dot_l + 1e-4);
        // The albedo already carries (1 - metallic); it must not be applied a second time.
        let kd = Vec3A::ONE - fresnel;
        let diff = kd * diffuse_albedo / std::f32::consts::PI;
        color += (diff + spec) * Vec3A::from(l_rad) * n_dot_l;
    }

    // Studio hemisphere sky-to-ground gradient + soft specular cyclorama reflection
    let sky = Vec3A::new(0.46, 0.50, 0.56);
    let ground = Vec3A::new(0.22, 0.22, 0.24);
    let hemi = ground.lerp(sky, n.y * 0.5 + 0.5);
    let refl = Vec3::new(-v.x, -v.y, -v.z) + n * (2.0 * n.dot(v));
    let env_spec = ground.lerp(sky * 1.45, refl.y * 0.5 + 0.5);
    let fresnel_env = f0 + (Vec3A::splat(1.0 - roughness * 0.65) - f0) * (1.0 - n_dot_v).powi(5);
    color += (diffuse_albedo * hemi + fresnel_env * env_spec * 0.52) * (ao * ao_ssao);
    color += Vec3A::from_array(mat.emissive);

    // ACES-like filmic tone mapping
    let mapped = (color * (2.51 * color + Vec3A::splat(0.03)))
        / (color * (2.43 * color + Vec3A::splat(0.59)) + Vec3A::splat(0.14));

    let curve = DisplayCurve::get();
    [
        curve.byte(mapped.x),
        curve.byte(mapped.y),
        curve.byte(mapped.z),
        (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

#[derive(Clone, Copy)]
struct VisSample {
    z: f32,
    p_idx: u32,
    b0: f32,
    b1: f32,
}

impl Default for VisSample {
    #[inline]
    fn default() -> Self {
        Self {
            z: f32::INFINITY,
            p_idx: u32::MAX,
            b0: 0.0,
            b1: 0.0,
        }
    }
}

#[inline]
fn tri_tangent_at(
    tri: &RenderTri,
    explicit_tans: &[[Vec4; 3]],
    u0: f32,
    u1: f32,
    u2: f32,
) -> Vec4 {
    if tri.tan_idx != u32::MAX {
        let t = &explicit_tans[tri.tan_idx as usize];
        return t[0] * u0 + t[1] * u1 + t[2] * u2;
    }
    let e1 = tri.pos[1] - tri.pos[0];
    let e2 = tri.pos[2] - tri.pos[0];
    let duv1 = tri.uv[1] - tri.uv[0];
    let duv2 = tri.uv[2] - tri.uv[0];
    let det = duv1.x * duv2.y - duv2.x * duv1.y;
    let tans = if det.abs() > 1e-8 {
        let r = 1.0 / det;
        let t_dir = ((e1 * duv2.y - e2 * duv1.y) * r).normalize_or(Vec3::X);
        let b_dir = ((e2 * duv1.x - e1 * duv2.x) * r).normalize_or(Vec3::Z);
        [0, 1, 2].map(|k| {
            let nk = tri.nrm[k];
            let t_o = (t_dir - nk * nk.dot(t_dir)).normalize_or(ortho_tangent_for_normal(nk));
            let sign = if nk.cross(t_o).dot(b_dir) < 0.0 {
                -1.0
            } else {
                1.0
            };
            Vec4::new(t_o.x, t_o.y, t_o.z, sign)
        })
    } else {
        [0, 1, 2].map(|k| {
            let ot = ortho_tangent_for_normal(tri.nrm[k]);
            Vec4::new(ot.x, ot.y, ot.z, 1.0)
        })
    };
    tans[0] * u0 + tans[1] * u1 + tans[2] * u2
}

/// A rejected MASK sample must never enter the visibility/depth buffer:
/// otherwise it hides objects behind it and generates false contact occlusion.
#[inline]
fn mask_sample_visible(
    pt: &ProjectedTri,
    tri: &RenderTri,
    mat: &MatEntry,
    textures: &[Arc<DecodedTex>],
    b0: f32,
    b1: f32,
) -> bool {
    let AlphaMode::Mask { cutoff } = mat.alpha_mode else {
        return true;
    };
    let mut alpha = mat.base_color[3];
    if let Some(tex) = mat.tex_idx.and_then(|idx| textures.get(idx)) {
        let pw0 = b0 * pt.inv_w[0];
        let pw1 = b1 * pt.inv_w[1];
        let pw2 = (1.0 - b0 - b1) * pt.inv_w[2];
        let sum = pw0 + pw1 + pw2;
        if !sum.is_finite() || sum <= 1e-12 {
            return false;
        }
        // Match the perspective-correct interpolation used for PBR color.
        let inv = 1.0 / sum;
        let uv = tri.uv[0] * (pw0 * inv) + tri.uv[1] * (pw1 * inv)
            + tri.uv[2] * (pw2 * inv);
        alpha *= tex.sample_alpha_bilinear(uv.x, uv.y);
    }
    // glTF MASK keeps samples equal to the threshold.
    alpha >= cutoff
}

#[inline]
fn shade_opaque_sample(
    pt: &ProjectedTri,
    tri: &RenderTri,
    explicit_tans: &[[Vec4; 3]],
    mat: &MatEntry,
    b0: f32,
    b1: f32,
    z: f32,
    px: f32,
    py: f32,
    cam: &Camera,
    textures: &[Arc<DecodedTex>],
    lut: &[f32; 256],
    pass: ShadingPass,
    ao_ssao: f32,
) -> [u8; 4] {
    let b2 = 1.0 - b0 - b1;
    let pw0 = b0 * pt.inv_w[0];
    let pw1 = b1 * pt.inv_w[1];
    let pw2 = b2 * pt.inv_w[2];
    let w_sum = pw0 + pw1 + pw2;
    if w_sum <= 1e-12 {
        return [224, 226, 228, 255];
    }
    let iw_sum = 1.0 / w_sum;
    let u0 = pw0 * iw_sum;
    let u1 = pw1 * iw_sum;
    let u2 = pw2 * iw_sum;

    match pass {
        ShadingPass::Clash => {
            if tri.clash {
                [255, 32, 32, 255]
            } else {
                let n = (tri.nrm[0] * u0 + tri.nrm[1] * u1 + tri.nrm[2] * u2)
                    .normalize_or(Vec3::Y);
                let d = ((1.0 - z) * 0.5).clamp(0.0, 1.0);
                let lit = (n.dot(clay_key_dir()) * 0.5 + 0.5).clamp(0.0, 1.0);
                // Bright readable studio clay in rgb(190..240) with subtle contact darkening
                let clay = (190.0 + 50.0 * (0.45 * d + 0.55 * lit) * ao_ssao)
                    .round()
                    .clamp(190.0, 240.0) as u8;
                [clay, clay, (clay as u16 + 2).min(240) as u8, 255]
            }
        }
        ShadingPass::Depth => {
            let d = ((1.0 - z) * 0.5).clamp(0.0, 1.0);
            let v = (50.0 + 195.0 * d).round() as u8;
            [v, v, v, 255]
        }
        ShadingPass::Normal => {
            let n = (tri.nrm[0] * u0 + tri.nrm[1] * u1 + tri.nrm[2] * u2)
                .normalize_or(Vec3::Y);
            [
                ((n.x * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0) as u8,
                ((n.y * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0) as u8,
                ((n.z * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0) as u8,
                255,
            ]
        }
        ShadingPass::Wireframe => {
            let e0 = (pt.sx[2] - pt.sx[1]) * (py - pt.sy[1])
                - (pt.sy[2] - pt.sy[1]) * (px - pt.sx[1]);
            let e1 = (pt.sx[0] - pt.sx[2]) * (py - pt.sy[2])
                - (pt.sy[0] - pt.sy[2]) * (px - pt.sx[2]);
            let e2 = (pt.sx[1] - pt.sx[0]) * (py - pt.sy[0])
                - (pt.sy[1] - pt.sy[0]) * (px - pt.sx[0]);
            let d0 = e0.abs() / pt.e12;
            let d1 = e1.abs() / pt.e20;
            let d2 = e2.abs() / pt.e01;
            let edge_dist = d0.min(d1).min(d2);
            if edge_dist < 0.72 {
                [24, 118, 178, 255]
            } else {
                let n = (tri.nrm[0] * u0 + tri.nrm[1] * u1 + tri.nrm[2] * u2)
                    .normalize_or(Vec3::Y);
                let shade = (n.dot(clay_key_dir()) * 0.35 + 0.65).clamp(0.30, 1.0);
                let v = (172.0 + 48.0 * shade).round() as u8;
                [v, (v as u16 + 2).min(226) as u8, (v as u16 + 5).min(230) as u8, 255]
            }
        }
        ShadingPass::Pbr => {
            let p_w = tri.pos[0] * u0 + tri.pos[1] * u1 + tri.pos[2] * u2;
            let n_w = (tri.nrm[0] * u0 + tri.nrm[1] * u1 + tri.nrm[2] * u2)
                .normalize_or(Vec3::Y);
            let uv = tri.uv[0] * u0 + tri.uv[1] * u1 + tri.uv[2] * u2;
            let tan_w = if mat.tex_idx.is_some() {
                tri_tangent_at(tri, explicit_tans, u0, u1, u2)
            } else {
                Vec4::ZERO
            };
            shade_pbr(p_w, n_w, uv, tan_w, cam.eye, mat, textures, lut, ao_ssao)
        }
    }
}

fn ssao_offset_table() -> &'static [[(i32, i32); 8]; 16] {
    static TABLE: OnceLock<[[(i32, i32); 8]; 16]> = OnceLock::new();
    TABLE.get_or_init(|| {
        const RADII: [f32; 4] = [2.3, 3.4, 4.5, 5.6];
        let mut out = [[(0i32, 0i32); 8]; 16];
        for (phase, row) in out.iter_mut().enumerate() {
            let base_rot = phase as f32 * (std::f32::consts::PI * 2.0 / 16.0) + 0.19;
            for (k, &r) in RADII.iter().enumerate() {
                let ang = base_rot + k as f32 * (std::f32::consts::PI * 0.25);
                let dx = (r * ang.cos()).round() as i32;
                let dy = (r * ang.sin()).round() as i32;
                let (dx, dy) = if dx == 0 && dy == 0 { (2, 0) } else { (dx, dy) };
                row[k * 2] = (dx, dy);
                row[k * 2 + 1] = (-dx, -dy);
            }
        }
        out
    })
}

const BAYER_4X4: [usize; 16] = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];

#[inline]
fn sample_view_z(pt: &ProjectedTri, b0: f32, b1: f32) -> f32 {
    let b2 = 1.0 - b0 - b1;
    let iw = b0 * pt.inv_w[0] + b1 * pt.inv_w[1] + b2 * pt.inv_w[2];
    if iw > 1e-8 && iw.is_finite() {
        1.0 / iw
    } else {
        f32::INFINITY
    }
}

#[inline]
fn compute_pixel_ssao(
    gx: u32,
    gy: u32,
    vp_w: u32,
    vp_h: u32,
    view_z_buf: &[f32],
    contact_range: f32,
    table: &[[(i32, i32); 8]; 16],
    row_offsets: &[[(isize, isize); 4]; 16],
) -> f32 {
    let center_idx = (gy * vp_w + gx) as usize;
    let z_c = view_z_buf[center_idx];
    if !z_c.is_finite() {
        return 1.0;
    }
    let dz_min = (z_c * 0.0005).max(1e-4);
    let dz_scale = (z_c * 0.0075).max(contact_range * 0.06).max(1e-3);
    let inv_range = 1.0 / contact_range;
    let inv_strength_den = 1.0 / dz_scale;
    let phase = BAYER_4X4[(((gy as usize) & 3) << 2) | ((gx as usize) & 3)];

    let mut occ = 0.0f32;
    if gx >= 6 && gx + 6 < vp_w && gy >= 6 && gy + 6 < vp_h {
        let offs = &row_offsets[phase];
        let ci = center_idx as isize;
        for &(off_a, off_b) in offs {
            let z_a = view_z_buf[(ci + off_a) as usize];
            let z_b = view_z_buf[(ci + off_b) as usize];
            let dz_a = z_c - z_a;
            let dz_b = z_c - z_b;
            // Flat, convex and missing (+infinity) taps contribute nothing.
            // Test concavity before calculating the attenuation range.
            let conc = 0.5 * (dz_a + dz_b);
            if conc > dz_min && dz_a.abs().max(dz_b.abs()) < contact_range {
                let max_dz = dz_a.max(dz_b).max(0.0);
                let range_w = (1.0 - max_dz * inv_range).clamp(0.0, 1.0);
                let strength = ((conc - dz_min) * inv_strength_den).clamp(0.0, 1.0);
                occ += strength * range_w;
            }
        }
    } else {
        let taps = &table[phase];
        let gxi = gx as i32;
        let gyi = gy as i32;
        let wi = vp_w as i32;
        let hi = vp_h as i32;
        for k in 0..4 {
            let (dx_a, dy_a) = taps[k * 2];
            let (dx_b, dy_b) = taps[k * 2 + 1];
            let xa = gxi + dx_a;
            let ya = gyi + dy_a;
            let xb = gxi + dx_b;
            let yb = gyi + dy_b;
            if xa < 0 || xa >= wi || ya < 0 || ya >= hi || xb < 0 || xb >= wi || yb < 0 || yb >= hi
            {
                continue;
            }
            let z_a = view_z_buf[(ya as u32 * vp_w + xa as u32) as usize];
            let z_b = view_z_buf[(yb as u32 * vp_w + xb as u32) as usize];
            let dz_a = z_c - z_a;
            let dz_b = z_c - z_b;
            // Flat, convex and missing (+infinity) taps contribute nothing.
            // Test concavity before calculating the attenuation range.
            let conc = 0.5 * (dz_a + dz_b);
            if conc > dz_min && dz_a.abs().max(dz_b.abs()) < contact_range {
                let max_dz = dz_a.max(dz_b).max(0.0);
                let range_w = (1.0 - max_dz * inv_range).clamp(0.0, 1.0);
                let strength = ((conc - dz_min) * inv_strength_den).clamp(0.0, 1.0);
                occ += strength * range_w;
            }
        }
    }
    let occ_norm = (occ * 0.36).clamp(0.0, 1.0);
    (1.0 - 0.32 * occ_norm).clamp(0.68, 1.0)
}

struct ChunkBins {
    offsets: Vec<u32>,
    counts: Vec<u32>,
    sorted_pidx: Vec<u32>,
}

enum TileBins {
    Flat(Vec<Vec<u32>>),
    Chunked(Vec<ChunkBins>),
}

fn parallel_tile_bin(projected: &[ProjectedTri], tiles_x: u32, num_tiles: usize) -> TileBins {
    if projected.len() <= 2048 {
        let mut tile_bins: Vec<Vec<u32>> = vec![Vec::new(); num_tiles];
        for (p_idx, pt) in projected.iter().enumerate() {
            let pid = p_idx as u32;
            for ty in pt.ty0..=pt.ty1 {
                let row_off = ty * tiles_x;
                for tx in pt.tx0..=pt.tx1 {
                    tile_bins[(row_off + tx) as usize].push(pid);
                }
            }
        }
        return TileBins::Flat(tile_bins);
    }

    let chunk_bins: Vec<ChunkBins> = projected
        .par_chunks(BIN_CHUNK_SIZE)
        .enumerate()
        .map(|(ci, chunk)| {
            let base = ci * BIN_CHUNK_SIZE;
            let mut counts = vec![0u32; num_tiles];
            let mut raw = Vec::with_capacity(chunk.len() * 2);
            for (li, pt) in chunk.iter().enumerate() {
                let pid = (base + li) as u32;
                for ty in pt.ty0..=pt.ty1 {
                    let row_off = ty * tiles_x;
                    for tx in pt.tx0..=pt.tx1 {
                        let tid = (row_off + tx) as usize;
                        counts[tid] += 1;
                        raw.push((tid as u32, pid));
                    }
                }
            }
            let mut offsets = vec![0u32; num_tiles];
            let mut acc = 0u32;
            for tid in 0..num_tiles {
                offsets[tid] = acc;
                acc += counts[tid];
            }
            let mut write_pos = offsets.clone();
            let mut sorted_pidx = vec![0u32; acc as usize];
            for (tid, pid) in raw {
                let dst = &mut write_pos[tid as usize];
                sorted_pidx[*dst as usize] = pid;
                *dst += 1;
            }
            ChunkBins {
                offsets,
                counts,
                sorted_pidx,
            }
        })
        .collect();

    TileBins::Chunked(chunk_bins)
}

#[derive(Default)]
struct TileVisResult {
    x0: u32,
    y0: u32,
    tw: u32,
    th: u32,
    vis0: Vec<VisSample>,
    vis1: Vec<VisSample>,
    tile_vz: Vec<f32>,
    rgba: Vec<u8>,
    has_blend: bool,
}

// Four sheet views can share the same visibility and color buffers.
struct TileScratch {
    tiles: Vec<TileVisResult>,
    depth: Vec<f32>,
    batch: usize,
}

impl Default for TileScratch {
    fn default() -> Self {
        Self {
            tiles: Vec::new(),
            depth: Vec::new(),
            batch: (rayon::current_num_threads() * 4).max(32),
        }
    }
}

fn render_viewport(
    tris: &[RenderTri],
    explicit_tans: &[[Vec4; 3]],
    chunk_bounds: &[TriChunkBound],
    mats: &[MatEntry],
    textures: &[Arc<DecodedTex>],
    cam: &Camera,
    vp_w: u32,
    vp_h: u32,
    pass: ShadingPass,
    enable_ssao: bool,
) -> (Vec<u8>, RenderCullStats) {
    let mut pixels = vec![0u8; (vp_w * vp_h * 4) as usize];
    let stats = render_viewport_into(
        tris, explicit_tans, chunk_bounds, mats, textures, cam, vp_w, vp_h, pass, enable_ssao,
        &mut pixels, vp_w, &mut TileScratch::default(),
    );
    (pixels, stats)
}

fn render_viewport_into(
    tris: &[RenderTri],
    explicit_tans: &[[Vec4; 3]],
    chunk_bounds: &[TriChunkBound],
    mats: &[MatEntry],
    textures: &[Arc<DecodedTex>],
    cam: &Camera,
    vp_w: u32,
    vp_h: u32,
    pass: ShadingPass,
    enable_ssao: bool,
    pixels: &mut [u8],
    stride: u32,
    scratch: &mut TileScratch,
) -> RenderCullStats {
    for y in 0..vp_h {
        let bg = viewport_backdrop_rgb(y, vp_h, pass);
        let start = (y * stride * 4) as usize;
        let row = &mut pixels[start..start + (vp_w * 4) as usize];
        row.as_chunks_mut::<4>().0.fill(bg);
    }

    let mut stats = RenderCullStats {
        input_tris: tris.len(),
        ..Default::default()
    };

    if tris.is_empty() || vp_w == 0 || vp_h == 0 {
        return stats;
    }

    let fw = vp_w as f32;
    let fh = vp_h as f32;
    let lut = srgb_lut();
    let planes = FrustumPlanes::from_vp(&cam.vp);
    let is_wireframe = matches!(pass, ShadingPass::Wireframe);

    let chunk_proj: Vec<(Vec<ProjectedTri>, usize, usize)> = chunk_bounds
        .par_chunks(16)
        .map(|cbs| {
            let cap: usize = cbs.iter().map(|c| c.end - c.start).sum();
            let mut out = Vec::with_capacity(cap);
            let mut f_culled = 0usize;
            let mut b_culled = 0usize;
            for cb in cbs {
                let chunk_len = cb.end - cb.start;
                if !planes.aabb_visible(cb.min, cb.max) {
                    f_culled += chunk_len;
                    continue;
                }
                for tri_idx in cb.start..cb.end {
                    let t = &tris[tri_idx];
                    let mut clip_v = [Vec4::ZERO; 3];
                    let mut all_out = 0x3Fu8;
                    let mut behind_or_bad = false;
                    for k in 0..3 {
                        let c = cam.vp * Vec4::new(t.pos[k].x, t.pos[k].y, t.pos[k].z, 1.0);
                        if c.w <= 1e-4 || !c.w.is_finite() {
                            behind_or_bad = true;
                            break;
                        }
                        let w = c.w;
                        let nw = -w;
                        let code = ((c.x < nw) as u8)
                            | (((c.x > w) as u8) << 1)
                            | (((c.y < nw) as u8) << 2)
                            | (((c.y > w) as u8) << 3)
                            | (((c.z < nw) as u8) << 4)
                            | (((c.z > w) as u8) << 5);
                        all_out &= code;
                        clip_v[k] = c;
                    }
                    if behind_or_bad || all_out != 0 {
                        f_culled += 1;
                        continue;
                    }
                    let mut sx = [0.0f32; 3];
                    let mut sy = [0.0f32; 3];
                    let mut sz = [0.0f32; 3];
                    let mut inv_w = [0.0f32; 3];
                    for k in 0..3 {
                        let c = clip_v[k];
                        let iw = 1.0 / c.w;
                        let ndc_x = c.x * iw;
                        let ndc_y = c.y * iw;
                        let ndc_z = c.z * iw;
                        if !ndc_x.is_finite() || !ndc_y.is_finite() || !ndc_z.is_finite() {
                            behind_or_bad = true;
                            break;
                        }
                        sx[k] = (ndc_x * 0.5 + 0.5) * fw;
                        sy[k] = (0.5 - ndc_y * 0.5) * fh;
                        sz[k] = ndc_z;
                        inv_w[k] = iw;
                    }
                    if behind_or_bad {
                        f_culled += 1;
                        continue;
                    }
                    let area =
                        (sx[1] - sx[0]) * (sy[2] - sy[0]) - (sy[1] - sy[0]) * (sx[2] - sx[0]);
                    if area.abs() < 1e-5 {
                        continue;
                    }
                    let mat = &mats[t.mat_idx as usize];
                    // Screen Y is flipped relative to right-handed NDC, so CCW front faces have area < 0.0
                    if !is_wireframe
                        && !mat.double_sided
                        && matches!(mat.alpha_mode, AlphaMode::Opaque)
                        && area >= 0.0
                    {
                        b_culled += 1;
                        continue;
                    }
                    let mn_xf = sx[0].min(sx[1]).min(sx[2]);
                    let mx_xf = sx[0].max(sx[1]).max(sx[2]);
                    let mn_yf = sy[0].min(sy[1]).min(sy[2]);
                    let mx_yf = sy[0].max(sy[1]).max(sy[2]);
                    if !mn_xf.is_finite()
                        || !mx_xf.is_finite()
                        || !mn_yf.is_finite()
                        || !mx_yf.is_finite()
                        || mx_xf < -0.5
                        || mn_xf >= fw + 0.5
                        || mx_yf < -0.5
                        || mn_yf >= fh + 0.5
                    {
                        f_culled += 1;
                        continue;
                    }
                    let mn_x_i = (mn_xf.floor().clamp(-2.0, fw + 2.0) as i32 - 1).max(0);
                    let mx_x_i =
                        (mx_xf.ceil().clamp(-2.0, fw + 2.0) as i32 + 1).min(vp_w as i32 - 1);
                    let mn_y_i = (mn_yf.floor().clamp(-2.0, fh + 2.0) as i32 - 1).max(0);
                    let mx_y_i =
                        (mx_yf.ceil().clamp(-2.0, fh + 2.0) as i32 + 1).min(vp_h as i32 - 1);
                    if mx_x_i < mn_x_i || mx_y_i < mn_y_i {
                        f_culled += 1;
                        continue;
                    }
                    let mn_x = mn_x_i as u32;
                    let mx_x = mx_x_i as u32;
                    let mn_y = mn_y_i as u32;
                    let mx_y = mx_y_i as u32;

                    let inv_area = 1.0 / area;
                    let e0_dx = -(sy[2] - sy[1]);
                    let e0_dy = sx[2] - sx[1];
                    let e1_dx = -(sy[0] - sy[2]);
                    let e1_dy = sx[0] - sx[2];
                    let e2_dx = -(sy[1] - sy[0]);
                    let e2_dy = sx[1] - sx[0];

                    let db0_dx = e0_dx * inv_area;
                    let db0_dy = e0_dy * inv_area;
                    let db1_dx = e1_dx * inv_area;
                    let db1_dy = e1_dy * inv_area;
                    let db2_dx = e2_dx * inv_area;
                    let db2_dy = e2_dy * inv_area;
                    let dz_dx = db0_dx * sz[0] + db1_dx * sz[1] + db2_dx * sz[2];

                    let (e01, e12, e20) = if is_wireframe {
                        (
                            Vec2::new(sx[1] - sx[0], sy[1] - sy[0]).length().max(1e-4),
                            Vec2::new(sx[2] - sx[1], sy[2] - sy[1]).length().max(1e-4),
                            Vec2::new(sx[0] - sx[2], sy[0] - sy[2]).length().max(1e-4),
                        )
                    } else {
                        (1.0, 1.0, 1.0)
                    };

                    out.push(ProjectedTri {
                        sx,
                        sy,
                        sz,
                        inv_w,
                        inv_area,
                        db0_dx,
                        db0_dy,
                        db1_dx,
                        db1_dy,
                        db2_dx,
                        db2_dy,
                        dz_dx,
                        e01,
                        e12,
                        e20,
                        mn_x,
                        mx_x,
                        mn_y,
                        mx_y,
                        tx0: mn_x / TILE_SIZE,
                        tx1: mx_x / TILE_SIZE,
                        ty0: mn_y / TILE_SIZE,
                        ty1: mx_y / TILE_SIZE,
                        tri_idx: tri_idx as u32,
                        is_blend: matches!(mat.alpha_mode, AlphaMode::Blend),
                    });
                }
            }
            (out, f_culled, b_culled)
        })
        .collect();

    let mut total_proj = 0usize;
    for (v, fc, bc) in &chunk_proj {
        total_proj += v.len();
        stats.frustum_culled += *fc;
        stats.backface_culled += *bc;
    }
    stats.projected_tris = total_proj;

    if total_proj == 0 {
        return stats;
    }

    let mut projected = Vec::with_capacity(total_proj);
    for (mut v, _, _) in chunk_proj {
        projected.append(&mut v);
    }

    let tiles_x = (vp_w + TILE_SIZE - 1) / TILE_SIZE;
    let tiles_y = (vp_h + TILE_SIZE - 1) / TILE_SIZE;
    let num_tiles = (tiles_x * tiles_y) as usize;
    let tile_bins = parallel_tile_bin(&projected, tiles_x, num_tiles);
    let use_ssao = enable_ssao && matches!(pass, ShadingPass::Pbr | ShadingPass::Clash);

    let tile_has_tris = |tid: usize| -> bool {
        match &tile_bins {
            TileBins::Flat(bins) => !bins[tid].is_empty(),
            TileBins::Chunked(chunks) => chunks.iter().any(|cb| cb.counts[tid] > 0),
        }
    };

    // Rasterize just the new tiles. Reuse their storage after the previous batch was shaded.
    let rasterize = |tiles: &mut [TileVisResult], ids: &[usize]| {
        tiles.par_iter_mut().zip_eq(ids).for_each(|(tv, &tile_id)| {
            let tx = (tile_id as u32) % tiles_x;
            let ty = (tile_id as u32) / tiles_x;
            let x0 = tx * TILE_SIZE;
            let y0 = ty * TILE_SIZE;
            let tw = (vp_w - x0).min(TILE_SIZE);
            let th = (vp_h - y0).min(TILE_SIZE);
            let npix = (tw * th) as usize;

            let (vis0, vis1) = (&mut tv.vis0, &mut tv.vis1);
            vis0.clear();
            vis1.clear();
            vis0.resize(npix, VisSample::default());
            vis1.resize(npix, VisSample::default());
            let mut has_blend = false;

            let x1_max = x0 + tw - 1;
            let y1_max = y0 + th - 1;

            let mut raster_tri = |p_idx: u32| {
                let pt = &projected[p_idx as usize];
                if pt.is_blend {
                    has_blend = true;
                    return;
                }
                let tri = &tris[pt.tri_idx as usize];
                let mat = &mats[tri.mat_idx as usize];
                let tmn_x = pt.mn_x.max(x0);
                let tmx_x = pt.mx_x.min(x1_max);
                let tmn_y = pt.mn_y.max(y0);
                let tmx_y = pt.mx_y.min(y1_max);
                if tmx_x < tmn_x || tmx_y < tmn_y {
                    return;
                }

                let px0_start = tmn_x as f32 + 0.5 + RGSS_OFFSETS[0].0;
                let px1_start = tmn_x as f32 + 0.5 + RGSS_OFFSETS[1].0;

                for gy in tmn_y..=tmx_y {
                    let row_base = ((gy - y0) * tw) as usize;
                    let py0 = gy as f32 + 0.5 + RGSS_OFFSETS[0].1;
                    let py1 = gy as f32 + 0.5 + RGSS_OFFSETS[1].1;

                    let mut b0_0 =
                        pt.db0_dx * (px0_start - pt.sx[1]) + pt.db0_dy * (py0 - pt.sy[1]);
                    let mut b1_0 =
                        pt.db1_dx * (px0_start - pt.sx[2]) + pt.db1_dy * (py0 - pt.sy[2]);
                    let mut b2_0 =
                        pt.db2_dx * (px0_start - pt.sx[0]) + pt.db2_dy * (py0 - pt.sy[0]);
                    let mut z0 = b0_0 * pt.sz[0] + b1_0 * pt.sz[1] + b2_0 * pt.sz[2];

                    let mut b0_1 =
                        pt.db0_dx * (px1_start - pt.sx[1]) + pt.db0_dy * (py1 - pt.sy[1]);
                    let mut b1_1 =
                        pt.db1_dx * (px1_start - pt.sx[2]) + pt.db1_dy * (py1 - pt.sy[2]);
                    let mut b2_1 =
                        pt.db2_dx * (px1_start - pt.sx[0]) + pt.db2_dy * (py1 - pt.sy[0]);
                    let mut z1 = b0_1 * pt.sz[0] + b1_1 * pt.sz[1] + b2_1 * pt.sz[2];

                    for gx in tmn_x..=tmx_x {
                        let pidx = row_base + (gx - x0) as usize;
                        if b0_0 >= -1e-4
                            && b1_0 >= -1e-4
                            && b2_0 >= -1e-4
                            && (-1.0..=1.0).contains(&z0)
                            && z0 < vis0[pidx].z
                            && mask_sample_visible(pt, tri, mat, textures, b0_0, b1_0)
                        {
                            vis0[pidx] = VisSample {
                                z: z0,
                                p_idx,
                                b0: b0_0,
                                b1: b1_0,
                            };
                        }
                        if b0_1 >= -1e-4
                            && b1_1 >= -1e-4
                            && b2_1 >= -1e-4
                            && (-1.0..=1.0).contains(&z1)
                            && z1 < vis1[pidx].z
                            && mask_sample_visible(pt, tri, mat, textures, b0_1, b1_1)
                        {
                            vis1[pidx] = VisSample {
                                z: z1,
                                p_idx,
                                b0: b0_1,
                                b1: b1_1,
                            };
                        }
                        b0_0 += pt.db0_dx;
                        b1_0 += pt.db1_dx;
                        b2_0 += pt.db2_dx;
                        z0 += pt.dz_dx;
                        b0_1 += pt.db0_dx;
                        b1_1 += pt.db1_dx;
                        b2_1 += pt.db2_dx;
                        z1 += pt.dz_dx;
                    }
                }
            };

            match &tile_bins {
                TileBins::Flat(bins) => {
                    for &p_idx in &bins[tile_id] {
                        raster_tri(p_idx);
                    }
                }
                TileBins::Chunked(chunks) => {
                    for cb in chunks {
                        let cnt = cb.counts[tile_id] as usize;
                        if cnt > 0 {
                            let start = cb.offsets[tile_id] as usize;
                            for &p_idx in &cb.sorted_pidx[start..start + cnt] {
                                raster_tri(p_idx);
                            }
                        }
                    }
                }
            }

            if use_ssao {
                let vz = &mut tv.tile_vz;
                vz.resize(npix, f32::INFINITY);
                for pidx in 0..npix {
                    let s0 = vis0[pidx];
                    let s1 = vis1[pidx];
                    vz[pidx] = match (s0.p_idx != u32::MAX, s1.p_idx != u32::MAX) {
                        (true, true) => {
                            let z0 = sample_view_z(&projected[s0.p_idx as usize], s0.b0, s0.b1);
                            let z1 = sample_view_z(&projected[s1.p_idx as usize], s1.b0, s1.b1);
                            z0.min(z1)
                        }
                        (true, false) => sample_view_z(&projected[s0.p_idx as usize], s0.b0, s0.b1),
                        (false, true) => sample_view_z(&projected[s1.p_idx as usize], s1.b0, s1.b1),
                        (false, false) => f32::INFINITY,
                    };
                }
            }
            tv.x0 = x0;
            tv.y0 = y0;
            tv.tw = tw;
            tv.th = th;
            tv.has_blend = has_blend;
        });
    };

    let contact_range = (cam.radius * 0.14).max(0.01);
    let ssao_table = ssao_offset_table();
    let wi = vp_w as isize;
    let mut ssao_row_offsets = [[(0isize, 0isize); 4]; 16];
    for (p, row) in ssao_table.iter().enumerate() {
        for k in 0..4 {
            let (dxa, dya) = row[k * 2];
            let (dxb, dyb) = row[k * 2 + 1];
            ssao_row_offsets[p][k] = (
                dya as isize * wi + dxa as isize,
                dyb as isize * wi + dxb as isize,
            );
        }
    }

    let shade = |tiles: &mut [TileVisResult], view_z_buf: &[f32]| {
        tiles.par_iter_mut().for_each(|tv| {
            let x0 = tv.x0;
            let y0 = tv.y0;
            let tw = tv.tw;
            let th = tv.th;
            let npix = (tw * th) as usize;

            let tile_rgba = &mut tv.rgba;
            tile_rgba.resize(npix * 4, 0);
            if !tv.has_blend {
                // Fast opaque path: avoid allocating sub_rgba0 / sub_rgba1
                for ly in 0..th {
                    let gy = y0 + ly;
                    let bg = viewport_backdrop_rgb(gy, vp_h, pass);
                    let py_c = gy as f32 + 0.5;
                    let row_pidx = (ly * tw) as usize;
                    for lx in 0..tw {
                        let pidx = row_pidx + lx as usize;
                        let dst = pidx * 4;
                        let s0 = tv.vis0[pidx];
                        let s1 = tv.vis1[pidx];
                        if s0.p_idx == u32::MAX && s1.p_idx == u32::MAX {
                            tile_rgba[dst..dst + 4].copy_from_slice(&bg);
                            continue;
                        }
                        let gx = x0 + lx;
                        let px_c = gx as f32 + 0.5;
                        let ao_ssao = if use_ssao {
                            compute_pixel_ssao(
                                gx,
                                gy,
                                vp_w,
                                vp_h,
                                view_z_buf,
                                contact_range,
                                ssao_table,
                                &ssao_row_offsets,
                            )
                        } else {
                            1.0
                        };

                        let same_tri = s0.p_idx == s1.p_idx && s0.p_idx != u32::MAX;
                        if same_tri && !is_wireframe {
                            let pt = &projected[s0.p_idx as usize];
                            let tri = &tris[pt.tri_idx as usize];
                            let mat = &mats[tri.mat_idx as usize];
                            let c0 = shade_opaque_sample(
                                pt,
                                tri,
                                explicit_tans,
                                mat,
                                (s0.b0 + s1.b0) * 0.5,
                                (s0.b1 + s1.b1) * 0.5,
                                (s0.z + s1.z) * 0.5,
                                px_c,
                                py_c,
                                cam,
                                textures,
                                lut,
                                pass,
                                ao_ssao,
                            );
                            tile_rgba[dst] = c0[0];
                            tile_rgba[dst + 1] = c0[1];
                            tile_rgba[dst + 2] = c0[2];
                            tile_rgba[dst + 3] = 255;
                        } else {
                            let c0 = if s0.p_idx == u32::MAX {
                                bg
                            } else {
                                let pt = &projected[s0.p_idx as usize];
                                let tri = &tris[pt.tri_idx as usize];
                                let mat = &mats[tri.mat_idx as usize];
                                shade_opaque_sample(
                                    pt,
                                    tri,
                                    explicit_tans,
                                    mat,
                                    s0.b0,
                                    s0.b1,
                                    s0.z,
                                    px_c + RGSS_OFFSETS[0].0,
                                    py_c + RGSS_OFFSETS[0].1,
                                    cam,
                                    textures,
                                    lut,
                                    pass,
                                    ao_ssao,
                                )
                            };
                            let c1 = if s1.p_idx == u32::MAX {
                                bg
                            } else {
                                let pt = &projected[s1.p_idx as usize];
                                let tri = &tris[pt.tri_idx as usize];
                                let mat = &mats[tri.mat_idx as usize];
                                shade_opaque_sample(
                                    pt,
                                    tri,
                                    explicit_tans,
                                    mat,
                                    s1.b0,
                                    s1.b1,
                                    s1.z,
                                    px_c + RGSS_OFFSETS[1].0,
                                    py_c + RGSS_OFFSETS[1].1,
                                    cam,
                                    textures,
                                    lut,
                                    pass,
                                    ao_ssao,
                                )
                            };
                            tile_rgba[dst] = ((c0[0] as u16 + c1[0] as u16 + 1) >> 1) as u8;
                            tile_rgba[dst + 1] = ((c0[1] as u16 + c1[1] as u16 + 1) >> 1) as u8;
                            tile_rgba[dst + 2] = ((c0[2] as u16 + c1[2] as u16 + 1) >> 1) as u8;
                            tile_rgba[dst + 3] = 255;
                        }
                    }
                }
                return;
            }

            let tx = x0 / TILE_SIZE;
            let ty = y0 / TILE_SIZE;
            let tile_id = (ty * tiles_x + tx) as usize;
            let mut sub_rgba0 = vec![[0u8; 4]; npix];
            let mut sub_rgba1 = vec![[0u8; 4]; npix];
            for ly in 0..th {
                let gy = y0 + ly;
                let bg = viewport_backdrop_rgb(gy, vp_h, pass);
                let py_c = gy as f32 + 0.5;
                for lx in 0..tw {
                    let pidx = (ly * tw + lx) as usize;
                    let s0 = tv.vis0[pidx];
                    let s1 = tv.vis1[pidx];
                    if s0.p_idx == u32::MAX && s1.p_idx == u32::MAX {
                        sub_rgba0[pidx] = bg;
                        sub_rgba1[pidx] = bg;
                        continue;
                    }
                    let gx = x0 + lx;
                    let px_c = gx as f32 + 0.5;
                    let ao_ssao = if use_ssao {
                        compute_pixel_ssao(
                            gx,
                            gy,
                            vp_w,
                            vp_h,
                            view_z_buf,
                            contact_range,
                            ssao_table,
                            &ssao_row_offsets,
                        )
                    } else {
                        1.0
                    };

                    let same_tri = s0.p_idx == s1.p_idx && s0.p_idx != u32::MAX;
                    if same_tri && !is_wireframe {
                        let pt = &projected[s0.p_idx as usize];
                        let tri = &tris[pt.tri_idx as usize];
                        let mat = &mats[tri.mat_idx as usize];
                        let c0 = shade_opaque_sample(
                            pt,
                            tri,
                            explicit_tans,
                            mat,
                            (s0.b0 + s1.b0) * 0.5,
                            (s0.b1 + s1.b1) * 0.5,
                            (s0.z + s1.z) * 0.5,
                            px_c,
                            py_c,
                            cam,
                            textures,
                            lut,
                            pass,
                            ao_ssao,
                        );
                        sub_rgba0[pidx] = c0;
                        sub_rgba1[pidx] = c0;
                    } else {
                        sub_rgba0[pidx] = if s0.p_idx == u32::MAX {
                            bg
                        } else {
                            let pt = &projected[s0.p_idx as usize];
                            let tri = &tris[pt.tri_idx as usize];
                            let mat = &mats[tri.mat_idx as usize];
                            shade_opaque_sample(
                                pt,
                                tri,
                                explicit_tans,
                                mat,
                                s0.b0,
                                s0.b1,
                                s0.z,
                                px_c + RGSS_OFFSETS[0].0,
                                py_c + RGSS_OFFSETS[0].1,
                                cam,
                                textures,
                                lut,
                                pass,
                                ao_ssao,
                            )
                        };
                        sub_rgba1[pidx] = if s1.p_idx == u32::MAX {
                            bg
                        } else {
                            let pt = &projected[s1.p_idx as usize];
                            let tri = &tris[pt.tri_idx as usize];
                            let mat = &mats[tri.mat_idx as usize];
                            shade_opaque_sample(
                                pt,
                                tri,
                                explicit_tans,
                                mat,
                                s1.b0,
                                s1.b1,
                                s1.z,
                                px_c + RGSS_OFFSETS[1].0,
                                py_c + RGSS_OFFSETS[1].1,
                                cam,
                                textures,
                                lut,
                                pass,
                                ao_ssao,
                            )
                        };
                    }
                }
            }

            let x1_max = x0 + tw - 1;
            let y1_max = y0 + th - 1;
            let mut blend_tri = |p_idx: u32| {
                let pt = &projected[p_idx as usize];
                if !pt.is_blend {
                    return;
                }
                let tri = &tris[pt.tri_idx as usize];
                let mat = &mats[tri.mat_idx as usize];
                let tmn_x = pt.mn_x.max(x0);
                let tmx_x = pt.mx_x.min(x1_max);
                let tmn_y = pt.mn_y.max(y0);
                let tmx_y = pt.mx_y.min(y1_max);
                if tmx_x < tmn_x || tmx_y < tmn_y {
                    return;
                }
                let inv_area = pt.inv_area;
                for gy in tmn_y..=tmx_y {
                    let ly = gy - y0;
                    let py_c = gy as f32 + 0.5;
                    for gx in tmn_x..=tmx_x {
                        let pidx = (ly * tw + (gx - x0)) as usize;
                        let px_c = gx as f32 + 0.5;
                        for (si, &(ox, oy)) in RGSS_OFFSETS.iter().enumerate() {
                            let px = px_c + ox;
                            let py = py_c + oy;
                            let b0 = ((pt.sx[2] - pt.sx[1]) * (py - pt.sy[1])
                                - (pt.sy[2] - pt.sy[1]) * (px - pt.sx[1]))
                                * inv_area;
                            let b1 = ((pt.sx[0] - pt.sx[2]) * (py - pt.sy[2])
                                - (pt.sy[0] - pt.sy[2]) * (px - pt.sx[2]))
                                * inv_area;
                            let b2 = ((pt.sx[1] - pt.sx[0]) * (py - pt.sy[0])
                                - (pt.sy[1] - pt.sy[0]) * (px - pt.sx[0]))
                                * inv_area;
                            if b0 < -1e-4 || b1 < -1e-4 || b2 < -1e-4 {
                                continue;
                            }
                            let z = b0 * pt.sz[0] + b1 * pt.sz[1] + b2 * pt.sz[2];
                            let z_occ = if si == 0 {
                                tv.vis0[pidx].z
                            } else {
                                tv.vis1[pidx].z
                            };
                            if !(-1.0..=1.0).contains(&z) || z >= z_occ {
                                continue;
                            }
                            let rgba = shade_opaque_sample(
                                pt,
                                tri,
                                explicit_tans,
                                mat,
                                b0,
                                b1,
                                z,
                                px,
                                py,
                                cam,
                                textures,
                                lut,
                                pass,
                                1.0,
                            );
                            let dst = if si == 0 {
                                &mut sub_rgba0[pidx]
                            } else {
                                &mut sub_rgba1[pidx]
                            };
                            let a = rgba[3] as f32 / 255.0;
                            for c in 0..3 {
                                dst[c] = (rgba[c] as f32 * a + dst[c] as f32 * (1.0 - a))
                                    .round() as u8;
                            }
                            dst[3] = 255;
                        }
                    }
                }
            };
            match &tile_bins {
                TileBins::Flat(bins) => {
                    for &p_idx in &bins[tile_id] {
                        blend_tri(p_idx);
                    }
                }
                TileBins::Chunked(chunks) => {
                    for cb in chunks {
                        let cnt = cb.counts[tile_id] as usize;
                        if cnt > 0 {
                            let start = cb.offsets[tile_id] as usize;
                            for &p_idx in &cb.sorted_pidx[start..start + cnt] {
                                blend_tri(p_idx);
                            }
                        }
                    }
                }
            }

            for pidx in 0..npix {
                let c0 = sub_rgba0[pidx];
                let c1 = sub_rgba1[pidx];
                let dst = pidx * 4;
                tile_rgba[dst] = ((c0[0] as u16 + c1[0] as u16 + 1) >> 1) as u8;
                tile_rgba[dst + 1] = ((c0[1] as u16 + c1[1] as u16 + 1) >> 1) as u8;
                tile_rgba[dst + 2] = ((c0[2] as u16 + c1[2] as u16 + 1) >> 1) as u8;
                tile_rgba[dst + 3] = 255;
            }
        });
    };

    let active: Vec<usize> = (0..num_tiles).filter(|&i| tile_has_tris(i)).collect();
    let TileScratch { tiles, depth, batch } = scratch;
    depth.clear();
    if use_ssao {
        depth.resize((vp_w * vp_h) as usize, f32::INFINITY);
    }
    let mut carried = 0;
    let mut remaining = active.as_slice();
    while !remaining.is_empty() {
        let ready = (*batch).min(remaining.len());
        // SSAO reaches six pixels. In row-major order the last possible neighbor
        // is one tile down and one to the right. Earlier depths stay in the image.
        let live = if use_ssao {
            let last = remaining[ready - 1] + tiles_x as usize + 1;
            remaining.partition_point(|&id| id <= last)
        } else {
            ready
        };
        if tiles.len() < live {
            tiles.resize_with(live, TileVisResult::default);
        }
        let fresh = &mut tiles[carried..live];
        rasterize(fresh, &remaining[carried..live]);
        if use_ssao {
            for tv in fresh {
                for (ly, row) in tv.tile_vz.chunks_exact(tv.tw as usize).enumerate() {
                    let start = ((tv.y0 + ly as u32) * vp_w + tv.x0) as usize;
                    depth[start..start + row.len()].copy_from_slice(row);
                }
            }
        }
        shade(&mut tiles[..ready], depth);
        for tv in &tiles[..ready] {
            blit_tile(pixels, stride, tv.x0, tv.y0, &tv.rgba, tv.tw, tv.th);
        }
        // Keep the already rasterized neighbors at the front of the next batch.
        tiles[..live].rotate_left(ready);
        carried = live - ready;
        remaining = &remaining[ready..];
    }

    stats
}

fn blit_tile(
    dst: &mut [u8],
    dst_w: u32,
    ox: u32,
    oy: u32,
    src: &[u8],
    src_w: u32,
    src_h: u32,
) {
    for y in 0..src_h {
        let dst_off = (((oy + y) * dst_w + ox) * 4) as usize;
        let src_off = (y * src_w * 4) as usize;
        dst[dst_off..dst_off + (src_w * 4) as usize]
            .copy_from_slice(&src[src_off..src_off + (src_w * 4) as usize]);
    }
}

fn chunk_center_half(chunks: &[TriChunkBound]) -> Option<(Vec3, Vec3)> {
    let mut mn = Vec3::splat(f32::INFINITY);
    let mut mx = Vec3::splat(f32::NEG_INFINITY);
    let mut any = false;
    for cb in chunks {
        if cb.min.is_finite() && cb.max.is_finite() {
            any = true;
            mn = mn.min(cb.min);
            mx = mx.max(cb.max);
        }
    }
    any.then(|| ((mn + mx) * 0.5, (mx - mn) * 0.5))
}

fn compute_bounds_from_chunks(chunks: &[TriChunkBound]) -> (Vec3, f32) {
    let Some((center, half)) = chunk_center_half(chunks) else {
        return (Vec3::ZERO, 1.0);
    };
    let radius = half.length();
    let radius = if radius.is_finite() { radius.max(0.02) } else { 1.0 };
    (center, radius)
}

fn compute_bounds_center_radius<'a>(iter: impl Iterator<Item = &'a RenderTri>) -> (Vec3, f32) {
    let mut mn = Vec3::splat(f32::INFINITY);
    let mut mx = Vec3::splat(f32::NEG_INFINITY);
    let mut any = false;
    for t in iter {
        for p in t.pos {
            if p.is_finite() {
                any = true;
                mn = mn.min(p);
                mx = mx.max(p);
            }
        }
    }
    if !any {
        return (Vec3::ZERO, 1.0);
    }
    let center = (mn + mx) * 0.5;
    let radius = ((mx - mn) * 0.5).length();
    let radius = if radius.is_finite() { radius.max(0.02) } else { 1.0 };
    (center, radius)
}

fn write_deterministic_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> RezeResult<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| RezeError::io(e.to_string()))?;
        }
    }
    let out = reze_files::Out::new(path).map_err(|e| RezeError::io(e.to_string()))?;
    let file = File::create(out.path()).map_err(|e| RezeError::io(e.to_string()))?;
    let w = BufWriter::new(file);
    let mut encoder = png::Encoder::new(w, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    encoder.set_filter(png::Filter::Sub);
    let mut writer = encoder
        .write_header()
        .map_err(|e| RezeError::io(format!("PNG header error: {e}")))?;
    writer
        .write_image_data(rgba)
        .and_then(|_| writer.finish())
        .map_err(|e| RezeError::io(format!("PNG write error: {e}")))?;
    out.done().map_err(|e| RezeError::io(e.to_string()))
}

/// The CPU preview does not yet sample the typed imported material table.
/// Refuse instead of silently substituting flat color or wrong visibility.
fn refuse_unsupported_imported_preview(view:&ExportSceneView<'_>, full_material:bool)->RezeResult<()> {
    use reze_types::{ImportedExtensions, ImportedTextureRole};
    let meshes: HashMap<&str, &reze_types::ExportMeshEntry<'_>> = view.meshes.iter().map(|m|(m.id,m)).collect();
    let mats: HashMap<&str, &reze_types::MaterialDef> = view.materials.iter().map(|(_,m)|(m.id.as_str(),*m)).collect();
    for node in &view.nodes {
        let Some(mesh)=node.mesh_id.as_deref().and_then(|id|meshes.get(id)) else {continue};
        if mesh.data.indices.is_empty(){continue}
        let Some(mat)=node.material_override.as_deref().or(mesh.material_id).and_then(|id|mats.get(id)) else {continue};
        let Some(imported)=&mat.imported else {continue};
        let visibility_needs_base=!matches!(mat.alpha_mode,AlphaMode::Opaque)
            && imported.textures.contains_key(&ImportedTextureRole::BaseColor);
        let unsupported=if full_material {
            !imported.textures.is_empty() || imported.extensions!=ImportedExtensions::default()
        }else{visibility_needs_base};
        if unsupported {
            let mut roles:Vec<String>=if full_material {
                imported.textures.keys().map(|r|format!("{r:?}")).collect()
            }else{vec!["BaseColor (alpha visibility)".into()]};
            if full_material {
                let e=&imported.extensions;
                for (present,name) in [(e.clearcoat.is_some(),"KHR_materials_clearcoat"),(e.specular.is_some(),"KHR_materials_specular"),(e.ior.is_some(),"KHR_materials_ior"),(e.transmission.is_some(),"KHR_materials_transmission"),(e.sheen.is_some(),"KHR_materials_sheen"),(e.anisotropy.is_some(),"KHR_materials_anisotropy"),(e.emissive_strength.is_some(),"KHR_materials_emissive_strength"),(e.unlit,"KHR_materials_unlit")]{
                    if present{roles.push(name.into())}
                }
            }
            return Err(RezeError::invalid(format!("CPU preview cannot draw imported material '{}' role(s) [{}]; export GLB for the preserved material",mat.id,roles.join(", "))));
        }
    }
    Ok(())
}

// Viewport and sheet row offsets are measured in RGBA bytes using u32.
// Check the full image before allocating a quadrant or preparing any scene data.
fn check_rgba_extent(width: u32, height: u32) -> RezeResult<()> {
    let bytes = width.checked_mul(height).and_then(|pixels| pixels.checked_mul(4));
    if bytes.is_none_or(|n| isize::try_from(n).is_err()) {
        return Err(RezeError::invalid(format!(
            "picture {width}x{height} is too large for the RGBA buffer"
        )));
    }
    Ok(())
}

pub fn render_preview(
    view: &ExportSceneView<'_>,
    out_path: &Path,
    width: u32,
    height: u32,
    clip_id: Option<&str>,
    time_s: Option<f64>,
    mode: RenderMode,
) -> RezeResult<RenderReport> {
    let (report, _) = render_preview_with_stats(view, out_path, width, height, clip_id, time_s, mode)?;
    Ok(report)
}

pub fn render_preview_with_stats(
    view: &ExportSceneView<'_>,
    out_path: &Path,
    width: u32,
    height: u32,
    clip_id: Option<&str>,
    time_s: Option<f64>,
    mode: RenderMode,
) -> RezeResult<(RenderReport, RenderCullStats)> {
    render_preview_with_options(view, out_path, width, height, clip_id, time_s, mode, true)
}

pub fn render_preview_with_options(
    view: &ExportSceneView<'_>,
    out_path: &Path,
    width: u32,
    height: u32,
    clip_id: Option<&str>,
    time_s: Option<f64>,
    mode: RenderMode,
    enable_ssao: bool,
) -> RezeResult<(RenderReport, RenderCullStats)> {
    if width == 0 || height == 0 {
        return Err(RezeError::invalid(
            "render_preview width and height must be > 0",
        ));
    }
    if matches!(mode, RenderMode::Sheet2x2) && (width < 2 || height < 2) {
        return Err(RezeError::invalid(
            "Sheet2x2 preview requires width >= 2 and height >= 2",
        ));
    }
    check_rgba_extent(width, height)?;
    refuse_unsupported_imported_preview(view, matches!(mode, RenderMode::Pbr | RenderMode::Sheet2x2))?;
    let t0 = Instant::now();

    let clip = match clip_id {
        Some(cid) => {
            let found = view.clips.iter().copied().find(|c| c.id == cid);
            if found.is_none() {
                return Err(RezeError::not_found(format!(
                    "clip '{cid}' not found for render_preview"
                )));
            }
            found
        }
        None => {
            if time_s.is_some() {
                view.clips.first().copied()
            } else {
                None
            }
        }
    };
    let eval_t = time_s.unwrap_or(0.0);

    let decoded_pairs: Vec<(&str, Arc<DecodedTex>)> = view
        .textures
        .par_iter()
        .map(|(tid, maps)| Ok((*tid, get_or_decode_tex(maps)?)))
        .collect::<RezeResult<Vec<_>>>()?;
    let mut textures = Vec::with_capacity(decoded_pairs.len());
    let mut tex_index = HashMap::new();
    for (tid, dtex) in decoded_pairs {
        let idx = textures.len();
        textures.push(dtex);
        tex_index.insert(tid, idx);
    }

    let (mut tris, mats, explicit_tans) = build_world_triangles(view, clip, eval_t, &tex_index, &[])?;
    let chunk_bounds = build_tri_chunk_bounds(&tris);
    let (center, radius) = compute_bounds_from_chunks(&chunk_bounds);

    let mut clash_triangles = 0usize;
    let (rgba, stats) = match mode {
        RenderMode::Pbr => {
            let cam = build_camera(
                center,
                radius,
                Vec3::new(0.65, 0.42, 0.85),
                0.90,
                width as f32 / height as f32,
            );
            render_viewport(
                &tris,
                &explicit_tans,
                &chunk_bounds,
                &mats,
                &textures,
                &cam,
                width,
                height,
                ShadingPass::Pbr,
                enable_ssao,
            )
        }
        RenderMode::Normal => {
            let cam = build_camera(
                center,
                radius,
                Vec3::new(0.65, 0.42, 0.85),
                0.90,
                width as f32 / height as f32,
            );
            render_viewport(
                &tris,
                &explicit_tans,
                &chunk_bounds,
                &mats,
                &textures,
                &cam,
                width,
                height,
                ShadingPass::Normal,
                enable_ssao,
            )
        }
        RenderMode::Wireframe => {
            let cam = build_camera(
                center,
                radius,
                Vec3::new(0.65, 0.42, 0.85),
                0.90,
                width as f32 / height as f32,
            );
            render_viewport(
                &tris,
                &explicit_tans,
                &chunk_bounds,
                &mats,
                &textures,
                &cam,
                width,
                height,
                ShadingPass::Wireframe,
                enable_ssao,
            )
        }
        RenderMode::Depth => {
            let cam = build_camera(
                center,
                radius,
                Vec3::new(0.65, 0.42, 0.85),
                0.90,
                width as f32 / height as f32,
            );
            render_viewport(
                &tris,
                &explicit_tans,
                &chunk_bounds,
                &mats,
                &textures,
                &cam,
                width,
                height,
                ShadingPass::Depth,
                enable_ssao,
            )
        }
        RenderMode::Clash => {
            for idx in find_clashing_triangles(&tris) {
                tris[idx].clash = true;
            }
            clash_triangles = tris.iter().filter(|t| t.clash).count();
            let cam = build_camera(
                center,
                radius,
                Vec3::new(0.65, 0.42, 0.85),
                0.90,
                width as f32 / height as f32,
            );
            render_viewport(
                &tris,
                &explicit_tans,
                &chunk_bounds,
                &mats,
                &textures,
                &cam,
                width,
                height,
                ShadingPass::Clash,
                enable_ssao,
            )
        }
        RenderMode::Sheet2x2 => {
            let w0 = (width / 2).max(1);
            let w1 = (width - w0).max(1);
            let h0 = (height / 2).max(1);
            let h1 = (height - h0).max(1);

            let c_tl = build_camera(
                center,
                radius,
                Vec3::new(0.65, 0.42, 0.85),
                0.90,
                w0 as f32 / h0 as f32,
            );
            let c_tr = build_camera(
                center,
                radius,
                Vec3::new(-0.65, 0.42, -0.85),
                0.90,
                w1 as f32 / h0 as f32,
            );
            let c_bl = build_camera(
                center,
                radius,
                Vec3::new(1.0, 0.08, 0.0),
                0.90,
                w0 as f32 / h1 as f32,
            );

            let mut sheet = vec![0u8; (width * height * 4) as usize];
            let mut scratch = TileScratch::default();
            let mut draw = |tris: &[RenderTri], cam: &Camera, x: u32, y: u32, pass| {
                let offset = ((y * width + x) * 4) as usize;
                let w = if x == 0 { w0 } else { w1 };
                let h = if y == 0 { h0 } else { h1 };
                render_viewport_into(
                    tris, &explicit_tans, &chunk_bounds, &mats, &textures, cam, w, h, pass,
                    enable_ssao, &mut sheet[offset..], width, &mut scratch,
                )
            };
            let (clash_hits, (s_tl, s_tr, s_bl)) = rayon::join(
                || find_clashing_triangles(&tris),
                || {
                    let tl = draw(&tris, &c_tl, 0, 0, ShadingPass::Pbr);
                    let tr = draw(&tris, &c_tr, w0, 0, ShadingPass::Pbr);
                    let bl = draw(&tris, &c_bl, 0, h0, ShadingPass::Wireframe);
                    (tl, tr, bl)
                },
            );
            for idx in clash_hits {
                tris[idx].clash = true;
            }
            clash_triangles = tris.iter().filter(|t| t.clash).count();

            let (cu_center, cu_radius) = if clash_triangles > 0 {
                compute_bounds_center_radius(tris.iter().filter(|t| t.clash))
            } else {
                (center, radius * 0.62)
            };
            let c_br = build_camera(
                cu_center,
                cu_radius,
                Vec3::new(0.55, 0.30, 0.85),
                1.00,
                w1 as f32 / h1 as f32,
            );

            let s_br = draw(&tris, &c_br, w0, h0, ShadingPass::Clash);

            // Crisp 2px dark divider lines
            let div = [54, 60, 72, 255];
            for y in 0..height {
                for dx in 0..2 {
                    let x = w0.saturating_sub(1) + dx;
                    if x < width {
                        let off = ((y * width + x) * 4) as usize;
                        sheet[off..off + 4].copy_from_slice(&div);
                    }
                }
            }
            for dy in 0..2 {
                let y = h0.saturating_sub(1) + dy;
                if y < height {
                    for x in 0..width {
                        let off = ((y * width + x) * 4) as usize;
                        sheet[off..off + 4].copy_from_slice(&div);
                    }
                }
            }

            let combined_stats = RenderCullStats {
                input_tris: tris.len(),
                frustum_culled: s_tl.frustum_culled
                    + s_tr.frustum_culled
                    + s_bl.frustum_culled
                    + s_br.frustum_culled,
                backface_culled: s_tl.backface_culled
                    + s_tr.backface_culled
                    + s_bl.backface_culled
                    + s_br.backface_culled,
                projected_tris: s_tl.projected_tris
                    + s_tr.projected_tris
                    + s_bl.projected_tris
                    + s_br.projected_tris,
            };
            (sheet, combined_stats)
        }
    };

    write_deterministic_png(out_path, width, height, &rgba)?;

    Ok((
        RenderReport {
            width,
            height,
            clash_triangles,
            render_ms: t0.elapsed().as_secs_f64() * 1000.0,
        },
        stats,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_bytes_match_every_srgb_rounding_boundary() {
        let curve = DisplayCurve::get();
        let check = |x: f32| {
            assert_eq!(curve.byte(x), (linear_to_srgb(x) * 255.0).round() as u8, "{x}");
        };
        for &edge in &curve.next[..255] {
            assert!(edge.is_finite());
            for i in edge.to_bits() - 2..=edge.to_bits() + 2 {
                check(f32::from_bits(i));
            }
        }
        for i in 0..=65536 {
            check(i as f32 / 65536.0);
        }
        for x in [f32::NEG_INFINITY, -0.2, 0.0031308, 1.1, f32::INFINITY, f32::NAN] {
            check(x);
        }
    }

    #[test]
    fn bilinear_sampling_interpolates_smoothly() {
        let tex = DecodedTex {
            width: 2,
            height: 2,
            pot: true,
            w_mask: 1,
            h_mask: 1,
            albedo: vec![
                [0, 0, 0, 255],
                [255, 0, 0, 255],
                [0, 255, 0, 255],
                [255, 255, 255, 255],
            ],
            normal: vec![[128, 128, 255]; 4],
            orm: vec![[255, 128, 0]; 4],
        };
        // Exact texel center (0.25, 0.25) -> [0, 0, 0, 1]
        let c0 = sample_rgba_bilinear(&tex.albedo, tex.width, tex.height, 0.25, 0.25);
        assert!(c0[0].abs() < 1e-4 && c0[1].abs() < 1e-4);
        // Midpoint (0.5, 0.25) between texel (0,0) and (1,0) -> R = 0.5
        let cm = sample_rgba_bilinear(&tex.albedo, tex.width, tex.height, 0.5, 0.25);
        assert!((cm[0] - 0.5).abs() < 1e-4, "expected 0.5, got {}", cm[0]);
        assert!(cm[1].abs() < 1e-4);
    }

    #[test]
    fn studio_backdrop_and_clash_clay_stay_in_target_rgb_ranges() {
        for y in 0..360 {
            let bg = studio_backdrop_rgb(y, 360);
            for ch in 0..3 {
                assert!((212..=236).contains(&bg[ch]), "bg[{}]={}", ch, bg[ch]);
            }
        }
    }

    fn make_ccw_box_tris(offset: Vec3, mat_idx: usize) -> Vec<RenderTri> {
        let faces = [
            ([-0.5, -0.5, 0.5], [0.5, -0.5, 0.5], [0.5, 0.5, 0.5], [-0.5, 0.5, 0.5], [0.0, 0.0, 1.0]),
            ([0.5, -0.5, -0.5], [-0.5, -0.5, -0.5], [-0.5, 0.5, -0.5], [0.5, 0.5, -0.5], [0.0, 0.0, -1.0]),
            ([0.5, -0.5, 0.5], [0.5, -0.5, -0.5], [0.5, 0.5, -0.5], [0.5, 0.5, 0.5], [1.0, 0.0, 0.0]),
            ([-0.5, -0.5, -0.5], [-0.5, -0.5, 0.5], [-0.5, 0.5, 0.5], [-0.5, 0.5, -0.5], [-1.0, 0.0, 0.0]),
            ([-0.5, 0.5, 0.5], [0.5, 0.5, 0.5], [0.5, 0.5, -0.5], [-0.5, 0.5, -0.5], [0.0, 1.0, 0.0]),
            ([-0.5, -0.5, -0.5], [0.5, -0.5, -0.5], [0.5, -0.5, 0.5], [-0.5, -0.5, 0.5], [0.0, -1.0, 0.0]),
        ];
        let mut out = Vec::with_capacity(12);
        for (a, b, c, d, n) in faces {
            let va = Vec3::from_array(a) + offset;
            let vb = Vec3::from_array(b) + offset;
            let vc = Vec3::from_array(c) + offset;
            let vd = Vec3::from_array(d) + offset;
            let vn = Vec3::from_array(n);
            for pts in [[va, vb, vc], [va, vc, vd]] {
                out.push(RenderTri {
                    pos: pts,
                    nrm: [vn; 3],
                    uv: [Vec2::ZERO, Vec2::X, Vec2::ONE],
                    tan_idx: u32::MAX,
                    mat_idx: mat_idx as u32,
                    node_idx: 0,
                    clash: false,
                });
            }
        }
        out
    }

    #[test]
    fn frustum_and_backface_culling_work_across_passes() {
        let mut tris = make_ccw_box_tris(Vec3::ZERO, 0);
        // Add far off-frustum chunk of 64 tris
        for i in 0..64 {
            let off = Vec3::new(120.0 + i as f32 * 0.01, 0.0, 0.0);
            tris.extend(make_ccw_box_tris(off, 0));
        }
        let chunk_bounds = build_tri_chunk_bounds(&tris);
        let cam = build_camera(Vec3::ZERO, 0.9, Vec3::new(0.65, 0.42, 0.85), 0.90, 16.0 / 9.0);
        let mats = vec![MatEntry::default()];

        let (px_pbr, stats_pbr) = render_viewport(
            &tris,
            &[],
            &chunk_bounds,
            &mats,
            &[],
            &cam,
            160,
            90,
            ShadingPass::Pbr,
            true,
        );
        assert!(stats_pbr.frustum_culled >= 64 * 12, "expected off-screen tris frustum culled");
        assert!(stats_pbr.backface_culled > 0, "expected backfaces culled for opaque single-sided");
        assert!(stats_pbr.projected_tris > 0 && stats_pbr.projected_tris < 12);
        // Verify front faces actually drew non-backdrop pixels
        let non_bg = px_pbr
            .chunks_exact(4)
            .filter(|p| p[0] < 210 || p[1] < 210 || p[2] < 210)
            .count();
        assert!(non_bg > 100, "front faces must render visibly");

        // Wireframe must bypass backface culling
        let (_, stats_wf) = render_viewport(
            &tris,
            &[],
            &chunk_bounds,
            &mats,
            &[],
            &cam,
            160,
            90,
            ShadingPass::Wireframe,
            true,
        );
        assert_eq!(stats_wf.backface_culled, 0);

        // Double-sided material must bypass backface culling
        let mut mat_ds = MatEntry::default();
        mat_ds.double_sided = true;
        let (_, stats_ds) = render_viewport(
            &tris,
            &[],
            &chunk_bounds,
            &[mat_ds],
            &[],
            &cam,
            160,
            90,
            ShadingPass::Pbr,
            true,
        );
        assert_eq!(stats_ds.backface_culled, 0);
    }

    #[test]
    fn batched_tiles_match_a_full_pass_across_transparency_and_view_changes() {
        let mut tris = make_ccw_box_tris(Vec3::ZERO, 0);
        tris.extend(make_ccw_box_tris(Vec3::new(0.8, 0.2, 0.5), 1));
        tris.extend(make_ccw_box_tris(Vec3::new(-0.8, 0.1, 0.4), 2));
        let bounds = build_tri_chunk_bounds(&tris);
        let mut mats = vec![MatEntry::default(); 3];
        mats[1].alpha_mode = AlphaMode::Blend;
        mats[1].base_color[3] = 0.4;
        mats[2].alpha_mode = AlphaMode::Mask { cutoff: 0.5 };
        mats[2].base_color[3] = 0.3;

        // Force the next row of depth samples to span several batches. Reuse the
        // same buffers with different edge tiles, gaps and shading modes.
        let mut small = TileScratch { batch: 3, ..Default::default() };
        for (w, h, pass, ao) in [
            (317, 229, ShadingPass::Pbr, true),
            (191, 97, ShadingPass::Wireframe, false),
            (275, 199, ShadingPass::Clash, true),
        ] {
            let cam = build_camera(Vec3::ZERO, 1.5, Vec3::new(0.35, 0.4, 1.0), 0.8, w as f32 / h as f32);
            let stride = w + 7;
            let draw = |scratch: &mut TileScratch| {
                let mut out = vec![0xab; (stride * h * 4) as usize];
                render_viewport_into(
                    &tris, &[], &bounds, &mats, &[], &cam, w, h, pass, ao,
                    &mut out[12..], stride, scratch,
                );
                for row in out.chunks_exact((stride * 4) as usize) {
                    assert_eq!(&row[..12], &[0xab; 12]);
                    assert_eq!(&row[row.len() - 16..], &[0xab; 16]);
                }
                out
            };
            let reference = draw(&mut TileScratch { batch: usize::MAX, ..Default::default() });
            let actual = draw(&mut small);
            assert!(actual == reference, "tile boundary changed a pixel in {w}x{h}");
        }
    }

    #[test]
    fn viewport_ssao_has_no_tile_seams_and_darkens_concave_corner() {
        // Concave L-corner spanning x = 0 so it crosses x = 32..64 tile boundary in a 128x128 viewport
        let mut tris = Vec::new();
        // Floor quad at y = -0.25, z in [-1, 1], x in [-1.5, 1.5]
        let f_n = Vec3::Y;
        let p00 = Vec3::new(-1.5, -0.25, 1.0);
        let p10 = Vec3::new(1.5, -0.25, 1.0);
        let p11 = Vec3::new(1.5, -0.25, -0.5);
        let p01 = Vec3::new(-1.5, -0.25, -0.5);
        for pts in [[p00, p10, p11], [p00, p11, p01]] {
            tris.push(RenderTri {
                pos: pts,
                nrm: [f_n; 3],
                uv: [Vec2::ZERO; 3],
                tan_idx: u32::MAX,
                mat_idx: 0,
                node_idx: 0,
                clash: false,
            });
        }
        // Back wall at z = -0.5, y in [-0.25, 1.0], x in [-1.5, 1.5]
        let w_n = Vec3::Z;
        let w00 = Vec3::new(-1.5, -0.25, -0.5);
        let w10 = Vec3::new(1.5, -0.25, -0.5);
        let w11 = Vec3::new(1.5, 1.0, -0.5);
        let w01 = Vec3::new(-1.5, 1.0, -0.5);
        for pts in [[w00, w10, w11], [w00, w11, w01]] {
            tris.push(RenderTri {
                pos: pts,
                nrm: [w_n; 3],
                uv: [Vec2::ZERO; 3],
                tan_idx: u32::MAX,
                mat_idx: 0,
                node_idx: 1,
                clash: false,
            });
        }

        let chunk_bounds = build_tri_chunk_bounds(&tris);
        let cam = build_camera(Vec3::new(0.0, 0.25, 0.0), 1.4, Vec3::new(0.0, 0.55, 1.0), 0.75, 1.0);
        let mats = vec![MatEntry::default()];

        let (px_ssao, _) =
            render_viewport(&tris, &[], &chunk_bounds, &mats, &[], &cam, 128, 128, ShadingPass::Pbr, true);
        let (px_no_ssao, _) =
            render_viewport(&tris, &[], &chunk_bounds, &mats, &[], &cam, 128, 128, ShadingPass::Pbr, false);

        // Verify SSAO darkens the crease relative to no-SSAO
        let mut darkened_px = 0usize;
        for (a, b) in px_ssao.chunks_exact(4).zip(px_no_ssao.chunks_exact(4)) {
            if a[0] + 2 < b[0] {
                darkened_px += 1;
            }
        }
        assert!(darkened_px > 20, "SSAO must darken concave L-corner pixels (got {darkened_px})");

        // Verify zero horizontal seam across tile boundary x=31 vs x=32 along the crease
        let mut max_seam_jump = 0i32;
        for y in 40..90 {
            let i_left = ((y * 128 + 31) * 4) as usize;
            let i_right = ((y * 128 + 32) * 4) as usize;
            let diff = (px_ssao[i_left] as i32 - px_ssao[i_right] as i32).abs();
            max_seam_jump = max_seam_jump.max(diff);
        }
        assert!(max_seam_jump <= 6, "unexpected SSAO jump across x=31/32 tile seam: {max_seam_jump}");

        // Verify parallel tile-binning path (>2048 tris) produces deterministic output
        let mut many_tris = Vec::with_capacity(2400);
        for i in 0..200 {
            let x = ((i % 20) as f32 - 10.0) * 0.2;
            let z = ((i / 20) as f32 - 5.0) * 0.2;
            many_tris.extend(make_ccw_box_tris(Vec3::new(x, 0.0, z), 0));
        }
        let cb_many = build_tri_chunk_bounds(&many_tris);
        let cam_many = build_camera(Vec3::ZERO, 3.0, Vec3::new(0.65, 0.42, 0.85), 0.90, 1.0);
        let (run1, _) =
            render_viewport(&many_tris, &[], &cb_many, &mats, &[], &cam_many, 128, 128, ShadingPass::Pbr, true);
        let (run2, _) =
            render_viewport(&many_tris, &[], &cb_many, &mats, &[], &cam_many, 128, 128, ShadingPass::Pbr, true);
        assert_eq!(run1, run2);
    }
    #[test]
    fn shade_pbr_single_metallic_attenuation() {
        let lut = srgb_lut();
        let mut mat_half = MatEntry::default();
        mat_half.base_color = [1.0, 1.0, 1.0, 1.0];
        mat_half.base_lin = Vec3::ONE;
        mat_half.metallic = 0.5;
        mat_half.roughness = 1.0;

        let mut mat_dielectric = mat_half.clone();
        mat_dielectric.metallic = 0.0;

        let c_half = shade_pbr(
            Vec3::ZERO,
            Vec3::new(0.0, 0.0, 1.0),
            Vec2::ZERO,
            Vec4::new(1.0, 0.0, 0.0, 1.0),
            Vec3::new(0.0, 0.0, 2.0),
            &mat_half,
            &[],
            &lut,
            1.0,
        );
        let c_diel = shade_pbr(
            Vec3::ZERO,
            Vec3::new(0.0, 0.0, 1.0),
            Vec2::ZERO,
            Vec4::new(1.0, 0.0, 0.0, 1.0),
            Vec3::new(0.0, 0.0, 2.0),
            &mat_dielectric,
            &[],
            &lut,
            1.0,
        );
        // 206 with one (1 - metallic), 199 when it is applied twice
        assert!(
            c_half[0] >= 203,
            "semi-metallic linear diffuse must not be over-darkened by (1-m)^2: half={c_half:?} diel={c_diel:?}"
        );
    }

    #[test]
    fn bilinear_sanitizes_non_finite_uvs_for_rgb_and_alpha_cutout() {
        let tex = DecodedTex {
            width: 2,
            height: 2,
            pot: true,
            w_mask: 1,
            h_mask: 1,
            albedo: vec![[200, 100, 50, 0]; 4],
            normal: vec![[128, 128, 255]; 4],
            orm: vec![[255, 128, 0]; 4],
        };
        let lut = srgb_lut();
        let a_nan = tex.sample_alpha_bilinear(f32::NAN, f32::INFINITY);
        assert!(a_nan.is_finite() && a_nan == 0.0, "NaN/Inf UV alpha must sanitize to finite 0.0, got {a_nan}");
        let (alb, a, nrm, orm) = tex.sample_all_bilinear(f32::NAN, f32::NEG_INFINITY, &lut);
        assert!(alb.is_finite() && alb.x > 0.0, "NaN UV albedo must not poison to NaN/black: {alb:?}");
        assert!(a.is_finite() && a == 0.0);
        assert!(nrm.iter().all(|v| v.is_finite()));
        assert!(orm.iter().all(|v| v.is_finite()));
    }


    #[test]
    fn sheet2x2_one_pixel_is_refused_not_a_panic() {
        let view = ExportSceneView {
            attached: None,
            materials: Vec::new(),
            textures: Vec::new(),
            meshes: Vec::new(),
            nodes: Vec::new(),
            skeletons: Vec::new(),
            clips: Vec::new(),
        };
        let out = std::env::temp_dir().join(format!("reze_sheet_1x1_{}.png", std::process::id()));
        assert!(render_preview(&view, &out, 1, 1, None, None, RenderMode::Sheet2x2).is_err());
        let _ = std::fs::remove_file(&out);
    }
}
