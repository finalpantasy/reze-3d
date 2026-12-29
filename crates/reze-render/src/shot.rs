//! Pictures from any side, as pixels in memory.

use super::*;

/// Where one picture is taken from. Yaw 0 looks from +z (the front), 90 from +x; pitch looks down.
#[derive(Debug, Clone, Copy)]
pub struct Shot {
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    /// Center and radius to fill the picture with; None frames everything.
    pub focus: Option<([f32; 3], f32)>,
}

/// One RGBA picture of `width` x `height` for each shot, with `clip` posed at `time_s`.
pub fn render_shots(
    view: &ExportSceneView<'_>,
    clip_id: Option<&str>,
    time_s: f64,
    shots: &[Shot],
    width: u32,
    height: u32,
) -> RezeResult<Vec<Vec<u8>>> {
    if width == 0 || height == 0 {
        return Err(RezeError::invalid("a picture needs a width and a height"));
    }
    refuse_unsupported_imported_preview(view, true)?;
    let clip = match clip_id {
        Some(id) => Some(
            *view
                .clips
                .iter()
                .find(|c| c.id == id)
                .ok_or_else(|| RezeError::not_found(format!("there is no clip '{id}'")))?,
        ),
        None => None,
    };
    let mut textures = Vec::with_capacity(view.textures.len());
    let mut tex_index = HashMap::new();
    for (id, maps) in &view.textures {
        tex_index.insert(*id, textures.len());
        textures.push(get_or_decode_tex(maps)?);
    }
    // Only fixed shots know their frusta before expanding the scene. A single
    // auto-framed shot needs the full geometry to determine its camera.
    let camera = |shot: &Shot, center, radius| {
        let yaw = shot.yaw_deg.to_radians();
        let pitch = shot.pitch_deg.clamp(-89.0, 89.0).to_radians();
        let dir = Vec3::new(
            yaw.sin() * pitch.cos(),
            pitch.sin(),
            yaw.cos() * pitch.cos(),
        );
        build_camera(center, radius, dir, 0.90, width as f32 / height as f32)
    };
    let fixed: Option<Vec<_>> = shots
        .iter()
        .map(|shot| shot.focus.map(|(c, r)| camera(shot, Vec3::from(c), r)))
        .collect();
    let frusta: Vec<_> = fixed
        .iter()
        .flatten()
        .map(|cam| FrustumPlanes::from_vp(&cam.vp))
        .collect();
    let (tris, mats, tangents) = build_world_triangles(view, clip, time_s, &tex_index, &frusta)?;
    let chunks = build_tri_chunk_bounds(&tris);
    let cameras = fixed.unwrap_or_else(|| {
        let bounds = compute_bounds_from_chunks(&chunks);
        shots
            .iter()
            .map(|shot| {
                let (center, radius) = shot.focus.map_or(bounds, |(c, r)| (Vec3::from(c), r));
                camera(shot, center, radius)
            })
            .collect()
    });
    Ok(cameras
        .par_iter()
        .map(|camera| {
            render_viewport(
                &tris,
                &tangents,
                &chunks,
                &mats,
                &textures,
                camera,
                width,
                height,
                ShadingPass::Pbr,
                true,
            )
            .0
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use reze_types::{ClipId, ClipKeyframe, ExportMeshEntry, MeshId, PartId};

    fn instance(id: u64, x: f64) -> NodeDef {
        NodeDef {
            id: format!("part{id}"),
            handle: PartId(id),
            parent: None,
            pivot: [0.; 3],
            translation: [x, 0., 0.],
            rotation: [0., 0., 0., 1.],
            scale: [1.; 3],
            mesh_id: Some("panel".into()),
            material_override: None,
            skin_id: None,
        }
    }

    fn scene<'a>(data: &'a MeshData, nodes: Vec<&'a NodeDef>) -> ExportSceneView<'a> {
        ExportSceneView {
            nodes,
            meshes: vec![ExportMeshEntry {
                id: "panel",
                handle: MeshId(1),
                data,
                material_id: None,
            }],
            ..Default::default()
        }
    }

    fn panel() -> MeshData {
        MeshData {
            positions: vec![[-0.5, -0.5, 0.], [0.5, -0.5, 0.], [0., 0.5, 0.]],
            indices: vec![[0, 1, 2]],
            tangents: vec![[1., 0., 0., 1.]; 3],
            ..Default::default()
        }
    }

    #[test]
    fn fixed_shots_match_unculled_batch_with_posed_parent_and_partial_occluder() {
        let mesh = panel();
        let mut parent = instance(1, -20.);
        parent.mesh_id = None;
        parent.scale = [2., 1., 1.];
        parent.rotation = [
            0.,
            0.,
            std::f64::consts::FRAC_1_SQRT_2,
            std::f64::consts::FRAC_1_SQRT_2,
        ];
        let mut child = instance(2, 0.);
        child.parent = Some(parent.id.clone());
        let mut edge = instance(3, 1.1);
        edge.translation[2] = 0.4;
        let distant = instance(4, 60.);
        let second = instance(5, 20.);
        let clip = ClipDef {
            id: "move".into(),
            handle: ClipId(1),
            duration_s: 2.,
            tracks: vec![ClipTrack {
                node_id: parent.id.clone(),
                path: ClipPath::Translation,
                interpolation: ClipInterpolation::Linear,
                keyframes: vec![
                    ClipKeyframe {
                        time_s: 0.,
                        value: vec![-20., 0., 0.],
                    },
                    ClipKeyframe {
                        time_s: 2.,
                        value: vec![20., 0., 0.],
                    },
                ],
            }],
        };
        let mut view = scene(&mesh, vec![&parent, &child, &distant, &edge, &second]);
        view.clips.push(&clip);
        let shot = |x| Shot {
            yaw_deg: 0.,
            pitch_deg: 0.,
            focus: Some(([x, 0., 0.], 1.)),
        };
        let auto = Shot {
            focus: None,
            ..shot(0.)
        };
        let render = |shots: &[Shot]| render_shots(&view, Some("move"), 1., shots, 96, 96).unwrap();
        let fixed = render(&[shot(0.), shot(20.)]);
        // A mixed batch must keep every instance for auto-framing.
        let mixed = render(&[shot(0.), shot(20.), auto]);
        assert!(mixed[..2] == fixed);
        assert!(mixed[2] == render(&[auto])[0]);
        assert!(fixed[0] != fixed[1]);

        let frusta = [0., 20.]
            .map(|x| FrustumPlanes::from_vp(&build_camera(Vec3::X * x, 1., Vec3::Z, 0.90, 1.).vp));
        let counts = |time, cameras: &[FrustumPlanes]| {
            let (tris, _, tans) =
                build_world_triangles(&view, Some(&clip), time, &HashMap::new(), cameras).unwrap();
            (tris.len(), tans.len())
        };
        assert_eq!(counts(1., &[]), (4, 4));
        assert_eq!(counts(1., &frusta), (3, 3));
        assert_eq!(counts(1., &frusta[..1]), (2, 2));
        assert_eq!(counts(0., &frusta[..1]), (1, 1));
    }

    #[test]
    fn culling_preserves_skinned_instances_and_validates_hidden_meshes() {
        let mut mesh = panel();
        let mut node = instance(1, 50.);
        node.skin_id = Some("skin".into());
        let camera = build_camera(Vec3::ZERO, 1., Vec3::Z, 0.90, 1.);
        let frusta = [FrustumPlanes::from_vp(&camera.vp)];
        let build = |view: &ExportSceneView<'_>| {
            build_world_triangles(view, None, 0., &HashMap::new(), &frusta)
        };
        assert_eq!(build(&scene(&mesh, vec![&node])).unwrap().0.len(), 1);
        node.skin_id = None;
        assert!(build(&scene(&mesh, vec![&node])).unwrap().0.is_empty());
        mesh.indices[0][0] = 999;
        assert!(build(&scene(&mesh, vec![&node])).is_err());
    }
}
