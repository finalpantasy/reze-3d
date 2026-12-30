# Quick answers for Reze scripts

Use `reze guide quick` for the basics or add a topic, for example
`reze guide quick materials`. Each block is a standalone script.

## start

Write lengths with units and angles in degrees. Y points up and +Z faces forward.
A box is centered. A cylinder starts at y = 0 and takes a radius.
The pipe applies to everything on its left, so group a step on one piece.

```rz
let plate = box(8cm, 6mm, 4cm) |> move(0m, 3mm, 0m)
let hole = cylinder(6mm, 8mm, 32) |> move(0m, -1mm, 0m)
show (plate - hole) |> bevel(0.5mm, 2) |> paint("#308b91", 0.4)
```

Use `a + b` to join parts. Build with `reze make part.rz -o part.glb`.
Try `reze guide quick placing`, `quick paint`, or `quick motion`.

## placing

Measure geometry after transforms. `min_y(base)` is its lowest point.
`max_y(base)` is the top. `width`, `height` and `depth` follow X, Y and Z.

```rz
let base = box(40cm, 6cm, 24cm) |> move(0m, 3cm, 0m)
let post = cylinder(2cm, 25cm, 32) |> rest_on(base)
show base + post
```

`spot(base, 0.5, 1, 0.5)` gives the top center of the bounds.
Use `on(base, "up")` for a surface hit. Use `stack(a, b, toward: "up", gap: 2mm)` for clearance.
Explicit axis names like `"+x"` avoid ambiguity between model and camera directions.

## materials

`paint(color, roughness, metal)` sets the base. Use 0 for nonmetal and 1 for bare metal.
Add relief with `grain`. Its length controls the physical size of one tile.

```rz
show box(28cm, 7cm, 14cm) |> bevel(8mm, 4)
  |> paint("#815239", 0.53) |> grain("leather", 20cm)
```

`texture("wood", 60cm)` includes its own color. Try `lacquer("#163b47", 0.25)` for a clear coat.
`wear(0.3)` acts on edges. `dirt(0.2)` fills recesses. Use `res(4096)` last for a high resolution bake.
Inspect a close-up before increasing resolution.

## paint

Give the surface a base look first. In `coat(mask, look)` the mask sets the coverage.

```rz
let band = stripe(12mm, "up", 35mm)
show cylinder(4cm, 8cm, 48) |> lacquer("#3e625f", 0.3)
  |> coat(band, paint("#f1c14a", 0.43)) |> res(512)
```

Use `facing("up", 45deg)` for top faces, `near("edges", 2mm)` along edges and
`noise(8mm, 0.2)` for patches. Add masks to combine them, multiply to intersect.
`reze mask part.rz 'stripe(12mm, "up", 35mm)' --json` measures coverage.

## modifiers

Build one copy near the origin. `ring` repeats around Y with +X pointing outward.
`grid` centers copies in X and Z and stacks them up Y.

```rz
let pin = cylinder(5mm, 12mm, 24) |> bevel(1mm, 2)
show cylinder(52mm, 4mm, 64)
show pin |> ring(8, 40mm) |> move(0m, 4mm, 0m)
```

Try `grid(3, 1, 2, 20mm)` for six pins. `mirror("x")` adds a reflected copy.
Move a piece off the mirror plane first. Apply `rotate_x(90deg)` to turn +Y toward +Z.

## surfaces

Connect flat outlines in order along the body. Keep matching corners in the same order.
Move the sections along Z before joining them with `skin`.

```rz
let a = oval(25mm, 30mm)
let b = oval(17mm, 20mm) |> move(0m, 0m, 90mm)
show skin(6mm, 4mm, a, b) |> lacquer("#2c4963", 0.3)
```

The first two lengths round the ends. Add an intermediate section to smooth a sudden change.
For a hollow end use `"open"` and immediately apply `shell(2mm)` before cutting.

## motion

Draw the closed pose. Put the pivot in `at` and the moving geometry in that same rest pose.
`on body` attaches to the fixed shapes from `show`.

```rz
show cylinder(4cm, 3cm, 32)
let arm = box(14cm, 1cm, 2cm) |> move(6cm, 36mm, 0m)
part lever at (0m, 36mm, 0m) on body hinge y 0deg..90deg = arm
clip turn_arm(1s) { lever 0s: 0deg, 1s: 85deg smooth }
```

Use `slide` with lengths or `spin` for continuous rotation.
Check clearances through the whole clip with `reze check part.rz`.

## organic

`blend` joins curved shapes into one skin. Its first length sets the blend radius.
The second sets the triangle size. Use a size smaller than the thinnest feature.

```rz
show blend(12mm, 4mm) {
  ball(5cm, 4cm, 6cm)
  ball(3cm) |> move(4cm, 2cm, 0m)
}
```

Use `limb` for a tapered curve through points with radii. `press`, `raise` and `pinch`
shape the surface. Inspect the silhouette before adding finer strokes.

## physics

The ground is y = 0. A drop uses a support shape, a duration in seconds and an optional clip name.

```rz
let cube = box(8cm, 8cm, 8cm) |> move(0m, 20cm, 0m)
show cube |> drop(nothing(), 1, "fall")
```

Without a clip name the parts land in place. For a rigged input, use `still()` on a copy before making a new drop clip or draping it.
`cloth` makes a sheet and `drape` settles it over a support.

## creatures

Start with a body facing +Z. Define the joints in the rest pose.
A chain divides its path into the requested number of bones.

```rz
show sphere(6cm, 24) |> move(0m, 6cm, 0m)
skeleton puppet {
  chain spine 2 = [0m, 6cm, -4cm] [0m, 6cm, 4cm]
  detail 32
}
```

A skeleton without an `on` clause binds the shapes from `show`.
Use `bone` for one joint and `both` for paired limbs. Keep a skinned part free of an `at` pivot.
Inspect a bent pose to check its weights.

## looks

Round edges that catch light. Build the seam or fastener at a joint.
Set the scale of surface relief in real units. Add wear where fingers, tools or the ground reach.

```rz
let panel = box(16cm, 3cm, 8cm) |> bevel(3mm, 3)
show panel |> paint("#335260", 0.36)
  |> coat(near("edges", 2mm), wear(0.45)) |> res(512)
```

Check the silhouette from both sides, then inspect the edge at close range in grazing light.
A flat label can use `decal`. For raised lettering use a positive coat depth.
`reze guide quick materials` covers surface relief and gloss.

## words

Start a shape with `box`, `cylinder`, `sphere`, `prism`, `lathe`, `skin` or `tube`.
Use `+` for a group, `fuse` for one solid and `-` to cut.

```rz
let washer = cylinder(16mm, 2mm, 48)
let bore = cylinder(6mm, 4mm, 32) |> move(0m, -1mm, 0m)
show (washer - bore) |> paint("#979da4", 0.34, 1)
```

Move with `move`, `rotate_x`, `scale`, `rest_on`, `align` or `place`.
Repeat with `mirror`, `ring`, `grid` or a `for` loop.
Finish with `bevel`, `paint`, `lacquer`, `grain`, `texture` and `coat(mask, look)`.
Use `part`, `hinge`, `slide` and `clip` for motion.
Try `reze guide 'tube()'` for arguments and `reze guide quick parts` for built-in shapes.
