use super::*;
use model_redline::scene::Tri;
const EPS:f64=0.0001;

// During a change of rigid frame, compare the boundaries of each planar
// patch. Cancel internal diagonals. Restrict this shortcut to identical
// local triangles so an authored shape edit cannot disappear here.
pub fn patch_edges(tris:&[Tri],center:V)->Vec<Tri>{
    let mut map=std::collections::BTreeMap::new();
    for &t in tris{
        let n=(t[1]-t[0]).cross(t[2]-t[0]).normalize_or_zero();
        for i in 0..3{
            let a=t[i]-center;
            let b=t[(i+1)%3]-center;
            let key=|p:V|(p/EPS).round().as_i64vec3().to_array();
            if map.remove(&(key(b),key(a),key(n))).is_none(){
                map.insert((key(a),key(b),key(n)),[a,b,n]);
            }
        }
    }
    map.into_values().collect()
}
