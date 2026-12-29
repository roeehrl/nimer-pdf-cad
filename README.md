# `nimer-pdf-cad`

**Vector PDF CAD Sheet Analyzer, Arc/Dash Reconstructor, Scale Calibrator, and Exact-Scale Architectural PDF Plot Writer in Rust & WebAssembly**

[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

`nimer-pdf-cad` is a clean-room, 100% Apache-2.0 Rust engine (with native CLI and WebAssembly bindings) that bridges architectural CAD drafting models and ISO 32000-1 vector PDF sheets in both directions:

1. **Vector PDF Sheet Understanding (`reader`, `recognize`, `scale`)** — interprets PDF content streams, graphics state stacks (`q`/`Q`, `cm` CTM matrices), Optional Content Group (`/OCProperties`) CAD layers, Form XObjects, and `/ToUnicode` CMap text (including right-to-left Hebrew); reconstructs exploded collinear dashed segments (`join_dashes`) and cubic-Bézier / tessellated-polyline loops back into exact `Circle` and `Arc` entities (e.g., door swing arcs); and calibrates architectural scale (`1:50`, `1:100`, `קנ״מ 1:50`) with mandatory human confirmation.
2. **Exact-Scale Architectural Vector PDF Plot Writer (`plotter`, `ctb`, `font`)** — plots crisp ISO (`A4`–`A0`) and custom sheets at exact metric scales or multi-scale paper-space `PlotViewport`s with per-viewport clipping and frozen layers, CTB/STB plot style tables (monochrome, greyscale, color, ink screening, millimeter weights), clipped vector hatches with island holes, RTL Hebrew title blocks, scalloped revision clouds, bilingual dimensional change tables with caller-supplied overlay notes, and non-destructive proposal overlays.

---

## Architecture Overview

```text
                       ┌───────────────────────────────────────────┐
                       │              nimer-pdf-cad               │
                       │       (Rust Library + CLI + WASM)         │
                       └─────────────────────┬─────────────────────┘
                                             │
            ┌────────────────────────────────┴────────────────────────────────┐
            ▼                                                                 ▼
┌───────────────────────────────┐                                 ┌───────────────────────────────┐
│   Sheet Understanding Path    │                                 │  Architectural Plotting Path  │
├───────────────────────────────┤                                 ├───────────────────────────────┤
│ reader.rs                     │                                 │ ctb.rs                        │
│  • lopdf + flate2 streams     │                                 │  • ACI 1..255 -> RGB/Mono     │
│  • q/Q/cm CTM stack, ExtGState│                                 │  • Screening % & mm weights   │
│  • /OCProperties BDC/EMC OCGs │                                 │  • Named STB pen styles       │
│  • BT..ET + /ToUnicode CMaps  │                                 │ font.rs                       │
│  • Logical & visual Hebrew    │                                 │  • Clean-room vector Type 3   │
│ recognize.rs                  │                                 │  • ttf-parser outline embed   │
│  • join_dashes (collinear)    │                                 │  • RTL BiDi logical TJ layout │
│  • Kåsa + Gauss-Newton circle │                                 │ plotter.rs                    │
│    & arc fit (Bézier & poly)  │                                 │  • ISO A4..A0 & Multi-Viewport│
│ scale.rs                      │                                 │  • Exact Bézier arcs & hatches│
│  • Title-block notes (1:50)   │                                 │  • Hebrew RTL title blocks    │
│  • Dimension callouts vs pts  │                                 │  • Scalloped revision clouds  │
│  • Door swing radii (70-100cm)│                                 │  • Bilingual clause tables    │
│  • Mandatory human confirm    │                                 │  • Non-destructive PDF overlay│
└───────────────┬───────────────┘                                 └───────────────┬───────────────┘
                ▼                                                                 ▼
  AnalyzedPdf / CanonicalDocumentEnvelope                              Crisp Vector PDF + FileReport
```

---

## Key Features

- **Zero Copyleft Dependencies**: Built purely on permissive crates (`lopdf` MIT, `ttf-parser` MIT/Apache-2.0, `flate2` MIT/Apache-2.0, `serde`/`serde_json` MIT/Apache-2.0, optional `wasm-bindgen` MIT/Apache-2.0). Zero copyleft PDF dependencies.
- **Exact CAD Geometry Recovery**:
  - Joins collinear broken dash segments back into single logical dashed `Line` entities with recovered `[dash, gap]` patterns.
  - Fits 1–4 tangent-continuous cubic Bézier splines and uniform-chord tessellated polylines to exact `Arc` and `Circle` primitives via centroid-shifted Kåsa initialization + 8-step Gauss-Newton orthogonal radial refinement.
  - Preserves `/OCProperties` Optional Content Group layer names (`A-WALL`, `מחיצות`, `A-DOOR`, etc.) and physical millimeter stroke weights.
- **Three-Channel Architectural Scale Calibration**:
  - Cross-checks sheet scale notes (`1:50`, `קנ״מ 1:50`, `SCALE 1:100`), written dimension callouts paired with parallel vector dimension baselines & extension ticks, and standard `70–100 cm` door swing arcs.
  - Detects dangerous print-rescaling conflicts (e.g., title block says `1:50` while vector geometry measures `1:100`) and **always** sets `requires_user_confirmation: true`.
- **RTL Hebrew & TrueType / Vector Technical Lettering**:
  - Built-in zero-dependency ISO-3098-style architectural vector font covering ASCII, symbols (`±`, `²`, `°`, `Δ`), and full Hebrew (`א`–`ת`, `׳`, `״`, `־`), plus optional TrueType `.ttf` outline embedding via `ttf-parser`.
  - Uses PDF `TJ` positioning to place RTL Hebrew at exact right-to-left visual coordinates while keeping character codes in logical Unicode reading order for copy/paste, search, and `/ToUnicode` round-trip extraction.
- **Marked Revisions & Proposal Sketch Overlays**:
  - Generates outward-bulging scalloped revision clouds (`REVISION-CLOUD`), bilingual dimensional change tables with caller-supplied overlay notes (`REVISION-TABLE`), and non-destructive proposal overlays on existing PDFs stamped with caller-overrideable notice labels (defaulting to `"שכבת הצעה — לא קובץ מקור מתוקן"` / `"Proposal overlay — not a revised source file"`).

---

## Installation & Build

```bash
# Native library + release CLI binary
cargo build --release

# Run full unit & round-trip test suite
cargo test

# Compile for WebAssembly (browser CAD workers)
cargo build --lib --target wasm32-unknown-unknown --features wasm --release
```

---

## Rust Usage Example

```rust
use nimer_pdf_cad::{
    analyze_pdf_bytes, plot_sheet_pdf, AnalyzeOptions, EntityPlotStyle, ModelUnits,
    PlotEntity, PlotLayerSpec, PlotSheetSpec, PlotStyleTable, Point2, SheetOrientation,
    SheetSize, TitleBlockSpec,
};
use std::f64::consts::PI;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let spec = PlotSheetSpec {
        sheet_size: SheetSize::A3,
        orientation: SheetOrientation::Landscape,
        model_units: ModelUnits::Meters,
        default_scale_denominator: 50.0,
        layers: vec![
            PlotLayerSpec::simple("A-WALL", 4, 0.50),
            PlotLayerSpec::simple("A-DOOR", 2, 0.25),
        ],
        entities: vec![
            PlotEntity::Line {
                start: Point2::new(0.0, 0.0),
                end: Point2::new(4.0, 0.0),
                layer: "A-WALL".to_string(),
                style: EntityPlotStyle::default(),
                explode_dashes: false,
            },
            PlotEntity::Arc {
                center: Point2::new(1.2, 0.0),
                radius: 0.80,
                start_angle_rad: 0.0,
                end_angle_rad: PI * 0.5,
                layer: "A-DOOR".to_string(),
                style: EntityPlotStyle::default(),
            },
        ],
        plot_style_table: PlotStyleTable::monochrome(),
        title_block: Some(TitleBlockSpec {
            project_name_he: "בית מגורים".to_string(),
            drawing_title_he: "תכנית קומת קרקע".to_string(),
            sheet_number: "A-101".to_string(),
            scale_label: "קנ״מ 1:50".to_string(),
            architect_name: "אדר׳ דנה כהן".to_string(),
            date: "2026-12-28".to_string(),
            revision_code: None,
            draw_north_arrow: true,
        }),
        ..PlotSheetSpec::default()
    };

    let (pdf_bytes, write_report) = plot_sheet_pdf(&spec)?;
    assert_eq!(write_report.counts.lost, 0);

    let analyzed = analyze_pdf_bytes(&pdf_bytes, &AnalyzeOptions::default())?;
    let page = &analyzed.pages[0];
    println!(
        "Proposed scale: {:?} (requires confirmation: {})",
        page.scale_proposal.suggested_scale,
        page.scale_proposal.requires_user_confirmation
    );
    Ok(())
}
```

---

## CLI Usage

```bash
# 1. Plot an architectural sheet from JSON specification with monochrome CTB
nimer-pdf-cad plot floor_plan.json -o floor_plan.pdf --ctb monochrome --json

# 2. Analyze vector geometry, reconstructed arcs/dashes, OCG layers & Hebrew text
nimer-pdf-cad analyze floor_plan.pdf --json

# 3. Project sheet into a CanonicalDocumentEnvelope (with human-confirmed 1:50 scale)
nimer-pdf-cad analyze floor_plan.pdf --canonical --confirmed-scale 50 -o canonical.json

# 4. Calibrate architectural scale on page 1
nimer-pdf-cad calibrate-scale floor_plan.pdf --page 1 --json

# 5. Overlay scalloped revision clouds + proposal sketch banner onto an existing PDF
nimer-pdf-cad plot-revision floor_plan.pdf --overlay revisions.json -o proposal.pdf --proposal-sketch --json
```

---

## WebAssembly Usage (`--features wasm`)

`nimer-pdf-cad` exports coarse-grained buffer functions via `wasm-bindgen` so browser WebWorkers pass entire PDF `Uint8Array` buffers across the JS/WASM boundary in one call:

- `wasm_analyze_pdf(pdf_bytes: Uint8Array, options_json?: string) -> string`
- `wasm_calibrate_scale(pdf_bytes: Uint8Array, page_number: number) -> string`
- `wasm_plot_pdf(plot_spec_json: string) -> Uint8Array`
- `wasm_plot_revision_overlay(base_pdf_bytes: Uint8Array, overlay_request_json: string) -> Uint8Array`
- `wasm_ctb_preset_json(preset: string) -> string`

---

## Safety & Warranty Notice

`nimer-pdf-cad` is provided **"AS IS"**, without warranty of any kind. It is not licensed architectural, structural, fire-safety, shelter, or building-code compliance software, and its outputs must not be used for construction, permitting, or life-safety decisions without independent verification by a licensed professional. Always keep backup copies of original files and verify generated PDF outputs in your target viewer or drafting software. See [DISCLAIMER.md](DISCLAIMER.md) for details.

## Clean-Room & Licensing Notice

Licensed under **Apache-2.0** ([LICENSE](LICENSE)).

This crate was written in a 100% clean-room implementation from the public ISO 32000-1 PDF specification and standard computational geometry literature without inspecting any copyleft PDF or CAD source code. All test PDFs are synthetically generated by test code; no third-party or customer drawings are included in this repository.
