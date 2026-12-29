use reze_geom::eval_geom_op;
use reze_ops::GeomOp;
use reze_types::MeshData;
use glam::Vec3;
use serde_json::{json, Value};

fn surface() -> MeshData {
    MeshData { positions: vec![[0.,0.,0.],[0.,0.,2.],[3.,0.,0.],[3.,0.,2.]], indices: vec![[0,1,2],[2,1,3]], normals: vec![[0.,1.,0.];4], uvs:vec![[0.,0.],[0.,1.],[1.,0.],[1.,1.]], mat_slots:vec![0;2], ..Default::default() }
}
fn recipe(surface: MeshData) -> Value {
    json!({"op":"surface_cards","inner":{"op":"raw_mesh","mesh":surface},"density":10.0,"length":"20 cm","width":"5 cm","spread":0.6,"seed":7,"tiles":2})
}
fn build(r: Value) -> Result<MeshData,String> {
    let op: GeomOp = serde_json::from_value(r).map_err(|e|e.to_string())?;
    eval_geom_op(&op,false).map(|(m,_)|m).map_err(|e|e.to_string())
}
#[test]
fn anchored_area_weighted_cards_are_repeatable_and_valid() {
    let r=recipe(surface()); let a=build(r.clone()).unwrap(); let b=build(r.clone()).unwrap();
    assert_eq!(a,b); assert!(!a.closed); a.validate().unwrap();
    assert_eq!(a.positions.len(),60*7); assert_eq!(a.indices.len(),60*5);
    for (points, uv) in a.positions.chunks_exact(7).zip(a.uvs.chunks_exact(7)) {
        let root=Vec3::from_array(points[0]); assert_eq!(root.y,0.);
        assert!((0. ..=3.).contains(&root.x) && (0. ..=2.).contains(&root.z));
        assert!(points[1..].iter().all(|p|p[1]>0.));
        let tip=(Vec3::from_array(points[5])+Vec3::from_array(points[6]))*0.5;
        assert!((tip.y-0.2).abs()<0.04); assert!((tip-root).length()<0.25);
        assert!((Vec3::from_array(points[5])-Vec3::from_array(points[6])).length() < (Vec3::from_array(points[1])-Vec3::from_array(points[2])).length());
        let col=(uv[0][0]*2.).floor(); let row=(uv[0][1]*2.).floor();
        assert!(uv.iter().all(|p|p[0]>=col/2. && p[0]<=(col+1.)/2. && p[1]>=row/2. && p[1]<=(row+1.)/2.));
        assert!((uv[0][1]*2.-row-0.88).abs()<1e-5); assert!((uv[5][1]*2.-row-0.12).abs()<1e-5);
    }
    for tri in &a.indices {let [p,q,r]=tri.map(|i|Vec3::from_array(a.positions[i as usize])); assert!((q-p).cross(r-p).length()>1e-8);}
    let mut changed=r; changed["seed"]=json!(8); assert_ne!(a.positions,build(changed).unwrap().positions);
}
#[test]
fn invalid_parameters_and_empty_surface_return_errors() {
    for (key,val) in [("density",json!(0)),("density",json!(100000000)),("width",json!("0 cm")),("length",json!("-1 cm")),("spread",json!(1.1)),("tiles",json!(3))] {
        let mut r=recipe(surface()); r[key]=val; assert!(build(r).is_err(),"{key}");
    }
    assert!(build(recipe(MeshData::default())).is_err());
}
#[test]
fn oriented_surface_and_unequal_area_distribution() {
    let mut s=surface(); s.positions=vec![[0.,0.,0.],[0.,0.,1.],[0.,1.,0.],[0.,0.,10.],[0.,0.,14.],[0.,1.,10.]]; s.indices=vec![[0,1,2],[3,4,5]]; s.uvs=vec![[0.,0.];6];s.normals=vec![[-1.,0.,0.];6];
    let mut r=recipe(s);r["density"]=json!(1000.0);let a=build(r).unwrap();
    assert_eq!(a.positions.len()/7,2500);let small=a.positions.chunks_exact(7).filter(|p|p[0][2]<2.).count(); assert!((420..580).contains(&small),"small={small}");
    assert!(a.positions.chunks_exact(7).all(|p|p[0][0]==0. && p[1..].iter().all(|q|q[0]<0.)));
}
#[test]
fn transformed_cube_has_roots_on_surface_and_outward_rise_at_two_scales() {
    for size in [0.01f64, 10.] {
        let mut r=recipe(surface());
        r["inner"]=json!({"op":"transform","translation":[2.0*size,3.0*size,4.0*size],"inner":{"op":"box","w":size,"h":size,"d":size,"segs":[1,1,1]}});
        r["length"]=json!(size*0.2);r["width"]=json!(size*0.05);r["density"]=json!(10.0/(size*size));r["spread"]=json!(0.0);
        let a=build(r).unwrap(); assert!((59..=61).contains(&(a.positions.len()/7)));
        let center=Vec3::new((2.*size) as f32,(3.*size) as f32,(4.*size) as f32);let half=size as f32*0.5;
        for p in a.positions.chunks_exact(7) {
            let root=Vec3::from_array(p[0])-center; let axis=(0..3).max_by(|&i,&j|root[i].abs().total_cmp(&root[j].abs())).unwrap();
            assert!((root[axis].abs()-half).abs()<size as f32*1e-5);
            let tip=(Vec3::from_array(p[5])+Vec3::from_array(p[6]))*0.5-center;
            assert!((tip[axis].abs()-half-size as f32*0.2).abs()<size as f32*1e-5);
        }
    }
}
#[test]
fn cards_cannot_be_mislabeled_as_closed_even_when_transformed() {
    let mut r = recipe(surface());
    r=json!({"op":"transform","translation":[0,10,0],"inner":r});
    let op:GeomOp=serde_json::from_value(r).unwrap();
    let e=eval_geom_op(&op,true).err().expect("open cards accepted as closed");
    assert!(e.to_string().contains("closed:false"),"{e}");
}
#[test]
fn all_atlas_grids_have_in_cell_uv_and_winding_normals() {
    for tiles in [1,2,4] {
        let mut r=recipe(surface()); r["tiles"]=json!(tiles);
        let a=build(r).unwrap();
        let n=tiles as f32;
        for uv in a.uvs.chunks_exact(7) {
            let col=(uv[0][0]*n).floor(); let row=(uv[0][1]*n).floor();
            assert!(uv.iter().all(|p|p[0]>=col/n && p[0]<=(col+1.)/n && p[1]>=row/n && p[1]<=(row+1.)/n));
        }
        for tri in &a.indices {
            let [p,q,r]=tri.map(|i|Vec3::from_array(a.positions[i as usize])); let normal=(q-p).cross(r-p).normalize();
            for i in tri { assert!(normal.dot(Vec3::from_array(a.normals[*i as usize]))>0.85); }
        }
    }
}
#[test]
fn invalid_values_fail_for_the_intended_reasons() {
    for (key,val,msg) in [("density",json!(0),"finite and positive"),("density",json!(100000000),"card cap"),("width",json!("0 cm"),"finite and positive"),("spread",json!(1.1),"spread"),("tiles",json!(3),"tiles")] {
        let mut r=recipe(surface());r[key]=val;
        assert!(build(r).unwrap_err().contains(msg),"{key}");
    }
    assert!(build(recipe(MeshData::default())).unwrap_err().contains("positive triangle area"));
}
