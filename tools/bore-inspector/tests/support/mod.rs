use glam::Vec3;
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

const RING_SEGMENTS: usize = 64;
static TEMP_FILE_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Default)]
pub struct Mesh {
    positions: Vec<Vec3>,
    indices: Vec<u32>,
}

impl Mesh {
    pub fn shear_rims(&mut self) {
        for p in &mut self.positions {
            p.z += p.x;
        }
    }
    fn vertex(&mut self, position: Vec3) -> u32 {
        let index = self.positions.len() as u32;
        self.positions.push(position);
        index
    }

    fn triangle(&mut self, a: u32, b: u32, c: u32) {
        self.indices.extend([a, b, c]);
    }

    fn quad(&mut self, a: u32, b: u32, c: u32, d: u32) {
        self.triangle(a, b, c);
        self.triangle(a, c, d);
    }

    fn ring(&mut self, radius: f32, z: f32) -> Vec<u32> {
        (0..RING_SEGMENTS)
            .map(|step| {
                let angle = std::f32::consts::TAU * step as f32 / RING_SEGMENTS as f32;
                self.vertex(Vec3::new(radius * angle.cos(), radius * angle.sin(), z))
            })
            .collect()
    }

    fn cylinder_wall(&mut self, low: &[u32], high: &[u32], outward: bool) {
        for step in 0..RING_SEGMENTS {
            let next = (step + 1) % RING_SEGMENTS;
            if outward {
                self.quad(low[step], low[next], high[next], high[step]);
            } else {
                self.quad(low[step], high[step], high[next], low[next]);
            }
        }
    }

    fn annulus(&mut self, inner: &[u32], outer: &[u32], normal_z: f32) {
        for step in 0..RING_SEGMENTS {
            let next = (step + 1) % RING_SEGMENTS;
            if normal_z > 0.0 {
                self.quad(inner[step], outer[step], outer[next], inner[next]);
            } else {
                self.quad(inner[step], inner[next], outer[next], outer[step]);
            }
        }
    }

    fn disk(&mut self, rim: &[u32], center: Vec3, normal_z: f32) {
        let center = self.vertex(center);
        for step in 0..RING_SEGMENTS {
            let next = (step + 1) % RING_SEGMENTS;
            if normal_z > 0.0 {
                self.triangle(center, rim[step], rim[next]);
            } else {
                self.triangle(center, rim[next], rim[step]);
            }
        }
    }

    pub fn append(&mut self, other: &Mesh) {
        let offset = self.positions.len() as u32;
        self.positions.extend_from_slice(&other.positions);
        self.indices
            .extend(other.indices.iter().map(|index| index + offset));
    }
}

/// Builds a closed annular body. The bore profile is ordered from its mouth
/// toward +Z and can contain repeated Z values for an internal shoulder.
pub fn sleeve_mesh(outer_radius: f32, body_length: f32, profile: &[(f32, f32)]) -> Mesh {
    assert!(profile.len() >= 2);
    let mut mesh = Mesh::default();
    let outer_mouth = mesh.ring(outer_radius, 0.0);
    let outer_back = mesh.ring(outer_radius, body_length);
    mesh.cylinder_wall(&outer_mouth, &outer_back, true);

    let inner_rings: Vec<_> = profile
        .iter()
        .map(|(z, radius)| mesh.ring(*radius, *z))
        .collect();
    for index in 0..profile.len() - 1 {
        let (z0, r0) = profile[index];
        let (z1, r1) = profile[index + 1];
        if (z1 - z0).abs() < 0.0001 {
            let (small, large, normal_z) = if r1 < r0 {
                (&inner_rings[index + 1], &inner_rings[index], -1.0)
            } else {
                (&inner_rings[index], &inner_rings[index + 1], 1.0)
            };
            mesh.annulus(small, large, normal_z);
        } else {
            mesh.cylinder_wall(&inner_rings[index], &inner_rings[index + 1], false);
        }
    }

    mesh.annulus(&inner_rings[0], &outer_mouth, -1.0);
    let (last_z, _) = profile[profile.len() - 1];
    if (last_z - body_length).abs() < 0.0001 {
        mesh.annulus(&inner_rings[profile.len() - 1], &outer_back, 1.0);
    } else {
        mesh.disk(
            &inner_rings[profile.len() - 1],
            Vec3::new(0.0, 0.0, last_z),
            -1.0,
        );
        mesh.disk(&outer_back, Vec3::new(0.0, 0.0, body_length), 1.0);
    }
    mesh
}

/// Builds a sleeve with a 3 mm full-width web. Its two cavity-facing disks
/// share the corresponding inner-wall boundary vertices, so the web is one
/// connected manifold with the sleeve.
pub fn webbed_sleeve_mesh(outer_radius: f32, bore_radius: f32, body_length: f32) -> Mesh {
    let web_start = 14.0;
    let web_end = 17.0;
    let mut mesh = Mesh::default();
    let outer_mouth = mesh.ring(outer_radius, 0.0);
    let outer_back = mesh.ring(outer_radius, body_length);
    mesh.cylinder_wall(&outer_mouth, &outer_back, true);

    let bore_mouth = mesh.ring(bore_radius, 0.0);
    let bore_web_start = mesh.ring(bore_radius, web_start);
    let bore_web_end = mesh.ring(bore_radius, web_end);
    let bore_back = mesh.ring(bore_radius, body_length);
    mesh.cylinder_wall(&bore_mouth, &bore_web_start, false);
    mesh.cylinder_wall(&bore_web_end, &bore_back, false);
    mesh.annulus(&bore_mouth, &outer_mouth, -1.0);
    mesh.annulus(&bore_back, &outer_back, 1.0);
    mesh.disk(&bore_web_start, Vec3::new(0.0, 0.0, web_start), -1.0);
    mesh.disk(&bore_web_end, Vec3::new(0.0, 0.0, web_end), 1.0);
    mesh
}

/// A capped circular cylinder with its own outward-wound side and end faces.
pub fn disk_mesh(radius: f32, z_start: f32, z_end: f32) -> Mesh {
    let mut mesh = Mesh::default();
    let low = mesh.ring(radius, z_start);
    let high = mesh.ring(radius, z_end);
    mesh.cylinder_wall(&low, &high, true);
    mesh.disk(&low, Vec3::new(0.0, 0.0, z_start), -1.0);
    mesh.disk(&high, Vec3::new(0.0, 0.0, z_end), 1.0);
    mesh
}

pub fn box_mesh(center: Vec3, half_extents: Vec3) -> Mesh {
    let mut mesh = Mesh::default();
    let points = [
        center + Vec3::new(-half_extents.x, -half_extents.y, -half_extents.z),
        center + Vec3::new(half_extents.x, -half_extents.y, -half_extents.z),
        center + Vec3::new(half_extents.x, half_extents.y, -half_extents.z),
        center + Vec3::new(-half_extents.x, half_extents.y, -half_extents.z),
        center + Vec3::new(-half_extents.x, -half_extents.y, half_extents.z),
        center + Vec3::new(half_extents.x, -half_extents.y, half_extents.z),
        center + Vec3::new(half_extents.x, half_extents.y, half_extents.z),
        center + Vec3::new(-half_extents.x, half_extents.y, half_extents.z),
    ];
    let v: Vec<_> = points.into_iter().map(|point| mesh.vertex(point)).collect();
    mesh.quad(v[0], v[3], v[2], v[1]); // -Z
    mesh.quad(v[4], v[5], v[6], v[7]); // +Z
    mesh.quad(v[0], v[4], v[7], v[3]); // -X
    mesh.quad(v[1], v[2], v[6], v[5]); // +X
    mesh.quad(v[0], v[1], v[5], v[4]); // -Y
    mesh.quad(v[3], v[7], v[6], v[2]); // +Y
    mesh
}

#[derive(Default)]
pub struct GlbBuilder {
    meshes: Vec<Mesh>,
    nodes: Vec<Value>,
    roots: Vec<usize>,
}

impl GlbBuilder {
    pub fn add_mesh(&mut self, mesh: Mesh) -> usize {
        let index = self.meshes.len();
        self.meshes.push(mesh);
        index
    }

    pub fn add_node(&mut self, node: Value) -> usize {
        let index = self.nodes.len();
        self.nodes.push(node);
        index
    }

    pub fn add_root(&mut self, node: usize) {
        self.roots.push(node);
    }

    pub fn add_mesh_node(&mut self, mesh: usize, translation: Vec3) -> usize {
        self.add_node(json!({
            "mesh": mesh,
            "translation": translation_m(translation)
        }))
    }

    pub fn finish(self) -> Vec<u8> {
        let mut binary = Vec::new();
        let mut buffer_views = Vec::new();
        let mut accessors = Vec::new();
        let mut meshes = Vec::new();

        for (mesh_index, mesh) in self.meshes.iter().enumerate() {
            assert!(!mesh.positions.is_empty(), "fixture mesh has no positions");
            assert!(!mesh.indices.is_empty(), "fixture mesh has no triangles");
            align4(&mut binary);
            let positions_offset = binary.len();
            for position in &mesh.positions {
                for component in (*position / 1000.0).to_array() {
                    binary.extend_from_slice(&component.to_le_bytes());
                }
            }
            let positions_length = binary.len() - positions_offset;
            let positions_view = buffer_views.len();
            buffer_views.push(json!({
                "buffer": 0,
                "byteOffset": positions_offset,
                "byteLength": positions_length,
                "target": 34962
            }));
            let (minimum, maximum) = bounds(&mesh.positions);
            let positions_accessor = accessors.len();
            accessors.push(json!({
                "bufferView": positions_view,
                "componentType": 5126,
                "count": mesh.positions.len(),
                "type": "VEC3",
                "min": (minimum / 1000.0).to_array(),
                "max": (maximum / 1000.0).to_array()
            }));

            align4(&mut binary);
            let indices_offset = binary.len();
            for index in &mesh.indices {
                binary.extend_from_slice(&index.to_le_bytes());
            }
            let indices_length = binary.len() - indices_offset;
            let indices_view = buffer_views.len();
            buffer_views.push(json!({
                "buffer": 0,
                "byteOffset": indices_offset,
                "byteLength": indices_length,
                "target": 34963
            }));
            let indices_accessor = accessors.len();
            accessors.push(json!({
                "bufferView": indices_view,
                "componentType": 5125,
                "count": mesh.indices.len(),
                "type": "SCALAR"
            }));
            meshes.push(json!({
                "name": format!("fixture_mesh_{mesh_index}"),
                "primitives": [{
                    "attributes": { "POSITION": positions_accessor },
                    "indices": indices_accessor,
                    "mode": 4
                }]
            }));
        }

        let document = json!({
            "asset": { "version": "2.0", "generator": "bore-inspector acceptance fixture" },
            "scene": 0,
            "scenes": [{ "nodes": self.roots }],
            "nodes": self.nodes,
            "meshes": meshes,
            "accessors": accessors,
            "bufferViews": buffer_views,
            "buffers": [{ "byteLength": binary.len() }]
        });
        let mut json_chunk = serde_json::to_vec(&document).expect("serialize GLB JSON");
        align_json(&mut json_chunk);
        align4(&mut binary);

        let total_length = 12 + 8 + json_chunk.len() + 8 + binary.len();
        let mut glb = Vec::with_capacity(total_length);
        glb.extend_from_slice(&0x4654_6c67u32.to_le_bytes());
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&(total_length as u32).to_le_bytes());
        glb.extend_from_slice(&(json_chunk.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4e4f_534au32.to_le_bytes());
        glb.extend_from_slice(&json_chunk);
        glb.extend_from_slice(&(binary.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x004e_4942u32.to_le_bytes());
        glb.extend_from_slice(&binary);
        debug_assert_eq!(glb.len(), total_length);
        glb
    }
}

pub fn translation_m(position_mm: Vec3) -> [f32; 3] {
    (position_mm / 1000.0).to_array()
}

fn bounds(points: &[Vec3]) -> (Vec3, Vec3) {
    points.iter().copied().fold(
        (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
        |(minimum, maximum), point| (minimum.min(point), maximum.max(point)),
    )
}

fn align4(bytes: &mut Vec<u8>) {
    while !bytes.len().is_multiple_of(4) {
        bytes.push(0);
    }
}

fn align_json(bytes: &mut Vec<u8>) {
    while !bytes.len().is_multiple_of(4) {
        bytes.push(b' ');
    }
}

pub struct TempGlb(PathBuf);

impl TempGlb {
    pub fn new(bytes: &[u8]) -> Self {
        let id = TEMP_FILE_ID.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("bore-inspector-{}-{id}.glb", std::process::id()));
        let mut file = fs::File::create_new(&path).expect("reserve temporary GLB fixture");
        let fixture = Self(path);
        file.write_all(bytes).expect("write temporary GLB fixture");
        fixture
    }

    pub fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempGlb {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
