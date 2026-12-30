# Local editing in .rz scripts
Choose faces, edges or points by rule, then change only those: `box(1m,1m,1m) |> faces("+y") |> inset(10cm) |> extrude(5cm)`.
The choice stays active for the next step. `inset`, `extrude` and `stamp` leave the inner/end face chosen; `bevel_edges`, `bridge` and `fill` leave the new faces chosen; `knife`, `loop_cut` and `delete` leave the new or open edges chosen.
Several shapes joined with `+` are edited as one, so `highest()` means the highest of all. Steps without `_sel`, `faces`... in this page (move, rotate, bevel, paint, `-`) still work on the whole shape, and afterwards you choose again.
A face is a whole flat face, never a triangle. Curved sides are made of narrow faces.

## Choose: `faces(rule)`, `edges(rule)`, `points(rule)`
A direction in quotes alone means `facing`: `faces("+y")`. `faces(x0,y0,z0, x1,y1,z1)` means `in_box`. Join rules with `and`, `or`, `not`, and brackets.
- `facing("+y", 30deg)`, `facing(x,y,z, 30deg)`: looks that way, within the angle (30deg if left out).
- `in_box(x0,y0,z0, x1,y1,z1)`, `in_ball(x,y,z, r)`, `within(shape)`: the middle of the face or edge, or the point, lies inside.
- `sharp(30deg, 180deg)` edges that bend this much; `ridge()` bends outward, `groove()` inward; `open()` edges of a hole; `longer(l)`, `shorter(l)` edges; `bigger(20cm*20cm)` faces.
- `highest(rule)`, `lowest(rule)`, `most("+x", rule)`: furthest that way among the rule (all if left out). `largest(rule, n)`: the n largest flat areas; equal sizes tie.
- `flat(rule, 15deg)`: spreads over neighbors that bend less than the angle, for example a whole round side. `connected(rule)`: the whole body. `grow(rule, n)`, `shrink(rule, n)`.
- `border(rule)`: edges around faces. `between("+y", "+z")`: edges where the two meet. `loop(rule)`: an edge continued all the way along.
- `painted("#ff0000")`, `painted("brick")` by look; `marked("lid")` by a name given with `|> mark("lid")` (10 names per script).
- `picked()`: what is chosen now. `made()`: faces the last step made, for example the walls of an extrude.
- `every(rule, n)`: one in n along a row or closed ring, a checkerboard on a grid. `some_of(rule, 0.3, seed)`: a random share. `sided(4)`: faces with 4 sides.
- `edge_ring(rule)`: the edges crossed when stepping over four-sided faces. `edge_path(rule, rule)`: the shortest way over the surface between two choices.
A rule used on another kind means "touches": `edges("+y")` are the edges of upward faces. No match is an error that says what was closest. A point such as `center(shape)` can stand for x,y,z; `facing(point)` with a point is the question from `scene.md`, not a rule.
Marks and face looks survive move, mirror, cut and bevel. Lines made by `knife` in a flat face last only until a whole-shape step; mark one side to keep them.

## Change faces
- `inset(w)`, `inset_each(w)`: smaller copy inside, for the group or each face. `push(d)`: move out without new walls.
- `extrude(d)` out, or in if negative; `extrude(d, 0.5)` end half as large; `extrude(d, 5deg)` walls lean in. `extrude_each(d)`. `extrude_to(x,y,z)` in a direction.
- `stamp_rect(x,y,z, w,h, corner)`, `stamp_circle(x,y,z, r, sides)`, `stamp_grid(columns,rows, x,y,z, w,h, step across, step up, corner)`, `stamp(x,y,z, x,y,z, ...)`: draw an outline on the chosen faces without removing anything. x,y,z is the middle; it is projected straight onto the faces, so its depth does not matter.
- `divide(size)`: cut each connected patch into an even grid, cells no larger than size. `dissolve()`: join flat neighbors into one face. `delete()`, then `fill()`. `bridge()`: exactly two faces (or open borders) become a tunnel or a joining bar.
- `paint_sel`, `lacquer_sel`, `glow_sel`, `glass_sel`, `texture_sel`: same values as paint, lacquer, glow, glass, texture.
- `unseen()`: the maker knows these faces are never seen (`faces("-z") |> unseen()`), so baked looks give them half the texels and the rest more.
- `only()` keeps just the chosen faces, `only(5mm)` as a closed plate that thick. For a part of its own: `part lid = body |> faces("+y") |> only(5mm)` and `show body |> faces("+y") |> delete()`.

## Change edges
- `bevel_edges(width, steps)`: rounds only these, 1 step is a flat chamfer. The width is exact; too wide is an error with the limit.
- `loop_cut(3)` three even cuts around the ring of four-sided faces crossing the edge; `loop_cut(0.25)` a share, `loop_cut(2cm)` a distance, from the lower (then left, back) end.
- `dissolve()`: remove the edge if both faces are flat to each other. `knife("+y", 1m)`, `knife(px,py,pz, nx,ny,nz)`: cut chosen faces, or everything if nothing is chosen, without removing. Knives in a row each cut everything; after choosing edges, or after a knife on chosen faces, choose faces again first. After `bevel_edges` only the new strips are chosen, so write `faces(all()) |> knife(...)` to cut all the way round.

## Move anything chosen
`move_sel(x,y,z, soft)`, `scale_sel(s, soft)`, `scale_sel(x,y,z, soft)`, `turn_sel("y", angle, soft)` about the middle of the choice; `flatten()`, `flatten("+y")`, `flatten("+y", height)`. `soft` is a length: points within it follow, less the further away. It needs points to bend, so `divide` first.

## Smooth bodies, symmetry, bent parts
- `subdivide(times)`: rounds the whole shape (Catmull-Clark), 4 times the faces each time, 2 or 3 is enough. Before it, `edges(rule) |> crease_edges(s)` keeps edges: 1 stays sharp, 0.3 to 0.6 is a tight round, 0 undoes it. Crease last: an extrude or bevel after it makes new, soft edges. Shapes shrink inward as they round.
- `symmetrize("+x", middle)`: keeps the +x side and puts its mirror image on the other, joined without a seam. The middle is 0 if left out.
- `spin_sel(x,y,z, "z", angle, steps, rise)`: carries the chosen faces round an axis through x,y,z: elbows, hooks; with a rise more than one turn: springs. The axis lies outside the faces or on their edge.
- `extrude_along(x,y,z, ..., end size)`: from the middle of the chosen faces along a smooth curve through the points: handles, branches, spouts. The last plain number is optional.
- `round_sel(radius)`: the border of each chosen patch becomes a true circle (mean radius if left out); `divide` first so that it has points.
- `poke(height)`: each face gets a point over its middle. `collapse()`: every connected group of chosen faces, edges or points becomes one point. `smooth_sel(strength, times)`: evens out the chosen points.
- `knife_path(x,y,z, x,y,z, ...)`: cuts chosen faces along a drawn line that starts and ends on a side, or on its own first point.

## Repair (whole shape, chooses nothing)
`weld(0.1mm)`, `close_holes()` or `close_holes(longest way around)`, `remove_inner()` (faces inside solid matter, walls between touching boxes), `fix_facing()`, `drop_slivers()`; `repair()` does all.

## Examples
Only the top edges round: `show box(40cm,10cm,20cm) |> edges(border("+y")) |> bevel_edges(1cm, 4)`
A tunnel: `show box(1m,1m,1m) |> faces("+z" or "-z") |> inset(20cm) |> bridge()`
Windows in a wall: `show box(6m,4m,30cm) |> faces("+z") |> stamp_grid(3,1, 0m,0m,0m, 1m,1.4m, 1.8m,2m) |> extrude(-12cm) |> glass_sel("#223040", 1, 0.05)`
A dent: `show box(1m,10cm,1m) |> faces("+y") |> divide(4cm) |> points(highest() and in_ball(0m,5cm,0m, 3cm)) |> move_sel(0m,-3cm,0m, 25cm)`
A soft body: `show box(1m,60cm,2m) |> edges(border("-y")) |> crease_edges(0.6) |> subdivide(3)`
Gear teeth: `show cylinder(10cm,3cm,48) |> faces(every(sided(4), 2)) |> extrude_each(1cm, 0.6)`
A spout: `show cylinder(20cm,40cm,24) |> faces("+y") |> inset(14cm) |> extrude_along(0m,50cm,0m, 30cm,70cm,0m, 0.5)`
Limits: walls pushed outward may run into other parts unnoticed; stamped outlines must not cross each other; 63 looks per script on edited shapes.
