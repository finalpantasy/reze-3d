# Make it look real
A model passes its checks and still looks like a toy for three reasons: every part has one flat color, parts are only pushed together, and details repeat exactly. Fix these before the last picture.

## 0. Plan the details before the first line
Write the plan as `#` comments at the top of the script, then build every line of it. For each main part of the real thing answer:
- How is it made: cast, bent sheet, welded, molded? That gives its edges, seams and surface.
- What holds it on: bolts with washers, hinges, brackets, weld beads?
- What feeds or moves it: hoses, pipes, wires, chains, rams, levers? Follow each from end to end.
- What does one see through its openings: seat, pedals, dashboard, engine, shelves? Build it, never leave a hole or a black panel.
- What does the user touch, read or replace: handles, steps, switches, labels, caps, lights? A light is a recessed bowl, a bulb and a lens, not a glowing disc.
- Where does it wear, and where does dirt collect?
A small object needs 8 or more such details, a machine or building 25 or more. Give each about the same care. Ready-made: `reze guide parts`.
- Count triangles as you plan: spend half the budget on the body and wheels, half on the details. Fewer sides on springs, bolts and tubes beat `decimate` afterwards.
- A warning left in the last build is a fault someone will see. Clear every one.

## 1. No large part in plain `paint`
Plain `paint` is for small, clean or plastic parts. For the parts one sees first:
- Painted metal or wood that is used: `paint("#35526e", 0.45) |> weathered(0.45)`. New and glossy: `lacquer("#1f7f80", 0.12)`.
- Bare metal: `texture("brushed_steel", 30cm)`, `texture("cast_iron", 20cm)`.
- Concrete, stone, brick, asphalt: `texture("concrete", 1m)` and `|> weathered(0.4)` when old. Do not draw them with `noise`: that looks like static.
- Wood: `texture("wood", 60cm, "#8a5a33", "#5f3a1e")`. The grain runs along x of the piece as drawn. Draw every board and leg lying along x, texture it, then turn it upright. Sawn ends show growth rings, not long grain: before turning it, `|> faces("+x" or "-x") |> texture_sel("end_grain", 30cm, "#7a5230", "#4a2f1a")` with the board's own colors, a little darker.
- Cut first, texture after: `texture(slab - dish)`, not `texture(slab) - dish`, or the cut shows patches.
- Bowls, jars, bottles, lamps, clean panes: `clear_glass()`, a wall 2 to 5 mm thick: clear, with a bright rim and full reflections.
- Window glass seen from outside, or a game that cannot show the above: `glass("#eef4f4", 0.08, 0.02)`, 3 to 6 mm thick, with something behind it. Above 0.2 it looks like a grey card. A dark room or vehicle: `dark_glass()`.
- Two parts that touch differ in color, gloss or both. Rubber `paint("#1c1d1e", 0.8)`, plastic 0.4 to 0.55, polished 0.1 to 0.2. Nothing is pure black or white.
- Join all parts of one paint first, then `|> weathered(0.45)`: grime gathers where the parts meet. Rubber, bare metal, tires: `|> grime(0.4)`. Used, not new: `|> worn(0.5, touch: near(grip, 3cm))` before the grime: knocks, rubbed edges, a few scratches (`reze guide paint`). Keep `wear` at 0.15 to 0.3; more looks like camouflage.

## 2. Join parts the way they are made
- No knife edges: `bevel(1mm, 2)` on small parts, 3 to 6 mm on furniture. It is what catches the light.
- Cast, molded, glazed or grown: one skin with `blend`, see `reze guide organic`. A handle whose ends swell into the body, in place of a bent pipe:
  `let grip = blend(0m, 2mm) { limb(4.35cm,8.2cm,0m,9mm, 5.4cm,8.3cm,0m,6.5mm, 7.3cm,7.3cm,0m,6mm, 7.3cm,4.6cm,0m,6mm, 5.6cm,2.8cm,0m,6mm, 4.35cm,2.3cm,0m,9mm) }`, then `cup + (grip - inside)`.
- Bolted or screwed: a foot plate or flange 2 to 4 mm thick, and screws in it (`use "parts"`).
- Wood: rails enter the legs, and a top overhangs its frame by 1 to 3 cm.
- Pipes and rods: a collar where they enter a body: `torus(r, r/5, 32, 10)` or a short wider cylinder.
- Panels, lids and doors: a 1 to 2 mm dark gap all round, never flush.

## 3. No exact repeats, no flat slabs
- Vary loose copies in the loop: `for i in 0..6: loaf |> scale(0.94 + 0.03*(i%4)) |> rotate_y(i*37deg) |> move(..)`. Bolts turn differently, books lean, tiles do not.
- Things that are thin at the edge in life (fins, leaves, blades, spokes) taper: thick at the root, thin at the tip.
- Three sizes of detail: the main shape, the parts on it (trim, ribs, feet), and small things (screws, seams, lettering). If one size is missing the model looks empty.

## Look twice
Take one picture from the front quarter and one close up: `reze shot OUT.glb -o P.png --views 35:20 --zoom PART`. Name the weakest part and fix that one before handing in.
