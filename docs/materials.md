# Materials

## Named materials
Camera angle 90 sees "right" (+x), 270 "left", 0 "front", 180 "back". A picture taken at 90 goes on "right".
Stripes, bands or a pale belly on a curved body: draw one flat side view as a script, `reze shot art.glb -o art.png
--views 90:0 --ortho 0.4 --no-ground`, then put it on with `decal`, once for each side.
`shape |> texture("bark", 40cm, "#color", "#color2")` (colors optional). The length is the metres one tile covers;
left out, it is the usual one of the material (wood 60 cm, brick 1 m, leather 20 cm). `checker` and `image` need it.
bark leaf grass soil sand gravel asphalt marble granite leather knit cloth canvas denim carbon scales skin fur feathers cork
foam_grip galvanized aged_brass cast_iron rust cracked_paint chipped_paint glazed_tile corrugated water brushed_steel clear_glass loose_gravel
(plus wood end_grain planks brick stone concrete checker plaster roof_tile as before).
`texture("cracked_paint", 30cm, "#2f6f73", "#888782")` shows a dry film lifting at the edges of fine cracks.
The first color sets the paint and the second colors the metal showing through missing flakes.
Omit the length for a 30 cm tile. Use a shorter tile or a larger map for a close view.

Fur, feathers and bark run down the face. `leaf` is one leaf per tile with the midrib up the middle.

`shape |> texture("denim", 8cm, "#21436c", "#c4baa4")` makes a diagonal cotton twill.
The first color dyes the long warp threads and the second colors the crosswise weft.
At the default 8 cm repeat, the tile has 200 warp threads and 160 weft threads.
For close-ups use `|> res(4096)` on the part. At lower resolutions Reze fades the
fine fibers and then the individual threads as they become too small for the map.

For heavy cotton webbing, tool rolls and old hoses, use
`texture("canvas", 20cm, "#934933", "#e2cba7")`. The first color is the dyed
cloth. The second is the exposed fiber in worn patches. Both directions use
the same dye. At low resolution the fine threads fade out to avoid a grid.
Use two similar colors for a newer surface.

For handled metal, try `texture("aged_brass", 30cm, "#d8b56f", "#4e5740")`.
Rub marks reveal the brighter metal underneath the thin tarnish. The second
color controls patches of thicker oxide, where the finish becomes rougher
and stops reflecting like bare metal.

Automatic: a part bigger than the length gets a longer tile (up to 4 repeats or 4 m) so nothing visibly repeats;
a small part gets a 512 or 256 px texture (new material names only; checker, concrete, wood, brick and
roof_tile keep their old size unless the tile grows). `reze make` prints `texture_sets` and `texture_memory_mb`.

## Follow a mesh's existing UVs

Use `texture_uv` to put a material on a part with usable UV0
(`TEXCOORD_0`). On a sweep, one tile wraps around the outline. Give its
perimeter as the physical tile length. The belt below is 60 mm wide and
4 mm thick, so one repeat covers 128 mm. The weave follows the bend.

```text
let bend = route([0m,0m,0m], [0m,0m,15cm], [3cm,0m,24cm], [14cm,0m,30cm])
let belt = sweep(bend, [[-3cm,-2mm], [3cm,-2mm], [3cm,2mm], [-3cm,2mm]])
show belt |> texture_uv("cloth", 128mm, "#863125", "#704238") |> res(512)
```

The length guides generators that model physical scale. It leaves UVs
unchanged, including existing seams and stretching. Long and short belts
can share the same tile. Use `texture` for parts without UV0. Applying
`texture_uv` replaces the material on every selected piece. Later wear,
lettering, `seamless()` or an atlas can remap it.

`texture_uv("image", 128mm, "weave.png")` fits one full picture in each UV
square. Account for the original aspect ratio in the UVs. A matching
square picture keeps its sRGB bytes. Resizing averages color in linear
light and clamps at the edges, so fine stripes survive reduction. The
tile itself repeats at render time. Match opposite edges for a continuous
pattern. This tile uses opaque RGB. Use a decal for a transparent overlay.
A failed image decode stops the tile export. Fix the file and build again
with the same cache.

## One picture set for many paints
`paint("#1f8a8a", 0.35) |> grain("leather", 20cm)` keeps the paint color and gloss and adds a named material's relief
and shading. All paints with the same kind and length share one set (3 pictures). `grain("paint", 20cm)` adds only
gloss and fine relief over the flat color (2 pictures).
`loose_gravel` is separate stones on grit; `gravel` is packed stones.
A `create_material` with both a color and a `texture_id` now keeps the color (it tints the picture).

`box(60cm,40cm,2cm) |> texture("image", 60cm, "art.png")` (PNG or JPEG; the path starts where reze runs, or else beside the script).

For a transparent label, use `texture("image", 60cm, "label.png", "blend")`.
This keeps the PNG opacity, including partially transparent pixels. Without
`"blend"`, the image stays opaque. A blended tile keeps its own texture
when packing an atlas. To print a label onto a painted surface, use `decal`.

## Real finishes in one word
`shape |> finish("car_paint", "#ffae00")` sets the paint, clear coat, gloss, metal and a relief at its true size. The color,
roughness and metal can be given or left out. Names: car_paint molded_plastic soft_plastic tire_rubber chassis_paint chrome
polished_aluminum satin_aluminum cast_aluminum machined_steel seat_cloth velour headliner carpet. Every color of one finish
shares one picture set; add `|> res(4096)` for a close-up. The ripple of `car_paint` is in the clear coat
(`clearcoatNormalTexture`), so the reflection bends and the color under it stays flat.
The reliefs also work alone: `grain("molded_plastic", 40cm)`.

## Layers (on paint, lacquer, texture or scan; amount 0..1; optional color last)
`|> wear(0.6)` chips sharp edges (paint on metal shows metal; bare scans only break at edges). `|> dirt(0.5)` fills
creases and low parts. `|> grime(0.5)` is the look of years of use: thin runs, dark where parts meet. `|> rust(0.5)` blooms, with thin runs below. `|> dust(0.5)` settles on tops and ledges.
`|> wet(0.8)` darkens, glosses, pools.
`|> shade(0.6)` darkens deep corners in the shade (occlusion) picture only, so ambient light fades there and the paint stays
the same. In a coat the mask says where: `coat(ramp("up", 6cm, 0cm), shade(0.6))` seats a prop on the ground.
`show box(60cm,40cm,40cm) |> paint("#b8442e", 0.45) |> wear(0.6) |> dirt(0.5)`
A layered part is baked as its own texture (about 800 px/m, 256 to 2048; a scan keeps 4096). "Low" is within the part.
## Open water
`slab |> lake(2m)`, `river(1m)`, `puddle()`: depth, optional deep color. The upward faces get color by distance to
the shore, ripples (rivers run along the longer side), foam at the edge; a puddle gets a mud rim.
## Lettering and pictures on a surface
`|> text("FRAGILE", 6cm, "#f2ead8", "front", 0m, 4cm)`: capital height, color, side (front back left right top
bottom), offset right and up from the middle of that side.
`|> decal("logo.png", 12cm, "front")`: width; PNG alpha is kept.
Put these after the part is moved and turned into its final pose; layers added later wear the lettering too.
## Solid lettering
`text3d("ABC", 6cm, 2cm)`: height, depth; centered, faces +z. Add to raise, subtract to engrave:
`plate + (text3d("RAISED", 7cm, 2cm) |> move(0m,0m,1.5cm))`, `plate - (text3d("CUT", 6cm, 2cm) |> move(0m,0m,1.5cm))`
Font: DejaVu Sans Bold, Arial Bold or Segoe Bold found on this PC, or set `REZE_FONT=file.ttf`.
## Glow and glass
`|> worn(0.5, touch: mask)` on paint: knocks, rubbed edges and scratches that look used, see `reze guide paint`.
`|> weathered(0.45)` on paint: uneven gloss, small edge chips and grime in one word. Join the parts first.
`|> clear_glass()` or `clear_glass("#e8f4f0")`: real clear glass (light passes through, reflections stay). `glass()` is a see-through film: every wall adds haze, so a closed bowl of it turns milky.
`|> dark_glass()` or `dark_glass("#203040")`: opaque, dark, mirror-like window glass for shops and vehicles.
`neon("#35e0c0", 3)` shape step: glows brighter than white (emissive strength).
`neon` and `glow` light nothing around them. For a lamp that lights a wall add a real light 1 to 3 cm outside it:
`((sphere(4cm,16) |> neon("#ffca7a", 5)) + spot_light("#ffd9a0", 900, 60deg, from: [0m,-6cm,0m], to: [0m,-50cm,-26cm])) |> move(0m,2.7m,40cm)`. More, and how to see it: `reze guide light`.
water and clear_glass export transmission; cloth and knit sheen; carbon and glazed_tile clear coat;
brushed_steel anisotropy.

## Scanned surfaces
`shape |> scan("red_brick_04")` lays a CC0 photo scan at its real size (`scan("asphalt")` takes the first of a word).
`scan("painted_plaster_wall", "#2d6e73")` recolors it: the tint is the new average and the scan keeps its own colour variation
around it (mortar, stains and patches stay different from their surroundings).
Brick scans go on course by course as the model is written or drawn: every few bricks come from another place of the scan, so no
patch repeats in a grid; whole bricks and brick ends change over at outside corners, doors and windows; walls of all parts share
their courses. Bricks keep their scanned size (`red_bricks_04`: 214 mm, courses of 60 mm). Upright flat walls only: slopes, round
walls, a part turned on its side after `scan` and one with wear, dirt or other layers keep the plain repeat. Courses cost
triangles (a small house about 20,000); with `max_triangles` they are left out when they would not fit.
`scan("red_bricks_04", relief: 0.4)` turns the relief down; 0 is flat, 1 as scanned, 2 the most.
Glass dirt (`scan("fingerprints007")`, `scan("surfaceimperfections003")`) is a see-through smudge film: put it on a thin
pane a few mm in front of the glass. It takes a tint but no wear/dirt/wet layers.
A map that nothing changes goes into the `.glb` as the original JPEG, byte for byte; recoloured, resized or repacked colour
and AO/rough/metal maps are written as quality-92 JPEG; resized normal maps stay PNG. Identical images are stored once.
Every layer goes on top. Scans default to at most 4096 pixels. Use `|> res(1024)` or `reze make --textures 1k` for a draft.
`reze scans [search]` lists names, real sizes and licences.
The library is not in git: `REZE_SCANS`, or a `scans` folder beside the tool or one level up, holding `manifest.json`
(name, word, source_url, licence, size_m, maps) and one folder of maps per material. Normal maps are OpenGL (green up).
`reze photo-scan wall.jpg --name my_brick --size 1.2m` makes a surface of your own from one photo, for `scan("my_brick")`. `--size` is
the real width the photo shows. It evens out the light, picks a piece that repeats without seams, and guesses bumps and roughness from
the colors; `--class wood` (or concrete, soil, fabric, painted_metal, bare_metal; masonry unless given) guides the guess. It goes in a
`scans` folder where you run it (`--lib` picks another). A script looks for the exact name in `scans` beside itself, then in the
library, so run it beside your scripts. A name in use is refused without `--replace`. Take the photo straight on, in even light, with
several repeats in it: big shadows stay, and dark marks become hollows.
## Texture detail for close-ups

Put the resolution on the part that needs it. For example, this makes an 8192 × 8192 tile for the cloth
while other materials keep their usual sizes.

```text
show box(1m,1m,1m) |> finish("seat_cloth") |> res(8192)
```

For a layered or curved surface, use `|> seamless() |> res(8192)` to unwrap and bake the part.
The unwrap's pixel padding follows the final bake size. The same texture can look much softer
if the UVs spread a small part of the image across a large surface. Inspect the model at the
intended camera distance and check the physical repeat length before raising the resolution.

| Setting | Effect on generated maps | Three RGBA8 maps with mip levels |
| --- | --- | ---: |
| `--textures 512`, `1k` or `2k` | Cap existing sizes for a quick build | Up to 4, 16 or 64 MiB per set |
| `--textures 4k` | Generate 4096² masters | 256 MiB per set |
| `--textures 8k` | Generate 8192² masters | 1 GiB per set |

An 8K master uses four times the pixels of a 4K master. The build can need additional CPU memory.
Use `--texture-budget-mb` with a selected `res()` to let Reze reduce sizes to fit. The budget is
incompatible with fixed 4K and 8K master settings. The build report lists actual edges under
`render.texture_sizes` and estimates residency in `texture_memory_mb`.

Procedural surfaces are evaluated at the requested size. A larger output cannot recover fine
detail missing in an input photograph. Check `stretched_pictures` for narrow source files.
Imported materials keep their source images. Viewer and renderer texture limits apply separately.
