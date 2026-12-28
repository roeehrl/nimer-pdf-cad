//! Color-Dependent (CTB) and Named (STB) Architectural Plot Style Tables.
//!
//! Resolves CAD index colors (ACI 1..255), true RGB colors, and named plot styles
//! into exact printed ink color, screening intensity, millimeter line weights,
//! endcap/join styles, and millimeter dash patterns.

use crate::types::{ColorRgba, LineCap, LineJoin};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// How ink color should be transformed during plotting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ColorOutputMode {
    #[default]
    AsDisplayed,
    Monochrome,
    Greyscale,
}

/// A single pen rule inside a CTB (keyed by color index 1..=255) or STB (keyed by style name).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PenStyleRule {
    /// Override ink RGB color (`None` = derive from entity/ACI color + table `color_mode`).
    pub override_color: Option<ColorRgba>,
    /// Ink screening percentage (`0..=100`, where `100` = full ink, `50` = lightened 50% toward white).
    pub screening_percent: u8,
    /// Override line weight in millimeters (`None` = use entity/layer line weight).
    pub line_weight_mm: Option<f64>,
    pub line_cap: LineCap,
    pub line_join: LineJoin,
    /// Optional override dash pattern in paper millimeters (e.g., `[2.5, 1.25]` for hidden dashed lines).
    pub dash_pattern_mm: Option<Vec<f64>>,
}

impl Default for PenStyleRule {
    fn default() -> Self {
        Self {
            override_color: None,
            screening_percent: 100,
            line_weight_mm: None,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            dash_pattern_mm: None,
        }
    }
}

/// Resolved physical pen parameters ready for PDF content stream emission.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedPen {
    pub color: ColorRgba,
    pub line_weight_mm: f64,
    pub line_cap: LineCap,
    pub line_join: LineJoin,
    pub dash_pattern_mm: Vec<f64>,
}

/// Complete CTB / STB Plot Style Table supporting both index-color rules (CTB)
/// and named style rules (STB).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlotStyleTable {
    pub name: String,
    pub color_mode: ColorOutputMode,
    pub default_line_weight_mm: f64,
    /// Scale factor applied to all line weights (e.g. `0.5` when plotting a half-size check print).
    pub line_weight_scale: f64,
    /// Color-dependent rules keyed by CAD color index (`1..=255`).
    pub ctb_rules: BTreeMap<u8, PenStyleRule>,
    /// Named plot style rules (STB) keyed by style name (e.g., `"Wall-Cut"`, `"Hidden"`, `"Fine"`).
    pub stb_rules: BTreeMap<String, PenStyleRule>,
}

impl Default for PlotStyleTable {
    fn default() -> Self {
        Self::architectural_metric()
    }
}

impl PlotStyleTable {
    /// Full-color plot table preserving entity RGB colors and entity/layer weights.
    pub fn color_as_displayed() -> Self {
        Self {
            name: "color-as-displayed".to_string(),
            color_mode: ColorOutputMode::AsDisplayed,
            default_line_weight_mm: 0.25,
            line_weight_scale: 1.0,
            ctb_rules: BTreeMap::new(),
            stb_rules: Self::standard_named_styles(false),
        }
    }

    /// Crisp monochrome architectural CTB table: all pens print solid black (except screened grey
    /// pens 8, 9, 250–254), with classic ISO/Israeli architectural millimeter line weights:
    /// - Color 1 (Red): `0.18 mm` (dimension, furniture, fine detail)
    /// - Color 2 (Yellow): `0.25 mm` (elevation edges, doors, windows)
    /// - Color 3 (Green): `0.35 mm` (partitions, medium cuts)
    /// - Color 4 (Cyan): `0.50 mm` (structural / exterior walls)
    /// - Color 5 (Blue): `0.70 mm` (heavy section cuts / reinforced concrete)
    /// - Color 6 (Magenta): `0.35 mm` (revision / axis)
    /// - Color 7 (White/Black): `0.25 mm` (text, title block, general lines)
    /// - Color 8 (Dark Grey): `0.13 mm` at 60% screening (hatches, grids)
    /// - Color 9 (Light Grey): `0.09 mm` at 45% screening (paving, background)
    pub fn monochrome() -> Self {
        let mut ctb_rules = Self::standard_iso_pen_weights();
        for rule in ctb_rules.values_mut() {
            rule.override_color = Some(ColorRgba::BLACK);
        }
        Self {
            name: "monochrome-architectural.ctb".to_string(),
            color_mode: ColorOutputMode::Monochrome,
            default_line_weight_mm: 0.25,
            line_weight_scale: 1.0,
            ctb_rules,
            stb_rules: Self::standard_named_styles(true),
        }
    }

    /// Perceptual luminance greyscale plot table with standard ISO pen weights.
    pub fn greyscale() -> Self {
        Self {
            name: "greyscale-architectural.ctb".to_string(),
            color_mode: ColorOutputMode::Greyscale,
            default_line_weight_mm: 0.25,
            line_weight_scale: 1.0,
            ctb_rules: Self::standard_iso_pen_weights(),
            stb_rules: Self::standard_named_styles(false),
        }
    }

    /// Classic architectural metric plot table: colors 1..7 print black with ISO millimeter weights,
    /// while true-color annotations (such as red/magenta revision clouds) keep their ink color!
    pub fn architectural_metric() -> Self {
        let mut ctb_rules = Self::standard_iso_pen_weights();
        for idx in 1..=7 {
            if let Some(rule) = ctb_rules.get_mut(&idx) {
                rule.override_color = Some(ColorRgba::BLACK);
            }
        }
        for idx in [8_u8, 9_u8] {
            if let Some(rule) = ctb_rules.get_mut(&idx) {
                rule.override_color = Some(ColorRgba::BLACK);
            }
        }
        Self {
            name: "architectural-metric.ctb".to_string(),
            color_mode: ColorOutputMode::AsDisplayed,
            default_line_weight_mm: 0.25,
            line_weight_scale: 1.0,
            ctb_rules,
            stb_rules: Self::standard_named_styles(false),
        }
    }

    pub fn from_preset_name(preset: &str) -> Option<Self> {
        match preset.trim().to_ascii_lowercase().as_str() {
            "monochrome" | "mono" => Some(Self::monochrome()),
            "greyscale" | "grayscale" | "grey" => Some(Self::greyscale()),
            "architectural" | "arch" | "metric" => Some(Self::architectural_metric()),
            "color" | "as_displayed" | "as-displayed" => Some(Self::color_as_displayed()),
            _ => None,
        }
    }

    fn standard_iso_pen_weights() -> BTreeMap<u8, PenStyleRule> {
        let mut m = BTreeMap::new();
        let entries: &[(u8, f64, u8)] = &[
            (1, 0.18, 100),
            (2, 0.25, 100),
            (3, 0.35, 100),
            (4, 0.50, 100),
            (5, 0.70, 100),
            (6, 0.35, 100),
            (7, 0.25, 100),
            (8, 0.13, 60),
            (9, 0.09, 45),
            (250, 0.13, 80),
            (251, 0.13, 70),
            (252, 0.13, 60),
            (253, 0.13, 50),
            (254, 0.09, 35),
        ];
        for &(aci, weight_mm, screening) in entries {
            m.insert(
                aci,
                PenStyleRule {
                    override_color: None,
                    screening_percent: screening,
                    line_weight_mm: Some(weight_mm),
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    dash_pattern_mm: None,
                },
            );
        }
        m
    }

    fn standard_named_styles(monochrome: bool) -> BTreeMap<String, PenStyleRule> {
        let mut s = BTreeMap::new();
        s.insert(
            "Wall-Heavy".to_string(),
            PenStyleRule {
                override_color: Some(ColorRgba::BLACK),
                screening_percent: 100,
                line_weight_mm: Some(0.50),
                line_cap: LineCap::Square,
                line_join: LineJoin::Miter,
                dash_pattern_mm: None,
            },
        );
        s.insert(
            "Wall-Partition".to_string(),
            PenStyleRule {
                override_color: Some(ColorRgba::BLACK),
                screening_percent: 100,
                line_weight_mm: Some(0.35),
                line_cap: LineCap::Square,
                line_join: LineJoin::Miter,
                dash_pattern_mm: None,
            },
        );
        s.insert(
            "Fine-Hatch".to_string(),
            PenStyleRule {
                override_color: Some(ColorRgba::BLACK),
                screening_percent: 55,
                line_weight_mm: Some(0.11),
                line_cap: LineCap::Butt,
                line_join: LineJoin::Miter,
                dash_pattern_mm: None,
            },
        );
        s.insert(
            "Hidden-Dash".to_string(),
            PenStyleRule {
                override_color: Some(ColorRgba::BLACK),
                screening_percent: 100,
                line_weight_mm: Some(0.18),
                line_cap: LineCap::Butt,
                line_join: LineJoin::Miter,
                dash_pattern_mm: Some(vec![2.2, 1.1]),
            },
        );
        s.insert(
            "Revision".to_string(),
            PenStyleRule {
                override_color: Some(if monochrome {
                    ColorRgba::BLACK
                } else {
                    ColorRgba::rgb(208, 24, 56)
                }),
                screening_percent: 100,
                line_weight_mm: Some(0.45),
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                dash_pattern_mm: None,
            },
        );
        s
    }

    /// Resolve final printed ink parameters for an entity given its optional ACI index,
    /// optional named STB style, explicit RGB color, explicit weight, and explicit dash pattern.
    pub fn resolve_pen(
        &self,
        aci_color: Option<u8>,
        named_style: Option<&str>,
        entity_rgb: Option<ColorRgba>,
        entity_weight_mm: Option<f64>,
        entity_dash_mm: &[f64],
    ) -> ResolvedPen {
        let base_rgb = entity_rgb
            .or_else(|| aci_color.map(aci_to_rgb))
            .unwrap_or(ColorRgba::BLACK);

        // Named plot style (STB) takes precedence over color-dependent rule (CTB) when specified.
        let rule = named_style
            .and_then(|name| self.stb_rules.get(name))
            .or_else(|| aci_color.and_then(|idx| self.ctb_rules.get(&idx)));

        let raw_color = match self.color_mode {
            ColorOutputMode::Monochrome => ColorRgba::rgba(0, 0, 0, base_rgb.a),
            ColorOutputMode::Greyscale => {
                let lum = (0.299 * base_rgb.r as f64
                    + 0.587 * base_rgb.g as f64
                    + 0.114 * base_rgb.b as f64)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                ColorRgba::rgba(lum, lum, lum, base_rgb.a)
            }
            ColorOutputMode::AsDisplayed => rule.and_then(|r| r.override_color).unwrap_or(base_rgb),
        };

        let screening = rule.map(|r| r.screening_percent).unwrap_or(100);
        let color = apply_screening(raw_color, screening);

        let unscaled_weight = rule
            .and_then(|r| r.line_weight_mm)
            .or(entity_weight_mm)
            .unwrap_or(self.default_line_weight_mm);
        let line_weight_mm = (unscaled_weight * self.line_weight_scale).max(0.02);

        let line_cap = rule.map(|r| r.line_cap).unwrap_or(LineCap::Round);
        let line_join = rule.map(|r| r.line_join).unwrap_or(LineJoin::Round);

        let dash_pattern_mm = if !entity_dash_mm.is_empty() {
            entity_dash_mm.to_vec()
        } else {
            rule.and_then(|r| r.dash_pattern_mm.clone())
                .unwrap_or_default()
        };

        ResolvedPen {
            color,
            line_weight_mm,
            line_cap,
            line_join,
            dash_pattern_mm,
        }
    }
}

/// Apply ink screening percentage (`0..=100`) by blending toward white paper `(255, 255, 255)`.
pub fn apply_screening(color: ColorRgba, screening_percent: u8) -> ColorRgba {
    let pct = screening_percent.min(100) as f64 / 100.0;
    if pct >= 0.999 {
        return color;
    }
    let blend = |ch: u8| -> u8 {
        let v = 255.0 - (255.0 - ch as f64) * pct;
        v.round().clamp(0.0, 255.0) as u8
    };
    ColorRgba::rgba(blend(color.r), blend(color.g), blend(color.b), color.a)
}

/// Standard CAD Index Color (ACI 1..=255) to display/print RGB conversion.
/// Note: ACI 7 (white on dark model canvas) maps to black `(0, 0, 0)` on white paper sheets.
pub fn aci_to_rgb(aci: u8) -> ColorRgba {
    match aci {
        1 => ColorRgba::rgb(255, 0, 0),     // Red
        2 => ColorRgba::rgb(220, 180, 0),   // Yellow (legible on paper)
        3 => ColorRgba::rgb(0, 168, 0),     // Green
        4 => ColorRgba::rgb(0, 168, 168),   // Cyan
        5 => ColorRgba::rgb(0, 0, 220),     // Blue
        6 => ColorRgba::rgb(200, 0, 200),   // Magenta
        7 | 0 => ColorRgba::BLACK,          // White/Black -> black ink on paper
        8 => ColorRgba::rgb(128, 128, 128), // Dark grey
        9 => ColorRgba::rgb(192, 192, 192), // Light grey
        10..=249 => {
            // Standard 24-hue CAD color wheel (indices 10..249: 24 hues x 10 lightness/saturation steps)
            let rel = aci - 10;
            let hue_idx = (rel / 10) as f64;
            let step = rel % 10;
            let hue_deg = hue_idx * 15.0;
            let is_pastel = step % 2 == 1;
            let value = match step / 2 {
                0 => 1.00,
                1 => 0.82,
                2 => 0.65,
                3 => 0.48,
                _ => 0.32,
            };
            let sat = if is_pastel { 0.45 } else { 1.0 };
            hsv_to_rgb(hue_deg, sat, value)
        }
        250 => ColorRgba::rgb(51, 51, 51),
        251 => ColorRgba::rgb(91, 91, 91),
        252 => ColorRgba::rgb(132, 132, 132),
        253 => ColorRgba::rgb(173, 173, 173),
        254 => ColorRgba::rgb(214, 214, 214),
        255 => ColorRgba::rgb(245, 245, 245),
    }
}

fn hsv_to_rgb(h_deg: f64, s: f64, v: f64) -> ColorRgba {
    let c = v * s;
    let h = (h_deg % 360.0) / 60.0;
    let x = c * (1.0 - ((h % 2.0) - 1.0).abs());
    let (r1, g1, b1) = if h < 1.0 {
        (c, x, 0.0)
    } else if h < 2.0 {
        (x, c, 0.0)
    } else if h < 3.0 {
        (0.0, c, x)
    } else if h < 4.0 {
        (0.0, x, c)
    } else if h < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    let m = v - c;
    ColorRgba::from_rgb_f64(r1 + m, g1 + m, b1 + m, 1.0)
}
