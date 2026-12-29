use reze_arch::{
    build_building_mesh, derive_building_plan, storefront_for_seed, ArchError, BayKind,
    BuildingArchetype, BuildingSpec, MAT_BRASS, MAT_FRAME_METAL, MAT_GLASS, MAT_HVAC_METAL,
    MAT_INTERIOR, MAT_TRIM,
};
use reze_types::MeshData;

// A box must actually emit all six quads (12 triangles) in the builder's
// vertex/index order, not merely share a bounding box with other geometry.
fn box_vertices(lo: [f32; 3], hi: [f32; 3]) -> [[f32; 3];24] {
    let [x0, y0, z0] = lo;
    let [x1, y1, z1] = hi;
    [
        [x0,y0,z1], [x1,y0,z1], [x1,y1,z1], [x0,y1,z1],
        [x1,y0,z0], [x0,y0,z0], [x0,y1,z0], [x1,y1,z0],
        [x1,y0,z1], [x1,y0,z0], [x1,y1,z0], [x1,y1,z1],
        [x0,y0,z0], [x0,y0,z1], [x0,y1,z1], [x0,y1,z0],
        [x0,y1,z1], [x1,y1,z1], [x1,y1,z0], [x0,y1,z0],
        [x0,y0,z0], [x1,y0,z0], [x1,y0,z1], [x0,y0,z1],
    ]
}

fn box_geometry_matches(m: &MeshData, tri: &[[u32;3]], lo: [f32;3], hi: [f32;3]) -> bool {
    let base = tri[0][0];
    let Some(positions) = m.positions.get(base as usize..base as usize + 24) else { return false; };
    (0..6).all(|face| {
        let k = base + face as u32 * 4;
        tri[face * 2] == [k,k+1,k+2] && tri[face * 2+1] == [k,k+2,k+3]
    }) && positions.iter().zip(box_vertices(lo,hi)).all(|(p,q)| (0..3).all(|i| (p[i]-q[i]).abs() < 1e-5))
}

fn has_box(m: &MeshData, slot: u16, lo: [f32;3], hi: [f32;3]) -> bool {
    assert!((0..3).all(|i| hi[i] > lo[i] + 1e-5));
    m.indices.windows(12).zip(m.mat_slots.windows(12)).any(|(tri, mat)| {
        mat.iter().all(|&v| v == slot) && box_geometry_matches(m,tri,lo,hi)
    })
}

fn assert_box(m: &MeshData, slot: u16, lo: [f32;3], hi: [f32;3]) {
    assert!(has_box(m,slot,lo,hi), "missing full box slot={slot}, lo={lo:?}, hi={hi:?}");
}

// A completely enclosing solid can evade surface/triangle SAT. Identify
// actual axis-aligned builder boxes by their complete index/vertex pattern
// and check containment. This is intentionally not a general solid winding
// or navigability checker for arbitrary meshes.
fn containing_builder_box(m: &MeshData, lo: [f32;3], hi: [f32;3]) -> bool {
    m.indices.windows(12).zip(m.mat_slots.windows(12)).any(|(tri,mat)| {
        if !mat.iter().all(|&v| v == mat[0]) { return false; }
        let base = tri[0][0] as usize;
        let Some(v) = m.positions.get(base..base+24) else { return false; };
        // The builder's first face records x0/y0/z1 at vertex 0,
        // x1/y1/z1 at vertex 2 and z0 at vertex 4.
        let b_lo=[v[0][0],v[0][1],v[4][2]];
        let b_hi=v[2];
        (0..3).all(|i| b_lo[i] <= lo[i] && b_hi[i] >= hi[i])
            && box_geometry_matches(m,tri,b_lo,b_hi)
    })
}

// Separating-axis triangle/AABB intersection, including edge-cross-axis
// tests. Unlike testing only triangle vertices or broad AABBs, this catches
// a large header face crossing the corridor even if every vertex is outside it.
fn triangle_hits_box(tri: [[f32; 3]; 3], lo: [f32; 3], hi: [f32; 3]) -> bool {
    use glam::DVec3;
    let point = |p: [f32; 3]| DVec3::from_array(p.map(f64::from));
    let lo = point(lo);
    let hi = point(hi);
    let center = (lo + hi) * 0.5;
    let half = (hi - lo) * 0.5;
    let v = tri.map(|p| point(p) - center);
    let edges = [v[1]-v[0],v[2]-v[1],v[0]-v[2]];
    let basis = [DVec3::X,DVec3::Y,DVec3::Z];
    let separated = |axis: DVec3| {
        // Zero-length axes do not separate. Normalize to use one world-space
        // tolerance, including for very small triangles.
        if axis.length_squared() <= 1e-24 { return false; }
        let axis = axis.normalize();
        let proj = v.map(|p| p.dot(axis));
        let min = proj[0].min(proj[1]).min(proj[2]);
        let max = proj[0].max(proj[1]).max(proj[2]);
        let radius = half.dot(axis.abs());
        min > radius + 1e-8 || max < -radius - 1e-8
    };
    !basis.iter().copied().any(separated)
        && !separated(edges[0].cross(edges[1]))
        && !edges.iter().any(|&edge| basis.iter().any(|&axis| separated(edge.cross(axis))))
}

fn assert_no_obstructing_triangles(m: &MeshData, lo: [f32; 3], hi: [f32; 3]) {
    assert!(!containing_builder_box(m,lo,hi), "entry region enclosed by an actual structural box: {lo:?}..{hi:?}");
    for (index, tri) in m.indices.iter().enumerate() {
        let tri = tri.map(|i| m.positions[i as usize]);
        assert!(!triangle_hits_box(tri,lo,hi),
            "unexpected entry intrusion: triangle {index}, slot {}, vertices {tri:?}, corridor {lo:?}..{hi:?}",
            m.mat_slots[index]);
    }
}

#[test]
fn triangle_box_detects_crossing_faces_not_just_bounds() {
    let lo = [-1.0,-1.0,-1.0];
    let hi = [1.0,1.0,1.0];
    // All vertices outside, but triangle sweeps through the entire box.
    assert!(triangle_hits_box([[-4.0,-4.0,0.0],[4.0,-4.0,0.0],[0.0,4.0,0.0]],lo,hi));
    // AABB overlaps the cube, but separation along a diagonal excludes it.
    assert!(!triangle_hits_box([[0.9,2.0,0.0],[2.0,0.9,0.0],[2.0,2.0,0.0]],lo,hi));
    assert!(!triangle_hits_box([[-4.0,-4.0,1.1],[4.0,-4.0,1.1],[0.0,4.0,1.1]],lo,hi));
}

#[test]
fn enclosing_builder_box_is_caught_even_without_surface_crossing() {
    let mut b = reze_arch::ArchMeshBuilder::new();
    b.push_box(glam::Vec3::splat(-2.0),glam::Vec3::splat(2.0),MAT_TRIM,1.0);
    let m = b.finish(true);
    let lo = [-1.0;3];
    let hi = [1.0;3];
    assert!(m.indices.iter().all(|tri| !triangle_hits_box(tri.map(|i| m.positions[i as usize]),lo,hi)));
    assert!(containing_builder_box(&m,lo,hi));
    assert!(!containing_builder_box(&m,[3.0;3],[4.0;3]));
}

fn short_case(h: f32, width: f32, floors: usize, details: bool) {
    let mut s = BuildingSpec::preset(BuildingArchetype::Storefront, 42);
    s.ground_floor_h = h;
    s.width_m = width;
    s.floors = floors;
    let p = derive_building_plan(&s).unwrap();
    let m = build_building_mesh(&p, details);
    m.validate().unwrap();
    assert!(m.closed && m.signed_volume() > 0.0);
    let front = s.depth_m * 0.5;
    let z = front - 0.32;
    let paint = storefront_for_seed(s.seed);
    // Independent minimum-height fixture; the compact design holds its door
    // dimensions throughout the sub-3m range.
    let head = 2.24f32;
    let transom = 2.02f32;
    let bottom = 2.25f32;
    let top = (h - 0.18).max(2.40).min(h);
    let ratio = (top-bottom)/0.64;
    let hw = width*0.5;
    assert!((head - 0.13) > 2.0 && (transom-0.04-0.13) >= 1.85-1e-5);
    assert!(bottom > head && top <= h);
    // The compact front belt may back the fascia, but its bottom must
    // stay above the rough opening and its front cannot be coplanar
    // with the header. If there is no overlap, the ordinary belt remains.
    if top > h-0.18 {
        let belt_bottom = (h-0.18).max(bottom);
        assert!(belt_bottom > head && front-0.004 > front-0.02);
        assert_box(&m, MAT_TRIM, [-hw-0.07,belt_bottom,front-0.02],
            [hw+0.07,h,front-0.004]);
    } else {
        assert_box(&m, MAT_TRIM, [-hw-0.07,h-0.18,front-0.02],
            [hw+0.07,h,front+0.14]);
    }
    // The eight sign components, including the full recessed panel and its
    // brass fillets. Keep the full-width backing above the doorway.
    assert_box(&m, paint, [-hw-0.02,bottom,front],[hw+0.02,top,front+0.12]);
    assert_box(&m, paint, [-hw-0.04,top-0.05*ratio,front+0.12],[hw+0.04,top,front+0.17]);
    assert_box(&m, paint, [-hw-0.04,bottom,front+0.12],[hw+0.04,bottom+0.04*ratio,front+0.16]);
    assert_box(&m, MAT_BRASS, [-hw+0.30,top-0.10*ratio,front+0.12],[hw-0.30,top-0.07*ratio,front+0.145]);
    assert_box(&m, MAT_BRASS, [-hw+0.30,bottom+0.07*ratio,front+0.12],[hw-0.30,bottom+0.10*ratio,front+0.145]);
    let span = (width*0.54).min(6.4);
    let a = -span*0.5;
    assert_box(&m, MAT_FRAME_METAL, [a,bottom+0.12*ratio,front+0.12],[a+span,top-0.12*ratio,front+0.135]);
    for x in [a-0.04,a+span] {
        assert_box(&m, MAT_BRASS, [x,bottom+0.08*ratio,front+0.12],[x+0.04,top-0.08*ratio,front+0.148]);
    }
    for bay in &p.floors[0].front_bays {
        let pw = ((bay.x_max-bay.x_min)*0.14).clamp(0.22,0.45);
        let x0 = bay.x_min+pw;
        let x1 = bay.x_max-pw;
        match bay.kind {
            BayKind::RecessedEntryDoor => {
                // This is the central clear approach to the recessed door,
                // stopping short of the intended leaf, glass, pull, jambs
                // and transom. No material is excluded by slot: a wrongly
                // retained header/fascia or duplicate wall face must fail.
                assert_no_obstructing_triangles(&m,
                    [x0+0.23,0.86,front-0.15],
                    [x1-0.23,1.97,front+0.18]);
                // Sample the central exterior upper-opening slab to 1 mm
                // below the head. Recessed entry kit lies behind the slab;
                // this does not certify the complete opening as walkable.
                assert_no_obstructing_triangles(&m,
                    [x0+0.23,1.97,front-0.025],
                    [x1-0.23,head-0.001,front+0.18]);
                assert_box(&m, paint,[x0,head,z],[x1,h,front]); // fitted header
                assert_box(&m,MAT_INTERIOR,[x0,head-0.06,z-1.8+0.08],[x1,head,z]); // fitted room ceiling
                // Require each known baked component in the detailed build
                // and explicitly forbid the same component in the shell.
                let door_box = |slot,lo,hi| {
                    assert_eq!(has_box(&m,slot,lo,hi),details,
                        "entry kit part presence mismatch: details={details}, slot={slot}, {lo:?}..{hi:?}");
                };
                let mid=(x0+x1)*0.5;
                // Thirteen entry pieces, including the fixed dimensions of
                // the step, stiles, kickplate and handle; both glass panes.
                door_box(MAT_TRIM,[x0-0.12,0.0,front-0.10],[x1+0.12,0.13,front+0.38]);
                for x in [x0,x1-0.09] { door_box(paint,[x,0.13,z],[x+0.09,head,z+0.14]); }
                door_box(paint,[x0+0.09,head-0.09,z],[x1-0.09,head,z+0.14]);
                door_box(paint,[x0+0.09,transom-0.04,z],[x1-0.09,transom+0.04,z+0.14]);
                door_box(MAT_BRASS,[mid-0.02,transom+0.04,z+0.02],[mid+0.02,head-0.09,z+0.14]);
                door_box(paint,[x0+0.09,0.13,z+0.02],[x1-0.09,0.85,z+0.10]);
                door_box(MAT_BRASS,[x0+0.16,0.17,z+0.10],[x1-0.16,0.37,z+0.118]);
                door_box(paint,[x0+0.09,0.85,z+0.02],[x0+0.22,transom-0.04,z+0.10]);
                door_box(paint,[x1-0.22,0.85,z+0.02],[x1-0.09,transom-0.04,z+0.10]);
                door_box(MAT_BRASS,[x1-0.18,1.01,z+0.10],[x1-0.145,1.61,z+0.165]);
                door_box(MAT_GLASS,[x0+0.22,0.85,z+0.03],[x1-0.22,transom-0.04,z+0.05]);
                door_box(MAT_GLASS,[x0+0.09,transom+0.04,z+0.03],[x1-0.09,head-0.09,z+0.05]);
            }
            BayKind::StorefrontWindow => {
                let ow=x1-x0;
                let back=z-1.8;
                let lw=(ow*0.34).min((ow-0.44)*0.5-0.02);
                let rw=(ow*0.30).min((ow-0.44)*0.5-0.02);
                for y in [0.78f32,0.97,1.16] {
                    assert!(y+0.18 < h-0.84-0.06);
                    assert_box(&m,MAT_FRAME_METAL,[x0+0.12,y,back+0.08],[x1-0.12,y+0.05,back+0.46]);
                    assert_box(&m,MAT_TRIM,[x0+0.22,y+0.05,back+0.12],[x0+0.22+lw,y+0.18,back+0.38]);
                    assert_box(&m,MAT_HVAC_METAL,[x1-0.22-rw,y+0.05,back+0.12],[x1-0.22,y+0.17,back+0.38]);
                }
            }
            _ => panic!("unexpected ground bay"),
        }
    }
}

#[test]
fn compact_entry_and_display_retain_actual_parts() {
    for h in [2.4, f32::from_bits(2.4f32.to_bits()+1), 2.419, 2.42, 2.421, 2.7, f32::from_bits(3.0f32.to_bits()-1)] {
        for details in [false,true] {
            short_case(h,12.0,3,details);
        }
    }
    short_case(2.4,4.0,1,true);
}

#[test]
fn immediately_below_minimum_is_named_refusal() {
    let mut s = BuildingSpec::preset(BuildingArchetype::Storefront,42);
    s.ground_floor_h=f32::from_bits(2.4f32.to_bits()-1);
    match derive_building_plan(&s) {
        Err(ArchError::InvalidSpec(msg)) => assert!(msg.contains("ground_floor_h") && msg.contains("2.4")),
        x => panic!("expected named minimum refusal, got {x:?}"),
    }
}
