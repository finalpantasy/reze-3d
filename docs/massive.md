# Large models

`reze make` builds on all cores, shares repeated parts and remembers finished shapes.
A checked plain GLB is written and validated from the same bytes. Unchecked exports
stream to disk. All options below belong to `reze make FILE.rz -o OUT.glb`.

## Repeated parts: `--share off|auto|all`
Equal solids in one part with one material can become one mesh shown by many nodes.
Across named parts, `auto` and `all` also reuse an identical mesh if only its position
or rotation changes. For example, these two painted posts keep separate named parents
and use the same geometry, even though they were written on different lines.

```text
part left = box(20cm,60cm,20cm) |> move(-1m,0m,0m) |> paint("#a83b27")
part right = box(20cm,60cm,20cm) |> move(1m,0m,0m) |> paint("#a83b27")
```

This reuse adds no draws. Within one part, splitting a merged mesh can add draws,
so the choice also depends on the estimated cost.
- `auto` (default) shares a group when it saves at least 10,000 triangles and an estimated
  16 KiB of geometry per extra draw. A group that saves 8 MB or more is always shared.
- `all` shares every eligible repeat. If that saves less than 16 KiB per extra draw, `make` says so.
- `off` keeps one mesh per part and material.

Preview the trade before building or exporting a model.

    reze make street.rz --share all --share-plan
    reze make street.rz --share all --instancing --share-plan

Compare `joined_draws` and `joined_geometry_bytes` with `draws` and `geometry_bytes`.
`worthwhile` says whether the plan meets the cost rule. The estimate covers static solid groups at
script detail, before optional triangle fitting, atlas processing, cross-part reuse and compression.
It counts positions, normals, UVs, indices and placement overhead. For static imported meshes
and generated meshes such as `potted_plant`, it uses the vertex and triangle counts already in
the mesh. It excludes textures, animation and the file header. Cuts and rounded edges are approximate.
A normal build reports the estimate
under `sharing` when shapes repeat, and the actual file size under `glb_bytes`.

Two solids are equal when the same shape is only moved, turned, scaled or mirrored. Cutting,
bending or painting one copy differently makes it its own shape. A part named in an `@` command is
never shared, so its mesh names stay. Build the solid once with `let`:

    let bolt = cylinder(2cm, 5cm, 48) |> bevel(2mm, 2)
    show for i in 0..400: bolt |> move(i*6cm, 0m, 0m)

`--instancing` draws copies under the same parent at once (EXT_mesh_gpu_instancing).
With it `auto` shares any repeat that makes the file smaller, however light. Mirrored copies draw separately. The estimate counts these groups, while `render.draw_calls`
counts individual nodes before packing. Check that your reader supports the extension.
`reze ship` expands each static instance to a node sharing the same mesh before it measures
bounds, counts triangles and builds collision shapes. Its output needs no instancing extension.

In JSON commands the same idea without extra nodes is the shape `placed`. It joins copies into one
mesh. Each place is move (m), turn (degrees, x then y then z), scale (negative mirrors):

    {"op":"placed","inner":{"op":"box","w":1,"h":1,"d":1},"places":[[0,0,0, 0,0,0, 1,1,1],[3,0,0, 0,45,0, 1,1,1]]}

## Smaller files and detail levels
| option | what it does | reader needs |
|---|---|---|
| `--quantize` | positions in 16 bits, directions in 8; meshes over 32 m keep full positions | KHR_mesh_quantization |
| `--compress` | packs the mesh data without loss, and orders it as `--optimize` does | EXT_meshopt_compression |
| `--optimize` | triangles and vertices in the order a graphics card reads fastest | nothing |
| `--lods 4` | up to 4 levels, each about half the one before (1 to 8, default 1) | MSFT_lod to switch levels |

    reze make street.rz -o street.glb --quantize --compress --lods 4

A mesh that cannot get lighter without losing its shape gets fewer levels. In
far levels thin parts may cross each other, which mesh checkers report. Skinned meshes stay as
they are, and models with shape keys refuse these four options. One .glb holds at most 4 GB; past that, `make` says so and names the options that help.

### Opening the model in Blender
For an editable copy, use the default single level. Keep the multi-level file for the game.

    reze make street.rz -o street-edit.glb --lods 1

Blender 4.3.2 can import every level in an `MSFT_lod` file as a visible object. The extra
meshes can overlap the model or appear elsewhere because they lack the original parent.
For a [game export](gameready.md#blender), open just the full-detail file.

## Fast rebuilds
Finished shapes and textures are kept on disk by content, so changing one number makes only the
shapes that contain it. The result is byte for byte the file a clean build gives.
- `--no-cache` leaves it out, `--cache DIR` or `REZE_CACHE_DIR` moves it. Usual place: the user's
  cache folder (`%LOCALAPPDATA%/reze/cache`, or `~/.cache/reze`).
- `make` keeps up to 1 GiB per script, 256 MiB per record and 8 GiB for the folder, so several large
  4K models stay kept side by side. It removes the least recently used packs first and leaves packs in use alone. A copied or
  renamed script can read matching entries from another pack. Shapes quicker to make than to read
  are left out. A new build of `reze` or a new font starts new packs.
- `check_reused` in the JSON means `make` found the previous check for the same geometry, motion,
  contact rules and tolerances. A color edit can reuse it. Errors, warnings and the exit status still
  apply. A change to the assembly or the rules triggers a new check. The standalone `reze check`
  command always checks its input independently.
- `atlas_reused` means the finished sheets, remapped meshes and placements were read together.
  Changing a source map, mesh, bake plan or sheet resolution invalidates the finished result.
  Source textures still have individual cache entries. A missing or damaged record causes a rebuild.
  For a clean comparison use `--no-cache` and a different output path, leaving checks enabled.
- Looks baked onto a shape are named by the shape, the look, the size and the files they read, so moving
  a bolt bakes again only the piece that bolt is part of. Two builds of one script at once are
  safe: the second works without the cache. A different script built at the same time does not read
  the first one's pack on Windows, so it may make the same thing again.
- Files a script reads (imported models and what they pull in, pictures, scans, used scripts, fonts)
  are named by what they hold. All of them are read again for every build, and before an MCP server
  answers `unchanged`; only a file replaced while a build runs can be missed by that build.
- The result says what was `found` and what was made, by kind (`cache`): `new` (a look in another
  color has a new name), `changed`,
  `not kept` (the pack was full) or `too large`. Shapes quicker to make than to read are not counted.
- Deleting the folder is always safe.

## Timing
`--times` prints each step with the most memory used so far, and adds `times` to the result, with
a line for each picture that had to be made and why. `work_ms` splits the picture work into unwrapping (`uv`),
material pictures (`maps`), laying them on (`bake`) and writing PNG or JPEG (`encode`):

    reze make gears.rz -o gears.glb --set side=33 --times

Read the wall times in milliseconds under `times`. The `scene` step applies the commands.
`layout` prepares the GLB, `write` saves it and `output` measures and publishes it.
When the deliverable differs from the plain model, `check_input` measures the separate
export needed by the checker. For example, quantized delivery still gets a check at
the original precision. The `check` step includes the diagnostic cache lookup.

The `bounds`, `expect` and `report` steps cover scene extents, script assertions and
the build summary. Only cache cleanup is charged to `tidy`. The `work_ms` entries
can overlap, so adding them to the wall times would count work twice.

`reze bench` builds a street, a gear field and a dense surface at 1 and 10 million triangles and
prints seconds by step, peak GB and file size (about a minute). `--quick` stops
at 1 million, `--big` adds 50 million, `--keep DIR` leaves the scripts and models there.

For the edit cycle, supply a copy of the crossing-signal trial's original script.
Its scanned materials need the library described in [materials](materials.md).
Set `REZE_SCANS` to the folder containing `manifest.json` if the library is elsewhere.

    reze bench --scoreboard crossing-signal.rz --json score.json --keep first-builds

This runs the bundled pump and pipe elbow examples and the signal three times each.
Each sample starts with an empty Reze cache and uses a fresh process per command.
Cold includes checking and writing the GLB. First picture includes cold plus
`reze shot` at 1280×720 (Vulkan). The script stays put for an unchanged rebuild,
then one bolt moves 2 mm, then one paint color changes on the edited model.
The GLB must be identical on rebuild and different after each edit.
The table shows medians. JSON includes every sample, step timings and the shot alone.
Draws count mesh nodes. Texture MiB estimates RGBA8 with mipmaps.
Optional `--keep` writes the first unedited GLBs and PNGs to a new directory.
