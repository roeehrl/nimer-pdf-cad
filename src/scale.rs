//! Architectural Scale Calibration & Mandatory Human Confirmation.
//!
//! Combines three independent evidence channels on a vector PDF sheet:
//! 1. **Title-Block & Sheet Scale Notes**: `"1:50"`, `"1:100"`, `"קנ״מ 1:50"`, `"קנה מידה 1:200"`, `"SCALE 1:50"`.
//! 2. **Written Dimension Callouts vs. Drawn Vector Lengths**: numeric labels (`400`, `320`, `3.20`, `4000`)
//!    paired with nearby parallel vector dimension baselines (with optional extension ticks).
//! 3. **Standard Door Swing Radii**: reconstructed quarter-circle `Arc` entities paired with door-leaf
//!    lines whose radius at standard scale `1:S` falls within architectural door widths (`70–100 cm`).
//!
//! `ScaleProposal::requires_user_confirmation` is **ALWAYS** `true`.

use crate::types::{CadEntity, Point2, ScaleEvidence, ScaleEvidenceKind, ScaleProposal, M_PER_PT};
use std::collections::BTreeMap;
use std::f64::consts::PI;

/// Standard metric architectural & site-plan scale denominators `S` (`1 : S`).
pub const STANDARD_ARCHITECTURAL_SCALES: &[u32] = &[
    5, 10, 20, 25, 50, 75, 100, 125, 200, 250, 500, 1000, 1250, 2500, 5000,
];

/// Calibrates the architectural scale of a PDF sheet from its reconstructed CAD entities.
pub fn calibrate_sheet_scale(
    entities: &[CadEntity],
    sheet_width_pt: f64,
    sheet_height_pt: f64,
) -> ScaleProposal {
    let mut evidence: Vec<ScaleEvidence> = Vec::new();

    // 1. Scan title-block & sheet notes for explicit scale ratios ("1:50", "קנ״מ 1:50", etc.)
    collect_title_block_scale_notes(entities, sheet_width_pt, sheet_height_pt, &mut evidence);

    // 2. Compare written numeric dimension callouts against nearby parallel vector dimension lines
    collect_dimension_callout_evidence(entities, &mut evidence);

    // 3. Detect standard architectural door swing arcs (70..100 cm leaf width)
    collect_door_swing_evidence(entities, &mut evidence);

    fuse_scale_evidence(evidence)
}

// ---------------------------------------------------------------------------
// Channel 1: Title-Block & Note Scale Scanner
// ---------------------------------------------------------------------------

fn collect_title_block_scale_notes(
    entities: &[CadEntity],
    sheet_width_pt: f64,
    sheet_height_pt: f64,
    out: &mut Vec<ScaleEvidence>,
) {
    for ent in entities {
        let CadEntity::Text {
            text,
            raw_text,
            position,
            ..
        } = ent
        else {
            continue;
        };

        let has_keyword = has_scale_keyword(text) || has_scale_keyword(raw_text);
        let in_title_block_zone = position.y <= sheet_height_pt * 0.25
            || position.x >= sheet_width_pt * 0.72
            || position.x <= sheet_width_pt * 0.28;

        for candidate in [text.as_str(), raw_text.as_str()] {
            for denom in extract_scale_denominators(candidate, has_keyword) {
                // Deduplicate identical denominator at exact same text position
                let already = out.iter().any(|e| {
                    e.kind == ScaleEvidenceKind::TitleBlockNote
                        && e.implied_scale_denominator == denom
                        && e.location_pt
                            .is_some_and(|p| p.distance_to(*position) < 2.0)
                });
                if already {
                    continue;
                }

                let conf = match (has_keyword, in_title_block_zone) {
                    (true, true) => 0.90,
                    (true, false) => 0.85,
                    (false, true) => 0.72,
                    (false, false) => 0.60,
                };
                out.push(ScaleEvidence {
                    kind: ScaleEvidenceKind::TitleBlockNote,
                    implied_scale_denominator: denom,
                    implied_meter_per_pdf_point: M_PER_PT * denom as f64,
                    confidence: conf,
                    description_he: format!(
                        "הערת קנה מידה בגיליון: \"{}\" -> 1:{denom}",
                        text.trim()
                    ),
                    description_en: format!(
                        "Sheet scale note \"{}\" indicates 1:{denom}",
                        text.trim()
                    ),
                    location_pt: Some(*position),
                });
            }
        }
    }
}

fn has_scale_keyword(s: &str) -> bool {
    let lower = s.to_lowercase();
    lower.contains("scale")
        || s.contains("קנ״מ")
        || s.contains("קנ\"מ")
        || s.contains("קנ''מ")
        || s.contains("קנ'מ")
        || s.contains("קנה מידה")
        || s.contains("ק.נ.מ")
        || s.contains("מ״נק")
        || s.contains("מ\"נק")
        || s.contains("מ''נק")
}

fn extract_scale_denominators(s: &str, allow_reversed_rtl_ratio: bool) -> Vec<u32> {
    let mut found = Vec::new();
    let chars: Vec<char> = s.chars().collect();
    let n = chars.len();
    let mut i = 0;

    while i < n {
        if chars[i].is_ascii_digit() {
            let start_a = i;
            while i < n && chars[i].is_ascii_digit() {
                i += 1;
            }
            let num_a: Option<u32> = s_slice(&chars, start_a, i).parse().ok();

            let mut j = i;
            while j < n && chars[j] == ' ' {
                j += 1;
            }
            if j < n && (chars[j] == ':' || (allow_reversed_rtl_ratio && chars[j] == '/')) {
                j += 1;
                while j < n && chars[j] == ' ' {
                    j += 1;
                }
                let start_b = j;
                while j < n && chars[j].is_ascii_digit() {
                    j += 1;
                }
                if j > start_b {
                    // Make sure this isn't a time stamp like 12:30:00
                    let followed_by_colon = j < n && chars[j] == ':';
                    if !followed_by_colon {
                        if let (Some(a), Ok(b)) =
                            (num_a, s_slice(&chars, start_b, j).parse::<u32>())
                        {
                            if a == 1
                                && STANDARD_ARCHITECTURAL_SCALES.contains(&b)
                                && !found.contains(&b)
                            {
                                found.push(b);
                            } else if allow_reversed_rtl_ratio
                                && b == 1
                                && STANDARD_ARCHITECTURAL_SCALES.contains(&a)
                                && !found.contains(&a)
                            {
                                found.push(a);
                            }
                        }
                    }
                    i = j;
                    continue;
                }
            }
        } else {
            i += 1;
        }
    }
    found
}

fn s_slice(chars: &[char], start: usize, end: usize) -> String {
    chars[start..end].iter().collect()
}

// ---------------------------------------------------------------------------
// Channel 2: Written Dimension Callouts vs. Drawn Vector Lengths
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub(crate) struct DimLineCandidate {
    pub p0: Point2,
    pub p1: Point2,
    pub mid: Point2,
    pub len_pt: f64,
    pub angle_mod_pi: f64,
    pub ux: f64,
    pub uy: f64,
    pub entity_index: usize,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct MatchedDimension {
    pub p1: Point2,
    pub p2: Point2,
    pub dim_line_point: Point2,
    pub drawn_length_pt: f64,
    pub has_ticks: bool,
    pub line_entity_index: usize,
}

pub(crate) fn collect_dim_line_candidates(entities: &[CadEntity]) -> Vec<DimLineCandidate> {
    entities
        .iter()
        .enumerate()
        .filter_map(|(idx, e)| match e {
            CadEntity::Line {
                start,
                end,
                is_logical_dashed: false,
                ..
            } => {
                let len = start.distance_to(*end);
                if len < 14.0 {
                    return None;
                }
                let mut dx = (end.x - start.x) / len;
                let mut dy = (end.y - start.y) / len;
                if dy < -1e-9 || (dy.abs() <= 1e-9 && dx < 0.0) {
                    dx = -dx;
                    dy = -dy;
                }
                Some(DimLineCandidate {
                    p0: *start,
                    p1: *end,
                    mid: start.midpoint(*end),
                    len_pt: len,
                    angle_mod_pi: dy.atan2(dx).rem_euclid(PI),
                    ux: dx,
                    uy: dy,
                    entity_index: idx,
                })
            }
            _ => None,
        })
        .collect()
}

pub(crate) fn match_dimension_line_for_text(
    text_pos: Point2,
    width_pt: f64,
    font_size_pt: f64,
    rotation_rad: f64,
    lines: &[DimLineCandidate],
    entities: &[CadEntity],
) -> Option<MatchedDimension> {
    let text_center = Point2::new(
        text_pos.x + 0.5 * width_pt * rotation_rad.cos(),
        text_pos.y + 0.5 * width_pt * rotation_rad.sin(),
    );
    let text_angle = rotation_rad.rem_euclid(PI);

    let mut best_line: Option<(&DimLineCandidate, bool, f64)> = None;
    for ln in lines {
        let d_ang = {
            let d = (ln.angle_mod_pi - text_angle).abs().rem_euclid(PI);
            d.min(PI - d)
        };
        if d_ang > 0.12 {
            continue;
        }
        let perp =
            ((text_center.x - ln.mid.x) * (-ln.uy) + (text_center.y - ln.mid.y) * ln.ux).abs();
        let along = ((text_center.x - ln.mid.x) * ln.ux + (text_center.y - ln.mid.y) * ln.uy).abs();

        let max_perp = (font_size_pt * 3.2).max(24.0);
        // Allow slightly shifted/overflowing labels on short dimension baselines (e.g. "90" / "0.60").
        let max_along = (ln.len_pt * 0.35).max(font_size_pt * 1.5).max(16.0);
        if perp <= max_perp && along <= max_along {
            let has_ticks = has_dimension_ticks(ln, entities);
            let score = perp + along * 0.5 - if has_ticks { 15.0 } else { 0.0 };
            if best_line.map_or(true, |(_, _, best_s)| score < best_s) {
                best_line = Some((ln, has_ticks, score));
            }
        }
    }

    let (ln, has_ticks, _) = best_line?;
    let (wp1, wp2) = find_witness_endpoints(ln, entities).unwrap_or((ln.p0, ln.p1));
    Some(MatchedDimension {
        p1: wp1,
        p2: wp2,
        dim_line_point: ln.mid,
        drawn_length_pt: ln.len_pt,
        has_ticks,
        line_entity_index: ln.entity_index,
    })
}

fn find_witness_endpoints(
    ln: &DimLineCandidate,
    entities: &[CadEntity],
) -> Option<(Point2, Point2)> {
    let mut cands_p0: Vec<(Point2, f64, f64)> = Vec::new(); // (far_pt, far_dist, line_width_pt)
    let mut cands_p1: Vec<(Point2, f64, f64)> = Vec::new();
    let nx = -ln.uy;
    let ny = ln.ux;

    for (idx, ent) in entities.iter().enumerate() {
        if idx == ln.entity_index {
            continue;
        }
        if let CadEntity::Line {
            start, end, style, ..
        } = ent
        {
            let len = start.distance_to(*end);
            if !(3.0..=240.0).contains(&len) {
                continue;
            }
            let dx = (end.x - start.x) / len;
            let dy = (end.y - start.y) / len;
            // Witness extension lines are roughly perpendicular to the dimension baseline.
            let dot = (dx * ln.ux + dy * ln.uy).abs();
            if dot > 0.25 {
                continue;
            }
            for (end_pt, cands) in [(ln.p0, &mut cands_p0), (ln.p1, &mut cands_p1)] {
                if point_to_segment_dist(end_pt, *start, *end) <= 2.5 {
                    // Pick the endpoint of the witness line farther from the dimension line.
                    let d_start = ((start.x - end_pt.x) * nx + (start.y - end_pt.y) * ny).abs();
                    let d_end = ((end.x - end_pt.x) * nx + (end.y - end_pt.y) * ny).abs();
                    let (far_pt, far_dist) = if d_start >= d_end {
                        (*start, d_start)
                    } else {
                        (*end, d_end)
                    };
                    if far_dist >= 3.0 {
                        cands.push((far_pt, far_dist, style.line_width_pt));
                    }
                }
            }
        }
    }

    // Prefer thin, symmetric witness-line pairs over thick or asymmetric architectural walls.
    let mut best_pair: Option<((Point2, Point2), f64)> = None;
    for &(p0, d0, w0) in &cands_p0 {
        for &(p1, d1, w1) in &cands_p1 {
            let max_d = d0.max(d1).max(1.0);
            let sym_penalty = ((d0 - d1).abs() / max_d) * 10.0;
            let width_penalty = (w0 + w1) * 4.0 + (w0 - w1).abs() * 6.0;
            // Slightly prefer longer witness lines only among equally thin symmetric candidates.
            let score = width_penalty + sym_penalty - (d0 + d1) * 0.01;
            if best_pair.map_or(true, |(_, bs)| score < bs) {
                best_pair = Some(((p0, p1), score));
            }
        }
    }
    best_pair.map(|(pts, _)| pts)
}

fn collect_dimension_callout_evidence(entities: &[CadEntity], out: &mut Vec<ScaleEvidence>) {
    let lines = collect_dim_line_candidates(entities);
    if lines.is_empty() {
        return;
    }

    for ent in entities {
        let CadEntity::Text {
            text,
            position,
            width_pt,
            font_size_pt,
            rotation_rad,
            ..
        } = ent
        else {
            continue;
        };

        let candidates_m = parse_dimension_callout_meters(text);
        if candidates_m.is_empty() {
            continue;
        }

        let Some(matched) = match_dimension_line_for_text(
            *position,
            *width_pt,
            *font_size_pt,
            *rotation_rad,
            &lines,
            entities,
        ) else {
            continue;
        };

        // Test which candidate unit interpretation snaps cleanly to a standard architectural scale
        let mut best_match: Option<(u32, f64, &str, f64)> = None;
        for (meters, unit_label) in &candidates_m {
            let raw_m_per_pt = meters / matched.drawn_length_pt;
            let raw_denom = raw_m_per_pt / M_PER_PT;
            for &std_denom in STANDARD_ARCHITECTURAL_SCALES {
                let rel_err = ((raw_denom - std_denom as f64) / std_denom as f64).abs();
                if rel_err <= 0.025
                    && best_match.map_or(true, |(_, _, _, best_err)| rel_err < best_err)
                {
                    best_match = Some((std_denom, *meters, unit_label, rel_err));
                }
            }
        }

        if let Some((denom, meters, unit_label, rel_err)) = best_match {
            let base_conf = if matched.has_ticks { 0.92 } else { 0.84 };
            let conf = (base_conf * (1.0 - rel_err * 6.0)).clamp(0.50, 0.94);
            out.push(ScaleEvidence {
                kind: ScaleEvidenceKind::DimensionCallout,
                implied_scale_denominator: denom,
                implied_meter_per_pdf_point: meters / matched.drawn_length_pt,
                confidence: conf,
                description_he: format!(
                    "קו מידה \"{}\" ({meters:.2} מ׳, {unit_label}) באורך {:.2} נק׳ מתאים לקנ״מ 1:{denom}",
                    text.trim(),
                    matched.drawn_length_pt
                ),
                description_en: format!(
                    "Dimension callout \"{}\" ({meters:.2} m, {unit_label}) over {:.2} pt vector line matches 1:{denom}",
                    text.trim(),
                    matched.drawn_length_pt
                ),
                location_pt: Some(matched.dim_line_point),
            });
        }
    }
}

pub(crate) fn has_dimension_ticks(dim_line: &DimLineCandidate, entities: &[CadEntity]) -> bool {
    let mut ticks_at_p0 = false;
    let mut ticks_at_p1 = false;
    for (idx, ent) in entities.iter().enumerate() {
        if idx == dim_line.entity_index {
            continue;
        }
        match ent {
            CadEntity::Line { start, end, .. } => {
                let len = start.distance_to(*end);
                if !(1.5..=28.0).contains(&len) {
                    continue;
                }
                let near_p0 = start.distance_to(dim_line.p0) <= 3.5
                    || end.distance_to(dim_line.p0) <= 3.5
                    || point_to_segment_dist(dim_line.p0, *start, *end) <= 2.5;
                let near_p1 = start.distance_to(dim_line.p1) <= 3.5
                    || end.distance_to(dim_line.p1) <= 3.5
                    || point_to_segment_dist(dim_line.p1, *start, *end) <= 2.5;
                if near_p0 || near_p1 {
                    // Ensure tick/extension/arrow barb is angled relative to dimension line
                    let dx = (end.x - start.x) / len;
                    let dy = (end.y - start.y) / len;
                    let dot = (dx * dim_line.ux + dy * dim_line.uy).abs();
                    if dot <= 0.96 {
                        if near_p0 {
                            ticks_at_p0 = true;
                        }
                        if near_p1 {
                            ticks_at_p1 = true;
                        }
                    }
                }
            }
            // Filled triangular arrowheads are emitted as 3-vertex Hatches touching p0/p1.
            CadEntity::Hatch { loops, .. } => {
                if let Some(lp) = loops.first() {
                    if lp.len() == 3 || lp.len() == 4 {
                        if lp.iter().any(|p| p.distance_to(dim_line.p0) <= 4.0) {
                            ticks_at_p0 = true;
                        }
                        if lp.iter().any(|p| p.distance_to(dim_line.p1) <= 4.0) {
                            ticks_at_p1 = true;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    ticks_at_p0 && ticks_at_p1
}

fn point_to_segment_dist(p: Point2, a: Point2, b: Point2) -> f64 {
    let abx = b.x - a.x;
    let aby = b.y - a.y;
    let len2 = abx * abx + aby * aby;
    if len2 <= 1e-12 {
        return p.distance_to(a);
    }
    let t = (((p.x - a.x) * abx + (p.y - a.y) * aby) / len2).clamp(0.0, 1.0);
    p.distance_to(Point2::new(a.x + t * abx, a.y + t * aby))
}

pub fn parse_dimension_callout_meters(raw: &str) -> Vec<(f64, &'static str)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(':') || trimmed.contains('/') {
        return Vec::new();
    }

    // Strip optional unit suffix
    let lower = trimmed.to_lowercase();
    let (num_part, explicit_unit) = if let Some(s) = lower
        .strip_suffix("cm")
        .or_else(|| trimmed.strip_suffix("ס״מ"))
        .or_else(|| trimmed.strip_suffix("ס\"מ"))
    {
        (s.trim(), Some("cm"))
    } else if let Some(s) = lower
        .strip_suffix("mm")
        .or_else(|| trimmed.strip_suffix("מ״מ"))
        .or_else(|| trimmed.strip_suffix("מ\"מ"))
    {
        (s.trim(), Some("mm"))
    } else if let Some(s) = lower
        .strip_suffix('m')
        .or_else(|| trimmed.strip_suffix("מ׳"))
        .or_else(|| trimmed.strip_suffix("מ'"))
    {
        (s.trim(), Some("m"))
    } else {
        (trimmed, None)
    };

    // Normalize decimal commas (e.g. "3,20" -> "3.20") when no dot is present
    // and there are 1 or 2 fractional digits after a single comma.
    let normalized_owned;
    let num_part = if !num_part.contains('.') {
        if let Some((int_p, frac_p)) = num_part.split_once(',') {
            if !frac_p.contains(',')
                && !int_p.is_empty()
                && (1..=2).contains(&frac_p.len())
                && int_p.chars().all(|c| c.is_ascii_digit())
                && frac_p.chars().all(|c| c.is_ascii_digit())
            {
                normalized_owned = format!("{int_p}.{frac_p}");
                normalized_owned.as_str()
            } else {
                num_part
            }
        } else {
            num_part
        }
    } else {
        num_part
    };

    if num_part.is_empty() || !num_part.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return Vec::new();
    }
    let Ok(val) = num_part.parse::<f64>() else {
        return Vec::new();
    };
    if val <= 0.0 || !val.is_finite() {
        return Vec::new();
    }

    match explicit_unit {
        Some("cm") => vec![(val * 0.01, "cm")],
        Some("mm") => vec![(val * 0.001, "mm")],
        Some("m") => vec![(val, "m")],
        _ => {
            let mut out = Vec::new();
            if num_part.contains('.') {
                // e.g. "3.20", "0.90", "12.50" -> meters in architectural plans (or cm if >= 40.5)
                if (0.25..=120.0).contains(&val) {
                    out.push((val, "m"));
                }
                if (30.0..=3000.0).contains(&val) {
                    out.push((val * 0.01, "cm"));
                }
            } else {
                // Integer callout: Israeli architectural plans predominantly write centimeters ("90", "320", "450")
                if (25.0..=5000.0).contains(&val) {
                    out.push((val * 0.01, "cm"));
                }
                // Also support millimeter callouts ("900", "3200", "4500")
                if (300.0..=50_000.0).contains(&val) {
                    out.push((val * 0.001, "mm"));
                }
            }
            out
        }
    }
}

/// Parses a signed architectural spot-elevation marker (`"±0.00"`, `"+3.20"`, `"-1.50"`,
/// `"± 0.00"`, or prefixed with a Hebrew/English label such as `"מפלס ±0.00"`).
/// Returns the elevation value in meters when a valid signed decimal elevation is present.
pub fn parse_spot_elevation_m(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Check each whitespace-separated token so both standalone "±0.00" and "מפלס +3.20" match.
    for tok in trimmed.split_whitespace() {
        let stripped = tok
            .replace("%%p", "±")
            .replace("%%P", "±")
            .trim_end_matches("מ׳")
            .trim_end_matches("מ'")
            .trim_end_matches('m')
            .trim_matches(|c| matches!(c, '(' | ')' | '[' | ']' | ',' | ';'))
            .to_string();
        let (sign, rest) = if let Some(r) = stripped.strip_prefix('±') {
            (0.0, r)
        } else if let Some(r) = stripped
            .strip_prefix("+-")
            .or_else(|| stripped.strip_prefix("-+"))
        {
            (0.0, r)
        } else if let Some(r) = stripped.strip_prefix('+') {
            (1.0, r)
        } else if let Some(r) = stripped
            .strip_prefix('-')
            .or_else(|| stripped.strip_prefix('–'))
        {
            (-1.0, r)
        } else if let Some(r) = stripped.strip_suffix('±') {
            (0.0, r)
        } else if let Some(r) = stripped.strip_suffix('+') {
            (1.0, r)
        } else if let Some(r) = stripped.strip_suffix('-') {
            (-1.0, r)
        } else {
            continue;
        };
        if !rest.contains('.') {
            continue;
        }
        let mut parts = rest.split('.');
        let int_part = parts.next()?;
        let frac_part = parts.next()?;
        if parts.next().is_some()
            || int_part.is_empty()
            || frac_part.is_empty()
            || !int_part.chars().all(|c| c.is_ascii_digit())
            || !frac_part.chars().all(|c| c.is_ascii_digit())
        {
            continue;
        }
        if let Ok(mag) = rest.parse::<f64>() {
            if mag.is_finite() && mag <= 9999.0 {
                if sign == 0.0 {
                    return Some(if mag.abs() < 1e-9 { 0.0 } else { mag });
                }
                return Some(sign * mag);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Channel 3: Standard Door Swing Arc Detector (`70..100 cm`)
// ---------------------------------------------------------------------------

fn collect_door_swing_evidence(entities: &[CadEntity], out: &mut Vec<ScaleEvidence>) {
    const DOOR_SCALES: &[u32] = &[20, 25, 50, 75, 100, 200];
    const STANDARD_DOOR_WIDTHS_M: &[f64] = &[0.70, 0.75, 0.80, 0.85, 0.90, 0.95, 1.00];

    for ent in entities {
        let CadEntity::Arc {
            center,
            radius,
            start_angle_rad,
            end_angle_rad,
            sweep_rad,
            ..
        } = ent
        else {
            continue;
        };

        // Quarter-circle door swing arc (~75° to ~105°)
        if !(1.30..=1.85).contains(sweep_rad) || !(7.0..=160.0).contains(radius) {
            continue;
        }

        let arc_p0 = Point2::new(
            center.x + radius * start_angle_rad.cos(),
            center.y + radius * start_angle_rad.sin(),
        );
        let arc_p1 = Point2::new(
            center.x + radius * end_angle_rad.cos(),
            center.y + radius * end_angle_rad.sin(),
        );

        // Verify presence of a radial door-leaf line connecting hinge `center` to `arc_p0` or `arc_p1`
        let has_door_leaf = entities.iter().any(|other| {
            if let CadEntity::Line { start, end, .. } = other {
                let d_len = (start.distance_to(*end) - radius).abs();
                if d_len > radius * 0.12 + 2.0 {
                    return false;
                }
                let hinge_tol = 3.0_f64.max(radius * 0.08);
                let tip_tol = 3.5_f64.max(radius * 0.08);
                (start.distance_to(*center) <= hinge_tol
                    && (end.distance_to(arc_p0) <= tip_tol || end.distance_to(arc_p1) <= tip_tol))
                    || (end.distance_to(*center) <= hinge_tol
                        && (start.distance_to(arc_p0) <= tip_tol
                            || start.distance_to(arc_p1) <= tip_tol))
            } else {
                false
            }
        });

        if !has_door_leaf {
            continue;
        }

        for &denom in DOOR_SCALES {
            let width_m = radius * M_PER_PT * denom as f64;
            if (0.68..=1.03).contains(&width_m) {
                let nearest_std = STANDARD_DOOR_WIDTHS_M
                    .iter()
                    .copied()
                    .min_by(|a, b| {
                        (width_m - a)
                            .abs()
                            .partial_cmp(&(width_m - b).abs())
                            .unwrap()
                    })
                    .unwrap_or(0.80);
                let diff_cm = ((width_m - nearest_std) * 100.0).abs();
                let conf = if diff_cm <= 1.2 { 0.78 } else { 0.66 };

                out.push(ScaleEvidence {
                    kind: ScaleEvidenceKind::DoorSwingArc,
                    implied_scale_denominator: denom,
                    implied_meter_per_pdf_point: M_PER_PT * denom as f64,
                    confidence: conf,
                    description_he: format!(
                        "קשת פתיחת דלת ברדיוס {:.2} נק׳ מתאימה לכנף דלת {:.0} ס״מ בקנ״מ 1:{denom}",
                        radius,
                        width_m * 100.0
                    ),
                    description_en: format!(
                        "Door swing arc (radius {:.2} pt) corresponds to {:.0} cm door leaf at 1:{denom}",
                        radius,
                        width_m * 100.0
                    ),
                    location_pt: Some(*center),
                });
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Evidence Consensus & Mandatory Human Confirmation Gate
// ---------------------------------------------------------------------------

fn fuse_scale_evidence(evidence: Vec<ScaleEvidence>) -> ScaleProposal {
    if evidence.is_empty() {
        return ScaleProposal {
            suggested_scale: None,
            scale_denominator: None,
            meter_per_pdf_point: None,
            confidence: 0.0,
            evidence,
            conflicts: Vec::new(),
            requires_user_confirmation: true,
        };
    }

    // Group votes by scale denominator, computing distinct channel coverage & weighted score
    let mut scores_by_denom: BTreeMap<u32, f64> = BTreeMap::new();
    let mut channels_by_denom: BTreeMap<u32, (bool, bool, bool)> = BTreeMap::new();

    for ev in &evidence {
        let entry = scores_by_denom
            .entry(ev.implied_scale_denominator)
            .or_insert(0.0);
        // Geometric dimension callouts carry highest authority when printed sheets are rescaled
        let weight = match ev.kind {
            ScaleEvidenceKind::DimensionCallout => 1.35,
            ScaleEvidenceKind::TitleBlockNote => 1.10,
            ScaleEvidenceKind::DoorSwingArc => 0.75,
        };
        *entry += ev.confidence * weight;

        let ch = channels_by_denom
            .entry(ev.implied_scale_denominator)
            .or_insert((false, false, false));
        match ev.kind {
            ScaleEvidenceKind::TitleBlockNote => ch.0 = true,
            ScaleEvidenceKind::DimensionCallout => ch.1 = true,
            ScaleEvidenceKind::DoorSwingArc => ch.2 = true,
        }
    }

    let (&best_denom, _) = scores_by_denom
        .iter()
        .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
        .unwrap();

    // Check for dangerous conflict between written title-block note and measured vector dimension!
    let mut conflicts = Vec::new();
    let title_denoms: Vec<u32> = evidence
        .iter()
        .filter(|e| e.kind == ScaleEvidenceKind::TitleBlockNote)
        .map(|e| e.implied_scale_denominator)
        .collect();
    let dim_denoms: Vec<u32> = evidence
        .iter()
        .filter(|e| e.kind == ScaleEvidenceKind::DimensionCallout)
        .map(|e| e.implied_scale_denominator)
        .collect();

    for &td in &title_denoms {
        for &dd in &dim_denoms {
            if td != dd {
                let msg = format!(
                    "Title-block note states 1:{td}, but vector dimension callout measures 1:{dd} (sheet may have been scaled during printing)"
                );
                if !conflicts.contains(&msg) {
                    conflicts.push(msg);
                }
            }
        }
    }

    let (has_note, has_dim, has_door) = channels_by_denom
        .get(&best_denom)
        .copied()
        .unwrap_or((false, false, false));
    let distinct_channels = (has_note as u8) + (has_dim as u8) + (has_door as u8);

    let max_single_conf = evidence
        .iter()
        .filter(|e| e.implied_scale_denominator == best_denom)
        .map(|e| e.confidence)
        .fold(0.0_f64, f64::max);

    let mut confidence = match distinct_channels {
        3 => (max_single_conf + 0.08).min(0.98),
        2 => (max_single_conf + 0.05).min(0.95),
        _ => max_single_conf.min(0.88),
    };
    if !conflicts.is_empty() {
        confidence = confidence.min(0.55);
    }

    ScaleProposal {
        suggested_scale: Some(format!("1:{best_denom}")),
        scale_denominator: Some(best_denom),
        meter_per_pdf_point: Some(M_PER_PT * best_denom as f64),
        confidence: (confidence * 1000.0).round() / 1000.0,
        evidence,
        conflicts,
        // Scale inferred from a PDF must ALWAYS be confirmed by a person.
        requires_user_confirmation: true,
    }
}
