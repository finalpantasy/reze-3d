//! Opt-in static axial annular-joint checks from decoded GLB geometry.
//! Not automatic recognition, continuous motion, or mechanical certification.
use crate::{geom::DecodedMesh, glb::ParsedGlb, receipt::{QaReceipt,Severity}, xform::SceneXformInfo};
use glam::{DVec2,DVec3};
use reze_types::intent::{RequiredAxialJoint, AxialJointScope};
use std::collections::{BTreeMap,BTreeSet,HashMap,HashSet};

const WELD_M:f64=2e-7;
const EVENT_M:f64=2e-7;
const MAX_SAMPLES:usize=4096;
const MAX_TRIANGLES:usize=200_000;
const MAX_WORK:usize=30_000_000;

#[derive(Clone,Copy)]
struct Contour { lo:f64, hi:f64, contains:bool }
type Tri=[DVec3;3];
type Issues=BTreeMap<&'static str,(usize,f64,String)>;

fn valid_range(v:[f64;2],strict:bool)->bool {v[0].is_finite()&&v[1].is_finite()&&v[0]>0.0&&(if strict {v[1]>v[0]} else {v[1]>=v[0]})}
fn issue(issues:&mut Issues, code:&'static str,s:f64,detail:impl Into<String>){
    let v=issues.entry(code).or_insert_with(||(0,s,detail.into()));v.0+=1;
}
fn report(receipt:&mut QaReceipt, subject:&str, issues:Issues){
    for (code,(count,s,d)) in issues {receipt.add_finding(Severity::Fail,code,subject,format!("{count} failures; first at axial {s:.9} m: {d}"));}
}
fn cross(a:DVec2,b:DVec2)->f64{a.x*b.y-a.y*b.x}
fn contour(poly:&[DVec2])->Result<Contour,String>{
    if poly.len()<3{return Err("fewer than 3 contour points".into())}
    let (mut lo,mut hi,mut angle)=(f64::INFINITY,0.0f64,0.0f64);
    let (mut positive,mut negative)=(false,false);
    for i in 0..poly.len(){
        let a=poly[i];let b=poly[(i+1)%poly.len()];let d=b-a;let l2=d.length_squared();
        if l2<=0.0{return Err("zero-length edge".into())}
        lo=lo.min((a+d*((-a.dot(d)/l2).clamp(0.0,1.0))).length()); hi=hi.max(a.length());
        let delta=cross(a,b).atan2(a.dot(b));angle+=delta;positive|=delta>1e-8;negative|=delta< -1e-8;
    }
    if !(lo.is_finite()&&hi.is_finite()&&lo>1e-12){return Err("invalid or axis-touching contour".into())}
    let contains=angle.abs()>std::f64::consts::PI;
    if contains&&((angle.abs()-std::f64::consts::TAU).abs()>1e-5||(positive&&negative)){return Err("non-simple or non-star-shaped enclosing contour unsupported".into())}
    Ok(Contour{lo,hi,contains})
}
fn point_id(p:DVec2,points:&mut Vec<DVec2>,buckets:&mut HashMap<(i64,i64),Vec<usize>>)->Result<usize,String>{
    if !p.is_finite()||p.abs().max_element()>1e7{return Err("slice coordinate out of bounds".into())}
    let key=((p.x/WELD_M).floor() as i64,(p.y/WELD_M).floor() as i64);
    for dx in -1..=1{for dy in -1..=1{
        if let Some(ids)=buckets.get(&(key.0+dx,key.1+dy)){
            for &i in ids{if points[i].distance_squared(p)<=WELD_M*WELD_M{return Ok(i)}}
        }
    }}
    let i=points.len();points.push(p);buckets.entry(key).or_default().push(i);Ok(i)
}
fn section(tris:&[Tri],s:f64)->Result<Vec<Contour>,String>{
    let mut points=Vec::new();let mut buckets=HashMap::new();let mut edges=BTreeSet::new();
    for tr in tris{
        let mut cut=[DVec2::ZERO;2];let mut n=0;
        for (i,j) in [(0,1),(1,2),(2,0)]{
            let a=tr[i];let b=tr[j];let u=a.z-s;let v=b.z-s;
            if (u<0.0&&v>0.0)||(u>0.0&&v<0.0){
                let p=a+(b-a)*(-u/(v-u));if n>=2{return Err("ambiguous slice intersection".into())}
                cut[n]=DVec2::new(p.x,p.y);n+=1;
            }
        }
        if n==2 {
            let a=point_id(cut[0],&mut points,&mut buckets)?;let b=point_id(cut[1],&mut points,&mut buckets)?;
            if a!=b{edges.insert((a.min(b),a.max(b)));}
        }
    }
    let mut adj=vec![Vec::new();points.len()];
    for (a,b) in edges{adj[a].push(b);adj[b].push(a);}
    if adj.iter().any(|n| !n.is_empty()&&n.len()!=2){return Err("slice not closed degree-2 loops".into())}
    let mut unseen:BTreeSet<usize>=adj.iter().enumerate().filter_map(|(i,n)|(!n.is_empty()).then_some(i)).collect();
    let mut out=Vec::new();
    while let Some(&first)=unseen.iter().next(){
        let(mut i,mut prev)=(first,usize::MAX);let mut poly=Vec::new();
        loop{
            if !unseen.remove(&i){return Err("non-simple slice traversal".into())}
            poly.push(points[i]);let n=&adj[i];let next=if n[0]==prev{n[1]}else{n[0]};
            if next==first{break}prev=i;i=next;
        }
        out.push(contour(&poly)?);
    }
    Ok(out)
}
fn sample_planes(tris:&[&[Tri]],lo:f64,hi:f64,spacing:f64)->Result<Vec<f64>,String>{
    if !(lo.is_finite()&&hi.is_finite()&&hi>lo){return Err("invalid axial span".into())}
    let mut events=vec![lo,hi];
    for ts in tris{for t in *ts{for p in t{if lo<p.z&&p.z<hi{events.push(p.z)}}}}
    events.sort_by(f64::total_cmp);
    let mut uniq=vec![lo];
    for x in events.into_iter().skip(1){
        if x-*uniq.last().unwrap()>EVENT_M{uniq.push(x)}
    }
    if hi-*uniq.last().unwrap()>EVENT_M{uniq.push(hi)}else{*uniq.last_mut().unwrap()=hi}
    let mut out=Vec::new();
    for w in uniq.windows(2){
        let n=((w[1]-w[0])/spacing).ceil().max(1.0);
        if !n.is_finite()||n>MAX_SAMPLES as f64{return Err("sample budget exceeded".into())}
        let n=n as usize;
        if out.len()+3*n>MAX_SAMPLES{return Err("sample budget exceeded".into())}
        for i in 0..n{for f in [0.23,0.51,0.79]{out.push(w[0]+(w[1]-w[0])*(i as f64+f)/n as f64)}}
    }
    if out.is_empty(){return Err("no valid sample planes".into())}Ok(out)
}
fn frame(axis:[f64;3])->Result<[DVec3;3],String>{
    let a=DVec3::from_array(axis);if !a.is_finite()||!a.length_squared().is_finite()||a.length_squared()<1e-24{return Err("invalid axis direction".into())}
    let a=a.normalize();let candidates=[DVec3::X,DVec3::Y,DVec3::Z];
    let e=*candidates.iter().min_by(|x,y|a.dot(**x).abs().total_cmp(&a.dot(**y).abs())).unwrap();
    let u=a.cross(e).normalize();let v=a.cross(u);Ok([u,v,a])
}
fn axial_node(parsed:&ParsedGlb<'_>,xf:&SceneXformInfo,active:&HashSet<usize>,name:&str)->Result<usize,String>{
    let i=crate::xform::select_literal_or_explicit(&parsed.root.nodes,&xf.parents,&xf.roots,name).map_err(|e|e.message)?;
    if let Some(i)=i {
        if !active.contains(&i){return Err(format!("selector {name:?} resolves to inactive node #{i} {:?} (not reachable in selected scene)",parsed.root.nodes[i].name))}
        if parsed.root.nodes[i].mesh.is_some(){return Ok(i)}
    }
    Err(format!("expected one exact active mesh node {name:?}; got 0"))
}
fn world_triangles(parsed:&ParsedGlb<'_>,meshes:&[DecodedMesh],xf:&SceneXformInfo,active:&HashSet<usize>,name:&str,origin:DVec3,f:[DVec3;3])->Result<Vec<Tri>,String>{
    let i=axial_node(parsed,xf,active,name)?;let n=&parsed.root.nodes[i];
    if n.skin.is_some(){return Err("skinned mesh unsupported".into())}
    let mi=n.mesh.unwrap();let m=meshes.get(mi).filter(|m|m.mesh_index==mi).ok_or("decoded mesh missing or index mismatch")?;
    if m.triangles.is_empty()||m.triangles.len()>MAX_TRIANGLES||m.positions.len()>MAX_TRIANGLES*3{return Err("empty or excessive triangle count".into())}
    if parsed.root.meshes.get(mi).is_none_or(|m|m.primitives.iter().any(|p|p.mode.unwrap_or(4)!=4||p.indices.is_none())){return Err("only indexed triangle primitives supported".into())}
    let mat=*xf.rest_world_mats.get(i).ok_or("world transform missing")?;
    let mut positions=Vec::with_capacity(m.positions.len());
    for p in &m.positions{
        let v=mat.transform_point3(*p)-origin;let q=DVec3::new(v.dot(f[0]),v.dot(f[1]),v.dot(f[2]));
        if !q.is_finite()||q.abs().max_element()>1e7{return Err("nonfinite or excessive geometry coordinate".into())}
        positions.push(q);
    }
    m.triangles.iter().map(|t|Ok([*positions.get(t[0] as usize).ok_or("index out of range")?,*positions.get(t[1] as usize).ok_or("index out of range")?,*positions.get(t[2] as usize).ok_or("index out of range")?])).collect()
}
fn shaft_at(ts:&[Tri],s:f64,bounds:[f64;2])->Result<Contour,(&'static str,String)>{
    let p=section(ts,s).map_err(|d|("AXIAL_JOINT_SLICE_INVALID",d))?;
    if p.len()!=1||!p[0].contains{return Err(("AXIAL_JOINT_SHAFT_INTERRUPTED","single enclosing shaft contour required".into()))}
    let p=p[0];if p.lo<bounds[0]||p.hi>bounds[1]{return Err(("AXIAL_JOINT_SHAFT_RADIAL_ENVELOPE",format!("measured radius {:.9}..{:.9} m",p.lo,p.hi)))}
    Ok(p)
}
fn check_one(j:&RequiredAxialJoint,parsed:&ParsedGlb<'_>,meshes:&[DecodedMesh],xf:&SceneXformInfo,active:&HashSet<usize>,receipt:&mut QaReceipt)->Result<(),String>{
    if j.scope!=AxialJointScope::StaticPose||!parsed.root.animations.is_empty()||!parsed.root.skins.is_empty(){return Err("only explicit static_pose GLBs without animations/skins supported".into())}
    if j.id.trim().is_empty()||j.pin_mesh.trim().is_empty()||j.bores.len()<2||j.bores.len()>32{return Err("invalid joint id, pin, or bore count (2..32)".into())}
    if !valid_range(j.pin_shaft_radius_bounds_m,false)||!valid_range(j.radial_clearance_bounds_m,false)||!j.max_axial_sample_spacing_m.is_finite()||!(1e-6..=0.005).contains(&j.max_axial_sample_spacing_m){return Err("invalid pin/clearance bounds or sample spacing".into())}
    let mut names=HashSet::new();names.insert(j.pin_mesh.as_str());let mut spans=Vec::new();
    for sleeve in &j.bores{
        if sleeve.mesh.trim().is_empty()||!names.insert(sleeve.mesh.as_str())||!valid_range(sleeve.bore_radius_bounds_m,false){return Err("bore names must be distinct nonempty exact mesh nodes; invalid bore radius".into())}
        let [a,b]=sleeve.axial_interval_m;let l=b-a;
        if !a.is_finite()||!b.is_finite()||l<=0.0||!sleeve.end_relief_m.is_finite()||sleeve.end_relief_m<0.0||sleeve.end_relief_m>=0.25*l||!sleeve.axial_bounds_tolerance_m.is_finite()||sleeve.axial_bounds_tolerance_m<=0.0||sleeve.axial_bounds_tolerance_m>0.25*l{return Err("invalid axial interval, end relief or bounds tolerance".into())}
        spans.push((a,b,sleeve.end_relief_m));
    }
    spans.sort_by(|a,b|a.0.total_cmp(&b.0));
    if spans.windows(2).any(|w|w[0].1>w[1].0){return Err("overlapping nominal bore spans unsupported".into())}
    let origin=DVec3::from_array(j.axis_origin_m);if !origin.is_finite(){return Err("nonfinite axis origin".into())}
    let mut identities=HashSet::new();
    identities.insert(axial_node(parsed,xf,active,&j.pin_mesh)?);
    for sleeve in &j.bores {if !identities.insert(axial_node(parsed,xf,active,&sleeve.mesh)?){return Err("pin and bore selectors must resolve to distinct mesh node identities".into())}}
    let f=frame(j.axis_direction)?;let pin=world_triangles(parsed,meshes,xf,active,&j.pin_mesh,origin,f)?;
    let shaft_lo=spans[0].0+spans[0].2;let end=spans.last().unwrap();let shaft_hi=end.1-end.2;
    let ss=sample_planes(&[&pin],shaft_lo,shaft_hi,j.max_axial_sample_spacing_m)?;
    let mut work=ss.len().saturating_mul(pin.len());if work>MAX_WORK{return Err("triangle-plane work budget exceeded".into())}
    let mut issues=Issues::new();let mut fits=0;
    for s in &ss{match shaft_at(&pin,*s,j.pin_shaft_radius_bounds_m){Ok(_)=>fits+=1,Err((c,d))=>issue(&mut issues,c,*s,d)}}
    let sub=format!("{}:shaft",j.id);
    receipt.add_finding(Severity::Info,"AXIAL_JOINT_SHAFT_SAMPLED",&sub,format!("fit {fits}/{} sampled sections across sleeves and intervening shaft span; static, not continuous",ss.len()));
    report(receipt,&sub,issues);
    for sleeve in &j.bores{
        let ts=world_triangles(parsed,meshes,xf,active,&sleeve.mesh,origin,f)?;
        let [a,b]=sleeve.axial_interval_m;let lo=a+sleeve.end_relief_m;let hi=b-sleeve.end_relief_m;
        let mn=ts.iter().flatten().map(|v|v.z).fold(f64::INFINITY,f64::min);let mx=ts.iter().flatten().map(|v|v.z).fold(f64::NEG_INFINITY,f64::max);
        let sub=format!("{}:{}",j.id,sleeve.mesh);let mut issues=Issues::new();
        if (mn-a).abs()>sleeve.axial_bounds_tolerance_m||(mx-b).abs()>sleeve.axial_bounds_tolerance_m{
            issue(&mut issues,"AXIAL_JOINT_SLEEVE_BOUNDS",lo,format!("actual axial extent {mn:.9}..{mx:.9} m vs declared {a:.9}..{b:.9} m"));
        }
        let ss=sample_planes(&[&pin,&ts],lo,hi,j.max_axial_sample_spacing_m)?;
        work=work.saturating_add(ss.len().saturating_mul(pin.len().saturating_add(ts.len())));
        if work>MAX_WORK{return Err("triangle-plane work budget exceeded".into())}
        let (mut fits,mut min,mut max)=(0,f64::INFINITY,f64::NEG_INFINITY);
        for s in &ss{
            let p=match shaft_at(&pin,*s,j.pin_shaft_radius_bounds_m){Ok(v)=>v,Err((c,d))=>{issue(&mut issues,c,*s,d);continue}};
            let bc=match section(&ts,*s){Ok(v)=>v,Err(d)=>{issue(&mut issues,"AXIAL_JOINT_SLICE_INVALID",*s,d);continue}};
            let mut enc:Vec<_>=bc.iter().filter(|v|v.contains).collect();enc.sort_by(|a,b|a.lo.total_cmp(&b.lo));
            if enc.len()!=2{issue(&mut issues,"AXIAL_JOINT_BORE_MISSING",*s,"expected inner and outer enclosing contours");continue}
            let inner=enc[0];
            if bc.iter().any(|v|!v.contains&&v.lo<inner.lo){issue(&mut issues,"AXIAL_JOINT_BORE_OBSTRUCTED",*s,"non-enclosing contour enters intended free disk");continue}
            if inner.lo<sleeve.bore_radius_bounds_m[0]||inner.hi>sleeve.bore_radius_bounds_m[1]{issue(&mut issues,"AXIAL_JOINT_BORE_RADIAL_ENVELOPE",*s,format!("actual bore radius {:.9}..{:.9} m",inner.lo,inner.hi));continue}
            let gmin=inner.lo-p.hi;let gmax=inner.hi-p.lo;min=min.min(gmin);max=max.max(gmax);
            if gmin<j.radial_clearance_bounds_m[0]||gmax>j.radial_clearance_bounds_m[1]{issue(&mut issues,"AXIAL_JOINT_CLEARANCE",*s,format!("conservative radius clearance {gmin:.9}..{gmax:.9} m"));continue}
            fits+=1;
        }
        let measured=if min.is_finite(){format!("conservative radial clearance {min:.9}..{max:.9} m")}else{"no valid clearance samples".into()};
        receipt.add_finding(Severity::Info,"AXIAL_JOINT_BORE_SAMPLED",&sub,format!("fit {fits}/{} sampled sections; {measured}; static, not continuous",ss.len()));
        report(receipt,&sub,issues);
    }
    Ok(())
}

pub fn analyze_axial_joints(glb_bytes:&[u8], parsed:&ParsedGlb<'_>,meshes:&[DecodedMesh],xf:&SceneXformInfo,joints:&[RequiredAxialJoint],receipt:&mut QaReceipt){
    if joints.is_empty(){return}
    // Native lightweight GLTF structs do not currently retain morph targets.
    // Read validated raw JSON only for opted-in checks, reject any morph target.
    let unsupported_raw=(||->Option<bool>{
        let n=u32::from_le_bytes(glb_bytes.get(12..16)?.try_into().ok()?) as usize;
        let raw:serde_json::Value=serde_json::from_slice(glb_bytes.get(20..20usize.checked_add(n)?)?).ok()?;
        let morph=raw.get("meshes").and_then(|m|m.as_array()).is_some_and(|ms|ms.iter().any(|m|m.get("primitives").and_then(|p|p.as_array()).is_some_and(|ps|ps.iter().any(|p|p.get("targets").is_some()))));
        let sparse=raw.get("accessors").and_then(|a|a.as_array()).is_some_and(|as_|as_.iter().any(|a|a.get("sparse").is_some()));
        let compress=parsed.root.extensions_used.iter().chain(parsed.root.extensions_required.iter()).any(|e|matches!(e.as_str(),"KHR_draco_mesh_compression"|"EXT_meshopt_compression"|"EXT_mesh_gpu_instancing"));
        Some(morph||sparse||compress)
    })();
    if unsupported_raw!=Some(false)||joints.len()>32||parsed.root.scenes.is_empty(){
        receipt.coverage_complete=false;receipt.add_finding(Severity::Fail,"AXIAL_JOINT_UNSUPPORTED","axial_joints","morph/sparse/compressed/instanced geometry, missing scene, malformed raw JSON, or excessive joint declarations");return
    }
    let mut active=HashSet::new();let mut stack=xf.roots.clone();
    while let Some(i)=stack.pop(){if active.insert(i){if let Some(v)=parsed.root.nodes.get(i){stack.extend(v.children.iter().copied())}}}
    let mut ids=HashSet::new();
    for j in joints{
        if !ids.insert(&j.id){receipt.coverage_complete=false;receipt.add_finding(Severity::Fail,"AXIAL_JOINT_INVALID",&j.id,"duplicate axial joint id");continue}
        if let Err(e)=check_one(j,parsed,meshes,xf,&active,receipt){receipt.coverage_complete=false;receipt.add_finding(Severity::Fail,"AXIAL_JOINT_INVALID",&j.id,e)}
    }
}
