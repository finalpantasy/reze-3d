use super::{model::Part,sweep::{first,nearest,Near,EPS},Plan,V,Tri};
use serde::Serialize;

#[derive(Serialize,Clone,Debug)]
pub struct Pair {
    pub moving:String, pub obstacle:String, pub faces:[usize;2],
    pub points_mm:[V;2], pub travel_mm:f64, pub gap_mm:f64
}
#[derive(Serialize,Debug)]
pub struct Review {
    pub status:&'static str, pub reason:String, pub offsets_mm:Vec<V>,
    pub length_mm:f64, pub first_block_mm:Option<[f64;2]>, pub blocker:Option<Pair>,
    pub release_mm:Option<[f64;2]>, pub release_status:&'static str,
    pub closest:Option<Pair>, pub clearance_bounds_mm:Option<[f64;2]>,
    pub checked_pairs:u64, pub total_pairs:u64, pub permitted_contacts:u64,
    pub uncertain_from_mm:Option<f64>,
    pub unresolved_pair:Option<crate::diagnostic::Ambiguity>,
}
impl Review {
    fn uncertain(&mut self,d:f64,why:&str){
        if self.uncertain_from_mm.is_none_or(|u|d<u){
            self.uncertain_from_mm=Some(d);
            self.unresolved_pair=None;
            self.reason=why.to_string();
        }
    }
    fn hit(&mut self,lo:f64,p:Pair){
        let [l,h]=self.first_block_mm.unwrap_or([f64::INFINITY;2]);
        if p.travel_mm<h {self.blocker=Some(p.clone())}
        self.first_block_mm=Some([l.min(lo),h.min(p.travel_mm)]);
    }
}
fn bounds(t:Tri)->(V,V){
    (t[0].min(t[1]).min(t[2]),t[0].max(t[1]).max(t[2]))
}
fn plane(t:Tri,n:V)->f64{t.map(|p|p.dot(n)).into_iter().fold(f64::NEG_INFINITY,f64::max)}

// Endpoint contact needs both an explicit face pair and a separating plane
// perpendicular to the final advance. This proves strict separation at t<1.
fn allowed(plan:&Plan,a:&Part,b:&Part,i:usize,j:usize,v:V)->bool {
    if plan.clearance_mm!=0. || !plan.contact.iter().any(|c|
        c.moving==a.id && c.fixed==b.id && c.moving_faces.contains(&i) && c.fixed_faces.contains(&j)) {return false}
    let n=v.normalize();
    let gap=-plane(b.tris[j],-n)-plane(a.tris[i],n);
    gap>=0. && nearest(a.tris[i],b.tris[j],V::ZERO).distance<=EPS
}
pub fn run(plan:&Plan,movers:&[Part],fixed:&[Part],path:Vec<V>)->Review {
    let total=|parts:&[Part]|parts.iter().map(|p|p.tris.len() as u64).sum::<u64>();
    let mut out=Review{
        status:"unresolved",reason:String::new(),length_mm:path.windows(2).map(|w|w[0].distance(w[1])).sum(),
        offsets_mm:path.clone(),first_block_mm:None,blocker:None,closest:None,clearance_bounds_mm:None,
        checked_pairs:0,total_pairs:total(movers)*total(fixed)*(path.len()-1) as u64,
        permitted_contacts:0,uncertain_from_mm:None,unresolved_pair:None,
        release_mm:None,release_status:crate::span::UNKNOWN
    };
    for p in movers.iter().chain(fixed){
        if let Some(err)=&p.issue {
            out.uncertain(0.,&format!("{} {}: {err}",p.id,p.name));
            return out
        }
    }
    let mut upper=f64::INFINITY;
    let mut lower=f64::INFINITY;
    let mut base=0.;
    let mut spans=crate::span::Spans::default();
    let limit=plan.clearance_mm;
    let mut contained=None;
    for a in movers {for b in fixed {
        for (x,y,offset) in [(a,b,path[0]),(b,a,-path[0])] {
            for shell in &x.shells {
                match y.inside(x.tris[shell[0]][0]+offset){
                    Some(true)=>contained=Some(format!("{} inside {} at start",x.id,y.id)),
                    None=>out.uncertain(0.,"ambiguous starting boundary"),
                    _=>()
                }
            }
        }
    }}
    for w in path.windows(2) {
        let v=w[1]-w[0];
        let length=v.length();
        let axis=v.normalize_or_zero();
        for a in movers {for b in fixed {
            let boxes:Vec<_>=b.tris.iter().copied().map(bounds).collect();
            for (i,tri) in a.tris.iter().enumerate(){
                let start=tri.map(|p|p+w[0]);
                let (l,h)=bounds(start);
                let (l,h)=(l+v.min(V::ZERO),h+v.max(V::ZERO));
                for (j,&(bl,bh)) in boxes.iter().enumerate(){
                    if out.checked_pairs>=plan.budget {
                        out.uncertain(base,"triangle budget exhausted");
                        out.clearance_bounds_mm=out.closest.as_ref().map(|p|[0.,p.gap_mm]);
                        return out
                    }
                    out.checked_pairs+=1;
                    let bound=(bl-h).max(l-bh).max(V::ZERO).length()-EPS;
                    if bound>upper.max(limit+EPS) {continue}
                    let other=b.tris[j];
                    let q=nearest(start,other,v);
                    let pair=|q:Near|Pair{moving:format!("{} · {}",a.id,a.name),obstacle:format!("{} · {}",b.id,b.name),
                        faces:[i,j],points_mm:[q.a,q.b],travel_mm:base+q.t*length,gap_mm:q.distance};
                    if q.distance<upper {
                        upper=q.distance;
                        out.closest=Some(pair(q));
                    }
                    lower=lower.min(q.lower);
                    if q.lower>limit {continue}
                    if q.distance>limit+EPS {
                        // Near-parallel features can leave an inconclusive normal
                        // even on a later portion of a blocked path. Do not throw
                        // away the independently separated prefix. In millimetres,
                        // the moving interval advances at unit speed on this axis.
                        let earliest=-plane(other,-axis)-plane(start,axis)-limit-EPS;
                        if earliest<=length {
                            let from=base+earliest.max(0.);
                            if out.uncertain_from_mm.is_none_or(|d|from<d){
                                out.uncertain(from,"support bound inconclusive near threshold");
                                out.unresolved_pair=Some(crate::diagnostic::Ambiguity::new(
                                    plan,&a.id,&b.id,pair(q),q.lower,from));
                            }
                        }
                        continue
                    }
                    if w[1]==V::ZERO && allowed(plan,a,b,i,j,v){
                        out.permitted_contacts+=1;
                        continue
                    }
                    let (lo,hit)=first(start,other,v,limit,q,plan.tolerance_mm);
                    spans.record([base+lo*length,base+hit.t*length],base,
                        tri.map(|p|p+w[1]),other,v,q,plan);
                    out.hit(base+lo*length,pair(hit));
                }
            }
        }}
        base+=length;
    }
    out.clearance_bounds_mm=Some([lower.min(upper),upper]);
    if let Some(msg)=contained {
        out.status="blocked";
        out.reason=msg;
        out.first_block_mm=Some([0.,0.]);
        out.blocker=None;
    } else if let Some([lo,hi])=out.first_block_mm {
        let lo=lo.min(out.uncertain_from_mm.unwrap_or(lo));
        out.first_block_mm=Some([lo,hi]);
        if hi-lo>plan.tolerance_mm {
            out.reason=format!("violation witnessed by {hi:.6} mm, earlier interval unresolved");
        }else{
            out.status="blocked";
            out.reason="surface contact or clearance violation".into();
            (out.release_status,out.release_mm)=spans.finish(out.length_mm,plan.tolerance_mm,
                &path,movers,fixed,out.uncertain_from_mm);
        }
    } else if out.uncertain_from_mm.is_none(){
        out.status="clear";
        out.release_status="not applicable";
        out.reason="all swept pairs separated or declared at seat".into();
    }
    out
}
