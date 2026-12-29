//! Direct `.rz` script words backed by the `reze-arch` CGA architecture & city-block crate:
//! - `arch_building(kind?, wide?, floors?, seed?, deep?)` (including `"machiya"`)
//! - `arch_block(count?, seed?)`
//! - `kawara_roof(wide?, deep?, ridge_h?, sori?)`

use reze_arch::{
    build_building_mesh, build_kawara_roof_mesh, build_machiya_mesh, derive_building_plan,
    generate_main_street_block, BuildingArchetype, BuildingSpec, KawaraRoofSpec, MachiyaSpec,
    MAT_ASPHALT, MAT_AWNING, MAT_BRASS, MAT_CEDAR_DARK, MAT_CLADDING_0, MAT_CLADDING_1,
    MAT_CLADDING_2, MAT_CLADDING_3, MAT_CLADDING_4, MAT_FRAME_METAL, MAT_GLASS, MAT_HVAC_METAL,
    MAT_INTERIOR, MAT_ROOF, MAT_SHIKKUI, MAT_SIDEWALK, MAT_SLOT_COUNT,
    MAT_STOREFRONT_0, MAT_STOREFRONT_1, MAT_STOREFRONT_2, MAT_TRIM, MAT_YAKISUGI,
};
use reze_types::MeshData;
use serde_json::json;

use super::{Look, Piece, Res, Run, Val};

pub(crate) const NAMES: &[&str] = &["arch_building", "arch_block", "kawara_roof"];

fn opt_num(v: Option<&Val>, default: f64) -> Res<f64> {
    match v {
        None | Some(Val::Unset) => Ok(default),
        Some(Val::Num(n, _)) => Ok(*n),
        Some(_) => Err("expected a number or length".into()),
    }
}

fn opt_text<'a>(v: Option<&'a Val>, default: &'a str) -> Res<&'a str> {
    match v {
        None | Some(Val::Unset) => Ok(default),
        Some(Val::Text(s)) => Ok(s.as_str()),
        Some(_) => Err("expected a text archetype name".into()),
    }
}

fn parse_archetype(s: &str) -> Res<BuildingArchetype> {
    match s.to_ascii_lowercase().as_str() {
        "storefront" | "shop" => Ok(BuildingArchetype::Storefront),
        "warehouse" | "brick_warehouse" => Ok(BuildingArchetype::BrickWarehouse),
        "depot" | "industrial" | "industrial_depot" => Ok(BuildingArchetype::IndustrialDepot),
        "office" | "midrise" | "midrise_office" => Ok(BuildingArchetype::MidriseOffice),
        "townhouse" | "house" => Ok(BuildingArchetype::Townhouse),
        other => Err(format!(
            "arch_building: unknown archetype \"{other}\"; use storefront, warehouse, depot, office or townhouse"
        )),
    }
}

fn tex_slot_look(
    id: &str,
    scan_name: &str,
    fallback_mat: &str,
    colors: &[[f32; 3]],
    repeat: f32,
    rough: Option<f32>,
    metal: Option<f32>,
    emissive: Option<[f32; 3]>,
) -> Look {
    let recipe = if let Ok(found) = reze_tex::scan::find(scan_name) {
        let mut r = json!({
            "kind": "mat",
            "name": "scan",
            "path": found.name,
            "repeat": found.side(),
        });
        if let Some(tint) = colors.first() {
            r["colors"] = json!([tint]);
        }
        if let Some(rv) = rough {
            r["rough"] = json!(rv);
        }
        if let Some(mv) = metal {
            r["metal"] = json!(mv);
        }
        r
    } else {
        let mut r = json!({
            "kind": "mat",
            "name": fallback_mat,
            "repeat": repeat,
            "colors": colors,
        });
        if let Some(rv) = rough {
            r["rough"] = json!(rv);
        }
        if let Some(mv) = metal {
            r["metal"] = json!(mv);
        }
        r
    };
    let mut mat = json!({
        "base_color": [1.0, 1.0, 1.0, 1.0],
        "metallic": 1.0,
        "roughness": 1.0
    });
    if let Some(em) = emissive {
        mat["emissive"] = json!(em);
    }
    Look {
        id: id.to_string(),
        texture: Some(json!({"size": 1024, "recipe": recipe})),
        material: mat,
        base: None,
    }
}

fn slot_look(slot: u16) -> Look {
    match slot {
        MAT_CLADDING_0 => tex_slot_look("arch_brick_0", "red_bricks_04", "brick", &[[0.64, 0.27, 0.19], [0.76, 0.72, 0.65]], 1.0, None, Some(0.0), None),
        MAT_CLADDING_1 => tex_slot_look("arch_brick_1", "factory_brick", "brick", &[[0.52, 0.28, 0.21], [0.64, 0.60, 0.54]], 1.0, None, Some(0.0), None),
        MAT_CLADDING_2 => tex_slot_look("arch_brick_2", "bricks051", "brick", &[[0.72, 0.56, 0.42], [0.78, 0.74, 0.67]], 1.0, None, Some(0.0), None),
        MAT_CLADDING_3 => tex_slot_look("arch_brick_3", "bricks060", "brick", &[[0.48, 0.22, 0.18], [0.68, 0.64, 0.58]], 1.0, None, Some(0.0), None),
        MAT_CLADDING_4 => tex_slot_look("arch_brick_4", "painted_worn_brick", "brick", &[[0.78, 0.72, 0.62], [0.62, 0.56, 0.48]], 1.0, None, Some(0.0), None),
        MAT_STOREFRONT_0 => tex_slot_look("arch_store_green", "paintedwood005", "wood", &[[0.11, 0.27, 0.20]], 0.8, Some(0.46), Some(0.0), None),
        MAT_STOREFRONT_1 => tex_slot_look("arch_store_navy", "paintedwood005", "wood", &[[0.15, 0.22, 0.34]], 0.8, Some(0.46), Some(0.0), None),
        MAT_STOREFRONT_2 => tex_slot_look("arch_store_oxblood", "paintedwood005", "wood", &[[0.38, 0.14, 0.15]], 0.8, Some(0.46), Some(0.0), None),
        MAT_TRIM => tex_slot_look("arch_limestone", "concrete043a", "concrete", &[[0.92, 0.88, 0.80]], 1.0, Some(0.76), Some(0.0), None),
        MAT_FRAME_METAL => tex_slot_look("arch_iron", "metal046b", "cast_iron", &[[0.22, 0.24, 0.27]], 0.4, Some(0.42), Some(0.15), None),
        MAT_ROOF => tex_slot_look("arch_roof", "roof_slates_03", "concrete", &[[0.26, 0.27, 0.30]], 1.2, Some(0.60), Some(0.0), None),
        MAT_GLASS => Look {
            id: "arch_glass".to_string(),
            texture: None,
            material: json!({
                "base_color": [0.34, 0.48, 0.55, 0.36],
                "metallic": 0.18,
                "roughness": 0.05,
                "alpha_mode": {"mode": "blend"}
            }),
            base: None,
        },
        MAT_INTERIOR => tex_slot_look("arch_interior", "white_plaster_02", "plaster", &[[0.92, 0.84, 0.68]], 1.0, Some(0.88), Some(0.0), Some([0.28, 0.20, 0.10])),
        MAT_AWNING => tex_slot_look("arch_awning", "rough_linen", "cloth", &[[0.74, 0.16, 0.14]], 0.2, Some(0.82), Some(0.0), None),
        MAT_BRASS => tex_slot_look("arch_brass", "metal009", "brushed_steel", &[[0.86, 0.68, 0.26]], 0.3, Some(0.28), Some(0.90), None),
        MAT_HVAC_METAL => tex_slot_look("arch_hvac", "metal009", "galvanized", &[[0.66, 0.69, 0.72]], 0.5, Some(0.42), Some(0.75), None),
        MAT_ASPHALT => tex_slot_look("arch_asphalt", "asphalt012", "asphalt", &[[0.20, 0.20, 0.22]], 1.0, Some(0.90), Some(0.0), None),
        MAT_SIDEWALK => tex_slot_look("arch_sidewalk", "concrete_pavers", "concrete", &[[0.68, 0.66, 0.62]], 1.2, Some(0.84), Some(0.0), None),
        MAT_SHIKKUI => tex_slot_look("arch_shikkui", "paintedplaster017", "plaster", &[[0.96, 0.95, 0.92]], 1.5, Some(0.88), Some(0.0), None),
        MAT_YAKISUGI => tex_slot_look("arch_yakisugi", "woodsiding007", "wood", &[[0.16, 0.13, 0.10]], 1.2, Some(0.76), Some(0.0), None),
        MAT_CEDAR_DARK => tex_slot_look("arch_cedar_dark", "wood062", "wood", &[[0.25, 0.17, 0.11]], 1.0, Some(0.62), Some(0.0), None),
        _ => tex_slot_look("arch_kawara_tile", "roof_slates_03", "concrete", &[[0.26, 0.28, 0.31]], 1.0, Some(0.46), Some(0.06), None),
    }
}

fn mesh_to_pieces(run: &mut Run, md: &MeshData) -> Vec<Piece> {
    let mut buckets: Vec<Vec<[u32; 3]>> = vec![Vec::new(); MAT_SLOT_COUNT];
    for (ti, &tri) in md.indices.iter().enumerate() {
        let slot = md.mat_slots.get(ti).copied().unwrap_or(0) as usize;
        buckets[slot.min(MAT_SLOT_COUNT - 1)].push(tri);
    }

    let mut pieces = Vec::new();
    for (slot_idx, tris) in buckets.into_iter().enumerate() {
        if tris.is_empty() {
            continue;
        }
        let mut remap = vec![u32::MAX; md.positions.len()];
        let mut positions = Vec::new();
        let mut normals = Vec::new();
        let mut uvs = Vec::new();
        let mut indices = Vec::with_capacity(tris.len());
        let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);

        for tri in tris {
            let mut out = [0u32; 3];
            for k in 0..3 {
                let old = tri[k] as usize;
                let ni = if remap[old] == u32::MAX {
                    let id = positions.len() as u32;
                    remap[old] = id;
                    let p = md.positions[old];
                    for axis in 0..3 {
                        lo[axis] = lo[axis].min(p[axis] as f64);
                        hi[axis] = hi[axis].max(p[axis] as f64);
                    }
                    positions.push(p);
                    normals.push(md.normals.get(old).copied().unwrap_or([0.0, 1.0, 0.0]));
                    uvs.push(md.uvs.get(old).copied().unwrap_or([0.0, 0.0]));
                    id
                } else {
                    remap[old]
                };
                out[k] = ni;
            }
            indices.push(out);
        }

        let sub = MeshData {
            mat_slots: vec![0; indices.len()],
            positions,
            indices,
            normals,
            uvs,
            closed: md.closed,
            ..Default::default()
        };
        let mut p = Piece::new(json!({"op": "raw_mesh", "mesh": sub}), lo, hi);
        p.material = Some(run.look(slot_look(slot_idx as u16)));
        pieces.push(p);
    }
    pieces
}

pub(crate) fn call(run: &mut Run, name: &str, v: Vec<Val>) -> Res<Val> {
    match name {
        "arch_building" => {
            let kind_str = opt_text(v.first(), "storefront")?;
            let wide = opt_num(v.get(1), 12.0)? as f32;
            let floors_f = opt_num(v.get(2), 3.0)?;
            if !floors_f.is_finite() || floors_f < 1.0 || floors_f > 24.0 {
                return Err("arch_building: floors must be in 1..=24".into());
            }
            let seed_f = opt_num(v.get(3), 42.0)?;
            let deep = opt_num(v.get(4), 10.0)? as f32;

            if kind_str.eq_ignore_ascii_case("machiya") {
                if floors_f != 2.0 && v.get(2).is_some_and(|x| !matches!(x, Val::Unset)) {
                    return Err("arch_building: a machiya has 2 floors".into());
                }
                let mut m = MachiyaSpec::default();
                if v.get(1).is_some_and(|x| !matches!(x, Val::Unset)) {
                    m.width_m = wide;
                }
                if v.get(4).is_some_and(|x| !matches!(x, Val::Unset)) {
                    m.depth_m = deep;
                }
                m.seed = seed_f.max(0.0) as u64;
                let md = build_machiya_mesh(&m).map_err(|e| e.to_string())?;
                return Ok(Val::Shape(mesh_to_pieces(run, &md).into()));
            }

            let kind = parse_archetype(kind_str)?;
            let mut spec = BuildingSpec::preset(kind, seed_f.max(0.0) as u64);
            spec.width_m = wide;
            spec.depth_m = deep;
            spec.floors = floors_f.round() as usize;

            let plan = derive_building_plan(&spec).map_err(|e| e.to_string())?;
            let md = build_building_mesh(&plan, true);
            Ok(Val::Shape(mesh_to_pieces(run, &md).into()))
        }
        "kawara_roof" => {
            let mut spec = KawaraRoofSpec::default();
            spec.width_m = opt_num(v.first(), spec.width_m as f64)? as f32;
            spec.depth_m = opt_num(v.get(1), spec.depth_m as f64)? as f32;
            spec.ridge_h = opt_num(v.get(2), spec.ridge_h as f64)? as f32;
            spec.sori = opt_num(v.get(3), spec.sori as f64)? as f32;
            let md = build_kawara_roof_mesh(&spec).map_err(|e| e.to_string())?;
            Ok(Val::Shape(mesh_to_pieces(run, &md).into()))
        }
        "arch_block" => {
            let count_f = opt_num(v.first(), 10.0)?;
            if !count_f.is_finite() || count_f < 1.0 || count_f > 200.0 {
                return Err("arch_block: count must be in 1..=200".into());
            }
            let seed_f = opt_num(v.get(1), 2026.0)?;
            let block = generate_main_street_block(count_f.round() as usize, seed_f.max(0.0) as u64)
                .map_err(|e| e.to_string())?;
            let md = block.bake_combined_mesh();
            Ok(Val::Shape(mesh_to_pieces(run, &md).into()))
        }
        _ => Err(format!("unknown arch function {name}")),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn arch_words_compile_from_rz() {
        let cmds = crate::compile("show arch_building(\"storefront\", 12m, 3, 42, 10m)", &[])
            .expect("arch_building compiles");
        assert!(
            cmds.iter().any(|c| c["op"] == "create_mesh"),
            "arch_building must emit create_mesh commands"
        );
        let machiya_cmds = crate::compile("show arch_building(\"machiya\", 8.4m, 2, 42, 7m)", &[])
            .expect("machiya compiles");
        assert!(
            machiya_cmds.iter().any(|c| c["op"] == "create_mesh"),
            "machiya must emit create_mesh commands"
        );
        let roof_cmds = crate::compile("show kawara_roof(8.6m, 7.4m, 2.35m, 0.34)", &[])
            .expect("kawara_roof compiles");
        assert!(
            roof_cmds.iter().any(|c| c["op"] == "create_mesh"),
            "kawara_roof must emit create_mesh commands"
        );
        let block_cmds = crate::compile("show arch_block(4, 2026)", &[])
            .expect("arch_block compiles");
        assert!(
            block_cmds.iter().any(|c| c["op"] == "create_mesh"),
            "arch_block must emit create_mesh commands"
        );
    }
}
