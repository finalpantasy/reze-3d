//! Clean-room OpenUSD ASCII (`.usda`) exporter and structural verifier.
//!
//! Exports `ExportSceneView` into a `#usda 1.0` stage (`upAxis = "Y"`, `metersPerUnit = 1.0`)
//! with `Xform` hierarchy, `Mesh` prims (`points`, `normals`, `primvars:st`, `extent`,
//! `faceVertexCounts`, `faceVertexIndices`), and `UsdPreviewSurface` PBR materials (with
//! sidecar `UsdUVTexture` PNGs for color, bumps, shade, roughness and metal). Turning points become
//! a pivot, and the first clip becomes time samples on the parts. Lamps and cameras become
//! `SphereLight`, `DistantLight` and `Camera` prims. Bones are not carried over: the
//! report says so.

use reze_types::{
    Attachment,
    AlphaMode, ClipInterpolation, ClipPath, ClipTrack, ExportMeshEntry, ExportSceneView,
    GeneratedTextureMaps, LightDef, MaterialDef, NodeDef, RezeError, RezeResult,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

/// Options controlling `.usda` export.
#[derive(Debug, Clone)]
pub struct UsdaExportOptions {
    /// Root prim name (sanitized to a valid USD identifier). Defaults to `"Scene"`.
    pub default_prim: String,
    /// When true and exporting to a file, write the sidecar PNG textures referenced by
    /// `UsdUVTexture` shaders.
    pub write_textures: bool,
}

/// True when `path` targets an ASCII `.usda` file (case-insensitive, ignoring trailing spaces/dots).
pub fn is_usda_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim_end_matches([' ', '.']);
    Path::new(trimmed)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("usda"))
}

/// True when `path` targets any OpenUSD extension (`.usda`, `.usd`, `.usdc`, `.usdz`, case-insensitive).
pub fn is_usd_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim_end_matches([' ', '.']);
    Path::new(trimmed)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            e.eq_ignore_ascii_case("usda")
                || e.eq_ignore_ascii_case("usd")
                || e.eq_ignore_ascii_case("usdc")
                || e.eq_ignore_ascii_case("usdz")
        })
}

/// Refuses binary GLB writes targeting an OpenUSD path (`.usda`, `.usd`, `.usdc`, `.usdz`).
pub fn reject_usd_glb_target(path: &Path) -> RezeResult<()> {
    if is_usd_path(path) {
        return Err(RezeError::invalid(format!(
            "export_glb refuses to write binary GLB data to USD path '{}'",
            path.display()
        )));
    }
    let other = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    if let Some(e) = other.filter(|e| matches!(e.as_str(), "stl" | "3mf" | "fbx" | "obj" | "ply" | "blend")) {
        return Err(RezeError::invalid(format!(
            "this writes .glb data, so it will not be named '.{e}': '{}'. Write a .glb; reze convert makes .fbx, .stl and .3mf from it",
            path.display()
        )));
    }
    Ok(())
}

impl Default for UsdaExportOptions {
    fn default() -> Self {
        Self {
            default_prim: "Scene".to_string(),
            write_textures: true,
        }
    }
}

/// Summary returned by [`export_usda_file`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsdaExportReport {
    pub bytes_written: usize,
    pub mesh_count: usize,
    pub material_count: usize,
    pub textures_written: Vec<PathBuf>,
    /// What the model has and this file does not, in plain words.
    pub left_out: Vec<String>,
}

/// Time codes in one second. 24 is what readers assume; some, such as Blender, ignore any other number.
const RATE: f64 = 24.0;

/// Where the pictures of one texture set lie, seen from the stage.
struct Maps {
    color: Option<String>,
    normal: Option<String>,
    orm: Option<String>,
    /// a grey tint set is scaled by the material; other sets carry the values themselves
    tint: bool,
}

/// The moves of each part, by node.
type Moves<'a> = HashMap<&'a str, Vec<&'a ClipTrack>>;

/// The light or camera of each part, by node.
type Attached = BTreeMap<String, Attachment>;

fn left_out(view: &ExportSceneView<'_>) -> Vec<String> {
    let mut out = Vec::new();
    if !view.skeletons.is_empty() {
        out.push("bones and skin weights are left out; the skin stands in its rest pose".into());
    }
    if view.clips.len() > 1 {
        let rest: Vec<&str> = view.clips[1..].iter().map(|c| c.id.as_str()).collect();
        out.push(format!("a USD file has one timeline: it plays clip '{}', without {}", view.clips[0].id, rest.join(", ")));
    }
    if view.meshes.iter().any(|m| !m.data.colors.is_empty()) {
        out.push("colors painted on the points are left out".into());
    }
    if view.materials.iter().any(|(_, m)| m.imported.is_some()) {
        out.push("imported materials keep their plain color, roughness and metal only".into());
    }
    let ranged: Vec<&str> = view
        .attached
        .into_iter()
        .flatten()
        .filter(|(_, a)| matches!(a, Attachment::Light(l) if l.kind != "directional" && l.range.is_some()))
        .map(|(part, _)| part.as_str())
        .collect();
    if !ranged.is_empty() {
        out.push(format!("USD lights have no range: {} shine without end", ranged.join(", ")));
    }
    out
}

/// Per-mesh counts extracted by [`verify_usda_text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsdaMeshSummary {
    pub name: String,
    pub points: usize,
    pub faces: usize,
    pub indices: usize,
    pub max_index: Option<usize>,
}

/// Structural summary returned by [`verify_usda_text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsdaSummary {
    pub xforms: usize,
    pub materials: usize,
    /// Sphere and distant lights.
    pub lights: usize,
    pub cameras: usize,
    pub meshes: Vec<UsdaMeshSummary>,
}

#[inline]
fn clean_f32(v: f32, what: &str) -> RezeResult<f32> {
    if !v.is_finite() {
        return Err(RezeError::invalid(format!("usda export: non-finite {what} ({v})")));
    }
    Ok(if v == 0.0 { 0.0 } else { v })
}

#[inline]
fn clean_f64(v: f64, what: &str) -> RezeResult<f64> {
    if !v.is_finite() {
        return Err(RezeError::invalid(format!("usda export: non-finite {what} ({v})")));
    }
    Ok(if v == 0.0 { 0.0 } else { v })
}

/// Sanitize any string into a valid USD prim identifier (`[A-Za-z_][A-Za-z0-9_]*`).
pub fn sanitize_prim_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 1);
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || out.as_bytes()[0].is_ascii_digit() {
        out.insert(0, '_');
    }
    out
}

fn unique_prim_name(raw: &str, used: &mut HashSet<String>) -> String {
    let base = sanitize_prim_name(raw);
    if used.insert(base.clone()) {
        return base;
    }
    for suffix in 2u32.. {
        let cand = format!("{base}_{suffix}");
        if used.insert(cand.clone()) {
            return cand;
        }
    }
    unreachable!()
}

fn push_indent(out: &mut String, depth: usize) {
    for _ in 0..depth {
        out.push_str("    ");
    }
}

fn validate_node_acyclic(nodes: &[&NodeDef]) -> RezeResult<()> {
    let by_id: HashMap<&str, Option<&str>> =
        nodes.iter().map(|n| (n.id.as_str(), n.parent.as_deref())).collect();
    for node in nodes {
        let mut cur = node.parent.as_deref();
        let mut steps = 0usize;
        while let Some(pid) = cur {
            steps += 1;
            if pid == node.id || steps > nodes.len() {
                return Err(RezeError::invalid(format!(
                    "usda export: cyclic node parent chain involving '{}'",
                    node.id
                )));
            }
            cur = by_id.get(pid).copied().flatten();
        }
    }
    Ok(())
}

/// Export an [`ExportSceneView`] to a deterministic OpenUSD ASCII (`.usda`) string.
pub fn export_usda_string(
    view: &ExportSceneView<'_>,
    opts: &UsdaExportOptions,
) -> RezeResult<String> {
    export_usda_inner(view, opts, None)
}

/// Export an [`ExportSceneView`] atomically to `out_path` (plus optional sidecar PNG textures).
///
/// Any validation error fails BEFORE touching an existing file at `out_path`.
pub fn export_usda_file(
    view: &ExportSceneView<'_>,
    out_path: &Path,
    opts: &UsdaExportOptions,
) -> RezeResult<UsdaExportReport> {
    let tex_dir_name = opts.write_textures.then(|| {
        let stem = out_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("scene");
        format!("{}_textures", sanitize_prim_name(stem))
    });

    // Build and validate the entire stage first so any error leaves existing files untouched.
    let mut pending_textures: Vec<(String, &[u8])> = Vec::new();
    let tex_map: HashMap<&str, &GeneratedTextureMaps> =
        view.textures.iter().map(|(id, maps)| (*id, *maps)).collect();
    let mut tex_rel_paths: HashMap<String, Maps> = HashMap::new();
    if let Some(ref dir_name) = tex_dir_name {
        let mut used_tex_names = HashSet::new();
        let mut sorted_mats: Vec<&MaterialDef> = view.materials.iter().map(|(_, m)| *m).collect();
        sorted_mats.sort_by(|a, b| a.id.cmp(&b.id));
        for mat in sorted_mats {
            if let Some(ref tid) = mat.texture_id {
                if !tex_rel_paths.contains_key(tid) {
                    if let Some(maps) = tex_map.get(tid.as_str()) {
                        let stem = unique_prim_name(tid, &mut used_tex_names);
                        let mut put = |kind: &str, png| -> Option<String> {
                            let png: &[u8] = png;
                            if png.is_empty() {
                                return None;
                            }
                            let fname = format!("{stem}_{kind}.png");
                            let rel = format!("./{dir_name}/{fname}");
                            pending_textures.push((fname, png));
                            Some(rel)
                        };
                        let set = Maps {
                            color: put("albedo", &maps.albedo_png),
                            normal: put("normal", &maps.normal_png),
                            orm: put("orm", &maps.orm_png),
                            tint: maps.content_hash.contains(";tint=1"),
                        };
                        tex_rel_paths.insert(tid.clone(), set);
                    }
                }
            }
        }
    }

    let usda = export_usda_inner(view, opts, Some(&tex_rel_paths))?;

    // Write sidecar textures atomically if any were referenced.
    let mut textures_written = Vec::new();
    if let (Some(dir_name), false) = (tex_dir_name, pending_textures.is_empty()) {
        let parent = out_path.parent().unwrap_or_else(|| Path::new("."));
        let tex_dir = parent.join(&dir_name);
        std::fs::create_dir_all(&tex_dir)
            .map_err(|e| RezeError::io(format!("failed creating texture dir '{}': {e}", tex_dir.display())))?;
        for (fname, png_bytes) in pending_textures {
            let target = tex_dir.join(&fname);
            let out = reze_files::Out::new(&target)
                .map_err(|e| RezeError::io(format!("failed staging texture '{}': {e}", target.display())))?;
            {
                let mut f = std::fs::File::create(out.path())
                    .map_err(|e| RezeError::io(format!("failed creating '{}': {e}", out.path().display())))?;
                f.write_all(png_bytes)
                    .map_err(|e| RezeError::io(format!("failed writing '{}': {e}", out.path().display())))?;
            }
            out.done()
                .map_err(|e| RezeError::io(format!("failed committing '{}': {e}", target.display())))?;
            textures_written.push(target);
        }
    }

    // Write the .usda file atomically via reze_files::Out::new.
    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| RezeError::io(format!("failed creating output dir '{}': {e}", parent.display())))?;
        }
    }
    let out = reze_files::Out::new(out_path)
        .map_err(|e| RezeError::io(format!("failed staging '{}': {e}", out_path.display())))?;
    {
        let mut f = std::fs::File::create(out.path())
            .map_err(|e| RezeError::io(format!("failed creating '{}': {e}", out.path().display())))?;
        f.write_all(usda.as_bytes())
            .map_err(|e| RezeError::io(format!("failed writing '{}': {e}", out.path().display())))?;
    }
    out.done()
        .map_err(|e| RezeError::io(format!("failed committing '{}': {e}", out_path.display())))?;

    Ok(UsdaExportReport {
        bytes_written: usda.len(),
        mesh_count: view.meshes.len(),
        material_count: view.materials.len(),
        textures_written,
        left_out: left_out(view),
    })
}

fn export_usda_inner(
    view: &ExportSceneView<'_>,
    opts: &UsdaExportOptions,
    tex_rel_paths: Option<&HashMap<String, Maps>>,
) -> RezeResult<String> {
    validate_node_acyclic(&view.nodes)?;
    for (part, what) in view.attached.into_iter().flatten() {
        if !view.nodes.iter().any(|n| n.id == *part) {
            return Err(RezeError::not_found(format!("a light or camera belongs to part '{part}', which is not in this file")));
        }
        if let Some(problem) = what.problem() {
            return Err(RezeError::invalid(format!("the light or camera of part '{part}': {problem}")));
        }
    }

    let root = sanitize_prim_name(&opts.default_prim);
    let mut out = String::with_capacity(4096);
    let _ = writeln!(out, "#usda 1.0");
    let _ = writeln!(out, "(");
    let _ = writeln!(out, "    defaultPrim = \"{root}\"");
    let clip = view.clips.first();
    if let Some(c) = clip {
        let dur = clean_f64(c.duration_s, "clip length")?;
        if dur < 0.0 {
            return Err(RezeError::invalid(format!(
                "usda export: clip '{}' has negative duration ({dur})",
                c.id
            )));
        }
        let mut max_t = dur;
        for t in &c.tracks {
            for k in &t.keyframes {
                let kt = clean_f64(k.time_s, "key time")?;
                if kt < 0.0 {
                    return Err(RezeError::invalid(format!(
                        "usda export: key time ({kt}) cannot be negative"
                    )));
                }
                max_t = max_t.max(kt);
            }
        }
        let end = max_t * RATE;
        let _ = writeln!(out, "    startTimeCode = 0");
        let _ = writeln!(out, "    endTimeCode = {end}");
        let _ = writeln!(out, "    timeCodesPerSecond = {RATE}");
        let _ = writeln!(out, "    framesPerSecond = {RATE}");
    }
    let mut moves: Moves<'_> = HashMap::new();
    for t in clip.iter().flat_map(|c| &c.tracks) {
        moves.entry(t.node_id.as_str()).or_default().push(t);
    }
    let _ = writeln!(out, "    metersPerUnit = 1.0");
    let _ = writeln!(out, "    upAxis = \"Y\"");
    let _ = writeln!(out, ")");
    out.push('\n');
    let _ = writeln!(out, "def Xform \"{root}\"");
    let _ = writeln!(out, "{{");

    // 1. Materials scope
    let mut sorted_mats: Vec<&MaterialDef> = view.materials.iter().map(|(_, m)| *m).collect();
    sorted_mats.sort_by(|a, b| a.id.cmp(&b.id));
    let mut mat_prim_names: HashMap<&str, String> = HashMap::with_capacity(sorted_mats.len());
    let mut mat_by_id: HashMap<&str, &MaterialDef> = HashMap::with_capacity(sorted_mats.len());
    let mut used_mat_names = HashSet::new();

    if !sorted_mats.is_empty() {
        let _ = writeln!(out, "    def Scope \"Materials\"");
        let _ = writeln!(out, "    {{");
        for mat in &sorted_mats {
            let pname = unique_prim_name(&mat.id, &mut used_mat_names);
            mat_prim_names.insert(mat.id.as_str(), pname.clone());
            mat_by_id.insert(mat.id.as_str(), *mat);
            write_material(&mut out, &root, &pname, mat, tex_rel_paths)?;
        }
        let _ = writeln!(out, "    }}");
        out.push('\n');
    }

    // 2. Mesh lookup
    let mesh_map: HashMap<&str, &ExportMeshEntry<'_>> =
        view.meshes.iter().map(|m| (m.id, m)).collect();

    // 3. Node hierarchy (or standalone meshes if no nodes exist)
    if view.nodes.is_empty() {
        let mut sorted_meshes: Vec<&ExportMeshEntry<'_>> = view.meshes.iter().collect();
        sorted_meshes.sort_by(|a, b| a.id.cmp(b.id));
        let mut used_root = HashSet::new();
        used_root.insert("Materials".to_string());
        for entry in sorted_meshes {
            let mname = unique_prim_name(entry.id, &mut used_root);
            let mat_id = entry.material_id;
            write_mesh(&mut out, 1, &root, &mname, entry, mat_id, &mat_prim_names, &mat_by_id)?;
        }
    } else {
        let node_ids: HashSet<&str> = view.nodes.iter().map(|n| n.id.as_str()).collect();
        let mut children: BTreeMap<Option<&str>, Vec<&NodeDef>> = BTreeMap::new();
        for node in &view.nodes {
            let parent_key = node.parent.as_deref().filter(|p| node_ids.contains(p));
            children.entry(parent_key).or_default().push(*node);
        }
        for list in children.values_mut() {
            list.sort_by(|a, b| a.id.cmp(&b.id));
        }
        let mut used_root = HashSet::new();
        used_root.insert("Materials".to_string());
        if let Some(roots) = children.get(&None) {
            for node in roots {
                let nname = unique_prim_name(&node.id, &mut used_root);
                write_node(
                    &mut out,
                    1,
                    &root,
                    &nname,
                    node,
                    &moves,
                    view.attached,
                    &children,
                    &mesh_map,
                    &mat_prim_names,
                    &mat_by_id,
                )?;
            }
        }
    }

    let _ = writeln!(out, "}}");
    Ok(out)
}

fn write_material(
    out: &mut String,
    root: &str,
    pname: &str,
    mat: &MaterialDef,
    tex_rel_paths: Option<&HashMap<String, Maps>>,
) -> RezeResult<()> {
    let r = clean_f32(mat.base_color[0], "material base_color.r")?.clamp(0.0, 1.0);
    let g = clean_f32(mat.base_color[1], "material base_color.g")?.clamp(0.0, 1.0);
    let b = clean_f32(mat.base_color[2], "material base_color.b")?.clamp(0.0, 1.0);
    let a = clean_f32(mat.base_color[3], "material base_color.a")?.clamp(0.0, 1.0);
    let metallic = clean_f32(mat.metallic, "material metallic")?.clamp(0.0, 1.0);
    let roughness = clean_f32(mat.roughness, "material roughness")?.clamp(0.0, 1.0);
    let er = clean_f32(mat.emissive[0], "material emissive.r")?.max(0.0);
    let eg = clean_f32(mat.emissive[1], "material emissive.g")?.max(0.0);
    let eb = clean_f32(mat.emissive[2], "material emissive.b")?.max(0.0);

    let maps = mat
        .texture_id
        .as_ref()
        .and_then(|tid| tex_rel_paths.and_then(|m| m.get(tid)));

    let _ = writeln!(out, "        def Material \"{pname}\"");
    let _ = writeln!(out, "        {{");
    let _ = writeln!(
        out,
        "            token outputs:surface.connect = </{root}/Materials/{pname}/PreviewSurface.outputs:surface>"
    );
    let _ = writeln!(out, "            def Shader \"PreviewSurface\"");
    let _ = writeln!(out, "            {{");
    let _ = writeln!(out, "                uniform token info:id = \"UsdPreviewSurface\"");
    let color_tex = maps.and_then(|m| m.color.as_ref());
    let normal_tex = maps.and_then(|m| m.normal.as_ref());
    let orm_tex = maps.and_then(|m| m.orm.as_ref());
    let see_through = a < 1.0 || !matches!(mat.alpha_mode, AlphaMode::Opaque);
    if color_tex.is_some() {
        let _ = writeln!(
            out,
            "                color3f inputs:diffuseColor.connect = </{root}/Materials/{pname}/DiffuseTex.outputs:rgb>"
        );
    } else {
        let _ = writeln!(out, "                color3f inputs:diffuseColor = ({r}, {g}, {b})");
    }
    if orm_tex.is_some() {
        for (input, from) in [("occlusion", "r"), ("roughness", "g"), ("metallic", "b")] {
            let _ = writeln!(
                out,
                "                float inputs:{input}.connect = </{root}/Materials/{pname}/OrmTex.outputs:{from}>"
            );
        }
    } else {
        let _ = writeln!(out, "                float inputs:metallic = {metallic}");
        let _ = writeln!(out, "                float inputs:roughness = {roughness}");
    }
    if normal_tex.is_some() {
        let _ = writeln!(
            out,
            "                normal3f inputs:normal.connect = </{root}/Materials/{pname}/NormalTex.outputs:rgb>"
        );
    }
    if see_through && color_tex.is_some() {
        let _ = writeln!(
            out,
            "                float inputs:opacity.connect = </{root}/Materials/{pname}/DiffuseTex.outputs:a>"
        );
    } else if see_through {
        let _ = writeln!(out, "                float inputs:opacity = {a}");
    }
    if let AlphaMode::Mask { cutoff } = mat.alpha_mode {
        let c = clean_f32(cutoff, "material alpha cutoff")?.clamp(0.0, 1.0);
        let _ = writeln!(out, "                float inputs:opacityThreshold = {c}");
    }
    if er > 0.0 || eg > 0.0 || eb > 0.0 {
        let _ = writeln!(out, "                color3f inputs:emissiveColor = ({er}, {eg}, {eb})");
    }
    if let Some(cc) = mat.clearcoat {
        let f = clean_f32(cc.factor, "material clearcoat.factor")?.clamp(0.0, 1.0);
        let cr = clean_f32(cc.roughness, "material clearcoat.roughness")?.clamp(0.0, 1.0);
        let _ = writeln!(out, "                float inputs:clearcoat = {f}");
        let _ = writeln!(out, "                float inputs:clearcoatRoughness = {cr}");
    }
    let _ = writeln!(out, "                token outputs:surface");
    let _ = writeln!(out, "            }}");

    if color_tex.or(normal_tex).or(orm_tex).is_some() {
        let _ = writeln!(out, "            def Shader \"PrimvarReader\"");
        let _ = writeln!(out, "            {{");
        let _ = writeln!(out, "                uniform token info:id = \"UsdPrimvarReader_float2\"");
        let _ = writeln!(out, "                string inputs:varname = \"st\"");
        let _ = writeln!(out, "                float2 outputs:result");
        let _ = writeln!(out, "            }}");
    }
    let (rough, metal) = if maps.is_some_and(|m| m.tint) { (roughness, metallic) } else { (1.0, 1.0) };
    let sheets = [
        ("DiffuseTex", color_tex, "sRGB", Some([r, g, b, a]), None, &["float3 outputs:rgb", "float outputs:a"][..]),
        ("NormalTex", normal_tex, "raw", Some([2.0, 2.0, 2.0, 1.0]), Some([-1.0, -1.0, -1.0, 0.0]), &["float3 outputs:rgb"][..]),
        ("OrmTex", orm_tex, "raw", Some([1.0, rough, metal, 1.0]), None, &["float outputs:r", "float outputs:g", "float outputs:b"][..]),
    ];
    for (name, rel, space, scale, bias, gives) in sheets {
        let Some(rel) = rel else { continue };
        let _ = writeln!(out, "            def Shader \"{name}\"");
        let _ = writeln!(out, "            {{");
        let _ = writeln!(out, "                uniform token info:id = \"UsdUVTexture\"");
        let _ = writeln!(out, "                asset inputs:file = @{rel}@");
        let _ = writeln!(
            out,
            "                float2 inputs:st.connect = </{root}/Materials/{pname}/PrimvarReader.outputs:result>"
        );
        let _ = writeln!(out, "                token inputs:sourceColorSpace = \"{space}\"");
        let _ = writeln!(out, "                token inputs:wrapS = \"repeat\"");
        let _ = writeln!(out, "                token inputs:wrapT = \"repeat\"");
        for (what, v) in [("scale", scale.filter(|v| *v != [1.0; 4])), ("bias", bias)] {
            if let Some([x, y, z, w]) = v {
                let _ = writeln!(out, "                float4 inputs:{what} = ({x}, {y}, {z}, {w})");
            }
        }
        for g in gives {
            let _ = writeln!(out, "                {g}");
        }
        let _ = writeln!(out, "            }}");
    }

    let _ = writeln!(out, "        }}");
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn write_node(
    out: &mut String,
    depth: usize,
    root: &str,
    nname: &str,
    node: &NodeDef,
    moves: &Moves<'_>,
    attached: Option<&Attached>,
    children: &BTreeMap<Option<&str>, Vec<&NodeDef>>,
    mesh_map: &HashMap<&str, &ExportMeshEntry<'_>>,
    mat_prim_names: &HashMap<&str, String>,
    mat_by_id: &HashMap<&str, &MaterialDef>,
) -> RezeResult<()> {
    push_indent(out, depth);
    let _ = writeln!(out, "def Xform \"{nname}\"");
    push_indent(out, depth);
    let _ = writeln!(out, "{{");

    let tx = clean_f64(node.translation[0], "node translation.x")?;
    let ty = clean_f64(node.translation[1], "node translation.y")?;
    let tz = clean_f64(node.translation[2], "node translation.z")?;
    let qx = clean_f64(node.rotation[0], "node rotation.x")?;
    let qy = clean_f64(node.rotation[1], "node rotation.y")?;
    let qz = clean_f64(node.rotation[2], "node rotation.z")?;
    let qw = clean_f64(node.rotation[3], "node rotation.w")?;
    let sx = clean_f64(node.scale[0], "node scale.x")?;
    let sy = clean_f64(node.scale[1], "node scale.y")?;
    let sz = clean_f64(node.scale[2], "node scale.z")?;

    let qlen = (qx * qx + qy * qy + qz * qz + qw * qw).sqrt();
    let (qx, qy, qz, qw) = if qlen > 1e-12 {
        (qx / qlen, qy / qlen, qz / qlen, qw / qlen)
    } else {
        (0.0, 0.0, 0.0, 1.0)
    };

    let pivot = [0, 1, 2].map(|k| clean_f64(node.pivot[k], "node pivot"));
    let [px, py, pz] = pivot;
    let (px, py, pz) = (px?, py?, pz?);
    let has_t = tx.abs() > 1e-12 || ty.abs() > 1e-12 || tz.abs() > 1e-12;
    let has_r = qx.abs() > 1e-9 || qy.abs() > 1e-9 || qz.abs() > 1e-9 || (qw - 1.0).abs() > 1e-9;
    let has_s = (sx - 1.0).abs() > 1e-9 || (sy - 1.0).abs() > 1e-9 || (sz - 1.0).abs() > 1e-9;
    let track = |paths: &[ClipPath]| {
        moves.get(node.id.as_str()).and_then(|l| l.iter().find(|t| paths.contains(&t.path) && !t.keyframes.is_empty()))
    };
    let (move_t, move_r, move_s) =
        (track(&[ClipPath::Translation]), track(&[ClipPath::Rotation, ClipPath::AxisAngle]), track(&[ClipPath::Scale]));
    // turning and sizing happen about the pivot
    let has_p = (px.abs() > 1e-12 || py.abs() > 1e-12 || pz.abs() > 1e-12)
        && (has_r || has_s || move_r.is_some() || move_s.is_some());

    let mut ops: Vec<&str> = Vec::new();
    if has_t || move_t.is_some() {
        push_indent(out, depth + 1);
        let _ = writeln!(out, "double3 xformOp:translate = ({tx}, {ty}, {tz})");
        if let Some(t) = move_t {
            write_samples(out, depth + 1, "double3 xformOp:translate", t)?;
        }
        ops.push("\"xformOp:translate\"");
    }
    if has_p {
        push_indent(out, depth + 1);
        let _ = writeln!(out, "double3 xformOp:translate:pivot = ({px}, {py}, {pz})");
        ops.push("\"xformOp:translate:pivot\"");
    }
    if has_r || move_r.is_some() {
        push_indent(out, depth + 1);
        // OpenUSD quatf is scalar-first: (w, x, y, z).
        let _ = writeln!(out, "quatf xformOp:orient = ({qw}, {qx}, {qy}, {qz})");
        if let Some(t) = move_r {
            write_samples(out, depth + 1, "quatf xformOp:orient", t)?;
        }
        ops.push("\"xformOp:orient\"");
    }
    if has_s || move_s.is_some() {
        push_indent(out, depth + 1);
        let _ = writeln!(out, "float3 xformOp:scale = ({sx}, {sy}, {sz})");
        if let Some(t) = move_s {
            write_samples(out, depth + 1, "float3 xformOp:scale", t)?;
        }
        ops.push("\"xformOp:scale\"");
    }
    if has_p {
        ops.push("\"!invert!xformOp:translate:pivot\"");
    }
    if !ops.is_empty() {
        push_indent(out, depth + 1);
        let _ = writeln!(out, "uniform token[] xformOpOrder = [{}]", ops.join(", "));
    }

    let mut used_children = HashSet::new();
    if let Some(ref mid) = node.mesh_id {
        if let Some(entry) = mesh_map.get(mid.as_str()) {
            let mname = unique_prim_name(entry.id, &mut used_children);
            let mat_id = node.material_override.as_deref().or(entry.material_id);
            write_mesh(out, depth + 1, root, &mname, entry, mat_id, mat_prim_names, mat_by_id)?;
        }
    }
    if let Some(what) = attached.and_then(|a| a.get(&node.id)) {
        let aname = unique_prim_name(&node.id, &mut used_children);
        write_attached(out, depth + 1, &aname, what)?;
    }
    if let Some(kids) = children.get(&Some(node.id.as_str())) {
        for kid in kids {
            let kname = unique_prim_name(&kid.id, &mut used_children);
            write_node(
                out,
                depth + 1,
                root,
                &kname,
                kid,
                moves,
                attached,
                children,
                mesh_map,
                mat_prim_names,
                mat_by_id,
            )?;
        }
    }

    push_indent(out, depth);
    let _ = writeln!(out, "}}");
    Ok(())
}

/// Vertical and horizontal aperture, 16:9. Only their ratio to the focal length sets the view.
const APERTURE: (f64, f64) = (18.0, 32.0);

/// A light or camera as a prim inside its part. Both face the part's -z with +y up, as in glTF,
/// so it needs no transform of its own.
///
/// Brightness, from the UsdLux definitions. `intensity` is the luminance L in nits, and `normalize`
/// divides it by a size factor.
/// Sphere: the factor is the area 4 pi r^2, so L = i / (4 pi r^2). A sphere of even luminance L seen
/// from afar is a disk of area pi r^2, so it has I = L pi r^2 = i / 4 candela: i = 4 I.
/// Distant, of angular radius a: the factor is pi sin^2 a, so L = i / (pi sin^2 a). A surface facing
/// it gets L times the integral of cos over that cap, L pi sin^2 a = i lux: i is the lux itself.
fn write_attached(out: &mut String, depth: usize, name: &str, what: &Attachment) -> RezeResult<()> {
    let mut attrs: Vec<String> = Vec::new();
    let (kind, schema) = match what {
        Attachment::Light(l) => {
            let [r, g, b] = [0, 1, 2].map(|k| clean_f64(l.color[k], "light color"));
            attrs.push(format!("color3f inputs:color = ({}, {}, {})", r?, g?, b?));
            attrs.push("bool inputs:normalize = 1".into());
            let LightDef { intensity, inner, outer, .. } = *l;
            let intensity = clean_f64(intensity, "light intensity")?;
            if l.kind == "directional" {
                attrs.push("float inputs:angle = 0.53".into());
                attrs.push(format!("float inputs:intensity = {intensity}"));
                ("DistantLight", "")
            } else {
                attrs.push(format!("float inputs:intensity = {}", clean_f64(4.0 * intensity, "light intensity")?));
                attrs.push("float inputs:radius = 0.01".into());
                attrs.push("bool treatAsPoint = 1".into());
                if l.kind == "spot" {
                    // USD: full inside cone * (1 - softness), dark outside the cone; half angle in degrees
                    attrs.push(format!("float inputs:shaping:cone:angle = {}", outer.to_degrees() as f32));
                    attrs.push(format!("float inputs:shaping:cone:softness = {}", (1.0 - inner / outer) as f32));
                    ("SphereLight", "ShapingAPI")
                } else {
                    ("SphereLight", "")
                }
            }
        }
        Attachment::Camera(c) => {
            let (v, h) = APERTURE;
            attrs.push("token projection = \"perspective\"".into());
            attrs.push(format!("float verticalAperture = {v}"));
            attrs.push(format!("float horizontalAperture = {h}"));
            attrs.push(format!("float focalLength = {}", (v / (2.0 * (c.yfov / 2.0).tan())) as f32));
            attrs.push(format!("float2 clippingRange = ({}, {})", c.near, c.far));
            ("Camera", "")
        }
    };
    push_indent(out, depth);
    let _ = write!(out, "def {kind} \"{name}\"");
    if !schema.is_empty() {
        let _ = writeln!(out, " (");
        push_indent(out, depth + 1);
        let _ = writeln!(out, "prepend apiSchemas = [\"{schema}\"]");
        push_indent(out, depth);
        out.push(')');
    }
    out.push('\n');
    push_indent(out, depth);
    let _ = writeln!(out, "{{");
    for a in attrs {
        push_indent(out, depth + 1);
        let _ = writeln!(out, "{a}");
    }
    push_indent(out, depth);
    let _ = writeln!(out, "}}");
    Ok(())
}

/// One line per key. A stepped track holds each value until just before the next key,
/// guaranteeing strictly increasing timeCodes even on duplicate or micro-spaced keys.
fn write_samples(out: &mut String, depth: usize, what: &str, track: &ClipTrack) -> RezeResult<()> {
    let mut samples: Vec<(f64, String)> = Vec::with_capacity(track.keyframes.len());
    for k in &track.keyframes {
        let time_s = clean_f64(k.time_s, "key time")?;
        if time_s < 0.0 {
            return Err(RezeError::invalid(format!(
                "usda export: key time ({time_s}) cannot be negative"
            )));
        }
        let at = time_s * RATE;
        for x in &k.value {
            clean_f64(*x, "key value")?;
        }
        let text = match (track.path, &k.value[..]) {
            (ClipPath::AxisAngle, &[ax, ay, az, ang]) => {
                let [x, y, z, w] = reze_types::axis_angle_to_quat([ax, ay, az], ang)?;
                format!("({w}, {x}, {y}, {z})")
            }
            (ClipPath::Rotation, &[qx, qy, qz, qw]) => {
                let [x, y, z, w] = reze_types::normalize_quat([qx, qy, qz, qw])?;
                format!("({w}, {x}, {y}, {z})")
            }
            (ClipPath::Translation | ClipPath::Scale, &[x, y, z]) => format!("({x}, {y}, {z})"),
            _ => {
                return Err(RezeError::invalid(format!(
                    "usda export: a key of '{}' has {} numbers",
                    track.node_id,
                    k.value.len()
                )))
            }
        };
        samples.push((at, text));
    }
    samples.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut deduped: Vec<(f64, String)> = Vec::with_capacity(samples.len());
    for (at, text) in samples {
        if let Some(last) = deduped.last_mut().filter(|l| (at - l.0).abs() <= 1e-9) {
            last.1 = text;
        } else {
            deduped.push((at, text));
        }
    }

    push_indent(out, depth);
    let _ = writeln!(out, "{what}.timeSamples = {{");
    let mut prev: Option<(f64, String)> = None;
    for (at, text) in deduped {
        if let (ClipInterpolation::Step, Some((prev_at, prev_text))) = (track.interpolation, &prev) {
            let gap = at - *prev_at;
            if gap > 2e-6 {
                let hold_at = if gap > 2e-3 { at - 1e-3 } else { prev_at + 0.5 * gap };
                push_indent(out, depth + 1);
                let _ = writeln!(out, "{hold_at}: {prev_text},");
            }
        }
        push_indent(out, depth + 1);
        let _ = writeln!(out, "{at}: {text},");
        prev = Some((at, text));
    }
    push_indent(out, depth);
    let _ = writeln!(out, "}}");
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn write_mesh(
    out: &mut String,
    depth: usize,
    root: &str,
    mname: &str,
    entry: &ExportMeshEntry<'_>,
    mat_id: Option<&str>,
    mat_prim_names: &HashMap<&str, String>,
    mat_by_id: &HashMap<&str, &MaterialDef>,
) -> RezeResult<()> {
    let data = entry.data;
    let n_pts = data.positions.len();
    for (ti, tri) in data.indices.iter().enumerate() {
        for &idx in tri {
            if idx as usize >= n_pts {
                return Err(RezeError::invalid(format!(
                    "usda export: mesh '{}' triangle {ti} index {idx} out of bounds (points={n_pts})",
                    entry.id
                )));
            }
        }
    }

    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    let mut clean_pts = Vec::with_capacity(n_pts);
    for p in &data.positions {
        let x = clean_f32(p[0], "mesh position.x")?;
        let y = clean_f32(p[1], "mesh position.y")?;
        let z = clean_f32(p[2], "mesh position.z")?;
        min[0] = min[0].min(x);
        min[1] = min[1].min(y);
        min[2] = min[2].min(z);
        max[0] = max[0].max(x);
        max[1] = max[1].max(y);
        max[2] = max[2].max(z);
        clean_pts.push([x, y, z]);
    }
    if n_pts == 0 {
        min = [0.0; 3];
        max = [0.0; 3];
    }

    let mat_prim = mat_id.and_then(|id| mat_prim_names.get(id));
    let double_sided = mat_id
        .and_then(|id| mat_by_id.get(id))
        .is_some_and(|m| m.double_sided);

    push_indent(out, depth);
    if mat_prim.is_some() {
        let _ = writeln!(
            out,
            "def Mesh \"{mname}\" (\n{}    prepend apiSchemas = [\"MaterialBindingAPI\"]\n{})",
            "    ".repeat(depth),
            "    ".repeat(depth)
        );
    } else {
        let _ = writeln!(out, "def Mesh \"{mname}\"");
    }
    push_indent(out, depth);
    let _ = writeln!(out, "{{");

    push_indent(out, depth + 1);
    let _ = writeln!(out, "uniform token subdivisionScheme = \"none\"");
    if double_sided {
        push_indent(out, depth + 1);
        let _ = writeln!(out, "bool doubleSided = true");
    }
    push_indent(out, depth + 1);
    let _ = writeln!(
        out,
        "float3[] extent = [({}, {}, {}), ({}, {}, {})]",
        min[0], min[1], min[2], max[0], max[1], max[2]
    );

    // faceVertexCounts
    push_indent(out, depth + 1);
    out.push_str("int[] faceVertexCounts = [");
    for i in 0..data.indices.len() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push('3');
    }
    out.push_str("]\n");

    // faceVertexIndices
    push_indent(out, depth + 1);
    out.push_str("int[] faceVertexIndices = [");
    for (ti, tri) in data.indices.iter().enumerate() {
        if ti > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "{}, {}, {}", tri[0], tri[1], tri[2]);
    }
    out.push_str("]\n");

    // points
    push_indent(out, depth + 1);
    out.push_str("point3f[] points = [");
    for (i, p) in clean_pts.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "({}, {}, {})", p[0], p[1], p[2]);
    }
    out.push_str("]\n");

    // normals
    if data.normals.len() == n_pts && n_pts > 0 {
        push_indent(out, depth + 1);
        out.push_str("normal3f[] normals = [");
        for (i, n) in data.normals.iter().enumerate() {
            let nx = clean_f32(n[0], "mesh normal.x")?;
            let ny = clean_f32(n[1], "mesh normal.y")?;
            let nz = clean_f32(n[2], "mesh normal.z")?;
            let len = (nx * nx + ny * ny + nz * nz).sqrt();
            let (nx, ny, nz) = if len > 1e-6 {
                (nx / len, ny / len, nz / len)
            } else {
                (0.0, 1.0, 0.0)
            };
            if i > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "({nx}, {ny}, {nz})");
        }
        out.push_str("] (\n");
        push_indent(out, depth + 2);
        out.push_str("interpolation = \"vertex\"\n");
        push_indent(out, depth + 1);
        out.push_str(")\n");
    }

    // primvars:st (glTF V-down -> USD V-up)
    if data.uvs.len() == n_pts && n_pts > 0 {
        push_indent(out, depth + 1);
        out.push_str("texCoord2f[] primvars:st = [");
        for (i, uv) in data.uvs.iter().enumerate() {
            let u = clean_f32(uv[0], "mesh uv.u")?;
            let v = clean_f32(1.0 - uv[1], "mesh uv.v")?;
            if i > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "({u}, {v})");
        }
        out.push_str("] (\n");
        push_indent(out, depth + 2);
        out.push_str("interpolation = \"vertex\"\n");
        push_indent(out, depth + 1);
        out.push_str(")\n");
    }

    if let Some(mp) = mat_prim {
        push_indent(out, depth + 1);
        let _ = writeln!(out, "rel material:binding = </{root}/Materials/{mp}>");
    }

    push_indent(out, depth);
    let _ = writeln!(out, "}}");
    Ok(())
}

/// Clean-room structural verifier for `.usda` text:
/// checks `#usda 1.0` header, balanced delimiters, absence of `nan`/`inf` numeric tokens,
/// and per-mesh index bounds (`faceVertexIndices < points.len()`).
pub fn verify_usda_text(src: &str) -> Result<UsdaSummary, String> {
    if !src.starts_with("#usda 1.0") {
        return Err("missing '#usda 1.0' header".into());
    }

    // Check balanced delimiters outside string literals & asset paths.
    let mut stack: Vec<char> = Vec::new();
    let mut in_str = false;
    let mut in_asset = false;
    let mut escaped = false;
    let mut token = String::new();
    for ch in src.chars() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        if in_asset {
            if ch == '@' {
                in_asset = false;
            }
            continue;
        }
        if ch == '"' {
            in_str = true;
            token.clear();
            continue;
        }
        if ch == '@' {
            in_asset = true;
            token.clear();
            continue;
        }
        if ch.is_ascii_alphanumeric() || ch == '_' {
            token.push(ch);
        } else {
            if matches!(token.to_ascii_lowercase().as_str(), "nan" | "inf" | "infinity") {
                return Err(format!("non-finite numeric token '{token}' found in usda"));
            }
            token.clear();
        }
        match ch {
            '{' | '(' | '[' => stack.push(ch),
            '}' => {
                if stack.pop() != Some('{') {
                    return Err("unbalanced '}'".into());
                }
            }
            ')' => {
                if stack.pop() != Some('(') {
                    return Err("unbalanced ')'".into());
                }
            }
            ']' => {
                if stack.pop() != Some('[') {
                    return Err("unbalanced ']'".into());
                }
            }
            _ => {}
        }
    }
    if matches!(token.to_ascii_lowercase().as_str(), "nan" | "inf" | "infinity") {
        return Err(format!("non-finite numeric token '{token}' found in usda"));
    }
    if in_str || in_asset || !stack.is_empty() {
        return Err(format!("unclosed delimiter or literal: {stack:?}"));
    }

    // Parse prim declarations, timeline bounds, timeSamples monotonicity, and mesh arrays.
    let mut xforms = 0usize;
    let mut materials = 0usize;
    let (mut lights, mut cameras) = (0usize, 0usize);
    let mut meshes = Vec::new();
    let mut cur_mesh: Option<UsdaMeshSummary> = None;
    let mut mesh_brace_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut start_tc: Option<f64> = None;
    let mut end_tc: Option<f64> = None;
    let mut in_time_samples = false;
    let mut sample_brace_depth = 0usize;
    let mut last_sample_tc: Option<f64> = None;

    for raw_line in src.lines() {
        let line = raw_line.trim();
        if let Some(v) = line.strip_prefix("startTimeCode =") {
            let t = v.trim().parse::<f64>().map_err(|e| format!("bad startTimeCode: {e}"))?;
            if !t.is_finite() {
                return Err("non-finite startTimeCode".into());
            }
            start_tc = Some(t);
        } else if let Some(v) = line.strip_prefix("endTimeCode =") {
            let t = v.trim().parse::<f64>().map_err(|e| format!("bad endTimeCode: {e}"))?;
            if !t.is_finite() {
                return Err("non-finite endTimeCode".into());
            }
            end_tc = Some(t);
        }
        if in_time_samples && brace_depth == sample_brace_depth {
            if let Some((tc_raw, _)) = line.split_once(':') {
                let tc = tc_raw
                    .trim()
                    .parse::<f64>()
                    .map_err(|e| format!("bad timeSample key '{tc_raw}': {e}"))?;
                if !tc.is_finite() {
                    return Err(format!("non-finite timeSample key '{tc_raw}'"));
                }
                if let Some(prev) = last_sample_tc {
                    if !(tc > prev) {
                        return Err(format!(
                            "timeSamples keys must be strictly increasing ({prev} then {tc})"
                        ));
                    }
                }
                last_sample_tc = Some(tc);
            }
        }
        if line.contains(".timeSamples = {") {
            in_time_samples = true;
            sample_brace_depth = brace_depth + 1;
            last_sample_tc = None;
        }
        if let Some(rest) = line.strip_prefix("def Xform \"") {
            if rest.contains('"') {
                xforms += 1;
            }
        } else if let Some(rest) = line.strip_prefix("def Material \"") {
            if rest.contains('"') {
                materials += 1;
            }
        } else if line.starts_with("def SphereLight \"") || line.starts_with("def DistantLight \"") {
            lights += 1;
        } else if line.starts_with("def Camera \"") {
            cameras += 1;
        } else if let Some(rest) = line.strip_prefix("def Mesh \"") {
            if let Some(end) = rest.find('"') {
                cur_mesh = Some(UsdaMeshSummary {
                    name: rest[..end].to_string(),
                    points: 0,
                    faces: 0,
                    indices: 0,
                    max_index: None,
                });
                mesh_brace_depth = brace_depth + 1;
            }
        }

        if let Some(m) = cur_mesh.as_mut() {
            if let Some(arr) = extract_bracket_array(line, "int[] faceVertexCounts =") {
                let counts: Vec<usize> = arr
                    .split(',')
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| s.trim().parse::<usize>().map_err(|e| format!("bad count: {e}")))
                    .collect::<Result<_, _>>()?;
                m.faces = counts.len();
            } else if let Some(arr) = extract_bracket_array(line, "int[] faceVertexIndices =") {
                let idxs: Vec<usize> = arr
                    .split(',')
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| s.trim().parse::<usize>().map_err(|e| format!("bad index: {e}")))
                    .collect::<Result<_, _>>()?;
                m.indices = idxs.len();
                m.max_index = idxs.into_iter().max();
            } else if let Some(arr) = extract_bracket_array(line, "point3f[] points =") {
                m.points = arr.chars().filter(|&c| c == '(').count();
            }
        }

        for ch in line.chars() {
            if ch == '{' {
                brace_depth += 1;
            } else if ch == '}' {
                if in_time_samples && brace_depth == sample_brace_depth {
                    in_time_samples = false;
                    last_sample_tc = None;
                }
                if cur_mesh.is_some() && brace_depth == mesh_brace_depth {
                    let m = cur_mesh.take().unwrap();
                    if m.indices != m.faces * 3 {
                        return Err(format!(
                            "mesh '{}' has {} indices for {} faces",
                            m.name, m.indices, m.faces
                        ));
                    }
                    if let Some(mx) = m.max_index {
                        if mx >= m.points {
                            return Err(format!(
                                "mesh '{}' index {} out of bounds (points={})",
                                m.name, mx, m.points
                            ));
                        }
                    }
                    meshes.push(m);
                }
                brace_depth = brace_depth.saturating_sub(1);
            }
        }
    }
    if let (Some(s), Some(e)) = (start_tc, end_tc) {
        if e < s {
            return Err(format!("endTimeCode ({e}) < startTimeCode ({s})"));
        }
    }

    Ok(UsdaSummary {
        xforms,
        materials,
        lights,
        cameras,
        meshes,
    })
}

fn extract_bracket_array<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(prefix)?;
    let start = rest.find('[')? + 1;
    let end = rest.rfind(']')?;
    (start <= end).then(|| &rest[start..end])
}
