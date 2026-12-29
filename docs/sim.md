# Physics in .rz (crate reze-sim)
Baked at `reze make` time: same result every run. Ground is y = 0. Seconds and wind are plain numbers.

## Imported motion
For a rigged or animated GLB, use a static copy as the sheet in `drape` or as the falling parts in `drop` with a new clip. Use `still()` on the copy to keep the original available, or skip loading motion with `import("crate.glb", rig: false)`.

    let crate = import("crate.glb")
    show crate |> still() |> drop(nothing(), 1, "fall")

Without a clip name, `drop` moves the original parts to their landing positions and keeps their clips. An animated model can also act as a collision surface. For example, place a 1.8 m tall character under a sheet.

    let hero = import("hero.glb")
    show hero + (cloth(1m,1m) |> move(0,2m,0) |> drape(hero, 1))

The sheet settles against the character’s rest pose. The character keeps its animation. The sheet stays in place during playback.

## Cloth
`cloth(width, depth, spacing)` flat sheet around the origin (move it above the target; spacing 3-5 cm sets the fold grid, the saved surface is about three times finer).
`drape(sheet, over, seconds, "fabric", thickness, x,y,z, ...)` drops it onto `over` (or `nothing()`). Each x,y,z is a tie: the nearest point of the sheet is pulled there and held (tension lines). Paint after. Edges get a 18 mm hem at double thickness.
Fabrics: canvas (default for drape), silk (default for flags), wool, leather, rubber ("rubber sheet"). They differ in weight of fold, thickness, grip and give.
    show table + (cloth(1.4m, 1.4m, 4cm) |> move(0m, 1m, 0m) |> drape(table, 3) |> paint("#aa3333", 0.8))
`flag(width, height, seconds, wind, "fabric", "clip")` hoist on the y axis from 0 to height, flies to +x. With a clip name: exact loop of `seconds`, on bones. Without: one still pose.
    show flag(1.4m, 0.9m, 3, 7, "wave") |> move(3cm, 1.6m, 0m) |> paint("#c23b2e", 0.75)

## Ropes and chains
`rope(radius, length, over, x,y,z, x,y,z, ...)` fixed at each point, real length (must be at least the distance). One point = hangs free. Fishing line: radius under 1mm.
`cable(...)` same, stiffer. `chain(wire_diameter, length, over, points...)` separate closed links.
    show chain(9mm, 2.3m, block, -0.8m,1.2m,0m, 0.8m,1.2m,0m) |> paint("#999999", 0.3, 1)
`swing(radius, length, seconds, wind_push, "clip", x,y,z, x,y,z)` looping swing on bones; wind_push is m/s2 sideways.
    show swing(1cm, 2.4m, 3, 2, "sway", -1m,2m,0m, 1m,2m,0m)

## Falling parts
`drop(parts, onto, seconds, "clip")` rigid parts settle on the ground and `onto` (container or `nothing()`). Parts whose shells touch at the start fall as one. Each falls as its convex shell. With a clip name the model starts in the air and each body is an animated node; without it the parts are saved where they landed. seconds defaults to 6.
    show tray + drop(for i in 0..6: box(20cm,20cm,20cm) |> move(0m, 0.3m + i*0.3m, 0m), tray, 5)

## Follow-through
After the line that creates a clip:
    part antenna at (0m, 1m, 0m) on car = cylinder(5mm, 0.6m, 8) |> move(0m, 1m, 0m)
    @ {"op":"create_clip","id":"drive","duration_s":2,"tracks":[{"node_id":"car","path":"translation","keyframes":[{"time_s":0,"value":[0,0,0]},{"time_s":1,"value":[0.3,0,0]},{"time_s":2,"value":[0,0,0]}]}]}
    @ {"op":"spring","clip":"drive","node":"antenna","length":0.6,"rate":2.5,"damping":0.12,"up":[0,1,0]}
`rate` = wobbles per second. Adds a turn track to `node`; loops stay loops.

## Limits
Cloth folds can cross themselves on very large overhangs: run `reze check`, then change spacing or size.
