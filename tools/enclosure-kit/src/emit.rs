use crate::layout::{Cut,Spec};
use std::fmt::Write;

pub fn source(s:&Spec,cuts:&[Cut])->String {
    let [w,d,h]=s.body;
    let [body,panel,accent,ink]=&s.colors;
    let mut t=String::from(r#"use "fasteners" as hw
detail 0.02mm
# Panel on +Y. Bottom at zero. Coordinates are about the center.
fn slab(a,b,r,h,e,y0) = prism(h,e, -a,-b,r, a,-b,r, a,b,r, -a,b,r) |> rotate_x(-90deg) |> move(y: y0 + h/2)
"#);
    for (key,n) in [("sx",w/2.),("sz",d/2.),("high",h),("wall",s.wall),
        ("rad",s.radius),("joint",s.seal),("cover",s.lid),("fit",s.gap),("tongue",s.lip),("bolt",s.bolt)]{
        writeln!(t,"let {key} = {n}mm").unwrap();
    }
    t.push_str(r#"let seat = high + joint
let face = seat + cover
fn inset_slab(i,h,e,y0) = slab(sx - i, sz - i, rad - i, h, e, y0)
let blank = inset_slab(0mm, high, 0.6mm, 0mm)
let inside = inset_slab(wall, high, 0mm, wall)
let skin = blank - inside
let plate = inset_slab(0mm, cover, 0.65mm, seat)
"#);
    let mut base=String::from("skin");
    let mut lid=String::from("plate");
    for c in cuts {
        let Cut{id,x,z,w,h,..}=c;
        let (y,b)=if c.floor {("0mm","wall")}else{("seat","cover")};
        writeln!(t,"let x_{id} = {x}mm\nlet z_{id} = {z}mm").unwrap();
        let shape=if c.slot {
            format!("slab({}mm,{}mm,{}mm,cover + 2mm,0mm,seat - 1mm)",w/2.,h/2.,h*0.48)
        }else{
            let r=if id.starts_with("fix_"){"bolt/2 + 0.3mm".into()}else{format!("{}mm",w/2.)};
            writeln!(t,"let r_{id} = {r}").unwrap();
            format!("cylinder(r_{id}, {b} + 2mm, 80) |> move(y: {y} - 1mm)")
        };
        writeln!(t,"let cut_{id} = {shape} |> move(x_{id},0mm,z_{id})").unwrap();
        let dst=if c.floor {&mut base}else{&mut lid};
        write!(dst," - cut_{id}").unwrap();
    }
    writeln!(t,r##"
part Shell = {base} |> paint("#{body}",0.48)
part Lid = {lid} |> paint("#{panel}",0.42)
let trim = inset_slab(0.45mm,joint,0.12mm,high)
part Seal = trim - inset_slab(wall,joint + 2mm,0mm,high - 1mm) |> paint("#{accent}",0.62)
let offset = wall + fit
let ring_outer = inset_slab(offset,tongue,0.15mm,seat - tongue)
part Lip = ring_outer - inset_slab(offset + 1.5mm,tongue + 2mm,0mm,seat - tongue - 1mm) |> paint("#{panel}",0.5)
let post = cylinder(bolt*1.18,seat - wall,64) |> move(y: wall)
let pilot = cylinder(bolt/2 + 0.08mm,seat,64) |> move(y: wall + 2mm)
let stud = post - pilot
let screw = hw_socket_screw(bolt,cover + 8mm)"##).unwrap();
    for c in cuts.iter().filter(|c|c.id.starts_with("fix_")){
        let id=&c.id;
        writeln!(t,r##"part Boss_{id} = stud |> move(x_{id},0mm,z_{id}) |> paint("#{body}",0.48)
part Screw_{id} = screw |> move(x_{id},face,z_{id})"##).unwrap();
    }
    for f in &s.devices {
        let (id,color,dep,label)=(&f.id,&f.color,f.depth,&f.label);
        let r=format!("r_port_{id}");
        let (x,z)=(format!("x_port_{id}"),format!("z_port_{id}"));
        writeln!(t,r##"
# {id} / {label}
let reach_{id} = {dep}mm + cover
part Barrel_{id} = cylinder({r} - 0.25mm,reach_{id},80) |> move({x},face - reach_{id},{z}) |> paint("#263138",0.55)
part Bezel_{id} = lathe(180,0mm,0mm,{r} + 3mm,0mm,{r} + 3mm,1.6mm,{r} + 2.4mm,2.2mm,0mm,2.2mm) |> move({x},face,{z}) |> paint("#69757A",0.27,0.82)
part Boot_{id} = cylinder({r} + 1.6mm,1mm,80) |> bevel(0.24mm,2) |> move({x},face + 2.2mm,{z}) |> paint("#182329",0.65)"##).unwrap();
        let height=if f.dial {10.}else{3.5};
        writeln!(t,r##"part Button_{id} = lathe(128,0mm,0mm,{r} - 0.8mm,0mm,{r} - 0.4mm,0.4mm,{r} - 0.4mm,{height}mm - 0.9mm,{r} - 0.47mm,{height}mm - 0.56mm,{r} - 0.66mm,{height}mm - 0.26mm,{r} - 0.96mm,{height}mm - 0.07mm,{r} - 1.3mm,{height}mm,0mm,{height}mm) |> move({x},face + 3.2mm,{z}) |> paint("#{color}",0.36)"##).unwrap();
        if f.dial {
            writeln!(t,r##"part Index_{id} = box(1.4mm,0.25mm,{r}*0.42) |> move({x},face + 13.325mm,{z} - {r}*0.41) |> paint("#{accent}",0.36)"##).unwrap();
        }
        if !label.is_empty() {
            writeln!(t,r##"part Legend_{id} = text3d("{label}",3.3mm,0.18mm) |> rotate_x(-90deg) |> move({x},face + 0.09mm,{z} - {r} - 9mm) |> paint("#{ink}",0.48)"##).unwrap();
        }
    }
    t
}

pub use crate::panel::drawing;

pub fn bom(s:&Spec,cuts:&[Cut])->String {
    let n=cuts.iter().filter(|c|c.id.starts_with("fix_")).count();
    let mut csv=format!("item,qty,dimensions_mm,finish\nShell,1,{} x {} x {} wall {},{}\nLid,1,{} lip {},{}\nSeal,1,{},{}\nBoss,{n},OD {:.3} x {:.3},{}\nSocket screw,{n},M{} x {},blued\n",
        s.body[0],s.body[1],s.body[2],s.wall,s.colors[0],s.lid,s.lip,s.colors[1],s.seal,s.colors[2],
        s.bolt*2.36,s.body[2]+s.seal-s.wall,s.colors[0],s.bolt,s.lid+8.);
    for f in &s.devices {
        writeln!(csv,"{} {} {},1,bore {} reach {},{}",if f.dial{"Dial"}else{"Button"},f.id,f.label,f.bore,f.depth,f.color).unwrap();
    }
    csv
}
