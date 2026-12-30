# Opening 3D files (crate reze-io)
Reads glb, gltf, obj+mtl, stl (binary and text), ply (text and binary), fbx, usd/usda/usdc/usdz, blend (no Blender needed). Writes glb and fbx, and stl and 3mf for 3D printing.
Everything comes out in meters, Y up, +Z forward.

## Commands
`reze convert IN -o OUT.glb|.fbx|.stl|.3mf [--unit mm|cm|m|in|NUMBER] [--up y|z]`
`reze info IN` prints one line of JSON: format, units, parts (name, parent, triangles, skinned), triangles, size [x,y,z] in m,
materials, textures, skins, clips (name, seconds), degenerate_uv_faces, warnings, bytes, open_ms.
Example: `reze convert part.stl -o part.glb`. Example: `reze info scan.ply --unit mm --up z`

For static GLB or glTF input, `info`, FBX, print and axis or unit conversion place
every GPU instance, including mirrored copies and quantized meshes. They keep one
mesh in memory and count each placement. Bake skinned or morph-target instances
to a static mesh first. Export custom per-instance attributes separately before
rebuilding the scene. GLB repacking preserves the original
extension and attributes, including when changing units or up axis.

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

For a `.glb` or `.gltf` with skins or animation, `import` keeps the node hierarchy, textures, skins and transform clips by default.
For a static copy, use `import("hero.glb", rig: false)` or `import("hero.glb") |> still()`.
Script imports do not support morph targets or their weight tracks.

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

## Normals
Normals from a file are kept through move, rotate, scale, mirror (winding flips), join, paint. A cut or bevel keeps them on
every triangle it leaves unchanged and recomputes the rest. A file without normals gets flat ones (stl) or smooth below 40 degrees.

## What is kept by `convert`
- Converting glTF or GLB to GLB keeps textures, skins, clips, morph targets and extensions.
  A change of units or up axis adds a parent transform above the scene roots. It leaves the
  original nodes, animation channels and bind matrices intact. Without a change of basis,
  a self-contained GLB is copied byte for byte.
- obj: objects, materials, PNG/JPEG maps, vertex colors. Faces with more than 3 corners are fanned (wrong for concave ones).
- fbx: tree, materials, PNG/JPEG maps, skins (4 strongest weights), animation baked to keys. No morph targets.
- usd: tree, meshes, material subsets, UsdPreviewSurface colors and glow, moving parts (one clip). No textures, skeletons or instancing; skeletons, instancers, and points or material inputs that change over time are named in the warnings.
- Writing usd: `reze make X.rz -o X.usda` gives parts with their turning points, color, bump, shade, roughness and metal pictures beside the file, and the first clip, and lamps and cameras (light range is left out: USD has none). Bones and point colors are left out, and it says so.
- blend: object tree, meshes (both old and new layouts), two UV maps, one color layer, smooth/sharp faces and edges, Principled
  materials with color, normal and emission pictures (packed or beside the file). Modifiers are NOT applied; skins, shape keys,
  animation, lights, cameras, curves are not read. `info` names each in `warnings`.
- writing fbx (7.4 binary): tree, meshes, UVs, colors, materials with color, normal and emission pictures, skins, clips.
  `reze convert model.glb -o model.fbx` prints what FBX could not take under `warnings`.

## Limits
- `paint(..)` or `texture(..)` replaces the imported finish. A face made or changed by a cut gets box-mapped UVs.
  Inspect the exported textures with `reze view OUT.glb`.
- Cuts need a closed mesh. A file whose one solid uses several materials cannot be cut (each material is an open piece).
- Draco and meshopt compressed glTF are refused with a message.
