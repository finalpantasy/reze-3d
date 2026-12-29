use reze_ops::{GeomOp,TextAlign,TextFont};
use reze_protocol::Request;
#[test]
fn native_jsonl_create_mesh_text_recipe_decodes_and_roundtrips(){
 let line=r#"{"op":"create_mesh","id":"letters","material_id":"gold","closed":true,"recipe":{"op":"text","text":"AOR B8","height":"40 mm","depth":"3 mm","spacing":"1 mm","align":"center","font":"ibm_plex_sans_bold"}}"#;
 let req:Request=serde_json::from_str(line).unwrap();
 let Request::CreateMesh {recipe,closed,..}=req else{panic!("wrong request")};
 assert!(closed);
 let GeomOp::Text {text,height,depth,spacing,align,font}=recipe.clone() else{panic!("wrong geometry")};
 assert_eq!(text,"AOR B8");
 assert!((height.as_length_m().unwrap()-0.04).abs()<1e-12);
 assert!((depth.as_length_m().unwrap()-0.003).abs()<1e-12);
 assert!((spacing.unwrap().as_length_m().unwrap()-0.001).abs()<1e-12);
 assert_eq!(align,TextAlign::Center);assert_eq!(font,TextFont::IbmPlexSansBold);
 assert_eq!(serde_json::from_value::<GeomOp>(serde_json::to_value(&recipe).unwrap()).unwrap(),recipe);
 assert!(serde_json::from_str::<Request>(&line.replace("ibm_plex_sans_bold","../../custom.ttf")).is_err());
}
