use reze_tex::{bake_mesh_textures, MeshBakeOptions};
use reze_types::MeshData;

fn triangle() -> MeshData {
    MeshData {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
        indices: vec![[0, 1, 2]],
        normals: vec![[0., 0., 1.]; 3],
        uvs: vec![[0., 0.], [1., 0.], [0., 1.]],
        mat_slots: vec![0],
        closed: false,
        ..Default::default()
    }
}

#[test]
fn adjacent_integer_tiles_have_the_same_baked_pixels() {
    let opts = MeshBakeOptions {
        size: 64, height_weathering: 1., cavity_ao: 0., ..Default::default()
    };
    let reference = bake_mesh_textures(&triangle(), &opts).unwrap();
    for [u, v] in [[1., 0.], [-1., 0.], [0., 1.], [0., -1.], [2., 0.]] {
        let mut m = triangle();
        for uv in &mut m.uvs {
            uv[0] += u;
            uv[1] += v;
        }
        let shifted = bake_mesh_textures(&m, &opts).unwrap();
        assert_eq!(reference.albedo_png, shifted.albedo_png);
        assert_eq!(reference.normal_png, shifted.normal_png);
        assert_eq!(reference.orm_png, shifted.orm_png);
    }
}
