use super::*;

fn sheet(z: f64) -> [DVec3; 3] {
    let a = DVec3::Z * z;
    [a, a + DVec3::X, a + DVec3::Y]
}

fn right_first(tree: &Tree, i: usize, order: &mut Vec<u32>) {
    let node = &tree.nodes[i];
    if node.count == 0 {
        right_first(tree, node.first as usize, order);
        right_first(tree, i + 1, order);
    } else {
        for k in node.first..node.first + node.count {
            order.push(tree.tris[k as usize].1);
        }
    }
}

#[test]
fn empty_and_coincident_faces_keep_their_order_and_nearest_ties() {
    let p = DVec3::new(0.25, 0.5, 0.0);
    let empty = Tree::new(Vec::new());
    assert!(!empty.blocked(p, DVec3::Z, 1.0));
    assert!(empty.nearest(p).is_none());
    for count in [1, 4, 5, 8, 9, 17, 4097] {
        let tree = Tree::new(vec![sheet(1.0); count]);
        let mut want = Vec::new();
        right_first(&tree, 0, &mut want);
        let mut seen = Vec::new();
        tree.ray(p, DVec3::Z, 1.0, |h| {
            assert_eq!([h.t, h.u, h.v].map(f64::to_bits), [1.0, 0.25, 0.5].map(f64::to_bits));
            seen.push(h.tri);
            h.t
        });
        assert_eq!(seen.len(), count);
        assert_eq!(seen, want);
        let closest = tree.nearest(p).unwrap();
        assert_eq!(closest.tri, want[0]);
        assert_eq!([closest.t, closest.u, closest.v], [1.0, 0.25, 0.5]);
        let mut first = Vec::new();
        tree.ray(p, DVec3::Z, 1.0, |h| { first.push(h.tri); -1.0 });
        assert_eq!(first, [want[0]]);
    }
}

#[test]
fn ray_limit_is_inclusive_and_can_shrink_to_negative_zero() {
    let tree = Tree::new((0..19).map(|i| sheet(i as f64)).collect());
    let p = DVec3::new(0.25, 0.25, -1.0);
    assert!(!tree.blocked(p, DVec3::Z, 1.0f64.next_down()));
    assert!(tree.blocked(p, DVec3::Z, 1.0));
    assert!(!tree.blocked(p, DVec3::NEG_Z, 100.0));
    let mut best = f64::INFINITY;
    tree.ray(p, DVec3::Z, best, |h| {
        assert!(h.t <= best);
        best = h.t;
        best
    });
    assert_eq!(best, 1.0);
    let tree = Tree::new(vec![sheet(0.0); 9]);
    let mut hits = 0;
    tree.ray(p + DVec3::Z, DVec3::Z, 1.0, |h| {
        assert_eq!(h.t, 0.0);
        hits += 1;
        -0.0
    });
    assert_eq!(hits, 9);
}

#[test]
fn pending_fits_the_longest_possible_split_path() {
    let mut todo = Pending::root();
    let mut count = usize::MAX;
    let mut depth = 0;
    while count > 4 {
        assert_eq!(todo.pop(), Some(0));
        depth += 1;
        todo.branch(depth, 0);
        count = count.div_ceil(2);
    }
    assert_eq!(todo.pop(), Some(0));
    for sibling in (1..=depth).rev() {
        assert_eq!(todo.pop(), Some(sibling));
    }
    assert_eq!(todo.pop(), None);
}

fn compare_visibility(tree: &Tree, o: DVec3, d: DVec3, far: f64) {
    let expected = tree.blocked(o, d, far);
    let got = tree.count_blocked(o, far, std::iter::repeat_n(d, 40));
    assert_eq!(got, 40 * expected as u32, "o={o:?}, d={d:?}, far={far:?}");
}

#[test]
fn shared_origin_keeps_leaf_slabs_edges_and_inclusive_limits() {
    let mut tris: Vec<_> = (-32..=32).map(|i| sheet(i as f64 * 0.25)).collect();
    tris.push([DVec3::ZERO, DVec3::X * 1e-15, DVec3::Y]);
    let tree = Tree::new(tris);
    for o in [DVec3::ZERO, DVec3::new(0.5, 0.5, -1.0), DVec3::new(0.0, 1.0, -1e-10),
              DVec3::new(-1e-7, -1e-7, -0.25), DVec3::new(-0.25, -0.25, -8.25)] {
        for d in [DVec3::ONE, -DVec3::ONE, DVec3::new(0.5, -0.5, 1.0),
                  DVec3::new(1e-14, -1e-14, -1.0), DVec3::new(0.5, 0.5, 1e-15)] {
            for far in [0.0, 1e-10, 1e-9, 0.25f64.next_down(), 0.25, 0.25f64.next_up(), 9.0] {
                compare_visibility(&tree, o, d, far);
            }
        }
    }
}

#[test]
fn shared_origin_handles_overflow_and_exceptional_rays() {
    let o = DVec3::new(0.25, 0.25, 0.0);
    let mut invalid = sheet(0.5);
    invalid[1].x = f64::NAN;
    for tree in [Tree::new(Vec::new()), Tree::new(vec![sheet(1.0); 7]),
                 Tree::new(vec![invalid, sheet(1.0)]), Tree::new(vec![sheet(1.0); 513])] {
        for d in [DVec3::Z, DVec3::new(-0.0, 0.125, 1.0), DVec3::new(0.125, 0.125, 2.0),
                  DVec3::new(f64::from_bits(1), 0.1, 1.0), DVec3::NAN, DVec3::INFINITY,
                  DVec3::new(0.125, 0.125, 1.0)] {
            for far in [-1.0, -0.0, 0.5, 1.0, f64::NAN, f64::INFINITY] {
                compare_visibility(&tree, o, d, far);
            }
            compare_visibility(&tree, DVec3::NAN, d, 1.0);
        }
    }
}

#[test]
fn shared_origin_matches_separate_rays_across_scales() {
    let mut seed = 42u64;
    let mut point = || DVec3::from(std::array::from_fn(|_| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 11) as f64 / (1u64 << 52) as f64 - 1.0
    }));
    for scale in [1e-6, 1.0, 1e7] {
        let tree = Tree::new((0..177).map(|_| {
            let a = point() * scale;
            [a, a + point() * scale * 0.2, a + point() * scale * 0.2]
        }).collect());
        for _ in 0..48 {
            let o = point() * scale;
            let far = point().x.abs() * scale;
            let dirs: [DVec3; 48] = std::array::from_fn(|_| point().normalize());
            for &d in &dirs[..40] {
                compare_visibility(&tree, o, d, far);
            }
            for count in [0, 1, 40, 48] {
                let rays = dirs[..count].iter().copied();
                let expected = rays.clone().filter(|&d| tree.blocked(o, d, far)).count();
                assert_eq!(tree.count_blocked(o, far, rays) as usize, expected);
            }
        }
    }
}
