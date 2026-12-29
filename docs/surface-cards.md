# Surface cards (fur, hair, feathers and leaves)

Create a separate **open** card mesh, and bind a double-sided alpha-masked card atlas material. The source remains a separate visible mesh. The source is a recipe for the portion of the surface to populate (use a RawMesh of the selected faces if the full object should not be covered). Winding of each source triangle defines outward; reversed winding grows inward. For a curved mesh the attachment follows the true triangle surface, not an estimated smooth surface.

One explicit API command, assuming a matching material exists:

```json
{"op":"create_mesh","id":"fur","closed":false,"material_id":"fur_mat","recipe":{"op":"surface_cards","inner":{"op":"sphere","r":0.2,"segs":32},"density":2000,"length":"3 cm","width":"1 cm","spread":0.6,"seed":7,"tiles":2}}
```

In a .rz file put an `@` before that JSON line. Create a node referencing the mesh and a source node with the same placement. Geometry uses metres and actual source triangle area. Count is nearest integer area × density, at least one for a positive-area source; maximum 200,000 cards. Each card is one root vertex and three pairs along the curve (7 vertices, 5 triangles), tapering to 18% width. `length` is normal rise, `width` is maximum width, `spread` is maximum sideways displacement as a fraction of length (0..1; random between half and full spread). Seed controls both positions and atlas cell, and is deterministic for the same ordered input triangles. Retessellation or reorder may change distribution. Atlas cells are 1, 2 or 4 per side; match the atlas recipe. Positive V is down, root uses local V=.88 and tip V=.12; U spans the tile, root U=.5. Use alpha MASK cutoff .5, neutral white material factor, double-sided. The atlas supplies actual hair/leaf/feather silhouettes; opaque geometry alone is diagnostic, not finished hair or foliage.

The examples in `docs/examples/surface-cards` use the companion `card_atlas` texture recipe (4096 pixels). Set kind to hair for either fur or long hair. Cards are geometry only: not strands, grooming combs, physics, self-collision, LOD, skin weighting, or watertight solids. A sharp concavity may intersect other geometry; no collision guarantee beyond exact root placement. Very tiny geometry at huge coordinates fails rather than emitting collapsed faces. Do not run solid boolean/volume operations on the card mesh. Alpha coverage may change with texture filtering/mipmaps; inspect the final rendered material.

## Optional directional groom

Add a nested option to a surface_cards recipe:

```json
"groom":{"flow":[0,-1,0.3],"lay":0.97,"topology":"quad"}
```

Omit groom entirely for the original 7-vertex/5-triangle scatter, exactly the old recipe encoding and geometry. The new option creates deterministic root guides on actual source triangles, projects flow (a nonzero vector in evaluated **source recipe coordinates**) into the local tangent plane, and turns it toward the desired direction. If flow is parallel to the surface normal (sphere poles), a stable orthogonal fallback avoids NaN. Interpolated source normals guide smoother direction, with actual face normal fallback when lift would go inward. Later node transforms rotate the groom with its mesh, so the field is not a live world-space simulation.

Lay is tangent fraction of physical guide length (0 = upright; 0.98 = shallow, still outward). Length/width now bound the physical guide and maximum width; repeatable per-guide variation is 80–100% of each maximum. Spread becomes bounded yaw jitter (±45° × spread). Each guide has a real triangle index triplet, barycentric weights, root, tip, actual face normal, tangent, side, width and atlas cell. The future strand consumer can call scatter_groom_guides; this patch creates no path-traced strands, dynamics, rig weights, self-collision, or runtime groom simulation.

Quad (default only when groom is present) is 4 vertices and 2 open triangles, full-width root line and taper to 72% at the tip. Its root-line midpoint attaches to the sampled triangle; the endpoints may span outside the individual source triangle, especially near a sharp concavity. Ribbon explicitly opts into 7 vertices/5 triangles along the same deterministic guide, narrowing to 18%. Quad and ribbon share roots/tips and atlas cells. Both use the same masked atlas conventions as legacy. Keep source and cards separate and aligned. No guarantee of collision-free cards beyond the root; use material/geometry masks for eyes and fine groom boundaries.
