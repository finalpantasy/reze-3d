//! Small orthographic inspection sheet. No GPU or viewer state required.
use crate::{Result,inspect::{Mesh,Point,sub,dot,cross}};
use std::{fs::File,path::Path};

const W:usize=540;
const H:usize=390;
const WIDTH:usize=W*3;
fn unit(v:Point)->Point{v.map(|a|a/dot(v,v).sqrt())}

pub fn render(all:&[Mesh],path:&Path,section:f64)->Result<()>{
    let mut rgb=vec![238;WIDTH*H*3*3];
    let mut depth=vec![f64::NEG_INFINITY;WIDTH*H*3];
    let views=[
        [0.65,1.2,1.],[0.,1.,0.],[0.,1.,0.],
        [0.,0.,1.],[0.,0.,-1.],[0.,-1.,0.],
        [-1.,0.,0.],[1.,0.,0.],[0.,0.,1.]
    ];
    for (n,v) in views.into_iter().enumerate(){
        let forward=unit(v);
        let right=if v[1].abs()==1.{[1.,0.,0.]}else{unit(cross([0.,1.,0.],forward))};
        let up=cross(forward,right);
        let project=|p|[dot(p,right),dot(p,up),dot(p,forward)];
        let mut lo=[f64::INFINITY;2];
        let mut hi=[f64::NEG_INFINITY;2];
        for p in all.iter().flat_map(|m|m.faces.iter().flatten()){
            let q=project(*p);
            for i in 0..2{lo[i]=lo[i].min(q[i]);hi[i]=hi[i].max(q[i]);}
        }
        let scale=((W-38) as f64/(hi[0]-lo[0])).min((H-38) as f64/(hi[1]-lo[1]));
        let pixel=|p:Point|{
            let [x,y,z]=project(p);
            [(x-(hi[0]+lo[0])/2.)*scale+W as f64/2.,
             ((hi[1]+lo[1])/2.-y)*scale+H as f64/2.,z]
        };
        for m in all{
            if n==2 && !(m.name=="Shell" || m.name.starts_with("Boss_") || m.name=="Seal"){continue}
            for tri in &m.faces{
                let [a,b,c]=tri.map(pixel);
                let (u,v)=(sub(b,a),sub(c,a));
                let normal=cross(u,v);
                if normal[2].abs()<1e-10{continue}
                let light=dot(unit(normal),[0.36,0.65,-0.68]);
                let shade=0.69+0.37*light.max(0.)+0.10*light.min(0.);
                let color=m.color.map(|f|(255.*(f*shade+0.08*light.max(0.).powi(9))) as u8);
                for y in a[1].min(b[1]).min(c[1]) as usize..=a[1].max(b[1]).max(c[1]) as usize{
                    for x in a[0].min(b[0]).min(c[0]) as usize..=a[0].max(b[0]).max(c[0]) as usize{
                        let dx=x as f64+0.5-a[0];
                        let dy=y as f64+0.5-a[1];
                        let s=(dx*v[1]-dy*v[0])/normal[2];
                        let t=(dy*u[0]-dx*u[1])/normal[2];
                        if s<0. || t<0. || s+t>1.{continue}
                        let z=a[2]+u[2]*s+v[2]*t;
                        let index=(n/3*H+y)*WIDTH+n%3*W+x;
                        if n==8 && z>section {continue}
                        if z>depth[index] {
                            depth[index]=z;
                            let fill=if n==8 && normal[2]>0.{[236,146,57]}else{color};
                            rgb[index*3..index*3+3].copy_from_slice(&fill);
                        }
                    }
                }
            }
        }
    }
    let mut enc=png::Encoder::new(File::create(path)?,WIDTH as u32,(H*3) as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.write_header()?.write_image_data(&rgb)?;
    Ok(())
}
