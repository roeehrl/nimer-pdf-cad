//! Vector PDF Sheet Reader & Content Stream Graphics Interpreter.
//!
//! Built cleanly on `lopdf` (MIT) and `flate2` (MIT/Apache-2.0) with zero GPL/AGPL dependencies.
//! Interprets:
//! - Graphics state stack (`q`, `Q`, `cm` 3x2 CTM, `w`, `J`, `j`, `d`, `gs` ExtGState)
//! - Colors (`RG`/`rg`, `G`/`g`, `K`/`k`, `SC`/`sc`/`SCN`/`scn`)
//! - Path construction & painting (`m`, `l`, `c`, `v`, `y`, `h`, `re`, `S`, `s`, `f`, `F`, `f*`, `B`, `B*`, `b`, `b*`, `W`, `W*`, `n`)
//! - Optional Content Groups (`/OCProperties`, `/Resources -> /Properties`, `BDC`/`EMC`) preserving Hebrew & CAD layer names
//! - Form XObjects (`Do` with `/Subtype /Form` matrix & resources)
//! - Text objects (`BT`..`ET`, `Tf`, `Tc`, `Tw`, `Tz`, `TL`, `Ts`, `Tm`, `Td`, `TD`, `T*`, `Tj`, `TJ`, `'`, `"`)
//!   with full `/ToUnicode` CMap + `/Differences` + UTF-16BE + Windows-1255 Hebrew decoding and BiDi visual/logical detection.

use crate::font::{
    contains_hebrew, is_hebrew_char, layout_bidi_visual_order, visual_to_logical_rtl,
};
use crate::recognize::{
    reconstruct_cad_entities, RawPaintedPath, RawSegment, RawSubpath, RawTextRun, RecognizeConfig,
};
use crate::scale::calibrate_sheet_scale;
use crate::types::{
    detect_iso_sheet_size, pt_to_mm, AnalyzedPdf, AnalyzedSheet, ColorRgba, FileReport, LineCap,
    LineJoin, Matrix2d, PdfCadError, PdfLayerInfo, Point2, ReportItem, ReportStatus, StrokeStyle,
};
use flate2::read::{DeflateDecoder, ZlibDecoder};
use lopdf::content::Content;
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;

/// Options controlling vector PDF sheet analysis.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnalyzeOptions {
    /// If set, analyze only this 1-based page number; otherwise analyze all pages.
    pub page_number: Option<u32>,
    /// CAD geometry reconstruction tolerances.
    #[serde(default)]
    pub recognize: RecognizeConfig,
}

/// Analyze a vector PDF byte buffer, reconstructing CAD geometry, layers, Hebrew/Latin text,
/// architectural scale proposals, and a full `FileReport`.
pub fn analyze_pdf_bytes(
    pdf_bytes: &[u8],
    options: &AnalyzeOptions,
) -> Result<AnalyzedPdf, PdfCadError> {
    let doc = Document::load_mem(pdf_bytes)
        .map_err(|e| PdfCadError::PdfParse(format!("Failed to load PDF document: {e}")))?;

    let pdf_version = doc.version.clone();
    let mut report = FileReport::new(pdf_version.clone(), "read");

    let doc_pages = doc.get_pages();
    let page_count = doc_pages.len();

    if let Some(req_page) = options.page_number {
        if !doc_pages.contains_key(&req_page) {
            return Err(PdfCadError::InvalidPage(req_page));
        }
    }

    let doc_ocgs = parse_document_ocgs(&doc);

    let mut analyzed_pages = Vec::new();
    for (&page_num, &page_id) in &doc_pages {
        if let Some(req) = options.page_number {
            if page_num != req {
                continue;
            }
        }
        let sheet = analyze_single_page(
            &doc,
            page_num,
            page_id,
            &doc_ocgs,
            &options.recognize,
            &mut report,
        )?;
        analyzed_pages.push(sheet);
    }

    Ok(AnalyzedPdf {
        pdf_version,
        page_count,
        pages: analyzed_pages,
        report,
    })
}

// ---------------------------------------------------------------------------
// Document-level Optional Content Groups (`/OCProperties`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct DocOcgMap {
    names_by_id: BTreeMap<ObjectId, String>,
    hidden_ids: BTreeSet<ObjectId>,
    ordered_names: Vec<(String, bool)>,
}

fn parse_document_ocgs(doc: &Document) -> DocOcgMap {
    let mut map = DocOcgMap {
        names_by_id: BTreeMap::new(),
        hidden_ids: BTreeSet::new(),
        ordered_names: Vec::new(),
    };

    let Ok(catalog) = doc.catalog() else {
        return map;
    };
    let Ok(oc_props_obj) = catalog.get(b"OCProperties") else {
        return map;
    };
    let Some(oc_props) = resolve_dict(doc, oc_props_obj) else {
        return map;
    };

    // Hidden OCGs from `/D -> /OFF`
    if let Ok(d_obj) = oc_props.get(b"D") {
        if let Some(d_dict) = resolve_dict(doc, d_obj) {
            if let Ok(off_obj) = d_dict.get(b"OFF") {
                if let Some(arr) = resolve_array(doc, off_obj) {
                    for item in arr {
                        if let Object::Reference(oid) = item {
                            map.hidden_ids.insert(*oid);
                        }
                    }
                }
            }
        }
    }

    if let Ok(ocgs_obj) = oc_props.get(b"OCGs") {
        if let Some(arr) = resolve_array(doc, ocgs_obj) {
            for item in arr {
                if let Object::Reference(oid) = item {
                    if let Some(ocg_dict) = doc.get_object(*oid).ok().and_then(|o| o.as_dict().ok())
                    {
                        if let Some(name) = extract_ocg_name(doc, ocg_dict) {
                            let visible = !map.hidden_ids.contains(oid);
                            map.names_by_id.insert(*oid, name.clone());
                            if !map.ordered_names.iter().any(|(n, _)| n == &name) {
                                map.ordered_names.push((name, visible));
                            }
                        }
                    }
                }
            }
        }
    }

    map
}

fn extract_ocg_name(doc: &Document, dict: &Dictionary) -> Option<String> {
    if let Ok(name_obj) = dict.get(b"Name") {
        return decode_object_string(doc, name_obj);
    }
    // OCMD dictionaries reference `/OCGs`
    if let Ok(ocgs_obj) = dict.get(b"OCGs") {
        let resolved = resolve_obj(doc, ocgs_obj);
        match resolved {
            Object::Dictionary(d) => return extract_ocg_name(doc, d),
            Object::Array(arr) => {
                for item in arr {
                    if let Some(d) = resolve_dict(doc, item) {
                        if let Some(name) = extract_ocg_name(doc, d) {
                            return Some(name);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Page Resources & Font / CMap / ExtGState Tables
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct ScopeResources {
    oc_properties: BTreeMap<String, String>,
    ext_gstates: BTreeMap<String, ExtGStateEntry>,
    fonts: BTreeMap<String, ParsedPdfFont>,
    xobjects: BTreeMap<String, ObjectId>,
}

#[derive(Debug, Clone, Default)]
struct ExtGStateEntry {
    line_width: Option<f64>,
    line_cap: Option<LineCap>,
    line_join: Option<LineJoin>,
    dash: Option<(Vec<f64>, f64)>,
    stroke_alpha: Option<f64>,
    fill_alpha: Option<f64>,
}

#[derive(Debug, Clone)]
struct ParsedPdfFont {
    name: String,
    is_two_byte_cid: bool,
    codespace_ranges: Vec<(usize, u32, u32)>,
    cmap: BTreeMap<u32, String>,
    differences: BTreeMap<u8, String>,
    first_char: u32,
    widths: Vec<f64>,
    cid_widths: BTreeMap<u32, f64>,
    default_width: f64,
    /// Scale multiplier converting font glyph widths to 1/1000 text-space units (default `1.0`).
    width_scale_to_1000: f64,
}

impl Default for ParsedPdfFont {
    fn default() -> Self {
        Self {
            name: "DefaultFont".to_string(),
            is_two_byte_cid: false,
            codespace_ranges: Vec::new(),
            cmap: BTreeMap::new(),
            differences: BTreeMap::new(),
            first_char: 0,
            widths: Vec::new(),
            cid_widths: BTreeMap::new(),
            default_width: 550.0,
            width_scale_to_1000: 1.0,
        }
    }
}

impl ParsedPdfFont {
    fn glyph_width_1000(&self, code: u32) -> f64 {
        if let Some(&w) = self.cid_widths.get(&code) {
            return w * self.width_scale_to_1000;
        }
        if code >= self.first_char {
            let idx = (code - self.first_char) as usize;
            if let Some(&w) = self.widths.get(idx) {
                return w * self.width_scale_to_1000;
            }
        }
        self.default_width
    }

    fn decode_bytes(&self, bytes: &[u8]) -> Vec<(u32, String)> {
        let mut out = Vec::new();
        let has_mixed_ranges = self.codespace_ranges.iter().any(|r| r.0 == 1)
            && self.codespace_ranges.iter().any(|r| r.0 == 2);
        if has_mixed_ranges {
            let mut i = 0;
            while i < bytes.len() {
                let b1 = bytes[i] as u32;
                let in_one = self
                    .codespace_ranges
                    .iter()
                    .any(|&(len, lo, hi)| len == 1 && (lo..=hi).contains(&b1));
                let matched_two = if !in_one && i + 1 < bytes.len() {
                    let b2 = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as u32;
                    self.codespace_ranges
                        .iter()
                        .any(|&(len, lo, hi)| len == 2 && (lo..=hi).contains(&b2))
                } else {
                    false
                };
                let (code, step) = if matched_two {
                    (u16::from_be_bytes([bytes[i], bytes[i + 1]]) as u32, 2)
                } else if !in_one && i + 1 < bytes.len() {
                    let b2 = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as u32;
                    if self.cmap.contains_key(&b2) {
                        (b2, 2)
                    } else {
                        (b1, 1)
                    }
                } else {
                    (b1, 1)
                };
                let s = if let Some(mapped) = self.cmap.get(&code) {
                    mapped.clone()
                } else if step == 1 {
                    if let Some(diff_str) = self.differences.get(&bytes[i]) {
                        diff_str.clone()
                    } else {
                        decode_win1255_byte(bytes[i]).to_string()
                    }
                } else if let Some(ch) = char::from_u32(code) {
                    ch.to_string()
                } else {
                    String::new()
                };
                out.push((code, s));
                i += step;
            }
            return out;
        }
        if self.is_two_byte_cid && bytes.len() >= 2 && bytes.len() % 2 == 0 {
            let mut i = 0;
            while i + 1 < bytes.len() {
                let code = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as u32;
                let s = if let Some(mapped) = self.cmap.get(&code) {
                    mapped.clone()
                } else if let Some(ch) = char::from_u32(code) {
                    ch.to_string()
                } else {
                    String::new()
                };
                out.push((code, s));
                i += 2;
            }
            return out;
        }

        // Detect DOS-862 single-byte Hebrew runs (0x80..=0x9A + 0x9E '±') when cmap/differences are empty.
        let all_dos862 = !self.is_two_byte_cid
            && self.cmap.is_empty()
            && bytes.iter().any(|&b| (0x80..=0x9A).contains(&b))
            && bytes
                .iter()
                .all(|&b| b < 0x80 || (0x80..=0x9A).contains(&b) || b == 0x9E);

        for &b in bytes {
            let code = b as u32;
            let s = if let Some(mapped) = self.cmap.get(&code) {
                mapped.clone()
            } else if let Some(diff_str) = self.differences.get(&b) {
                diff_str.clone()
            } else if all_dos862 {
                decode_dos862_byte(b).to_string()
            } else {
                decode_win1255_byte(b).to_string()
            };
            out.push((code, s));
        }
        out
    }
}

fn parse_scope_resources(
    doc: &Document,
    res_dict: &Dictionary,
    doc_ocgs: &DocOcgMap,
    parent: Option<&ScopeResources>,
) -> ScopeResources {
    let mut scope = parent.cloned().unwrap_or_default();

    // 1. `/Properties` (Optional Content Groups mapped to names like `/OC1`, `/MC0`)
    if let Ok(props_obj) = res_dict.get(b"Properties") {
        if let Some(props_dict) = resolve_dict(doc, props_obj) {
            for (k, v) in props_dict.iter() {
                let key = String::from_utf8_lossy(k).to_string();
                if let Object::Reference(oid) = v {
                    if let Some(name) = doc_ocgs.names_by_id.get(oid) {
                        scope.oc_properties.insert(key, name.clone());
                        continue;
                    }
                }
                if let Some(d) = resolve_dict(doc, v) {
                    if let Some(name) = extract_ocg_name(doc, d) {
                        scope.oc_properties.insert(key, name);
                    }
                }
            }
        }
    }

    // 2. `/ExtGState`
    if let Ok(gs_obj) = res_dict.get(b"ExtGState") {
        if let Some(gs_dict) = resolve_dict(doc, gs_obj) {
            for (k, v) in gs_dict.iter() {
                let key = String::from_utf8_lossy(k).to_string();
                if let Some(d) = resolve_dict(doc, v) {
                    let mut entry = ExtGStateEntry::default();
                    if let Ok(lw) = d.get(b"LW") {
                        entry.line_width = obj_as_f64(lw);
                    }
                    if let Ok(lc) = d.get(b"LC") {
                        entry.line_cap = obj_as_i64(lc).map(LineCap::from_pdf_code);
                    }
                    if let Ok(lj) = d.get(b"LJ") {
                        entry.line_join = obj_as_i64(lj).map(LineJoin::from_pdf_code);
                    }
                    if let Ok(ca) = d.get(b"CA") {
                        entry.stroke_alpha = obj_as_f64(ca);
                    }
                    if let Ok(ca) = d.get(b"ca") {
                        entry.fill_alpha = obj_as_f64(ca);
                    }
                    if let Ok(dash_obj) = d.get(b"D") {
                        if let Some(arr) = resolve_array(doc, dash_obj) {
                            if arr.len() == 2 {
                                if let (Some(d_arr), Some(phase)) =
                                    (resolve_array(doc, &arr[0]), obj_as_f64(&arr[1]))
                                {
                                    let vals: Vec<f64> =
                                        d_arr.iter().filter_map(obj_as_f64).collect();
                                    entry.dash = Some((vals, phase));
                                }
                            }
                        }
                    }
                    scope.ext_gstates.insert(key, entry);
                }
            }
        }
    }

    // 3. `/Font`
    if let Ok(fonts_obj) = res_dict.get(b"Font") {
        if let Some(fonts_dict) = resolve_dict(doc, fonts_obj) {
            for (k, v) in fonts_dict.iter() {
                let key = String::from_utf8_lossy(k).to_string();
                if let Some(fd) = resolve_dict(doc, v) {
                    scope
                        .fonts
                        .insert(key.clone(), parse_pdf_font(doc, &key, fd));
                }
            }
        }
    }

    // 4. `/XObject`
    if let Ok(xobj_obj) = res_dict.get(b"XObject") {
        if let Some(xobj_dict) = resolve_dict(doc, xobj_obj) {
            for (k, v) in xobj_dict.iter() {
                let key = String::from_utf8_lossy(k).to_string();
                if let Object::Reference(oid) = v {
                    scope.xobjects.insert(key, *oid);
                }
            }
        }
    }

    scope
}

fn parse_pdf_font(doc: &Document, fallback_key: &str, fd: &Dictionary) -> ParsedPdfFont {
    let mut font = ParsedPdfFont {
        name: fd
            .get(b"BaseFont")
            .ok()
            .and_then(|o| obj_as_name(doc, o))
            .unwrap_or_else(|| fallback_key.to_string()),
        ..ParsedPdfFont::default()
    };
    let mut font_descriptor_dict: Option<&Dictionary> = None;
    let mut cid_to_gid_map: Option<BTreeMap<u32, u16>> = None;

    let subtype = fd
        .get(b"Subtype")
        .ok()
        .and_then(|o| obj_as_name(doc, o))
        .unwrap_or_default();

    if subtype == "Type0" {
        font.is_two_byte_cid = true;
        if let Ok(desc_obj) = fd.get(b"DescendantFonts") {
            if let Some(arr) = resolve_array(doc, desc_obj) {
                if let Some(first) = arr.first().and_then(|o| resolve_dict(doc, o)) {
                    if let Ok(dw) = first.get(b"DW") {
                        if let Some(v) = obj_as_f64(dw) {
                            font.default_width = v;
                        }
                    }
                    if let Ok(w_obj) = first.get(b"W") {
                        if let Some(w_arr) = resolve_array(doc, w_obj) {
                            parse_cid_w_array(doc, w_arr, &mut font.cid_widths);
                        }
                    }
                    if let Ok(fdesc_obj) = first.get(b"FontDescriptor") {
                        font_descriptor_dict = resolve_dict(doc, fdesc_obj);
                    }
                    if let Ok(c2g_obj) = first.get(b"CIDToGIDMap") {
                        if let Some(stream) = resolve_stream(doc, c2g_obj) {
                            if let Ok(raw_map) = decompress_pdf_stream_with_doc(doc, stream) {
                                let mut m = BTreeMap::new();
                                for (cid, chunk) in raw_map.chunks_exact(2).enumerate() {
                                    let gid = u16::from_be_bytes([chunk[0], chunk[1]]);
                                    if gid != 0 {
                                        m.insert(cid as u32, gid);
                                    }
                                }
                                cid_to_gid_map = Some(m);
                            }
                        }
                    }
                }
            }
        }
    } else {
        if let Ok(fdesc_obj) = fd.get(b"FontDescriptor") {
            font_descriptor_dict = resolve_dict(doc, fdesc_obj);
        }
        if subtype == "Type3" {
            if let Ok(fm_obj) = fd.get(b"FontMatrix") {
                if let Some(arr) = resolve_array(doc, fm_obj) {
                    if let Some(sx) = arr.first().and_then(obj_as_f64) {
                        if sx.abs() > 1e-9 {
                            font.width_scale_to_1000 = sx * 1000.0;
                        }
                    }
                }
            }
        }
        if let Ok(fc) = fd.get(b"FirstChar") {
            if let Some(v) = obj_as_i64(fc) {
                font.first_char = v.max(0) as u32;
            }
        }
        if let Ok(w_obj) = fd.get(b"Widths") {
            if let Some(arr) = resolve_array(doc, w_obj) {
                font.widths = arr.iter().map(|o| obj_as_f64(o).unwrap_or(550.0)).collect();
            }
        }
    }

    // Parse `/Encoding` `/Differences`
    if let Ok(enc_obj) = fd.get(b"Encoding") {
        if let Some(enc_dict) = resolve_dict(doc, enc_obj) {
            if let Ok(diff_obj) = enc_dict.get(b"Differences") {
                if let Some(arr) = resolve_array(doc, diff_obj) {
                    let mut cur_code: i64 = 0;
                    for item in arr {
                        match resolve_obj(doc, item) {
                            Object::Integer(c) => cur_code = *c,
                            Object::Name(name_bytes) => {
                                if (0..=255).contains(&cur_code) {
                                    let gname = String::from_utf8_lossy(name_bytes);
                                    if let Some(ch_str) = glyph_name_to_unicode(&gname) {
                                        font.differences.insert(cur_code as u8, ch_str);
                                    }
                                }
                                cur_code += 1;
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    // Parse `/ToUnicode` CMap stream
    if let Ok(tu_obj) = fd.get(b"ToUnicode") {
        if let Some(stream) = resolve_stream(doc, tu_obj) {
            if let Ok(cmap_bytes) = decompress_pdf_stream_with_doc(doc, stream) {
                let cmap_text = String::from_utf8_lossy(&cmap_bytes);
                let (cmap, two_byte_cs, ranges) = parse_tounicode_cmap_with_ranges(&cmap_text);
                font.cmap = cmap;
                font.codespace_ranges = ranges;
                if two_byte_cs {
                    font.is_two_byte_cid = true;
                }
            }
        }
    }

    // Merge embedded TrueType `/FontFile2` cmap for missing glyphs (including Hebrew)
    // even when `/ToUnicode` is absent or only partially populated.
    if let Some(fdesc) = font_descriptor_dict {
        if let Ok(ff2_obj) = fdesc.get(b"FontFile2") {
            if let Some(stream) = resolve_stream(doc, ff2_obj) {
                if let Ok(ttf_bytes) = decompress_pdf_stream_with_doc(doc, stream) {
                    populate_cmap_from_fontfile2(
                        &ttf_bytes,
                        font.is_two_byte_cid,
                        cid_to_gid_map.as_ref(),
                        &mut font.cmap,
                    );
                }
            }
        }
    }

    font
}

fn populate_cmap_from_fontfile2(
    ttf_bytes: &[u8],
    is_cid: bool,
    cid_to_gid: Option<&BTreeMap<u32, u16>>,
    out_cmap: &mut BTreeMap<u32, String>,
) {
    let Ok(face) = ttf_parser::Face::parse(ttf_bytes, 0) else {
        return;
    };
    let Some(cmap_table) = face.tables().cmap else {
        return;
    };
    let mut gid_to_char: BTreeMap<u16, char> = BTreeMap::new();
    let mut byte_to_char: BTreeMap<u32, char> = BTreeMap::new();
    for sub in cmap_table.subtables {
        let is_unicode = sub.is_unicode();
        sub.codepoints(|cp| {
            if let Some(gid) = sub.glyph_index(cp) {
                let decoded_char = if is_unicode {
                    char::from_u32(cp)
                } else if (0xE0..=0xFA).contains(&cp) {
                    char::from_u32(0x05D0 + (cp - 0xE0))
                } else {
                    char::from_u32(cp)
                };
                if let Some(ch) = decoded_char {
                    gid_to_char.entry(gid.0).or_insert(ch);
                    if cp <= 0xFF && !is_cid {
                        byte_to_char.entry(cp).or_insert(ch);
                    }
                }
            }
        });
    }
    if is_cid {
        if let Some(c2g) = cid_to_gid {
            for (&cid, &gid) in c2g {
                if let Some(&ch) = gid_to_char.get(&gid) {
                    out_cmap.entry(cid).or_insert_with(|| ch.to_string());
                }
            }
        } else {
            // Identity CIDToGIDMap: CID == GID
            for (gid, ch) in gid_to_char {
                out_cmap.entry(gid as u32).or_insert_with(|| ch.to_string());
            }
        }
    } else {
        for (code, ch) in byte_to_char {
            out_cmap.entry(code).or_insert_with(|| ch.to_string());
        }
    }
}

fn parse_cid_w_array(doc: &Document, w_arr: &[Object], out: &mut BTreeMap<u32, f64>) {
    let mut i = 0;
    while i + 1 < w_arr.len() {
        let Some(c_first) = obj_as_i64(resolve_obj(doc, &w_arr[i])) else {
            i += 1;
            continue;
        };
        let next = resolve_obj(doc, &w_arr[i + 1]);
        match next {
            Object::Array(widths) => {
                for (offset, w_obj) in widths.iter().enumerate() {
                    if let Some(w) = obj_as_f64(w_obj) {
                        out.insert((c_first.max(0) as u32) + offset as u32, w);
                    }
                }
                i += 2;
            }
            _ => {
                if i + 2 < w_arr.len() {
                    if let (Some(c_last), Some(w)) = (
                        obj_as_i64(resolve_obj(doc, &w_arr[i + 1])),
                        obj_as_f64(resolve_obj(doc, &w_arr[i + 2])),
                    ) {
                        for cid in c_first.max(0)..=c_last.max(0) {
                            out.insert(cid as u32, w);
                        }
                    }
                    i += 3;
                } else {
                    break;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Clean-Room `/ToUnicode` CMap Parser (Supports UTF-16BE, Hebrew, Surrogates, Ranges)
// ---------------------------------------------------------------------------

pub fn parse_tounicode_cmap(cmap_src: &str) -> (BTreeMap<u32, String>, bool) {
    let (map, is_two_byte, _) = parse_tounicode_cmap_with_ranges(cmap_src);
    (map, is_two_byte)
}

type ParsedCmapResult = (BTreeMap<u32, String>, bool, Vec<(usize, u32, u32)>);

pub fn parse_tounicode_cmap_with_ranges(cmap_src: &str) -> ParsedCmapResult {
    let mut map = BTreeMap::new();
    let mut codespace_ranges = Vec::new();
    let mut has_one_byte = false;
    let mut has_two_byte = false;

    let tokens = tokenize_cmap(cmap_src);
    let mut i = 0;
    while i < tokens.len() {
        match tokens[i].as_str() {
            "begincodespacerange" => {
                i += 1;
                while i + 1 < tokens.len() && tokens[i] != "endcodespacerange" {
                    if let (Some(lo_hex), Some(hi_hex)) =
                        (strip_angle_hex(&tokens[i]), strip_angle_hex(&tokens[i + 1]))
                    {
                        let byte_len = lo_hex.len().div_ceil(2);
                        if byte_len >= 2 {
                            has_two_byte = true;
                        } else if byte_len == 1 {
                            has_one_byte = true;
                        }
                        if let (Some(lo), Some(hi)) = (parse_hex_u32(lo_hex), parse_hex_u32(hi_hex))
                        {
                            codespace_ranges.push((byte_len, lo, hi));
                        }
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            }
            "beginbfchar" => {
                i += 1;
                while i + 1 < tokens.len() && tokens[i] != "endbfchar" {
                    if tokens[i] == "endbfchar" {
                        break;
                    }
                    if let (Some(src_hex), Some(dst_hex)) =
                        (strip_angle_hex(&tokens[i]), strip_angle_hex(&tokens[i + 1]))
                    {
                        if let (Some(code), Some(uni)) =
                            (parse_hex_u32(src_hex), decode_utf16be_hex(dst_hex))
                        {
                            map.insert(code, uni);
                        }
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            }
            "beginbfrange" => {
                i += 1;
                while i + 2 < tokens.len() && tokens[i] != "endbfrange" {
                    let Some(lo_hex) = strip_angle_hex(&tokens[i]) else {
                        i += 1;
                        continue;
                    };
                    let Some(hi_hex) = strip_angle_hex(&tokens[i + 1]) else {
                        i += 1;
                        continue;
                    };
                    let (Some(lo), Some(hi)) = (parse_hex_u32(lo_hex), parse_hex_u32(hi_hex))
                    else {
                        i += 1;
                        continue;
                    };

                    if tokens[i + 2] == "[" {
                        let mut k = i + 3;
                        let mut cur = lo;
                        while k < tokens.len() && tokens[k] != "]" {
                            if let Some(d_hex) = strip_angle_hex(&tokens[k]) {
                                if let Some(uni) = decode_utf16be_hex(d_hex) {
                                    if cur <= hi {
                                        map.insert(cur, uni);
                                    }
                                }
                                cur += 1;
                            }
                            k += 1;
                        }
                        i = (k + 1).min(tokens.len());
                    } else if let Some(dst_start_hex) = strip_angle_hex(&tokens[i + 2]) {
                        if let Some(base_str) = decode_utf16be_hex(dst_start_hex) {
                            let mut chars: Vec<u32> = base_str.chars().map(|c| c as u32).collect();
                            if !chars.is_empty() {
                                for offset in 0..=(hi.saturating_sub(lo)).min(65536) {
                                    let mut cur_chars = chars.clone();
                                    if let Some(last) = cur_chars.last_mut() {
                                        *last += offset;
                                    }
                                    let s: String =
                                        cur_chars.into_iter().filter_map(char::from_u32).collect();
                                    if !s.is_empty() {
                                        map.insert(lo + offset, s);
                                    }
                                }
                            } else {
                                chars.clear();
                            }
                        }
                        i += 3;
                    } else {
                        i += 1;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }

    let is_two_byte = has_two_byte && !has_one_byte;
    (map, is_two_byte, codespace_ranges)
}

fn tokenize_cmap(src: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
        } else if b == b'%' {
            while i < n && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
        } else if b == b'<' && i + 1 < n && bytes[i + 1] == b'<' {
            tokens.push("<<".to_string());
            i += 2;
        } else if b == b'>' && i + 1 < n && bytes[i + 1] == b'>' {
            tokens.push(">>".to_string());
            i += 2;
        } else if b == b'<' {
            let start = i;
            i += 1;
            while i < n && bytes[i] != b'>' {
                i += 1;
            }
            if i < n {
                i += 1;
            }
            tokens.push(String::from_utf8_lossy(&bytes[start..i]).into_owned());
        } else if b == b'[' || b == b']' {
            tokens.push((b as char).to_string());
            i += 1;
        } else {
            let start = i;
            while i < n
                && !bytes[i].is_ascii_whitespace()
                && !matches!(bytes[i], b'<' | b'>' | b'[' | b']' | b'%')
            {
                i += 1;
            }
            if i == start {
                i += 1;
            }
            tokens.push(String::from_utf8_lossy(&bytes[start..i]).into_owned());
        }
    }
    tokens
}

fn strip_angle_hex(tok: &str) -> Option<&str> {
    tok.strip_prefix('<')?.strip_suffix('>')
}

fn parse_hex_u32(hex: &str) -> Option<u32> {
    let clean: String = hex.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if clean.is_empty() || clean.len() > 8 {
        return None;
    }
    u32::from_str_radix(&clean, 16).ok()
}

fn decode_utf16be_hex(hex: &str) -> Option<String> {
    let clean: String = hex.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if clean.is_empty() {
        return None;
    }
    if clean.len() == 2 {
        let b = u8::from_str_radix(&clean, 16).ok()?;
        return Some((b as char).to_string());
    }
    if clean.len() % 4 != 0 {
        let v = u32::from_str_radix(&clean, 16).ok()?;
        return char::from_u32(v).map(|c| c.to_string());
    }
    let mut units = Vec::with_capacity(clean.len() / 4);
    let mut idx = 0;
    while idx + 4 <= clean.len() {
        let u = u16::from_str_radix(&clean[idx..idx + 4], 16).ok()?;
        units.push(u);
        idx += 4;
    }
    Some(String::from_utf16_lossy(&units))
}

fn glyph_name_to_unicode(gname: &str) -> Option<String> {
    if let Some(hex) = gname
        .strip_prefix("uni")
        .or_else(|| gname.strip_prefix("u"))
    {
        if (4..=6).contains(&hex.len()) && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            if let Ok(cp) = u32::from_str_radix(hex, 16) {
                return char::from_u32(cp).map(|c| c.to_string());
            }
        }
    }
    // Adobe Hebrew glyph names afii57664 (א) .. afii57690 (ת)
    if let Some(num_str) = gname.strip_prefix("afii") {
        if let Ok(num) = num_str.parse::<u32>() {
            if (57664..=57690).contains(&num) {
                if let Some(ch) = char::from_u32(0x05D0 + (num - 57664)) {
                    return Some(ch.to_string());
                }
            }
        }
    }
    let ch = match gname {
        "space" => ' ',
        "zero" => '0',
        "one" => '1',
        "two" => '2',
        "three" => '3',
        "four" => '4',
        "five" => '5',
        "six" => '6',
        "seven" => '7',
        "eight" => '8',
        "nine" => '9',
        "colon" => ':',
        "semicolon" => ';',
        "period" => '.',
        "comma" => ',',
        "hyphen" | "minus" => '-',
        "slash" => '/',
        "parenleft" => '(',
        "parenright" => ')',
        "quotedbl" => '"',
        "quotesingle" => '\'',
        "alef" | "alefhebrew" => 'א',
        "bet" | "bethebrew" => 'ב',
        "gimel" | "gimelhebrew" => 'ג',
        "dalet" | "dalethebrew" => 'ד',
        "he" | "hehebrew" => 'ה',
        "vav" | "vavhebrew" => 'ו',
        "zayin" | "zayinhebrew" => 'ז',
        "het" | "hethebrew" => 'ח',
        "tet" | "tethebrew" => 'ט',
        "yod" | "yodhebrew" => 'י',
        "finalkaf" | "finalkafhebrew" => 'ך',
        "kaf" | "kafhebrew" => 'כ',
        "lamed" | "lamedhebrew" => 'ל',
        "finalmem" | "finalmemhebrew" => 'ם',
        "mem" | "memhebrew" => 'מ',
        "finalnun" | "finalnunhebrew" => 'ן',
        "nun" | "nunhebrew" => 'נ',
        "samekh" | "samekhhebrew" => 'ס',
        "ayin" | "ayinhebrew" => 'ע',
        "finalpe" | "finalpehebrew" => 'ף',
        "pe" | "pehebrew" => 'פ',
        "finaltsadi" | "finaltsadihebrew" => 'ץ',
        "tsadi" | "tsadihebrew" => 'צ',
        "qof" | "qofhebrew" => 'ק',
        "resh" | "reshhebrew" => 'ר',
        "shin" | "shinhebrew" => 'ש',
        "tav" | "tavhebrew" => 'ת',
        "geresh" | "gereshhebrew" => '׳',
        "gershayim" | "gershayimhebrew" => '״',
        other if other.len() == 1 => other.chars().next()?,
        _ => return None,
    };
    Some(ch.to_string())
}

fn decode_dos862_byte(b: u8) -> char {
    match b {
        0x00..=0x7F => b as char,
        0x80..=0x9A => char::from_u32(0x05D0 + (b - 0x80) as u32).unwrap_or('?'),
        0x9E | 0xF1 => '±',
        0xF8 => '°',
        0xFD => '²',
        _ => b as char,
    }
}

fn decode_win1255_byte(b: u8) -> char {
    match b {
        0x20..=0x7E => b as char,
        0x96 => '–',
        0x97 => '—',
        0xA4 => '₪',
        0xAA => '×',
        0xBA => '÷',
        0xB0 => '°',
        0xB1 => '±',
        0xB2 => '²',
        0xB3 => '³',
        0xC0..=0xD6 => char::from_u32(0x05B0 + (b - 0xC0) as u32).unwrap_or(' '),
        0xD7 => '׳',
        0xD8 => '״',
        0xE0..=0xFA => char::from_u32(0x05D0 + (b - 0xE0) as u32).unwrap_or('?'),
        _ => b as char,
    }
}

// ---------------------------------------------------------------------------
// Single Page Graphics State & Content Stream Interpreter
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct GraphicsState {
    ctm: Matrix2d,
    clip_bbox: Option<[f64; 4]>,
    stroke_color: ColorRgba,
    fill_color: ColorRgba,
    stroke_alpha: f64,
    fill_alpha: f64,
    line_width: f64,
    line_cap: LineCap,
    line_join: LineJoin,
    dash_array: Vec<f64>,
    dash_phase: f64,
}

impl Default for GraphicsState {
    fn default() -> Self {
        Self {
            ctm: Matrix2d::identity(),
            clip_bbox: None,
            stroke_color: ColorRgba::BLACK,
            fill_color: ColorRgba::BLACK,
            stroke_alpha: 1.0,
            fill_alpha: 1.0,
            line_width: 1.0,
            line_cap: LineCap::Butt,
            line_join: LineJoin::Miter,
            dash_array: Vec::new(),
            dash_phase: 0.0,
        }
    }
}

impl GraphicsState {
    fn to_stroke_style(&self) -> StrokeStyle {
        let scale = self.ctm.uniform_scale().max(1e-6);
        let width_pt = (self.line_width * scale).max(0.05);
        let mut color = self.stroke_color;
        color.a = (self.stroke_alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        StrokeStyle {
            color,
            line_width_pt: width_pt,
            line_width_mm: pt_to_mm(width_pt),
            line_cap: self.line_cap,
            line_join: self.line_join,
            dash_array_pt: self.dash_array.iter().map(|d| d * scale).collect(),
            dash_phase_pt: self.dash_phase * scale,
        }
    }

    fn effective_fill_color(&self) -> ColorRgba {
        let mut c = self.fill_color;
        c.a = (self.fill_alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        c
    }
}

#[derive(Debug, Clone)]
struct TextState {
    in_text_object: bool,
    tm: Matrix2d,
    tlm: Matrix2d,
    font_key: String,
    font_size: f64,
    char_space: f64,
    word_space: f64,
    horiz_scale_pct: f64,
    leading: f64,
    text_rise: f64,
}

impl Default for TextState {
    fn default() -> Self {
        Self {
            in_text_object: false,
            tm: Matrix2d::identity(),
            tlm: Matrix2d::identity(),
            font_key: String::new(),
            font_size: 10.0,
            char_space: 0.0,
            word_space: 0.0,
            horiz_scale_pct: 100.0,
            leading: 12.0,
            text_rise: 0.0,
        }
    }
}

struct StreamInterpreter<'a> {
    doc: &'a Document,
    doc_ocgs: &'a DocOcgMap,
    sheet_name: String,
    state: GraphicsState,
    state_stack: Vec<GraphicsState>,
    active_layer: Option<String>,
    mc_layer_stack: Vec<Option<String>>,
    text_state: TextState,

    // Active path builder (coordinates already CTM-transformed into page points)
    subpaths: Vec<RawSubpath>,
    cur_segments: Vec<RawSegment>,
    subpath_start: Option<Point2>,
    cur_pt: Option<Point2>,
    pending_clip: bool,

    // Outputs
    painted_paths: Vec<RawPaintedPath>,
    text_runs: Vec<RawTextRun>,
    discovered_layers: Vec<String>,
    active_xobjects: BTreeSet<ObjectId>,
    report: &'a mut FileReport,
}

impl<'a> StreamInterpreter<'a> {
    fn new(
        doc: &'a Document,
        doc_ocgs: &'a DocOcgMap,
        sheet_name: String,
        report: &'a mut FileReport,
    ) -> Self {
        Self {
            doc,
            doc_ocgs,
            sheet_name,
            state: GraphicsState::default(),
            state_stack: Vec::new(),
            active_layer: None,
            mc_layer_stack: Vec::new(),
            text_state: TextState::default(),
            subpaths: Vec::new(),
            cur_segments: Vec::new(),
            subpath_start: None,
            cur_pt: None,
            pending_clip: false,
            painted_paths: Vec::new(),
            text_runs: Vec::new(),
            discovered_layers: Vec::new(),
            active_xobjects: BTreeSet::new(),
            report,
        }
    }

    fn note_layer(&mut self, name: &str) {
        if !self.discovered_layers.iter().any(|l| l == name) {
            self.discovered_layers.push(name.to_string());
        }
    }

    fn flush_open_subpath(&mut self, closed: bool) {
        if closed {
            if let (Some(cur), Some(start)) = (self.cur_pt, self.subpath_start) {
                if cur.distance_to(start) > 1e-5 {
                    self.cur_segments.push(RawSegment::Line(cur, start));
                }
                self.cur_pt = Some(start);
            }
        }
        if !self.cur_segments.is_empty() {
            self.subpaths.push(RawSubpath {
                segments: std::mem::take(&mut self.cur_segments),
                closed,
            });
        }
    }

    fn clear_current_path(&mut self) {
        self.subpaths.clear();
        self.cur_segments.clear();
        self.subpath_start = None;
        self.cur_pt = None;
        self.pending_clip = false;
    }

    fn paint_current_path(
        &mut self,
        do_stroke: bool,
        do_fill: bool,
        even_odd: bool,
        close_first: bool,
    ) {
        self.flush_open_subpath(close_first);
        if !self.subpaths.is_empty() && (do_stroke || do_fill) {
            let mut subpaths = std::mem::take(&mut self.subpaths);
            if let Some(clip) = self.state.clip_bbox {
                subpaths = clip_subpaths_to_bbox(subpaths, clip);
            }
            if !subpaths.is_empty() {
                self.painted_paths.push(RawPaintedPath {
                    subpaths,
                    stroke: if do_stroke {
                        Some(self.state.to_stroke_style())
                    } else {
                        None
                    },
                    fill: if do_fill {
                        Some(self.state.effective_fill_color())
                    } else {
                        None
                    },
                    even_odd_fill: even_odd,
                    layer: self.active_layer.clone(),
                });
            }
        }
        self.clear_current_path();
    }

    fn execute_content_bytes(
        &mut self,
        content_bytes: &[u8],
        resources: &ScopeResources,
        depth: usize,
    ) -> Result<(), PdfCadError> {
        if depth > 64 {
            self.report.warnings.push(
                "Maximum Form XObject nesting depth (64) exceeded; content truncated".to_string(),
            );
            return Ok(());
        }
        if content_bytes.is_empty() {
            return Ok(());
        }
        let content = Content::decode(content_bytes)
            .map_err(|e| PdfCadError::PdfParse(format!("Content stream decode error: {e}")))?;

        for op in &content.operations {
            let args = &op.operands;
            match op.operator.as_str() {
                // Graphics State Stack & CTM
                "q" => self.state_stack.push(self.state.clone()),
                "Q" => {
                    if let Some(prev) = self.state_stack.pop() {
                        self.state = prev;
                    }
                }
                "cm" => {
                    if let Some(m) = operands_to_matrix(args) {
                        self.state.ctm = self.state.ctm.pre_concat(m);
                    }
                }
                "w" => {
                    if let Some(lw) = args.first().and_then(obj_as_f64) {
                        self.state.line_width = lw.max(0.0);
                    }
                }
                "J" => {
                    if let Some(c) = args.first().and_then(obj_as_i64) {
                        self.state.line_cap = LineCap::from_pdf_code(c);
                    }
                }
                "j" => {
                    if let Some(c) = args.first().and_then(obj_as_i64) {
                        self.state.line_join = LineJoin::from_pdf_code(c);
                    }
                }
                "d" => {
                    if args.len() >= 2 {
                        if let (Some(arr), Some(phase)) =
                            (resolve_array(self.doc, &args[0]), obj_as_f64(&args[1]))
                        {
                            self.state.dash_array = arr.iter().filter_map(obj_as_f64).collect();
                            self.state.dash_phase = phase;
                        }
                    }
                }
                "gs" => {
                    if let Some(name) = args.first().and_then(|o| obj_as_name(self.doc, o)) {
                        if let Some(gs) = resources.ext_gstates.get(&name) {
                            if let Some(lw) = gs.line_width {
                                self.state.line_width = lw;
                            }
                            if let Some(lc) = gs.line_cap {
                                self.state.line_cap = lc;
                            }
                            if let Some(lj) = gs.line_join {
                                self.state.line_join = lj;
                            }
                            if let Some((ref d_arr, phase)) = gs.dash {
                                self.state.dash_array = d_arr.clone();
                                self.state.dash_phase = phase;
                            }
                            if let Some(ca) = gs.stroke_alpha {
                                self.state.stroke_alpha = ca;
                            }
                            if let Some(ca) = gs.fill_alpha {
                                self.state.fill_alpha = ca;
                            }
                        }
                    }
                }

                // Colors
                "G" => {
                    if let Some(g) = args.first().and_then(obj_as_f64) {
                        self.state.stroke_color = ColorRgba::from_rgb_f64(g, g, g, 1.0);
                    }
                }
                "g" => {
                    if let Some(g) = args.first().and_then(obj_as_f64) {
                        self.state.fill_color = ColorRgba::from_rgb_f64(g, g, g, 1.0);
                    }
                }
                "RG" => {
                    if args.len() >= 3 {
                        if let (Some(r), Some(g), Some(b)) = (
                            obj_as_f64(&args[0]),
                            obj_as_f64(&args[1]),
                            obj_as_f64(&args[2]),
                        ) {
                            self.state.stroke_color = ColorRgba::from_rgb_f64(r, g, b, 1.0);
                        }
                    }
                }
                "rg" => {
                    if args.len() >= 3 {
                        if let (Some(r), Some(g), Some(b)) = (
                            obj_as_f64(&args[0]),
                            obj_as_f64(&args[1]),
                            obj_as_f64(&args[2]),
                        ) {
                            self.state.fill_color = ColorRgba::from_rgb_f64(r, g, b, 1.0);
                        }
                    }
                }
                "K" => {
                    if args.len() >= 4 {
                        if let (Some(c), Some(m), Some(y), Some(k)) = (
                            obj_as_f64(&args[0]),
                            obj_as_f64(&args[1]),
                            obj_as_f64(&args[2]),
                            obj_as_f64(&args[3]),
                        ) {
                            self.state.stroke_color = ColorRgba::from_cmyk_f64(c, m, y, k, 1.0);
                        }
                    }
                }
                "k" => {
                    if args.len() >= 4 {
                        if let (Some(c), Some(m), Some(y), Some(k)) = (
                            obj_as_f64(&args[0]),
                            obj_as_f64(&args[1]),
                            obj_as_f64(&args[2]),
                            obj_as_f64(&args[3]),
                        ) {
                            self.state.fill_color = ColorRgba::from_cmyk_f64(c, m, y, k, 1.0);
                        }
                    }
                }
                "SC" | "SCN" => {
                    if let Some(col) = parse_generic_color_operands(args) {
                        self.state.stroke_color = col;
                    }
                }
                "sc" | "scn" => {
                    if let Some(col) = parse_generic_color_operands(args) {
                        self.state.fill_color = col;
                    }
                }

                // Optional Content Group / Marked Content (`BMC`, `BDC`, `EMC`)
                "BMC" => {
                    self.mc_layer_stack.push(self.active_layer.clone());
                }
                "BDC" => {
                    self.mc_layer_stack.push(self.active_layer.clone());
                    if args.len() >= 2 {
                        let tag = obj_as_name(self.doc, &args[0]).unwrap_or_default();
                        if tag == "OC" {
                            if let Some(prop_key) = obj_as_name(self.doc, &args[1]) {
                                if let Some(layer_name) = resources.oc_properties.get(&prop_key) {
                                    self.note_layer(layer_name);
                                    self.active_layer = Some(layer_name.clone());
                                }
                            } else if let Some(inline_dict) = resolve_dict(self.doc, &args[1]) {
                                if let Some(layer_name) = extract_ocg_name(self.doc, inline_dict) {
                                    self.note_layer(&layer_name);
                                    self.active_layer = Some(layer_name);
                                }
                            }
                        }
                    }
                }
                "EMC" => {
                    if let Some(prev_layer) = self.mc_layer_stack.pop() {
                        self.active_layer = prev_layer;
                    }
                }

                // Path Construction
                "m" => {
                    if let Some(pt) = operands_to_point(args) {
                        self.flush_open_subpath(false);
                        let tp = self.state.ctm.transform_point(pt);
                        self.subpath_start = Some(tp);
                        self.cur_pt = Some(tp);
                    }
                }
                "l" => {
                    if let Some(pt) = operands_to_point(args) {
                        let tp = self.state.ctm.transform_point(pt);
                        if let Some(prev) = self.cur_pt {
                            self.cur_segments.push(RawSegment::Line(prev, tp));
                        } else {
                            self.subpath_start = Some(tp);
                        }
                        self.cur_pt = Some(tp);
                    }
                }
                "c" => {
                    if args.len() >= 6 {
                        if let (Some(p1), Some(p2), Some(p3)) = (
                            operands_to_point(&args[0..2]),
                            operands_to_point(&args[2..4]),
                            operands_to_point(&args[4..6]),
                        ) {
                            let tp1 = self.state.ctm.transform_point(p1);
                            let tp2 = self.state.ctm.transform_point(p2);
                            let tp3 = self.state.ctm.transform_point(p3);
                            let p0 = self.cur_pt.unwrap_or(tp1);
                            self.cur_segments.push(RawSegment::Cubic(p0, tp1, tp2, tp3));
                            self.cur_pt = Some(tp3);
                        }
                    }
                }
                "v" => {
                    if args.len() >= 4 {
                        if let (Some(p2), Some(p3)) = (
                            operands_to_point(&args[0..2]),
                            operands_to_point(&args[2..4]),
                        ) {
                            let tp2 = self.state.ctm.transform_point(p2);
                            let tp3 = self.state.ctm.transform_point(p3);
                            let p0 = self.cur_pt.unwrap_or(tp2);
                            self.cur_segments.push(RawSegment::Cubic(p0, p0, tp2, tp3));
                            self.cur_pt = Some(tp3);
                        }
                    }
                }
                "y" => {
                    if args.len() >= 4 {
                        if let (Some(p1), Some(p3)) = (
                            operands_to_point(&args[0..2]),
                            operands_to_point(&args[2..4]),
                        ) {
                            let tp1 = self.state.ctm.transform_point(p1);
                            let tp3 = self.state.ctm.transform_point(p3);
                            let p0 = self.cur_pt.unwrap_or(tp1);
                            self.cur_segments.push(RawSegment::Cubic(p0, tp1, tp3, tp3));
                            self.cur_pt = Some(tp3);
                        }
                    }
                }
                "h" => {
                    self.flush_open_subpath(true);
                }
                "re" => {
                    if args.len() >= 4 {
                        if let (Some(x), Some(y), Some(w), Some(h)) = (
                            obj_as_f64(&args[0]),
                            obj_as_f64(&args[1]),
                            obj_as_f64(&args[2]),
                            obj_as_f64(&args[3]),
                        ) {
                            self.flush_open_subpath(false);
                            let c0 = self.state.ctm.transform_point(Point2::new(x, y));
                            let c1 = self.state.ctm.transform_point(Point2::new(x + w, y));
                            let c2 = self.state.ctm.transform_point(Point2::new(x + w, y + h));
                            let c3 = self.state.ctm.transform_point(Point2::new(x, y + h));
                            self.subpaths.push(RawSubpath {
                                segments: vec![
                                    RawSegment::Line(c0, c1),
                                    RawSegment::Line(c1, c2),
                                    RawSegment::Line(c2, c3),
                                    RawSegment::Line(c3, c0),
                                ],
                                closed: true,
                            });
                            self.subpath_start = Some(c0);
                            self.cur_pt = Some(c0);
                        }
                    }
                }

                // Clipping & Path Painting
                "W" | "W*" => {
                    self.pending_clip = true;
                }
                "n" => {
                    self.clear_current_path();
                }
                "S" => self.paint_current_path(true, false, false, false),
                "s" => self.paint_current_path(true, false, false, true),
                "f" | "F" => self.paint_current_path(false, true, false, false),
                "f*" => self.paint_current_path(false, true, true, false),
                "B" => self.paint_current_path(true, true, false, false),
                "B*" => self.paint_current_path(true, true, true, false),
                "b" => self.paint_current_path(true, true, false, true),
                "b*" => self.paint_current_path(true, true, true, true),

                // XObject Invocation (`Do`)
                "Do" => {
                    if let Some(xname) = args.first().and_then(|o| obj_as_name(self.doc, o)) {
                        if let Some(&xid) = resources.xobjects.get(&xname) {
                            if let Some(xstream) = resolve_stream(self.doc, &Object::Reference(xid))
                            {
                                let subtype = xstream
                                    .dict
                                    .get(b"Subtype")
                                    .ok()
                                    .and_then(|o| obj_as_name(self.doc, o))
                                    .unwrap_or_default();
                                if subtype == "Form" {
                                    if !self.active_xobjects.insert(xid) {
                                        self.report.warnings.push(format!(
                                            "Circular Form XObject reference detected for {xname} ({}:{})",
                                            xid.0, xid.1
                                        ));
                                        continue;
                                    }
                                    self.state_stack.push(self.state.clone());
                                    if let Ok(m_obj) = xstream.dict.get(b"Matrix") {
                                        if let Some(arr) = resolve_array(self.doc, m_obj) {
                                            if let Some(m) = operands_to_matrix(arr) {
                                                self.state.ctm = self.state.ctm.pre_concat(m);
                                            }
                                        }
                                    }
                                    if let Ok(bbox_obj) = xstream.dict.get(b"BBox") {
                                        if let Some(arr) = resolve_array(self.doc, bbox_obj) {
                                            if arr.len() >= 4 {
                                                if let (Some(x0), Some(y0), Some(x1), Some(y1)) = (
                                                    obj_as_f64(&arr[0]),
                                                    obj_as_f64(&arr[1]),
                                                    obj_as_f64(&arr[2]),
                                                    obj_as_f64(&arr[3]),
                                                ) {
                                                    let corners = [
                                                        self.state
                                                            .ctm
                                                            .transform_point(Point2::new(x0, y0)),
                                                        self.state
                                                            .ctm
                                                            .transform_point(Point2::new(x1, y0)),
                                                        self.state
                                                            .ctm
                                                            .transform_point(Point2::new(x1, y1)),
                                                        self.state
                                                            .ctm
                                                            .transform_point(Point2::new(x0, y1)),
                                                    ];
                                                    let min_x = corners
                                                        .iter()
                                                        .map(|p| p.x)
                                                        .fold(f64::INFINITY, f64::min);
                                                    let min_y = corners
                                                        .iter()
                                                        .map(|p| p.y)
                                                        .fold(f64::INFINITY, f64::min);
                                                    let max_x = corners
                                                        .iter()
                                                        .map(|p| p.x)
                                                        .fold(f64::NEG_INFINITY, f64::max);
                                                    let max_y = corners
                                                        .iter()
                                                        .map(|p| p.y)
                                                        .fold(f64::NEG_INFINITY, f64::max);
                                                    let form_clip = [min_x, min_y, max_x, max_y];
                                                    self.state.clip_bbox =
                                                        Some(match self.state.clip_bbox {
                                                            Some(prev) => [
                                                                prev[0].max(form_clip[0]),
                                                                prev[1].max(form_clip[1]),
                                                                prev[2].min(form_clip[2]),
                                                                prev[3].min(form_clip[3]),
                                                            ],
                                                            None => form_clip,
                                                        });
                                                }
                                            }
                                        }
                                    }
                                    let form_res = xstream
                                        .dict
                                        .get(b"Resources")
                                        .ok()
                                        .and_then(|o| resolve_dict(self.doc, o))
                                        .map(|d| {
                                            parse_scope_resources(
                                                self.doc,
                                                d,
                                                self.doc_ocgs,
                                                Some(resources),
                                            )
                                        })
                                        .unwrap_or_else(|| resources.clone());
                                    let exec_res = match decompress_pdf_stream_with_doc(
                                        self.doc, xstream,
                                    ) {
                                        Ok(bytes) => {
                                            self.execute_content_bytes(&bytes, &form_res, depth + 1)
                                        }
                                        Err(err) => {
                                            self.report.counts.lost += 1;
                                            self.report.warnings.push(format!(
                                                    "Failed to decompress Form XObject {xname} ({}:{}): {err}",
                                                    xid.0, xid.1
                                                ));
                                            self.report.items.push(ReportItem {
                                                    status: ReportStatus::Lost,
                                                    handle: format!("{}:{}", xid.0, xid.1),
                                                    entity_type: "XObject/Form".to_string(),
                                                    sheet: self.sheet_name.clone(),
                                                    message_he: format!(
                                                        "כשל בפריסת Form XObject ({xname}): {err}"
                                                    ),
                                                    message_en: format!(
                                                        "Failed to decompress Form XObject ({xname}): {err}"
                                                    ),
                                                });
                                            Ok(())
                                        }
                                    };
                                    if let Some(prev) = self.state_stack.pop() {
                                        self.state = prev;
                                    }
                                    self.active_xobjects.remove(&xid);
                                    exec_res?;
                                } else if subtype == "Image" {
                                    self.report.counts.kept_opaque += 1;
                                    self.report.items.push(ReportItem {
                                        status: ReportStatus::KeptOpaque,
                                        handle: format!("{}:{}", xid.0, xid.1),
                                        entity_type: "XObject/Image".to_string(),
                                        sheet: self.sheet_name.clone(),
                                        message_he: format!(
                                            "תמונת רסטר מוטבעת ({xname}) נשמרה ללא המרה לווקטור"
                                        ),
                                        message_en: format!(
                                            "Embedded raster image ({xname}) noted without vectorization"
                                        ),
                                    });
                                }
                            }
                        }
                    }
                }

                // Text Object (`BT`..`ET`)
                "BT" => {
                    self.text_state.in_text_object = true;
                    self.text_state.tm = Matrix2d::identity();
                    self.text_state.tlm = Matrix2d::identity();
                }
                "ET" => {
                    self.text_state.in_text_object = false;
                }
                "Tf" => {
                    if args.len() >= 2 {
                        if let Some(fname) = obj_as_name(self.doc, &args[0]) {
                            self.text_state.font_key = fname;
                        }
                        if let Some(sz) = obj_as_f64(&args[1]) {
                            self.text_state.font_size = sz;
                        }
                    }
                }
                "Tc" => {
                    if let Some(v) = args.first().and_then(obj_as_f64) {
                        self.text_state.char_space = v;
                    }
                }
                "Tw" => {
                    if let Some(v) = args.first().and_then(obj_as_f64) {
                        self.text_state.word_space = v;
                    }
                }
                "Tz" => {
                    if let Some(v) = args.first().and_then(obj_as_f64) {
                        self.text_state.horiz_scale_pct = v;
                    }
                }
                "TL" => {
                    if let Some(v) = args.first().and_then(obj_as_f64) {
                        self.text_state.leading = v;
                    }
                }
                "Ts" => {
                    if let Some(v) = args.first().and_then(obj_as_f64) {
                        self.text_state.text_rise = v;
                    }
                }
                "Tm" => {
                    if let Some(m) = operands_to_matrix(args) {
                        self.text_state.tm = m;
                        self.text_state.tlm = m;
                    }
                }
                "Td" => {
                    if let Some(pt) = operands_to_point(args) {
                        let t = Matrix2d::new(1.0, 0.0, 0.0, 1.0, pt.x, pt.y);
                        self.text_state.tlm = self.text_state.tlm.pre_concat(t);
                        self.text_state.tm = self.text_state.tlm;
                    }
                }
                "TD" => {
                    if let Some(pt) = operands_to_point(args) {
                        self.text_state.leading = -pt.y;
                        let t = Matrix2d::new(1.0, 0.0, 0.0, 1.0, pt.x, pt.y);
                        self.text_state.tlm = self.text_state.tlm.pre_concat(t);
                        self.text_state.tm = self.text_state.tlm;
                    }
                }
                "T*" => {
                    let t = Matrix2d::new(1.0, 0.0, 0.0, 1.0, 0.0, -self.text_state.leading);
                    self.text_state.tlm = self.text_state.tlm.pre_concat(t);
                    self.text_state.tm = self.text_state.tlm;
                }
                "Tj" => {
                    if let Some(bytes) = args.first().and_then(|o| obj_as_bytes(self.doc, o)) {
                        self.show_text_elements(&[TjElem::Bytes(bytes)], resources);
                    }
                }
                "'" => {
                    let t = Matrix2d::new(1.0, 0.0, 0.0, 1.0, 0.0, -self.text_state.leading);
                    self.text_state.tlm = self.text_state.tlm.pre_concat(t);
                    self.text_state.tm = self.text_state.tlm;
                    if let Some(bytes) = args.first().and_then(|o| obj_as_bytes(self.doc, o)) {
                        self.show_text_elements(&[TjElem::Bytes(bytes)], resources);
                    }
                }
                "\"" => {
                    if args.len() >= 3 {
                        if let Some(tw) = obj_as_f64(&args[0]) {
                            self.text_state.word_space = tw;
                        }
                        if let Some(tc) = obj_as_f64(&args[1]) {
                            self.text_state.char_space = tc;
                        }
                        let t = Matrix2d::new(1.0, 0.0, 0.0, 1.0, 0.0, -self.text_state.leading);
                        self.text_state.tlm = self.text_state.tlm.pre_concat(t);
                        self.text_state.tm = self.text_state.tlm;
                        if let Some(bytes) = obj_as_bytes(self.doc, &args[2]) {
                            self.show_text_elements(&[TjElem::Bytes(bytes)], resources);
                        }
                    }
                }
                "TJ" => {
                    if let Some(arr) = args.first().and_then(|o| resolve_array(self.doc, o)) {
                        let mut elems = Vec::with_capacity(arr.len());
                        for item in arr {
                            if let Some(bytes) = obj_as_bytes(self.doc, item) {
                                elems.push(TjElem::Bytes(bytes));
                            } else if let Some(adj) = obj_as_f64(item) {
                                elems.push(TjElem::Adjust(adj));
                            }
                        }
                        self.show_text_elements(&elems, resources);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn show_text_elements(&mut self, elems: &[TjElem], resources: &ScopeResources) {
        let default_font = ParsedPdfFont::default();
        let font = resources
            .fonts
            .get(&self.text_state.font_key)
            .unwrap_or(&default_font);

        let th = self.text_state.horiz_scale_pct / 100.0;
        let tfs = self.text_state.font_size;

        // Track positioned glyph characters: `(page_pos, proj_x_along_baseline, width_pt, decoded_str)`
        let base_trm = self.state.ctm.pre_concat(self.text_state.tm);
        let rot = base_trm.rotation_rad();
        let ux = rot.cos();
        let uy = rot.sin();
        let eff_font_size_pt = (tfs * base_trm.uniform_scale()).abs().max(0.5);

        let mut glyph_records: Vec<(Point2, f64, f64, String)> = Vec::new();

        for elem in elems {
            match elem {
                TjElem::Adjust(adj) => {
                    let tx = -(adj / 1000.0) * tfs * th;
                    self.text_state.tm = self
                        .text_state
                        .tm
                        .pre_concat(Matrix2d::new(1.0, 0.0, 0.0, 1.0, tx, 0.0));
                }
                TjElem::Bytes(bytes) => {
                    for (code, decoded) in font.decode_bytes(bytes) {
                        let glyph_trm = self.state.ctm.pre_concat(self.text_state.tm);
                        let pos =
                            glyph_trm.transform_point(Point2::new(0.0, self.text_state.text_rise));
                        let proj_x = pos.x * ux + pos.y * uy;

                        let w_1000 = font.glyph_width_1000(code);
                        let is_space = decoded == " ";
                        let tx = ((w_1000 / 1000.0) * tfs
                            + self.text_state.char_space
                            + if is_space {
                                self.text_state.word_space
                            } else {
                                0.0
                            })
                            * th;
                        let width_pt = tx * glyph_trm.uniform_scale();

                        if !decoded.is_empty() {
                            glyph_records.push((pos, proj_x, width_pt, decoded));
                        }

                        self.text_state.tm = self
                            .text_state
                            .tm
                            .pre_concat(Matrix2d::new(1.0, 0.0, 0.0, 1.0, tx, 0.0));
                    }
                }
            }
        }

        if glyph_records.is_empty() {
            return;
        }

        let raw_text: String = glyph_records.iter().map(|g| g.3.as_str()).collect();
        if raw_text.trim().is_empty() {
            return;
        }
        let clean_raw = normalize_pdf_hebrew_text(&raw_text);

        let has_heb = contains_hebrew(&clean_raw);
        let logical_text = if has_heb {
            // Inspect consecutive Hebrew glyph baseline projections:
            // - Decreasing `proj_x` => stream order is ALREADY logical RTL (e.g., positioned via `TJ`).
            // - Increasing `proj_x` => stream order is visual LTR (legacy CAD reversed Hebrew), so convert!
            let mut rtl_steps = 0_i32;
            let mut ltr_steps = 0_i32;
            let mut prev_heb_proj: Option<f64> = None;
            for &(_, proj_x, _, ref s) in &glyph_records {
                if s.chars().any(is_hebrew_char) {
                    if let Some(prev) = prev_heb_proj {
                        if proj_x < prev - 0.05 {
                            rtl_steps += 1;
                        } else if proj_x > prev + 0.05 {
                            ltr_steps += 1;
                        }
                    }
                    prev_heb_proj = Some(proj_x);
                }
            }
            if ltr_steps > rtl_steps
                || (ltr_steps == 0 && rtl_steps == 0 && looks_visual_hebrew_pdf(&clean_raw))
            {
                visual_to_logical_rtl(&clean_raw)
            } else {
                clean_raw.clone()
            }
        } else {
            clean_raw.clone()
        };

        // Visual leftmost anchor & visual width along the baseline
        let min_rec = glyph_records
            .iter()
            .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
            .unwrap();
        let max_right = glyph_records
            .iter()
            .map(|g| g.1 + g.2.max(0.0))
            .fold(f64::NEG_INFINITY, f64::max);
        let visual_width_pt = (max_right - min_rec.1).max(0.0);
        if let Some(clip) = self.state.clip_bbox {
            let p = min_rec.0;
            if p.x < clip[0] - 1e-4
                || p.x > clip[2] + 1e-4
                || p.y < clip[1] - 1e-4
                || p.y > clip[3] + 1e-4
            {
                return;
            }
        }

        self.text_runs.push(RawTextRun {
            text: logical_text,
            raw_text,
            contains_hebrew: has_heb,
            position: min_rec.0,
            width_pt: visual_width_pt,
            font_size_pt: eff_font_size_pt,
            rotation_rad: rot,
            font_name: font.name.clone(),
            color: self.state.effective_fill_color(),
            layer: self.active_layer.clone(),
        });
    }
}

fn clip_segment_liang_barsky(a: Point2, b: Point2, clip: [f64; 4]) -> Option<(Point2, Point2)> {
    let [xmin, ymin, xmax, ymax] = clip;
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let mut t0 = 0.0_f64;
    let mut t1 = 1.0_f64;
    for (p, q) in [
        (-dx, a.x - xmin),
        (dx, xmax - a.x),
        (-dy, a.y - ymin),
        (dy, ymax - a.y),
    ] {
        if p.abs() <= 1e-12 {
            if q < -1e-6 {
                return None;
            }
        } else {
            let r = q / p;
            if p < 0.0 {
                if r > t1 {
                    return None;
                }
                if r > t0 {
                    t0 = r;
                }
            } else {
                if r < t0 {
                    return None;
                }
                if r < t1 {
                    t1 = r;
                }
            }
        }
    }
    Some((
        Point2::new(a.x + t0 * dx, a.y + t0 * dy),
        Point2::new(a.x + t1 * dx, a.y + t1 * dy),
    ))
}

fn clip_subpaths_to_bbox(subpaths: Vec<RawSubpath>, clip: [f64; 4]) -> Vec<RawSubpath> {
    let [xmin, ymin, xmax, ymax] = clip;
    let mut out = Vec::new();
    for sp in subpaths {
        let mut cur_segs = Vec::new();
        let mut all_inside = true;
        for seg in sp.segments {
            match seg {
                RawSegment::Line(a, b) => {
                    if let Some((ca, cb)) = clip_segment_liang_barsky(a, b, clip) {
                        if ca.distance_to(a) > 1e-6 || cb.distance_to(b) > 1e-6 {
                            all_inside = false;
                            if !cur_segs.is_empty() {
                                out.push(RawSubpath {
                                    segments: std::mem::take(&mut cur_segs),
                                    closed: false,
                                });
                            }
                            out.push(RawSubpath {
                                segments: vec![RawSegment::Line(ca, cb)],
                                closed: false,
                            });
                        } else {
                            cur_segs.push(RawSegment::Line(a, b));
                        }
                    } else {
                        all_inside = false;
                        if !cur_segs.is_empty() {
                            out.push(RawSubpath {
                                segments: std::mem::take(&mut cur_segs),
                                closed: false,
                            });
                        }
                    }
                }
                RawSegment::Cubic(p0, p1, p2, p3) => {
                    let bx0 = p0.x.min(p1.x).min(p2.x).min(p3.x);
                    let by0 = p0.y.min(p1.y).min(p2.y).min(p3.y);
                    let bx1 = p0.x.max(p1.x).max(p2.x).max(p3.x);
                    let by1 = p0.y.max(p1.y).max(p2.y).max(p3.y);
                    if bx1 < xmin - 1e-6
                        || bx0 > xmax + 1e-6
                        || by1 < ymin - 1e-6
                        || by0 > ymax + 1e-6
                    {
                        all_inside = false;
                        if !cur_segs.is_empty() {
                            out.push(RawSubpath {
                                segments: std::mem::take(&mut cur_segs),
                                closed: false,
                            });
                        }
                    } else {
                        cur_segs.push(RawSegment::Cubic(p0, p1, p2, p3));
                    }
                }
            }
        }
        if !cur_segs.is_empty() {
            out.push(RawSubpath {
                segments: cur_segs,
                closed: sp.closed && all_inside,
            });
        }
    }
    out
}

fn normalize_pdf_hebrew_text(input: &str) -> String {
    let stripped: String = input
        .chars()
        .filter(|&c| {
            !matches!(
                c,
                '\u{200E}'
                    | '\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{FEFF}'
            )
        })
        .collect();
    if !stripped.contains("''") {
        return stripped;
    }
    let chars: Vec<char> = stripped.chars().collect();
    let mut out = String::with_capacity(stripped.len());
    let mut i = 0;
    while i < chars.len() {
        if i + 1 < chars.len() && chars[i] == '\'' && chars[i + 1] == '\'' {
            let prev_heb = i > 0 && is_hebrew_char(chars[i - 1]);
            let next_heb = i + 2 < chars.len() && is_hebrew_char(chars[i + 2]);
            if prev_heb || next_heb {
                out.push('"');
                i += 2;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn looks_visual_hebrew_pdf(s: &str) -> bool {
    const REVERSED: &[&str] = &[
        "ד\"ממ",
        "ד״ממ",
        "ק\"ממ",
        "ק״ממ",
        "מ\"נק",
        "מ״נק",
        "ר\"מ",
        "ר״מ",
        "המוק",
        "תמוק",
        "עקרק",
        "ףתרמ",
        "ןולס",
        "חבטמ",
        "בוטר",
        "רדח",
        "תספרמ",
        "םיתוריש",
        "החלקמ",
    ];
    const LOGICAL: &[&str] = &[
        "ממ\"ד",
        "ממ״ד",
        "ממ\"ק",
        "ממ״ק",
        "קנ\"מ",
        "קנ״מ",
        "מ\"ר",
        "מ״ר",
        "קומה",
        "קומת",
        "קרקע",
        "מרתף",
        "סלון",
        "מטבח",
        "רטוב",
        "חדר",
        "מרפסת",
        "שירותים",
        "מקלחת",
    ];
    let rev_hits = REVERSED.iter().filter(|w| s.contains(**w)).count();
    let fwd_hits = LOGICAL.iter().filter(|w| s.contains(**w)).count();
    if rev_hits > fwd_hits {
        return true;
    }
    if fwd_hits == 0 {
        for w in s.split(|c: char| !is_hebrew_char(c) && !matches!(c, '"' | '״' | '\'' | '׳')) {
            if w.contains('"') || w.contains('״') || w.contains('\'') || w.contains('׳') {
                continue;
            }
            let letters: Vec<char> = w.chars().filter(|&c| is_hebrew_char(c)).collect();
            if letters.len() >= 2 && matches!(letters[0], 'ך' | 'ם' | 'ן' | 'ף' | 'ץ') {
                return true;
            }
        }
    }
    false
}

enum TjElem {
    Bytes(Vec<u8>),
    Adjust(f64),
}

fn coalesce_adjacent_text_runs(runs: Vec<RawTextRun>) -> Vec<RawTextRun> {
    if runs.len() <= 1 {
        return runs;
    }

    // 1. Group runs sharing `(layer, font_size, rotation, baseline_y)` so that logical-order
    //    RTL Hebrew + embedded LTR number jumps (e.g. "מפלס" followed by "+3.20" to its left)
    //    are brought together before visual left-to-right gap splitting.
    let mut baselines: Vec<Vec<(f64, usize, RawTextRun)>> = Vec::new();
    for (stream_idx, run) in runs.into_iter().enumerate() {
        let ux = run.rotation_rad.cos();
        let uy = run.rotation_rad.sin();
        let proj_x = run.position.x * ux + run.position.y * uy;
        let base_y = run.position.x * (-uy) + run.position.y * ux;

        let target = baselines.iter_mut().find(|group| {
            let ref_r = &group[0].2;
            let ref_ux = ref_r.rotation_rad.cos();
            let ref_uy = ref_r.rotation_rad.sin();
            let ref_y = ref_r.position.x * (-ref_uy) + ref_r.position.y * ref_ux;
            let fs = ref_r.font_size_pt.max(run.font_size_pt);
            ref_r.layer == run.layer
                && (ref_r.font_size_pt - run.font_size_pt).abs() <= 0.35
                && (ref_r.rotation_rad - run.rotation_rad).abs() <= 0.03
                && (ref_y - base_y).abs() <= fs * 0.25
        });

        if let Some(group) = target {
            group.push((proj_x, stream_idx, run));
        } else {
            baselines.push(vec![(proj_x, stream_idx, run)]);
        }
    }

    // 2. Within each baseline group, sort left-to-right by visual `proj_x` and split into
    //    contiguous adjacent clusters wherever visual gap exceeds `max_gap`.
    let mut clusters: Vec<Vec<(f64, usize, RawTextRun)>> = Vec::new();
    for mut group in baselines {
        group.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut cur_cluster: Vec<(f64, usize, RawTextRun)> = Vec::new();
        let mut cur_max_end = f64::NEG_INFINITY;

        for item in group {
            let (proj_x, _, ref run) = item;
            if let Some((_, _, ref prev)) = cur_cluster.last() {
                let fs = prev.font_size_pt.max(run.font_size_pt);
                let gap = proj_x - cur_max_end;
                let max_gap = if prev.contains_hebrew || run.contains_hebrew {
                    fs * 0.80
                } else {
                    fs * 0.55
                };
                if gap <= max_gap && gap >= -fs * 0.40 {
                    cur_max_end = cur_max_end.max(proj_x + run.width_pt.max(0.0));
                    cur_cluster.push(item);
                    continue;
                }
                clusters.push(std::mem::take(&mut cur_cluster));
            }
            cur_max_end = proj_x + run.width_pt.max(0.0);
            cur_cluster.push(item);
        }
        if !cur_cluster.is_empty() {
            clusters.push(cur_cluster);
        }
    }

    // Restore deterministic baseline ordering by earliest stream index.
    clusters.sort_by_key(|c| c.iter().map(|(_, idx, _)| *idx).min().unwrap_or(0));

    let mut out = Vec::with_capacity(clusters.len());
    for cluster in clusters {
        if cluster.len() == 1 {
            out.push(cluster.into_iter().next().unwrap().2);
            continue;
        }

        let rot = cluster[0].2.rotation_rad;
        let fs = cluster[0].2.font_size_pt;
        let any_hebrew = cluster.iter().any(|(_, _, r)| r.contains_hebrew);

        let mut stream_ordered: Vec<&(f64, usize, RawTextRun)> = cluster.iter().collect();
        stream_ordered.sort_by_key(|(_, idx, _)| *idx);
        let raw_concat: String = stream_ordered
            .iter()
            .map(|(_, _, r)| r.raw_text.as_str())
            .collect();

        let min_proj = cluster[0].0;
        let max_end = cluster
            .iter()
            .map(|(p, _, r)| p + r.width_pt.max(0.0))
            .fold(f64::NEG_INFINITY, f64::max);
        let leftmost_pos = cluster[0].2.position;
        let font_name = cluster[0].2.font_name.clone();
        let color = cluster[0].2.color;
        let layer = cluster[0].2.layer.clone();

        if !any_hebrew {
            let mut text = String::new();
            let mut prev_end = min_proj;
            for (i, (p, _, r)) in cluster.iter().enumerate() {
                if i > 0 {
                    let gap = p - prev_end;
                    if gap > fs * 0.18 && !text.ends_with(' ') && !r.text.starts_with(' ') {
                        text.push(' ');
                    }
                }
                text.push_str(&r.text);
                prev_end = prev_end.max(p + r.width_pt.max(0.0));
            }
            out.push(RawTextRun {
                text,
                raw_text: raw_concat,
                contains_hebrew: false,
                position: leftmost_pos,
                width_pt: (max_end - min_proj).max(0.0),
                font_size_pt: fs,
                rotation_rad: rot,
                font_name,
                color,
                layer,
            });
        } else {
            let mut visual = String::new();
            let mut prev_end = min_proj;
            for (i, (p, _, r)) in cluster.iter().enumerate() {
                let visual_piece: String = if r.contains_hebrew && r.text.chars().count() > 1 {
                    layout_bidi_visual_order(&r.text)
                        .into_iter()
                        .map(|(_, ch)| ch)
                        .collect()
                } else {
                    r.text.clone()
                };
                if i > 0 {
                    let gap = p - prev_end;
                    if gap > fs * 0.18 && !visual.ends_with(' ') && !visual_piece.starts_with(' ') {
                        visual.push(' ');
                    }
                }
                visual.push_str(&visual_piece);
                prev_end = prev_end.max(p + r.width_pt.max(0.0));
            }
            let logical = visual_to_logical_rtl(&visual);
            out.push(RawTextRun {
                text: logical,
                raw_text: raw_concat,
                contains_hebrew: true,
                position: leftmost_pos,
                width_pt: (max_end - min_proj).max(0.0),
                font_size_pt: fs,
                rotation_rad: rot,
                font_name,
                color,
                layer,
            });
        }
    }

    out
}

fn analyze_single_page(
    doc: &Document,
    page_num: u32,
    page_id: ObjectId,
    doc_ocgs: &DocOcgMap,
    recognize_cfg: &RecognizeConfig,
    report: &mut FileReport,
) -> Result<AnalyzedSheet, PdfCadError> {
    let page_dict = doc
        .get_object(page_id)
        .and_then(|o| o.as_dict())
        .map_err(|e| PdfCadError::PdfParse(format!("Missing page {page_num} dictionary: {e}")))?;

    let (x0, y0, x1, y1) = resolve_page_box(doc, page_dict).unwrap_or((0.0, 0.0, 841.89, 595.28));
    let width_pt = (x1 - x0).abs();
    let height_pt = (y1 - y0).abs();
    let width_mm = pt_to_mm(width_pt);
    let height_mm = pt_to_mm(height_pt);
    let detected_iso_size = detect_iso_sheet_size(width_mm, height_mm);

    let resources = resolve_inherited_resources(doc, page_dict)
        .map(|d| parse_scope_resources(doc, d, doc_ocgs, None))
        .unwrap_or_default();

    let content_bytes = collect_page_content_bytes(doc, page_dict)?;
    let sheet_name = format!("Page {page_num}");
    let mut interp = StreamInterpreter::new(doc, doc_ocgs, sheet_name, report);
    if x0.abs() > 1e-6 || y0.abs() > 1e-6 {
        interp.state.ctm = Matrix2d::new(1.0, 0.0, 0.0, 1.0, -x0, -y0);
    }
    interp.execute_content_bytes(&content_bytes, &resources, 0)?;

    let StreamInterpreter {
        painted_paths,
        text_runs: raw_text_runs,
        discovered_layers,
        ..
    } = interp;

    let text_runs = coalesce_adjacent_text_runs(raw_text_runs);
    let (entities, stats) = reconstruct_cad_entities(&painted_paths, &text_runs, recognize_cfg);

    report.counts.understood += entities.len();

    // Summarize OCG layers present on this sheet (combining document OCGs and BDC-referenced layers)
    let layers = summarize_sheet_layers(doc_ocgs, &discovered_layers, &entities);
    let scale_proposal = calibrate_sheet_scale(&entities, width_pt, height_pt);

    Ok(AnalyzedSheet {
        page_number: page_num,
        width_pt,
        height_pt,
        width_mm,
        height_mm,
        detected_iso_size,
        layers,
        entities,
        stats,
        scale_proposal,
    })
}

fn summarize_sheet_layers(
    doc_ocgs: &DocOcgMap,
    discovered: &[String],
    entities: &[crate::types::CadEntity],
) -> Vec<PdfLayerInfo> {
    let mut layer_names: Vec<(String, bool)> = doc_ocgs.ordered_names.clone();
    for name in discovered {
        if !layer_names.iter().any(|(n, _)| n == name) {
            layer_names.push((name.clone(), true));
        }
    }

    let mut infos = Vec::new();
    for (idx, (name, visible)) in layer_names.into_iter().enumerate() {
        let mut count = 0_usize;
        let mut first_color = ColorRgba::BLACK;
        let mut first_width_mm = 0.25;
        for ent in entities {
            if ent.layer() == Some(name.as_str()) {
                if count == 0 {
                    match ent {
                        crate::types::CadEntity::Line { style, .. }
                        | crate::types::CadEntity::Polyline { style, .. }
                        | crate::types::CadEntity::Arc { style, .. }
                        | crate::types::CadEntity::Circle { style, .. }
                        | crate::types::CadEntity::CubicBezier { style, .. }
                        | crate::types::CadEntity::Dimension { style, .. } => {
                            first_color = style.color;
                            first_width_mm = style.line_width_mm;
                        }
                        crate::types::CadEntity::Text { color, .. }
                        | crate::types::CadEntity::SpotElevation { color, .. } => {
                            first_color = *color;
                        }
                        crate::types::CadEntity::Hatch { fill_color, .. } => {
                            if let Some(c) = fill_color {
                                first_color = *c;
                            }
                        }
                    }
                }
                count += 1;
            }
        }
        infos.push(PdfLayerInfo {
            id: format!("ocg-{}", idx + 1),
            name,
            visible,
            entity_count: count,
            dominant_color: first_color,
            dominant_line_width_mm: first_width_mm,
        });
    }
    infos
}

// ---------------------------------------------------------------------------
// Low-Level PDF Object, Stream & String Resolution Helpers
// ---------------------------------------------------------------------------

pub fn decompress_pdf_stream(stream: &Stream) -> Result<Vec<u8>, PdfCadError> {
    decompress_pdf_stream_inner(None, stream)
}

/// Decompress a PDF stream while resolving indirect `/Filter` and `/DecodeParms` references
/// against `doc`. Supports full chained `/Filter [...]` pipelines and TIFF/PNG predictors.
pub fn decompress_pdf_stream_with_doc(
    doc: &Document,
    stream: &Stream,
) -> Result<Vec<u8>, PdfCadError> {
    decompress_pdf_stream_inner(Some(doc), stream)
}

#[derive(Debug, Clone, Default)]
struct DecodeParms {
    predictor: i64,
    colors: usize,
    bits_per_component: usize,
    columns: usize,
    early_change: i64,
}

impl DecodeParms {
    fn from_dict(dict: &Dictionary) -> Self {
        Self {
            predictor: dict
                .get(b"Predictor")
                .ok()
                .and_then(obj_as_i64)
                .unwrap_or(1),
            colors: dict
                .get(b"Colors")
                .ok()
                .and_then(obj_as_i64)
                .unwrap_or(1)
                .max(1) as usize,
            bits_per_component: dict
                .get(b"BitsPerComponent")
                .ok()
                .and_then(obj_as_i64)
                .unwrap_or(8)
                .max(1) as usize,
            columns: dict
                .get(b"Columns")
                .ok()
                .and_then(obj_as_i64)
                .unwrap_or(1)
                .max(1) as usize,
            early_change: dict
                .get(b"EarlyChange")
                .ok()
                .and_then(obj_as_i64)
                .unwrap_or(1)
                .clamp(0, 1),
        }
    }

    fn identity() -> Self {
        Self {
            predictor: 1,
            colors: 1,
            bits_per_component: 8,
            columns: 1,
            early_change: 1,
        }
    }
}

fn decompress_pdf_stream_inner(
    doc: Option<&Document>,
    stream: &Stream,
) -> Result<Vec<u8>, PdfCadError> {
    if !stream.dict.has(b"Filter") {
        return Ok(stream.content.clone());
    }

    let filter_obj = match (doc, stream.dict.get(b"Filter").ok()) {
        (Some(d), Some(o)) => resolve_obj(d, o),
        (None, Some(o)) => o,
        _ => return Ok(stream.content.clone()),
    };

    let filters: Vec<String> = match filter_obj {
        Object::Name(n) => vec![String::from_utf8_lossy(n).into_owned()],
        Object::Array(arr) => arr
            .iter()
            .filter_map(|item| {
                let resolved = match doc {
                    Some(d) => resolve_obj(d, item),
                    None => item,
                };
                match resolved {
                    Object::Name(n) => Some(String::from_utf8_lossy(n).into_owned()),
                    _ => None,
                }
            })
            .collect(),
        _ => Vec::new(),
    };

    if filters.is_empty() {
        return Ok(stream.content.clone());
    }

    let parms_obj = stream.dict.get(b"DecodeParms").ok().map(|o| match doc {
        Some(d) => resolve_obj(d, o),
        None => o,
    });

    let parms_list: Vec<DecodeParms> = match parms_obj {
        Some(Object::Dictionary(d)) => vec![DecodeParms::from_dict(d)],
        Some(Object::Array(arr)) => arr
            .iter()
            .map(|item| {
                let resolved = match doc {
                    Some(d) => resolve_obj(d, item),
                    None => item,
                };
                match resolved {
                    Object::Dictionary(d) => DecodeParms::from_dict(d),
                    _ => DecodeParms::identity(),
                }
            })
            .collect(),
        _ => Vec::new(),
    };

    let mut data = stream.content.clone();
    for (idx, filter) in filters.iter().enumerate() {
        let parms = parms_list
            .get(idx)
            .cloned()
            .unwrap_or_else(DecodeParms::identity);
        data = match filter.as_str() {
            "FlateDecode" | "Fl" => {
                let decoded = decode_flate(&data)?;
                apply_predictor(decoded, &parms)?
            }
            "LZWDecode" | "LZW" => {
                let decoded = decode_lzw(&data, parms.early_change)?;
                apply_predictor(decoded, &parms)?
            }
            "ASCII85Decode" | "A85" => decode_ascii85(&data)?,
            "ASCIIHexDecode" | "AHx" => decode_ascii_hex(&data)?,
            "RunLengthDecode" | "RL" => decode_run_length(&data)?,
            _ => {
                // Delegate any remaining filter (e.g. single-filter image streams) to lopdf,
                // never returning raw compressed bytes on failure.
                if filters.len() == 1 {
                    return stream.decompressed_content().map_err(|e| {
                        PdfCadError::PdfParse(format!(
                            "Unsupported or undecodable PDF filter '{filter}': {e}"
                        ))
                    });
                }
                return Err(PdfCadError::PdfParse(format!(
                    "Unsupported PDF filter '{filter}' in filter chain"
                )));
            }
        };
    }

    Ok(data)
}

fn decode_flate(input: &[u8]) -> Result<Vec<u8>, PdfCadError> {
    let mut out = Vec::new();
    let mut zlib = ZlibDecoder::new(input);
    if zlib.read_to_end(&mut out).is_ok() {
        return Ok(out);
    }
    out.clear();
    let mut raw_deflate = DeflateDecoder::new(input);
    if raw_deflate.read_to_end(&mut out).is_ok() {
        return Ok(out);
    }
    Err(PdfCadError::PdfParse(
        "Failed to decompress FlateDecode PDF stream".to_string(),
    ))
}

/// Clean-room MSB-first PDF `/LZWDecode` decoder (ISO 32000-1 §7.4.4.2).
fn decode_lzw(input: &[u8], early_change: i64) -> Result<Vec<u8>, PdfCadError> {
    const CLEAR_CODE: u32 = 256;
    const EOD_CODE: u32 = 257;

    let mut bit_pos: usize = 0;
    let total_bits = input.len() * 8;

    let read_bits = |pos: &mut usize, width: u32| -> Option<u32> {
        if *pos + (width as usize) > total_bits {
            return None;
        }
        let mut val: u32 = 0;
        for _ in 0..width {
            let byte = input[*pos / 8];
            let shift = 7 - (*pos % 8);
            val = (val << 1) | (((byte >> shift) & 1) as u32);
            *pos += 1;
        }
        Some(val)
    };

    let mut table: Vec<Vec<u8>> = (0..=255).map(|b| vec![b as u8]).collect();
    table.push(Vec::new()); // 256: CLEAR
    table.push(Vec::new()); // 257: EOD

    let mut code_width: u32 = 9;
    let mut prev_entry: Option<Vec<u8>> = None;
    let mut out = Vec::new();
    let early = early_change as usize;

    while let Some(code) = read_bits(&mut bit_pos, code_width) {
        if code == EOD_CODE {
            break;
        }
        if code == CLEAR_CODE {
            table.truncate(258);
            code_width = 9;
            prev_entry = None;
            continue;
        }

        let entry = if (code as usize) < table.len() {
            table[code as usize].clone()
        } else if (code as usize) == table.len() {
            match prev_entry {
                Some(ref prev) if !prev.is_empty() => {
                    let mut e = prev.clone();
                    e.push(prev[0]);
                    e
                }
                _ => {
                    return Err(PdfCadError::PdfParse(
                        "Invalid LZWDecode stream: missing previous entry".to_string(),
                    ));
                }
            }
        } else {
            return Err(PdfCadError::PdfParse(format!(
                "Invalid LZWDecode code {code} (table size {})",
                table.len()
            )));
        };

        out.extend_from_slice(&entry);

        if let Some(ref prev) = prev_entry {
            if table.len() < 4096 {
                let mut combined = prev.clone();
                combined.push(entry[0]);
                table.push(combined);
                let threshold = (1usize << code_width).saturating_sub(early);
                if table.len() >= threshold && code_width < 12 {
                    code_width += 1;
                }
            }
        }
        prev_entry = Some(entry);
    }

    Ok(out)
}

/// Clean-room PDF `/ASCII85Decode` decoder (ISO 32000-1 §7.4.3).
fn decode_ascii85(input: &[u8]) -> Result<Vec<u8>, PdfCadError> {
    let mut out = Vec::with_capacity(input.len());
    let mut group = [0_u32; 5];
    let mut count = 0usize;
    let mut i = 0usize;

    while i < input.len() {
        let b = input[i];
        i += 1;
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'~' {
            // End-of-data marker `~>`
            if i < input.len() && input[i] == b'>' {
                break;
            }
            return Err(PdfCadError::PdfParse(
                "Invalid ASCII85Decode stream: '~' not followed by '>'".to_string(),
            ));
        }
        if b == b'z' {
            if count != 0 {
                return Err(PdfCadError::PdfParse(
                    "Invalid ASCII85Decode stream: 'z' inside partial group".to_string(),
                ));
            }
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        if !(b'!'..=b'u').contains(&b) {
            return Err(PdfCadError::PdfParse(format!(
                "Invalid ASCII85Decode byte: 0x{b:02X}"
            )));
        }
        group[count] = (b - b'!') as u32;
        count += 1;
        if count == 5 {
            let val: u64 = (((group[0] as u64 * 85 + group[1] as u64) * 85 + group[2] as u64) * 85
                + group[3] as u64)
                * 85
                + group[4] as u64;
            if val > u32::MAX as u64 {
                return Err(PdfCadError::PdfParse(
                    "Invalid ASCII85Decode tuple overflow".to_string(),
                ));
            }
            out.extend_from_slice(&(val as u32).to_be_bytes());
            count = 0;
        }
    }

    if count > 0 {
        if count == 1 {
            return Err(PdfCadError::PdfParse(
                "Invalid ASCII85Decode stream: truncated single byte".to_string(),
            ));
        }
        for slot in &mut group[count..5] {
            *slot = 84;
        }
        let val: u64 = (((group[0] as u64 * 85 + group[1] as u64) * 85 + group[2] as u64) * 85
            + group[3] as u64)
            * 85
            + group[4] as u64;
        let bytes = (val.min(u32::MAX as u64) as u32).to_be_bytes();
        out.extend_from_slice(&bytes[..count - 1]);
    }

    Ok(out)
}

/// Clean-room PDF `/ASCIIHexDecode` decoder (ISO 32000-1 §7.4.2).
fn decode_ascii_hex(input: &[u8]) -> Result<Vec<u8>, PdfCadError> {
    let mut out = Vec::with_capacity(input.len() / 2);
    let mut high: Option<u8> = None;

    for &b in input {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'>' {
            break;
        }
        let nib = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => 10 + (b - b'a'),
            b'A'..=b'F' => 10 + (b - b'A'),
            _ => {
                return Err(PdfCadError::PdfParse(format!(
                    "Invalid ASCIIHexDecode byte: 0x{b:02X}"
                )));
            }
        };
        if let Some(h) = high.take() {
            out.push((h << 4) | nib);
        } else {
            high = Some(nib);
        }
    }
    if let Some(h) = high {
        out.push(h << 4);
    }
    Ok(out)
}

/// Clean-room PDF `/RunLengthDecode` decoder (ISO 32000-1 §7.4.5).
fn decode_run_length(input: &[u8]) -> Result<Vec<u8>, PdfCadError> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0usize;
    while i < input.len() {
        let len_byte = input[i];
        i += 1;
        if len_byte == 128 {
            break;
        } else if len_byte <= 127 {
            let count = (len_byte as usize) + 1;
            if i + count > input.len() {
                return Err(PdfCadError::PdfParse(
                    "Truncated RunLengthDecode literal run".to_string(),
                ));
            }
            out.extend_from_slice(&input[i..i + count]);
            i += count;
        } else {
            if i >= input.len() {
                return Err(PdfCadError::PdfParse(
                    "Truncated RunLengthDecode repeat run".to_string(),
                ));
            }
            let count = 257 - (len_byte as usize);
            let val = input[i];
            i += 1;
            out.resize(out.len() + count, val);
        }
    }
    Ok(out)
}

/// Post-decompression `/Predictor` decoding (ISO 32000-1 §7.4.4.4):
/// `1` = identity, `2` = TIFF horizontal differencing, `10..=15` = PNG row filters `0..=4`.
fn apply_predictor(data: Vec<u8>, parms: &DecodeParms) -> Result<Vec<u8>, PdfCadError> {
    match parms.predictor {
        1 => Ok(data),
        2 => decode_tiff_predictor_2(&data, parms.colors, parms.bits_per_component, parms.columns),
        10..=15 => {
            decode_png_predictor(&data, parms.colors, parms.bits_per_component, parms.columns)
        }
        other => Err(PdfCadError::PdfParse(format!(
            "Unsupported PDF stream /Predictor value: {other}"
        ))),
    }
}

fn decode_tiff_predictor_2(
    data: &[u8],
    colors: usize,
    bpc: usize,
    columns: usize,
) -> Result<Vec<u8>, PdfCadError> {
    let row_bits = columns * colors * bpc;
    let row_bytes = row_bits.div_ceil(8);
    if row_bytes == 0 || data.is_empty() {
        return Ok(data.to_vec());
    }
    let mut out = data.to_vec();
    match bpc {
        8 => {
            for row in out.chunks_mut(row_bytes) {
                for i in colors..row.len() {
                    row[i] = row[i].wrapping_add(row[i - colors]);
                }
            }
        }
        16 => {
            let stride = colors * 2;
            for row in out.chunks_mut(row_bytes) {
                let mut i = stride;
                while i + 1 < row.len() {
                    let prev = u16::from_be_bytes([row[i - stride], row[i - stride + 1]]);
                    let cur = u16::from_be_bytes([row[i], row[i + 1]]);
                    let sum = cur.wrapping_add(prev).to_be_bytes();
                    row[i] = sum[0];
                    row[i + 1] = sum[1];
                    i += 2;
                }
            }
        }
        1 | 2 | 4 => {
            // Bit-packed sub-byte TIFF Predictor 2: unpack MSB-first samples,
            // accumulate modulo 2^bpc per color channel, and repack MSB-first.
            let mask = (1u8 << bpc) - 1;
            let samples_per_row = columns * colors;
            for row in out.chunks_mut(row_bytes) {
                let mut samples = Vec::with_capacity(samples_per_row);
                for s in 0..samples_per_row {
                    let bit_offset = s * bpc;
                    let byte_idx = bit_offset / 8;
                    if byte_idx >= row.len() {
                        break;
                    }
                    let shift = 8 - bpc - (bit_offset % 8);
                    samples.push((row[byte_idx] >> shift) & mask);
                }
                for i in colors..samples.len() {
                    samples[i] = samples[i].wrapping_add(samples[i - colors]) & mask;
                }
                row.fill(0);
                for (s, val) in samples.into_iter().enumerate() {
                    let bit_offset = s * bpc;
                    let byte_idx = bit_offset / 8;
                    let shift = 8 - bpc - (bit_offset % 8);
                    row[byte_idx] |= (val & mask) << shift;
                }
            }
        }
        _ => {
            let bpp = (colors * bpc).div_ceil(8).max(1);
            for row in out.chunks_mut(row_bytes) {
                for i in bpp..row.len() {
                    row[i] = row[i].wrapping_add(row[i - bpp]);
                }
            }
        }
    }
    Ok(out)
}

fn decode_png_predictor(
    data: &[u8],
    colors: usize,
    bpc: usize,
    columns: usize,
) -> Result<Vec<u8>, PdfCadError> {
    let row_bytes = (columns * colors * bpc).div_ceil(8);
    let bpp = (colors * bpc).div_ceil(8).max(1);
    if row_bytes == 0 || data.is_empty() {
        return Ok(Vec::new());
    }
    let stride = row_bytes + 1;
    let num_rows = data.len().div_ceil(stride);
    let mut out = Vec::with_capacity(num_rows * row_bytes);
    let mut prev_row = vec![0_u8; row_bytes];
    let mut cur_row = vec![0_u8; row_bytes];

    for chunk in data.chunks(stride) {
        if chunk.is_empty() {
            continue;
        }
        let filter = chunk[0];
        let src = &chunk[1..];
        let row_len = src.len().min(row_bytes);
        cur_row.fill(0);

        match filter {
            0 => {
                // None
                cur_row[..row_len].copy_from_slice(&src[..row_len]);
            }
            1 => {
                // Sub
                for i in 0..row_len {
                    let left = if i >= bpp { cur_row[i - bpp] } else { 0 };
                    cur_row[i] = src[i].wrapping_add(left);
                }
            }
            2 => {
                // Up
                for i in 0..row_len {
                    cur_row[i] = src[i].wrapping_add(prev_row[i]);
                }
            }
            3 => {
                // Average
                for i in 0..row_len {
                    let left = if i >= bpp { cur_row[i - bpp] } else { 0 } as u16;
                    let up = prev_row[i] as u16;
                    cur_row[i] = src[i].wrapping_add(((left + up) / 2) as u8);
                }
            }
            4 => {
                // Paeth
                for i in 0..row_len {
                    let left = if i >= bpp { cur_row[i - bpp] } else { 0 };
                    let up = prev_row[i];
                    let up_left = if i >= bpp { prev_row[i - bpp] } else { 0 };
                    cur_row[i] = src[i].wrapping_add(paeth_predictor(left, up, up_left));
                }
            }
            other => {
                return Err(PdfCadError::PdfParse(format!(
                    "Invalid PNG predictor row filter byte: {other}"
                )));
            }
        }

        out.extend_from_slice(&cur_row[..row_len]);
        prev_row.copy_from_slice(&cur_row);
    }

    Ok(out)
}

#[inline]
fn paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
    let ai = a as i32;
    let bi = b as i32;
    let ci = c as i32;
    let p = ai + bi - ci;
    let pa = (p - ai).abs();
    let pb = (p - bi).abs();
    let pc = (p - ci).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

fn collect_page_content_bytes(
    doc: &Document,
    page_dict: &Dictionary,
) -> Result<Vec<u8>, PdfCadError> {
    let Ok(contents_obj) = page_dict.get(b"Contents") else {
        return Ok(Vec::new());
    };
    let resolved = resolve_obj(doc, contents_obj);
    match resolved {
        Object::Stream(s) => decompress_pdf_stream_with_doc(doc, s),
        Object::Array(arr) => {
            let mut combined = Vec::new();
            for item in arr {
                if let Some(s) = resolve_stream(doc, item) {
                    let part = decompress_pdf_stream_with_doc(doc, s)?;
                    combined.extend_from_slice(&part);
                    combined.push(b'\n');
                }
            }
            Ok(combined)
        }
        _ => Ok(Vec::new()),
    }
}

fn resolve_page_box(doc: &Document, page_dict: &Dictionary) -> Option<(f64, f64, f64, f64)> {
    let mut cur = Some(page_dict);
    let mut depth = 0;
    while let Some(d) = cur {
        for key in [b"CropBox".as_slice(), b"MediaBox".as_slice()] {
            if let Ok(box_obj) = d.get(key) {
                if let Some(arr) = resolve_array(doc, box_obj) {
                    if arr.len() >= 4 {
                        if let (Some(x0), Some(y0), Some(x1), Some(y1)) = (
                            obj_as_f64(&arr[0]),
                            obj_as_f64(&arr[1]),
                            obj_as_f64(&arr[2]),
                            obj_as_f64(&arr[3]),
                        ) {
                            return Some((x0, y0, x1, y1));
                        }
                    }
                }
            }
        }
        depth += 1;
        if depth > 12 {
            break;
        }
        cur = d.get(b"Parent").ok().and_then(|p| resolve_dict(doc, p));
    }
    None
}

fn resolve_inherited_resources<'a>(
    doc: &'a Document,
    page_dict: &'a Dictionary,
) -> Option<&'a Dictionary> {
    let mut cur = Some(page_dict);
    let mut depth = 0;
    while let Some(d) = cur {
        if let Ok(res_obj) = d.get(b"Resources") {
            if let Some(res_dict) = resolve_dict(doc, res_obj) {
                return Some(res_dict);
            }
        }
        depth += 1;
        if depth > 12 {
            break;
        }
        cur = d.get(b"Parent").ok().and_then(|p| resolve_dict(doc, p));
    }
    None
}

fn resolve_obj<'a>(doc: &'a Document, obj: &'a Object) -> &'a Object {
    let mut cur = obj;
    let mut seen: Vec<ObjectId> = Vec::new();
    for _ in 0..64 {
        if let Object::Reference(oid) = cur {
            if seen.contains(oid) {
                break;
            }
            seen.push(*oid);
            if let Ok(next) = doc.get_object(*oid) {
                cur = next;
                continue;
            }
        }
        break;
    }
    cur
}

fn resolve_dict<'a>(doc: &'a Document, obj: &'a Object) -> Option<&'a Dictionary> {
    resolve_obj(doc, obj).as_dict().ok()
}

fn resolve_array<'a>(doc: &'a Document, obj: &'a Object) -> Option<&'a Vec<Object>> {
    match resolve_obj(doc, obj) {
        Object::Array(a) => Some(a),
        _ => None,
    }
}

fn resolve_stream<'a>(doc: &'a Document, obj: &'a Object) -> Option<&'a Stream> {
    match resolve_obj(doc, obj) {
        Object::Stream(s) => Some(s),
        _ => None,
    }
}

fn obj_as_f64(obj: &Object) -> Option<f64> {
    match obj {
        Object::Real(r) => Some(*r as f64),
        Object::Integer(i) => Some(*i as f64),
        _ => None,
    }
}

fn obj_as_i64(obj: &Object) -> Option<i64> {
    match obj {
        Object::Integer(i) => Some(*i),
        Object::Real(r) => Some(r.round() as i64),
        _ => None,
    }
}

fn obj_as_name(doc: &Document, obj: &Object) -> Option<String> {
    match resolve_obj(doc, obj) {
        Object::Name(b) => Some(String::from_utf8_lossy(b).into_owned()),
        _ => None,
    }
}

fn obj_as_bytes(doc: &Document, obj: &Object) -> Option<Vec<u8>> {
    match resolve_obj(doc, obj) {
        Object::String(b, _) => Some(b.clone()),
        _ => None,
    }
}

fn decode_object_string(doc: &Document, obj: &Object) -> Option<String> {
    match resolve_obj(doc, obj) {
        Object::String(bytes, _) => Some(decode_pdf_text_string(bytes)),
        Object::Name(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        _ => None,
    }
}

/// Decodes a PDF text string (`UTF-16BE` BOM `FE FF`, `UTF-16LE` BOM `FF FE`, `UTF-8`, or `Windows-1255` Hebrew).
pub fn decode_pdf_text_string(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let mut units = Vec::with_capacity((bytes.len() - 2) / 2);
        let mut i = 2;
        while i + 1 < bytes.len() {
            units.push(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
            i += 2;
        }
        return String::from_utf16_lossy(&units);
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let mut units = Vec::with_capacity((bytes.len() - 2) / 2);
        let mut i = 2;
        while i + 1 < bytes.len() {
            units.push(u16::from_le_bytes([bytes[i], bytes[i + 1]]));
            i += 2;
        }
        return String::from_utf16_lossy(&units);
    }
    let stripped = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(utf8) = std::str::from_utf8(stripped) {
        return utf8.to_string();
    }
    stripped.iter().copied().map(decode_win1255_byte).collect()
}

fn operands_to_point(args: &[Object]) -> Option<Point2> {
    if args.len() < 2 {
        return None;
    }
    Some(Point2::new(obj_as_f64(&args[0])?, obj_as_f64(&args[1])?))
}

fn operands_to_matrix(args: &[Object]) -> Option<Matrix2d> {
    if args.len() < 6 {
        return None;
    }
    Some(Matrix2d::new(
        obj_as_f64(&args[0])?,
        obj_as_f64(&args[1])?,
        obj_as_f64(&args[2])?,
        obj_as_f64(&args[3])?,
        obj_as_f64(&args[4])?,
        obj_as_f64(&args[5])?,
    ))
}

fn parse_generic_color_operands(args: &[Object]) -> Option<ColorRgba> {
    let nums: Vec<f64> = args.iter().filter_map(obj_as_f64).collect();
    match nums.len() {
        1 => Some(ColorRgba::from_rgb_f64(nums[0], nums[0], nums[0], 1.0)),
        3 => Some(ColorRgba::from_rgb_f64(nums[0], nums[1], nums[2], 1.0)),
        4 => Some(ColorRgba::from_cmyk_f64(
            nums[0], nums[1], nums[2], nums[3], 1.0,
        )),
        _ => None,
    }
}
