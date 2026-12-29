# Layouts in Reze scripts

## Shelves and facades

Each bay is `[center, width]`, measured from the start of the span. Give
`split` the full length, leading margin, pattern and trailing margin.
`repeat` takes a target width and a fixed gap between neighbors. The count
rounds to the nearest whole repeat, with at least one bay. All widths adjust
equally to fit. These five panels have centers at 14, 36, 58, 80 and 102 cm.

```text
let row = split(116cm,4cm,repeat(20cm,2cm),4cm)
show for b in row: box(1m,b[1],30cm) |> move(0m,b[0],0m)
```

For six vertical panels along a facade, change the axis and the pattern.

```text
let row = split(6m,10cm,repeat(90cm,8cm),10cm)
show for b in row: box(b[1],2m,5cm) |> move(b[0],0m,0m)
```

## Belt contacts

`tangent_points` takes two center and radius pairs, then a side. Looking
from the first center toward the second, use 1 for left or -1 for right.
It returns both contact points in circle order. Only external tangents
are supported. Radii must be positive and the circles must have two
distinct external tangents.

```text
let contacts = tangent_points([0m,0m],40mm,[120mm,50mm],15mm,1)
show for p in contacts: sphere(1mm) |> move(p[0],p[1],0m)
```

## Named sketch relations

`sketch` returns the requested point as `[x, y]`. Each list begins with a
unique label, an operation and the first point. Relation order is free.

```text
let base = ["origin","fix","A",0m,0m]
let span = ["reach","dx","A","B",20cm]
let level = ["level","horizontal","A","B"]
let p = sketch("B",base,span,level)
show sphere(1cm) |> move(p[0],p[1],0m)
```

Use `fix` for absolute coordinates. Between two points, `dx`, `dy` and
`offset` specify signed differences from the first to the second (x, y
or both). `horizontal` shares y, `vertical` shares x and `coincident` shares
both. Adding `["rise","dy","A","B",1cm]` above would conflict with
`level`. The diagnostic names both. Both requested coordinates need fixed
references. Angle and distance constraints are unsupported.

For scalar scene parameters, see [JSON formulas](survey-formulas.md).
