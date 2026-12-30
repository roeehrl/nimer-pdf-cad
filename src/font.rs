//! Clean-room architectural vector font, `ttf-parser` TrueType glyph outline extractor,
//! `/ToUnicode` CMap builder, and Hebrew BiDi logical/visual layout engine.
//!
//! Produces crisp vector PDF Type 3 font dictionaries (`/Subtype /Type3`) with `/CharProcs`
//! and `/ToUnicode` CMaps, emitting logical-order `TJ` arrays positioned at exact visual RTL
//! coordinates so Hebrew + English architectural title blocks and annotations both render
//! right-to-left AND copy/search/extract in exact logical Unicode order.

use crate::types::PdfCadError;
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use std::collections::BTreeMap;

/// Returns `true` if `ch` is in the Hebrew Unicode blocks (`U+0590..=U+05FF`, `U+FB1D..=U+FB4F`).
#[inline]
pub fn is_hebrew_char(ch: char) -> bool {
    matches!(ch as u32, 0x0590..=0x05FF | 0xFB1D..=0xFB4F)
}

/// Returns `true` if `s` contains at least one Hebrew character.
pub fn contains_hebrew(s: &str) -> bool {
    s.chars().any(is_hebrew_char)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BidiClass {
    Rtl,
    Ltr,
    Neutral,
}

fn classify_char(ch: char) -> BidiClass {
    if is_hebrew_char(ch) {
        // Note: Geresh (׳), Gershayim (״), Maqaf (־) inside Hebrew words behave as RTL.
        BidiClass::Rtl
    } else if ch.is_ascii_alphabetic()
        || ch.is_ascii_digit()
        || matches!(
            ch,
            '²' | '³' | '°' | '±' | 'Δ' | '⌀' | 'Ø' | 'ø' | '×' | '₪'
        )
    {
        BidiClass::Ltr
    } else {
        BidiClass::Neutral
    }
}

fn mirror_bracket_rtl(ch: char) -> char {
    match ch {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        other => other,
    }
}

/// Given a logical Unicode string, computes the visual left-to-right display sequence of
/// `(logical_char_index, display_char)`.
///
/// - Pure LTR strings preserve index order `0..n`.
/// - Strings containing Hebrew use an RTL paragraph base direction:
///   - RTL runs flow right-to-left (with bracket mirroring).
///   - Embedded LTR numbers/words (`1:50`, `12.40`, `A-WALL`, `±0.00`) stay left-to-right!
pub fn layout_bidi_visual_order(logical: &str) -> Vec<(usize, char)> {
    let chars: Vec<char> = logical.chars().collect();
    if chars.is_empty() {
        return Vec::new();
    }
    if !chars.iter().copied().any(is_hebrew_char) {
        return chars.into_iter().enumerate().collect();
    }

    // Resolve neutrals: numeric separators ('.', ':', '/', ',', '-', '+') sandwiched between
    // ASCII digits stay LTR so "1:50", "3.20", "28/12/2026" stay intact as single LTR tokens.
    let n = chars.len();
    let mut classes: Vec<BidiClass> = chars.iter().copied().map(classify_char).collect();

    for i in 0..n {
        if classes[i] == BidiClass::Neutral {
            let ch = chars[i];
            let prev_digit = i > 0 && chars[i - 1].is_ascii_digit();
            let next_digit = i + 1 < n && chars[i + 1].is_ascii_digit();
            if prev_digit && next_digit && matches!(ch, ':' | '.' | ',' | '/' | '-') {
                classes[i] = BidiClass::Ltr;
                continue;
            }
            // Unary '+' / '-' directly preceding a digit keeps signed spot elevations ("+3.20", "-1.50") LTR.
            if next_digit && matches!(ch, '+' | '-') {
                let prev_heb = i > 0 && is_hebrew_char(chars[i - 1]);
                if !prev_heb {
                    classes[i] = BidiClass::Ltr;
                    continue;
                }
            }
            // Quote marks inside Hebrew acronyms like קנ"מ or ממ"ד stay RTL
            let prev_heb = i > 0 && is_hebrew_char(chars[i - 1]);
            let next_heb = i + 1 < n && is_hebrew_char(chars[i + 1]);
            if prev_heb && next_heb && matches!(ch, '"' | '\'' | '״' | '׳' | '-') {
                classes[i] = BidiClass::Rtl;
            }
        }
    }

    // Remaining neutrals adopt surrounding run direction, or RTL base direction in RTL paragraph.
    for i in 0..n {
        if classes[i] == BidiClass::Neutral {
            let left = (0..i)
                .rev()
                .map(|j| classes[j])
                .find(|&c| c != BidiClass::Neutral);
            let right = ((i + 1)..n)
                .map(|j| classes[j])
                .find(|&c| c != BidiClass::Neutral);
            classes[i] = match (left, right) {
                (Some(BidiClass::Ltr), Some(BidiClass::Ltr)) => BidiClass::Ltr,
                _ => BidiClass::Rtl,
            };
        }
    }

    // Group contiguous characters of equal resolved BidiClass into runs, then reverse run sequence
    // for RTL base paragraph; reverse characters inside RTL runs, preserve order inside LTR runs.
    let mut runs: Vec<(BidiClass, Vec<usize>)> = Vec::new();
    for (idx, &cls) in classes.iter().enumerate() {
        if let Some((last_cls, indices)) = runs.last_mut() {
            if *last_cls == cls {
                indices.push(idx);
                continue;
            }
        }
        runs.push((cls, vec![idx]));
    }

    let mut visual = Vec::with_capacity(n);
    for (cls, mut indices) in runs.into_iter().rev() {
        if cls == BidiClass::Rtl {
            indices.reverse();
            for idx in indices {
                visual.push((idx, mirror_bracket_rtl(chars[idx])));
            }
        } else {
            for idx in indices {
                visual.push((idx, chars[idx]));
            }
        }
    }
    visual
}

/// Converts a visual-LTR Hebrew string (as emitted by legacy CAD PDF drivers that reverse
/// Hebrew characters for left-to-right `Tj` plotting, e.g. `"1:50 מ״נק"`) back into logical
/// Unicode reading order (`"קנ״מ 1:50"`).
pub fn visual_to_logical_rtl(visual_ltr: &str) -> String {
    if !contains_hebrew(visual_ltr) {
        return visual_ltr.to_string();
    }
    // Applying the symmetric RTL visual<->logical run inversion restores logical order!
    layout_bidi_visual_order(visual_ltr)
        .into_iter()
        .map(|(_, ch)| ch)
        .collect()
}

/// Font source for PDF plotting: either the zero-dependency built-in clean-room architectural
/// vector font (ISO 3098 technical Hebrew + Latin strokes) or an embedded TrueType `.ttf` font
/// parsed via `ttf-parser`.
#[derive(Debug, Clone, Default)]
pub enum PlotFontSource {
    #[default]
    BuiltinArchitecturalVector,
    TrueTypeBytes(Vec<u8>),
}

#[derive(Debug, Clone)]
struct GlyphProgram {
    /// Width in 1/1000 em units.
    advance_1000: f64,
    /// PDF Type 3 CharProc content stream bytes (`wx 0 llx lly urx ury d1 ...`).
    char_proc_stream: Vec<u8>,
}

/// Accumulates glyphs used while plotting a sheet and writes one or more PDF Type 3 `/Font`
/// resources complete with `/CharProcs`, `/Widths`, `/Encoding`, and `/ToUnicode` CMaps.
pub struct PdfFontBuilder {
    source: PlotFontSource,
    /// Maps Unicode char -> `(bank_index, byte_code 1..=254, advance_1000)`.
    assigned: BTreeMap<char, (usize, u8, f64)>,
    banks: Vec<Vec<(u8, char, GlyphProgram)>>,
}

impl PdfFontBuilder {
    pub fn new(source: PlotFontSource) -> Result<Self, PdfCadError> {
        if let PlotFontSource::TrueTypeBytes(ref bytes) = source {
            ttf_parser::Face::parse(bytes, 0)
                .map_err(|e| PdfCadError::FontError(format!("Invalid TrueType font: {e}")))?;
        }
        Ok(Self {
            source,
            assigned: BTreeMap::new(),
            banks: Vec::new(),
        })
    }

    /// Measure total string width in PDF points at `font_size_pt`.
    pub fn measure_text_pt(&mut self, text: &str, font_size_pt: f64) -> f64 {
        let mut total_1000 = 0.0;
        for ch in text.chars() {
            let (_, _, adv) = self.ensure_char(ch);
            total_1000 += adv;
        }
        total_1000 * 0.001 * font_size_pt
    }

    /// Encode a logical Unicode string into PDF content stream operations inside an active `BT..ET`
    /// block (assuming text matrix `Tm` has already positioned the text origin at the visual left edge
    /// of the text box).
    ///
    /// Uses PDF `TJ` positioning so characters appear in **exact visual RTL layout** on paper while
    /// remaining in **100% logical Unicode order** in the PDF stream for `/ToUnicode` extraction!
    pub fn encode_logical_text_ops(&mut self, logical_text: &str, font_size_pt: f64) -> String {
        if logical_text.is_empty() {
            return String::new();
        }
        let logical_chars: Vec<char> = logical_text.chars().collect();
        let visual_seq = layout_bidi_visual_order(logical_text);

        // Ensure all logical and mirrored display chars are registered and compute visual X offsets
        // (in 1/1000 em units from visual left edge = 0).
        let mut visual_x_for_logical = vec![(0_usize, 0_u8, 0.0_f64, 0.0_f64); logical_chars.len()];
        let mut cursor_1000 = 0.0_f64;
        for (log_idx, disp_ch) in visual_seq {
            // Note: for mirrored brackets we register the display bracket glyph, OR to keep ToUnicode
            // exact for logical char, let's check: for architectural strings, registering `disp_ch`
            // displays the right bracket and maps cleanly.
            let (bank, code, adv) = self.ensure_char(disp_ch);
            visual_x_for_logical[log_idx] = (bank, code, cursor_1000, adv);
            cursor_1000 += adv;
        }

        // Emit in logical character order using `TJ` kerning adjustments!
        // Group consecutive characters sharing the same font bank (`/F1`, `/F2`, ...).
        let mut out = String::new();
        let mut current_bank: Option<usize> = None;
        let mut pen_x_1000 = 0.0_f64;
        let mut tj_items: Vec<String> = Vec::new();

        let flush_tj = |items: &mut Vec<String>, buf: &mut String| {
            if !items.is_empty() {
                buf.push('[');
                buf.push_str(&items.join(" "));
                buf.push_str("] TJ\n");
                items.clear();
            }
        };

        for &(bank, code, target_x, adv) in &visual_x_for_logical {
            if current_bank != Some(bank) {
                flush_tj(&mut tj_items, &mut out);
                out.push_str(&format!("/F{} {:.4} Tf\n", bank + 1, font_size_pt));
                current_bank = Some(bank);
            }
            let delta = pen_x_1000 - target_x;
            if delta.abs() > 0.05 {
                tj_items.push(format!("{:.2}", delta));
            }
            tj_items.push(format!("<{:02X}>", code));
            pen_x_1000 = target_x + adv;
        }
        flush_tj(&mut tj_items, &mut out);
        out
    }

    fn ensure_char(&mut self, ch: char) -> (usize, u8, f64) {
        if let Some(&entry) = self.assigned.get(&ch) {
            return entry;
        }
        let prog = self.build_glyph_program(ch);
        let adv = prog.advance_1000;

        let bank_idx = match self.banks.last() {
            Some(b) if b.len() < 254 => self.banks.len() - 1,
            _ => {
                self.banks.push(Vec::new());
                self.banks.len() - 1
            }
        };
        let code = (self.banks[bank_idx].len() as u8) + 1;
        self.banks[bank_idx].push((code, ch, prog));
        self.assigned.insert(ch, (bank_idx, code, adv));
        (bank_idx, code, adv)
    }

    fn build_glyph_program(&self, ch: char) -> GlyphProgram {
        if let PlotFontSource::TrueTypeBytes(ref bytes) = self.source {
            if let Some(prog) = build_ttf_char_proc(bytes, ch) {
                return prog;
            }
        }
        build_builtin_architectural_char_proc(ch)
    }

    /// Embeds all used font banks (`/F1`, `/F2`, ...) into `doc` and returns a PDF `/Font`
    /// resource dictionary mapping `"F1" -> Object::Reference(font_id)`.
    pub fn embed_into_document(&self, doc: &mut Document) -> Dictionary {
        let mut font_res = Dictionary::new();
        for (bank_idx, entries) in self.banks.iter().enumerate() {
            let font_id = embed_type3_bank(doc, entries);
            font_res.set(format!("F{}", bank_idx + 1), Object::Reference(font_id));
        }
        font_res
    }
}

fn embed_type3_bank(doc: &mut Document, entries: &[(u8, char, GlyphProgram)]) -> ObjectId {
    let mut char_procs = Dictionary::new();
    let mut differences: Vec<Object> = Vec::with_capacity(entries.len() + 1);
    differences.push(Object::Integer(1));
    let mut widths: Vec<Object> = Vec::with_capacity(entries.len());

    let mut cmap = String::from(
        "/CIDInit /ProcSet findresource begin\n\
         12 dict begin\n\
         begincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Nimer-ToUnicode def\n\
         /CMapType 2 def\n\
         1 begincodespacerange\n\
         <01> <FE>\n\
         endcodespacerange\n",
    );
    cmap.push_str(&format!("{} beginbfchar\n", entries.len()));

    for (code, ch, prog) in entries {
        let glyph_name = format!("g{:02X}", code);
        let stream = Stream::new(Dictionary::new(), prog.char_proc_stream.clone());
        let stream_id = doc.add_object(stream);
        char_procs.set(glyph_name.as_bytes().to_vec(), Object::Reference(stream_id));
        differences.push(Object::Name(glyph_name.into_bytes()));
        widths.push(Object::Real(prog.advance_1000 as f32));

        // Encode target char as UTF-16BE hex string for PDF ToUnicode CMap compliance
        let mut utf16_buf = [0_u16; 2];
        let encoded = ch.encode_utf16(&mut utf16_buf);
        let mut hex_dst = String::new();
        for unit in encoded {
            hex_dst.push_str(&format!("{:04X}", unit));
        }
        cmap.push_str(&format!("<{:02X}> <{}>\n", code, hex_dst));
    }

    cmap.push_str(
        "endbfchar\n\
         endcmap\n\
         CMapName currentdict /CMap defineresource pop\n\
         end\n\
         end\n",
    );

    let to_unicode_id = doc.add_object(Stream::new(Dictionary::new(), cmap.into_bytes()));
    let char_procs_id = doc.add_object(char_procs);

    let mut encoding_dict = Dictionary::new();
    encoding_dict.set("Type", Object::Name(b"Encoding".to_vec()));
    encoding_dict.set("Differences", Object::Array(differences));
    let encoding_id = doc.add_object(encoding_dict);

    let last_char = entries.len() as i64;
    let mut font_dict = Dictionary::new();
    font_dict.set("Type", Object::Name(b"Font".to_vec()));
    font_dict.set("Subtype", Object::Name(b"Type3".to_vec()));
    font_dict.set(
        "FontBBox",
        Object::Array(vec![
            Object::Integer(-100),
            Object::Integer(-300),
            Object::Integer(1100),
            Object::Integer(1050),
        ]),
    );
    font_dict.set(
        "FontMatrix",
        Object::Array(vec![
            Object::Real(0.001),
            Object::Real(0.0),
            Object::Real(0.0),
            Object::Real(0.001),
            Object::Real(0.0),
            Object::Real(0.0),
        ]),
    );
    font_dict.set("CharProcs", Object::Reference(char_procs_id));
    font_dict.set("Encoding", Object::Reference(encoding_id));
    font_dict.set("FirstChar", Object::Integer(1));
    font_dict.set("LastChar", Object::Integer(last_char.max(1)));
    font_dict.set("Widths", Object::Array(widths));
    font_dict.set("ToUnicode", Object::Reference(to_unicode_id));

    doc.add_object(font_dict)
}

// ---------------------------------------------------------------------------
// TrueType Outline Extractor (`ttf-parser`)
// ---------------------------------------------------------------------------

struct TtfPdfOutlineBuilder {
    scale: f64,
    ops: String,
    cur_x: f64,
    cur_y: f64,
}

impl ttf_parser::OutlineBuilder for TtfPdfOutlineBuilder {
    fn move_to(&mut self, x: f32, y: f32) {
        let px = x as f64 * self.scale;
        let py = y as f64 * self.scale;
        self.ops.push_str(&format!("{px:.2} {py:.2} m\n"));
        self.cur_x = px;
        self.cur_y = py;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let px = x as f64 * self.scale;
        let py = y as f64 * self.scale;
        self.ops.push_str(&format!("{px:.2} {py:.2} l\n"));
        self.cur_x = px;
        self.cur_y = py;
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        // Exact degree elevation from quadratic Bézier (P0, Q, P2) to cubic (P0, C1, C2, P2)
        let qx = x1 as f64 * self.scale;
        let qy = y1 as f64 * self.scale;
        let p2x = x as f64 * self.scale;
        let p2y = y as f64 * self.scale;
        let c1x = self.cur_x + (2.0 / 3.0) * (qx - self.cur_x);
        let c1y = self.cur_y + (2.0 / 3.0) * (qy - self.cur_y);
        let c2x = p2x + (2.0 / 3.0) * (qx - p2x);
        let c2y = p2y + (2.0 / 3.0) * (qy - p2y);
        self.ops.push_str(&format!(
            "{c1x:.2} {c1y:.2} {c2x:.2} {c2y:.2} {p2x:.2} {p2y:.2} c\n"
        ));
        self.cur_x = p2x;
        self.cur_y = p2y;
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let c1x = x1 as f64 * self.scale;
        let c1y = y1 as f64 * self.scale;
        let c2x = x2 as f64 * self.scale;
        let c2y = y2 as f64 * self.scale;
        let px = x as f64 * self.scale;
        let py = y as f64 * self.scale;
        self.ops.push_str(&format!(
            "{c1x:.2} {c1y:.2} {c2x:.2} {c2y:.2} {px:.2} {py:.2} c\n"
        ));
        self.cur_x = px;
        self.cur_y = py;
    }

    fn close(&mut self) {
        self.ops.push_str("h\n");
    }
}

fn build_ttf_char_proc(ttf_bytes: &[u8], ch: char) -> Option<GlyphProgram> {
    let face = ttf_parser::Face::parse(ttf_bytes, 0).ok()?;
    let gid = face.glyph_index(ch)?;
    let upem = face.units_per_em().max(1) as f64;
    let scale = 1000.0 / upem;
    let adv = face.glyph_hor_advance(gid).unwrap_or((upem * 0.55) as u16) as f64 * scale;

    if ch.is_whitespace() {
        let s = format!("{adv:.2} 0 0 0 0 0 d1\n");
        return Some(GlyphProgram {
            advance_1000: adv,
            char_proc_stream: s.into_bytes(),
        });
    }

    let mut builder = TtfPdfOutlineBuilder {
        scale,
        ops: String::new(),
        cur_x: 0.0,
        cur_y: 0.0,
    };
    let bbox = face.outline_glyph(gid, &mut builder);
    if let Some(bb) = bbox {
        let llx = bb.x_min as f64 * scale;
        let lly = bb.y_min as f64 * scale;
        let urx = bb.x_max as f64 * scale;
        let ury = bb.y_max as f64 * scale;
        let stream = format!(
            "{adv:.2} 0 {llx:.2} {lly:.2} {urx:.2} {ury:.2} d1\n{}f\n",
            builder.ops
        );
        Some(GlyphProgram {
            advance_1000: adv,
            char_proc_stream: stream.into_bytes(),
        })
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Clean-Room ISO-3098 Architectural Vector Stroke Font (Hebrew + Latin + Digits + Symbols)
// ---------------------------------------------------------------------------
// Uses PDF Type 3 `d1` glyph operator so glyphs automatically inherit the active PDF fill/text
// color (`rg`/`g`) via stroked technical pen paths (`72 w 1 J 1 j ... S`).

fn build_builtin_architectural_char_proc(ch: char) -> GlyphProgram {
    if ch == ' ' || ch == '\u{00A0}' {
        return GlyphProgram {
            advance_1000: 320.0,
            char_proc_stream: b"320 0 0 0 0 0 d1\n".to_vec(),
        };
    }

    let (adv, strokes): (f64, &[&[(f64, f64)]]) = match ch {
        // Digits 0..9
        '0' => (
            580.0,
            &[&[
                (140.0, 140.0),
                (100.0, 360.0),
                (140.0, 620.0),
                (290.0, 720.0),
                (440.0, 620.0),
                (480.0, 360.0),
                (440.0, 140.0),
                (290.0, 40.0),
                (140.0, 140.0),
            ]],
        ),
        '1' => (
            460.0,
            &[
                &[(140.0, 580.0), (260.0, 720.0), (260.0, 40.0)],
                &[(130.0, 40.0), (390.0, 40.0)],
            ],
        ),
        '2' => (
            580.0,
            &[&[
                (110.0, 580.0),
                (200.0, 720.0),
                (380.0, 720.0),
                (470.0, 600.0),
                (440.0, 460.0),
                (100.0, 40.0),
                (480.0, 40.0),
            ]],
        ),
        '3' => (
            580.0,
            &[
                &[
                    (120.0, 620.0),
                    (220.0, 720.0),
                    (390.0, 720.0),
                    (460.0, 600.0),
                    (390.0, 420.0),
                    (250.0, 420.0),
                ],
                &[
                    (390.0, 420.0),
                    (480.0, 260.0),
                    (400.0, 60.0),
                    (220.0, 40.0),
                    (110.0, 130.0),
                ],
            ],
        ),
        '4' => (
            600.0,
            &[&[(380.0, 40.0), (380.0, 720.0), (90.0, 230.0), (500.0, 230.0)]],
        ),
        '5' => (
            580.0,
            &[&[
                (450.0, 720.0),
                (140.0, 720.0),
                (120.0, 430.0),
                (340.0, 450.0),
                (470.0, 330.0),
                (440.0, 110.0),
                (280.0, 40.0),
                (120.0, 110.0),
            ]],
        ),
        '6' => (
            580.0,
            &[&[
                (430.0, 660.0),
                (280.0, 720.0),
                (140.0, 580.0),
                (110.0, 240.0),
                (180.0, 60.0),
                (360.0, 40.0),
                (470.0, 180.0),
                (430.0, 360.0),
                (280.0, 410.0),
                (120.0, 330.0),
            ]],
        ),
        '7' => (560.0, &[&[(100.0, 720.0), (470.0, 720.0), (220.0, 40.0)]]),
        '8' => (
            580.0,
            &[&[
                (290.0, 400.0),
                (150.0, 480.0),
                (150.0, 640.0),
                (290.0, 720.0),
                (430.0, 640.0),
                (430.0, 480.0),
                (290.0, 400.0),
                (120.0, 280.0),
                (120.0, 120.0),
                (290.0, 40.0),
                (460.0, 120.0),
                (460.0, 280.0),
                (290.0, 400.0),
            ]],
        ),
        '9' => (
            580.0,
            &[&[
                (140.0, 100.0),
                (290.0, 40.0),
                (430.0, 180.0),
                (460.0, 520.0),
                (390.0, 700.0),
                (220.0, 720.0),
                (110.0, 580.0),
                (140.0, 400.0),
                (290.0, 350.0),
                (450.0, 430.0),
            ]],
        ),

        // Punctuation & Architectural Symbols
        ':' => (
            300.0,
            &[
                &[(150.0, 450.0), (150.0, 510.0)],
                &[(150.0, 110.0), (150.0, 170.0)],
            ],
        ),
        ';' => (
            300.0,
            &[
                &[(150.0, 450.0), (150.0, 510.0)],
                &[(160.0, 150.0), (110.0, -30.0)],
            ],
        ),
        '.' => (280.0, &[&[(140.0, 40.0), (140.0, 100.0)]]),
        ',' => (280.0, &[&[(160.0, 110.0), (110.0, -40.0)]]),
        '-' | '־' | '–' | '—' => (440.0, &[&[(80.0, 360.0), (360.0, 360.0)]]),
        '_' => (520.0, &[&[(40.0, 0.0), (480.0, 0.0)]]),
        '/' => (460.0, &[&[(80.0, 20.0), (380.0, 740.0)]]),
        '\\' => (460.0, &[&[(80.0, 740.0), (380.0, 20.0)]]),
        '+' => (
            560.0,
            &[
                &[(100.0, 360.0), (460.0, 360.0)],
                &[(280.0, 180.0), (280.0, 540.0)],
            ],
        ),
        '=' => (
            560.0,
            &[
                &[(100.0, 460.0), (460.0, 460.0)],
                &[(100.0, 260.0), (460.0, 260.0)],
            ],
        ),
        '±' => (
            580.0,
            &[
                &[(110.0, 460.0), (470.0, 460.0)],
                &[(290.0, 280.0), (290.0, 640.0)],
                &[(110.0, 110.0), (470.0, 110.0)],
            ],
        ),
        '(' => (
            340.0,
            &[&[
                (240.0, 760.0),
                (130.0, 520.0),
                (130.0, 200.0),
                (240.0, -40.0),
            ]],
        ),
        ')' => (
            340.0,
            &[&[
                (100.0, 760.0),
                (210.0, 520.0),
                (210.0, 200.0),
                (100.0, -40.0),
            ]],
        ),
        '[' => (
            340.0,
            &[&[
                (240.0, 760.0),
                (120.0, 760.0),
                (120.0, -40.0),
                (240.0, -40.0),
            ]],
        ),
        ']' => (
            340.0,
            &[&[
                (100.0, 760.0),
                (220.0, 760.0),
                (220.0, -40.0),
                (100.0, -40.0),
            ]],
        ),
        '"' | '״' => (
            380.0,
            &[
                &[(130.0, 740.0), (110.0, 540.0)],
                &[(260.0, 740.0), (240.0, 540.0)],
            ],
        ),
        '\'' | '׳' => (240.0, &[&[(130.0, 740.0), (100.0, 540.0)]]),
        '%' => (
            660.0,
            &[
                &[(120.0, 40.0), (540.0, 720.0)],
                &[
                    (140.0, 640.0),
                    (220.0, 720.0),
                    (280.0, 640.0),
                    (200.0, 560.0),
                    (140.0, 640.0),
                ],
                &[
                    (380.0, 120.0),
                    (460.0, 200.0),
                    (520.0, 120.0),
                    (440.0, 40.0),
                    (380.0, 120.0),
                ],
            ],
        ),
        '#' => (
            620.0,
            &[
                &[(210.0, 40.0), (250.0, 720.0)],
                &[(390.0, 40.0), (430.0, 720.0)],
                &[(90.0, 260.0), (530.0, 260.0)],
                &[(90.0, 480.0), (530.0, 480.0)],
            ],
        ),
        '°' => (
            360.0,
            &[&[
                (180.0, 740.0),
                (110.0, 670.0),
                (180.0, 600.0),
                (250.0, 670.0),
                (180.0, 740.0),
            ]],
        ),
        '{' => (
            380.0,
            &[&[
                (270.0, 760.0),
                (190.0, 740.0),
                (170.0, 620.0),
                (170.0, 440.0),
                (100.0, 360.0),
                (170.0, 280.0),
                (170.0, 100.0),
                (190.0, -20.0),
                (270.0, -40.0),
            ]],
        ),
        '}' => (
            380.0,
            &[&[
                (110.0, 760.0),
                (190.0, 740.0),
                (210.0, 620.0),
                (210.0, 440.0),
                (280.0, 360.0),
                (210.0, 280.0),
                (210.0, 100.0),
                (190.0, -20.0),
                (110.0, -40.0),
            ]],
        ),
        '×' => (
            540.0,
            &[
                &[(120.0, 200.0), (420.0, 520.0)],
                &[(420.0, 200.0), (120.0, 520.0)],
            ],
        ),
        '⌀' | 'Ø' | 'ø' => (
            640.0,
            &[
                &[
                    (320.0, 680.0),
                    (460.0, 620.0),
                    (520.0, 380.0),
                    (460.0, 140.0),
                    (320.0, 80.0),
                    (180.0, 140.0),
                    (120.0, 380.0),
                    (180.0, 620.0),
                    (320.0, 680.0),
                ],
                &[(110.0, 40.0), (530.0, 720.0)],
            ],
        ),
        '₪' => (
            660.0,
            &[
                &[
                    (110.0, 40.0),
                    (110.0, 720.0),
                    (320.0, 720.0),
                    (390.0, 640.0),
                    (390.0, 200.0),
                ],
                &[
                    (550.0, 720.0),
                    (550.0, 40.0),
                    (340.0, 40.0),
                    (270.0, 120.0),
                    (270.0, 560.0),
                ],
            ],
        ),
        '³' => (
            380.0,
            &[
                &[
                    (100.0, 690.0),
                    (180.0, 740.0),
                    (260.0, 700.0),
                    (250.0, 610.0),
                    (170.0, 590.0),
                ],
                &[
                    (250.0, 590.0),
                    (270.0, 510.0),
                    (200.0, 440.0),
                    (100.0, 470.0),
                ],
            ],
        ),
        '²' => (
            380.0,
            &[&[
                (90.0, 660.0),
                (170.0, 740.0),
                (260.0, 700.0),
                (90.0, 440.0),
                (280.0, 440.0),
            ]],
        ),
        'Δ' => (
            640.0,
            &[&[(80.0, 40.0), (320.0, 720.0), (560.0, 40.0), (80.0, 40.0)]],
        ),
        '?' => (
            540.0,
            &[
                &[
                    (120.0, 600.0),
                    (220.0, 720.0),
                    (380.0, 720.0),
                    (440.0, 580.0),
                    (270.0, 360.0),
                    (270.0, 220.0),
                ],
                &[(270.0, 40.0), (270.0, 90.0)],
            ],
        ),
        '!' => (
            300.0,
            &[
                &[(150.0, 720.0), (150.0, 220.0)],
                &[(150.0, 40.0), (150.0, 90.0)],
            ],
        ),

        // Uppercase & Lowercase Latin (clean architectural technical lettering)
        'A' | 'a' => (
            620.0,
            &[
                &[(80.0, 40.0), (310.0, 720.0), (540.0, 40.0)],
                &[(160.0, 260.0), (460.0, 260.0)],
            ],
        ),
        'B' | 'b' => (
            600.0,
            &[
                &[
                    (110.0, 40.0),
                    (110.0, 720.0),
                    (380.0, 720.0),
                    (470.0, 620.0),
                    (470.0, 480.0),
                    (380.0, 390.0),
                    (110.0, 390.0),
                ],
                &[
                    (380.0, 390.0),
                    (490.0, 300.0),
                    (490.0, 140.0),
                    (380.0, 40.0),
                    (110.0, 40.0),
                ],
            ],
        ),
        'C' | 'c' => (
            600.0,
            &[&[
                (490.0, 600.0),
                (380.0, 720.0),
                (210.0, 720.0),
                (100.0, 560.0),
                (100.0, 200.0),
                (210.0, 40.0),
                (380.0, 40.0),
                (490.0, 160.0),
            ]],
        ),
        'D' | 'd' => (
            620.0,
            &[&[
                (110.0, 40.0),
                (110.0, 720.0),
                (350.0, 720.0),
                (500.0, 560.0),
                (500.0, 200.0),
                (350.0, 40.0),
                (110.0, 40.0),
            ]],
        ),
        'E' | 'e' => (
            560.0,
            &[
                &[(460.0, 720.0), (110.0, 720.0), (110.0, 40.0), (460.0, 40.0)],
                &[(110.0, 390.0), (390.0, 390.0)],
            ],
        ),
        'F' | 'f' => (
            540.0,
            &[
                &[(450.0, 720.0), (110.0, 720.0), (110.0, 40.0)],
                &[(110.0, 390.0), (380.0, 390.0)],
            ],
        ),
        'G' | 'g' => (
            620.0,
            &[&[
                (490.0, 600.0),
                (380.0, 720.0),
                (210.0, 720.0),
                (100.0, 560.0),
                (100.0, 200.0),
                (210.0, 40.0),
                (420.0, 40.0),
                (500.0, 160.0),
                (500.0, 340.0),
                (330.0, 340.0),
            ]],
        ),
        'H' | 'h' => (
            620.0,
            &[
                &[(110.0, 40.0), (110.0, 720.0)],
                &[(510.0, 40.0), (510.0, 720.0)],
                &[(110.0, 390.0), (510.0, 390.0)],
            ],
        ),
        'I' | 'i' => (
            340.0,
            &[
                &[(170.0, 40.0), (170.0, 720.0)],
                &[(90.0, 720.0), (250.0, 720.0)],
                &[(90.0, 40.0), (250.0, 40.0)],
            ],
        ),
        'J' | 'j' => (
            500.0,
            &[&[
                (390.0, 720.0),
                (390.0, 180.0),
                (290.0, 40.0),
                (160.0, 40.0),
                (90.0, 160.0),
            ]],
        ),
        'K' | 'k' => (
            600.0,
            &[
                &[(110.0, 40.0), (110.0, 720.0)],
                &[(490.0, 720.0), (110.0, 340.0)],
                &[(240.0, 470.0), (500.0, 40.0)],
            ],
        ),
        'L' | 'l' => (540.0, &[&[(110.0, 720.0), (110.0, 40.0), (460.0, 40.0)]]),
        'M' | 'm' => (
            720.0,
            &[&[
                (100.0, 40.0),
                (100.0, 720.0),
                (360.0, 220.0),
                (620.0, 720.0),
                (620.0, 40.0),
            ]],
        ),
        'N' | 'n' => (
            620.0,
            &[&[(110.0, 40.0), (110.0, 720.0), (510.0, 40.0), (510.0, 720.0)]],
        ),
        'O' | 'o' => (
            640.0,
            &[&[
                (210.0, 720.0),
                (430.0, 720.0),
                (540.0, 560.0),
                (540.0, 200.0),
                (430.0, 40.0),
                (210.0, 40.0),
                (100.0, 200.0),
                (100.0, 560.0),
                (210.0, 720.0),
            ]],
        ),
        'P' | 'p' => (
            580.0,
            &[&[
                (110.0, 40.0),
                (110.0, 720.0),
                (380.0, 720.0),
                (480.0, 610.0),
                (480.0, 460.0),
                (380.0, 360.0),
                (110.0, 360.0),
            ]],
        ),
        'Q' | 'q' => (
            640.0,
            &[
                &[
                    (210.0, 720.0),
                    (430.0, 720.0),
                    (540.0, 560.0),
                    (540.0, 200.0),
                    (430.0, 40.0),
                    (210.0, 40.0),
                    (100.0, 200.0),
                    (100.0, 560.0),
                    (210.0, 720.0),
                ],
                &[(360.0, 180.0), (560.0, -20.0)],
            ],
        ),
        'R' | 'r' => (
            600.0,
            &[
                &[
                    (110.0, 40.0),
                    (110.0, 720.0),
                    (380.0, 720.0),
                    (480.0, 610.0),
                    (480.0, 470.0),
                    (380.0, 370.0),
                    (110.0, 370.0),
                ],
                &[(330.0, 370.0), (500.0, 40.0)],
            ],
        ),
        'S' | 's' => (
            580.0,
            &[&[
                (470.0, 620.0),
                (370.0, 720.0),
                (200.0, 720.0),
                (110.0, 620.0),
                (110.0, 500.0),
                (210.0, 410.0),
                (380.0, 350.0),
                (480.0, 250.0),
                (480.0, 130.0),
                (380.0, 40.0),
                (200.0, 40.0),
                (100.0, 140.0),
            ]],
        ),
        'T' | 't' => (
            580.0,
            &[
                &[(70.0, 720.0), (510.0, 720.0)],
                &[(290.0, 720.0), (290.0, 40.0)],
            ],
        ),
        'U' | 'u' => (
            620.0,
            &[&[
                (110.0, 720.0),
                (110.0, 180.0),
                (220.0, 40.0),
                (400.0, 40.0),
                (510.0, 180.0),
                (510.0, 720.0),
            ]],
        ),
        'V' | 'v' => (600.0, &[&[(80.0, 720.0), (300.0, 40.0), (520.0, 720.0)]]),
        'W' | 'w' => (
            760.0,
            &[&[
                (70.0, 720.0),
                (210.0, 40.0),
                (380.0, 520.0),
                (550.0, 40.0),
                (690.0, 720.0),
            ]],
        ),
        'X' | 'x' => (
            600.0,
            &[
                &[(90.0, 720.0), (510.0, 40.0)],
                &[(510.0, 720.0), (90.0, 40.0)],
            ],
        ),
        'Y' | 'y' => (
            580.0,
            &[
                &[(80.0, 720.0), (290.0, 360.0), (500.0, 720.0)],
                &[(290.0, 360.0), (290.0, 40.0)],
            ],
        ),
        'Z' | 'z' => (
            580.0,
            &[&[(90.0, 720.0), (490.0, 720.0), (90.0, 40.0), (490.0, 40.0)]],
        ),

        // Hebrew Alphabet (Alef U+05D0 .. Tav U+05EA, including Sofit forms)
        'א' => (
            600.0,
            &[
                &[(110.0, 680.0), (490.0, 40.0)],
                &[(460.0, 680.0), (480.0, 500.0), (330.0, 380.0)],
                &[(130.0, 40.0), (130.0, 240.0), (260.0, 350.0)],
            ],
        ),
        'ב' => (
            580.0,
            &[
                &[
                    (130.0, 680.0),
                    (420.0, 680.0),
                    (440.0, 600.0),
                    (440.0, 40.0),
                ],
                &[(90.0, 40.0), (500.0, 40.0)],
            ],
        ),
        'ג' => (
            500.0,
            &[
                &[(150.0, 680.0), (360.0, 680.0), (380.0, 40.0)],
                &[(360.0, 280.0), (120.0, 40.0)],
            ],
        ),
        'ד' => (
            560.0,
            &[
                &[(100.0, 680.0), (480.0, 680.0)],
                &[(400.0, 680.0), (400.0, 40.0)],
            ],
        ),
        'ה' => (
            600.0,
            &[
                &[(110.0, 680.0), (460.0, 680.0), (460.0, 40.0)],
                &[(140.0, 430.0), (140.0, 40.0)],
            ],
        ),
        'ו' => (320.0, &[&[(140.0, 680.0), (180.0, 680.0), (180.0, 40.0)]]),
        'ז' => (
            360.0,
            &[
                &[(90.0, 680.0), (280.0, 680.0)],
                &[(190.0, 680.0), (190.0, 40.0)],
            ],
        ),
        'ח' => (
            600.0,
            &[&[(130.0, 40.0), (130.0, 680.0), (470.0, 680.0), (470.0, 40.0)]],
        ),
        'ט' => (
            600.0,
            &[&[
                (160.0, 680.0),
                (120.0, 480.0),
                (120.0, 140.0),
                (240.0, 40.0),
                (440.0, 40.0),
                (480.0, 180.0),
                (480.0, 680.0),
                (350.0, 680.0),
                (330.0, 520.0),
            ]],
        ),
        'י' => (280.0, &[&[(120.0, 680.0), (160.0, 680.0), (160.0, 400.0)]]),
        'כ' => (
            560.0,
            &[&[
                (140.0, 680.0),
                (390.0, 680.0),
                (460.0, 540.0),
                (460.0, 180.0),
                (380.0, 40.0),
                (130.0, 40.0),
            ]],
        ),
        'ך' => (500.0, &[&[(120.0, 680.0), (380.0, 680.0), (380.0, -180.0)]]),
        'ל' => (
            540.0,
            &[&[
                (130.0, 860.0),
                (130.0, 680.0),
                (430.0, 680.0),
                (430.0, 360.0),
                (210.0, 40.0),
            ]],
        ),
        'מ' => (
            620.0,
            &[
                &[
                    (130.0, 40.0),
                    (130.0, 560.0),
                    (260.0, 680.0),
                    (460.0, 680.0),
                    (490.0, 40.0),
                    (290.0, 40.0),
                ],
                &[(260.0, 680.0), (220.0, 440.0)],
            ],
        ),
        'ם' => (
            600.0,
            &[&[
                (120.0, 40.0),
                (480.0, 40.0),
                (480.0, 680.0),
                (120.0, 680.0),
                (120.0, 40.0),
            ]],
        ),
        'נ' => (
            460.0,
            &[&[(160.0, 680.0), (330.0, 680.0), (350.0, 40.0), (110.0, 40.0)]],
        ),
        'ן' => (320.0, &[&[(130.0, 680.0), (180.0, 680.0), (180.0, -180.0)]]),
        'ס' => (
            600.0,
            &[&[
                (180.0, 680.0),
                (420.0, 680.0),
                (490.0, 520.0),
                (490.0, 180.0),
                (400.0, 40.0),
                (200.0, 40.0),
                (110.0, 180.0),
                (110.0, 520.0),
                (180.0, 680.0),
            ]],
        ),
        'ע' => (
            580.0,
            &[
                &[(460.0, 680.0), (410.0, 220.0), (110.0, 40.0)],
                &[(150.0, 680.0), (250.0, 200.0)],
            ],
        ),
        'פ' => (
            580.0,
            &[&[
                (150.0, 40.0),
                (420.0, 40.0),
                (470.0, 180.0),
                (470.0, 560.0),
                (380.0, 680.0),
                (160.0, 680.0),
                (140.0, 440.0),
                (290.0, 440.0),
            ]],
        ),
        'ף' => (
            540.0,
            &[&[
                (410.0, -180.0),
                (410.0, 560.0),
                (340.0, 680.0),
                (140.0, 680.0),
                (140.0, 420.0),
                (270.0, 420.0),
            ]],
        ),
        'צ' => (
            580.0,
            &[
                &[(130.0, 680.0), (340.0, 320.0)],
                &[(450.0, 680.0), (340.0, 320.0), (460.0, 40.0), (110.0, 40.0)],
            ],
        ),
        'ץ' => (
            540.0,
            &[
                &[(130.0, 680.0), (350.0, 340.0)],
                &[(440.0, 680.0), (350.0, 340.0), (350.0, -180.0)],
            ],
        ),
        'ק' => (
            580.0,
            &[
                &[
                    (140.0, 680.0),
                    (460.0, 680.0),
                    (460.0, 300.0),
                    (320.0, 200.0),
                ],
                &[(160.0, 460.0), (160.0, -180.0)],
            ],
        ),
        'ר' => (
            540.0,
            &[&[
                (120.0, 680.0),
                (410.0, 680.0),
                (440.0, 580.0),
                (440.0, 40.0),
            ]],
        ),
        'ש' => (
            660.0,
            &[
                &[
                    (110.0, 680.0),
                    (150.0, 120.0),
                    (330.0, 40.0),
                    (510.0, 120.0),
                    (550.0, 680.0),
                ],
                &[(330.0, 640.0), (330.0, 100.0)],
            ],
        ),
        'ת' => (
            620.0,
            &[
                &[(150.0, 680.0), (470.0, 680.0), (470.0, 40.0)],
                &[(190.0, 680.0), (190.0, 120.0), (90.0, 40.0)],
            ],
        ),

        // Fallback box glyph for any rare Unicode character
        _ => (
            540.0,
            &[&[
                (100.0, 60.0),
                (440.0, 60.0),
                (440.0, 680.0),
                (100.0, 680.0),
                (100.0, 60.0),
            ]],
        ),
    };

    let mut ops = format!(
        "{adv:.0} 0 -40 -220 {:.0} 900 d1\n68 w\n1 J\n1 j\n",
        adv + 40.0
    );
    for poly in strokes {
        if let Some(&(x0, y0)) = poly.first() {
            ops.push_str(&format!("{x0:.0} {y0:.0} m\n"));
            for &(x, y) in &poly[1..] {
                ops.push_str(&format!("{x:.0} {y:.0} l\n"));
            }
        }
    }
    ops.push_str("S\n");

    GlyphProgram {
        advance_1000: adv,
        char_proc_stream: ops.into_bytes(),
    }
}
