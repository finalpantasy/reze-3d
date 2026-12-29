# Terrain and level building sites

```rz
show terrain(42m, 6m, 34m, seed: 17, grass: "#97b949", pad: [21m, 0m, 18m], falloff: 4m)
```

`terrain(wide, high, deep)` creates a closed solid centered in x and z. The hills stay within half the specified height above or below y = 0. Use `seed` to choose another landscape and `cells` to set the number of intervals along the longest side. The defaults are 1 and 48. Seeds are whole numbers from 0 to 4294967295. Use a whole number from 4 to 128 for cells.

Give `pad: [width, elevation, depth]` to level a rectangle. Move its center with `x` and `z`. The pad must fit inside the terrain. The grade blends smoothly into the surrounding hills over `falloff`, normally one eighth of the shorter side. Extra grid lines follow the pad edges and grade so even a coarse mesh has a flat site.

Set `grass` or `soil` to a hex color to shade the existing vertices by elevation and slope. The other color defaults to `#92ac57` for grass or `#92593c` for soil. This adds no triangles or textures. Omit both for a plain mesh you can paint.

The [site script](terrain/site.rz) takes 4,646 triangles with 48 cells. Try `--set cells=20` for 1,170 triangles with the same 21 × 18 m flat area. The grid samples the same hills at a different spacing, so small features may move. The base lies 2% of the shorter side below the lower of the pad and the natural height range.

For a road through the hills, span the full depth and lay pavement on the leveled strip.

```rz
let land = terrain(32m, 5m, 24m, pad: [8m, 50cm, 24m], x: 2m, cells: 32)
show land |> paint("#7f983e")
show box(7m, 10cm, 24m) |> move(2m, 55cm, 0m) |> paint("#45464a")
```

Use `on(land, "down", from: [x, 10m, z])` to locate the surface or `rest_on(land)` to lower props onto it. For surveyed elevations from a file, see `reze guide height_grid`.

[Build the wooded pass](terrain/pass.rz) with trees and boulders placed by surface queries.

![A two-lane road through a stand of firs, rendered in Blender](terrain/pass.jpg)
