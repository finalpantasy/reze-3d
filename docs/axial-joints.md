# Required axial joints (opt-in static sampled fit)

`required_axial_joints` is an optional QA intent list. Each entry identifies a
rigid, annular pin-and-sleeve joint by exact active glTF mesh-node names,
a world axis and intended sleeve spans. It is not a generic contact pair:
touching surfaces alone does not establish engagement. No joint is inferred.

Example:
```json
{
  "required_axial_joints": [{
    "id": "example",
    "scope": "static_pose",
    "axis_origin_m": [0, 0, 0],
    "axis_direction": [0, 1, 0],
    "pin_mesh": "shaft_mesh_node",
    "pin_shaft_radius_bounds_m": [0.0029, 0.00305],
    "radial_clearance_bounds_m": [0.00005, 0.0003],
    "max_axial_sample_spacing_m": 0.0005,
    "bores": [
      {
        "mesh": "first_sleeve_mesh_node",
        "axial_interval_m": [-0.002, 0.002],
        "end_relief_m": 0.00012,
        "axial_bounds_tolerance_m": 0.0001,
        "bore_radius_bounds_m": [0.003055, 0.00315]
      },
      {
        "mesh": "second_sleeve_mesh_node",
        "axial_interval_m": [0.003, 0.007],
        "end_relief_m": 0.00012,
        "axial_bounds_tolerance_m": 0.0001,
        "bore_radius_bounds_m": [0.003055, 0.00315]
      }
    ]
  }]
}
```

One exact active named mesh node per target, not an ancestor group; at least two
distinct sleeves with non-overlapping axial intervals; scope must be explicitly
`static_pose`. Animated/skinned GLBs, morph/sparse/compressed/instanced geometry
are rejected for opt-in joint checks. Export a static pose for each check.
Geometry and radius checks are in meters. End relief must be <25% of each sleeve
span: use it only for intentionally relieved/seat regions, not to conceal a
missing bore. Whole sleeve mesh axial extent must agree with its declared span.
Sample spacing 1µm–5mm; sample sections at 3 fractions within vertex-event
slabs, with 0.2µm event merging and contour welding. The cross-section checker
requires simple star-shaped axis-enclosing contours, one shaft loop, and one
inner + one outer sleeve loop; reject unsupported or malformed sections.

Conservative per-section clearance is based on bore minimum boundary radius
minus pin maximum radius; require the entire circle to be free of additional
non-enclosing obstructions. Also check the shaft across the whole span,
including intervening gaps, not just each bore independently. Insufficient
clearance, missing bores/shaft, invalid declarations, exceeded work budgets and
bad contours fail (coverage false when unable to evaluate). Bounds and result
are reported in joint-specific findings and bound in the existing GLB+intent
receipt; no field changes to default intents/legacy receipts. Per joint cap:
200k triangles per exact mesh, 4096 planes per sweep segment, 30M triangle-plane
work units, 32 bores and at most 32 opted-in joints.

Static sampled proof only, not continuous proof between planes, collision-free
motion, head retention/load capacity or industrial certification. Conservative
radial bounds can reject valid eccentric fits. Tests must state this scope.
