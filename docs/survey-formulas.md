# Layouts in JSON parameter expressions

Use a `$parameter` in an expression to make a numeric scene field reactive.
Bare lengths are in meters. JSON strings without a parameter reference
remain text in scene fields. These commands place a marker at the center
of the second bay, 36 cm from the start.

```jsonl
{"op":"set_param","name":"length","value":1.16}
{"op":"create_node","id":"marker","translation":["split($length,4cm,repeat(~20cm,2cm),4cm,center,1)",0,0]}
```

- `split($length,4cm,repeat(~20cm,2cm),4cm)` returns the count. Append
  `,width` before the last parenthesis for the fitted width or `,center,i`
  for zero-based bay i. The 4 cm margins and 2 cm internal gaps stay fixed.
- `tangent_points(0,0,40mm,$length,50mm,15mm,1,0)` gives the x coordinate
  of the first contact. After the two x, y, radius triples, choose left
  (1) or right (-1) and index 0 through 3 for Ax, Ay, Bx or By.
- `sketch(x,B,origin:fix(A,0,0),span:dx(A,B,$length),level:horizontal(A,B))`
  gives B's x coordinate. Use y for its other coordinate. Each label must
  be unique. Contradictions anywhere in the sketch name the conflicting
  relations. Only the requested coordinate must have a fixed reference.

See [script layouts](survey-layout.md) for supported relations, limits
and list-valued examples in `.rz`.
