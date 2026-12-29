use super::*;
use serde::{Serialize,Deserialize};
use std::collections::{BTreeMap,HashMap};

#[derive(Serialize,Deserialize,Default,Clone)]
#[serde(default,deny_unknown_fields)]
pub struct Step {
    pub node:usize,
    pub parent:Option<usize>,
    pub direction:V,
    pub distance:f64,

    pub offset:V,

    pub stage:usize,
}
#[derive(Default,Deserialize,Serialize)]
#[serde(default,deny_unknown_fields)]
pub struct Plan {
    pub steps: Vec<Step>,
    pub directions:BTreeMap<usize,V>,
    pub groups:BTreeMap<usize,usize>,
    pub spacing:Option<f64>,
    pub camera:Option<V>,
}

pub fn number(parts:&mut [Part]){
    let mut numbers=HashMap::new();
    for (slot,p) in parts.iter_mut().enumerate(){
        // Use the first occurrence slot. A new design in an existing slot
        // cannot renumber designs later in scene order.
        p.number=*numbers.entry(&p.key).or_insert(slot+1);
    }
}

// A face present on a bound has area. The extremum of a curved rim
// usually has only a line or a single vertex on that plane.
fn support(p:&Part,k:usize,high:bool,tolerance:f64)->f64{
    let bound=if high{p.hi[k]}else{p.lo[k]};
    let mut area=0.;
    for (tri,_) in &p.tris{
        if tri.iter().all(|v|(v[k]-bound).abs()<=tolerance){
            area+=(tri[1]-tri[0]).cross(tri[2]-tri[0])[k].abs()*0.5;
        }
    }
    let size=p.size();
    area/(size[(k+1)%3]*size[(k+2)%3]).max(1e-20)
}

fn contact(a:&Part,b:&Part,scale:f64)->(f64,V,f64){
    let delta=b.center()-a.center();
    let half=(a.size()+b.size())*0.5;
    let gaps=delta.abs()-half;
    let mut best=(f64::INFINITY,V::ZERO,0.);
    for k in 0..3{
        let i=(k+1)%3;
        let j=(k+2)%3;
        let lateral=gaps[i].max(0.).hypot(gaps[j].max(0.));
        let width=half[i].min(half[j]).max(scale*1e-6);
        let alignment=delta[i].hypot(delta[j])/width;
        let shared=a.path.iter().zip(&b.path).take_while(|(x,y)|x==y).count();
        let symmetric=((b.size()[i]-b.size()[j]).abs()/width).min(1.);
        let edge=if gaps[i]>=-scale*0.0001 || gaps[j]>=-scale*0.0001{scale*0.15}else{0.};
        // Reward flush faces before considering separation or centre offsets.
        let tolerance=scale*0.00005;
        let seat=if lateral<tolerance && gaps[k].abs()<tolerance && edge==0.{
            let positive=delta[k]>=0.;
            if support(a,k,positive,tolerance)>0.02 && support(b,k,!positive,tolerance)>0.02{
                -scale*0.04
            }else{scale*0.015}
        }else{0.};
        let cost=seat+edge+lateral*3.+gaps[k].abs()+scale*(0.008*alignment+0.002*symmetric-0.003*shared as f64);
        if cost<best.0{
            let mut dir=V::ZERO;
            dir[k]=if delta[k]<0. {-1.}else{1.};
            best=(cost,dir,(-gaps[k]).max(0.));
        }
    }
    best
}

// Order registered columns by their centres. An enclosing bound alone
// can put a recessed washer on the back of its housing.
fn columns(parts:&[Part],steps:&mut [Step],root:usize,scale:f64,gap:f64){
    let mut taken=vec![false;parts.len()];
    for k in 0..3{
        let (u,v)=((k+1)%3,(k+2)%3);
        let mut buckets=BTreeMap::new();
        for (i,p) in parts.iter().enumerate(){
            let c=p.center()*(10000./scale);
            buckets.entry((c[u].round() as i64,c[v].round() as i64)).or_insert_with(Vec::new).push(i);
        }
        for (_,mut ids) in buckets{
            if ids.len()<3 || ids.iter().any(|&i|taken[i]){continue}
            if ids.iter().filter(|&&i|steps[i].direction[k]!=0.).count()*2<ids.len(){continue}
            ids.sort_by(|&a,&b|parts[a].center()[k].total_cmp(&parts[b].center()[k]));
            let mut anchor=root;
            let mut sign=1.;
            if !ids.contains(&root){
                let entries:Vec<_>=ids.iter().filter(|&&i|!ids.iter().any(|&j|steps[i].parent==Some(parts[j].node))).collect();
                if entries.len()!=1{continue}
                let entry=&steps[*entries[0]];
                anchor=parts.iter().position(|p|Some(p.node)==entry.parent).unwrap();
                sign=entry.direction[k].signum();
                let shaft=*ids.iter().max_by(|&&a,&&b|parts[a].size()[k].total_cmp(&parts[b].size()[k])).unwrap();
                let size=parts[shaft].size();
                if size[k]>1.4*size[u].max(size[v]){
                    let mean=ids.iter().map(|&i|parts[i].center()[k]).sum::<f64>()/ids.len() as f64;
                    sign=(mean-parts[shaft].center()[k]).signum();
                }
            }
            for &i in &ids{taken[i]=true}
            let mut chain=|order:&[usize],side:f64|{
                let mut prev=anchor;
                for &i in order{
                    let depth=if side>0.{parts[prev].hi[k]-parts[i].lo[k]}else{parts[i].hi[k]-parts[prev].lo[k]};
                    steps[i].parent=Some(parts[prev].node);
                    steps[i].direction=V::ZERO;
                    steps[i].direction[k]=side;
                    steps[i].distance=gap+depth.max(0.);
                    prev=i;
                }
            };
            if let Some(pos)=ids.iter().position(|&i|i==root){
                ids[..pos].reverse();
                chain(&ids[..pos],-1.);
                chain(&ids[pos+1..],1.);
            }else{
                if sign<0.{ids.reverse()}
                chain(&ids,sign);
            }
        }
    }
}

pub fn arrange(parts:&[Part],mut plan:Plan)->Result<Plan>{
    let n=parts.len();
    let index=|id:usize|parts.iter().position(|p|p.node==id).context(format!("unknown active node {id}"));
    let root=(0..n).max_by(|&i,&j|parts[i].size().length().total_cmp(&parts[j].size().length())).unwrap();
    let scale=parts[root].size().length();
    let gap=plan.spacing.unwrap_or(scale*0.115);
    ensure!(gap>0. && gap.is_finite(),"spacing must be positive");
    if plan.steps.is_empty(){
        plan.steps=parts.iter().map(|p|Step{node:p.node,..Default::default()}).collect();
        let mut placed=vec![false;n];
        let mut costs=vec![f64::INFINITY;n];
        costs[root]=0.;
        for _ in 0..n {
            let i=(0..n).filter(|&i|!placed[i]).min_by(|&i,&j|costs[i].total_cmp(&costs[j])).unwrap();
            placed[i]=true;
            for j in 0..n {
                if placed[j]{continue}
                let (cost,dir,depth)=contact(&parts[i],&parts[j],scale);
                if cost<costs[j]{
                    costs[j]=cost;
                    plan.steps[j]=Step{node:parts[j].node,parent:Some(parts[i].node),direction:dir,distance:gap+depth,..Default::default()};
                }
            }
        }
        columns(parts,&mut plan.steps,root,scale,gap);
        // A through bolt's centre may sit below the washer it bears
        // against. Follow the washer's outward normal in that case.
        for i in 0..n{
            let Some(parent)=plan.steps[i].parent else{continue};
            let j=index(parent)?;
            let axis=plan.steps[j].direction;
            if axis==V::ZERO || plan.steps[i].direction.dot(axis)>-0.9{continue}
            let k=if axis.x!=0.{0}else if axis.y!=0.{1}else{2};
            let a=parts[j].size();
            let b=parts[i].size();
            let delta=parts[i].center()-parts[j].center();
            if a[k]<0.2*a.max_element() && b[k]>2.*a[k] &&
                delta.cross(axis).length()<scale*0.003 && delta[k].abs()<0.5*b[k]{
                plan.steps[i].direction=axis;
                plan.steps[i].distance=gap+(a[k]+b[k])*0.5-delta.dot(axis);
            }
        }
    }
    ensure!(n==plan.steps.len(),"expected {n} plan steps");
    for (&child,&owner) in &plan.groups{
        index(owner)?;
        let s=&mut plan.steps[index(child)?];
        s.parent=Some(owner);s.distance=0.;s.direction=V::ZERO;
    }
    for (&id,&dir) in &plan.directions{
        ensure!(dir.try_normalize().is_some(),"invalid direction");
        plan.steps[index(id)?].direction=dir;
    }
    let mut done=vec![false;n];
    for _ in 0..n {
        for i in 0..n{
            if done[i]{continue}
            let mut s=plan.steps[i].clone();
            ensure!(s.node==parts[i].node,"wrong plan order at {}",s.node);
            ensure!(s.distance>=0. && (s.distance==0. || s.direction.try_normalize().is_some()),"invalid move at {}",s.node);
            s.stage=0; let mut d=V::ZERO;
            if let Some(id)=s.parent{
                let j=index(id)?;
                if !done[j]{continue}
                d=plan.steps[j].offset;
                s.stage=plan.steps[j].stage+usize::from(s.distance>0.);
            }
            s.offset=d+s.direction.normalize_or_zero()*s.distance;
            ensure!(s.offset.is_finite(),"invalid offset");
            plan.steps[i]=s;done[i]=true;
        }
    }
    ensure!(done.iter().all(|x|*x),"cycle in assembly groups");
    plan.groups.clear();plan.directions.clear();plan.spacing=None;
    Ok(plan)
}
