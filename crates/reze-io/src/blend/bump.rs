//! Approximate a Blender height field with a tangent-space normal texture.
//! The same height difference changes the normal more on a smaller surface.
use std::collections::HashMap;
use std::io::{Cursor, Write};

use anyhow::{ensure, Context, Result};
use glam::{DMat2, DMat3, DVec2, DVec3, Mat2, Vec2, Vec3};
use png::{BitDepth, ColorType};

use super::scalar::{lookup, Component, Lookup, Values};
use super::{
    color::png_reader, constant, file::At, image_source, normal_scale, sampler, socket, source,
    texture_mapping, Inputs, Picture, Reader, Role, Space,
};
use crate::Prim;

mod resize;
mod wrap;
use wrap::Wrap;

pub(super) struct Bump {
    picture: Picture,
    wrap: Wrap,
    seams: wrap::Seams,
    space: Space,
    component: Component,
    strength: f32,
    distance: f32,
    base: Option<Layer>,
    metric: Metric,
}

#[derive(Clone, Copy)]
struct Layer {
    image: usize,
    strength: f32,
}

fn filtered(texture: &At) -> bool {
    texture
        .ptr("storage")
        .is_none_or(|s| s.i("interpolation") == 0 && matches!(s.i("extension"), 0 | 1 | 3))
}

impl<'a> Reader<'a> {
    /// Keep the direct Normal Map path for a disabled Bump or an incompatible
    /// height lookup. Defer a compatible bake until the mesh gives its UV scale.
    pub(super) fn normal_input(
        &mut self,
        links: &Inputs<'a>,
        input: At<'a>,
        material: &str,
    ) -> Option<At<'a>> {
        let Some((node, link)) = source(links, input.address_of()) else {
            return Some(input);
        };
        if node.str("idname") != "ShaderNodeBump"
            || node.i("flag") & 512 != 0
            || link
                .ptr("fromsock")
                .is_none_or(|s| s.str("identifier") != "Normal")
        {
            return Some(input);
        }
        let base = socket(&node, "Normal").filter(|s| links.sockets.contains_key(&s.address_of()));
        let disabled = ["Strength", "Distance"]
            .iter()
            .any(|name| socket(&node, name).and_then(|s| constant(links, s)) == Some(0.));
        if disabled {
            return base;
        }
        match self.bump(links, node, base, material) {
            Some(b) if b.distance == 0. => base,
            Some(b) => {
                self.bumps.insert(self.model.materials.len(), b);
                None
            }
            None if base.is_some() => {
                self.lost.add(
                    "unsupported Bump settings or incompatible textures keep the Normal input",
                    material,
                );
                base
            }
            None => Some(input),
        }
    }

    fn bump(
        &mut self,
        links: &Inputs<'a>,
        node: At<'a>,
        base: Option<At<'a>>,
        material: &str,
    ) -> Option<Bump> {
        let strength = constant(links, socket(&node, "Strength")?)?;
        let distance = constant(links, socket(&node, "Distance")?)?;
        if !(0.0..=1.0).contains(&strength) || distance < 0.0 {
            return None;
        }
        let distance = match node.i("custom1") {
            0 => distance,
            1 => -distance,
            _ => return None,
        };
        let height = socket(&node, "Height")?.address_of();
        let Lookup {
            texture,
            component,
            factor,
        } = lookup(links, height)?;
        // Height can be multiplied by any fixed, signed gain. Fold it into
        // the physical distance before deriving the UV-space gradient.
        let distance = distance * factor;
        if !filtered(&texture) {
            return None;
        }
        let (tex_coord, transform) = texture_mapping(links, &texture).ok()?;
        let image = texture.ptr("id")?;
        if image.i("alpha_mode") == 1 {
            return None;
        }
        let space = if component == Component::Alpha {
            Space::Linear
        } else {
            Space::source(&image)?
        };
        let picture = Picture {
            tex_coord,
            transform,
            sampler: sampler(&texture, &mut self.lost, material),
            index: self.image(&image, material)?,
        };
        let base = if let Some(input) = base {
            let at = input.address_of();
            let (normal, _) = source(links, at)?;
            if normal.str("idname") != "ShaderNodeNormalMap" {
                return None;
            }
            let strength = normal_scale(links, at)?;
            let color = socket(&normal, "Color")?;
            let map = image_source(links, color.address_of(), "Color")?;
            let image = map.ptr("id")?;
            if !filtered(&map)
                || Space::source(&image)? != Space::Linear
                || image.i("alpha_mode") == 1
                || texture_mapping(links, &map).ok()? != (tex_coord, transform)
                || sampler(&map, &mut self.lost, material) != picture.sampler
            {
                return None;
            }
            Some(Layer {
                image: self.image(&image, material)?,
                strength,
            })
        } else {
            None
        };
        Some(Bump {
            wrap: Wrap::new(&picture),
            seams: wrap::Seams::default(),
            picture,
            space,
            component,
            strength,
            distance,
            base,
            metric: Metric::default(),
        })
    }

    pub(super) fn bake_bumps(&mut self, unit: f64) {
        // Accumulate the squared world scale once per shared mesh. Repeated
        // placements must not multiply the number of triangle visits.
        let mut scales = vec![(DMat3::ZERO, 0usize, false); self.model.meshes.len()];
        for (mesh, world) in self.model.placed() {
            let linear = DMat3::from_mat4(world);
            let g = linear.transpose() * linear;
            let (sum, count, varies) = &mut scales[mesh];
            if *count > 0 && !g.abs_diff_eq(*sum * (1.0 / *count as f64), 1e-5) {
                *varies = true;
            }
            *sum += g;
            *count += 1;
        }
        for (mesh, (sum, count, varies)) in self.model.meshes.iter().zip(scales) {
            if count == 0 {
                continue;
            }
            let gram = sum * (1.0 / count as f64);
            for prim in &mesh.prims {
                if let Some(b) = prim.material.and_then(|id| self.bumps.get_mut(&id)) {
                    b.metric.varies |= varies;
                    b.metric.include(prim, b.picture.tex_coord, gram);
                    b.wrap.include(prim, &b.picture, &mut b.seams);
                }
            }
        }
        let mut cache = HashMap::new();
        for (id, m) in self.model.materials.iter_mut().enumerate() {
            let Some(b) = self.bumps.remove(&id) else {
                continue;
            };
            let gradient = b.gradient(unit);
            if gradient.is_none() {
                self.lost.add("Bump needs UVs spanning a surface", &m.name);
            } else if b.metric.varies {
                self.lost.add(
                    "Bump uses average UV spacing on stretched or differently scaled surfaces",
                    &m.name,
                );
            }
            let mut picture = b.picture;
            let source = &self.model.images[picture.index];
            let layer = b
                .base
                .map(|l| (self.model.images[l.image].data.as_slice(), l.strength));
            let wrap = b.wrap.bounded(b.seams, &source.data, layer.map(|l| l.0));
            let index = gradient.and_then(|gradient| {
                let key = (
                    picture.index,
                    b.component,
                    b.space,
                    b.strength.to_bits(),
                    gradient.to_cols_array().map(f32::to_bits),
                    wrap,
                    b.base.map(|l| (l.image, l.strength.to_bits())),
                );
                match cache.entry(key).or_insert_with(|| {
                    let data = normals(
                        &source.data,
                        b.space,
                        b.component,
                        gradient,
                        b.strength,
                        wrap,
                        layer,
                    )
                    .map_err(|e| e.to_string())?;
                    let name = format!("{}.normal-{id}.png", source.name);
                    Ok::<_, String>(self.pictures.generated(name, data))
                }) {
                    Ok(i) => Some(*i),
                    Err(e) => {
                        self.lost.add(
                            format!("Bump height texture could not be converted ({e})"),
                            &m.name,
                        );
                        None
                    }
                }
            });
            if let Some(index) = index {
                picture.index = index;
                if wrap != b.wrap {
                    self.lost.add(
                        "Bump normals fitted to the current mirrored UV coverage",
                        &m.name,
                    );
                }
                wrap.adjust(&mut picture);
            } else if let Some(base) = b.base {
                // No conversion was published. The original linear normal
                // uses the same UVs, sampler and mapping as the height.
                picture.index = self.pictures.original(base.image);
                m.normal_scale = base.strength;
            } else {
                continue;
            }
            let mut settings = std::mem::take(&mut m.texture_settings).into_vec();
            m.normal_texture = Some(picture.bind(&mut settings, Role::Normal));
            m.texture_settings = settings.into_boxed_slice();
        }
    }
}

#[derive(Default)]
struct Metric {
    sum: DVec3,
    area: f64,
    varies: bool,
}

impl Metric {
    fn include(&mut self, p: &Prim, layer: u32, gram: DMat3) {
        let uv = if layer == 0 { &p.uvs } else { &p.uvs1 };
        if uv.is_empty() {
            return;
        }
        for t in p.indices.chunks_exact(3) {
            let [a, b, c] = [t[0], t[1], t[2]].map(|i| i as usize);
            let point = |i| Vec3::from_array(p.positions[i]).as_dvec3();
            let coord = |i| Vec2::from_array(uv[i]).as_dvec2() * DVec2::new(1., -1.);
            let (s, t) = (coord(b) - coord(a), coord(c) - coord(a));
            let det = s.perp_dot(t);
            if det == 0. {
                continue;
            }
            let (e, f) = (point(b) - point(a), point(c) - point(a));
            let u = (e * t.y - f * s.y) / det;
            let v = (f * s.x - e * t.x) / det;
            // World-space dP/du and dP/dv in an orthonormal tangent frame
            // have columns (a,0), (b,c). Use their inverse transpose on dh.
            let a = u.dot(gram * u).sqrt();
            let b = u.dot(gram * v) / a;
            let c = (v.dot(gram * v) - b * b).sqrt();
            let inverse = DVec3::new(1. / a, -b / (a * c), 1. / c);
            let area = det.abs() * a * c;
            if !inverse.is_finite() || !area.is_finite() || area <= 0. {
                continue;
            }
            if self.area > 0.
                && !(self.sum / self.area).abs_diff_eq(inverse, 0.01 * inverse.length())
            {
                self.varies = true;
            }
            self.sum += inverse * area;
            self.area += area;
        }
    }
}

impl Bump {
    fn gradient(&self, unit: f64) -> Option<Mat2> {
        if self.metric.area <= 0.0 {
            return None;
        }
        let d = self.metric.sum / self.metric.area;
        let mut g = DMat2::from_cols(DVec2::new(d.x, d.y), DVec2::new(0., d.z));
        if let Some(t) = self.picture.transform {
            // d(height)/d(UV) uses the transpose of the image mapping.
            g *= DMat2::from_diagonal(Vec2::from_array(t.scale).as_dvec2())
                * DMat2::from_angle(-f64::from(t.rotation));
        }
        let g = (g * (-f64::from(self.distance) * unit)).as_mat2();
        g.is_finite().then_some(g)
    }
}

/// Keep the center row while the height stencil reads two rows ahead. When
/// height comes from the normal map's alpha, share its decoded scanlines.
struct BaseRows<'a> {
    reader: Option<png::Reader<Cursor<&'a [u8]>>>,
    rows: [Vec<Vec3>; 3],
    resize: Option<resize::Grid<Vec3>>,
    target: (u32, u32),
    kind: ColorType,
    depth: BitDepth,
    strength: f32,
}

impl<'a> BaseRows<'a> {
    fn new(
        (data, strength): (&'a [u8], f32),
        bytes: &[u8],
        height: &png::Reader<Cursor<&[u8]>>,
        wrap: Wrap,
    ) -> Result<Self> {
        let reader = (!std::ptr::eq(data, bytes))
            .then(|| png_reader(data))
            .transpose()?;
        let source = reader.as_ref().unwrap_or(height);
        let from = source.info().size();
        let to = (
            from.0.max(height.info().width),
            from.1.max(height.info().height),
        );
        let (kind, depth) = source.output_color_type();
        ensure!(
            matches!(kind, ColorType::Rgb | ColorType::Rgba),
            "expected RGB tangent normals"
        );
        // Crossed dimensions can imply a much larger output than either input.
        let wide = depth == BitDepth::Sixteen || height.output_color_type().1 == BitDepth::Sixteen;
        wrap.output(to.0 as usize, to.1 as usize, if wide { 2 } else { 1 })?;
        let resize = (from != to)
            .then(|| resize::Grid::new(data, from, to, wrap, unpack_normals(kind, depth)))
            .transpose()?;
        let rows = std::array::from_fn(|_| vec![Vec3::ZERO; to.0 as usize]);
        Ok(Self {
            reader,
            rows,
            resize,
            target: to,
            kind,
            depth,
            strength,
        })
    }

    fn read(&mut self, y: usize, shared: &[u8]) -> Result<usize> {
        let out = &mut self.rows[y % 3];
        let strength = self.strength;
        let normal = |v: Vec3| {
            (v * strength + Vec3::Z * ((1. - strength) * v.length())).normalize_or(Vec3::Z)
        };
        let period = if let Some(grid) = &mut self.resize {
            let reader = self
                .reader
                .as_mut()
                .context("missing separate normal image")?;
            let (span, samples) = grid.row(reader, y, unpack_normals(self.kind, self.depth))?;
            // Blender filters the raw image before applying Normal Map strength.
            resize::fill(
                out,
                span,
                samples.map(|p| {
                    let top = p.top[0].lerp(p.top[1], p.u);
                    let bottom = p.bottom[0].lerp(p.bottom[1], p.u);
                    normal(top.lerp(bottom, p.v))
                }),
            );
            span
        } else {
            let next;
            let data = if let Some(reader) = &mut self.reader {
                next = reader.next_row()?.context("missing normal row")?;
                next.data()
            } else {
                shared
            };
            let span = resize::span(data, out.len(), out.len());
            resize::fill(
                out,
                span,
                normal_values(data, self.kind, self.depth).map(normal),
            );
            span
        };
        Ok(period)
    }
}

fn unpack_normals(kind: ColorType, depth: BitDepth) -> impl Fn(&[u8], &mut [Vec3]) {
    move |data, out| {
        for (n, v) in out.iter_mut().zip(normal_values(data, kind, depth)) {
            *n = v;
        }
    }
}

fn normal_values(data: &[u8], kind: ColorType, depth: BitDepth) -> impl Iterator<Item = Vec3> + '_ {
    let wide = depth == BitDepth::Sixteen;
    let stride = kind.samples() * if wide { 2 } else { 1 };
    data.chunks_exact(stride).map(move |p| {
        let sample = |i: usize| {
            if wide {
                u16::from_be_bytes([p[2 * i], p[2 * i + 1]]) as f32 * (2. / 65535.) - 1.
            } else {
                p[i] as f32 * (2. / 255.) - 1.
            }
        };
        Vec3::new(sample(0), sample(1), sample(2))
    })
}

/// A centered derivative cancels alternating texels. For a two-texel
/// weave on a linear ramp, the near and far slopes agree and the outer
/// samples average to the center. Recover the odd/even contrast only
/// where it dominates both errors, tapering to zero at a 3:1 ratio.
#[inline]
fn slope12(a: f32, b: f32, c: f32, d: f32, e: f32) -> f32 {
    let near = d - b;
    let far = e - a;
    let centered = 8. * near - far;
    let contrast = 0.5 * (b + d) - c;
    let mismatch = (near - 0.5 * far).abs() + (0.5 * (a + e) - c).abs();
    let alternating = contrast.abs() - 3. * mismatch;
    if alternating > 0. {
        centered + 12. * alternating.copysign(contrast)
    } else {
        centered
    }
}

fn shade_columns(
    line: &mut [u8],
    stride: usize,
    period: usize,
    mut pixel: impl FnMut(usize, &mut [u8]),
) {
    let width = line.len() / stride;
    // The outer two samples on each side see their own padded neighbors.
    let end = if period + 4 < width {
        period + 2
    } else {
        width
    };
    for (x, p) in (0..end).zip(line.chunks_exact_mut(stride)) {
        pixel(x, p);
    }
    if end < width {
        let (middle, edge) = line.split_at_mut((width - 2) * stride);
        let (seed, rest) = middle.split_at_mut(end * stride);
        let tile = &seed[2 * stride..];
        for block in rest.chunks_mut(tile.len()) {
            block.copy_from_slice(&tile[..block.len()]);
        }
        for (x, p) in (width - 2..width).zip(edge.chunks_exact_mut(stride)) {
            pixel(x, p);
        }
    }
}

fn normals(
    bytes: &[u8],
    space: Space,
    component: Component,
    gradient: Mat2,
    strength: f32,
    wrap: Wrap,
    base: Option<(&[u8], f32)>,
) -> Result<Vec<u8>> {
    let mut reader = png_reader(bytes)?;
    let (width, height) = reader.info().size();
    let (kind, depth) = reader.output_color_type();
    let samples = Values::new(kind, depth, space, component)?;
    let mut base = base
        .map(|v| BaseRows::new(v, bytes, &reader, wrap))
        .transpose()?;
    let depth = if base.as_ref().is_some_and(|b| b.depth == BitDepth::Sixteen) {
        BitDepth::Sixteen
    } else {
        depth
    };
    let stride = match depth {
        BitDepth::Eight => 1,
        BitDepth::Sixteen => 2,
        _ => anyhow::bail!("unsupported height depth"),
    };
    let target = base.as_ref().map_or((width, height), |b| b.target);
    let (w, h) = (target.0 as usize, target.1 as usize);
    let (out_w, out_h) = wrap.output(w, h, stride)?;
    let unpack = |data: &[u8], row: &mut [f32]| {
        for (v, sample) in row.iter_mut().zip(samples.row(data)) {
            *v = sample;
        }
    };
    let mut finer = if target != (width, height) {
        let grid = resize::Grid::new(bytes, (width, height), target, wrap, unpack)?;
        Some((grid, vec![Vec2::ZERO; w]))
    } else {
        None
    };
    let repeat = wrap == Wrap::Repeat && finer.is_none();
    let max = if stride == 1 { 255 } else { 65535 };
    let heights = |data: &[u8], row: &mut [f32]| {
        let span = resize::span(data, w, w);
        resize::fill(&mut row[2..w + 2], span, samples.row(data));
        // Pad each row once. This keeps wrap arithmetic out of the pixel loop.
        for dst in [0, 1, w + 2, w + 3] {
            let x = dst as i32 - 2;
            row[dst] = row[wrap.sample(x, w) + 2];
        }
        span
    };
    // Both input widths share a destination. All exact spans divide it
    // by powers of two, so their maximum is a shared repeat. Keep the
    // largest seen so far, including padding rows and future neighbors.
    let mut period = 0;
    // Repeat needs the bottom rows before the first output row. A streaming
    // prepass avoids allocating a full high-resolution floating-point image.
    let mut edges = [vec![], vec![], vec![], vec![]];
    if repeat {
        let mut pre = png_reader(bytes)?;
        for y in 0..h {
            let data = pre.next_row()?.context("missing PNG row")?;
            for (i, at) in [-2, -1, h as i32, h as i32 + 1].into_iter().enumerate() {
                if at.rem_euclid(h as i32) as usize == y {
                    edges[i].resize(w + 4, 0.);
                    period = period.max(heights(data.data(), &mut edges[i]));
                }
            }
        }
    }
    let mut out = vec![];
    let mut encoder = png::Encoder::new(&mut out, out_w as u32, out_h as u32);
    encoder.set_color(ColorType::Rgb);
    encoder.set_depth(depth);
    encoder.set_deflate_compression(png::DeflateCompression::Level(3));
    encoder.set_filter(png::Filter::Sub);
    let mut writer = encoder.write_header()?;
    let mut stream = writer.stream_writer_with_size(64 << 10)?;
    let mut rows = vec![vec![0.; w + 4]; 5];
    let mut line = vec![0; out_w * 3 * stride];
    // PNG writes top down. Only a material crossing a mirrored V boundary
    // needs reflected lines in reverse order. This is at most half the
    // bounded output and stores encoded samples, not float normals.
    let cols = wrap.span(0, w);
    if cols.len() != w {
        period = w;
    }
    let source_rows = wrap.span(1, h);
    let mut reflected = Vec::new();
    if out_h > source_rows.len() {
        let size = source_rows.len() * line.len();
        reflected.try_reserve_exact(size)?;
        reflected.resize(size, 0u8);
    }
    // A PNG scanline advances down, opposite to Blender's positive V.
    // Convert slopes per source texel, even on a finer output grid.
    let divisor = if finer.is_some() { 1. } else { 12. };
    let step = gradient
        * Mat2::from_diagonal(wrap.sign() * Vec2::new(width as f32, -(height as f32)) / divisor);
    ensure!(
        step.to_cols_array().iter().all(|x| x.abs() < 1e16),
        "nonfinite height gradient"
    );
    for y in 0..h + 2 {
        if y < h {
            let next;
            let raw = if finer.is_none() {
                next = reader.next_row()?.context("missing PNG row")?;
                period = period.max(heights(next.data(), &mut rows[y % 5]));
                next.data()
            } else {
                &[][..]
            };
            if let Some(layer) = &mut base {
                period = period.max(layer.read(y, raw)?);
            }
        }
        if y < 2 {
            continue;
        }
        if let Some((grid, slopes)) = &mut finer {
            // Differentiate the source's bilinear height at each destination
            // center, before perturbing the high-resolution tangent normal.
            let (span, samples) = grid.row(&mut reader, y - 2, unpack)?;
            period = period.max(span);
            resize::fill(
                slopes,
                span,
                samples.map(|p| {
                    let [a, b] = p.top;
                    let [c, d] = p.bottom;
                    Vec2::new(
                        (b - a) * (1. - p.v) + (d - c) * p.v,
                        (c - a) * (1. - p.u) + (d - b) * p.u,
                    )
                }),
            );
        }
        if !source_rows.contains(&(y - 2)) {
            continue;
        }
        let at = |i: i32| -> &[f32] {
            if repeat && i < 0 {
                &edges[(i + 2) as usize]
            } else if repeat && i >= h as i32 {
                &edges[2 + i as usize - h]
            } else {
                &rows[wrap.sample(i, h) % 5]
            }
        };
        let [a, b, c, d, e] = [-4, -3, -2, -1, 0].map(|i| at(y as i32 + i));
        let tangent = base
            .as_ref()
            .map_or(&[][..], |b| b.rows[(y - 2) % 3].as_slice());
        let draw = |line: &mut [u8], step: Mat2| {
            let pixel = |column: usize, p: &mut [u8], step: Mat2| {
                let x = column + 2;
                let slope = step
                    * if let Some((_, slopes)) = &finer {
                        slopes[column]
                    } else {
                        let dx = slope12(c[x - 2], c[x - 1], c[x], c[x + 1], c[x + 2]);
                        let dy = slope12(a[x], b[x], c[x], d[x], e[x]);
                        Vec2::new(dx, dy)
                    };
                let normal = if let Some(&n) = tangent.get(x - 2) {
                    // Blender perturbs in the tangent plane of the incoming
                    // normal. For orthonormal surface derivatives X,Y the two
                    // cross products Y×N and N×X give this projected gradient.
                    let g = (slope * n.z).extend(-slope.dot(n.truncate()));
                    let perturbed = n * n.z.abs() + g * n.z.signum();
                    (perturbed * strength + n * ((1. - strength) * perturbed.length()))
                        .normalize_or(n)
                } else {
                    let n = slope.extend(1.);
                    // Blend Z with the unit perturbed normal. Multiplying both
                    // terms by |n| lets us normalize just once after the blend.
                    (n * strength + Vec3::Z * ((1. - strength) * n.length())).normalize()
                };
                let encoded = (normal + Vec3::ONE) * (0.5 * max as f32) + Vec3::splat(0.5);
                if stride == 1 {
                    p.copy_from_slice(&encoded.to_array().map(|v| v as u8));
                } else {
                    for (v, channel) in encoded.to_array().into_iter().zip(p.chunks_exact_mut(2)) {
                        channel.copy_from_slice(&(v as u16).to_be_bytes());
                    }
                }
            };
            // Flip the gradient basis once per reflected half instead of
            // computing a tile and a sign at every pixel of a plain image.
            let (first, second) = line.split_at_mut(cols.len() * 3 * stride);
            shade_columns(first, 3 * stride, period, |x, p| {
                pixel(cols.start + x, p, step)
            });
            if !second.is_empty() {
                let mirror = Mat2::from_cols(-step.x_axis, step.y_axis);
                shade_columns(second, 3 * stride, period, |x, p| {
                    pixel(cols.end - 1 - x, p, mirror)
                });
            }
        };
        draw(&mut line, step);
        stream.write_all(&line)?;
        if !reflected.is_empty() {
            let at = (source_rows.end + 1 - y) * line.len();
            draw(
                &mut reflected[at..at + line.len()],
                Mat2::from_cols(step.x_axis, -step.y_axis),
            );
        }
    }
    stream.write_all(&reflected)?;
    reader.finish()?;
    if let Some(mut reader) = base.and_then(|b| b.reader) {
        reader.finish()?;
    }
    stream.finish()?;
    writer.finish()?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn height(w: u32, h: u32, kind: ColorType, depth: BitDepth, values: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut writer = png::Encoder::new(&mut bytes, w, h);
        writer.set_color(kind);
        writer.set_depth(depth);
        writer
            .write_header()
            .unwrap()
            .write_image_data(values)
            .unwrap();
        bytes
    }

    fn pixels(bytes: &[u8]) -> Vec<u8> {
        let mut reader = png::Decoder::new(Cursor::new(bytes)).read_info().unwrap();
        let mut out = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut out).unwrap();
        assert_eq!(info.color_type, ColorType::Rgb);
        out
    }

    #[test]
    fn height_ramp_uses_positive_v_upward_and_blends_unit_normals() {
        let ramp: Vec<_> = (0..49)
            .map(|i| 32 + 8 * (i % 7) + 16 * (6 - i / 7))
            .collect();
        let image = height(7, 7, ColorType::Grayscale, BitDepth::Eight, &ramp);
        for (sign, strength) in [(1., 1.), (-1., 1.), (1., 0.25)] {
            let result = normals(
                &image,
                Space::Linear,
                Component::Luminance,
                Mat2::IDENTITY * (-sign),
                strength,
                Wrap::Repeat,
                None,
            )
            .unwrap();
            let values = pixels(&result);
            let slope = Vec3::new(-56. * sign, -112. * sign, 255.).normalize();
            let expected = Vec3::Z.lerp(slope, strength).normalize();
            let encoded = expected
                .to_array()
                .map(|v| ((v + 1.) * 127.5).round() as u8);
            assert_eq!(&values[72..75], &encoded);
        }
    }

    #[test]
    fn adjacent_alternating_texels_retain_relief_in_both_axes() {
        for (w, h, axis) in [(8, 1, 0), (1, 8, 1)] {
            let image = height(
                w,
                h,
                ColorType::Grayscale,
                BitDepth::Eight,
                &[0, 255, 0, 255, 0, 255, 0, 255],
            );
            for repeat in [false, true] {
                let result = normals(
                    &image,
                    Space::Linear,
                    Component::Luminance,
                    -Mat2::IDENTITY,
                    1.,
                    if repeat { Wrap::Repeat } else { Wrap::Extend },
                    None,
                )
                .unwrap();
                let normal = pixels(&result);
                for i in if repeat { 0..8 } else { 2..6 } {
                    let tilt = normal[3 * i + axis];
                    if (i + axis) % 2 == 0 {
                        assert!(tilt < 32, "{normal:?}");
                    } else {
                        assert!(tilt > 223, "{normal:?}");
                    }
                    assert_eq!(normal[3 * i + 1 - axis], 128);
                }
            }
        }
    }

    #[test]
    fn alternating_relief_on_a_ramp_keeps_both_slopes() {
        // Linear background of 1/16 per texel with an alternating thread
        // of 1/4 on top. Test both phases and either ramp direction.
        for ramp in [0.0625, -0.0625] {
            for thread in [0.25, -0.25] {
                let [a, b, c, d, e] = [-2, -1, 0, 1, 2]
                    .map(|i| 0.5 + i as f32 * ramp + if i % 2 == 0 { 0. } else { thread });
                assert_eq!(slope12(a, b, c, d, e), 12. * (ramp + thread));
            }
        }
        // A displaced fifth sample breaks the alternating pattern.
        let [a, b, c, d, e] = [0.125, 0.625, 0.125, 0.75, 0.5];
        assert_eq!(slope12(a, b, c, d, e), 8. * (d - b) - (e - a));
    }

    #[test]
    fn smooth_waves_and_sharp_steps_keep_the_centered_slope() {
        for period in [4., 8., 32.] {
            for offset in 0..16 {
                let [a, b, c, d, e] = [-2., -1., 0., 1., 2.]
                    .map(|x| ((x + offset as f32 / 16.) * std::f32::consts::TAU / period).sin());
                let centered = 8. * (d - b) - (e - a);
                assert!((slope12(a, b, c, d, e) - centered).abs() < 1e-5);
            }
        }
        for edge in 0..=5 {
            let [a, b, c, d, e] = [0, 1, 2, 3, 4].map(|i| if i < edge { 0. } else { 1. });
            assert_eq!(slope12(a, b, c, d, e), 8. * (d - b) - (e - a));
        }
    }

    #[test]
    fn repeat_samples_the_opposite_edge_and_extend_clamps() {
        for (w, h, component) in [(5, 1, 0), (1, 5, 1)] {
            let image = height(
                w,
                h,
                ColorType::Grayscale,
                BitDepth::Eight,
                &[0, 0, 0, 0, 255],
            );
            for repeat in [false, true] {
                let result = normals(
                    &image,
                    Space::Linear,
                    Component::Luminance,
                    -Mat2::IDENTITY,
                    1.,
                    if repeat { Wrap::Repeat } else { Wrap::Extend },
                    None,
                )
                .unwrap();
                let values = pixels(&result);
                assert_eq!(values[1 - component], 128);
                if repeat {
                    assert!(if component == 0 {
                        values[0] > 240
                    } else {
                        values[1] < 16
                    });
                } else {
                    assert_eq!(values[component], 128);
                }
            }
        }
    }

    #[test]
    fn sixteen_bit_alpha_is_a_linear_height_and_truncated_images_fail() {
        let values: Vec<_> = (0..5u16)
            .flat_map(|i| [32768u16, 1000 + 4 * i])
            .flat_map(u16::to_be_bytes)
            .collect();
        let image = height(5, 1, ColorType::GrayscaleAlpha, BitDepth::Sixteen, &values);
        let result = normals(
            &image,
            Space::Srgb,
            Component::Alpha,
            -Mat2::IDENTITY,
            1.,
            Wrap::Repeat,
            None,
        )
        .unwrap();
        let values = pixels(&result);
        assert_eq!(values.len(), 30);
        let x = u16::from_be_bytes([values[12], values[13]]);
        assert_eq!(x, 32758);
        assert!(normals(
            &image[..image.len() / 2],
            Space::Linear,
            Component::Alpha,
            Mat2::IDENTITY,
            1.,
            Wrap::Repeat,
            None
        )
        .is_err());
    }

    #[test]
    fn shared_rgba_rows_and_separate_map_lookups_agree() {
        let samples: Vec<_> = (0..35u8)
            .flat_map(|i| [100 + i, 140 + i, 245, 7 * i])
            .collect();
        let packed = height(5, 7, ColorType::Rgba, BitDepth::Eight, &samples);
        let alpha = height(
            5,
            7,
            ColorType::Grayscale,
            BitDepth::Eight,
            &(0..35u8).map(|i| 7 * i).collect::<Vec<_>>(),
        );
        let map = height(
            5,
            7,
            ColorType::Rgb,
            BitDepth::Eight,
            &samples
                .chunks_exact(4)
                .flat_map(|p| p[..3].iter().copied())
                .collect::<Vec<_>>(),
        );
        for repeat in [false, true] {
            let bake = |image: &[u8], component, base: &[u8]| {
                normals(
                    image,
                    Space::Linear,
                    component,
                    -Mat2::IDENTITY,
                    0.8,
                    if repeat { Wrap::Repeat } else { Wrap::Extend },
                    Some((base, 0.6)),
                )
            };
            let shared = bake(&packed, Component::Alpha, &packed).unwrap();
            let separate = bake(&alpha, Component::Luminance, &map).unwrap();
            assert_eq!(pixels(&shared), pixels(&separate));
            assert!(bake(&alpha, Component::Luminance, &map[..map.len() / 2]).is_err());
        }
    }

    #[test]
    fn smaller_normal_maps_interpolate_between_texel_centers_before_strength() {
        let map = |values: &[u8]| {
            let pixels: Vec<_> = values
                .iter()
                .flat_map(|&v| values.iter().flat_map(move |&u| [u, v, 230]))
                .collect();
            height(
                values.len() as u32,
                values.len() as u32,
                ColorType::Rgb,
                BitDepth::Eight,
                &pixels,
            )
        };
        let small = map(&[64, 192]);
        let src = height(
            4,
            4,
            ColorType::Grayscale,
            BitDepth::Eight,
            &[0, 16, 64, 128].repeat(4),
        );
        for wrap in [
            Wrap::Repeat,
            Wrap::Extend,
            Wrap::Mirror {
                tiles: [1; 2],
                shear: false,
            },
        ] {
            let expanded = if wrap == Wrap::Repeat {
                map(&[96, 96, 160, 160])
            } else {
                map(&[64, 96, 160, 192])
            };
            let bake = |input: &[u8]| {
                normals(
                    &src,
                    Space::Linear,
                    Component::Luminance,
                    -Mat2::IDENTITY,
                    0.55,
                    wrap,
                    Some((input, 0.6)),
                )
            };
            let actual = pixels(&bake(&small).unwrap());
            let expected = pixels(&bake(&expanded).unwrap());
            assert_eq!(actual.len(), 4 * 4 * 3);
            assert!(actual.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1));
            assert!(bake(&small[..small.len() - 15]).is_err());
        }
    }

    #[test]
    fn larger_tangent_map_samples_the_height_slope_in_source_texels() {
        let src = height(2, 1, ColorType::Grayscale, BitDepth::Eight, &[0, 255]);
        let base = height(
            4,
            1,
            ColorType::Rgb,
            BitDepth::Sixteen,
            &[128, 0, 128, 0, 255, 255].repeat(4),
        );
        for wrap in [
            Wrap::Repeat,
            Wrap::Extend,
            Wrap::Mirror {
                tiles: [3, 1],
                shear: false,
            },
        ] {
            let normal = normals(
                &src,
                Space::Linear,
                Component::Luminance,
                -Mat2::IDENTITY,
                1.,
                wrap,
                Some((&base, 1.)),
            )
            .unwrap();
            let data = pixels(&normal);
            let x: Vec<_> = data
                .chunks_exact(6)
                .map(|p| u16::from_be_bytes([p[0], p[1]]))
                .collect();
            let expected = ((1. - 2. / 5_f32.sqrt()) * 32767.5).round() as u16;
            assert!(
                x[1].abs_diff(expected) < 3 && x[2].abs_diff(expected) < 3,
                "{x:?}"
            );
            let edge = if wrap == Wrap::Repeat {
                65535 - expected
            } else {
                32768
            };
            assert!(x[0].abs_diff(edge) < 3 && x[3].abs_diff(edge) < 3);
            if wrap == Wrap::Repeat || wrap == Wrap::Extend {
                assert_eq!(x.len(), 4);
            } else {
                assert_eq!(x.len(), 8);
                assert!(x[5].abs_diff(65535 - expected) < 3 && x[6].abs_diff(65535 - expected) < 3);
            }
        }
    }

    #[test]
    fn flat_low_resolution_height_preserves_every_tangent_texel() {
        let small = height(1, 1, ColorType::Grayscale, BitDepth::Eight, &[42]);
        let full = height(5, 7, ColorType::Grayscale, BitDepth::Eight, &[42; 35]);
        let values: Vec<_> = (0..35)
            .flat_map(|i| [if i % 2 == 0 { 32 } else { 224 }, 128, 222])
            .collect();
        let base = height(5, 7, ColorType::Rgb, BitDepth::Eight, &values);
        let bake = |src: &[u8]| {
            pixels(
                &normals(
                    src,
                    Space::Linear,
                    Component::Luminance,
                    -Mat2::IDENTITY,
                    0.75,
                    Wrap::Repeat,
                    Some((&base, 0.6)),
                )
                .unwrap(),
            )
        };
        assert_eq!(bake(&small), bake(&full));
    }

    #[test]
    fn unequal_dimensions_use_the_finer_axis_and_still_obey_the_output_limit() {
        let bake = |w, h| {
            let src = height(
                1,
                h,
                ColorType::Grayscale,
                BitDepth::Eight,
                &(0..h).map(|i| (i * 45) as u8).collect::<Vec<_>>(),
            );
            let base = height(
                w,
                1,
                ColorType::Rgb,
                BitDepth::Eight,
                &[128, 128, 255].repeat(w as usize),
            );
            normals(
                &src,
                Space::Linear,
                Component::Luminance,
                -Mat2::IDENTITY,
                1.,
                Wrap::Repeat,
                Some((&base, 1.)),
            )
        };
        let data = pixels(&bake(5, 3).unwrap());
        assert_eq!(data.len(), 5 * 3 * 3);
        // The aligned height axis must not lose its slope.
        assert!(data[16] > 150);
        assert!(bake(16384, 16384)
            .unwrap_err()
            .to_string()
            .contains("normal image too large"));
    }

    #[test]
    fn flat_height_retains_precise_sixteen_bit_tangent_normals() {
        let flat = height(1, 1, ColorType::Grayscale, BitDepth::Eight, &[64]);
        let samples = [32768u16, 52428, 58982];
        let map = height(
            1,
            1,
            ColorType::Rgb,
            BitDepth::Sixteen,
            &samples
                .into_iter()
                .flat_map(u16::to_be_bytes)
                .collect::<Vec<_>>(),
        );
        let result = normals(
            &flat,
            Space::Linear,
            Component::Luminance,
            Mat2::IDENTITY,
            1.,
            Wrap::Repeat,
            Some((&map, 1.)),
        )
        .unwrap();
        let values = pixels(&result);
        assert_eq!(values.len(), 6);
        for (n, expected) in values.chunks_exact(2).zip(samples) {
            assert!(u16::from_be_bytes([n[0], n[1]]).abs_diff(expected) <= 1);
        }
    }

    #[test]
    fn repeated_and_distinct_source_rows_bake_the_same_used_channels() {
        // Changing unused channels breaks every possible repeat without
        // changing the height in A or tangent normal in RGB.
        let map = |w: u32, tangent: bool, vary: bool| {
            let mut src = Vec::new();
            for y in 0..7 {
                for x in 0..w {
                    let mut p = [
                        (x % 8 * 14 + 24) as u8,
                        (64 + 5 * y) as u8,
                        216,
                        (x % 8 * 19 + y * 3) as u8,
                    ];
                    // Include a one-pixel change in a channel actually used
                    // by the bake, on a row reached late in the stencil.
                    if y == 5 && x == w - 2 {
                        p[if tangent { 0 } else { 3 }] += 22;
                    }
                    if vary {
                        p[if tangent { 3 } else { 0 }] = x as u8;
                    }
                    src.extend(p);
                }
            }
            height(w, 7, ColorType::Rgba, BitDepth::Eight, &src)
        };
        for (h, n) in [(64, 64), (64, 32), (32, 64)] {
            for wrap in [
                Wrap::Repeat,
                Wrap::Extend,
                Wrap::Mirror {
                    tiles: [2; 2],
                    shear: false,
                },
            ] {
                let bake = |vary| {
                    normals(
                        &map(h, false, vary),
                        Space::Linear,
                        Component::Alpha,
                        -Mat2::IDENTITY,
                        0.6,
                        wrap,
                        Some((&map(n, true, vary), 0.75)),
                    )
                    .unwrap()
                };
                assert_eq!(bake(false), bake(true));
            }
        }
    }

    #[test]
    fn repeated_columns_only_shade_one_period_and_the_rims() {
        for stride in [3, 6] {
            for (width, period) in [(1, 1), (5, 3), (17, 17), (31, 96), (16, 8), (96, 12)] {
                for reverse in [false, true] {
                    let color = |i: usize| {
                        let x = if reverse { width - 1 - i } else { i };
                        if x < 2 || x + 2 >= width {
                            240 + x as u8 % 12
                        } else {
                            (x % period) as u8
                        }
                    };
                    let mut bytes = vec![0; width * stride];
                    let mut calls = 0;
                    shade_columns(&mut bytes, stride, period, |i, p| {
                        calls += 1;
                        p.fill(color(i));
                    });
                    assert_eq!(calls, width.min(period + 4));
                    for (x, p) in bytes.chunks_exact(stride).enumerate() {
                        assert!(p.iter().all(|v| *v == color(x)));
                    }
                }
            }
        }
    }

    #[test]
    fn reflected_quadrants_reverse_only_the_corresponding_height_derivative() {
        let data: Vec<u8> = (0..25).map(|i| 16 + 10 * (i % 5) + 19 * (i / 5)).collect();
        let src = height(5, 5, ColorType::Grayscale, BitDepth::Eight, &data);
        let result = normals(
            &src,
            Space::Linear,
            Component::Luminance,
            -Mat2::IDENTITY,
            1.,
            Wrap::Mirror {
                tiles: [3; 2],
                shear: false,
            },
            None,
        )
        .unwrap();
        let values = pixels(&result);
        let at = |x: usize, y: usize| &values[(y * 10 + x) * 3..][..3];
        assert_eq!(values.len(), 300);
        for y in 0..5 {
            for x in 0..5 {
                let original = at(x, y);
                for (other, flip) in [
                    (at(9 - x, y), [true, false, false]),
                    (at(x, 9 - y), [false, true, false]),
                    (at(9 - x, 9 - y), [true, true, false]),
                ] {
                    for i in 0..3 {
                        let expected = if flip[i] {
                            255 - original[i]
                        } else {
                            original[i]
                        };
                        assert!(
                            other[i].abs_diff(expected) <= 1,
                            "{x},{y}: {other:?} {original:?}"
                        );
                    }
                }
            }
        }
        // Even a 1x1 mirrored input has valid two-pixel padding.
        let flat = height(1, 1, ColorType::Grayscale, BitDepth::Eight, &[42]);
        let result = normals(
            &flat,
            Space::Linear,
            Component::Luminance,
            -Mat2::IDENTITY,
            1.,
            Wrap::Mirror {
                tiles: [3; 2],
                shear: false,
            },
            None,
        )
        .unwrap();
        assert_eq!(pixels(&result), [128, 128, 255].repeat(4));
    }

    #[test]
    fn bounded_mirror_bake_matches_every_used_pixel_of_the_full_pair() {
        let data: Vec<u8> = (0..64u8)
            .flat_map(|i| [i * 2 + 32, i + 104, 227, i.wrapping_mul(113)])
            .collect();
        let src = height(8, 8, ColorType::Rgba, BitDepth::Eight, &data);
        let bake = |wrap| {
            let encoded = normals(
                &src,
                Space::Linear,
                Component::Alpha,
                Mat2::from_angle(0.37),
                0.7,
                wrap,
                Some((&src, 0.65)),
            )
            .unwrap();
            pixels(&encoded)
        };
        let mut full = Wrap::Mirror {
            tiles: [0; 2],
            shear: true,
        };
        let mut seams = wrap::Seams::default();
        let picture = Picture {
            tex_coord: 0,
            index: 0,
            sampler: None,
            transform: None,
        };
        let p = Prim {
            uvs: vec![[0.9, -0.1], [1.1, -0.1], [1.1, 0.1]],
            indices: vec![0, 1, 2],
            ..Default::default()
        };
        full.include(&p, &picture, &mut seams);
        // Decide at the real size, then exercise the identical row and
        // column selection on a small, non-symmetric input.
        let fitted = full.fit(seams, 8192, 8192, 1);
        let (all, part) = (bake(full), bake(fitted));
        assert_eq!(all.len(), 16 * 16 * 3);
        assert_eq!(part.len(), 8 * 8 * 3);
        for y in 0..8 {
            for x in 0..8 {
                // Odd U uses the center of the pair. Even V wraps from
                // the tail of the second tile to the start of the first.
                let a = ((if y < 4 { y } else { y + 8 }) * 16 + x + 4) * 3;
                let b = (y * 8 + x) * 3;
                assert_eq!(&part[b..b + 3], &all[a..a + 3], "pixel {x}, {y}");
            }
        }
    }

    #[test]
    fn uv_metric_respects_mirrored_and_second_uvs_and_world_scale() {
        let mut p = Prim {
            positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            indices: vec![0, 1, 2],
            uvs: vec![[0., 0.]; 3],
            uvs1: vec![[1., 1.], [0.5, 1.], [1., 0.]],
            ..Default::default()
        };
        let mut metric = Metric::default();
        metric.include(&p, 0, DMat3::IDENTITY);
        assert_eq!(metric.area, 0.);
        let gram = DMat3::from_diagonal(DVec3::new(4., 16., 1.));
        metric.include(&p, 1, gram);
        assert_eq!(metric.sum / metric.area, DVec3::new(0.25, 0., 0.25));
        p.uvs1[1][0] = 1.5;
        metric.include(&p, 1, gram);
        assert!(!metric.varies);
        metric.include(&p, 1, DMat3::IDENTITY);
        assert!(metric.varies);
    }
}
