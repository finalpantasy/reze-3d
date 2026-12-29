//! Clean-room strict BVH (Biovision Hierarchy) motion-capture parser.

use crate::clip::{AnimClip, Interpolation, SourceBone, SourceRig, SrtKey, SrtTrack};
use crate::{invalid, CoordinateConfig, MocapError};
use glam::{DQuat, DVec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

const MAX_JOINTS: usize = 1024;
const MAX_DEPTH: usize = 128;
const MAX_FRAMES: usize = 100_000;
const MAX_CHANNELS_PER_JOINT: usize = 6;
const MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChannelKind {
    Xposition,
    Yposition,
    Zposition,
    Xrotation,
    Yrotation,
    Zrotation,
}

impl ChannelKind {
    fn parse(token: &str) -> Result<Self, MocapError> {
        match token {
            "Xposition" => Ok(Self::Xposition),
            "Yposition" => Ok(Self::Yposition),
            "Zposition" => Ok(Self::Zposition),
            "Xrotation" => Ok(Self::Xrotation),
            "Yrotation" => Ok(Self::Yrotation),
            "Zrotation" => Ok(Self::Zrotation),
            other => Err(invalid(format!("unknown BVH channel '{other}'"))),
        }
    }

    fn is_rotation(self) -> bool {
        matches!(self, Self::Xrotation | Self::Yrotation | Self::Zrotation)
    }

    fn rot_axis_index(self) -> Option<usize> {
        match self {
            Self::Xrotation => Some(0),
            Self::Yrotation => Some(1),
            Self::Zrotation => Some(2),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BvhJoint {
    pub name: String,
    pub parent_index: Option<usize>,
    /// Raw offset in source units.
    pub offset: [f64; 3],
    pub channels: Vec<ChannelKind>,
    pub end_site_offset: Option<[f64; 3]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BvhMotion {
    pub frame_count: usize,
    pub frame_time_s: f64,
    pub frames: Vec<Vec<f64>>,
}

/// Parsed BVH file converted into Reze canonical meters, Y-up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BvhClip {
    pub joints: Vec<BvhJoint>,
    pub motion: BvhMotion,
    pub rig: SourceRig,
    pub clip: AnimClip,
}

impl BvhClip {
    /// Returns the total channel count across all joints in traversal order.
    pub fn total_channels(&self) -> usize {
        self.joints.iter().map(|j| j.channels.len()).sum()
    }
}

/// Reads and strictly parses a BVH file from disk.
pub fn parse_bvh_file(
    path: impl AsRef<Path>,
    name: impl Into<String>,
    coords: CoordinateConfig,
) -> Result<BvhClip, MocapError> {
    let p = path.as_ref();
    let meta = std::fs::metadata(p)
        .map_err(|e| MocapError::Io(format!("cannot stat '{}': {e}", p.display())))?;
    if meta.len() > MAX_FILE_BYTES {
        return Err(invalid(format!(
            "BVH file '{}' exceeds {} MiB limit",
            p.display(),
            MAX_FILE_BYTES / (1024 * 1024)
        )));
    }
    let text = std::fs::read_to_string(p)
        .map_err(|e| MocapError::Io(format!("cannot read '{}': {e}", p.display())))?;
    parse_bvh(&text, name, coords)
}

/// Strictly parses BVH text with arbitrary Euler rotation order, unit scale, and up-axis conversion.
pub fn parse_bvh(
    input: &str,
    name: impl Into<String>,
    coords: CoordinateConfig,
) -> Result<BvhClip, MocapError> {
    let scale = coords.validate()?;
    let clip_name = name.into();
    if clip_name.trim().is_empty() {
        return Err(invalid("BVH clip name must not be empty"));
    }
    if input.trim().is_empty() {
        return Err(invalid("BVH input is empty"));
    }

    let mut parser = Parser::new(input);
    parser.expect_keyword("HIERARCHY")?;
    parser.expect_keyword("ROOT")?;
    let mut joints = Vec::new();
    let mut seen_names = BTreeSet::new();
    parser.parse_joint(None, 0, &mut joints, &mut seen_names)?;
    if joints.is_empty() {
        return Err(invalid("BVH contains no joints"));
    }

    parser.expect_keyword("MOTION")?;
    parser.expect_keyword("Frames:")?;
    let frame_count = parser.parse_usize("Frames")?;
    if frame_count == 0 {
        return Err(invalid("BVH Frames count must be >= 1"));
    }
    if frame_count > MAX_FRAMES {
        return Err(invalid(format!(
            "BVH Frames count {frame_count} exceeds limit {MAX_FRAMES}"
        )));
    }

    parser.expect_keyword("Frame")?;
    parser.expect_keyword("Time:")?;
    let frame_time_s = parser.parse_finite_f64("Frame Time")?;
    if frame_time_s <= 0.0 {
        return Err(invalid(format!(
            "BVH Frame Time must be > 0, got {frame_time_s}"
        )));
    }

    let total_channels: usize = joints.iter().map(|j| j.channels.len()).sum();
    if total_channels == 0 {
        return Err(invalid("BVH skeleton defines 0 channels"));
    }

    let mut frames = Vec::with_capacity(frame_count);
    for frame_idx in 0..frame_count {
        let line = parser
            .next_nonempty_line()
            .ok_or_else(|| {
                invalid(format!(
                    "BVH truncated: expected {frame_count} motion frames, got {frame_idx}"
                ))
            })?;
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() != total_channels {
            return Err(invalid(format!(
                "BVH frame {frame_idx} has {} values, expected {total_channels} channels",
                tokens.len()
            )));
        }
        let mut row = Vec::with_capacity(total_channels);
        for (col, tok) in tokens.iter().enumerate() {
            let v: f64 = tok.parse().map_err(|_| {
                invalid(format!(
                    "BVH frame {frame_idx} col {col}: invalid float '{tok}'"
                ))
            })?;
            if !v.is_finite() {
                return Err(invalid(format!(
                    "BVH frame {frame_idx} col {col}: non-finite value '{tok}'"
                )));
            }
            row.push(v);
        }
        frames.push(row);
    }
    if let Some(extra) = parser.next_nonempty_line() {
        return Err(invalid(format!(
            "BVH has unexpected trailing content after {frame_count} frames: '{extra}'"
        )));
    }

    let _ = scale;
    let rig_bones: Vec<SourceBone> = joints
        .iter()
        .map(|j| SourceBone {
            name: j.name.clone(),
            parent_index: j.parent_index,
            rest_translation: coords.convert_position(DVec3::from_array(j.offset)).to_array(),
            rest_rotation: [0.0, 0.0, 0.0, 1.0],
            rest_scale: [1.0, 1.0, 1.0],
            end_offset: j
                .end_site_offset
                .map(|o| coords.convert_position(DVec3::from_array(o)).to_array()),
        })
        .collect();
    let rig = SourceRig::new(clip_name.clone(), rig_bones)?;

    let mut tracks: Vec<SrtTrack> = joints
        .iter()
        .map(|j| SrtTrack::new(j.name.clone(), Interpolation::Linear))
        .collect();
    let mut channel_offsets = Vec::with_capacity(joints.len());
    let mut cursor = 0usize;
    for j in &joints {
        channel_offsets.push(cursor);
        cursor += j.channels.len();
    }

    for (f_idx, row) in frames.iter().enumerate() {
        let t = f_idx as f64 * frame_time_s;
        for (j_idx, j) in joints.iter().enumerate() {
            let base = channel_offsets[j_idx];
            let has_pos = j
                .channels
                .iter()
                .any(|c| matches!(c, ChannelKind::Xposition | ChannelKind::Yposition | ChannelKind::Zposition));
            let has_rot = j.channels.iter().any(|c| c.is_rotation());

            if has_pos {
                let mut pos = DVec3::from_array(j.offset);
                let mut set_mask = [false; 3];
                for (k, ch) in j.channels.iter().enumerate() {
                    let v = row[base + k];
                    match ch {
                        ChannelKind::Xposition => {
                            pos.x = v;
                            set_mask[0] = true;
                        }
                        ChannelKind::Yposition => {
                            pos.y = v;
                            set_mask[1] = true;
                        }
                        ChannelKind::Zposition => {
                            pos.z = v;
                            set_mask[2] = true;
                        }
                        _ => {}
                    }
                }
                let _ = set_mask;
                // Root joints in BVH often have absolute world translation; child joints with pos
                // channels either specify full local translation (rare) or offsets.
                let conv = coords.convert_position(pos);
                tracks[j_idx]
                    .translations
                    .push(SrtKey::new(t, conv.to_array()));
            }
            if has_rot {
                // BVH intrinsic Euler order: compose left-to-right q = q_0 * q_1 * q_2.
                let mut q = DQuat::IDENTITY;
                for (k, ch) in j.channels.iter().enumerate() {
                    let deg = row[base + k];
                    let rad = deg.to_radians();
                    match ch {
                        ChannelKind::Xrotation => q *= DQuat::from_rotation_x(rad),
                        ChannelKind::Yrotation => q *= DQuat::from_rotation_y(rad),
                        ChannelKind::Zrotation => q *= DQuat::from_rotation_z(rad),
                        _ => {}
                    }
                }
                let conv_q = coords.convert_rotation(q.normalize());
                tracks[j_idx]
                    .rotations
                    .push(SrtKey::new(t, conv_q.to_array()));
            }
        }
    }

    for tr in &mut tracks {
        tr.canonicalize_hemispheres();
    }
    let duration_s = (frame_count - 1) as f64 * frame_time_s;
    let clip = AnimClip::new(clip_name, duration_s, tracks)?;

    Ok(BvhClip {
        joints,
        motion: BvhMotion {
            frame_count,
            frame_time_s,
            frames,
        },
        rig,
        clip,
    })
}

struct Parser<'a> {
    lines: std::iter::Peekable<std::str::Lines<'a>>,
    pending: Vec<&'a str>,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            lines: input.lines().peekable(),
            pending: Vec::new(),
        }
    }

    fn next_nonempty_line(&mut self) -> Option<&'a str> {
        for line in self.lines.by_ref() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
        None
    }

    fn next_token(&mut self) -> Option<&'a str> {
        while self.pending.is_empty() {
            let line = self.next_nonempty_line()?;
            // Preserve braces as separate tokens even if glued to identifiers.
            let mut rest = line;
            while !rest.is_empty() {
                rest = rest.trim_start();
                if rest.is_empty() {
                    break;
                }
                if let Some(first) = rest.chars().next() {
                    if first == '{' || first == '}' {
                        let (tok, tail) = rest.split_at(1);
                        self.pending.push(tok);
                        rest = tail;
                        continue;
                    }
                }
                let end = rest
                    .find(|c: char| c.is_whitespace() || c == '{' || c == '}')
                    .unwrap_or(rest.len());
                let (tok, tail) = rest.split_at(end);
                self.pending.push(tok);
                rest = tail;
            }
            self.pending.reverse();
        }
        self.pending.pop()
    }

    fn peek_token(&mut self) -> Option<&'a str> {
        if self.pending.is_empty() {
            let tok = self.next_token()?;
            self.pending.push(tok);
        }
        self.pending.last().copied()
    }

    fn expect_keyword(&mut self, kw: &str) -> Result<(), MocapError> {
        match self.next_token() {
            Some(tok) if tok == kw => Ok(()),
            Some(tok) => Err(invalid(format!("expected BVH '{kw}', got '{tok}'"))),
            None => Err(invalid(format!("unexpected EOF expecting BVH '{kw}'"))),
        }
    }

    fn parse_finite_f64(&mut self, ctx: &str) -> Result<f64, MocapError> {
        let tok = self
            .next_token()
            .ok_or_else(|| invalid(format!("unexpected EOF reading {ctx}")))?;
        let v: f64 = tok
            .parse()
            .map_err(|_| invalid(format!("invalid float '{tok}' for {ctx}")))?;
        if !v.is_finite() {
            return Err(invalid(format!("non-finite float '{tok}' for {ctx}")));
        }
        Ok(v)
    }

    fn parse_usize(&mut self, ctx: &str) -> Result<usize, MocapError> {
        let tok = self
            .next_token()
            .ok_or_else(|| invalid(format!("unexpected EOF reading {ctx}")))?;
        tok.parse::<usize>()
            .map_err(|_| invalid(format!("invalid integer '{tok}' for {ctx}")))
    }

    fn parse_offset(&mut self) -> Result<[f64; 3], MocapError> {
        self.expect_keyword("OFFSET")?;
        let x = self.parse_finite_f64("OFFSET.x")?;
        let y = self.parse_finite_f64("OFFSET.y")?;
        let z = self.parse_finite_f64("OFFSET.z")?;
        Ok([x, y, z])
    }

    fn parse_joint(
        &mut self,
        parent_index: Option<usize>,
        depth: usize,
        joints: &mut Vec<BvhJoint>,
        seen_names: &mut BTreeSet<String>,
    ) -> Result<(), MocapError> {
        if depth > MAX_DEPTH {
            return Err(invalid(format!("BVH hierarchy exceeds max depth {MAX_DEPTH}")));
        }
        if joints.len() >= MAX_JOINTS {
            return Err(invalid(format!("BVH exceeds max joint count {MAX_JOINTS}")));
        }
        let name = self
            .next_token()
            .ok_or_else(|| invalid("unexpected EOF reading BVH joint name"))?
            .to_string();
        if name == "{" || name == "}" {
            return Err(invalid(format!("invalid BVH joint name '{name}'")));
        }
        if !seen_names.insert(name.clone()) {
            return Err(invalid(format!("duplicate BVH joint name '{name}'")));
        }
        self.expect_keyword("{")?;
        let offset = self.parse_offset()?;
        self.expect_keyword("CHANNELS")?;
        let ch_count = self.parse_usize("CHANNELS count")?;
        if ch_count > MAX_CHANNELS_PER_JOINT {
            return Err(invalid(format!(
                "joint '{name}' has {ch_count} channels (max {MAX_CHANNELS_PER_JOINT})"
            )));
        }
        let mut channels = Vec::with_capacity(ch_count);
        let mut rot_mask = [false; 3];
        let mut pos_mask = [false; 3];
        for _ in 0..ch_count {
            let tok = self
                .next_token()
                .ok_or_else(|| invalid(format!("unexpected EOF in CHANNELS for '{name}'")))?;
            let ch = ChannelKind::parse(tok)?;
            match ch {
                ChannelKind::Xposition => {
                    if pos_mask[0] {
                        return Err(invalid(format!("duplicate Xposition on '{name}'")));
                    }
                    pos_mask[0] = true;
                }
                ChannelKind::Yposition => {
                    if pos_mask[1] {
                        return Err(invalid(format!("duplicate Yposition on '{name}'")));
                    }
                    pos_mask[1] = true;
                }
                ChannelKind::Zposition => {
                    if pos_mask[2] {
                        return Err(invalid(format!("duplicate Zposition on '{name}'")));
                    }
                    pos_mask[2] = true;
                }
                other => {
                    if let Some(ax) = other.rot_axis_index() {
                        if rot_mask[ax] {
                            return Err(invalid(format!("duplicate rotation axis on '{name}'")));
                        }
                        rot_mask[ax] = true;
                    }
                }
            }
            channels.push(ch);
        }

        let this_idx = joints.len();
        joints.push(BvhJoint {
            name,
            parent_index,
            offset,
            channels,
            end_site_offset: None,
        });

        loop {
            match self.peek_token() {
                Some("JOINT") => {
                    self.next_token();
                    self.parse_joint(Some(this_idx), depth + 1, joints, seen_names)?;
                }
                Some("End") => {
                    self.next_token();
                    self.expect_keyword("Site")?;
                    self.expect_keyword("{")?;
                    let end_off = self.parse_offset()?;
                    self.expect_keyword("}")?;
                    joints[this_idx].end_site_offset = Some(end_off);
                }
                Some("}") => {
                    self.next_token();
                    break;
                }
                Some(tok) => {
                    return Err(invalid(format!(
                        "unexpected BVH token '{tok}' inside joint '{}'",
                        joints[this_idx].name
                    )));
                }
                None => {
                    return Err(invalid(format!(
                        "unclosed brace for BVH joint '{}'",
                        joints[this_idx].name
                    )));
                }
            }
        }
        Ok(())
    }
}
