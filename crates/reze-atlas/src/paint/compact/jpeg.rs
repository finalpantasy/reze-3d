//! Copy complete, aligned 8x8 blocks of Reze's own 4:4:4 scan JPEGs.
//! A second JPEG encode would soften the scan. Only DC differences depend
//! on block order. Copy the AC bit strings verbatim, without decoding pixels.
use super::{ExportSceneView, Leaf};
use super::super::pictures;
use reze_tex::picture::encode_jpeg;

struct Table {
    decode: Vec<(u8, u8)>,
    encode: [(u16, u8); 256],
}

impl Table {
    fn new(data: &[u8]) -> Option<Self> {
        let mut table = Table { decode: vec![(0, 0); 65536], encode: [(0, 0); 256] };
        let mut start = 0;
        let mut values = data.get(16..)?.iter();
        for (i, n) in data[..16].iter().enumerate() {
            let width = i + 1;
            for _ in 0..*n {
                let v = *values.next()?;
                let end = start + (65536 >> width);
                table.decode.get_mut(start..end)?.fill((v, width as u8));
                table.encode[v as usize] = ((start >> (16 - width)) as u16, width as u8);
                start = end;
            }
        }
        values.next().is_none().then_some(table)
    }

    fn next(&self, bits: &[u8], pos: &mut usize) -> Option<u8> {
        let (value, len) = self.decode[read(bits, *pos, 16)? as usize];
        *pos += len as usize;
        (len != 0).then_some(value)
    }

    fn put(&self, out: &mut Output, v: usize) -> Option<()> {
        let &(code, len) = self.encode.get(v)?;
        if len == 0 { return None; }
        out.emit(code, len);
        Some(())
    }
}

fn read(bits: &[u8], pos: usize, len: u8) -> Option<u16> {
    let i = pos / 8;
    let v = u32::from_be_bytes(bits.get(i..i + 4)?.try_into().ok()?);
    Some(((v << (pos % 8)) >> (32 - len)) as u16)
}

struct Output {
    data: Vec<u8>,
    pending: u32,
    count: u8,
}

impl Output {
    fn emit(&mut self, code: u16, len: u8) {
        self.pending = (self.pending << len) | u32::from(code);
        self.count += len;
        while self.count >= 8 {
            self.count -= 8;
            let byte = (self.pending >> self.count) as u8;
            self.data.push(byte);
            if byte == 255 { self.data.push(0); }
        }
    }
}

struct Format {
    header: Vec<u8>,
    frame: usize,
    dc: [Table; 2],
    ac: [Table; 2],
}

impl Format {
    // Take the tables from the encoder we actually built. Accept only this
    // exact single-scan format, even if the source came from the scan library.
    fn new() -> Option<Self> {
        let data = encode_jpeg(8, 8, &[128; 192]).ok()?;
        let mut tables = std::collections::BTreeMap::new();
        let mut frame = None;
        let mut i = 2;
        loop {
            let marker = *data.get(i + 1)?;
            let len = u16::from_be_bytes(data.get(i + 2..i + 4)?.try_into().ok()?) as usize;
            let segment = data.get(i + 4..i + 2 + len)?;
            match marker {
                0xc0 if segment == [8, 0, 8, 0, 8, 3, 0, 17, 0, 1, 17, 1, 2, 17, 1] => frame = Some(i + 5),
                0xc4 => { tables.insert(*segment.first()?, Table::new(&segment[1..])?); }
                0xdb | 0xe0 => {}
                0xda if segment == [3, 0, 0, 1, 17, 2, 17, 0, 63, 0] => {
                    return Some(Self {
                        header: data[..i + 2 + len].to_vec(), frame: frame?,
                        dc: [tables.remove(&0)?, tables.remove(&1)?],
                        ac: [tables.remove(&16)?, tables.remove(&17)?],
                    });
                }
                _ => return None,
            }
            i += len + 2;
        }
    }

    fn header(&self, [w, h]: [u32; 2]) -> Vec<u8> {
        let mut bytes = self.header.clone();
        bytes[self.frame..self.frame + 2].copy_from_slice(&(h as u16).to_be_bytes());
        bytes[self.frame + 2..self.frame + 4].copy_from_slice(&(w as u16).to_be_bytes());
        bytes
    }

    fn append(&self, bytes: &[u8], size: u32, bits: &mut Vec<u8>) -> Option<Vec<[Block; 3]>> {
        let payload = bytes.strip_prefix(self.header([size; 2]).as_slice())?.strip_suffix(&[255, 217])?;
        let mut pos = bits.len() * 8;
        let mut it = payload.iter();
        while let Some(&b) = it.next() {
            bits.push(b);
            if b == 255 && it.next() != Some(&0) { return None; }
        }
        let end = bits.len() * 8;
        bits.extend([0; 4]); // lookahead for the final short code
        let mut prev = [0i32; 3];
        let mut blocks = vec![[Block::default(); 3]; (size as usize / 8).pow(2)];
        for block in &mut blocks {
            for (k, part) in block.iter_mut().enumerate() {
                let channel = k.min(1);
                let n = self.dc[channel].next(bits, &mut pos)?;
                if n > 11 { return None; }
                if n != 0 {
                    let value = i32::from(read(bits, pos, n)?);
                    prev[k] += if value < 1 << (n - 1) { value + 1 - (1 << n) } else { value };
                    pos += n as usize;
                }
                let start = pos;
                let mut coefficient = 1;
                while coefficient < 64 {
                    let v = self.ac[channel].next(bits, &mut pos)?;
                    if v == 0 { break; }
                    coefficient += 1 + (v >> 4);
                    pos += (v & 15) as usize;
                }
                if coefficient > 64 || pos > end { return None; }
                *part = Block { dc: prev[k].try_into().ok()?, offset: start.try_into().ok()?, len: (pos - start).try_into().ok()? };
            }
        }
        (end - pos < 8).then_some(blocks)
    }
}

#[derive(Default, Clone, Copy)]
struct Block {
    dc: i16,
    offset: u32,
    len: u16,
}

pub(super) fn gather(model: &ExportSceneView<'_>, leaves: &[Leaf], wh: [u32; 2], role: usize) -> Option<Vec<u8>> {
    let format = Format::new()?;
    let mut bits = Vec::new();
    let [w, h] = wh.map(|x| x as usize / 8);
    let mut sheet = vec![[Block::default(); 3]; w * h];
    for l in leaves {
        let bytes = pictures(model.textures[l.texture?].1)[role];
        let blocks = format.append(bytes, l.size, &mut bits)?;
        let edge = l.size as i32 / 8;
        for t in &l.tiles {
            let [tw, th] = t.wh.map(|x| x as usize / 8);
            let [x, y] = t.at.map(|x| x as usize / 8);
            for j in 0..th {
                let row = (t.origin[1] / 8 + j as i32).rem_euclid(edge) * edge;
                for i in 0..tw {
                    let col = (t.origin[0] / 8 + i as i32).rem_euclid(edge);
                    sheet[(y + j) * w + x + i] = blocks[(row + col) as usize];
                }
            }
        }
    }
    let mut out = Output { data: format.header(wh), pending: 0, count: 0 };
    let mut prev = [0i32; 3];
    for block in sheet {
        for (k, b) in block.into_iter().enumerate() {
            let channel = k.min(1);
            let delta = i32::from(b.dc) - prev[k];
            prev[k] += delta;
            let n = (32 - delta.unsigned_abs().leading_zeros()) as u8;
            if n > 11 { return None; }
            format.dc[channel].put(&mut out, n as usize)?;
            if n != 0 {
                let v = if delta < 0 { delta - 1 + (1 << n) } else { delta };
                out.emit(v as u16, n);
            }
            if b.len == 0 {
                format.ac[channel].put(&mut out, 0)?;
            } else {
                let mut pos = b.offset as usize;
                let end = pos + b.len as usize;
                while pos < end {
                    let n = (end - pos).min(16) as u8;
                    out.emit(read(&bits, pos, n)?, n);
                    pos += n as usize;
                }
            }
        }
    }
    let pad = (8 - out.count) % 8;
    out.emit((1 << pad) - 1, pad);
    out.data.extend([255, 217]);
    Some(out.data)
}
