# Atlas, baking, vertex colors

## atlas: a few shared texture sheets
A line of its own: `atlas(size, count, density, "even", "share")`. Or `reze make FILE.rz --atlas 2048`.
- `size` largest sheet in pixels (power of two, 128..4096, default 2048); `count` most texture sets (default 4).
- `density` pixels per meter for patterned and baked surfaces (default 256). Flat paint gets 1/16 of it,
  since it has no detail, and tiny flat-color pieces share one swatch per color. All shrink together if they do
  not fit; smaller sheets are used when enough (a truck: one 1024 set, 3 images).
- `"even"` gives flat paint the full density too. `"share"` lets identical and mirrored charts use the same pixels.
- A repeating texture that would cost more on an atlas than on its own stays tiling and counts as a sheet.
- Opaque looks are packed. `glass`, `glow` and looks with see-through, brushed or cloth shine keep their own materials. `lacquer` shares the sheets
  but stays a separate material (clear coat). Meshes that then share a material and a part are joined.
- Left out: finished looks (they bake their own maps) and moving parts (flag, cable, drop and other
  animations); they keep their own materials and the result says so (`left_out`). Shape keys are refused.
- Imported materials (a model file's own maps, second UVs and samplers) are left exactly as they are and
  counted in `left_out`; they cannot be baked from or onto.
- `scan(..)`: a scan that needs more than its share of the sheet stays its own texture at its own size,
  even past `count` (`over_count` says so). A small one is painted at its own texel density, never less
  without saying so (`resampled`).
- With `--textures`: 512, 1k and 2k cap the sheet size; 4k allows 4096 sheets, painted at four times the
  detail per meter (a patterned look stops at its source picture's own detail, so nothing is stretched).

    atlas(2048, 4)
    show box(1m,1m,1m) |> paint("#a02020", 0.4) + box(2m,10cm,2m) |> texture("checker", 20cm, "#333333", "#222222")

## Shared paint for worn parts

Use `reze make cabinet.rz --share-paint -o cabinet.glb` when separate parts use the same
`paint` and resolution but have individual `coat(mask, wear(amount))` layers. See
[the drawer example](../crates/reze-daemon/tests/fixtures/worn_drawers.rz).

After baking, identical regions share space in one sheet. Regions with their own wear keep
their pixels and padding. The exporter moves UV islands by whole pixels without turning
or resampling them. Color and metal must match exactly. Sparse rounding differences of
one level in normal, occlusion and roughness maps are allowed. Ordinary glTF viewers
can use the result without a custom shader or additional draws.

The JSON field `paint.sheets` lists part and island counts, reused islands and sheet sizes.
An empty list means no eligible group saved space. The comparison excludes images
already shared by the GLB writer. A group needs private meshes and finishes, and must
fit on one sheet at most 4096 pixels wide. Imported maps stay separate. Shape keys
are unsupported. This option reduces resident map size after the bake. It does not
shorten baking or guarantee a smaller file on disk.

## bake_from: detail onto a light shape
`light |> bake_from(high)` or `light |> bake_from(high, cage)`. Bakes color, roughness, metal, normals and
ambient shade of `high` into the atlas. Both shapes stand where they would be in the scene, overlapping.
`cage` is how far out rays start (default from the shapes). A ray that misses takes the nearest point.
Implies `atlas(1024, 4)` when there is no atlas line. `high` may have any look, including worn ones.
Give `light` a simple material such as `paint()` or `metal()`. A worn look already bakes its own maps.
On `light`, `glow()` keeps its emission and `glass()` keeps its opacity. Other parts can share
the same sheet without taking on these properties.

    let high = paint(box(1m,1m,10cm) - box(80cm,3cm,4cm) |> move(0m,0m,5cm), "#888888", 0.4)
    show box(1m,1m,10cm) |> paint("#888888", 0.4) |> bake_from(high)

## Vertex colors (glTF COLOR_0; they multiply the paint)
Heights and boxes are in scene coordinates. Triangles are split to about 5 cm, but only
where the color starts, ends or curves: an even fade over a whole face adds none. `tint_hollow` splits everything.
- `x |> tint_height("#bottom", "#top", y0, y1)`
- `x |> tint_region("#color", x0,y0,z0, x1,y1,z1, soft)` soft fades outside the box (may be left out)
- `x |> tint_hollow("#color", strength, reach)` darkens creases and undersides (strength 1, reach 30cm)

    show box(30cm,2m,30cm) |> paint("#d8d4c8", 0.8) |> tint_height("#6a5a48", "#ffffff", 0m, 70cm)

## What `reze make` prints
`render`: `draw_calls`, `materials`, `texture_sets`, `texture_mb_rgba8` / `texture_mb_bc7` (with mipmaps).
`atlas`: `sheets`, `sheet_size`, `px_per_m`, `charts`, `fill_percent`, `stretch_mean`, `seam_m`,
`tiling_looks_kept`, `shared_charts`. `--emit` writes the engine commands only, without the finishing steps.

## Unwrap
Seams on edges sharper than 50 degrees. Flat faces project; spun shapes (cylinder, lathe, torus, cone)
become straight strips with the cut underneath or at the back; other surfaces unfold without stretch.
Padding between charts is 4 px (exact), filled with the edge colors.

## Without an atlas (`reze make`, unless `--share off`)
- One `texture(..)` call used on parts of different sizes gives one picture set (the longest tile), not one
  per size. Looks with their own wear, text or decals keep their own.
- Parts with the same shape and look (track pads, wheels) show one mesh, turned and placed by their nodes.

`unwrap_uv` packs islands by their outlines (not only their boxes) when that gives more texels at the same gap; up to 4,000 islands.
