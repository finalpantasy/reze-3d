# Insertion path

Check rigid translations into an authored GLB seat, in world millimetres.
Use this package directory and an offline Cargo cache. No renderer or Reze installation is required.

```sh
cargo test --locked --offline
cargo run --locked --offline --example pack -- samples
cargo run --locked --offline --example mechanisms -- samples
cargo run --locked --offline -- list samples/catch.glb
cargo run --locked --offline -- check samples/catch.glb lip-review --move a/5/0,a/5/1 --from 0,-40,0
cargo run --locked --offline -- replay lip-review/plan.json replay-review
```

The last two commands should exit 1. Open `lip-review/index.html` locally.
The first stop is 23.25 mm into 40 mm of travel. Change `catch` to `pass` and
use a fresh review directory. The pin and seat are identical and the lip
has moved radially from 4 to 8 mm. Both endpoints fit in both assemblies.

## Author a check

1. Export a static triangle assembly at its intended seat. Use `list` to find
   mesh occurrences. The ID is the chain of node indices from the active
   scene, prefixed with `a`. It survives renaming and shared mesh references.
   Recheck IDs and faces if an exporter renumbers nodes or reorders triangles.
2. Select every occurrence that moves together with `--move`. All others
   remain fixed. Or use `--pin samples/pin.glb` to move the entire second
   file in the same coordinate system. Its IDs start with `p`. Existing
   hardware in the assembly remains an obstacle.
3. Give a start offset from the seat, e.g. `--from 0,-60,0` to advance
   60 mm along +Y. Straight checks compare the opposite offset, too.
   These are distinct finite starts. Check that they are far enough away
   for the real operation. Add `--clearance 0.2` for strictly more than
   0.2 mm separation. Touching the threshold counts as blocked.
4. To turn a corner, set one intermediate offset. Both segments include
   the corner. For example the slide key clears the bridge with

```sh
cargo run --locked --offline -- check samples/carriage.glb around --move a/4/0 --from 20,-40,0 --via 0,-40,0
```

Omit `--via` to see the direct approach hit the bridge. Use a new output
directory for each check. Exit codes refer to the requested path only.
0 means clear, 1 blocked, 2 unresolved or invalid input. A blocked path
does not rule out another approach. An unreadable or unsupported file can
stop the command before a review exists.

## Allow a seat contact

Use `faces assembly.glb a/5/0` to print zero-based triangle IDs, world
vertices and winding normals as JSON lines. For a separate part substitute
its filename and use the corresponding `p/...` ID. Supply a JSON array via
`--contact` or edit `contact` in a saved plan and replay it. Example syntax

```json
[{"moving":"a/5/1","fixed":"a/5/2","moving_faces":[3,4],"fixed_faces":[6,7]}]
```

Every triangle combination that touches must be listed, including edge and
corner neighbours. Only zero required clearance is supported for a contact.
A separating plane normal to the final travel must prove that these
triangles cannot touch before the seat. Sliding contact and earlier legs
remain checked. A permitted touch can give a zero minimum gap on a clear route.

## Read the evidence

The HTML contains all triangle data and no network dependencies. The slider
moves the component in a longitudinal section. The marker projects the
witness onto the section. Off-plane features can disappear from a slice.
Use the second view and the exact world points in the disclosure.
The dashed outline is the seat. Coordinates use GLB metres converted to mm.

`plan.json` is editable and references the original inputs relative to its
directory where possible. Keep them unchanged. `result.json` lists requested
then opposite routes. Ranking prefers proven clearance, then unresolved,
then a known block. Ties prefer larger lower clearance or later impact.
`first_block_mm` bounds travel to first violation, measured along both legs
when applicable. `release_mm` brackets the end of the first
connected obstruction. It uses reverse sweeps and separate unions
of witnessed and possible intervals. The tool checks containment
in a boundary-free gap before declaring release. Read `release_status`
when the bracket is null. A part can remain blocked at the seat. Release
can be indeterminate for initial containment, an ambiguous gap, a bracket
wider than the requested tolerance or over 250,000 hit pairs.
`blocker` is the first witness and `closest` the minimum
surface gap witness anywhere. Gaps are unsigned, including for a component
starting inside a solid. A containment finding can have no boundary witness.

For inconclusive separation, inspect `unresolved_pair`. The CLI and section
focus on its occurrence and triangle IDs, even if another pair has a
permitted zero gap. Its lower and upper bounds refer to the indicated pair.
The overall `closest` field and minimum gap stay independent. A declared
face pair can be uncertain when there is no proof of endpoint contact.
Other causes such as open meshes or exhausted budgets can have no pair.

An optional external fixture test uses `PANEL_FIT` pointing to a directory
with seat-160, seat-192 and off-axis-192 replay plans. Run
`cargo test --locked --offline --test panel -- --ignored`.

## Scope and algorithm

* One active scene (default or first), one embedded binary buffer, ordinary
  matrix or TRS nodes, linked meshes, static triangles. Bake skin, animation,
  morphs, GPU instances and compressed geometry first. Use finite world
  coordinates within ±1 km. The model must consist of valid, consistently
  oriented closed solids. Exact-position welding checks edges. It does
  not validate arbitrary self-intersections or repair cracks.
* A connected shell seed and oriented solid angle check starting containment
  in both directions. A swept axis-aligned box gap only prunes pairs whose
  lower bound cannot affect the outcome or closest pair.
* For each remaining triangle pair, relative translation is a line against
  the convex triangle difference. Project onto vertex, edge and face
  features, clip affine feature coordinates, and minimize squared distance
  over the resulting time spans. Edge piercing handles initial intersections.
  A support projection of the entire sweep independently certifies separation.
  An inconclusive bound never proves clear.
* Bisect clear prefixes against witnessed hits to `--tolerance 0.001` mm
  by default. Computations use f64 with a 1e-8 mm numerical contact band.
  This measures the decoded polygons, including tessellation error.
  It is not a manufacturing tolerance guarantee. Open meshes, ambiguous
  bounds and exhausted `--budget` (default 20 million triangle pairs per
  route, counting both legs) can yield unresolved. Inspect coverage before
  increasing the budget. No rotation, deformable motion, route search or
  checks inside an already rigid moving group.
* The workspace axial check samples static planes. Its continuous motion
  QA requires convex named meshes and an animation. Here the plan supplies
  translation directly and a concave sleeve retains its actual bore.

For the optional external regression, set `SLEEVE_CHECKS` to the absolute
parent of `through/prop.glb` and `capped/prop.glb`, and `INSERTION_PIN` to the
absolute sample pin path. Run
`cargo test --locked --offline --test workflow supplied_sleeves -- --ignored`.
The 44 mm tip starts at -16 mm and meets the 39 mm roof after 55 mm.
