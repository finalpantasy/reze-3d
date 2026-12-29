# Cuts: `a - b`, `common(b)` and the raw `boolean` command
No syntax changed. What you can now rely on:

- **Few triangles.** Flat neighbours are joined again after every cut. A box with a 24-sided hole
  is 112 triangles (was 520), a square frame 32 (was 96). Cuts in a row do not pile up.
- **Shading is kept.** A cut surface keeps its own smooth shading, texture position, vertex colors
  and material slots, right up to the edge of the hole. Only the edge itself is hard. A round
  hole is smooth inside. There is no need for an identity warp after a cut.
- **New walls** take the look of the body they are cut into, with its texture at the same size; on a
  body with several looks, the one they touch most. Named faces (`mark`) of both shapes keep their name.
- **Always closed.** A result can be cut, bevelled or trimmed again, in any order. If a result ever
  came out open, you get an error with the place, not a silently patched mesh.
- **Pieces that vanish.** In `many pieces |> common(area)` or `many pieces - b`, a piece that is taken
  away whole just goes, and a remark says how many went. A shape of which nothing is left is left out
  of the model with a remark; the build goes on.
  Cutting with an empty shape changes nothing.
- **Tiny gaps stay.** Two solids 0.5 micrometre apart at 1 m size keep both faces.

## Bends and bevels before a cut
- A bend (`twist`, `lump`, your own `warp`) splits coarse faces so that they follow it (`bend_split.rs`),
  and finer still when one side of a thin shape would come through the other.
- If a shape must fold through itself, you get a warning with the place; if it would turn inside
  out, an error.
- A bevel too wide for its shape is made narrower; the note gives the asked and the made width.
  Bevels on bevels stay closed. `steps` is a whole number from 1 to 32; anything else is an error.
- `bevel` rounds solids of one look that touch face to face as one, with no groove between them. To keep a
  seam (planks, bricks, panels), bevel each piece before the `+`.
- Flat faces keep their exact normal beside a bevel, however thin the plate; only the strip bends.
- No cut or bevel may make a shape pass through itself more than it did before, also when it was
  folded to begin with: a bevel gets narrower, a cut is refused with the place.
- A `lathe` whose radii are all 0 is an error.
- `opening` on a `shell` goes right through when the wall itself is thinner than the hole, however slanted
  it is seen. An outline that runs into an earlier hole says so, with the overlap in mm.

```
let body = lathe(64, 0m,-3m, 1.1m,-2.4m, 1.6m,0m, 1.1m,2.4m, 0m,3m)
let window = prism(2m, 0m, -22cm,-30cm,10cm, 22cm,-30cm,10cm, 22cm,30cm,10cm, -22cm,30cm,10cm)
show (body - (window |> move(0m, 0.2m, 1.6m))) |> paint("#c8ccd2", 0.05, 1)
```

## Limits
- Both solids must be closed, with every triangle facing out. Otherwise the error names the shape and
  the open edge. A bent or sliced solid counts as closed when its edges are.
- A shape that its cuts take away whole is left out with a remark, with the textures made from it. If
  that leaves nothing at all, it is an error and the old file stays.
- `a + b` only puts shapes side by side. `fuse(a, b)` or `shape |> fuse()` makes the pieces that meet
  one closed solid with nothing left inside; each face keeps its paint. Fuse before `bevel` to round the
  edges where they join. Pieces that do not meet stay apart.
- A solid that already passes through itself stays that way; the step that made it so gives a warning.
- A cut line that runs very close to an existing edge of a curved surface still leaves narrow
  triangles there; they are part of the shape.

## For developers
`crates/reze-geom/src/csg.rs`. The crossing itself is done by the crate `manifold-rust` (Apache-2.0).
Around it: `name_faces` says which triangles are one flat face, `cover` closes off the far part of a
fine mesh so that only the triangles near the cutter are worked on, and `Net` checks that every edge
runs both ways. `fold.rs` compares each result with
its inputs (`worse`). Tests: `cuts.rs`, `folds.rs` and `steps.rs` (random cuts and bevels in mixed order;
`--ignored` runs 20,000 seeds) in `crates/reze-geom/tests`. Two faces lying flat on each other are not found. Speed:
`cargo run --release -p reze-geom --example cutbench -- FILE.jsonl`.
