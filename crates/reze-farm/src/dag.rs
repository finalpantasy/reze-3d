use crate::cas::sha256_hex;
use reze_export::export_glb_bytes;
use reze_geom::{eval_geom_op, generate_collision_proxy, generate_lod_chain};
use reze_ops::{CollisionProxyKind, GeomOp, LodConfig};
use reze_qa::verify_glb;
use reze_render::{render_preview, RenderMode};
use reze_tex::generate_textures;
use reze_types::{
    ExportMeshEntry, ExportSceneView, GeneratedTextureMaps, MatId, MaterialDef, MeshData, MeshId,
    NodeDef, PartId, ScalarInput, TextureDef, TextureRecipe,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    MeshGen,
    LodGen,
    PbrTexGen,
    ExportAndQa,
    CpuPbrRender,
}

impl TaskKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::MeshGen => "mesh_gen",
            Self::LodGen => "lod_gen",
            Self::PbrTexGen => "pbr_tex_gen",
            Self::ExportAndQa => "export_and_qa",
            Self::CpuPbrRender => "cpu_pbr_render",
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "mesh_gen" => Ok(Self::MeshGen),
            "lod_gen" => Ok(Self::LodGen),
            "pbr_tex_gen" => Ok(Self::PbrTexGen),
            "export_and_qa" => Ok(Self::ExportAndQa),
            "cpu_pbr_render" => Ok(Self::CpuPbrRender),
            other => Err(format!("unknown TaskKind '{other}'")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskParams {
    pub asset_idx: usize,
    pub tex_size: u32,
    pub render_w: u32,
    pub render_h: u32,
    /// Non-semantic metadata used to exercise Salsa early-cutoff memoization.
    pub metadata_tag: String,
}

impl TaskParams {
    /// Canonical bytes excluding non-semantic `metadata_tag`? No — `input_sig` includes
    /// `canonical_bytes_with_meta()` so metadata edits re-run the root task, while the
    /// root task produces identical artifact bytes and `semantic_digest` so downstream
    /// tasks cut off early via Salsa memoization!
    pub fn input_canonical_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FarmTaskSpec {
    pub id: usize,
    pub key: String,
    pub kind: TaskKind,
    pub deps: Vec<(usize, String)>,
    pub params: TaskParams,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LodBundle {
    lods: Vec<MeshData>,
    proxy_tris: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct QaBundle {
    glb_sha256: String,
    glb_len: usize,
    gate: String,
    total_triangles: usize,
    receipt_digest: String,
    #[serde(default)]
    qa_contract_version: Option<String>,
    #[serde(default)]
    coverage_complete: bool,
}

/// Farm currently produces no-intent diagnostics, never asset authorization.
pub(crate) fn current_qa_bundle(bytes: &[u8]) -> bool {
    fn digest(s: &str) -> bool { s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()) }
    serde_json::from_slice::<QaBundle>(bytes).is_ok_and(|b| {
        b.qa_contract_version.as_deref() == Some(reze_qa::QA_CONTRACT_VERSION)
            && !b.coverage_complete
            && matches!(b.gate.as_str(), "Review" | "Fail")
            && digest(&b.glb_sha256) && digest(&b.receipt_digest)
            && b.glb_len >= 12
    })
}

pub fn build_100_task_production_dag(
    tex_size: u32,
    render_w: u32,
    render_h: u32,
) -> Vec<FarmTaskSpec> {
    let assets = 20usize;
    let mut tasks = Vec::with_capacity(assets * 5);

    // 0..20: MeshGen (roots)
    for i in 0..assets {
        tasks.push(FarmTaskSpec {
            id: i,
            key: format!("asset_{i:02}_01_mesh"),
            kind: TaskKind::MeshGen,
            deps: vec![],
            params: TaskParams {
                asset_idx: i,
                tex_size,
                render_w,
                render_h,
                metadata_tag: "v1".to_string(),
            },
        });
    }

    // 20..40: LodGen (depends on MeshGen[i])
    for i in 0..assets {
        tasks.push(FarmTaskSpec {
            id: assets + i,
            key: format!("asset_{i:02}_02_lod"),
            kind: TaskKind::LodGen,
            deps: vec![(i, "mesh".to_string())],
            params: TaskParams {
                asset_idx: i,
                tex_size,
                render_w,
                render_h,
                metadata_tag: "v1".to_string(),
            },
        });
    }

    // 40..60: PbrTexGen (roots)
    for i in 0..assets {
        tasks.push(FarmTaskSpec {
            id: 2 * assets + i,
            key: format!("asset_{i:02}_03_pbr_tex"),
            kind: TaskKind::PbrTexGen,
            deps: vec![],
            params: TaskParams {
                asset_idx: i,
                tex_size,
                render_w,
                render_h,
                metadata_tag: "v1".to_string(),
            },
        });
    }

    // 60..80: ExportAndQa (depends on LodGen[i] + PbrTexGen[i])
    for i in 0..assets {
        tasks.push(FarmTaskSpec {
            id: 3 * assets + i,
            key: format!("asset_{i:02}_04_export_qa"),
            kind: TaskKind::ExportAndQa,
            deps: vec![
                (assets + i, "lod".to_string()),
                (2 * assets + i, "tex".to_string()),
            ],
            params: TaskParams {
                asset_idx: i,
                tex_size,
                render_w,
                render_h,
                metadata_tag: "v1".to_string(),
            },
        });
    }

    // 80..100: CpuPbrRender (depends on LodGen[i] + PbrTexGen[i])
    for i in 0..assets {
        tasks.push(FarmTaskSpec {
            id: 4 * assets + i,
            key: format!("asset_{i:02}_05_render_pbr"),
            kind: TaskKind::CpuPbrRender,
            deps: vec![
                (assets + i, "lod".to_string()),
                (2 * assets + i, "tex".to_string()),
            ],
            params: TaskParams {
                asset_idx: i,
                tex_size,
                render_w,
                render_h,
                metadata_tag: "v1".to_string(),
            },
        });
    }

    tasks
}

fn build_asset_geom_op(asset_idx: usize) -> GeomOp {
    let variant = asset_idx % 4;
    let scale = 0.75 + (asset_idx as f64) * 0.025;
    match variant {
        0 => GeomOp::Sphere {
            r: ScalarInput::Number(0.85 * scale),
            segs: 48,
        },
        1 => GeomOp::Torus {
            major_r: ScalarInput::Number(0.70 * scale),
            minor_r: ScalarInput::Number(0.24 * scale),
            maj_segs: 48,
            min_segs: 24,
        },
        2 => GeomOp::Cylinder {
            r: ScalarInput::Number(0.55 * scale),
            h: ScalarInput::Number(1.30 * scale),
            segs: 48,
        },
        _ => GeomOp::Cone {
            r1: ScalarInput::Number(0.70 * scale),
            r2: ScalarInput::Number(0.25 * scale),
            h: ScalarInput::Number(1.25 * scale),
            segs: 48,
        },
    }
}

fn build_asset_material_and_tex(asset_idx: usize, tex_size: u32) -> (MaterialDef, TextureDef) {
    let idx = asset_idx as u64 + 1;
    let (recipe, metallic, roughness, base_color) = match asset_idx % 4 {
        0 => (
            TextureRecipe::BrushedMetal {
                base_color: [0.72, 0.74, 0.78],
                roughness_base: Some(0.28),
                streak_strength: Some(0.22),
                radial: false,
                normal_strength: Some(0.35),
                seed: idx,
            },
            0.88,
            0.28,
            [0.72, 0.74, 0.78, 1.0],
        ),
        1 => (
            TextureRecipe::WeatheredPaint {
                base_color: [0.22, 0.44, 0.62],
                panel_grid: [4, 4],
                rivet_spacing: 16,
                edge_wear: 0.30,
                seed: idx,
            },
            0.25,
            0.52,
            [0.22, 0.44, 0.62, 1.0],
        ),
        2 => (
            TextureRecipe::MoldedRubber {
                base_color: [0.08, 0.08, 0.09],
                tread_ribs: 18,
                tread_depth: 0.5,
                sidewall_rings: 3,
                seed: idx,
            },
            0.0,
            0.85,
            [0.08, 0.08, 0.09, 1.0],
        ),
        _ => (
            TextureRecipe::AnodizedTitanium {
                base_color: [0.54, 0.56, 0.62],
                metallic: Some(0.85),
                roughness_base: Some(0.32),
                radial: true,
                normal_strength: Some(0.30),
                seed: idx,
            },
            0.85,
            0.32,
            [0.54, 0.56, 0.62, 1.0],
        ),
    };
    let tex_id = format!("tex_{asset_idx:02}");
    let mat_id = format!("mat_{asset_idx:02}");
    let tex_def = TextureDef {
        id: tex_id.clone(),
        size: tex_size,
        recipe,
    };
    let mat_def = MaterialDef {
        id: mat_id,
        base_color,
        metallic,
        roughness,
        texture_id: Some(tex_id),
        ..Default::default()
    };
    (mat_def, tex_def)
}

/// Executes a single REZE DAG task inside a worker OS process and returns
/// `(deterministic_output_bytes, salsa_semantic_digest)`.
pub fn execute_task(
    kind: TaskKind,
    params: &TaskParams,
    inputs: &HashMap<String, Vec<u8>>,
) -> Result<(Vec<u8>, String), String> {
    match kind {
        TaskKind::MeshGen => {
            let op = build_asset_geom_op(params.asset_idx);
            let (mesh, _) = eval_geom_op(&op, true).map_err(|e| format!("eval_geom_op: {e}"))?;
            let bytes = serde_json::to_vec(&mesh).map_err(|e| e.to_string())?;
            let sem = sha256_hex(&bytes);
            Ok((bytes, sem))
        }
        TaskKind::LodGen => {
            let mesh_bytes = inputs
                .get("mesh")
                .ok_or_else(|| "LodGen missing 'mesh' input blob".to_string())?;
            let mesh: MeshData =
                serde_json::from_slice(mesh_bytes).map_err(|e| format!("mesh decode: {e}"))?;
            let lods = generate_lod_chain(
                &mesh,
                &LodConfig {
                    ratios: vec![0.60, 0.30],
                    target_error: 0.02,
                    lock_borders: true,
                },
            )
            .map_err(|e| format!("generate_lod_chain: {e}"))?;
            let proxy = generate_collision_proxy(&mesh, CollisionProxyKind::ConvexHull)
                .map_err(|e| format!("generate_collision_proxy: {e}"))?;
            let bundle = LodBundle {
                lods,
                proxy_tris: proxy.indices.len(),
            };
            let bytes = serde_json::to_vec(&bundle).map_err(|e| e.to_string())?;
            let sem = sha256_hex(&bytes);
            Ok((bytes, sem))
        }
        TaskKind::PbrTexGen => {
            let (_, tex_def) = build_asset_material_and_tex(params.asset_idx, params.tex_size);
            let maps = generate_textures(&tex_def).map_err(|e| format!("generate_textures: {e}"))?;
            let bytes = serde_json::to_vec(&maps).map_err(|e| e.to_string())?;
            let sem = sha256_hex(&bytes);
            Ok((bytes, sem))
        }
        TaskKind::ExportAndQa => {
            let lod_bytes = inputs
                .get("lod")
                .ok_or_else(|| "ExportAndQa missing 'lod' input blob".to_string())?;
            let tex_bytes = inputs
                .get("tex")
                .ok_or_else(|| "ExportAndQa missing 'tex' input blob".to_string())?;
            let bundle: LodBundle =
                serde_json::from_slice(lod_bytes).map_err(|e| format!("lod decode: {e}"))?;
            let maps: GeneratedTextureMaps =
                serde_json::from_slice(tex_bytes).map_err(|e| format!("tex decode: {e}"))?;
            let mesh = bundle
                .lods
                .first()
                .ok_or_else(|| "LodBundle empty".to_string())?;

            let (mat_def, tex_def) =
                build_asset_material_and_tex(params.asset_idx, params.tex_size);
            let node = NodeDef {
                id: format!("node_{:02}", params.asset_idx),
                handle: PartId(params.asset_idx as u64 + 1),
                parent: None,
                pivot: [0.0; 3],
                translation: [0.0; 3],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0; 3],
                mesh_id: Some("mesh_lod0".to_string()),
                material_override: Some(mat_def.id.clone()),
                skin_id: None,
            };
            let view = ExportSceneView {
                materials: vec![(MatId(1), &mat_def)],
                textures: vec![(tex_def.id.as_str(), &maps)],
                meshes: vec![ExportMeshEntry {
                    id: "mesh_lod0",
                    handle: MeshId(1),
                    material_id: Some(mat_def.id.as_str()),
                    data: mesh,
                }],
                nodes: vec![&node],
                skeletons: vec![],
                clips: vec![],
                attached: None,
            };
            let glb_bytes =
                export_glb_bytes(&view, true).map_err(|e| format!("export_glb_bytes: {e}"))?;
            let receipt = verify_glb(&glb_bytes, None, None);
            let qa_bundle = QaBundle {
                glb_sha256: receipt.glb_sha256.clone(),
                glb_len: glb_bytes.len(),
                gate: format!("{:?}", receipt.gate),
                total_triangles: receipt.metrics.total_triangles,
                receipt_digest: receipt.receipt_digest,
                qa_contract_version: Some(reze_qa::QA_CONTRACT_VERSION.into()),
                coverage_complete: receipt.coverage_complete,
            };
            let bytes = serde_json::to_vec(&qa_bundle).map_err(|e| e.to_string())?;
            let sem = sha256_hex(&bytes);
            Ok((bytes, sem))
        }
        TaskKind::CpuPbrRender => {
            let lod_bytes = inputs
                .get("lod")
                .ok_or_else(|| "CpuPbrRender missing 'lod' input blob".to_string())?;
            let tex_bytes = inputs
                .get("tex")
                .ok_or_else(|| "CpuPbrRender missing 'tex' input blob".to_string())?;
            let bundle: LodBundle =
                serde_json::from_slice(lod_bytes).map_err(|e| format!("lod decode: {e}"))?;
            let maps: GeneratedTextureMaps =
                serde_json::from_slice(tex_bytes).map_err(|e| format!("tex decode: {e}"))?;
            let mesh = bundle
                .lods
                .first()
                .ok_or_else(|| "LodBundle empty".to_string())?;

            let (mat_def, tex_def) =
                build_asset_material_and_tex(params.asset_idx, params.tex_size);
            let node = NodeDef {
                id: format!("node_{:02}", params.asset_idx),
                handle: PartId(params.asset_idx as u64 + 1),
                parent: None,
                pivot: [0.0; 3],
                translation: [0.0; 3],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0; 3],
                mesh_id: Some("mesh_lod0".to_string()),
                material_override: Some(mat_def.id.clone()),
                skin_id: None,
            };
            let view = ExportSceneView {
                materials: vec![(MatId(1), &mat_def)],
                textures: vec![(tex_def.id.as_str(), &maps)],
                meshes: vec![ExportMeshEntry {
                    id: "mesh_lod0",
                    handle: MeshId(1),
                    material_id: Some(mat_def.id.as_str()),
                    data: mesh,
                }],
                nodes: vec![&node],
                skeletons: vec![],
                clips: vec![],
                attached: None,
            };
            let uniq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let tmp_png = std::env::temp_dir().join(format!(
                "reze_farm_render_{}_{}_{}.png",
                std::process::id(),
                params.asset_idx,
                uniq
            ));
            let res = render_preview(
                &view,
                &tmp_png,
                params.render_w,
                params.render_h,
                None,
                None,
                RenderMode::Pbr,
            );
            let read_res = match res {
                Ok(_) => fs::read(&tmp_png).map_err(|e| format!("read tmp png: {e}")),
                Err(e) => Err(format!("render_preview: {e}")),
            };
            let _ = fs::remove_file(&tmp_png);
            let png_bytes = read_res?;
            let sem = sha256_hex(&png_bytes);
            Ok((png_bytes, sem))
        }
    }
}
