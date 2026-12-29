use crate::plan::Plan;
use super::*;
use render::*;
use std::collections::BTreeMap;
use std::fmt::Write;

fn escape(s:&str)->String {
    s.replace('&',"&amp;").replace('<',"&lt;").replace('>',"&gt;")
}
fn text(x:f64,y:f64,size:usize,s:&str,style:&str)->String{
    format!(r#"<text x="{x}" y="{y}" font-size="{size}" {style}>{}</text>"#,escape(s))
}
fn label(s:&str)->String{
    let mut name=s.split("_paint_").next().unwrap().replace('_'," ");
    if name.chars().count()>22{name=format!("{}…",name.chars().take(21).collect::<String>())}
    escape(&name)
}
use crate::leaders::{Leader,crosses,route};
pub fn make(parts:&[Part],plan:&mut Plan,title:&str,error:f64)->Result<(String,Value)>{
    let offsets:Vec<_>=plan.steps.iter().map(|s|s.offset).collect();
    let (w,h)=(1720,1480);
    let view=camera(parts,&offsets,plan.camera,w,h)?;
    plan.camera=Some(view.eye);
    let img=draw(parts,&offsets,view,w,h);
    let inset_view=camera(parts,&vec![V::ZERO;parts.len()],Some(V::new(0.48,0.52,1.)),560,330)?;
    let reference=draw(parts,&vec![V::ZERO;parts.len()],inset_view,560,330);
    ensure!(!img.clipped && !reference.clipped,"projection clipped");
    let mut svg=String::from(r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="420mm" height="297mm" viewBox="0 0 1400 990" font-family="Arial, sans-serif" fill="#193446">
<rect width="1400" height="990" fill="#fff"/>
<path d="M38 33H1362 M38 112H1362 M38 912H1362 M1024 112V912" stroke="#193446" stroke-width="2"/>
<path d="M38 33H175" stroke="#d2562c" stroke-width="7"/>
<rect x="1025" y="113" width="337" height="223" fill="#eff4f5"/>
<text x="40" y="63" font-size="15" letter-spacing="3" fill="#00736e">ASSEMBLY  /  EXPLODED VIEW</text>
<text x="1044" y="143" font-size="15" letter-spacing="2">AS BUILT</text>
<text x="1044" y="372" font-size="21" font-weight="bold">Parts index</text>
<text x="1044" y="402" font-size="14">NO.</text><text x="1116" y="402" font-size="14">COMPONENT</text><text x="1317" y="402" font-size="14">QTY</text>
<path d="M1044 412H1346" stroke="#193446"/>
"##);
    svg+=&text(39.,99.,31,&title.to_uppercase().replace(['-','_']," ").chars().take(36).collect::<String>(),r#"font-weight="bold""#);
    let mut groups=BTreeMap::<usize,Vec<usize>>::new();
    for (i,p) in parts.iter().enumerate(){groups.entry(p.number).or_default().push(i)}
    svg+=&text(1359.,87.,21,&format!("{} designs   /   {} pieces",groups.len(),parts.len()),r#"text-anchor="end""#);
    let map=|p:V| (96.+p.x/2.,138.+p.y/2.);
    for (i,p) in parts.iter().enumerate(){
        let parent=plan.steps[i].parent.and_then(|id|parts.iter().position(|part|part.node==id));
        let (x,y)=map(view.point(p.center()+parent.map_or(V::ZERO,|j|offsets[j])));
        let (u,v)=map(view.point(p.center()+offsets[i]));
        writeln!(svg,r##"<path d="M{x:.2} {y:.2}L{u:.2} {v:.2}" stroke="#7996a0" stroke-dasharray="6 5" stroke-width="1.2"/>"##)?;
    }
    writeln!(svg,r#"<image x="96" y="138" width="860" height="740" xlink:href="data:image/png;base64,{}"/><image x="1052" y="155" width="280" height="165" xlink:href="data:image/png;base64,{}"/>"#,img.uri()?,reference.uri()?)?;
    let mut visible=vec![0usize;parts.len()];
    for &id in &img.ids{if id!=usize::MAX{visible[id]+=1}}
    let mut occurrences=Vec::new();
    for (i,p) in parts.iter().enumerate(){
        occurrences.push(json!({"node":p.node,"source_name":p.source_name,"layers":p.layers.iter().map(|l|json!({"node":l.node,"source_name":l.source_name,"ancestors":l.path,"mesh":l.mesh,"materials":l.finish})).collect::<Vec<_>>(),"ancestors":p.path,"surface_nodes":p.layers.iter().map(|q|q.node).collect::<Vec<_>>(),"part":p.number,"name":p.name,"mesh":p.mesh,"materials":p.finish,
            "mirrored":p.world.determinant()<0.,"stage":plan.steps[i].stage,"parent":plan.steps[i].parent,
            "visible_pixels":visible[i],"coverage":visible[i] as f64/img.area[i].max(1) as f64}));
    }
    let labels=names::index(parts,&groups); let mut rows=Vec::new();
    let mut sides=[vec![],vec![]];
    let mut needs_inset=groups.len()>16 || visible.iter().enumerate().any(|(i,&v)|v<12 || v*4<img.area[i]);
    for (row,(&num,members)) in groups.iter().enumerate(){
        let p=&parts[members[0]];
        let name=labels[&num].clone();
        rows.push(json!({"part":num,"quantity":members.len(),"name":name,"nodes":members.iter().map(|&i|parts[i].node).collect::<Vec<_>>()}));
        if row>=16{continue}
        let y=435+row*29;
        let rgb=(p.tris[0].1*255.).as_uvec3();
        writeln!(svg,r##"<path d="M1044 {}H1346" stroke="#dfe7ea"/><g font-size="15"><text x="1045" y="{y}" font-weight="bold">{num:02}</text><rect x="1091" y="{}" width="14" height="14" fill="rgb({},{},{})" stroke="#90a3a9"/><text x="1116" y="{y}">{}</text><text x="1338" y="{y}" text-anchor="end">{}</text></g>"##,y+7,y-12,rgb.x,rgb.y,rgb.z,label(&name),members.len())?;
        let chosen=members.iter().filter_map(|&i|img.targets[i].map(|(x,y,r)|(i,x,y,r)))
            .max_by_key(|&(_,x,_,r)| (r.min(10),x.abs_diff(w/2)));
        if let Some((i,x,y,r))=chosen{
            if r<3{needs_inset=true}
            ensure!(img.ids[y*w+x]==i,"pointer misses surface");
            let target=(96.25+x as f64/2.,138.25+y as f64/2.);
            sides[usize::from(x>=w/2)].push((target,i));
            occurrences[i]["pointer"]=json!([target.0,target.1]);
        }else{needs_inset=true}
    }
    let mut leaders=Vec::new();
    let mut overlaps=0;
    for (side,list) in sides.iter_mut().enumerate(){
        list.sort_by(|a,b|a.0.1.total_cmp(&b.0.1));
        let x=if side==0{61.}else{990.};
        let mut last=95.;
        let count=list.len();
        let mut origins=Vec::new();
        for (k,&(target,_)) in list.iter().enumerate(){
            let y=target.1.max(last+44.).min(867.-44.*(count-k-1) as f64);
            if y-last<40.{overlaps+=1}
            last=y;
            origins.push((x,y));
        }
        // Swapping two crossed straight leaders shortens their sum.
        // Keep the rail slots fixed and move only the balloon numbers.
        for _ in 0..count*count{
            let pair=(0..count).find_map(|a|(0..a).find(|&b|
                crosses(origins[a],list[a].0,origins[b],list[b].0)).map(|b|(a,b)));
            let Some((a,b))=pair else{break};
            list.swap(a,b);
        }
        for (&(target,i),(_,y)) in list.iter().zip(origins){
            leaders.push(Leader::new((x,y),target,i));
        }
    }
    let crossings=route(&img,&mut leaders);
    let obstructions=leaders.iter().filter(|l|l.blocked).count();
    for line in &leaders{
            let i=line.owner;
            let ((x,y),(u,v),(bx,by))=(line.start,line.end,line.bend);
            occurrences[i]["leader_obstructed"]=json!(line.blocked);
            occurrences[i]["leader"]=json!([[x,y],[bx,by],[u,v]]);
            let num=parts[i].number;
            writeln!(svg,r##"<g><path fill="none" d="M{x} {y}L{bx} {by}L{u} {v}" stroke="white" stroke-width="4"/><path fill="none" d="M{x} {y}L{bx} {by}L{u} {v}" stroke="#006863" stroke-width="1.6"/><circle cx="{x}" cy="{y}" r="18" fill="#006863"/><text x="{x}" y="{}" fill="white" text-anchor="middle" font-size="15" font-weight="bold">{num:02}</text><circle data-node="{}" cx="{u}" cy="{v}" r="3" fill="#006863" stroke="white" stroke-width="1.4"/></g>"##,y+5.,parts[i].node)?;
    }
    let shown=visible.iter().filter(|&&n|n>0).count();
    needs_inset|=crossings>0 || overlaps>0;
    svg+=&text(40.,950.,16,"Illustrative paths only. Physical removal and clearance have not been tested.","");
    if obstructions>0{
        svg+=&text(40.,973.,13,&format!("Leaders over other pieces • {obstructions}. Check the marked endpoints."),"");
    }
    svg+=&text(1358.,950.,16,if needs_inset{"Second inset required   /   See parts.json"}else{"A3    /    Orthographic    /    Not to scale"},r#"text-anchor="end" font-weight="bold""#);
    svg+="</svg>";
    Ok((svg,json!({"designs":rows,"occurrences":occurrences,"visible":shown,"pointers":leaders.len(),
        "leader_obstructions":obstructions,"crossings":crossings,"label_overlaps":overlaps,"requires_inset":needs_inset,"illustrative_only":true,
        "max_reverse_error_m":error,"clipped":img.clipped})))
}
