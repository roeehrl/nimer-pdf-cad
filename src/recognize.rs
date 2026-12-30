//! CAD Geometry Reconstruction from Raw PDF Path & Text Primitives.
//!
//! PDF content streams lack native circle, circular arc, or logical linetype entities:
//! - Circles and door-swing arcs arrive as 1–4 cubic Bézier splines (`c`/`v`/`y`) or
//!   multi-segment tessellated polylines (`m`/`l`...).
//! - Dashed hidden/overhead lines often arrive exploded into dozens of short collinear
//!   line segments when the originating plot driver flattens linetypes.
//!
//! This module reconstructs exact `Circle`, `Arc`, joined dashed `Line`, `Polyline`, and
//! `Hatch` entities within strict geometric residual tolerances.

use crate::scale::{
    collect_dim_line_candidates, match_dimension_line_for_text, parse_dimension_callout_meters,
    parse_spot_elevation_m,
};
use crate::types::{
    normalize_angle_positive, ArcSourceKind, CadEntity, ColorRgba, Point2, ReconstructionStats,
    StrokeStyle,
};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

/// Tunable geometric tolerances for PDF -> CAD entity reconstruction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecognizeConfig {
    /// Maximum radial residual (in PDF points) when fitting circles/arcs to cubic Béziers.
    pub bezier_arc_tolerance_pt: f64,
    /// Maximum perpendicular deviation (in PDF points) when joining collinear broken dashes.
    pub dash_collinear_tolerance_pt: f64,
    /// Maximum angular difference (in radians) between collinear dash segments.
    pub dash_angle_tolerance_rad: f64,
    /// Maximum single dash segment length (in PDF points) eligible for broken-dash joining.
    pub max_dash_segment_pt: f64,
    /// Maximum gap length (in PDF points) between consecutive dashes.
    pub max_dash_gap_pt: f64,
    /// Minimum number of collinear dash segments required to form a reconstructed dashed line.
    pub min_dash_count: usize,
    /// Minimum segment count to test a polyline for tessellated arc/circle reconstruction.
    pub min_polyline_arc_segments: usize,
}

impl Default for RecognizeConfig {
    fn default() -> Self {
        Self {
            bezier_arc_tolerance_pt: 0.06,
            dash_collinear_tolerance_pt: 0.18,
            dash_angle_tolerance_rad: 0.015, // ~0.86 deg
            max_dash_segment_pt: 42.0,       // ~14.8 mm on paper
            max_dash_gap_pt: 28.0,           // ~9.9 mm on paper
            min_dash_count: 3,
            min_polyline_arc_segments: 6,
        }
    }
}

/// Raw path segment after CTM transformation into PDF page space (points).
#[derive(Debug, Clone)]
pub enum RawSegment {
    Line(Point2, Point2),
    Cubic(Point2, Point2, Point2, Point2),
}

/// A contiguous subpath extracted from a PDF path construction sequence.
#[derive(Debug, Clone)]
pub struct RawSubpath {
    pub segments: Vec<RawSegment>,
    pub closed: bool,
}

/// A painted path operation from the PDF graphics interpreter.
#[derive(Debug, Clone)]
pub struct RawPaintedPath {
    pub subpaths: Vec<RawSubpath>,
    pub stroke: Option<StrokeStyle>,
    pub fill: Option<ColorRgba>,
    pub even_odd_fill: bool,
    pub layer: Option<String>,
}

/// Raw positioned glyph / text span extracted by the PDF text interpreter.
#[derive(Debug, Clone)]
pub struct RawTextRun {
    pub text: String,
    pub raw_text: String,
    pub contains_hebrew: bool,
    pub position: Point2,
    pub width_pt: f64,
    pub font_size_pt: f64,
    pub rotation_rad: f64,
    pub font_name: String,
    pub color: ColorRgba,
    pub layer: Option<String>,
}

#[derive(Debug, Clone)]
struct StrokedLineSeg {
    p0: Point2,
    p1: Point2,
    layer: Option<String>,
    style: StrokeStyle,
}

#[derive(Debug, Clone)]
struct StrokedCubicChain {
    cubics: Vec<(Point2, Point2, Point2, Point2)>,
    layer: Option<String>,
    style: StrokeStyle,
}

/// Reconstructs clean CAD entities from raw painted paths and text runs on a PDF page.
pub fn reconstruct_cad_entities(
    paths: &[RawPaintedPath],
    texts: &[RawTextRun],
    cfg: &RecognizeConfig,
) -> (Vec<CadEntity>, ReconstructionStats) {
    let mut stats = ReconstructionStats {
        raw_text_runs: texts.len(),
        ..ReconstructionStats::default()
    };

    let mut entities: Vec<CadEntity> = Vec::new();
    let mut loose_lines: Vec<StrokedLineSeg> = Vec::new();
    let mut loose_cubics: Vec<StrokedCubicChain> = Vec::new();
    let mut next_id: usize = 1;

    let mut alloc_id = |prefix: &str| -> String {
        let id = format!("pdf-{prefix}-{next_id}");
        next_id += 1;
        id
    };

    for path in paths {
        // 1. Handle filled regions as `CadEntity::Hatch`
        if path.fill.is_some() {
            stats.raw_filled_paths += 1;
            let mut loops = Vec::new();
            for sp in &path.subpaths {
                let poly = flatten_subpath_for_fill(sp);
                if poly.len() >= 3 {
                    loops.push(poly);
                }
            }
            if !loops.is_empty() {
                entities.push(CadEntity::Hatch {
                    id: alloc_id("hatch"),
                    loops,
                    fill_color: path.fill,
                    stroke_style: if path.fill.is_some() && path.stroke.is_none() {
                        None
                    } else {
                        path.stroke.clone()
                    },
                    even_odd: path.even_odd_fill,
                    layer: path.layer.clone(),
                });
                // If purely filled (not stroke+fill), move to next path; if stroke+fill (`B`),
                // also process stroked geometry below so boundaries participate in CAD snapping.
                if path.stroke.is_none() {
                    continue;
                }
            }
        }

        let Some(ref style) = path.stroke else {
            continue;
        };

        for sp in &path.subpaths {
            if sp.segments.is_empty() {
                continue;
            }
            for seg in &sp.segments {
                match seg {
                    RawSegment::Line(a, b) => {
                        if a.distance_to(*b) > 1e-4 {
                            stats.raw_line_segments += 1;
                        }
                    }
                    RawSegment::Cubic(..) => {
                        stats.raw_cubic_beziers += 1;
                    }
                }
            }

            let all_lines = sp
                .segments
                .iter()
                .all(|s| matches!(s, RawSegment::Line(..)));
            let all_cubics = sp
                .segments
                .iter()
                .all(|s| matches!(s, RawSegment::Cubic(..)));

            if all_lines {
                let mut pts: Vec<Point2> = Vec::with_capacity(sp.segments.len() + 1);
                for (idx, seg) in sp.segments.iter().enumerate() {
                    if let RawSegment::Line(a, b) = *seg {
                        if idx == 0 {
                            pts.push(a);
                        }
                        if pts.last().map_or(true, |last| last.distance_to(b) > 1e-4) {
                            pts.push(b);
                        }
                    }
                }
                let mut is_closed = sp.closed;
                if pts.len() >= 3 && pts.first().unwrap().distance_to(*pts.last().unwrap()) <= 0.05
                {
                    is_closed = true;
                    pts.pop();
                }

                if pts.len() < 2 {
                    continue;
                }

                if pts.len() == 2 && !is_closed {
                    loose_lines.push(StrokedLineSeg {
                        p0: pts[0],
                        p1: pts[1],
                        layer: path.layer.clone(),
                        style: style.clone(),
                    });
                } else {
                    // Test multi-segment polyline for tessellated Circle / Arc first!
                    let seg_count = if is_closed { pts.len() } else { pts.len() - 1 };
                    if seg_count >= cfg.min_polyline_arc_segments {
                        if let Some(fitted) = fit_tessellated_polyline_arc_or_circle(
                            &pts,
                            is_closed,
                            path.layer.clone(),
                            style.clone(),
                            &mut alloc_id,
                        ) {
                            match &fitted {
                                CadEntity::Circle { .. } => stats.reconstructed_circles += 1,
                                CadEntity::Arc { .. } => stats.reconstructed_arcs += 1,
                                _ => {}
                            }
                            entities.push(fitted);
                            continue;
                        }
                    }
                    entities.push(CadEntity::Polyline {
                        id: alloc_id("pline"),
                        vertices: pts,
                        closed: is_closed,
                        layer: path.layer.clone(),
                        style: style.clone(),
                    });
                }
            } else if all_cubics {
                // Split into tangent-continuous cubic chains (so smooth 4-spline circles stay
                // together as one chain, while sharp-cusped scalloped revision clouds split at cusps!).
                let mut current_chain: Vec<(Point2, Point2, Point2, Point2)> = Vec::new();
                for seg in &sp.segments {
                    if let RawSegment::Cubic(p0, p1, p2, p3) = *seg {
                        if let Some(&(_, _, prev_p2, prev_p3)) = current_chain.last() {
                            if prev_p3.distance_to(p0) <= 0.08
                                && tangents_compatible(prev_p2, prev_p3, p0, p1)
                            {
                                current_chain.push((p0, p1, p2, p3));
                            } else {
                                loose_cubics.push(StrokedCubicChain {
                                    cubics: std::mem::take(&mut current_chain),
                                    layer: path.layer.clone(),
                                    style: style.clone(),
                                });
                                current_chain.push((p0, p1, p2, p3));
                            }
                        } else {
                            current_chain.push((p0, p1, p2, p3));
                        }
                    }
                }
                if !current_chain.is_empty() {
                    loose_cubics.push(StrokedCubicChain {
                        cubics: current_chain,
                        layer: path.layer.clone(),
                        style: style.clone(),
                    });
                }
            } else {
                // Mixed line + cubic subpath (e.g., rounded rectangle, closed door sector, etc.):
                // decompose lines into loose_lines and tangent-smooth cubics into loose_cubics!
                let mut current_chain: Vec<(Point2, Point2, Point2, Point2)> = Vec::new();
                for seg in &sp.segments {
                    match *seg {
                        RawSegment::Line(a, b) => {
                            if !current_chain.is_empty() {
                                loose_cubics.push(StrokedCubicChain {
                                    cubics: std::mem::take(&mut current_chain),
                                    layer: path.layer.clone(),
                                    style: style.clone(),
                                });
                            }
                            if a.distance_to(b) > 1e-4 {
                                loose_lines.push(StrokedLineSeg {
                                    p0: a,
                                    p1: b,
                                    layer: path.layer.clone(),
                                    style: style.clone(),
                                });
                            }
                        }
                        RawSegment::Cubic(p0, p1, p2, p3) => {
                            if let Some(&(_, _, prev_p2, prev_p3)) = current_chain.last() {
                                if prev_p3.distance_to(p0) <= 0.08
                                    && tangents_compatible(prev_p2, prev_p3, p0, p1)
                                {
                                    current_chain.push((p0, p1, p2, p3));
                                } else {
                                    loose_cubics.push(StrokedCubicChain {
                                        cubics: std::mem::take(&mut current_chain),
                                        layer: path.layer.clone(),
                                        style: style.clone(),
                                    });
                                    current_chain.push((p0, p1, p2, p3));
                                }
                            } else {
                                current_chain.push((p0, p1, p2, p3));
                            }
                        }
                    }
                }
                if !current_chain.is_empty() {
                    loose_cubics.push(StrokedCubicChain {
                        cubics: current_chain,
                        layer: path.layer.clone(),
                        style: style.clone(),
                    });
                }
            }
        }
    }

    // 2. Merge endpoint-adjacent tangent-continuous cubic chains across separate `S` calls
    //    (e.g., 4 separately stroked quarter-circle splines on the same layer).
    let merged_cubics = merge_adjacent_cubic_chains(loose_cubics);

    // 3. Fit exact Circle / Arc to cubic Bézier chains; preserve non-circular splines as `CubicBezier`.
    for chain in merged_cubics {
        if let Some(fitted) = fit_cubic_chain_to_arc_or_circle(
            &chain.cubics,
            chain.layer.clone(),
            chain.style.clone(),
            cfg.bezier_arc_tolerance_pt,
            &mut alloc_id,
        ) {
            match &fitted {
                CadEntity::Circle { .. } => stats.reconstructed_circles += 1,
                CadEntity::Arc { .. } => stats.reconstructed_arcs += 1,
                _ => {}
            }
            entities.push(fitted);
        } else {
            for (p0, p1, p2, p3) in chain.cubics {
                entities.push(CadEntity::CubicBezier {
                    id: alloc_id("bezier"),
                    p0,
                    p1,
                    p2,
                    p3,
                    layer: chain.layer.clone(),
                    style: chain.style.clone(),
                });
            }
        }
    }

    // 4. Reconstruct broken collinear dashed lines (`join_dashes`), emitting remaining lines intact.
    let (line_entities, joined_count, consumed_count) =
        join_dashes(loose_lines, cfg, &mut alloc_id);
    stats.joined_dashed_lines = joined_count;
    stats.dash_segments_consumed = consumed_count;
    entities.extend(line_entities);

    // 5. Append text entities
    for tr in texts {
        entities.push(CadEntity::Text {
            id: alloc_id("text"),
            text: tr.text.clone(),
            raw_text: tr.raw_text.clone(),
            contains_hebrew: tr.contains_hebrew,
            position: tr.position,
            width_pt: tr.width_pt,
            font_size_pt: tr.font_size_pt,
            rotation_rad: tr.rotation_rad,
            font_name: tr.font_name.clone(),
            color: tr.color,
            layer: tr.layer.clone(),
        });
    }

    // 6. Recognize structured vector `Dimension` and `SpotElevation` annotations.
    let dim_lines = collect_dim_line_candidates(&entities);
    let mut derived: Vec<CadEntity> = Vec::new();
    for ent in &entities {
        let CadEntity::Text {
            text,
            position,
            width_pt,
            font_size_pt,
            rotation_rad,
            color,
            layer,
            ..
        } = ent
        else {
            continue;
        };

        if let Some(elev_m) = parse_spot_elevation_m(text) {
            stats.recognized_spot_elevations += 1;
            derived.push(CadEntity::SpotElevation {
                id: alloc_id("spot-elev"),
                position: *position,
                text: text.trim().to_string(),
                elevation_m: elev_m,
                layer: layer.clone(),
                color: *color,
            });
            continue;
        }

        if parse_dimension_callout_meters(text).is_empty() || dim_lines.is_empty() {
            continue;
        }

        if let Some(matched) = match_dimension_line_for_text(
            *position,
            *width_pt,
            *font_size_pt,
            *rotation_rad,
            &dim_lines,
            &entities,
        ) {
            let line_style = match &entities[matched.line_entity_index] {
                CadEntity::Line { style, .. } => style.clone(),
                _ => StrokeStyle::default(),
            };
            let trimmed = text.trim().to_string();
            stats.recognized_dimensions += 1;
            derived.push(CadEntity::Dimension {
                id: alloc_id("dim"),
                p1: matched.p1,
                p2: matched.p2,
                dim_line_point: matched.dim_line_point,
                drawn_length_pt: matched.drawn_length_pt,
                written_text: trimmed.clone(),
                written_override: Some(trimmed),
                has_ticks: matched.has_ticks,
                layer: layer.clone(),
                style: line_style,
            });
        }
    }
    entities.extend(derived);

    (entities, stats)
}

// ---------------------------------------------------------------------------
// Broken Dashed Line Reconstructor (`join_dashes`)
// ---------------------------------------------------------------------------

fn join_dashes<F>(
    segments: Vec<StrokedLineSeg>,
    cfg: &RecognizeConfig,
    alloc_id: &mut F,
) -> (Vec<CadEntity>, usize, usize)
where
    F: FnMut(&str) -> String,
{
    let mut out = Vec::new();
    let mut candidate_dashes: Vec<StrokedLineSeg> = Vec::new();

    for seg in segments {
        let len = seg.p0.distance_to(seg.p1);
        if len <= 1e-4 {
            continue;
        }
        // Segments already carrying an explicit PDF `d` dash pattern or longer than `max_dash_segment_pt`
        // emit directly as single logical lines.
        if !seg.style.dash_array_pt.is_empty() {
            out.push(CadEntity::Line {
                id: alloc_id("line"),
                start: seg.p0,
                end: seg.p1,
                layer: seg.layer,
                style: seg.style,
                is_logical_dashed: true,
                raw_segment_count: 1,
            });
        } else if len > cfg.max_dash_segment_pt {
            out.push(CadEntity::Line {
                id: alloc_id("line"),
                start: seg.p0,
                end: seg.p1,
                layer: seg.layer,
                style: seg.style,
                is_logical_dashed: false,
                raw_segment_count: 1,
            });
        } else {
            candidate_dashes.push(seg);
        }
    }

    // Cluster candidate short segments into collinear axis groups sharing `(layer, color, width)`
    let n = candidate_dashes.len();
    let mut used = vec![false; n];
    let mut joined_lines = 0_usize;
    let mut consumed_segments = 0_usize;

    // Precompute canonical axis angle `theta in [0, pi)` and unit direction `(ux, uy)`
    let dirs: Vec<(f64, f64, f64)> = candidate_dashes
        .iter()
        .map(|s| {
            let mut dx = s.p1.x - s.p0.x;
            let mut dy = s.p1.y - s.p0.y;
            let len = dx.hypot(dy).max(1e-9);
            dx /= len;
            dy /= len;
            if dy < -1e-9 || (dy.abs() <= 1e-9 && dx < 0.0) {
                dx = -dx;
                dy = -dy;
            }
            let theta = dy.atan2(dx).rem_euclid(PI);
            (theta, dx, dy)
        })
        .collect();

    for i in 0..n {
        if used[i] {
            continue;
        }
        used[i] = true;
        let seed = &candidate_dashes[i];
        let (seed_theta, ux, uy) = dirs[i];
        let origin = seed.p0;

        // Collect all unused segments collinear with `seed` and matching `(layer, color, line_width)`
        let mut group_indices = vec![i];
        for j in (i + 1)..n {
            if used[j] {
                continue;
            }
            let cand = &candidate_dashes[j];
            if cand.layer != seed.layer
                || cand.style.color != seed.style.color
                || (cand.style.line_width_pt - seed.style.line_width_pt).abs() > 0.05
            {
                continue;
            }
            let d_theta = angle_diff_mod_pi(seed_theta, dirs[j].0);
            if d_theta > cfg.dash_angle_tolerance_rad {
                continue;
            }
            // Perpendicular distance from both endpoints of `cand` to seed's infinite line
            let perp0 = ((cand.p0.x - origin.x) * (-uy) + (cand.p0.y - origin.y) * ux).abs();
            let perp1 = ((cand.p1.x - origin.x) * (-uy) + (cand.p1.y - origin.y) * ux).abs();
            if perp0 <= cfg.dash_collinear_tolerance_pt && perp1 <= cfg.dash_collinear_tolerance_pt
            {
                used[j] = true;
                group_indices.push(j);
            }
        }

        if group_indices.len() < cfg.min_dash_count {
            for idx in group_indices {
                let s = &candidate_dashes[idx];
                out.push(CadEntity::Line {
                    id: alloc_id("line"),
                    start: s.p0,
                    end: s.p1,
                    layer: s.layer.clone(),
                    style: s.style.clone(),
                    is_logical_dashed: false,
                    raw_segment_count: 1,
                });
            }
            continue;
        }

        // Project onto `(ux, uy)` axis and sort intervals `[t0, t1]`
        #[derive(Clone)]
        struct ProjSeg {
            t0: f64,
            t1: f64,
            p0: Point2,
            p1: Point2,
            orig_idx: usize,
        }
        let mut proj: Vec<ProjSeg> = group_indices
            .iter()
            .map(|&idx| {
                let s = &candidate_dashes[idx];
                let ta = (s.p0.x - origin.x) * ux + (s.p0.y - origin.y) * uy;
                let tb = (s.p1.x - origin.x) * ux + (s.p1.y - origin.y) * uy;
                if ta <= tb {
                    ProjSeg {
                        t0: ta,
                        t1: tb,
                        p0: s.p0,
                        p1: s.p1,
                        orig_idx: idx,
                    }
                } else {
                    ProjSeg {
                        t0: tb,
                        t1: ta,
                        p0: s.p1,
                        p1: s.p0,
                        orig_idx: idx,
                    }
                }
            })
            .collect();
        proj.sort_by(|a, b| a.t0.partial_cmp(&b.t0).unwrap_or(std::cmp::Ordering::Equal));

        // Split into sub-runs where gaps are positive and within `[0.10, max_dash_gap_pt]`
        let mut run_start = 0;
        while run_start < proj.len() {
            let mut run_end = run_start + 1;
            let mut gaps = Vec::new();
            while run_end < proj.len() {
                let gap = proj[run_end].t0 - proj[run_end - 1].t1;
                if gap >= 0.08 && gap <= cfg.max_dash_gap_pt {
                    gaps.push(gap);
                    run_end += 1;
                } else {
                    break;
                }
            }

            let count = run_end - run_start;
            let slice = &proj[run_start..run_end];
            if count >= cfg.min_dash_count && is_regular_dash_cadence(&gaps) {
                let avg_gap = gaps.iter().sum::<f64>() / gaps.len() as f64;
                // Compute interior dash lengths (excluding first/last dashes which may be clipped at ends)
                let dash_range = if count >= 4 {
                    &slice[1..count - 1]
                } else {
                    slice
                };
                let avg_dash =
                    dash_range.iter().map(|s| s.t1 - s.t0).sum::<f64>() / dash_range.len() as f64;

                let mut style = seed.style.clone();
                style.dash_array_pt = vec![
                    (avg_dash * 100.0).round() / 100.0,
                    (avg_gap * 100.0).round() / 100.0,
                ];
                style.dash_phase_pt = 0.0;

                out.push(CadEntity::Line {
                    id: alloc_id("dashed-line"),
                    start: slice.first().unwrap().p0,
                    end: slice.last().unwrap().p1,
                    layer: seed.layer.clone(),
                    style,
                    is_logical_dashed: true,
                    raw_segment_count: count,
                });
                joined_lines += 1;
                consumed_segments += count;
            } else {
                for item in slice {
                    let s = &candidate_dashes[item.orig_idx];
                    out.push(CadEntity::Line {
                        id: alloc_id("line"),
                        start: s.p0,
                        end: s.p1,
                        layer: s.layer.clone(),
                        style: s.style.clone(),
                        is_logical_dashed: false,
                        raw_segment_count: 1,
                    });
                }
            }
            run_start = run_end;
        }
    }

    (out, joined_lines, consumed_segments)
}

fn angle_diff_mod_pi(a: f64, b: f64) -> f64 {
    let d = (a - b).abs().rem_euclid(PI);
    d.min(PI - d)
}

fn is_regular_dash_cadence(gaps: &[f64]) -> bool {
    if gaps.is_empty() {
        return false;
    }
    let mean = gaps.iter().sum::<f64>() / gaps.len() as f64;
    if mean <= 1e-4 {
        return false;
    }
    // Check uniform gap cadence (works for both standard dashed `[- - -]` and dash-dot `[- . - .]`
    // since gaps between dashes and dots in ISO/CAD linetypes are uniform!).
    let max_dev = gaps
        .iter()
        .map(|&g| (g - mean).abs() / mean)
        .fold(0.0_f64, f64::max);
    max_dev <= 0.40
}

// ---------------------------------------------------------------------------
// Exact Circle & Circular Arc Fitting (Cubic Bézier Splines & Polylines)
// ---------------------------------------------------------------------------

fn tangents_compatible(prev_p2: Point2, prev_p3: Point2, next_p0: Point2, next_p1: Point2) -> bool {
    let t_in_x = prev_p3.x - prev_p2.x;
    let t_in_y = prev_p3.y - prev_p2.y;
    let t_out_x = next_p1.x - next_p0.x;
    let t_out_y = next_p1.y - next_p0.y;
    let len_in = t_in_x.hypot(t_in_y);
    let len_out = t_out_x.hypot(t_out_y);
    if len_in < 1e-5 || len_out < 1e-5 {
        return false;
    }
    let cos_angle = ((t_in_x * t_out_x + t_in_y * t_out_y) / (len_in * len_out)).clamp(-1.0, 1.0);
    // Smooth spline continuations have cos_angle >= cos(6 deg) ~= 0.9945
    cos_angle >= 0.993
}

fn merge_adjacent_cubic_chains(mut chains: Vec<StrokedCubicChain>) -> Vec<StrokedCubicChain> {
    let mut changed = true;
    while changed {
        changed = false;
        let mut i = 0;
        while i < chains.len() {
            let mut j = i + 1;
            while j < chains.len() {
                let can_join_ij = chains[i].layer == chains[j].layer
                    && chains[i].style.color == chains[j].style.color
                    && (chains[i].style.line_width_pt - chains[j].style.line_width_pt).abs()
                        <= 0.05
                    && {
                        let &(_, _, p2, p3) = chains[i].cubics.last().unwrap();
                        let &(q0, q1, _, _) = chains[j].cubics.first().unwrap();
                        p3.distance_to(q0) <= 0.08 && tangents_compatible(p2, p3, q0, q1)
                    };
                if can_join_ij {
                    let tail = chains.remove(j);
                    chains[i].cubics.extend(tail.cubics);
                    changed = true;
                    continue;
                }

                let can_join_ji = chains[i].layer == chains[j].layer
                    && chains[i].style.color == chains[j].style.color
                    && (chains[i].style.line_width_pt - chains[j].style.line_width_pt).abs()
                        <= 0.05
                    && {
                        let &(_, _, p2, p3) = chains[j].cubics.last().unwrap();
                        let &(q0, q1, _, _) = chains[i].cubics.first().unwrap();
                        p3.distance_to(q0) <= 0.08 && tangents_compatible(p2, p3, q0, q1)
                    };
                if can_join_ji {
                    let mut head = chains.remove(j);
                    head.cubics.extend(std::mem::take(&mut chains[i].cubics));
                    chains[i].cubics = head.cubics;
                    changed = true;
                    continue;
                }
                j += 1;
            }
            i += 1;
        }
    }
    chains
}

#[inline]
fn eval_cubic(p0: Point2, p1: Point2, p2: Point2, p3: Point2, t: f64) -> Point2 {
    let u = 1.0 - t;
    let b0 = u * u * u;
    let b1 = 3.0 * u * u * t;
    let b2 = 3.0 * u * t * t;
    let b3 = t * t * t;
    Point2 {
        x: b0 * p0.x + b1 * p1.x + b2 * p2.x + b3 * p3.x,
        y: b0 * p0.y + b1 * p1.y + b2 * p2.y + b3 * p3.y,
    }
}

fn fit_cubic_chain_to_arc_or_circle<F>(
    cubics: &[(Point2, Point2, Point2, Point2)],
    layer: Option<String>,
    style: StrokeStyle,
    base_tol_pt: f64,
    alloc_id: &mut F,
) -> Option<CadEntity>
where
    F: FnMut(&str) -> String,
{
    if cubics.is_empty() {
        return None;
    }
    let mut samples = Vec::with_capacity(cubics.len() * 8 + 1);
    for (idx, &(p0, p1, p2, p3)) in cubics.iter().enumerate() {
        let start_step = if idx == 0 { 0 } else { 1 };
        for step in start_step..=8 {
            let t = step as f64 / 8.0;
            samples.push(eval_cubic(p0, p1, p2, p3, t));
        }
    }

    let (center, radius, max_residual) = fit_circle_orthogonal(&samples)?;
    // Reject near-collinear curves or microscopic artifacts
    if radius < 0.35 || radius > 50_000.0 {
        return None;
    }
    let allowed_tol = base_tol_pt.max(radius * 0.0022);
    if max_residual > allowed_tol {
        return None;
    }

    let signed_sweep = monotonic_angular_sweep(center, &samples)?;
    let abs_sweep = signed_sweep.abs();
    // Require at least ~14 degrees of arc sweep to distinguish arcs from slightly curved splines
    if abs_sweep < 0.24 {
        return None;
    }

    let first = *samples.first().unwrap();
    let last = *samples.last().unwrap();
    if (abs_sweep - 2.0 * PI).abs() <= 0.06 && first.distance_to(last) <= allowed_tol * 4.0 + 0.15 {
        return Some(CadEntity::Circle {
            id: alloc_id("circle"),
            center,
            radius,
            fit_residual_pt: max_residual,
            source_primitive: ArcSourceKind::CubicBezierSpline,
            layer,
            style,
        });
    }

    // Standardize Arc direction to CCW (`start_angle_rad` -> `end_angle_rad` with positive `sweep_rad`)
    let (start_pt, end_pt) = if signed_sweep >= 0.0 {
        (first, last)
    } else {
        (last, first)
    };
    let start_angle_rad = normalize_angle_positive(center.angle_to(start_pt));
    let end_angle_rad = normalize_angle_positive(center.angle_to(end_pt));

    Some(CadEntity::Arc {
        id: alloc_id("arc"),
        center,
        radius,
        start_angle_rad,
        end_angle_rad,
        sweep_rad: abs_sweep,
        fit_residual_pt: max_residual,
        source_primitive: ArcSourceKind::CubicBezierSpline,
        layer,
        style,
    })
}

fn fit_tessellated_polyline_arc_or_circle<F>(
    pts: &[Point2],
    closed: bool,
    layer: Option<String>,
    style: StrokeStyle,
    alloc_id: &mut F,
) -> Option<CadEntity>
where
    F: FnMut(&str) -> String,
{
    let n = pts.len();
    if n < 6 {
        return None;
    }

    // Check chord length uniformity so rectangular rooms / irregular polygons are never mistaken for arcs
    let seg_count = if closed { n } else { n - 1 };
    let mut min_len = f64::INFINITY;
    let mut max_len = 0.0_f64;
    for i in 0..seg_count {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        let d = a.distance_to(b);
        if d < 1e-4 {
            return None;
        }
        min_len = min_len.min(d);
        max_len = max_len.max(d);
    }
    if max_len / min_len > 2.4 {
        return None;
    }

    let (center, radius, max_residual) = fit_circle_orthogonal(pts)?;
    if radius < 0.5 || radius > 50_000.0 {
        return None;
    }
    let allowed_tol = 0.08_f64.max(radius * 0.0035);
    if max_residual > allowed_tol {
        return None;
    }

    let mut ordered_pts = pts.to_vec();
    if closed {
        ordered_pts.push(pts[0]);
    }
    let signed_sweep = monotonic_angular_sweep(center, &ordered_pts)?;
    let abs_sweep = signed_sweep.abs();
    if abs_sweep < 0.40 {
        return None;
    }

    // Verify each chord step subtends at most 45 degrees (rejects hexagons/squares!)
    let avg_step = abs_sweep / seg_count as f64;
    if avg_step > PI / 4.2 {
        return None;
    }

    if closed && (abs_sweep - 2.0 * PI).abs() <= 0.08 {
        return Some(CadEntity::Circle {
            id: alloc_id("circle"),
            center,
            radius,
            fit_residual_pt: max_residual,
            source_primitive: ArcSourceKind::TessellatedPolyline,
            layer,
            style,
        });
    }

    let first = *ordered_pts.first().unwrap();
    let last = *ordered_pts.last().unwrap();
    let (start_pt, end_pt) = if signed_sweep >= 0.0 {
        (first, last)
    } else {
        (last, first)
    };
    let start_angle_rad = normalize_angle_positive(center.angle_to(start_pt));
    let end_angle_rad = normalize_angle_positive(center.angle_to(end_pt));

    Some(CadEntity::Arc {
        id: alloc_id("arc"),
        center,
        radius,
        start_angle_rad,
        end_angle_rad,
        sweep_rad: abs_sweep,
        fit_residual_pt: max_residual,
        source_primitive: ArcSourceKind::TessellatedPolyline,
        layer,
        style,
    })
}

/// Centroid-shifted Kåsa algebraic circle fit followed by Gauss-Newton geometric orthogonal
/// distance refinement. Returns `(center, radius, max_radial_error)`.
pub fn fit_circle_orthogonal(pts: &[Point2]) -> Option<(Point2, f64, f64)> {
    if pts.len() < 4 {
        return None;
    }
    let inv_n = 1.0 / pts.len() as f64;
    let mx = pts.iter().map(|p| p.x).sum::<f64>() * inv_n;
    let my = pts.iter().map(|p| p.y).sum::<f64>() * inv_n;

    // Shifted coordinates u = x - mx, v = y - my:
    // Fit 2*u*cu + 2*v*cv + c0 = u^2 + v^2
    let mut suu = 0.0;
    let mut suv = 0.0;
    let mut svv = 0.0;
    let mut suz = 0.0;
    let mut svz = 0.0;
    for p in pts {
        let u = p.x - mx;
        let v = p.y - my;
        let z = u * u + v * v;
        suu += u * u;
        suv += u * v;
        svv += v * v;
        suz += u * z;
        svz += v * z;
    }
    // Note: since sum(u) = 0 and sum(v) = 0, the 3x3 normal matrix decouples cleanly into a 2x2!
    let det = suu * svv - suv * suv;
    if det.abs() <= 1e-12 {
        return None;
    }
    let mut cx = mx + 0.5 * (svv * suz - suv * svz) / det;
    let mut cy = my + 0.5 * (suu * svz - suv * suz) / det;

    // 8 Gauss-Newton iterations minimizing orthogonal radial residuals r_i = dist(p_i, C) - mean_dist
    for _ in 0..8 {
        let mut dists = Vec::with_capacity(pts.len());
        let mut mean_r = 0.0;
        for p in pts {
            let d = (p.x - cx).hypot(p.y - cy);
            if d < 1e-9 {
                return None;
            }
            dists.push(d);
            mean_r += d;
        }
        mean_r *= inv_n;

        // Jacobian of r_i = d_i - mean_r w.r.t. (cx, cy):
        // dr_i/dcx = -cos_i + mean_cos, dr_i/dcy = -sin_i + mean_sin
        let mut mean_cos = 0.0;
        let mut mean_sin = 0.0;
        for (p, &d) in pts.iter().zip(&dists) {
            mean_cos += (p.x - cx) / d;
            mean_sin += (p.y - cy) / d;
        }
        mean_cos *= inv_n;
        mean_sin *= inv_n;

        let mut jtj_xx = 0.0;
        let mut jtj_xy = 0.0;
        let mut jtj_yy = 0.0;
        let mut jtr_x = 0.0;
        let mut jtr_y = 0.0;

        for (p, &d) in pts.iter().zip(&dists) {
            let jx = -((p.x - cx) / d) + mean_cos;
            let jy = -((p.y - cy) / d) + mean_sin;
            let res = d - mean_r;
            jtj_xx += jx * jx;
            jtj_xy += jx * jy;
            jtj_yy += jy * jy;
            jtr_x += jx * res;
            jtr_y += jy * res;
        }

        let j_det = jtj_xx * jtj_yy - jtj_xy * jtj_xy;
        if j_det.abs() <= 1e-14 {
            break;
        }
        let step_x = -(jtj_yy * jtr_x - jtj_xy * jtr_y) / j_det;
        let step_y = -(jtj_xx * jtr_y - jtj_xy * jtr_x) / j_det;
        cx += step_x;
        cy += step_y;
        if step_x.hypot(step_y) < 1e-8 {
            break;
        }
    }

    let center = Point2::new(cx, cy);
    let radius = pts.iter().map(|p| center.distance_to(*p)).sum::<f64>() * inv_n;
    if !radius.is_finite() || radius <= 0.0 {
        return None;
    }
    let max_err = pts
        .iter()
        .map(|p| (center.distance_to(*p) - radius).abs())
        .fold(0.0_f64, f64::max);

    Some((center, radius, max_err))
}

fn monotonic_angular_sweep(center: Point2, pts: &[Point2]) -> Option<f64> {
    if pts.len() < 3 {
        return None;
    }
    let mut total = 0.0_f64;
    let mut dir_sign = 0_i32;
    let mut prev_angle = center.angle_to(pts[0]);

    for &p in &pts[1..] {
        let ang = center.angle_to(p);
        let mut delta = ang - prev_angle;
        while delta <= -PI {
            delta += 2.0 * PI;
        }
        while delta > PI {
            delta -= 2.0 * PI;
        }
        if delta.abs() > 1e-5 {
            let s = if delta > 0.0 { 1 } else { -1 };
            if dir_sign == 0 {
                dir_sign = s;
            } else if s != dir_sign {
                return None;
            }
        }
        total += delta;
        prev_angle = ang;
    }

    if total.abs() > 2.0 * PI + 0.08 {
        return None;
    }
    Some(total)
}

fn flatten_subpath_for_fill(sp: &RawSubpath) -> Vec<Point2> {
    let mut pts = Vec::new();
    for seg in &sp.segments {
        match *seg {
            RawSegment::Line(a, b) => {
                if pts.is_empty() {
                    pts.push(a);
                }
                if pts.last().map_or(true, |last| last.distance_to(b) > 1e-4) {
                    pts.push(b);
                }
            }
            RawSegment::Cubic(p0, p1, p2, p3) => {
                if pts.is_empty() {
                    pts.push(p0);
                }
                for step in 1..=8 {
                    let p = eval_cubic(p0, p1, p2, p3, step as f64 / 8.0);
                    if pts.last().map_or(true, |last| last.distance_to(p) > 1e-4) {
                        pts.push(p);
                    }
                }
            }
        }
    }
    if pts.len() >= 3 && pts.first().unwrap().distance_to(*pts.last().unwrap()) <= 1e-3 {
        pts.pop();
    }
    pts
}
