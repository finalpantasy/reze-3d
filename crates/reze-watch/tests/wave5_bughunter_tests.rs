use reze_watch::compiler::{validate_crate_name, KernelBackend, LinkerKind};
use reze_watch::salsa::{
    normalize_rust_source, pe_deterministic_abi_sha256, EarlyCutoffStage, SalsaWatchMemo,
    SourceCheckResult,
};
use reze_watch::watcher::FileWatcher;
use std::path::Path;

#[test]
fn probe_watch_salsa_normalizer_pe_hash_and_cli_parsers() {
    // 1. Nested block comments, unterminated block comments, escaped quotes, UTF-8, raw strings, lifetimes
    let nested = normalize_rust_source("let a = /* outer /* inner */ still */ 1;");
    assert_eq!(nested, "let a=1;");

    let unterminated = normalize_rust_source("let a = 1; /* never closed");
    assert_eq!(unterminated, "let a=1;");

    let utf8_str = normalize_rust_source("const S: &str = \"🔥\\\\é // keep\"; // drop");
    assert!(utf8_str.contains("🔥\\\\é // keep"));
    assert!(!utf8_str.contains("drop"));

    let raw_str = normalize_rust_source("const R: &str = r#\"/* keep */\"#; /* drop */");
    assert!(raw_str.contains("/* keep */"));
    assert!(!raw_str.contains("drop"));

    let lifetime_and_char = normalize_rust_source("fn f<'a, 'b>(_: &'a str, _: &'b str) -> char { '\\'' }");
    assert!(lifetime_and_char.contains("'a"));
    assert!(lifetime_and_char.contains("'b"));
    assert!(lifetime_and_char.contains("'\\''"));

    // 2. PE deterministic hash on truncated, non-PE, and corrupt e_lfanew header (no panic/OOB)
    let _ = pe_deterministic_abi_sha256(&[]);
    let _ = pe_deterministic_abi_sha256(b"MZ");
    let mut bad_pe = vec![0u8; 128];
    bad_pe[0..2].copy_from_slice(b"MZ");
    bad_pe[0x3c..0x40].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
    let _ = pe_deterministic_abi_sha256(&bad_pe);

    // 3. SalsaWatchMemo multi-stage early cutoffs & non-UTF8 fallback
    let mut memo = SalsaWatchMemo::new();
    let SourceCheckResult::Changed {
        raw_sha256,
        normalized_sha256,
    } = memo.check_source(&[0xFF, 0xFE, 0x00])
    else {
        panic!("expected Changed on first non-utf8 source");
    };
    memo.commit_source(raw_sha256, normalized_sha256);
    assert_eq!(
        memo.check_source(&[0xFF, 0xFE, 0x00]),
        SourceCheckResult::EarlyCutoff(EarlyCutoffStage::RawSourceUnchanged)
    );
    assert!(!memo.check_compiled("abc", None));
    memo.commit_compiled("abc".into(), Some(42));
    assert!(memo.check_compiled("abc", Some(42)));
    assert!(!memo.check_compiled("abc", None));
    assert!(!memo.check_compiled("abc", Some(43)));

    // 4. Parser validation errors
    assert!(validate_crate_name("unknown-crate").is_err());
    assert!(KernelBackend::parse("unknown").is_err());
    assert!(LinkerKind::parse("unknown").is_err());
    let root = std::env::temp_dir().join(format!(
        "reze_watch_missing_parent_{}_{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    assert!(!root.exists());
    assert!(FileWatcher::start(&root.join("k.rs")).is_err());
    std::fs::create_dir(&root).unwrap();
    // A file may be created later, but its containing directory must exist.
    let file = root.join("new.rs");
    let watcher = FileWatcher::start(&file).expect("watch filename in existing directory");
    std::fs::write(&file, b"const K: u32 = 1;").unwrap();
    let event = watcher.wait_event(
        std::time::Duration::from_secs(5), std::time::Duration::ZERO
    ).expect("file creation watch event");
    assert_eq!(event.path.file_name(), file.file_name());
    drop(watcher);
    let not_a_dir = root.join("ordinary_file");
    std::fs::write(&not_a_dir, b"not a directory").unwrap();
    assert!(FileWatcher::start(&not_a_dir.join("k.rs")).is_err());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn bug_repro_watch_salsa_normalizer_merges_invalid_float_exponent_whitespace() {
    // `1.0e + 2` is invalid Rust syntax; `1.0e+2` is a valid float literal.
    // Normalizer drops space between Word("1.0e") and Op("+"), equating broken & valid code!
    let valid = "const X: f64 = 1.0e+2;";
    let broken = "const X: f64 = 1.0e + 2;";
    assert_ne!(
        normalize_rust_source(valid),
        normalize_rust_source(broken),
        "BUG BH-WATCH-1: normalize_rust_source equates invalid `1.0e + 2` with `1.0e+2`"
    );
}

#[test]
fn bug_repro_watcher_relative_single_filename_fails_with_empty_parent() {
    // Path::new("lib.rs").parent() is Some(Path::new("")), which fails CreateFileW("")!
    let res = FileWatcher::start(Path::new("Cargo.toml"));
    assert!(
        res.is_ok(),
        "BUG BH-WATCH-2: FileWatcher::start failed on relative single-component path: {:?}",
        res.err()
    );
}
