# cable-router

Author rigid harnesses against a static assembly. Use millimetres, Y up and +Z forward. Each route is a named, painted Reze `tube` with editable control points. The input GLB remains untouched.

## First run

From the repository root, set an absolute `REZE_EXE` and a private `CARGO_TARGET_DIR`. Use a matching Reze checkout. The release build uses the same commands with `--release` and `release` in place of `debug`. These PowerShell commands use cached dependencies only.

```powershell
cargo build --locked --offline --manifest-path tools/cable-router/Cargo.toml
$router = Join-Path $env:CARGO_TARGET_DIR debug/cable-router.exe
$examples = Resolve-Path tools/cable-router/examples
New-Item -ItemType Directory demo
& $env:REZE_EXE make "$examples/cabinet.rz" -o demo/cabinet.glb
& $router demo/cabinet.glb "$examples/cabinet.json" demo/before
& $env:REZE_EXE make "$examples/edited.rz" -o demo/edited.glb
& $router demo/edited.glb "$examples/edited.json" demo/after demo/before/report.json
```

Use a **new output directory** on each invocation. Exit zero means the router rebuilt and measured the result. Read `report.json` before using it. A rejection leaves no harness GLB. Bad command lines or I/O failures may return before writing a report. A rejected search does not prove that every possible path is impossible.

The result keeps the input snapshot `assembly.glb`, source `harness.rz`, verified `harness.glb`, Reze build information and report together. Reze flattens imported nodes by material. Author poses in the original assembly frame. Change the original GLB or JSON and regenerate. A manual change in the generated source invalidates the old report. Do not use an earlier harness as the next obstacle assembly.

## Input

Use a JSON array. Each cable needs a distinct alphanumeric or underscore name, #rrggbb color, radius, bend radius larger than the cable radius, clearance, and two ports. Both port vectors point **out of the connector**, including at the destination. Lead is the minimum tangent length before the first bend.

```json
[{
  "name":"signal", "color":"#23c8b8", "radius":2, "bend":10, "clearance":1,
  "start":{"at":[-90,0,0],"out":[1,0,0],"lead":8},
  "end":{"at":[90,0,0],"out":[-1,0,0],"lead":8}
}]
```

* A port may specify `"seat":"plug_paint"`. Use the unique mesh node printed by `reze info`, including its suffix. The seat must meet the port center and lie behind the mating plane. Only the cap and adjoining straight strip can contact it. No exemption for other parts. Recessed or angled penetrations need a new face pose.
* Ordered `guides` are directed pass-through waypoints. Supply `at`, a travel `tangent`, and a positive `half` for the straight length required **on each side**. An optional `clip` references a unique existing mesh node. The guide specifies the throat position and axis. Clip geometry stays solid. See cabinet.json for two shared clamps.
* To try another path, use `limits` as [minimum, maximum] XYZ corners enclosing the jacket, `max_bends`, `max_length`, or a guide on the desired side. Try a roomier box if constrained search fails. The solver scores length plus one bend radius per corner. It routes sequentially, so place critical cables first. Supply an old report as argument four to reserve unchanged, still valid routes before the moved connection. Revalidation includes all current obstacles and the larger of the two cables' required clearances.
* `length` is ideal line-plus-arc length. `min_radius` is the centerline bend radius or null on a straight. `min_clearance` is the smallest measured non-exempt exported triangle distance or null if no pair applies. `stability_mm` is the symmetric maximum sampled centerline displacement to the previous polyline, null without a prior route. `retained` means the prior controls were reused.

## Limits and diagnostics

One embedded static triangle scene, world positions within 1 km. Use consistently wound watertight solids. No skins, animation, morphs, geometric extensions or external buffers. The reader checks the input and the rebuilt assembly triangle inventory. Reze output precision can reject meshes on large coordinates or near tolerance boundaries. There is a 0.001 mm numerical guard in capsule screening. A zero-clearance request still forbids touching except at designated seats.

Search enumerates directed bridges, axis permutations and doglegs around inflated part bounds, including a staggered change of lane. Additional bridges handle oblique ports. A relief loop can carry the cable around an obstructed fillet when both leads must stay straight. It is bounded, deterministic and incomplete. Use extra guides for longer mazes. The best tested margin in a failure is the smallest centerline capsule gap minus clearance, maximized over tested candidates. A negative number is the shortfall for that envelope. The witness names the obstacle and segment. A missing geometric candidate means the bends, leads or bounds could not be met before collision testing.

The optional report field `changes` gives current minus previous values by name. A null delta means one or both values were undefined. The router reports wall time through validation in `elapsed_ms` and its own peak resident memory in `peak_kib` where available. The external Reze process is excluded from memory. For a diagnostic comparison set `CABLE_ROUTER_LINEAR=1` for just one invocation, then unset it. This visits the same triangles in one unsplit leaf per object. Compare the controls, measured distances and GLB binary geometry, since Reze material names can include a directory hash.

The tool models rigid routing at rest. It does not model tension, moving clips, electrical safety or installation sequence.

## Reproduce checks

Run `pwsh -File tools/cable-router/checks.ps1 package` from the root with the environment above. The integration tests need REZE_EXE and the repository's pipe manifold example. Use the `release` scope to exercise an optimized package. The all scope adds reze-script, reze-daemon and reze-geom. For the example suite, build the five assembly scripts beside copies of the JSON inputs in a private folder. Also build the repository's `crates/reze-script/examples/pipe_manifold.rz` as `held.glb`. From that folder run `& "$examples/run.ps1" -Router $router -Destination results`. The blocked case must return failure and the cabinet edit must retain two routes.
