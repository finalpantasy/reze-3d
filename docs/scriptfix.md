# Script additions: fineness, lists, loops of parts and joints, values in `@` lines
## Fineness: `detail`, `max_edge`, `max_triangles`
- `detail 1mm` on a line before the shapes: no curve strays further than that from the true shape. It sets the steps of tubes, prisms, hulls, bevels, cylinders, cones, spheres and tori, and how closely flat faces follow a bend. Shapes with their own number of sides, and `lathe`, keep it.
- `shape |> detail(0.25mm)`: the same for one shape. Write it last on the line that makes the shape; it wins over the `detail` line.
- `shape |> bow() |> max_edge(5cm)`, or a line `max_edge 5cm`: after a warp no edge is longer than that.
- `max_triangles 40000`, or `reze make FILE.rz -o OUT.glb --max-triangles 40000`: picks the finest `detail` that keeps the target. If that can't be done, the model is made as usual and a remark says so.
- A warp, twist, taper or wrap splits coarse faces by itself, so they follow the bend to about 1/250 of the size of the shape; faces that stay flat are left alone. `detail` or `max_edge` say it exactly:
```text
warp bow() = [x, y, z + y*y/1m]
show prism(10mm,0m, -10cm,0m,0m, 10cm,0m,0m, 10cm,40cm,0m, -10cm,40cm,0m) |> bow() |> detail(0.25mm)
```

## Lists
`[1m, 2m, 3m]`; `list[0]` is the first value (no space before the bracket); `len(list)`; `a + b` joins two lists. A list in a call stands for its values, so points can have names:
```text
let pts = [[0m,0m,0m], [0m,0m,7cm], [0m,45cm,7cm]]
show tube(1cm, 3cm, pts)
show for p in pts: sphere(2cm) |> move(p)
show lathe(12, for i in 0..5: [10cm*sin(i*45deg), 10cm*cos(i*45deg)])
```
A `for` whose body is a shape joins the shapes; with any other body it makes a list.

## Parts in a loop
`$( )` puts a value into a name. Use `{ }` for more than one line; `let`, `part`, `show`, `@`, `for` and the lines of moving parts work inside.
```text
for i in 0..3 {
  let x = i*1m
  part "door_$(i)" at (x, 0m, 0m) = box(80cm,2m,4cm) |> move(x + 40cm, 1m, 0m)
  part "knob_$(i)" at (x + 70cm, 1m, 0m) on "door_$(i)" = sphere(3cm) |> move(x + 70cm, 1m, 4cm)
}
```
Positions are always those of the finished model at rest, also for a part `on` another: nothing is added up. A parent that turns takes its parts along. In a clip, `translation` keys of a part `on` another count from that parent. A looped part may have a joint that uses the loop value (`hinge x 0deg..(i + 1)*20deg`).
Lines `drive`, `pin`, `ram`, `touch`, `socket`, `track` and `clip` take such names too. In the formula of a `drive`, a quoted name stands for that part. Inside a clip, `for` repeats tracks:
```text
part axle at (0m, 0m, 0m) spin x = cylinder(3cm, 10cm)
for i in 1..4 {
  part "wheel_$(i)" at (i*1m, 0m, 0m) spin x = cylinder(i*10cm, 10cm) |> move(i*1m, 0m, 0m)
  part "lamp_$(i)" at (i*1m, 1m, 0m) hinge x = box(5cm,5cm,5cm) |> move(i*1m, 1m, 0m)
  drive "wheel_$(i)" = axle / i
}
clip go(2s) loop {
  axle spin 6turn
  for i in 1..4 { "lamp_$(i)" 0s: 0deg, 1s: i*20deg, 2s: 0deg }
}
```

## Values in `@` lines
`$( )` also works in `@` lines: lengths come out in meters, angles in radians, lists as lists. `key(seconds, [x,y,z])` and `key(seconds, [axis], angle)` make keyframes:
```text
let open = 80deg
part door = box(1m,2m,4cm)
@ {"op":"create_clip","id":"swing","duration_s":2,"tracks":[{"node_id":"door","path":"rotation","keyframes":$(for i in 0..5: key(i/2, [0,1,0], open*sin(i*45deg)))}]}
```
`rotation` keys take `"value":[x,y,z,w]` or `"axis"` with `"angle"`. Keep less than 180 degrees between two keys.

## Small ones
- `.9m`, `taper(3/m)` (the same as `3/1m`), `abs(a)`, `min(a,b,..)`, `max(a,b,..)`, `pow(a, 2)`, `sqrt(3m*3m + 4m*4m)` and `hypot(3m, 4m)`, both 5m; these also work in a warp. There `pow` takes any power above 0. One that is not whole needs a base of 0 or more and is best given a plain number: `z - pow(abs(x)/1m, 2.4)*30cm`; a length counts in meters.
- `reze make` prints remarks as `FILE.rz: line N: ...` and still makes the model: a lathe outline left open (closed with flat discs), and rounding that does not fit (tube bends, prism corners and edges, bevels; five of these at most, then how many more). A shape the engine can't make names the line of the step that failed.
- `reze make --help` lists the options. `--emit FILE.jsonl` without `-o` adds an export beside the script, so running that file leaves a model.
