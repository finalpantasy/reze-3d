# Find a folded tube

Run `reze check hose.glb --json`. A `mesh` warning containing “folds through itself” gives the part in `a` and one crossing point in `at` (world meters). Widen the bend or reduce the tube radius, rebuild and check again.

The checker tests each connected rigid surface in the rest pose, including shapes other than tubes. It reports one crossing per part even when normals are missing. Both triangles must cross the other’s plane by more than a micrometer on each side and share a crossing segment longer than a micrometer.

Crossings can start at a shared corner. Closed bodies that touch at a corner and overlap, such as a pipe standing in its flange, are not folds. Neither is a crossing under 0.5 mm that is also under 5% of the height of the face. This check skips faces sharing a welded edge, coplanar overlaps, point-only and edge-only contacts, disconnected pieces, separate parts and skinned meshes. A clean result can miss folds aligned exactly with mesh edges.
