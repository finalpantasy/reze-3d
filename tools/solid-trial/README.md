# Exact solid trial (survey 21)

From this folder run `cargo run --locked` (add `--offline` with populated caches).
This standalone package has its own workspace and lockfile. No Reze build is
needed. A nonzero exit means at least one candidate failed the fixture.

The fixture is a 10 mm cube, a centered through bore of radius 3 mm along Z
and a 0.5 mm round on the upper inner rim. A 12 mm cutter overhangs both
ends. Both candidates must write the rounded body as STEP in memory.
Arris reads each export into a fresh model. Require one solid, a full check
with zero violations or unchecked cases and volume 716.20772565 mm³ within
0.00001 mm³. This catches an unchanged bore (717.25666118 mm³). A separate
10,000-slice midpoint integration of the circular profile gave 716.20772565 mm³.

[Arris 0.15.0](https://docs.rs/arris/0.15.0/arris/) (MIT OR Apache-2.0)
uses analytic primitives, cut, fillet and full checks before export.
[Monstertruck 0.4.3](https://docs.rs/monstertruck/0.4.3/monstertruck/)
(Apache-2.0) uses a four-arc revolved wire, extrusion, difference at 0.01 mm
tolerance and the modeling fillet API. Solid::try_new checks connected,
closed manifold shells. STEP import failures measure compatibility with
Arris, not general STEP conformance. This is one fixture, not a speed test.

## Results on 2026-12-27

Run both independent tests from this directory with
`cargo test --locked --bin solid-trial -- --nocapture --test-threads=1`.
To check one candidate, add `arris_round_trip` or `monstertruck_round_trip`
before the standalone `--`. The test stays red for any candidate that
fails the original acceptance criteria.

- Arris passed. The block, cut and rounded volumes were 1000.00000000,
  717.25666118 and 716.20772565 mm³. The fillet used one circular edge.
  The 17,140-byte STEP file read back as one closed solid with the same
  rounded volume and no unchecked items.
- Monstertruck produced a closed block and a closed cut. Its 112,437-byte
  unrounded STEP contained a manifold solid marker. We did not import that
  intermediate file. After filleting four rim edges, `Solid::try_new`
  returned `NotClosedShell`. No rounded STEP was produced.

The Windows test run finished with one pass and one failure (Cargo exit 101).
Try Arris first for a broader evaluation. Cover noncircular edges and import
in a second reader before choosing a kernel. Both remain outside Reze.
