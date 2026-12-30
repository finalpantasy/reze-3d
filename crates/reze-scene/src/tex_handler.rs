use crate::SceneStore;
use reze_tex::MeshBakeOptions;
use reze_types::{
    DecalSpec, MatId, MaterialDef, RezeError, RezeResult, TexId, TextureDef, TextureRecipe,
    WeatheringSpec,
};
use serde_json::json;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct BakeMeshParams<'a> {
    pub mesh_id: &'a str,
    pub out_texture_id: &'a str,
    pub out_material_id: Option<&'a str>,
    pub base_texture_id: Option<&'a str>,
    pub size: Option<u32>,
    pub edge_wear: f32,
    pub cavity_ao: f32,
    pub height_weathering: f32,
    pub ground_y: Option<f32>,
    pub decals: &'a [DecalSpec],
    pub seed: u64,
}

/// Start with fresh file hashes at the first texture read of a live request.
/// A whole script acts as one request, even without ahead-of-time preparation.
#[derive(Clone, Copy, Default)]
pub(super) struct TextureInputs {
    script: bool,
    started: bool,
}

impl TextureInputs {
    pub(super) fn script() -> Self {
        Self { script: true, started: false }
    }

    pub(super) fn next_request(&mut self) {
        if !self.script {
            self.started = false;
        }
    }

    fn begin(&mut self, recipe: &TextureRecipe) {
        if !self.started && reze_tex::reads_images(recipe) {
            // A replacement can have the same timestamp and length.
            reze_files::new_build();
            self.started = true;
        }
    }
}

pub(crate) fn handle_create_texture(
    store: &mut SceneStore,
    id: &str,
    size: u32,
    recipe: &TextureRecipe,
    _changed_nodes: &mut Vec<String>,
) -> RezeResult<()> {
    if id.trim().is_empty() {
        return Err(RezeError::invalid("texture id cannot be empty"));
    }
    if store.state.textures.contains_key(id) {
        return Err(RezeError::duplicate(format!("duplicate texture id '{id}'")));
    }
    if !reze_tex::valid_texture_size(size) {
        return Err(RezeError::texture(format!(
            "texture '{id}' size {size} must be a power of two in [64, {}]", reze_tex::MAX_TEXTURE_SIZE
        )));
    }
    let def = TextureDef {
        id: id.to_string(),
        size,
        recipe: recipe.clone(),
    };
    store.texture_inputs.begin(recipe);
    let (maps, hit) = store.texture_cache.get_or_generate_tracked(&def)?;
    if hit {
        store.cache_hits += 1;
    } else {
        store.cache_misses += 1;
    }
    let handle = store.state.tex_ids.insert_with(id.to_string(), TexId)?;
    store
        .state
        .textures
        .insert(id.to_string(), (handle, def, maps));
    store
        .state
        .tex_revs
        .insert(id.to_string(), store.state.rev + 1);
    Ok(())
}

pub(crate) fn handle_update_texture(
    store: &mut SceneStore,
    id: &str,
    size: Option<u32>,
    recipe: &TextureRecipe,
    changed_nodes: &mut Vec<String>,
) -> RezeResult<()> {
    let existing_size = store
        .state
        .textures
        .get(id)
        .map(|(_, def, _)| def.size)
        .ok_or_else(|| RezeError::not_found(format!("texture '{id}' not found")))?;
    let target_size = size.unwrap_or(existing_size);
    if !reze_tex::valid_texture_size(target_size) {
        return Err(RezeError::texture(format!(
            "texture '{id}' size {target_size} must be a power of two in [64, {}]", reze_tex::MAX_TEXTURE_SIZE
        )));
    }
    let new_def = TextureDef {
        id: id.to_string(),
        size: target_size,
        recipe: recipe.clone(),
    };
    store.texture_inputs.begin(recipe);
    let (maps, hit) = store.texture_cache.get_or_generate_tracked(&new_def)?;
    if hit {
        store.cache_hits += 1;
    } else {
        store.cache_misses += 1;
    }
    if let Some((_handle, def, old_maps)) = store.state.textures.get_mut(id) {
        *def = new_def;
        *old_maps = maps;
    }
    store
        .state
        .tex_revs
        .insert(id.to_string(), store.state.rev + 1);

    // Mark only nodes referencing a material that binds this texture_id dirty (meshes untouched).
    for n in store.state.nodes.values() {
        let eff_mat_id = n.material_override.as_deref().or_else(|| {
            n.mesh_id
                .as_deref()
                .and_then(|mid| store.state.meshes.get(mid))
                .and_then(|m| m.material_id.as_deref())
        });
        let uses_tex = eff_mat_id
            .and_then(|mid| store.state.materials.get(mid))
            .and_then(|(_, mat)| mat.texture_id.as_deref())
            == Some(id);
        if uses_tex {
            store.state.dirty_nodes.insert(n.id.clone());
            changed_nodes.push(n.id.clone());
        }
    }
    Ok(())
}

pub(crate) fn bake_options(params: &BakeMeshParams<'_>, base_recipe: TextureRecipe) -> MeshBakeOptions {
    MeshBakeOptions {
        base_recipe,
        size: params.size.unwrap_or(512),
        edge_wear: params.edge_wear,
        cavity_ao: params.cavity_ao,
        height_weathering: params.height_weathering,
        ground_y: params.ground_y,
        decals: params.decals.to_vec(),
        seed: params.seed,
        mud_color: [0.34, 0.28, 0.21],
    }
}

pub fn handle_bake_mesh_textures_ex(
    store: &mut SceneStore,
    params: &BakeMeshParams<'_>,
) -> RezeResult<Option<serde_json::Value>> {
    if params.out_texture_id.trim().is_empty() {
        return Err(RezeError::invalid("out_texture_id cannot be empty"));
    }
    if store.state.textures.contains_key(params.out_texture_id) {
        return Err(RezeError::duplicate(format!(
            "duplicate texture id '{}'",
            params.out_texture_id
        )));
    }
    if let Some(om_id) = params.out_material_id {
        if om_id.trim().is_empty() {
            return Err(RezeError::invalid("out_material_id cannot be empty"));
        }
        if store.state.materials.contains_key(om_id) {
            return Err(RezeError::duplicate(format!(
                "duplicate material id '{om_id}'"
            )));
        }
    }

    let target_size = params.size.unwrap_or(512);
    if !reze_tex::valid_texture_size(target_size) {
        return Err(RezeError::texture(format!(
            "bake texture '{}' size {target_size} must be a power of two in [64, {}]",
            params.out_texture_id, reze_tex::MAX_TEXTURE_SIZE
        )));
    }

    let mesh = store
        .state
        .meshes
        .get(params.mesh_id)
        .ok_or_else(|| RezeError::not_found(format!("mesh '{}' not found", params.mesh_id)))?;
    let mesh_data = Arc::clone(&mesh.data);
    let mesh_mat_id = mesh.material_id.clone();

    let base_recipe = if let Some(bt_id) = params.base_texture_id {
        store
            .state
            .textures
            .get(bt_id)
            .map(|(_, def, _)| def.recipe.clone())
            .ok_or_else(|| RezeError::not_found(format!("base texture '{bt_id}' not found")))?
    } else if let Some(ref mat_id) = mesh_mat_id {
        if let Some((_, mat)) = store.state.materials.get(mat_id) {
            if let Some(ref tid) = mat.texture_id {
                store
                    .state
                    .textures
                    .get(tid)
                    .map(|(_, def, _)| def.recipe.clone())
                    .unwrap_or_else(|| TextureRecipe::WeatheredPaint {
                        base_color: [mat.base_color[0], mat.base_color[1], mat.base_color[2]],
                        panel_grid: [4, 4],
                        rivet_spacing: 16,
                        edge_wear: 0.20,
                        seed: params.seed,
                    })
            } else {
                TextureRecipe::WeatheredPaint {
                    base_color: [mat.base_color[0], mat.base_color[1], mat.base_color[2]],
                    panel_grid: [4, 4],
                    rivet_spacing: 16,
                    edge_wear: 0.20,
                    seed: params.seed,
                }
            }
        } else {
            TextureRecipe::WeatheredPaint {
                base_color: [0.68, 0.70, 0.66],
                panel_grid: [4, 4],
                rivet_spacing: 16,
                edge_wear: 0.20,
                seed: params.seed,
            }
        }
    } else {
        TextureRecipe::WeatheredPaint {
            base_color: [0.68, 0.70, 0.66],
            panel_grid: [4, 4],
            rivet_spacing: 16,
            edge_wear: 0.20,
            seed: params.seed,
        }
    };

    store.texture_inputs.begin(&base_recipe);
    let opts = bake_options(params, base_recipe.clone());
    let maps = store.ahead.baked(params.out_texture_id, &mesh_data, &opts)?;
    store.cache_misses += 1;

    let min_y = mesh_data.bounds().0[1];
    let def = TextureDef {
        id: params.out_texture_id.to_string(),
        size: target_size,
        recipe: TextureRecipe::Composite {
            base: Box::new(base_recipe),
            decals: params.decals.to_vec(),
            weathering: Some(WeatheringSpec {
                edge_wear: params.edge_wear,
                cavity_ao: params.cavity_ao,
                height_dust: params.height_weathering,
                mud_color: opts.mud_color,
                ground_y: params.ground_y.unwrap_or(min_y),
                seed: params.seed,
            }),
        },
    };
    let handle = store
        .state
        .tex_ids
        .insert_with(params.out_texture_id.to_string(), TexId)?;
    store
        .state
        .textures
        .insert(params.out_texture_id.to_string(), (handle, def, maps.clone()));
    store
        .state
        .tex_revs
        .insert(params.out_texture_id.to_string(), store.state.rev + 1);

    if let Some(om_id) = params.out_material_id {
        let mat_handle = store
            .state
            .mat_ids
            .insert_with(om_id.to_string(), MatId)?;
        let mat_def = MaterialDef {
            id: om_id.to_string(),
            base_color: [1.0, 1.0, 1.0, 1.0],
            metallic: 1.0,
            roughness: 1.0,
            texture_id: Some(params.out_texture_id.to_string()),
            ..Default::default()
        };
        store
            .state
            .materials
            .insert(om_id.to_string(), (mat_handle, mat_def));
        store
            .state
            .mat_revs
            .insert(om_id.to_string(), store.state.rev + 1);
    }

    Ok(Some(json!({
        "texture_id": params.out_texture_id,
        "material_id": params.out_material_id,
        "size": target_size,
        "content_hash": maps.content_hash,
        "stats": maps.stats,
    })))
}

#[cfg(test)]
mod tests {
    use crate::SceneStore;
    use reze_ops::GeomOp;
    use reze_protocol::Request;
    use reze_types::{DecalSpec, ScalarInput, TextureRecipe, WeatheringSpec};

    #[test]
    fn create_and_update_texture_tracks_cache_and_dirty_nodes() {
        let mut store = SceneStore::new();
        let r1 = store.apply(Request::CreateTexture {
            id: "paint".into(),
            size: 64,
            recipe: TextureRecipe::WeatheredPaint {
                base_color: [0.68, 0.70, 0.66],
                panel_grid: [4, 4],
                rivet_spacing: 16,
                edge_wear: 0.25,
                seed: 1,
            },
        });
        assert!(r1.ok, "{:?}", r1.message);
        let r_mat = store.apply(Request::CreateMaterial {
            id: "mat_p".into(),
            base_color: [1.0, 1.0, 1.0, 1.0],
            metallic: 0.0,
            roughness: 0.5,
            emissive: [0.0, 0.0, 0.0],
            alpha_mode: Default::default(),
            clearcoat: None,
            double_sided: false,
            texture_id: Some("paint".into()),
        });
        assert!(r_mat.ok);
        let r_mesh = store.apply(Request::CreateMesh {
            id: "box_m".into(),
            closed: true,
            recipe: GeomOp::Box {
                w: ScalarInput::Number(0.5),
                h: ScalarInput::Number(0.5),
                d: ScalarInput::Number(0.5),
                segs: [1, 1, 1],
            },
            material_id: Some("mat_p".into()),
        });
        assert!(r_mesh.ok);
        let r_node = store.apply(Request::CreateNode {
            id: "panel_a".into(),
            parent: None,
            pivot: [
                ScalarInput::Number(0.0),
                ScalarInput::Number(0.0),
                ScalarInput::Number(0.0),
            ],
            translation: [
                ScalarInput::Number(0.0),
                ScalarInput::Number(0.0),
                ScalarInput::Number(0.0),
            ],
            rotation: None,
            scale: [1.0, 1.0, 1.0],
            mesh_id: Some("box_m".into()),
            material_override: None,
        });
        assert!(r_node.ok);

        let r_upd = store.apply(Request::UpdateTexture {
            id: "paint".into(),
            size: None,
            recipe: TextureRecipe::WeatheredPaint {
                base_color: [0.55, 0.60, 0.62],
                panel_grid: [2, 2],
                rivet_spacing: 12,
                edge_wear: 0.4,
                seed: 2,
            },
        });
        assert!(r_upd.ok);
        assert_eq!(r_upd.changed_nodes, vec!["panel_a".to_string()]);
        assert!(r_upd.changed_meshes.is_empty());

        // Revert to original recipe: must hit cache
        let hits_before = store.cache_hits;
        let r_rev = store.apply(Request::UpdateTexture {
            id: "paint".into(),
            size: None,
            recipe: TextureRecipe::WeatheredPaint {
                base_color: [0.68, 0.70, 0.66],
                panel_grid: [4, 4],
                rivet_spacing: 16,
                edge_wear: 0.25,
                seed: 1,
            },
        });
        assert!(r_rev.ok);
        assert_eq!(store.cache_hits, hits_before + 1);
    }

    #[test]
    fn bake_mesh_textures_ex_and_request_succeed_with_zero_builds_and_strict_pbr() {
        let mut store = SceneStore::new();
        let r_tex = store.apply(Request::CreateTexture {
            id: "comp_base".into(),
            size: 128,
            recipe: TextureRecipe::Composite {
                base: Box::new(TextureRecipe::WeatheredPaint {
                    base_color: [0.85, 0.60, 0.12],
                    panel_grid: [4, 4],
                    rivet_spacing: 16,
                    edge_wear: 0.15,
                    seed: 10,
                }),
                decals: vec![DecalSpec::WarningStripes {
                    angle_deg: 45.0,
                    stripe_width: 0.08,
                    color_a: [0.95, 0.72, 0.08],
                    color_b: [0.08, 0.08, 0.08],
                    region: Some([0.0, 0.0, 1.0, 0.22]),
                }],
                weathering: Some(WeatheringSpec::default()),
            },
        });
        assert!(r_tex.ok, "{:?}", r_tex.message);

        let r_mat = store.apply(Request::CreateMaterial {
            id: "mat_base".into(),
            base_color: [1.0, 1.0, 1.0, 1.0],
            metallic: 0.0,
            roughness: 1.0,
            emissive: [0.0, 0.0, 0.0],
            alpha_mode: Default::default(),
            clearcoat: None,
            double_sided: false,
            texture_id: Some("comp_base".into()),
        });
        assert!(r_mat.ok);

        let r_mesh = store.apply(Request::CreateMesh {
            id: "unwrapped_box".into(),
            closed: true,
            recipe: GeomOp::UnwrapUv {
                inner: Box::new(GeomOp::Box {
                    w: ScalarInput::Number(0.8),
                    h: ScalarInput::Number(0.6),
                    d: ScalarInput::Number(0.5),
                    segs: [1, 1, 1],
                }),
                angle_threshold_deg: 45.0,
                tex_size: 256,
                padding_px: 8,
                hidden: false,
                marked: false,
            },
            material_id: Some("mat_base".into()),
        });
        assert!(r_mesh.ok, "{:?}", r_mesh.message);

        // Request::BakeMeshTextures via SceneStore::apply
        let r_req = store.apply(Request::BakeMeshTextures {
            mesh_id: "unwrapped_box".into(),
            out_texture_id: "baked_req".into(),
            out_material_id: None,
            base_texture_id: None,
            size: None,
            edge_wear: 0.5,
            cavity_ao: 0.5,
            height_weathering: 0.4,
            ground_y: None,
            decals: vec![],
            seed: 1,
        });
        assert!(r_req.ok, "{:?}", r_req.message);
        let (_, _, req_maps) = store.state.textures.get("baked_req").expect("baked_req stored");
        assert!(req_maps.stats.roughness_std >= 0.05);
        assert_eq!(req_maps.stats.metallic_mid_share, 0.0);
        assert!(req_maps.stats.ao_mean <= 0.985);
        assert!(req_maps.stats.ao_std >= 0.025);
        assert!(req_maps.stats.normal_b_mean >= 0.70);

        // Full parameterized Request::BakeMeshTextures via SceneStore::apply with out_material_id + decals
        let decals = vec![DecalSpec::StencilLabel {
            text: "LOAD MAX".into(),
            color: [0.92, 0.92, 0.88],
            region: Some([0.2, 0.4, 0.8, 0.6]),
        }];
        let r_ex = store.apply(Request::BakeMeshTextures {
            mesh_id: "unwrapped_box".into(),
            out_texture_id: "baked_ex".into(),
            out_material_id: Some("mat_baked_ex".into()),
            base_texture_id: Some("comp_base".into()),
            size: Some(256),
            edge_wear: 0.65,
            cavity_ao: 0.55,
            height_weathering: 0.45,
            ground_y: Some(-0.3),
            decals,
            seed: 42,
        });
        assert!(r_ex.ok, "{:?}", r_ex.message);
        let res = r_ex.data.expect("extra json");
        assert_eq!(res["texture_id"], "baked_ex");
        assert_eq!(res["material_id"], "mat_baked_ex");
        assert_eq!(res["size"], 256);

        let (_, _, ex_maps) = store.state.textures.get("baked_ex").expect("baked_ex");
        assert_eq!(ex_maps.size, 256);
        assert!(ex_maps.stats.roughness_std >= 0.05);
        assert_eq!(ex_maps.stats.metallic_mid_share, 0.0);
        assert!(ex_maps.stats.metal_linear_luminance >= 0.18);
        assert!(ex_maps.stats.ao_mean <= 0.985);
        assert!(ex_maps.stats.ao_std >= 0.025);
        assert!(ex_maps.stats.normal_b_mean >= 0.70);
        assert!(store.state.materials.contains_key("mat_baked_ex"));
        assert_eq!(store.build_tool_invocations, 0);
    }
}
