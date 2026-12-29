# Showcase models

Four finished props from the dusk street on the [front page](../README.md). Each one is a single `.rz` script. The pictures in `prints/` are its labels and signs. None of them needs a photo scan.

<img src="../docs/brand/showcase-four.jpg" alt="Red round post box, granite garden lantern, green public phone and red drink vending machine, all modeled in Reze" width="100%">

| Model | Build it | Triangles |
|---|---|--:|
| [Vending machine](vending-machine/vending-machine.rz) | `reze make showcase/vending-machine/vending-machine.rz -o vending.glb --textures 2k` | 62,072 |
| [Public phone](public-phone/public-phone.rz) | `reze make showcase/public-phone/public-phone.rz -o phone.glb --textures 2k` | 63,654 |
| [Post box](post-box/post-box.rz) | `reze make showcase/post-box/post-box.rz -o post.glb --textures 2k` | 55,244 |
| [Garden lantern](stone-lantern/stone-lantern.rz) | `reze make showcase/stone-lantern/stone-lantern.rz -o lantern.glb --textures 2k` | 33,344 |

The coffee house is a fifth script: [`machiya_showcase.rz`](../crates/reze-arch/examples/machiya_showcase.rz).

- Add `--set draft=1` for a quick build with plain colors.
- `reze view vending.glb` opens a model in a window.
- The vending machine and the post box face away from +Z, so turn them round or look from behind first.
- The brand on the machine is invented.
- AI agents wrote the scripts.
- Known flaws: the post box check still warns about 20 tiny triangles in its lettering, and the phone check about one in its receiver.

Same license as the rest of Reze: [MIT](../LICENSE-MIT) or [Apache 2.0](../LICENSE-APACHE).
