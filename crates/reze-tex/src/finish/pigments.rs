//! Plain leather and wood choose their colors after sampling the grain.
//! Shade that grain once for a small batch of otherwise identical recipes.
use super::{adjust, context, height_to_normals, mat, shade_hollows, to_u8, Ctx};
use crate::{png_enc::encode_rgb8_png, recipes::compute_stats};
use rayon::prelude::*;
use reze_types::spent::{on, Work};
use reze_types::{GeneratedTextureMaps, RezeError, RezeResult, TextureDef, TextureRecipe};

/// The extra working space is one RGB plane per additional color.
/// At 2K a three-color job adds at most 24 MiB of uncompressed color.
pub const MAX: usize = 3;

/// Only colors can differ. Include the complete canonical recipe after
/// removing them, so roughness, metal, repeat, seed and future inputs count.
pub fn key(def: &TextureDef) -> Option<Vec<u8>> {
    if !(64..=2048).contains(&def.size) || !def.size.is_power_of_two() {
        return None;
    }
    let TextureRecipe::Mat {
        name, path: None, ..
    } = &def.recipe
    else {
        return None;
    };
    if !matches!(name.as_str(), "leather" | "wood") {
        return None;
    }
    let mut recipe = def.recipe.clone();
    if let TextureRecipe::Mat { colors, .. } = &mut recipe {
        colors.clear();
    }
    let mut bytes = recipe.canonical_bytes();
    bytes.extend_from_slice(&def.size.to_le_bytes());
    Some(bytes)
}

/// Return each set in request order. The common images are encoded only
/// once. Each set still owns its PNGs, material metadata and lighting stats.
pub fn generate(defs: &[TextureDef]) -> RezeResult<Vec<GeneratedTextureMaps>> {
    let invalid = || RezeError::texture("expected 2 or 3 matching wood or leather grains");
    if !(2..=MAX).contains(&defs.len()) {
        return Err(invalid());
    }
    let first = &defs[0];
    let k = key(first).ok_or_else(invalid)?;
    if defs[1..].iter().any(|d| key(d).as_ref() != Some(&k)) {
        return Err(invalid());
    }
    let TextureRecipe::Mat {
        name,
        repeat,
        rough,
        metal,
        seed,
        ..
    } = &first.recipe
    else {
        return Err(invalid());
    };
    let info = mat::info(name).ok_or_else(invalid)?;
    let size = first.size;
    let ctx: Vec<_> = defs
        .iter()
        .map(|d| {
            let TextureRecipe::Mat { colors, .. } = &d.recipe else {
                unreachable!()
            };
            context(size, info, colors, *repeat, *seed)
        })
        .collect();
    let (albedos, normal, orm) = on(Work::Maps, || {
        let fields = match name.as_str() {
            "wood" => shade(&ctx, size, *rough, *metal, crate::mat_build::wood_at),
            "leather" => shade(&ctx, size, *rough, *metal, crate::mat_soft::leather_at),
            _ => unreachable!(),
        };
        let (colors, height, mut orm) = fields;
        shade_hollows(&mut orm, &height, size as usize, info);
        let normal = height_to_normals(
            &height,
            size,
            info.relief * size as f32 / (8.0 * ctx[0].repeat),
        );
        (colors, normal, orm)
    });
    let stats: Vec<_> = albedos
        .iter()
        .map(|c| compute_stats(c, &normal, &orm))
        .collect();
    on(Work::Encode, || {
        let (normal_png, orm_png) = rayon::join(
            || encode_rgb8_png(size, &normal),
            || encode_rgb8_png(size, &orm),
        );
        drop((normal, orm));
        // The final set can take the original encoded buffers.
        let common = std::iter::repeat_n((normal_png?, orm_png?), defs.len());
        albedos
            .into_iter()
            .zip(stats)
            .zip(defs)
            .zip(common)
            .map(|(((rgb, stats), def), (normal_png, orm_png))| {
                let albedo_png = encode_rgb8_png(size, &rgb)?;
                drop(rgb);
                Ok(GeneratedTextureMaps {
                    size,
                    albedo_png,
                    normal_png,
                    orm_png,
                    stats,
                    content_hash: crate::with_extensions(
                        crate::recipe_content_hash(def)?,
                        &def.recipe,
                    ),
                })
            })
            .collect()
    })
}

fn shade<F: Fn(&Ctx) -> mat::Px>(
    ctx: &[Ctx],
    size: u32,
    rough: Option<f32>,
    metal: Option<f32>,
    sample: impl Fn(&Ctx, f32, f32) -> F + Sync,
) -> (Vec<Vec<u8>>, Vec<f32>, Vec<u8>) {
    let n = size as usize;
    let mut height = vec![0.0; n * n];
    let mut orm = vec![0; 3 * n * n];
    let mut albedos: Vec<_> = ctx.iter().map(|_| vec![0u8; 3 * n * n]).collect();
    // Hand a worker the corresponding row of each destination plane.
    // No per-pixel allocations or full-resolution floating point pigments.
    let mut rows: Vec<_> = (0..n).map(|_| Vec::with_capacity(ctx.len())).collect();
    for image in &mut albedos {
        for (row, slice) in rows.iter_mut().zip(image.chunks_exact_mut(3 * n)) {
            row.push(slice);
        }
    }
    (
        height.par_chunks_mut(n),
        orm.par_chunks_mut(3 * n),
        rows.into_par_iter(),
    )
        .into_par_iter()
        .enumerate()
        .for_each(|(y, (h, orm, mut colors))| {
            let v = y as f32 / size as f32;
            for (x, z) in h.iter_mut().enumerate() {
                let paint = sample(&ctx[0], x as f32 / size as f32, v);
                let mut p = paint(&ctx[0]);
                adjust(&mut p, rough, metal);
                *z = p.h.clamp(0.0, 1.0);
                let i = x * 3;
                orm[i..i + 3].copy_from_slice(&[255, to_u8(p.r.clamp(0.03, 0.98)), to_u8(p.m)]);
                colors[0][i..i + 3].copy_from_slice(&p.c.map(to_u8));
                for (row, dye) in colors[1..].iter_mut().zip(&ctx[1..]) {
                    row[i..i + 3].copy_from_slice(&paint(dye).c.map(to_u8));
                }
            }
        });
    (albedos, height, orm)
}
