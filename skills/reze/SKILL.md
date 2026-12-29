---
name: reze
description: Build, revise and check a 3D model with the Reze CLI. Use for Reze prop briefs, editable .rz scripts and their exported .glb files.
---

# Reze

Keep `prop.rz`, references and exports separate. Set size, support, outline and moving axes from the brief. Disclose assumed scale. Reuse dimensions with `let`.

Y up, +Z front. Use units even at zero (`0mm`, `90deg`). For y=a..b use height b-a. Center `box(w,h,d)` at (a+b)/2. Start `cylinder(radius,h,sides)` at a. Rotate before moving. From +Y use `rotate_x(90deg)` for +Z or `rotate_z(-90deg)` for +X.

```text
let h = 8mm
part foot = box(60mm, h, 36mm) |> bevel(2mm, 3) |> move(0mm, h/2, 0mm) |> paint("#294453", 0.45)
part stem = cylinder(9mm, 22mm, 48) |> move(0mm, h, 0mm) |> paint("#aa8152", 0.32, 1)
```

`paint` takes color, roughness, then optional metal fraction. For a supplied GLB beside the script use `part scan = import("file.glb")` without repainting. `|>` binds last. Apply `bevel(width, steps)` before cuts. Extend cutters through every layer. For bores, repeats, hardware or troubleshooting see [examples](references/examples.md). Look up a signature with `reze --json guide WORD`. Drop `--json` for full detail.

1. `reze --json make prop.rz -o prop.glb`. Check exit and dimensions. A failed build can leave a file.
2. `reze check prop.glb --json`. Inspect warnings and unchecked items. Exit 1 means errors, 2 means the check failed to run.
3. `reze measure prop.rz --gap foot stem` with your names. Positive gaps are meters. Verify flat bearing area and face positions even at zero. Parts can cross.
4. `reze shot prop.glb -o views.png --views 35:20,215:20 --sheet`. Open it. Check outline, holes, contacts and each finish by location. Inspect hidden sides separately.
5. Repeat after edits. Confirm `reze --json info prop.glb`. Return source, GLB, views, dimensions, findings and anything unverified.
