# Bench guide and cable controls

Two small assemblies exercise changes that a bounding box can miss. Use a
working copy of this folder so the exports stay together. The examples use
millimetres, +Y up and +Z toward the front. A GLB stores distances in metres.

## One assembly, four edits

```sh
reze make guide.rz -o guide.glb
reze make guide.rz -o moved.glb --set stop_x=40mm
reze make guide.rz -o strip.glb --set 'stripe="#b1e7ef"'
reze make guide.rz -o cap.glb --set cut_top=39mm
reze make guide.rz -o wider.glb --set pitch=106mm
```

The guide stands on Y=0 and measures 140 × 42 × 66.3 mm in all five files.
Look for these changes relative to `guide.glb`.

- In `moved.glb`, the stop and its pad move 2 mm to the right. Their centres
  go from X=38 to X=40 mm. Neither part changes size or finish.
- In `strip.glb`, only the 0.3 mm front marking on the foot changes from amber
  to light blue. The foot retains its dark teal finish.
- In `cap.glb`, the bronze sleeve gains a 3 mm roof. The bore stays open through
  the foot and shoulder. Reordering the triangles in those two parts
  leaves their surfaces unchanged.
- In `wider.glb`, the mounting holes, washers and bolts shift 2 mm
  outward on each side. The sleeve and both stop pieces stay put.

Nine named parts use eight distinct meshes at ten placements. The foot
uses two finishes. Both stacks reuse the same washer and bolt designs.
Both left centres lie at X=−51 mm. The right pair has a +102 mm placement,
so its centres lie at X=+51 mm. For a parts list, expect two washers and
two bolts. Try changing the 102 mm pitch to 106 mm in a recovered source file
and comparing its output with `wider.glb`.

The orange stop uses an identity warp to split the normals along the
edges between its six flat sides. This relies on the current normal
calculation. A later exporter may handle sharp edges differently.

## Change the storage and keep the design

```sh
reze make guide.rz -o unique.glb --share off
```

The separate meshes in `unique.glb` still describe the same nine parts
as `guide.glb`. Both exports contain 5,852 placed triangles. Compare
the world positions after applying the node transforms, allowing for
float rounding. A model comparison should show no geometry change.
A parts list should count the same two washers and two bolts.

## A path through the guide

```sh
reze make slug.rz -o slug.glb
reze make slug.rz -o turned.glb --set twist=3.75deg
reze make slug.rz -o seated.glb --set lift=58mm
reze make slug.rz -o seated-turned.glb --set lift=58mm --set twist=3.75deg
```

Translate the slug 58 mm along +Y. Its Y range starts at −11 to −5 mm
and ends at 47 to 53 mm. For a tool that expects the final pose, use
`seated.glb` or `seated-turned.glb` with a start offset of (0, −58, 0) mm.
Both endpoints are clear with either guide. In the capped guide, the roof
spans Y=39 to 42 mm.
First contact is at 44 mm of travel and last contact is at 53 mm.
A 0.2 mm clearance requirement expands that interval to 43.8–53.2 mm.

Use the open guide for a closer fit test. Its bore and the slug are regular
48-sided sections with circumradii of 9 and 8 mm. With faces aligned, the
minimum gap is `(9 − 8) cos(π/48)`, about 0.99786 mm. Turning the slug
half a facet gives `9 cos(π/48) − 8`, about 0.98073 mm. With 0.99 mm
required, the aligned slug clears and the turned one falls short.
Allow for rounding when comparing exported coordinates.

## A bend between two plates

```sh
reze make corner.rz -o fillet-free.glb --set peg_x=54mm
reze make corner.rz -o fillet-block.glb
```

Start at (0, 0, 0) pointing along +X and finish at (100, 100, 0) with
the end port pointing along −Y. Give a 4 mm radius cable 70 mm of straight
lead at each end, a minimum bend radius of 20 mm and 2 mm of clearance.
The plate faces at Z=±6.1 mm leave 2.1 mm nominal clearance.

The sharp path through (100, 0, 0) misses either peg. A 20 mm fillet about
(80, 20, 0) passes through (94.142, 5.858, 0) at its midpoint. That point
is only 2.32 mm from the nearest corner of the 1 mm square peg centred at
(92, 8, 0). The cable surface cuts into the peg. Inspect edges and faces,
since no cable vertex needs to fall inside the peg.

The plates have open sides. The following 21 mm radius detour fits if
the route may leave their footprint. It has two 74 mm straight leads.
The points are bend corners, before rounding.

```text
(0,0,0) → (95,0,0) → (95,−45,0) → (145,−45,0)
        → (145,5,0) → (100,5,0) → (100,100,0)
```

A route confined to the footprint has a different search space. Always
record the limits when comparing two solutions.
