use crate::layout::Spec;
use serde::Deserialize;

#[derive(Deserialize,Debug,Clone)]
#[serde(deny_unknown_fields)]
pub struct Search {
    pub id:String,
    pub step:f64,
    pub steps:[i32;2],
}

impl Spec {
    /// Nearest feasible grid point for one explicitly free control. Reuse
    /// the fixed-layout checks so a label or a deep barrel moves with it.
    pub fn resolve(mut self)->Result<Self,String>{
        let Some(Search{id,step,steps:[nx,nz]})=self.search.clone() else{return Ok(self)};
        if !(0.1..=100.).contains(&step) || !(0..=40).contains(&nx) || !(0..=40).contains(&nz){
            return Err(format!("search {id}: step {step} must be 0.1..100 mm, steps {nx},{nz} must be 0..40"))
        }
        let index=self.devices.iter().position(|f|f.id==id).ok_or_else(||format!("no device for search {id}"))?;
        let (x,z)=(self.devices[index].x,self.devices[index].z);
        let first=match self.layout(){
            Ok(_)=>return Ok(self),
            Err(e)=>e,
        };
        let mut choices=vec![];
        for dx in -nx..=nx {
            for dz in -nz..=nz {
                if dx!=0 || dz!=0 {choices.push((dx*dx+dz*dz,dz,dx))}
            }
        }
        choices.sort_unstable();
        for (_,dz,dx) in choices{
            self.devices[index].x=x+step*dx as f64;
            self.devices[index].z=z+step*dz as f64;
            if self.layout().is_ok(){return Ok(self)}
        }
        Err(format!("no location for {id} within ±{} x ±{} mm at {step} mm intervals. At anchor: {first}",step*nx as f64,step*nz as f64))
    }
}

#[test]
fn nearest_feasible_and_no_solution(){
    let mut s:Spec=toml::from_str(include_str!("../specs/field.toml")).unwrap();
    s.devices[1].x=-6.;
    assert!(s.layout().is_err());
    s.search=Some(Search{id:"stop".into(),step:1.,steps:[24,0]});
    let solved=s.clone().resolve().unwrap();
    assert_eq!(solved.devices[0].x,-18.);
    assert_eq!(solved.devices[1].x,6.);
    assert_eq!(solved.devices[1].bore,16.);
    s.search.as_mut().unwrap().steps=[4,0];
    let err=s.resolve().unwrap_err();
    assert!(err.contains("clearance") && err.contains("no location"),"{err}");
}
