# Motion and joint QA

### Opt-in continuous clearance scope (reze-qa IntentSpec)
`{"require_continuous_clearance":true,"clearance_pairs":[{"a":"probe","b":"stop","min_clearance_m":0.005}],"required_clips":["pulse"]}`
The default remains sampled clearance. Strict opt-in adds exact decoded-key and adaptive midpoint mesh-distance/containment evaluations and a conservative relative-translation distance bound. Scope is one connected convex closed unskinned mesh per named side, fixed world linear transforms, valid LINEAR translation-only animation channels, and bounded mesh/scene/evaluation sizes. Unsupported geometry, rotations/scales/STEP animation, absent pair/clip or exhausted proof gives Review with incomplete coverage (known collisions/clearance violations still Fail). No universal CCD or clearance proof for arbitrary animated/skinned geometry is implied. Existing default intent serialization omits the false flag.
Strict proof additionally rejects morph targets, sparse accessors, and unrecognized geometry-affecting extensions that the legacy decoder does not evaluate.

For declared axial fits see axial-joints.md. QA contract 0.1.1 rejects stale receipts; historical inspection is read-only and never authorizes reuse.
