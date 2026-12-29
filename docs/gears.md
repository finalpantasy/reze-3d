# Gears: `use "gears"`
Axis y, lying on y = 0, 20 degree teeth. Gears that mesh take the same `module` (tooth size; pitch diameter = module x teeth). `spur_gear` and `gear_rack` are in `"machine"`.

- `helical_gear(module, teeth, wide, bore, helix:, herringbone:)`: partners take opposite helix signs; `herringbone: 1` gives the V teeth.
- `ring_gear(module, teeth, wide, rim, helix:)`: teeth inward. A planet of z teeth sits `module*(teeth - z)/2` from the axis.
- `bevel_gear(module, teeth, mate, wide, bore, mesh:)`: square shafts; the big face on y = 0.
- `worm(module, d, long, starts, bore)` with a wheel `helical_gear(module, z, helix: worm_lead_angle(module, d, starts))`, axes square, `(d + module*z)/2` apart.

```
use "gears"
show ring_gear(3mm, 48, 20mm, 8mm)
show spur_gear(3mm, 18, 20mm, 10mm) |> move(45mm, 0mm, 0mm)
show bevel_gear(3mm, 24, 16, 14mm, 10mm) |> move(0.2m, 0mm, 0mm)
show bevel_gear(3mm, 16, 24, 14mm, 8mm, mesh: 1) |> rotate_z(90deg) |> move(0.2m + 36mm, 24mm, 0mm)
```

The tooth phase of a turning pair is set for the drawn pose of bevel and spur pairs; check helical and worm pairs with a picture.
