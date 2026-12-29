use super::{check,model::Part,Contact,Plan,V,Tri};
#[allow(dead_code)]
mod fixtures {
    include!("../examples/pack.rs");
    pub fn block(lo:[f32;3],hi:[f32;3],flip:bool)->Vec<P> {
        let [x,y,z]=lo;
        let [a,b,c]=hi;
        prism(&[[x,z],[a,z],[a,c],[x,c]],y,b,flip)
    }
    pub fn pin(r:f32,lo:f32,hi:f32,n:usize)->Vec<P>{round(r,lo,hi,n)}
}
fn part(id:&str,pts:Vec<[f32;3]>)->Part{
    let tris=pts.chunks_exact(3).map(|t|[t[0],t[1],t[2]].map(|p|V::from_array(p.map(f64::from)))).collect();
    Part::new(id.into(),id.into(),tris)
}
fn block(id:&str,l:[f32;3],h:[f32;3])->Part{part(id,fixtures::block(l,h,false))}
fn plan()->Plan{
    Plan{assembly:"test".into(),separate:None,moving:vec![],from_mm:-40.*V::Y,via_mm:None,
        clearance_mm:0.,tolerance_mm:0.0001,budget:1_000_000,contact:vec![]}
}
fn go(p:&Plan,a:&[Part],b:&[Part])->check::Review{
    let mut path=vec![p.from_mm];path.extend(p.via_mm);path.push(V::ZERO);
    check::run(p,a,b,path)
}
fn at(r:&check::Review,d:f64){
    assert_eq!(r.status,"blocked","{r:?}");
    let [l,h]=r.first_block_mm.unwrap();
    assert!(l<=d+1e-7 && h>=d-1e-7 && h-l<=0.000101,"{r:?}, expected {d}")
}
#[test]
fn hidden_head_and_clear_variant(){
    for n in [8,12,32] {
        let a=[part("Shaft",fixtures::pin(2.,0.,16.,n)),part("Head",fixtures::pin(6.,-3.,-0.25,n))];
        for x in [4.,8.] {
            let b=[block("lip",[x,-17.,-4.],[14.,-16.,4.]),block("jaw",[3.,1.,-7.],[12.,13.,7.])];
            let p=plan();
            for start in [p.from_mm,V::ZERO] {
                let end=check::run(&p,&a,&b,vec![start,start]);
                assert_eq!(end.status,"clear","{end:?}");
            }
            let r=go(&p,&a,&b);
            if x==4. {
                at(&r,23.25);
                let [l,h]=r.release_mm.unwrap();
                assert!(l<=27.+1e-7 && h>=27.-1e-7 && h-l<=p.tolerance_mm,"{r:?}");
            }else{assert_eq!(r.status,"clear","{r:?}")}
        }
    }
}
#[test]
fn separate_runs_and_still_blocked(){
    let a=[block("insert",[-1.;3],[1.;3])];
    let b=[block("lip",[-2.,-24.,-2.],[2.,-22.,2.]),
           block("neighbor",[-2.,-12.,-2.],[2.,-10.,2.])];
    let r=go(&plan(),&a,&b);
    at(&r,15.);
    let [lo,hi]=r.release_mm.expect("first run must release before neighbor");
    assert!(lo<=19.+1e-7 && hi>=19.-1e-7 && hi-lo<=plan().tolerance_mm);
    let at_seat=go(&plan(),&a,&[block("seat",[-2.,0.,-2.],[2.,2.,2.])]);
    assert_eq!(at_seat.release_status,super::span::SEAT,"{at_seat:?}");
    assert!(at_seat.release_mm.is_none());
    let buried=go(&plan(),&a,&[block("solid",[-3.;3],[3.;3])]);
    assert_eq!(buried.release_status,super::span::SEAT,"{buried:?}");
}
#[test]
fn sliver_grazing_and_clearance(){
    let a=[block("foil",[-1.,0.,-1.],[1.,0.002,1.])];
    for (x,gap) in [(0.,0.),(1.,0.),(1.25,0.5),(1.25,0.1)] {
        let b=[block("edge",[x,-15.125,-1.],[3.,-15.124,1.])];
        let r=go(&Plan{clearance_mm:gap,..plan()},&a,&b);
        if x>1. && gap<0.25 {assert_eq!(r.status,"clear")}
        else {at(&r,40.-15.125-0.002-(gap*gap-f64::from((x-1.).max(0.)).powi(2)).sqrt())}
    }
}
#[test]
fn lateral_detour_and_corner(){
    let a=[block("slider",[-1.;3],[1.;3])];
    let mut b=vec![block("catch",[4.,-23.,-2.],[6.,-17.,2.])];
    let mut p=Plan{from_mm:V::new(10.,-40.,0.),..plan()};
    assert_eq!(go(&p,&a,&b).status,"blocked");
    p.via_mm=Some(-40.*V::Y);
    assert_eq!(go(&p,&a,&b).status,"clear");
    b.push(block("thin guide",[5.,-41.,-2.],[5.01,-39.,2.]));
    // The guide's authored second edge is stored as f32 (5.01000022888...).
    at(&go(&p,&a,&b),10.-f64::from(5.01_f32)-1.);
}
#[test]
fn occupied_socket_preserves_axial_prefix(){
    let m=[part("insert",fixtures::pin(1.,-2.,12.,12))];
    let f=[part("existing",fixtures::pin(1.25,0.,10.,12))];
    let result=go(&plan(),&m,&f);
    at(&result,28.);
    assert_eq!(result.checked_pairs,result.total_pairs);
}
#[test]
fn starting_inside_and_open_budget(){
    let mut a=[block("core",[-1.;3],[1.;3])];
    let b=[block("case",[-2.,-42.,-2.],[2.,-38.,2.])];
    at(&go(&plan(),&a,&b),0.);
    assert_eq!(go(&Plan{budget:1,..plan()},&a,&b).status,"unresolved");
    a[0].tris.pop();
    let open=Part::new("open".into(),"mesh".into(),a[0].tris.clone());
    assert_eq!(go(&plan(),&[open],&b).status,"unresolved")
}
#[test]
fn intended_contact_excludes_earlier_collision(){
    let a=[block("a",[-1.;3],[1.;3])];
    let mut b=[block("b",[-2.,1.,-2.],[2.,3.,2.])];
    at(&go(&plan(),&a,&b),40.);
    let mut p=plan();
    p.contact.push(Contact{moving:"a".into(),fixed:"b".into(),
        moving_faces:(0..12).filter(|&i|a[0].tris[i].iter().any(|v|v.y==1.)).collect(),
        fixed_faces:(0..12).filter(|&i|b[0].tris[i].iter().all(|v|v.y==1.)).collect()});
    let r=go(&p,&a,&b);
    assert_eq!(r.status,"clear","{r:?}");
    p.contact[0].moving_faces.pop();
    assert_eq!(go(&p,&a,&b).status,"blocked");
    b[0]=block("b",[-2.,-9.,-2.],[2.,-8.,2.]);
    at(&go(&p,&a,&b),30.);
}
#[test]
fn arbitrary_rotation_reflection_and_new_diagonals(){
    for flip in [false,true] {
        for i in 0..12 {
            let q=glam::DQuat::from_axis_angle(V::new(1.,3.,2.).normalize(),i as f64*0.39);
            let transform=|x:V|q*(x*V::new(-1.,1.,1.));
            let make=|id:&str,l,h|{
                let p=part(id,fixtures::block(l,h,flip));
                let tris:Vec<Tri>=p.tris.iter().map(|t|t.map(|x|transform(x)+V::splat(123.))).collect();
                Part::new(id.into(),"renamed".into(),tris)
            };
            let a=[make("p",[-1.;3],[1.;3])];
            let b=[make("q",[0.,-15.,0.],[3.,-14.,3.])];
            at(&go(&Plan{from_mm:transform(plan().from_mm),..plan()},&a,&b),24.);
        }
    }
}
