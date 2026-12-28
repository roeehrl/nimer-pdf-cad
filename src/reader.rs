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

use crate::font::{contains_hebrew, is_hebrew_char, visual_to_logical_rtl};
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

        for &b in bytes {
            let code = b as u32;
            let s = if let Some(mapped) = self.cmap.get(&code) {
                mapped.clone()
            } else if let Some(diff_str) = self.differences.get(&b) {
                diff_str.clone()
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
                }
            }
        }
    } else {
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
            if let Ok(cmap_bytes) = decompress_pdf_stream(stream) {
                let cmap_text = String::from_utf8_lossy(&cmap_bytes);
                let (cmap, two_byte_cs) = parse_tounicode_cmap(&cmap_text);
                font.cmap = cmap;
                if two_byte_cs {
                    font.is_two_byte_cid = true;
                }
            }
        }
    }

    font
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
    let mut map = BTreeMap::new();
    let mut is_two_byte = false;

    let tokens = tokenize_cmap(cmap_src);
    let mut i = 0;
    while i < tokens.len() {
        match tokens[i].as_str() {
            "begincodespacerange" => {
                i += 1;
                while i < tokens.len() && tokens[i] != "endcodespacerange" {
                    if let Some(hex) = strip_angle_hex(&tokens[i]) {
                        if hex.len() >= 4 {
                            is_two_byte = true;
                        }
                    }
                    i += 1;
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
                                for offset in 0..=(hi.saturating_sub(lo)).min(4096) {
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

    (map, is_two_byte)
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

fn decode_win1255_byte(b: u8) -> char {
    match b {
        0x20..=0x7E => b as char,
        0xC0..=0xDA => b as char,
        0xE0..=0xFA => char::from_u32(0x05D0 + (b - 0xE0) as u32).unwrap_or('?'),
        0xB0 => '°',
        0xB1 => '±',
        0xB2 => '²',
        _ => b as char,
    }
}

// ---------------------------------------------------------------------------
// Single Page Graphics State & Content Stream Interpreter
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct GraphicsState {
    ctm: Matrix2d,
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
            let subpaths = std::mem::take(&mut self.subpaths);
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
        self.clear_current_path();
    }

    fn execute_content_bytes(
        &mut self,
        content_bytes: &[u8],
        resources: &ScopeResources,
        depth: usize,
    ) -> Result<(), PdfCadError> {
        if depth > 16 || content_bytes.is_empty() {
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
                            if let Ok(Object::Stream(ref xstream)) = self.doc.get_object(xid) {
                                let subtype = xstream
                                    .dict
                                    .get(b"Subtype")
                                    .ok()
                                    .and_then(|o| obj_as_name(self.doc, o))
                                    .unwrap_or_default();
                                if subtype == "Form" {
                                    self.state_stack.push(self.state.clone());
                                    if let Ok(m_obj) = xstream.dict.get(b"Matrix") {
                                        if let Some(arr) = resolve_array(self.doc, m_obj) {
                                            if let Some(m) = operands_to_matrix(arr) {
                                                self.state.ctm = self.state.ctm.pre_concat(m);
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
                                    if let Ok(bytes) = decompress_pdf_stream(xstream) {
                                        self.execute_content_bytes(&bytes, &form_res, depth + 1)?;
                                    }
                                    if let Some(prev) = self.state_stack.pop() {
                                        self.state = prev;
                                    }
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

        let has_heb = contains_hebrew(&raw_text);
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
            if ltr_steps > rtl_steps {
                visual_to_logical_rtl(&raw_text)
            } else {
                raw_text.clone()
            }
        } else {
            raw_text.clone()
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

enum TjElem {
    Bytes(Vec<u8>),
    Adjust(f64),
}

fn coalesce_adjacent_text_runs(runs: Vec<RawTextRun>) -> Vec<RawTextRun> {
    if runs.len() <= 1 {
        return runs;
    }
    let mut out: Vec<RawTextRun> = Vec::with_capacity(runs.len());
    for run in runs {
        if let Some(prev) = out.last_mut() {
            let same_style = prev.layer == run.layer
                && (prev.font_size_pt - run.font_size_pt).abs() <= 0.35
                && (prev.rotation_rad - run.rotation_rad).abs() <= 0.03;
            if same_style {
                let ux = prev.rotation_rad.cos();
                let uy = prev.rotation_rad.sin();
                let dx = run.position.x - prev.position.x;
                let dy = run.position.y - prev.position.y;
                let along = dx * ux + dy * uy;
                let perp = (dx * (-uy) + dy * ux).abs();
                let gap = along - prev.width_pt;
                // Only coalesce tight character-by-character LTR runs on exact baseline
                if !prev.contains_hebrew
                    && !run.contains_hebrew
                    && perp <= prev.font_size_pt * 0.15
                    && gap >= -0.5
                    && gap <= prev.font_size_pt * 0.55
                {
                    if gap > prev.font_size_pt * 0.18
                        && !prev.text.ends_with(' ')
                        && !run.text.starts_with(' ')
                    {
                        prev.text.push(' ');
                        prev.raw_text.push(' ');
                    }
                    prev.text.push_str(&run.text);
                    prev.raw_text.push_str(&run.raw_text);
                    prev.width_pt = along + run.width_pt;
                    continue;
                }
            }
        }
        out.push(run);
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
                        | crate::types::CadEntity::CubicBezier { style, .. } => {
                            first_color = style.color;
                            first_width_mm = style.line_width_mm;
                        }
                        crate::types::CadEntity::Text { color, .. } => {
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
    if !stream.dict.has(b"Filter") {
        return Ok(stream.content.clone());
    }
    let filter_name = stream
        .dict
        .get(b"Filter")
        .ok()
        .and_then(|o| match o {
            Object::Name(n) => Some(String::from_utf8_lossy(n).to_string()),
            Object::Array(arr) => arr.first().and_then(|first| match first {
                Object::Name(n) => Some(String::from_utf8_lossy(n).to_string()),
                _ => None,
            }),
            _ => None,
        })
        .unwrap_or_default();

    if filter_name == "FlateDecode" || filter_name == "Fl" {
        let mut out = Vec::new();
        let mut zlib = ZlibDecoder::new(stream.content.as_slice());
        if zlib.read_to_end(&mut out).is_ok() {
            return Ok(out);
        }
        out.clear();
        let mut raw_deflate = DeflateDecoder::new(stream.content.as_slice());
        if raw_deflate.read_to_end(&mut out).is_ok() {
            return Ok(out);
        }
        return Err(PdfCadError::PdfParse(
            "Failed to decompress FlateDecode PDF stream".to_string(),
        ));
    }

    stream
        .decompressed_content()
        .or_else(|_| Ok(stream.content.clone()))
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
        Object::Stream(s) => decompress_pdf_stream(s),
        Object::Array(arr) => {
            let mut combined = Vec::new();
            for item in arr {
                if let Some(s) = resolve_stream(doc, item) {
                    let part = decompress_pdf_stream(s)?;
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
    for _ in 0..8 {
        if let Object::Reference(oid) = cur {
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
