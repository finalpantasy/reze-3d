use glam::{DMat3 as M,DVec3 as V,DVec2 as P};
use std::f64::consts::TAU;
use crate::mesh::Shell;

#[derive(Clone,Debug)]
pub enum Shape {
    RolledHex{radius:f64,edge:f64},
    Plate{width:f64, depth:f64, corner:f64, steps:usize, bevel:f64, holes:Vec<crate::bore::Bore>},
    Turned{radius:f64, sides:usize, bore:f64, profile:Vec<P>},
}
#[derive(Clone,Debug)]
pub struct Fit {
    pub cuts:Vec<crate::bore::Bore>, pub shape:Shape, pub height:f64, pub center:V, pub frame:M, pub error:f64,
}
impl Fit {
    pub fn family(&self)->&'static str {
        if !self.cuts.is_empty(){return "bored_stock"}
        match &self.shape {
            Shape::RolledHex{..} => "beveled_hex",
            Shape::Plate{corner,bevel,..} if *corner+*bevel>0. => "rounded_plate",
            Shape::Plate{..} => "plate",
            Shape::Turned{bore,..} if *bore>0. => "annulus",
            Shape::Turned{sides:6,..} => "hex",
            Shape::Turned{profile,..} if !profile.is_empty() => "turned",
            _=>"cylinder",
        }
    }
}
fn bounds(points:&[V])->(V,V){
    let (mut lo,mut hi)=(V::splat(f64::INFINITY),V::splat(f64::NEG_INFINITY));
    for &p in points{lo=lo.min(p);hi=hi.max(p)}
    ((lo+hi)*0.5,hi-lo)
}
fn positive(v:V)->V{
    let a=v.abs();
    if v[a.max_position()]<0. {-v}else{v}
}
fn basis(x:V,y:V)->M{
    let z=x.cross(y).normalize();
    M::from_cols(y.cross(z),y,z)
}
pub(crate) fn samples(s:&Shell)->impl Iterator<Item=V>+'_ {
    s.points.iter().copied().chain(s.faces.iter().flat_map(|f|{
        let [a,b,c]=f.map(|i|s.points[i]);
        [(a+b+c)/3.,(a+b)*0.5,(a+c)*0.5,(b+c)*0.5]
    }))
}
pub fn recover(s:&Shell)->Option<Fit>{
    if !s.closed || s.points.len()<8{return None}
    let mut normals:Vec<(V,f64)>=vec![];
    let mut area=0.;
    for f in &s.faces{
        let [a,b,c]=f.map(|i|s.points[i]);
        let n=(b-a).cross(c-a);
        let w=n.length()/2.;
        if w<1e-16 {continue}
        area+=w;
        let n=positive(n.normalize());
        if let Some(pair)=normals.iter_mut().find(|(a,_)|a.dot(n).abs()>0.99999999){
            pair.1+=w
        }else if normals.len()<512{normals.push((n,w))}
    }
    normals.sort_by(|a,b|b.1.total_cmp(&a.1));
    let tol=2e-6+bounds(&s.points).1.length()*2e-6;
    for &(axis,_) in normals.iter().take(10){
        if let Some(f)=turned(s,axis,area,tol){return Some(f)}
        if let Some(f)=crate::hex::rolled(s,axis,area,tol){return Some(f)}
        if let Some(f)=machined(s,axis,area,tol){return Some(f)}
        for &(x,_) in normals.iter().take(6){
            if x.dot(axis).abs()>1e-5{continue}
            let frame=basis(x,axis);
            if let Some(f)=plate(s,frame,area,tol){return Some(f)}
            if let Some(f)=rim_plate(s,frame,area,tol){return Some(f)}
        }
    }
    None
}

fn plate(s:&Shell, frame:M,area:f64,tol:f64)->Option<Fit>{
    let local:Vec<_>=s.points.iter().map(|p|frame.transpose() * *p).collect();
    let (mid,size)=bounds(&local);
    if size.min_element()<tol*4. {return None}
    let h=size*0.5;
    let gaps:Vec<_>=local.iter().map(|p|h-(*p-mid).abs()).collect();
    let cap:Vec<_>=gaps.iter().filter(|p|p.y<tol).collect();
    if cap.len()<8{return None}
    let inset=cap.iter().map(|p|p.x.max(p.z)).fold(f64::INFINITY,f64::min);
    let edge=cap.iter().map(|p|p.x).fold(f64::INFINITY,f64::min);
    let mut corner=0.;
    let mut bevel=0.;
    let mut steps=0;
    let mut limit=tol;
    let mut expected=2.*(size.x*size.z+size.y*(size.x+size.z));
    if edge>tol {
        // All edges rolled. Infer the setback on the flat caps.
        if size.y>size.x.min(size.z)+tol {return None}
        bevel=edge;
        if bevel>=h.min_element() || (inset-edge).abs()>tol {return None}
        let mut levels:Vec<f64>=gaps.iter().filter(|p|p.y<=edge+tol && ((p.x-edge).abs()<tol || (p.z-edge).abs()<tol)).map(|p|p.y).collect();
        levels.sort_by(f64::total_cmp);
        levels.dedup_by(|a,b|(*a-*b).abs()<tol);
        steps=levels.len().checked_sub(1)?;
        if !(1..=16).contains(&steps){return None}
        let flat=size-V::splat(2.*edge);
        expected=2.*(flat.x*flat.z+flat.y*(flat.x+flat.z))
            +TAU*edge*(flat.x+flat.y+flat.z)+2.*TAU*edge*edge;
         // A corner triangle can span three directions. Keep the vertex
        // tolerance tight while allowing the chord error inside each face.
        limit+=edge*(1.-(TAU/(8.*steps as f64)).cos())*3.;
    }else if inset>tol {
        // Endpoints of each straight side constrain the quarter circles.
        corner=cap.iter().filter(|p|p.x<tol).map(|p|p.z).fold(f64::INFINITY,f64::min);
        if !(tol..h.x.min(h.z)+tol).contains(&corner) {return None}
        steps=cap.iter().filter(|p|p.x<=corner+tol && p.z<=corner+tol).count()/8;
        steps=steps.checked_sub(1)?;
        if !(1..=64).contains(&steps){return None}
        let n=(4*steps) as f64;
        expected-=2.*(4.-n*0.5*(TAU/n).sin())*corner*corner
            +(8.-2.*n*(TAU/(2.*n)).sin())*corner*size.y;
        limit+=corner*(1.-(TAU/(2.*n)).cos());
    }
    let holes=if bevel==0. && corner==0.{
        let centered:Vec<_>=local.iter().map(|p|*p-mid).collect();
        crate::bore::through(&centered,&s.faces,h,tol)?
    }else{vec![]};
    for b in &holes{expected+=b.area_change(size.y)}
    if (area-expected).abs()>expected*if bevel>0.{0.035}else{0.0005}{return None}
    let mut error:f64=0.;
    for (sample,p) in samples(s).enumerate(){
        let local=frame.transpose()*p-mid;
        let q=local.abs()-h;
        let d=if corner>0.{
            let v=P::new(q.x,q.z)+corner;
            (v.max(P::ZERO).length()+v.max_element().min(0.)-corner).max(q.y)
        }else{
            let v=q+bevel;
            v.max(V::ZERO).length()+v.max_element().min(0.)-bevel
        };
        let d=holes.iter().fold(d,|v,b|v.max(b.inside_distance(P::new(local.x,local.z))));
        if sample<s.points.len() && d.abs()>tol+bevel*0.005{return None}
        error=error.max(d.abs());
        if error>limit{return None}
    }
    Some(Fit{cuts:vec![],shape:Shape::Plate{width:size.x,depth:size.z,corner,steps,bevel,holes},
        height:size.y,center:frame*mid,frame,error})
}

// A regular ring must be observed at every angle. Verify the complete
// polygonal sweep including end caps, inner wall and transitions.
fn turned(s:&Shell,y:V,area:f64,tol:f64)->Option<Fit>{
    let mean=s.points.iter().copied().sum::<V>()/s.points.len() as f64;
    let ys:Vec<_>=s.points.iter().map(|p|(*p-mean).dot(y)).collect();
    let lo=ys.iter().copied().fold(f64::INFINITY,f64::min);
    let hi=ys.iter().copied().fold(f64::NEG_INFINITY,f64::max);
    let height=hi-lo;
    if height<tol*4.{return None}
    let center=mean+y*((hi+lo)*0.5);
    let radial=|p:V|p-center-y*y.dot(p-center);
    let mut rings:Vec<(P,usize)>=vec![];
    let mut outer=V::ZERO;
    for &p in &s.points{
        let v=radial(p);
        if v.length_squared()>outer.length_squared(){outer=v}
        let q=P::new(v.length(),y.dot(p-center));
        if q.x<tol && (q.y.abs()-height/2.).abs()<tol {continue}
        if let Some((_,count))=rings.iter_mut().find(|(r,_)|r.distance(q)<tol){*count+=1}
        else if rings.len()<32{rings.push((q,1))}else{return None}
    }
    let sides=rings.first()?.1;
    if !(6..=1024).contains(&sides) || rings.iter().any(|r|r.1!=sides){return None}
    let radius=outer.length();
    let step=TAU/sides as f64;
    let base=basis(if y.x.abs()<0.9 {V::X}else{V::Z},y);
    let a=base.transpose()*outer;
    let phase=(a.z.atan2(a.x)+step/2.).rem_euclid(step)-step/2.;
    let frame=base*M::from_rotation_y(-phase);
    let h=height/2.;
    let mut profile:Vec<_>=rings.into_iter().map(|r|r.0).collect();
    profile.sort_by(|a,b|a.y.total_cmp(&b.y));
    let mut bore=0.;
    if profile.len()==4 && profile.iter().all(|p|(p.y.abs()-h).abs()<tol) {
        bore=profile.iter().map(|p|p.x).fold(radius,f64::min);
        if bore<tol || radius-bore<tol{return None}
        profile=vec![P::new(radius,-h),P::new(radius,h),P::new(bore,h),P::new(bore,-h),P::new(radius,-h)];
    }else{
        if profile.len()<2 || profile.windows(2).any(|p|p[1].y-p[0].y<tol){return None}
        profile.insert(0,P::new(0.,-h));profile.push(P::new(0.,h));
    }
    let c=(step/2.).cos();
    let strips:Vec<_>=profile.windows(2).map(|w|{
        let a=w[0]*P::new(c,1.);
        let b=w[1]*P::new(c,1.);
        (a,b-a)
    }).collect();
    let expected=strips.iter().map(|(a,v)|(2.*a.x+v.x)*v.length()).sum::<f64>()
        *(step/2.).tan()*sides as f64;
    if (expected-area).abs()>area*0.0005{return None}
    let mut error:f64=0.;
    for p in samples(s){
        let v=frame.transpose()*(p-center);
        let angle=v.z.atan2(v.x).rem_euclid(step)-step/2.;
        let q=P::new(v.x.hypot(v.z)*angle.cos(),v.y);
        let d=strips.iter().map(|&(a,b)|{
            let w=q-a;
            (w-b*(w.dot(b)/b.length_squared()).clamp(0.,1.)).length()
        }).fold(f64::INFINITY,f64::min);
        error=error.max(d);
        if error>tol{return None}
    }
    if bore>0. || (profile.len()==4 && (profile[1].x-profile[2].x).abs()<tol){profile.clear()}
    Some(Fit{cuts:vec![],shape:Shape::Turned{radius,sides,bore,profile},height,center,frame,error})
}



// Machined revolutions with shoulders and an independently tessellated bore.
// Follow observed strip adjacency instead of sorting equal-height shoulders.
fn machined(s:&Shell,y:V,area:f64,tol:f64)->Option<Fit>{
    let base=basis(if y.x.abs()<0.9{V::X}else{V::Z},y);
    let mut local:Vec<_>=s.points.iter().map(|p|base.transpose()* *p).collect();
    let (center,size)=bounds(&local);
    if (size.x-size.z).abs()>tol || size.y<=tol*4.{return None}
    for p in &mut local{*p-=center}
    let mut holes=crate::bore::through(&local,&s.faces,size/2.,tol)?;
    if holes.len()!=1 || holes[0].center.length()>tol{return None}
    let mut rings:Vec<(P,usize)>=vec![];
    let mut ids=vec![];
    for p in &local{
        let q=P::new(p.x.hypot(p.z),p.y);
        if q.x<=holes[0].radius+tol{
            ids.push(None);
            continue
        }
        let i=rings.iter().position(|(r,_)|r.distance(q)<tol).unwrap_or(rings.len());
        if i>=32{return None}
        if i==rings.len(){rings.push((q,0))}
        rings[i].1+=1;
        ids.push(Some(i))
    }
    let sides=rings.first()?.1;
    if !(8..=1024).contains(&sides) || rings.iter().any(|r|r.1!=sides){return None}
    let mut edges=vec![std::collections::BTreeSet::new();rings.len()];
    for f in &s.faces{
        for j in 0..3{
            if let (Some(a),Some(b))=(ids[f[j]],ids[f[(j+1)%3]]){
                if a!=b {edges[a].insert(b);edges[b].insert(a);}
            }
        }
    }
    let h=size.y/2.;
    let mut next=edges.iter().enumerate().position(|(i,e)|e.len()==1 && (rings[i].0.y+h).abs()<tol)?;
    let mut profile=vec![P::new(0.,-h)];
    loop{
        profile.push(rings[next].0);
        if edges[next].is_empty(){break}
        if edges[next].len()!=1 || profile.len()>rings.len(){return None}
        let i=edges[next].pop_first()?;
        edges[i].remove(&next);
        next=i
    }
    if profile.len()!=rings.len()+1 || (profile.last()?.y-h).abs()>tol{return None}
    profile.push(P::new(0.,h));
    let step=TAU/sides as f64;
    let p=local[ids.iter().position(Option::is_some)?];
    let phase=(p.z.atan2(p.x)+step/2.).rem_euclid(step)-step/2.;
    let frame=base*M::from_rotation_y(-phase);
    let c=(step/2.).cos();
    let strips:Vec<_>=profile.windows(2).map(|w|{
        let a=w[0]*P::new(c,1.);
        (a,w[1]*P::new(c,1.)-a)
    }).collect();
    let expected=strips.iter().map(|(a,v)|(2.*a.x+v.x)*v.length()).sum::<f64>()
        *(step/2.).tan()*sides as f64+holes[0].area_change(size.y);
    if (expected-area).abs()>area*0.0005{return None}
    let mut error:f64=0.;
    for p in samples(s){
        let v=base.transpose()*p-center;
        let inner=holes[0].inside_distance(P::new(v.x,v.z));
        if inner>tol{return None}
        let angle=(v.z.atan2(v.x)-phase).rem_euclid(step)-step/2.;
        let q=P::new(v.x.hypot(v.z)*angle.cos(),v.y);
        let d=strips.iter().map(|&(a,b)|{
            let w=q-a;
            (w-b*(w.dot(b)/b.length_squared()).clamp(0.,1.)).length()
        }).fold(inner.abs(),f64::min);
        error=error.max(d);
        if error>tol{return None}
    }
    holes[0].phase-=phase;
    holes[0].center=P::ZERO;
    let radius=profile.iter().map(|q|q.x).fold(0.,f64::max);
    Some(Fit{cuts:holes,shape:Shape::Turned{radius,sides,bore:0.,profile},
        height:size.y,center:base*center,frame,error})
}


// A rounded planar outline with a second, smaller radius along the rim.
fn rim_plate(s:&Shell,frame:M,area:f64,tol:f64)->Option<Fit>{
    let mut local:Vec<_>=s.points.iter().map(|p|frame.transpose()* *p).collect();
    let (center,size)=bounds(&local);
    let h=size/2.;
    if h.y>h.x.min(h.z){return None}
    for p in &mut local{*p-=center}
    let gaps:Vec<_>=local.iter().map(|p|h-p.abs()).collect();
    let edge=gaps.iter().filter(|p|p.y<tol).map(|p|p.x).fold(f64::INFINITY,f64::min);
    if edge<=tol || edge>=h.y-tol{return None}
    let corner=gaps.iter().filter(|p|p.x<tol).map(|p|p.z).fold(f64::INFINITY,f64::min);
    if corner<=edge+tol || corner>=h.x.min(h.z){return None}
    let count=gaps.iter().filter(|p|(p.y-edge).abs()<tol).count();
    if count<24 || count%8!=0{return None}
    let steps=count/8-1;
    let mut levels:Vec<_>=gaps.iter().filter(|p|p.y<=edge+tol).map(|p|p.y).collect();
    levels.sort_by(f64::total_cmp);
    levels.dedup_by(|a,b|(*a-*b).abs()<tol);
    let rim=levels.len().checked_sub(1)?;
    if rim==0 || steps>64{return None}
    let cuts=crate::bore::through(&local,&s.faces,h,tol)?;
    let perimeter=2.*(size.x+size.z-4.*corner)+TAU*corner;
    let cap=(size.x-2.*edge)*(size.z-2.*edge)-(4.-TAU/2.)*(corner-edge).powi(2);
    let expected=cap*2.+perimeter*(size.y-2.*edge)+(perimeter-TAU*edge/2.)*TAU*edge/2.
        +cuts.iter().map(|c|c.area_change(size.y)).sum::<f64>();
    if (expected-area).abs()>area*0.02{return None}
    let outline=corner*(1.-(TAU/(8.*steps as f64)).cos());
    let chord=edge*(1.-(TAU/(8.*rim as f64)).cos());
    let mut error:f64=0.;
    for (i,p) in samples(s).enumerate(){
        let v=frame.transpose()*p-center;
        let q=v.abs()-h;
        let xz=P::new(q.x,q.z)+corner;
        let flat=xz.max(P::ZERO).length()+xz.max_element().min(0.)-corner;
        let xy=P::new(flat,q.y)+edge;
        let d=xy.max(P::ZERO).length()+xy.max_element().min(0.)-edge;
        let d=cuts.iter().fold(d,|a,b|a.max(b.inside_distance(P::new(v.x,v.z))));
        error=error.max(d.abs());
        let limit=if i<s.points.len(){tol+outline}else{tol+outline+chord};
        if d.abs()>limit{return None}
    }
    Some(Fit{cuts,shape:Shape::Plate{width:size.x,depth:size.z,corner,steps,bevel:edge,holes:vec![]},
        height:size.y,center:frame*center,frame,error})
}
