# Head lamp in a curved body: `reze guide headlamp`

The outline follows the body, the insides face straight ahead. `lamp_pod(body, edge, lens, deep)` gives the rim, the bright tub and a clear cover that lies flush in the skin. `front_at(body, x, y, behind)` is the point that far behind the skin: move bowls, bulbs and lens ribs there and they keep facing +z.

```
use "vehicle"
let nose = box(2m, 1m, 1.6m) |> bevel(35cm, 8)
fn line(e) = outline(0, 45cm + e,-15cm + e,3cm, 85cm - e,-12cm + e,3cm, 88cm - e,18cm - e,3cm, 48cm + e,14cm - e,3cm) |> move(0m, 0m, 3m)
show opening(nose, line(0m), 0.5mm, 12cm) |> lacquer("#c02418", 0.2)
part pod = lamp_pod(nose, line(0m), line(8mm), 10cm)
let bowl = lathe(48, 0m,-3cm, 4cm,-1.5cm, 6cm,0m, 6.3cm,0m, 4.2cm,-1.9cm, 0m,-3.4cm) |> rotate_x(90deg) |> paint("#ffffff", 0.1, 1)
let bulb1 = sphere(8mm, 20) |> move(z: -2.4cm) |> glow("#fff2da", 0.6)
fn seat(x, y) = bowl + bulb1 |> move(front_at(nose, x, y, 6.4cm))
part bowl_1 = seat(57cm, 0cm)
part bowl_2 = seat(74cm, 2cm)
```

- `body` is the plain solid, before the hole. Hold both outlines in front of it (`move(0m, 0m, 3m)`), one function with an inset `e` for both.
- The hole in the body is `deep` plus 2 cm. A bowl touches the floor of the tub at `behind` = `deep` - 3 mm - its own depth.
- Where the skin slopes, the outer side of a bowl comes nearer to the cover: go deeper, or make the bowl smaller. `reze check` names what pokes through.
- Other side of the car: `let lamp = ...`, then `show lamp + (lamp |> scale(-1, 1, 1))`.
