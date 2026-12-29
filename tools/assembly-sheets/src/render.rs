use super::*;
use base64::{engine::general_purpose::STANDARD,Engine};

#[derive(Clone,Copy)]
pub struct View {
    pub eye:V,
    right:V,
    down:V,
    origin:V,
    scale:f64,
}
impl View {
    pub fn point(self,v:V)->V{
        (V::new(v.dot(self.right),v.dot(self.down),v.dot(self.eye))-self.origin)*self.scale
    }
}

pub fn camera(parts:&[Part],offsets:&[V],forced:Option<V>,w:usize,h:usize)->Result<View>{
    let mut best=None;
    let mut score=f64::NEG_INFINITY;
    for angle in [-18.,18.,-7.,7.,32.,-32.,55.,-55.,80.,-80.,145.,-145.]{
        for elev in [18.,10.,14.,24.,29.,42.,60.]{
            let a=f64::to_radians(angle);
            let e=f64::to_radians(elev);
            let eye=forced.unwrap_or(V::new(a.sin()*e.cos(),e.sin(),a.cos()*e.cos())).try_normalize().context("invalid camera")?;
            let right=V::Y.cross(eye).try_normalize().unwrap_or(V::X);
            let mut view=View{eye,right,down:right.cross(eye),origin:V::ZERO,scale:1.};
            let mut boxes=Vec::new();
            let mut low=V::splat(f64::INFINITY);
            let mut high=-low;
            for (p,&offset) in parts.iter().zip(offsets){
                let c=view.point(p.center()+offset);
                let s=p.size()*0.5;
                let r=V::new(s.dot(right.abs()),s.dot(view.down.abs()),0.);
                low=low.min(c-r); high=high.max(c+r);
                boxes.push((c-r,c+r));
            }
            let span=high-low;
            view.scale=0.956*(w as f64/span.x).min(h as f64/span.y);
            view.origin=(low+high)*0.5-V::new(w as f64,h as f64,0.)/(2.*view.scale);
            let mut penalty=0.;
            for (k,&(a,b)) in boxes.iter().enumerate(){
                for &(c,d) in &boxes[..k]{
                    let overlap=(b.min(d)-a.max(c)).max(V::ZERO);
                    let area=|v:V|v.x*v.y;
                    penalty+=area(overlap)/area(b-a).min(area(d-c)).max(1e-20);
                }
            }
            let quality=view.scale.ln()-penalty*3./parts.len() as f64+eye.z*0.55-(eye.y-0.38).abs()*0.38;
            if quality>score{score=quality;best=Some(view)}
            if forced.is_some(){break}
        }
        if forced.is_some(){break}
    }
    best.context("no finite projection")
}

pub struct Image {
    pub w:usize,pub h:usize,
    pub ids:Vec<usize>,
    pub pixels:Vec<u8>,
    pub area:Vec<usize>,
    pub targets:Vec<Option<(usize,usize,usize)>>,
    pub clipped:bool,
}
pub fn draw(parts:&[Part],offsets:&[V],view:View,w:usize,h:usize)->Image{
    let mut depth=vec![f64::NEG_INFINITY;w*h];
    let mut ids=vec![usize::MAX;w*h];
    let mut pixels=vec![0u8;w*h*4];
    let mut area=vec![0;parts.len()];
    let mut stamps=vec![usize::MAX;w*h];
    let light=V::new(-0.46,0.82,0.35).normalize();
    let mut clipped=false;
    for (i,p) in parts.iter().enumerate(){
        for &(tri,base) in &p.tris{
            let [a,b,c]=tri.map(|v|view.point(v+offsets[i]));
            let u=b-a;let v=c-a;
            let det=u.x*v.y-u.y*v.x;
            if det.abs()<1e-10{continue}
            let normal=(tri[1]-tri[0]).cross(tri[2]-tri[0]).normalize_or_zero();
            let n=normal*normal.dot(view.eye).signum();
            let lit=0.73+0.26*n.dot(light)+0.09*n.dot(view.eye);
            let color=(base*lit+V::splat(0.04+0.12*n.dot((light+view.eye).normalize_or_zero()).max(0.).powi(16))).clamp(V::splat(0.09),V::splat(0.98))*255.;
            let rgb=[color.x as u8,color.y as u8,color.z as u8,255];
            let lo=a.min(b).min(c); let hi=a.max(b).max(c);
            clipped|=lo.x<0. || lo.y<0. || hi.x>w as f64 || hi.y>h as f64;
            for y in lo.y as usize..h.min(hi.y.ceil() as usize){
                for x in lo.x as usize..w.min(hi.x.ceil() as usize){
                    let dx=x as f64+0.5-a.x;
                    let dy=y as f64+0.5-a.y;
                    let s=(dx*v.y-dy*v.x)/det;
                    let t=(dy*u.x-dx*u.y)/det;
                    if s<0. || t<0. || s+t>1.{continue}
                    let pos=y*w+x;
                    if stamps[pos]!=i{stamps[pos]=i;area[i]+=1}
                    let z=a.z+u.z*s+v.z*t;
                    if z>depth[pos]{
                        depth[pos]=z;ids[pos]=i;pixels[4*pos..4*pos+4].copy_from_slice(&rgb);
                    }
                }
            }
        }
    }
    // Manhattan distance to silhouette or occlusion boundary, in two sweeps.
    let mut margin=vec![0usize;w*h];
    let mut targets=vec![None;parts.len()];
    for k in w..w*h-w{
        if ids[k]==usize::MAX{continue}
        if [k-1,k+1,k-w,k+w].iter().any(|&j|ids[j]!=ids[k]){
            pixels[4*k..4*k+3].copy_from_slice(&[36,56,69]);
        }else{margin[k]=1+margin[k-1].min(margin[k-w])}
    }
    for k in (w..w*h-w).rev(){
        let i=ids[k];
        if i==usize::MAX{continue}
        margin[k]=margin[k].min(1+margin[k+1].min(margin[k+w]));
        if targets[i].is_none_or(|(_,_,r)|r<margin[k]){
            targets[i]=Some((k%w,k/w,margin[k]));
        }
    }
    Image{w,h,ids,pixels,area,targets,clipped}
}
impl Image{
    pub fn uri(&self)->Result<String>{
        let mut buf=Vec::new();
        let mut enc=png::Encoder::new(&mut buf,self.w as u32,self.h as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_compression(png::Compression::Fast);
        enc.write_header()?.write_image_data(&self.pixels)?;
        Ok(STANDARD.encode(buf))
    }
}
