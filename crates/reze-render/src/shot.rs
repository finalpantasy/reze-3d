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

/// Fit the requested sphere, or the actual posed box when framing the model.
fn shot_camera(shot: &Shot, bounds: Option<(Vec3, Vec3)>, aspect: f32) -> Camera {
    let yaw = shot.yaw_deg.to_radians();
    let pitch = shot.pitch_deg.clamp(-89.0, 89.0).to_radians();
    let back = Vec3::new(yaw.sin() * pitch.cos(), pitch.sin(), yaw.cos() * pitch.cos())
        .normalize_or(Vec3::Z);
    // Pitch is clamped away from the poles. Preserve yaw all the way up.
    let vertical = Vec3::Y;
    let right = vertical.cross(back).normalize();
    let up = back.cross(right);
    let fov = 38.0_f32.to_radians();
    let ty = (0.5 * fov).tan() * 0.92;
    let tx = ty * aspect;
    let (center, radius, distance, depth) = if let Some((c, r)) = shot.focus {
        let r = if r.is_finite() { r.max(1e-4) } else { 1.0 };
        let slope = tx.min(ty);
        (Vec3::from(c), r, r * (1. + 1. / (slope * slope)).sqrt(), r)
    } else {
        let (center, half) = bounds.unwrap_or((Vec3::ZERO, Vec3::ONE));
        // For every corner p, distance >= p.back + |p.axis| / slope.
        // A centered box reaches its farthest point along v at |v|.half.
        let reach = |v: Vec3| v.abs().dot(half);
        let fit = |side| reach(back + side).max(reach(back - side));
        (center, half.length(), fit(right / tx).max(fit(up / ty)), reach(back))
    };
    let center = if center.is_finite() { center } else { Vec3::ZERO };
    let radius = radius.max(1e-4);
    // Keep the nearest vertex ahead of the rasterizer's w cutoff, even
    // when looking lengthwise down a long, thin part.
    let distance = distance.max(depth + 1.25e-4);
    // Round the eye outwards when there are only a few representable
    // positions between it and the nearest face.
    let distance = if distance - depth < 16. * f32::EPSILON * depth {
        distance.next_up()
    } else {
        distance
    };
    let eye = center + back * distance;
    let view = Mat4::look_to_rh(eye, -back, vertical);
    // A long part viewed end-on may put the eye much closer to the
    // front face than its radius suggests. Fit the near plane in that gap.
    let near = (distance - radius * 2.5).max((radius * 1e-4).min((distance - depth) * 0.5));
    let far = distance + radius * 3.5;
    let proj = Mat4::perspective_rh(fov, aspect, near, far);
    Camera { eye, vp: proj * view, radius }
}

/// Keep a common large translation out of the vertex arithmetic. Adding a
/// tenth of a millimeter to a kilometer-scale f32 then subtracting the eye
/// can collapse a thin part before it reaches the camera.
fn localize(view: &ExportSceneView<'_>, world: &mut [Mat4]) -> Vec3 {
    // Skinning places vertices independently of their node matrix.
    if view.nodes.iter().any(|node| node.skin_id.is_some()) {
        return Vec3::ZERO;
    }
    // A script move can live in the vertices instead of the node. A
    // tightly grouped mesh far from zero will also have a distant first
    // vertex. Only those meshes need a bounds scan, once per shared mesh.
    let distant = |x: f32| x.abs() * f32::EPSILON > 1e-5;
    let mut baked = HashMap::new();
    for mesh in &view.meshes {
        if mesh.data.positions.first().is_some_and(|p| p.iter().copied().any(distant)) {
            baked.insert(mesh.id, mesh.data.bounds());
        }
    }
    let mut lo = Vec3::INFINITY;
    let mut hi = Vec3::NEG_INFINITY;
    for (node, matrix) in view.nodes.iter().zip(world.iter()) {
        if let Some(id) = node.mesh_id.as_deref() {
            let pos = matrix.w_axis.truncate();
            let (min, max) = baked.get(id)
                .and_then(|&bounds| instance_bounds(bounds, *matrix))
                .unwrap_or((pos, pos));
            lo = lo.min(min);
            hi = hi.max(max);
        }
    }
    let mut origin = Vec3::ZERO;
    for i in 0..3 {
        let center = 0.5 * lo[i] + 0.5 * hi[i];
        // Only move a tightly grouped axis where the offset can cost
        // at least ten micrometers of coordinate precision.
        if center.abs() > hi[i] - lo[i] && distant(center) {
            origin[i] = center;
        }
    }
    if origin != Vec3::ZERO {
        for matrix in world {
            matrix.w_axis -= origin.extend(0.);
        }
    }
    origin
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
    check_rgba_extent(width, height)?;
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
    let mut pose = world_pose(view, clip, time_s);
    let origin = localize(view, &mut pose.nodes);
    let camera = |shot: &Shot, bounds| {
        let focus = shot.focus.map(|(c, r)| ((Vec3::from(c) - origin).to_array(), r));
        shot_camera(&Shot { focus, ..*shot }, bounds, width as f32 / height as f32)
    };
    // Only fixed shots know their frusta before expanding the scene. A single
    // auto-framed shot needs the full geometry to determine its camera.
    let fixed: Option<Vec<_>> = shots
        .iter()
        .map(|shot| shot.focus.map(|_| camera(shot, None)))
        .collect();
    let frusta: Vec<_> = fixed
        .iter()
        .flatten()
        .map(|cam| FrustumPlanes::from_vp(&cam.vp))
        .collect();
    let (tris, mats, tangents) = build_posed_triangles(view, pose, &tex_index, &frusta)?;
    let chunks = build_tri_chunk_bounds(&tris);
    let cameras = fixed.unwrap_or_else(|| {
        let bounds = chunk_center_half(&chunks);
        shots.iter().map(|shot| camera(shot, bounds)).collect()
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

    fn ink(width: u32, height: u32, scale: [f64; 3], focus: Option<f32>) -> [u32; 4] {
        let mesh = panel();
        let mut node = instance(1, 0.);
        node.scale = scale;
        let shot = Shot { yaw_deg: 0., pitch_deg: 0., focus: focus.map(|r| ([0.; 3], r)) };
        let render = |nodes| render_shots(&scene(&mesh, nodes), None, 0., &[shot], width, height).unwrap().remove(0);
        let empty = render(Vec::new());
        let image = render(vec![&node]);
        let mut bounds = [width, height, 0, 0];
        for (i, (a, b)) in image.chunks_exact(4).zip(empty.chunks_exact(4)).enumerate() {
            if a != b {
                let (x, y) = (i as u32 % width, i as u32 / width);
                bounds[0] = bounds[0].min(x);
                bounds[1] = bounds[1].min(y);
                bounds[2] = bounds[2].max(x);
                bounds[3] = bounds[3].max(y);
            }
        }
        assert!(bounds[0] < bounds[2] && bounds[1] < bounds[3], "empty frame {bounds:?}");
        bounds
    }

    #[test]
    fn millimeter_shots_keep_the_same_framing_as_meter_shots() {
        for focus in [None, Some(0.8)] {
            let large = ink(160, 160, [1.; 3], focus);
            let small = ink(160, 160, [0.001; 3], focus.map(|r| r * 0.001));
            assert!(small[2] - small[0] > 70, "small model nearly invisible: {small:?}");
            for (a, b) in small.into_iter().zip(large) {
                assert!(a.abs_diff(b) <= 1, "{small:?} vs {large:?}");
            }
        }
    }

    #[test]
    fn long_parts_stay_inside_landscape_and_portrait_frames() {
        for (w, h) in [(160, 160), (112, 192), (192, 112)] {
            for scale in [[1., 0.05, 1.], [0.05, 1., 1.]] {
                let [x, y, end_x, end_y] = ink(w, h, scale, None);
                assert!(x > 0 && y > 0 && end_x + 1 < w && end_y + 1 < h,
                    "{w}x{h}: [{x},{y}] to [{end_x},{end_y}]");
                assert!(end_x - x > w * 4 / 5 || end_y - y > h * 4 / 5);
            }
        }
    }

    #[test]
    fn tilted_shots_fit_every_corner_of_the_posed_box() {
        let center = Vec3::new(-0.3, 0.08, 0.2);
        for half in [Vec3::new(0.3, 0.012, 0.14), Vec3::splat(0.0005)] {
            for (width, height) in [(160., 160.), (112., 192.), (192., 112.)] {
                for (yaw_deg, pitch_deg) in [(22., 42.), (35., 20.), (-125., -36.), (0., 89.)] {
                    let shot = Shot { yaw_deg, pitch_deg, focus: None };
                    let camera = shot_camera(&shot, Some((center, half)), width / height);
                    let mut span = 0f32;
                    for i in 0..8 {
                        let sign = |bit| if i & bit == 0 { -1. } else { 1. };
                        let corner = center + half * Vec3::new(sign(1), sign(2), sign(4));
                        let clip = camera.vp * corner.extend(1.);
                        assert!(clip.w > 1e-4 && clip.z > 0. && clip.z < clip.w);
                        span = span.max(clip.x.abs().max(clip.y.abs()) / clip.w);
                    }
                    assert!((span - 0.92).abs() < 0.001, "{shot:?} used {span} of the frame");
                }
            }
        }
    }

    #[test]
    fn overhead_shots_keep_the_requested_yaw() {
        // Like the hardware view, turning up to look down on a model
        // should leave the same side on the right of the picture.
        for yaw_deg in [0_f32, 37., 90., -90., 180.] {
            let (s, c) = yaw_deg.to_radians().sin_cos();
            let right = Vec3::new(c, 0., -s);
            for pitch_deg in [-89., -79., -78., 78., 79., 89.] {
                let shot = Shot { yaw_deg, pitch_deg, focus: None };
                let camera = shot_camera(&shot, Some((Vec3::ZERO, Vec3::ONE)), 1.);
                let p = camera.vp.project_point3(right);
                assert!(p.x > 0.1 && p.y.abs() < 1e-5, "{yaw_deg}:{pitch_deg} projected right to {p:?}");
            }
        }
    }

    #[test]
    fn end_on_caps_stay_visible_on_long_thin_parts() {
        let mesh = panel();
        let shot = Shot { yaw_deg: 0., pitch_deg: 0., focus: None };
        let empty = render_shots(&scene(&mesh, Vec::new()), None, 0., &[shot], 160, 160).unwrap().remove(0);
        let mut sizes = Vec::new();
        for (x, z) in [(0., 0.), (0., 1_000.), (0., 10_000.), (-10_000., 0.)] {
            // End faces 0.2 mm across and 20 m apart, looking along Z.
            let mut front = instance(1, x);
            front.scale = [0.0002; 3];
            front.translation[2] = z + 10.;
            let mut back = instance(2, x);
            back.scale = front.scale;
            back.translation[2] = z - 10.;
            let image = render_shots(&scene(&mesh, vec![&front, &back]), None, 0., &[shot], 160, 160).unwrap().remove(0);
            let pixels = image.chunks_exact(4).zip(empty.chunks_exact(4)).filter(|(a, b)| a != b).count();
            sizes.push(pixels);
        }
        assert!(sizes.iter().all(|&n| n > 9_500 && n < 12_500), "visible cap areas: {sizes:?}");
    }

    #[test]
    fn baked_vertex_offsets_match_centered_shots() {
        // A move can be baked into the mesh with an identity node. Use
        // exactly representable offsets to isolate the camera arithmetic.
        let node = instance(1, 0.);
        let draw = |offset: [f32; 3], mixed: bool| {
            let mut mesh = panel();
            for p in &mut mesh.positions {
                p[0] = offset[0] + p[0] / 512.;
                p[1] = offset[1] + p[1] / 512.;
                p[2] = offset[2];
            }
            let front = Shot { yaw_deg: 0., pitch_deg: 0., focus: None };
            let shots = [
                Shot { focus: Some((offset, 0.0016)), ..front },
                front,
                Shot { yaw_deg: 35., pitch_deg: 20., ..front },
            ];
            let batch = if mixed { &shots[..] } else { &shots[..1] };
            render_shots(&scene(&mesh, vec![&node]), None, 0., batch, 192, 160).unwrap()
        };
        let centered = draw([0.; 3], true);
        for offset in [[10_000., 0., 0.], [-10_000., 10_000., -10_000.]] {
            for (i, pixels) in draw(offset, true).iter().enumerate() {
                assert!(*pixels == centered[i], "baked offset {offset:?} changed shot {i}");
            }
            assert!(draw(offset, false)[0] == centered[0], "culled close-up at {offset:?} changed");
        }
    }

    #[test]
    fn zero_extent_shots_produce_finite_cameras_and_empty_frames() {
        let mut mesh = panel();
        mesh.positions.fill([0.; 3]);
        let node = instance(1, 0.);
        for focus in [None, Some(([0.; 3], 0.))] {
            let shot = Shot { yaw_deg: 35., pitch_deg: 20., focus };
            let camera = shot_camera(&shot, Some((Vec3::ZERO, Vec3::ZERO)), 0.75);
            assert!(camera.eye.is_finite() && camera.vp.is_finite());
            let draw = |nodes| {
                render_shots(&scene(&mesh, nodes), None, 0., &[shot], 48, 64).unwrap()
            };
            assert!(draw(vec![&node]) == draw(vec![]));
        }
    }

    #[test]
    fn translated_fine_focus_matches_centered_and_mixed_views() {
        let mesh = panel();
        let render = |x: f64, mixed: bool| {
            let mut panel = instance(1, x);
            panel.scale = [0.0002; 3];
            let shot = Shot { yaw_deg: 0., pitch_deg: 0., focus: Some(([x as f32, 0., 0.], 0.0002)) };
            let shots = [shot, Shot { focus: None, ..shot }];
            let view = scene(&mesh, vec![&panel]);
            render_shots(&view, None, 0., &shots[..if mixed { 2 } else { 1 }], 96, 96).unwrap().remove(0)
        };
        let centered = render(0., false);
        assert!(render(10_000., false) == centered, "translated close-up changed");
        assert!(render(10_000., true) == centered, "mixed sheet changed the close-up");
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
            .map(|x| FrustumPlanes::from_vp(&shot_camera(&shot(x), None, 1.).vp));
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
