# Changelog

Reze has no numbered releases yet. The language can still change before version 1.0.

## December 2026

### Scenes
- One short script places many finished models with lamps, camera and light: `model("lamp.glb")`, `scatter` for models, and `film ..` lines. Copies share shapes and pictures. See `reze guide scenefile`.

### Models to learn from
- Four finished props with their scripts in [`showcase`](showcase/README.md): a vending machine, a public phone, a post box and a garden lantern.

### Files
- FBX files written by Reze open in Blender. Blender refused the earlier ones.
- STL and 3MF keep repeated parts at their real size, and warn when extra faces cancel out.
- Broken GLB files are refused with a message: faces, joints or indexes that point at nothing.
- Hidden scenes and unused detail levels no longer come along when a GLB is opened.
- Changing the unit or the up axis of a GLB keeps its shape keys.

### Game files (`reze ship`)
- A part that repeats is stored once per detail level.
- Shape keys stay with their meshes in every detail level.
- Compressed positions keep their scale and size.
- A file that uses instancing is refused, because its report would be wrong.

### Editing
- Local edits keep millimeter details on models with parts that are far apart.
- Local edits keep textures lined up on faces that are rebuilt.
- Cutting, rounding, dropping or draping an animated import now stops with a message. Before, the animation was lost. Ask for a still copy when that is what you want.

### For AI agents
- One model can no longer overwrite the file of another, or a script it was made from.
- Failed `# expect` promises are reported by `vary`, `check` and `ship` too.
- One call measures up to 16 parts, gaps and points.
- Each comparison view remembers its own earlier model.
- Close-ups stay on a part while it moves.

### Pictures
- Lamps move with the part that holds them.
- A still shows the last pose of a clip, and clips that play once stop at the end.
- `reze view` can frame one part and mark a camera to compare from.

### Speed
- Heavy joins work only along the seam where two shapes meet.
- Distance checks skip groups of triangles that are far away.
- Opening OBJ, STL, PLY and FBX files with a million triangles takes under a second on our test PC.
