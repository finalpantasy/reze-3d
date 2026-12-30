# Modifiers and edit tools
All are steps: `shape |> step(...)`. A closed shape stays closed. Each solid in `a + b` is treated on its own.
Ring, grid and copies turn about or are placed from the script origin, so draw the thing to copy at the origin.

## Copies
- `ring(count, radius)` round the y axis; the copy's +x points outward. `show post |> ring(12, 2m)`
- `grid(nx,ny,nz, spacing)` or `grid(nx,ny,nz, sx,sy,sz)`: centred in x and z, stacked up in y. `show crate |> grid(4,2,4, 60cm)`
- `along(count, x,y,z, x,y,z, ...)` or `along(spacing, ...)`: copies on a smooth curve through the points, +z along it, +y up. Plain number = count, length = spacing. End on the first point to close. `show link |> along(8cm, 0m,0m,0m, 0m,0m,1m, 1m,0m,2m)`
- `along(count or spacing, body, points...)` keeps the line and the copies on a body: surfaces.md, section 7.
- On a line that leans, for track, rails, roads and pipes: `let line = route([0m,1m,0m], [0m,4m,20m], [9m,6m,32m, 40deg], ...)`. The fourth value leans to the right going forward, minus to the left. A smooth curve through the points; end on the first point to close it. It may climb straight up and loop: up is carried along.
  - `rail(line, 5cm, x: 50cm, y: 0m)` a round bar, x to the left of travel, y up from the line; `sweep(line, [[-5cm,0cm], [5cm,0cm], [5cm,20cm], [-5cm,20cm]])` any outline. Both take `from:` and `to:`, distances along the line.
  - `tie |> along(1.2m, line)` copies, `from`, `to` last; `beam |> bend_along(line)`; `shape |> ride(line, 12m, 1.4m)` stands one shape at 12 m, level between two axles 1.4 m apart.
  - `point_on(line, 12m, x: 0m, y: -45cm)` the place of a support, for x() y() z(); `length(line)`. A train on it: `ride` in motion.md. Whole example: docs/motion/track.rz
- `scatter(surface, count, seed, smallest, largest, tilt)`: random turn, +y along the surface normal; last four optional. `show rock |> scatter(ground, 200, 3, 0.5, 1.5, 15deg)`

## Deform
- `bend_along(x,y,z, ...)`: the shape's z = 0 goes to the first point, +z runs along the curve. Draw it from z = 0 forward. `show rail |> move(0m,0m,1m) |> bend_along(0m,0m,0m, 0m,0m,1m, 1m,0m,2m)`
- `bend_along(body, points...)` lays the shape on a body, stretched from the first point to the last: surfaces.md, section 7.
- `smooth(strength 0..1, times)` moves points toward their neighbours (shrinks). Needs many triangles: remesh first. `x |> remesh(3cm) |> smooth(0.5, 10)`
- `displace(amount, noise size, seed)` rough surface, up to `amount` along the normal. `sphere(50cm) |> displace(4cm, 15cm, 2)`
- `lattice(nx,ny,nz, i,j,k, dx,dy,dz, ...)`: cage of nx*ny*nz points over the shape's box (2..16 per axis); move point i,j,k (from 0) by dx,dy,dz. Repeat the six values to move more. `box(1m,1m,1m) |> lattice(2,3,2, 1,1,1, 30cm,0m,0m)`
- `shrinkwrap(target, offset)` pulls every point to the nearest point of `target`, then out by `offset`. `patch |> shrinkwrap(body, 5mm)`. Points far off may bunch up: start close.

## Triangles and cuts
- `decimate(x)`: x up to 1 = share to keep, above 1 = triangle count, per solid. `x |> decimate(0.2)` Loose pieces that can't get lighter (bolts, chain links) go smallest first, with a note.
- `remesh(size)` even triangles with edges about `size`; edges sharper than 38 deg stay. `x |> remesh(2cm)`
- `slice("+y", at)` keeps the side toward +y of y = at and caps it ("-y" keeps below; x, z alike). Any plane: `slice(px,py,pz, nx,ny,nz)` keeps the side n points to. `vase |> slice("-y", 40cm)`
- `wireframe(thickness)` turns edges into a closed frame; flat neighbours count as one face. `box(1m,1m,1m) |> wireframe(4cm)` On sliver triangles (after decimate) struts can cross: remesh first.

## Edit faces
The full set of rules and steps is in `edit.md`. All solids of `a + b` are edited as one here.
- `faces("+y")` picks flat faces facing that way (within 30 deg; `faces("+y", 50deg)`), or `faces(x0,y0,z0, x1,y1,z1)` picks those whose middle is in the box.
- Straight after it, any number of: `push(d)` moves the picked faces out (negative: in), `inset(w)` makes a smaller face inside with a ring round it (keeps it picked), `extrude(d)` raises them with side walls (negative: a pocket).
- `box(1m,1m,1m) |> faces("+y") |> inset(10cm) |> extrude(-20cm)`
- A box pick tests the middle of each whole flat face.

## Looks
`remesh`, `wireframe` lay new uv at 1 m: put `texture(...)` after them. `paint` works before or after.

Use `tile_uv(u, v)` to multiply existing UV0 coordinates by positive whole counts.
`tile_uv(6, 1)` repeats a tile six times around a turned shape and once along its
profile. This keeps both edges of a wrapped seam on the same part of a repeating
texture. Apply it after any `texture(...)` projection. A later projection replaces UV0.

`tile_uv(6, 1, 0.37, 0.12)` also shifts the pattern by fractions of a tile. Stagger
these offsets across repeated parts to break up matching scuffs. The material,
UV1 and tangent directions stay the same. A clamped sampler still clamps.

## JSONL
`{"op":"modify","kind":K,"inner":RECIPE, ...}` with K and fields: along(points, count|spacing, on?), bend_along(points, on?), ring(count, radius), grid(count[3], spacing[3]), scatter(on, count, seed, scale[2], tilt), decimate(ratio|triangles), remesh(size), smooth(strength, times), displace(amount, size, seed), lattice(divisions[3], moves[{at,by}], bounds?), shrinkwrap(onto, offset), slice(point, normal), wireframe(thickness), tile_uv(count[2], offset[2]?), faces(select:{direction:{toward,angle}}|{inside:{min,max}}, edits:[{push:d},{inset:w},{extrude:d}]).
