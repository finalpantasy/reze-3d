# Diagnose a missed triangle target

Set `REZE_LOD_TRACE` in the process running `reze ship` to print each primitive's selected stage, requested and actual triangles, sampled gap and limit to stderr.

```powershell
$env:REZE_LOD_TRACE = '1'
try { reze ship truck.rz --for engine-a -o out/truck --kind vehicle }
finally { Remove-Item Env:REZE_LOD_TRACE }
```

Each attempt starts from the source. `Attributes` runs first. From level 2, rigid meshes may try `Prune`, then `Permissive` with UV seams protected. Only rigid primitives without UVs may try `Sloppy`, which can change topology. Skinned meshes and levels 0 and 1 stay on the attribute path.

The first safe hit wins. Otherwise Reze keeps the smallest safe candidate, or `Source` if none improved it. A nonempty primitive keeps at least one triangle. Reze checks the simplifier's error and samples vertices and face centers against the opposite surface in both directions. Sampling can miss small details.

Trace lines describe candidates before outline restoration, retries and level selection. Use the shipping report for delivered counts. Rust callers can read `reze_ship::lod::simplify_measured` for the chosen indices, stage and gap in mesh units.
