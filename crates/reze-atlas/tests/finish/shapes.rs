//! Exercise the real painter, including dilated outline pixels. Two
//! complementary polygons need two bounding boxes but only one sheet.
use super::{finish, AtlasOptions, MatId, MaterialDef, Mesh, MeshData, MeshId, Model, NodeDef, PartId, Plan};

pub(super) fn pair(square: bool, pad: u32, density: f64) -> (Model, Plan) {
    let mut m = Model {
        materials: vec![], textures: Default::default(), meshes: vec![], nodes: vec![],
        skeletons: vec![], clips: vec![], attached: Default::default(),
    };
    for (i, color) in [[1., 0., 0., 1.], [0., 0., 1., 1.]].into_iter().enumerate() {
        let id = format!("face{i}");
        let handle = i as u64 + 1;
        let mut data = MeshData::default();
        let corners = if square {
            vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]]
        } else {
            vec![[0., 0.], [1., 0.], [1., 0.0625], [0.0625, 1.], [0., 1.]]
        };
        for p in corners {
            let [x, y] = if i == 0 { p } else { p.map(|v| 1.0 - v) };
            data.positions.push([x + 2. * i as f32, y, 0.]);
            data.normals.push([0., 0., 1.]);
            data.uvs.push([x, y]);
        }
        data.indices = (2..data.positions.len() as u32).map(|j| [0, j - 1, j]).collect();
        m.materials.push((MatId(handle), MaterialDef { id: id.clone(), base_color: color, ..Default::default() }));
        m.meshes.push(Mesh { id: id.clone(), handle: MeshId(handle), material: Some(id.clone()), data });
        m.nodes.push(NodeDef {
            id: id.clone(), handle: PartId(handle), mesh_id: Some(id), parent: None,
            pivot: [0.; 3], translation: [0.; 3], rotation: [0., 0., 0., 1.], scale: [1.; 3],
            material_override: None, skin_id: None,
        });
    }
    let atlas = AtlasOptions { size: 128, count: 2, density, even: true, pad, ..Default::default() };
    (m, Plan { atlas: Some(atlas), ..Default::default() })
}

#[test]
fn complementary_colors_fit_one_sheet_at_full_density() {
    for pad in [4, 5] {
        let (mut m, plan) = pair(false, pad, 88.);
        let report = finish(&mut m, &plan).unwrap();
        assert_eq!(report["sheets"], 1, "{report}");
        assert_eq!(report["px_per_m"], 88.);
        assert_eq!(report["fill_percent"], 53.0);
        let sheet = &m.textures["atlas0"];
        let mut r = png::Decoder::new(std::io::Cursor::new(&sheet.albedo_png)).read_info().unwrap();
        let mut rgb = vec![0; r.output_buffer_size().unwrap()];
        r.next_frame(&mut rgb).unwrap();
        let mut checked = [0; 2];
        for d in m.meshes.iter().map(|m| &m.data) {
            d.validate().unwrap();
            for (&[x, y, _], &[u, v]) in d.positions.iter().zip(&d.uvs) {
                let side = (x >= 2.) as usize;
                let expected = [[255, 0, 0], [0, 0, 255]][side];
                // Corners and a two-pixel cross into the gutter must stay
                // the same color, even where the patch boxes overlap.
                for (du, dv) in [(0, 0), (-2, 0), (2, 0), (0, -2), (0, 2)] {
                    let col = (128. * u) as i32 + du;
                    let row = (128. * v) as i32 + dv;
                    assert!((0..128).contains(&col) && (0..128).contains(&row));
                    let at = 3 * (row * 128 + col) as usize;
                    assert_eq!(rgb[at..at + 3], expected, "pad {pad}, {x} {y}");
                    checked[side] += 1;
                }
            }
        }
        assert_eq!(checked, [25, 25]);
    }
}

#[test]
fn clipped_squares_keep_the_box_layout_and_report_real_fill() {
    let (mut m, plan) = pair(true, 4, 200.);
    let report = finish(&mut m, &plan).unwrap();
    assert_eq!(report["sheets"], 2);
    // 120 px box measured between texel centers, hence 119 × 119.
    assert_eq!(report["fill_percent"], 86.4, "{report}");
}
