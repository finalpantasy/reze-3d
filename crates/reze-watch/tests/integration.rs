use reze_watch::compiler::{resolve_proto_dir, KernelBackend, LinkerKind, WatchCompilerConfig};
use reze_watch::pipeline::WatchPipeline;
use reze_watch::watcher::{FileRestoreGuard, FileWatcher};
use std::fs;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[test]
fn reze_watch_e2e_save_to_frame_and_salsa_early_cutoff() {
    let proto_dir = resolve_proto_dir(None).expect("locate prototype dir");
    let target_dir = proto_dir.join("target");
    let cfg = WatchCompilerConfig {
        proto_dir: proto_dir.clone(),
        target_dir,
        profile: "dev".to_string(),
        crate_name: "reze-micro-kernel".to_string(),
        backend: KernelBackend::native_default(),
        linker: LinkerKind::native_default(),
        no_std: cfg!(windows),
        opt_level: Some(1),
        threads: Some(4),
        strip_symbols: true,
    };

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let tmp_dir = std::env::temp_dir().join(format!("reze_watch_it_{}_{}", std::process::id(), nanos));
    fs::create_dir_all(&tmp_dir).unwrap();
    let frame_path = tmp_dir.join("frame.png");

    let src_path = cfg.kernel_src_path();
    let guard = FileRestoreGuard::new(src_path.clone()).expect("restore guard");
    let orig_src = guard.orig_text().expect("utf8 source");

    let mut pipeline = WatchPipeline::start(cfg, None, frame_path.clone(), 640, 360)
        .expect("WatchPipeline::start");
    let watcher = FileWatcher::start(&src_path).expect("FileWatcher::start");

    // 1. Live code edit -> native OS watcher -> native compiler -> Reload -> 101k deform -> PBR PNG
    let edited_code = orig_src.replace("const LIVE_TWIST_RATE: f32 = 0.35;", "const LIVE_TWIST_RATE: f32 = 0.57;");
    assert_ne!(edited_code, orig_src);
    let t_save = Instant::now();
    guard.write_str(&edited_code).expect("write mutated lib.rs");
    let ev1 = watcher
        .wait_event(Duration::from_secs(5), Duration::from_millis(0))
        .expect("watch event 1");
    let rep1 = pipeline
        .process_save(t_save, ev1.detected_at)
        .expect("process_save 1");
    assert!(rep1.early_cutoff.is_none());
    assert!(!rep1.used_fallback);
    assert!(rep1.compile_ms > 0.0);
    let expected_tag = (0.57f32.to_bits() as u64)
        ^ (0.045f32.to_bits() as u64).rotate_left(21)
        ^ (3.00f32.to_bits() as u64).rotate_left(42);
    assert_eq!(rep1.param_tag, Some(expected_tag), "newly edited kernel must be loaded");
    assert_eq!(&fs::read(&frame_path).unwrap()[..8], b"\x89PNG\r\n\x1a\n");
    println!("native first render: {}", serde_json::to_string(&rep1).unwrap());
    assert!(rep1.tri_count >= 100_000);
    assert!(rep1.png_bytes > 4096);
    assert!(frame_path.exists());
    let first_sha = rep1.frame_sha256.clone().unwrap();

    // 2. Comment-only save -> native OS watcher -> Salsa early cutoff (0 compile, 0 render)
    let comment_only = format!("// integration test comment-only save\n{edited_code}");
    let t_save2 = Instant::now();
    guard.write_str(&comment_only).expect("write comment-only lib.rs");
    let ev2 = watcher
        .wait_event(Duration::from_secs(5), Duration::from_millis(0))
        .expect("watch event 2");
    let rep2 = pipeline
        .process_save(t_save2, ev2.detected_at)
        .expect("process_save 2");
    assert_eq!(
        rep2.early_cutoff.as_deref(),
        Some("comment_or_whitespace_only")
    );
    assert_eq!(rep2.compile_ms, 0.0);
    assert_eq!(rep2.render_pbr_ms, 0.0);
    assert_eq!(rep2.frame_sha256.as_deref(), Some(first_sha.as_str()));
    assert_eq!(rep2.param_tag, rep1.param_tag);
    println!("native comment cutoff: {}", serde_json::to_string(&rep2).unwrap());

    // 3. Broken syntax save must fail AND must NOT commit Salsa revision (subsequent comment save still fails)
    let broken_code = orig_src.replace("const LIVE_TWIST_RATE: f32 = 0.35;", "const LIVE_TWIST_RATE: f32 = @@@;");
    let t_save3 = Instant::now();
    guard.write_str(&broken_code).expect("write broken lib.rs");
    let ev3 = watcher
        .wait_event(Duration::from_secs(5), Duration::from_millis(0))
        .expect("watch event 3");
    assert!(
        pipeline.process_save(t_save3, ev3.detected_at).is_err(),
        "broken code must fail compile"
    );

    let broken_comment = format!("// comment on broken code\n{broken_code}");
    let t_save4 = Instant::now();
    guard.write_str(&broken_comment).expect("write broken comment lib.rs");
    let ev4 = watcher
        .wait_event(Duration::from_secs(5), Duration::from_millis(0))
        .expect("watch event 4");
    assert!(
        pipeline.process_save(t_save4, ev4.detected_at).is_err(),
        "comment edit on broken code must NOT early-cutoff"
    );

    // 5. A corrected source must actually compile, reload and render again.
    let corrected_code = orig_src.replace("const LIVE_TWIST_RATE: f32 = 0.35;", "const LIVE_TWIST_RATE: f32 = 0.75;");
    assert_ne!(corrected_code, orig_src);
    let t_save5 = Instant::now();
    guard.write_str(&corrected_code).unwrap();
    let ev5 = watcher.wait_event(Duration::from_secs(5), Duration::ZERO).expect("watch event 5");
    pipeline.reset_sculpt_mesh().expect("reset mesh");
    let rep5 = pipeline.process_save(t_save5, ev5.detected_at).expect("recover after broken source");
    assert!(rep5.early_cutoff.is_none());
    assert!(!rep5.used_fallback);
    assert_eq!(rep5.param_tag, Some((0.75f32.to_bits() as u64)
        ^ (0.045f32.to_bits() as u64).rotate_left(21)
        ^ (3.00f32.to_bits() as u64).rotate_left(42)));
    assert!(rep5.png_bytes > 4096);
    assert_ne!(rep5.frame_sha256.as_deref(), Some(first_sha.as_str()));
    println!("native recovered render: {}", serde_json::to_string(&rep5).unwrap());

    drop(watcher);
    guard.restore().expect("restore original lib.rs");
    let exit_code = pipeline.shutdown().expect("clean daemon shutdown");
    assert_eq!(exit_code, Some(0));
    let _ = fs::remove_dir_all(&tmp_dir);
}
