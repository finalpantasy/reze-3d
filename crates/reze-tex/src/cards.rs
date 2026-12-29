use rayon::prelude::*;
use reze_types::CardKind;
use crate::recipes::{compute_stats,RawMaps};
use std::f32::consts::{PI,TAU};
fn mix(mut x:u64)->u64 {x^=x>>30;x=x.wrapping_mul(0xbf58476d1ce4e5b9);x^=x>>27;x=x.wrapping_mul(0x94d049bb133111eb);x^(x>>31)}
fn unit(seed:u64)->f32 {(mix(seed)>>40) as f32/16777215.0}
fn q(x:f32)->u8{(x.clamp(0.,1.)*255.).round() as u8}
fn smooth(x:f32)->f32{let x=x.clamp(0.,1.);x*x*(3.-2.*x)}
fn frac(x:f32)->f32{x-x.floor()}
// Continuous pixel coverage; x [-1,1], t=0 root v=0.88, t=1 tip v=0.12.
fn sample(kind:CardKind,x:f32,t_unclamped:f32,aa:f32,key:u64,micro:f32)->(f32,f32,f32,f32){
 let t=t_unclamped.clamp(0.,1.);
 let phase=TAU*unit(key);let curve=(t*PI).sin()*(unit(key.wrapping_add(11))-0.5)*0.26;
 let dx=x-curve;
 let longitudinal=t_unclamped.min(1.-t_unclamped)*1.52;
 let (dist,light,normal_x,rough)=match kind {
  CardKind::Leaf=>{
   let blade_t=((t-0.10)/0.90).clamp(0.,1.);
   let envelope=(PI*blade_t).sin().max(0.).powf(0.68);
   let shape=(0.68+0.07*unit(key.wrapping_add(1)))*envelope*(1.-0.17*blade_t);
   let edge=shape*(1.+0.09*(TAU*blade_t*10.+phase).sin());
   let stem=0.022*(1.-0.5*t)-dx.abs();
   let blade=(edge-dx.abs()).min((t-0.10)*1.52);
   let midrib=1.-smooth(dx.abs()/0.035);
   let vein_pos=frac(t*8.-dx.abs()*2.8+phase*0.03);
   let side_veins=(1.-smooth(vein_pos.min(1.-vein_pos)/0.10))*envelope;
   let light=0.78+0.17*(1.-dx.abs())+0.15*midrib+0.10*side_veins+(micro-0.5)*0.10;
   (blade.max(stem),light,dx.signum()*(0.13*(1.-midrib)+0.07*side_veins),0.58+0.15*micro+0.10*(1.-midrib))
  }
  CardKind::Feather=>{
   let u=((t-0.11)/0.89).clamp(0.,1.);
   let envelope=(PI*u).sin().max(0.).powf(0.77);
   let asym=if dx<0.{0.90}else{1.};
   let width=(0.62+0.10*unit(key.wrapping_add(3)))*envelope*asym*(1.+0.035*(u*TAU*13.+phase).sin());
   let shaft=0.027*(1.-0.65*t)-dx.abs();
   let ratio=(dx.abs()/width.max(0.04)).clamp(0.,1.);
   let barb=frac(t*26.-dx.abs()*4.5+phase*0.02);
   let split=(barb.min(1.-barb)-0.085)*0.08;
   let mut vane=(width-dx.abs()).min((t-0.11)*1.52);
   if ratio>0.46 {vane=vane.min(split + (1.-ratio)*0.032);}
   let spine=1.-smooth(dx.abs()/0.035);
   let stripe=(TAU*barb).cos();
   (vane.max(shaft),0.87+0.14*spine+0.10*stripe+(micro-0.5)*0.10,dx.signum()*0.07+stripe*0.045,0.57+0.18*micro+0.04*stripe)
  }
  CardKind::Hair=>{
   let mut best=-10.;let mut shade=0.85;let mut slope=0.;
   for strand in 0..7 {
    let k=key.wrapping_add((strand as u64+1).wrapping_mul(0x9e3779b97f4a7c15));
    let j=strand as f32-3.;let end=0.74+0.26*unit(k);
    let tu=(t/end).clamp(0.,1.);
    let centre=j*0.16*(0.90-0.65*tu)+(0.12+0.05*unit(k.wrapping_add(1)))*(PI*tu).sin()*((phase+j*0.85).sin());
    let local=dx-centre;
    let radius=(0.069+0.014*unit(k.wrapping_add(2)))*(1.-tu).max(0.).sqrt()+0.004;
    let d=(radius-local.abs()).min((end-t_unclamped)*1.52);
    if d>best {best=d;let c=(local/radius.max(0.008)).clamp(-1.,1.);shade=0.70+0.27*(1.-c*c).sqrt()+0.10*unit(k.wrapping_add(4))+(micro-0.5)*0.08;slope=c*0.27;}
   }
   (best,shade,slope,0.48+0.19*micro+0.07*t)
  }
 };
 let coverage=smooth((dist.min(longitudinal)+aa)/(2.*aa));
 (coverage,light,normal_x,rough)
}
pub(crate) fn generate(size:u32,kind:CardKind,tiles:u32,color:[f32;3],seed:u64)->(Vec<u8>,RawMaps){
 let s=size as usize;let n=s*s;
 let tiles=if matches!(tiles,1|2|4) && size/tiles>=64 {tiles as usize}else{1};
 let cell=(s/tiles).max(1);let aa=1.25/cell as f32;
 let color=color.map(|c|if c.is_finite(){c.clamp(0.,1.)}else{0.5});
 let mut rgba=vec![0u8;n*4];let mut albedo=vec![0u8;n*3];let mut normal=vec![0u8;n*3];let mut orm=vec![0u8;n*3];
 (rgba.par_chunks_mut(s*4),albedo.par_chunks_mut(s*3),normal.par_chunks_mut(s*3),orm.par_chunks_mut(s*3)).into_par_iter().enumerate().for_each(|(y,(rgba,albedo,normal,orm))|{
  let ty=y/cell;let v=(y%cell) as f32/cell as f32+0.5/cell as f32;
  let t=(0.88-v)/0.76;
  for x in 0..s {
   let tx=x/cell;let u=(x%cell) as f32/cell as f32+0.5/cell as f32;
   let key=mix(seed ^ ((ty*tiles+tx+1) as u64).wrapping_mul(0x9e3779b97f4a7c15));
   let micro=unit(key ^ (x as u64).wrapping_mul(0x45d9f3b) ^ (y as u64).wrapping_mul(0x119de1f3));
   let (alpha,shade,nx,rough)=sample(kind,u*2.-1.,t,aa,key,micro);
   let shade=shade*(0.93+0.14*unit(key.wrapping_add(9)));
   let rgb=color.map(|c|q(c*shade));
   rgba[x*4..x*4+3].copy_from_slice(&rgb);rgba[x*4+3]=q(alpha);
   albedo[x*3..x*3+3].copy_from_slice(&rgb);
   let nx=nx*alpha;let ny=(micro-0.5)*0.05*alpha;let nz=(1.-nx*nx-ny*ny).max(0.).sqrt();
   normal[x*3..x*3+3].copy_from_slice(&[q(nx*0.5+0.5),q(ny*0.5+0.5),q(nz*0.5+0.5)]);
   let ao=0.83+0.17*micro;
   orm[x*3..x*3+3].copy_from_slice(&[q(ao),q(rough),0]);
  }
 });
 let stats=compute_stats(&albedo,&normal,&orm);
 (rgba,RawMaps{albedo_rgb:albedo,normal_rgb:normal,orm_rgb:orm,stats})
}
