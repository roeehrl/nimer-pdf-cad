//! Core geometry, CAD drafting entities, scale proposals, and shared `FileReport`
//! / `CanonicalDocument` contracts for `nimer-pdf-cad`.

use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

/// PDF point conversion constants (`1 pt = 1 / 72 inch = 25.4 / 72 mm`).
pub const MM_PER_PT: f64 = 25.4 / 72.0;
pub const PT_PER_MM: f64 = 72.0 / 25.4;
pub const M_PER_PT: f64 = 0.0254 / 72.0;

#[inline]
pub fn mm_to_pt(mm: f64) -> f64 {
    mm * PT_PER_MM
}

#[inline]
pub fn pt_to_mm(pt: f64) -> f64 {
    pt * MM_PER_PT
}

/// Errors produced by `nimer-pdf-cad`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PdfCadError {
    PdfParse(String),
    InvalidPage(u32),
    InvalidScale(String),
    FontError(String),
    IoError(String),
    SerializationError(String),
}

impl std::fmt::Display for PdfCadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PdfParse(msg) => write!(f, "PDF parse error: {msg}"),
            Self::InvalidPage(p) => write!(f, "Invalid PDF page number: {p}"),
            Self::InvalidScale(msg) => write!(f, "Invalid architectural scale: {msg}"),
            Self::FontError(msg) => write!(f, "Font error: {msg}"),
            Self::IoError(msg) => write!(f, "I/O error: {msg}"),
            Self::SerializationError(msg) => write!(f, "Serialization error: {msg}"),
        }
    }
}

impl std::error::Error for PdfCadError {}

/// Exact 2D point (coordinates in PDF points when extracted from a sheet, or in model units in plot specs).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct Point2 {
    pub x: f64,
    pub y: f64,
}

impl Point2 {
    #[inline]
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    #[inline]
    pub fn distance_to(self, other: Self) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }

    #[inline]
    pub fn midpoint(self, other: Self) -> Self {
        Self {
            x: 0.5 * (self.x + other.x),
            y: 0.5 * (self.y + other.y),
        }
    }

    #[inline]
    pub fn angle_to(self, other: Self) -> f64 {
        (other.y - self.y).atan2(other.x - self.x)
    }
}

/// 2D axis-aligned bounding box.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BBox2 {
    pub min: Point2,
    pub max: Point2,
}

impl BBox2 {
    pub fn empty() -> Self {
        Self {
            min: Point2::new(f64::INFINITY, f64::INFINITY),
            max: Point2::new(f64::NEG_INFINITY, f64::NEG_INFINITY),
        }
    }

    pub fn from_points(pts: &[Point2]) -> Option<Self> {
        if pts.is_empty() {
            return None;
        }
        let mut b = Self::empty();
        for &p in pts {
            b.include(p);
        }
        Some(b)
    }

    #[inline]
    pub fn include(&mut self, p: Point2) {
        if p.x < self.min.x {
            self.min.x = p.x;
        }
        if p.y < self.min.y {
            self.min.y = p.y;
        }
        if p.x > self.max.x {
            self.max.x = p.x;
        }
        if p.y > self.max.y {
            self.max.y = p.y;
        }
    }

    #[inline]
    pub fn width(&self) -> f64 {
        (self.max.x - self.min.x).max(0.0)
    }

    #[inline]
    pub fn height(&self) -> f64 {
        (self.max.y - self.min.y).max(0.0)
    }

    #[inline]
    pub fn expand(&self, margin: f64) -> Self {
        Self {
            min: Point2::new(self.min.x - margin, self.min.y - margin),
            max: Point2::new(self.max.x + margin, self.max.y + margin),
        }
    }
}

/// PDF 3x2 affine transformation matrix `[a, b, c, d, e, f]`:
/// `x' = a * x + c * y + e`
/// `y' = b * x + d * y + f`
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Matrix2d {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

impl Default for Matrix2d {
    fn default() -> Self {
        Self::identity()
    }
}

impl Matrix2d {
    #[inline]
    pub const fn identity() -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            e: 0.0,
            f: 0.0,
        }
    }

    #[inline]
    pub const fn new(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Self {
        Self { a, b, c, d, e, f }
    }

    /// Pre-multiply `m * self` per PDF `cm` operator semantics (`CTM' = M * CTM`).
    #[inline]
    pub fn pre_concat(self, m: Self) -> Self {
        Self {
            a: m.a * self.a + m.b * self.c,
            b: m.a * self.b + m.b * self.d,
            c: m.c * self.a + m.d * self.c,
            d: m.c * self.b + m.d * self.d,
            e: m.e * self.a + m.f * self.c + self.e,
            f: m.e * self.b + m.f * self.d + self.f,
        }
    }

    #[inline]
    pub fn transform_point(self, p: Point2) -> Point2 {
        Point2 {
            x: self.a * p.x + self.c * p.y + self.e,
            y: self.b * p.x + self.d * p.y + self.f,
        }
    }

    /// Average isotropic scale factor (`sqrt(|det|)`), used for scaling stroke widths & radii.
    #[inline]
    pub fn uniform_scale(self) -> f64 {
        let det = (self.a * self.d - self.b * self.c).abs();
        if det > 0.0 {
            det.sqrt()
        } else {
            self.a.hypot(self.b).max(self.c.hypot(self.d))
        }
    }

    /// Angle of transformed X unit vector in radians.
    #[inline]
    pub fn rotation_rad(self) -> f64 {
        self.b.atan2(self.a)
    }
}

/// RGBA color `[0..255]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ColorRgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Default for ColorRgba {
    fn default() -> Self {
        Self::BLACK
    }
}

impl ColorRgba {
    pub const BLACK: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 255,
    };
    pub const WHITE: Self = Self {
        r: 255,
        g: 255,
        b: 255,
        a: 255,
    };

    #[inline]
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    #[inline]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub fn from_rgb_f64(r: f64, g: f64, b: f64, a: f64) -> Self {
        Self {
            r: (r.clamp(0.0, 1.0) * 255.0).round() as u8,
            g: (g.clamp(0.0, 1.0) * 255.0).round() as u8,
            b: (b.clamp(0.0, 1.0) * 255.0).round() as u8,
            a: (a.clamp(0.0, 1.0) * 255.0).round() as u8,
        }
    }

    pub fn from_cmyk_f64(c: f64, m: f64, y: f64, k: f64, a: f64) -> Self {
        let inv_k = 1.0 - k.clamp(0.0, 1.0);
        let r = (1.0 - c.clamp(0.0, 1.0)) * inv_k;
        let g = (1.0 - m.clamp(0.0, 1.0)) * inv_k;
        let b = (1.0 - y.clamp(0.0, 1.0)) * inv_k;
        Self::from_rgb_f64(r, g, b, a)
    }

    #[inline]
    pub fn to_f64_rgb(self) -> (f64, f64, f64) {
        (
            self.r as f64 / 255.0,
            self.g as f64 / 255.0,
            self.b as f64 / 255.0,
        )
    }

    #[inline]
    pub fn to_array(self) -> [u8; 4] {
        [self.r, self.g, self.b, self.a]
    }
}

/// PDF / CAD line cap styles (`0 = Butt`, `1 = Round`, `2 = ProjectingSquare`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LineCap {
    #[default]
    Butt,
    Round,
    Square,
}

impl LineCap {
    pub fn from_pdf_code(code: i64) -> Self {
        match code {
            1 => Self::Round,
            2 => Self::Square,
            _ => Self::Butt,
        }
    }

    pub fn to_pdf_code(self) -> u8 {
        match self {
            Self::Butt => 0,
            Self::Round => 1,
            Self::Square => 2,
        }
    }
}

/// PDF / CAD line join styles (`0 = Miter`, `1 = Round`, `2 = Bevel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LineJoin {
    #[default]
    Miter,
    Round,
    Bevel,
}

impl LineJoin {
    pub fn from_pdf_code(code: i64) -> Self {
        match code {
            1 => Self::Round,
            2 => Self::Bevel,
            _ => Self::Miter,
        }
    }

    pub fn to_pdf_code(self) -> u8 {
        match self {
            Self::Miter => 0,
            Self::Round => 1,
            Self::Bevel => 2,
        }
    }
}

/// Resolved stroke style in PDF points and millimeters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StrokeStyle {
    pub color: ColorRgba,
    pub line_width_pt: f64,
    pub line_width_mm: f64,
    pub line_cap: LineCap,
    pub line_join: LineJoin,
    /// Dash array in PDF points (empty = continuous solid line).
    pub dash_array_pt: Vec<f64>,
    pub dash_phase_pt: f64,
}

impl Default for StrokeStyle {
    fn default() -> Self {
        Self {
            color: ColorRgba::BLACK,
            line_width_pt: 0.7086614, // 0.25 mm
            line_width_mm: 0.25,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            dash_array_pt: Vec::new(),
            dash_phase_pt: 0.0,
        }
    }
}

impl StrokeStyle {
    pub fn solid_mm(color: ColorRgba, width_mm: f64) -> Self {
        Self {
            color,
            line_width_pt: mm_to_pt(width_mm),
            line_width_mm: width_mm,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            dash_array_pt: Vec::new(),
            dash_phase_pt: 0.0,
        }
    }
}

/// Optional Content Group (PDF layer) metadata discovered on a sheet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PdfLayerInfo {
    pub id: String,
    pub name: String,
    pub visible: bool,
    pub entity_count: usize,
    pub dominant_color: ColorRgba,
    pub dominant_line_width_mm: f64,
}

/// Reconstructed CAD entity extracted from a PDF vector sheet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CadEntity {
    Line {
        id: String,
        start: Point2,
        end: Point2,
        layer: Option<String>,
        style: StrokeStyle,
        /// True if drawn with a PDF dash array OR reconstructed by `join_dashes` from broken segments.
        is_logical_dashed: bool,
        /// Number of raw collinear stroke segments merged into this logical line (`1` if unbroken).
        raw_segment_count: usize,
    },
    Polyline {
        id: String,
        vertices: Vec<Point2>,
        closed: bool,
        layer: Option<String>,
        style: StrokeStyle,
    },
    Arc {
        id: String,
        center: Point2,
        radius: f64,
        start_angle_rad: f64,
        end_angle_rad: f64,
        /// Counter-clockwise sweep from `start_angle_rad` to `end_angle_rad`.
        sweep_rad: f64,
        fit_residual_pt: f64,
        source_primitive: ArcSourceKind,
        layer: Option<String>,
        style: StrokeStyle,
    },
    Circle {
        id: String,
        center: Point2,
        radius: f64,
        fit_residual_pt: f64,
        source_primitive: ArcSourceKind,
        layer: Option<String>,
        style: StrokeStyle,
    },
    CubicBezier {
        id: String,
        p0: Point2,
        p1: Point2,
        p2: Point2,
        p3: Point2,
        layer: Option<String>,
        style: StrokeStyle,
    },
    Hatch {
        id: String,
        loops: Vec<Vec<Point2>>,
        fill_color: Option<ColorRgba>,
        stroke_style: Option<StrokeStyle>,
        even_odd: bool,
        layer: Option<String>,
    },
    Text {
        id: String,
        /// Logical Unicode text (RTL Hebrew normalized into logical reading order).
        text: String,
        /// Raw decoded glyphs in stream emission order before BiDi reconstruction.
        raw_text: String,
        contains_hebrew: bool,
        position: Point2,
        width_pt: f64,
        font_size_pt: f64,
        rotation_rad: f64,
        font_name: String,
        color: ColorRgba,
        layer: Option<String>,
    },
    Dimension {
        id: String,
        /// First measured feature endpoint (or baseline start when witness lines are absent).
        p1: Point2,
        /// Second measured feature endpoint (or baseline end when witness lines are absent).
        p2: Point2,
        /// Point on the drawn dimension baseline (its midpoint).
        dim_line_point: Point2,
        /// Drawn baseline length in PDF points.
        drawn_length_pt: f64,
        /// Written dimension callout string extracted from the sheet.
        written_text: String,
        /// Written text override (trimmed callout text if present).
        written_override: Option<String>,
        /// True when 45° slash ticks, arrowheads, or witness extension lines were matched at both ends.
        has_ticks: bool,
        layer: Option<String>,
        style: StrokeStyle,
    },
    SpotElevation {
        id: String,
        position: Point2,
        text: String,
        /// Parsed elevation value in meters (e.g. `0.00` for `±0.00`, `3.20` for `+3.20`, `-1.50` for `-1.50`).
        elevation_m: f64,
        layer: Option<String>,
        color: ColorRgba,
    },
}

impl CadEntity {
    pub fn layer(&self) -> Option<&str> {
        match self {
            Self::Line { layer, .. }
            | Self::Polyline { layer, .. }
            | Self::Arc { layer, .. }
            | Self::Circle { layer, .. }
            | Self::CubicBezier { layer, .. }
            | Self::Hatch { layer, .. }
            | Self::Text { layer, .. }
            | Self::Dimension { layer, .. }
            | Self::SpotElevation { layer, .. } => layer.as_deref(),
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Line { id, .. }
            | Self::Polyline { id, .. }
            | Self::Arc { id, .. }
            | Self::Circle { id, .. }
            | Self::CubicBezier { id, .. }
            | Self::Hatch { id, .. }
            | Self::Text { id, .. }
            | Self::Dimension { id, .. }
            | Self::SpotElevation { id, .. } => id.as_str(),
        }
    }
}

/// How an exact `Arc` or `Circle` was reconstructed from PDF operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArcSourceKind {
    CubicBezierSpline,
    TessellatedPolyline,
}

/// Scale calibration evidence source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScaleEvidenceKind {
    TitleBlockNote,
    DimensionCallout,
    DoorSwingArc,
}

/// Single piece of geometric or textual evidence supporting a sheet's scale proposal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScaleEvidence {
    pub kind: ScaleEvidenceKind,
    /// Architectural scale denominator (e.g., `50` for `1:50`, `100` for `1:100`).
    pub implied_scale_denominator: u32,
    pub implied_meter_per_pdf_point: f64,
    pub confidence: f64,
    pub description_he: String,
    pub description_en: String,
    pub location_pt: Option<Point2>,
}

/// Architectural scale calibration proposal for a PDF sheet.
///
/// Scale inferred from a PDF is never silently trusted:
/// `requires_user_confirmation` is ALWAYS `true`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScaleProposal {
    /// Formatted architectural ratio such as `"1:50"` or `"1:100"`, if identified.
    pub suggested_scale: Option<String>,
    /// Numeric denominator `S` in `1:S` (e.g. `50`).
    pub scale_denominator: Option<u32>,
    /// Physical model meters per 1 PDF point (`(0.0254 / 72.0) * S`).
    pub meter_per_pdf_point: Option<f64>,
    /// Calibrated confidence in `[0.0, 1.0]`.
    pub confidence: f64,
    /// Supporting evidence collected from title-block notes, dimension lines, and door swing arcs.
    pub evidence: Vec<ScaleEvidence>,
    /// Discrepancies between written notes and measured vector lengths, if any.
    pub conflicts: Vec<String>,
    /// Mandatory human confirmation gate: ALWAYS `true`.
    pub requires_user_confirmation: bool,
}

/// Summary statistics of CAD reconstruction on a single PDF page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ReconstructionStats {
    pub raw_line_segments: usize,
    pub raw_cubic_beziers: usize,
    pub raw_filled_paths: usize,
    pub raw_text_runs: usize,
    pub joined_dashed_lines: usize,
    pub dash_segments_consumed: usize,
    pub reconstructed_arcs: usize,
    pub reconstructed_circles: usize,
    #[serde(default)]
    pub recognized_dimensions: usize,
    #[serde(default)]
    pub recognized_spot_elevations: usize,
}

/// Analysis result for a single PDF sheet (page).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalyzedSheet {
    pub page_number: u32,
    pub width_pt: f64,
    pub height_pt: f64,
    pub width_mm: f64,
    pub height_mm: f64,
    pub detected_iso_size: Option<String>,
    pub layers: Vec<PdfLayerInfo>,
    pub entities: Vec<CadEntity>,
    pub stats: ReconstructionStats,
    pub scale_proposal: ScaleProposal,
}

/// Full analysis result for a multi-page vector PDF file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalyzedPdf {
    pub pdf_version: String,
    pub page_count: usize,
    pub pages: Vec<AnalyzedSheet>,
    pub report: FileReport,
}

// ---------------------------------------------------------------------------
// Shared Engine Suite Contracts
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportStatus {
    Understood,
    KeptOpaque,
    Approximated,
    Lost,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ReportCounts {
    pub understood: usize,
    pub kept_opaque: usize,
    pub approximated: usize,
    pub lost: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportItem {
    pub status: ReportStatus,
    pub handle: String,
    pub entity_type: String,
    pub sheet: String,
    pub message_he: String,
    pub message_en: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FontSubstitution {
    pub requested_font: String,
    pub used_font: String,
    pub reason_he: String,
    pub reason_en: String,
}

/// Shared `FileReport` contract, emitted on every read and write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileReport {
    pub codec: String,
    pub codec_version: String,
    pub format: String,
    pub format_version: String,
    pub operation: String,
    pub counts: ReportCounts,
    pub items: Vec<ReportItem>,
    pub font_substitutions: Vec<FontSubstitution>,
    pub warnings: Vec<String>,
}

impl FileReport {
    pub fn new(format_version: impl Into<String>, operation: &str) -> Self {
        Self {
            codec: "nimer-pdf-cad".to_string(),
            codec_version: env!("CARGO_PKG_VERSION").to_string(),
            format: "pdf".to_string(),
            format_version: format_version.into(),
            operation: operation.to_string(),
            counts: ReportCounts::default(),
            items: Vec::new(),
            font_substitutions: Vec::new(),
            warnings: Vec::new(),
        }
    }
}

/// Canonical Document JSON envelope projection for downstream CAD engines
/// once a person confirms or previews the sheet scale.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanonicalLayerRecord {
    pub id: String,
    pub name: String,
    pub color_rgba: [u8; 4],
    pub line_weight_mm: f64,
    pub linetype: String,
    pub visible: bool,
    pub locked: bool,
    pub frozen: bool,
    pub plottable: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanonicalRef {
    pub file_version: String,
    pub sheet: String,
    pub pdf_paths: Vec<String>,
    pub outline: Vec<[f64; 2]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanonicalDraftingRecord {
    pub id: String,
    pub entity_type: String,
    pub layer_id: String,
    pub refs: CanonicalRef,
    pub geometry: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanonicalDocumentEnvelope {
    pub schema_version: u32,
    pub engine_version: String,
    pub units: String,
    pub survey_offset: [f64; 3],
    pub tolerance_m: f64,
    pub scale_confirmed: bool,
    pub scale_proposal: ScaleProposal,
    pub layers: Vec<CanonicalLayerRecord>,
    pub drafting: Vec<CanonicalDraftingRecord>,
    pub report: FileReport,
}

impl AnalyzedSheet {
    /// Projects an analyzed PDF sheet into the shared `CanonicalDocumentEnvelope`.
    /// Coordinates are converted to meters using `confirmed_meter_per_pt` if provided, or the proposed
    /// `meter_per_pdf_point` (with `scale_confirmed: false`), or `M_PER_PT` (1:1 paper meters) as fallback.
    pub fn to_canonical_envelope(
        &self,
        report: FileReport,
        confirmed_scale_denominator: Option<u32>,
    ) -> CanonicalDocumentEnvelope {
        let (m_per_pt, scale_confirmed) = match confirmed_scale_denominator {
            Some(denom) => (M_PER_PT * denom as f64, true),
            None => (
                self.scale_proposal.meter_per_pdf_point.unwrap_or(M_PER_PT),
                false,
            ),
        };

        let mut layers: Vec<CanonicalLayerRecord> = self
            .layers
            .iter()
            .map(|l| CanonicalLayerRecord {
                id: l.id.clone(),
                name: l.name.clone(),
                color_rgba: l.dominant_color.to_array(),
                line_weight_mm: l.dominant_line_width_mm,
                linetype: "CONTINUOUS".to_string(),
                visible: l.visible,
                locked: false,
                frozen: false,
                plottable: true,
            })
            .collect();

        if layers.is_empty() {
            layers.push(CanonicalLayerRecord {
                id: "0".to_string(),
                name: "0".to_string(),
                color_rgba: [0, 0, 0, 255],
                line_weight_mm: 0.25,
                linetype: "CONTINUOUS".to_string(),
                visible: true,
                locked: false,
                frozen: false,
                plottable: true,
            });
        }

        let sheet_label = format!("Page {}", self.page_number);
        let mut drafting = Vec::with_capacity(self.entities.len());

        for ent in &self.entities {
            let layer_id = ent.layer().unwrap_or("0").to_string();
            let id = ent.id().to_string();
            let (entity_type, outline, geometry) = match ent {
                CadEntity::Line {
                    start,
                    end,
                    is_logical_dashed,
                    ..
                } => (
                    "Line".to_string(),
                    vec![
                        [start.x * m_per_pt, start.y * m_per_pt],
                        [end.x * m_per_pt, end.y * m_per_pt],
                    ],
                    serde_json::json!({
                        "start": [start.x * m_per_pt, start.y * m_per_pt],
                        "end": [end.x * m_per_pt, end.y * m_per_pt],
                        "dashed": is_logical_dashed,
                    }),
                ),
                CadEntity::Polyline {
                    vertices, closed, ..
                } => {
                    let pts: Vec<[f64; 2]> = vertices
                        .iter()
                        .map(|p| [p.x * m_per_pt, p.y * m_per_pt])
                        .collect();
                    (
                        "Polyline".to_string(),
                        pts.clone(),
                        serde_json::json!({
                            "vertices": pts,
                            "closed": closed,
                        }),
                    )
                }
                CadEntity::Arc {
                    center,
                    radius,
                    start_angle_rad,
                    end_angle_rad,
                    sweep_rad,
                    ..
                } => {
                    let cx = center.x * m_per_pt;
                    let cy = center.y * m_per_pt;
                    let r = radius * m_per_pt;
                    let p0 = [
                        cx + r * start_angle_rad.cos(),
                        cy + r * start_angle_rad.sin(),
                    ];
                    let p1 = [cx + r * end_angle_rad.cos(), cy + r * end_angle_rad.sin()];
                    (
                        "Arc".to_string(),
                        vec![p0, p1],
                        serde_json::json!({
                            "center": [cx, cy],
                            "radius": r,
                            "start_angle_rad": start_angle_rad,
                            "end_angle_rad": end_angle_rad,
                            "sweep_rad": sweep_rad,
                        }),
                    )
                }
                CadEntity::Circle { center, radius, .. } => {
                    let cx = center.x * m_per_pt;
                    let cy = center.y * m_per_pt;
                    let r = radius * m_per_pt;
                    (
                        "Circle".to_string(),
                        vec![[cx - r, cy - r], [cx + r, cy + r]],
                        serde_json::json!({
                            "center": [cx, cy],
                            "radius": r,
                        }),
                    )
                }
                CadEntity::CubicBezier { p0, p1, p2, p3, .. } => (
                    "NurbsSpline".to_string(),
                    vec![
                        [p0.x * m_per_pt, p0.y * m_per_pt],
                        [p3.x * m_per_pt, p3.y * m_per_pt],
                    ],
                    serde_json::json!({
                        "degree": 3,
                        "control_points": [
                            [p0.x * m_per_pt, p0.y * m_per_pt],
                            [p1.x * m_per_pt, p1.y * m_per_pt],
                            [p2.x * m_per_pt, p2.y * m_per_pt],
                            [p3.x * m_per_pt, p3.y * m_per_pt],
                        ],
                    }),
                ),
                CadEntity::Hatch {
                    loops, even_odd, ..
                } => {
                    let scaled_loops: Vec<Vec<[f64; 2]>> = loops
                        .iter()
                        .map(|lp| {
                            lp.iter()
                                .map(|p| [p.x * m_per_pt, p.y * m_per_pt])
                                .collect()
                        })
                        .collect();
                    let first_outline = scaled_loops.first().cloned().unwrap_or_default();
                    (
                        "Hatch".to_string(),
                        first_outline,
                        serde_json::json!({
                            "loops": scaled_loops,
                            "even_odd": even_odd,
                        }),
                    )
                }
                CadEntity::Text {
                    text,
                    position,
                    font_size_pt,
                    rotation_rad,
                    ..
                } => (
                    "Text".to_string(),
                    vec![[position.x * m_per_pt, position.y * m_per_pt]],
                    serde_json::json!({
                        "text": text,
                        "position": [position.x * m_per_pt, position.y * m_per_pt],
                        "height": font_size_pt * m_per_pt,
                        "rotation_rad": rotation_rad,
                    }),
                ),
                CadEntity::Dimension {
                    p1,
                    p2,
                    dim_line_point,
                    drawn_length_pt,
                    written_text,
                    written_override,
                    has_ticks,
                    ..
                } => {
                    let sp1 = [p1.x * m_per_pt, p1.y * m_per_pt];
                    let sp2 = [p2.x * m_per_pt, p2.y * m_per_pt];
                    let sd = [dim_line_point.x * m_per_pt, dim_line_point.y * m_per_pt];
                    (
                        "Dimension".to_string(),
                        vec![sp1, sp2],
                        serde_json::json!({
                            "p1": sp1,
                            "p2": sp2,
                            "dim_line_point": sd,
                            "drawn_value": drawn_length_pt * m_per_pt,
                            "written_text": written_text,
                            "written_override": written_override,
                            "has_ticks": has_ticks,
                        }),
                    )
                }
                CadEntity::SpotElevation {
                    position,
                    text,
                    elevation_m,
                    ..
                } => {
                    let sp = [position.x * m_per_pt, position.y * m_per_pt];
                    (
                        "SpotElevation".to_string(),
                        vec![sp],
                        serde_json::json!({
                            "position": sp,
                            "text": text,
                            "elevation_m": elevation_m,
                        }),
                    )
                }
            };

            drafting.push(CanonicalDraftingRecord {
                id: id.clone(),
                entity_type,
                layer_id,
                refs: CanonicalRef {
                    file_version: "pdf-v1".to_string(),
                    sheet: sheet_label.clone(),
                    pdf_paths: vec![id],
                    outline,
                },
                geometry,
            });
        }

        CanonicalDocumentEnvelope {
            schema_version: 1,
            engine_version: env!("CARGO_PKG_VERSION").to_string(),
            units: "m".to_string(),
            survey_offset: [0.0, 0.0, 0.0],
            tolerance_m: 0.001,
            scale_confirmed,
            scale_proposal: self.scale_proposal.clone(),
            layers,
            drafting,
            report,
        }
    }
}

/// Normalize an angle into `[0, 2π)`.
#[inline]
pub fn normalize_angle_positive(angle: f64) -> f64 {
    let two_pi = 2.0 * PI;
    let r = angle % two_pi;
    if r < 0.0 {
        r + two_pi
    } else {
        r
    }
}

/// Detect standard ISO sheet name (e.g. `"A4"`, `"A3"`, `"A2"`, `"A1"`, `"A0"`) from millimeter dimensions.
pub fn detect_iso_sheet_size(width_mm: f64, height_mm: f64) -> Option<String> {
    let (short, long) = if width_mm <= height_mm {
        (width_mm, height_mm)
    } else {
        (height_mm, width_mm)
    };
    let orient = if width_mm >= height_mm {
        "landscape"
    } else {
        "portrait"
    };
    const ISO_SIZES: &[(&str, f64, f64)] = &[
        ("A4", 210.0, 297.0),
        ("A3", 297.0, 420.0),
        ("A2", 420.0, 594.0),
        ("A1", 594.0, 841.0),
        ("A0", 841.0, 1189.0),
    ];
    for &(name, s, l) in ISO_SIZES {
        if (short - s).abs() <= 3.0 && (long - l).abs() <= 3.0 {
            return Some(format!("{name}-{orient}"));
        }
    }
    None
}
