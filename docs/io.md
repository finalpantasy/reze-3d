# Opening 3D files (crate reze-io)
Reads glb, gltf, obj+mtl, stl (binary and text), ply (text and binary), fbx, usd/usda/usdc/usdz, blend (no Blender needed). Writes glb, fbx and obj with mtl, and stl and 3mf for 3D printing.
Everything comes out in meters, Y up, +Z forward.

## Commands
`reze convert IN -o OUT.glb|.fbx|.obj|.stl|.3mf [--unit mm|cm|m|in|NUMBER] [--up y|z]`
`reze info IN` prints one line of JSON: format, units, parts (name, parent, triangles, skinned), triangles, size [x,y,z] in m,
materials, textures, skins, clips (name, seconds), degenerate_uv_faces, warnings, bytes, open_ms.
Example: `reze convert part.stl -o part.glb`. Example: `reze info scan.ply --unit mm --up z`

For GLB and glTF files with several scenes, `info`, FBX, STL and 3MF use only
the selected scene's mesh placements, even when the file has animations or
skins. GLB repacking keeps the complete document, including other scenes and
alternate levels of detail.

For static GLB or glTF input, `info`, FBX, OBJ, print and axis or unit conversion place
every GPU instance, including mirrored copies and quantized meshes. They keep one
mesh in memory and count each placement. Bake skinned or morph-target instances
to a static mesh first. Export custom per-instance attributes separately before
rebuilding the scene. GLB repacking preserves the original
extension and attributes, including when changing units or up axis.

## Wavefront OBJ
`reze convert lamp.glb -o lamp.obj` writes a static mesh in meters, Y up. Keep the OBJ, its MTL and any PNG or JPEG files together.
- Each placed mesh becomes a named object, including GPU instances. Mirrored copies keep their facing. The first UV set and normals travel with the triangles.
- The material library carries color, opacity, metal, roughness, clearcoat and emission. Readers vary in their support for the PBR fields, normal maps and the sRGB vertex color extension.
- The OBJ replaces only the requested output. Companion files with different contents get new names, so local edits survive a repeat export.
- Bones, animation, shape keys, vertex alpha, extra UV sets and packed metal/roughness and occlusion maps are left out. Check `warnings` for losses. Use GLB to keep the moving model.

## For a 3D printer
`reze make X.rz -o X.3mf` or `.stl`, or `reze convert X.glb -o X.3mf`. Millimeters, Z up.
- 3mf keeps each part by name with its color, as one object standing on the plate. The same model gives the same file.
- stl is triangles only, no names or colors, where they stand in the model.
- It tells the printed size and names every part that is not closed (`for_print` of make, `warnings` of convert). It does not look for thin walls or
  overhangs: check the layers in your slicer. `tools/print-3mf` refuses anything that is not a clean solid.
- Movement and pictures on surfaces are left out, and it says so.

## In a .rz script
`import("file")`, `import("file", unit)`, `import("file", unit, "y"|"z")`. The path is relative to the script file.
`unit` is the size of one file unit. Example: `show import("bracket.stl") - (cylinder(3mm, 1m, 24) |> move(0m, -0.5m, 0m))`

For a static file, `import` flattens the node tree into one mesh per material, keeping colors, UVs and supported PNG/JPEG maps.
It moves, rotates, mirrors, joins and paints like any shape. Example: `let a = import("a.obj")  show a + (a |> move(2m,0m,0m))`

Imported material maps can be up to 512 MiB per file and 16,384 pixels per edge.
Reze validates static PNGs one row at a time and keeps the original bytes.
The 1 GiB PNG decode limit allows an 8K square RGBA image at 16 bits per channel
or a 16K square RGBA image at 8 bits per channel. JPEGs still use a 256 MiB
decode budget with four bytes reserved per pixel.

For a `.glb` or `.gltf` with skins, animation or shape keys, `import` keeps the hierarchy, textures, skins and clips. Each instance keeps its own expressions, including clips that animate only weights. Moving a character moves its skeleton and leaves the size of a smile unchanged.

    show import("hero.glb") |> move(2m,0m,0m)

Dense and sparse float position and normal deltas are supported. Weight curves keep their linear, step or cubic interpolation. Tangent deltas and unsupported accessor formats produce an import error. If the same file uses GPU instancing and morphs, expand the instances into ordinary nodes first.
For a static copy, use `import("hero.glb", rig: false)` or `import("hero.glb") |> still()`. The result uses the node’s default expression, falling back to the mesh weights. The first animation frame can differ from this pose.

A sheet of ready pieces side by side: `use "sheet"  let post = import("kit.glb") |> sheet_piece(-50cm, 50cm)  show post |> sized(10cm, 3m, 10cm)`. Cut a
piece once with `let`, then place it as often as you like: every copy carries only its own triangles, not the sheet.

## Units when the file does not say
| format | assumed | the file says |
|---|---|---|
| stl | mm, Z up | nothing |
| obj, ply | m, Y up | nothing |
| glb, gltf | m, Y up | fixed by the format |
| fbx | | unit and axes, converted |
| blend | | scene unit scale, Z up |
| usd | 0.01 m, Y up | metersPerUnit, upAxis |

`--unit`/`--up` override; `info` marks a guess with "(assumed)".

## Blender material outputs
Reze follows the selected Material Output's Surface through reroutes to a Principled BSDF.
The first scene's Cycles or Eevee output takes priority over the All output. Among matching
outputs, Reze uses the active one. Muted links are ignored. If the selected surface is missing
or uses an unsupported shader, Reze keeps the viewport color and reports a warning.

Flat pictures can use either of the first two UV maps. The UV Map node selects
a layer by name on each mesh, even when meshes share a material. Texture Coordinate's
UV output and unconnected image vectors use the render layer when stored on the
mesh's custom data. Missing or extra layers give warnings.

Reze combines chains of Mapping nodes with fixed offsets, Z rotations and
scales. Point mode uses all three settings. Vector mode ignores the offset.
Texture mode applies the inverse transform and requires nonzero scales.
The chain can include Vector Math Add, Subtract, Multiply, Scale and
Multiply Add with one UV input and fixed remaining operands. Divide also
works with UVs in the numerator and a fixed nonzero divisor.
If the combined transform would shear the texture, Reze warns. GLB stores
the UV set and mapping on each texture input, so different inputs can place the
same image differently. Repeat, Extend and Mirror wrapping work with Linear or
Closest interpolation. Clip falls back to Repeat and Cubic or Smart fall back to
Linear with warnings. Other projections and mapping graphs give warnings.

GLB reads Base Color and Emission as sRGB and data textures as linear. Reze
keeps the original bytes when the image already matches the input. Otherwise
it converts RGB samples between sRGB and Non-Color, Raw or Linear Rec.709.
The image keeps its resolution, 8- or 16-bit depth and linear alpha. Inputs
share each version, including when one picture supplies both color and data.
Conversion supports single-frame, non-interlaced PNGs up to 16,384 pixels per
axis and 512 MiB decoded. For other encodings or color spaces Reze keeps the
original picture and warns when the transfer cannot be performed.

GLB stores Roughness in green and Metallic in blue. Reze reuses compatible
images and packs other PNG inputs into those channels. Either socket can take
the Color or Alpha output of an Image Texture or a channel from Separate Color
(RGB) or Separate RGB. A direct Color link uses scene-linear luminance. If only
one socket has a picture, the other keeps its fixed value.

Two linked images must have matching dimensions, UVs, mapping, interpolation
and wrapping. Reze keeps 16-bit precision if either image uses it. The packed
image must fit the PNG limits above. If the inputs cannot share one texture,
Reze warns and keeps the fixed values.

When a straight-alpha or channel-packed image supplies both Base Color and Alpha on
the same mesh UVs, Reze keeps its transparency in GLB. An unconnected Alpha socket
keeps its fixed value. For Roughness, Metallic and Alpha, a single unclamped Math
Multiply node can scale the linked channel by a fixed factor between 0 and 1.
Blender's glTF Alpha Clip setup, 1 minus the result of Less Than, keeps its mask
and threshold. A fixed opacity multiplier can come before the comparison.

A Mix Color or MixRGB node set to Multiply can tint a Base Color or Emission
texture with a constant color. Reze keeps a fixed mix factor when the texture is on
the first input. At full influence either input can hold the texture.

Reze reads the Occlusion socket on Blender's glTF Material Output or glTF Settings
group. Connect a flat image or its red channel. A fixed Mix Color with
white sets occlusion strength, including zero. GLB can reuse the same packed image
for occlusion, roughness and metallic.

A tangent-space Normal Map using the same UV layer as its flat image
keeps its fixed Strength, including zero. Mismatched UV layers, other normal spaces,
linked strengths and nonstandard mappings use the default scale with a warning.

A Bump node can use an Image Texture's Color, Alpha or a single RGB channel as
Height, including a fixed Math Multiply before Height. Negative gains reverse
the relief. Keep Strength and Distance fixed. Invert is supported.
Use a flat PNG with Linear interpolation and Repeat, Extend or Mirror wrapping.

Mirror reverses the height slope on every other tile. If the mapped UVs use
both tile directions on an axis, Reze doubles the normal map along that axis
and adjusts the texture transform. A quarter turn swaps the scale axes.
Other rotations can require doubling both dimensions. A vertical pair
needs a temporary buffer of up to half the decoded output.

When a full pair exceeds the PNG limits, Reze checks the mapped UVs of
every triangle using the material. If they fit close to the same seam,
Reze can store just the used half of the tile and its reflection at the
original texel density. A warning identifies these maps. Reimport the source
after changing their UV coverage. If the map still exceeds the limits, Reze
warns and keeps any incoming tangent normal.

To layer relief over a tangent Normal Map, connect it to the Bump node's
Normal input. Use a Non-Color RGB or RGBA PNG and fixed normal strength.
The normal and height maps must use the same UV layer, mapping and
wrapping. Reze uses the larger dimension on each axis. It interpolates a
smaller tangent image before applying strength, or evaluates slopes from
a smaller height image at the finer texel centers. The same limits apply
to the combined image. A packed normal map can supply its own alpha as
height. With zero bump strength or distance the original normal survives.
Incompatible combinations keep the incoming normal with a warning.

Reze approximates this relief with a tangent normal map at the image's resolution.
It uses the object's world scale and the selected UV map. If a material spans
different UV densities or differently scaled instances, Reze reports that it
uses average spacing. A baked normal can shade differently from Blender's
view-dependent height samples. Both the source and generated image must fit
the PNG limits above.

Fixed Coat Weight and Coat Roughness carry over to GLB, including a perfectly
smooth coat. Keep Coat Tint white, Coat IOR at 1.5 and Coat Normal unconnected.
Other coat settings and linked coat inputs produce a warning.

## Normals
Normals from a file are kept through move, rotate, scale, mirror (winding flips), join, paint. A cut or bevel keeps them on
every triangle it leaves unchanged and recomputes the rest. A file without normals gets flat ones (stl) or smooth below 40 degrees.

## What is kept by `convert`
- Converting glTF or GLB to GLB keeps textures, skins, clips, morph targets and extensions.
  A change of units or up axis adds a parent transform above the scene roots. It leaves the
  original nodes, animation channels and bind matrices intact. Without a change of basis,
  a self-contained GLB is copied byte for byte.
- obj: objects, materials, PNG/JPEG maps, vertex colors. Faces with more than 3 corners are fanned (wrong for concave ones).
- fbx: tree, materials, PNG/JPEG maps, two UV maps, one vertex color layer including alpha, skins (all positive weights of the first skin deformer), animation baked to keys.
  Dual quaternion skinning becomes linear skinning. No morph targets.
- usd: tree, meshes, material subsets, UsdPreviewSurface colors and glow, moving parts (one clip). No textures, skeletons or instancing; skeletons, instancers, and points or material inputs that change over time are named in the warnings.
- Writing usd: `reze make X.rz -o X.usda` gives parts with their turning points, color, bump, shade, roughness and metal pictures beside the file, and the first clip, and lamps and cameras (light range is left out: USD has none). Bones and point colors are left out, and it says so.
- blend: object tree, meshes (both old and new layouts), two UV maps, one color layer, smooth/sharp faces and edges, Principled
  materials with color, normal and emission pictures (packed or beside the file). Modifiers are NOT applied; skins, shape keys,
  animation, lights, cameras, curves are not read. `info` names each in `warnings`.
- writing fbx (7.4 binary): tree, meshes, UVs, colors, materials with color, normal and emission pictures, skins, clips.
  `reze convert model.glb -o model.fbx` prints what FBX could not take under `warnings`.

## Limits
- Reze allows an estimated 512 MiB for expanded GPU instances, including node names and
  transform data. Split larger models or shorten long group names before converting.
- `paint(..)` or `texture(..)` replaces the imported finish. A face made or changed by a cut gets box-mapped UVs.
  Inspect the exported textures with `reze view OUT.glb`.
- Cuts need a closed mesh. A file whose one solid uses several materials cannot be cut (each material is an open piece).
- `info` and `convert` read `EXT_meshopt_compression` and `KHR_meshopt_compression`. Decoded views together can use up to 512 MiB. Repacking keeps the compressed data and any fallback. Draco compression is unsupported.
