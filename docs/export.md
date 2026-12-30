# Small files

Nearly all of a finished `.glb` is pictures (4096 x 4096 maps), so pack the pictures. Triangles matter far less.

```
reze make shop.rz -o shop.glb --texture-budget-mb 64
reze pack-ktx2 shop.glb small.glb --zstd
```

The budget is for generated maps in memory. One 1024 × 1024 set of three RGBA8 maps with mipmaps costs 16 MiB. Reze halves the largest sets until they fit, preferring to keep decals sharp on ties. It never enlarges small maps. The 64 px minimum, atlas sheets and extra baked maps can make a budget impossible. In that case `make` reports the problem before replacing the model. Imported pictures in imported materials stay separate. Use `--textures 4k` or `--textures 8k` on its own for fixed masters. Each complete 8K set needs about 1 GiB with mip levels. For one close-up surface use [res(8192)](materials.md#texture-detail-for-close-ups).

Read `render.texture_sizes` for counts by edge length and `render.texture_bytes_rgba8` for the total. Check a close-up after lowering the budget.

By default, including with `--zstd` alone, Reze tries BC7 with Zstandard on each picture and keeps the original where it saves space. If the whole file cannot shrink, you get the original bytes. A forced `--format` or `--no-supercompression` can grow the file. Look for the warning and the JSON fields `grew` and `growth_bytes`.

One textured forklift, 30.7 MB as made:

| `reze pack-ktx2` with | size | for |
|---|---|---|
| `--format etc1s` | 7.2 MB | web pages, sending: smallest, slightly softer |
| `--format bc7 --zstd` | 29.9 MB | PC games, ready for the graphics card |
| `--format bc7 --no-supercompression` | 68.1 MB | larger than the source |

- Keep the unpacked file as the master. Check and photograph that one: `reze shot` reads `bc7` and `uastc`, not `etc1s`, and leaves such pictures out.
- Still too big? Build with `reze make .. --textures 1k` (or `2k`; `512` for a small prop), then pack: a shop went from 12 to 4.6 MB, another from 15.7 to 5.1, and packing took seconds, not minutes.
- `--zstd` does nothing more for `etc1s`, which is already packed.
- `make --share all` puts equal pictures in the file once. `--quantize` and `--compress` shrink the triangles, for models with very many.
- Fewer different looks means fewer pictures: reuse one `fn steel(s) = s |> paint(..)`.
