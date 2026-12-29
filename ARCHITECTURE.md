# Architecture of `nimer-pdf-cad`

`nimer-pdf-cad` is part of the Nimer open-source CAD & 3D engine suite. It turns vector PDF sheets into clean, layer-preserved CAD drafting entities with calibrated architectural scale proposals, and plots CAD models back to exact-scale ISO architectural vector PDF sheets.

---

## 1. Design Principles

1. **Exact Curves & True Metric Paper Scale**:
   - PDF points follow the exact PostScript/ISO 32000-1 definition: `1 pt = 1 / 72 in = 25.4 / 72 mm`.
   - At architectural scale `1 : S`, `1 m` in model space corresponds to `1000 / S mm` on paper (`(1000 / S) * (72 / 25.4) pt`), and `1 pt` on paper corresponds to `(0.0254 / 72) * S` model meters.
   - Circles, door-swing arcs, bulge polylines, and scalloped revision clouds are never flattened to coarse line chains during plotting; they are emitted as exact piecewise cubic Bézier splines ($\le 90^\circ$ per spline, $k = \frac{4}{3}\tan(\Delta\theta / 4)$, normalized radial error $< 2.73 \times 10^{-4}$).
2. **Honest `FileReport` & Mandatory Human Scale Confirmation**:
   - Every read and every write returns a structured `FileReport` counting what was `understood`, `kept_opaque` (such as embedded `/Subtype /Image` raster XObjects), `approximated`, or `lost`.
   - Because PDF sheets are frequently printed with "Fit to Page" scaling that invalidates written title-block scale ratios, `ScaleProposal::requires_user_confirmation` is structurally enforced as `true` on every PDF sheet.
3. **Coarse WASM & Subprocess Boundaries**:
   - Both the CLI (`nimer-pdf-cad`) and WebAssembly exports (`src/wasm.rs`) accept and return complete PDF byte buffers and JSON documents in single coarse calls so the engine can run inside isolated browser WebWorkers or memory/CPU-bounded server subprocesses.

---

## 2. Module Breakdown

### 2.1 `src/types.rs` — Core Geometry & Interchange Contracts
- Defines `Point2`, `BBox2`, `Matrix2d` (3x2 PDF affine matrix with exact `cm` pre-concatenation `M * CTM`), `ColorRgba`, `StrokeStyle`, `CadEntity`, `AnalyzedSheet`, `AnalyzedPdf`, `FileReport`, and `CanonicalDocumentEnvelope` (`to_canonical_envelope`).

### 2.2 `src/reader.rs` — PDF Content Stream & Resource Interpreter
- Uses `lopdf` for raw PDF object graph traversal and `flate2` (pure-Rust `miniz_oxide` backend) for deterministic `/FlateDecode` decompression across native and `wasm32-unknown-unknown`.
- **Graphics State Stack**: Maintains `q`/`Q` state stacks, `cm` CTM matrices, `w`/`J`/`j`/`d` stroke attributes, `/ExtGState` (`gs`) dictionaries, and DeviceGray/DeviceRGB/DeviceCMYK color operators.
- **Optional Content Groups (CAD Layers)**: Resolves `/Root -> /OCProperties` and scoped `/Resources -> /Properties` dictionaries (both direct `/OCG` and `/OCMD` indirections), decoding UTF-16BE BOM (`FE FF`), UTF-8, and Windows-1255 strings so Hebrew (`"מחיצות"`) and English (`"A-WALL"`) layer names survive round-trips intact across nested `BDC`..`EMC` blocks.
- **Form XObjects**: Recursively interprets `/Subtype /Form` XObjects (`Do`) with their local `/Matrix` and `/Resources` (guarded to depth 16), while logging `/Subtype /Image` XObjects honestly as `kept_opaque` in `FileReport`.
- **Text & `/ToUnicode` CMap Engine**:
  - Parses `begincodespacerange`, `beginbfchar`, and `beginbfrange` (including array ranges and UTF-16BE surrogate pairs), `/Encoding -> /Differences` (including Adobe Hebrew `afii57664`..`afii57690` and `uniXXXX` glyph names), Type0 CID `/W` width tables, and Type3 `/FontMatrix`-scaled `/Widths`.
  - Tracks per-glyph page-space projections along the rotated text baseline to distinguish logical-order RTL streams (decreasing X projection across consecutive Hebrew characters) from legacy CAD visual-order reversed Hebrew streams (increasing X projection across consecutive Hebrew characters), automatically normalizing both into logical Unicode Hebrew.

### 2.3 `src/recognize.rs` — CAD Geometry Reconstruction
- **Collinear Broken Dash Reconstructor (`join_dashes`)**:
  - Clusters short solid stroke segments sharing `(layer, color, line_width)` by canonical line orientation $\theta \in [0, \pi)$ and perpendicular axis offset.
  - Projects collinear segments onto their shared line axis, detects sequences of $\ge 3$ segments with regular gap cadence (`max_rel_deviation <= 0.40`), and merges them into a single logical dashed `CadEntity::Line` with recovered `[dash_pt, gap_pt]` pattern and `raw_segment_count`.
- **Circle & Circular Arc Fitting**:
  - Chains consecutive cubic Bézier splines only when endpoints touch ($\le 0.08\text{ pt}$) **and** tangents agree ($\cos\Delta\theta \ge 0.993$), ensuring 4-spline circles and multi-spline door arcs unite while sharp-cusped scalloped revision clouds split cleanly at every cusp.
  - Runs a centroid-shifted Kåsa algebraic fit followed by 8 iterations of Gauss-Newton orthogonal radial residual minimization $\min_{c_x, c_y} \sum_i (\|P_i - C\| - \bar{R})^2$, verifying maximum radial deviation and strict angular monotonicity.
  - Applies the same orthogonal circle solver to uniform-chord tessellated polylines ($\ge 6$ segments, chord-length ratio $\le 2.4$, step angle $< 43^\circ$), rejecting rectangular rooms and L-shaped polygons without false positives.

### 2.4 `src/scale.rs` — Architectural Scale Calibrator
- Evaluates three independent geometric and textual evidence channels against standard metric scales (`1:5` through `1:5000`):
  1. `TitleBlockNote`: parses `1:50`, `קנ״מ 1:50`, `קנה מידה 1:100`, `SCALE 1:200` (weighting title-block corner zones and explicit scale keywords).
  2. `DimensionCallout`: pairs numeric dimension texts (`400`, `3.20`, `3200`, `80 ס״מ`) with parallel vector dimension baselines and angled extension ticks.
  3. `DoorSwingArc`: matches quarter-circle `CadEntity::Arc` primitives ($\sim 75^\circ\text{--}105^\circ$) connected to a radial door-leaf `CadEntity::Line` against standard `70–100 cm` architectural door widths.
- Fuses channel scores, gives measured vector dimensions priority over stale text notes when a print-scaling conflict is detected, records conflicts explicitly, and enforces `requires_user_confirmation: true`.

### 2.5 `src/ctb.rs`, `src/font.rs`, `src/plotter.rs` — Exact-Scale Plot Writer
- **CTB & STB Plot Styles (`ctb.rs`)**: Maps CAD Index Colors (`1..=255`) and named STB styles (`Wall-Heavy`, `Wall-Partition`, `Fine-Hatch`, `Hidden-Dash`, `Revision`) to monochrome, perceptual greyscale, or color inks, white-blended screening percentages (`0..=100%`), physical millimeter stroke weights, endcaps, joins, and dash patterns.
- **Fonts & RTL Hebrew Layout (`font.rs`)**:
  - Builds self-contained PDF `/Subtype /Type3` font dictionaries with `/CharProcs`, `/Encoding`, `/Widths`, and `/ToUnicode` CMap streams — either from the built-in ISO-3098 technical vector stroke table or from TrueType `.ttf` glyph outlines extracted via `ttf-parser` (with exact quadratic-to-cubic Bézier degree elevation).
  - Emits strings in logical character order using `TJ` kerning offsets computed from `layout_bidi_visual_order`, achieving simultaneous visual RTL rendering and logical Unicode text extraction.
- **Multi-Viewport & Revision Overlay Plotter (`plotter.rs`)**:
  - Supports ISO `A4`–`A0` and custom sheets, multiple `PlotViewport`s with independent scales, `re W n` rectangular clip paths, `cm` model-to-paper transformations, and per-viewport `frozen_layers`.
  - Renders vector hatches (`Solid`, `Lines`, `CrossHatch`) clipped by even-odd `W* n` outer + island hole loops, RTL Hebrew architectural title blocks, outward-bulging scalloped revision clouds, bilingual dimensional change tables with caller-supplied overlay notes, and non-destructive overlays on existing PDFs (`plot_overlay_on_existing_pdf`).
