// Copied from Rust3D (crates/r3d-io/src/fbx/file.rs), commit 086a3a6. Licence: MIT OR Apache-2.0 (see THIRD-PARTY.md).
// Changes for Reze: the writing half only.
#![allow(dead_code)]
use anyhow::{Context, Result};
use std::io::Write;


#[derive(Clone, Debug, PartialEq)]
pub enum Prop {
	Bool(bool),
	I16(i16),
	I32(i32),
	I64(i64),
	F32(f32),
	F64(f64),
	Str(String),
	Raw(Vec<u8>),
	F32s(Vec<f32>),
	F64s(Vec<f64>),
	I32s(Vec<i32>),
	I64s(Vec<i64>),
	Bools(Vec<u8>),
}
macro_rules! from {
	($($t:ty => $v:ident),*) => { $(impl From<$t> for Prop { fn from(v: $t) -> Prop { Prop::$v(v.into()) } })* };
}
from!(bool => Bool, i32 => I32, i64 => I64, f32 => F32, f64 => F64, String => Str, &str => Str, Vec<f64> => F64s, Vec<i32> => I32s, Vec<i64> => I64s, Vec<f32> => F32s, Vec<u8> => Raw);
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
	pub name: String,
	pub props: Vec<Prop>,
	pub kids: Vec<Node>,
}
impl Node {
	pub fn new(name: &str) -> Node {
		Node { name: name.into(), ..Default::default() }
	}
	/// A record with one value.
	pub fn of(name: &str, v: impl Into<Prop>) -> Node {
		Node { name: name.into(), props: vec![v.into()], kids: vec![] }
	}
	pub fn with(mut self, v: impl Into<Prop>) -> Node {
		self.props.push(v.into());
		self
	}
	pub fn put(&mut self, n: Node) -> &mut Node {
		self.kids.push(n);
		self
	}
}

const MAGIC: &[u8] = b"Kaydara FBX Binary  \0\x1a\0";

// ---- writing
pub fn write(root: &Node, version: u32) -> Result<Vec<u8>> {
	let mut o = MAGIC.to_vec();
	o.extend(version.to_le_bytes());
	for k in &root.kids {
		put(&mut o, k, false)?;
	}
	o.extend([0; 13]);
	// the footer every reader of the format expects
	o.extend([0xfa, 0xbc, 0xab, 0x09, 0xd0, 0xc8, 0xd4, 0x66, 0xb1, 0x76, 0xfb, 0x83, 0x1c, 0xf7, 0x26, 0x7e, 0, 0, 0, 0]);
	let n = 16 - o.len() % 16;
	o.resize(o.len() + n, 0);
	o.extend(version.to_le_bytes());
	o.resize(o.len() + 120, 0);
	o.extend([0xf8, 0x5a, 0x8c, 0x6a, 0xde, 0xf5, 0xd9, 0x7e, 0xec, 0xe9, 0x0c, 0xe3, 0x75, 0x8f, 0x29, 0x0b]);
	Ok(o)
}
fn put(o: &mut Vec<u8>, n: &Node, last: bool) -> Result<()> {
	let _ = last;
	let at = o.len();
	o.extend([0; 12]);
	o.push(n.name.len() as u8);
	o.extend(n.name.as_bytes());
	let a = o.len();
	for p in &n.props {
		prop(o, p)?;
	}
	let props = o.len() - a;
	if !n.kids.is_empty() || n.props.is_empty() {
		for k in &n.kids {
			put(o, k, false)?;
		}
		o.extend([0; 13]);
	}
	let end = u32::try_from(o.len()).context("the file would be larger than 4 GB")?;
	for (i, v) in [end, n.props.len() as u32, props as u32].iter().enumerate() {
		o[at + i * 4..at + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
	}
	Ok(())
}
fn prop(o: &mut Vec<u8>, p: &Prop) -> Result<()> {
	let mut list = |kind: u8, n: usize, b: Vec<u8>| -> Result<()> {
		o.push(kind);
		o.extend((n as u32).to_le_bytes());
		let packed = if b.len() > 128 {
			let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
			z.write_all(&b)?;
			Some(z.finish()?)
		} else {
			None
		};
		o.extend((packed.is_some() as u32).to_le_bytes());
		let b = packed.unwrap_or(b);
		o.extend((b.len() as u32).to_le_bytes());
		o.extend(b);
		Ok(())
	};
	match p {
		Prop::F32s(v) => return list(b'f', v.len(), v.iter().flat_map(|v| v.to_le_bytes()).collect()),
		Prop::F64s(v) => return list(b'd', v.len(), v.iter().flat_map(|v| v.to_le_bytes()).collect()),
		Prop::I32s(v) => return list(b'i', v.len(), v.iter().flat_map(|v| v.to_le_bytes()).collect()),
		Prop::I64s(v) => return list(b'l', v.len(), v.iter().flat_map(|v| v.to_le_bytes()).collect()),
		Prop::Bools(v) => return list(b'b', v.len(), v.clone()),
		Prop::Bool(v) => o.extend([b'C', *v as u8]),
		Prop::I16(v) => {
			o.push(b'Y');
			o.extend(v.to_le_bytes());
		}
		Prop::I32(v) => {
			o.push(b'I');
			o.extend(v.to_le_bytes());
		}
		Prop::I64(v) => {
			o.push(b'L');
			o.extend(v.to_le_bytes());
		}
		Prop::F32(v) => {
			o.push(b'F');
			o.extend(v.to_le_bytes());
		}
		Prop::F64(v) => {
			o.push(b'D');
			o.extend(v.to_le_bytes());
		}
		Prop::Str(v) => {
			o.push(b'S');
			o.extend((v.len() as u32).to_le_bytes());
			o.extend(v.as_bytes());
		}
		Prop::Raw(v) => {
			o.push(b'R');
			o.extend((v.len() as u32).to_le_bytes());
			o.extend(v);
		}
	}
	Ok(())
}

