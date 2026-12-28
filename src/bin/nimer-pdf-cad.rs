//! CLI binary for `nimer-pdf-cad`.
//!
//! Subcommands:
//! - `nimer-pdf-cad analyze <input.pdf> [--page <N>] [--canonical] [--confirmed-scale <S>] [--json] [-o <out.json>]`
//! - `nimer-pdf-cad calibrate-scale <input.pdf> [--page <N>] [--json]`
//! - `nimer-pdf-cad plot <spec.json> -o <output.pdf> [--ctb <preset_or_file>] [--ttf <font.ttf>] [--json]`
//! - `nimer-pdf-cad plot-revision <spec_or_base_pdf> [--overlay <overlay.json>] -o <output.pdf> [--page <N>] [--scale <S>] [--proposal-sketch] [--json]`

use nimer_pdf_cad::{
    analyze_pdf_bytes, plot_overlay_on_existing_pdf, plot_sheet_pdf_with_font, AnalyzeOptions,
    FileReport, ModelUnits, PdfCadError, PlotFontSource, PlotSheetSpec, PlotStyleTable,
    RevisionOverlaySpec,
};
use serde::Serialize;
use std::env;
use std::fs;
use std::io::{self, Read};
use std::process;

#[derive(Serialize)]
struct CliPlotOutput {
    status: &'static str,
    output_path: String,
    bytes_written: usize,
    report: FileReport,
}

#[derive(Serialize)]
struct CliScaleOutput {
    pdf_version: String,
    pages: Vec<CliPageScale>,
    report: FileReport,
}

#[derive(Serialize)]
struct CliPageScale {
    page_number: u32,
    width_mm: f64,
    height_mm: f64,
    detected_iso_size: Option<String>,
    scale_proposal: nimer_pdf_cad::ScaleProposal,
}

fn main() {
    if let Err(err) = run() {
        eprintln!("error: {err}");
        process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" || args[0] == "help" {
        print_usage();
        return Ok(());
    }
    if args[0] == "--version" || args[0] == "-V" {
        println!("nimer-pdf-cad {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    let sub = args[0].as_str();
    let rest = &args[1..];
    match sub {
        "analyze" => cmd_analyze(rest),
        "calibrate-scale" => cmd_calibrate_scale(rest),
        "plot" => cmd_plot(rest),
        "plot-revision" => cmd_plot_revision(rest),
        other => Err(format!(
            "Unknown subcommand '{other}'. Run `nimer-pdf-cad --help` for usage."
        )),
    }
}

fn print_usage() {
    println!(
        "nimer-pdf-cad {} — Vector PDF CAD Sheet Analyzer & Exact-Scale Architectural Plot Writer (Apache-2.0)

USAGE:
  nimer-pdf-cad <SUBCOMMAND> [OPTIONS]

SUBCOMMANDS:
  analyze <input.pdf|->          Analyze vector PDF geometry, OCG layers, Hebrew text, and scale
      [--page <N>]               Analyze only 1-based page N
      [--canonical]              Emit CanonicalDocumentEnvelope JSON (ENGINE_SPEC §3.2)
      [--confirmed-scale <S>]    Confirmed scale denominator 1:S for canonical meter projection
      [-o <output.json>]         Write output to file instead of stdout
      [--json]                   Emit structured JSON output

  calibrate-scale <input.pdf|->  Propose sheet scale from notes, dimensions & door swing arcs
      [--page <N>]               Inspect only 1-based page N
      [--json]                   Emit JSON ScaleProposal (requires_user_confirmation: true)

  plot <spec.json|->             Plot an exact-scale vector architectural PDF sheet
      -o <output.pdf>            Destination PDF file path
      [--ctb <preset|file.json>] Override plot style (monochrome|greyscale|architectural|color|path)
      [--ttf <font.ttf>]         Optional TrueType font for glyph outline embedding
      [--json]                   Print JSON FileReport summary to stdout

  plot-revision <input>          Plot a marked revision sheet or overlay onto an existing PDF
      [--overlay <overlay.json>] RevisionOverlaySpec JSON when <input> is an existing .pdf
      -o <output.pdf>            Destination PDF file path
      [--page <N>]               Target page number when overlaying an existing PDF (default: 1)
      [--scale <S>]              Architectural scale denominator 1:S for overlay model coords
      [--proposal-sketch]        Force mandatory DESIGN.md §10 proposal sketch banner
      [--json]                   Print JSON FileReport summary to stdout",
        env!("CARGO_PKG_VERSION")
    );
}

fn read_input_bytes(path: &str) -> Result<Vec<u8>, String> {
    if path == "-" {
        let mut buf = Vec::new();
        io::stdin()
            .read_to_end(&mut buf)
            .map_err(|e| format!("Failed reading stdin: {e}"))?;
        Ok(buf)
    } else {
        fs::read(path).map_err(|e| format!("Failed reading '{path}': {e}"))
    }
}

fn cmd_analyze(args: &[String]) -> Result<(), String> {
    let mut input_path: Option<String> = None;
    let mut output_path: Option<String> = None;
    let mut page_number: Option<u32> = None;
    let mut canonical = false;
    let mut confirmed_scale: Option<u32> = None;
    let mut json_flag = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--page" => {
                i += 1;
                page_number = Some(
                    args.get(i)
                        .ok_or("--page requires a number")?
                        .parse()
                        .map_err(|_| "Invalid --page integer")?,
                );
            }
            "-o" | "--output" => {
                i += 1;
                output_path = Some(args.get(i).ok_or("-o requires a file path")?.clone());
            }
            "--canonical" => canonical = true,
            "--confirmed-scale" => {
                i += 1;
                confirmed_scale = Some(
                    args.get(i)
                        .ok_or("--confirmed-scale requires a denominator")?
                        .parse()
                        .map_err(|_| "Invalid --confirmed-scale integer")?,
                );
            }
            "--json" => json_flag = true,
            "--help" | "-h" => {
                print_usage();
                return Ok(());
            }
            s if s.starts_with('-') && s != "-" => {
                return Err(format!("Unknown flag '{s}' for `analyze`"));
            }
            s => input_path = Some(s.to_string()),
        }
        i += 1;
    }

    let path = input_path.ok_or("Missing <input.pdf> argument for `analyze`")?;
    let bytes = read_input_bytes(&path)?;
    let opts = AnalyzeOptions {
        page_number,
        ..AnalyzeOptions::default()
    };
    let analyzed = analyze_pdf_bytes(&bytes, &opts).map_err(|e| e.to_string())?;

    let rendered = if canonical {
        let first = analyzed
            .pages
            .first()
            .ok_or("PDF contains no pages to project")?;
        let env = first.to_canonical_envelope(analyzed.report.clone(), confirmed_scale);
        serde_json::to_string_pretty(&env).map_err(|e| e.to_string())?
    } else if json_flag || output_path.is_some() {
        serde_json::to_string_pretty(&analyzed).map_err(|e| e.to_string())?
    } else {
        let mut summary = format!(
            "PDF {} ({} page(s)) — understood {} entities\n",
            analyzed.pdf_version, analyzed.page_count, analyzed.report.counts.understood
        );
        for p in &analyzed.pages {
            summary.push_str(&format!(
                "  Page {}: {:.1}x{:.1} mm ({}) | {} layers | {} entities (arcs: {}, circles: {}, joined dashed: {}) | scale: {:?} (confidence {:.2}, confirm={})\n",
                p.page_number,
                p.width_mm,
                p.height_mm,
                p.detected_iso_size.as_deref().unwrap_or("custom"),
                p.layers.len(),
                p.entities.len(),
                p.stats.reconstructed_arcs,
                p.stats.reconstructed_circles,
                p.stats.joined_dashed_lines,
                p.scale_proposal.suggested_scale,
                p.scale_proposal.confidence,
                p.scale_proposal.requires_user_confirmation,
            ));
        }
        summary
    };

    if let Some(out) = output_path {
        fs::write(&out, rendered).map_err(|e| format!("Failed writing '{out}': {e}"))?;
    } else {
        println!("{rendered}");
    }
    Ok(())
}

fn cmd_calibrate_scale(args: &[String]) -> Result<(), String> {
    let mut input_path: Option<String> = None;
    let mut page_number: Option<u32> = None;
    let mut json_flag = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--page" => {
                i += 1;
                page_number = Some(
                    args.get(i)
                        .ok_or("--page requires a number")?
                        .parse()
                        .map_err(|_| "Invalid --page integer")?,
                );
            }
            "--json" => json_flag = true,
            "--help" | "-h" => {
                print_usage();
                return Ok(());
            }
            s if s.starts_with('-') && s != "-" => {
                return Err(format!("Unknown flag '{s}' for `calibrate-scale`"));
            }
            s => input_path = Some(s.to_string()),
        }
        i += 1;
    }

    let path = input_path.ok_or("Missing <input.pdf> argument for `calibrate-scale`")?;
    let bytes = read_input_bytes(&path)?;
    let analyzed = analyze_pdf_bytes(
        &bytes,
        &AnalyzeOptions {
            page_number,
            ..AnalyzeOptions::default()
        },
    )
    .map_err(|e| e.to_string())?;

    if json_flag {
        let out = CliScaleOutput {
            pdf_version: analyzed.pdf_version,
            pages: analyzed
                .pages
                .into_iter()
                .map(|p| CliPageScale {
                    page_number: p.page_number,
                    width_mm: p.width_mm,
                    height_mm: p.height_mm,
                    detected_iso_size: p.detected_iso_size,
                    scale_proposal: p.scale_proposal,
                })
                .collect(),
            report: analyzed.report,
        };
        println!(
            "{}",
            serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
        );
    } else {
        for p in &analyzed.pages {
            println!(
                "Page {}: suggested_scale={:?}, meter_per_pdf_point={:?}, confidence={:.3}, requires_user_confirmation={}",
                p.page_number,
                p.scale_proposal.suggested_scale,
                p.scale_proposal.meter_per_pdf_point,
                p.scale_proposal.confidence,
                p.scale_proposal.requires_user_confirmation
            );
            for ev in &p.scale_proposal.evidence {
                println!("  - [{:?}] {}", ev.kind, ev.description_en);
            }
        }
    }
    Ok(())
}

fn cmd_plot(args: &[String]) -> Result<(), String> {
    let mut input_path: Option<String> = None;
    let mut output_path: Option<String> = None;
    let mut ctb_arg: Option<String> = None;
    let mut ttf_path: Option<String> = None;
    let mut json_flag = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--output" => {
                i += 1;
                output_path = Some(
                    args.get(i)
                        .ok_or("-o requires an output .pdf path")?
                        .clone(),
                );
            }
            "--ctb" => {
                i += 1;
                ctb_arg = Some(
                    args.get(i)
                        .ok_or("--ctb requires a preset or file")?
                        .clone(),
                );
            }
            "--ttf" => {
                i += 1;
                ttf_path = Some(args.get(i).ok_or("--ttf requires a .ttf path")?.clone());
            }
            "--json" => json_flag = true,
            "--help" | "-h" => {
                print_usage();
                return Ok(());
            }
            s if s.starts_with('-') && s != "-" => {
                return Err(format!("Unknown flag '{s}' for `plot`"));
            }
            s => input_path = Some(s.to_string()),
        }
        i += 1;
    }

    let spec_path = input_path.ok_or("Missing <spec.json> argument for `plot`")?;
    let out_path = output_path.ok_or("Missing `-o <output.pdf>` for `plot`")?;

    let spec_bytes = read_input_bytes(&spec_path)?;
    let mut spec: PlotSheetSpec = serde_json::from_slice(&spec_bytes)
        .map_err(|e| format!("Invalid PlotSheetSpec JSON: {e}"))?;

    if let Some(ctb_str) = ctb_arg {
        if let Some(preset) = PlotStyleTable::from_preset_name(&ctb_str) {
            spec.plot_style_table = preset;
        } else {
            let ctb_bytes =
                fs::read(&ctb_str).map_err(|e| format!("Failed reading CTB '{ctb_str}': {e}"))?;
            spec.plot_style_table = serde_json::from_slice(&ctb_bytes)
                .map_err(|e| format!("Invalid PlotStyleTable JSON '{ctb_str}': {e}"))?;
        }
    }

    let font_source = match ttf_path {
        Some(p) => {
            let ttf_bytes = fs::read(&p).map_err(|e| format!("Failed reading TTF '{p}': {e}"))?;
            PlotFontSource::TrueTypeBytes(ttf_bytes)
        }
        None => PlotFontSource::BuiltinArchitecturalVector,
    };

    let (pdf_bytes, report) =
        plot_sheet_pdf_with_font(&spec, font_source).map_err(err_to_string)?;
    fs::write(&out_path, &pdf_bytes)
        .map_err(|e| format!("Failed writing PDF '{out_path}': {e}"))?;

    emit_plot_result(json_flag, out_path, pdf_bytes.len(), report)
}

fn cmd_plot_revision(args: &[String]) -> Result<(), String> {
    let mut input_path: Option<String> = None;
    let mut overlay_path: Option<String> = None;
    let mut output_path: Option<String> = None;
    let mut page_number: u32 = 1;
    let mut scale_denom: Option<f64> = None;
    let mut proposal_sketch = false;
    let mut json_flag = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--overlay" => {
                i += 1;
                overlay_path = Some(
                    args.get(i)
                        .ok_or("--overlay requires an overlay JSON file")?
                        .clone(),
                );
            }
            "-o" | "--output" => {
                i += 1;
                output_path = Some(
                    args.get(i)
                        .ok_or("-o requires an output .pdf path")?
                        .clone(),
                );
            }
            "--page" => {
                i += 1;
                page_number = args
                    .get(i)
                    .ok_or("--page requires a number")?
                    .parse()
                    .map_err(|_| "Invalid --page integer")?;
            }
            "--scale" => {
                i += 1;
                scale_denom = Some(
                    args.get(i)
                        .ok_or("--scale requires a denominator")?
                        .parse()
                        .map_err(|_| "Invalid --scale number")?,
                );
            }
            "--proposal-sketch" => proposal_sketch = true,
            "--json" => json_flag = true,
            "--help" | "-h" => {
                print_usage();
                return Ok(());
            }
            s if s.starts_with('-') && s != "-" => {
                return Err(format!("Unknown flag '{s}' for `plot-revision`"));
            }
            s => input_path = Some(s.to_string()),
        }
        i += 1;
    }

    let in_path = input_path.ok_or("Missing <input> argument for `plot-revision`")?;
    let out_path = output_path.ok_or("Missing `-o <output.pdf>` for `plot-revision`")?;
    let in_bytes = read_input_bytes(&in_path)?;

    let is_pdf_input = in_bytes.starts_with(b"%PDF") || overlay_path.is_some();
    let (pdf_bytes, report) = if is_pdf_input {
        let mut overlay: RevisionOverlaySpec = match overlay_path {
            Some(ref op) => {
                let ob = fs::read(op).map_err(|e| format!("Failed reading '{op}': {e}"))?;
                serde_json::from_slice(&ob)
                    .map_err(|e| format!("Invalid RevisionOverlaySpec JSON: {e}"))?
            }
            None => RevisionOverlaySpec::default(),
        };
        if proposal_sketch {
            overlay.proposal_sketch_banner = true;
        }
        plot_overlay_on_existing_pdf(
            &in_bytes,
            page_number,
            &overlay,
            scale_denom,
            ModelUnits::Meters,
        )
        .map_err(err_to_string)?
    } else {
        let mut spec: PlotSheetSpec = serde_json::from_slice(&in_bytes)
            .map_err(|e| format!("Invalid PlotSheetSpec JSON: {e}"))?;
        if proposal_sketch {
            spec.revision_overlay
                .get_or_insert_with(RevisionOverlaySpec::default)
                .proposal_sketch_banner = true;
        }
        plot_sheet_pdf_with_font(&spec, PlotFontSource::BuiltinArchitecturalVector)
            .map_err(err_to_string)?
    };

    fs::write(&out_path, &pdf_bytes)
        .map_err(|e| format!("Failed writing PDF '{out_path}': {e}"))?;

    emit_plot_result(json_flag, out_path, pdf_bytes.len(), report)
}

fn emit_plot_result(
    json_flag: bool,
    output_path: String,
    bytes_written: usize,
    report: FileReport,
) -> Result<(), String> {
    if json_flag {
        let payload = CliPlotOutput {
            status: "ok",
            output_path,
            bytes_written,
            report,
        };
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "Wrote {} ({} bytes, {} entities plotted)",
            output_path, bytes_written, report.counts.understood
        );
    }
    Ok(())
}

fn err_to_string(e: PdfCadError) -> String {
    e.to_string()
}
