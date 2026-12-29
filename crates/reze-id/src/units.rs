use crate::error::{ErrorCode, RezeError, RezeResult};
use serde::{Deserialize, Serialize};

/// Accepts either a raw finite f64 or a unit-suffixed string like "152.4 mm" or "95 deg".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ScalarInput {
    Number(f64),
    Text(String),
}

impl From<f64> for ScalarInput {
    fn from(v: f64) -> Self {
        ScalarInput::Number(v)
    }
}

impl From<&str> for ScalarInput {
    fn from(s: &str) -> Self {
        ScalarInput::Text(s.to_string())
    }
}

impl Default for ScalarInput {
    fn default() -> Self {
        ScalarInput::Number(0.0)
    }
}

impl ScalarInput {
    pub fn as_length_m(&self) -> RezeResult<f64> {
        match self {
            ScalarInput::Number(v) => validate_finite_f64(*v),
            ScalarInput::Text(s) => parse_length(s),
        }
    }

    pub fn as_angle_rad(&self) -> RezeResult<f64> {
        match self {
            ScalarInput::Number(v) => validate_finite_f64(*v),
            ScalarInput::Text(s) => parse_angle(s),
        }
    }

    pub fn as_plain_f64(&self) -> RezeResult<f64> {
        match self {
            ScalarInput::Number(v) => validate_finite_f64(*v),
            ScalarInput::Text(s) => {
                let v: f64 = s
                    .trim()
                    .parse()
                    .map_err(|_| RezeError::parse(format!("invalid numeric scalar '{s}'")))?;
                validate_finite_f64(v)
            }
        }
    }
}

/// Normalize -0.0 to +0.0 and reject NaN/Inf.
#[inline]
pub fn normalize_f64(v: f64) -> RezeResult<f64> {
    if !v.is_finite() {
        return Err(RezeError::new(
            ErrorCode::InvalidParameter,
            format!("non-finite float value: {v}"),
        ));
    }
    Ok(if v == 0.0 { 0.0 } else { v })
}

#[inline]
pub fn normalize_f32(v: f32) -> RezeResult<f32> {
    if !v.is_finite() {
        return Err(RezeError::new(
            ErrorCode::InvalidParameter,
            format!("non-finite f32 value: {v}"),
        ));
    }
    Ok(if v == 0.0 { 0.0 } else { v })
}

#[inline]
pub fn validate_finite_f64(v: f64) -> RezeResult<f64> {
    normalize_f64(v)
}

fn split_num_and_unit(raw: &str) -> RezeResult<(f64, &str)> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(RezeError::parse("empty unit value"));
    }
    let idx = s
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E')))
        .unwrap_or(s.len());
    // Handle scientific notation exponent sign (e.g. "1e-3 mm")
    let num_str = s[..idx].trim();
    let unit = s[idx..].trim();
    let val: f64 = num_str
        .parse()
        .map_err(|_| RezeError::parse(format!("invalid numeric literal in '{raw}'")))?;
    let val = validate_finite_f64(val)?;
    Ok((val, unit))
}

/// Parse a length string (`m`, `cm`, `mm`, `ft`, `in`, or unitless meters) into meters.
pub fn parse_length(raw: &str) -> RezeResult<f64> {
    let (val, unit) = split_num_and_unit(raw)?;
    let scale = match unit.to_ascii_lowercase().as_str() {
        "" | "m" | "meter" | "meters" => 1.0,
        "cm" => 0.01,
        "mm" => 0.001,
        "ft" | "foot" | "feet" => 0.3048,
        "in" | "inch" | "inches" => 0.0254,
        other => {
            return Err(RezeError::parse(format!(
                "unsupported length unit '{other}' in '{raw}'"
            )))
        }
    };
    normalize_f64(val * scale)
}

/// Parse an angle string (`rad`, `deg`, or unitless radians) into radians.
pub fn parse_angle(raw: &str) -> RezeResult<f64> {
    let (val, unit) = split_num_and_unit(raw)?;
    let rad = match unit.to_ascii_lowercase().as_str() {
        "" | "rad" | "radian" | "radians" => val,
        "deg" | "degree" | "degrees" => val.to_radians(),
        other => {
            return Err(RezeError::parse(format!(
                "unsupported angle unit '{other}' in '{raw}'"
            )))
        }
    };
    normalize_f64(rad)
}

/// Convert XYZ Euler angles (radians) into a normalized quaternion [x, y, z, w].
pub fn euler_xyz_to_quat(rx: f64, ry: f64, rz: f64) -> RezeResult<[f64; 4]> {
    let rx = validate_finite_f64(rx)?;
    let ry = validate_finite_f64(ry)?;
    let rz = validate_finite_f64(rz)?;
    let (sx, cx) = (0.5 * rx).sin_cos();
    let (sy, cy) = (0.5 * ry).sin_cos();
    let (sz, cz) = (0.5 * rz).sin_cos();

    // Intrinsic X * Y * Z (or extrinsic Z * Y * X): q = qx * qy * qz
    let x = sx * cy * cz + cx * sy * sz;
    let y = cx * sy * cz - sx * cy * sz;
    let z = cx * cy * sz + sx * sy * cz;
    let w = cx * cy * cz - sx * sy * sz;
    normalize_quat([x, y, z, w])
}

/// Convert an axis `[ax, ay, az]` and angle (radians) into a unit quaternion `[x, y, z, w]`.
pub fn axis_angle_to_quat(axis: [f64; 3], angle_rad: f64) -> RezeResult<[f64; 4]> {
    for c in axis {
        validate_finite_f64(c)?;
    }
    let angle_rad = validate_finite_f64(angle_rad)?;
    let len = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
    if len < 1e-12 || !len.is_finite() {
        return Err(RezeError::invalid("axis_angle axis cannot be zero"));
    }
    let (s, c) = (0.5 * angle_rad).sin_cos();
    let inv = s / len;
    normalize_quat([axis[0] * inv, axis[1] * inv, axis[2] * inv, c])
}

pub fn normalize_quat(q: [f64; 4]) -> RezeResult<[f64; 4]> {
    for c in q {
        validate_finite_f64(c)?;
    }
    let len = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if len < 1e-12 || !len.is_finite() {
        return Err(RezeError::invalid("zero or non-finite quaternion"));
    }
    Ok([
        normalize_f64(q[0] / len)?,
        normalize_f64(q[1] / len)?,
        normalize_f64(q[2] / len)?,
        normalize_f64(q[3] / len)?,
    ])
}

pub fn parse_rotation_quat(
    quat: Option<[f64; 4]>,
    euler_xyz: Option<[ScalarInput; 3]>,
) -> RezeResult<[f64; 4]> {
    match (quat, euler_xyz) {
        (Some(q), None) => normalize_quat(q),
        (None, Some(e)) => {
            let rx = e[0].as_angle_rad()?;
            let ry = e[1].as_angle_rad()?;
            let rz = e[2].as_angle_rad()?;
            euler_xyz_to_quat(rx, ry, rz)
        }
        (None, None) => Ok([0.0, 0.0, 0.0, 1.0]),
        (Some(_), Some(_)) => Err(RezeError::invalid(
            "specify either quaternion or euler_xyz rotation, not both",
        )),
    }
}
