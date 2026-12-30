//! # `nimer-pdf-cad`
//!
//! Clean-room **Vector PDF Sheet Analyzer & Exact-Scale Architectural PDF Plot Writer**
//! in Rust and WebAssembly (`Apache-2.0`).
//!
//! ## Capabilities
//! 1. **Vector PDF Sheet Understanding (`reader`, `recognize`, `scale`)**:
//!    - Full PDF content-stream graphics state interpreter (`q`/`Q`, `cm` 3x2 CTM stack,
//!      `m`/`l`/`c`/`v`/`y`/`h`/`re`, stroke/fill operators, `/ExtGState`, `/OCProperties`
//!      Optional Content Group CAD layers, Form XObjects, and `BT`..`ET` text matrices with
//!      `/ToUnicode` CMap + Hebrew BiDi decoding).
//!    - Reconstructs broken collinear dashed segments into continuous logical dashed lines
//!      (`join_dashes`), and fits 4-spline cubic Bézier loops and tessellated polylines back
//!      into exact `Circle` and `Arc` entities (such as door swing arcs) within geometric tolerance.
//!    - Calibrates architectural scale (`1:50`, `1:100`, `קנ״מ 1:50`) by fusing title-block notes,
//!      written dimension callouts vs. drawn vector lengths, and standard door swing radii
//!      (`70–100 cm`), always enforcing human scale confirmation (`requires_user_confirmation: true`).
//! 2. **Exact-Scale Architectural Vector PDF Plot Writer (`plotter`, `ctb`, `font`)**:
//!    - Plots crisp ISO (`A4`–`A0`) and custom architectural sheets at exact metric scales or
//!      multi-scale paper-space `PlotViewport`s with per-viewport clipping and frozen layers.
//!    - Color-dependent (CTB) and named (STB) plot styles mapping CAD index colors to monochrome,
//!      greyscale, or color inks, screening percentages, true millimeter weights, and dash patterns.
//!    - Crisp RTL Hebrew + English title blocks, vector hatches with island holes, scalloped
//!      revision clouds, bilingual dimensional change tables, and caller-overrideable overlay banners
//!      (`"הצעה על גבי התכנית, לא קובץ מקור מתוקן"`).

pub mod ctb;
pub mod font;
pub mod plotter;
pub mod reader;
pub mod recognize;
pub mod scale;
pub mod types;

#[cfg(feature = "wasm")]
pub mod wasm;

pub use ctb::{ColorOutputMode, PenStyleRule, PlotStyleTable, ResolvedPen};
pub use font::{contains_hebrew, layout_bidi_visual_order, visual_to_logical_rtl, PlotFontSource};
pub use plotter::{
    plot_overlay_on_existing_pdf, plot_sheet_pdf, plot_sheet_pdf_with_font, CloudCoordSpace,
    EntityPlotStyle, HatchPattern, ModelUnits, PlotEntity, PlotLayerSpec, PlotSheetSpec,
    PlotViewport, RectMm, RevisionChangeRow, RevisionCloudSpec, RevisionOverlaySpec,
    SheetOrientation, SheetSize, TextAlign, TitleBlockSpec, PROPOSAL_SKETCH_BANNER_EN,
    PROPOSAL_SKETCH_BANNER_HE,
};
pub use reader::{analyze_pdf_bytes, AnalyzeOptions};
pub use recognize::RecognizeConfig;
pub use scale::{
    calibrate_sheet_scale, parse_dimension_callout_meters, parse_spot_elevation_m,
    STANDARD_ARCHITECTURAL_SCALES,
};
pub use types::{
    mm_to_pt, pt_to_mm, AnalyzedPdf, AnalyzedSheet, ArcSourceKind, BBox2, CadEntity,
    CanonicalDocumentEnvelope, ColorRgba, FileReport, LineCap, LineJoin, Matrix2d, PdfCadError,
    PdfLayerInfo, Point2, ReconstructionStats, ScaleEvidence, ScaleEvidenceKind, ScaleProposal,
    StrokeStyle, MM_PER_PT, M_PER_PT, PT_PER_MM,
};
