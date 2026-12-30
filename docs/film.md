# reze film: photographic pictures

Follows light from the camera through the model, as film studios do: bounced light, soft shadows, true reflections,
glass that bends light. Takes a `.rz`, `.glb` or `.gltf`. Works on any Vulkan card that reads compressed pictures; ray tracing cores
are used where the card has them.

```
reze film truck.glb --out truck.png
reze film truck.glb --out lot.png --env parking_lot.hdr --camera 215:5
reze film truck.glb --out detail.png --env studio --lens 85 --fstop 2.8 --focus 0.4:0.5
reze film dog.glb --out dog.png --clip walk --frames 48 --shutter 0.5
```

For one picture, `--clip NAME --at SECONDS` holds the last pose if the time is past the end, as `reze shot` does.
With more than one frame, the clip repeats unless the animation sets `extras.loop` to `false`, as a creature's `once` clip does.

`reze film --help` lists every option. What to pick:

- **The surroundings make the picture.** A light picture (`.hdr`, `.exr`) of a real place looks most real: its ground is laid
  under the model and catches the shadows, and its sun becomes a sharp lamp. `sky` computes air, clouds and sun; `studio`
  has five soft lamps that follow the camera.
- **Brightness is metered** like with a hand-held meter; `--ev 1` is one stop brighter.
- **Highlights.** `--glint 60:40` puts a light at 60 degrees around, 40 up, that is seen only in paint, chrome and glass. It draws the
  shape of a dark car or a bottle and changes nothing else: no light on the floor, no shadow. Wider and brighter: `60:40:30:20`.
- **Glass.** `--glass auto` makes smooth see-through materials without a texture into thin panes that mirror; `solid` makes them
  bend light like a block (closed shapes only); `file` keeps plain see-through. Real transmission materials are always followed.
- **Samples** are the most a pixel gets; calm pixels stop early (`--noise`). 128 is plenty for most pictures, dark rooms want more.
- **Each side of a finished map must be at least 4096 pixels.** A 4096 × 8192 map and an 8192 × 8192 map both qualify. Use `--draft` for smaller maps or unknown dimensions. The JSON result then says `draft`. This check uses the source file. Film can still reduce a texture to fit its 8192 pixel edge limit or memory budget.
- `--exr` also saves the light itself; `--job FILE.json` writes camera, sun, ground and sky for another program.

The noise cleaner is Intel Open Image Denoise 2, looked for in `REZE_OIDN`, an `oidn` folder beside the program, and an
installed Blender. Without it the picture is saved as it is, and `notes` says so.

Prints one JSON line per picture; `ms` is the whole picture, `trace_ms` the light, `clean_ms` the cleaning.
After the last frame of a film, `film.bad` names the frames to look at again, with their second: broken light, one flat color, or a
thing that is there (or gone) for one frame only. `film.still` says when nothing moved although a clip or an orbit was asked for.

## Cards without ray tracing cores
On an older card (a GTX 1080 Ti, say) Reze makes its own tree of the model and follows the rays through it. This is chosen by
itself, and the picture is the same but for noise. `--rays` forces a way, to compare them on one card: `cores`, `tree` (a tree for each
shape, cheap to move), `flat` (one tree over everything where it stands: faster to follow, made again when anything moves) or `auto`.
The JSON line then has `rays`. A processor's built-in graphics are only used when `--card` names them.

## Rendering on a CPU

With a recent Mesa Lavapipe driver you can check a frame on a headless host.

```sh
reze film truck.glb --out frame.png --env studio --card software --size 192x192 --samples 8 --draft
```

Rendering on a CPU can take minutes even at this size. Use `--rays auto`,
`tree` or `flat`. Hardware ray tracing cores are unavailable on this path.
Film needs a Vulkan driver with BC texture support, binding arrays, and room
for 15 storage buffers in a compute stage. A driver that works for `shot`
may have lower limits. Reze reports the missing capability before tracing.

## Not there yet
Clear-coat normal maps, sheen and specular textures, brushed-metal direction, thin films, skin and other light under the surface, hair, smoke. The
file's own sun lamp is left out in favor of `--sun`.

## Working on it
`REZE_FILM_SHADER=film.wgsl` reads the shader from disk, `REZE_FILM_RAYS=rays.wgsl` the part that walks our own tree; the test `the_shader_is_sound` checks it without a card.
`cargo run -p reze-film --example film -- MODEL.glb --out P.png` skips building the whole program.
`examples/cycles.py` and `examples/filmcompare.rs` draw and compare the same `--job` in Blender Cycles.

The programs the driver makes from the shader are kept in the cache folder (`REZE_CACHE_DIR`, or `reze/cache` of this user) as
`.rezeprog`, one file for each card, driver, shader and build; `--no-cache` leaves them alone. A damaged or foreign file is made again.
