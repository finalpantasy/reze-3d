//! A brick scan goes onto a house course by course, on every way out, the same each time, and
//! never from an old cache. The scan is drawn here, so no library is needed.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

const HOUSE: &str = "let door = box(1m,2m,1m) |> move(0m,1m,1m)
show box(4m,3m,2m) |> move(0m,1.5m,0m) |> cut(door) |> scan(\"drawn\")
";

/// A folder with a library of one scan: 8 courses of 4 bricks on 2 m, half a brick over every
/// other course.
fn folder(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("brick_courses_{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("scans/drawn")).unwrap();
    draw(&dir, 64);
    std::fs::write(
        dir.join("scans/manifest.json"),
        r#"{"materials":[{"name":"drawn","word":"brick","size_m":[2,2],"px":512,
            "maps":{"color":"color.png","height":"height.png"}}]}"#,
    )
    .unwrap();
    dir
}

fn draw(dir: &Path, course: usize) {
    let n = 512;
    let mortar = |i: usize| {
        let (x, y) = (i % n, i / n);
        y % course < 8 || (x + (y / course) % 2 * 64) % 128 < 8
    };
    let picture = |brick: [u8; 3], joint: [u8; 3]| {
        let rgb: Vec<u8> = (0..n * n).flat_map(|i| if mortar(i) { joint } else { brick }).collect();
        reze_tex::png_enc::encode_rgb8_png(n as u32, &rgb).unwrap()
    };
    std::fs::write(dir.join("scans/drawn/color.png"), picture([150, 60, 40], [170, 165, 155])).unwrap();
    std::fs::write(dir.join("scans/drawn/height.png"), picture([200; 3], [30; 3])).unwrap();
}

fn make(dir: &Path, script: &str, more: &[&str]) -> (Value, Vec<u8>) {
    std::fs::write(dir.join("a.rz"), script).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_reze"))
        .current_dir(dir)
        .env("REZE_SCANS", dir.join("scans"))
        .args(["make", "a.rz", "-o", "a.glb"])
        .args(more)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    (serde_json::from_slice(&o.stdout).unwrap(), std::fs::read(dir.join("a.glb")).unwrap())
}

fn header(glb: &[u8]) -> Value {
    let len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    serde_json::from_slice(&glb[20..20 + len]).unwrap()
}

fn triangles(glb: &[u8]) -> u64 {
    let doc = header(glb);
    let parts = doc["meshes"].as_array().unwrap().iter().flat_map(|m| m["primitives"].as_array().unwrap());
    parts.map(|p| doc["accessors"][p["indices"].as_u64().unwrap() as usize]["count"].as_u64().unwrap() / 3).sum()
}

#[test]
fn a_house_is_laid_the_same_each_time_and_never_from_an_old_cache() {
    let dir = folder("same");
    let (stats, first) = make(&dir, HOUSE, &["--no-cache"]);
    // 12 courses round 4 walls, not a dozen plain faces, and the count that is told is the true one
    assert!(triangles(&first) > 300, "{}", triangles(&first));
    assert_eq!(stats["total_triangles"].as_u64().unwrap(), triangles(&first));
    assert_eq!(stats["check"]["errors"], 0, "{stats}");
    assert!(first == make(&dir, HOUSE, &["--no-cache"]).1, "a second run differs");
    for run in ["filling", "using"] {
        assert!(first == make(&dir, HOUSE, &["--cache", "kept"]).1, "{run} the cache differs");
    }
    // the same names, other bricks
    draw(&dir, 128);
    let changed = make(&dir, HOUSE, &["--cache", "kept"]).1;
    assert!(changed == make(&dir, HOUSE, &["--no-cache"]).1, "the old courses were used");
    assert!(changed != first);
}

#[test]
fn lighter_levels_and_a_turned_wall_are_right_too() {
    let dir = folder("ways");
    let plain = "show box(4m,3m,30cm) |> scan(\"drawn\") |> rotate_z(90deg)\n";
    assert_eq!(triangles(&make(&dir, plain, &["--no-cache"]).1), 12, "a wall turned on its end keeps its mapping");
    let round = HOUSE.replace(" |> cut(door)", " |> bevel(1cm, 6) |> cut(door)");
    let one = triangles(&make(&dir, &round, &["--no-cache"]).1);
    assert!(triangles(&make(&dir, &round, &["--no-cache", "--lods", "2"]).1) > one + 300);
}

#[test]
fn relief_can_be_turned_down_with_or_without_its_name() {
    let dir = folder("relief");
    let wall = |more: &str| make(&dir, &format!("show box(1m,1m,1m) |> scan(\"drawn\"{more})\n"), &["--no-cache"]).1;
    let scanned = wall("");
    let half = wall(", relief: 0.5");
    assert!(half == wall(", \"\", 0.5"));
    assert!(half != scanned);
    assert!(header(&half)["materials"][0]["name"].to_string().contains("relief50"), "{}", header(&half)["materials"]);
}

#[test]
fn a_wall_stays_flat_when_its_courses_would_pass_the_triangle_target() {
    let dir = folder("target");
    let (stats, few) = make(&dir, HOUSE, &["--no-cache", "--max-triangles", "200"]);
    assert!(triangles(&few) <= 200, "{}", triangles(&few));
    assert_eq!(stats["total_triangles"].as_u64(), Some(triangles(&few)));
    let (_, room) = make(&dir, HOUSE, &["--no-cache", "--max-triangles", "20000"]);
    assert!(triangles(&room) > 200 && triangles(&room) <= 20000, "{}", triangles(&room));
}
