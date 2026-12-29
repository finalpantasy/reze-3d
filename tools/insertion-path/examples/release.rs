//! Reserved release check. Keep this mechanism out of development runs.
mod shapes {
    #![allow(dead_code)]
    include!("pack.rs");

    pub fn held(path:&Path){
        // Bottom plane y = -18 + 3x/4. At x=-2 the leading left corner
        // reaches the inclined blade at -19.5 mm, 20.5 mm after launch.
        let mut blade=bar(-10.,10.,0.,0.25,-5.,5.);
        for p in &mut blade {
            let [x,y,z]=*p;
            *p=[0.8*x-0.6*y,0.6*x+0.8*y-18.,z]
        }
        write(path,vec![
            ("Index dog",prism(&[[-2.,-2.],[1.,-2.],[2.,0.],[1.,2.],[-2.,2.]],-2.,0.,true)),
            ("Canted stop",blade),
            ("Locator left",bar(-9.,-3.,-4.,2.,-4.,4.)),
            ("Locator right",bar(3.,9.,-4.,2.,-4.,4.))
        ],json!({}));
    }
}
fn main(){
    let path=std::env::args().nth(1).expect("new output file");
    let path=std::path::Path::new(&path);
    assert!(!path.exists());
    shapes::held(path);
}
