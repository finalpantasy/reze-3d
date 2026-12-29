//! Confirm the complete bilinear footprint for box-filtered mipmaps,
//! including the side that wraps at the original texture boundary.
use super::*;
use crate::Mesh;
use reze_types::{MatId, MaterialDef, MeshId};

fn repeated(size: u32) -> (Model, Vec<Part>) {
    let mut model = Model {
        materials: vec![], textures: BTreeMap::new(), meshes: vec![], nodes: vec![],
        skeletons: vec![], clips: vec![], attached: Default::default(),
    };
    let mut parts = Vec::new();
    for i in 0..2 {
        let id = format!("drawer{i}");
        let n = size as f32;
        let mut data = MeshData::default();
        // The first island is identical, the second has a different chip.
        for [x, y] in [[0.1, 5.5], [11.3, 5.5], [3.1, 15.7],
                       [n-11.3, n-9.5], [n-0.1, n-9.5], [n-7.1, n-0.2]] {
            data.positions.push([x, y, 0.]);
            data.uvs.push([x / n, y / n]);
        }
        data.indices = vec![[0, 1, 2], [3, 4, 5]];
        let [a, b, c] = [0, 1, 2].map(|role| {
            let mut map = Vec::new();
            for y in 0..size {
                for x in 0..size {
                    let chip = i == 1 && x == size - 7 && y == size - 6;
                    map.extend([if chip { 255 } else { role }, (x * 7) as u8, (y * 23) as u8]);
                }
            }
            map
        });
        let encode = |p: &[u8]| reze_tex::png_enc::encode_rgb8_png(size, p).unwrap();
        model.textures.insert(id.clone(), GeneratedTextureMaps {
            size, albedo_png: encode(&a), normal_png: encode(&b), orm_png: encode(&c),
            content_hash: id.clone(), stats: reze_tex::recipes::compute_stats(&a, &b, &c),
        });
        model.materials.push((MatId(i as u64 + 1), MaterialDef {
            id: id.clone(), texture_id: Some(id.clone()), ..Default::default()
        }));
        model.meshes.push(Mesh { id: id.clone(), handle: MeshId(i as u64 + 1), material: Some(id.clone()), data });
        parts.push(Part { mesh: i, material: i, texture: id });
    }
    (model, parts)
}

#[test]
fn bilinear_mips_keep_each_source_block_across_repeat_seams() {
    let size = 64;
    let (mut model, parts) = repeated(size);
    let (before, _) = repeated(size);
    let report = sheet(&mut model, &parts, size).unwrap().expect("expected a smaller sheet");
    assert_eq!(report["shared_islands"], 1);
    assert_eq!(report["box_mip_alignment"], 2);
    let maps = &model.textures["drawer0"];
    let to = maps.size as i32;
    for p in &parts {
        let old = &before.meshes[p.mesh].data;
        let new = &model.meshes[p.mesh].data;
        let src = pictures(&before.textures[&p.texture]);
        for (a, b) in src.into_iter().zip(pictures(maps)) {
            let a = Image::decode(a).unwrap();
            let b = Image::decode(b).unwrap();
            for (&u, &v) in old.uvs.iter().zip(&new.uvs) {
                let at = u.map(|x| x * size as f32);
                let shift = [0, 1].map(|k| (v[k] * to as f32 - at[k]).round() as i32);
                for width in [1, 2, 4] {
                    let lo = at.map(|x| (x / width as f32 - 0.5).floor() as i32 * width);
                    assert_eq!(to % width, 0);
                    assert_eq!(shift.map(|d| d % width), [0; 2], "mip {width} displaced at {u:?}");
                    for y in lo[1]..lo[1]+2*width {
                        for x in lo[0]..lo[0]+2*width {
                            let (dx, dy) = (x + shift[0], y + shift[1]);
                            assert!((0..to).contains(&dx) && (0..to).contains(&dy));
                            let n = size as i32;
                            let i = (y.rem_euclid(n)*n + x.rem_euclid(n)) as usize * 3;
                            let j = (dy*to + dx) as usize * 3;
                            assert_eq!(a.rgb[i..i+3], b.rgb[j..j+3]);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn incompatible_repeat_period_keeps_the_source_maps() {
    let (mut model, parts) = repeated(66);
    assert!(sheet(&mut model, &parts, 66).unwrap().is_none());
    assert_eq!(model.textures.len(), 2);
}

#[test]
fn spare_room_preserves_the_next_box_across_the_wrap() {
    let (mut model, parts) = repeated(128);
    for mesh in &mut model.meshes {
        // A tall, narrow patch leaves space on the sheet. Its usual two-pixel
        // margin starts at -4 but the next mip also reads columns -8 to -5.
        mesh.data.uvs[2][1] = 77.1 / 128.;
    }
    let original = model.meshes[0].data.uvs[0];
    let src = pictures(&model.textures["drawer0"]).map(|p| Image::decode(p).unwrap());
    let report = sheet(&mut model, &parts, 128).unwrap().unwrap();
    assert_eq!(report["box_mip_alignment"], 2);
    let maps = &model.textures["drawer0"];
    assert_eq!(maps.size, 80);
    let uv = model.meshes[0].data.uvs[0];
    let [dx, dy] = [0, 1].map(|k| (uv[k] * 80. - original[k] * 128.).round() as i32);
    assert_eq!([dx % 8, dy % 8], [0, 0]);
    for (a, b) in src.iter().zip(pictures(maps)) {
        let b = Image::decode(b).unwrap();
        for y in 0..16 {
            for x in -8..8 {
                let i = (y * 128 + (x + 128) % 128) as usize * 3;
                let j = ((y + dy) * 80 + x + dx) as usize * 3;
                assert_eq!(a.rgb[i..i+3], b.rgb[j..j+3]);
            }
        }
    }
}

#[test]
fn mismatched_repeats_or_large_borders_keep_the_tight_layout() {
    let images = [0, 1, 2].map(|_| Image {
        w: 32, h: 32, size: 32, rgb: vec![48; 32 * 32 * 3],
    });
    let mut b = packing::Borders::default();
    assert!(b.record(0, &images, [-4, 4], [16, 16], 8));
    assert!(b.record(0, &images, [12, 4], [16, 16], 8));
    assert!(!b.record(0, &images, [0, 4], [16, 16], 8));
    // Even if all the repeated origins agree, the 24x24 footprint would
    // cost too much compared with the original 16x16.
    let patch = Patch::new(&images, [-4, 4], [16, 16]);
    let (edge, spots, _) = packing::render(vec![patch], Some(b), 4, 6 * 32 * 32).unwrap();
    assert_eq!(edge, 16);
    assert_eq!([spots[0].x, spots[0].y], [0, 0]);
}

#[test]
fn next_grid_only_spends_pixels_up_to_half_the_original() {
    let images = [0, 1, 2].map(|_| Image {
        w: 256, h: 256, size: 256, rgb: vec![48; 256 * 256 * 3],
    });
    // 204 to 208 fits the 4% allowance. The source count sets a tighter
    // limit in the second case, so retain the original sheet and origin.
    let half = 6 * 208 * 208;
    for (before, expected) in [(half, (208, 4)), (half - 1, (204, 0))] {
        let mut b = packing::Borders::default();
        let origin = [-4, 0];
        let wh = [16, 204];
        assert!(b.record(0, &images, origin, wh, 8));
        let patch = Patch::new(&images, origin, wh);
        let (edge, spots, _) = packing::render(vec![patch], Some(b), 4, before).unwrap();
        assert_eq!((edge, spots[0].x), expected);
    }
}
