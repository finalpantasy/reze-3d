# Straight UVs for bent rails

Give a single tube a baked finish in a .rz file. For example,

```text
let rail = tube(3cm, 30cm, 0m,0m,0m, 0m,80cm,0m, 80cm,80cm,0m)
show rail |> texture("wood", 60cm, "#bf8858", "#6f4421") |> wear(0.1)
```

Run `reze make rail.rz -o rail.glb`. The finish requests `unwrap_uv`.
In the exported UVs, U runs along the rail and V around it. Long rails
can use multiple strips joined at complete rings. Caps get separate islands.
The finish still samples procedural wood in world space. A plain texture
without a finish can keep the original mesh UVs.

The strip path accepts one open or fan-capped sweep with at least three
rings, consistent quad diagonals within each band, and length at least
the mean perimeter. The regular unwrapper handles loops, merged parts,
incomplete walls and any wall whose worst triangle stretches more than
1.5 times as much along one principal direction as the other.

Run `cargo test -p reze-uv --lib strips:: -- --nocapture` to report the
worst stretch ratio and fraction of the sheet covered by the triangles
of a 90-degree rail with and without caps.
