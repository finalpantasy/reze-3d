# Move a rear axle and both splash guards

Run these commands from the repository root. The test rig uses meters, Y up and a nose pointing along +Z. It needs no external assets.

```sh
reze make docs/assemblies/wheelbase.rz -o base.glb
reze make docs/assemblies/wheelbase.rz --set wheelbase=2.80m -o long.glb
reze check long.glb --json
reze check docs/assemblies/wheelbase.rz --set wheelbase=2.80m --set guard_gap=1mm --json
reze check docs/assemblies/wheelbase.rz --set wheelbase=2.80m --set guard_gap=-5mm --json
```

The first build uses a 2.60 m wheelbase. The second moves the rear axle, both wheel pivots and the guard 200 mm toward −Z. The front pivots stay at Z = 1.30 m. The rear pivots move from −1.30 m to −1.50 m. Both pairs have centers at X = ±0.84 m and Y = 0.32 m.

The exported variant and 1 mm gap should pass with four moving parts and one drive clip. The last command should exit 1 with two 5 mm crossings between `rear_guard` and the rear tires. Restore `guard_gap=40mm` to repair both sides. Keep the guard relative to `rear_z` when changing the wheelbase.

The wheel-to-axle interfaces have explicit 90 mm contact allowances. A clean crossing report alone cannot verify alignment, the size of a positive gap or continuous clearance throughout a rotation. This is a small mechanical regression fixture.
