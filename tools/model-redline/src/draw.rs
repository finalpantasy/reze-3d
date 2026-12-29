use super::*;
use base64::{Engine,engine::general_purpose::STANDARD};
use std::fmt::Write;

pub struct Camera{w:usize,h:usize,offset:V,pub scale:f64}

fn project(v:V)->V{
    let z=V::new(0.44,0.81,1.).normalize();
    let x=V::Y.cross(z).normalize();
    V::new(v.dot(x),v.dot(x.cross(z)),v.dot(z))
}

impl Camera{
    pub fn fit<'a>(parts:impl Iterator<Item=&'a Part>,w:usize,h:usize)->Self{
        let mut lo=V::splat(f64::INFINITY);
        let mut hi=-lo;
        for p in parts.flat_map(|p|p.tris.iter().flatten()){
            let q=project(*p);lo=lo.min(q);hi=hi.max(q)
        }
        let span=(hi-lo).max(V::splat(1e-6));
        let scale=(if w>=1000{0.82}else{0.9})*(w as f64/span.x).min(h as f64/span.y);
        Self{w,h,offset:V::new(w as f64,h as f64,0.)*0.5-(hi+lo)*(scale*0.5),scale}
    }
    pub fn xy(&self,v:V)->V{project(v)*self.scale+self.offset}

    pub fn draw<'a>(&self,parts:impl Iterator<Item=(usize,&'a Part)>,count:usize)->Result<Picture>{
        let (w,h)=(self.w,self.h);
        let mut depth=vec![f64::NEG_INFINITY;w*h];
        let mut ids=vec![0;w*h];
        let mut pixels=vec![0u8;w*h*4];
        for (id,part) in parts{
            for tri in &part.tris{
                let [a,b,c]=tri.map(|v|self.xy(v));
                let (e,f)=(b-a,c-a);
                let mut n=e.cross(f).normalize_or_zero();
                if n.z<0.{n=-n}
                let den=e.x*f.y-e.y*f.x;
                if den.abs()<1e-9{continue}
                let light=n.dot(V::new(-0.36,-0.64,0.68)).max(0.);
                let shade=part.color.map(|x|(x as f64*(0.49+0.54*light)+16.*light.powi(6)+4.) as u8);
                let lo=a.min(b).min(c);
                let hi=a.max(b).max(c);
                for y in lo.y as usize..h.min(hi.y.ceil() as usize){
                    for x in lo.x as usize..w.min(hi.x.ceil() as usize){
                        let (dx,dy)=(x as f64+0.5-a.x,y as f64+0.5-a.y);
                        let (u,v)=((dx*f.y-dy*f.x)/den,(dy*e.x-dx*e.y)/den);
                        if u.min(v)< -1e-8 || u+v>1.00000001{continue}
                        let i=y*w+x;
                        let z=a.z+u*e.z+v*f.z;
                        if z>depth[i]{
                            depth[i]=z;ids[i]=id;
                            pixels[4*i..4*i+3].copy_from_slice(&shade);
                            pixels[4*i+3]=255;
                        }
                    }
                }
            }
        }
        let mut paths=vec![String::new();count];
        let mut visible=vec![0usize;count];
        let mut edges=vec![std::collections::BTreeMap::<usize,Vec<usize>>::new();count];
        for (i,&id) in ids.iter().enumerate(){
            if id==0{continue}
            visible[id-1]+=1;
            let k=i+i/w;
            for (j,a,b) in [(i-w,k,k+1),(i+1,k+1,k+w+2),(i+w,k+w+2,k+w+1),(i-1,k+w+1,k)]{
                if ids[j]!=id{
                    edges[id-1].entry(a).or_default().push(b);
                    for x in &mut pixels[4*i..4*i+3]{*x=(*x as f32*0.86) as u8}
                }
            }
        }
        for (path,map) in paths.iter_mut().zip(&mut edges){
            while let Some((&start,_))=map.first_key_value(){
                let mut a=start;
                write!(path,"M{} {}",a%(w+1),a/(w+1))?;
                loop{
                    let list=map.get_mut(&a).context("open contour")?;
                    let b=list.pop().unwrap();
                    if list.is_empty(){map.remove(&a);}
                    if b==start{path.push('Z');break}
                    if a.abs_diff(b)==1{write!(path,"H{}",b%(w+1))?}else{write!(path,"V{}",b/(w+1))?}
                    a=b;
                }
            }
        }
        let mut bytes=vec![];
        {
            let mut enc=png::Encoder::new(&mut bytes,w as u32,h as u32);
            enc.set_color(png::ColorType::Rgba);
            enc.set_compression(png::Compression::Fast);
            enc.write_header()?.write_image_data(&pixels)?;
        }
        let uri=STANDARD.encode(bytes);
        Ok(Picture{anchors:if w>=1000{anchors(&ids,w,h,count)}else{vec![]},image:format!("<image width='{w}' height='{h}' href='data:image/png;base64,{uri}'/>"),paths,visible})
    }
}

pub struct Picture{pub anchors:Vec<Option<V>>,pub image:String,pub paths:Vec<String>,pub visible:Vec<usize>}

impl Picture{
    pub fn layer(&self,rows:&[Row],outline:bool)->String{
        let mut s=if outline{String::new()}else{self.image.clone()};
        for (i,path) in self.paths.iter().enumerate(){
            if path.is_empty() || (outline && rows[i].label=="unchanged"){continue}
            let style=if outline{"fill='none' stroke='#ec552a' stroke-width='2.5' stroke-dasharray='8 5' pointer-events='none'"}else{"class='surface' fill='transparent'"};
            write!(s,"<path data-id='{}' {style} d='{path}'/>",i+1).unwrap();
        }
        s
    }
}

// Manhattan clearance from the nearest background or different occurrence.
// Choose a visible interior pixel, never the part's potentially hidden center.
fn anchors(ids:&[usize],w:usize,h:usize,count:usize)->Vec<Option<V>>{
    let mut clearance=vec![0usize;w*h];
    let mut best=vec![None;count];
    let mut scores=vec![0;count];
    for (i,&id) in ids.iter().enumerate(){
        if id==0{continue}
        let left=if ids[i-1]==id{clearance[i-1]}else{0};
        let up=if ids[i-w]==id{clearance[i-w]}else{0};
        clearance[i]=left.min(up)+1;
    }
    for (i,&id) in ids.iter().enumerate().rev(){
        if id==0{continue}
        let right=if ids[i+1]==id{clearance[i+1]}else{0};
        let down=if ids[i+w]==id{clearance[i+w]}else{0};
        clearance[i]=clearance[i].min(right.min(down)+1);
        if clearance[i]>scores[id-1]{
            scores[id-1]=clearance[i];
            best[id-1]=Some(V::new((i%w) as f64+0.5,(i/w) as f64+0.5,0.));
        }
    }
    best
}

#[test]
fn leader_avoids_occluder(){
    let mut ids=vec![0;400];
    for y in 1..19{for x in 1..19{
        ids[y*20+x]=if (6..14).contains(&x) && (6..14).contains(&y){2}else{1};
    }}
    let targets=anchors(&ids,20,20,3);
    for i in 0..2{
        let p=targets[i].unwrap();
        for dx in -1..=1{for dy in -1..=1{
            assert_eq!(ids[((p.y as i32+dy)*20+p.x as i32+dx) as usize],i+1);
        }}
    }
    assert!(targets[2].is_none());
}
