use crate::error::{RezeError, RezeResult};
use crate::ids::{MatId, MeshId, SkelId};
use crate::material::{GeneratedTextureMaps, MaterialDef};
use crate::scene::{ClipDef, NodeDef, SkeletonDef};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeshData {
    pub positions: Vec<[f32; 3]>,
    pub indices: Vec<[u32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    /// Optional second texture-coordinate channel; absent is not UV0.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uvs1: Vec<[f32; 2]>,
    pub mat_slots: Vec<u16>,
    pub closed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tangents: Vec<[f32; 4]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub joints: Vec<[u16; 4]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub weights: Vec<[f32; 4]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub colors: Vec<[f32; 4]>,
}

impl Default for MeshData {
    fn default() -> Self {
        Self {
            positions: Vec::new(),
            indices: Vec::new(),
            normals: Vec::new(),
            uvs: Vec::new(),
            uvs1: Vec::new(),
            mat_slots: Vec::new(),
            closed: false,
            tangents: Vec::new(),
            joints: Vec::new(),
            weights: Vec::new(),
            colors: Vec::new(),
        }
    }
}

impl MeshData {
    pub fn signed_volume(&self) -> f64 {
        let mut vol6 = 0.0f64;
        let (mut sx, mut sy, mut sz) = (0.0, 0.0, 0.0);
        for tri in &self.indices {
            let a = self.positions[tri[0] as usize];
            let b = self.positions[tri[1] as usize];
            let c = self.positions[tri[2] as usize];
            let ax = a[0] as f64;
            let ay = a[1] as f64;
            let az = a[2] as f64;
            let bx = b[0] as f64;
            let by = b[1] as f64;
            let bz = b[2] as f64;
            let cx = c[0] as f64;
            let cy = c[1] as f64;
            let cz = c[2] as f64;
            let cross_x = by * cz - bz * cy;
            let cross_y = bz * cx - bx * cz;
            let cross_z = bx * cy - by * cx;
            let (x, y, z) = (ax * cross_x, ay * cross_y, az * cross_z);
            vol6 += x + y + z;
            sx += x.abs();
            sy += y.abs();
            sz += z.abs();
        }
        // Check cancellation both within a face and between faces.
        // Recompute when the residual is below f32 relative precision.
        if vol6.abs() < f64::from(f32::EPSILON) * (sx + sy + sz) {
            return self.compensated_signed_volume();
        }
        vol6 / 6.0
    }

    fn compensated_signed_volume(&self) -> f64 {
        let (mut sum, mut correction) = (0.0_f64, 0.0);
        // Both products p and q are exact in f64 for f32 inputs. Recover
        // the rounding error in their difference (TwoDiff), then in the
        // final multiplication. Use Neumaier summation across components.
        let mut add = |p: f64, q: f64, scale: f64| {
            let diff = p - q;
            let approx_q = p - diff;
            let remainder = (p - (diff + approx_q)) + (approx_q - q);
            let term = diff * scale;
            let next = sum + term;
            correction += remainder * scale + diff.mul_add(scale, -term);
            correction += if sum.abs() >= term.abs() { (sum - next) + term } else { (term - next) + sum };
            sum = next;
        };
        for tri in &self.indices {
            let [a, b, c] = tri.map(|i| self.positions[i as usize].map(f64::from));
            for (i, j, k) in [(0, 1, 2), (1, 2, 0), (2, 0, 1)] {
                add(b[j] * c[k], b[k] * c[j], a[i]);
            }
        }
        (sum + correction) / 6.0
    }

    pub fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        if self.positions.is_empty() {
            return ([0.0; 3], [0.0; 3]);
        }
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for p in &self.positions {
            for i in 0..3 {
                if p[i] < min[i] {
                    min[i] = p[i];
                }
                if p[i] > max[i] {
                    max[i] = p[i];
                }
            }
        }
        (min, max)
    }

    /// Validate the optional UV1 channel without requiring a complete mesh audit.
    pub fn validate_uv1(&self) -> RezeResult<()> {
        if self.uvs1.is_empty() { return Ok(()); }
        if self.uvs1.len()!=self.positions.len() {
            return Err(RezeError::geom(format!("TEXCOORD_1 (uvs1) len {} != positions len {}",self.uvs1.len(),self.positions.len())));
        }
        if let Some((i,_))=self.uvs1.iter().enumerate().find(|(_,uv)|!uv.iter().all(|v|v.is_finite())) {
            return Err(RezeError::geom(format!("non-finite TEXCOORD_1 (uvs1) at vertex {i}")));
        }
        Ok(())
    }

    /// Explicit refusal for an operation without a verified UV1 mapping.
    pub fn refuse_uv1(&self, operation:&str) -> RezeResult<()> {
        if !self.uvs1.is_empty() {
            return Err(RezeError::geom(format!("{operation}: cannot preserve TEXCOORD_1 (uvs1); operation refused")));
        }
        Ok(())
    }

    pub fn validate(&self) -> RezeResult<()> {
        let n = self.positions.len();
        if self.normals.len() != n {
            return Err(RezeError::geom(format!(
                "normals len {} != positions len {n}",
                self.normals.len()
            )));
        }
        if self.uvs.len() != n {
            return Err(RezeError::geom(format!(
                "uvs len {} != positions len {n}",
                self.uvs.len()
            )));
        }
        for (i, p) in self.positions.iter().enumerate() {
            if !p.iter().all(|v| v.is_finite()) {
                return Err(RezeError::geom(format!("non-finite position at vertex {i}")));
            }
        }
        for (i, nrm) in self.normals.iter().enumerate() {
            if !nrm.iter().all(|v| v.is_finite()) {
                return Err(RezeError::geom(format!("non-finite normal at vertex {i}")));
            }
            let len_sq = nrm[0] * nrm[0] + nrm[1] * nrm[1] + nrm[2] * nrm[2];
            if (len_sq - 1.0).abs() > 1e-3 {
                return Err(RezeError::geom(format!(
                    "non-unit normal at vertex {i}: |n|^2 = {len_sq}"
                )));
            }
        }
        for (i, uv) in self.uvs.iter().enumerate() {
            if !uv.iter().all(|v| v.is_finite()) {
                return Err(RezeError::geom(format!("non-finite uv at vertex {i}")));
            }
        }
        self.validate_uv1()?;
        if !self.tangents.is_empty() {
            if self.tangents.len() != n {
                return Err(RezeError::geom(format!(
                    "tangents len {} != positions len {n}",
                    self.tangents.len()
                )));
            }
            for (i, t) in self.tangents.iter().enumerate() {
                if !t.iter().all(|v| v.is_finite()) {
                    return Err(RezeError::geom(format!("non-finite tangent at vertex {i}")));
                }
                let len_sq = t[0] * t[0] + t[1] * t[1] + t[2] * t[2];
                if (len_sq - 1.0).abs() > 1e-2 {
                    return Err(RezeError::geom(format!(
                        "non-unit tangent at vertex {i}: |t|^2 = {len_sq}"
                    )));
                }
                if (t[3].abs() - 1.0).abs() > 1e-3 {
                    return Err(RezeError::geom(format!(
                        "invalid tangent handedness w at vertex {i}: {}",
                        t[3]
                    )));
                }
            }
        }
        if !self.joints.is_empty() || !self.weights.is_empty() {
            if self.joints.len() != n || self.weights.len() != n {
                return Err(RezeError::geom(format!(
                    "joints ({}) / weights ({}) len != positions len {n}",
                    self.joints.len(),
                    self.weights.len()
                )));
            }
            for (i, w) in self.weights.iter().enumerate() {
                if !w.iter().all(|v| v.is_finite() && *v >= 0.0) {
                    return Err(RezeError::geom(format!(
                        "invalid skin weight at vertex {i}: {w:?}"
                    )));
                }
            }
        }
        if !self.colors.is_empty() {
            if self.colors.len() != n {
                return Err(RezeError::geom(format!(
                    "colors len {} != positions len {n}",
                    self.colors.len()
                )));
            }
            for (i, c) in self.colors.iter().enumerate() {
                if !c.iter().all(|v| v.is_finite() && *v >= 0.0 && *v <= 1.0) {
                    return Err(RezeError::geom(format!(
                        "invalid vertex color at vertex {i}: {c:?}"
                    )));
                }
            }
        }
        for (ti, tri) in self.indices.iter().enumerate() {
            for &idx in tri {
                if idx as usize >= n {
                    return Err(RezeError::geom(format!(
                        "triangle {ti} index {idx} out of bounds ({n})"
                    )));
                }
            }
        }
        if !self.mat_slots.is_empty() && self.mat_slots.len() != self.indices.len() {
            return Err(RezeError::geom(format!(
                "mat_slots len {} != indices len {}",
                self.mat_slots.len(),
                self.indices.len()
            )));
        }
        if self.closed && !self.indices.is_empty() {
            let volume = self.signed_volume();
            if volume <= 0.0 {
                return Err(RezeError::geom(format!(
                    "closed mesh must have positive signed volume, got {volume}"
                )));
            }
        }
        Ok(())
    }
}

/// Borrowed mesh entry passed to `reze-export` / `reze-render` without depending on `GeomOp` or `reze-ops`.
#[derive(Debug, Clone)]
pub struct ExportMeshEntry<'a> {
    pub id: &'a str,
    pub handle: MeshId,
    pub material_id: Option<&'a str>,
    pub data: &'a MeshData,
}

/// Borrowed scene view decoupling `reze-export` and `reze-render` from `reze-ops` and `reze-tex`.
#[derive(Debug, Clone, Default)]
pub struct ExportSceneView<'a> {
    pub materials: Vec<(MatId, &'a MaterialDef)>,
    pub textures: Vec<(&'a str, &'a GeneratedTextureMaps)>,
    pub meshes: Vec<ExportMeshEntry<'a>>,
    pub nodes: Vec<&'a NodeDef>,
    pub skeletons: Vec<(SkelId, &'a SkeletonDef)>,
    pub clips: Vec<&'a ClipDef>,
    /// Lights and cameras by the id of the node that carries them. Each needs its node in `nodes`.
    pub attached: Option<&'a std::collections::BTreeMap<String, crate::Attachment>>,
}

/// The brick courses of a scanned wall, read from the scan. Lengths are in texture units
/// (one tile is 1), v runs down the picture.
#[derive(Clone, Debug, Default)]
pub struct Courses {
    pub rows: Vec<Course>,
    /// A whole brick and a brick end, each with one joint.
    pub stretcher: f32,
    pub header: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Course {
    /// Middle of the bed joint above and below; `v1` is past 1 for the course that wraps.
    pub v0: f32,
    pub v1: f32,
    /// Middles of the upright joints, 0..1, in order.
    pub joints: Vec<f32>,
}
