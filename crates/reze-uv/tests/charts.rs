use reze_uv::charts::{charts, pack, quality, ChartOptions};

type Mesh = (Vec<[f32; 3]>, Vec<[u32; 3]>);

/// A grid of quads over (i, j), wrapping in i.
fn grid(around: u32, along: u32, f: impl Fn(f64, f64) -> [f64; 3]) -> Mesh {
    let mut p = Vec::new();
    for j in 0..=along {
        for i in 0..around {
            p.push(f(i as f64 / around as f64, j as f64 / along as f64).map(|x| x as f32));
        }
    }
    let mut t = Vec::new();
    for j in 0..along {
        for i in 0..around {
            let (a, b) = (j * around + i, j * around + (i + 1) % around);
            t.push([a, a + around, b + around]);
            t.push([a, b + around, b]);
        }
    }
    (p, t)
}

fn pipe(around: u32, along: u32) -> Mesh {
    grid(around, along, |u, v| {
        let a = u * std::f64::consts::TAU;
        [0.5 * a.cos(), 2.0 * v, 0.5 * a.sin()]
    })
}

#[test]
fn a_pipe_is_one_straight_strip() {
    let (p, t) = pipe(48, 8);
    let c = charts(&p, &t, &ChartOptions::default());
    assert_eq!(c.len(), 1);
    let [w, h] = c[0].size;
    assert!((w - std::f64::consts::PI).abs() < 0.01 && (h - 2.0).abs() < 1e-3, "{w} x {h}");
    let q = quality(&p, &t, &c);
    assert!(q.stretch_p99 < 1.01, "{q:?}");
    // one cut down the side, nothing else
    assert!((q.seam_m - 2.0).abs() < 0.01, "{q:?}");
}

#[test]
fn a_torus_and_a_cone_stay_low_stretch() {
    let torus = grid(64, 24, |u, v| {
        let (a, b) = (u * std::f64::consts::TAU, -v * std::f64::consts::TAU);
        let r = 0.6 + 0.2 * b.cos();
        [r * a.cos(), 0.2 * b.sin(), r * a.sin()]
    });
    let cone = grid(40, 10, |u, v| {
        let a = u * std::f64::consts::TAU;
        let r = 0.8 - 0.6 * v;
        [r * a.cos(), v, r * a.sin()]
    });
    for (p, t) in [torus, cone] {
        let c = charts(&p, &t, &ChartOptions::default());
        let q = quality(&p, &t, &c);
        assert!(c.len() <= 12 && q.stretch_p99 < 1.35, "{} charts {q:?}", c.len());
    }
}

#[test]
fn packed_boxes_keep_the_padding() {
    let boxes: Vec<[u32; 2]> = (0..600u32).map(|i| [3 + (i * 7919) % 61, 2 + (i * 104729) % 23]).collect();
    for pad in [2, 4, 9] {
        let spots = pack(&boxes, 512, 4, pad).expect("fits four sheets");
        let rect = |i: usize| {
            let (s, [w, h]) = (spots[i], boxes[i]);
            let (w, h) = if s.turned { (h, w) } else { (w, h) };
            (s.sheet, s.x, s.y, s.x + w, s.y + h)
        };
        for i in 0..boxes.len() {
            let a = rect(i);
            assert!(a.1 >= pad / 2 && a.2 >= pad / 2 && a.3 + pad / 2 <= 512 && a.4 + pad / 2 <= 512);
            for j in 0..i {
                let b = rect(j);
                let apart = a.1 >= b.3 + pad || b.1 >= a.3 + pad || a.2 >= b.4 + pad || b.2 >= a.4 + pad;
                assert!(a.0 != b.0 || apart, "boxes {i} and {j} are closer than {pad}");
            }
        }
    }
    assert!(pack(&[[600, 4]], 512, 4, 2).is_none());
}

#[test]
fn a_hundred_thousand_triangles_unwrap_fast() {
    let (p, t) = grid(500, 100, |u, v| {
        let a = u * std::f64::consts::TAU;
        let r = 0.5 + 0.05 * (v * 20.0).sin();
        [r * a.cos(), 3.0 * v, r * a.sin()]
    });
    assert_eq!(t.len(), 100_000);
    // best of five, so a busy PC does not fail it
    let (mut ms, mut c) = (f64::INFINITY, Vec::new());
    for _ in 0..5 {
        let start = std::time::Instant::now();
        c = charts(&p, &t, &ChartOptions::default());
        let boxes: Vec<[u32; 2]> = c.iter().map(|c| c.size.map(|x| (x * 150.0) as u32 + 2)).collect();
        pack(&boxes, 2048, 4, 4).expect("fits");
        ms = ms.min(start.elapsed().as_secs_f64() * 1e3);
    }
    println!("100k triangles: {ms:.0} ms, {} charts, {:?}", c.len(), quality(&p, &t, &c));
    if !cfg!(debug_assertions) {
        assert!(ms < 300.0, "{ms} ms");
    }
}

#[test]
fn m24_reg_sub_millimeter_spun_pin_keeps_nonzero_uv_area_and_pack_resists_u32_overflow() {
    let (p, t) = grid(24, 4, |u, v| {
        let a = u * std::f64::consts::TAU;
        [0.0002 * a.cos(), 0.0004 * v, 0.0002 * a.sin()]
    });
    let c = charts(&p, &t, &ChartOptions::default());
    assert!(!c.is_empty());
    for chart in &c {
        assert!(chart.size[0] > 1e-6 && chart.size[1] > 1e-6, "collapsed chart size: {:?}", chart.size);
        for tri in &chart.uv {
            let area2 = (tri[1][0] - tri[0][0]) * (tri[2][1] - tri[0][1])
                - (tri[2][0] - tri[0][0]) * (tri[1][1] - tri[0][1]);
            assert!(area2.abs() > 1e-12, "zero-area UV triangle in spun pin: {tri:?}");
        }
    }
    let q = quality(&p, &t, &c);
    assert!(q.stretch_p99 < 1.15, "collapsed stretch on small spun pin: {q:?}");

    assert_eq!(pack(&[[u32::MAX, 10]], 4096, 4, 4), None);
    assert_eq!(pack(&[[10, 10]], 4096, 4, u32::MAX), None);
    assert_eq!(pack(&[[10, 10]], 4096, 0, 4), None);
}
