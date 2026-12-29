use super::*;

#[test]
fn scan_library_roundtrip() -> Result<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("test-{}", std::process::id()));
    fs::create_dir(&dir)?;
    let out = dir.join("library");
    let input = dir.join("tile.png");
    let normal = dir.join("normal.png");
    write(&input, 16, &[160, 110, 215].repeat(256))?;
    write(&normal, 8, &[128, 128, 255].repeat(64))?;
    let mut args = vec![
        out.display().to_string(),
        "1".into(),
        "4".into(),
        "22".into(),
        input.display().to_string(),
        "--normal".into(),
        normal.display().to_string(),
        "--arm".into(),
        input.display().to_string(),
    ];
    assert!(run(&args).is_err() && !out.exists());
    args[6] = input.display().to_string();
    run(&args)?;
    assert!(run(&args).is_err());
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(out.join("manifest.json"))?)?;
    let mat = &manifest["materials"][0];
    assert_eq!(mat["size_m"], json!([4., 4.]));
    assert_eq!(mat["px"], 64);
    for map in ["color", "normal", "arm"] {
        let path = out
            .join(mat["name"].as_str().unwrap())
            .join(mat["maps"][map].as_str().unwrap());
        assert_eq!(read(path.to_str().unwrap(), 2)?.0, 64);
        fs::remove_file(path)?;
    }
    fs::remove_file(out.join("manifest.json"))?;
    fs::remove_dir(out.join("ground"))?;
    fs::remove_dir(out)?;
    fs::remove_file(input)?;
    fs::remove_file(normal)?;
    fs::remove_dir(dir)?;
    Ok(())
}
