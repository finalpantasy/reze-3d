//! Parametric clean-room ISO 68-1 / ISO 261/262 Metric, UNC, and ACME thread tables.

use crate::{ThreadError, ThreadResult};

const SQRT3_OVER_2: f64 = 0.866_025_403_784_438_6;
const TAN_14_5_DEG: f64 = 0.258_617_584_428_708_9;
const MM_PER_IN: f64 = 25.4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadFamily {
    /// ISO 68-1 / ISO 261 / ISO 262 60-degree Metric thread.
    IsoMetric,
    /// ASME B1.1 60-degree Unified National Coarse thread.
    Unc,
    /// ASME B1.5 29-degree trapezoidal power-screw thread.
    Acme,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadFit {
    /// Basic theoretical profile (zero allowance).
    Nominal,
    /// External bolt/rod clearance class (ISO 6g / ACME 2G).
    External6g,
    /// Internal tapped nut class (ISO 6H, EI = 0).
    Internal6H,
}

/// Complete standard thread specification (lengths stored in millimeters).
#[derive(Debug, Clone, PartialEq)]
pub struct ThreadSpec {
    pub designation: String,
    pub family: ThreadFamily,
    /// Nominal major diameter `D` (mm).
    pub major_nom_mm: f64,
    /// Axial pitch `P` (mm).
    pub pitch_mm: f64,
    /// Axial lead `L = P * starts` (mm).
    pub lead_mm: f64,
    /// Number of interleaved helical starts (`1..=4`).
    pub starts: u8,
    /// `true` for left-hand chirality, `false` for right-hand.
    pub left_hand: bool,
    /// Included flank angle in degrees (`60.0` for ISO/UNC, `29.0` for ACME).
    pub thread_angle_deg: f64,
    /// Fundamental triangle height `H` (mm).
    pub h_mm: f64,
    /// Basic pitch diameter `d2` / `D2` (mm).
    pub pitch_dia_mm: f64,
    /// Basic minor diameter `D1` (internal bore & basic flat root, mm).
    pub minor_d1_mm: f64,
    /// External rounded/stress minor diameter `d3` (mm).
    pub minor_d3_mm: f64,
    /// Crest flat width (mm).
    pub crest_flat_mm: f64,
    /// Root flat width (mm).
    pub root_flat_mm: f64,
    /// ISO 965-1 external fundamental deviation `es` (negative, mm) or ACME `2G` allowance.
    pub allowance_es_mm: f64,
    /// Standard hex across-flats width `s` (mm).
    pub hex_across_flats_mm: f64,
    /// Standard hex bolt head height `k` (mm).
    pub hex_head_height_mm: f64,
    /// Standard socket-cap head diameter `dk` (mm).
    pub socket_head_dia_mm: f64,
    /// Standard socket-cap head height `k` (mm).
    pub socket_head_height_mm: f64,
    /// Standard hex nut height `m` (mm).
    pub nut_height_mm: f64,
}

/// Phase-parameterized radial profile over one pitch `u in [0, 1)`.
///
/// Phase `u = 0` sits at the center of the external crest / internal root.
/// Phase `u = 0.5` sits at the center of the external root / internal crest.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThreadProfile {
    /// Crest radius for external / outer root radius for internal (mm).
    pub r_outer_mm: f64,
    /// Root radius for external / inner crest radius for internal (mm).
    pub r_inner_mm: f64,
    /// Half-width of flat centered at `u = 0` in phase units.
    pub outer_half_u: f64,
    /// Half-width of flat centered at `u = 0.5` in phase units.
    pub inner_half_u: f64,
    /// Corner micro-chamfer width in phase units (keeps normals crisp without split indices).
    pub chamfer_u: f64,
}

impl ThreadProfile {
    /// Evaluate profile radius (mm) at phase `u` (wrapped to `[0, 1)`).
    pub fn radius_at(&self, u: f64) -> f64 {
        let u = u.rem_euclid(1.0);
        let d = if u <= 0.5 { u } else { 1.0 - u };
        let a = self.outer_half_u;
        let b = 0.5 - self.inner_half_u;
        if d <= a {
            self.r_outer_mm
        } else if d >= b {
            self.r_inner_mm
        } else {
            let t = (d - a) / (b - a);
            self.r_outer_mm + t * (self.r_inner_mm - self.r_outer_mm)
        }
    }

    /// Fixed 8-point profile phase stations in `[0, 1)` straddling each corner with a micro-chamfer.
    pub fn stations(&self) -> [(f64, f64); 8] {
        let a = self.outer_half_u;
        let b = 0.5 - self.inner_half_u;
        let c = self.chamfer_u.min((a * 0.4).min((b - a) * 0.25).min(self.inner_half_u * 0.4));
        let pts = [
            1.0 - (a - c), // just before wrap crest end -> keep strictly ascending starting near 0
            a - c,
            a + c,
            b - c,
            b + c,
            1.0 - (b + c),
            1.0 - (b - c),
            1.0 - (a + c),
        ];
        // Ordered strictly ascending in [0, 1) starting at end of wrap flat.
        let ordered = [
            (pts[1], self.radius_at(pts[1])),
            (pts[2], self.radius_at(pts[2])),
            (pts[3], self.radius_at(pts[3])),
            (pts[4], self.radius_at(pts[4])),
            (pts[5], self.radius_at(pts[5])),
            (pts[6], self.radius_at(pts[6])),
            (pts[7], self.radius_at(pts[7])),
            (pts[0], self.radius_at(pts[0])),
        ];
        ordered
    }
}

struct MetricRow {
    nom_mm: u32,
    coarse_p: f64,
    hex_s: f64,
    hex_k: f64,
    sock_dk: f64,
    sock_k: f64,
    nut_m: f64,
}

// ISO 262 / ISO 4017 / ISO 4762 / ISO 4032 standard coarse table (M3..M24).
const METRIC_TABLE: &[MetricRow] = &[
    MetricRow { nom_mm: 3,  coarse_p: 0.50, hex_s: 5.5,  hex_k: 2.0,  sock_dk: 5.5,  sock_k: 3.0,  nut_m: 2.4 },
    MetricRow { nom_mm: 4,  coarse_p: 0.70, hex_s: 7.0,  hex_k: 2.8,  sock_dk: 7.0,  sock_k: 4.0,  nut_m: 3.2 },
    MetricRow { nom_mm: 5,  coarse_p: 0.80, hex_s: 8.0,  hex_k: 3.5,  sock_dk: 8.5,  sock_k: 5.0,  nut_m: 4.7 },
    MetricRow { nom_mm: 6,  coarse_p: 1.00, hex_s: 10.0, hex_k: 4.0,  sock_dk: 10.0, sock_k: 6.0,  nut_m: 5.2 },
    MetricRow { nom_mm: 8,  coarse_p: 1.25, hex_s: 13.0, hex_k: 5.3,  sock_dk: 13.0, sock_k: 8.0,  nut_m: 6.8 },
    MetricRow { nom_mm: 10, coarse_p: 1.50, hex_s: 16.0, hex_k: 6.4,  sock_dk: 16.0, sock_k: 10.0, nut_m: 8.4 },
    MetricRow { nom_mm: 12, coarse_p: 1.75, hex_s: 18.0, hex_k: 7.5,  sock_dk: 18.0, sock_k: 12.0, nut_m: 10.8 },
    MetricRow { nom_mm: 14, coarse_p: 2.00, hex_s: 21.0, hex_k: 8.8,  sock_dk: 21.0, sock_k: 14.0, nut_m: 12.8 },
    MetricRow { nom_mm: 16, coarse_p: 2.00, hex_s: 24.0, hex_k: 10.0, sock_dk: 24.0, sock_k: 16.0, nut_m: 14.8 },
    MetricRow { nom_mm: 18, coarse_p: 2.50, hex_s: 27.0, hex_k: 11.5, sock_dk: 27.0, sock_k: 18.0, nut_m: 15.8 },
    MetricRow { nom_mm: 20, coarse_p: 2.50, hex_s: 30.0, hex_k: 12.5, sock_dk: 30.0, sock_k: 20.0, nut_m: 18.0 },
    MetricRow { nom_mm: 22, coarse_p: 2.50, hex_s: 34.0, hex_k: 14.0, sock_dk: 33.0, sock_k: 22.0, nut_m: 19.4 },
    MetricRow { nom_mm: 24, coarse_p: 3.00, hex_s: 36.0, hex_k: 15.0, sock_dk: 36.0, sock_k: 24.0, nut_m: 21.5 },
];

// Allowed ISO 261 fine pitches for M3..M24.
const METRIC_FINE_TABLE: &[(u32, f64)] = &[
    (3, 0.35), (4, 0.50), (5, 0.50), (6, 0.75), (8, 1.00), (8, 0.75),
    (10, 1.25), (10, 1.00), (10, 0.75), (12, 1.50), (12, 1.25), (12, 1.00),
    (14, 1.50), (14, 1.25), (16, 1.50), (18, 1.50), (20, 1.50), (22, 1.50), (24, 2.00),
];

struct InchRow {
    label: &'static str,
    major_in: f64,
    tpi: f64,
    hex_s_in: f64,
}

// ASME B1.1 UNC (1/4-20 .. 1-8) and hex across-flats (ASME B18.2.1).
const UNC_TABLE: &[InchRow] = &[
    InchRow { label: "1/4-20",  major_in: 0.2500, tpi: 20.0, hex_s_in: 0.4375 },
    InchRow { label: "5/16-18", major_in: 0.3125, tpi: 18.0, hex_s_in: 0.5000 },
    InchRow { label: "3/8-16",  major_in: 0.3750, tpi: 16.0, hex_s_in: 0.5625 },
    InchRow { label: "7/16-14", major_in: 0.4375, tpi: 14.0, hex_s_in: 0.6250 },
    InchRow { label: "1/2-13",  major_in: 0.5000, tpi: 13.0, hex_s_in: 0.7500 },
    InchRow { label: "9/16-12", major_in: 0.5625, tpi: 12.0, hex_s_in: 0.8125 },
    InchRow { label: "5/8-11",  major_in: 0.6250, tpi: 11.0, hex_s_in: 0.9375 },
    InchRow { label: "3/4-10",  major_in: 0.7500, tpi: 10.0, hex_s_in: 1.1250 },
    InchRow { label: "7/8-9",   major_in: 0.8750, tpi: 9.0,  hex_s_in: 1.3125 },
    InchRow { label: "1-8",     major_in: 1.0000, tpi: 8.0,  hex_s_in: 1.5000 },
];

// ASME B1.5 General Purpose ACME 29-degree power screws.
const ACME_TABLE: &[InchRow] = &[
    InchRow { label: "1/4-16", major_in: 0.2500, tpi: 16.0, hex_s_in: 0.4375 },
    InchRow { label: "3/8-12", major_in: 0.3750, tpi: 12.0, hex_s_in: 0.5625 },
    InchRow { label: "1/2-10", major_in: 0.5000, tpi: 10.0, hex_s_in: 0.7500 },
    InchRow { label: "5/8-8",  major_in: 0.6250, tpi: 8.0,  hex_s_in: 0.9375 },
    InchRow { label: "3/4-6",  major_in: 0.7500, tpi: 6.0,  hex_s_in: 1.1250 },
    InchRow { label: "1-5",    major_in: 1.0000, tpi: 5.0,  hex_s_in: 1.5000 },
];

fn trim_num(v: f64) -> String {
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn build_v60_spec(
    designation: String,
    family: ThreadFamily,
    major_mm: f64,
    pitch_mm: f64,
    hex_s: f64,
    hex_k: f64,
    sock_dk: f64,
    sock_k: f64,
    nut_m: f64,
    starts: u8,
    left_hand: bool,
) -> ThreadSpec {
    let h = SQRT3_OVER_2 * pitch_mm;
    let es = -(15.0 + 11.0 * pitch_mm) * 1e-3; // ISO 965-1 position g fundamental deviation (mm)
    ThreadSpec {
        designation,
        family,
        major_nom_mm: major_mm,
        pitch_mm,
        lead_mm: pitch_mm * (starts as f64),
        starts,
        left_hand,
        thread_angle_deg: 60.0,
        h_mm: h,
        pitch_dia_mm: major_mm - 0.75 * h,
        minor_d1_mm: major_mm - 1.25 * h,
        minor_d3_mm: major_mm - (17.0 / 12.0) * h,
        crest_flat_mm: pitch_mm * 0.125,
        root_flat_mm: pitch_mm * 0.25,
        allowance_es_mm: es,
        hex_across_flats_mm: hex_s,
        hex_head_height_mm: hex_k,
        socket_head_dia_mm: sock_dk,
        socket_head_height_mm: sock_k,
        nut_height_mm: nut_m,
    }
}

fn build_acme_spec(row: &InchRow, starts: u8, left_hand: bool) -> ThreadSpec {
    let d = row.major_in * MM_PER_IN;
    let p = MM_PER_IN / row.tpi;
    let h = 0.5 * p;
    let flat = 0.370_691_21 * p; // (P - 2*(0.5*P)*tan(14.5deg)) / 2
    let es = -0.0403 * d.sqrt(); // ASME B1.5 2G pitch allowance approx (mm)
    let hex_s = row.hex_s_in * MM_PER_IN;
    ThreadSpec {
        designation: format!("ACME-{}", row.label),
        family: ThreadFamily::Acme,
        major_nom_mm: d,
        pitch_mm: p,
        lead_mm: p * (starts as f64),
        starts,
        left_hand,
        thread_angle_deg: 29.0,
        h_mm: h,
        pitch_dia_mm: d - 0.5 * p,
        minor_d1_mm: d - p,
        minor_d3_mm: d - p - 2.0 * if row.tpi <= 10.0 { 0.254 } else { 0.127 },
        crest_flat_mm: flat,
        root_flat_mm: flat,
        allowance_es_mm: es,
        hex_across_flats_mm: hex_s,
        hex_head_height_mm: d * 0.65,
        socket_head_dia_mm: d * 1.5,
        socket_head_height_mm: d,
        nut_height_mm: d * 0.875,
    }
}

/// Parse a thread designation string such as `"M10"`, `"M12x1.75"`, `"M10x1.25"`,
/// `"1/4-20"`, `"UNC 1/2-13"`, `"ACME-1/2-10"`, or `"ACME 3/4-6"`.
pub fn parse_thread_spec(spec: &str, starts: u8, left_hand: bool) -> ThreadResult<ThreadSpec> {
    if !(1..=4).contains(&starts) {
        return Err(ThreadError::InvalidParam(format!(
            "starts must be in 1..=4, got {starts}"
        )));
    }
    let clean = spec.trim();
    if clean.is_empty() {
        return Err(ThreadError::InvalidSpec("empty thread spec".into()));
    }
    let upper = clean.to_ascii_uppercase();

    // ACME family
    if let Some(rest) = upper
        .strip_prefix("ACME-")
        .or_else(|| upper.strip_prefix("ACME "))
        .or_else(|| upper.strip_prefix("ACME"))
    {
        let key = rest.trim().replace(' ', "");
        let row = ACME_TABLE
            .iter()
            .find(|r| r.label == key)
            .ok_or_else(|| {
                let choices: Vec<&str> = ACME_TABLE.iter().map(|r| r.label).collect();
                ThreadError::InvalidSpec(format!(
                    "'{clean}' (ACME supports: {})",
                    choices.join(", ")
                ))
            })?;
        return Ok(build_acme_spec(row, starts, left_hand));
    }

    // ISO Metric family
    if let Some(rest) = upper.strip_prefix('M') {
        let rest = rest.trim();
        let (d_str, p_opt) = if let Some((a, b)) = rest.split_once('X').or_else(|| rest.split_once('-')) {
            (a.trim(), Some(b.trim()))
        } else {
            (rest, None)
        };
        let d_val: f64 = d_str
            .parse()
            .map_err(|_| ThreadError::InvalidSpec(format!("'{clean}'")))?;
        if !d_val.is_finite() {
            return Err(ThreadError::InvalidSpec(format!("'{clean}'")));
        }
        let nom_int = d_val.round() as u32;
        if (d_val - nom_int as f64).abs() > 1e-6 {
            return Err(ThreadError::InvalidSpec(format!(
                "'{clean}' (metric nominal diameter must be an integer M3..M24)"
            )));
        }
        let row = METRIC_TABLE.iter().find(|r| r.nom_mm == nom_int).ok_or_else(|| {
            ThreadError::InvalidSpec(format!(
                "'{clean}' (supported metric sizes: M3, M4, M5, M6, M8, M10, M12, M14, M16, M18, M20, M22, M24)"
            ))
        })?;
        let pitch = match p_opt {
            None => row.coarse_p,
            Some(ps) => {
                let p: f64 = ps
                    .parse()
                    .map_err(|_| ThreadError::InvalidSpec(format!("'{clean}'")))?;
                if !p.is_finite() || p <= 0.0 {
                    return Err(ThreadError::InvalidSpec(format!("'{clean}'")));
                }
                let ok_coarse = (p - row.coarse_p).abs() < 1e-4;
                let ok_fine = METRIC_FINE_TABLE
                    .iter()
                    .any(|&(d, fp)| d == nom_int && (p - fp).abs() < 1e-4);
                if !ok_coarse && !ok_fine {
                    return Err(ThreadError::InvalidSpec(format!(
                        "'{clean}' (non-standard pitch {p} mm for M{nom_int})"
                    )));
                }
                p
            }
        };
        let label = format!("M{nom_int}x{}", trim_num(pitch));
        return Ok(build_v60_spec(
            label,
            ThreadFamily::IsoMetric,
            row.nom_mm as f64,
            pitch,
            row.hex_s,
            row.hex_k,
            row.sock_dk,
            row.sock_k,
            row.nut_m,
            starts,
            left_hand,
        ));
    }

    // UNC family
    let unc_key = upper
        .replace("UNC", "")
        .replace(" ", "");
    if let Some(row) = UNC_TABLE.iter().find(|r| r.label == unc_key) {
        let d = row.major_in * MM_PER_IN;
        let p = MM_PER_IN / row.tpi;
        let hex_s = row.hex_s_in * MM_PER_IN;
        return Ok(build_v60_spec(
            row.label.to_string(),
            ThreadFamily::Unc,
            d,
            p,
            hex_s,
            d * 0.65,
            d * 1.5,
            d,
            d * 0.875,
            starts,
            left_hand,
        ));
    }

    Err(ThreadError::InvalidSpec(format!(
        "'{clean}'; expected M3..M24 (e.g. M12x1.75), UNC (e.g. 1/4-20..1-8), or ACME (e.g. ACME-1/2-10)"
    )))
}

impl ThreadSpec {
    /// Derive the exact phase-parameterized radial profile for the requested fit class.
    pub fn profile(&self, fit: ThreadFit) -> ThreadProfile {
        let shift_r = match fit {
            ThreadFit::External6g => 0.5 * self.allowance_es_mm, // negative: shrinks external radially
            ThreadFit::Nominal | ThreadFit::Internal6H => 0.0,
        };
        let (outer_half_u, inner_half_u) = match self.family {
            ThreadFamily::IsoMetric | ThreadFamily::Unc => (0.0625, 0.125), // P/8 crest flat, P/4 root flat
            ThreadFamily::Acme => {
                // Exact 29-degree flat fractions: 0.5 - flank_u = 0.3707
                let flank_u = 0.5 * TAN_14_5_DEG;
                let half_flat = 0.25 - 0.5 * flank_u;
                (half_flat, half_flat)
            }
        };
        let r_outer_mm = 0.5 * self.major_nom_mm + shift_r;
        let r_inner_mm = 0.5 * self.minor_d1_mm + shift_r;
        ThreadProfile {
            r_outer_mm,
            r_inner_mm,
            outer_half_u,
            inner_half_u,
            chamfer_u: 0.008,
        }
    }

    /// Standard ISO 68-1 crest/root radial limits check helper (mm).
    pub fn expected_h_over_p(&self) -> f64 {
        match self.family {
            ThreadFamily::IsoMetric | ThreadFamily::Unc => SQRT3_OVER_2,
            ThreadFamily::Acme => 0.5,
        }
    }
}
