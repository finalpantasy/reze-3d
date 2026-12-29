# buildspeed: edit-and-run builds

    cargo build --profile fast -p reze-daemon --offline     # -> target/fast/reze.exe
    ./target/fast/reze.exe make FILE.rz -o OUT.glb

`fast` = release without LTO, opt-level 2 for our crates and 3 for dependencies,
64 codegen units, incremental, no debug info. `release` is unchanged: use it to ship.

## Measured (Windows, 16C/32T shared with other builds, -j 3, sccache off, load 25-88%)
Old and new run back to back. Wall clock swings with load; processor seconds are steadier.

| case | release wall / cpu | fast wall / cpu |
|---|---|---|
| clean | 3638 s / n.a. | 1542 s / 507 s |
| one line in reze-geom, run 1 | 631 / 257 | 91 / 5.8 |
| one line in reze-geom, run 2 | 2458 / 267 | 393 / 7.1 (a third run: 219 / 5.8) |
| one line in reze-script | 467 / 226 | 87 / 7.0 (second: 106 / 4.2) |
| one line in reze-tex | 618 / 258 | 37 / 5.2 (second: 152 / 6.9) |

Processor time per one-line change: about 40x less. Wall clock: 5.4x to 17x less in back-to-back pairs.

Run time, `reze make truck.rz`, 20 alternating runs, same output bytes:

| | release | fast |
|---|---|---|
| wall median / min | 1.90 s / 0.49 s | 1.22 s / 0.51 s |
| cpu median / min | 1.07 s / 0.86 s | 1.37 s / 1.13 s |

Wall clock is equal within noise; processor time is about 30% higher in `fast`.
Timing numbers for a race or a claim must come from `release`.

## Linker (every profile, set in .cargo/config.toml)
Linking reze.exe alone, same objects, five alternating runs, median: link.exe 29 s
(21 to 106), rust-lld 4.9 s (3.1 to 7.2). Processor time 1.3 s against 0.7 s. The output
builds a byte-identical truck.glb. Every test binary is linked the same way.
The build times above were taken with link.exe.

## Where a clean release build goes
Under load, the longest units: reze-daemon (thin LTO and link) 919 s, basis-universal-sys
C++ 776 s, zstd-sys C 415 s. The C/C++ comes from reze-ktx (KTX2 export).

## Hot reload (reze-hot, reze-watch, reze-kernel-cdylib)
Under `reze serve`, `reload_kernel` swaps one DLL with a small fixed function table:
twist warp, normals, SDF displace, live sculpt step, a tag. It does not reload reze-geom,
reze-script, reze-tex or anything `reze make` runs.

## Not done
- Cranelift, opt-level 1, fewer dependency features: no measured result here.
- Test build time: not timed as a whole; only linking was measured.
- Shared cache: sccache works as the user-level wrapper; nothing added.
  It does not cache incremental crates, so `fast` rebuilds of our crates come from
  cargo's incremental folder.
- Possible split, not done: the KTX2 encoder behind a cargo feature of reze-daemon, so
  edit builds skip the C/C++ on a clean folder (it would remove the `pack-ktx2` command there).

## Use this
1. While editing: `cargo check -p <crate>`.
2. To run the tool: `cargo build --profile fast -p reze-daemon`, then `target/fast/reze.exe`.
3. The first `fast` build of a lane is a full build; later ones are incremental.
4. Keep the same target folder; a new folder starts from zero.
5. Use `--release` only for speed numbers and delivery.
