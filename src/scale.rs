//! Architectural Scale Calibration & Mandatory Human Confirmation (`DESIGN.md` §5).
//!
//! Combines three independent evidence channels on a vector PDF sheet:
//! 1. **Title-Block & Sheet Scale Notes**: `"1:50"`, `"1:100"`, `"קנ״מ 1:50"`, `"קנה מידה 1:200"`, `"SCALE 1:50"`.
//! 2. **Written Dimension Callouts vs. Drawn Vector Lengths**: numeric labels (`400`, `320`, `3.20`, `4000`)
//!    paired with nearby parallel vector dimension baselines (with optional extension ticks).
//! 3. **Standard Door Swing Radii**: reconstructed quarter-circle `Arc` entities paired with door-leaf
//!    lines whose radius at standard scale `1:S` falls within architectural door widths (`70–100 cm`).
//!
//! Per `DESIGN.md` §5, `ScaleProposal::requires_user_confirmation` is **ALWAYS** `true`.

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
        || s.contains("קנ'מ")
        || s.contains("קנה מידה")
        || s.contains("ק.נ.מ")
        || s.contains("מ״נק")
        || s.contains("מ\"נק")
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
struct LineCandidate {
    p0: Point2,
    p1: Point2,
    mid: Point2,
    len_pt: f64,
    angle_mod_pi: f64,
    ux: f64,
    uy: f64,
}

fn collect_dimension_callout_evidence(entities: &[CadEntity], out: &mut Vec<ScaleEvidence>) {
    let lines: Vec<LineCandidate> = entities
        .iter()
        .filter_map(|e| match e {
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
                Some(LineCandidate {
                    p0: *start,
                    p1: *end,
                    mid: start.midpoint(*end),
                    len_pt: len,
                    angle_mod_pi: dy.atan2(dx).rem_euclid(PI),
                    ux: dx,
                    uy: dy,
                })
            }
            _ => None,
        })
        .collect();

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

        // Approximate visual center of the text span along its baseline
        let text_center = Point2::new(
            position.x + 0.5 * width_pt * rotation_rad.cos(),
            position.y + 0.5 * width_pt * rotation_rad.sin(),
        );
        let text_angle = rotation_rad.rem_euclid(PI);

        // Find the closest parallel vector line segment whose midpoint aligns with `text_center`
        // and optionally has extension ticks at its endpoints!
        let mut best_line: Option<(&LineCandidate, bool, f64)> = None;
        for ln in &lines {
            let d_ang = {
                let d = (ln.angle_mod_pi - text_angle).abs().rem_euclid(PI);
                d.min(PI - d)
            };
            if d_ang > 0.12 {
                continue;
            }
            let perp =
                ((text_center.x - ln.mid.x) * (-ln.uy) + (text_center.y - ln.mid.y) * ln.ux).abs();
            let along =
                ((text_center.x - ln.mid.x) * ln.ux + (text_center.y - ln.mid.y) * ln.uy).abs();

            let max_perp = (font_size_pt * 3.2).max(24.0);
            if perp <= max_perp && along <= ln.len_pt * 0.35 {
                let has_ticks = has_dimension_ticks(ln, entities);
                let score = perp + along * 0.5 - if has_ticks { 15.0 } else { 0.0 };
                if best_line.map_or(true, |(_, _, best_s)| score < best_s) {
                    best_line = Some((ln, has_ticks, score));
                }
            }
        }

        let Some((matched_line, has_ticks, _)) = best_line else {
            continue;
        };

        // Test which candidate unit interpretation snaps cleanly to a standard architectural scale
        let mut best_match: Option<(u32, f64, &str, f64)> = None;
        for (meters, unit_label) in &candidates_m {
            let raw_m_per_pt = meters / matched_line.len_pt;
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
            let base_conf = if has_ticks { 0.92 } else { 0.84 };
            let conf = (base_conf * (1.0 - rel_err * 6.0)).clamp(0.50, 0.94);
            out.push(ScaleEvidence {
                kind: ScaleEvidenceKind::DimensionCallout,
                implied_scale_denominator: denom,
                implied_meter_per_pdf_point: meters / matched_line.len_pt,
                confidence: conf,
                description_he: format!(
                    "קו מידה \"{}\" ({meters:.2} מ׳, {unit_label}) באורך {:.2} נק׳ מתאים לקנ״מ 1:{denom}",
                    text.trim(),
                    matched_line.len_pt
                ),
                description_en: format!(
                    "Dimension callout \"{}\" ({meters:.2} m, {unit_label}) over {:.2} pt vector line matches 1:{denom}",
                    text.trim(),
                    matched_line.len_pt
                ),
                location_pt: Some(matched_line.mid),
            });
        }
    }
}

fn has_dimension_ticks(dim_line: &LineCandidate, entities: &[CadEntity]) -> bool {
    let mut ticks_at_p0 = false;
    let mut ticks_at_p1 = false;
    for ent in entities {
        if let CadEntity::Line { start, end, .. } = ent {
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
                // Ensure tick is angled relative to dimension line (typically 45° or 90°)
                let dx = (end.x - start.x) / len;
                let dy = (end.y - start.y) / len;
                let dot = (dx * dim_line.ux + dy * dim_line.uy).abs();
                if dot <= 0.85 {
                    if near_p0 {
                        ticks_at_p0 = true;
                    }
                    if near_p1 {
                        ticks_at_p1 = true;
                    }
                }
            }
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

fn parse_dimension_callout_meters(raw: &str) -> Vec<(f64, &'static str)> {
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
// Evidence Consensus & Mandatory Human Confirmation Gate (`DESIGN.md` §5)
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
        // Mandatory per DESIGN.md §5: scale on a PDF is ALWAYS confirmed by a person!
        requires_user_confirmation: true,
    }
}
