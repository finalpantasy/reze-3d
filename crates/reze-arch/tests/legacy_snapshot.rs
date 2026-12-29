use reze_arch::{BuildingArchetype, BuildingSpec, BayKind, build_building_mesh, derive_building_plan};
use reze_types::MeshData;
fn bytes(m: &MeshData) -> Vec<u8> {
    let mut b=Vec::new();
    macro_rules! channel {($v:expr)=>{{let v=&$v;b.extend_from_slice(&(v.len() as u64).to_le_bytes());for x in v{for c in x{b.extend_from_slice(&c.to_le_bytes());}}}}}
    channel!(m.positions);channel!(m.indices);channel!(m.normals);channel!(m.uvs);channel!(m.uvs1);
    b.extend_from_slice(&(m.mat_slots.len() as u64).to_le_bytes());for x in &m.mat_slots {b.extend_from_slice(&x.to_le_bytes());}
    b.push(m.closed as u8);channel!(m.tangents);channel!(m.joints);channel!(m.weights);channel!(m.colors);b
}
#[test]
fn short_entry_has_room_for_original_door_hardware() {
    let mut s=BuildingSpec::preset(BuildingArchetype::Storefront,42);
    s.ground_floor_h=2.4;
    let p=derive_building_plan(&s).unwrap();
    let d=p.floors[0].front_bays.iter().find(|x|x.kind==BayKind::RecessedEntryDoor).unwrap();
    let m=build_building_mesh(&p,true);
    m.validate().unwrap();
    let pw=((d.x_max-d.x_min)*0.14).clamp(0.22,0.45);
    let x0=d.x_min+pw;let x1=d.x_max-pw;
    let z0=s.depth_m*0.5-0.32;
    let pane_triangles=m.indices.iter().zip(&m.mat_slots).filter(|(tri,mat)|**mat==reze_arch::MAT_GLASS && tri.iter().all(|&i|{let p=m.positions[i as usize];p[0]>=x0+0.08&&p[0]<=x1-0.08&&p[1]>=0.13&&p[1]<2.4&&p[2]>=z0+0.029&&p[2]<=z0+0.051})).count();
    assert_eq!(pane_triangles,24,"door requires two actual boxed glass panes; not a single pane and an empty transom");
}
#[test]
#[ignore = "requires external pre-fix byte baseline; capture or compare on identical compiler/profile"]
fn legacy_snapshot() {
    let mut all=Vec::new();
    for seed in [0,42,2026] {for h in [3.0,4.2] {for include in [false,true] {
        let mut s=BuildingSpec::preset(BuildingArchetype::Storefront,seed);s.ground_floor_h=h;
        let p=derive_building_plan(&s).unwrap();let m=build_building_mesh(&p,include);m.validate().unwrap();
        let v=bytes(&m);println!("seed={seed} h={h} kit={include}: {} vertices {} tris {} bytes",m.positions.len(),m.indices.len(),v.len());
        all.extend_from_slice(&(v.len() as u64).to_le_bytes());all.extend(v);
    }}}
    let wr=std::env::var_os("REZE_ARCH_CAPTURE_BASELINE");let cmp=std::env::var_os("REZE_ARCH_COMPARE_BASELINE");
    match (wr,cmp){(Some(p),None)=>{assert!(!std::path::Path::new(&p).exists());std::fs::write(p,all).unwrap()},(None,Some(p))=>assert_eq!(std::fs::read(p).unwrap(),all),_=>panic!("set exactly one baseline env var")}
}
