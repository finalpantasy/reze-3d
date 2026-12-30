use crate::glb::{
    image_bytes, read_indices, read_joints_u16, read_mat4_f32, read_vec2_f32, read_vec3_f32,
    read_vec4_f32, read_weights_f32, GltfImage, GltfMaterial, ParsedGlb,
};
use crate::receipt::{QaReceipt, Severity, Wave2QaMetrics, Wave3QaMetrics};
use glam::{DMat4, DVec3};
use rayon::prelude::*;
use reze_types::IntentSpec;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct DecodedMesh {
    pub mesh_index: usize,
    pub name: String,
    pub positions: Vec<DVec3>,
    pub triangles: Vec<[u32; 3]>,
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub local_aabb_min: DVec3,
    pub local_aabb_max: DVec3,
    pub signed_volume: f64,
    pub welded_boundary_edges: usize,
}

pub(crate) fn logical_part_name(raw: &str) -> &str {
    raw.strip_suffix("__geom")
        .or_else(|| raw.strip_suffix("__pivot"))
        .unwrap_or(raw)
}

fn extract_reze_closed(extras: &Option<serde_json::Value>) -> Option<bool> {
    extras
        .as_ref()
        .and_then(|v| v.get("reze_closed"))
        .and_then(|v| v.as_bool())
}

fn weld_vertices(positions: &[DVec3], weld_tol: f64) -> Vec<u32> {
    // One map lookup covers eight fine cells per axis. Most vertices are far
    // apart relative to the weld tolerance, so most blocks have just one entry.
    // Keep representatives in insertion order without a Vec allocation per cell.
    struct Representative {
        cell: [i64; 3],
        vertex: usize,
        previous: Option<usize>,
    }
    let block = |c: i64| c.div_euclid(8);
    let inv_cell = 1.0 / weld_tol.max(1e-9);
    let tol_sq = weld_tol * weld_tol;
    let mut grid = HashMap::with_capacity(positions.len());
    let mut reps: Vec<Representative> = Vec::with_capacity(positions.len());
    let mut welded = Vec::with_capacity(positions.len());

    for (vertex, &p) in positions.iter().enumerate() {
        let cell = p.to_array().map(|v| (v * inv_cell).round() as i64);
        // Clip the original 3x3x3 neighborhood at integer endpoints. The
        // coarse grid is only an index; the same fine cells must compete.
        let lo = cell.map(|v| v.saturating_sub(1));
        let hi = cell.map(|v| v.saturating_add(1));
        let mut found = None;
        for x in block(lo[0])..=block(hi[0]) {
            for y in block(lo[1])..=block(hi[1]) {
                for z in block(lo[2])..=block(hi[2]) {
                    let mut next = grid.get(&[x, y, z]).copied();
                    while let Some(id) = next {
                        let rep: &Representative = &reps[id];
                        next = rep.previous;
                        if (0..3).any(|k| rep.cell[k] < lo[k] || rep.cell[k] > hi[k]) {
                            continue;
                        }
                        // Previously the first match in x/y/z order won, with
                        // ties within a cell decided by insertion order.
                        let key = (rep.cell, id);
                        if found.is_none_or(|best| key < best)
                            && (p - positions[rep.vertex]).length_squared() <= tol_sq
                        {
                            found = Some(key);
                        }
                    }
                }
            }
        }

        let id = found.map_or_else(|| {
            let id = reps.len();
            let previous = grid.insert(cell.map(block), id);
            reps.push(Representative { cell, vertex, previous });
            id
        }, |(_, id)| id);
        welded.push(id as u32);
    }
    welded
}

#[cfg(test)]
mod weld_neighbor_overflow_tests {
    use super::*;
    #[test]
    fn saturated_cells_skip_unrepresentable_neighbors_without_overflow() {
        for x in [i64::MIN as f64,i64::MAX as f64,-1e30,1e30] {
            let p=[DVec3::new(x,0.0,0.0),DVec3::new(x,2.0,0.0),DVec3::new(x,0.5,0.0)];
            assert_eq!(weld_vertices(&p,1.0),vec![0,1,0]);
        }
    }
    #[test]
    fn representable_ties_keep_legacy_neighbor_and_insertion_order() {
        let p=[DVec3::new(0.75,0.0,0.0),DVec3::new(-0.75,0.0,0.0),DVec3::ZERO];
        assert_eq!(weld_vertices(&p,1.0),vec![0,1,1]);
        let p=[DVec3::splat(-0.49),DVec3::splat(0.49),DVec3::ZERO];
        assert_eq!(weld_vertices(&p,1.0),vec![0,1,0]);
    }

    // The original one-bucket-per-cell walk is the oracle for tie breaking.
    fn reference(points: &[DVec3], tol: f64) -> Vec<u32> {
        let mut grid: HashMap<[i64; 3], Vec<(u32, DVec3)>> = HashMap::new();
        let mut ids = Vec::new();
        let mut next = 0;
        for &p in points {
            let key = p.to_array().map(|v| (v * (1. / tol.max(1e-9))).round() as i64);
            let neighbors = |v: i64| (-1..=1).filter_map(move |delta| v.checked_add(delta));
            let mut hit = None;
            'search: for x in neighbors(key[0]) {
                for y in neighbors(key[1]) {
                    for z in neighbors(key[2]) {
                        for &(id, q) in grid.get(&[x, y, z]).into_iter().flatten() {
                            if (p - q).length_squared() <= tol * tol {
                                hit = Some(id);
                                break 'search;
                            }
                        }
                    }
                }
            }
            ids.push(hit.unwrap_or_else(|| {
                let id = next;
                next += 1;
                grid.entry(key).or_default().push((id, p));
                id
            }));
        }
        ids
    }

    #[test]
    fn dense_blocks_negative_boundaries_and_saturated_coordinates_keep_weld_ids() {
        let mut seed = 12345u32;
        let mut sample = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            ((seed >> 16) % 75) as f64 * 0.25 - 9.25
        };
        let mut points: Vec<_> = (0..3000).map(|_| DVec3::new(sample(), sample(), sample())).collect();
        for x in [-1e30, -8.5, -7.5, -0.5, 0.5, 7.5, 8.5, 1e30] {
            for z in [-0.75, 0.75, 0., -0.5, 0.5] {
                points.push(DVec3::new(x, 0., z));
            }
        }
        points.extend_from_within(..100);
        for scale in [1e-7, 1., 1e5] {
            let scaled: Vec<_> = points.iter().map(|p| *p * scale).collect();
            assert_eq!(weld_vertices(&scaled, scale), reference(&scaled, scale));
        }
    }
}

/// `h` already holds the material bindings: two parts that differ only in material need two meshes.
fn mesh_definition_digest(mut h: Sha256, positions: &[DVec3], triangles: &[[u32; 3]]) -> [u8; 32] {
    h.update((positions.len() as u64).to_le_bytes());
    h.update((triangles.len() as u64).to_le_bytes());
    for p in positions {
        // Canonicalize -0.0 -> 0.0 and quantize at 1e-6 precision for structural comparison
        let qx = (p.x * 1e6).round() as i64;
        let qy = (p.y * 1e6).round() as i64;
        let qz = (p.z * 1e6).round() as i64;
        h.update(qx.to_le_bytes());
        h.update(qy.to_le_bytes());
        h.update(qz.to_le_bytes());
    }
    for tri in triangles {
        h.update(tri[0].to_le_bytes());
        h.update(tri[1].to_le_bytes());
        h.update(tri[2].to_le_bytes());
    }
    h.finalize().into()
}

fn material_has_any_texture(mat: &GltfMaterial) -> bool {
    let has_pbr = mat.pbr_metallic_roughness.as_ref().is_some_and(|p| {
        p.base_color_texture.is_some() || p.metallic_roughness_texture.is_some()
    });
    has_pbr
        || mat.normal_texture.is_some()
        || mat.occlusion_texture.is_some()
        || mat.emissive_texture.is_some()
}

fn resolve_tex_image(parsed: &ParsedGlb<'_>, tex_idx: usize) -> Option<usize> {
    parsed.root.textures.get(tex_idx).and_then(|t| {
        t.extensions
            .as_ref()
            .and_then(|e| e.khr_texture_basisu.as_ref())
            .map(|b| b.source)
            .or(t.source)
    })
}

const KTX2_SIG: [u8; 12] = [
    0xAB, 0x4B, 0x54, 0x58, 0x20, 0x32, 0x30, 0xBB, 0x0D, 0x0A, 0x1A, 0x0A,
];

// Explicit verification work limits, not a minimum texture-resolution rule.
// A caller cannot authorize a texture whose pixels could not be checked.
const MAX_IMAGE_BYTES: usize = 272 << 20;
const MAX_PNG_PIXELS: usize = 64 << 20;
const MAX_LEVEL_BYTES: u64 = 256 << 20;
const PNG_SIG: [u8; 8] = [0x89,b'P',b'N',b'G',0x0d,0x0a,0x1a,0x0a];

// PNG decoder output can be complete even when IDAT contains a second zlib
// stream, trailing compressed bytes, or excess inflated scanlines. Verify the
// original encoded scanline framing independently before transforming pixels.
// Memory is bounded to a small output scratch buffer and at most seven runs of
// equal-length rows, including packed pixels and the Adam7 interlace passes.
struct PngScanlines {
    passes: [(usize, usize); 7], // (row byte count including filter, row count)
    pass: usize,
    row_left: usize,
}

impl PngScanlines {
    fn new(w: usize, h: usize, depth: u8, color: u8, interlace: u8) -> Result<Self, String> {
        let bits = match (color, depth) {
            (0, 1|2|4|8|16) | (3, 1|2|4|8) => depth as usize,
            (2, 8|16) => 3 * depth as usize,
            (4, 8|16) => 2 * depth as usize,
            (6, 8|16) => 4 * depth as usize,
            _ => return Err("PNG invalid source color/depth".into()),
        };
        let mut passes = [(0, 0); 7];
        let mut pass_count = 0usize;
        let mut add_pass = |x:usize,y:usize,dx:usize,dy:usize| -> Result<(),String> {
            if w <= x || h <= y { return Ok(()) }
            let cols = (w-x).div_ceil(dx);
            let rows = (h-y).div_ceil(dy);
            let row = cols.checked_mul(bits).ok_or("PNG source row overflow")?
                .div_ceil(8).checked_add(1).ok_or("PNG source row overflow")?;
            passes[pass_count] = (row, rows);
            pass_count += 1;
            Ok(())
        };
        match interlace {
            0 => add_pass(0,0,1,1)?,
            1 => for (x,y,dx,dy) in [(0,0,8,8),(4,0,8,8),(0,4,4,8),(2,0,4,4),(0,2,2,4),(1,0,2,2),(0,1,1,2)] {
                add_pass(x,y,dx,dy)?;
            },
            _ => return Err("PNG invalid interlace method".into()),
        }
        // Each pixel occurs once in the passes, at most eight source bytes per
        // pixel, plus row rounding/filter bytes. Bounds on IHDR dimensions
        // and pixels are checked by the caller before entering this code.
        Ok(Self { passes, pass: 0, row_left: 0 })
    }

    fn consume(&mut self, mut bytes: &[u8]) -> Result<(), String> {
        while !bytes.is_empty() {
            if self.row_left == 0 {
                while self.pass < 7 && self.passes[self.pass].1 == 0 {
                    self.pass += 1;
                }
                if self.pass == 7 {
                    return Err("PNG IDAT has excess inflated scanline bytes".into());
                }
                if bytes[0] > 4 {
                    return Err("PNG IDAT invalid scanline filter".into());
                }
                self.row_left = self.passes[self.pass].0;
                self.passes[self.pass].1 -= 1;
            }
            let n = self.row_left.min(bytes.len());
            self.row_left -= n;
            bytes = &bytes[n..];
        }
        Ok(())
    }

    fn complete(&self) -> bool {
        self.row_left == 0 && self.passes.iter().all(|p| p.1 == 0)
    }
}

struct PngIdatStream {
    inflater: flate2::Decompress,
    rows: PngScanlines,
    ended: bool,
}

impl PngIdatStream {
    fn push(&mut self, mut input: &[u8], scratch: &mut [u8]) -> Result<(), String> {
        use flate2::{FlushDecompress, Status};
        if self.ended {
            return if input.is_empty() { Ok(()) } else { Err("PNG IDAT trailing compressed bytes or second zlib stream".into()) };
        }
        // A full output buffer may leave output pending even after all input
        // in this chunk was consumed. Drain that output before the next IDAT.
        loop {
            let (before_in,before_out)=(self.inflater.total_in(),self.inflater.total_out());
            let status=self.inflater.decompress(input,scratch,FlushDecompress::None)
                .map_err(|e|format!("PNG IDAT zlib stream: {e}"))?;
            let used=(self.inflater.total_in()-before_in) as usize;
            let made=(self.inflater.total_out()-before_out) as usize;
            self.rows.consume(&scratch[..made])?;
            input=&input[used..];
            if status==Status::StreamEnd {
                self.ended=true;
                if !input.is_empty() { return Err("PNG IDAT trailing compressed bytes or second zlib stream".into()) }
                if !self.rows.complete() { return Err("PNG IDAT truncated inflated scanlines".into()) }
                return Ok(());
            }
            if used==0 && made==0 {
                return if input.is_empty() { Ok(()) } else { Err("PNG IDAT zlib stream made no progress".into()) };
            }
            if input.is_empty() && made<scratch.len() {
                return Ok(());
            }
        }
    }

    fn finish(&self) -> Result<(), String> {
        // StreamEnd attests the final Adler32 as well as DEFLATE termination.
        // No synthetic trailing data or inferred completion is permitted.
        if !self.ended { return Err("PNG IDAT incomplete zlib stream/checksum".into()) }
        if !self.rows.complete() { return Err("PNG IDAT incomplete scanlines".into()) }
        Ok(())
    }
}

fn decode_png_checked(bytes:&[u8])->Result<(Vec<u8>,png::OutputInfo),String>{
    // Same bounds and strict frame/end contract as the shared PNG preview.
    if bytes.len()>MAX_IMAGE_BYTES {return Err("PNG encoded-byte limit".into())}
    if bytes.len()<33 || !bytes.starts_with(&PNG_SIG) || &bytes[8..16]!=b"\0\0\0\x0dIHDR" {
        return Err("PNG signature or first IHDR invalid".into())
    }
    let w=u32::from_be_bytes(bytes[16..20].try_into().unwrap());
    let h=u32::from_be_bytes(bytes[20..24].try_into().unwrap());
    if w==0||h==0||w>16384||h>16384{return Err("PNG dimension limit".into())}
    let pixels=(w as usize).checked_mul(h as usize).ok_or("PNG pixel overflow")?;
    if pixels>MAX_PNG_PIXELS{return Err("PNG decoded pixel/byte limit".into())}
    if bytes[26]!=0 || bytes[27]!=0 {return Err("PNG invalid compression or filter method".into())}
    let rows=PngScanlines::new(w as usize,h as usize,bytes[24],bytes[25],bytes[28])?;
    let mut stream=PngIdatStream{inflater:flate2::Decompress::new(true),rows,ended:false};
    let mut scratch=[0u8;64<<10];
    let mut at=8usize;let mut end_seen=false;
    let mut idat_seen=false;let mut idat_closed=false;
    while at<bytes.len(){
        let head=bytes.get(at..at.checked_add(8).ok_or("PNG chunk offset overflow")?).ok_or("PNG chunk truncated")?;
        let len=u32::from_be_bytes(head[..4].try_into().unwrap()) as usize;
        let kind=&head[4..];
        let end=at.checked_add(12).and_then(|v|v.checked_add(len)).ok_or("PNG chunk length overflow")?;
        if end>bytes.len(){return Err("PNG chunk truncated".into())}
        if [b"acTL",b"fcTL",b"fdAT"].iter().any(|k|kind==k.as_slice()){
            return Err("animated PNG texture unsupported".into())
        }
        if kind==b"IDAT" {
            if idat_closed{return Err("PNG nonconsecutive IDAT chunks".into())}
            idat_seen=true;
            stream.push(&bytes[at+8..end-4],&mut scratch)?;
        } else if idat_seen {
            idat_closed=true;
        }
        if kind==b"IEND" {
            if len!=0||end!=bytes.len(){return Err("PNG trailing bytes or malformed IEND".into())}
            end_seen=true;break
        }
        at=end;
    }
    if !end_seen{return Err("PNG missing IEND".into())}
    if !idat_seen{return Err("PNG missing IDAT".into())}
    stream.finish()?;
    let mut opts=png::DecodeOptions::default();
    opts.set_ignore_checksums(false);
    opts.set_skip_ancillary_crc_failures(false);
    opts.set_ignore_text_chunk(true);
    opts.set_ignore_iccp_chunk(true);
    let mut decoder=png::Decoder::new_with_options(std::io::Cursor::new(bytes),opts);
    decoder.set_limits(png::Limits{bytes:128<<20});
    decoder.set_transformations(png::Transformations::EXPAND|png::Transformations::STRIP_16);
    let mut reader=decoder.read_info().map_err(|e|format!("PNG header: {e}"))?;
    if reader.info().size()!=(w,h)||reader.info().animation_control.is_some(){
        return Err("PNG header mismatch or animation".into())
    }
    let (color,depth)=reader.output_color_type();
    if depth!=png::BitDepth::Eight||color==png::ColorType::Indexed{return Err("PNG normalized format invalid".into())}
    let count=pixels.checked_mul(color.samples()).ok_or("PNG normalized byte overflow")?;
    if reader.output_buffer_size()!=Some(count)||count>256<<20{return Err("PNG normalized byte count mismatch".into())}
    let mut buf=Vec::new();
    buf.try_reserve_exact(count).map_err(|_|"PNG pixel allocation refused")?;
    buf.resize(count,0);
    let info=reader.next_frame(&mut buf).map_err(|e|format!("PNG frame: {e}"))?;
    if info.width!=w||info.height!=h||info.color_type!=color||info.bit_depth!=depth||info.buffer_size()!=count{
        return Err("PNG decoded format mismatch".into())
    }
    reader.finish().map_err(|e|format!("PNG end: {e}"))?;
    Ok((buf,info))
}

/// Verify a complete static PNG with the bounded QA decoder and return its
/// decoded dimensions. Temporary pixels are released; callers cannot accept
/// a header alone or bypass the decoder's framing, integrity and size checks.
pub fn checked_png_dimensions(bytes: &[u8]) -> Result<(u32, u32), String> {
    decode_png_checked(bytes).map(|(_pixels, info)| (info.width, info.height))
}

/// Width, height and channels of a JPEG whose markers are whole from start to end. The picture
/// itself is not decoded; `decode_jpeg_checked` does that.
pub fn jpeg_frame(bytes:&[u8])->Result<(u32,u32,u8),String>{
    if bytes.len()<4||!bytes.starts_with(&[0xff,0xd8]){return Err("JPEG missing SOI signature".into())}
    let mut at=2usize;let mut frame=None;let mut scanned=false;let mut in_scan=false;
    let mut scan_data=false;
    while at<bytes.len(){
        if in_scan {
            while at<bytes.len()&&bytes[at]!=0xff {scan_data=true;at+=1}
            if at==bytes.len(){break}
        } else if bytes[at]!=0xff {return Err("JPEG expected marker".into())}
        while at<bytes.len()&&bytes[at]==0xff{at+=1}
        let marker=*bytes.get(at).ok_or("JPEG truncated marker")?;at+=1;
        if in_scan && marker==0x00 {scan_data=true;continue}
        if in_scan && (0xd0..=0xd7).contains(&marker){continue}
        let was_scan=in_scan;
        if in_scan && marker==0x01 {continue}
        if in_scan {
            if !scan_data{return Err("JPEG empty scan data".into())}
            in_scan=false;
        }
        if marker==0xd9{
            let Some(size)=frame.filter(|_|scanned&&at==bytes.len()) else {return Err("JPEG missing frame/scan or trailing bytes".into())};
            return Ok(size)
        }
        if marker==0xd8||marker==0x00||(0xd0..=0xd7).contains(&marker){return Err("JPEG unexpected marker".into())}
        if marker==0x01 {continue} // TEM standalone marker
        let len_bytes=bytes.get(at..at.checked_add(2).ok_or("JPEG offset overflow")?).ok_or("JPEG missing segment length")?;
        let len=u16::from_be_bytes(len_bytes.try_into().unwrap()) as usize;
        let end=at.checked_add(len).ok_or("JPEG segment overflow")?;
        if len<2||end>bytes.len(){return Err("JPEG invalid segment length".into())}
        let body=&bytes[at+2..end];
        if matches!(marker,0xc0|0xc1|0xc2|0xc3|0xc5|0xc6|0xc7|0xc9|0xca|0xcb|0xcd|0xce|0xcf){
            if body.len()<6{ return Err("JPEG truncated frame".into()) }
            let count=body[5] as usize;
            let width=u16::from_be_bytes([body[3],body[4]]);
            // Height zero is legal with a later DNL marker, which gives it.
            if count==0||body.len()!=6+3*count||width==0{return Err("JPEG invalid frame".into())}
            let height=u16::from_be_bytes([body[1],body[2]]);
            frame=Some((u32::from(width),u32::from(height),body[5]));
        }
        if marker==0xda{
            let count=*body.first().ok_or("JPEG missing scan header")? as usize;
            if frame.is_none()||count==0||body.len()!=4+2*count{return Err("JPEG invalid scan header".into())}
            scanned=true;in_scan=true;scan_data=false;
        }
        if marker==0xdc && was_scan {
            if body.len()!=2 || body==[0,0]{return Err("JPEG invalid DNL".into())}
            if let Some((_,h,_))=&mut frame {if *h==0 {*h=u32::from(u16::from_be_bytes([body[0],body[1]]));}}
            in_scan=true;
        }
        at=end;
    }
    Err("JPEG missing EOI".into())
}

/// Every pixel of a JPEG as RGB. Strict: damaged or missing picture data is an error, not grey.
fn decode_jpeg_checked(bytes:&[u8])->Result<(Vec<u8>,png::OutputInfo),String>{
    use zune_jpeg::zune_core::{bytestream::ZCursor,colorspace::ColorSpace,options::DecoderOptions};
    if bytes.len()>MAX_IMAGE_BYTES {return Err("JPEG encoded-byte limit".into())}
    let (w,h,_)=jpeg_frame(bytes)?;
    if w==0||h==0||w>16384||h>16384{return Err("JPEG dimension limit".into())}
    if w as usize*h as usize>MAX_PNG_PIXELS{return Err("JPEG decoded pixel limit".into())}
    let opts=DecoderOptions::default().set_strict_mode(true).set_max_width(16384).set_max_height(16384)
        .jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder=zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes),opts);
    let buf=decoder.decode().map_err(|e|format!("JPEG pixels: {e:?}"))?;
    let line=w as usize*3;
    if decoder.dimensions()!=Some((w as usize,h as usize))||buf.len()!=line*h as usize{
        return Err("JPEG decoded size mismatch".into())
    }
    Ok((buf,png::OutputInfo{width:w,height:h,color_type:png::ColorType::Rgb,bit_depth:png::BitDepth::Eight,line_size:line}))
}

fn image_signature(bytes:&[u8])->Option<&'static str>{
    if bytes.starts_with(&PNG_SIG){Some("image/png")}
    else if bytes.starts_with(&KTX2_SIG){Some("image/ktx2")}
    else if bytes.starts_with(&[0xff,0xd8]){Some("image/jpeg")}
    else{None}
}

fn ktx_fixed_format(vk:u32,model:u8)->Option<(u64,u64,u64,u8,Option<bool>)>{
    // VkFormat codes from the KTX2/Vulkan format table, block dimensions,
    // bytes per block, expected DFD model and transfer function.
    match vk {
        37|43|44|50=>Some((1,1,4,1,Some(vk==43||vk==50))),
        131..=134=>Some((4,4,8,128,Some(vk==132||vk==134))),
        135|136=>Some((4,4,16,129,Some(vk==136))),
        137|138=>Some((4,4,16,130,Some(vk==138))),
        139|140=>Some((4,4,8,131,Some(false))),
        141|142=>Some((4,4,16,132,Some(false))),
        143|144=>Some((4,4,16,133,Some(false))),
        145|146=>Some((4,4,16,134,Some(vk==146))),
        0 if model==166=>Some((4,4,16,166,None)), // UASTC length only, not transcoded
        _=>None,
    }
}

fn verify_compressed_level(payload:&[u8],scheme:u32,expected:u64,bc7:bool)->Result<(),String>{
    use std::io::{Cursor,Read};
    fn drain<R:Read>(read:&mut R,expected:u64,bc7:bool)->Result<(),String>{
        let mut scratch=[0u8;65536];let mut total=0u64;
        loop{
            let cap=(expected-total).saturating_add(1).min(scratch.len() as u64) as usize;
            let n=read.read(&mut scratch[..cap]).map_err(|e|format!("KTX2 decompression: {e}"))?;
            if n==0{break}
            if n as u64>expected-total{return Err("KTX2 decoded level overrun".into())}
            if bc7 {
                let start=((16-total%16)%16) as usize;
                if scratch[start.min(n)..n].iter().step_by(16).any(|b|*b==0){
                    return Err("KTX2 BC7 block has no valid mode bit".into())
                }
            }
            total+=n as u64;
        }
        if total!=expected{return Err(format!("KTX2 decoded level {total} bytes != {expected}"))}
        Ok(())
    }
    match scheme {
        2=>{
            let mut d=zstd::stream::read::Decoder::with_buffer(Cursor::new(payload))
                .map_err(|e|format!("KTX2 Zstd decoder: {e}"))?.single_frame();
            d.window_log_max(27).map_err(|e|format!("KTX2 Zstd window limit: {e}"))?;
            drain(&mut d,expected,bc7)?;
            if d.finish().position()!=payload.len() as u64{return Err("KTX2 Zstd trailing bytes".into())}
        },
        3=>{
            let mut d=flate2::bufread::ZlibDecoder::new(Cursor::new(payload));
            drain(&mut d,expected,bc7)?;
            if d.total_in()!=payload.len() as u64{return Err("KTX2 zlib trailing bytes".into())}
        },
        _=>return Err("KTX2 unsupported compressed scheme".into()),
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
struct ParsedKtx2Info {
    width: u32,
    height: u32,
    level_count: u32,
    is_srgb: Option<bool>,
    fully_verified: bool,
}

fn parse_ktx2_header_and_dfd(bytes: &[u8]) -> Result<ParsedKtx2Info, String> {
    if bytes.len() < 80 {
        return Err(format!("KTX2 smaller than 80-byte header ({} bytes)", bytes.len()));
    }
    if bytes[0..12] != KTX2_SIG {
        return Err("invalid KTX2 magic identifier".to_string());
    }
    let u32_at = |off: usize| -> u32 {
        u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap())
    };
    let u64_at = |off: usize| -> u64 {
        u64::from_le_bytes(bytes[off..off + 8].try_into().unwrap())
    };

    let vk_format = u32_at(12);
    let type_size = u32_at(16);
    let width = u32_at(20);
    let height = u32_at(24);
    let depth = u32_at(28);
    let layers = u32_at(32);
    let faces = u32_at(36);
    let level_count = u32_at(40);
    let supercompression = u32_at(44);
    let dfd_off = u32_at(48) as usize;
    let dfd_len = u32_at(52) as usize;
    let kvd_off = u32_at(56) as usize;
    let kvd_len = u32_at(60) as usize;
    let sgd_off = usize::try_from(u64_at(64)).map_err(|_| "KTX2 SGD offset overflow")?;
    let sgd_len = usize::try_from(u64_at(72)).map_err(|_| "KTX2 SGD length overflow")?;

    if width == 0 || height == 0 {
        return Err(format!("KTX2 has zero dimensions ({width}x{height})"));
    }
    if faces != 1 && faces != 6 {
        return Err("KTX2 faceCount must be 1 or 6".to_string());
    }
    if type_size==0 {return Err("KTX2 zero typeSize".into())}
    if level_count == 0 {
        return Err("KTX2 levelCount must be >= 1".to_string());
    }
    let max_levels=32-width.max(height).max(depth).leading_zeros();
    if level_count>max_levels{return Err("KTX2 excessive levelCount for dimensions".into())}
    let level_table_end = 80usize
        .checked_add((level_count as usize).saturating_mul(24))
        .ok_or_else(|| "KTX2 level index overflow".to_string())?;
    if level_table_end > bytes.len() {
        return Err(format!(
            "KTX2 level index ({level_table_end} bytes) exceeds file size {}",
            bytes.len()
        ));
    }

    let mut ranges=vec![(0u64,level_table_end as u64)];
    for li in 0..(level_count as usize) {
        let base = 80 + li * 24;
        let lvl_off = u64_at(base);
        let lvl_len = u64_at(base + 8);
        let uncomp_len = u64_at(base + 16);
        if lvl_len == 0 {
            return Err(format!("KTX2 mip level {li} has empty byteLength"));
        }
        let end = lvl_off
            .checked_add(lvl_len)
            .ok_or_else(|| format!("KTX2 mip level {li} offset overflow"))?;
        if end > bytes.len() as u64 {
            return Err(format!(
                "KTX2 mip level {li} range {lvl_off}..{end} exceeds file size {}",
                bytes.len()
            ));
        }
        ranges.push((lvl_off,end));
        if supercompression != 1 && uncomp_len == 0 {
            return Err(format!(
                "KTX2 mip level {li} has zero uncompressedByteLength"
            ));
        }
    }

    if dfd_len < 28
        || dfd_off
            .checked_add(dfd_len)
            .is_none_or(|e| e > bytes.len())
    {
        return Err(format!(
            "KTX2 DFD range {dfd_off}..+{dfd_len} invalid for size {}",
            bytes.len()
        ));
    }
    let dfd_total_size = u32_at(dfd_off) as usize;
    if dfd_total_size != dfd_len {
        return Err(format!(
            "KTX2 DFD totalSize {dfd_total_size} != dfdByteLength {dfd_len}"
        ));
    }
    let dfd_version = u16::from_le_bytes([bytes[dfd_off + 8], bytes[dfd_off + 9]]);
    if dfd_version != 2 {
        return Err(format!("KTX2 DFD version {dfd_version} != 2"));
    }
    let transfer_function = bytes[dfd_off + 14];

    if kvd_len > 0
        && kvd_off
            .checked_add(kvd_len)
            .is_none_or(|e| e > bytes.len())
    {
        return Err("KTX2 KVD range exceeds file size".to_string());
    }
    if sgd_len > 0
        && sgd_off
            .checked_add(sgd_len)
            .is_none_or(|e| e > bytes.len())
    {
        return Err("KTX2 SGD range exceeds file size".to_string());
    }

    // Exclude offsets overlapping header/index, metadata, or another mip.
    ranges.push((dfd_off as u64,(dfd_off+dfd_len) as u64));
    if kvd_len>0 {ranges.push((kvd_off as u64,(kvd_off+kvd_len) as u64));}
    if sgd_len>0 {ranges.push((sgd_off as u64,(sgd_off+sgd_len) as u64));}
    ranges.sort_unstable();
    if ranges.windows(2).any(|p|p[0].1>p[1].0) {return Err("KTX2 level/metadata ranges overlap".into())}
    let block_len=u16::from_le_bytes([bytes[dfd_off+10],bytes[dfd_off+11]]) as usize;
    if block_len<24||block_len>dfd_len-4{return Err("KTX2 DFD basic block size invalid".into())}
    let model=bytes[dfd_off+12];
    let flat=depth==0&&layers==0&&faces==1;
    let format=ktx_fixed_format(vk_format,model);
    let mut fully_verified=flat&&format.is_some()&&vk_format!=0&&supercompression!=1&&supercompression<=3;
    if flat {
        if let Some((bw,bh,block_bytes,expected_model,srgb))=format {
            // Known format dimensions imply exact uncompressed level size.
            // Validate this before any decompress allocation or claimed size.
            for li in 0..level_count as usize {
                let w=(width>>li).max(1) as u64;
                let h=(height>>li).max(1) as u64;
                let expected=w.div_ceil(bw).checked_mul(h.div_ceil(bh)).and_then(|n|n.checked_mul(block_bytes))
                    .ok_or("KTX2 expected mip byte length overflow")?;
                let base=80+li*24;
                let off=u64_at(base) as usize;let len=u64_at(base+8) as usize;
                let uncomp=u64_at(base+16);
                if supercompression!=1&&uncomp!=expected {
                    return Err(format!("KTX2 mip {li} uncompressedByteLength {uncomp} != required {expected}"));
                }
                if supercompression==0 {
                    if len as u64!=expected{return Err(format!("KTX2 mip {li} byteLength {len} != required {expected}"))}
                    if matches!(vk_format,145|146)&&bytes[off..off+len].iter().step_by(16).any(|b|*b==0){
                        return Err(format!("KTX2 mip {li} BC7 block has no valid mode bit"))
                    }
                } else if supercompression==2||supercompression==3 {
                    if expected>MAX_LEVEL_BYTES {fully_verified=false;continue}
                    verify_compressed_level(&bytes[off..off+len],supercompression,expected,matches!(vk_format,145|146))?;
                } else {fully_verified=false;}
            }
            if type_size!=1||model!=expected_model||bytes[dfd_off+16] as u64+1!=bw
                ||bytes[dfd_off+17] as u64+1!=bh||bytes[dfd_off+18]!=0||bytes[dfd_off+19]!=0
                ||bytes[dfd_off+20] as u64!=block_bytes {
                return Err("KTX2 DFD block/model/typeSize inconsistent with format".into())
            }
            if let Some(srgb)=srgb {
                if transfer_function!=if srgb{2}else{1}{return Err("KTX2 DFD transfer function inconsistent with format".into())}
            }
        }
    }
    if supercompression==1&&sgd_len==0{return Err("KTX2 BasisLZ missing global data".into())}
    let is_srgb = match vk_format {
        43 | 50 | 132 | 134 | 136 | 138 | 146 => Some(true),
        37 | 44 | 131 | 133 | 135 | 137 | 141 | 143 | 145 => Some(false),
        _ => match transfer_function {
            2 => Some(true),
            1 => Some(false),
            _ => None,
        },
    };

    Ok(ParsedKtx2Info {
        width,
        height,
        level_count,
        is_srgb,
        fully_verified,
    })
}

#[derive(Debug, Clone)]
pub struct DecodedImageInfo {
    pub orig_width: u32,
    pub orig_height: u32,
    pub thumb_width: u32,
    pub thumb_height: u32,
    pub has_alpha: bool,
    /// Downsampled RGBA8 pixels (length = thumb_width * thumb_height * 4).
    pub thumb_rgba: Vec<u8>,
}

fn downsample_to_thumb_rgba(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    color_type: png::ColorType,
) -> (u32, u32, bool, Vec<u8>) {
    let max_dim = 512u32;
    let tw = src_w.min(max_dim).max(1);
    let th = src_h.min(max_dim).max(1);
    let has_alpha = matches!(
        color_type,
        png::ColorType::Rgba | png::ColorType::GrayscaleAlpha
    );
    let mut out = vec![0u8; (tw * th * 4) as usize];
    if src_w == 0 || src_h == 0 || src.is_empty() {
        return (tw, th, has_alpha, out);
    }
    for ty in 0..th {
        let sy = ((ty as u64 * src_h as u64) / th as u64) as usize;
        for tx in 0..tw {
            let sx = ((tx as u64 * src_w as u64) / tw as u64) as usize;
            let si = sy * src_w as usize + sx;
            let di = ((ty * tw + tx) * 4) as usize;
            match color_type {
                png::ColorType::Rgba => {
                    let b = si * 4;
                    if b + 3 < src.len() {
                        out[di..di + 4].copy_from_slice(&src[b..b + 4]);
                    }
                }
                png::ColorType::Rgb => {
                    let b = si * 3;
                    if b + 2 < src.len() {
                        out[di] = src[b];
                        out[di + 1] = src[b + 1];
                        out[di + 2] = src[b + 2];
                        out[di + 3] = 255;
                    }
                }
                png::ColorType::GrayscaleAlpha => {
                    let b = si * 2;
                    if b + 1 < src.len() {
                        let g = src[b];
                        out[di] = g;
                        out[di + 1] = g;
                        out[di + 2] = g;
                        out[di + 3] = src[b + 1];
                    }
                }
                png::ColorType::Grayscale => {
                    if si < src.len() {
                        let g = src[si];
                        out[di] = g;
                        out[di + 1] = g;
                        out[di + 2] = g;
                        out[di + 3] = 255;
                    }
                }
                _ => {
                    out[di + 3] = 255;
                }
            }
        }
    }
    (tw, th, has_alpha, out)
}

/// What reading one image gave, until it is added to the receipt.
#[derive(Default)]
struct ImageSeen {
    findings: Vec<(Severity, &'static str, String, String)>,
    unverified: bool,
    npot_texture_count: usize,
    decoded_png_count: usize,
    ktx2: usize,
    decoded: Option<DecodedImageInfo>,
}

impl ImageSeen {
    fn add_finding(&mut self, severity: Severity, code: &'static str, subject: &str, message: impl Into<String>) {
        self.findings.push((severity, code, subject.to_string(), message.into()));
    }
}

pub fn analyze_textures_and_images(
    parsed: &ParsedGlb<'_>,
    intent: Option<&IntentSpec>,
    receipt: &mut QaReceipt,
    w2: &mut Wave2QaMetrics,
) -> Vec<Option<DecodedImageInfo>> {
    inspect_images(parsed, intent, receipt, w2, true)
}

/// Always validate the complete image, including normal-map pixels. Only the
/// UV analysis consumes thumbnails, which can cost a MiB per texture.
pub(crate) fn inspect_images(
    parsed: &ParsedGlb<'_>,
    intent: Option<&IntentSpec>,
    receipt: &mut QaReceipt,
    w2: &mut Wave2QaMetrics,
    thumbnails: bool,
) -> Vec<Option<DecodedImageInfo>> {
    let root = &parsed.root;
    w2.image_count = root.images.len();
    w2.texture_count = root.textures.len();
    w2.sampler_count = root.samplers.len();
    let mut decoded_images: Vec<Option<DecodedImageInfo>> = vec![None; root.images.len()];

    let mut normal_image_indices: HashSet<usize> = HashSet::new();
    let mut color_image_indices: HashSet<usize> = HashSet::new();
    let mut data_image_indices: HashSet<usize> = HashSet::new();
    for (mi, mat) in root.materials.iter().enumerate() {
        let mname = mat.name.clone().unwrap_or_else(|| format!("material[{mi}]"));
        if material_has_any_texture(mat) {
            w2.textured_material_count += 1;
        }
        if let Some(ref nt) = mat.normal_texture {
            if let Some(img_idx) = resolve_tex_image(parsed, nt.index) {
                normal_image_indices.insert(img_idx);
                data_image_indices.insert(img_idx);
            }
        }
        if let Some(ref ot) = mat.occlusion_texture {
            if let Some(img_idx) = resolve_tex_image(parsed, ot.index) {
                data_image_indices.insert(img_idx);
            }
        }
        if let Some(ref et) = mat.emissive_texture {
            if let Some(img_idx) = resolve_tex_image(parsed, et.index) {
                color_image_indices.insert(img_idx);
            }
        }
        if let Some(ref pbr) = mat.pbr_metallic_roughness {
            if let Some(ref bct) = pbr.base_color_texture {
                if let Some(img_idx) = resolve_tex_image(parsed, bct.index) {
                    color_image_indices.insert(img_idx);
                }
            }
            if let Some(ref mrt) = pbr.metallic_roughness_texture {
                if let Some(img_idx) = resolve_tex_image(parsed, mrt.index) {
                    data_image_indices.insert(img_idx);
                }
            }
            if let (Some(ref bct), Some(ref mrt)) =
                (&pbr.base_color_texture, &pbr.metallic_roughness_texture)
            {
                let img_a = resolve_tex_image(parsed, bct.index);
                let img_b = resolve_tex_image(parsed, mrt.index);
                if bct.index == mrt.index || (img_a.is_some() && img_a == img_b) {
                    receipt.add_finding(
                        Severity::Fail,
                        "ALIASED_COLOR_ORM_IMAGE",
                        &mname,
                        "baseColorTexture and metallicRoughnessTexture must not reference the same image",
                    );
                }
            }
            if let (Some(ref bct), Some(ref ot)) = (&pbr.base_color_texture, &mat.occlusion_texture)
            {
                let img_a = resolve_tex_image(parsed, bct.index);
                let img_b = resolve_tex_image(parsed, ot.index);
                if bct.index == ot.index || (img_a.is_some() && img_a == img_b) {
                    receipt.add_finding(
                        Severity::Fail,
                        "ALIASED_COLOR_ORM_IMAGE",
                        &mname,
                        "baseColorTexture and occlusionTexture must not reference the same image",
                    );
                }
            }
        }
    }

    if intent.is_some_and(|i| i.require_textures)
        && (root.images.is_empty() || root.textures.is_empty() || w2.textured_material_count == 0)
    {
        receipt.add_finding(
            Severity::Fail,
            "MISSING_REQUIRED_TEXTURES",
            "textures",
            "IntentSpec requires textures, but GLB contains no textured materials/images",
        );
    }

    // Unpacking pictures is nearly all the work here, so they are read side by side. What each one
    // gives is added in the order of the file, which keeps the findings and their numbers the same.
    let read = |(ii, img): (usize, &_)| {
        let img: &GltfImage = img;
        let mut seen = ImageSeen::default();
        let subject = img.name.clone().unwrap_or_else(|| format!("image[{ii}]"));
        // Guard encoded input before cloning bufferView or decoding data URI.
        let too_big=img.buffer_view.and_then(|i|root.buffer_views.get(i))
            .is_some_and(|v|v.byte_length>MAX_IMAGE_BYTES)
            || img.uri.as_ref().is_some_and(|u|u.len()>MAX_IMAGE_BYTES.div_ceil(3)*4+256);
        if too_big {
            seen.add_finding(Severity::Fail,"IMAGE_RESOURCE_LIMIT",&subject,"embedded image exceeds encoded byte budget");
            return seen;
        }
        let bytes=match image_bytes(parsed,ii){
            Ok(b)=>b,Err(e)=>{seen.add_finding(Severity::Fail,"PNG_DECODE_ERROR",&subject,e);return seen}
        };
        if bytes.len()>MAX_IMAGE_BYTES {
            seen.add_finding(Severity::Fail,"IMAGE_RESOURCE_LIMIT",&subject,"embedded image exceeds encoded byte budget");
            return seen;
        }
        let uri_mime=img.uri.as_deref().and_then(|u|u.strip_prefix("data:"))
            .and_then(|m|m.split_once(';').map(|(m,_)|m)).filter(|m|!m.is_empty());
        let declared=img.mime_type.as_deref().or(uri_mime);
        let detected=image_signature(&bytes);
        if img.mime_type.as_deref().zip(uri_mime).is_some_and(|(a,b)|a!=b)
            || declared.zip(detected).is_some_and(|(a,b)|a!=b) {
            seen.add_finding(Severity::Fail,"IMAGE_MIME_MISMATCH",&subject,"declared image MIME differs from content or data URI");
            return seen;
        }
        let mime=declared.or(detected);
        let is_ktx2=mime==Some("image/ktx2");
        if is_ktx2 {
            match parse_ktx2_header_and_dfd(&bytes) {
                Ok(info) => {
                    seen.ktx2 += 1;
                    if !info.fully_verified {
                        seen.unverified = true;
                        seen.add_finding(Severity::Review,"KTX2_PAYLOAD_UNVERIFIED",&subject,
                            "KTX2 format, topology, compression or resource scope not completely verified");
                    }
                    seen.decoded = thumbnails.then(|| DecodedImageInfo {
                        orig_width: info.width,
                        orig_height: info.height,
                        thumb_width: info.width.min(512).max(1),
                        thumb_height: info.height.min(512).max(1),
                        has_alpha: false,
                        thumb_rgba: Vec::new(),
                    });
                    if !info.width.is_power_of_two() || !info.height.is_power_of_two() {
                        seen.npot_texture_count += 1;
                        seen.add_finding(
                            Severity::Review,
                            "NPOT_TEXTURE",
                            &subject,
                            format!(
                                "embedded KTX2 dimensions {}x{} are not power-of-two",
                                info.width, info.height
                            ),
                        );
                    }
                    if (info.width > 4 || info.height > 4) && info.level_count <= 1 {
                        seen.add_finding(
                            Severity::Fail,
                            "KTX2_MISSING_MIPMAPS",
                            &subject,
                            format!(
                                "KTX2 {}x{} has only {} mip level(s)",
                                info.width, info.height, info.level_count
                            ),
                        );
                    }
                    if let Some(srgb) = info.is_srgb {
                        if color_image_indices.contains(&ii) && !srgb {
                            seen.add_finding(
                                Severity::Fail,
                                "KTX2_COLORSPACE_MISMATCH",
                                &subject,
                                "color texture is stored as linear KTX2 instead of sRGB",
                            );
                        } else if data_image_indices.contains(&ii)
                            && !color_image_indices.contains(&ii)
                            && srgb
                        {
                            seen.add_finding(
                                Severity::Fail,
                                "KTX2_COLORSPACE_MISMATCH",
                                &subject,
                                "data/normal texture is stored as sRGB KTX2 instead of linear",
                            );
                        }
                    }
                }
                Err(e) => {
                    seen.add_finding(Severity::Fail, "KTX2_PARSE_ERROR", &subject, e);
                }
            }
            return seen;
        }

        let jpeg=mime==Some("image/jpeg");
        if !jpeg && mime!=Some("image/png") {
            if mime.is_none(){
                seen.add_finding(Severity::Fail,"IMAGE_FORMAT_UNKNOWN",&subject,"embedded image has no recognized format");
            }else{
                seen.unverified = true;
                seen.add_finding(Severity::Review,"IMAGE_FORMAT_UNVERIFIED",&subject,
                    format!("unsupported image MIME {:?}",mime.unwrap()));
            }
            return seen;
        }
        let (buf,out_info)=match if jpeg {decode_jpeg_checked(&bytes)} else {decode_png_checked(&bytes)} {
            Ok(v)=>v,
            Err(e)=>{seen.add_finding(Severity::Fail,if jpeg {"JPEG_DECODE_ERROR"} else {"PNG_DECODE_ERROR"},&subject,e);return seen}
        };
        if !jpeg {seen.decoded_png_count += 1}

        if thumbnails {
            let pixels = &buf[..out_info.buffer_size()];
            let (tw, th, has_alpha, thumb_rgba) =
                downsample_to_thumb_rgba(pixels, out_info.width, out_info.height, out_info.color_type);
            seen.decoded = Some(DecodedImageInfo {
                orig_width: out_info.width,
                orig_height: out_info.height,
                thumb_width: tw,
                thumb_height: th,
                has_alpha,
                thumb_rgba,
            });
        }

        if out_info.width == 0
            || out_info.height == 0
            || !out_info.width.is_power_of_two()
            || !out_info.height.is_power_of_two()
        {
            seen.npot_texture_count += 1;
            seen.add_finding(
                Severity::Review,
                "NPOT_TEXTURE",
                &subject,
                format!(
                    "embedded {} dimensions {}x{} are not power-of-two",
                    if jpeg {"JPEG"} else {"PNG"},
                    out_info.width, out_info.height
                ),
            );
        }

        if normal_image_indices.contains(&ii) {
            let pixels = &buf[..out_info.buffer_size()];
            let px_count = (out_info.width as usize) * (out_info.height as usize);
            let mean_b = if px_count == 0 {
                0.0
            } else {
                match out_info.color_type {
                    png::ColorType::Rgb => {
                        let sum: u64 = pixels.chunks_exact(3).map(|p| p[2] as u64).sum();
                        (sum as f64) / (px_count as f64 * 255.0)
                    }
                    png::ColorType::Rgba => {
                        let sum: u64 = pixels.chunks_exact(4).map(|p| p[2] as u64).sum();
                        (sum as f64) / (px_count as f64 * 255.0)
                    }
                    _ => 0.0,
                }
            };
            if mean_b <= 0.6 {
                seen.add_finding(
                    Severity::Fail,
                    "INVALID_NORMAL_MAP",
                    &subject,
                    format!("tangent-space normal map mean_B={mean_b:.4} <= 0.6"),
                );
            }
        }
        seen
    };
    let all: Vec<ImageSeen> = root.images.par_iter().enumerate().map(read).collect();
    let mut ktx2_image_count = 0usize;
    for (ii, seen) in all.into_iter().enumerate() {
        for (severity, code, subject, message) in seen.findings {
            receipt.add_finding(severity, code, subject, message);
        }
        receipt.coverage_complete &= !seen.unverified;
        w2.npot_texture_count += seen.npot_texture_count;
        w2.decoded_png_count += seen.decoded_png_count;
        ktx2_image_count += seen.ktx2;
        decoded_images[ii] = seen.decoded;
    }

    if intent.is_some_and(|i| i.require_ktx2) {
        if root.images.is_empty() || ktx2_image_count == 0 || ktx2_image_count != root.images.len() {
            receipt.add_finding(
                Severity::Fail,
                "MISSING_REQUIRED_KTX2",
                "textures",
                format!(
                    "IntentSpec requires KTX2 textures, but only {}/{} images are valid KTX2",
                    ktx2_image_count,
                    root.images.len()
                ),
            );
        }
        let has_basisu_tex = root.textures.iter().any(|t| {
            t.extensions
                .as_ref()
                .and_then(|e| e.khr_texture_basisu.as_ref())
                .is_some()
        });
        if !root.textures.is_empty() && !has_basisu_tex {
            receipt.add_finding(
                Severity::Fail,
                "MISSING_KHR_TEXTURE_BASISU",
                "textures",
                "IntentSpec requires KTX2 textures with KHR_texture_basisu",
            );
        }
    }

    decoded_images
}

/// Rank distinct directed pairs without losing any bits of either u32.
/// With hi > lo, the 2*hi possible keys for hi fill the half-open interval
/// hi*(hi-1)..hi*(hi+1). Consecutive intervals meet without overlapping,
/// even for hi = u32::MAX. The low bit alone records orientation.
#[inline]
fn directed_edge_key(u: u32, v: u32) -> u64 {
    debug_assert_ne!(u, v);
    let lo = u.min(v) as u64;
    let hi = u.max(v) as u64;
    hi * (hi - 1) + 2 * lo + u64::from(u < v)
}

#[derive(Default, Debug, PartialEq, Eq)]
struct EdgeCounts {
    boundary: usize,
    non_manifold: usize,
    bad_winding: usize,
}

fn push_edges(edges: &mut Vec<u64>, [a, b, c]: [u32; 3]) {
    for (u, v) in [(a, b), (b, c), (c, a)] {
        if u != v {
            edges.push(directed_edge_key(u, v));
        }
    }
}

/// Equal undirected keys become one run. Neither the first orientation
/// nor the order of later incidences affects the three reported counts.
fn count_edges(edges: &mut [u64]) -> EdgeCounts {
    edges.sort_unstable();
    let mut counts = EdgeCounts::default();
    for group in edges.chunk_by(|a, b| a >> 1 == b >> 1) {
        match group {
            [_] => counts.boundary += 1,
            [first, second] => counts.bad_winding += usize::from(first == second),
            _ => counts.non_manifold += 1, // chunk_by only emits nonempty groups
        }
    }
    counts
}

#[cfg(test)]
mod exact_edge_incidence_tests {
    use super::*;

    #[test]
    fn grouped_edges_match_every_short_direction_sequence() {
        for n in 0..=10 {
            for bits in 0..(1usize << n) {
                let mut edges = Vec::new();
                for i in 0..n {
                    edges.push(if bits & (1usize << i) != 0 {
                        directed_edge_key(1, 7)
                    } else {
                        directed_edge_key(7, 1)
                    });
                }
                let expected = EdgeCounts {
                    boundary: usize::from(n == 1),
                    bad_winding: usize::from(n == 2 && matches!(bits, 0 | 3)),
                    non_manifold: usize::from(n > 2),
                };
                assert_eq!(count_edges(&mut edges), expected);
            }
        }
    }

    #[test]
    fn high_valence_never_wraps_to_a_boundary() {
        for n in [255, 256, 257, 100_000] {
            let mut edges = vec![directed_edge_key(0, 1); n];
            let counts = count_edges(&mut edges);
            assert_eq!(counts.boundary, 0);
            assert_eq!(counts.non_manifold, 1);
            assert_eq!(counts.bad_winding, 0);
        }
    }

    #[test]
    fn directed_keys_preserve_pair_identity_and_orientation() {
        let ids = [0u32, 1, 2, 65535, 65536, 0x7fffffff, 0x80000000, u32::MAX - 1, u32::MAX];
        let mut seen = HashSet::new();
        for (i, &u) in ids.iter().enumerate() {
            for &v in &ids[i + 1..] {
                let key = directed_edge_key(u, v);
                assert_eq!(key & 1, 1);
                assert_eq!(key ^ 1, directed_edge_key(v, u));
                assert!(seen.insert(key >> 1));
            }
        }
    }

    #[test]
    fn grouped_edges_match_direction_lists_including_collapsed_and_repeated_edges() {
        let mut seed = 989u32;
        let mut next = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed
        };
        for mask in [0, 1, 15, 255, u32::MAX] {
            let mut edges = Vec::new();
            let mut oracle = HashMap::<(u32, u32), Vec<bool>>::new();
            for i in 0..10_000 {
                let tri = match i % 8 {
                    0 => [0, u32::MAX, 1],
                    1 => [u32::MAX, 0, 0],
                    _ => [next() & mask, next() & mask, next() & mask],
                };
                push_edges(&mut edges, tri);
                for j in 0..3 {
                    let (a, b) = (tri[j], tri[(j + 1) % 3]);
                    if a != b {
                        oracle.entry((a.min(b), a.max(b))).or_default().push(a < b);
                    }
                }
            }
            let expected = EdgeCounts {
                boundary: oracle.values().filter(|v| v.len() == 1).count(),
                bad_winding: oracle.values().filter(|v| v.len() == 2 && v[0] == v[1]).count(),
                non_manifold: oracle.values().filter(|v| v.len() > 2).count(),
            };
            assert_eq!(count_edges(&mut edges), expected, "mask {mask}");
        }
    }
}

pub fn analyze_geometry(
    parsed: &ParsedGlb<'_>,
    intent: Option<&IntentSpec>,
    receipt: &mut QaReceipt,
    w2: &mut Wave2QaMetrics,
) -> Vec<DecodedMesh> {
    let root = &parsed.root;
    w2.skin_count = root.skins.len();
    w2.joint_count = root.skins.iter().map(|s| s.joints.len()).sum();

    if intent.is_some_and(|i| i.require_skinning)
        && (root.skins.is_empty() || !root.nodes.iter().any(|n| n.skin.is_some()))
    {
        receipt.add_finding(
            Severity::Fail,
            "MISSING_REQUIRED_SKINNING",
            "skins",
            "IntentSpec requires skinning, but GLB has no bound skins",
        );
    }

    for (si, skin) in root.skins.iter().enumerate() {
        let sname = skin.name.clone().unwrap_or_else(|| format!("skin[{si}]"));
        if skin.joints.is_empty() {
            receipt.add_finding(
                Severity::Fail,
                "SKIN_EMPTY_JOINTS",
                &sname,
                "skin has zero joints",
            );
        }
        if let Some(ibm_acc) = skin.inverse_bind_matrices {
            match read_mat4_f32(parsed, ibm_acc) {
                Ok(ibms) => {
                    if ibms.len() != skin.joints.len() {
                        receipt.add_finding(
                            Severity::Fail,
                            "SKIN_IBM_COUNT_MISMATCH",
                            &sname,
                            format!(
                                "inverseBindMatrices len {} != joints len {}",
                                ibms.len(),
                                skin.joints.len()
                            ),
                        );
                    }
                    for (ji, m) in ibms.iter().enumerate() {
                        let dm = DMat4::from_cols_array(&m.map(|v| v as f64));
                        let det = dm.determinant();
                        if !det.is_finite() || det.abs() <= 1e-10 {
                            receipt.add_finding(
                                Severity::Fail,
                                "SKIN_SINGULAR_IBM",
                                format!("{sname}.joint[{ji}]"),
                                format!("inverseBindMatrix is singular or non-finite (det={det:.3e})"),
                            );
                        }
                    }
                }
                Err(e) => {
                    receipt.add_finding(
                        Severity::Fail,
                        "SKIN_INVALID_IBM_BUFFER",
                        &sname,
                        e,
                    );
                }
            }
        }
    }

    let closed_set: HashSet<&str> = intent
        .map(|i| i.closed_parts.iter().map(|s| s.as_str()).collect())
        .unwrap_or_default();
    let open_set: HashSet<&str> = intent
        .map(|i| i.open_parts.iter().map(|s| s.as_str()).collect())
        .unwrap_or_default();

    // Collect referencing node names, extras & skins per mesh
    let mut mesh_refs: Vec<Vec<(String, Option<bool>)>> = vec![Vec::new(); root.meshes.len()];
    let mut mesh_skin_refs: Vec<Vec<usize>> = vec![Vec::new(); root.meshes.len()];
    for (ni, node) in root.nodes.iter().enumerate() {
        if let Some(mi) = node.mesh {
            if mi < root.meshes.len() {
                let nname = node.name.clone().unwrap_or_else(|| format!("node[{ni}]"));
                mesh_refs[mi].push((nname, extract_reze_closed(&node.extras)));
                if let Some(si) = node.skin {
                    mesh_skin_refs[mi].push(si);
                }
            }
        }
    }

    let mut decoded_meshes = Vec::with_capacity(root.meshes.len());
    let mut seen_digests: HashMap<[u8; 32], String> = HashMap::new();

    for (mi, mesh) in root.meshes.iter().enumerate() {
        let mname = mesh
            .name
            .clone()
            .or_else(|| mesh_refs[mi].first().map(|(n, _)| logical_part_name(n).to_string()))
            .unwrap_or_else(|| format!("mesh[{mi}]"));

        let mut bindings = Sha256::new();
        bindings.update((mesh.primitives.len() as u64).to_le_bytes());
        let mut all_positions: Vec<DVec3> = Vec::new();
        let mut all_triangles: Vec<[u32; 3]> = Vec::new();
        let mut all_joints: Vec<[u16; 4]> = Vec::new();
        let mut all_weights: Vec<[f32; 4]> = Vec::new();
        let mut any_skinned_prim = !mesh_skin_refs[mi].is_empty();
        let mut prim_failed = false;

        if mesh.primitives.is_empty() {
            receipt.add_finding(
                Severity::Fail,
                "EMPTY_MESH",
                &mname,
                "mesh has no primitives",
            );
        }

        for (pi, prim) in mesh.primitives.iter().enumerate() {
            let psubject = format!("{mname}.prim[{pi}]");
            let mode = prim.mode.unwrap_or(4);
            if mode != 4 {
                receipt.add_finding(
                    Severity::Fail,
                    "UNSUPPORTED_PRIMITIVE_MODE",
                    &psubject,
                    format!("expected TRIANGLES mode 4, got {mode}"),
                );
                prim_failed = true;
                continue;
            }

            let Some(&pos_acc) = prim.attributes.get("POSITION") else {
                receipt.add_finding(
                    Severity::Fail,
                    "MISSING_POSITION_ATTRIBUTE",
                    &psubject,
                    "primitive has no POSITION attribute",
                );
                prim_failed = true;
                continue;
            };

            let positions = match read_vec3_f32(parsed, pos_acc) {
                Ok(p) => p,
                Err(e) => {
                    receipt.add_finding(Severity::Fail, "INVALID_POSITION_BUFFER", &psubject, e);
                    prim_failed = true;
                    continue;
                }
            };

            let mut normals_opt: Option<Vec<[f32; 3]>> = None;
            if let Some(&nrm_acc) = prim.attributes.get("NORMAL") {
                match read_vec3_f32(parsed, nrm_acc) {
                    Ok(normals) => {
                        if normals.len() != positions.len() {
                            receipt.add_finding(
                                Severity::Fail,
                                "NORMAL_COUNT_MISMATCH",
                                &psubject,
                                format!("normals {} != positions {}", normals.len(), positions.len()),
                            );
                        } else {
                            let mut bad_normals = 0usize;
                            for n in &normals {
                                let len = ((n[0] as f64).powi(2)
                                    + (n[1] as f64).powi(2)
                                    + (n[2] as f64).powi(2))
                                .sqrt();
                                if !len.is_finite() || (len - 1.0).abs() > 1e-4 {
                                    bad_normals += 1;
                                }
                            }
                            if bad_normals > 0 {
                                receipt.add_finding(
                                    Severity::Fail,
                                    "NON_UNIT_NORMAL",
                                    &psubject,
                                    format!("{bad_normals} vertices violate ||n|-1| <= 1e-4"),
                                );
                            }
                            normals_opt = Some(normals);
                        }
                    }
                    Err(e) => {
                        receipt.add_finding(Severity::Fail, "INVALID_NORMAL_BUFFER", &psubject, e);
                    }
                }
            } else {
                receipt.add_finding(
                    Severity::Review,
                    "MISSING_NORMALS",
                    &psubject,
                    "primitive lacks NORMAL attribute",
                );
            }

            let mat_opt = prim.material.and_then(|m_idx| root.materials.get(m_idx));
            let has_any_tex = mat_opt.is_some_and(material_has_any_texture);
            let has_normal_tex = mat_opt.is_some_and(|m| m.normal_texture.is_some());
            if has_normal_tex {
                w2.normal_mapped_primitives += 1;
            }

            if let Some(&uv_acc) = prim.attributes.get("TEXCOORD_0") {
                match read_vec2_f32(parsed, uv_acc) {
                    Ok(uvs) => {
                        if uvs.len() != positions.len() {
                            receipt.add_finding(
                                Severity::Fail,
                                "UV_COUNT_MISMATCH",
                                &psubject,
                                format!("uvs {} != positions {}", uvs.len(), positions.len()),
                            );
                        } else if has_any_tex {
                            let mut min_u = f32::INFINITY;
                            let mut max_u = f32::NEG_INFINITY;
                            let mut min_v = f32::INFINITY;
                            let mut max_v = f32::NEG_INFINITY;
                            for uv in &uvs {
                                min_u = min_u.min(uv[0]);
                                max_u = max_u.max(uv[0]);
                                min_v = min_v.min(uv[1]);
                                max_v = max_v.max(uv[1]);
                            }
                            if uvs.is_empty()
                                || ((max_u - min_u) <= 1e-4 && (max_v - min_v) <= 1e-4)
                            {
                                receipt.add_finding(
                                    Severity::Fail,
                                    "UV_DEGENERATE_COVERAGE",
                                    &psubject,
                                    format!(
                                        "textured primitive UV span collapsed (du={:.3e}, dv={:.3e})",
                                        max_u - min_u,
                                        max_v - min_v
                                    ),
                                );
                            }
                        }
                    }
                    Err(e) => {
                        receipt.add_finding(Severity::Fail, "INVALID_UV_BUFFER", &psubject, e);
                    }
                }
            } else if has_any_tex {
                receipt.add_finding(
                    Severity::Fail,
                    "MISSING_UV_FOR_TEXTURED_PRIM",
                    &psubject,
                    "textured primitive lacks TEXCOORD_0 attribute",
                );
            }

            if let Some(&tan_acc) = prim.attributes.get("TANGENT") {
                w2.tangent_validated_primitives += 1;
                match read_vec4_f32(parsed, tan_acc) {
                    Ok(tangents) => {
                        if tangents.len() != positions.len() {
                            receipt.add_finding(
                                Severity::Fail,
                                "TANGENT_COUNT_MISMATCH",
                                &psubject,
                                format!(
                                    "tangents {} != positions {}",
                                    tangents.len(),
                                    positions.len()
                                ),
                            );
                        } else {
                            let mut bad_len = 0usize;
                            let mut bad_w = 0usize;
                            let mut bad_ortho = 0usize;
                            for (vi, t) in tangents.iter().enumerate() {
                                let xyz_len = ((t[0] as f64).powi(2)
                                    + (t[1] as f64).powi(2)
                                    + (t[2] as f64).powi(2))
                                .sqrt();
                                if !xyz_len.is_finite() || (xyz_len - 1.0).abs() > 1e-3 {
                                    bad_len += 1;
                                }
                                if !t[3].is_finite() || (t[3].abs() - 1.0).abs() > 1e-3 {
                                    bad_w += 1;
                                }
                                if let Some(ref normals) = normals_opt {
                                    let n = normals[vi];
                                    let dot = (t[0] as f64) * (n[0] as f64)
                                        + (t[1] as f64) * (n[1] as f64)
                                        + (t[2] as f64) * (n[2] as f64);
                                    if !dot.is_finite() || dot.abs() > 0.05 {
                                        bad_ortho += 1;
                                    }
                                }
                            }
                            if bad_len > 0 {
                                receipt.add_finding(
                                    Severity::Fail,
                                    "NON_UNIT_TANGENT",
                                    &psubject,
                                    format!("{bad_len} vertices violate ||T.xyz| - 1| <= 1e-3"),
                                );
                            }
                            if bad_w > 0 {
                                receipt.add_finding(
                                    Severity::Fail,
                                    "INVALID_TANGENT_W",
                                    &psubject,
                                    format!("{bad_w} vertices violate |T.w| == 1.0"),
                                );
                            }
                            if bad_ortho > 0 {
                                receipt.add_finding(
                                    Severity::Fail,
                                    "NON_ORTHOGONAL_TANGENT",
                                    &psubject,
                                    format!("{bad_ortho} vertices violate |dot(N, T.xyz)| <= 0.05"),
                                );
                            }
                        }
                    }
                    Err(e) => {
                        receipt.add_finding(Severity::Fail, "INVALID_TANGENT_BUFFER", &psubject, e);
                    }
                }
            } else if has_normal_tex {
                receipt.add_finding(
                    Severity::Fail,
                    "MISSING_TANGENT_FOR_NORMAL_MAP",
                    &psubject,
                    "normalTexture material requires TANGENT VEC4 attribute",
                );
            }

            let prim_has_joints = prim.attributes.contains_key("JOINTS_0");
            let prim_has_weights = prim.attributes.contains_key("WEIGHTS_0");
            let prim_skinned = !mesh_skin_refs[mi].is_empty() || prim_has_joints || prim_has_weights;
            let mut prim_joints: Option<Vec<[u16; 4]>> = None;
            let mut prim_weights: Option<Vec<[f32; 4]>> = None;
            if prim_skinned {
                any_skinned_prim = true;
                w2.skinned_primitives += 1;
                if !prim_has_joints || !prim_has_weights {
                    receipt.add_finding(
                        Severity::Fail,
                        "SKIN_MISSING_ATTRIBUTES",
                        &psubject,
                        "skinned primitive must provide both JOINTS_0 and WEIGHTS_0",
                    );
                } else {
                    let j_res = read_joints_u16(parsed, prim.attributes["JOINTS_0"]);
                    let w_res = read_weights_f32(parsed, prim.attributes["WEIGHTS_0"]);
                    match (j_res, w_res) {
                        (Ok(js), Ok(ws)) => {
                            if js.len() != positions.len() || ws.len() != positions.len() {
                                receipt.add_finding(
                                    Severity::Fail,
                                    "SKIN_ATTR_COUNT_MISMATCH",
                                    &psubject,
                                    format!(
                                        "JOINTS_0({})/WEIGHTS_0({}) != positions({})",
                                        js.len(),
                                        ws.len(),
                                        positions.len()
                                    ),
                                );
                            } else {
                                let mut neg_w = 0usize;
                                let mut bad_sum = 0usize;
                                let mut oob_joint = 0usize;
                                for vi in 0..positions.len() {
                                    let w = ws[vi];
                                    let j = js[vi];
                                    if w.iter().any(|&v| !v.is_finite() || v < -1e-6) {
                                        neg_w += 1;
                                    }
                                    let sum = w[0] + w[1] + w[2] + w[3];
                                    if !sum.is_finite() || (sum - 1.0).abs() > 1e-3 {
                                        bad_sum += 1;
                                    }
                                    for &si in &mesh_skin_refs[mi] {
                                        if let Some(skin) = root.skins.get(si) {
                                            for k in 0..4 {
                                                if w[k] > 1e-6
                                                    && (j[k] as usize) >= skin.joints.len()
                                                {
                                                    oob_joint += 1;
                                                }
                                            }
                                        }
                                    }
                                }
                                if neg_w > 0 {
                                    receipt.add_finding(
                                        Severity::Fail,
                                        "SKIN_NEGATIVE_WEIGHT",
                                        &psubject,
                                        format!("{neg_w} vertices have negative skin weights"),
                                    );
                                }
                                if bad_sum > 0 {
                                    receipt.add_finding(
                                        Severity::Fail,
                                        "SKIN_UNNORMALIZED_WEIGHTS",
                                        &psubject,
                                        format!("{bad_sum} vertices have weight sum != 1.0"),
                                    );
                                }
                                if oob_joint > 0 {
                                    receipt.add_finding(
                                        Severity::Fail,
                                        "SKIN_JOINT_INDEX_OOB",
                                        &psubject,
                                        format!(
                                            "{oob_joint} non-zero joint references exceed skin.joints.len()"
                                        ),
                                    );
                                }
                                prim_joints = Some(js);
                                prim_weights = Some(ws);
                            }
                        }
                        (Err(je), _) => {
                            receipt.add_finding(
                                Severity::Fail,
                                "SKIN_INVALID_JOINTS_BUFFER",
                                &psubject,
                                je,
                            );
                        }
                        (_, Err(we)) => {
                            receipt.add_finding(
                                Severity::Fail,
                                "SKIN_INVALID_WEIGHTS_BUFFER",
                                &psubject,
                                we,
                            );
                        }
                    }
                }
            }

            let raw_indices: Vec<u32> = if let Some(idx_acc) = prim.indices {
                match read_indices(parsed, idx_acc) {
                    Ok(idxs) => idxs,
                    Err(e) => {
                        receipt.add_finding(Severity::Fail, "INVALID_INDEX_BUFFER", &psubject, e);
                        prim_failed = true;
                        continue;
                    }
                }
            } else {
                (0..positions.len() as u32).collect()
            };

            if raw_indices.len() % 3 != 0 {
                receipt.add_finding(
                    Severity::Fail,
                    "INDEX_COUNT_NOT_MULTIPLE_OF_3",
                    &psubject,
                    format!("index count {} not divisible by 3", raw_indices.len()),
                );
                prim_failed = true;
                continue;
            }

            // glTF binds materials on primitives. No material at all stays distinct from slot 0.
            bindings.update([u8::from(prim.material.is_some())]);
            bindings.update((prim.material.unwrap_or_default() as u64).to_le_bytes());
            bindings.update((positions.len() as u64).to_le_bytes());
            bindings.update((raw_indices.len() as u64).to_le_bytes());

            let vbase = all_positions.len() as u32;
            let vcount = positions.len() as u32;
            for p in positions {
                all_positions.push(DVec3::new(p[0] as f64, p[1] as f64, p[2] as f64));
            }
            if let (Some(js), Some(ws)) = (prim_joints, prim_weights) {
                all_joints.extend(js);
                all_weights.extend(ws);
            } else if any_skinned_prim {
                all_joints.resize(all_positions.len(), [0, 0, 0, 0]);
                all_weights.resize(all_positions.len(), [1.0, 0.0, 0.0, 0.0]);
            }

            let mut oob_idx = 0usize;
            for tri in raw_indices.chunks_exact(3) {
                if tri[0] >= vcount || tri[1] >= vcount || tri[2] >= vcount {
                    oob_idx += 1;
                } else {
                    all_triangles.push([vbase + tri[0], vbase + tri[1], vbase + tri[2]]);
                }
            }
            if oob_idx > 0 {
                receipt.add_finding(
                    Severity::Fail,
                    "INDEX_OUT_OF_BOUNDS",
                    &psubject,
                    format!("{oob_idx} triangles reference vertex >= {vcount}"),
                );
                prim_failed = true;
            }
        }

        if all_positions.is_empty() || all_triangles.is_empty() {
            if !prim_failed {
                receipt.add_finding(
                    Severity::Fail,
                    "EMPTY_MESH_GEOMETRY",
                    &mname,
                    "mesh contains zero vertices or triangles",
                );
            }
            decoded_meshes.push(DecodedMesh {
                mesh_index: mi,
                name: mname,
                positions: all_positions,
                triangles: all_triangles,
                joints: all_joints,
                weights: all_weights,
                local_aabb_min: DVec3::ZERO,
                local_aabb_max: DVec3::ZERO,
                signed_volume: 0.0,
                welded_boundary_edges: 0,
            });
            continue;
        }

        // Compute bounds & scale
        let mut bmin = DVec3::splat(f64::INFINITY);
        let mut bmax = DVec3::splat(f64::NEG_INFINITY);
        for &p in &all_positions {
            bmin = bmin.min(p);
            bmax = bmax.max(p);
        }
        let diag = (bmax - bmin).length();
        let scale = diag.max(1e-6);
        let rel_alt_tol = 1e-6 * scale;
        let weld_tol = (1e-6 * scale).max(1e-7);

        let welded = weld_vertices(&all_positions, weld_tol);
        // Exact identity is proved from the produced weld mapping, not from
        // vertex/edge counts. Then raw and welded key streams are identical.
        let identity_weld = welded.iter().enumerate().all(|(i,&w)| w as usize == i);

        let mut degen_count = 0usize;
        let mut faces = Vec::with_capacity(all_triangles.len());
        let mut edges = Vec::with_capacity(all_triangles.len() * 3);

        let mut vol6 = 0.0f64;

        for &[i0, i1, i2] in &all_triangles {
            let p0 = all_positions[i0 as usize];
            let p1 = all_positions[i1 as usize];
            let p2 = all_positions[i2 as usize];
            vol6 += p0.dot(p1.cross(p2));

            let w0 = welded[i0 as usize];
            let w1 = welded[i1 as usize];
            let w2 = welded[i2 as usize];

            let e0 = (p1 - p0).length();
            let e1 = (p2 - p1).length();
            let e2 = (p0 - p2).length();
            let max_edge = e0.max(e1).max(e2);
            let twice_area = (p1 - p0).cross(p2 - p0).length();
            let altitude = if max_edge > 0.0 {
                twice_area / max_edge
            } else {
                0.0
            };

            if i0 == i1 || i1 == i2 || i2 == i0 || w0 == w1 || w1 == w2 || w2 == w0 || max_edge == 0.0 || altitude < rel_alt_tol {
                degen_count += 1;
            } else {
                // A raw duplicate also has the same welded triple.
                let mut weld_key = [w0, w1, w2];
                weld_key.sort_unstable();
                faces.push(weld_key);
            }
            // Even degenerate faces contribute their non-collapsed edges.
            push_edges(&mut edges, [w0, w1, w2]);
        }
        let signed_volume = vol6 / 6.0;

        // A run of N identical faces contributes N-1 duplicates.
        faces.sort_unstable();
        let dup_face_count = faces.windows(2).filter(|pair| pair[0] == pair[1]).count();
        drop(faces);

        let EdgeCounts {
            boundary: welded_boundary,
            non_manifold,
            bad_winding,
        } = count_edges(&mut edges);
        let raw_boundary = if identity_weld {
            welded_boundary
        } else {
            // Reuse the allocation. Raw edges only contribute a boundary count.
            edges.clear();
            for &tri in &all_triangles {
                push_edges(&mut edges, tri);
            }
            count_edges(&mut edges).boundary
        };
        drop(edges);
        receipt.metrics.total_triangles += all_triangles.len();
        receipt.metrics.degenerate_triangles += degen_count;
        receipt.metrics.duplicate_faces += dup_face_count;
        receipt.metrics.raw_boundary_edges += raw_boundary;
        receipt.metrics.welded_boundary_edges += welded_boundary;
        receipt.metrics.non_manifold_edges += non_manifold;
        receipt.metrics.inconsistent_winding_edges += bad_winding;

        if degen_count > 0 {
            receipt.add_finding(
                Severity::Fail,
                "DEGENERATE_TRIANGLES",
                &mname,
                format!("{degen_count} scale-aware degenerate triangles (altitude < {rel_alt_tol:.3e})"),
            );
        }
        if dup_face_count > 0 {
            receipt.add_finding(
                Severity::Fail,
                "DUPLICATE_FACES",
                &mname,
                format!("{dup_face_count} duplicate faces detected"),
            );
        }
        if non_manifold > 0 {
            receipt.add_finding(
                Severity::Fail,
                "NON_MANIFOLD_EDGE",
                &mname,
                format!("{non_manifold} welded edges shared by > 2 faces"),
            );
        }
        if bad_winding > 0 {
            receipt.add_finding(
                Severity::Fail,
                "INCONSISTENT_WINDING",
                &mname,
                format!("{bad_winding} welded edges have inconsistent adjacent triangle winding"),
            );
        }

        // Determine closed vs open expectation
        let mut claimed_closed: Option<bool> = None;
        for (nname, node_closed) in &mesh_refs[mi] {
            let lname = logical_part_name(nname);
            if closed_set.contains(nname.as_str()) || closed_set.contains(lname) {
                claimed_closed = Some(true);
                break;
            }
            if open_set.contains(nname.as_str()) || open_set.contains(lname) {
                claimed_closed = Some(false);
                break;
            }
            if claimed_closed.is_none() {
                claimed_closed = *node_closed;
            }
        }
        if claimed_closed.is_none() {
            let lname = logical_part_name(&mname);
            if closed_set.contains(mname.as_str()) || closed_set.contains(lname) {
                claimed_closed = Some(true);
            } else if open_set.contains(mname.as_str()) || open_set.contains(lname) {
                claimed_closed = Some(false);
            } else {
                claimed_closed = extract_reze_closed(&mesh.extras);
            }
        }

        match claimed_closed {
            Some(true) => {
                if welded_boundary > 0 {
                    receipt.add_finding(
                        Severity::Fail,
                        "OPEN_EDGE_ON_CLOSED_PART",
                        &mname,
                        format!("claimed-closed part has {welded_boundary} welded boundary edges"),
                    );
                }
                if signed_volume <= 0.0 {
                    receipt.add_finding(
                        Severity::Fail,
                        "INVERTED_WINDING",
                        &mname,
                        format!("closed shell has non-positive signed volume ({signed_volume:.6e})"),
                    );
                }
            }
            Some(false) => {
                // Open shell: boundary edges permitted, no closed-volume requirement.
            }
            None => {
                if welded_boundary == 0 && signed_volume <= 0.0 {
                    receipt.add_finding(
                        Severity::Fail,
                        "INVERTED_WINDING",
                        &mname,
                        format!("watertight shell has non-positive signed volume ({signed_volume:.6e})"),
                    );
                } else if welded_boundary > 0 && intent.is_some() {
                    receipt.add_finding(
                        Severity::Review,
                        "UNCLASSIFIED_OPEN_SHELL",
                        &mname,
                        format!(
                            "mesh has {welded_boundary} welded boundary edges and is not listed in closed_parts or open_parts"
                        ),
                    );
                }
            }
        }

        // Duplicate mesh definition check (only if referenced by at least one node)
        if !mesh_refs[mi].is_empty() {
            let digest = mesh_definition_digest(bindings, &all_positions, &all_triangles);
            if let Some(first_name) = seen_digests.get(&digest) {
                receipt.metrics.duplicate_mesh_defs += 1;
                receipt.add_finding(
                    Severity::Review,
                    "DUPLICATE_MESH_DEF",
                    &mname,
                    format!(
                        "geometry and material bindings match '{first_name}'; instancing may have been lost"
                    ),
                );
            } else {
                seen_digests.insert(digest, mname.clone());
            }
        }

        decoded_meshes.push(DecodedMesh {
            mesh_index: mi,
            name: mname,
            positions: all_positions,
            triangles: all_triangles,
            joints: all_joints,
            weights: all_weights,
            local_aabb_min: bmin,
            local_aabb_max: bmax,
            signed_volume,
            welded_boundary_edges: welded_boundary,
        });
    }

    decoded_meshes
}

struct UvTri<'a> {
    uvs: &'a [[f32; 2]],
    indices: &'a [u32],
}

fn resolve_material_image_info<'a>(
    parsed: &ParsedGlb<'_>,
    images: &'a [Option<DecodedImageInfo>],
    mat_idx: Option<usize>,
) -> (Option<&'a DecodedImageInfo>, Option<&'a DecodedImageInfo>) {
    let Some(mi) = mat_idx else {
        return (None, None);
    };
    let Some(mat) = parsed.root.materials.get(mi) else {
        return (None, None);
    };
    let base_img = mat
        .pbr_metallic_roughness
        .as_ref()
        .and_then(|p| p.base_color_texture.as_ref())
        .and_then(|t| resolve_tex_image(parsed, t.index))
        .and_then(|ii| images.get(ii).and_then(|o| o.as_ref()));

    let any_img = base_img
        .or_else(|| {
            mat.pbr_metallic_roughness
                .as_ref()
                .and_then(|p| p.metallic_roughness_texture.as_ref())
                .and_then(|t| resolve_tex_image(parsed, t.index))
                .and_then(|ii| images.get(ii).and_then(|o| o.as_ref()))
        })
        .or_else(|| {
            mat.normal_texture
                .as_ref()
                .and_then(|t| resolve_tex_image(parsed, t.index))
                .and_then(|ii| images.get(ii).and_then(|o| o.as_ref()))
        })
        .or_else(|| {
            mat.occlusion_texture
                .as_ref()
                .and_then(|t| resolve_tex_image(parsed, t.index))
                .and_then(|ii| images.get(ii).and_then(|o| o.as_ref()))
        })
        .or_else(|| {
            mat.emissive_texture
                .as_ref()
                .and_then(|t| resolve_tex_image(parsed, t.index))
                .and_then(|ii| images.get(ii).and_then(|o| o.as_ref()))
        });

    (base_img, any_img)
}

#[inline]
fn edge_passes_top_left(u: [f64; 2], v: [f64; 2], px: f64, py: f64) -> bool {
    let dx = v[0] - u[0];
    let dy = v[1] - u[1];
    let top_left = dy < 0.0 || (dy == 0.0 && dx > 0.0);
    // Canonicalize endpoint ordering so adjacent triangles evaluate identical bits on shared edges.
    let swapped = v[0] < u[0] || (v[0] == u[0] && v[1] < u[1]);
    let (ca, cb) = if swapped { (v, u) } else { (u, v) };
    let raw_e = (cb[0] - ca[0]) * (py - ca[1]) - (cb[1] - ca[1]) * (px - ca[0]);
    let e = if swapped { -raw_e } else { raw_e };
    e > 0.0 || (e == 0.0 && top_left)
}

fn rasterize_uv_with_cap(
    prims: &[UvTri<'_>],
    rw: u32,
    rh: u32,
    tiled: bool,
    cap: u16,
) -> (Vec<u16>, usize, usize) {
    let w = rw.max(1) as usize;
    let h = rh.max(1) as usize;
    let mut counts = vec![0u16; w * h];
    let classified = cap == 2;
    let mut remaining_nonoverlap = w*h;
    let fw = w as f64;
    let fh = h as f64;

    'primitives: for prim in prims {
        for tri in prim.indices.chunks_exact(3) {
            let i0 = tri[0] as usize;
            let i1 = tri[1] as usize;
            let i2 = tri[2] as usize;
            if i0 >= prim.uvs.len() || i1 >= prim.uvs.len() || i2 >= prim.uvs.len() {
                continue;
            }
            let mut uv0 = [prim.uvs[i0][0] as f64, prim.uvs[i0][1] as f64];
            let mut uv1 = [prim.uvs[i1][0] as f64, prim.uvs[i1][1] as f64];
            let mut uv2 = [prim.uvs[i2][0] as f64, prim.uvs[i2][1] as f64];

            if tiled {
                let shift_u = uv0[0].min(uv1[0]).min(uv2[0]).floor();
                let shift_v = uv0[1].min(uv1[1]).min(uv2[1]).floor();
                uv0[0] -= shift_u;
                uv1[0] -= shift_u;
                uv2[0] -= shift_u;
                uv0[1] -= shift_v;
                uv1[1] -= shift_v;
                uv2[1] -= shift_v;
            }

            let a = [uv0[0] * fw, uv0[1] * fh];
            let b = [uv1[0] * fw, uv1[1] * fh];
            let c = [uv2[0] * fw, uv2[1] * fh];
            let area2 = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            if !area2.is_finite() || area2.abs() <= 1e-8 {
                continue;
            }
            let (p0, p1, p2) = if area2 > 0.0 { (a, b, c) } else { (a, c, b) };

            let mn_x = p0[0].min(p1[0]).min(p2[0]).floor() as i64;
            let mx_x = p0[0].max(p1[0]).max(p2[0]).ceil() as i64;
            let mn_y = p0[1].min(p1[1]).min(p2[1]).floor() as i64;
            let mx_y = p0[1].max(p1[1]).max(p2[1]).ceil() as i64;

            if tiled {
                if (mx_x - mn_x) > (w as i64) * 4 || (mx_y - mn_y) > (h as i64) * 4 {
                    if classified {
                        // Original oversized tiled branch adds 2 everywhere.
                        // 0/1/2+ classification is now fully determined.
                        counts.fill(2);
                        return (counts, w*h, w*h);
                    }
                    for c_val in &mut counts {
                        *c_val = c_val.saturating_add(2);
                    }
                    continue;
                }
                for gy in mn_y..=mx_y {
                    let py = gy as f64 + 0.5;
                    let iy = gy.rem_euclid(h as i64) as usize;
                    for gx in mn_x..=mx_x {
                        let px = gx as f64 + 0.5;
                        let ix = gx.rem_euclid(w as i64) as usize;
                        let idx = iy * w + ix;
                        if (!classified || counts[idx] < 2) && edge_passes_top_left(p0, p1, px, py)
                            && edge_passes_top_left(p1, p2, px, py)
                            && edge_passes_top_left(p2, p0, px, py)
                        {
                            counts[idx] = counts[idx].saturating_add(1).min(cap);
                            if classified && counts[idx] == 2 {remaining_nonoverlap -= 1;}
                        }
                    }
                }
            } else {
                let x0 = mn_x.max(0).min(w as i64 - 1);
                let x1 = mx_x.max(-1).min(w as i64 - 1);
                let y0 = mn_y.max(0).min(h as i64 - 1);
                let y1 = mx_y.max(-1).min(h as i64 - 1);
                if x1 < x0 || y1 < y0 {
                    continue;
                }
                for gy in y0..=y1 {
                    let py = gy as f64 + 0.5;
                    let iy = gy as usize;
                    for gx in x0..=x1 {
                        let px = gx as f64 + 0.5;
                        let idx = iy * w + gx as usize;
                        if (!classified || counts[idx] < 2) && edge_passes_top_left(p0, p1, px, py)
                            && edge_passes_top_left(p1, p2, px, py)
                            && edge_passes_top_left(p2, p0, px, py)
                        {
                            counts[idx] = counts[idx].saturating_add(1).min(cap);
                            if classified && counts[idx] == 2 {remaining_nonoverlap -= 1;}
                        }
                    }
                }
            }
            // Classification mode can stop only when every pixel is already
            // overlapped; later triangles cannot change coverage or padding.
            if classified && remaining_nonoverlap == 0 {break 'primitives;}
        }
    }

    let mut covered = 0usize;
    let mut overlapped = 0usize;
    for &c in &counts {
        if c >= 1 {
            covered += 1;
        }
        if c >= 2 {
            overlapped += 1;
        }
    }
    (counts, covered, overlapped)
}

#[cfg(test)]
fn rasterize_uv_prims(prims:&[UvTri<'_>],rw:u32,rh:u32,tiled:bool)->UvRaster {
    rasterize_uv_with_cap(prims,rw,rh,tiled,u16::MAX)
}


// Exact UV raster memoization. Inputs include ordered raw UV bits, indices,
// dimensions and group tiling policy. Density and material-padding audit still
// run independently; only repeated pixel-coverage arithmetic is reused.
const UV_RASTER_CACHE_BYTES: usize = 64 * 1024 * 1024;
const UV_RASTER_KEY_WORDS: usize = 256 * 1024;
type UvRaster = (Vec<u16>, usize, usize);
#[derive(Default)]
struct UvRasterCache {
    entries: HashMap<Vec<u32>, std::sync::Arc<UvRaster>>,
    bytes: usize,
    // In a QA report, only 0, 1, and >=2 counts are observed; padding
    // needs only zero/nonzero. Keep the raw exact mode for oracle tests.
    classification_only: bool,
}
fn uv_raster_key(prims: &[UvTri<'_>], rw:u32, rh:u32, tiled:bool) -> Option<Vec<u32>> {
    let words=prims.iter().try_fold(4usize, |n,p| n.checked_add(2)?.checked_add(p.uvs.len().checked_mul(2)?)?.checked_add(p.indices.len()))?;
    if words>UV_RASTER_KEY_WORDS{return None}
    let mut v=Vec::with_capacity(words);
    v.extend([rw,rh,tiled as u32,prims.len() as u32]);
    for p in prims {
        v.extend([p.uvs.len() as u32,p.indices.len() as u32]);
        for uv in p.uvs {v.extend([uv[0].to_bits(),uv[1].to_bits()]);}
        v.extend_from_slice(p.indices);
    }
    Some(v)
}
impl UvRasterCache {
    fn get(&mut self,prims:&[UvTri<'_>],rw:u32,rh:u32,tiled:bool)->std::sync::Arc<UvRaster>{
        let key=uv_raster_key(prims,rw,rh,tiled);
        if let Some(k)=&key {if let Some(v)=self.entries.get(k){return v.clone()}}
        let raster=std::sync::Arc::new(rasterize_uv_with_cap(prims,rw,rh,tiled,if self.classification_only {2}else{u16::MAX}));
        if let Some(k)=key {
            let bytes=k.len()*std::mem::size_of::<u32>()+raster.0.len()*std::mem::size_of::<u16>()+128;
            if self.bytes.saturating_add(bytes)<=UV_RASTER_CACHE_BYTES {self.bytes+=bytes;self.entries.insert(k,raster.clone());}
        }
        raster
    }
}
fn add_raster_counts(dst:&mut [u16],src:&[u16],multiplicity:usize,cap:u16){
    let mul=multiplicity.min(u16::MAX as usize) as u16;
    for (d,s) in dst.iter_mut().zip(src){*d=d.saturating_add(s.saturating_mul(mul)).min(cap)}
}
fn rasterize_uv_shared_exact(prims:&[UvTri<'_>],rw:u32,rh:u32,tiled:bool,cache:&mut UvRasterCache)->UvRaster{
    let cap=if cache.classification_only {2}else{u16::MAX};
    let mut counts=vec![0u16;rw.max(1) as usize*rh.max(1) as usize];
    let mut groups:HashMap<Vec<u32>,(usize,usize)>=HashMap::new();
    let mut group_bytes=0usize;
    let mut singletons=Vec::new();
    // Identity is safe only for these immutable borrowed slices during this
    // call. Coalesce identical aliases before copying/hash-comparing UV bits.
    // All distinct slice identities still go through G's exact content key.
    let mut aliases=HashMap::<(usize,usize,usize,usize),(usize,usize)>::new();
    for (i,p) in prims.iter().enumerate(){
        let id=(p.uvs.as_ptr() as usize,p.uvs.len(),p.indices.as_ptr() as usize,p.indices.len());
        let entry=aliases.entry(id).or_insert((i,0));entry.1+=1;
    }
    for (_, (i,m)) in aliases {
        let p=&prims[i];
        if let Some(k)=uv_raster_key(std::slice::from_ref(p),rw,rh,tiled){
            if let Some(v)=groups.get_mut(&k){v.1+=m;continue}
            let bytes=k.len()*std::mem::size_of::<u32>()+128;
            if group_bytes.saturating_add(bytes)<=UV_RASTER_CACHE_BYTES{
                group_bytes+=bytes;groups.insert(k,(i,m));continue
            }
        }
        // Oversized keys or grouping cap: same immutable alias can still be
        // rasterized once exactly; all other ungrouped primitives stay bulk.
        if m==1 {singletons.push(UvTri{uvs:p.uvs,indices:p.indices});}
        else {
            let r=cache.get(std::slice::from_ref(p),rw,rh,tiled);
            add_raster_counts(&mut counts,&r.0,m,cap);
        }
    }
    // Exact expanded refs multiplicity is preserved, including multiple
    // primitives per mesh/material, once and only once. Saturating
    // nonnegative additions commute, so hash-map order is harmless.
    for (k, (i,m)) in groups{
        if m==1 {
            // The earlier per-mesh audit may already hold this exact
            // singleton raster (ordered UV/index bits, size, tiling, same
            // cap). Only reuse an existing entry; misses keep the original
            // bulk path and never expand the cache here.
            if let Some(r)=cache.entries.get(&k) {
                add_raster_counts(&mut counts,&r.0,1,cap);
            } else {
                let p=&prims[i];singletons.push(UvTri{uvs:p.uvs,indices:p.indices});
            }
        } else {
            let r=cache.get(std::slice::from_ref(&prims[i]),rw,rh,tiled);
            add_raster_counts(&mut counts,&r.0,m,cap);
        }
    }
    if !singletons.is_empty(){
        let r=rasterize_uv_with_cap(&singletons,rw,rh,tiled,cap);
        add_raster_counts(&mut counts,&r.0,1,cap);
    }
    let covered=counts.iter().filter(|&&c|c>=1).count();
    let overlapped=counts.iter().filter(|&&c|c>=2).count();
    (counts,covered,overlapped)
}

#[cfg(test)]
mod uv_raster_reuse_exact_tests {
    use super::*;
    #[test]
    fn cached_multiplicity_matches_original_pixel_for_pixel(){
        let a=[[0.0,0.0],[1.0,0.0],[1.0,1.0],[0.0,1.0]];
        let b=[[-0.4,0.1],[1.9,0.2],[0.5,2.0]];
        let c=[[-5.5,-5.0],[5.5,0.0],[0.0,5.5]];
        let d=[[0.1,0.1],[0.2,0.1],[0.1,0.2],[0.0,0.0]];
        let ii=[0,1,2,0,2,3];let jj=[0,1,2];let bad=[0,1,9];
        for tiled in [false,true] {for (w,h) in [(13,19),(32,32)]{
            let pool=[UvTri{uvs:&a,indices:&ii},UvTri{uvs:&b,indices:&jj},UvTri{uvs:&c,indices:&jj},UvTri{uvs:&d,indices:&bad},UvTri{uvs:&d,indices:&jj}];
            for n in [1usize,3,17,121]{
                let p:Vec<_>=(0..n).map(|i|UvTri{uvs:pool[i%5].uvs,indices:pool[i%5].indices}).collect();
                let expected=rasterize_uv_prims(&p,w,h,tiled);let mut cache=UvRasterCache::default();
                assert_eq!(rasterize_uv_shared_exact(&p,w,h,tiled,&mut cache),expected);
                assert_eq!(&*cache.get(&p,w,h,tiled),&expected);
            }
        }}
        let p=UvTri{uvs:&a,indices:&ii};let one=rasterize_uv_prims(std::slice::from_ref(&p),16,16,false);
        let mut dst=vec![0u16;one.0.len()];add_raster_counts(&mut dst,&one.0,100_000,u16::MAX);
        assert!(dst.iter().zip(one.0).all(|(a,b)|*a==if b>0 {u16::MAX}else{0}));
    }
    #[test]
    fn classified_cache_exact_mask_and_alias_multiplicity(){
        let a=[[0.1,0.1],[0.33,0.12],[0.2,0.4]];
        let a_copy=a.to_vec(); // distinct pointer, identical raw bits
        let b=[[0.23,0.2],[0.61,0.23],[0.44,0.7]];
        let wrap=[[0.92,0.85],[1.17,0.88],[1.06,1.21]];
        let huge=[[-5.5,-5.0],[5.5,0.0],[0.0,5.5]];
        let idx=[0,1,2];
        for tiled in [false,true] {
            let p=[UvTri{uvs:&a,indices:&idx},UvTri{uvs:&a,indices:&idx},UvTri{uvs:&a_copy,indices:&idx},
                UvTri{uvs:&b,indices:&idx},UvTri{uvs:&wrap,indices:&idx},UvTri{uvs:&wrap,indices:&idx}];
            let mut expected=rasterize_uv_prims(&p,71,47,tiled);
            for c in &mut expected.0 {*c=(*c).min(2);}
            assert!(expected.0.contains(&0)&&expected.0.contains(&1)&&expected.0.contains(&2));
            let mut cache=UvRasterCache{classification_only:true,..Default::default()};
            assert_eq!(rasterize_uv_shared_exact(&p,71,47,tiled,&mut cache),expected);
            assert_eq!(&*cache.get(&p,71,47,tiled),&expected);
        }
        let p=[UvTri{uvs:&huge,indices:&idx}];
        let mut expected=rasterize_uv_prims(&p,31,29,true);
        for c in &mut expected.0 {*c=(*c).min(2);}
        let mut cache=UvRasterCache{classification_only:true,..Default::default()};
        assert_eq!(rasterize_uv_shared_exact(&p,31,29,true,&mut cache),expected);
    }
    #[test]
    fn warm_singletons_and_partial_misses_match_raw_and_classified_oracles() {
        let a=[[0.0,0.0],[1.0,0.0],[0.0,1.0]];
        let b=[[0.2,0.2],[0.95,0.2],[0.6,0.9]];
        let c=[[-0.2,0.1],[1.8,0.2],[0.5,1.2]];
        let d=[[-5.5,-5.0],[5.5,0.0],[0.0,5.5]];
        let a_copy=a.to_vec();
        let idx=[0,1,2];let bad=[0,1,9];let rev=[0,2,1];
        for classification_only in [false,true] {
            for tiled in [false,true] {
                for (w,h) in [(13,19),(64,17)] {
                    let p=[UvTri{uvs:&a,indices:&idx},UvTri{uvs:&b,indices:&idx},UvTri{uvs:&c,indices:&idx},
                        UvTri{uvs:&d,indices:&idx},UvTri{uvs:&b,indices:&bad},UvTri{uvs:&a_copy,indices:&rev}];
                    let cap=if classification_only{2}else{u16::MAX};
                    let expected=rasterize_uv_with_cap(&p,w,h,tiled,cap);
                    for warm in [0usize,1,3,6] {
                        let mut cache=UvRasterCache{classification_only,..Default::default()};
                        // Wrong tiling, dimensions, index order and aggregate
                        // keys must not alias an exact singleton.
                        let _=cache.get(&p,w,h,tiled);
                        let _=cache.get(&p[1..2],w,h,!tiled);
                        let _=cache.get(&p[2..3],w+1,h,tiled);
                        let _=cache.get(&p[3..4],w,h+1,tiled);
                        for q in p.iter().take(warm) {
                            let _=cache.get(std::slice::from_ref(q),w,h,tiled);
                        }
                        let before=(cache.bytes,cache.entries.len());
                        assert_eq!(rasterize_uv_shared_exact(&p,w,h,tiled,&mut cache),expected);
                        // Unique singleton misses never populate new cache entries.
                        assert_eq!((cache.bytes,cache.entries.len()),before);
                    }
                }
            }
        }
    }
    #[test]
    fn oversized_key_and_full_cache_exact_fallback(){
        let mut oversized=vec![[0.0f32,0.0f32];UV_RASTER_KEY_WORDS];
        oversized[1]=[1.0,0.0];oversized[2]=[0.0,1.0];
        let ind=[0u32,1,2];let p=UvTri{uvs:&oversized,indices:&ind};
        assert!(uv_raster_key(std::slice::from_ref(&p),13,19,false).is_none());
        let small=[[0.0,0.0],[1.0,0.0],[0.0,1.0]];
        let prims=[UvTri{uvs:p.uvs,indices:p.indices},UvTri{uvs:p.uvs,indices:p.indices},UvTri{uvs:&small,indices:&ind},UvTri{uvs:&small,indices:&ind}];
        let mut c=UvRasterCache{entries:HashMap::new(),bytes:UV_RASTER_CACHE_BYTES,classification_only:false};
        let direct=rasterize_uv_prims(&prims,13,19,false);
        assert_eq!(rasterize_uv_shared_exact(&prims,13,19,false,&mut c),direct);
        assert!(c.entries.is_empty());
    }
}

// Exact clipped square dilation of the nonzero UV occupancy mask.
// Each row is a bitset; horizontal shifts use only words from that row
// (no wrap), then a vertical OR across clipped neighboring rows.
fn uv_square_dilation(counts: &[u16], w: usize, h: usize, pad: usize) -> Vec<u64> {
    let words = w.div_ceil(64);
    let mut occupied = vec![0u64; words*h];
    for (src, dst) in counts.chunks_exact(w).zip(occupied.chunks_exact_mut(words)) {
        for (chunk, word) in src.chunks(64).zip(dst) {
            let mut bits=0u64;
            for (i,&c) in chunk.iter().enumerate() {
                if c != 0 { bits |= 1u64 << i; }
            }
            *word=bits;
        }
    }
    let mut horizontal = occupied.clone();
    for (src,dst) in occupied.chunks_exact(words).zip(horizontal.chunks_exact_mut(words)) {
        for shift in 1..=pad.min(w-1) {
            let whole=shift/64;
            let part=shift%64;
            for (i,d) in dst.iter_mut().enumerate() {
                if i>=whole {
                    let j=i-whole;
                    *d |= src[j] << part;
                    if part!=0 && j>0 {*d |= src[j-1] >> (64-part);}
                }
                if let Some(j)=i.checked_add(whole).filter(|&v|v<words) {
                    *d |= src[j] >> part;
                    if part!=0 && j+1<words {*d |= src[j+1] << (64-part);}
                }
            }
        }
    }
    let mut dilated=vec![0u64;words*h];
    for (y,dst) in dilated.chunks_exact_mut(words).enumerate() {
        for ny in y.saturating_sub(pad)..=y.saturating_add(pad).min(h-1) {
            for (d,&v) in dst.iter_mut().zip(&horizontal[ny*words..(ny+1)*words]) { *d |= v; }
        }
    }
    dilated
}

fn check_albedo_padding_ok(
    counts: &[u16],
    rw: u32,
    rh: u32,
    albedo: &DecodedImageInfo,
) -> bool {
    let w = rw as usize;
    let h = rh as usize;
    if w == 0 || h == 0 || albedo.thumb_rgba.is_empty() || albedo.thumb_width != rw || albedo.thumb_height != rh {
        return true;
    }
    let pad = ((rw.max(rh) * 8).div_ceil(2048)).max(2) as i32;

    // Compute mean luminance inside covered UV islands
    let mut inside_lum_sum = 0.0f64;
    let mut inside_cnt = 0usize;
    for (idx, &c) in counts.iter().enumerate() {
        if c > 0 {
            let p = idx * 4;
            let lum = (0.2126 * albedo.thumb_rgba[p] as f64
                + 0.7152 * albedo.thumb_rgba[p + 1] as f64
                + 0.0722 * albedo.thumb_rgba[p + 2] as f64)
                / 255.0;
            inside_lum_sum += lum;
            inside_cnt += 1;
        }
    }
    let inside_lum = if inside_cnt > 0 {
        inside_lum_sum / inside_cnt as f64
    } else {
        0.0
    };

    let dilated = uv_square_dilation(counts, w, h, pad as usize);
    let mut ring_total = 0usize;
    let mut ring_good = 0usize;
    for y in 0..h {
        for x in 0..w {
            let idx = y * w + x;
            if counts[idx] > 0 {
                continue;
            }
            if dilated[y*w.div_ceil(64)+x/64] & (1u64 << (x%64)) == 0 {
                continue;
            }
            ring_total += 1;
            let p = idx * 4;
            let r = albedo.thumb_rgba[p];
            let g = albedo.thumb_rgba[p + 1];
            let b = albedo.thumb_rgba[p + 2];
            let a = albedo.thumb_rgba[p + 3];
            let ok = if albedo.has_alpha {
                a > 0
            } else if inside_lum > 0.04 {
                !((r == 0 && g == 0 && b == 0) || (r == 255 && g == 0 && b == 255))
            } else {
                !(r == 255 && g == 0 && b == 255)
            };
            if ok {
                ring_good += 1;
            }
        }
    }

    if ring_total == 0 {
        true
    } else {
        (ring_good as f64 / ring_total as f64) >= 0.85
    }
}


#[cfg(test)]
mod uv_padding_exact_tests {
    use super::*;
    #[test]
    fn square_dilation_exhaustive_rectangles_and_clipped_edges() {
        for (w,h) in [(1usize,1usize),(1,5),(5,1),(4,3),(3,4)] {
            for bits in 0usize..(1usize << (w*h)) {
                let counts: Vec<u16> = (0..w*h).map(|i| if bits & (1 << i) == 0 {0} else {1+(i%3) as u16}).collect();
                for pad in [0usize,1,2,5] {
                    let got=uv_square_dilation(&counts,w,h,pad);
                    for y in 0..h { for x in 0..w {
                        let expected=(0..h).any(|ny| y.abs_diff(ny)<=pad && (0..w).any(|nx| x.abs_diff(nx)<=pad && counts[ny*w+nx]>0));
                        assert_eq!(got[y*w.div_ceil(64)+x/64]&(1u64<<(x%64))!=0,expected,"{w}x{h} bits={bits} pad={pad} at {x},{y}");
                    }}
                }
            }
        }
    }
    #[test]
    fn packed_dilation_never_wraps_rows_or_words() {
        for (w,h) in [(63usize,3usize),(64,3),(65,3),(129,4)] {
            for x in [0usize,1,62,63,64,65,127,128].into_iter().filter(|&x|x<w) {
                let mut counts=vec![0u16;w*h];counts[w+x]=3;
                for pad in [0usize,1,2,5,63,64,65] {
                    let got=uv_square_dilation(&counts,w,h,pad);
                    for yy in 0..h {for xx in 0..w {
                        let expected=yy.abs_diff(1)<=pad && xx.abs_diff(x)<=pad;
                        assert_eq!(got[yy*w.div_ceil(64)+xx/64]&(1u64<<(xx%64))!=0,expected);
                    }}
                }
            }
        }
    }
    fn image(w:u32,h:u32,alpha:bool,pixels:Vec<u8>)->DecodedImageInfo {
        DecodedImageInfo{orig_width:w,orig_height:h,thumb_width:w,thumb_height:h,has_alpha:alpha,thumb_rgba:pixels}
    }
    #[test]
    fn padding_color_alpha_threshold_and_malformed_early_returns_match() {
        let (w,h)=(25u32,1u32);
        let mut counts=vec![0u16;25];
        for x in [2usize,7,12,17,22]{counts[x]=1}
        let ring:Vec<_>=(0..25usize).filter(|&i|counts[i]==0).collect();
        assert_eq!(ring.len(),20);
        for bad in [2usize,3,4] {
            let mut pix=vec![255u8;100];
            for &i in ring.iter().take(bad){pix[i*4+3]=0}
            let im=image(w,h,true,pix);
            let got=check_albedo_padding_ok(&counts,w,h,&im);
            assert_eq!(got,bad<=3);
            assert_eq!(got,legacy_padding(&counts,w,h,&im));
        }
        // Original inside luminance branch: 10/255 below .04; 11/255 above.
        for gray in [0u8,10,11,255] {
            let mut pix=vec![0u8;100];
            for x in [2usize,7,12,17,22] {pix[x*4..x*4+4].copy_from_slice(&[gray,gray,gray,255]);}
            let im=image(w,h,false,pix);
            assert_eq!(check_albedo_padding_ok(&counts,w,h,&im),gray<=10);
            assert_eq!(check_albedo_padding_ok(&counts,w,h,&im),legacy_padding(&counts,w,h,&im));
        }
        let mut seed=123u32;
        for (w,h) in [(1u32,1u32),(5,9),(31,17),(64,33)]{
            for alpha in [false,true] { for _ in 0..24 {
                let mut rnd=||{seed=seed.wrapping_mul(1664525).wrapping_add(1013904223);seed>>16};
                let counts:Vec<u16>=(0..w*h).map(|_|if rnd()%5==0 {1+(rnd()%4) as u16}else{0}).collect();
                let pix:Vec<u8>=(0..w*h*4).map(|_|[0u8,10,11,255,128][(rnd()%5) as usize]).collect();
                let im=image(w,h,alpha,pix);
                assert_eq!(check_albedo_padding_ok(&counts,w,h,&im),legacy_padding(&counts,w,h,&im));
            }}
        }
        let im=image(2,1,false,vec![]);
        assert_eq!(check_albedo_padding_ok(&[],0,1,&im),legacy_padding(&[],0,1,&im));
        assert_eq!(check_albedo_padding_ok(&[],3,1,&im),legacy_padding(&[],3,1,&im));
    }
    fn legacy_padding(
    counts: &[u16],
    rw: u32,
    rh: u32,
    albedo: &DecodedImageInfo,
) -> bool {
    let w = rw as usize;
    let h = rh as usize;
    if w == 0 || h == 0 || albedo.thumb_rgba.is_empty() || albedo.thumb_width != rw || albedo.thumb_height != rh {
        return true;
    }
    let pad = ((rw.max(rh) * 8).div_ceil(2048)).max(2) as i32;

    // Compute mean luminance inside covered UV islands
    let mut inside_lum_sum = 0.0f64;
    let mut inside_cnt = 0usize;
    for (idx, &c) in counts.iter().enumerate() {
        if c > 0 {
            let p = idx * 4;
            let lum = (0.2126 * albedo.thumb_rgba[p] as f64
                + 0.7152 * albedo.thumb_rgba[p + 1] as f64
                + 0.0722 * albedo.thumb_rgba[p + 2] as f64)
                / 255.0;
            inside_lum_sum += lum;
            inside_cnt += 1;
        }
    }
    let inside_lum = if inside_cnt > 0 {
        inside_lum_sum / inside_cnt as f64
    } else {
        0.0
    };

    let mut ring_total = 0usize;
    let mut ring_good = 0usize;
    for y in 0..h {
        for x in 0..w {
            let idx = y * w + x;
            if counts[idx] > 0 {
                continue;
            }
            let mut near_island = false;
            'dilate: for dy in -pad..=pad {
                let ny = y as i32 + dy;
                if ny < 0 || ny >= h as i32 {
                    continue;
                }
                for dx in -pad..=pad {
                    let nx = x as i32 + dx;
                    if nx < 0 || nx >= w as i32 {
                        continue;
                    }
                    if counts[ny as usize * w + nx as usize] > 0 {
                        near_island = true;
                        break 'dilate;
                    }
                }
            }
            if !near_island {
                continue;
            }
            ring_total += 1;
            let p = idx * 4;
            let r = albedo.thumb_rgba[p];
            let g = albedo.thumb_rgba[p + 1];
            let b = albedo.thumb_rgba[p + 2];
            let a = albedo.thumb_rgba[p + 3];
            let ok = if albedo.has_alpha {
                a > 0
            } else if inside_lum > 0.04 {
                !((r == 0 && g == 0 && b == 0) || (r == 255 && g == 0 && b == 255))
            } else {
                !(r == 255 && g == 0 && b == 255)
            };
            if ok {
                ring_good += 1;
            }
        }
    }

    if ring_total == 0 {
        true
    } else {
        (ring_good as f64 / ring_total as f64) >= 0.85
    }
}

}

pub fn analyze_uv_overlap_and_density(
    parsed: &ParsedGlb<'_>,
    intent: Option<&IntentSpec>,
    images: &[Option<DecodedImageInfo>],
    receipt: &mut QaReceipt,
    w3: &mut Wave3QaMetrics,
) -> bool {
    let root = &parsed.root;
    let require_unique = intent.is_some_and(|i| i.require_unique_uvs);

    // Collect referencing node names per mesh + referencing node-primitives per material
    let mut mesh_first_node: Vec<Option<String>> = vec![None; root.meshes.len()];
    let mut mat_node_prims: HashMap<usize, Vec<(usize, usize)>> = HashMap::new(); // mat_idx -> [(mesh_idx, prim_idx)]
    for (ni, node) in root.nodes.iter().enumerate() {
        if let Some(mi) = node.mesh {
            if let Some(mesh) = root.meshes.get(mi) {
                if mesh_first_node[mi].is_none() {
                    let nname = node.name.clone().unwrap_or_else(|| format!("node[{ni}]"));
                    mesh_first_node[mi] = Some(logical_part_name(&nname).to_string());
                }
                for (pi, prim) in mesh.primitives.iter().enumerate() {
                    if let Some(mat_idx) = prim.material {
                        mat_node_prims.entry(mat_idx).or_default().push((mi, pi));
                    }
                }
            }
        }
    }

    struct CachedPrim {
        positions: Vec<[f32; 3]>,
        uvs: Vec<[f32; 2]>,
        indices: Vec<u32>,
        material: Option<usize>,
        tiled: bool,
    }

    let mut cached_meshes: Vec<Vec<CachedPrim>> =
        (0..root.meshes.len()).map(|_| Vec::new()).collect();
    let mut any_uv_prim = false;
    let mut raster_cache = UvRasterCache {classification_only:true,..Default::default()};
    let mut densities: Vec<f64> = Vec::new();

    for (mi, mesh) in root.meshes.iter().enumerate() {
        let mname = mesh
            .name
            .clone()
            .or_else(|| mesh_first_node[mi].clone())
            .unwrap_or_else(|| format!("mesh[{mi}]"));

        let mut by_mat: HashMap<Option<usize>, Vec<usize>> = HashMap::new();
        for prim in &mesh.primitives {
            if prim.mode.unwrap_or(4) != 4 {
                continue;
            }
            let (Some(&pos_acc), Some(&uv_acc)) = (
                prim.attributes.get("POSITION"),
                prim.attributes.get("TEXCOORD_0"),
            ) else {
                continue;
            };
            let Ok(positions) = read_vec3_f32(parsed, pos_acc) else {
                continue;
            };
            let Ok(uvs) = read_vec2_f32(parsed, uv_acc) else {
                continue;
            };
            if positions.len() != uvs.len() || positions.is_empty() {
                continue;
            }
            let indices = if let Some(idx_acc) = prim.indices {
                let Ok(idxs) = read_indices(parsed, idx_acc) else {
                    continue;
                };
                idxs
            } else {
                (0..positions.len() as u32).collect()
            };
            if indices.len() % 3 != 0 || indices.iter().any(|&idx| idx as usize >= positions.len()) {
                continue;
            }

            any_uv_prim = true;
            let mut tiled = false;
            for uv in &uvs {
                if uv[0] < -1e-3 || uv[0] > 1.0 + 1e-3 || uv[1] < -1e-3 || uv[1] > 1.0 + 1e-3 {
                    tiled = true;
                    break;
                }
            }
            let cidx = cached_meshes[mi].len();
            by_mat.entry(prim.material).or_default().push(cidx);
            cached_meshes[mi].push(CachedPrim {
                positions,
                uvs,
                indices,
                material: prim.material,
                tiled,
            });
        }

        let mut mat_keys: Vec<Option<usize>> = by_mat.keys().copied().collect();
        mat_keys.sort_unstable();

        for mat_opt in mat_keys {
            let pidxs = &by_mat[&mat_opt];
            let (base_img, any_img) = resolve_material_image_info(parsed, images, mat_opt);
            let (tex_w, tex_h, rw, rh) = if let Some(img) = any_img {
                (img.orig_width, img.orig_height, img.thumb_width, img.thumb_height)
            } else {
                (512, 512, 512, 512)
            };

            let mut prims_ref = Vec::with_capacity(pidxs.len());
            let mut group_tiled = false;
            for &pi in pidxs {
                let cp = &cached_meshes[mi][pi];
                if cp.tiled {
                    group_tiled = true;
                }
                prims_ref.push(UvTri {
                    uvs: &cp.uvs,
                    indices: &cp.indices,
                });

                // Texel density per non-degenerate 3D triangle
                let tex_area_px = (tex_w as f64) * (tex_h as f64);
                for tri in cp.indices.chunks_exact(3) {
                    let i0 = tri[0] as usize;
                    let i1 = tri[1] as usize;
                    let i2 = tri[2] as usize;
                    let p0 = DVec3::from_array(cp.positions[i0].map(|v| v as f64));
                    let p1 = DVec3::from_array(cp.positions[i1].map(|v| v as f64));
                    let p2 = DVec3::from_array(cp.positions[i2].map(|v| v as f64));
                    let area_3d = 0.5 * (p1 - p0).cross(p2 - p0).length();
                    if area_3d <= 1e-12 {
                        continue;
                    }
                    let u0 = cp.uvs[i0];
                    let u1 = cp.uvs[i1];
                    let u2 = cp.uvs[i2];
                    let du1 = u1[0] as f64 - u0[0] as f64;
                    let dv1 = u1[1] as f64 - u0[1] as f64;
                    let du2 = u2[0] as f64 - u0[0] as f64;
                    let dv2 = u2[1] as f64 - u0[1] as f64;
                    let area_uv = 0.5 * (du1 * dv2 - dv1 * du2).abs();
                    let dens = ((area_uv * tex_area_px) / area_3d).sqrt();
                    if dens.is_finite() {
                        densities.push(dens);
                    }
                }
            }

            let subject = if by_mat.len() > 1 {
                if let Some(m_idx) = mat_opt {
                    format!("{mname}.mat[{m_idx}]")
                } else {
                    mname.clone()
                }
            } else {
                mname.clone()
            };

            if require_unique && group_tiled {
                receipt.add_finding(
                    Severity::Fail,
                    "UV_OUT_OF_BOUNDS",
                    &subject,
                    "TEXCOORD_0 contains coordinates outside [0, 1] while require_unique_uvs=true",
                );
            }

            let raster = raster_cache.get(&prims_ref, rw, rh, group_tiled);
            let (counts, covered, overlapped) = (&raster.0, raster.1, raster.2);
            let overlap_frac = if covered > 0 {
                overlapped as f64 / covered as f64
            } else {
                0.0
            };
            w3.max_mesh_uv_overlap = w3.max_mesh_uv_overlap.max(overlap_frac);

            if overlap_frac > 0.02 {
                let sev = if require_unique {
                    Severity::Fail
                } else if intent.is_none() {
                    Severity::Review
                } else {
                    Severity::Info
                };
                receipt.add_finding(
                    sev,
                    "UV_OVERLAP",
                    &subject,
                    format!(
                        "intra-mesh UV overlap {:.4} ({overlapped}/{covered} texels at {rw}x{rh}) > 0.02",
                        overlap_frac
                    ),
                );
            }

            if !group_tiled && covered > 0 {
                let cov_frac = covered as f64 / ((rw as f64) * (rh as f64));
                if (0.01..=0.97).contains(&cov_frac) {
                    if let Some(albedo) = base_img {
                        if !check_albedo_padding_ok(&counts, rw, rh, albedo) {
                            w3.padding_bad_count += 1;
                            let sev = if require_unique {
                                Severity::Fail
                            } else {
                                Severity::Info
                            };
                            receipt.add_finding(
                                sev,
                                "UV_PADDING_BAD",
                                &subject,
                                "UV island border dilation padding share < 0.85 on albedo image",
                            );
                        }
                    }
                }
            }
        }
    }

    if !densities.is_empty() {
        densities.sort_by(|a, b| a.total_cmp(b));
        w3.min_texel_density_px_per_m = densities[0];
        w3.median_texel_density_px_per_m = densities[densities.len() / 2];
    }

    // Cross-instance / multi-mesh shared-material overlap audit (Info only)
    let mut shared_mats: Vec<usize> = mat_node_prims
        .iter()
        .filter_map(|(&mat_idx, refs)| (refs.len() >= 2).then_some(mat_idx))
        .collect();
    shared_mats.sort_unstable();

    for mat_idx in shared_mats {
        let refs = &mat_node_prims[&mat_idx];
        let (_, any_img) = resolve_material_image_info(parsed, images, Some(mat_idx));
        let (rw, rh) = if let Some(img) = any_img {
            (img.thumb_width, img.thumb_height)
        } else {
            (512, 512)
        };

        let mut prims_ref = Vec::new();
        let mut group_tiled = false;
        for &(mi, _pi) in refs {
            for cp in &cached_meshes[mi] {
                if cp.material == Some(mat_idx) {
                    if cp.tiled {
                        group_tiled = true;
                    }
                    prims_ref.push(UvTri {
                        uvs: &cp.uvs,
                        indices: &cp.indices,
                    });
                }
            }
        }
        if prims_ref.len() < 2 {
            continue;
        }
        let (_counts, covered, overlapped) = rasterize_uv_shared_exact(&prims_ref, rw, rh, group_tiled, &mut raster_cache);
        let shared_overlap = if covered > 0 {
            overlapped as f64 / covered as f64
        } else {
            0.0
        };
        w3.shared_material_uv_overlap = w3.shared_material_uv_overlap.max(shared_overlap);
        if shared_overlap > 0.02 {
            let mat_name = root
                .materials
                .get(mat_idx)
                .and_then(|m| m.name.clone())
                .unwrap_or_else(|| format!("material[{mat_idx}]"));
            receipt.add_finding(
                Severity::Info,
                "SHARED_MAT_UV_OVERLAP",
                &mat_name,
                format!(
                    "cross-instance/multi-mesh shared-material UV overlap {:.4} across {} primitive instances",
                    shared_overlap,
                    refs.len()
                ),
            );
        }
    }

    if require_unique && !any_uv_prim && !root.meshes.is_empty() {
        receipt.add_finding(
            Severity::Fail,
            "MISSING_REQUIRED_UVS",
            "uvs",
            "IntentSpec requires unique UVs, but GLB contains no valid TEXCOORD_0 primitives",
        );
    }

    any_uv_prim || require_unique
}

#[cfg(test)]
mod ktx2_tests {
    use crate::{verify_glb, GateStatus, IntentSpec};
    use serde_json::json;

    fn make_minimal_ktx2(w: u32, h: u32, vk_format: u32, levels: u32, transfer_fn: u8) -> Vec<u8> {
        let dfd_off = 80 + 24 * levels as usize;
        let rgba=matches!(vk_format,37|43|44|50);
        let dfd_len=if rgba {92usize}else{44usize};
        let data_off = (dfd_off + dfd_len + 15) & !15;
        let sizes:Vec<usize>=(0..levels).map(|i| {
            let x=(w>>i).max(1) as usize;
            let y=(h>>i).max(1) as usize;
            if matches!(vk_format,37|43|44|50){x*y*4}else{x.div_ceil(4)*y.div_ceil(4)*16}
        }).collect();
        let mut out=vec![0u8;data_off+sizes.iter().sum::<usize>()];
        out[0..12].copy_from_slice(&super::KTX2_SIG);
        out[12..16].copy_from_slice(&vk_format.to_le_bytes());
        out[16..20].copy_from_slice(&1u32.to_le_bytes());
        out[20..24].copy_from_slice(&w.to_le_bytes());
        out[24..28].copy_from_slice(&h.to_le_bytes());
        out[36..40].copy_from_slice(&1u32.to_le_bytes()); // faces
        out[40..44].copy_from_slice(&levels.to_le_bytes());
        out[48..52].copy_from_slice(&(dfd_off as u32).to_le_bytes());
        out[52..56].copy_from_slice(&(dfd_len as u32).to_le_bytes());
        let mut off=data_off;
        for i in (0..levels as usize).rev() {
            let len=sizes[i];
            let idx=80+i*24;
            out[idx..idx+8].copy_from_slice(&(off as u64).to_le_bytes());
            out[idx+8..idx+16].copy_from_slice(&(len as u64).to_le_bytes());
            out[idx+16..idx+24].copy_from_slice(&(len as u64).to_le_bytes());
            out[off..off+len].fill(0xAA);
            off+=len;
        }
        // DFD totalSize + Basic block header (version 2)
        out[dfd_off..dfd_off + 4].copy_from_slice(&(dfd_len as u32).to_le_bytes());
        out[dfd_off + 8..dfd_off + 10].copy_from_slice(&2u16.to_le_bytes());
        out[dfd_off + 10..dfd_off + 12].copy_from_slice(&((dfd_len-4) as u16).to_le_bytes());
        out[dfd_off+12]=if rgba{1}else{134};
        out[dfd_off+13]=1;
        out[dfd_off+14]=transfer_fn;
        if rgba {
            out[dfd_off+20]=4;
            for (i,channel) in [0u8,1,2,15].into_iter().enumerate(){
                let sample=dfd_off+28+i*16;
                out[sample..sample+2].copy_from_slice(&((i*8) as u16).to_le_bytes());
                out[sample+2]=7;out[sample+3]=channel;
                out[sample+12..sample+16].copy_from_slice(&255u32.to_le_bytes());
            }
        } else {
            out[dfd_off+16]=3;out[dfd_off+17]=3;out[dfd_off+20]=16;
            out[dfd_off+30]=127;
            out[dfd_off+40..dfd_off+44].copy_from_slice(&u32::MAX.to_le_bytes());
        }
        out
    }

    fn build_textured_quad_glb(
        ktx_albedo: &[u8],
        ktx_normal: &[u8],
        include_ext_used: bool,
    ) -> Vec<u8> {
        let mut bin = Vec::new();
        let mut push_bv = |bytes: &[u8], target: Option<u32>, bvs: &mut Vec<serde_json::Value>| -> usize {
            while bin.len() % 4 != 0 {
                bin.push(0);
            }
            let off = bin.len();
            bin.extend_from_slice(bytes);
            let idx = bvs.len();
            let mut m = json!({ "buffer": 0, "byteOffset": off, "byteLength": bytes.len() });
            if let Some(t) = target {
                m["target"] = json!(t);
            }
            bvs.push(m);
            idx
        };

        let mut bvs = Vec::new();
        let pos: [[f32; 3]; 4] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]];
        let nrm: [[f32; 3]; 4] = [[0.0, 0.0, 1.0]; 4];
        let uv: [[f32; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let tan: [[f32; 4]; 4] = [[1.0, 0.0, 0.0, 1.0]; 4];
        let idx: [u32; 6] = [0, 1, 2, 0, 2, 3];

        let mut pos_b = Vec::new();
        for p in pos {
            for v in p {
                pos_b.extend_from_slice(&v.to_le_bytes());
            }
        }
        let mut nrm_b = Vec::new();
        for n in nrm {
            for v in n {
                nrm_b.extend_from_slice(&v.to_le_bytes());
            }
        }
        let mut uv_b = Vec::new();
        for u in uv {
            for v in u {
                uv_b.extend_from_slice(&v.to_le_bytes());
            }
        }
        let mut tan_b = Vec::new();
        for t in tan {
            for v in t {
                tan_b.extend_from_slice(&v.to_le_bytes());
            }
        }
        let mut idx_b = Vec::new();
        for i in idx {
            idx_b.extend_from_slice(&i.to_le_bytes());
        }

        let bv_pos = push_bv(&pos_b, Some(34962), &mut bvs);
        let bv_nrm = push_bv(&nrm_b, Some(34962), &mut bvs);
        let bv_uv = push_bv(&uv_b, Some(34962), &mut bvs);
        let bv_tan = push_bv(&tan_b, Some(34962), &mut bvs);
        let bv_idx = push_bv(&idx_b, Some(34963), &mut bvs);
        let bv_alb = push_bv(ktx_albedo, None, &mut bvs);
        let bv_nrm_tex = push_bv(ktx_normal, None, &mut bvs);
        while bin.len() % 4 != 0 {
            bin.push(0);
        }

        let mut root = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "name": "quad", "mesh": 0 }],
            "meshes": [{
                "name": "quad",
                "primitives": [{
                    "attributes": { "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2, "TANGENT": 3 },
                    "indices": 4,
                    "material": 0
                }]
            }],
            "materials": [{
                "name": "mat",
                "pbrMetallicRoughness": {
                    "baseColorTexture": { "index": 0 },
                    "metallicFactor": 0.0,
                    "roughnessFactor": 0.5
                },
                "normalTexture": { "index": 1 }
            }],
            "textures": [
                { "sampler": 0, "extensions": { "KHR_texture_basisu": { "source": 0 } } },
                { "sampler": 0, "extensions": { "KHR_texture_basisu": { "source": 1 } } }
            ],
            "images": [
                { "name": "alb", "bufferView": bv_alb, "mimeType": "image/ktx2" },
                { "name": "nrm", "bufferView": bv_nrm_tex, "mimeType": "image/ktx2" }
            ],
            "samplers": [{ "magFilter": 9729, "minFilter": 9987, "wrapS": 10497, "wrapT": 10497 }],
            "accessors": [
                { "bufferView": bv_pos, "componentType": 5126, "count": 4, "type": "VEC3", "min": [0.0, 0.0, 0.0], "max": [1.0, 1.0, 0.0] },
                { "bufferView": bv_nrm, "componentType": 5126, "count": 4, "type": "VEC3" },
                { "bufferView": bv_uv, "componentType": 5126, "count": 4, "type": "VEC2" },
                { "bufferView": bv_tan, "componentType": 5126, "count": 4, "type": "VEC4" },
                { "bufferView": bv_idx, "componentType": 5125, "count": 6, "type": "SCALAR" }
            ],
            "bufferViews": bvs,
            "buffers": [{ "byteLength": bin.len() }]
        });
        if include_ext_used {
            root["extensionsUsed"] = json!(["KHR_texture_basisu"]);
            root["extensionsRequired"] = json!(["KHR_texture_basisu"]);
        }

        let mut j = serde_json::to_vec(&root).unwrap();
        while j.len() % 4 != 0 {
            j.push(b' ');
        }
        let total = 12 + 8 + j.len() + 8 + bin.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&0x4654_6C67u32.to_le_bytes());
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(j.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
        out.extend_from_slice(&j);
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x004E_4942u32.to_le_bytes());
        out.extend_from_slice(&bin);
        out
    }

    #[test]
    fn ktx2_validation_checks_pot_mips_colorspace_extension_and_intent() {
        let intent = IntentSpec {
            open_parts: vec!["quad".into()],
            require_textures: true,
            require_ktx2: true,
            ..Default::default()
        };
        let alb_ok = make_minimal_ktx2(16, 16, 146, 5, 2); // BC7_SRGB
        let nrm_ok = make_minimal_ktx2(16, 16, 145, 5, 1); // BC7_UNORM
        let glb_ok = build_textured_quad_glb(&alb_ok, &nrm_ok, true);
        let r_ok = verify_glb(&glb_ok, Some(&intent), None);
        assert_eq!(r_ok.gate, GateStatus::PassScope, "findings: {:?}", r_ok.findings);

        // Missing mipmaps on >4px texture fails
        let alb_nomip = make_minimal_ktx2(16, 16, 146, 1, 2);
        let glb_nomip = build_textured_quad_glb(&alb_nomip, &nrm_ok, true);
        let r_nomip = verify_glb(&glb_nomip, Some(&intent), None);
        assert_eq!(r_nomip.gate, GateStatus::Fail);
        assert!(r_nomip.has_finding_code("KTX2_MISSING_MIPMAPS"));

        // Colorspace mismatch fails (linear albedo, sRGB normal)
        let glb_cs = build_textured_quad_glb(&nrm_ok, &alb_ok, true);
        let r_cs = verify_glb(&glb_cs, Some(&intent), None);
        assert_eq!(r_cs.gate, GateStatus::Fail);
        assert!(r_cs.has_finding_code("KTX2_COLORSPACE_MISMATCH"));

        // NPOT KTX2 triggers NPOT_TEXTURE
        let alb_npot = make_minimal_ktx2(12, 12, 146, 4, 2);
        let glb_npot = build_textured_quad_glb(&alb_npot, &nrm_ok, true);
        let r_npot = verify_glb(&glb_npot, Some(&intent), None);
        assert!(r_npot.has_finding_code("NPOT_TEXTURE"));
        assert_eq!(r_npot.wave2_metrics.as_ref().unwrap().npot_texture_count, 1);

        // Missing extensionsUsed fails
        let glb_no_ext = build_textured_quad_glb(&alb_ok, &nrm_ok, false);
        let r_no_ext = verify_glb(&glb_no_ext, Some(&intent), None);
        assert_eq!(r_no_ext.gate, GateStatus::Fail);
        assert!(r_no_ext.has_finding_code("GLTF_MISSING_EXTENSION_USED"));
    }

    #[test]
    fn strict_png_end_crc_trailing_and_fake_dimensions() {
        let good=vec![137,80,78,71,13,10,26,10,0,0,0,13,73,72,68,82,0,0,0,1,0,0,0,1,8,6,0,0,0,31,21,196,137,0,0,0,13,73,68,65,84,120,156,99,96,100,98,254,15,0,1,20,1,6,214,185,166,69,0,0,0,0,73,69,78,68,174,66,96,130];
        assert!(super::decode_png_checked(&good).is_ok());
        let mut bad=good.clone();*bad.last_mut().unwrap()^=1;
        assert!(super::decode_png_checked(&bad).is_err());
        let mut trailing=good.clone();trailing.extend_from_slice(b"junk");
        assert!(super::decode_png_checked(&trailing).is_err());
        let fake=hex("89504e470d0a1a0a0000000d4948445200001000000010000806000000f2a324170000000d49444154789c63606462fe0f0001140106d6b9a6450000000049454e44ae426082");
        assert!(super::decode_png_checked(&fake).is_err());
    }
    #[test]
    fn checked_png_dimensions_uses_the_complete_decoder() {
        // The wrapper only proves format/dimensions; shape and budget policy
        // remain with the caller. A rectangular 2x1 RGB PNG is valid here.
        let compressed = png_test_zlib(&[0, 1, 2, 3, 4, 5, 6]);
        let good = png_test_image(2, 1, 8, 2, 0, &[&compressed]);
        assert_eq!(super::checked_png_dimensions(&good), Ok((2, 1)));

        let mut bad_crc = good.clone();
        *bad_crc.last_mut().unwrap() ^= 1;
        let mut trailing = good.clone();
        trailing.extend_from_slice(b"junk");
        let short = &good[..33];
        let wrong_rows = png_test_image(2, 2, 8, 2, 0, &[&compressed]);
        let cases: [&[u8]; 4] = [&bad_crc, &trailing, short, &wrong_rows];
        for bytes in cases {
            let expected = super::decode_png_checked(bytes).map(|(_, info)| (info.width, info.height));
            assert!(expected.is_err());
            assert_eq!(super::checked_png_dimensions(bytes), expected);
        }
    }
    // Exact CRC for small authored test chunks; production CRC checking is
    // still the independent png decoder with checksums enabled.
    fn png_test_chunk(out:&mut Vec<u8>, kind:&[u8;4], data:&[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);out.extend_from_slice(data);
        let mut crc=!0u32;
        for &b in kind.iter().chain(data) {
            crc^=b as u32;
            for _ in 0..8 { crc=(crc>>1) ^ (0xedb88320 & 0u32.wrapping_sub(crc&1)); }
        }
        out.extend_from_slice(&(!crc).to_be_bytes());
    }
    fn png_test_zlib(raw:&[u8])->Vec<u8> {
        use std::io::Write;
        let mut enc=flate2::write::ZlibEncoder::new(Vec::new(),flate2::Compression::default());
        enc.write_all(raw).unwrap();enc.finish().unwrap()
    }
    fn png_test_image(w:u32,h:u32,depth:u8,color:u8,interlace:u8,parts:&[&[u8]])->Vec<u8>{
        let mut png=super::PNG_SIG.to_vec();
        let mut ihdr=Vec::new();
        ihdr.extend_from_slice(&w.to_be_bytes());ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[depth,color,0,0,interlace]);
        png_test_chunk(&mut png,b"IHDR",&ihdr);
        if color==3 {png_test_chunk(&mut png,b"PLTE",&[0,0,0,255,255,255]);}
        for part in parts {png_test_chunk(&mut png,b"IDAT",part);}
        png_test_chunk(&mut png,b"IEND",&[]);
        png
    }
    #[test]
    fn strict_png_idat_exact_stream_and_filter() {
        // One 1x1 RGB8 row: filter zero + three source bytes.
        let raw=[0,1,2,3];
        let valid=png_test_zlib(&raw);
        for split in 0..=valid.len(){
            let p=png_test_image(1,1,8,2,0,&[&valid[..split],b"", &valid[split..]]);
            let (decoded,_)=super::decode_png_checked(&p).unwrap();
            assert_eq!(decoded,[1,2,3]);
        }
        let extra=png_test_zlib(&[0,1,2,3,0,1,2,3]);
        let short=png_test_zlib(&[0,1,2]);
        let bad_filter=png_test_zlib(&[5,1,2,3]);
        for c in [&extra,&short,&bad_filter] {
            assert!(super::decode_png_checked(&png_test_image(1,1,8,2,0,&[c])).is_err());
        }
        let mut junk=valid.clone();junk.extend_from_slice(b"junk");
        assert!(super::decode_png_checked(&png_test_image(1,1,8,2,0,&[&junk])).is_err());
        assert!(super::decode_png_checked(&png_test_image(1,1,8,2,0,&[&valid,&extra])).is_err());
        assert!(super::decode_png_checked(&png_test_image(1,1,8,2,0,&[&valid[..valid.len()-1]])).is_err());
        let mut adler=valid.clone();*adler.last_mut().unwrap()^=1;
        assert!(super::decode_png_checked(&png_test_image(1,1,8,2,0,&[&adler])).is_err());
    }
    #[test]
    fn strict_png_idat_packed_and_adam7() {
        // Independent hand-counted Adam7 rows for 9x7 grayscale 1-bit.
        // Per-pass widths 2,1,3,2,5,4,9 and heights 1,1,1,2,2,4,3.
        // Includes filter byte and ceil(width/8) packed bytes.
        let rows=[2usize,2,2,2,2,2,2,2,2,2,2,3,3,3];
        let raw=vec![0u8;rows.iter().sum()];
        let c=png_test_zlib(&raw);
        let pieces:Vec<_>=c.chunks(1).collect();
        let (decoded,_)=super::decode_png_checked(&png_test_image(9,7,1,0,1,&pieces)).unwrap();
        assert_eq!(decoded,vec![0u8;63]);
        let mut extra=raw.clone();extra.push(0);
        let c_extra=png_test_zlib(&extra);
        let c_short=png_test_zlib(&raw[..raw.len()-1]);
        for c in [&c_extra,&c_short] {
            assert!(super::decode_png_checked(&png_test_image(9,7,1,0,1,&[c])).is_err());
        }
        // 9x7 noninterlaced: each packed row must round up to two bytes.
        let c=png_test_zlib(&[0u8;21]);
        assert_eq!(super::decode_png_checked(&png_test_image(9,7,1,3,0,&[&c])).unwrap().0,vec![0u8;189]);
        // 16-bit RGBA scanlines cross the inflater's 64KiB output boundary.
        let raw=vec![0u8;(257*8+1)*129];
        let c=png_test_zlib(&raw);
        let pieces:Vec<_>=c.chunks(3).collect();
        assert_eq!(super::decode_png_checked(&png_test_image(257,129,16,6,0,&pieces)).unwrap().0.len(),257*129*4);
    }

    fn hex(s:&str)->Vec<u8>{
        s.as_bytes().chunks_exact(2).map(|p|u8::from_str_radix(std::str::from_utf8(p).unwrap(),16).unwrap()).collect()
    }
    #[test]
    fn jpeg_bad_signature_and_marker_framing() {
        assert!(super::jpeg_frame(b"not an image").is_err());
        assert!(super::jpeg_frame(&[0xff,0xd8,0xff,0xd9]).is_err());
        // A structurally framed stream, explicitly NOT decoded as pixels.
        let j=hex("ffd8ffc0000b080001000101011100ffda0008010100003f0001ffd9");
        assert!(super::jpeg_frame(&j).is_ok());
        let mut t=j.clone();t.push(0);assert!(super::jpeg_frame(&t).is_err());
    }
    /// 64 by 64, uneven round one colour.
    fn jpeg_of(rgb:[u8;3])->Vec<u8>{
        let px:Vec<u8>=(0..64*64u32).flat_map(|i|{
            let by=(i.wrapping_mul(2654435761)>>28) as u8;
            rgb.map(|c|c.saturating_add(by).saturating_sub(8))
        }).collect();
        let mut out=Vec::new();
        jpeg_encoder::Encoder::new(&mut out,92).encode(&px,64,64,jpeg_encoder::ColorType::Rgb).unwrap();
        out
    }
    fn scan_start(j:&[u8])->usize{j.windows(2).position(|w|w==[0xff,0xda]).unwrap()+14}
    /// A material with a colour and a normal picture, and nothing else.
    fn glb_with(color:&[u8],normal:&[u8])->Vec<u8>{
        let pad=|v:&mut Vec<u8>,b:u8|while v.len()%4!=0{v.push(b)};
        let mut bin=color.to_vec();pad(&mut bin,0);
        let at=bin.len();bin.extend(normal);pad(&mut bin,0);
        let mut text=serde_json::to_vec(&serde_json::json!({
            "asset":{"version":"2.0"},"buffers":[{"byteLength":bin.len()}],
            "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":color.len()},{"buffer":0,"byteOffset":at,"byteLength":normal.len()}],
            "images":[{"bufferView":0,"mimeType":"image/jpeg"},{"bufferView":1,"mimeType":"image/jpeg"}],
            "textures":[{"source":0},{"source":1}],
            "materials":[{"pbrMetallicRoughness":{"baseColorTexture":{"index":0}},"normalTexture":{"index":1}}]
        })).unwrap();
        pad(&mut text,32);
        let mut out=Vec::new();
        for w in [0x4654_6C67u32,2,(28+text.len()+bin.len()) as u32,text.len() as u32,0x4E4F_534A]{out.extend(w.to_le_bytes())}
        out.extend(text);out.extend((bin.len() as u32).to_le_bytes());out.extend(0x004E_4942u32.to_le_bytes());out.extend(bin);
        out
    }
    #[test]
    fn skipping_uv_skips_only_thumbnails_and_preserves_image_diagnostics() {
        let color = jpeg_of([200, 40, 20]);
        let normal = jpeg_of([128, 128, 255]);
        for (bytes, code) in [
            (glb_with(&color, &normal), None),
            (glb_with(&color, &color), Some("INVALID_NORMAL_MAP")),
            (glb_with(&color[..color.len() - 2], &normal), Some("JPEG_DECODE_ERROR")),
        ] {
            let mut full = crate::QaReceipt::new_verification_draft(String::new(), None, false);
            let parsed = crate::glb::parse_glb(&bytes, &mut full).unwrap();
            let mut quick = full.clone();
            let mut before = crate::Wave2QaMetrics::default();
            let mut after = crate::Wave2QaMetrics::default();
            let thumbs = super::analyze_textures_and_images(&parsed, None, &mut full, &mut before);
            let empty = super::inspect_images(&parsed, None, &mut quick, &mut after, false);
            assert_eq!(thumbs[1].as_ref().unwrap().thumb_rgba.len(), 64 * 64 * 4);
            assert!(empty.iter().all(Option::is_none));
            assert_eq!(full, quick);
            assert_eq!(before, after);
            if let Some(code) = code {
                let report = crate::verify_glb_without_uv(&bytes);
                assert!(report.findings.iter().any(|f| f.code == code));
            }
        }
    }

    #[test]
    fn verification_borrows_embedded_bytes_and_decodes_data_uris() {
        use crate::glb::{image_bytes, parse_glb, read_image_bytes};
        use std::borrow::Cow;

        let color = jpeg_of([200, 40, 20]);
        let bytes = glb_with(&color, &color);
        let mut receipt = crate::QaReceipt::new_verification_draft(String::new(), None, false);
        let mut parsed = parse_glb(&bytes, &mut receipt).unwrap();
        assert!(matches!(image_bytes(&parsed, 0).unwrap(), Cow::Borrowed(_)));
        assert_eq!(read_image_bytes(&parsed, 0).unwrap(), color);
        parsed.root.images[0].buffer_view = Some(usize::MAX);
        assert!(image_bytes(&parsed, 0).is_err());
        parsed.root.images[0].buffer_view = None;
        parsed.root.images[0].uri = Some("data:image/jpeg;base64,AQID".into());
        assert!(matches!(image_bytes(&parsed, 0).unwrap(), Cow::Owned(_)));
        assert_eq!(read_image_bytes(&parsed, 0).unwrap(), [1, 2, 3]);
    }

    #[test]
    fn jpeg_pixels_are_decoded_and_damage_is_found() {
        let (good,normal)=(jpeg_of([200,40,20]),jpeg_of([128,128,255]));
        assert_eq!(super::jpeg_frame(&good).unwrap(),(64,64,3));
        let (px,info)=super::decode_jpeg_checked(&good).unwrap();
        assert_eq!((info.width,info.height,px.len()),(64,64,64*64*3));
        for (k,want) in [200.0,40.0,20.0].into_iter().enumerate() {
            let mean=px.chunks_exact(3).map(|p|f64::from(p[k])).sum::<f64>()/4096.0;
            assert!((mean-want).abs()<4.0,"channel {k}: {mean}");
        }
        // whole markers round a picture that stops half way
        let mut cut=good.clone();
        let keep=cut.len()-2;
        cut.drain(keep-(keep-scan_start(&good))/2..keep);
        assert!(super::jpeg_frame(&cut).is_ok());
        assert!(super::decode_jpeg_checked(&cut).is_err());

        let intent=reze_types::IntentSpec{require_textures:true,..Default::default()};
        let raw=serde_json::to_vec(&intent).unwrap();
        let receipt=crate::verify_glb(&glb_with(&good,&normal),Some(&intent),Some(&raw));
        let codes:Vec<_>=receipt.findings.iter().map(|f|f.code.as_str()).collect();
        assert!(receipt.coverage_complete,"{codes:?}");
        assert!(!codes.iter().any(|c|c.contains("JPEG")),"{codes:?}");
        let has=|glb:Vec<u8>,code:&str|crate::verify_glb(&glb,None,None).findings.iter().any(|f|f.code==code);
        assert!(has(glb_with(&cut,&normal),"JPEG_DECODE_ERROR"));
        assert!(has(glb_with(&good,&good),"INVALID_NORMAL_MAP"));
    }
    fn packed_mips(raw:&[u8],scheme:u32,mutate:impl Fn(usize,&mut Vec<u8>))->Vec<u8>{
        use std::io::Write;
        let levels=u32::from_le_bytes(raw[40..44].try_into().unwrap()) as usize;
        let dfd=u32::from_le_bytes(raw[48..52].try_into().unwrap()) as usize;
        let dfd_len=u32::from_le_bytes(raw[52..56].try_into().unwrap()) as usize;
        let mut out=raw[..dfd+dfd_len].to_vec();out[44..48].copy_from_slice(&scheme.to_le_bytes());
        for i in (0..levels).rev(){
            let base=80+i*24;
            let get=|p|u64::from_le_bytes(raw[p..p+8].try_into().unwrap()) as usize;
            let start=get(base);let count=get(base+8);
            let original=&raw[start..start+count];
            let mut b=match scheme {
                2=>zstd::stream::encode_all(original,1).unwrap(),
                3=>{let mut w=flate2::write::ZlibEncoder::new(Vec::new(),flate2::Compression::fast());w.write_all(original).unwrap();w.finish().unwrap()},
                _=>unreachable!()
            };
            mutate(i,&mut b);
            let off=out.len();
            out[base..base+8].copy_from_slice(&(off as u64).to_le_bytes());
            out[base+8..base+16].copy_from_slice(&(b.len() as u64).to_le_bytes());
            out.extend_from_slice(&b);
        }out
    }
    #[test]
    fn ktx_exact_mip_lengths_overlap_dfd_and_bounded_compression() {
        let good=make_minimal_ktx2(16,16,146,5,2);
        assert!(super::parse_ktx2_header_and_dfd(&good).unwrap().fully_verified);
        let rgba=make_minimal_ktx2(16,16,43,5,2);
        assert!(super::parse_ktx2_header_and_dfd(&rgba).unwrap().fully_verified);
        let mut fake=good.clone();fake[20..24].copy_from_slice(&4096u32.to_le_bytes());fake[24..28].copy_from_slice(&4096u32.to_le_bytes());
        assert!(super::parse_ktx2_header_and_dfd(&fake).unwrap_err().contains("required"));
        let mut overlap=good.clone();let off=overlap[80..88].to_vec();overlap[104..112].copy_from_slice(&off);
        assert!(super::parse_ktx2_header_and_dfd(&overlap).unwrap_err().contains("overlap"));
        let mut zero=good.clone();let off=u64::from_le_bytes(zero[80..88].try_into().unwrap()) as usize;zero[off]=0;
        assert!(super::parse_ktx2_header_and_dfd(&zero).unwrap_err().contains("mode"));
        for scheme in [2,3] {
            let base=packed_mips(&rgba,scheme,|_,_|{});
            assert!(super::parse_ktx2_header_and_dfd(&base).unwrap().fully_verified);
            let tail=packed_mips(&rgba,scheme,|i,b|if i==0{b.extend_from_slice(b"junk")});
            assert!(super::parse_ktx2_header_and_dfd(&tail).is_err());
            let trunc=packed_mips(&rgba,scheme,|i,b|if i==0{b.pop();});
            assert!(super::parse_ktx2_header_and_dfd(&trunc).is_err(),"truncated scheme {scheme} parsed");
            let overrun=packed_mips(&rgba,scheme,|i,b|if i==0{
                let mut raw=vec![0xAA;16*16*4+1];
                if scheme==2{*b=zstd::stream::encode_all(raw.as_slice(),1).unwrap()}
                else {use std::io::Write;let mut w=flate2::write::ZlibEncoder::new(Vec::new(),flate2::Compression::fast());w.write_all(&mut raw).unwrap();*b=w.finish().unwrap()}
            });
            assert!(super::parse_ktx2_header_and_dfd(&overrun).is_err());
        }
    }

}
