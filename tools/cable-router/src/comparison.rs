use cable_router::route::Route;
use serde::{Deserialize,Serialize};

/// Differences are current minus previous. A transition to or from a
/// straight line has no finite radius delta.
#[derive(Serialize,Deserialize)]
pub struct Change {
    name:String,
    length:f64,
    bends:i64,
    min_radius:Option<f64>,
    min_clearance:Option<f64>,
    stability_mm:Option<f64>,
}
pub fn changes(old:&[Route],new:&[Route])->Vec<Change> {
    new.iter().filter_map(|r|{
        let p=old.iter().find(|p|p.name==r.name)?;
        Some(Change{
            name:r.name.clone(),
            length:r.length-p.length,
            bends:r.bends as i64-p.bends as i64,
            min_radius:r.min_radius.zip(p.min_radius).map(|(a,b)|a-b),
            min_clearance:r.min_clearance.zip(p.min_clearance).map(|(a,b)|a-b),
            stability_mm:r.stability_mm,
        })
    }).collect()
}
