# reze shot, reze view: look at a model

Both take a `.rz` script (built in memory, no file written), a `.glb` or a `.gltf`. Both use Vulkan. The default is a hardware graphics adapter.

```
reze shot truck.rz -o truck.png --views 35:25,215:20,90:0 --sheet
reze shot robot.glb -o step.png --clip walk --at 0.5
reze shot truck.rz -o wheel.png --zoom "front wheel" --views 60:10
reze view truck.rz
```

## reze shot

| Option | Meaning |
|---|---|
| `-o FILE.png` | where the picture goes (required) |
| `--views 35:25,215:20` | AROUND:UP in degrees. 0 looks at the front (+Z), 90 at the +X side, up 90 is from above. Default `35:25` |
| `--sheet` | all views in one picture. Without it, several views give `NAME_az35_el25.png` and so on |
| `--size 1280x720` | 16 to 8192 each way |
| `--texture-max 512\|1k\|2k\|4k\|8k\|16k` | Longest source texture edge to keep. Defaults to 4k. The card and memory budget can lower this cap. |
| `--clip NAME --at 0.5` | one moment of an animation, in seconds. NAME can be its number from 0 |
| `--zoom PART` | close-up of the parts whose names hold these words, or of a ball `x,y,z,radius` in meters |
| `--ortho METERS` | parallel rays; the picture is this many meters high |
| `--light studio` or `day` | soft studio (default), or open sky and sun |
| `--sun AROUND:UP`, `--bright 1.5` | where the sun or key light stands, strength of all light |
| `--clay`, `--wire` | plain gray shapes, triangle edges on top |
| `--no-ground` | no shade under the model |
| `--quality 1..8` | 16 passes each, default 4 |
| `--vram MB` | most card memory to use, default 1000. Textures shrink to fit; a model that cannot fit is an error |
| `--card NAME`, `--times`, `--bench N` | which card, time per step (stderr), time per frame |

Prints one JSON line per picture: `file view width height size triangles ms model_mb vram_mb card`, and `frame_ms`
(with `--bench`), `parts` (what `--zoom` found) and `notes` (what the file holds that is not drawn).
Errors go to stderr with exit code 1. A wrong part or clip name lists the names there are. 
## Software Vulkan

On a machine without a GPU, install a CPU Vulkan driver such as Mesa Lavapipe
and choose it explicitly. Start with a small picture.

```sh
reze shot truck.glb -o detail.png --card software --size 256x256 --quality 1
```

The JSON result identifies the driver in `card`. If a CPU driver is missing,
the command reports an error. Without `--card software`, Reze keeps the normal
GPU selection. The interactive viewer still needs a display.

To run the drawing tests on that driver, set `REZE_TEST_SOFTWARE_VULKAN=1`.
This requires actual Vulkan readback even if `REZE_NO_CARD` is also set.

For a close-up of a high-resolution surface, try
`reze shot cloth.glb -o weave.png --zoom Seat --texture-max 8k --notes`.
The same texture option works in `reze view`. Read the source and loaded dimensions in the notes.
An 8192 × 8192 RGBA8 image with all mip levels uses about 341 MiB before other maps and geometry.
Raising the cap preserves available source detail. Smaller inputs keep their own resolution.

## reze view

Takes the same options (except `-o`, `--sheet`, `--quality`, `--bench`). Save the file and the picture follows; if the
new version is broken, the old one stays and the error is shown.

| Input | Does |
|---|---|
| left drag / right, middle or Shift drag / wheel | turn / move / nearer or farther |
| Ctrl+wheel | zoom at the pointer on the plane through the orbit center, parallel to the screen |
| double click or Z | frame the part under the pointer |
| F | frame the whole model |
| 5 | switch between perspective and orthographic projection |
| B | switch between the current view and the previous one |
| M, V | mark the current view, return to the marked view or the opening view if none is marked |
| Space, N, `,` `.` | play or pause, next clip, step back or on |
| W, C, G, L | wireframe, clay, ground, studio or day light |
| 1 2 3 7, R, H, Esc | front, back, side, top; read the file again; help; close |

Press 5 to inspect proportions without perspective. The point you orbit around stays centered,
and the scale at that depth stays the same within the camera's zoom limits. Press B to undo
the switch or 5 to switch back at the current scale.

The corner shows the projection (Persp or Ortho), part under the mouse, frame time, triangles and card memory.
Press H for controls. The text wraps to fit the window. If a reload fails, the warning appears first.
On a successful reload, a paused animation keeps its clip and time, including frame zero.
If the saved clip ends before the paused time, the viewer shows its last frame. Removing the selected clip restores the rest pose.

Point at a wheel and press Z. Orbit, pan or zoom to inspect it, then press B to return to the exact view you started
from. Press B again to revisit the close-up. Framing a part, framing the whole model and choosing a numbered view
each set a new return point. With `--ortho`, framing adjusts the height of the picture to fit the part or model.

To compare revisions, press M at the angle you want to keep. Inspect other parts, edit the model and save it.
Press V to return to the same camera on the updated model. Press B to resume inspecting. The mark lasts until
you press M again or close the window. It stores only the camera, so animation and lighting stay as you set them.

For scripts and tests: `--no-focus` (does not take the keyboard), `--close-after SECONDS`, `--play`, `--keys wc` (keys
pressed at the start), `--save P.png` (the picture at the end). Prints JSON lines with `event` = `open`, `reloaded`,
`error` or `closed` (with `frames`, `frame_ms`, `vram_mb`).

## What is drawn

Metal/rough, normal, occlusion and glow maps, clear coat, specular, IOR, glass (tinted, not bent), unlit, cut-out and
see-through parts (cut-outs keep their size and color far away), both UV sets, texture moves, vertex colors, instances, skins, morphs, all clip types, meshopt and
quantized files, PNG, JPEG and KTX2 textures.
Not drawn: Draco meshes (error), WebP textures, lines and points (note). Glowing parts do not light others, and shiny
parts mirror only what the picture itself shows.
