//! Deterministic analytic controls, independent of mesh intersection code.
use super::{check,model::Part,Plan,V};

#[allow(dead_code)]
mod shapes {
    include!("../examples/pack.rs");
    pub fn cuboid(x:f32,y:f32,z:f32,w:f32,h:f32,d:f32,flip:bool)->Vec<P>{
        prism(&[[x,z],[x+w,z],[x+w,z+d],[x,z+d]],y,y+h,flip)
    }
}

#[test]
fn reference_sweep_statistics(){
    let mut misses=0;
    let mut alarms=0;
    let mut endpoint_misses=0;
    let mut worst=0f64;
    let mut worst_width=0f64;
    for i in 0..120 {
        let q=glam::DQuat::from_axis_angle(V::new(3.,2.,7.).normalize(),i as f64*0.13);
        let reflect=if i%2==0 {1.}else{-1.};
        let rotate=|v:V|q*(v*V::new(reflect,1.,1.));
        let make=|name:&str,pts:Vec<[f32;3]>|{
            let tris=pts.chunks_exact(3).map(|t|[t[0],t[1],t[2]].map(|v|
                rotate(V::from_array(v.map(f64::from)))+V::new(40.,99.,-134.))).collect();
            Part::new(name.into(),format!("case {i}"),tris)
        };
        let y=-30.+(i%20) as f32;
        let x=[0.75,1.125,1.5,2.][i%4];
        let margin=0.25;
        let height=if i%5==0 {0.0009765625}else{1.};
        let m=make("a",shapes::cuboid(-1.,-1.,-1.,2.,1.+height,2.,i%3==1));
        let f=make("b",shapes::cuboid(x,y,-1.,3.,0.001953125,2.,i%3==2));
        let p=Plan{assembly:"".into(),separate:None,moving:vec![],from_mm:rotate(-40.*V::Y),
            via_mm:None,clearance_mm:margin,tolerance_mm:0.001,budget:1000,contact:vec![]};
        let r=check::run(&p,&[m],&[f],vec![p.from_mm,V::ZERO]);
        let lateral=f64::from(x-1.).max(0.);
        let blocked=lateral<=margin;
        if blocked {
            // Obstacles are strictly between -30 and -10, so endpoints never overlap.
            endpoint_misses+=1;
            if r.status!="blocked" {misses+=1;continue}
            let expected=40.+f64::from(y-height)-(margin*margin-lateral*lateral).sqrt();
            let [lo,hi]=r.first_block_mm.unwrap();
            worst=worst.max((hi-expected).abs());
            worst_width=worst_width.max(hi-lo);
            assert!(lo<=expected+1e-7 && expected<=hi+1e-7,"case {i}: {lo}..{hi} vs {expected}");
        } else if r.status!="clear" {alarms+=1}
    }
    println!("n=120 endpoint misses={endpoint_misses}, swept misses={misses}, clear controls flagged={alarms}, worst upper error={worst:.9} mm, widest={worst_width:.9} mm");
    assert_eq!((misses,alarms),(0,0));
    assert!(worst<=0.001 && worst_width<=0.001);
}
