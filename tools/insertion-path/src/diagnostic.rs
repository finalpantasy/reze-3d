//! Keep an inconclusive separation distinct from the closest (possibly
//! permitted) surface pair. Never use this diagnostic to change the verdict.
use crate::{check::Pair,Plan};
use serde::Serialize;

#[derive(Debug,Serialize)]
pub struct Ambiguity {
    pub pair:Pair,
    pub moving_id:String,
    pub fixed_id:String,
    pub lower_mm:f64,
    pub upper_mm:f64,
    pub from_mm:f64,
    pub face_pair_declared:bool,
    pub explanation:&'static str,
}

impl Ambiguity {
    pub fn new(plan:&Plan,m:&str,f:&str,pair:Pair,lower_mm:f64,from_mm:f64)->Self {
        let [i,j]=pair.faces;
        let declared=plan.contact.iter().any(|c| c.moving==m && c.fixed==f &&
            c.moving_faces.contains(&i) && c.fixed_faces.contains(&j));
        Self{upper_mm:pair.gap_mm,pair,moving_id:m.into(),fixed_id:f.into(),lower_mm,from_mm,
            face_pair_declared:declared,explanation:if declared {
                "Listed seat faces. The separation bound reaches the threshold, but the witness does not establish contact. Listing faces only permits proven seat contact."
            } else {
                "The separation bound reaches the threshold without a violating witness. Inspect the indicated triangles and placement."
            }}
    }
}

// Pure presentation. Never feed rounded distances back into a decision.
pub fn gap_labels(bounds:Option<[f64;2]>,required:f64)->[String;2] {
    let Some(bounds)=bounds else {return ["Unknown".into(),"Unknown".into()]};
    let digits=if bounds.iter().any(|&x|x!=required && (x-required).abs()<0.0001) {8}else{4};
    let number=|x:f64|{
        if x!=0. && x.abs()<1e-7 {format!("{x:.5e}")}else{format!("{x:.digits$}")}
    };
    let range=|[l,h]:[String;2]|if l==h {l}else{format!("{l} – {h}")};
    [range(bounds.map(number)),range(bounds.map(|x|{
        let d=x-required;
        if d>0. {format!("+{}",number(d))}else{number(d)}
    }))]
}

#[test]
fn rounding_must_preserve_threshold_comparison(){
    let above=gap_labels(Some([0.20003207049522,0.200032080495266]),0.2);
    let below=gap_labels(Some([0.199968943350293,0.199968953350398]),0.2);
    assert!(above[0].contains("0.20003208") && above[1].starts_with("+0.00003207"));
    assert!(below[0].contains("0.19996895") && below[1].starts_with("-0.00003106"));
    assert_eq!(gap_labels(None,0.)[0],"Unknown");
}
