# Grown shapes: bodies, strokes, rocks, trees, grass, ferns
Everything here is a word in a `.rz` script. Units as in the guide.
## blend: rounded shapes that melt into one closed skin
`blend(radius) { shape shape ... }` or `blend(radius, triangle, flat_triangle) { ... }`
- `radius`: how wide neighbors melt together (about half of it shows as a fillet). `0m` = none.
- `triangle`: edge length where the skin curves. Left out: longest side / 90, less for thin parts. `flat_triangle`: edge length where it is flat, twice `triangle` if left out. Set both the same for an even mesh (best for skeletons).
- Shapes thinner than about one `triangle` vanish or tear: use `triangle` smaller than the thinnest fin, ear or toe.
- The braces hold shapes one after another, with `let`, `for`, `if` and your own `fn`. Join shapes in a `fn` with `+`.

Shapes inside the braces:
- `ball(r)` or `ball(rx, ry, rz)`, centered on 0.
- `limb(x,y,z,r, x,y,z,r, ...)`: a smooth curve through the points, `r` thick at each. One word for legs, necks, tails, torsos.
- `fin(thickness, corner radius, x,y,z, x,y,z, x,y,z, ...)`: a flat outline of 3 or more points, going round. It grows by half the thickness all round: a 1 m square 20 mm thick comes out 1.02 m, so draw it that much smaller. Fins, ears, membranes, hands.
- `block(w,h,d, corner radius)`, centered on 0.

Steps for a shape inside the braces (use brackets when you add: `limb(..) + (ball(..) |> move(..))`):
- `move rotate_x rotate_y rotate_z scale mirror("x")` as usual. `flatten("x", 0.5)` squeezes a shape toward its own middle.
- `melt(r)`: its own melting radius. `sharp()`: joins with a sharp crease.
- `carve()` cuts it out of everything written BEFORE it; `carve(1cm)` rounds the rim of the cut.
- `tint("#rrggbb")`: vertex color that fades across the melt. It multiplies the paint, so finish with `paint("#ffffff", 0.5)`.
- `dye("#rrggbb", 3mm)`: colors the skin already written wherever this shape touches it, and changes no form. 3mm is how wide the edge fades. Stripes, spots, socks, a pale chest, a dark nose on ONE skin: `limb(..thin, laid along the skin..) |> dye("#2b2018", 3mm) |> mirror("x")`. Keep `triangle` at or under the fade and set `flat_triangle` the same. Then put fur over all of it: `|> paint("#ffffff", 0.9) |> grain("fur", 6cm)`.

```
show blend(3cm, 8mm) {
  limb(0m,30cm,-20cm,9cm, 0m,32cm,20cm,11cm)                              # torso
  limb(7cm,28cm,16cm,5cm, 8cm,14cm,17cm,3cm, 8cm,3cm,16cm,2.5cm) |> mirror("x")
  ball(8cm) |> move(0m, 42cm, 34cm) |> tint("#e0c090")                    # head
  ball(3cm) |> move(0m, 38cm, 43cm) |> carve(5mm)                         # mouth
} |> paint("#ffffff", 0.7)
```
The result is a normal shape: `move`, `paint`, `texture`, `- cut`, warps and `part` all work. It has exact normals and its own unwrapped sheet (0 to 1, no overlap); `texture(...)` replaces that sheet by its usual pattern mapping. `skeleton` and `clip` (docs/creatures.md) bind to it as to any part; use one even triangle size there.

### Animals by numbers
Set these heights and depths first, build head and trunk only, and look at one side picture (`--views 90:0`) before any fur. Estimates for an average animal; heights from the ground, as parts of the full height H.
| | ear tip | skull top | eye | chin | top of shoulders | elbow | rump top | head wide, long | trunk wide at chest, hips |
|---|---|---|---|---|---|---|---|---|---|
| sitting cat | 1 | 0.86 | 0.77 | 0.66 | 0.63 | 0.30 | 0.33 | 0.25, 0.28 | 0.27, 0.42 |
| sitting dog | 1 | 0.93 | 0.84 | 0.72 | 0.64 | 0.32 | 0.28 | 0.18, 0.32 | 0.26, 0.36 |
| standing cat | 1 | 0.90 | 0.80 | 0.70 | 0.76 | 0.42 | 0.76 | 0.26, 0.30 | 0.27, 0.27 |
| standing dog | 1 | 0.92 | 0.85 | 0.74 | 0.76 | 0.40 | 0.74 | 0.17, 0.34 | 0.24, 0.20 |
- A sitting cat has no visible neck: the chin is level with the shoulders, the back is one bulging curve from skull to rump, and the chest front stands under the nose. From chest to rump it is 0.6 to 0.7 H deep without the tail.
- The haunch is flat, not a ball: about 0.1 H thick and sunk half into the hip. The hind foot lies on the ground right beside the front paws.
- A tail starts as a taper out of the rump and gets thinner to the tip.
- A `dye` colors every part it touches, also a tail lying against a paw. Dye the neighbor again with its own color afterwards.
- Eyes sit IN the head: `carve()` a socket, then lay two thin `limb`s over the ball as lids.

## Strokes: sculpt along points on the skin
Points only have to be NEAR the skin; they are pulled onto it and joined by a smooth curve. One point makes a dimple or bump.
- `press(depth, width, x,y,z, ...)` soft dent. `raise(height, width, ...)` soft swelling (muscle, brow, vein).
- `pinch(height, width, ...)` narrow ridge (spine, lip). `crease_line(depth, width, ...)` narrow fold (mouth, eyelid, gill). Their edge is rounded over about one `triangle`, so a smaller triangle makes them crisper.
- `wrinkle(depth, width, folds, x,y,z, ...)` several folds side by side.
`width` is measured from the line to each side. Keep `triangle` under a third of `width` and depth under the width.
Inside the braces they mix with shapes and take `|> mirror("x")`; after the braces they are steps: `blend(..) {..} |> press(1cm, 3cm, 0m,20cm,10cm)`, before cuts, bends and textures.

## rock
`rock(size, seed, roughness, triangle)`: only `size` (its length) is needed. Stands sunk a little into y = 0. Roughness 0 is smooth, 1 normal, 2 craggy.
`show rock(1.2m, 4) |> paint("#8a8782", 0.9)`

## tree
`tree(kind, height, seed, triangles, "#bark", "#leaf")`: the last four may be left out from the end.
- Kinds: `"broadleaf" "conifer" "palm" "bush" "dead"`. Other seeds give other trees.
- `triangles` is the total for wood and leaves (default 18000, palm 5000, bush 7000, dead 9000). Few triangles give fewer branches and larger leaves; a palm stops near 10000.
- The wood is one closed skin: branches grow out of openings in their parent, thickness follows the pipe rule. Bark coordinates run around (u) and along (v) the branch.
- Leaves are small two-sided meshes in a second material. A `paint` after a tree repaints both; use the two colors instead.
`show tree("broadleaf", 9m, 3)`  `show tree("conifer", 11m, 2, 8000, "#54402f", "#2f5a34")`

## grass and fern
`grass(width, depth, blade height, seed, blades, "#color")`: a patch on y = 0, 5 triangles a blade. `fern(size, seed, fronds, "#color")`. The last three are optional.

## Wind
Trees, grass and ferns have vertex color (`COLOR_0`). Alpha is how far wind may move a point: 0 at the root, 1 at the loosest tip. Red, green and blue shade the leaves. In a shader: `position += wind * COLOR.a`. Materials are opaque, so alpha does not show; do not switch them to blend or cut-out.

## Plain commands
`--emit` shows the JSON: `{"op":"organic","recipe":{"kind":"blend|tree|grass|fern", ...}}`, usable in `create_mesh` and inside every other recipe. Set `"closed": false` for leaves, grass and fern.
