//! Cards opened at the same time from many threads are all found.
use reze_view::gpu::Gpu;

#[test]
fn many_at_once_all_find_the_card() {
    if std::env::var_os("REZE_NO_CARD").is_some() {
        return;
    }
    let bad: Vec<String> = std::thread::scope(|s| {
        let all: Vec<_> = (0..8).map(|_| s.spawn(|| (0..4).filter_map(|_| Gpu::start(None).err()).collect::<Vec<_>>())).collect();
        all.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    assert!(bad.is_empty(), "{} of 32: {}", bad.len(), bad[0]);
}
