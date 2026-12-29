//! `height_grid`: a text file of heights (ESRI `.asc` or plain rows of numbers) as a solid.

use super::*;
use reze_types::MeshData;

const MAX_BYTES: u64 = 32 << 20;
/// Larger grids are thinned to this many points along a side.
const MAX_SIDE: usize = 400;

pub(super) struct Grid {
    cols: usize,
    rows: usize,
    values: Vec<f64>,
    /// Metres between points, from an `.asc` header: then the values are metres too.
    cell: Option<f64>,
    holes: usize,
}

pub(super) fn parse(text: &str) -> Res<Grid> {
    let (mut cell, mut nodata, mut cols, mut rows) = (None, None, None, None);
    let mut lines: Vec<Vec<f64>> = Vec::new();
    for (k, line) in text.lines().enumerate() {
        let mut words = line.split(|c: char| c.is_whitespace() || c == ',' || c == ';').filter(|w| !w.is_empty()).peekable();
        let Some(&first) = words.peek() else { continue };
        if first.starts_with('#') {
            continue;
        }
        if first.starts_with(|c: char| c.is_ascii_alphabetic()) && first.parse::<f64>().is_err() {
            let value = words.nth(1).and_then(|w| w.parse::<f64>().ok()).filter(|v| v.is_finite());
            let Some(value) = value else { return Err(format!("line {}: \"{first}\" needs a number after it", k + 1)) };
            match first.to_ascii_lowercase().as_str() {
                "ncols" => cols = Some(value),
                "nrows" => rows = Some(value),
                "cellsize" if value > 0.0 => cell = Some(value),
                "nodata_value" => nodata = Some(value),
                "xllcorner" | "yllcorner" | "xllcenter" | "yllcenter" => {}
                _ => return Err(format!("line {}: \"{first}\" is not a header of an .asc grid", k + 1)),
            }
            continue;
        }
        let row: Res<Vec<f64>> = words
            .map(|w| w.parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| format!("line {}: \"{w}\" is not a number", k + 1)))
            .collect();
        lines.push(row?);
    }
    // an .asc may wrap its rows anywhere; a plain grid is one row per line
    let (cols, rows, mut values) = match (cols, rows) {
        (Some(c), Some(r)) => {
            let all: Vec<f64> = lines.concat();
            if !(c >= 2.0 && r >= 2.0 && c.fract() == 0.0 && r.fract() == 0.0) || c * r != all.len() as f64 {
                return Err(format!("the header says {c} x {r} values but the file holds {}", all.len()));
            }
            (c as usize, r as usize, all)
        }
        _ => {
            let c = lines.first().map_or(0, Vec::len);
            if let Some(i) = lines.iter().position(|l| l.len() != c) {
                return Err(format!("row {} has {} numbers and row 1 has {c}", i + 1, lines[i].len()));
            }
            (c, lines.len(), lines.concat())
        }
    };
    if cols < 2 || rows < 2 {
        return Err("the grid needs at least 2 rows of 2 numbers".into());
    }
    let hole = |v: f64| nodata.is_some_and(|n| v == n);
    let lowest = values.iter().copied().filter(|v| !hole(*v)).fold(f64::INFINITY, f64::min);
    if !lowest.is_finite() {
        return Err("every value is NODATA".into());
    }
    let mut holes = 0;
    for v in values.iter_mut().filter(|v| hole(**v)) {
        *v = lowest;
        holes += 1;
    }
    Ok(Grid { cols, rows, values, cell, holes })
}

/// `wide` is the size along x; `high` from the lowest to the highest value; `base` under the lowest.
pub(super) fn solid_of(g: &Grid, wide: f64, high: Option<f64>, base: Option<f64>) -> Res<MeshData> {
    let step = |n: usize| (n - 1).div_ceil(MAX_SIDE - 1).max(1);
    let pick = |n: usize| {
        let mut at: Vec<usize> = (0..n).step_by(step(n)).collect();
        if at.last() != Some(&(n - 1)) {
            at.push(n - 1);
        }
        at
    };
    let (xs, zs) = (pick(g.cols), pick(g.rows));
    let unit = wide / (g.cols - 1) as f64;
    let deep = unit * (g.rows - 1) as f64;
    let (low, top) = g.values.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &v| (a.min(v), b.max(v)));
    let scale = match (high, g.cell) {
        (Some(h), _) if h >= 0.0 => h / (top - low).max(1e-12),
        (Some(_), _) => return Err("the height must not be negative".into()),
        (None, Some(cell)) => unit / cell,
        (None, None) => return Err("a plain grid has no scale: give the height too, height_grid(file, wide, high)".into()),
    };
    let base = base.unwrap_or(wide * 0.02);
    if !(wide > 0.0 && base > 0.0) {
        return Err("the width and the base must be more than zero".into());
    }
    let (nx, nz) = (xs.len(), zs.len());
    // the first row of the file is the back (-z), as on a map seen from above
    let point = |i: usize, j: usize| {
        let y = base + (g.values[zs[j] * g.cols + xs[i]] - low) * scale;
        [(xs[i] as f64 * unit - wide / 2.0) as f32, y as f32, (zs[j] as f64 * unit - deep / 2.0) as f32]
    };
    Ok(grid_mesh([nx, nz], [wide, deep], 0.0, point))
}

/// Shared closed height field. The first nx * nz vertices form the top, in row order from -z.
pub(super) fn grid_mesh(
    [nx, nz]: [usize; 2],
    [wide, deep]: [f64; 2],
    bottom: f32,
    point: impl Fn(usize, usize) -> [f32; 3],
) -> MeshData {
    let uv = |p: [f32; 3]| [p[0] / wide as f32 + 0.5, p[2] / deep as f32 + 0.5];
    let mut m = MeshData::default();
    for j in 0..nz {
        for i in 0..nx {
            let p = point(i, j);
            let (a, b) = (point(i.saturating_sub(1), j), point((i + 1).min(nx - 1), j));
            let (c, d) = (point(i, j.saturating_sub(1)), point(i, (j + 1).min(nz - 1)));
            let (dx, dz) = ((b[1] - a[1]) / (b[0] - a[0]), (d[1] - c[1]) / (d[2] - c[2]));
            let l = (dx * dx + dz * dz + 1.0).sqrt();
            m.positions.push(p);
            m.normals.push([-dx / l, 1.0 / l, -dz / l]);
            m.uvs.push(uv(p));
        }
    }
    let at = |i: usize, j: usize| (j * nx + i) as u32;
    for j in 0..nz - 1 {
        for i in 0..nx - 1 {
            let (a, b, c, d) = (at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1));
            m.indices.extend([[a, d, c], [a, c, b]]);
        }
    }
    // the rim of the top, going round with +z first, then +x, -z, -x
    let rim: Vec<(usize, usize)> = (0..nx - 1)
        .map(|i| (i, nz - 1))
        .chain((1..nz).rev().map(|j| (nx - 1, j)))
        .chain((1..nx).rev().map(|i| (i, 0)))
        .chain((0..nz - 1).map(|j| (0, j)))
        .collect();
    let add = |m: &mut MeshData, p: [f32; 3], n: [f32; 3]| {
        m.positions.push(p);
        m.normals.push(n);
        m.uvs.push(uv(p));
        m.positions.len() as u32 - 1
    };
    let floor = |p: [f32; 3]| [p[0], bottom, p[2]];
    for k in 0..rim.len() {
        let (a, b) = (point(rim[k].0, rim[k].1), point(rim[(k + 1) % rim.len()].0, rim[(k + 1) % rim.len()].1));
        let (x, z) = (b[0] - a[0], b[2] - a[2]);
        let l = (x * x + z * z).sqrt();
        let n = [-z / l, 0.0, x / l];
        let [ta, tb, fa, fb] = [a, b, floor(a), floor(b)].map(|p| add(&mut m, p, n));
        m.indices.extend([[fa, fb, tb], [fa, tb, ta]]);
        let down = [0.0, -1.0, 0.0];
        let [c, fa, fb] = [[0.0, bottom, 0.0], floor(a), floor(b)].map(|p| add(&mut m, p, down));
        m.indices.push([c, fb, fa]);
    }
    m.mat_slots = vec![0; m.indices.len()];
    m.closed = true;
    m
}

pub(super) fn call(dir: &std::path::Path, file: &str, n: &[f64], notes: &mut Vec<String>) -> Res<Val> {
    let fail = |m: String| format!("height_grid: {m}");
    let path = dir.join(file);
    let meta = std::fs::metadata(&path)
        .map_err(|e| fail(format!("cannot open '{file}': {e}; the path is relative to the script file")))?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return Err(fail(format!("'{file}' must be a text file of at most {} MB", MAX_BYTES >> 20)));
    }
    reze_files::used(&path);
    let text = std::fs::read_to_string(&path).map_err(|e| fail(format!("can't read '{file}': {e}")))?;
    let grid = parse(&text).map_err(|e| fail(format!("'{file}': {e}")))?;
    let mesh = solid_of(&grid, n[0], n.get(1).copied(), n.get(2).copied()).map_err(fail)?;
    if grid.holes > 0 {
        notes.push(format!("height_grid: {} NODATA values were set to the lowest height", grid.holes));
    }
    if grid.cols > MAX_SIDE || grid.rows > MAX_SIDE {
        notes.push(format!("height_grid: the {} x {} grid was thinned to {MAX_SIDE} points a side", grid.cols, grid.rows));
    }
    let (lo, hi) = mesh.bounds();
    solid(json!({"op": "raw_mesh", "mesh": mesh}), lo.map(f64::from), hi.map(f64::from))
}
