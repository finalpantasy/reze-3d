use crate::glb::{GltfNode, ParsedGlb};
use crate::receipt::{QaReceipt, Severity};
use glam::{DMat3, DMat4, DQuat, DVec3};
use reze_types::IntentSpec;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct NodeTrs {
    pub translation: DVec3,
    pub rotation: DQuat,
    pub scale: DVec3,
    pub raw_matrix: Option<DMat4>,
}

impl NodeTrs {
    pub fn to_mat4(&self) -> DMat4 {
        if let Some(m) = self.raw_matrix {
            m
        } else {
            DMat4::from_scale_rotation_translation(self.scale, self.rotation, self.translation)
        }
    }
}

pub struct SceneXformInfo {
    pub node_trs: Vec<NodeTrs>,
    pub parents: Vec<Option<usize>>,
    pub roots: Vec<usize>,
    pub rest_world_mats: Vec<DMat4>,
    pub name_to_index: HashMap<String, usize>,
}


#[derive(Debug)]
pub(crate) struct SelectorError {
    pub code: &'static str,
    pub message: String,
}
impl SelectorError {
    fn invalid(message:impl Into<String>)->Self{Self{code:"INTENT_PART_SELECTOR_INVALID",message:message.into()}}
}
pub(crate) fn selector_matches(nodes:&[GltfNode],name:&str)->Vec<usize>{
    nodes.iter().enumerate().filter_map(|(i,n)|(n.name.as_deref()==Some(name)).then_some(i)).collect()
}
fn escape_path(s:&str)->String{s.replace('~',"~0").replace('/',"~1")}
fn unescape_path(s:&str)->Result<String,SelectorError>{
    let mut out=String::new();let mut chars=s.chars();
    while let Some(c)=chars.next(){if c!='~'{out.push(c);continue} match chars.next(){Some('0')=>out.push('~'),Some('1')=>out.push('/'),_=>return Err(SelectorError::invalid("invalid JSON-pointer escape in @path selector"))}}
    Ok(out)
}
fn selector_label(nodes:&[GltfNode],parents:&[Option<usize>],i:usize)->String{
    let mut parts=Vec::new();let mut next=Some(i);let mut seen=HashSet::new();
    while let Some(ni)=next {
        if !seen.insert(ni){parts.push("<cycle>".into());break}
        let Some(node)=nodes.get(ni) else{parts.push(format!("<invalid#{ni}>"));break};
        parts.push(node.name.as_deref().map(escape_path).unwrap_or_else(||format!("<unnamed#{ni}>")));
        next=parents.get(ni).copied().flatten();
    }
    parts.reverse();format!("#{i} @path:/{}",parts.join("/"))
}
pub(crate) fn ambiguous_selector(nodes:&[GltfNode],parents:&[Option<usize>],name:&str,matches:&[usize])->SelectorError {
    SelectorError{code:"INTENT_PART_SELECTOR_AMBIGUOUS",message:format!("selector {name:?} matches {} nodes: {}; use an unambiguous @node:<index> or @path:/parent/child",matches.len(),matches.iter().map(|&i|selector_label(nodes,parents,i)).collect::<Vec<_>>().join(", "))}
}
pub(crate) fn unique_name_selector(nodes:&[GltfNode],parents:&[Option<usize>],name:&str)->Result<Option<usize>,SelectorError>{
    let matches=selector_matches(nodes,name);
    if matches.len()>1{return Err(ambiguous_selector(nodes,parents,name,&matches))}
    Ok(matches.first().copied())
}
// Exact literal names retain precedence, including names beginning @node: or @path:.
pub(crate) fn select_literal_or_explicit(nodes:&[GltfNode],parents:&[Option<usize>],roots:&[usize],name:&str)->Result<Option<usize>,SelectorError>{
    if let Some(i)=unique_name_selector(nodes,parents,name)?{return Ok(Some(i))}
    if let Some(raw)=name.strip_prefix("@node:"){
        if raw.is_empty()||!raw.bytes().all(|c|c.is_ascii_digit()){return Err(SelectorError::invalid("expected @node:<decimal index>"))}
        let i=raw.parse::<usize>().map_err(|_|SelectorError::invalid("node index out of range"))?;
        if i>=nodes.len(){return Err(SelectorError::invalid(format!("node index {i} out of bounds")))}
        return require_active_selector(nodes,parents,roots,name,i).map(Some);
    }
    if let Some(raw)=name.strip_prefix("@path:"){
        let raw=raw.strip_prefix('/').ok_or_else(||SelectorError::invalid("expected absolute @path:/root/child"))?;
        let mut candidates=roots.to_vec();
        let mut result=Vec::new();
        for seg in raw.split('/') {
            let part=unescape_path(seg)?;
            let mut matches:Vec<usize>=candidates.iter().copied().filter(|&i|nodes.get(i).is_some_and(|n|n.name.as_deref()==Some(part.as_str()))).collect();
            matches.sort_unstable();matches.dedup();
            if matches.is_empty(){return Err(SelectorError::invalid(format!("path component {part:?} not found")))}
            candidates=matches.iter().flat_map(|&i|nodes[i].children.iter().copied()).collect();
            candidates.sort_unstable();candidates.dedup();
            result=matches;
        }
        if result.len()>1{return Err(ambiguous_selector(nodes,parents,name,&result))}
        return Ok(result.first().copied())
    }
    Ok(None)
}
pub(crate) fn require_active_selector(nodes:&[GltfNode],parents:&[Option<usize>],roots:&[usize],name:&str,index:usize)->Result<usize,SelectorError>{
    let mut k=index;let mut seen=HashSet::new();
    loop {
        if k>=nodes.len()||!seen.insert(k){return Err(SelectorError::invalid(format!("invalid parent graph for selector {name:?}, node index {index}")))}
        if roots.contains(&k){return Ok(index)}
        let Some(parent)=parents.get(k).copied().flatten() else {
            return Err(SelectorError::invalid(format!("selector {name:?} resolves to inactive node {} (not reachable in the selected scene)",selector_label(nodes,parents,index))))
        };
        k=parent;
    }
}
pub(crate) fn report_selector_error(receipt:&mut QaReceipt,name:&str,e:SelectorError){
    receipt.coverage_complete=false;
    receipt.add_finding(Severity::Fail,e.code,name,format!("{}; selector rejected, spatial coverage incomplete",e.message));
}

// Conservative fast bound for the exact sequential affine arithmetic. Most
// ordinary assets do not need a per-vertex world transform just to prove
// finiteness. When the bound is large, inspect actual vertices and bounds.
#[inline]
fn world_point_unchecked_affine(m:&DMat4,p:DVec3)->DVec3 {
    // Same operation order as glam::DMat4::transform_point3, without an
    // affine-row assertion on already malformed matrix input.
    let mut r=m.x_axis*p.x;
    r=m.y_axis*p.y+r;
    r=m.z_axis*p.z+r;
    r=m.w_axis+r;
    r.truncate()
}

#[derive(Debug)]
pub(crate) struct WorldNumericIssue {
    code:&'static str,
    subject:String,
    message:&'static str,
}

pub(crate) fn find_world_numeric_issue(
    parsed:&ParsedGlb<'_>,
    meshes:&[crate::geom::DecodedMesh],
    mats:&[DMat4],
)->Option<WorldNumericIssue> {
    for (ni,node) in parsed.root.nodes.iter().enumerate() {
        let subject=||node.name.clone().unwrap_or_else(||format!("node[{ni}]"));
        let Some(m)=mats.get(ni) else {
            return Some(WorldNumericIssue{code:"WORLD_NUMERIC_COVERAGE_INCOMPLETE",
                subject:subject(),message:"missing world transform; spatial checks incomplete"});
        };
        if !m.is_finite() {
            return Some(WorldNumericIssue{code:"NON_FINITE_WORLD_TRANSFORM",subject:subject(),
                message:"composed world transform contains non-finite values; spatial checks incomplete"});
        }
        let Some(mesh)=node.mesh.and_then(|mi|meshes.get(mi)) else {continue};
        if mesh.positions.is_empty(){continue}
        let lo=mesh.local_aabb_min;
        let hi=mesh.local_aabb_max;
        let max_abs=lo.abs().max(hi.abs());
        let bound=m.x_axis.truncate().abs()*max_abs.x+
            m.y_axis.truncate().abs()*max_abs.y+
            m.z_axis.truncate().abs()*max_abs.z+
            m.w_axis.truncate().abs();
        // Margin ensures intermediate point/AABB products and sums are
        // finite for normal assets, avoiding a second full vertex scan.
        if lo.is_finite() && hi.is_finite() && bound.is_finite() &&
           bound.max_element()<=f64::MAX/4.0 {continue}
        if mesh.positions.iter().any(|&p|!world_point_unchecked_affine(m,p).is_finite()) {
            return Some(WorldNumericIssue{code:"NON_FINITE_WORLD_VERTEX",subject:subject(),
                message:"transformed mesh vertex is non-finite; spatial checks incomplete"});
        }
        // Explicitly validate the same AABB arithmetic used by motion.
        let c=(lo+hi)*0.5;
        let h=(hi-lo)*0.5;
        let wc=world_point_unchecked_affine(m,c);
        let wh=DVec3::new(
            m.x_axis.x.abs()*h.x+m.y_axis.x.abs()*h.y+m.z_axis.x.abs()*h.z,
            m.x_axis.y.abs()*h.x+m.y_axis.y.abs()*h.y+m.z_axis.y.abs()*h.z,
            m.x_axis.z.abs()*h.x+m.y_axis.z.abs()*h.y+m.z_axis.z.abs()*h.z);
        let wlo=wc-wh;let whi=wc+wh;
        if !wlo.is_finite() || !whi.is_finite() || (0..3).any(|k|wlo[k]>whi[k]) {
            return Some(WorldNumericIssue{code:"NON_FINITE_WORLD_BOUNDS",subject:subject(),
                message:"world bounding arithmetic is non-finite or unordered; spatial checks incomplete"});
        }
    }
    None
}

pub(crate) fn report_world_numeric(issue:WorldNumericIssue,context:&str,receipt:&mut QaReceipt) {
    receipt.add_finding(Severity::Fail,issue.code,&issue.subject,format!("{context}: {}",issue.message));
    receipt.coverage_complete=false;
}

pub(crate) fn validate_world_numeric(
    parsed:&ParsedGlb<'_>,meshes:&[crate::geom::DecodedMesh],mats:&[DMat4],
    context:&str,receipt:&mut QaReceipt,
)->bool {
    if let Some(issue)=find_world_numeric_issue(parsed,meshes,mats) {
        report_world_numeric(issue,context,receipt);
        false
    } else {true}
}

#[cfg(test)]
mod world_numeric_regressions {
    use crate::{verify_glb,GateStatus,IntentSpec};
    use serde_json::{json,Value};
    fn fixture(nodes:Value, size:f32, animated:bool)->Vec<u8>{
        fixture_with(nodes,size,animated.then_some(("scale",[1.,1.,1.,1e38,1e38,1e38])),false)
    }
    fn fixture_with(nodes:Value,size:f32,animation:Option<(&str,[f32;6])>,plane_yz:bool)->Vec<u8>{
        let mut bin=Vec::new();
        let mut views=Vec::<Value>::new();
        let mut accessors=Vec::<Value>::new();
        let mut add=|bytes:Vec<u8>,ct:u32,count:usize,kind:&str|{
            let offset=bin.len();let len=bytes.len();bin.extend(bytes);while bin.len()%4!=0{bin.push(0)}
            let view=views.len();views.push(json!({"buffer":0,"byteOffset":offset,"byteLength":len}));
            let acc=accessors.len();accessors.push(json!({"bufferView":view,"componentType":ct,"count":count,"type":kind}));acc
        };
        let f32s=|v:&[f32]|v.iter().flat_map(|x|x.to_le_bytes()).collect::<Vec<_>>();
        let pos=add(f32s(&if plane_yz {[0.,0.,0.,0.,size,0.,0.,0.,size]}else{[0.,0.,0.,size,0.,0.,0.,size,0.]}),5126,3,"VEC3");
        let nor=add(f32s(&if plane_yz {[1.,0.,0.,1.,0.,0.,1.,0.,0.]}else{[0.,0.,1.,0.,0.,1.,0.,0.,1.]}),5126,3,"VEC3");
        let idx=add([0u16,1,2].iter().flat_map(|x|x.to_le_bytes()).collect(),5123,3,"SCALAR");
        let anim=if let Some((path,values))=animation {
            let t=add(f32s(&[0.,1.]),5126,2,"SCALAR");
            let v=add(f32s(&values),5126,2,"VEC3");
            json!([{"name":"grow","samplers":[{"input":t,"output":v,"interpolation":if path=="translation" {"STEP"}else{"LINEAR"}}],"channels":[{"sampler":0,"target":{"node":1,"path":path}}]}])
        } else {json!([])};
        let root=json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],
          "nodes":nodes,"meshes":[{"name":"patch","primitives":[{"attributes":{"POSITION":pos,"NORMAL":nor},"indices":idx}]}],
          "animations":anim,"buffers":[{"byteLength":bin.len()}],"bufferViews":views,"accessors":accessors});
        let mut js=serde_json::to_vec(&root).unwrap();while js.len()%4!=0{js.push(b' ')}
        let mut out=Vec::new();out.extend(0x46546c67u32.to_le_bytes());out.extend(2u32.to_le_bytes());
        out.extend(((28+js.len()+bin.len())as u32).to_le_bytes());out.extend((js.len()as u32).to_le_bytes());out.extend(0x4e4f534au32.to_le_bytes());out.extend(js);
        out.extend((bin.len()as u32).to_le_bytes());out.extend(0x004e4942u32.to_le_bytes());out.extend(bin);out
    }
    #[test]
    fn rest_world_composition_and_transformed_vertex_overflow_fail() {
        let intent=IntentSpec{open_parts:vec!["patch".into()],..Default::default()};
        for (nodes,size,code) in [
            (json!([{"children":[1],"scale":[1e200,1e200,1e200]},{"name":"patch","mesh":0,"scale":[1e200,1e200,1e200]}]),1.,"NON_FINITE_WORLD_TRANSFORM"),
            (json!([{"children":[1],"translation":[1e308,0,0]},{"name":"patch","mesh":0,"translation":[1e308,0,0]}]),1.,"NON_FINITE_WORLD_TRANSFORM"),
            (json!([{"name":"patch","mesh":0,"scale":[1e300,1e300,1e300]}]),1e20,"NON_FINITE_WORLD_VERTEX"),
        ] {
            let q=verify_glb(&fixture(nodes,size,false),Some(&intent),None);
            assert_eq!(q.gate,GateStatus::Fail);
            assert!(!q.coverage_complete);
            assert!(q.findings.iter().any(|f|f.code==code));
        }
        let q=verify_glb(&fixture(json!([{"name":"patch","mesh":0,"scale":[1e100,1e100,1e100]}]),1e20,false),Some(&intent),None);
        assert_eq!(q.gate,GateStatus::PassScope);
    }
    #[test]
    fn explicit_clearance_unrepresentable_distance_is_not_a_pass() {
        let intent:IntentSpec=serde_json::from_value(json!({"open_parts":["patch","other"],"clearance_pairs":[{"a":"patch","b":"other","min_clearance_m":0.1}]})).unwrap();
        let nodes=|d:f64|json!([{"children":[1,2]},{"name":"patch","mesh":0},{"name":"other","mesh":0,"translation":[d,0,0]}]);
        for d in [1e200,1e100] {
            let q=verify_glb(&fixture(nodes(d),1.,false),Some(&intent),None);
            assert_eq!(q.gate,GateStatus::Fail);
            assert!(!q.coverage_complete);
            assert!(q.findings.iter().any(|f|f.code=="WORLD_SPATIAL_PRECISION_UNSUPPORTED"));
            assert_eq!(q.metrics.min_clearance_m,None);
        }
        let q=verify_glb(&fixture(nodes(1000.),1.,false),Some(&intent),None);
        assert_eq!(q.gate,GateStatus::PassScope);
        assert!(q.metrics.min_clearance_m.is_some_and(|d|d.is_finite()));
        // The independently guarded pair arithmetic remains exercised at a later sample.
        let nodes=json!([{"children":[1,2],"scale":[1e140,1,1]},{"name":"patch","mesh":0},{"name":"other","mesh":0,"translation":[2e-140,0,0]}]);
        let q=verify_glb(&fixture_with(nodes,1.,Some(("translation",[0.,0.,0.,1e38,0.,0.])),true),Some(&intent),None);
        assert_eq!(q.gate,GateStatus::Fail);
        assert!(!q.coverage_complete);
        assert!(q.findings.iter().any(|f|f.code=="NON_FINITE_CLEARANCE_DISTANCE"));
    }

    #[test]
    fn sampled_world_overflow_fails_and_does_not_report_clear_sweep() {
        let intent=IntentSpec{open_parts:vec!["patch".into()],required_clips:vec!["grow".into()],..Default::default()};
        let nodes=json!([{"children":[1],"scale":[1e300,1e300,1e300]},{"name":"patch","mesh":0}]);
        let q=verify_glb(&fixture(nodes,1.,true),Some(&intent),None);
        assert_eq!(q.gate,GateStatus::Fail);
        assert!(!q.coverage_complete);
        assert!(q.findings.iter().any(|f|f.code=="NON_FINITE_WORLD_TRANSFORM" && f.message.contains("grow")));
        assert_eq!(q.metrics.sweep_samples,0);
    }
}

fn check_matrix_3x3(m3: DMat3, nname: &str, receipt: &mut QaReceipt) {
    let det = m3.determinant();
    if !det.is_finite() {
        receipt.add_finding(
            Severity::Fail,
            "NON_FINITE_TRANSFORM",
            nname,
            "transform matrix determinant is non-finite",
        );
        return;
    }
    if det.abs() <= 1e-12 {
        receipt.add_finding(
            Severity::Fail,
            "ZERO_SCALE_TRANSFORM",
            nname,
            format!("singular/zero-scale transform determinant ({det:.3e})"),
        );
        return;
    }
    if det < 0.0 {
        receipt.add_finding(
            Severity::Fail,
            "NEGATIVE_SCALE_TRANSFORM",
            nname,
            format!("negative-determinant transform ({det:.3e}) flips handedness"),
        );
    }

    let c0 = m3.x_axis;
    let c1 = m3.y_axis;
    let c2 = m3.z_axis;
    let s0 = c0.length();
    let s1 = c1.length();
    let s2 = c2.length();
    let min_s = s0.min(s1).min(s2);
    let max_s = s0.max(s1).max(s2);
    if min_s > 0.0 && max_s / min_s > 1e4 {
        receipt.add_finding(
            Severity::Review,
            "ILL_CONDITIONED_TRANSFORM",
            nname,
            format!("transform scale condition ratio {:.3e} > 1e4", max_s / min_s),
        );
    }
    let sh01 = (c0.dot(c1) / (s0 * s1)).abs();
    let sh12 = (c1.dot(c2) / (s1 * s2)).abs();
    let sh20 = (c2.dot(c0) / (s2 * s0)).abs();
    let max_shear = sh01.max(sh12).max(sh20);
    if max_shear > 1e-3 {
        receipt.add_finding(
            Severity::Fail,
            "TRANSFORM_SHEAR",
            nname,
            format!("sheared transform matrix (max cosine {max_shear:.3e} > 1e-3)"),
        );
    }
}

fn parse_node_trs(node: &GltfNode, nname: &str, receipt: &mut QaReceipt) -> NodeTrs {
    let has_trs = node.translation.is_some() || node.rotation.is_some() || node.scale.is_some();
    if node.matrix.is_some() && has_trs {
        receipt.add_finding(
            Severity::Fail,
            "GLTF_MATRIX_AND_TRS",
            nname,
            "node defines both 'matrix' and TRS properties",
        );
    }

    if let Some(arr) = node.matrix {
        if !arr.iter().all(|v| v.is_finite()) {
            receipt.add_finding(
                Severity::Fail,
                "NON_FINITE_TRANSFORM",
                nname,
                "node matrix contains NaN/Inf",
            );
            return NodeTrs {
                translation: DVec3::ZERO,
                rotation: DQuat::IDENTITY,
                scale: DVec3::ONE,
                raw_matrix: Some(DMat4::IDENTITY),
            };
        }
        let mat = DMat4::from_cols_array(&arr);
        let row3 = [mat.x_axis.w, mat.y_axis.w, mat.z_axis.w, mat.w_axis.w];
        if (row3[0]).abs() > 1e-5
            || (row3[1]).abs() > 1e-5
            || (row3[2]).abs() > 1e-5
            || (row3[3] - 1.0).abs() > 1e-5
        {
            receipt.add_finding(
                Severity::Fail,
                "NON_AFFINE_MATRIX",
                nname,
                format!("matrix bottom row {:?} != [0,0,0,1]", row3),
            );
        }
        let m3 = DMat3::from_mat4(mat);
        check_matrix_3x3(m3, nname, receipt);
        return NodeTrs {
            translation: mat.w_axis.truncate(),
            rotation: DQuat::IDENTITY,
            scale: DVec3::ONE,
            raw_matrix: Some(mat),
        };
    }

    let t = node.translation.unwrap_or([0.0, 0.0, 0.0]);
    if !t.iter().all(|v| v.is_finite()) {
        receipt.add_finding(
            Severity::Fail,
            "NON_FINITE_TRANSLATION",
            nname,
            "translation contains NaN/Inf",
        );
    }
    let translation = DVec3::new(t[0], t[1], t[2]);

    let r = node.rotation.unwrap_or([0.0, 0.0, 0.0, 1.0]);
    let rot_quat = if !r.iter().all(|v| v.is_finite()) {
        receipt.add_finding(
            Severity::Fail,
            "NON_FINITE_ROTATION",
            nname,
            "rotation quaternion contains NaN/Inf",
        );
        DQuat::IDENTITY
    } else {
        let len = (r[0] * r[0] + r[1] * r[1] + r[2] * r[2] + r[3] * r[3]).sqrt();
        if (len - 1.0).abs() > 1e-3 || len == 0.0 {
            receipt.add_finding(
                Severity::Fail,
                "NON_UNIT_QUATERNION",
                nname,
                format!("rotation quaternion length {len:.6} != 1"),
            );
            DQuat::IDENTITY
        } else {
            DQuat::from_xyzw(r[0], r[1], r[2], r[3]).normalize()
        }
    };

    let s = node.scale.unwrap_or([1.0, 1.0, 1.0]);
    if !s.iter().all(|v| v.is_finite()) {
        receipt.add_finding(
            Severity::Fail,
            "NON_FINITE_SCALE",
            nname,
            "scale contains NaN/Inf",
        );
    } else if s[0] <= 0.0 || s[1] <= 0.0 || s[2] <= 0.0 {
        receipt.add_finding(
            Severity::Fail,
            "NON_POSITIVE_SCALE",
            nname,
            format!("scale {:?} has zero or negative component", s),
        );
    } else if s[0] <= 1e-9 || s[1] <= 1e-9 || s[2] <= 1e-9 {
        receipt.add_finding(
            Severity::Fail,
            "ZERO_SCALE_TRANSFORM",
            nname,
            format!("scale {:?} is near zero", s),
        );
    }
    let scale = DVec3::new(s[0], s[1], s[2]);

    NodeTrs {
        translation,
        rotation: rot_quat,
        scale,
        raw_matrix: None,
    }
}

fn extract_reze_pivot(extras: &Option<serde_json::Value>) -> Option<[f64; 3]> {
    let arr = extras.as_ref()?.get("reze_pivot")?.as_array()?;
    if arr.len() != 3 {
        return None;
    }
    Some([arr[0].as_f64()?, arr[1].as_f64()?, arr[2].as_f64()?])
}

pub fn analyze_transforms_and_instances(
    parsed: &ParsedGlb<'_>,
    intent: Option<&IntentSpec>,
    receipt: &mut QaReceipt,
) -> SceneXformInfo {
    let root = &parsed.root;
    let n = root.nodes.len();
    let mut parents: Vec<Option<usize>> = vec![None; n];
    let mut name_to_index: HashMap<String, usize> = HashMap::new();
    let mut node_trs = Vec::with_capacity(n);

    for (ni, node) in root.nodes.iter().enumerate() {
        let nname = node.name.clone().unwrap_or_else(|| format!("node[{ni}]"));
        if let Some(ref name) = node.name {
            name_to_index.insert(name.clone(), ni);
        }
        node_trs.push(parse_node_trs(node, &nname, receipt));
        for &ci in &node.children {
            if ci < n && parents[ci].is_none() {
                parents[ci] = Some(ni);
            }
        }
    }

    let roots: Vec<usize> = if let Some(s_idx) = root.scene.or_else(|| (!root.scenes.is_empty()).then_some(0)) {
        root.scenes
            .get(s_idx)
            .map(|sc| sc.nodes.iter().copied().filter(|&i| i < n).collect())
            .unwrap_or_default()
    } else {
        (0..n).filter(|&i| parents[i].is_none()).collect()
    };

    let mut rest_world_mats = vec![DMat4::IDENTITY; n];
    let mut visited = vec![false; n];
    let mut mesh_ref_counts: HashMap<usize, usize> = HashMap::new();
    let mut mesh_instances = 0usize;

    fn dfs_world(
        u: usize,
        parent_mat: DMat4,
        nodes: &[GltfNode],
        trs: &[NodeTrs],
        visited: &mut [bool],
        world_mats: &mut [DMat4],
        mesh_ref_counts: &mut HashMap<usize, usize>,
        mesh_instances: &mut usize,
    ) {
        if u >= nodes.len() || visited[u] {
            return;
        }
        visited[u] = true;
        let w = parent_mat * trs[u].to_mat4();
        world_mats[u] = w;
        if let Some(mi) = nodes[u].mesh {
            *mesh_instances += 1;
            *mesh_ref_counts.entry(mi).or_insert(0) += 1;
        }
        for &c in &nodes[u].children {
            dfs_world(
                c,
                w,
                nodes,
                trs,
                visited,
                world_mats,
                mesh_ref_counts,
                mesh_instances,
            );
        }
    }

    for &r in &roots {
        dfs_world(
            r,
            DMat4::IDENTITY,
            &root.nodes,
            &node_trs,
            &mut visited,
            &mut rest_world_mats,
            &mut mesh_ref_counts,
            &mut mesh_instances,
        );
    }

    let unique_meshes = mesh_ref_counts.len();
    let instanced_meshes = mesh_ref_counts.values().filter(|&&c| c >= 2).count();

    receipt.metrics.node_count = n;
    receipt.metrics.unique_meshes = unique_meshes;
    receipt.metrics.mesh_instances = mesh_instances;
    receipt.metrics.instanced_meshes = instanced_meshes;
    receipt.metrics.material_count = root.materials.len();
    receipt.metrics.animation_count = root.animations.len();

    // Pivot verification: <id>__pivot + <id>__geom + extras.reze_pivot
    let mut checked_pivots = HashSet::new();
    for (ni, node) in root.nodes.iter().enumerate() {
        let Some(ref name) = node.name else { continue };
        if let Some(base) = name.strip_suffix("__pivot") {
            checked_pivots.insert(base.to_string());
            if node.mesh.is_some() {
                receipt.add_finding(
                    Severity::Fail,
                    "PIVOT_NODE_HAS_MESH",
                    name,
                    "pivot node must be meshless",
                );
            }
            let geom_name = format!("{base}__geom");
            let geom_child = node.children.iter().copied().find(|&ci| {
                root.nodes
                    .get(ci)
                    .and_then(|c| c.name.as_deref())
                    == Some(geom_name.as_str())
            });
            let Some(gi) = geom_child else {
                receipt.add_finding(
                    Severity::Fail,
                    "PIVOT_MISSING_GEOM",
                    name,
                    format!("pivot node lacks child '{geom_name}'"),
                );
                continue;
            };

            let geom_node = &root.nodes[gi];
            let Some(rp) = extract_reze_pivot(&geom_node.extras) else {
                receipt.add_finding(
                    Severity::Fail,
                    "MISSING_PIVOT_METADATA",
                    &geom_name,
                    "geom child missing extras.reze_pivot [x,y,z]",
                );
                continue;
            };
            let expected_geom_t = DVec3::new(-rp[0], -rp[1], -rp[2]);
            let actual_geom_t = node_trs[gi].translation;
            let diff = (actual_geom_t - expected_geom_t).length();
            if diff > 1e-5 {
                receipt.add_finding(
                    Severity::Fail,
                    "PIVOT_OFFSET_MISMATCH",
                    &geom_name,
                    format!(
                        "geom translation {:?} != -reze_pivot {:?} (diff {diff:.3e} m)",
                        actual_geom_t.to_array(),
                        rp
                    ),
                );
            }
        } else if let Some(base) = name.strip_suffix("__geom") {
            let pivot_name = format!("{base}__pivot");
            let valid_parent = parents[ni]
                .and_then(|pi| root.nodes.get(pi))
                .and_then(|p| p.name.as_deref())
                == Some(pivot_name.as_str());
            if !valid_parent {
                receipt.add_finding(
                    Severity::Fail,
                    "GEOM_MISSING_PIVOT_PARENT",
                    name,
                    format!("geom node parent is not '{pivot_name}'"),
                );
            }
        }
    }

    if let Some(intent) = intent {
        // Resolve names once, including ambiguity, rather than scan all nodes for every
        // expected pivot and every nested assembly group.
        let mut pivot_names: HashMap<&str, (usize, bool)> = HashMap::new();
        if !intent.expected_pivots.is_empty() {
            for (i, node) in root.nodes.iter().enumerate() {
                if let Some(name) = node.name.as_deref() {
                    pivot_names.entry(name).and_modify(|entry| entry.1 = true).or_insert((i, false));
                }
            }
        }
        let unique = |name: &str| pivot_names.get(name).map_or((None, false), |&(i, duplicate)| (Some(i), duplicate));
        for ep in &intent.expected_pivots {
            let expected = DVec3::from_array(ep.pivot);
            let explicit_syntax=ep.node_id.starts_with("@node:")||ep.node_id.starts_with("@path:");
            let explicit=if explicit_syntax && selector_matches(&root.nodes,&ep.node_id).is_empty(){
                match select_literal_or_explicit(&root.nodes,&parents,&roots,&ep.node_id){
                    Ok(v)=>v,Err(e)=>{report_selector_error(receipt,&ep.node_id,e);continue}
                }
            }else{None};
            let selected_name=explicit.and_then(|i|root.nodes[i].name.as_deref()).unwrap_or(ep.node_id.as_str());
            let logical=selected_name.strip_suffix("__pivot").filter(|_|explicit.is_some()).unwrap_or(selected_name);
            let pivot_name = format!("{logical}__pivot");
            let geom_name = format!("{logical}__geom");

            {
                if !expected.is_finite() || !ep.tol_m.is_finite() || ep.tol_m < 0.0 || ep.node_id.trim().is_empty() {
                    receipt.add_finding(Severity::Fail, "INVALID_EXPECTED_PIVOT", &ep.node_id, "expected pivot and nonnegative tolerance must be finite, and ID nonempty");
                    continue;
                }
                let (legacy_p,dup_p,legacy_g,dup_g)=if let Some(i)=explicit {
                    if root.nodes[i].name.as_deref()==Some(pivot_name.as_str()) {
                        let matches:Vec<_>=root.nodes[i].children.iter().copied().filter(|&c|root.nodes.get(c).is_some_and(|n|n.name.as_deref()==Some(geom_name.as_str()))).collect();
                        if matches.len()>1 {report_selector_error(receipt,&ep.node_id,ambiguous_selector(&root.nodes,&parents,&geom_name,&matches));continue;}
                        (Some(i),false,matches.first().copied(),false)
                    } else {(None,false,None,false)}
                } else {
                    let (lp,dp)=unique(&pivot_name);let(lg,dg)=unique(&geom_name);(lp,dp,lg,dg)
                };
                if dup_p || dup_g {
                    for name in [&pivot_name,&geom_name] {
                        let m=selector_matches(&root.nodes,name);
                        if m.len()>1 {
                            let error=ambiguous_selector(&root.nodes,&parents,name,&m);
                            receipt.coverage_complete=false;
                            receipt.add_finding(Severity::Fail,"EXPECTED_PIVOT_AMBIGUOUS",&ep.node_id,error.message);
                        }
                    }
                    continue;
                }
                if legacy_p.is_none() && legacy_g.is_none() {
                    let native = root.asset.generator.as_deref().is_some_and(|g| g.starts_with("reze-export/"));
                    let (group,dup)=explicit.map_or_else(||unique(&ep.node_id),|i|(Some(i),false));
                    if dup {
                        let error=ambiguous_selector(&root.nodes,&parents,&ep.node_id,&selector_matches(&root.nodes,&ep.node_id));
                        receipt.coverage_complete=false;
                        receipt.add_finding(Severity::Fail,"EXPECTED_PIVOT_AMBIGUOUS",&ep.node_id,error.message);
                        continue;
                    }
                    if let Some(i)=group.filter(|&i|!visited[i]) {
                        receipt.coverage_complete=false;
                        receipt.add_finding(Severity::Fail,"EXPECTED_PIVOT_MISSING",&ep.node_id,format!("selected pivot group {} is inactive (not reachable in the selected scene)",selector_label(&root.nodes,&parents,i)));
                        continue;
                    }
                    let Some(pi) = group.filter(|&i| native && visited[i]) else {
                        receipt.add_finding(Severity::Fail, "EXPECTED_PIVOT_MISSING", &ep.node_id, "neither legacy pivot nor reachable native part group found");
                        continue;
                    };
                    let group = &root.nodes[pi];
                    let mut count = 0usize;
                    let mut valid = group.mesh.is_none() && group.skin.is_none();
                    // A native "nothing()" part is a valid assembly parent. Recognize its
                    // nested native geometry, without accepting an empty locator or arbitrary mesh.
                    let mut pending = vec![pi];
                    let mut seen = HashSet::new();
                    while let Some(gi) = pending.pop() {
                        if !seen.insert(gi) { valid = false; continue; }
                        let g = &root.nodes[gi];
                        let Some(name) = g.name.as_deref() else { valid = false; continue; };
                        valid &= g.mesh.is_none() && g.skin.is_none() && (explicit==Some(gi)||!unique(name).1) && visited[gi];
                        let prefix = format!("{name}_");
                        for &ci in &g.children {
                            let Some(child) = root.nodes.get(ci) else { valid = false; continue; };
                            if !visited[ci] || parents[ci] != Some(gi) || child.skin.is_some() {
                                valid = false; continue;
                            }
                            if let Some(mi) = child.mesh {
                                count += 1;
                                let named = root.meshes.get(mi).and_then(|m| m.name.as_deref()).is_some_and(|m| m.starts_with(&prefix) && child.name.as_deref() == Some(format!("{m}_node").as_str()));
                                let local = node_trs[ci].to_mat4();
                                let identity = (0..4).all(|c| (local.col(c) - DMat4::IDENTITY.col(c)).length() <= 1e-9);
                                valid &= named && child.children.is_empty() && identity;
                            } else {
                                pending.push(ci);
                            }
                        }
                    }
                    if !valid || count == 0 {
                        receipt.add_finding(Severity::Fail, "EXPECTED_PIVOT_INVALID_NATIVE_GROUP", &ep.node_id, "native pivot requires meshless group with reachable, identity native geometry descendants");
                        continue;
                    }
                    let actual = rest_world_mats[pi].w_axis.truncate();
                    let diff = (actual - expected).length();
                    if !actual.is_finite() || !diff.is_finite() || diff > ep.tol_m {
                        receipt.add_finding(Severity::Fail, "EXPECTED_PIVOT_MISMATCH", &ep.node_id, format!("native rest world pivot {:?} != expected {:?} (diff {diff:.3e} > tol {:.3e})", actual.to_array(), ep.pivot, ep.tol_m));
                    }
                    continue;
                }
                let Some(pi) = legacy_p else {
                    receipt.add_finding(
                        Severity::Fail,
                        "EXPECTED_PIVOT_MISSING",
                        &ep.node_id,
                        format!("expected pivot node '{pivot_name}' not found"),
                    );
                    continue;
                };
                let Some(gi) = legacy_g else {
                    receipt.add_finding(
                        Severity::Fail,
                        "EXPECTED_PIVOT_GEOM_MISSING",
                        &ep.node_id,
                        format!("expected geom node '{geom_name}' not found"),
                    );
                    continue;
                };
                let inactive=[pi,gi].into_iter().filter(|&i|!visited[i]).collect::<Vec<_>>();
                if !inactive.is_empty() {
                    receipt.coverage_complete=false;
                    receipt.add_finding(Severity::Fail,"EXPECTED_PIVOT_INVALID_LEGACY_GROUP",&ep.node_id,format!("selected legacy pivot/geom inactive: {} (not reachable in selected scene)",inactive.iter().map(|&i|selector_label(&root.nodes,&parents,i)).collect::<Vec<_>>().join(", ")));
                    continue;
                }
                if parents[gi] != Some(pi) {
                    receipt.add_finding(Severity::Fail, "EXPECTED_PIVOT_INVALID_LEGACY_GROUP", &ep.node_id, "legacy pivot/geom are not a reachable parent-child pair");
                    continue;
                }
                if root.nodes[pi].mesh.is_some() {
                    receipt.add_finding(
                        Severity::Fail,
                        "PIVOT_NODE_HAS_MESH",
                        &pivot_name,
                        "expected pivot node has a mesh attached",
                    );
                }
                if let Some(rp) = extract_reze_pivot(&root.nodes[gi].extras) {
                    let diff = (DVec3::from_array(rp) - expected).length();
                    if diff > ep.tol_m {
                        receipt.add_finding(
                            Severity::Fail,
                            "EXPECTED_PIVOT_MISMATCH",
                            &ep.node_id,
                            format!(
                                "extras.reze_pivot {:?} != expected {:?} (diff {diff:.3e} > tol {:.3e})",
                                rp, ep.pivot, ep.tol_m
                            ),
                        );
                    }
                }
                let g_diff = (node_trs[gi].translation + expected).length();
                if g_diff > ep.tol_m {
                    receipt.add_finding(
                        Severity::Fail,
                        "EXPECTED_PIVOT_OFFSET_MISMATCH",
                        &geom_name,
                        format!(
                            "geom translation {:?} != -expected_pivot {:?} (diff {g_diff:.3e})",
                            node_trs[gi].translation.to_array(),
                            ep.pivot
                        ),
                    );
                }
            }
        }
    }

    SceneXformInfo {
        node_trs,
        parents,
        roots,
        rest_world_mats,
        name_to_index,
    }
}

#[cfg(test)]
mod explicit_selector_unit_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn path_escaping_ambiguity_literal_and_inactive_index() {
        let root:crate::glb::GltfRoot=serde_json::from_value(json!({"asset":{"version":"2.0"},"nodes":[
            {"name":"r","children":[2,3]},{"name":"r","children":[4]},{"name":"x/y"},{"name":"x/y"},{"name":"z~q"},{"name":"@node:1"}, {"name":"unreachable"}]
        })).unwrap();
        let parents=[None,None,Some(0),Some(0),Some(1),None,None];
        let roots=[0,1,5];
        let resolve=|n|select_literal_or_explicit(&root.nodes,&parents,&roots,n);
        assert_eq!(resolve("@node:1").unwrap(),Some(5)); // literal precedence
        assert_eq!(resolve("@node:01").unwrap(),Some(1));
        assert_eq!(resolve("@path:/r/z~0q").unwrap(),Some(4)); // full path disambiguates root
        assert_eq!(resolve("@path:/r/x~1y").unwrap_err().code,"INTENT_PART_SELECTOR_AMBIGUOUS");
        assert!(resolve("@node:6").is_err());
        assert!(resolve("@path:/r/~2").is_err());
    }
}
