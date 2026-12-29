# Scene: measure, place by contact, names, reuse, lights (lane scene)
Do not guess coordinates in a `.rz` script: ask the shapes, then place by contact. Directions are words or `[x,y,z]`:
`up down left right front back`. Front is +z, **left is +x** (the thing's own left), right is -x. `"+x"` also works.

## Points
`[1m, 0m, 20cm]` is a point. `p + q`, `p - q`, `p*2`, `x(p) y(p) z(p)`, `length(p)`, `mid(p, q)`. `move(p)`, `tube(r, bend, p, q, ...)` and `part a at p` take points.
Also new: `min max abs floor round atan`, and `==` between texts.

## Questions about a shape (exact, from the built surface; cached and reused by the build)
- `width height depth` (along x, y, z), `min_x .. max_z`: lengths. `size(s)`, `center(s)`: points. `let top = max_y(cab)`
- `print top = max_y(cab)` on its own line shows the value in the output of `reze make` (under `"print"`).
- `spot(s, 0.5, 1, 0.5)`: point inside its box by shares 0..1 of x, y, z.
- `on(s, "down", from: p)`: surface point a ray from p hits. Without `from` it comes from outside through the middle. `facing(point)` is the way the surface looks there.
- `nearest(s, p)`: closest surface point to a point or shape. `distance(a, b)`: 0 when touching or overlapping. `touches(a, b)`: yes/no within 0.05 mm, for `if`.

## Placing by contact
- `place(part, on: wall, at: spot(wall, 0.2, 0.7, 1), facing: "front")`: turned to the surface and slid until it touches. More: `gap: 2mm` (negative sinks in), `turn: 30deg` about the surface normal, `by: "back"` the side of the part that touches (normally the bottom).
  `at` with `facing` looks straight at that side, so the coordinate toward it does not matter. `at` alone takes the nearest surface, or the exact point of `on(..)`. Neither: middle of the top.
- `mount(part, "back")` marks the origin of a part as its contact point and that side as the one that touches; library parts have this.
- `rest_on(part, ground, gap: 0m)`: drops it straight down. `slide(part, "back", to: wall, gap: 0m)`: pushes until contact.
- `align(part, other, "left top", inset: 5cm)`: makes sides flush. Also `front back bottom center center_x center_y center_z`; directions you leave out stay.
- `stack(a, b, c, toward: "up", gap: 1cm)`: each touches the ones before. `aim(part, p, q)`: puts the part's origin on p with its +y toward q.
```
let ladder1 = ladder(3m) |> rotate_x(-15deg) |> rest_on(ground) |> slide("back", to: wall)
```

## Names
`name(shape, "wheel", i)` calls it `wheel_0`, `wheel_1`... `*` is any text, `?` one letter, commas join patterns.
`reze make --pieces` writes every named piece as its own node, called after its part: `plate_bolt_0`. Pieces of one name that
do not touch are numbered, and the fasteners of the built-in parts already have names (`bolt`, `screw`, `nut`, `washer`, `rivet`).
Without the flag they stay merged with their part, which draws faster. A worn or lettered look bakes its own pictures for each node.
- `change "wheel_*" |> paint("#222222")`: a line that acts on every matching part or name so far.
- `car |> change("door_l*", paint("#fff000"), move(x: 1cm))`: the same for one shape. Each named group goes through the steps alone, so a function can use its own `center(w)`; `it` stands for the group.
- `pick(car, "wheel_*")` and `without(car, "wheel_*")`. A `part gate = ..` can be used later as `gate`.

## Functions and files
- `fn leg(h, r = 3cm, foot = r*2) = ..` has defaults; call `leg(70cm, foot: 9cm)`. Built-ins take names too: `box(w: 1m, h: 2m, d: 3m)`, `move(y: 3cm)`, `paint("#fff000", metal: 1)`.
- `use "table.rz" (size: 2m) as big`: runs the file with its `let size` replaced. Its functions are `big_leg(..)`, all it shows is the shape `big`, its parts are names in it. Without `as`: `leg(..)` and `table`. Its own lets stay private; `@` lines and turning points are not taken over.

To place finished models whole, a hundred lamps at the cost of one: `model("lamp.glb")`, see [scenefile.md](scenefile.md) (`reze guide scenefile`).

## Built-in parts: `use "parts"` (list with sizes: `reze guide parts`)
bolt screw nut washer hinge handle knob lever bearing gear spring chain_link chain | tyre rim wheel cart_wheel (axle along x) | fitting hose wire | wall_lamp pendant post_lamp round_lamp (with real light) | window door railing ladder.
Many more with real sizes (fasteners, pipes, machine, vehicle and house parts, halves that move): [parts.md](parts.md).
```
use "parts"
show door(open: 40deg) + hose(on(tank, "left", from: p), on(pump, "down", from: q), r: 12mm)
show for i in 0..4: place(bolt(12mm, 40mm), on: plate, at: spot(plate, 0.1 + 0.8*(i%2), 1, 0.1 + 0.8*floor(i/2)), facing: "up")
```
More shapes: `coil(r, wire, high, turns, sides?, strands?)`, a spring or a rope wound round a post (r runs to the middle of the wire: post radius + wire), and `strand(r, p, q, sag: 10cm)`. Rope with its three strands showing, wound and with bound ends: `use "parts"`, then `rope_round(post_radius, rope_radius, turns)`.

## Lights and cameras (in the .glb as KHR_lights_punctual and cameras)
They are pieces of a shape: move, turn, place, mirror and name them like the rest. Lights start at the origin and shine down.
- `bulb("#ffd9a0", 800, range: 6m)`, `spot_light("#ffffff", 1500, 40deg, from: p, to: q)`: lumens; the angle is the whole cone. `sun("#fff4e0", 3, from: p, to: q)`: lux.
- A lamp set in a curved car body: `reze guide headlamp`.
- A glowing part (`neon`, `glow`) is not a light. Put the light 1 to 3 cm outside the glass, or the lamp shades itself. A sign lamp needs two: a wide one for the sign, a narrow one (40deg) aimed low for the pool on the wall.
- `reze shot` leaves lights out and says so in `notes`. To see them at dusk: `reze film FILE.glb --out P.png --draft --raw-light --sun 180:0.5` (without `--raw-light` daylight drowns them; `--camera 20:5`, `--ev 3` when too dark). `make` prints `"lights": N`.
- `camera(from: [4m,2m,8m], to: center(car), angle: 40deg, name: "front")`: vertical angle.
JSONL: `{"op":"attach_light","node":"n","light":{"kind":"spot","color":[1,1,1],"intensity":100,"inner":0.3,"outer":0.5}}`, `{"op":"attach_camera","node":"n","camera":{"yfov":0.7}}`; both look along the node's -z.

Example: `docs/examples/fence.rz`. Bends (`twist` and your warps) do not move lights.
