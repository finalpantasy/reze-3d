//! A photo becomes a surface that the scripts beside it find by name.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const N: usize = 800;

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("reze-photo-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("library/wall")).unwrap();
        let f = Folder(dir);
        std::fs::write(f.0.join("library/wall/color.png"), picture([40, 90, 200], 60)).unwrap();
        std::fs::write(
            f.0.join("library/manifest.json"),
            r#"{"materials":[{"name":"wall","word":"rock","size_m":[2,2],"px":512,"licence":"CC0","maps":{"color":"color.png"}}]}"#,
        )
        .unwrap();
        std::fs::write(f.0.join("red.png"), picture([170, 70, 50], 60)).unwrap();
        std::fs::write(f.0.join("green.png"), picture([60, 150, 60], 60)).unwrap();
        f
    }

    fn run(&self, args: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_reze"))
            .current_dir(&self.0)
            .env("REZE_SCANS", self.0.join("library"))
            .env("REZE_CACHE_DIR", self.0.join("cache"))
            .args(args.split(' '))
            .output()
            .unwrap()
    }

    fn works(&self, args: &str) -> String {
        let o = self.run(args);
        assert!(o.status.success(), "{args}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    }

    fn fails(&self, args: &str) -> String {
        let o = self.run(args);
        assert!(!o.status.success(), "{args} worked");
        String::from_utf8(o.stderr).unwrap()
    }

    /// The model of a script that lays `name` on a box, through the cache.
    fn model(&self, name: &str) -> Vec<u8> {
        std::fs::write(self.0.join("a.rz"), format!("show box(1m, 1m, 1m) |> scan(\"{name}\")\n")).unwrap();
        self.works("make a.rz -o a.glb --cache cache");
        std::fs::read(self.0.join("a.glb")).unwrap()
    }

    fn file(&self, at: &str) -> Vec<u8> {
        std::fs::read(self.0.join(at)).unwrap()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Blocks with joints, darker to one side, cut off in the middle of a block.
fn picture(tone: [u8; 3], step: usize) -> Vec<u8> {
    let rgb: Vec<u8> = (0..N * N)
        .flat_map(|i| {
            let (x, y) = (i % N, i / N);
            let light = 0.6 + 0.4 * x as f32 / N as f32;
            let grain = 0.9 + 0.1 * ((x * 7919 + y * 104_729) % 97) as f32 / 97.0;
            let joint = (x + 23) % step < 5 || (y + 11) % step < 5;
            (if joint { [190, 185, 175] } else { tone }).map(|c| (f32::from(c) * light * grain) as u8)
        })
        .collect();
    reze_tex::png_enc::encode_rgb8_png(N as u32, &rgb).unwrap()
}

fn holds(glb: &[u8], part: &[u8]) -> bool {
    glb.windows(part.len()).any(|w| w == part)
}

#[test]
fn a_photo_is_found_by_name_and_a_new_one_is_noticed() {
    let f = Folder::new("found");
    let said = f.works("photo-scan red.png --name my_brick --size 160cm");
    assert!(said.contains("|> scan(\"my_brick\")"), "{said}");
    let list: serde_json::Value = serde_json::from_slice(&f.file("scans/manifest.json")).unwrap();
    let side = list["materials"][0]["size_m"][0].as_f64().unwrap();
    // the blocks are 12 cm apart, so a tile is a whole number of them
    assert!((side / 0.12 - (side / 0.12).round()).abs() < 0.1 && (0.6..1.6).contains(&side), "{side}");

    let red = f.model("my_brick");
    assert!(holds(&red, &f.file("scans/my_brick/color.jpg")));
    assert!(f.works("scans").contains("my_brick") && f.works("scans").contains("wall"));

    // refused, and nothing touched
    let before = f.file("scans/my_brick/color.jpg");
    for name in ["my_brick", "My_Brick"] {
        let e = f.fails(&format!("photo-scan green.png --name {name} --size 160cm"));
        assert!(e.contains("--replace"), "{e}");
    }
    assert!(f.file("scans/my_brick/color.jpg") == before);

    f.works("photo-scan green.png --name my_brick --size 160cm --replace");
    let green = f.model("my_brick");
    assert!(f.file("scans/my_brick/color.jpg") != before);
    assert!(holds(&green, &f.file("scans/my_brick/color.jpg")) && !holds(&green, &before));
}

#[test]
fn the_folder_beside_the_script_comes_before_the_library() {
    let f = Folder::new("order");
    let library = f.model("wall");
    // a name of the library, or one it answers to, is only taken over on purpose
    for name in ["wall", "Walls", "rock"] {
        assert!(f.fails(&format!("photo-scan red.png --name {name} --size 160cm")).contains("of the library"));
    }
    assert!(!Path::new(&f.0.join("scans")).exists());
    f.works("photo-scan red.png --name other --size 160cm");
    assert!(f.model("wall") == library && f.model("rock") == library, "the library changed");

    f.works("photo-scan red.png --name wall --size 160cm --replace");
    let own = f.model("wall");
    assert!(holds(&own, &f.file("scans/wall/color.jpg")) && own != library);
    assert!(f.model("rock") == library);

    // a script elsewhere still gets the library's
    std::fs::create_dir(f.0.join("sub")).unwrap();
    std::fs::write(f.0.join("sub/b.rz"), "show box(1m, 1m, 1m) |> scan(\"wall\")\n").unwrap();
    f.works("make sub/b.rz -o b.glb");
    assert!(!holds(&f.file("b.glb"), &f.file("scans/wall/color.jpg")));
    // and one beside it is found from any folder
    std::fs::write(f.0.join("c.rz"), "show box(1m, 1m, 1m) |> scan(\"other\")\n").unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_reze"))
        .current_dir(f.0.join("sub"))
        .env_remove("REZE_SCANS")
        .args(["make", "../c.rz", "-o", "c.glb"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(holds(&f.file("sub/c.glb"), &f.file("scans/other/color.jpg")));

    // two folders with a surface of the same name, in one model
    f.works("photo-scan green.png --name wall --size 160cm --lib sub/scans --replace");
    std::fs::write(
        f.0.join("d.rz"),
        "use \"sub/b.rz\" as other\nshow box(1m, 1m, 1m) |> scan(\"wall\")\nshow other |> move(2m, 0m, 0m)\n",
    )
    .unwrap();
    f.works("make d.rz -o d.glb");
    let both = f.file("d.glb");
    assert!(holds(&both, &f.file("scans/wall/color.jpg")) && holds(&both, &f.file("sub/scans/wall/color.jpg")));
}
