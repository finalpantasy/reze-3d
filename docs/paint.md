# Paint in words
Say where with a mask, lay any look there with `coat`. Nothing depends on the texture layout: no seams, no stretching, edges as sharp as the texture.
```
show body |> lacquer("#d8d2c0", 0.2)
  |> coat(stripe(12cm, "up", 1.1m), paint("#b3121a", 0.3))
  |> coat(facing("up", 50deg) + facing("+x", 40deg), paint("#e6e0cb", 0.8))
  |> coat(streaks(bolts, 40cm), paint("#17120d", 0.25))
  |> res(4096)
```
`coat(mask, look, ...)`: paint, lacquer, texture or scan covers what is there; `wear`, `worn`, `dirt`, `grime`, `rust`, `dust`, `wet`, `shade` work on it in place: `coat(low, rust(0.6))`. `depth: 0.2mm` lets the coat stand proud, `depth: 0m-0.5mm` cuts it in. Later coats lie on earlier ones.

## Masks (give them names: `let roof = ...`)
- `ramp("up", 1m, 1.4m)`: from 0 at the first length to 1 at the second. Equal lengths make a sharp edge, swapped ones run the other way. Any direction: "+x", "front", [1, 0.5, 0].
- `facing("up", 50deg)`, `in_box(..)`, `in_ball(..)`.
- `near(shape, 3cm)`, `near([x,y,z], 3cm)`, a line of points, `near("edges", 1cm)`, `near("hollows", 2cm)`: 1 there (and inside that shape), 0 at the reach.
- `curved(5cm)`: bulges tighter than that; `curved(0m-5cm)`: hollows.
- `noise(20cm, 0.4)`: patches about that size over that share of the surface. `soft: 0` hard, `soft: 1` clouds.
- `stripe(12cm, "up", 1.1m)`: a band of even width where that height meets the surface. `stripe(12cm, p, q, r)`: along points, a smooth curve drawn over the surface. `soft: 2cm` blurs the edge.
  On a flat board, a straight two-point stripe at least as wide as the board is thick, centered halfway between the faces, paints both sides. Put both points on one face to paint just that side.
- `scratch(2mm, p, q)`: the same, tapering and ragged.
- `streaks(bolts, 40cm, 3cm)`: runs from each solid (or from points), down the fall of the surface.
- `spots(6mm, 1.5cm, where, least: 3mm)`: spots with that gap where the mask is full, fewer and smaller as it fades.
- `chips(8mm)`: flaked paint, hard edged, gathered along edges in patches. `chips(8mm, where)`: the mask gives the share that has flaked off: `chips(8mm, 0.5 * near("edges", 2cm) * noise(15cm, 0.4, soft: 1))`.
- `letters("7", 26cm, on(door, "-x"))`, `stencil("204", 20cm, point, "+x")`: letters with bridges for `stencil`. The point is the middle, looked at along -x: that is the +x side.

Join them: `a + b` either, `a * b` both, `a - b` a without b, `1 - a` the rest, `0.5 * a` fainter, `0.2 + a` stronger everywhere. A loop of masks is any of them: `for p in spots_list: scratch(1mm, p, p + [2cm, 1cm, 0m])`.
Old paint: use `worn` below. Chips in one chosen place: `|> coat(chips(8mm), paint("#4a4440", 0.5, 0.6), depth: 0m-0.1mm)`. Even noise all over looks like a printed pattern; real knocks sit on edges, handles and feet.
Worn lettering: `stencil(..) * (1 - noise(1cm, 0.2, soft: 0))`. Denser toward the tail: `spots(5mm, 1cm, ramp("back", 0m, 60cm))`.

## Old and used paint: one word, `worn`
```
part sign = (plate + bolts) |> paint("#2f4a38", 0.42) |> worn(0.7)                         # 25 years outdoors
part rail = tube(..) |> paint("#8fb4cc", 0.4) |> worn(0.5, touch: near([0m, 90cm, 0m], 15cm))   # held there
part door = planks |> paint("#5b3a24", 0.6) |> worn(0.6, "#b59a74")                        # wood below
part wall = plaster |> paint("#d9a04a", 0.85) |> worn(0.4, "#b9b0a2")                      # plaster below
```
It does the whole job: paint that is stained, then rusted, then bare metal, one inside the other; knocks of all sizes; scratches; rust that runs down; bleached and uneven shine. It finds edges, joints, bolts and the foot by itself and leaves broad faces calm. So join plate, bolts and brackets first and give them one `worn`; do not stack `chips`, `noise`, `spots`, `rust`, `wear` or `grime` on top, that is what looks printed.
- Amount: 0.2 cared for, 0.4 a few years, 0.6 hard use, 0.8 decades outdoors.
- `touch: mask`: rubbed to bright metal, no rust. Say where hands, boots and loads go: `near(grip, 3cm) + near(cap, 5cm)`.
- A color is what lies under the paint, for wood, plaster or plastic: no rust then, dirt runs instead. Steel without it.
- `seed: 2` wears a copy differently.
- Runs go down as the finished part stands, so lay it on before or after turning.
It leaves bare metal and rubber (dark, roughness 0.65 or more) alone and goes easy on `letters`: colors and letters first, then `worn`. Keep it off plastic and stickers with a coat: `coat(1 - near(cover, 1mm), worn(0.5, touch: hands))`; there the mask gives how much use, so `0.4 * m` is less.

Coordinates are those of the shape where the coat is laid on; the paint then moves with the shape. Bend first, paint after. `mirror` also mirrors letters, so put letters on after it.
Points on the surface: `on(shape, "-x", from: [2m, 1.1m, 0m])` looks from there toward -x; points nearby are pulled onto it.

## Look at a mask
`reze mask FILE.rz roof -o P.png --views 35:15` draws the model in grey with the mask in pink and prints
`roof covers 12% of body: 0.83 m2 of 6.71 m2, in one area, from [..] to [..], facing up`. Without -o only the answer, in a moment.
A mask in quotes works too: `reze mask FILE.rz 'stripe(12cm, "up", 1.1m)'`.

## Lacquer under coats
Lacquer dries level, and stays level under coats, dirt and wear: no ripples in the highlight. Relief comes only from what has it: `depth:`, rust, a texture or a scan.
A thin tint, never thicker than half (`noise(7cm, soft: 1) * 0.35`), lies in the lacquer: the clear coat stays over it. A coat that covers keeps its own shine, so matt lettering or chips on lacquer stay matt:
```
part tank = cylinder(12cm, 48cm) |> lacquer("#151a24", 0.22) |> coat(noise(7cm, 0.45, soft: 1) * 0.35, paint("#2a303a", 0.45))
part drum = tank |> coat(stripe(4cm, "up", 24cm), paint("#d8d2c0", 0.8))
```
Only a metallic lacquer keeps its clear coat over everything laid on it. Glass and glow take no coats.
