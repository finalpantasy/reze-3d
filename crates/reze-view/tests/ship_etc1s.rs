//! KTX2 files from reze_ktx::encode_rgba_to_ktx2, ETC1S, Color defaults.
//! RGB = (230 left or 20 right, 40 top or 185 bottom, 64), alpha =
//! 58 in the left half of the alpha and odd fixtures and 255 elsewhere.
use reze_view::{
    gltf::Doc,
    model::Limits,
    texture::{load_all, Form, Role, Texture},
};
use serde_json::json;
use std::path::Path;

fn read(b: &[u8], edge: u32, budget: u64) -> Result<(Texture, Vec<String>), String> {
    let mut text = json!({
        "asset":{"version":"2.0"}, "buffers":[{"byteLength":b.len()}],
        "bufferViews":[{"buffer":0,"byteLength":b.len()}],
        "images":[{"mimeType":"image/ktx2","bufferView":0}]
    })
    .to_string();
    while text.len() % 4 != 0 {
        text.push(' ');
    }
    let n = b.len().next_multiple_of(4);
    let mut glb = b"glTF".to_vec();
    for word in [
        2,
        (28 + text.len() + n) as u32,
        text.len() as u32,
        0x4e4f534a,
    ] {
        glb.extend(word.to_le_bytes());
    }
    glb.extend(text.bytes());
    glb.extend((n as u32).to_le_bytes());
    glb.extend(0x004e4942u32.to_le_bytes());
    glb.extend(b);
    glb.resize(glb.len() + n - b.len(), 0);
    let dir = Path::new("");
    let doc = Doc::parse(glb, dir)?;
    let limits = Limits {
        texture_pixels: edge,
        texture_bytes: budget,
        model_bytes: u64::MAX,
    };
    let (mut textures, notes) = load_all(&doc, dir, &[(0, Role::Color)], limits)?;
    Ok((textures.remove(0), notes))
}

#[test]
fn ship_etc1s_keeps_the_image_alpha_and_mip_chain() {
    // Corner bytes cross-checked with the independent KTX2 decoder in Three.js.
    for (b, w, h, first) in [
        (
            include_bytes!("fixtures/ship-rgb.ktx2").as_slice(),
            16,
            16,
            [230, 40, 65, 255],
        ),
        (
            include_bytes!("fixtures/ship-alpha.ktx2").as_slice(),
            8,
            8,
            [230, 40, 65, 58],
        ),
        (
            include_bytes!("fixtures/ship-odd.ktx2").as_slice(),
            7,
            5,
            [141, 75, 25, 59],
        ),
    ] {
        let (t, notes) = read(b, 64, 1 << 20).unwrap();
        assert_eq!(
            (t.width, t.height, t.role),
            (w, h, Role::Color),
            "{notes:?}"
        );
        assert_eq!(t.form, Form::Rgba8);
        assert_eq!(t.levels.len(), (w.ilog2() + 1) as usize);
        let top = &t.levels[0];
        assert_eq!(top[..4], first);
        assert_eq!(top[top.len() - 4..], [20, 185, 61, 255]);
        for (k, level) in t.levels.iter().enumerate() {
            assert_eq!(
                level.len(),
                (4 * (w >> k).max(1) * (h >> k).max(1)) as usize
            );
        }
    }
}

#[test]
fn etc1s_budget_selects_existing_levels_and_reports_the_reduction() {
    let b = include_bytes!("fixtures/ship-large.ktx2");
    let (all, _) = read(b, 128, 1 << 20).unwrap();
    assert_eq!((all.width, all.height), (128, 64));
    let budget = all.bytes() - all.levels[0].len() as u64;
    let (capped, notes) = read(b, 64, 1 << 20).unwrap();
    assert_eq!(capped.levels, all.levels[1..]);
    assert!(notes[0].contains("cap-reduction"));
    let (limited, notes) = read(b, 128, budget).unwrap();
    assert_eq!(limited.levels, capped.levels);
    assert!(notes[0].contains("budget-shrink"));
    assert!(read(b, 128, budget - 1).is_err());
}
