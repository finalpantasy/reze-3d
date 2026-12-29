use super::*;
use std::fmt::Write;

fn escape(s:&str)->String{
    s.chars().filter(|c|!c.is_control()).collect::<String>().replace('&',"&amp;").replace('<',"&lt;").replace('>',"&gt;").replace('"',"&quot;").replace('\'',"&apos;")
}

fn name(row:&Row)->String {
    let s=&row.new.or(row.old).unwrap().name;
    if s.is_empty(){"Unnamed".into()}else{s.clone()}
}

fn summary(row:&Row)->String{
    let mut s=row.label.clone();
    if row.label.contains("shading") && row.data["old"]["shading"]["normals"]!=row.data["new"]["shading"]["normals"]{
        if let Some(angle)=row.data["normal_delta"]["max_deg"].as_f64(){
            write!(s," · normals {angle:.2}° max · {} of {} corners",row.data["normal_delta"]["changed_corners"],row.data["normal_delta"]["total_corners"]).unwrap();
        }else{s.push_str(" (normals)")}
    }
    if let Some(d)=row.data["distance_mm"].as_f64(){
        let v=row.new.unwrap().center-row.old.unwrap().center;
        let signed=["X","Y","Z"].iter().enumerate().filter(|(i,_)|v[*i].abs()>0.0001)
            .map(|(i,axis)|format!("{axis} {:+.3}",v[i])).collect::<Vec<_>>().join("  ");
        write!(s,"  {d:.3} mm · {signed}").unwrap()
    }
    if let Some(d)=row.data["angle_deg"].as_f64(){
        write!(s,"  {d:.2}°").unwrap()
    }
    s
}

fn dimensions(v:&Value)->String{
    v.as_array().unwrap().iter().map(|x|format!("{:.2}",x.as_f64().unwrap())).collect::<Vec<_>>().join(" × ")
}

fn detail(row:&Row)->Result<String>{
    let cam=Camera::fit(row.old.into_iter().chain(row.new),400,200);
    let mut s=String::new();
    for p in [row.old,row.new]{
        if let Some(p)=p{
            let img=cam.draw(std::iter::once((1,p)),1)?;
            let rgb=p.meta["rgb"].as_str().unwrap();
            write!(s,"<figure><svg viewBox='0 0 400 200'>{}</svg><figcaption><i style='background:{rgb}'></i>{rgb}</figcaption></figure>",img.image)?;
        }else{s.push_str("<figure>Absent</figure>")}
    }
    Ok(s)
}

pub fn render(rows:&mut [Row],data:&mut Value)->Result<(String,String)>{
    let cam=Camera::fit(rows.iter().flat_map(|r|r.old.into_iter().chain(r.new)),1440,800);
    let old=cam.draw(rows.iter().enumerate().filter_map(|(i,r)|Some((i+1,r.old?))),rows.len())?;
    let new=cam.draw(rows.iter().enumerate().filter_map(|(i,r)|Some((i+1,r.new?))),rows.len())?;
    let changed=rows.iter().take_while(|r|r.label!="unchanged").count();
    let printed=(changed+1).min(rows.len());
    let mut pins=String::new();
    let mut list=String::new();
    let mut details=String::new();
    let mut notes=String::new();
    let count=changed.min(10);
    let mut rows_by_side=[Vec::new(),Vec::new()];
    for (i,p) in new.anchors.iter().take(count).enumerate(){
        if let Some(p)=p.filter(|_|new.visible[i]>=16){rows_by_side[(p.y>=400.) as usize].push((i,p.x));}
    }
    let mut labels=vec![0.;count];
    for side in &mut rows_by_side{
        side.sort_by(|a,b|a.1.total_cmp(&b.1));
        let mut left:f64=55.;
        for (k,&(i,ideal)) in side.iter().enumerate(){
            let xmax=1385.-(side.len()-1-k) as f64*116.;
            labels[i]=ideal.clamp(left,xmax);
            left=labels[i]+116.;
        }
    }
    let mut arrows=String::new();
    for (i,r) in rows.iter_mut().enumerate(){
        let id=i+1;
        let hidden=r.new.is_some() && new.visible[i]<16 || r.old.is_some() && old.visible[i]<16;
        r.data["visible_pixels"]=json!([old.visible[i],new.visible[i]]);
        r.data["occluded_or_small"]=json!(hidden);
        let flag=if hidden{" • detail"}else{""};
        let label=escape(&name(r));
        let mut description=summary(r);
        if r.label=="unchanged"{
            let part=r.new.unwrap();
            write!(description," · X {:+.1} mm · {}",part.center.x,part.meta["rgb"].as_str().unwrap())?;
        }
        write!(list,"<button data-id='{id}'><b>{id:02}</b><span>{label}<small>{description}{flag}</small></span></button>")?;
        write!(details,"<template id='d{id}'><h2>{id:02} · {label}</h2><strong>{description}</strong>")?;
        if r.label.contains("ambiguous"){details.push_str("<small>Possible pairing only. See alternatives below.</small>")}
        if hidden{details.push_str("<small>Occluded or small · see detail</small>")}
        write!(details,"<div class='pair'>{}</div>",detail(r)?)?;
        details.push_str(&measure::inset(r,&Camera::fit(r.old.into_iter().chain(r.new),400,200)));
        if r.old.is_some() && r.new.is_some(){
            write!(details,"<p>Δ center XYZ &nbsp; {} mm<br>Δ span XYZ &nbsp; {} mm</p>",dimensions(&r.data["center_delta_mm"]),dimensions(&r.data["size_delta_mm"]))?;
        }
        if i<count{
            if let Some(p)=new.anchors[i].filter(|_|new.visible[i]>=16){
                let x=labels[i];
                let y=if p.y<400.{33}else{767};
                r.data["leader_px"]=json!([p.x,p.y]);
                write!(pins,"<g data-id='{id}'><path pointer-events='none' d='M{x} {y}L{:.1} {:.1}' stroke='#193850' stroke-width='2'/><circle cx='{:.1}' cy='{:.1}' r='5' fill='#fc653c' stroke='white' stroke-width='2'/><circle cx='{x}' cy='{y}' r='25' fill='#173249'/><text pointer-events='none' x='{x}' y='{}' fill='white' text-anchor='middle' font-size='24'>{id:02}</text></g>",p.x,p.y,p.x,p.y,y+8)?;
                if let (Some(a),Some(b))=(r.old,r.new){
                    if r.data["distance_mm"].is_number(){
                        let q=p+cam.xy(a.center)-cam.xy(b.center);
                        write!(arrows,"<path pointer-events='none' d='M{} {}L{} {}' stroke='#d33818' stroke-width='3' marker-end='url(#tip)'/>",q.x,q.y,p.x,p.y)?;
                    }
                }
            }
        }
        write!(details,"<details><summary>JSON · occurrences[{}]</summary><pre>{}</pre></details></template>",i,escape(&serde_json::to_string_pretty(&r.data)?))?;
        if i<printed{
            let y=714+i*38;
            let short=escape(&name(r).chars().take(30).collect::<String>());
            let font=if description.chars().count()>48{12}else{17};
            let rgb=|p:Option<&Part>|p.map_or("—".into(),|p|p.meta["rgb"].as_str().unwrap().to_owned());
            write!(notes,"<text y='{y}' font-size='17'><tspan x='48'>{id:02}</tspan><tspan x='98'>{short}</tspan><tspan x='450' font-size='{font}'>{description}{flag}</tspan><tspan x='925'>{} → {}</tspan></text>",rgb(r.old),rgb(r.new))?;
        }
    }
    data["occurrences"]=json!(rows.iter().map(|r|&r.data).collect::<Vec<_>>());
    data["pixels_per_mm"]=json!(cam.scale);
    let dims=dimensions(&data["new_size_mm"]);
    let title=format!("{} → {}",escape(data["old_file"].as_str().unwrap()),escape(data["new_file"].as_str().unwrap()));
    let defs="<defs><marker id='tip' markerWidth='4' markerHeight='4' refX='4' refY='2' orient='auto'><path d='M0 0L4 2L0 4Z' fill='#d33818'/></marker></defs>";
    let outline=old.layer(rows,true);
    let overlay=format!("{defs}{}{}",new.image,outline);
    let h=735+38*printed;
    let sheet=format!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 1200 {h}' width='1200' height='{h}' font-family='Arial,sans-serif' fill='#173249'><rect width='1200' height='{h}' fill='white'/><text x='48' y='48' font-size='28' font-weight='bold'>Redline  /  {title}</text><text x='48' y='81' font-size='17'>XYZ  {dims} mm   ·   {changed} flagged   ·   Dashed = prior visible edge   ·   Solid = new</text><g transform='translate(96 92) scale(.7)'>{overlay}{arrows}{pins}</g><path stroke='#a1b5c2' d='M48 662H1152'/><text x='48' y='685' font-size='14'>ID</text><text x='98' y='685' font-size='14'>OCCURRENCE</text><text x='450' y='685' font-size='14'>OBSERVATION</text><text x='925' y='685' font-size='14'>BASE COLOR</text>{notes}</svg>");
    let html=format!("{}<header><b>REDLINE</b> {title}<small>{changed} flagged / {} occurrences</small></header>
    <main><section><nav><button id='overlay' aria-pressed='true'>Overlay</button><button id='split'>Split</button><button id='focus'>Isolate</button><button onclick='print()'>Print</button></nav>
    <div id='views'><svg id='before' viewBox='0 0 1440 800'>{}</svg><svg viewBox='0 0 1440 800'>{defs}{}<g id='marks'>{outline}{arrows}{pins}</g></svg></div>
    <footer>Dashed · old edges &nbsp; / &nbsp; Solid · new surfaces &nbsp; / &nbsp; XYZ {dims} mm</footer><article></article></section>
    <aside><input placeholder='Find occurrence or change' aria-label='Filter'>{list}</aside></main>{details}<div id='paper'>{sheet}</div><script>{}</script>",include_str!("style.html"),rows.len(),old.layer(rows,false),new.layer(rows,false),include_str!("controls.js"));
    Ok((html,sheet))
}
