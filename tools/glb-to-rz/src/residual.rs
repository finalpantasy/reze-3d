//! Keep each connected remainder independently selectable, including same-finish contact.
use reze_io::{Model,Mesh,Prim};
use std::{collections::BTreeMap,path::Path};

pub struct Region {
    pub name:String,
    pub node:usize,
    pub extent:(glam::DVec3,glam::DVec3),
    pub prim:Prim,
}

impl Region{
    pub fn write(self,source:&Model,out:&Path)->Result<(),String>{
        let mut model=Model::default();
        let mut cursor=Some(self.node);
        while let Some(i)=cursor{
            let mut node=source.nodes[i].clone();
            cursor=node.parent;
            node.name=format!("node{i}");
            node.parent=cursor.map(|_|model.nodes.len()+1);
            node.mesh=model.nodes.is_empty().then_some(0);
            model.nodes.push(node)
        }
        let mut prim=self.prim;
        if let Some(i)=prim.material{
            let mut m=source.materials[i].clone();
            let mut images=BTreeMap::new();
            for texture in [&mut m.base_texture,&mut m.metal_rough_texture,&mut m.normal_texture,
                            &mut m.occlusion_texture,&mut m.emissive_texture].into_iter().flatten(){
                *texture=*images.entry(*texture).or_insert_with(||{
                    model.images.push(source.images[*texture].clone());
                    model.images.len()-1
                })
            }
            prim.material=Some(0);
            model.materials.push(m);
        }
        model.meshes.push(Mesh{name:self.name.clone(),prims:vec![prim]});
        reze_io::write_glb(&model,&out.join(self.name))
    }
}

#[cfg(test)]
mod tests{
    use crate::{convert,fixtures};
    #[test]
    fn separate_touching_same_finish_shells(){
        let root=std::env::temp_dir().join(format!("glb-remaining-{}",std::process::id()));
        std::fs::create_dir(&root).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup{fn drop(&mut self){std::fs::remove_dir_all(&self.0).unwrap()}}
        let _clean=Cleanup(root.clone());
        let mut scene=fixtures::assembly(0);
        let mut second=scene.nodes[4].clone();
        second.translation=[0.,0.009,0.];
        scene.nodes.push(second);
        scene.materials[0].emissive=[1.,0.,0.];
        let file=root.join("two.glb");
        reze_io::write_glb(&scene,&file).unwrap();
        let out=root.join("result");
        convert(&file,&out).unwrap();
        let script=std::fs::read_to_string(out.join("model.rz")).unwrap();
        assert_eq!(script.matches("part residual").count(),2);
        for name in ["residual.glb","residual_2.glb"]{
            let m=reze_io::load(&out.join(name),Default::default()).unwrap();
            assert_eq!(m.triangles(),12);
            assert_eq!(m.meshes.len(),1)
        }
    }
}
