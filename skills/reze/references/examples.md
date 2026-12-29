# Building and checking a joint

## A flanged sleeve

Save this as `prop.rz` in its own folder. The 6 mm flange supports a 24 mm
neck. The finished part is 60 × 30 × 60 mm with an 18 mm through bore.

```text
let t = 6mm
let bore = cylinder(9mm, 40mm, 48) |> move(0mm, -1mm, 0mm)
let flange = (cylinder(30mm, t, 64) |> bevel(1mm, 2)) - bore
let neck = (cylinder(15mm, 24mm, 48) |> bevel(1mm, 2) |> move(0mm, t, 0mm)) - bore
part foot = flange |> paint("#294453", 0.45)
part stem = neck |> paint("#aa8152", 0.32, 1)
```

Run the checks in [the main guide](../SKILL.md). Look through the bore from
both ends. The cutter starts below the flange and ends above the neck.
Subtract it from every layer, including any added later. A bolt head needs
a flat seat wider than its hole after beveling. Read the applied width if
a bevel is clamped and inspect the edge highlight.

## Placement and repetition

- Use `part` to name a piece or `show` for one body. `a + b` groups shapes
  and keeps both surfaces. Trim each piece where it meets its neighbor.
  Parenthesize individual transforms before joining or subtracting.
- For a box of height `h` on a base, use `max_y(base) + h/2` for its center.
  For a cylinder use `max_y(base)`. Compare both mating faces. “Touch or
  cross” can also mean tangency or overlap. Check the underside.
- To rotate about Y use `|> rotate_y(30deg)`. Apply one rotation per axis.
  Use `for` inside a shape expression to repeat a feature. For example,
  this separate script puts four markers on one rail.

```text
let rail = box(80mm, 4mm, 20mm) |> move(0mm, 2mm, 0mm)
let marks = for i in 0..4: cylinder(4mm, 2mm, 24) |> move(i*20mm - 30mm, 4mm, 0mm)
part foot = rail
part stem = marks
```

## Diagnose a failed or uncertain result

- Start with the first failing line. Check units, argument order and
  grouping. Keep the original source for revisions. Rebuild from the edited
  script and inspect the saved GLB, including triangle count and bytes.
- Run `reze make prop.rz -o prop.glb` for the full span, draws and build
  details. Use `reze info prop.glb` for the part list. Escalate from
  the compact output when it omits a detail you need.
- Check seats in a side view and holes along their axis. For a view from
  below, try `reze shot prop.glb -o below.png --views 35:-45`.
  If a preview fails, report what you could not inspect.
- For a supplied file, resolve the import relative to the script. Leave
  imported materials intact unless replacement is requested. Check color,
  maps and scale in the export. Keep exports clear of all input paths.

## More examples by task

- Check placement and contact with `reze guide placing`.
- Find hardware in `reze guide parts`. After `use "parts" as hw`, use
  `hw_bolt(8mm, 20mm)` for a library bolt.
- See `reze examples gear` for profiles, cutouts and repetition.
- Shape curved skins with `reze guide surfaces`.
- Choose finishes and wear with `reze guide materials`. Inspect at the intended distance.
- Read `reze guide motion` for joints and clips. Place the pivot in its rest pose
  and check both limits and the travel between them.
- Check size and memory with `reze guide export`. Measure bytes and detail after packing.
