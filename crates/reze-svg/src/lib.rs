//! Clean-room pure-Rust SVG outline parser, adaptive Bezier/arc flattener, and watertight 3D extruder.

mod extrude;
mod flatten;
mod parser;

pub use extrude::{
    extrude_contours, extrude_relief_plaque, extrude_svg_or_path, ExtrudeOptions,
};
pub use flatten::{flatten_doc, Contour};
pub use parser::{
    parse_path_data, parse_svg, parse_svg_or_path, Affine2D, FillRule, PathCmd, SvgDoc, SvgShape,
    MAX_COMMANDS, MAX_COORD_ABS, MAX_DEPTH, MAX_ELEMENTS, MAX_SVG_BYTES,
};

use reze_types::{MeshData, RezeResult};

/// Convenience: parse an inline SVG document or raw `d` path string, flatten, and extrude watertightly.
pub fn svg_prism_mesh(
    svg_or_d: &str,
    width_m: f64,
    depth_m: f64,
    bevel_m: f64,
) -> RezeResult<MeshData> {
    extrude_svg_or_path(
        svg_or_d,
        &ExtrudeOptions {
            width_m: Some(width_m),
            depth_m,
            bevel_m,
            ..ExtrudeOptions::default()
        },
    )
}
