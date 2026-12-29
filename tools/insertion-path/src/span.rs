//! First connected obstruction. Triangle pairs have convex contact sets on
//! one leg. Merge witnessed intervals separately from possible intervals.
//! A shell containment check in a certified boundary-free gap distinguishes
//! separation from a smaller solid passing fully inside a larger one.
use crate::{model::Part,sweep::{first,nearest,Near,EPS},Tri,V};

#[derive(Default)]
pub struct Spans {
    // possible entrance, witnessed entrance, witnessed end, possible end
    intervals:Vec<[f64;4]>,
    saturated:bool,
}

pub const UNKNOWN:&str="indeterminate";
pub const SEAT:&str="still blocked at seat";
pub const ENDED:&str="released";
pub type Release=(&'static str,Option<[f64;2]>);

fn pose(path:&[V],mut d:f64)->V{
    for w in path.windows(2) {
        let l=w[0].distance(w[1]);
        if d<=l && l>0. {return w[0].lerp(w[1],d/l)}
        d-=l;
    }
    V::ZERO
}
fn enclosed(a:&[Part],b:&[Part],offset:V)->Option<bool>{
    for m in a {for f in b {
        for (x,y,shift) in [(m,f,offset),(f,m,-offset)] {
            for shell in &x.shells {
                if y.inside(x.tris[shell[0]][0]+shift)? {return Some(true)}
            }
        }
    }}
    Some(false)
}
impl Spans {
    pub fn record(&mut self,entry:[f64;2],base:f64,end:Tri,fixed:Tri,v:V,hit:Near,plan:&crate::Plan){
        if self.intervals.len()>=250_000 {self.saturated=true;return}
        let length=v.length();
        // Reuse the witness under time reversal. Include the exact waypoint
        // when it violates, so a connected run can cross a change of axis.
        let seed=Near{t:1.-hit.t,..hit};
        let (lo,hi)=first(end,fixed,-v,plan.clearance_mm,seed,plan.tolerance_mm);
        let at_end=lo==0. && nearest(end,fixed,V::ZERO).distance<=plan.clearance_mm+EPS;
        let last=if at_end {base+length}else{base+(1.-hi.t)*length};
        let possible=base+(1.-lo)*length;
        self.intervals.push([entry[0],entry[1],last.max(entry[1]),possible.max(last).max(entry[1])]);
    }
    fn merge(&mut self,length:f64)->(f64,f64,f64){
        self.intervals.sort_unstable_by(|a,b|a[1].total_cmp(&b[1]));
        let mut last=self.intervals[0][2];
        for [_,seen,end,_] in &self.intervals {
            if *seen>last {break}
            last=last.max(*end);
        }
        self.intervals.sort_unstable_by(|a,b|a[0].total_cmp(&b[0]));
        let mut possible=last;
        let mut next=length;
        for [start,_,_,end] in &self.intervals {
            if *start>possible {next=*start;break}
            possible=possible.max(*end);
        }
        (last,possible,next)
    }
    pub fn finish(mut self,length:f64,tol:f64,path:&[V],a:&[Part],b:&[Part],uncertain:Option<f64>)->Release {
        if self.saturated || self.intervals.is_empty(){return (UNKNOWN,None)}
        let (last,possible,next)=self.merge(length);
        if last>=length {return (SEAT,None)}
        let next=next.min(uncertain.unwrap_or(length));
        if possible>=next || possible-last>tol {return (UNKNOWN,None)}
        // The open interval (possible,next) has no surface event. Its inside
        // state cannot change without crossing a boundary anywhere in it.
        match enclosed(a,b,pose(path,(possible+next)*0.5)){
            Some(false)=>(ENDED,Some([last,possible])),
            Some(true) if next==length && uncertain.is_none()=>(SEAT,None),
            _=>(UNKNOWN,None)
        }
    }
}
#[test]
fn no_unexamined_gap_is_bridged(){
    let mut spans=Spans{intervals:vec![[0.,0.1,1.,1.1],[1.05,1.2,3.,3.1],[4.,4.1,5.,5.1]],saturated:false};
    assert_eq!(spans.merge(6.),(1.,3.1,4.));
}
