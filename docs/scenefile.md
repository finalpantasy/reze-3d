# Scene file: finished models, lights, camera and air in one short file

A scene is an ordinary `.rz` script. `model("lamp.glb")` puts a finished model in it whole; `film ..` lines hold the camera, light and air.

```
part ground = box(40m, 10cm, 20m) |> move(0m, -5cm, 0m) |> scan("asphalt_04")
part lamps  = for i in 0..10: model("lamp.glb") |> rotate_y(90deg) |> move(i*4m - 18m, 0m, 3m)
part house  = model("house.rz") |> move(0m, 0m, -6m)
part stones = model("stone.glb") |> scatter(ground, 60, 7, 0.6, 1.3)
show bulb("#ffb469", 1500) |> move(0m, 3m, 2m)
film --eye -9,1.6,8 --look 0,1.5,0 --lens 28 --fstop 4
film --env dusk.hdr --ev 0.5
```

    reze film street.rz --out street.png --draft     draws it
    reze make street.rz -o street.glb --no-check     writes one .glb with everything

## Models
- `model("FILE")` takes a `.glb`, or a `.rz` that is built once and kept until it, a file it reads or Reze changes. The path is relative to
  the scene. `for`, `grid(nx, ny, nz, spacing)`, `ring(count, radius)`, `move`, `rotate_y`, `scale` and `name` work as on any shape.
- `ring` and `grid` go after the shape: `model("x.rz") |> ring(5, 1.6m)`.
- Swap a part by changing its line: `part door = model("box/door.glb")` to `part door = model("parts/door.rz")`. No other model is built again.
- Copies share their shapes and pictures: each one more costs a few hundred bytes for every node of the model.
- Contact works on the real surface: `rest_on(model("lamp.glb"), ground)`, `place(..)`, `width(..)`. Without such a question the shape is never opened.
- `model |> scatter(surface, count, seed, smallest, largest, tilt)`: on faces that look up, turned at random, clear of each other. The same seed gives
  the same places. When the ground is full, a remark says how many fitted.
- A model is not painted, cut or bent here. Use `import("lamp.glb")` for one you want to change; that one is unpacked and built like your own shapes.
- Lamps inside a model come along with every copy, its clips play in every copy, its cameras stay out.
- `film`, `shot`, `view`, `make` and `measure` see placed models. `make` says NOT CHECKED for them, and `measure` takes sizes from the file headers.
- `check`, `ship`, `vary`, `mask`, `making`, `expect`, `edit` and packing options of `make`, such as `--lods`, stop with a message: run them on each
  model by itself.
- One `.glb` for each model with its data inside, not written with `--compress` or `--instancing`; the whole scene may hold 4 GB.

## Film lines
Everything after `film` goes to `reze film` as it stands, so `reze film --help` is the list. Write as many lines as you like.
- What you type on the command line wins; `--camera` there replaces the `--eye` and `--look` of the file, `--env` its `--sun`, `--turn`, `--haze` and `--clouds`.
- The files of `--env` and `--job` are looked for beside the scene. A path with spaces stands in quotes. `--out` is always typed.
- A line that starts with `film` in a file taken in by `use` is left out, like its `@` lines.

A mistake names its line: `line 3: model: cannot open 'C:/street/lampp.glb'`. Example: `docs/examples/scenefile/square.rz`.
