# Work of others inside Reze

## Rust3D
Version 0.1.0, commit 086a3a6, MIT or Apache-2.0 (used here under MIT).
- `crates/reze-creature/src/ik.rs`: chain reach with a pole
- `crates/reze-creature/src/ease.rs`: easing curves
- `crates/reze-uv/src/shape_pack.rs`: outline packing of UV islands (from `crates/r3d-geom/src/uv/pack.rs`)
- `crates/reze-io/src/blend/file.rs`, `crates/reze-io/src/fbx_container.rs`, the record layout in `crates/reze-io/src/fbx_out.rs`, and the test file `crates/reze-io/tests/data/shapes.blend`
- `crates/reze-io/src/blend/mesh.rs`: reading the older mesh layout (from `crates/r3d-io/src/blend/data.rs`)
- `crates/reze-io/src/blend/mod.rs`: a few lines (from `crates/r3d-io/src/blend/nodes.rs`)

```
MIT License

Copyright (c) 2026 The Rust3D Authors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Feta Cheese 3D
Commit 8df647a, MIT. No code copied; two ideas rewritten for Reze scripts.
- `crates/reze-mcp/src/expect.rs`: measured checks from a saved plan (its `audit`)
- `crates/reze-mcp/src/changes.rs`: report of what a change touched

```
MIT License

Copyright (c) 2026 Formtwig contributors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## obvhs
Version 0.4.0, MIT or Apache-2.0 (used here under MIT). Used as a library: it builds the trees of `crates/reze-film/src/tree.rs`.
- `crates/reze-film/src/rays.wgsl`: walks the layout it builds, after Ylitie, Karras and Laine, "Efficient Incoherent Ray Traversal on GPUs Through Compressed Wide BVHs" (2017)

```
MIT License

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## jpeg-encoder
Version 0.6.1, (MIT or Apache-2.0) and IJG. Used as a library to write JPEG pictures. This software is based in part on the work of the Independent JPEG Group.

## IBM Plex Sans
Bold, Copyright 2017 IBM Corp. with Reserved Font Name "Plex", SIL Open Font License 1.1. The license is beside the font: `crates/reze-glyph/fonts/OFL.txt`.
