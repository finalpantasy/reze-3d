//! Internal versioned WAL capture frame. Ordinary legacy commands remain ordinary JSON.
//! A replay frame never grants a public caller access to an internal blob reference.
use reze_scene::wal_blob::{BlobKind, BlobRef, BlobStore, MAX_BLOB_BYTES};
use reze_types::{ImportedImage, MaterialDef, RezeError, RezeResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::{BTreeMap, BTreeSet}, fs::File, io::Read, path::Path, sync::Arc};

const VERSION: u32 = 1;
const RESERVED: &str = "reze_wal_version";
pub(crate) type CapturedGlbs = BTreeMap<String, Arc<[u8]>>;

#[derive(Debug)]
pub(crate) struct PreparedCommand {
    /// Wire value handed to the existing request parser. Raw captured paths are internal sentinels.
    pub execution: Value,
    /// Inner WAL command. If captured, serialize as a versioned frame before append.
    pub stored: Value,
    pub glbs: CapturedGlbs,
    pub captured: bool,
    pub referenced_blobs: BTreeSet<String>,
}
impl PreparedCommand {
    pub fn frame(&self) -> RezeResult<String> {
        encode_frame(&self.stored, self.captured)
    }
}
pub(crate) fn encode_frame(command: &Value, captured: bool) -> RezeResult<String> {
    if captured {
        serde_json::to_string(&json!({"reze_wal_version":VERSION,"command":command}))
    } else {
        // Caller retains the original legacy frame text when exact old encoding matters.
        serde_json::to_string(command)
    }.map_err(|e|RezeError::invalid(format!("WAL encode: {e}")))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRefWire { #[serde(rename="$wal_blob_ref")] blob:BlobRef }
#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct ImageRefWire { id:String, mime_type:String, blob:BlobRef }
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FrameWire { reze_wal_version:u32, command:Value }

struct Capture<'a> {
    wal:&'a Path,
    store:Option<BlobStore>,
    glbs:CapturedGlbs,
    referenced_blobs:BTreeSet<String>,
}
impl<'a> Capture<'a> {
    fn new(wal:&'a Path)->Self {Self{wal,store:None,glbs:BTreeMap::new(),referenced_blobs:BTreeSet::new()}}
    fn store(&mut self)->RezeResult<&BlobStore>{
        if self.store.is_none(){self.store=Some(BlobStore::beside_wal(self.wal)?);}
        Ok(self.store.as_ref().expect("created above"))
    }
    fn read_raw(path:&Path)->RezeResult<Vec<u8>>{
        let f=File::open(path).map_err(|e|RezeError::io(format!("WAL raw import '{}': {e}",path.display())))?;
        let size=f.metadata().map_err(|e|RezeError::io(e.to_string()))?.len();
        if size==0||size>MAX_BLOB_BYTES{return Err(RezeError::invalid(format!("WAL raw import '{}': unsupported size {size}",path.display())))}
        let mut bytes=Vec::with_capacity(size as usize);
        f.take(MAX_BLOB_BYTES+1).read_to_end(&mut bytes).map_err(|e|RezeError::io(e.to_string()))?;
        if bytes.is_empty()||bytes.len() as u64>MAX_BLOB_BYTES{return Err(RezeError::invalid("WAL captured GLB exceeds bounded blob limit"))}
        Ok(bytes)
    }
    fn sentinel(reference:&BlobRef)->String{format!("wal:{}",reference.sha256)}
    fn raw_capture(&mut self,reference:&BlobRef,bytes:Arc<[u8]>)->RezeResult<String>{
        if reference.kind!=BlobKind::RawGlb || bytes.len() as u64!=reference.len {
            return Err(RezeError::invalid(format!("WAL raw GLB blob {} kind/length mismatch",reference.sha256)));
        }
        let name=Self::sentinel(reference);
        if let Some(old)=self.glbs.get(&name) {
            if !Arc::ptr_eq(old,&bytes)&&old.as_ref()!=bytes.as_ref(){return Err(RezeError::invalid(format!("WAL raw GLB digest collision {}",reference.sha256)))}
        }else{self.glbs.insert(name.clone(),bytes);}
        Ok(name)
    }
    fn raw_hydrate(&mut self,reference:&BlobRef)->RezeResult<String>{
        if reference.kind!=BlobKind::RawGlb{return Err(RezeError::invalid(format!("WAL raw GLB {} wrong blob kind",reference.sha256)))}
        self.referenced_blobs.insert(reference.sha256.clone());
        let name=Self::sentinel(reference);
        if let Some(old)=self.glbs.get(&name){
            if old.len() as u64!=reference.len{return Err(RezeError::invalid(format!("WAL raw GLB {} length mismatch",reference.sha256)))}
            return Ok(name)
        }
        let bytes=self.store()?.load(reference)?;
        self.raw_capture(reference,bytes.into())
    }
    fn kind(mime:&str)->RezeResult<BlobKind>{match mime{
        "image/png"=>Ok(BlobKind::ImportedPng),"image/jpeg"=>Ok(BlobKind::ImportedJpeg),
        _=>Err(RezeError::invalid(format!("WAL imported material unsupported image MIME {mime}")))
    }}
    fn prepare_material(&mut self,material:Value)->RezeResult<(Value,Value)>{
        let m:MaterialDef=serde_json::from_value(material).map_err(|e|RezeError::invalid(format!("WAL typed material: {e}")))?;
        m.validate_imported().map_err(|e|RezeError::invalid(format!("WAL imported material '{}': {e}",m.id)))?;
        // This execution copy is the existing canonical protocol. Stored form is encoded without image payloads.
        let execution=serde_json::to_value(&m).map_err(|e|RezeError::invalid(e.to_string()))?;
        let plain=MaterialDef{imported:None,..m.clone()};
        let mut stored=serde_json::to_value(plain).map_err(|e|RezeError::invalid(e.to_string()))?;
        if let Some(im)=&m.imported{
            let mut images:BTreeMap<String,ImageRefWire>=BTreeMap::new();
            let mut roles=BTreeMap::<String,Value>::new();
            for (role,b) in &im.textures{
                if let Some(old)=images.get(&b.image.id){
                    if old.mime_type!=b.image.mime_type{return Err(RezeError::invalid(format!("WAL imported material '{}' conflicting MIME",m.id)))}
                }else{
                    let kind=Self::kind(&b.image.mime_type)?;
                    let blob=self.store()?.put(kind,b.image.bytes.as_ref())?;
                    if blob.sha256!=b.image.id{return Err(RezeError::invalid(format!("WAL imported material '{}' digest mismatch",m.id)))}
                    images.insert(b.image.id.clone(),ImageRefWire{id:b.image.id.clone(),mime_type:b.image.mime_type.clone(),blob});
                }
                let role=serde_json::to_value(role).map_err(|e|RezeError::invalid(e.to_string()))?;
                let role=role.as_str().ok_or_else(||RezeError::invalid("WAL texture role is not string"))?;
                roles.insert(role.into(),json!({"image_id":b.image.id,"sampler":b.sampler,"tex_coord":b.tex_coord,"transform":b.transform,"strength":b.strength}));
            }
            stored["imported"]=json!({"version":1,"images":images.into_values().collect::<Vec<_>>(),"textures":roles,"extensions":im.extensions});
        }
        Ok((execution,stored))
    }
    fn hydrate_material(&mut self,mut material:Value)->RezeResult<Value>{
        if let Some(imported)=material.get_mut("imported"){
            if imported["version"]!=1{return Err(RezeError::invalid("WAL imported material image table version unsupported"))}
            let entries=imported.get_mut("images").and_then(Value::as_array_mut).ok_or_else(||RezeError::invalid("WAL imported material missing image table"))?;
            if entries.len()>14{return Err(RezeError::invalid("WAL imported material exceeds 14 images"))}
            let mut seen=BTreeSet::new();
            for e in entries.iter_mut(){
                let wire:ImageRefWire=serde_json::from_value(std::mem::take(e)).map_err(|err|RezeError::invalid(format!("WAL imported image reference: {err}")))?;
                if !seen.insert(wire.id.clone())||wire.id!=wire.blob.sha256||Self::kind(&wire.mime_type)?!=wire.blob.kind{return Err(RezeError::invalid(format!("WAL imported image '{}' invalid ID/MIME/blob reference",wire.id)))}
                let bytes=self.store()?.load(&wire.blob)?;
                self.referenced_blobs.insert(wire.blob.sha256.clone());
                let image=ImportedImage::new(wire.mime_type,bytes).map_err(|err|RezeError::invalid(format!("WAL imported image '{}': {err}",wire.id)))?;
                if image.id!=wire.id{return Err(RezeError::invalid(format!("WAL imported image '{}' SHA mismatch",wire.id)))}
                *e=serde_json::to_value(image).map_err(|err|RezeError::invalid(err.to_string()))?;
            }
        }
        // Existing typed deserializer checks all role references, extension validity, and digests.
        let checked:MaterialDef=serde_json::from_value(material).map_err(|e|RezeError::invalid(format!("WAL hydrated imported material: {e}")))?;
        checked.validate_imported().map_err(|e|RezeError::invalid(format!("WAL imported material '{}': {e}",checked.id)))?;
        serde_json::to_value(checked).map_err(|e|RezeError::invalid(e.to_string()))
    }
    fn prepare_op(&mut self,mut value:Value,depth:usize)->RezeResult<(Value,Value,bool)>{
        if depth>32||value.get(RESERVED).is_some(){return Err(RezeError::invalid("WAL reserved frame marker or excessive nesting"))}
        match value.get("op").and_then(Value::as_str){
            Some("import_glb")=>{
                let path=value.get("path").and_then(Value::as_str).ok_or_else(||RezeError::invalid("WAL raw import path must be a string"))?;
                let bytes=Self::read_raw(Path::new(path))?;
                let blob=self.store()?.put(BlobKind::RawGlb,&bytes)?;
                let sentinel=self.raw_capture(&blob,bytes.into())?;
                let mut stored=value.clone();
                value["path"]=json!(sentinel);stored["path"]=json!({"$wal_blob_ref":blob});Ok((value,stored,true))
            }
            Some("create_imported_material")=>{
                let material=value.as_object_mut().and_then(|o|o.remove("material")).ok_or_else(||RezeError::invalid("WAL typed material missing payload"))?;
                let (execution_mat,stored_mat)=self.prepare_material(material)?;
                let mut stored=value.clone();value["material"]=execution_mat;stored["material"]=stored_mat;Ok((value,stored,true))
            }
            Some("batch"|"batch_ex")=>{
                let ops=value.as_object_mut().and_then(|o|o.remove("ops")).and_then(|v|match v {Value::Array(a)=>Some(a),_=>None}).ok_or_else(||RezeError::invalid("WAL batch ops must be array"))?;
                let mut execution=Vec::with_capacity(ops.len());let mut stored_ops=Vec::with_capacity(ops.len());let mut captured=false;
                for v in ops {let (a,b,c)=self.prepare_op(v,depth+1)?;execution.push(a);stored_ops.push(b);captured|=c;}
                let mut stored=value.clone();value["ops"]=json!(execution);stored["ops"]=json!(stored_ops);Ok((value,stored,captured))
            }
            _=>Ok((value.clone(),value,false))
        }
    }
    fn hydrate_op(&mut self,mut value:Value,depth:usize)->RezeResult<(Value,bool)>{
        if depth>32||value.get(RESERVED).is_some(){return Err(RezeError::invalid("WAL nested frame marker or excessive nesting"))}
        match value.get("op").and_then(Value::as_str){
            Some("import_glb")=>{
                let raw:RawRefWire=serde_json::from_value(std::mem::take(&mut value["path"])).map_err(|e|RezeError::invalid(format!("WAL raw import missing captured reference: {e}")))?;
                value["path"]=json!(self.raw_hydrate(&raw.blob)?);Ok((value,true))
            }
            Some("create_imported_material")=>{
                value["material"]=self.hydrate_material(std::mem::take(&mut value["material"]))?;Ok((value,true))
            }
            Some("batch"|"batch_ex")=>{
                let ops=value.as_object_mut().and_then(|o|o.remove("ops")).and_then(|v|match v {Value::Array(a)=>Some(a),_=>None}).ok_or_else(||RezeError::invalid("WAL batch ops must be array"))?;
                let mut execution=Vec::with_capacity(ops.len());let mut captured=false;
                for v in ops {let (a,b)=self.hydrate_op(v,depth+1)?;execution.push(a);captured|=b;}
                value["ops"]=json!(execution);Ok((value,captured))
            }
            _=>Ok((value,false))
        }
    }
}
/// Cheap routing predicate for the public request before materializing blob references.
pub(crate) fn is_capture_command(value:&Value)->bool {
    match value.get("op").and_then(Value::as_str) {
        Some("import_glb"|"create_imported_material")=>true,
        Some("batch"|"batch_ex")=>value.get("ops").and_then(Value::as_array).is_some_and(|ops|ops.iter().any(is_capture_command)),
        _=>false,
    }
}
pub(crate) fn is_reserved_frame(value:&Value)->bool {value.get(RESERVED).is_some()}

/// Capture new durable import commands. Instantiate the sidecar only when a blob is needed.
pub(crate) fn prepare_command(wal:&Path,value:Value)->RezeResult<PreparedCommand>{
    let mut c=Capture::new(wal);
    let (execution,stored,captured)=c.prepare_op(value,0)?;
    Ok(PreparedCommand{execution,stored,glbs:c.glbs,captured,referenced_blobs:c.referenced_blobs})
}
/// Read versioned captures only in WAL replay, never on the public wire.
pub(crate) fn hydrate_frame(wal:&Path,value:Value)->RezeResult<PreparedCommand>{
    if value.get(RESERVED).is_none(){return Ok(PreparedCommand{execution:value.clone(),stored:value,glbs:BTreeMap::new(),captured:false,referenced_blobs:BTreeSet::new()})}
    let f:FrameWire=serde_json::from_value(value).map_err(|e|RezeError::invalid(format!("WAL capture frame: {e}")))?;
    if f.reze_wal_version!=VERSION{return Err(RezeError::invalid("unsupported WAL capture frame version"))}
    let mut c=Capture::new(wal);let stored=f.command;
    let (execution,captured)=c.hydrate_op(stored.clone(),0)?;
    if !captured{return Err(RezeError::invalid("versioned WAL capture frame contains no captured imports"))}
    Ok(PreparedCommand{execution,stored,glbs:c.glbs,captured,referenced_blobs:c.referenced_blobs})
}

#[cfg(test)]
#[path="wal_frame_tests.rs"]
mod tests;
