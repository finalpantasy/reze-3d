use crate::layout::{Cut, Spec};
use std::fmt::Write;

/// Front-panel drawing at 1:1 on a page sized to the job, in millimeters.
pub fn drawing(s:&Spec,cuts:&[Cut])->String{
    let [w,d,_]=s.body;
    let r=s.radius;
    let page=(w+50.).max(196.);
    let left=(page-w)/2.;
    let height=d+76.+cuts.len() as f64*5.;
    let mut svg=format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="{page}mm" height="{height}mm" viewBox="0 0 {page} {height}">
<rect width="100%" height="100%" fill="#f9f8f2"/>
<g fill="#163346" font-family="monospace" font-size="3.4">
<rect width="{page}" height="13" fill="#163346"/>
<text x="8" y="8.5" font-size="4.6" fill="white">PANEL   /   {w} × {d} mm   /   R{r}   /   STOCK {} mm</text>
<text x="8" y="20">+X right   +Z down   origin at center   orange = floor   dashed = lip</text>
<g transform="translate({left},36)" stroke="#163346" stroke-width=".3" fill="none">
<rect width="{w}" height="{d}" rx="{r}"/>
<path d="M0 0v-9 M{w} 0v-9 M0 -7h{w} M0 0h-9 M0 {d}h-9 M-7 0v{d}"/>
<g stroke="none" fill="#163346">
<text text-anchor="middle" x="{}" y="-8.5">{w}</text>
<text text-anchor="middle" transform="translate(-9,{}) rotate(-90)">{d}</text>
</g>
<path stroke="#8e9b9d" stroke-dasharray="4 1 .5 1" d="M0 {}h{w} M{} 0v{d}"/>
"##,s.lid,w/2.,d/2.,d/2.,w/2.);
    for i in [s.wall+s.gap,s.wall+s.gap+1.5] {
        writeln!(svg,r##"<rect x="{i}" y="{i}" width="{}" height="{}" rx="{}" stroke="#9b9c8c" stroke-width=".18" stroke-dasharray="2 1"/>"##,w-i*2.,d-i*2.,r-i).unwrap();
    }
    let mut list=format!(r##"<path d="M8 {}h{}" stroke="#163346" stroke-width=".45"/>
<text y="{}"><tspan x="8">FEATURE</tspan><tspan x="88">X</tspan><tspan x="112">Z</tspan><tspan x="136">CUT / mm</tspan></text>"##,d+53.,page-16.,d+59.);
    for (i,c) in cuts.iter().enumerate(){
        let color=if c.floor {"#c4531b"}else{"#146577"};
        let (x,z)=(w/2.+c.x,d/2.+c.z);
        let dim=if c.slot {format!("{:.3} × {:.3} R{:.3}",c.w,c.h,c.h*0.48)}else{format!("Ø{:.3}",c.w)};
        let rad=if c.slot {c.h*0.48}else{c.w/2.};
        writeln!(svg,r#"<rect stroke="{color}" x="{}" y="{}" width="{}" height="{}" rx="{rad}"><title>{}</title></rect><path stroke="{color}" d="M{} {z}h2 M{x} {}v2"/>"#,x-c.w/2.,z-c.h/2.,c.w,c.h,c.id,x-1.,z-1.).unwrap();
        writeln!(list,r#"<text y="{}" fill="{color}"><tspan x="8">{}</tspan><tspan x="88">{:+.3}</tspan><tspan x="112">{:+.3}</tspan><tspan x="136">{dim}</tspan></text>"#,d+65.+i as f64*5.,c.id,c.x,c.z).unwrap();
    }
    svg.push_str("</g>");
    for f in &s.devices{
        writeln!(svg,r#"<text x="{}" y="{}" text-anchor="middle">{}</text>"#,left+w/2.+f.x,37.+d/2.+f.z-f.bore/2.-9.,f.label).unwrap();
    }
    format!("{svg}{list}</g></svg>")
}
