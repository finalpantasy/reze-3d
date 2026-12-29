use glam::{DVec3, Vec3};
use reze_geom::cards::{scatter_groom_cards, scatter_groom_guides, CardOptions};
use reze_geom::eval_geom_op;
use reze_ops::{GeomOp};
use reze_ops::geom_op::{GroomTopology,SurfaceGroom};
use reze_types::MeshData;
use serde_json::json;

fn plane() -> MeshData {
    MeshData {positions:vec![[0.,0.,0.],[0.,0.,2.],[3.,0.,0.],[3.,0.,2.]],
        indices:vec![[0,1,2],[2,1,3]],normals:vec![[0.,1.,0.];4],
        uvs:vec![[0.,0.],[0.,1.],[1.,0.],[1.,1.]],mat_slots:vec![0;2],..Default::default()}
}
fn options() -> CardOptions {
    CardOptions{density:10.,length:0.2,width:0.05,spread:0.,seed:7,tiles:2}
}
fn groom() -> SurfaceGroom {
    SurfaceGroom{flow:[1.,0.,0.],lay:0.96,topology:GroomTopology::Quad}
}
fn assert_mesh(mesh:&MeshData) {
    assert!(!mesh.closed);
    mesh.validate().unwrap();
    for tri in &mesh.indices {
        let [p,q,r]=tri.map(|i|Vec3::from_array(mesh.positions[i as usize]));
        let n=(q-p).cross(r-p);
        assert!(n.is_finite() && n.length_squared()>0.);
        for i in tri {
            let normal=Vec3::from_array(mesh.normals[*i as usize]);
            assert!((normal.length()-1.).abs()<1e-5);
            assert!(normal.dot(n.normalize())>0.99);
        }
    }
}
#[test]
fn directional_quad_guides_are_deterministic_bounded_and_anchored() {
    let source=plane();let o=options();let g=groom();
    let guides=scatter_groom_guides(&source,o,g).unwrap();
    assert_eq!(guides.len(),60);
    assert_eq!(guides,scatter_groom_guides(&source,o,g).unwrap());
    let mut changed=o;changed.seed=8;
    assert_ne!(guides,scatter_groom_guides(&source,changed,g).unwrap());
    let q=scatter_groom_cards(&source,o,g).unwrap();
    assert_mesh(&q);assert_eq!(q.positions.len(),60*4);assert_eq!(q.indices.len(),60*2);
    assert!(q.normals.iter().all(|n|n[1]>0.9));
    for (guide,points) in guides.iter().zip(q.positions.chunks_exact(4)) {
        let [p0,p1,p2,p3]=points.try_into().map(|p:[[f32;3];4]|p.map(Vec3::from_array)).unwrap();
        let root=(p0+p1)*0.5;let tip=(p2+p3)*0.5;
        assert!((root-guide.root.as_vec3()).length()<1e-6);
        assert!((tip-guide.tip.as_vec3()).length()<1e-6);
        assert!(root.y.abs()<1e-6);
        let d=guide.tip-guide.root;
        assert!(d.x>0. && d.y>0. && d.z.abs()<1e-12);
        assert!(d.length()<=o.length+1e-12 && d.length()>=0.8*o.length-1e-12);
        assert!((d.x/d.length()-g.lay).abs()<1e-12);
        assert!(guide.width<=o.width && guide.width>=0.8*o.width);
        let root2=guide.source_triangle.iter().zip(guide.barycentric).fold(DVec3::ZERO,|a,(&i,w)|a+DVec3::from_array(source.positions[i as usize].map(f64::from))*w);
        assert!((root2-guide.root).length()<1e-12);
    }
    let mut ribbon=g;ribbon.topology=GroomTopology::Ribbon;
    assert_eq!(guides,scatter_groom_guides(&source,o,ribbon).unwrap());
    let r=scatter_groom_cards(&source,o,ribbon).unwrap();
    assert_mesh(&r);assert_eq!(r.indices.len(),60*5);assert_eq!(r.positions.len(),60*7);
    for (guide,points) in guides.iter().zip(r.positions.chunks_exact(7)) {
        let root=Vec3::from_array(points[0]);let tip=(Vec3::from_array(points[5])+Vec3::from_array(points[6]))*0.5;
        assert!((root-guide.root.as_vec3()).length()<1e-6);assert!((tip-guide.tip.as_vec3()).length()<1e-6);
    }
}
#[test]
fn curved_groom_has_outward_lift_and_parallel_flow_fallback() {
    let op:GeomOp=serde_json::from_value(json!({"op":"sphere","r":0.2,"segs":32})).unwrap();
    let source=eval_geom_op(&op,true).unwrap().0;
    let mut o=options();o.density=2000.;o.length=0.02;o.width=0.008;o.spread=0.4;
    let mut g=groom();g.flow=[0.,-1.,0.];g.lay=0.98;
    let guides=scatter_groom_guides(&source,o,g).unwrap();
    assert!(guides.len()>900);
    for d in &guides {
        let shift=d.tip-d.root;
        assert!(shift.dot(d.geometric_normal)>0.0);
        assert!(shift.length()<=o.length+1e-12);
        assert!(d.side.dot(d.geometric_normal).abs()<1e-10);
    }
    assert_mesh(&scatter_groom_cards(&source,o,g).unwrap());
    g.flow=[0.,1.,0.]; // exact normal-parallel on planar source
    let p=scatter_groom_guides(&plane(),options(),g).unwrap();
    assert_eq!(p,scatter_groom_guides(&plane(),options(),g).unwrap());
    assert!(p.iter().all(|d|d.tangent.is_finite()&&d.tangent.y.abs()<1e-12&&(d.tip-d.root).y>0.));
}
#[test]
fn legacy_serialization_omits_groom_and_validation_is_strict() {
    let r=json!({"op":"surface_cards","inner":{"op":"raw_mesh","mesh":plane()},"density":10.,"length":"20 cm","width":"5 cm","spread":0.6,"seed":7,"tiles":2});
    let op:GeomOp=serde_json::from_value(r.clone()).unwrap();
    assert!(serde_json::to_value(&op).unwrap().get("groom").is_none());
    let legacy=eval_geom_op(&op,false).unwrap().0;
    assert_eq!(legacy.positions.len(),60*7);assert_eq!(legacy.indices.len(),60*5);
    let mut explicit=r.clone();explicit["groom"]=serde_json::Value::Null;
    let explicit:GeomOp=serde_json::from_value(explicit).unwrap();
    assert_eq!(serde_json::to_value(&op).unwrap(),serde_json::to_value(&explicit).unwrap());
    assert_eq!(legacy,eval_geom_op(&explicit,false).unwrap().0);
    for bad in [json!({"flow":[0,0,0],"lay":0.9}),json!({"flow":[1,0,0],"lay":1.0}),json!({"flow":[1,0,0],"lay":-0.1})] {
        let mut b=r.clone();b["groom"]=bad;let b:GeomOp=serde_json::from_value(b).unwrap();
        assert!(eval_geom_op(&b,false).is_err());
    }
    let mut valid=r;valid["groom"]=json!({"flow":[1,0,0],"lay":0.96});
    let op:GeomOp=serde_json::from_value(valid).unwrap();
    assert!(eval_geom_op(&op,true).is_err());
}
