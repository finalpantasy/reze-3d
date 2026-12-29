# reze ship: a model in, a finished game asset out

    reze ship truck.rz --for engine-a -o out/truck --kind vehicle
    reze ship hero.glb --for my-game  -o out/hero  --kind creature --name hero --preview
    reze ship shed.rz  --for engine-b -o out/shed  --kind building --watch

Input: a `.rz` script or a `.glb` in metres, +z forward, PNG textures. Only a `.rz` script accepts `--set name=value` to change a parameter before shipping.
Kinds: `vehicle prop building creature plant` (default `prop`). Exit code: 0 all rules pass, 1 a rule fails
(files are still written), 2 nothing made (old files stay).

For a static GLB with scenes, `ship` builds from the default scene (the first if unspecified).
It uses the mesh nodes placed there and generates fresh levels, leaving out detached
`MSFT_lod` alternatives. Keep the source if you need the other scenes or levels.
If a custom extension or material-level LOD prevents remapping, export the chosen
scene separately. For skinned or animated assets, supply a single scene at full detail.

For `EXT_mesh_gpu_instancing`, each static copy becomes a node sharing the mesh. The original
group transform, translation, rotation and scale all apply, including mirrored or quantized
copies. Triangle budgets include every copy. Bake skinned or morphing copies first and
export custom per-instance attributes as separate objects.

## Profiles
`engine-a`: +z forward, one file per level (`NAME_lod0.glb`..), `NAME_col.glb` with `UBX_/UCP_/UCX_`, PNG.
`engine-b`: -z forward, one `NAME.glb` (MSFT_lod), collision nodes inside (`..-convcolonly`), KTX2 UASTC.
engine-b is the Godot profile: `names` warns (`warn`, exit code unchanged) when Godot would act on a part or mesh name
such as `front_wheel`, and `detail levels` warns that Godot does not read MSFT_lod (the profile's `[importer]` table).
To change anything: `reze ship --print-profile engine-a -o my-game.toml` writes every setting with a note; edit it. Name it after your game,
`my-game.toml`, and put it in a `profiles` folder beside the reze program or in the folder named by `REZE_PROFILES`:
then `--for my-game` finds it. A path (`--for my.toml`) works too. A wrong name lists every profile there is.
One `.glb` with every level as a named node (`NAME_LOD0`, `NAME_LOD1`, ..) and the collision inside: `layout = "nodes"`, `collision = "model"`.
`origin`: `ground-center` moves the middle of the base to 0,0,0, and warns when that lifts a base out of the ground;
`center` moves x and z only; `keep` moves nothing (a slab or post drawn to go into the ground).
It sets facing, units, origin, names, screen size for switch distances, extensions, texture format,
and per kind: triangle budget, level ratios (`lods = [1.0]` for a game that cuts its own), collision pieces and error, pixels per metre, file size.
`texture_loss = 2` halves pictures that hold little detail, as long as no small patch changes by more than 2 of 255. It is off when left out.

### Blender
For the `engine-a` example above, import only `out/truck/truck_lod0.glb`. Each other
level has its own file, and `truck_col.glb` contains collision shapes. Blender 4.3.2
can show all levels at once in a single `MSFT_lod` file. To keep the original origin
and facing, [make a separate single-level GLB](massive.md#opening-the-model-in-blender)
from the script.

### Layout "kit"
For a game that loads bare meshes and its own pictures, one folder per model (give each its own `-o`):
`NAME.glb` holds one mesh per level, `lod0`, `lod1`, .., with positions, normals, UVs and tangents, no materials
and every node's place baked in. `base.ktx2` (sRGB), `normal.ktx2` and `orm.ktx2` stand beside it, all smaller sizes included.

    layout = "kit"
    collision = "separate"
    texture_format = "ktx2_bc7"
    normal_format = "ktx2_bc5"   # optional: x and y only, green up; the shader works out z

It needs one material with all three pictures (paint the model as one surface, or `make --atlas`), and no bones,
clips or shape keys; anything else is refused. The `kit` line warns about what bare meshes cannot carry, such as glow.

## What it writes (in `-o`)
- The model files. Levels only remove vertices, so UVs, normals and skin weights are the source ones.
- `NAME.ship.json`: levels (triangles, shape error, switch distance), collision shapes with sizes and fit
  error, texture sizes, `sockets`, `clips`, and every rule with its fix. Written last: reload on its change.
- `--preview`: `NAME.preview_lods.glb` (levels side by side) and `NAME.preview_col.glb` (shapes over the model).

## Sockets, parts, clips (in a .rz)
    @ {"op":"create_node","id":"SOCKET_exhaust","parent":"body","translation":[0.9,2.4,-0.6]}
A named `part` gets its own collision. A part one shape cannot hug gets several pieces.
Skinned models get shapes per bone. Far levels keep outline parts (stacks, mirrors, arms) that pruning would drop.

## The numbers
- Switch distance: where the level's shape error covers `error_px` pixels on the profile's screen
  (never closer than the model's size, each level at least 1.5x farther than the last).
- Shape error: the gap that 99 % of level and source surface are within, both ways; the largest gap is reported too.
- Collision error: no point of any collision shape is farther than this outside the model (the model is
  voxelised and flooded from outside). Tall thin things get their own capsule or box first; the rest is
  cut until it passes, then joined again as far as the fit allows. The fit comes before the budget: if that
  takes more pieces, the "collision pieces" rule fails. Each named part gets at least one piece, so a model with
  more parts than the budget goes over it and the rule warns: join parts that never move apart. A part that no cutting brings inside the limit fails
  the "collision fit" rule with its real error. An error the size of a hole means the hole is filled: raise
  the budget or split the part before anything has to pass through it.

## Plants
`--kind plant` collides with the wood only: the trunk first, then the biggest limbs, up to the budget. Leaves have none.
Leaves are found by the model itself: cut-out or blended paint, and open or paper-thin sheets. Names do not count.
A crown drawn as a closed solid with plain paint counts as wood. Limbs thinner than 4 cm get nothing, so grass, ferns
and thin bushes ship without collision and `collision pieces` warns. That line always says what is left bare, and
`uncovered` is how far the farthest wood is from a shape. A plant with bones gets shapes per bone, leaves and all.

## Parts nobody can see
`hidden parts` warns about pieces sunk inside others that show from no side, with their triangles (the `hidden` test of
`look-check`, then a second look out from the piece itself). It removes nothing. What a clip, bone or shape key moves, and what is
glass or cut-out paint, is left out: it is never named and hides nothing. A part the game opens by its own code, without
a clip in the file, can still be named.

## Watching
`--watch` rebuilds when the input or profile file changes. New files are written beside the old ones and
renamed over them, one at a time, `NAME.ship.json` last.

## Limits
No mesh compression, GPU instancing in the output or shared texture sheets. JPEG, Draco, sparse accessors and
non-triangle meshes are refused. Parts under 5 % of the model size get no collision.
