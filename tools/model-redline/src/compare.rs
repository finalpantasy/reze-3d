use super::*;
use model_redline::scene::Tri;
use glam::DMat3;

const EPS:f64=0.0001; // mm, above f32 export noise on small assemblies

// Match triangle multisets with a spatial index. Avoid grid boundary artifacts.
fn same(a:&[Tri],b:&[Tri],delta:V)->bool {
    if a.len()!=b.len(){return false}
    let key=|t:Tri| ((t[0]+t[1]+t[2])/(EPS*3.)).floor().as_i64vec3();
    let mut bins=std::collections::HashMap::new();
    for &t in b{bins.entry(key(t)).or_insert_with(Vec::new).push(t)}
    'tri:for tri in a {
        let t=tri.map(|p|p+delta);
        let k=key(t);
        for z in [0,1,-1]{for y in [0,1,-1]{for x in [0,1,-1]{
            let Some(bucket)=bins.get_mut(&(k+glam::I64Vec3::new(x,y,z))) else {continue};
            if let Some(i)=bucket.iter().position(|u|(0..3).any(|start|(0..3).all(|j|t[j].abs_diff_eq(u[(start+j)%3],EPS)))){
                bucket.swap_remove(i);
                continue 'tri
            }
        }}}
        return false
    }
    true
}

#[derive(Clone,Copy)]
enum Shape { Equal, Turn(f64), Different }

fn shape(a:&Part,b:&Part)->Shape{
    if a.size.abs_diff_eq(b.size,EPS) && same(&a.tris,&b.tris,b.center-a.center){return Shape::Equal}
    let relative=DMat3::from_mat4(b.matrix)*DMat3::from_mat4(a.matrix).inverse();
    if relative.determinant()>0. && (relative.transpose()*relative).abs_diff_eq(DMat3::IDENTITY,1e-5)
        && same(&a.local,&b.local,V::ZERO) {
        if a.size.abs_diff_eq(b.size,EPS) && same(&patches::patch_edges(&a.tris,a.center),&patches::patch_edges(&b.tris,b.center),V::ZERO){return Shape::Equal}
        let cos=(relative.x_axis.x+relative.y_axis.y+relative.z_axis.z-1.)/2.;
        return Shape::Turn(cos.clamp(-1.,1.).acos().to_degrees())
    }
    Shape::Different
}

fn cost(a:&Part,b:&Part)->f64 {
    let dist=a.center.distance(b.center);
    let scale=a.size.length().max(b.size.length()).max(0.01);
    let name=!a.name.is_empty() && a.name==b.name;
    let base=match shape(a,b){
        Shape::Equal|Shape::Turn(_)=>0.,
        Shape::Different if name=>16.,
        Shape::Different if dist<=scale*0.4=>40.+a.size.distance(b.size)/scale*12.,
        Shape::Different=>200.,
    };
    let spacing=if dist<=EPS{0.}else{8.+18.*dist/(scale+dist)};
    // Prefer keeping the same binding for coincident primitives. Stay within
    // the ambiguity band, so the reviewer still sees all plausible matches.
    let binding=if dist<=EPS && a.meta["finish"]!=b.meta["finish"]{0.001}else{0.};
    base + if name{0.}else{3.} + spacing + binding
}

// Minimum cost perfect matching, with dummy additions/removals. Reduced
// alternating cycles below recover equally good assignments, including swaps.
fn assign(c:&[Vec<f64>])->Vec<usize>{
    let n=c.len();
    let (mut u,mut v,mut p,mut prev)=(vec![0.;n+1],vec![0.;n+1],vec![0;n+1],vec![0;n+1]);
    for i in 1..=n{
        p[0]=i;
        let mut j=0;
        let mut used=vec![false;n+1];
        let mut best=vec![f64::INFINITY;n+1];
        loop{
            used[j]=true;
            let row=p[j];
            let (mut d,mut next)=(f64::INFINITY,0);
            for k in 1..=n{
                if used[k]{continue}
                let e=c[row-1][k-1]-u[row]-v[k];
                if e<best[k]{best[k]=e;prev[k]=j}
                if best[k]<d{d=best[k];next=k}
            }
            for k in 0..=n{
                if used[k]{u[p[k]]+=d;v[k]-=d}else{best[k]-=d}
            }
            j=next;
            if p[j]==0{break}
        }
        while j!=0{let k=prev[j];p[j]=p[k];j=k}
    }
    let mut out=vec![0;n];
    for j in 1..=n{out[p[j]-1]=j-1}
    out
}

// Align expanded corners by their oriented triangle, not the vertex index.
// A hard edge often changes only index sharing and the corner normals.
fn normal_delta(a:&Part,b:&Part)->Option<Value>{
    let key=|p:V|(p*1000.).round().as_i64vec3().to_array();
    let aligned=|p:&Part|->Option<Vec<_>>{
        let normals=p.normals.as_ref()?;
        let mut result=vec![];
        for (t,n) in p.local.iter().zip(normals){
            for i in 0..3{
                if n[i]==V::ZERO{return None}
                result.push(([key(t[i]),key(t[(i+1)%3]),key(t[(i+2)%3])],n[i]));
            }
        }
        result.sort_by_key(|x|x.0);
        Some(result)
    };
    let (x,y)=(aligned(a)?,aligned(b)?);
    if x.len()!=y.len(){return None}
    let mut max=0f64;
    let mut changed=0;
    for ((k,u),(j,v)) in x.iter().zip(y){
        if *k!=j{return None}
        let angle=u.cross(v).length().atan2(u.dot(v)).to_degrees();
        max=max.max(angle);
        if angle>0.001{changed+=1}
    }
    Some(json!({"max_deg":max,"changed_corners":changed,"total_corners":x.len(),"threshold_deg":0.001,"frame":"mesh"}))
}

pub struct Row<'a>{
    pub old:Option<&'a Part>,
    pub new:Option<&'a Part>,
    pub data:Value,
    pub label:String,
}

pub fn compare<'a>(a:&'a [Part],b:&'a [Part])->Result<Vec<Row<'a>>>{
    let n=a.len()+b.len();
    ensure!(n>0 && n<=600,"need 1 to 600 total primitive placements");
    let mut c=vec![vec![0.;n];n];
    for (i,row) in c.iter_mut().enumerate(){
        for (j,x) in row.iter_mut().enumerate(){
            *x=match (a.get(i),b.get(j)){
                (Some(x),Some(y))=>cost(x,y),
                (None,None)=>0.,
                _=>36.,
            }
        }
    }
    let p=assign(&c);
    let mut d=c.clone();
    for i in 0..n{for j in 0..n{d[i][j]=c[i][p[j]]-c[i][p[i]]}}
    for k in 0..n{for i in 0..n{for j in 0..n{d[i][j]=d[i][j].min(d[i][k]+d[k][j])}}}
    let mut rows=vec![];
    for i in 0..n{
        let (old,new)=(a.get(i),b.get(p[i]));
        if old.is_none() && new.is_none(){continue}
        let mut alternatives=vec![];
        for k in 0..n{
            if k==i || c[i][p[k]]-c[i][p[i]]+d[k][i]>0.01{continue}
            if old.is_some() && (new.is_some() || p[k]<b.len()){
                alternatives.push(json!({"new":b.get(p[k]).map(|x|&x.meta)}))
            }else if old.is_none() && k<a.len(){
                alternatives.push(json!({"old":a[k].meta}))
            }
        }
        alternatives.dedup();
        let mut tags=vec![];
        let mut data=json!({"old":old.map(|x|&x.meta),"new":new.map(|x|&x.meta),"alternatives":alternatives});
        if !alternatives.is_empty(){tags.push("ambiguous")}
        match (old,new){
            (Some(x),Some(y))=>{
                let delta=y.center-x.center;
                data["center_delta_mm"]=json!(delta);
                data["size_delta_mm"]=json!(y.size-x.size);
                match shape(x,y){
                    Shape::Different=>tags.push("reshaped"),
                    Shape::Turn(deg)=>{
                        tags.push("rotated");
                        data["angle_deg"]=json!(deg);
                        data["relative_mm"]=json!(y.matrix*x.matrix.inverse());
                    }
                    Shape::Equal if !delta.abs_diff_eq(V::ZERO,EPS)=>{
                        tags.push("moved");
                        data["distance_mm"]=json!(delta.length());
                    }
                    _=>()
                }
                if x.meta["finish"]!=y.meta["finish"] || x.meta["channels"]!=y.meta["channels"]{tags.push("finish")}
                if x.meta["shading"]!=y.meta["shading"]{
                    tags.push("shading");
                    data["normal_delta"]=json!(normal_delta(x,y));
                }
                if x.name!=y.name{tags.push("renamed")}
            }
            (Some(_),_)=>tags.push("removed"),
            _=>tags.push("added"),
        }
        if tags.is_empty(){tags.push("unchanged")}
        data["changes"]=json!(tags);
        rows.push(Row{old,new,data,label:tags.join(" + ")});
    }
    rows.sort_by_key(|r|if r.label=="unchanged"{2}else if r.label=="finish"{1}else{0});
    // Keep high, exposed reference surfaces easy to locate. Break equal
    // elevation ties toward positive X for a reproducible viewing order.
    let first=rows.partition_point(|r|r.label!="unchanged");
    rows[first..].sort_by(|a,b|{
        let key=|r:&Row|{
            let p=r.new.unwrap();
            (((p.center.y+p.size.y*0.5)*1000.).round() as i64,(p.center.x*1000.).round() as i64)
        };
        key(b).cmp(&key(a))
    });
    for (i,r) in rows.iter_mut().enumerate(){r.data["id"]=json!(i+1)}
    Ok(rows)
}
