# HDR light and part IDs in reze shot

```text
reze shot part.glb --env workshop.hdr --bright 0.7 --view 0:0 -o lit.png
reze shot part.glb --passes id --view 0:0 -o parts.png
```

Use a Radiance latitude/longitude panorama from 8×4 to 8192×4096 pixels.
The top half lights the model and its reflections. As in film, the center
points along +X and the seam along −X. The standard shot floor supplies
the ground. Light is metered against a horizontal gray card before
`--bright` scales it. Omit `--light` and `--sun` when using `--env`.

The ID pass runs on the CPU and prints one JSON record per PNG. Match the
exact RGB bytes against each visible entry in `parts` using `rgb`, `node`,
`name` and `path`. Black is background. Unnamed nodes use `node N`. The
zero-based node index distinguishes namesakes and must be at most 16,777,214.
Instances of one node share a color.

Use the same view, size, zoom, clip time, orthographic scale or drawing
camera as the lit shot. Each pixel takes the nearest face at its center.
Glass and alpha masks count as opaque. The pass has no ground, blending,
edge smoothing or labels. For multiple views, use `--views` without
`--sheet` to write separate PNGs. Omit lighting, clay, wire, quality, card
and benchmark options.

For multiple views, run ordinary `reze shot --passes id --views …` to
receive every legend. The global `--json` wrapper reports the file count
but only includes the first view's legend in this version.
