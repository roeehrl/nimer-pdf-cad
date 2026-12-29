//! Exact-Scale Architectural Vector PDF Plot Writer, Multi-Viewport Layout Composer,
//! Hebrew Title Block Drawer, Scalloped Revision Cloud & Change Table Generator, and
//! PDF Proposal Overlay Engine.

use crate::ctb::{PlotStyleTable, ResolvedPen};
use crate::font::{PdfFontBuilder, PlotFontSource};
use crate::types::{
    mm_to_pt, pt_to_mm, BBox2, ColorRgba, FileReport, LineCap, LineJoin, PdfCadError, Point2,
    PT_PER_MM,
};
use flate2::write::ZlibEncoder;
use flate2::Compression;
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;
use std::io::Write as _;

/// Default Hebrew overlay notice stamped when `proposal_sketch_banner` is enabled and no
/// caller-supplied `banner_he` override is provided.
pub const PROPOSAL_SKETCH_BANNER_HE: &str = "שכבת הצעה — לא קובץ מקור מתוקן";
/// Default English overlay notice stamped when `proposal_sketch_banner` is enabled and no
/// caller-supplied `banner_en` override is provided.
pub const PROPOSAL_SKETCH_BANNER_EN: &str = "Proposal overlay — not a revised source file";

/// Standard ISO & custom architectural paper sheet sizes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SheetSize {
    A4,
    #[default]
    A3,
    A2,
    A1,
    A0,
    Custom {
        width_mm: f64,
        height_mm: f64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SheetOrientation {
    #[default]
    Landscape,
    Portrait,
}

impl SheetSize {
    /// Returns `(width_mm, height_mm)` for the given orientation.
    pub fn dimensions_mm(self, orientation: SheetOrientation) -> (f64, f64) {
        let (short, long) = match self {
            Self::A4 => (210.0, 297.0),
            Self::A3 => (297.0, 420.0),
            Self::A2 => (420.0, 594.0),
            Self::A1 => (594.0, 841.0),
            Self::A0 => (841.0, 1189.0),
            Self::Custom {
                width_mm,
                height_mm,
            } => return (width_mm, height_mm),
        };
        match orientation {
            SheetOrientation::Landscape => (long, short),
            SheetOrientation::Portrait => (short, long),
        }
    }
}

/// Physical model-space units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ModelUnits {
    #[default]
    Meters,
    Centimeters,
    Millimeters,
}

impl ModelUnits {
    pub fn mm_per_unit(self) -> f64 {
        match self {
            Self::Meters => 1000.0,
            Self::Centimeters => 10.0,
            Self::Millimeters => 1.0,
        }
    }
}

/// Axis-aligned rectangle in paper millimeters (`(0, 0)` at bottom-left of sheet).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RectMm {
    pub x_mm: f64,
    pub y_mm: f64,
    pub width_mm: f64,
    pub height_mm: f64,
}

/// Paper-space viewport mapping a clipped rectangular region of the sheet to model space
/// at its own exact architectural scale and with its own per-viewport frozen layers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlotViewport {
    pub id: String,
    pub paper_rect_mm: RectMm,
    /// Model-space point placed at the center of `paper_rect_mm`.
    pub model_center: Point2,
    /// Architectural scale denominator `S` for `1 : S` (e.g., `50.0` for `1:50`, `100.0` for `1:100`).
    pub scale_denominator: f64,
    /// Layers hidden inside this specific viewport while remaining visible in other viewports.
    #[serde(default)]
    pub frozen_layers: Vec<String>,
    #[serde(default = "default_true")]
    pub draw_border: bool,
    #[serde(default)]
    pub title: Option<String>,
}

fn default_true() -> bool {
    true
}

impl PlotViewport {
    pub fn is_layer_frozen(&self, layer: &str) -> bool {
        self.frozen_layers.iter().any(|f| f == layer)
    }

    /// PDF points per 1 model-space unit inside this viewport.
    pub fn pt_per_model_unit(&self, units: ModelUnits) -> Result<f64, PdfCadError> {
        if self.scale_denominator <= 0.0 || !self.scale_denominator.is_finite() {
            return Err(PdfCadError::InvalidScale(format!(
                "Viewport '{}' has invalid scale denominator {}",
                self.id, self.scale_denominator
            )));
        }
        let mm_per_unit_on_paper = units.mm_per_unit() / self.scale_denominator;
        Ok(mm_to_pt(mm_per_unit_on_paper))
    }

    /// Transform a model-space point into paper-space PDF points for this viewport.
    pub fn model_to_paper_pt(&self, p: Point2, units: ModelUnits) -> Result<Point2, PdfCadError> {
        let s = self.pt_per_model_unit(units)?;
        let vp_cx = mm_to_pt(self.paper_rect_mm.x_mm + 0.5 * self.paper_rect_mm.width_mm);
        let vp_cy = mm_to_pt(self.paper_rect_mm.y_mm + 0.5 * self.paper_rect_mm.height_mm);
        Ok(Point2::new(
            vp_cx + (p.x - self.model_center.x) * s,
            vp_cy + (p.y - self.model_center.y) * s,
        ))
    }
}

/// Layer definition for OCG PDF layers and ByLayer CTB/STB plot styling.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlotLayerSpec {
    pub name: String,
    #[serde(default)]
    pub aci_color: Option<u8>,
    #[serde(default)]
    pub rgb_color: Option<ColorRgba>,
    #[serde(default)]
    pub line_weight_mm: Option<f64>,
    #[serde(default)]
    pub named_plot_style: Option<String>,
    #[serde(default)]
    pub dash_pattern_mm: Vec<f64>,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default = "default_true")]
    pub plottable: bool,
}

impl PlotLayerSpec {
    pub fn simple(name: impl Into<String>, aci_color: u8, line_weight_mm: f64) -> Self {
        Self {
            name: name.into(),
            aci_color: Some(aci_color),
            rgb_color: None,
            line_weight_mm: Some(line_weight_mm),
            named_plot_style: None,
            dash_pattern_mm: Vec::new(),
            visible: true,
            plottable: true,
        }
    }
}

/// Optional per-entity pen overrides (overrides ByLayer properties before CTB/STB resolution).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct EntityPlotStyle {
    pub aci_color: Option<u8>,
    pub rgb_color: Option<ColorRgba>,
    pub line_weight_mm: Option<f64>,
    pub named_plot_style: Option<String>,
    /// Paper-space dash pattern in millimeters (e.g., `[2.5, 1.25]`).
    #[serde(default)]
    pub dash_pattern_mm: Vec<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TextAlign {
    #[default]
    Start,
    Center,
    End,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HatchPattern {
    Solid { fill_color: ColorRgba },
    Lines { angle_deg: f64, spacing_mm: f64 },
    CrossHatch { angle_deg: f64, spacing_mm: f64 },
}

/// Model-space CAD drafting entity to be plotted at exact architectural scale.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PlotEntity {
    Line {
        start: Point2,
        end: Point2,
        #[serde(default = "default_layer_zero")]
        layer: String,
        #[serde(default)]
        style: EntityPlotStyle,
        /// When `true` and the resolved pen has a dash pattern, emits individual stroked dash
        /// segments rather than a PDF `d` dash array (useful for testing broken-dash reconstruction
        /// and legacy plot driver fidelity).
        #[serde(default)]
        explode_dashes: bool,
    },
    Polyline {
        vertices: Vec<Point2>,
        /// Optional per-segment bulge values `tan(sweep / 4)` (`0.0` = straight segment).
        #[serde(default)]
        bulges: Vec<f64>,
        #[serde(default)]
        closed: bool,
        #[serde(default = "default_layer_zero")]
        layer: String,
        #[serde(default)]
        style: EntityPlotStyle,
    },
    Arc {
        center: Point2,
        radius: f64,
        start_angle_rad: f64,
        end_angle_rad: f64,
        #[serde(default = "default_layer_zero")]
        layer: String,
        #[serde(default)]
        style: EntityPlotStyle,
    },
    Circle {
        center: Point2,
        radius: f64,
        #[serde(default = "default_layer_zero")]
        layer: String,
        #[serde(default)]
        style: EntityPlotStyle,
    },
    Ellipse {
        center: Point2,
        rx: f64,
        ry: f64,
        #[serde(default)]
        rotation_rad: f64,
        #[serde(default)]
        start_angle_rad: f64,
        #[serde(default = "default_two_pi")]
        end_angle_rad: f64,
        #[serde(default = "default_layer_zero")]
        layer: String,
        #[serde(default)]
        style: EntityPlotStyle,
    },
    Hatch {
        outer_loop: Vec<Point2>,
        #[serde(default)]
        hole_loops: Vec<Vec<Point2>>,
        pattern: HatchPattern,
        #[serde(default = "default_layer_zero")]
        layer: String,
        #[serde(default)]
        style: EntityPlotStyle,
    },
    DimensionLinear {
        p1: Point2,
        p2: Point2,
        /// Perpendicular offset (in model units) of the dimension line from `p1 -> p2`.
        offset: f64,
        /// Optional explicit dimension label (defaults to integer centimeters e.g. `"400"`).
        #[serde(default)]
        text_override: Option<String>,
        #[serde(default = "default_dim_layer")]
        layer: String,
        #[serde(default)]
        style: EntityPlotStyle,
    },
    Text {
        text: String,
        position: Point2,
        /// Plotted text cap height on paper in millimeters (e.g., `2.5` mm).
        height_mm: f64,
        #[serde(default)]
        rotation_deg: f64,
        #[serde(default)]
        align: TextAlign,
        #[serde(default = "default_layer_zero")]
        layer: String,
        #[serde(default)]
        style: EntityPlotStyle,
    },
}

fn default_layer_zero() -> String {
    "0".to_string()
}

fn default_dim_layer() -> String {
    "A-ANNO-DIMS".to_string()
}

fn default_two_pi() -> f64 {
    2.0 * PI
}

impl PlotEntity {
    pub fn layer(&self) -> &str {
        match self {
            Self::Line { layer, .. }
            | Self::Polyline { layer, .. }
            | Self::Arc { layer, .. }
            | Self::Circle { layer, .. }
            | Self::Ellipse { layer, .. }
            | Self::Hatch { layer, .. }
            | Self::DimensionLinear { layer, .. }
            | Self::Text { layer, .. } => layer.as_str(),
        }
    }

    pub fn style(&self) -> &EntityPlotStyle {
        match self {
            Self::Line { style, .. }
            | Self::Polyline { style, .. }
            | Self::Arc { style, .. }
            | Self::Circle { style, .. }
            | Self::Ellipse { style, .. }
            | Self::Hatch { style, .. }
            | Self::DimensionLinear { style, .. }
            | Self::Text { style, .. } => style,
        }
    }

    pub fn extend_bbox(&self, bbox: &mut BBox2) {
        match self {
            Self::Line { start, end, .. } => {
                bbox.include(*start);
                bbox.include(*end);
            }
            Self::Polyline { vertices, .. } => {
                for &v in vertices {
                    bbox.include(v);
                }
            }
            Self::Arc { center, radius, .. } | Self::Circle { center, radius, .. } => {
                bbox.include(Point2::new(center.x - radius, center.y - radius));
                bbox.include(Point2::new(center.x + radius, center.y + radius));
            }
            Self::Ellipse { center, rx, ry, .. } => {
                let r = rx.max(*ry);
                bbox.include(Point2::new(center.x - r, center.y - r));
                bbox.include(Point2::new(center.x + r, center.y + r));
            }
            Self::Hatch { outer_loop, .. } => {
                for &v in outer_loop {
                    bbox.include(v);
                }
            }
            Self::DimensionLinear { p1, p2, offset, .. } => {
                bbox.include(*p1);
                bbox.include(*p2);
                let len = p1.distance_to(*p2).max(1e-6);
                let nx = -(p2.y - p1.y) / len;
                let ny = (p2.x - p1.x) / len;
                bbox.include(Point2::new(p1.x + nx * offset, p1.y + ny * offset));
                bbox.include(Point2::new(p2.x + nx * offset, p2.y + ny * offset));
            }
            Self::Text { position, .. } => {
                bbox.include(*position);
            }
        }
    }
}

/// Hebrew-first RTL architectural title block specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TitleBlockSpec {
    pub project_name_he: String,
    pub drawing_title_he: String,
    pub sheet_number: String,
    /// Scale note shown in the title block (e.g. `"קנ״מ 1:50"`).
    pub scale_label: String,
    pub architect_name: String,
    pub date: String,
    #[serde(default)]
    pub revision_code: Option<String>,
    #[serde(default)]
    pub draw_north_arrow: bool,
}

/// Coordinate reference frame for a revision cloud polygon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "space", rename_all = "snake_case")]
pub enum CloudCoordSpace {
    /// Model-space coordinates projected through the named viewport (or the first viewport if `None`).
    #[default]
    Model,
    ModelInViewport {
        viewport_id: String,
    },
    /// Physical sheet coordinates in millimeters from bottom-left `(0, 0)`.
    PaperMm,
}

/// Scalloped architectural revision cloud around a modified entity or room.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RevisionCloudSpec {
    /// Polygon vertices enclosing the revised geometry (minimum 3 points; 2 points auto-expands as a box).
    pub polygon: Vec<Point2>,
    #[serde(default)]
    pub coord_space: CloudCoordSpace,
    /// Target scallop chord length on paper in millimeters (default `5.5 mm`).
    #[serde(default = "default_scallop_mm")]
    pub scallop_chord_mm: f64,
    /// Revision delta tag number (e.g. `"1"`, `"2"` -> draws `Δ` callout triangle).
    #[serde(default)]
    pub revision_tag: Option<String>,
}

fn default_scallop_mm() -> f64 {
    5.5
}

/// One row of the Marked Revision dimensional change table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionChangeRow {
    pub tag: String,
    pub description_he: String,
    #[serde(default)]
    pub description_en: String,
    /// Caller-supplied overlay note or reference label.
    #[serde(alias = "note")]
    pub clause: String,
    pub before_value: String,
    pub after_value: String,
}

/// Marked Revision & Proposal Overlay specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RevisionOverlaySpec {
    #[serde(default)]
    pub clouds: Vec<RevisionCloudSpec>,
    #[serde(default)]
    pub changes: Vec<RevisionChangeRow>,
    /// Revision ink color (defaults to architectural revision crimson `RGB(208, 24, 56)`).
    #[serde(default)]
    pub revision_color: Option<ColorRgba>,
    /// When `true`, stamps a proposal overlay notice banner (caller-overrideable via
    /// `banner_he` / `banner_en`, defaulting to `PROPOSAL_SKETCH_BANNER_HE` / `_EN`).
    #[serde(default)]
    pub proposal_sketch_banner: bool,
    /// Optional caller-supplied Hebrew notice text for the overlay banner.
    #[serde(default)]
    pub banner_he: Option<String>,
    /// Optional caller-supplied English notice text for the overlay banner.
    #[serde(default)]
    pub banner_en: Option<String>,
    /// Optional extra sketch entities drawn on the proposal overlay.
    #[serde(default)]
    pub sketch_entities: Vec<PlotEntity>,
}

/// Complete specification for plotting an exact-scale vector architectural PDF sheet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlotSheetSpec {
    #[serde(default)]
    pub sheet_size: SheetSize,
    #[serde(default)]
    pub orientation: SheetOrientation,
    #[serde(default)]
    pub model_units: ModelUnits,
    /// Default scale denominator (e.g. `50.0` for `1:50`) used when `viewports` is empty.
    #[serde(default = "default_scale_50")]
    pub default_scale_denominator: f64,
    #[serde(default)]
    pub layers: Vec<PlotLayerSpec>,
    #[serde(default)]
    pub entities: Vec<PlotEntity>,
    #[serde(default)]
    pub viewports: Vec<PlotViewport>,
    #[serde(default)]
    pub plot_style_table: PlotStyleTable,
    #[serde(default)]
    pub title_block: Option<TitleBlockSpec>,
    #[serde(default)]
    pub revision_overlay: Option<RevisionOverlaySpec>,
    #[serde(default = "default_true")]
    pub compress_streams: bool,
}

fn default_scale_50() -> f64 {
    50.0
}

impl Default for PlotSheetSpec {
    fn default() -> Self {
        Self {
            sheet_size: SheetSize::A3,
            orientation: SheetOrientation::Landscape,
            model_units: ModelUnits::Meters,
            default_scale_denominator: 50.0,
            layers: Vec::new(),
            entities: Vec::new(),
            viewports: Vec::new(),
            plot_style_table: PlotStyleTable::architectural_metric(),
            title_block: None,
            revision_overlay: None,
            compress_streams: true,
        }
    }
}

/// Plot a complete exact-scale architectural vector PDF sheet using the built-in clean-room
/// vector font (or a custom TrueType `.ttf` via `plot_sheet_pdf_with_font`).
pub fn plot_sheet_pdf(spec: &PlotSheetSpec) -> Result<(Vec<u8>, FileReport), PdfCadError> {
    plot_sheet_pdf_with_font(spec, PlotFontSource::BuiltinArchitecturalVector)
}

/// Plot a complete exact-scale architectural vector PDF sheet with an explicit `PlotFontSource`
/// (either `BuiltinArchitecturalVector` or `TrueTypeBytes(Vec<u8>)` parsed via `ttf-parser`).
pub fn plot_sheet_pdf_with_font(
    spec: &PlotSheetSpec,
    font_source: PlotFontSource,
) -> Result<(Vec<u8>, FileReport), PdfCadError> {
    let (sheet_w_mm, sheet_h_mm) = spec.sheet_size.dimensions_mm(spec.orientation);
    let sheet_w_pt = mm_to_pt(sheet_w_mm);
    let sheet_h_pt = mm_to_pt(sheet_h_mm);

    let mut report = FileReport::new("1.7", "write");
    let mut font_builder = PdfFontBuilder::new(font_source)?;
    let mut ocg_reg = OcgRegistry::from_layer_specs(&spec.layers);

    let layer_lookup: BTreeMap<&str, &PlotLayerSpec> =
        spec.layers.iter().map(|l| (l.name.as_str(), l)).collect();

    let resolved_viewports = resolve_sheet_viewports(spec, sheet_w_mm, sheet_h_mm)?;

    let mut stream_ops = String::with_capacity(16_384);

    // 1. Draw sheet outer margin frame if title_block is requested
    if spec.title_block.is_some() {
        let oc_key = ocg_reg.register("TITLE-BLOCK", true);
        stream_ops.push_str(&format!("q\n/OC /{oc_key} BDC\n"));
        set_pdf_stroke(
            &mut stream_ops,
            &ResolvedPen {
                color: ColorRgba::BLACK,
                line_weight_mm: 0.40,
                line_cap: LineCap::Square,
                line_join: LineJoin::Miter,
                dash_pattern_mm: Vec::new(),
            },
            1.0,
        );
        let m_pt = mm_to_pt(8.0);
        stream_ops.push_str(&format!(
            "{:.3} {:.3} {:.3} {:.3} re S\n",
            m_pt,
            m_pt,
            sheet_w_pt - 2.0 * m_pt,
            sheet_h_pt - 2.0 * m_pt
        ));
        stream_ops.push_str("EMC\nQ\n");
    }

    // 2. Plot every paper-space viewport with exact rectangular clipping, exact scale CTM `cm`,
    //    per-viewport frozen layers, and OCG layer markers (`BDC`/`EMC`)!
    for vp in &resolved_viewports {
        let s = vp.pt_per_model_unit(spec.model_units)?;
        let vx = mm_to_pt(vp.paper_rect_mm.x_mm);
        let vy = mm_to_pt(vp.paper_rect_mm.y_mm);
        let vw = mm_to_pt(vp.paper_rect_mm.width_mm);
        let vh = mm_to_pt(vp.paper_rect_mm.height_mm);
        let vp_cx = vx + 0.5 * vw;
        let vp_cy = vy + 0.5 * vh;
        let tx = vp_cx - vp.model_center.x * s;
        let ty = vp_cy - vp.model_center.y * s;

        if vp.draw_border {
            let oc_key = ocg_reg.register("VIEWPORT-FRAME", true);
            stream_ops.push_str(&format!("q\n/OC /{oc_key} BDC\n"));
            set_pdf_stroke(
                &mut stream_ops,
                &ResolvedPen {
                    color: ColorRgba::rgb(120, 120, 120),
                    line_weight_mm: 0.15,
                    line_cap: LineCap::Square,
                    line_join: LineJoin::Miter,
                    dash_pattern_mm: Vec::new(),
                },
                1.0,
            );
            stream_ops.push_str(&format!("{vx:.3} {vy:.3} {vw:.3} {vh:.3} re S\nEMC\nQ\n"));
        }

        // Open viewport clip + exact scale CTM (`s 0 0 s tx ty cm`)
        stream_ops.push_str(&format!(
            "q\n{vx:.4} {vy:.4} {vw:.4} {vh:.4} re W n\n{s:.8} 0 0 {s:.8} {tx:.4} {ty:.4} cm\n"
        ));

        let mut active_ocg: Option<String> = None;
        for ent in &spec.entities {
            let layer_name = ent.layer();
            if vp.is_layer_frozen(layer_name) {
                continue;
            }
            let layer_spec = layer_lookup.get(layer_name).copied();
            if let Some(ls) = layer_spec {
                if !ls.plottable {
                    continue;
                }
            }
            let visible = layer_spec.map_or(true, |l| l.visible);
            let oc_key = ocg_reg.register(layer_name, visible);
            if active_ocg.as_deref() != Some(oc_key.as_str()) {
                if active_ocg.is_some() {
                    stream_ops.push_str("EMC\n");
                }
                stream_ops.push_str(&format!("/OC /{oc_key} BDC\n"));
                active_ocg = Some(oc_key);
            }

            let pen = resolve_entity_pen(&spec.plot_style_table, layer_spec, ent.style());
            emit_model_entity(
                &mut stream_ops,
                ent,
                &pen,
                s,
                spec.model_units,
                &mut font_builder,
            );
            report.counts.understood += 1;
        }

        // Also plot any sketch entities from RevisionOverlaySpec inside the primary viewport
        if let Some(ref rev) = spec.revision_overlay {
            for ent in &rev.sketch_entities {
                let layer_name = ent.layer();
                if vp.is_layer_frozen(layer_name) {
                    continue;
                }
                let oc_key = ocg_reg.register(layer_name, true);
                if active_ocg.as_deref() != Some(oc_key.as_str()) {
                    if active_ocg.is_some() {
                        stream_ops.push_str("EMC\n");
                    }
                    stream_ops.push_str(&format!("/OC /{oc_key} BDC\n"));
                    active_ocg = Some(oc_key);
                }
                let pen = resolve_entity_pen(&spec.plot_style_table, None, ent.style());
                emit_model_entity(
                    &mut stream_ops,
                    ent,
                    &pen,
                    s,
                    spec.model_units,
                    &mut font_builder,
                );
                report.counts.understood += 1;
            }
        }

        if active_ocg.is_some() {
            stream_ops.push_str("EMC\n");
        }
        stream_ops.push_str("Q\n");

        // Optional viewport caption label below/inside viewport corner
        if let Some(ref title) = vp.title {
            let oc_key = ocg_reg.register("VIEWPORT-FRAME", true);
            stream_ops.push_str(&format!("q\n/OC /{oc_key} BDC\n"));
            emit_paper_text(
                &mut stream_ops,
                &mut font_builder,
                title,
                Point2::new(vx + mm_to_pt(2.0), vy + mm_to_pt(2.0)),
                mm_to_pt(2.6),
                0.0,
                TextAlign::Start,
                ColorRgba::BLACK,
            );
            stream_ops.push_str("EMC\nQ\n");
        }
    }

    // 3. Draw RTL Hebrew Architectural Title Block (if present)
    if let Some(ref tb) = spec.title_block {
        emit_hebrew_title_block(
            &mut stream_ops,
            &mut font_builder,
            &mut ocg_reg,
            tb,
            sheet_w_mm,
            sheet_h_mm,
        );
        report.counts.understood += 1;
    }

    // 4. Draw Marked Revision Overlay (scalloped clouds, bilingual dimensional change table,
    //    and optional caller-overrideable proposal overlay banner)
    if let Some(ref rev) = spec.revision_overlay {
        emit_revision_overlay(
            &mut stream_ops,
            &mut font_builder,
            &mut ocg_reg,
            rev,
            &resolved_viewports,
            spec.model_units,
            sheet_w_mm,
            sheet_h_mm,
            spec.title_block.is_some(),
        )?;
        report.counts.understood += rev.clouds.len() + rev.changes.len();
    }

    let pdf_bytes = assemble_single_page_pdf(
        sheet_w_pt,
        sheet_h_pt,
        stream_ops.into_bytes(),
        &font_builder,
        &ocg_reg,
        spec.compress_streams,
    )?;

    Ok((pdf_bytes, report))
}

/// Overlays scalloped revision clouds, a bilingual dimensional change table with caller-supplied
/// overlay notes, optional sketch geometry, and an optional caller-overrideable notice banner
/// (defaulting to `"שכבת הצעה — לא קובץ מקור מתוקן"` / `"Proposal overlay — not a revised source file"`)
/// directly onto an existing source PDF page
/// without destroying or flattening any of the source PDF's existing objects!
pub fn plot_overlay_on_existing_pdf(
    base_pdf_bytes: &[u8],
    page_number: u32,
    overlay: &RevisionOverlaySpec,
    scale_denominator: Option<f64>,
    model_units: ModelUnits,
) -> Result<(Vec<u8>, FileReport), PdfCadError> {
    let mut doc = Document::load_mem(base_pdf_bytes)
        .map_err(|e| PdfCadError::PdfParse(format!("Failed to load base PDF for overlay: {e}")))?;

    let pages = doc.get_pages();
    let Some(&page_id) = pages.get(&page_number) else {
        return Err(PdfCadError::InvalidPage(page_number));
    };

    let (sheet_w_pt, sheet_h_pt) = {
        let pd = doc
            .get_object(page_id)
            .and_then(|o| o.as_dict())
            .map_err(|e| PdfCadError::PdfParse(format!("Invalid page dict: {e}")))?;
        let mb = pd
            .get(b"MediaBox")
            .ok()
            .and_then(|o| o.as_array().ok())
            .cloned()
            .unwrap_or_else(|| {
                vec![
                    Object::Integer(0),
                    Object::Integer(0),
                    Object::Real(841.89),
                    Object::Real(595.28),
                ]
            });
        let num = |o: &Object| match o {
            Object::Real(r) => *r as f64,
            Object::Integer(i) => *i as f64,
            _ => 0.0,
        };
        if mb.len() >= 4 {
            (
                (num(&mb[2]) - num(&mb[0])).abs(),
                (num(&mb[3]) - num(&mb[1])).abs(),
            )
        } else {
            (841.89, 595.28)
        }
    };
    let sheet_w_mm = pt_to_mm(sheet_w_pt);
    let sheet_h_mm = pt_to_mm(sheet_h_pt);

    let mut font_builder = PdfFontBuilder::new(PlotFontSource::BuiltinArchitecturalVector)?;
    let mut ocg_reg = OcgRegistry::with_prefix("ROC");
    let mut stream_ops = String::from("q\n");

    let denom = scale_denominator.unwrap_or(50.0);
    let default_vp = PlotViewport {
        id: "overlay-vp".to_string(),
        paper_rect_mm: RectMm {
            x_mm: 0.0,
            y_mm: 0.0,
            width_mm: sheet_w_mm,
            height_mm: sheet_h_mm,
        },
        model_center: Point2::new(
            0.5 * sheet_w_mm * denom / model_units.mm_per_unit(),
            0.5 * sheet_h_mm * denom / model_units.mm_per_unit(),
        ),
        scale_denominator: denom,
        frozen_layers: Vec::new(),
        draw_border: false,
        title: None,
    };

    // Plot sketch entities if provided
    if !overlay.sketch_entities.is_empty() {
        let s = default_vp.pt_per_model_unit(model_units)?;
        let rev_color = overlay
            .revision_color
            .unwrap_or(ColorRgba::rgb(208, 24, 56));
        let oc_key = ocg_reg.register("PROPOSAL-SKETCH", true);
        stream_ops.push_str(&format!("q\n/OC /{oc_key} BDC\n{s:.8} 0 0 {s:.8} 0 0 cm\n"));
        for ent in &overlay.sketch_entities {
            let pen = ResolvedPen {
                color: ent.style().rgb_color.unwrap_or(rev_color),
                line_weight_mm: ent.style().line_weight_mm.unwrap_or(0.35),
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                dash_pattern_mm: ent.style().dash_pattern_mm.clone(),
            };
            emit_model_entity(
                &mut stream_ops,
                ent,
                &pen,
                s,
                model_units,
                &mut font_builder,
            );
        }
        stream_ops.push_str("EMC\nQ\n");
    }

    emit_revision_overlay(
        &mut stream_ops,
        &mut font_builder,
        &mut ocg_reg,
        overlay,
        &[default_vp],
        model_units,
        sheet_w_mm,
        sheet_h_mm,
        false,
    )?;
    stream_ops.push_str("Q\n");

    // Embed overlay fonts (using non-colliding `/RF1`, `/RF2` keys if `/F1` already exists!)
    // Let's remap `/F1` -> `/RF1` in `stream_ops` so we NEVER collide with base PDF `/F1`!
    let overlay_fonts = font_builder.embed_into_document(&mut doc);
    let mut remapped_fonts = Dictionary::new();
    for (k, v) in overlay_fonts.iter() {
        let old_name = String::from_utf8_lossy(k);
        let new_name = format!("R{old_name}");
        stream_ops = stream_ops.replace(&format!("/{old_name} "), &format!("/{new_name} "));
        remapped_fonts.set(new_name, v.clone());
    }

    let (oc_props_res, ocg_ids) = ocg_reg.embed_into_document(&mut doc);

    // Wrap original page Contents in `q` .. `Q` and append overlay stream
    let q_open_id = doc.add_object(Stream::new(Dictionary::new(), b"q\n".to_vec()));
    let q_close_over_id = doc.add_object(make_pdf_stream(
        format!("Q\n{stream_ops}").into_bytes(),
        true,
    )?);

    // Update page `/Contents` and `/Resources`
    let existing_contents = doc
        .get_object(page_id)
        .and_then(|o| o.as_dict())
        .ok()
        .and_then(|d| d.get(b"Contents").ok().cloned());

    let new_contents_arr = match existing_contents {
        Some(Object::Array(mut arr)) => {
            let mut v = vec![Object::Reference(q_open_id)];
            v.append(&mut arr);
            v.push(Object::Reference(q_close_over_id));
            v
        }
        Some(other) => vec![
            Object::Reference(q_open_id),
            other,
            Object::Reference(q_close_over_id),
        ],
        None => vec![Object::Reference(q_close_over_id)],
    };

    // Merge `/Resources`
    let existing_res_dict = doc
        .get_object(page_id)
        .and_then(|o| o.as_dict())
        .ok()
        .and_then(|d| d.get(b"Resources").ok().cloned())
        .and_then(|r| match r {
            Object::Reference(rid) => doc
                .get_object(rid)
                .ok()
                .and_then(|o| o.as_dict().ok())
                .cloned(),
            Object::Dictionary(d) => Some(d),
            _ => None,
        })
        .unwrap_or_default();

    let mut merged_res = existing_res_dict;
    let mut font_dict = merged_res
        .get(b"Font")
        .ok()
        .and_then(|f| match f {
            Object::Reference(fid) => doc
                .get_object(*fid)
                .ok()
                .and_then(|o| o.as_dict().ok())
                .cloned(),
            Object::Dictionary(d) => Some(d.clone()),
            _ => None,
        })
        .unwrap_or_default();
    for (k, v) in remapped_fonts.iter() {
        font_dict.set(k.clone(), v.clone());
    }
    merged_res.set("Font", Object::Dictionary(font_dict));

    let mut props_dict = merged_res
        .get(b"Properties")
        .ok()
        .and_then(|p| match p {
            Object::Reference(pid) => doc
                .get_object(*pid)
                .ok()
                .and_then(|o| o.as_dict().ok())
                .cloned(),
            Object::Dictionary(d) => Some(d.clone()),
            _ => None,
        })
        .unwrap_or_default();
    for (k, v) in oc_props_res.iter() {
        props_dict.set(k.clone(), v.clone());
    }
    merged_res.set("Properties", Object::Dictionary(props_dict));
    let merged_res_id = doc.add_object(merged_res);

    if let Ok(Object::Dictionary(ref mut pd)) = doc.get_object_mut(page_id) {
        pd.set("Contents", Object::Array(new_contents_arr));
        pd.set("Resources", Object::Reference(merged_res_id));
    }

    // Merge OCGs into Catalog `/OCProperties`
    merge_ocgs_into_catalog(&mut doc, &ocg_ids);

    let mut out_bytes = Vec::new();
    doc.save_to(&mut out_bytes)
        .map_err(|e| PdfCadError::IoError(format!("Failed to serialize overlay PDF: {e}")))?;

    let mut report = FileReport::new(doc.version, "write");
    report.counts.understood =
        overlay.clouds.len() + overlay.changes.len() + overlay.sketch_entities.len();
    Ok((out_bytes, report))
}

// ---------------------------------------------------------------------------
// Viewport Layout & Pen Resolution
// ---------------------------------------------------------------------------

fn resolve_sheet_viewports(
    spec: &PlotSheetSpec,
    sheet_w_mm: f64,
    sheet_h_mm: f64,
) -> Result<Vec<PlotViewport>, PdfCadError> {
    if !spec.viewports.is_empty() {
        return Ok(spec.viewports.clone());
    }
    let margin_mm = 10.0;
    let bottom_reserve_mm = if spec.title_block.is_some() {
        38.0
    } else {
        margin_mm
    };
    let top_reserve_mm = if spec
        .revision_overlay
        .as_ref()
        .is_some_and(|r| r.proposal_sketch_banner)
    {
        24.0
    } else {
        margin_mm
    };

    let mut bbox = BBox2::empty();
    for ent in &spec.entities {
        ent.extend_bbox(&mut bbox);
    }
    let model_center = if bbox.min.x.is_finite() && bbox.max.x.is_finite() {
        Point2::new(
            0.5 * (bbox.min.x + bbox.max.x),
            0.5 * (bbox.min.y + bbox.max.y),
        )
    } else {
        Point2::new(0.0, 0.0)
    };

    Ok(vec![PlotViewport {
        id: "main".to_string(),
        paper_rect_mm: RectMm {
            x_mm: margin_mm,
            y_mm: bottom_reserve_mm,
            width_mm: (sheet_w_mm - 2.0 * margin_mm).max(20.0),
            height_mm: (sheet_h_mm - bottom_reserve_mm - top_reserve_mm).max(20.0),
        },
        model_center,
        scale_denominator: spec.default_scale_denominator,
        frozen_layers: Vec::new(),
        draw_border: false,
        title: None,
    }])
}

fn resolve_entity_pen(
    table: &PlotStyleTable,
    layer: Option<&PlotLayerSpec>,
    style: &EntityPlotStyle,
) -> ResolvedPen {
    let aci = style.aci_color.or_else(|| layer.and_then(|l| l.aci_color));
    let named = style
        .named_plot_style
        .as_deref()
        .or_else(|| layer.and_then(|l| l.named_plot_style.as_deref()));
    let rgb = style.rgb_color.or_else(|| layer.and_then(|l| l.rgb_color));
    let weight = style
        .line_weight_mm
        .or_else(|| layer.and_then(|l| l.line_weight_mm));
    let dash: &[f64] = if !style.dash_pattern_mm.is_empty() {
        &style.dash_pattern_mm
    } else if let Some(l) = layer {
        &l.dash_pattern_mm
    } else {
        &[]
    };
    table.resolve_pen(aci, named, rgb, weight, dash)
}

fn set_pdf_stroke(ops: &mut String, pen: &ResolvedPen, ctm_scale: f64) {
    let (r, g, b) = pen.color.to_f64_rgb();
    let lw_model = mm_to_pt(pen.line_weight_mm) / ctm_scale.max(1e-9);
    ops.push_str(&format!(
        "{r:.4} {g:.4} {b:.4} RG\n{lw_model:.6} w\n{} J\n{} j\n",
        pen.line_cap.to_pdf_code(),
        pen.line_join.to_pdf_code()
    ));
    if pen.dash_pattern_mm.is_empty() {
        ops.push_str("[] 0 d\n");
    } else {
        let parts: Vec<String> = pen
            .dash_pattern_mm
            .iter()
            .map(|&d_mm| format!("{:.6}", mm_to_pt(d_mm) / ctm_scale.max(1e-9)))
            .collect();
        ops.push_str(&format!("[{}] 0 d\n", parts.join(" ")));
    }
}

fn set_pdf_fill_color(ops: &mut String, color: ColorRgba) {
    let (r, g, b) = color.to_f64_rgb();
    ops.push_str(&format!("{r:.4} {g:.4} {b:.4} rg\n"));
}

// ---------------------------------------------------------------------------
// Exact Vector CAD Geometry Emitters (Cubic Bézier Arcs, Hatches, Dimensions, Text)
// ---------------------------------------------------------------------------

fn emit_model_entity(
    ops: &mut String,
    ent: &PlotEntity,
    pen: &ResolvedPen,
    ctm_scale: f64,
    units: ModelUnits,
    font_builder: &mut PdfFontBuilder,
) {
    match ent {
        PlotEntity::Line {
            start,
            end,
            explode_dashes,
            ..
        } => {
            if *explode_dashes && pen.dash_pattern_mm.len() >= 2 {
                let mut solid_pen = pen.clone();
                solid_pen.dash_pattern_mm.clear();
                set_pdf_stroke(ops, &solid_pen, ctm_scale);
                emit_exploded_dashed_segment(ops, *start, *end, &pen.dash_pattern_mm, ctm_scale);
            } else {
                set_pdf_stroke(ops, pen, ctm_scale);
                ops.push_str(&format!(
                    "{:.6} {:.6} m {:.6} {:.6} l S\n",
                    start.x, start.y, end.x, end.y
                ));
            }
        }
        PlotEntity::Polyline {
            vertices,
            bulges,
            closed,
            ..
        } => {
            if vertices.len() < 2 {
                return;
            }
            set_pdf_stroke(ops, pen, ctm_scale);
            append_polyline_path(ops, vertices, bulges, *closed);
            ops.push_str("S\n");
        }
        PlotEntity::Arc {
            center,
            radius,
            start_angle_rad,
            end_angle_rad,
            ..
        } => {
            if *radius <= 0.0 || !radius.is_finite() {
                return;
            }
            set_pdf_stroke(ops, pen, ctm_scale);
            let mut sweep = (*end_angle_rad - *start_angle_rad).rem_euclid(2.0 * PI);
            if sweep <= 1e-6 {
                sweep = 2.0 * PI;
            }
            let cubics = circular_arc_to_beziers(*center, *radius, *start_angle_rad, sweep);
            if let Some(&(p0, _, _, _)) = cubics.first() {
                ops.push_str(&format!("{:.6} {:.6} m\n", p0.x, p0.y));
                for &(_, c1, c2, p3) in &cubics {
                    ops.push_str(&format!(
                        "{:.6} {:.6} {:.6} {:.6} {:.6} {:.6} c\n",
                        c1.x, c1.y, c2.x, c2.y, p3.x, p3.y
                    ));
                }
                ops.push_str("S\n");
            }
        }
        PlotEntity::Circle { center, radius, .. } => {
            if *radius <= 0.0 {
                return;
            }
            set_pdf_stroke(ops, pen, ctm_scale);
            let cubics = circular_arc_to_beziers(*center, *radius, 0.0, 2.0 * PI);
            if let Some(&(p0, _, _, _)) = cubics.first() {
                ops.push_str(&format!("{:.6} {:.6} m\n", p0.x, p0.y));
                for &(_, c1, c2, p3) in &cubics {
                    ops.push_str(&format!(
                        "{:.6} {:.6} {:.6} {:.6} {:.6} {:.6} c\n",
                        c1.x, c1.y, c2.x, c2.y, p3.x, p3.y
                    ));
                }
                ops.push_str("h S\n");
            }
        }
        PlotEntity::Ellipse {
            center,
            rx,
            ry,
            rotation_rad,
            start_angle_rad,
            end_angle_rad,
            ..
        } => {
            if *rx <= 0.0 || *ry <= 0.0 {
                return;
            }
            set_pdf_stroke(ops, pen, ctm_scale);
            let mut sweep = *end_angle_rad - *start_angle_rad;
            while sweep <= 0.0 {
                sweep += 2.0 * PI;
            }
            let is_full = (sweep - 2.0 * PI).abs() < 1e-4;
            let unit_cubics =
                circular_arc_to_beziers(Point2::new(0.0, 0.0), 1.0, *start_angle_rad, sweep);
            let cos_r = rotation_rad.cos();
            let sin_r = rotation_rad.sin();
            let map_pt = |u: Point2| -> Point2 {
                let sx = u.x * rx;
                let sy = u.y * ry;
                Point2::new(
                    center.x + sx * cos_r - sy * sin_r,
                    center.y + sx * sin_r + sy * cos_r,
                )
            };
            if let Some(&(u0, _, _, _)) = unit_cubics.first() {
                let p0 = map_pt(u0);
                ops.push_str(&format!("{:.6} {:.6} m\n", p0.x, p0.y));
                for &(_, uc1, uc2, up3) in &unit_cubics {
                    let c1 = map_pt(uc1);
                    let c2 = map_pt(uc2);
                    let p3 = map_pt(up3);
                    ops.push_str(&format!(
                        "{:.6} {:.6} {:.6} {:.6} {:.6} {:.6} c\n",
                        c1.x, c1.y, c2.x, c2.y, p3.x, p3.y
                    ));
                }
                if is_full {
                    ops.push_str("h S\n");
                } else {
                    ops.push_str("S\n");
                }
            }
        }
        PlotEntity::Hatch {
            outer_loop,
            hole_loops,
            pattern,
            ..
        } => {
            if outer_loop.len() < 3 {
                return;
            }
            ops.push_str("q\n");
            match pattern {
                HatchPattern::Solid { fill_color } => {
                    set_pdf_fill_color(ops, *fill_color);
                    append_simple_loop(ops, outer_loop);
                    for hole in hole_loops {
                        if hole.len() >= 3 {
                            append_simple_loop(ops, hole);
                        }
                    }
                    ops.push_str("f*\n");
                }
                HatchPattern::Lines {
                    angle_deg,
                    spacing_mm,
                } => {
                    append_simple_loop(ops, outer_loop);
                    for hole in hole_loops {
                        if hole.len() >= 3 {
                            append_simple_loop(ops, hole);
                        }
                    }
                    ops.push_str("W* n\n");
                    set_pdf_stroke(ops, pen, ctm_scale);
                    let spacing_model = mm_to_pt(spacing_mm.max(0.25)) / ctm_scale.max(1e-9);
                    emit_hatch_lines_in_bbox(ops, outer_loop, *angle_deg, spacing_model);
                }
                HatchPattern::CrossHatch {
                    angle_deg,
                    spacing_mm,
                } => {
                    append_simple_loop(ops, outer_loop);
                    for hole in hole_loops {
                        if hole.len() >= 3 {
                            append_simple_loop(ops, hole);
                        }
                    }
                    ops.push_str("W* n\n");
                    set_pdf_stroke(ops, pen, ctm_scale);
                    let spacing_model = mm_to_pt(spacing_mm.max(0.25)) / ctm_scale.max(1e-9);
                    emit_hatch_lines_in_bbox(ops, outer_loop, *angle_deg, spacing_model);
                    emit_hatch_lines_in_bbox(ops, outer_loop, *angle_deg + 90.0, spacing_model);
                }
            }
            ops.push_str("Q\n");
        }
        PlotEntity::DimensionLinear {
            p1,
            p2,
            offset,
            text_override,
            ..
        } => {
            let len = p1.distance_to(*p2);
            if len <= 1e-6 {
                return;
            }
            let ux = (p2.x - p1.x) / len;
            let uy = (p2.y - p1.y) / len;
            let nx = -uy;
            let ny = ux;

            let d1 = Point2::new(p1.x + nx * offset, p1.y + ny * offset);
            let d2 = Point2::new(p2.x + nx * offset, p2.y + ny * offset);

            set_pdf_stroke(ops, pen, ctm_scale);
            // Extension lines with small gap + overshoot in paper mm
            let ext_sign = if *offset >= 0.0 { 1.0 } else { -1.0 };
            let gap_model = mm_to_pt(1.0) / ctm_scale.max(1e-9);
            let over_model = mm_to_pt(1.5) / ctm_scale.max(1e-9);
            let e1_start = Point2::new(
                p1.x + nx * ext_sign * gap_model,
                p1.y + ny * ext_sign * gap_model,
            );
            let e1_end = Point2::new(
                d1.x + nx * ext_sign * over_model,
                d1.y + ny * ext_sign * over_model,
            );
            let e2_start = Point2::new(
                p2.x + nx * ext_sign * gap_model,
                p2.y + ny * ext_sign * gap_model,
            );
            let e2_end = Point2::new(
                d2.x + nx * ext_sign * over_model,
                d2.y + ny * ext_sign * over_model,
            );

            // Dimension baseline + extension lines + 45-degree architectural slash ticks
            let tick_half = mm_to_pt(1.1) / ctm_scale.max(1e-9);
            let tx_dir = (ux + nx) * std::f64::consts::FRAC_1_SQRT_2;
            let ty_dir = (uy + ny) * std::f64::consts::FRAC_1_SQRT_2;

            ops.push_str(&format!(
                "{:.6} {:.6} m {:.6} {:.6} l S\n\
                 {:.6} {:.6} m {:.6} {:.6} l S\n\
                 {:.6} {:.6} m {:.6} {:.6} l S\n\
                 {:.6} {:.6} m {:.6} {:.6} l S\n\
                 {:.6} {:.6} m {:.6} {:.6} l S\n",
                d1.x,
                d1.y,
                d2.x,
                d2.y,
                e1_start.x,
                e1_start.y,
                e1_end.x,
                e1_end.y,
                e2_start.x,
                e2_start.y,
                e2_end.x,
                e2_end.y,
                d1.x - tx_dir * tick_half,
                d1.y - ty_dir * tick_half,
                d1.x + tx_dir * tick_half,
                d1.y + ty_dir * tick_half,
                d2.x - tx_dir * tick_half,
                d2.y - ty_dir * tick_half,
                d2.x + tx_dir * tick_half,
                d2.y + ty_dir * tick_half,
            ));

            // Callout label (Israeli architectural convention: integer centimeters by default)
            let label = text_override.clone().unwrap_or_else(|| {
                let cm = len * units.mm_per_unit() * 0.1;
                format!("{:.0}", cm)
            });
            let text_h_model = mm_to_pt(2.2) / ctm_scale.max(1e-9);
            let text_offset_model = mm_to_pt(1.0) / ctm_scale.max(1e-9);
            let mid = d1.midpoint(d2);
            let mut angle = uy.atan2(ux);
            // Keep dimension text upright (never upside-down!)
            if angle > PI * 0.5 {
                angle -= PI;
            } else if angle <= -PI * 0.5 {
                angle += PI;
            }
            let up_nx = -angle.sin();
            let up_ny = angle.cos();
            let label_pos = Point2::new(
                mid.x + up_nx * text_offset_model,
                mid.y + up_ny * text_offset_model,
            );
            emit_model_text(
                ops,
                font_builder,
                &label,
                label_pos,
                text_h_model,
                angle,
                TextAlign::Center,
                pen.color,
            );
        }
        PlotEntity::Text {
            text,
            position,
            height_mm,
            rotation_deg,
            align,
            ..
        } => {
            let text_h_model = mm_to_pt(*height_mm) / ctm_scale.max(1e-9);
            emit_model_text(
                ops,
                font_builder,
                text,
                *position,
                text_h_model,
                rotation_deg.to_radians(),
                *align,
                pen.color,
            );
        }
    }
}

fn emit_exploded_dashed_segment(
    ops: &mut String,
    start: Point2,
    end: Point2,
    dash_mm: &[f64],
    ctm_scale: f64,
) {
    let total_len = start.distance_to(end);
    if total_len <= 1e-6 {
        return;
    }
    let ux = (end.x - start.x) / total_len;
    let uy = (end.y - start.y) / total_len;
    let dash_len = (mm_to_pt(dash_mm[0]) / ctm_scale.max(1e-9)).max(1e-4);
    let gap_len = (mm_to_pt(dash_mm[1]) / ctm_scale.max(1e-9)).max(1e-4);

    if total_len <= dash_len * 1.25 {
        ops.push_str(&format!(
            "{:.6} {:.6} m {:.6} {:.6} l S\n",
            start.x, start.y, end.x, end.y
        ));
        return;
    }

    // Standard ISO 128 / CAD symmetric dash phasing: both endpoints start/end on a balanced solid dash
    // so exact geometric line endpoints are preserved on paper.
    let cycle = dash_len + gap_len;
    let interior_cycles = (((total_len - dash_len) / cycle).floor() as usize).max(1);
    let interior_span = (interior_cycles.saturating_sub(1)) as f64 * cycle + gap_len;
    let end_dash = 0.5 * (total_len - interior_span);

    if end_dash <= 1e-5 {
        ops.push_str(&format!(
            "{:.6} {:.6} m {:.6} {:.6} l S\n",
            start.x, start.y, end.x, end.y
        ));
        return;
    }

    let emit_seg = |buf: &mut String, t0: f64, t1: f64| {
        let p0 = Point2::new(start.x + ux * t0, start.y + uy * t0);
        let p1 = Point2::new(start.x + ux * t1, start.y + uy * t1);
        buf.push_str(&format!(
            "{:.6} {:.6} m {:.6} {:.6} l S\n",
            p0.x, p0.y, p1.x, p1.y
        ));
    };

    // Leading balanced dash starting at exact `start`
    emit_seg(ops, 0.0, end_dash);
    let mut t = end_dash + gap_len;
    for _ in 0..interior_cycles.saturating_sub(1) {
        emit_seg(ops, t, t + dash_len);
        t += cycle;
    }
    // Trailing balanced dash terminating at exact `end`
    emit_seg(ops, (total_len - end_dash).max(t), total_len);
}

fn append_simple_loop(ops: &mut String, pts: &[Point2]) {
    if let Some(&first) = pts.first() {
        ops.push_str(&format!("{:.6} {:.6} m\n", first.x, first.y));
        for &p in &pts[1..] {
            ops.push_str(&format!("{:.6} {:.6} l\n", p.x, p.y));
        }
        ops.push_str("h\n");
    }
}

fn append_polyline_path(ops: &mut String, vertices: &[Point2], bulges: &[f64], closed: bool) {
    let n = vertices.len();
    if n < 2 {
        return;
    }
    ops.push_str(&format!("{:.6} {:.6} m\n", vertices[0].x, vertices[0].y));
    let seg_count = if closed { n } else { n - 1 };
    for i in 0..seg_count {
        let a = vertices[i];
        let b = vertices[(i + 1) % n];
        let bulge = bulges.get(i).copied().unwrap_or(0.0);
        if bulge.abs() < 1e-6 || a.distance_to(b) < 1e-7 {
            ops.push_str(&format!("{:.6} {:.6} l\n", b.x, b.y));
        } else {
            // CAD bulge `b = tan(sweep / 4)` -> exact circular arc cubic Béziers
            let sweep = 4.0 * bulge.atan();
            let chord = a.distance_to(b);
            let radius = (chord / (2.0 * (0.5 * sweep.abs()).sin())).abs();
            let mid = a.midpoint(b);
            let cot_half = (1.0 - bulge * bulge) / (2.0 * bulge);
            let dx = b.x - a.x;
            let dy = b.y - a.y;
            let center = Point2::new(mid.x - 0.5 * dy * cot_half, mid.y + 0.5 * dx * cot_half);
            let start_ang = center.angle_to(a);
            for (_, c1, c2, p3) in circular_arc_to_beziers(center, radius, start_ang, sweep) {
                ops.push_str(&format!(
                    "{:.6} {:.6} {:.6} {:.6} {:.6} {:.6} c\n",
                    c1.x, c1.y, c2.x, c2.y, p3.x, p3.y
                ));
            }
        }
    }
    if closed {
        ops.push_str("h\n");
    }
}

/// Converts any circular arc (`center`, `radius`, `start_angle`, signed `sweep_rad`) into 1–4
/// exact piecewise cubic Bézier splines (each $\le 90^\circ$, radial error $< 2.73 \times 10^{-4} R$).
pub fn circular_arc_to_beziers(
    center: Point2,
    radius: f64,
    start_angle: f64,
    sweep_rad: f64,
) -> Vec<(Point2, Point2, Point2, Point2)> {
    let steps = ((sweep_rad.abs() / (PI * 0.5)).ceil() as usize).clamp(1, 8);
    let d_theta = sweep_rad / steps as f64;
    let k = (4.0 / 3.0) * (0.25 * d_theta).tan();

    let mut out = Vec::with_capacity(steps);
    for i in 0..steps {
        let a0 = start_angle + i as f64 * d_theta;
        let a1 = a0 + d_theta;
        let (sin0, cos0) = a0.sin_cos();
        let (sin1, cos1) = a1.sin_cos();

        let p0 = Point2::new(center.x + radius * cos0, center.y + radius * sin0);
        let p3 = Point2::new(center.x + radius * cos1, center.y + radius * sin1);
        let c1 = Point2::new(p0.x - k * radius * sin0, p0.y + k * radius * cos0);
        let c2 = Point2::new(p3.x + k * radius * sin1, p3.y - k * radius * cos1);
        out.push((p0, c1, c2, p3));
    }
    out
}

fn emit_hatch_lines_in_bbox(ops: &mut String, loop_pts: &[Point2], angle_deg: f64, spacing: f64) {
    let Some(bb) = BBox2::from_points(loop_pts) else {
        return;
    };
    let cx = 0.5 * (bb.min.x + bb.max.x);
    let cy = 0.5 * (bb.min.y + bb.max.y);
    let half_diag = 0.5 * bb.width().hypot(bb.height()) + spacing;

    let ang = angle_deg.to_radians();
    let ux = ang.cos();
    let uy = ang.sin();
    let nx = -uy;
    let ny = ux;

    let max_steps = ((2.0 * half_diag / spacing).ceil() as i32).clamp(1, 2000);
    let half_steps = max_steps / 2;
    for k in -half_steps..=half_steps {
        let off = k as f64 * spacing;
        let ox = cx + nx * off;
        let oy = cy + ny * off;
        let p0 = Point2::new(ox - ux * half_diag, oy - uy * half_diag);
        let p1 = Point2::new(ox + ux * half_diag, oy + uy * half_diag);
        ops.push_str(&format!(
            "{:.6} {:.6} m {:.6} {:.6} l\n",
            p0.x, p0.y, p1.x, p1.y
        ));
    }
    ops.push_str("S\n");
}

#[allow(clippy::too_many_arguments)]
fn emit_model_text(
    ops: &mut String,
    font_builder: &mut PdfFontBuilder,
    text: &str,
    pos: Point2,
    font_size_model: f64,
    rotation_rad: f64,
    align: TextAlign,
    color: ColorRgba,
) {
    if text.is_empty() {
        return;
    }
    let width_model = font_builder.measure_text_pt(text, font_size_model);
    let shift = match align {
        TextAlign::Start => 0.0,
        TextAlign::Center => -0.5 * width_model,
        TextAlign::End => -width_model,
    };
    let cos_a = rotation_rad.cos();
    let sin_a = rotation_rad.sin();
    let ox = pos.x + shift * cos_a;
    let oy = pos.y + shift * sin_a;

    set_pdf_fill_color(ops, color);
    ops.push_str("BT\n");
    ops.push_str(&format!(
        "{cos_a:.6} {sin_a:.6} {:.6} {cos_a:.6} {ox:.6} {oy:.6} Tm\n",
        -sin_a
    ));
    let encoded = font_builder.encode_logical_text_ops(text, font_size_model);
    ops.push_str(&encoded);
    ops.push_str("ET\n");
}

#[allow(clippy::too_many_arguments)]
fn emit_paper_text(
    ops: &mut String,
    font_builder: &mut PdfFontBuilder,
    text: &str,
    pos_pt: Point2,
    font_size_pt: f64,
    rotation_rad: f64,
    align: TextAlign,
    color: ColorRgba,
) {
    emit_model_text(
        ops,
        font_builder,
        text,
        pos_pt,
        font_size_pt,
        rotation_rad,
        align,
        color,
    );
}

// ---------------------------------------------------------------------------
// RTL Hebrew Architectural Title Block
// ---------------------------------------------------------------------------

fn emit_hebrew_title_block(
    ops: &mut String,
    font_builder: &mut PdfFontBuilder,
    ocg_reg: &mut OcgRegistry,
    tb: &TitleBlockSpec,
    sheet_w_mm: f64,
    sheet_h_mm: f64,
) {
    let oc_key = ocg_reg.register("TITLE-BLOCK", true);
    ops.push_str(&format!("q\n/OC /{oc_key} BDC\n"));

    let margin_mm = 8.0;
    let box_w_mm = (170.0_f64).min(sheet_w_mm - 2.0 * margin_mm);
    let box_h_mm = 26.0;
    // RTL Israeli architectural standard: title block sits at bottom-right (or bottom-left on folded A3/A1;
    // bottom-right corner is universal on Israeli landscape sheets).
    let x0 = mm_to_pt(sheet_w_mm - margin_mm - box_w_mm);
    let y0 = mm_to_pt(margin_mm);
    let bw = mm_to_pt(box_w_mm);
    let bh = mm_to_pt(box_h_mm);

    set_pdf_fill_color(ops, ColorRgba::WHITE);
    ops.push_str(&format!("{x0:.3} {y0:.3} {bw:.3} {bh:.3} re f\n"));

    set_pdf_stroke(
        ops,
        &ResolvedPen {
            color: ColorRgba::BLACK,
            line_weight_mm: 0.35,
            line_cap: LineCap::Square,
            line_join: LineJoin::Miter,
            dash_pattern_mm: Vec::new(),
        },
        1.0,
    );
    ops.push_str(&format!("{x0:.3} {y0:.3} {bw:.3} {bh:.3} re S\n"));

    // Horizontal divider & vertical column dividers
    let mid_y = y0 + 0.5 * bh;
    let col1 = x0 + 0.28 * bw;
    let col2 = x0 + 0.62 * bw;
    ops.push_str(&format!(
        "{x0:.3} {mid_y:.3} m {:.3} {mid_y:.3} l S\n\
         {col1:.3} {y0:.3} m {col1:.3} {:.3} l S\n\
         {col2:.3} {y0:.3} m {col2:.3} {:.3} l S\n",
        x0 + bw,
        y0 + bh,
        y0 + bh,
    ));

    let pad = mm_to_pt(2.5);
    let fs_label = mm_to_pt(2.2);
    let fs_val = mm_to_pt(3.4);
    let grey = ColorRgba::rgb(90, 90, 90);

    // Top-right cell: שם הפרויקט (Project Name)
    emit_paper_text(
        ops,
        font_builder,
        "פרויקט:",
        Point2::new(x0 + bw - pad, y0 + bh - mm_to_pt(3.6)),
        fs_label,
        0.0,
        TextAlign::End,
        grey,
    );
    emit_paper_text(
        ops,
        font_builder,
        &tb.project_name_he,
        Point2::new(x0 + bw - pad, mid_y + mm_to_pt(2.4)),
        fs_val,
        0.0,
        TextAlign::End,
        ColorRgba::BLACK,
    );

    // Top-middle cell: נושא התכנית (Drawing Title)
    emit_paper_text(
        ops,
        font_builder,
        "תכנית:",
        Point2::new(col2 - pad, y0 + bh - mm_to_pt(3.6)),
        fs_label,
        0.0,
        TextAlign::End,
        grey,
    );
    emit_paper_text(
        ops,
        font_builder,
        &tb.drawing_title_he,
        Point2::new(col2 - pad, mid_y + mm_to_pt(2.4)),
        fs_val,
        0.0,
        TextAlign::End,
        ColorRgba::BLACK,
    );

    // Top-left cell: גיליון + מהדורה (Sheet Number & Revision)
    let sheet_str = match tb.revision_code {
        Some(ref rev) => format!("{} ({})", tb.sheet_number, rev),
        None => tb.sheet_number.clone(),
    };
    emit_paper_text(
        ops,
        font_builder,
        "גיליון:",
        Point2::new(col1 - pad, y0 + bh - mm_to_pt(3.6)),
        fs_label,
        0.0,
        TextAlign::End,
        grey,
    );
    emit_paper_text(
        ops,
        font_builder,
        &sheet_str,
        Point2::new(col1 - pad, mid_y + mm_to_pt(2.4)),
        fs_val,
        0.0,
        TextAlign::End,
        ColorRgba::BLACK,
    );

    // Bottom-right cell: עורך הבקשה (Architect)
    emit_paper_text(
        ops,
        font_builder,
        "עורך הבקשה:",
        Point2::new(x0 + bw - pad, mid_y - mm_to_pt(3.6)),
        fs_label,
        0.0,
        TextAlign::End,
        grey,
    );
    emit_paper_text(
        ops,
        font_builder,
        &tb.architect_name,
        Point2::new(x0 + bw - pad, y0 + mm_to_pt(2.4)),
        mm_to_pt(2.9),
        0.0,
        TextAlign::End,
        ColorRgba::BLACK,
    );

    // Bottom-middle cell: קנה מידה (Scale, e.g. "קנ״מ 1:50")
    emit_paper_text(
        ops,
        font_builder,
        "קנה מידה:",
        Point2::new(col2 - pad, mid_y - mm_to_pt(3.6)),
        fs_label,
        0.0,
        TextAlign::End,
        grey,
    );
    emit_paper_text(
        ops,
        font_builder,
        &tb.scale_label,
        Point2::new(col2 - pad, y0 + mm_to_pt(2.4)),
        fs_val,
        0.0,
        TextAlign::End,
        ColorRgba::BLACK,
    );

    // Bottom-left cell: תאריך (Date)
    emit_paper_text(
        ops,
        font_builder,
        "תאריך:",
        Point2::new(col1 - pad, mid_y - mm_to_pt(3.6)),
        fs_label,
        0.0,
        TextAlign::End,
        grey,
    );
    emit_paper_text(
        ops,
        font_builder,
        &tb.date,
        Point2::new(col1 - pad, y0 + mm_to_pt(2.4)),
        mm_to_pt(2.9),
        0.0,
        TextAlign::End,
        ColorRgba::BLACK,
    );

    // Optional North Arrow (`צ`) in top-right of sheet
    if tb.draw_north_arrow {
        let nx = mm_to_pt(sheet_w_mm - 18.0);
        let ny = mm_to_pt(sheet_h_mm - 22.0);
        let r = mm_to_pt(5.0);
        for (idx, (_, c1, c2, p3)) in circular_arc_to_beziers(Point2::new(nx, ny), r, 0.0, 2.0 * PI)
            .into_iter()
            .enumerate()
        {
            if idx == 0 {
                ops.push_str(&format!("{:.3} {:.3} m\n", nx + r, ny));
            }
            ops.push_str(&format!(
                "{:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c\n",
                c1.x, c1.y, c2.x, c2.y, p3.x, p3.y
            ));
        }
        ops.push_str(&format!(
            "h S\n{nx:.3} {:.3} m {:.3} {:.3} l {nx:.3} {:.3} l {:.3} {:.3} l h f\n",
            ny - r * 0.7,
            nx - r * 0.35,
            ny - r * 0.7,
            ny + r * 0.85,
            nx + r * 0.35,
            ny - r * 0.7,
        ));
        emit_paper_text(
            ops,
            font_builder,
            "צ",
            Point2::new(nx, ny + r + mm_to_pt(1.5)),
            mm_to_pt(3.0),
            0.0,
            TextAlign::Center,
            ColorRgba::BLACK,
        );
    }

    ops.push_str("EMC\nQ\n");
}

// ---------------------------------------------------------------------------
// Marked Revision Clouds, Bilingual Dimensional Change Table & Proposal Overlay Banner
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn emit_revision_overlay(
    ops: &mut String,
    font_builder: &mut PdfFontBuilder,
    ocg_reg: &mut OcgRegistry,
    rev: &RevisionOverlaySpec,
    viewports: &[PlotViewport],
    model_units: ModelUnits,
    sheet_w_mm: f64,
    sheet_h_mm: f64,
    has_title_block: bool,
) -> Result<(), PdfCadError> {
    let rev_color = rev
        .revision_color
        .unwrap_or_else(|| ColorRgba::rgb(208, 24, 56));
    let rev_pen = ResolvedPen {
        color: rev_color,
        line_weight_mm: 0.45,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        dash_pattern_mm: Vec::new(),
    };

    // 1. Scalloped Revision Clouds + Delta (`Δ`) Tags
    if !rev.clouds.is_empty() {
        let oc_key = ocg_reg.register("REVISION-CLOUD", true);
        ops.push_str(&format!("q\n/OC /{oc_key} BDC\n"));
        set_pdf_stroke(ops, &rev_pen, 1.0);

        for cloud in &rev.clouds {
            let paper_poly = resolve_cloud_polygon_pt(cloud, viewports, model_units)?;
            if paper_poly.len() < 3 {
                continue;
            }
            let chord_pt = mm_to_pt(cloud.scallop_chord_mm.max(2.0));
            emit_scalloped_revision_cloud_pt(ops, &paper_poly, chord_pt);

            if let Some(ref tag) = cloud.revision_tag {
                // Place classic revision delta triangle near top-right vertex of cloud
                if let Some(bb) = BBox2::from_points(&paper_poly) {
                    let tx = bb.max.x + mm_to_pt(3.5);
                    let ty = bb.max.y + mm_to_pt(1.5);
                    let half = mm_to_pt(2.8);
                    let h = mm_to_pt(4.8);
                    set_pdf_fill_color(ops, ColorRgba::WHITE);
                    ops.push_str(&format!(
                        "{:.3} {:.3} m {:.3} {:.3} l {:.3} {:.3} l h B\n",
                        tx - half,
                        ty,
                        tx + half,
                        ty,
                        tx,
                        ty + h
                    ));
                    emit_paper_text(
                        ops,
                        font_builder,
                        tag,
                        Point2::new(tx, ty + mm_to_pt(0.9)),
                        mm_to_pt(2.3),
                        0.0,
                        TextAlign::Center,
                        rev_color,
                    );
                }
            }
        }
        ops.push_str("EMC\nQ\n");
    }

    // 2. Bilingual Dimensional Change Table with Caller-Supplied Overlay Notes
    if !rev.changes.is_empty() {
        let oc_key = ocg_reg.register("REVISION-TABLE", true);
        ops.push_str(&format!("q\n/OC /{oc_key} BDC\n"));

        let margin_mm = 10.0;
        let table_w_mm = (195.0_f64).min(sheet_w_mm - 2.0 * margin_mm);
        let row_h_mm = 6.5;
        let header_h_mm = 7.5;
        let title_h_mm = 7.0;
        let total_h_mm = title_h_mm + header_h_mm + row_h_mm * rev.changes.len() as f64;

        let x0 = mm_to_pt(margin_mm);
        let base_y_mm = if has_title_block && sheet_w_mm < 380.0 {
            38.0
        } else {
            margin_mm
        };
        let y0 = mm_to_pt(base_y_mm);
        let tw = mm_to_pt(table_w_mm);
        let th = mm_to_pt(total_h_mm);

        // White opaque backing + header tint + crisp borders
        set_pdf_fill_color(ops, ColorRgba::WHITE);
        ops.push_str(&format!("{x0:.3} {y0:.3} {tw:.3} {th:.3} re f\n"));

        let title_y = y0 + th - mm_to_pt(title_h_mm);
        set_pdf_fill_color(ops, ColorRgba::rgb(248, 232, 236));
        ops.push_str(&format!(
            "{x0:.3} {title_y:.3} {tw:.3} {:.3} re f\n",
            mm_to_pt(title_h_mm)
        ));

        set_pdf_stroke(
            ops,
            &ResolvedPen {
                color: rev_color,
                line_weight_mm: 0.30,
                line_cap: LineCap::Square,
                line_join: LineJoin::Miter,
                dash_pattern_mm: Vec::new(),
            },
            1.0,
        );
        ops.push_str(&format!("{x0:.3} {y0:.3} {tw:.3} {th:.3} re S\n"));
        ops.push_str(&format!(
            "{x0:.3} {title_y:.3} m {:.3} {title_y:.3} l S\n",
            x0 + tw
        ));

        emit_paper_text(
            ops,
            font_builder,
            "טבלת שינויי מידות והערות / Schedule of Revisions",
            Point2::new(x0 + tw - mm_to_pt(2.5), title_y + mm_to_pt(2.0)),
            mm_to_pt(2.9),
            0.0,
            TextAlign::End,
            rev_color,
        );

        // RTL Column boundaries from left to right:
        // [After 16%] | [Before 16%] | [Clause 22%] | [Change Description 38%] | [Tag # 8%]
        let c_after = x0 + 0.16 * tw;
        let c_before = x0 + 0.32 * tw;
        let c_clause = x0 + 0.54 * tw;
        let c_desc = x0 + 0.92 * tw;
        let hdr_bottom = title_y - mm_to_pt(header_h_mm);

        ops.push_str(&format!(
            "{x0:.3} {hdr_bottom:.3} m {:.3} {hdr_bottom:.3} l S\n",
            x0 + tw
        ));
        for &cx in &[c_after, c_before, c_clause, c_desc] {
            ops.push_str(&format!("{cx:.3} {y0:.3} m {cx:.3} {title_y:.3} l S\n"));
        }

        let pad = mm_to_pt(1.8);
        let hdr_text_y = hdr_bottom + mm_to_pt(2.2);
        let fs_hdr = mm_to_pt(2.3);
        emit_paper_text(
            ops,
            font_builder,
            "מס׳",
            Point2::new(x0 + tw - pad, hdr_text_y),
            fs_hdr,
            0.0,
            TextAlign::End,
            ColorRgba::BLACK,
        );
        emit_paper_text(
            ops,
            font_builder,
            "תיאור השינוי / Change",
            Point2::new(c_desc - pad, hdr_text_y),
            fs_hdr,
            0.0,
            TextAlign::End,
            ColorRgba::BLACK,
        );
        emit_paper_text(
            ops,
            font_builder,
            "הערה / Note",
            Point2::new(c_clause - pad, hdr_text_y),
            fs_hdr,
            0.0,
            TextAlign::End,
            ColorRgba::BLACK,
        );
        emit_paper_text(
            ops,
            font_builder,
            "לפני / Before",
            Point2::new(c_before - pad, hdr_text_y),
            fs_hdr,
            0.0,
            TextAlign::End,
            ColorRgba::BLACK,
        );
        emit_paper_text(
            ops,
            font_builder,
            "אחרי / After",
            Point2::new(c_after - pad, hdr_text_y),
            fs_hdr,
            0.0,
            TextAlign::End,
            ColorRgba::BLACK,
        );

        let fs_row = mm_to_pt(2.2);
        for (idx, row) in rev.changes.iter().enumerate() {
            let row_top = hdr_bottom - idx as f64 * mm_to_pt(row_h_mm);
            let row_bot = row_top - mm_to_pt(row_h_mm);
            if idx + 1 < rev.changes.len() {
                ops.push_str(&format!(
                    "{x0:.3} {row_bot:.3} m {:.3} {row_bot:.3} l S\n",
                    x0 + tw
                ));
            }
            let ty = row_bot + mm_to_pt(2.0);
            let desc = if row.description_en.is_empty() {
                row.description_he.clone()
            } else {
                format!("{} ({})", row.description_he, row.description_en)
            };
            emit_paper_text(
                ops,
                font_builder,
                &row.tag,
                Point2::new(x0 + tw - pad, ty),
                fs_row,
                0.0,
                TextAlign::End,
                rev_color,
            );
            emit_paper_text(
                ops,
                font_builder,
                &desc,
                Point2::new(c_desc - pad, ty),
                fs_row,
                0.0,
                TextAlign::End,
                ColorRgba::BLACK,
            );
            emit_paper_text(
                ops,
                font_builder,
                &row.clause,
                Point2::new(c_clause - pad, ty),
                fs_row,
                0.0,
                TextAlign::End,
                ColorRgba::BLACK,
            );
            emit_paper_text(
                ops,
                font_builder,
                &row.before_value,
                Point2::new(c_before - pad, ty),
                fs_row,
                0.0,
                TextAlign::End,
                ColorRgba::BLACK,
            );
            emit_paper_text(
                ops,
                font_builder,
                &row.after_value,
                Point2::new(c_after - pad, ty),
                fs_row,
                0.0,
                TextAlign::End,
                ColorRgba::BLACK,
            );
        }

        ops.push_str("EMC\nQ\n");
    }

    // 3. Optional Caller-Overrideable Proposal Overlay Notice Banner
    if rev.proposal_sketch_banner {
        let oc_key = ocg_reg.register("PROPOSAL-BANNER", true);
        ops.push_str(&format!("q\n/OC /{oc_key} BDC\n"));

        let banner_w_mm = (220.0_f64).min(sheet_w_mm - 20.0);
        let banner_h_mm = 13.5;
        let bx = mm_to_pt(0.5 * (sheet_w_mm - banner_w_mm));
        let by = mm_to_pt(sheet_h_mm - 9.0 - banner_h_mm);
        let bw = mm_to_pt(banner_w_mm);
        let bh = mm_to_pt(banner_h_mm);

        let banner_he = rev
            .banner_he
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(PROPOSAL_SKETCH_BANNER_HE);
        let banner_en = rev
            .banner_en
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(PROPOSAL_SKETCH_BANNER_EN);

        set_pdf_fill_color(ops, ColorRgba::rgb(255, 248, 230));
        set_pdf_stroke(ops, &rev_pen, 1.0);
        ops.push_str(&format!("{bx:.3} {by:.3} {bw:.3} {bh:.3} re B\n"));

        emit_paper_text(
            ops,
            font_builder,
            banner_he,
            Point2::new(bx + 0.5 * bw, by + mm_to_pt(7.2)),
            mm_to_pt(3.6),
            0.0,
            TextAlign::Center,
            rev_color,
        );
        emit_paper_text(
            ops,
            font_builder,
            banner_en,
            Point2::new(bx + 0.5 * bw, by + mm_to_pt(2.4)),
            mm_to_pt(2.2),
            0.0,
            TextAlign::Center,
            ColorRgba::rgb(90, 40, 40),
        );

        ops.push_str("EMC\nQ\n");
    }

    Ok(())
}

fn resolve_cloud_polygon_pt(
    cloud: &RevisionCloudSpec,
    viewports: &[PlotViewport],
    model_units: ModelUnits,
) -> Result<Vec<Point2>, PdfCadError> {
    if cloud.polygon.is_empty() {
        return Ok(Vec::new());
    }
    // Expand 2-point diagonal box shorthand `[min, max]` into a 4-corner rectangle
    let raw_poly: Vec<Point2> = if cloud.polygon.len() == 2 {
        let a = cloud.polygon[0];
        let b = cloud.polygon[1];
        let min_x = a.x.min(b.x);
        let max_x = a.x.max(b.x);
        let min_y = a.y.min(b.y);
        let max_y = a.y.max(b.y);
        vec![
            Point2::new(min_x, min_y),
            Point2::new(max_x, min_y),
            Point2::new(max_x, max_y),
            Point2::new(min_x, max_y),
        ]
    } else {
        cloud.polygon.clone()
    };

    match &cloud.coord_space {
        CloudCoordSpace::PaperMm => Ok(raw_poly
            .into_iter()
            .map(|p| Point2::new(mm_to_pt(p.x), mm_to_pt(p.y)))
            .collect()),
        CloudCoordSpace::Model => {
            let Some(vp) = viewports.first() else {
                return Ok(Vec::new());
            };
            raw_poly
                .into_iter()
                .map(|p| vp.model_to_paper_pt(p, model_units))
                .collect()
        }
        CloudCoordSpace::ModelInViewport { viewport_id } => {
            let vp = viewports
                .iter()
                .find(|v| &v.id == viewport_id)
                .or_else(|| viewports.first());
            let Some(vp) = vp else {
                return Ok(Vec::new());
            };
            raw_poly
                .into_iter()
                .map(|p| vp.model_to_paper_pt(p, model_units))
                .collect()
        }
    }
}

/// Emits a closed architectural scalloped revision cloud around `poly_pt` with outward-bulging
/// circular cubic Bézier scallops of approximate chord length `target_chord_pt`.
fn emit_scalloped_revision_cloud_pt(ops: &mut String, poly_pt: &[Point2], target_chord_pt: f64) {
    if poly_pt.len() < 3 {
        return;
    }
    // Ensure counter-clockwise polygon winding so outward normal of edge `(A -> B)` is `(dy, -dx)`!
    let mut pts = poly_pt.to_vec();
    let signed_area: f64 = (0..pts.len())
        .map(|i| {
            let a = pts[i];
            let b = pts[(i + 1) % pts.len()];
            a.x * b.y - b.x * a.y
        })
        .sum();
    if signed_area < 0.0 {
        pts.reverse();
    }

    ops.push_str(&format!("{:.3} {:.3} m\n", pts[0].x, pts[0].y));
    let n = pts.len();
    // Bulge `b = -0.52` sweeps CW from `p_start` to `p_end` across the RIGHT-hand outward side of a CCW polygon!
    let scallop_bulge = -0.52_f64; // ~110 deg outward scallop arc

    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let edge_len = a.distance_to(b);
        if edge_len <= 1e-4 {
            continue;
        }
        let divs = ((edge_len / target_chord_pt).round() as usize).max(1);
        for step in 0..divs {
            let t0 = step as f64 / divs as f64;
            let t1 = (step + 1) as f64 / divs as f64;
            let s0 = Point2::new(a.x + (b.x - a.x) * t0, a.y + (b.y - a.y) * t0);
            let s1 = Point2::new(a.x + (b.x - a.x) * t1, a.y + (b.y - a.y) * t1);

            let sweep = 4.0 * scallop_bulge.atan();
            let chord = s0.distance_to(s1);
            let radius = (chord / (2.0 * (0.5 * sweep.abs()).sin())).abs();
            let mid = s0.midpoint(s1);
            let cot_half = (1.0 - scallop_bulge * scallop_bulge) / (2.0 * scallop_bulge);
            let dx = s1.x - s0.x;
            let dy = s1.y - s0.y;
            let center = Point2::new(mid.x - 0.5 * dy * cot_half, mid.y + 0.5 * dx * cot_half);
            let start_ang = center.angle_to(s0);
            for (_, c1, c2, p3) in circular_arc_to_beziers(center, radius, start_ang, sweep) {
                ops.push_str(&format!(
                    "{:.3} {:.3} {:.3} {:.3} {:.3} {:.3} c\n",
                    c1.x, c1.y, c2.x, c2.y, p3.x, p3.y
                ));
            }
        }
    }
    ops.push_str("S\n");
}

// ---------------------------------------------------------------------------
// PDF Document Assembly & OCG Layer Registry
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct OcgRegistry {
    prefix: String,
    /// Ordered `(resource_key "OC1", layer_name, visible)`.
    entries: Vec<(String, String, bool)>,
    by_name: BTreeMap<String, String>,
}

impl Default for OcgRegistry {
    fn default() -> Self {
        Self::with_prefix("OC")
    }
}

impl OcgRegistry {
    fn with_prefix(prefix: &str) -> Self {
        Self {
            prefix: prefix.to_string(),
            entries: Vec::new(),
            by_name: BTreeMap::new(),
        }
    }

    fn from_layer_specs(specs: &[PlotLayerSpec]) -> Self {
        let mut reg = Self::default();
        for s in specs {
            if s.plottable {
                reg.register(&s.name, s.visible);
            }
        }
        reg
    }

    fn register(&mut self, layer_name: &str, visible: bool) -> String {
        if let Some(existing) = self.by_name.get(layer_name) {
            return existing.clone();
        }
        let key = format!("{}{}", self.prefix, self.entries.len() + 1);
        self.entries
            .push((key.clone(), layer_name.to_string(), visible));
        self.by_name.insert(layer_name.to_string(), key.clone());
        key
    }

    fn embed_into_document(&self, doc: &mut Document) -> (Dictionary, Vec<(ObjectId, bool)>) {
        let mut props_res = Dictionary::new();
        let mut ids = Vec::with_capacity(self.entries.len());

        for (key, name, visible) in &self.entries {
            let mut ocg = Dictionary::new();
            ocg.set("Type", Object::Name(b"OCG".to_vec()));
            ocg.set("Name", encode_pdf_text_string(name));
            let ocg_id = doc.add_object(ocg);
            props_res.set(key.as_bytes().to_vec(), Object::Reference(ocg_id));
            ids.push((ocg_id, *visible));
        }

        (props_res, ids)
    }
}

/// Encodes ASCII strings as literal PDF strings and Unicode/Hebrew strings with standard PDF
/// `UTF-16BE` BOM (`FE FF ...`) per ISO 32000-1 §7.9.2.2.
pub fn encode_pdf_text_string(s: &str) -> Object {
    if s.is_ascii() {
        Object::String(s.as_bytes().to_vec(), StringFormat::Literal)
    } else {
        let mut bytes = vec![0xFE, 0xFF];
        for unit in s.encode_utf16() {
            bytes.extend_from_slice(&unit.to_be_bytes());
        }
        Object::String(bytes, StringFormat::Hexadecimal)
    }
}

fn make_pdf_stream(raw_bytes: Vec<u8>, compress: bool) -> Result<Stream, PdfCadError> {
    if !compress {
        return Ok(Stream::new(Dictionary::new(), raw_bytes));
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(&raw_bytes)
        .map_err(|e| PdfCadError::IoError(format!("Zlib compression error: {e}")))?;
    let compressed = encoder
        .finish()
        .map_err(|e| PdfCadError::IoError(format!("Zlib finish error: {e}")))?;

    let mut dict = Dictionary::new();
    dict.set("Filter", Object::Name(b"FlateDecode".to_vec()));
    Ok(Stream::new(dict, compressed))
}

fn assemble_single_page_pdf(
    width_pt: f64,
    height_pt: f64,
    content_bytes: Vec<u8>,
    font_builder: &PdfFontBuilder,
    ocg_reg: &OcgRegistry,
    compress: bool,
) -> Result<Vec<u8>, PdfCadError> {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();

    let font_res = font_builder.embed_into_document(&mut doc);
    let (oc_props_res, ocg_ids) = ocg_reg.embed_into_document(&mut doc);

    let mut resources = Dictionary::new();
    if !font_res.is_empty() {
        resources.set("Font", Object::Dictionary(font_res));
    }
    if !oc_props_res.is_empty() {
        resources.set("Properties", Object::Dictionary(oc_props_res));
    }
    let resources_id = doc.add_object(resources);

    let content_stream = make_pdf_stream(content_bytes, compress)?;
    let content_id = doc.add_object(content_stream);

    let mut page = Dictionary::new();
    page.set("Type", Object::Name(b"Page".to_vec()));
    page.set("Parent", Object::Reference(pages_id));
    page.set(
        "MediaBox",
        Object::Array(vec![
            Object::Integer(0),
            Object::Integer(0),
            Object::Real(width_pt as f32),
            Object::Real(height_pt as f32),
        ]),
    );
    page.set("Resources", Object::Reference(resources_id));
    page.set("Contents", Object::Reference(content_id));
    let page_id = doc.add_object(page);

    let mut pages = Dictionary::new();
    pages.set("Type", Object::Name(b"Pages".to_vec()));
    pages.set("Kids", Object::Array(vec![Object::Reference(page_id)]));
    pages.set("Count", Object::Integer(1));
    doc.objects.insert(pages_id, Object::Dictionary(pages));

    let mut catalog = Dictionary::new();
    catalog.set("Type", Object::Name(b"Catalog".to_vec()));
    catalog.set("Pages", Object::Reference(pages_id));

    if !ocg_ids.is_empty() {
        let all_refs: Vec<Object> = ocg_ids
            .iter()
            .map(|(id, _)| Object::Reference(*id))
            .collect();
        let on_refs: Vec<Object> = ocg_ids
            .iter()
            .filter(|(_, vis)| *vis)
            .map(|(id, _)| Object::Reference(*id))
            .collect();
        let off_refs: Vec<Object> = ocg_ids
            .iter()
            .filter(|(_, vis)| !*vis)
            .map(|(id, _)| Object::Reference(*id))
            .collect();

        let mut d_dict = Dictionary::new();
        d_dict.set("Order", Object::Array(all_refs.clone()));
        d_dict.set("ON", Object::Array(on_refs));
        if !off_refs.is_empty() {
            d_dict.set("OFF", Object::Array(off_refs));
        }

        let mut oc_properties = Dictionary::new();
        oc_properties.set("OCGs", Object::Array(all_refs));
        oc_properties.set("D", Object::Dictionary(d_dict));
        catalog.set("OCProperties", Object::Dictionary(oc_properties));
    }

    let catalog_id = doc.add_object(catalog);

    let mut info = Dictionary::new();
    info.set(
        "Producer",
        encode_pdf_text_string(&format!("nimer-pdf-cad {}", env!("CARGO_PKG_VERSION"))),
    );
    info.set(
        "Creator",
        encode_pdf_text_string(&format!(
            "nimer-pdf-cad ({:.0}x{:.0} mm)",
            width_pt / PT_PER_MM,
            height_pt / PT_PER_MM
        )),
    );
    let info_id = doc.add_object(info);

    doc.trailer.set("Root", Object::Reference(catalog_id));
    doc.trailer.set("Info", Object::Reference(info_id));

    let mut out = Vec::new();
    doc.save_to(&mut out)
        .map_err(|e| PdfCadError::IoError(format!("Failed to write PDF bytes: {e}")))?;
    Ok(out)
}

fn merge_ocgs_into_catalog(doc: &mut Document, new_ocgs: &[(ObjectId, bool)]) {
    if new_ocgs.is_empty() {
        return;
    }
    let Ok(Object::Reference(cat_id)) = doc.trailer.get(b"Root").cloned() else {
        return;
    };
    let existing_oc_props = doc
        .get_object(cat_id)
        .and_then(|o| o.as_dict())
        .ok()
        .and_then(|cat| cat.get(b"OCProperties").ok().cloned())
        .and_then(|ocp| match ocp {
            Object::Reference(oid) => doc
                .get_object(oid)
                .ok()
                .and_then(|o| o.as_dict().ok())
                .cloned(),
            Object::Dictionary(d) => Some(d),
            _ => None,
        });

    let mut seen: BTreeSet<ObjectId> = BTreeSet::new();
    let mut all_refs = Vec::new();
    if let Some(ref ocp) = existing_oc_props {
        if let Ok(Object::Array(ref arr)) = ocp.get(b"OCGs") {
            for item in arr {
                if let Object::Reference(oid) = item {
                    if seen.insert(*oid) {
                        all_refs.push(Object::Reference(*oid));
                    }
                }
            }
        }
    }
    for &(oid, _) in new_ocgs {
        if seen.insert(oid) {
            all_refs.push(Object::Reference(oid));
        }
    }

    let mut d_dict = existing_oc_props
        .as_ref()
        .and_then(|ocp| ocp.get(b"D").ok())
        .and_then(|d| d.as_dict().ok().cloned())
        .unwrap_or_default();
    d_dict.set("Order", Object::Array(all_refs.clone()));

    let mut oc_properties = existing_oc_props.unwrap_or_default();
    oc_properties.set("OCGs", Object::Array(all_refs));
    oc_properties.set("D", Object::Dictionary(d_dict));

    if let Ok(Object::Dictionary(ref mut cat)) = doc.get_object_mut(cat_id) {
        cat.set("OCProperties", Object::Dictionary(oc_properties));
    }
}
