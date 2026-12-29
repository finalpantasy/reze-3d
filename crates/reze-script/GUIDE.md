# Reze scripts (.rz) in one page
`reze make F.rz -o D.glb --sheet P.png [--zoom part] [--set name=value]` is one round: draft, check (every clip), pictures, what changed. Last `-o F.glb --textures 4k`. `reze shot D.glb -o P.png --clip open --at 1` shows a moment.
Read `reze guide words` (every word: look before calling a thing missing), `looks` and the pages your model needs BEFORE writing: `motion` (joints, clips) | `placing` (on a surface, measure) | `parts` (ready bolts, hoses, wheels, windows, walls, roofs) | `organic` (one skin: animals, trees, rocks) | `surfaces` (skin, panel, opening: cars, bottles) | `modifiers` (rows, bends, cuts) | `materials` (wear layers, lettering, scans) | `light` (real lamps, night) | `export` (small files) | `creatures` | `physics`. `reze guide WORD` and `reze examples WORD` search.
Meters, y up, +z forward. Lines start with `let name = ..`, `fn name(a, b) = ..`, `warp`, `show shape`, `part` or `@`. `#` is a comment.
A body may be a block, worth its last line: `{ let a = box(1m,1m,1m)  a }`. Also `if c then a else b`; `for i in 0..4: shape` joins them (i = 0 to 3); with a `let` inside, put the body in `{ }`.
Lengths and angles carry units (m cm mm deg); counts, steps, scale, roughness and metal are plain numbers. Write `w + 1m`, not `w + 1`.
`a + b` joins, `a - b` cuts b out of a. `x |> step(...)` passes x on and binds LAST: `a + b |> paint(..)` paints both; write `(a |> paint(..)) + (b |> move(..))`.

Shapes: box(w,h,d) centered; cylinder(r,h,sides) and cone(r1,r2,h,sides) stand on y=0, axis y; sphere(r,n); torus(r,tube,n,n2) flat; nothing().
- prism(depth, edge, x,y,r, x,y,r, ...): an outline with a corner radius per point (0m = sharp), `depth` thick, centered on z=0. `edge` rounds the rims (0m = none); each corner radius 0m or larger than `edge`.
- hull(...): the same, sliced every 6 cm so a warp can bend it along z.
- lathe(sides, r,y, r,y, ...): a profile spun round the y axis. End on the first point for a ring. Last `angle: 90deg`: only that far, +x toward -z.
- tube(r, bend, x,y,z, x,y,z, ...): a bar, corners bent at radius `bend`: larger than r, shorter than each leg. `end: 1cm` tapers it.
Side view outline: draw it with x = -z, then rotate_y(90deg). rotate_z(-90deg) turns the y axis to x, rotate_x(90deg) to +z.

Steps: move(x,y,z) rotate_x/y/z(angle) about 0,0,0; scale(s) or scale(x,y,z); mirror("x") adds the mirrored copy; bevel(size, steps) rounds sharp edges; a |> common(b) keeps only the overlap.
Bends: twist(angle/len) taper(1/len) wrap(radius) lump(amount,size). Your own: `warp name(k) = [x, y + k*z, z]` with + - * / sin cos sqrt; units must cancel: `z - y*y*1.1/1m`.

Looks: paint("#rrggbb", rough, metal), lacquer("#c", rough) is clear-coated paint or glazed ceramic, glow("#c", strength), glass("#c", 0..1 (low is clearer), rough).
texture("kind", repeat length?, "#color1", "#color2") : wood planks brick stone concrete checker plaster roof_tile. One color: metal tread weathered_paint diamond_plate woven_fabric anodized_titanium perforated_heat_shield interior_upholstery cast_bronze_patina machined_rim.
finish("car_paint", "#c", rough?, metal?): real relief and gloss: car_paint molded_plastic soft_plastic tire_rubber chassis_paint chrome polished_aluminum satin_aluminum cast_aluminum machined_steel seat_cloth velour headliner carpet.
scan("red_brick_04", "#tint"?): photo-scanned, real size. Names: reze scans. Any look takes wear, dirt, rust, wet.
A look repaints its whole shape: paint small parts first, then join. Reuse: `fn brass(s) = s |> paint(..)`.
Texture a part BEFORE moving or turning it: the pattern travels along. A cut keeps the look of the body it cuts.

Named parts: `part lid at (0m, 20cm, -10cm) = shape` makes a node `lid` with its pivot there. Draw it where it sits. All `show` lines make the part `body`.
Moving parts: `part lid at (0m, 20cm, -10cm) on body hinge x -100deg..0deg = shape`, also `slide z`, `spin x`; then `clip open(2s) { lid 0s: 0deg, 2s: -100deg smooth }` or `clip roll(2s) loop { wheel spin 1turn }`. 0 is the pose as drawn. Leave 1-2 mm round a moving part. Only for a solid pin in its hole add `within 4mm` (just over the pin radius) after the range: overlaps that near are not checked.
Surfaces in one place flicker: 2 mm apart.
