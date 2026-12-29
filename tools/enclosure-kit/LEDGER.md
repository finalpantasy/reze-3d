# Development ledger

- Baseline at 238d4fb. No tools/enclosure-kit manifest or specification workflow.
  The Reze parts library supplies socket screws and the kernel supplies rounded
  prisms, lathes and solid text. Reused all four.
- `reze make probe.rz -o probe.glb` exposed a screw 17 mm away from any
  support. A second local probe placed the pilot, boss, seat, screw and
  switch together. 8,056 triangles, no build warnings. Independent checks
  added for head contact, wall sections, floor and through cuts.
- `reze look-check assembly.glb --only ripple,shading,flicker` flagged
  9.8 degrees of reflection variation on a beveled cap. A 128-step turned
  rim removed the finding (7,928 triangles in the same assembly).
  The joints checker passed all 11 contact pairs on that probe, clearance-sweep
  reported no fixed contacts. No animation is claimed.
- Revision plan checks 8 widths × 5 stop diameters. Save accepted models to
  fresh folders, detect an inserted obstruction, refuse to overwrite and
  remove matrix scratch after verification. Retain the results and complete
  hero examples. Separate asymmetric held-out case includes floor mounts,
  a dial and 13 vents.

- First generated field box passed Reze (18,620 triangles, zero warnings).
  Independent read failed on Boss_fix_ne because the exporter shares
  repeated meshes under transformed nodes. The reader now composes glTF
  matrices down the node tree before conversion to millimeters. Regression
  checks a shared vertex under translation and rotation.
- CLI negative checks created no output. A 4 mm vent pitch with a 3 mm
  slot and 1.5 mm web needs 4.5 mm. A 28 mm switch exceeded the available
  26.3 mm. Controls 12 mm apart overlapped by 10 mm before web allowance.
  Use specs/search.toml to resolve this last case with a single free X axis.

- Corrected reader, six unit tests and the exported matrix passed offline.
  Of 40 revisions, 16 exported, detected a synthetic obstruction and refused
  replacement. The other 24 rejected conflicting requests with dimensions.
  Run the ignored test as documented in README.md for the complete matrix.
- Exported field, wall and bench at 18,620 / 22,272 / 25,824 triangles.
  All 94 contact rules passed. Held-out input (asymmetric 21 mm
  dial, fractional centers, two rear mounts, 13 vents) passed 27 more.
  All checks use assembled GLBs. Studio views also isolate the shell.
  Reflection checks flag the wall and bench radiused corners. Shape-lint
  found no faults there. Grazing-angle appearance remains a review item.
- A 20 percent wider field revision moved the screw axes outward by 10 mm,
  added the X-side pair and two vents, and increased RUN to 18 mm.
  RUN and STOP stayed at (−18,3) and (18,3). The search example placed
  STOP at (6,3), leaving RUN at (−18,3).
- A separate 160 × 100 to 192 × 100 mm comparison kept 3 mm walls,
  outside radius 12, START at (−29,+8) and RESET at (+25,−9).
  RESET alone increased from 16 to 22 mm. Cross-checking the larger GLB
  against the original spec correctly failed at the X walls.
- Reze daemon and script suites passed at the unchanged workspace base.
  Focused names and make integration tests passed again before commits.
  No installation, fabrication, sealing, travel or game validation.
