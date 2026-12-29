use crate::fit::{Fit,Shape};
use glam::{DVec3 as V,EulerRot};
use std::{collections::BTreeSet,fmt::Write};
use reze_io::Material;

pub struct Piece {
    pub flat:bool, pub id:usize, pub fit:Fit, pub material:usize, pub node:usize, pub transforms:Vec<(V,glam::DMat3)>,
}
fn num(x:f64)->String {
    if x.abs()<0.0000005 {return "0".into()}
    format!("{x:.6}").trim_end_matches('0').trim_end_matches('.').into()
}
fn mm(x:f64)->String {
    let value=x*1000.;
    let neat=(value*1000.).round()/1000.;
    format!("{}mm",num(if (value-neat).abs()<0.00005 {neat}else{value}))
}
fn paint(m:&Material)->String{
    let [r,g,b,_]=m.base_color.map(|x|{
        let s=if x<=0.0031308 {12.92*x}else{1.055*x.powf(1./2.4)-0.055};
        (s*255.).round() as u8
    });
    format!("#{:02x}{:02x}{:02x}",r,g,b)
}
fn stock(f:&Fit,n:&str)->String {
    let h=format!("{n}_thickness");
    let mut lines=format!("let {h} = {}\n",mm(f.height));
    let expr=match &f.shape{
        Shape::RolledHex{radius,edge}=>{
            writeln!(lines,"let {n}_diameter = {}\nlet {n}_edge = {}",mm(radius*2.),mm(*edge)).unwrap();
            format!("cylinder({n}_diameter/2, {h}, 6) |> bevel({n}_edge, 2) |> move(0mm, -{h}/2, 0mm)")
        }
        Shape::Plate{width,depth,corner,steps,bevel,holes}=>{
            let (w,d)=(format!("{n}_width"),format!("{n}_depth"));
            writeln!(lines,"let {w} = {}\nlet {d} = {}",mm(*width),mm(*depth)).unwrap();
            if *corner>0.{
                writeln!(lines,"let {n}_corner = {}",mm(*corner)).unwrap();
                let mut args=vec![];
                for (a,b) in [("-","-"),("","-"),("",""),("-","")]{
                    args.push(format!("{a}{w}/2, {b}{d}/2, {n}_corner"));
                }
                let detail=corner*(1.-(std::f64::consts::FRAC_PI_4/(*steps as f64-0.2)).cos());
                let (rim,resolution)=if *bevel>0.{
                    writeln!(lines,"let {n}_edge = {}",mm(*bevel)).unwrap();
                    (format!("{n}_edge"),String::new())
                }else{("0mm".into(),format!(" |> detail({})",mm(detail)))};
                format!("prism({h}, {rim}, {}){resolution} |> rotate_x(-90deg)",args.join(", "))
            }else{
                let mut expr=format!("box({w}, {h}, {d})");
                if *bevel>0.{
                    writeln!(lines,"let {n}_edge = {}",mm(*bevel)).unwrap();
                    write!(expr," |> bevel({n}_edge, {steps})").unwrap()
                }
                for (i,b) in holes.iter().enumerate(){
                    let id=format!("{n}_hole{}",i+1);
                    writeln!(lines,"let {id}_radius = {}",mm(b.radius)).unwrap();
                    writeln!(lines,"let {id} = cylinder({id}_radius, {h} + 2mm, {}) |> rotate_y({}deg) |> move({}, -{h}/2 - 1mm, {})",
                        b.sides,num(-b.phase.to_degrees()),mm(b.center.x),mm(b.center.y)).unwrap();
                    expr=format!("({expr} - {id})");
                }
                expr
            }
        }
        Shape::Turned{radius,sides,bore,profile}=>{
            writeln!(lines,"let {n}_diameter = {}\nlet {n}_radius = {n}_diameter / 2",mm(2.*radius)).unwrap();
            let r=format!("{n}_radius");
            if *bore>0.{
                let b=format!("{n}_bore_radius");
                writeln!(lines,"let {b} = {}",mm(*bore)).unwrap();
                format!("lathe({sides}, {r}, -{h}/2, {r}, {h}/2, {b}, {h}/2, {b}, -{h}/2, {r}, -{h}/2)")
            }else if !profile.is_empty(){
                let mut args=vec![];
                for p in profile{
                    let x=if p.x<1e-7 {"0mm".into()} else if radius-p.x<1e-7 {r.clone()}
                        else {format!("{r} - {}",mm(radius-p.x))};
                    let y=if p.y.abs()<1e-7 {"0mm".into()}else{
                        let inset=f.height/2.-p.y.abs();
                        let a=if inset<1e-7 {format!("{h}/2")}else{format!("({h}/2 - {})",mm(inset))};
                        if p.y<0.{format!("-{a}")}else{a}
                    };
                    args.push(format!("{x}, {y}"));
                }
                format!("lathe({sides}, {})",args.join(", "))
            }else{
                format!("cylinder({r}, {h}, {sides}) |> move(0mm, -{h}/2, 0mm)")
            }
        }
    };
    let mut expr=expr;
    for (i,b) in f.cuts.iter().enumerate(){
        let id=format!("{n}_hole{}",i+1);
        writeln!(lines,"let {id}_radius = {}",mm(b.radius)).unwrap();
        writeln!(lines,"let {id} = cylinder({id}_radius, {h} + 2mm, {}) |> rotate_y({}deg) |> move({}, -{h}/2 - 1mm, {})",
            b.sides,num(-b.phase.to_degrees()),mm(b.center.x),mm(b.center.y)).unwrap();
        expr=format!("(({expr}) - {id})");
    }
    format!("{lines}let {n} = {expr}")
}

fn same(a:&Piece,b:&Piece)->bool{
    let near=|x:f64,y:f64|(x-y).abs()<0.0000005;
    if a.flat!=b.flat || a.material!=b.material || !near(a.fit.height,b.fit.height){return false}
    if a.fit.cuts.len()!=b.fit.cuts.len() || !a.fit.cuts.iter().zip(&b.fit.cuts).all(|(a,b)|a.matches(b)){return false}
    match (&a.fit.shape,&b.fit.shape){
        (Shape::RolledHex{radius:r,edge:e},Shape::RolledHex{radius:x,edge:y})=>near(*r,*x)&&near(*e,*y),
        (Shape::Plate{width:w,depth:d,corner:c,steps:s,bevel:e,holes:u},
         Shape::Plate{width:x,depth:z,corner:r,steps:t,bevel:h,holes:v})=>
            near(*w,*x)&&near(*d,*z)&&near(*c,*r)&&s==t&&near(*e,*h)&&
            u.len()==v.len()&&u.iter().zip(v).all(|(a,b)|a.matches(b)),
        (Shape::Turned{radius:r,sides:n,bore:b,profile:p},
         Shape::Turned{radius:x,sides:m,bore:c,profile:q})=>
            n==m&&near(*r,*x)&&near(*b,*c)&&p.len()==q.len()&&
                p.iter().zip(q).all(|(a,b)|a.distance(*b)<0.0000005),
        _=>false
    }
}

// Longest complete arithmetic progression from the first unassigned member.
fn row(pieces:&[&Piece],left:&BTreeSet<usize>)->(Vec<usize>,V){
    let i=*left.first().unwrap();
    let origin=pieces[i].fit.center;
    let mut best=(vec![i],V::ZERO);
    for &j in left.iter().skip(1){
        let delta=pieces[j].fit.center-origin;
        if delta.length()<1e-5 {continue}
        let mut seq=vec![i,j];
        while let Some(&k)=left.iter().find(|&&k|{
            pieces[k].fit.center.distance(origin+delta*seq.len() as f64)<0.000002
        }){seq.push(k)}
        if seq.len()>=3 && seq.len()>best.0.len(){best=(seq,delta)}
    }
    best
}

struct Row<'a>{
    members:Vec<&'a Piece>,
    pitch:String,
    delta:V,
}

pub fn script(pieces:&[Piece],materials:&[Material],residual:&[crate::residual::Region],seats:&[Option<crate::seat::Seat>])->String{
    let mut out=String::from("# Recovered from glTF metres. Dimensions in mm, Y up.\n");
    if pieces.iter().any(|p|p.flat){out.push_str("# Recompute crease normals on observed flat stock only.\nwarp flat_sides() = [x, y, z]\n")}
    let mut groups:Vec<Vec<&Piece>>=vec![];
    for p in pieces{
        if let Some(g)=groups.iter_mut().find(|g|same(g[0],p)){g.push(p)}
        else{groups.push(vec![p])}
    }
    for i in pieces.iter().map(|p|p.material).collect::<BTreeSet<_>>(){
        let m=&materials[i];
        writeln!(out,"let finish{i}_color = \"{}\"\nlet finish{i}_roughness = {}\nlet finish{i}_metal = {}",
            paint(m),m.roughness,m.metallic).unwrap();
    }
    let mut names=vec![String::new();pieces.len()];
    let mut labels=names.clone();
    let mut rows=vec![];
    for (k,mut group) in groups.into_iter().enumerate(){
        group.sort_by(|a,b|a.fit.center.to_array().partial_cmp(&b.fit.center.to_array()).unwrap());
        let f=&group[0].fit;
        let name=format!("{}{}",f.family(),k+1);
        let mat=group[0].material;
        let shade=if group[0].flat{" |> flat_sides()"}else{""};
        writeln!(out,"\n{}{shade} |> paint(finish{mat}_color, finish{mat}_roughness, finish{mat}_metal)",stock(f,&name)).unwrap();
        for (i,p) in group.iter().enumerate(){
            names[p.id]=name.clone();
            labels[p.id]=format!("{name}_piece{}",i+1);
        }
        let mut left:BTreeSet<_>=(0..group.len()).collect();
        while !left.is_empty(){
            let (seq,delta)=row(&group,&left);
            for i in &seq{left.remove(i);}
            if seq.len()>1{
                rows.push(Row{pitch:format!("{name}_pitch{}",seq[0]+1),
                    members:seq.iter().map(|&i|group[i]).collect(),delta})
            }
        }
    }

    // Resolve vertical constraints in support order, independent of node order.
    let mut order:Vec<_>=(0..pieces.len()).filter(|&i|seats[i].is_some()).collect();
    order.sort_by(|&a,&b|seats[a].as_ref().unwrap().bottom.total_cmp(&seats[b].as_ref().unwrap().bottom));
    let parents:Vec<_>=(0..pieces.len()).map(|i|crate::seat::support(seats,i)).collect();
    let mut columns:Vec<_>=(0..pieces.len()).collect();
    let mut centers=vec![None;pieces.len()];
    let mut tops=vec![String::new();pieces.len()];
    out.push_str("\n# Horizontal bearing faces. Unlinked bases retain measured elevations.\n");
    for i in order{
        let s=seats[i].as_ref().unwrap();
        let height=if (s.scale-1.).abs()<1e-8 {format!("{}_thickness",names[i])}
            else{format!("{}_thickness * {}",names[i],num(s.scale))};
        let lower=match parents[i]{
            Ok(Some(j))=>{
                let diff=pieces[j].fit.center-pieces[i].fit.center;
                if diff.x.hypot(diff.z)<2e-6 &&
                    [i,j].iter().all(|&k|matches!(pieces[k].fit.shape,Shape::Turned{..}|Shape::RolledHex{..})){
                    columns[i]=columns[j]
                }
                tops[j].clone()
            }
            Ok(None)=>mm(s.bottom),
            Err(())=>{
                writeln!(out,"# {} has multiple supports. Review edits manually.",labels[i]).unwrap();
                mm(s.bottom)
            }
        };
        let top=format!("{}_top",labels[i]);
        // Only supporting surfaces need named elevations. In particular,
        // a penetrating leaf can follow another bearing below.
        if parents.contains(&Ok(Some(i))){
            writeln!(out,"let {top} = {lower} + {height}").unwrap();
        }
        centers[i]=Some(format!("{lower} + {height}/2"));
        tops[i]=top;
    }

    let shift=|j:usize|format!("({} - {})",tops[j],mm(seats[j].as_ref().unwrap().top));
    for p in pieces{
        let i=p.id;
        if parents[i]!=Ok(None) || parents.contains(&Ok(Some(i))) ||
            !matches!(p.fit.shape,Shape::Turned{..}|Shape::RolledHex{..}){continue}
        let Some(s)=&seats[i] else{continue};
        if let Some(j)=crate::binding::reference(p.node,p.fit.center,s.bottom,s.top,pieces,seats,&parents){
            centers[i]=Some(format!("{} + {}",mm(p.fit.center.y),shift(j)));
            columns[i]=columns[j];
        }
    }

    let mut positions:Vec<_>=pieces.iter().map(|p|p.fit.center.to_array().map(mm)).collect();
    let mut assigned=vec![false;pieces.len()];
    let mut shared=std::collections::BTreeMap::new();
    if rows.is_empty(){
        out.push_str("\n# No uniform row inferred. Two stations alone do not establish a pitch.\n");
    }else{
        out.push_str("\n# Pitch aliases link connected rows. Replace an alias to split a row.\n");
    }
    if pieces.iter().any(|p|!p.fit.cuts.is_empty()){
        out.push_str("# Cutter offsets are independent. Move matching holes and fasteners together.\n");
    }
    for row in rows{
        let first=row.members[0].fit.center;
        let pitch=&row.pitch;
        let stations:Vec<_>=row.members.iter().map(|p|columns[p.id]).collect();
        let horizontal=row.delta.y.abs()<1e-7;
        let link=horizontal && stations.iter().collect::<BTreeSet<_>>().len()==stations.len();
        let value=if link{
            shared.entry(stations).or_insert_with(||pitch.clone()).clone()
        }else{pitch.clone()};
        let rhs=if value==*pitch{mm(row.delta.length())}else{value};
        writeln!(out,"let {pitch} = {rhs}").unwrap();
        for (j,p) in row.members.iter().enumerate(){
            let mut pos=first.to_array().map(mm);
            for (t,a) in pos.iter_mut().enumerate(){
                let coef=row.delta.normalize()[t]*j as f64;
                if coef.abs()>1e-8{write!(a," + {pitch} * ({})",num(coef)).unwrap()}
            }
            if !horizontal{centers[p.id]=None}
            if link {
                for k in 0..pieces.len(){
                    if columns[k]==columns[p.id] && !assigned[k]{
                        positions[k][0]=pos[0].clone();
                        positions[k][2]=pos[2].clone();
                    }
                }
            }
            assigned[p.id]=true;
            positions[p.id]=pos;
        }
    }
    out.push_str("\n# One static part per recovered shell.\n");
    for p in pieces{
        let id=p.id;
        write!(out,"# node {}\npart {} = {}",p.node,labels[id],names[id]).unwrap();
        for &(scale,rot) in &p.transforms {
            if scale!=V::ONE{
                let [x,y,z]=scale.to_array().map(num);
                write!(out," |> scale({x}, {y}, {z})").unwrap()
            }
            let (z,y,x)=rot.to_euler(EulerRot::ZYX);
            for (axis,v) in [("x",x),("y",y),("z",z)]{
                if v.abs()>1e-8{write!(out," |> rotate_{axis}({}deg)",num(v.to_degrees())).unwrap()}
            }
        }
        if let Some(ref center)=centers[id]{positions[id][1]=center.clone()}
        writeln!(out," |> move({})",positions[id].join(", ")).unwrap();
    }
    for (i,r) in residual.iter().enumerate(){
        let (lo,hi)=r.extent;
        let extra=if let Some(j)=crate::binding::reference(r.node,(lo+hi)/2.,lo.y,hi.y,pieces,seats,&parents){
            format!(" |> move(0mm, {}, 0mm)",shift(j))
        }else{
            out.push_str("# Fixed residual. Check its interfaces after editing nearby dimensions.\n");
            String::new()
        };
        writeln!(out,"# Unfitted region, node {}. See fit.json\npart residual{} = import(\"{}\"){extra}",r.node,i+1,r.name).unwrap()
    }
    out
}
