# Smooth bodies in .rz scripts
For car bodies, fuselages, wings, hulls, grips, bottles, helmets. Units, `let`, `fn`, `|>` as in GUIDE.md.

## 1. Outlines (flat sections; not shapes yet)
An outline lies in x/y and faces +z. `move`, `rotate_x/y/z`, `scale` work on it like on a shape.
- `oval(width, height, squareness)`: squareness 2 = ellipse (default), 3 to 5 = soft box, up to 20.
- `outline(bow, x,y,r, x,y,r, ...)`: corners anticlockwise, a radius each. `bow` crowns every side outward by that share of its length: 0 = flat, 0.03 = car-like. A list works too, `outline(0, for i in 0..12: [5cm*cos(i*30deg), 5cm*sin(i*30deg)])`: `[x, y]` is a sharp corner, `[x, y, r]` a rounded one. Flat sides look dead in reflections.
- `half(bow, x,y,r, ...)`: the x >= 0 half only, listed bottom to top; the other half is mirrored. A point at x = 0m is a keel or a ridge.
- `airfoil("2412", chord)`: NACA 4-digit, nose toward -x, origin at a quarter of the chord.
- Radius 0m on the same corner in EVERY section makes a sharp crease line along the body.
- `outline |> crease()` lets the surface turn a hard corner across the body at that section.

## 2. skin(start, end, outline, outline, ...)
One closed surface through the outlines in order. `start` and `end` are lengths: how far a rounded end bulges past the first/last outline, 0m = flat with a sharp rim. `"open"` instead of a length = a mouth there once `shell` hollows it.
- Curvature is continuous along the body and around it. Two equal outlines (only moved) give an exactly straight stretch between them.
- Give all outlines the same number of corners, in the same order: corner 3 runs into corner 3. Ovals blend with ovals best. Airfoils only blend with airfoils.
- Outlines must follow the body in order, all facing along it. For a body along x, add `|> rotate_y(90deg)` to the finished skin.
- Fewer outlines are smoother: 4 to 7 do a car. Wide corner radii (20 cm and up on a car) and a bow near 0.05 give calm reflections; tight ones pinch where a cabin runs into a hood.
- A bulge you did not ask for: neighboring outlines change size too suddenly, add one between or move them apart.
```
let grip = skin(8mm, 4mm, oval(26mm,30mm,2.3), oval(30mm,36mm,2.6) |> move(0m,0m,7cm), oval(24mm,26mm) |> move(0m,0m,16cm))
show grip |> lacquer("#222222", 0.3)
```

**Sections from numbers.** A `for` loop makes the outlines: scale, turn and shift them by `i`. `mid(a, b, share)` is the outline between two others (0 = a, 1 = b), whatever their kinds. Order the steps scale, turn, move. For a body along a curve, make it straight and add `|> bend_along(points)`, or turn the sections as here:
```
let mouth = outline(0.05, 0m-9cm,0m-5cm,4cm, 9cm,0m-5cm,4cm, 7cm,7cm,4cm, 0m-7cm,7cm,4cm)
let spiral = skin(6mm, "open", for i in 0..25:
  mid(oval(9cm, 10cm), mouth, i/24) |> scale(0.14 + 0.86*(i/24)*(i/24)) |> move(2cm + 9cm*(i/24)*(i/24), 0m, 0m)
    |> rotate_y(0deg - i*30deg) |> move(0m, 0m - 14cm*(i/24)*(i/24), 0m))
show spiral |> shell(2mm) |> lacquer("#d9b48c", 0.25)
```

## 3. wing("root code", span, root chord, tip chord, sweep, dihedral, twist, "tip code")
One half, the left wing of a thing that faces +z (move its root off x = 0 into the fuselage before mirroring, or the two flat ends coincide): root at x = 0 with a flat end, tip at +x, nose toward +z. The last four may be left out. Thickness is the last two digits of the code ("2412" = 12% of the chord). Sweep is measured on the quarter-chord line; positive twist lifts the tip's nose. Winglets, blades and fins: `skin` through your own `airfoil` outlines, or `wing(...) |> rotate_z(90deg)` for a fin.
```
show wing("2414", 16m, 6.4m, 1.7m, 27deg, 5deg, -3deg, "0010") |> move(20cm,0m,0m) |> mirror("x")
```

## 4. cage(steps, "faces", "sharp edges", x,y,z, x,y,z, ...)
Smooths a coarse closed cage (3 steps is usual; more are allowed up to 4,000,000 triangles, as for `subdiv`). Faces list point numbers from 0, separated by commas. Sharp edges are `a-b` (fully sharp) or `a-b:2` (0 to 10, a tight radius at 1 to 3); "" for none.
```
show cage(3, "0 3 2 1, 4 5 6 7, 0 1 5 4, 1 2 6 5, 2 3 7 6, 3 0 4 7", "0-1 1-2 2-3 3-0",
  0m,0m,0m, 1m,0m,0m, 1m,1m,0m, 0m,1m,0m, 0m,0m,1m, 1m,0m,1m, 1m,1m,1m, 0m,1m,1m)
```

## 5. panel(body, outline, gap, depth) and opening(body, outline, gap, depth)
`panel` is the loose door, hood or hatch; `opening` is the body with the matching hole. Use both with the same values: they fit with an even gap measured along the surface, and both edges are rounded. The door keeps the exact curve of the body.
- Hold the outline outside the body, facing AWAY from it. Left side (+x, when the front is +z): `outline(...) |> rotate_y(90deg) |> move(2m,0m,0m)`; there the outline's x runs toward -z. Top: `rotate_x(-90deg)`, x stays x and y runs toward -z. Right side: the same outline `|> scale(-1,1,1)`.
- The outline must land wholly on the side it faces. Round ends that curve out of sight give an error.
- On a solid body the hole is a recess `depth` + `gap` deep. On a `shell` whose wall is no thicker than about `depth` it goes right through.
- Body and outline are single solids: cut before joining with `+`. Several holes: nest `opening`. Cut wheel arches with `-` last.
```
let body = skin(5cm, 5cm, half(0.03, 60cm,20cm,8cm, 80cm,60cm,30cm, 50cm,1.2m,20cm), half(0.03, 60cm,20cm,8cm, 80cm,60cm,30cm, 50cm,1.2m,20cm) |> move(0m,0m,3m))
let door = outline(0, 0m-50cm,35cm,5cm, 50cm,35cm,5cm, 50cm,85cm,5cm, 0m-50cm,85cm,5cm) |> rotate_y(90deg) |> move(2m,0m,1.5m)
show opening(body, door, 4mm, 25mm) |> lacquer("#223344")
part door at (80cm, 60cm, 2m) = panel(body, door, 4mm, 25mm) |> lacquer("#223344")
```

## 6. shell(body, thickness)
Hollows a closed body, wall of even thickness inside the old surface. Keep the wall under about half the tightest outside corner radius, or the inside folds over itself there. It stays closed, inside and out: open it with `opening`, `-`, or an `"open"` end in `skin`, which gets a rim as thick as the wall (put `shell` before any cut).
```
let bottle = skin(0m, 0m, oval(7cm,7cm), oval(7cm,7cm) |> move(0m,0m,11cm), oval(3cm,3cm) |> move(0m,0m,16cm), oval(3cm,3cm) |> move(0m,0m,19cm))
show opening(shell(bottle, 2mm), oval(2cm,2cm) |> move(0m,0m,1m), 0.6mm, 2mm) |> rotate_x(-90deg)
```

## 7. Details on a curved body
- One part: `place(part, on: body, at: on(body, "down", from: p), gap: 0m-1mm)` (`on` looks down from p): turned to the surface; a negative gap sinks it. See scene.md.
- A line of parts: `part |> along(count or spacing, body, p, q, ...)`. The curve through the points is pulled onto the body, +y points away from it, +z along the line. Each copy sinks until its whole underside is in the surface.
- A strip, seam, vein or stripe: `bar |> bend_along(body, p, q, ...)`. The bar's length (z) is stretched to run from the first point to the last, y = 0 is the surface, and its width follows the body too.
- Parts all over: `part |> scatter(body, count, seed)`. See modifiers.md.
- Draw parts with their underside at y = 0. Points only need to be near the body, no more than about a quarter turn apart; repeat the first point at the end to go all the way round. `for i in 0..9: [x, y, z]` makes points.
```
let body = skin(6cm, 6cm, oval(30cm,20cm), oval(40cm,30cm) |> move(0m,0m,25cm), oval(24cm,18cm) |> move(0m,0m,60cm))
show body |> lacquer("#223344")
show box(3cm, 4mm, 1m) |> move(0m, 2mm, 0m) |> bend_along(body, [0m,20cm,0m], [0m,20cm,30cm], [0m,20cm,60cm]) |> paint("#d0a030")
show sphere(6mm) |> along(4cm, body, for i in 0..9: [25cm*cos(i*45deg), 20cm*sin(i*45deg), 25cm]) |> paint("#eeeeee")
show place(cylinder(4cm, 2cm) |> paint("#aa2222"), on: body, at: on(body, "right", from: [1m, 5cm, 40cm]), facing: "left", gap: 0m-3mm)
```

## Checking a surface
Paint it `lacquer("#0b0d12", 0.12)` and look at a close-up: highlights should run on without kinks or wobbles. Full examples: docs/surfaces/sedan.rz (doors, hood, glass) and docs/surfaces/airliner.rz.

## 8. wrap_on(body, side): knurling, ribs, vents, raised text on a curved body
Draw the detail flat, facing +z: x, y say where, z is the height over the surface (z = 0 is the surface, so let it reach a little below to join). `side` is `"+z" "-z" "+x" "-x" "+y" "-y"`: the detail is stamped onto that side, read from outside, x and y in the body's own place (on `"+y"`, y runs toward -z; on `"+x"`, x runs toward -z). `"around"` wraps it round the body's upright axis: x is the way round from +z, y the height; the radius follows the body.
`body - (detail |> wrap_on(body, "+z"))` engraves it. Several solids keep their places. A point that misses the body, or a width over the way round, is an error.
```
let can = cylinder(30mm, 70mm, 64)
show can
show text3d("REZE", 14mm, 2mm) |> move(0mm, 35mm, 0mm) |> wrap_on(can, "+z") |> paint("#1d4e89", 0.4)
let stud = cylinder(1.2mm, 2mm, 4) |> rotate_x(90deg)
show (for i in 0..30: for j in 0..4: stud |> move((i - 14.5)*6mm, 8mm + j*3mm, 0mm)) |> wrap_on(can, "around")
```

## 9. height_grid("file.asc", wide, high, base): ground from a file of heights
For procedural land with a flat building site or road, see [terrain](terrain.md) or run `reze guide terrain`.

An ESRI `.asc` grid, or plain rows of numbers split by spaces or commas; the path is beside the script. A closed solid on y = 0, `wide` along x, the first row at the back (-z). `high` is from the lowest to the highest value; leave it out for an `.asc` to keep the true proportion. `base` is the thickness under the lowest point (2% of wide).
```text
show height_grid("hill.asc", 2m, 30cm, 2cm) |> paint("#6b8f4e", 0.8)
```
