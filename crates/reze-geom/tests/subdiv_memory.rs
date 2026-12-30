//! Exercise the smooth job in mesh_race with one third the segments per axis.
//! Track live heap bytes in this test binary, independent of allocator caching.
use reze_geom::{eval_geom_op, subdiv::eval_subdiv};
use reze_ops::GeomOp;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

struct Meter;
#[global_allocator]
static HEAP: Meter = Meter;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: Every allocation and deallocation uses System with the original
// pointer and layout. The counters neither allocate nor change the memory.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let now = LIVE.fetch_add(layout.size(), Relaxed) + layout.size();
            PEAK.fetch_max(now, Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(ptr, layout) };
    }
}

#[test]
fn smoothing_does_not_keep_several_copies_of_the_triangle_corners() {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap();
    pool.install(|| {
        let op = GeomOp::Box {
            w: 2.0.into(),
            h: 2.0.into(),
            d: 2.0.into(),
            segs: [8; 3],
        };
        let (base, _) = eval_geom_op(&op, true).unwrap();
        let live = LIVE.load(Relaxed);
        PEAK.store(live, Relaxed);
        let m = eval_subdiv(&base, 4, &[], false).unwrap();
        let extra = PEAK.load(Relaxed).saturating_sub(live);
        assert_eq!(m.indices.len(), 196_608);
        assert_eq!(m.positions.len(), 99_330);
        assert!((m.signed_volume() - 7.8800641175).abs() < 1e-5);
        eprintln!(
            "smoothing peak {extra} bytes for {} triangles",
            m.indices.len()
        );
        assert!(
            extra < 112 * m.indices.len(),
            "smoothing used {extra} heap bytes"
        );
        m.validate().unwrap();
    });
}
