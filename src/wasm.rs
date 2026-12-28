//! Coarse-grained WebAssembly bindings (`wasm-bindgen`) for browser CAD workers.
//!
//! Per `DESIGN.md` §6 & `ENGINE_SPEC.md` §3, JS <-> WASM crossings pass whole PDF byte buffers
//! and JSON payloads in a single call to eliminate per-entity boundary overhead.

use crate::ctb::PlotStyleTable;
use crate::plotter::{
    plot_overlay_on_existing_pdf, plot_sheet_pdf, ModelUnits, PlotSheetSpec, RevisionOverlaySpec,
};
use crate::reader::{analyze_pdf_bytes, AnalyzeOptions};
use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;

#[derive(Debug, Deserialize)]
struct WasmOverlayRequest {
    #[serde(default = "default_page_one")]
    page_number: u32,
    scale_denominator: Option<f64>,
    #[serde(default)]
    model_units: ModelUnits,
    overlay: RevisionOverlaySpec,
}

fn default_page_one() -> u32 {
    1
}

#[derive(Debug, Serialize)]
struct WasmScaleResponse {
    page_number: u32,
    width_mm: f64,
    height_mm: f64,
    detected_iso_size: Option<String>,
    scale_proposal: crate::types::ScaleProposal,
    report: crate::types::FileReport,
}

/// Analyze a vector PDF sheet buffer in WebAssembly, returning the full `AnalyzedPdf` JSON
/// (including reconstructed lines, joined dashes, arcs/circles, OCG layers, Hebrew text,
/// `ScaleProposal` with `requires_user_confirmation: true`, and `FileReport`).
#[wasm_bindgen]
pub fn wasm_analyze_pdf(pdf_bytes: &[u8], options_json: Option<String>) -> Result<String, JsValue> {
    let opts: AnalyzeOptions = match options_json {
        Some(ref s) if !s.trim().is_empty() => serde_json::from_str(s)
            .map_err(|e| JsValue::from_str(&format!("Invalid AnalyzeOptions JSON: {e}")))?,
        _ => AnalyzeOptions::default(),
    };
    let analyzed =
        analyze_pdf_bytes(pdf_bytes, &opts).map_err(|e| JsValue::from_str(&e.to_string()))?;
    serde_json::to_string(&analyzed).map_err(|e| JsValue::from_str(&e.to_string()))
}

/// Calibrate architectural scale on a 1-based PDF page in WebAssembly, returning a JSON
/// `ScaleProposal` (`requires_user_confirmation: true` per `DESIGN.md` §5).
#[wasm_bindgen]
pub fn wasm_calibrate_scale(pdf_bytes: &[u8], page_number: u32) -> Result<String, JsValue> {
    let opts = AnalyzeOptions {
        page_number: Some(page_number),
        ..AnalyzeOptions::default()
    };
    let analyzed =
        analyze_pdf_bytes(pdf_bytes, &opts).map_err(|e| JsValue::from_str(&e.to_string()))?;
    let sheet = analyzed
        .pages
        .into_iter()
        .next()
        .ok_or_else(|| JsValue::from_str("Requested page not found"))?;
    let resp = WasmScaleResponse {
        page_number: sheet.page_number,
        width_mm: sheet.width_mm,
        height_mm: sheet.height_mm,
        detected_iso_size: sheet.detected_iso_size,
        scale_proposal: sheet.scale_proposal,
        report: analyzed.report,
    };
    serde_json::to_string(&resp).map_err(|e| JsValue::from_str(&e.to_string()))
}

/// Plot an exact-scale architectural vector PDF sheet from a `PlotSheetSpec` JSON string,
/// returning the raw `.pdf` bytes directly as a `Uint8Array`.
#[wasm_bindgen]
pub fn wasm_plot_pdf(plot_spec_json: &str) -> Result<Vec<u8>, JsValue> {
    let spec: PlotSheetSpec = serde_json::from_str(plot_spec_json)
        .map_err(|e| JsValue::from_str(&format!("Invalid PlotSheetSpec JSON: {e}")))?;
    let (pdf_bytes, _report) =
        plot_sheet_pdf(&spec).map_err(|e| JsValue::from_str(&e.to_string()))?;
    Ok(pdf_bytes)
}

/// Overlay scalloped revision clouds, a bilingual change table with regulation clauses, and/or
/// the mandatory proposal sketch banner onto an existing PDF byte buffer.
#[wasm_bindgen]
pub fn wasm_plot_revision_overlay(
    base_pdf_bytes: &[u8],
    overlay_request_json: &str,
) -> Result<Vec<u8>, JsValue> {
    let req: WasmOverlayRequest = serde_json::from_str(overlay_request_json)
        .map_err(|e| JsValue::from_str(&format!("Invalid overlay request JSON: {e}")))?;
    let (pdf_bytes, _report) = plot_overlay_on_existing_pdf(
        base_pdf_bytes,
        req.page_number,
        &req.overlay,
        req.scale_denominator,
        req.model_units,
    )
    .map_err(|e| JsValue::from_str(&e.to_string()))?;
    Ok(pdf_bytes)
}

/// Return a built-in CTB/STB `PlotStyleTable` preset (`"monochrome"`, `"greyscale"`,
/// `"architectural"`, `"color"`) serialized as JSON.
#[wasm_bindgen]
pub fn wasm_ctb_preset_json(preset: &str) -> Result<String, JsValue> {
    let table = PlotStyleTable::from_preset_name(preset)
        .ok_or_else(|| JsValue::from_str(&format!("Unknown CTB preset: {preset}")))?;
    serde_json::to_string(&table).map_err(|e| JsValue::from_str(&e.to_string()))
}
