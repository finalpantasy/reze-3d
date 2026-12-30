use serde_json::{json,Value};
use ttf_parser::{Face,GlyphId,OutlineBuilder};
const FONT:&[u8]=include_bytes!("../fonts/IBMPlexSans_700Bold.ttf");
type P=[f64;2]; type Ring=Vec<P>;
fn mid(a:P,b:P)->P{[(a[0]+b[0])*0.5,(a[1]+b[1])*0.5]}
fn cross(a:P,b:P,c:P)->f64{(b[0]-a[0])*(c[1]-a[1])-(b[1]-a[1])*(c[0]-a[0])}
fn dist(a:P,b:P)->f64{(a[0]-b[0]).hypot(a[1]-b[1])}
fn chord(p:P,a:P,b:P)->f64{let x=b[0]-a[0];let y=b[1]-a[1];let l=x*x+y*y;if l==0.{return dist(p,a)}let t=(((p[0]-a[0])*x+(p[1]-a[1])*y)/l).clamp(0.,1.);dist(p,[a[0]+t*x,a[1]+t*y])}
struct Pen{rings:Vec<Ring>,r:Ring,tol:f64,bad:bool,n:usize}
impl Pen{
 fn add(&mut self,p:P){if self.n>=4096{self.bad=true;return;}if self.r.last().map_or(true,|&q|dist(q,p)>1e-9){self.r.push(p);self.n+=1;}}
 fn end(&mut self){if self.r.len()>1&&dist(self.r[0],*self.r.last().unwrap())<1e-9{self.r.pop();}if self.r.len()>=3{self.rings.push(std::mem::take(&mut self.r));}else if !self.r.is_empty(){self.bad=true;self.r.clear();}}
 fn quad(&mut self,a:P,b:P,c:P,k:u32){if self.bad{return;}if chord(b,a,c)<=self.tol{self.add(c);}else if k>=16{self.bad=true;}else{let ab=mid(a,b);let bc=mid(b,c);let m=mid(ab,bc);self.quad(a,ab,m,k+1);self.quad(m,bc,c,k+1);}}
 fn cubic(&mut self,a:P,b:P,c:P,d:P,k:u32){if self.bad{return;}if chord(b,a,d).max(chord(c,a,d))<=self.tol{self.add(d);}else if k>=16{self.bad=true;}else{let ab=mid(a,b);let bc=mid(b,c);let cd=mid(c,d);let x=mid(ab,bc);let y=mid(bc,cd);let m=mid(x,y);self.cubic(a,ab,x,m,k+1);self.cubic(m,y,cd,d,k+1);}}
}
impl OutlineBuilder for Pen{
 fn move_to(&mut self,x:f32,y:f32){if !self.r.is_empty(){self.bad=true;self.end();}self.add([x as f64,y as f64]);}
 fn line_to(&mut self,x:f32,y:f32){if self.r.is_empty(){self.bad=true;}else{self.add([x as f64,y as f64]);}}
 fn quad_to(&mut self,x1:f32,y1:f32,x:f32,y:f32){if let Some(&a)=self.r.last(){self.quad(a,[x1 as f64,y1 as f64],[x as f64,y as f64],0)}else{self.bad=true;}}
 fn curve_to(&mut self,x1:f32,y1:f32,x2:f32,y2:f32,x:f32,y:f32){if let Some(&a)=self.r.last(){self.cubic(a,[x1 as f64,y1 as f64],[x2 as f64,y2 as f64],[x as f64,y as f64],0)}else{self.bad=true;}}
 fn close(&mut self){self.end();}
}
fn area(r:&Ring)->f64{(0..r.len()).map(|i|{let a=r[i];let b=r[(i+1)%r.len()];a[0]*b[1]-b[0]*a[1]}).sum::<f64>()*0.5}
fn contains(r:&Ring,p:P)->bool{let mut inside=false;for i in 0..r.len(){let a=r[i];let b=r[(i+1)%r.len()];if (a[1]>p[1])!=(b[1]>p[1])&&p[0]<(b[0]-a[0])*(p[1]-a[1])/(b[1]-a[1])+a[0]{inside=!inside;}}inside}
fn intersect(a:P,b:P,c:P,d:P)->bool{const E:f64=1e-8;let overlap=(0..2).all(|i|a[i].min(b[i])<=c[i].max(d[i])+E&&c[i].min(d[i])<=a[i].max(b[i])+E);if !overlap{return false;}let x=cross(a,b,c);let y=cross(a,b,d);let z=cross(c,d,a);let w=cross(c,d,b);(x<=E&&y>=-E||y<=E&&x>=-E)&&(z<=E&&w>=-E||w<=E&&z>=-E)}
fn clean(r:&mut Ring){loop{let n=r.len();if n<=3{break;}let mut removed=false;for i in 0..n{if chord(r[i],r[(i+n-1)%n],r[(i+1)%n])<1e-9{r.remove(i);removed=true;break;}}if !removed{break;}}}
#[derive(Debug,Clone)]pub struct TextGeometry{pub recipe:Value,pub advance_m:f64,pub regions:usize,pub holes:usize}
/// Backwards-compatible lab API: height is the original font em size, not cap height.
pub fn text_geometry(text:&str,em_m:f64,depth:f64,tolerance_m:f64)->Result<TextGeometry,String>{
 text_geometry_impl(text,em_m,depth,tolerance_m,0.,Align::Left)
}
#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub enum Align { Left,Center,Right }

// Canonical Latin two-character decompositions ending in a mark, restricted to
// the original ASCII/Latin scope (through U+024F). Consecutive pairs are base,
// composed character. Font coverage and shaping equivalence are checked below;
// merely being present in this table does not grant unsupported glyphs.
fn compose_latin_pair(base: char, mark: char) -> Option<char> {
    let pairs = match mark {
        '\u{300}' => "AÀEÈIÌOÒUÙaàeèiìoòuùÜǛüǜNǸnǹ",
        '\u{301}' => "AÁEÉIÍOÓUÚYÝaáeéiíoóuúyýCĆcćLĹlĺNŃnńRŔrŕSŚsśZŹzźÜǗüǘGǴgǵÅǺåǻÆǼæǽØǾøǿ",
        '\u{302}' => "AÂEÊIÎOÔUÛaâeêiîoôuûCĈcĉGĜgĝHĤhĥJĴjĵSŜsŝWŴwŵYŶyŷ",
        '\u{303}' => "AÃNÑOÕaãnñoõIĨiĩUŨuũ",
        '\u{304}' => "AĀaāEĒeēIĪiīOŌoōUŪuūÜǕüǖÄǞäǟȦǠȧǡÆǢæǣǪǬǫǭÖȪöȫÕȬõȭȮȰȯȱYȲyȳ",
        '\u{306}' => "AĂaăEĔeĕGĞgğIĬiĭOŎoŏUŬuŭ",
        '\u{307}' => "CĊcċEĖeėGĠgġIİZŻzżAȦaȧOȮoȯ",
        '\u{308}' => "AÄEËIÏOÖUÜaäeëiïoöuüyÿYŸ",
        '\u{30a}' => "AÅaåUŮuů",
        '\u{30b}' => "OŐoőUŰuű",
        '\u{30c}' => "CČcčDĎdďEĚeěLĽlľNŇnňRŘrřSŠsšTŤtťZŽzžAǍaǎIǏiǐOǑoǒUǓuǔÜǙüǚGǦgǧKǨkǩƷǮjǰHȞhȟ",
        '\u{30f}' => "AȀaȁEȄeȅIȈiȉOȌoȍRȐrȑUȔuȕ",
        '\u{311}' => "AȂaȃEȆeȇIȊiȋOȎoȏRȒrȓUȖuȗ",
        '\u{31b}' => "OƠoơUƯuư",
        '\u{326}' => "SȘsșTȚtț",
        '\u{327}' => "CÇcçGĢgģKĶkķLĻlļNŅnņRŖrŗSŞsşTŢtţEȨeȩ",
        '\u{328}' => "AĄaąEĘeęIĮiįUŲuųOǪoǫ",
        _ => return None,
    };
    let mut chars = pairs.chars();
    while let (Some(a), Some(b)) = (chars.next(), chars.next()) {
        if a == base { return Some(b); }
    }
    None
}

fn v1_latin(c: char) -> bool {
    c.is_ascii() || matches!(c as u32, 0x00a0..=0x024f)
}

// Admit only alternate encodings of already-supported Latin letters, not
// arbitrary combining sequences. Shape the full runs so kerning, mark
// placement and tracking cannot differ. Geometry still uses the original text.
fn validate_latin_scope(text: &str, face: &Face<'_>) -> Result<(), String> {
    if text.chars().all(v1_latin) { return Ok(()); }
    let bad = || "V1 supports ASCII and Latin only; complex/mixed scripts require segmentation".to_owned();
    let mut canonical = String::with_capacity(text.len());
    for c in text.chars() {
        if v1_latin(c) {
            canonical.push(c);
        } else {
            let base = canonical.pop().ok_or_else(bad)?;
            let composed = compose_latin_pair(base, c).ok_or_else(bad)?;
            if face.glyph_index(c).is_none() || face.glyph_index(composed).is_none() {
                return Err(bad());
            }
            canonical.push(composed);
        }
    }
    let sf = rustybuzz::Face::from_slice(FONT, 0).ok_or("shaping face")?;
    let shape = |s: &str| {
        let mut buf = rustybuzz::UnicodeBuffer::new();
        buf.push_str(s);
        buf.guess_segment_properties();
        if buf.direction() != rustybuzz::Direction::LeftToRight { return Err(bad()); }
        Ok(rustybuzz::shape(&sf, &[], buf))
    };
    let a = shape(text)?;
    let b = shape(&canonical)?;
    let signature = |g: &rustybuzz::GlyphBuffer| -> Vec<_> {
        g.glyph_infos().iter().zip(g.glyph_positions()).map(|(i,p)|
            (i.glyph_id,p.x_advance,p.y_advance,p.x_offset,p.y_offset)
        ).collect()
    };
    let original = signature(&a);
    if original.iter().any(|s| s.0 == 0) || original != signature(&b) {
        return Err(bad());
    }
    Ok(())
}

/// Validate user-side native text lengths and character scope without building geometry.
pub fn validate_native_inputs(text:&str,height:f64,depth:f64,spacing:f64)->Result<(),String>{
 if !height.is_finite() || !(0.001..=10.).contains(&height) ||
    !depth.is_finite() || !(1e-6..=100.).contains(&depth) ||
    !spacing.is_finite() || spacing<0. || spacing>4.*height {
     return Err("text height must be 1mm..10m, depth 1um..100m, spacing 0..4 times height".into())
 }
 if text.is_empty()||text.chars().count()>256||text.chars().any(|c|c.is_control()){return Err("single-line printable text, 1..256 chars required".into());}
 if text.chars().all(char::is_whitespace){return Err("text has no geometry".into());}
 let face=Face::parse(FONT,0).map_err(|_|"font parse")?;
 validate_latin_scope(text,&face)?;
 for c in text.chars(){if face.glyph_index(c).is_none(){return Err(format!("missing glyph U+{:04X}",c as u32));}}
 Ok(())
}

/// Native geometry: nominal cap height (font OS/2 sCapHeight) in meters.
/// Baseline y=0, x alignment is based on typographic run advance, z centered.
/// Descenders go below the baseline; rounded overshoots may exceed cap height.
/// Tracking is inserted between shaped glyphs and not after the final glyph.
pub fn native_text_geometry(text:&str,height:f64,depth:f64,spacing:f64,align:Align)->Result<TextGeometry,String>{
 validate_native_inputs(text,height,depth,spacing)?;
 let face=Face::parse(FONT,0).map_err(|_|"font parse")?;
 let cap_height=face.capital_height().ok_or("font missing cap height")?;
 if cap_height<=0{return Err("font invalid cap height".into());}
 let em=height*f64::from(face.units_per_em())/f64::from(cap_height);
 let tolerance=em/f64::from(face.units_per_em())*0.75;
 text_geometry_impl(text,em,depth,tolerance,spacing,align)
}
fn text_geometry_impl(text:&str,em_m:f64,depth:f64,tolerance_m:f64,spacing_m:f64,align:Align)->Result<TextGeometry,String>{
 if text.is_empty()||text.chars().count()>256||text.chars().any(|c|c.is_control()){return Err("single-line printable text, 1..256 chars required".into());}
 if ![em_m,depth,tolerance_m].iter().all(|x|x.is_finite()&&*x>0.)||em_m<0.001||em_m>100.||depth<1e-6||depth>100. {return Err("invalid em/depth/tolerance".into());}
 let face=Face::parse(FONT,0).map_err(|_|"font parse")?;for c in text.chars(){if face.glyph_index(c).is_none(){return Err(format!("missing glyph U+{:04X}",c as u32));}}
 validate_latin_scope(text,&face)?;
 let sf=rustybuzz::Face::from_slice(FONT,0).ok_or("shaping face")?;let mut buf=rustybuzz::UnicodeBuffer::new();buf.push_str(text);buf.guess_segment_properties();
 if buf.direction()!=rustybuzz::Direction::LeftToRight{return Err("V1 supports single LTR run only".into());}
 let glyphs=rustybuzz::shape(&sf,&[],buf);let scale=em_m/f64::from(face.units_per_em());let tol=tolerance_m/scale;if !(0.01..=5.0).contains(&tol){return Err("curve tolerance must be 0.01..5 font units".into());}
 let mut rings:Vec<Ring>=vec![];let mut cursor=[0.,0.];let mut verts=0usize;
 let count=glyphs.glyph_infos().len();
 for (idx,(info,pos)) in glyphs.glyph_infos().iter().zip(glyphs.glyph_positions()).enumerate(){
  if info.glyph_id==0||info.glyph_id>65535{return Err("missing/invalid shaped glyph".into());}
  let mut p=Pen{rings:vec![],r:vec![],tol,bad:false,n:0};let out=face.outline_glyph(GlyphId(info.glyph_id as u16),&mut p);if !p.r.is_empty(){p.bad=true;p.end();}if p.bad{return Err("outline failed or point budget exceeded".into());}
  if out.is_none()&& !text.get(info.cluster as usize..).and_then(|s|s.chars().next()).is_some_and(char::is_whitespace){return Err("glyph has no usable outline".into());}
  for mut r in p.rings{clean(&mut r);for q in &mut r{q[0]+=cursor[0]+f64::from(pos.x_offset);q[1]+=cursor[1]+f64::from(pos.y_offset);}verts+=r.len();if verts>20_000{return Err("text point budget exceeded".into());}rings.push(r);}
  cursor[0]+=f64::from(pos.x_advance);if idx+1<count{cursor[0]+=spacing_m/scale;}cursor[1]+=f64::from(pos.y_advance);
 }
 if rings.is_empty(){return Err("text has no geometry".into());}
 let ar:Vec<f64>=rings.iter().map(area).collect();if ar.iter().any(|x|!x.is_finite()||x.abs()<1e-8){return Err("degenerate contour".into());}
 for i in 0..rings.len(){let a=&rings[i];let amin=a.iter().fold([f64::INFINITY;2],|v,p|[v[0].min(p[0]),v[1].min(p[1])]);let amax=a.iter().fold([f64::NEG_INFINITY;2],|v,p|[v[0].max(p[0]),v[1].max(p[1])]);for j in i..rings.len(){let b=&rings[j];let bmin=b.iter().fold([f64::INFINITY;2],|v,p|[v[0].min(p[0]),v[1].min(p[1])]);let bmax=b.iter().fold([f64::NEG_INFINITY;2],|v,p|[v[0].max(p[0]),v[1].max(p[1])]);if (0..2).any(|k|amax[k]<bmin[k]||bmax[k]<amin[k]){continue;}for k in 0..a.len(){let k1=(k+1)%a.len();let start=if i==j{k+1}else{0};for l in start..b.len(){let l1=(l+1)%b.len();if i==j&&(k==l1||k1==l){continue;}if intersect(a[k],a[k1],b[l],b[l1]){return Err("intersecting/touching outline contours; union preprocessing required".into());}}}}}
 let mut parent=vec![None;rings.len()];let mut depth_n=vec![0usize;rings.len()];
 for i in 0..rings.len(){parent[i]=(0..rings.len()).filter(|&j|j!=i&&ar[j].abs()>ar[i].abs()&&contains(&rings[j],rings[i][0])).min_by(|&a,&b|ar[a].abs().total_cmp(&ar[b].abs()));}
 for i in 0..rings.len(){let mut at=i;while let Some(j)=parent[at]{if ar[at].signum()==ar[j].signum(){return Err("nested contours with same winding unsupported (nonzero union required)".into());}depth_n[i]+=1;at=j;}}
 let shift=match align{Align::Left=>0.,Align::Center=>-cursor[0]*0.5,Align::Right=>-cursor[0]};
 let ring_m=|r:&Ring|->Vec<P>{r.iter().map(|p|[(p[0]+shift)*scale,p[1]*scale]).collect()};let mut ops=vec![];let mut holes_n=0;
 for i in 0..rings.len(){if depth_n[i]%2!=0{continue;}let holes:Vec<_>=(0..rings.len()).filter(|&j|parent[j]==Some(i)).map(|j|ring_m(&rings[j])).collect();holes_n+=holes.len();ops.push(json!({"op":"extrude_profile","outer":ring_m(&rings[i]),"holes":holes,"depth":depth}));}
 let regions=ops.len();let recipe=if regions==1{ops.pop().unwrap()}else{json!({"op":"merge","ops":ops})};Ok(TextGeometry{recipe,advance_m:cursor[0]*scale,regions,holes:holes_n})
}
#[cfg(test)]mod tests{use super::*;#[test]fn holes_kerning_and_missing(){let a=text_geometry("AOR",0.04,0.003,0.00003).unwrap();assert_eq!((a.regions,a.holes),(3,3));assert!((a.advance_m-0.08172).abs()<1e-12);assert_eq!(a.recipe,text_geometry("AOR",0.04,0.003,0.00003).unwrap().recipe);let b=text_geometry("B8",0.04,0.003,0.00003).unwrap();assert_eq!((b.regions,b.holes),(2,4));let i=text_geometry("i",0.04,0.003,0.00003).unwrap();assert_eq!((i.regions,i.holes),(2,0));let av=text_geometry("AV",0.04,0.003,0.00003).unwrap().advance_m;let separate=text_geometry("A",0.04,0.003,0.00003).unwrap().advance_m+text_geometry("V",0.04,0.003,0.00003).unwrap().advance_m;assert!(av<separate);assert!((av-0.05124).abs()<1e-12);assert!(text_geometry("A\u{10000}",0.04,0.003,0.00003).unwrap_err().contains("missing glyph"));assert!(text_geometry(" ",0.04,0.003,0.00003).is_err());assert!(text_geometry("A",0.04,0.,0.00003).is_err());}}

#[cfg(test)]
mod native_layout_tests {
    use super::*;
    fn x_bounds(recipe:&Value)->(f64,f64) {
        fn walk(v:&Value,x:&mut Vec<f64>){
            if let Some(outer)=v.get("outer").and_then(Value::as_array){
                for p in outer {x.push(p[0].as_f64().unwrap());}
            }
            if let Some(ops)=v.get("ops").and_then(Value::as_array){for op in ops{walk(op,x);}}
        }
        let mut x=vec![];walk(recipe,&mut x);
        (x.iter().copied().fold(f64::INFINITY,f64::min),x.iter().copied().fold(f64::NEG_INFINITY,f64::max))
    }
    #[test]
    fn cap_height_holes_and_tracking_alignment(){
        let a=native_text_geometry("AOR",0.04,0.003,0.0,Align::Left).unwrap();
        assert_eq!((a.regions,a.holes),(3,3));
        let b=native_text_geometry("B8",0.04,0.003,0.0,Align::Left).unwrap();assert_eq!((b.regions,b.holes),(2,4));
        let h=native_text_geometry("H",0.04,0.003,0.0,Align::Left).unwrap();
        let outer=h.recipe["outer"].as_array().unwrap();
        let ymax=outer.iter().map(|p|p[1].as_f64().unwrap()).fold(f64::NEG_INFINITY,f64::max);
        assert!((ymax-0.04).abs()<1e-8);
        let av=native_text_geometry("AV",0.04,0.003,0.0,Align::Left).unwrap();
        let individual=native_text_geometry("A",0.04,0.003,0.0,Align::Left).unwrap().advance_m+native_text_geometry("V",0.04,0.003,0.0,Align::Left).unwrap().advance_m;
        assert!(av.advance_m<individual);
        let tracked=native_text_geometry("AV",0.04,0.003,0.002,Align::Left).unwrap();
        assert!((tracked.advance_m-av.advance_m-0.002).abs()<1e-10);
        let center=native_text_geometry("AV",0.04,0.003,0.002,Align::Center).unwrap();
        let right=native_text_geometry("AV",0.04,0.003,0.002,Align::Right).unwrap();
        assert!((x_bounds(&tracked.recipe).0-x_bounds(&center.recipe).0-tracked.advance_m/2.).abs()<1e-10);
        assert!((x_bounds(&tracked.recipe).1-x_bounds(&right.recipe).1-tracked.advance_m).abs()<1e-10);
        assert!(native_text_geometry("A",0.04,0.003,-0.001,Align::Left).is_err());
        assert!(native_text_geometry("A",0.0,0.003,0.0,Align::Left).is_err());
        assert!(native_text_geometry(" ",0.04,0.003,0.0,Align::Left).is_err());
        assert!(native_text_geometry("A\nB",0.04,0.003,0.0,Align::Left).is_err());
    }
}
