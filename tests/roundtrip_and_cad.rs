use lopdf::{Dictionary, Document, Object, Stream, StringFormat};
use nimer_pdf_cad::{
    analyze_pdf_bytes, plot_overlay_on_existing_pdf, plot_sheet_pdf, plot_sheet_pdf_with_font,
    pt_to_mm, AnalyzeOptions, ArcSourceKind, CadEntity, CloudCoordSpace, ColorRgba,
    EntityPlotStyle, HatchPattern, ModelUnits, PlotEntity, PlotFontSource, PlotLayerSpec,
    PlotSheetSpec, PlotStyleTable, PlotViewport, Point2, RectMm, RevisionChangeRow,
    RevisionCloudSpec, RevisionOverlaySpec, ScaleEvidenceKind, SheetOrientation, SheetSize,
    TextAlign, TitleBlockSpec, M_PER_PT, PROPOSAL_SKETCH_BANNER_HE,
};
use std::f64::consts::PI;
use std::process::Command;

#[test]
fn roundtrip_architectural_floor_plan_1_to_50_full_fidelity() {
    let spec = PlotSheetSpec {
        sheet_size: SheetSize::A3,
        orientation: SheetOrientation::Landscape,
        model_units: ModelUnits::Meters,
        default_scale_denominator: 50.0,
        layers: vec![
            PlotLayerSpec::simple("A-WALL", 4, 0.50),
            PlotLayerSpec::simple("מחיצות", 3, 0.35),
            PlotLayerSpec::simple("A-DOOR", 2, 0.25),
            PlotLayerSpec {
                name: "A-HIDDEN".to_string(),
                aci_color: Some(1),
                rgb_color: None,
                line_weight_mm: Some(0.18),
                named_plot_style: None,
                dash_pattern_mm: vec![2.4, 1.2],
                visible: true,
                plottable: true,
            },
            PlotLayerSpec::simple("A-COLUMN", 5, 0.70),
            PlotLayerSpec::simple("A-HATCH", 8, 0.13),
            PlotLayerSpec::simple("A-ANNO-DIMS", 1, 0.18),
        ],
        entities: vec![
            // Exterior walls: 4.00 m x 3.20 m room
            PlotEntity::Line {
                start: Point2::new(0.0, 0.0),
                end: Point2::new(4.0, 0.0),
                layer: "A-WALL".to_string(),
                style: EntityPlotStyle::default(),
                explode_dashes: false,
            },
            PlotEntity::Line {
                start: Point2::new(4.0, 0.0),
                end: Point2::new(4.0, 3.2),
                layer: "A-WALL".to_string(),
                style: EntityPlotStyle::default(),
                explode_dashes: false,
            },
            PlotEntity::Line {
                start: Point2::new(4.0, 3.2),
                end: Point2::new(0.0, 3.2),
                layer: "A-WALL".to_string(),
                style: EntityPlotStyle::default(),
                explode_dashes: false,
            },
            PlotEntity::Line {
                start: Point2::new(0.0, 3.2),
                end: Point2::new(0.0, 0.0),
                layer: "A-WALL".to_string(),
                style: EntityPlotStyle::default(),
                explode_dashes: false,
            },
            // Interior partition on Hebrew layer "מחיצות": 2.40 m
            PlotEntity::Line {
                start: Point2::new(2.2, 0.8),
                end: Point2::new(2.2, 3.2),
                layer: "מחיצות".to_string(),
                style: EntityPlotStyle::default(),
                explode_dashes: false,
            },
            // 80 cm (0.80 m) standard door leaf + 90-degree door swing arc
            PlotEntity::Line {
                start: Point2::new(2.2, 0.0),
                end: Point2::new(2.2, 0.80),
                layer: "A-DOOR".to_string(),
                style: EntityPlotStyle::default(),
                explode_dashes: false,
            },
            PlotEntity::Arc {
                center: Point2::new(2.2, 0.0),
                radius: 0.80,
                start_angle_rad: 0.0,
                end_angle_rad: PI * 0.5,
                layer: "A-DOOR".to_string(),
                style: EntityPlotStyle::default(),
            },
            // Structural circular column (r = 0.20 m -> 4-spline cubic Bézier loop in PDF)
            PlotEntity::Circle {
                center: Point2::new(1.0, 1.6),
                radius: 0.20,
                layer: "A-COLUMN".to_string(),
                style: EntityPlotStyle::default(),
            },
            // Exploded collinear dashed overhead beam (3.20 m long -> ~18 short segments!)
            PlotEntity::Line {
                start: Point2::new(0.4, 2.5),
                end: Point2::new(3.6, 2.5),
                layer: "A-HIDDEN".to_string(),
                style: EntityPlotStyle::default(),
                explode_dashes: true,
            },
            // Clipped vector wall hatch with an island hole
            PlotEntity::Hatch {
                outer_loop: vec![
                    Point2::new(-0.2, 0.0),
                    Point2::new(0.0, 0.0),
                    Point2::new(0.0, 3.2),
                    Point2::new(-0.2, 3.2),
                ],
                hole_loops: vec![vec![
                    Point2::new(-0.15, 1.2),
                    Point2::new(-0.05, 1.2),
                    Point2::new(-0.05, 2.0),
                    Point2::new(-0.15, 2.0),
                ]],
                pattern: HatchPattern::Lines {
                    angle_deg: 45.0,
                    spacing_mm: 2.0,
                },
                layer: "A-HATCH".to_string(),
                style: EntityPlotStyle::default(),
            },
            // Written linear dimension callout ("400" cm over 4.00 m south wall)
            PlotEntity::DimensionLinear {
                p1: Point2::new(0.0, 0.0),
                p2: Point2::new(4.0, 0.0),
                offset: -0.45,
                text_override: Some("400".to_string()),
                layer: "A-ANNO-DIMS".to_string(),
                style: EntityPlotStyle::default(),
            },
            // Room Hebrew annotation
            PlotEntity::Text {
                text: "חדר מגורים".to_string(),
                position: Point2::new(1.1, 0.9),
                height_mm: 3.0,
                rotation_deg: 0.0,
                align: TextAlign::Center,
                layer: "A-ANNO-DIMS".to_string(),
                style: EntityPlotStyle::default(),
            },
        ],
        viewports: Vec::new(),
        plot_style_table: PlotStyleTable::architectural_metric(),
        title_block: Some(TitleBlockSpec {
            project_name_he: "בית מגורים הרצל 14".to_string(),
            drawing_title_he: "תכנית קומת קרקע".to_string(),
            sheet_number: "A-101".to_string(),
            scale_label: "קנ״מ 1:50".to_string(),
            architect_name: "אדר׳ דנה כהן".to_string(),
            date: "28/12/2026".to_string(),
            revision_code: Some("א".to_string()),
            draw_north_arrow: true,
        }),
        revision_overlay: None,
        compress_streams: true,
    };

    let (pdf_bytes, write_report) = plot_sheet_pdf(&spec).expect("plot_sheet_pdf must succeed");
    assert!(pdf_bytes.starts_with(b"%PDF-1.7"));
    assert_eq!(write_report.counts.lost, 0);
    assert!(write_report.counts.understood >= 12);

    // Read the plotted PDF back through the sheet understanding engine
    let analyzed =
        analyze_pdf_bytes(&pdf_bytes, &AnalyzeOptions::default()).expect("analyze must succeed");
    assert_eq!(analyzed.page_count, 1);
    assert_eq!(analyzed.report.counts.lost, 0);

    let sheet = &analyzed.pages[0];
    assert_eq!(sheet.detected_iso_size.as_deref(), Some("A3-landscape"));
    assert!((sheet.width_mm - 420.0).abs() < 0.5);
    assert!((sheet.height_mm - 297.0).abs() < 0.5);

    // 1. Verify OCG layer preservation (including Hebrew layer "מחיצות")
    let layer_names: Vec<&str> = sheet.layers.iter().map(|l| l.name.as_str()).collect();
    assert!(layer_names.contains(&"A-WALL"), "layers: {layer_names:?}");
    assert!(layer_names.contains(&"מחיצות"), "layers: {layer_names:?}");
    assert!(layer_names.contains(&"A-DOOR"), "layers: {layer_names:?}");
    assert!(layer_names.contains(&"A-HIDDEN"), "layers: {layer_names:?}");
    assert!(
        layer_names.contains(&"TITLE-BLOCK"),
        "layers: {layer_names:?}"
    );

    // 2. Verify exact 1:50 wall lengths & CTB millimeter stroke weights
    let m_per_pt_50 = M_PER_PT * 50.0;
    let wall_lengths_m: Vec<f64> = sheet
        .entities
        .iter()
        .filter_map(|e| match e {
            CadEntity::Line {
                start,
                end,
                layer: Some(l),
                style,
                ..
            } if l == "A-WALL" => {
                // ACI 4 maps to 0.50 mm in architectural_metric CTB!
                assert!(
                    (style.line_width_mm - 0.50).abs() < 0.01,
                    "expected 0.50 mm on A-WALL, got {}",
                    style.line_width_mm
                );
                Some(start.distance_to(*end) * m_per_pt_50)
            }
            _ => None,
        })
        .collect();
    assert_eq!(wall_lengths_m.len(), 4);
    assert!(wall_lengths_m.iter().any(|&l| (l - 4.00).abs() < 1e-3));
    assert!(wall_lengths_m.iter().any(|&l| (l - 3.20).abs() < 1e-3));

    // Verify Hebrew partition wall length & weight (ACI 3 -> 0.35 mm)
    let partition = sheet
        .entities
        .iter()
        .find_map(|e| match e {
            CadEntity::Line {
                start,
                end,
                layer: Some(l),
                style,
                ..
            } if l == "מחיצות" => {
                Some((start.distance_to(*end) * m_per_pt_50, style.line_width_mm))
            }
            _ => None,
        })
        .expect("must find partition on מחיצות layer");
    assert!((partition.0 - 2.40).abs() < 1e-3);
    assert!((partition.1 - 0.35).abs() < 0.01);

    // 3. Verify reconstructed Door Swing Arc (0.80 m radius, 90 deg sweep)
    let door_arc = sheet
        .entities
        .iter()
        .find_map(|e| match e {
            CadEntity::Arc {
                radius,
                sweep_rad,
                fit_residual_pt,
                source_primitive,
                layer: Some(l),
                ..
            } if l == "A-DOOR" => Some((
                *radius * m_per_pt_50,
                *sweep_rad,
                *fit_residual_pt,
                *source_primitive,
            )),
            _ => None,
        })
        .expect("must reconstruct door swing Arc on A-DOOR");
    assert!(
        (door_arc.0 - 0.80).abs() < 1e-3,
        "expected 0.80 m door radius, got {}",
        door_arc.0
    );
    assert!((door_arc.1 - PI * 0.5).abs() < 0.01);
    assert!(door_arc.2 < 0.05);
    assert_eq!(door_arc.3, ArcSourceKind::CubicBezierSpline);

    // 4. Verify reconstructed 4-spline Column Circle (0.20 m radius)
    let col_circle = sheet
        .entities
        .iter()
        .find_map(|e| match e {
            CadEntity::Circle {
                radius,
                source_primitive,
                layer: Some(l),
                ..
            } if l == "A-COLUMN" => Some((*radius * m_per_pt_50, *source_primitive)),
            _ => None,
        })
        .expect("must reconstruct column Circle on A-COLUMN");
    assert!((col_circle.0 - 0.20).abs() < 1e-3);
    assert_eq!(col_circle.1, ArcSourceKind::CubicBezierSpline);

    // 5. Verify `join_dashes` merged exploded collinear beam dashes into ONE logical dashed line of 3.20 m
    assert_eq!(sheet.stats.joined_dashed_lines, 1);
    assert!(sheet.stats.dash_segments_consumed >= 15);
    let hidden_beam = sheet
        .entities
        .iter()
        .find_map(|e| match e {
            CadEntity::Line {
                start,
                end,
                layer: Some(l),
                is_logical_dashed,
                raw_segment_count,
                style,
                ..
            } if l == "A-HIDDEN" => Some((
                start.distance_to(*end) * m_per_pt_50,
                *is_logical_dashed,
                *raw_segment_count,
                style.dash_array_pt.clone(),
            )),
            _ => None,
        })
        .expect("must find joined dashed beam on A-HIDDEN");
    assert!(
        (hidden_beam.0 - 3.20).abs() < 2e-3,
        "expected 3.20 m dashed beam, got {}",
        hidden_beam.0
    );
    assert!(hidden_beam.1);
    assert!(hidden_beam.2 >= 15);
    assert_eq!(hidden_beam.3.len(), 2);

    // 6. Verify Hebrew & BiDi text round-trip through ToUnicode CMap
    let texts: Vec<&str> = sheet
        .entities
        .iter()
        .filter_map(|e| match e {
            CadEntity::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(texts.contains(&"תכנית קומת קרקע"), "texts: {texts:?}");
    assert!(texts.contains(&"קנ״מ 1:50"), "texts: {texts:?}");
    assert!(texts.contains(&"חדר מגורים"), "texts: {texts:?}");

    // 7. Verify Scale Calibration (`1:50` from all 3 channels + mandatory human confirmation!)
    let sp = &sheet.scale_proposal;
    assert_eq!(sp.suggested_scale.as_deref(), Some("1:50"));
    assert_eq!(sp.scale_denominator, Some(50));
    assert!((sp.meter_per_pdf_point.unwrap() - m_per_pt_50).abs() < 1e-9);
    assert!(sp.confidence >= 0.90, "confidence was {}", sp.confidence);
    assert!(sp.conflicts.is_empty(), "conflicts: {:?}", sp.conflicts);
    assert!(
        sp.requires_user_confirmation,
        "every PDF scale proposal requires human confirmation"
    );
    assert!(sp
        .evidence
        .iter()
        .any(|e| e.kind == ScaleEvidenceKind::TitleBlockNote));
    assert!(sp
        .evidence
        .iter()
        .any(|e| e.kind == ScaleEvidenceKind::DimensionCallout));
    assert!(sp
        .evidence
        .iter()
        .any(|e| e.kind == ScaleEvidenceKind::DoorSwingArc));

    // 8. Verify CanonicalDocumentEnvelope projection
    let env_unconfirmed = sheet.to_canonical_envelope(analyzed.report.clone(), None);
    assert!(!env_unconfirmed.scale_confirmed);
    assert_eq!(env_unconfirmed.units, "m");
    let env_confirmed = sheet.to_canonical_envelope(analyzed.report.clone(), Some(50));
    assert!(env_confirmed.scale_confirmed);
    assert!(!env_confirmed.drafting.is_empty());
}

#[test]
fn reconstructs_tessellated_polyline_arcs_and_circles_without_false_positives() {
    // Build a synthetic raw PDF stream containing:
    // 1) A 16-segment tessellated quarter-circle arc (radius = 50 pt, center = (100, 100))
    // 2) A 24-segment tessellated closed circle (radius = 30 pt, center = (300, 200))
    // 3) An 8-vertex stepped L-shaped room polygon (must stay Polyline, NOT circle!)
    let mut ops = String::from("0.75 w 0 0 0 RG\n");

    // 16-segment quarter arc
    for i in 0..=16 {
        let ang = (i as f64 / 16.0) * (PI * 0.5);
        let x = 100.0 + 50.0 * ang.cos();
        let y = 100.0 + 50.0 * ang.sin();
        if i == 0 {
            ops.push_str(&format!("{x:.4} {y:.4} m\n"));
        } else {
            ops.push_str(&format!("{x:.4} {y:.4} l\n"));
        }
    }
    ops.push_str("S\n");

    // 24-segment closed circle
    for i in 0..24 {
        let ang = (i as f64 / 24.0) * (2.0 * PI);
        let x = 300.0 + 30.0 * ang.cos();
        let y = 200.0 + 30.0 * ang.sin();
        if i == 0 {
            ops.push_str(&format!("{x:.4} {y:.4} m\n"));
        } else {
            ops.push_str(&format!("{x:.4} {y:.4} l\n"));
        }
    }
    ops.push_str("h S\n");

    // 6-vertex L-shaped room wall polygon
    let l_room = [
        (400.0, 100.0),
        (520.0, 100.0),
        (520.0, 180.0),
        (460.0, 180.0),
        (460.0, 240.0),
        (400.0, 240.0),
    ];
    for (idx, &(x, y)) in l_room.iter().enumerate() {
        if idx == 0 {
            ops.push_str(&format!("{x:.2} {y:.2} m\n"));
        } else {
            ops.push_str(&format!("{x:.2} {y:.2} l\n"));
        }
    }
    ops.push_str("h S\n");

    let pdf_bytes = build_minimal_raw_pdf(ops.as_bytes());
    let analyzed = analyze_pdf_bytes(&pdf_bytes, &AnalyzeOptions::default()).unwrap();
    let sheet = &analyzed.pages[0];

    assert_eq!(sheet.stats.reconstructed_arcs, 1);
    assert_eq!(sheet.stats.reconstructed_circles, 1);

    let arc = sheet
        .entities
        .iter()
        .find_map(|e| match e {
            CadEntity::Arc {
                center,
                radius,
                sweep_rad,
                source_primitive,
                ..
            } => Some((*center, *radius, *sweep_rad, *source_primitive)),
            _ => None,
        })
        .unwrap();
    assert!(arc.0.distance_to(Point2::new(100.0, 100.0)) < 0.05);
    assert!((arc.1 - 50.0).abs() < 0.05);
    assert!((arc.2 - PI * 0.5).abs() < 0.02);
    assert_eq!(arc.3, ArcSourceKind::TessellatedPolyline);

    let circle = sheet
        .entities
        .iter()
        .find_map(|e| match e {
            CadEntity::Circle {
                center,
                radius,
                source_primitive,
                ..
            } => Some((*center, *radius, *source_primitive)),
            _ => None,
        })
        .unwrap();
    assert!(circle.0.distance_to(Point2::new(300.0, 200.0)) < 0.05);
    assert!((circle.1 - 30.0).abs() < 0.05);
    assert_eq!(circle.2, ArcSourceKind::TessellatedPolyline);

    // L-shaped room must remain a 6-vertex closed Polyline!
    let pline_count = sheet
        .entities
        .iter()
        .filter(|e| matches!(e, CadEntity::Polyline { closed: true, vertices, .. } if vertices.len() == 6))
        .count();
    assert_eq!(pline_count, 1);
}

#[test]
fn decodes_legacy_visual_hebrew_form_xobjects_and_ctm_stack() {
    // Build a PDF testing:
    // - Form XObject (`Do`) with `/Matrix [2 0 0 2 50 60]` containing a 40 pt line -> 80 pt in page space!
    // - Legacy visual-LTR Hebrew string `"1:100 מ״נק"` emitted left-to-right via simple `Tj`
    //   with Windows-1255 bytes (`0xEC`='מ', `'\"'`, `0xF0`='נ', `0xF7`='ק') -> restored to logical `"קנ״מ 1:100"`!
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();

    let mut form_dict = Dictionary::new();
    form_dict.set("Type", Object::Name(b"XObject".to_vec()));
    form_dict.set("Subtype", Object::Name(b"Form".to_vec()));
    form_dict.set(
        "BBox",
        Object::Array(vec![
            Object::Integer(0),
            Object::Integer(0),
            Object::Integer(200),
            Object::Integer(200),
        ]),
    );
    form_dict.set(
        "Matrix",
        Object::Array(vec![
            Object::Real(2.0),
            Object::Real(0.0),
            Object::Real(0.0),
            Object::Real(2.0),
            Object::Real(50.0),
            Object::Real(60.0),
        ]),
    );
    let form_stream = Stream::new(form_dict, b"0 0 0 1 K 0.5 w 0 0 m 40 0 l S\n".to_vec());
    let form_id = doc.add_object(form_stream);

    // Font with ToUnicode mapping <01>..'1', <02>..':', <03>..'0', <04>..' ', <05>..'מ', <06>..'״', <07>..'נ', <08>..'ק'
    let cmap = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap
1 begincodespacerange <01> <20> endcodespacerange
8 beginbfchar
<01> <0031>
<02> <003A>
<03> <0030>
<04> <0020>
<05> <05DE>
<06> <05F4>
<07> <05E0>
<08> <05E7>
endbfchar endcmap end end";
    let cmap_id = doc.add_object(Stream::new(Dictionary::new(), cmap.to_vec()));

    let mut font_dict = Dictionary::new();
    font_dict.set("Type", Object::Name(b"Font".to_vec()));
    font_dict.set("Subtype", Object::Name(b"Type1".to_vec()));
    font_dict.set("BaseFont", Object::Name(b"LegacyCadHeb".to_vec()));
    font_dict.set("ToUnicode", Object::Reference(cmap_id));
    let font_id = doc.add_object(font_dict);

    let mut fonts_res = Dictionary::new();
    fonts_res.set("F1", Object::Reference(font_id));
    let mut xobj_res = Dictionary::new();
    xobj_res.set("Fm1", Object::Reference(form_id));
    let mut res = Dictionary::new();
    res.set("Font", Object::Dictionary(fonts_res));
    res.set("XObject", Object::Dictionary(xobj_res));

    // Visual LTR sequence: "1:100 מ״נק" = <01 02 01 03 03 04 05 06 07 08>
    let page_ops = b"q /Fm1 Do Q BT /F1 12 Tf 1 0 0 1 100 40 Tm <01020103030405060708> Tj ET\n";
    let content_id = doc.add_object(Stream::new(Dictionary::new(), page_ops.to_vec()));

    let mut page = Dictionary::new();
    page.set("Type", Object::Name(b"Page".to_vec()));
    page.set("Parent", Object::Reference(pages_id));
    page.set(
        "MediaBox",
        Object::Array(vec![
            Object::Integer(0),
            Object::Integer(0),
            Object::Real(841.89),
            Object::Real(595.28),
        ]),
    );
    page.set("Resources", Object::Dictionary(res));
    page.set("Contents", Object::Reference(content_id));
    let page_id = doc.add_object(page);

    let mut pages = Dictionary::new();
    pages.set("Type", Object::Name(b"Pages".to_vec()));
    pages.set("Kids", Object::Array(vec![Object::Reference(page_id)]));
    pages.set("Count", Object::Integer(1));
    doc.objects.insert(pages_id, Object::Dictionary(pages));

    let mut catalog = Dictionary::new();
    catalog.set("Type", Object::Name(b"Catalog".to_vec()));
    catalog.set("Pages", Object::Reference(pages_id));
    let cat_id = doc.add_object(catalog);
    doc.trailer.set("Root", Object::Reference(cat_id));

    let mut buf = Vec::new();
    doc.save_to(&mut buf).unwrap();

    let analyzed = analyze_pdf_bytes(&buf, &AnalyzeOptions::default()).unwrap();
    let sheet = &analyzed.pages[0];

    // Form XObject line transformed by [2 0 0 2 50 60]: (0,0)->(50,60), (40,0)->(130,60) => length 80 pt, lw 1.0 pt
    let line = sheet
        .entities
        .iter()
        .find_map(|e| match e {
            CadEntity::Line {
                start, end, style, ..
            } => Some((*start, *end, style.line_width_pt)),
            _ => None,
        })
        .unwrap();
    assert!((line.0.distance_to(Point2::new(50.0, 60.0))) < 1e-3);
    assert!((line.1.distance_to(Point2::new(130.0, 60.0))) < 1e-3);
    assert!((line.2 - 1.0).abs() < 1e-3);

    // Visual-order Hebrew `"1:100 מ״נק"` reversed cleanly to logical `"קנ״מ 1:100"` -> proposes 1:100!
    let txt = sheet
        .entities
        .iter()
        .find_map(|e| match e {
            CadEntity::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .unwrap();
    assert_eq!(txt, "קנ״מ 1:100");
    assert_eq!(
        sheet.scale_proposal.suggested_scale.as_deref(),
        Some("1:100")
    );
    assert!(sheet.scale_proposal.requires_user_confirmation);
}

#[test]
fn ctb_monochrome_and_stb_named_styles_map_colors_screening_and_weights() {
    let spec = PlotSheetSpec {
        sheet_size: SheetSize::A4,
        orientation: SheetOrientation::Landscape,
        model_units: ModelUnits::Meters,
        default_scale_denominator: 50.0,
        layers: vec![
            PlotLayerSpec::simple("RED-FINE", 1, 0.99), // CTB ACI 1 overrides weight -> 0.18 mm & black
            PlotLayerSpec::simple("CYAN-WALL", 4, 0.99), // CTB ACI 4 overrides weight -> 0.50 mm & black
            PlotLayerSpec::simple("GREY-HATCH", 8, 0.99), // CTB ACI 8 overrides weight -> 0.13 mm & 60% screened grey
            PlotLayerSpec {
                name: "STB-DASH".to_string(),
                aci_color: Some(5),
                rgb_color: None,
                line_weight_mm: None,
                named_plot_style: Some("Hidden-Dash".to_string()),
                dash_pattern_mm: Vec::new(),
                visible: true,
                plottable: true,
            },
        ],
        entities: vec![
            PlotEntity::Line {
                start: Point2::new(0.0, 0.0),
                end: Point2::new(2.0, 0.0),
                layer: "RED-FINE".to_string(),
                style: EntityPlotStyle::default(),
                explode_dashes: false,
            },
            PlotEntity::Line {
                start: Point2::new(0.0, 0.5),
                end: Point2::new(2.0, 0.5),
                layer: "CYAN-WALL".to_string(),
                style: EntityPlotStyle::default(),
                explode_dashes: false,
            },
            PlotEntity::Line {
                start: Point2::new(0.0, 1.0),
                end: Point2::new(2.0, 1.0),
                layer: "GREY-HATCH".to_string(),
                style: EntityPlotStyle::default(),
                explode_dashes: false,
            },
            PlotEntity::Line {
                start: Point2::new(0.0, 1.5),
                end: Point2::new(2.0, 1.5),
                layer: "STB-DASH".to_string(),
                style: EntityPlotStyle::default(),
                explode_dashes: false,
            },
        ],
        viewports: Vec::new(),
        plot_style_table: PlotStyleTable::monochrome(),
        title_block: None,
        revision_overlay: None,
        compress_streams: true,
    };

    let (pdf_bytes, _) = plot_sheet_pdf(&spec).unwrap();
    let analyzed = analyze_pdf_bytes(&pdf_bytes, &AnalyzeOptions::default()).unwrap();
    let sheet = &analyzed.pages[0];

    for ent in &sheet.entities {
        if let CadEntity::Line {
            layer: Some(l),
            style,
            is_logical_dashed,
            ..
        } = ent
        {
            match l.as_str() {
                "RED-FINE" => {
                    assert_eq!(style.color, ColorRgba::BLACK);
                    assert!((style.line_width_mm - 0.18).abs() < 0.005);
                }
                "CYAN-WALL" => {
                    assert_eq!(style.color, ColorRgba::BLACK);
                    assert!((style.line_width_mm - 0.50).abs() < 0.005);
                }
                "GREY-HATCH" => {
                    // 60% screened black -> RGB(102, 102, 102)
                    assert_eq!(style.color, ColorRgba::rgb(102, 102, 102));
                    assert!((style.line_width_mm - 0.13).abs() < 0.005);
                }
                "STB-DASH" => {
                    assert_eq!(style.color, ColorRgba::BLACK);
                    assert!((style.line_width_mm - 0.18).abs() < 0.005);
                    assert!(*is_logical_dashed);
                    assert_eq!(style.dash_array_pt.len(), 2);
                }
                _ => {}
            }
        }
    }
}

#[test]
fn multi_viewport_scales_and_per_viewport_frozen_layers() {
    // Plot an A2 sheet with TWO paper-space viewports:
    // - Left viewport: 1:100 overall plan (freezes "DETAIL-NOTES")
    // - Right viewport: 1:20 enlarged detail (freezes "SITE-GRID")
    // A 1.00 m wall must measure 10.00 mm on paper in the 1:100 viewport and 50.00 mm in the 1:20 viewport!
    let spec = PlotSheetSpec {
        sheet_size: SheetSize::A2,
        orientation: SheetOrientation::Landscape,
        model_units: ModelUnits::Meters,
        default_scale_denominator: 100.0,
        layers: vec![
            PlotLayerSpec::simple("A-WALL", 7, 0.35),
            PlotLayerSpec::simple("SITE-GRID", 8, 0.13),
            PlotLayerSpec::simple("DETAIL-NOTES", 2, 0.25),
        ],
        entities: vec![
            PlotEntity::Line {
                start: Point2::new(0.0, 0.0),
                end: Point2::new(1.0, 0.0),
                layer: "A-WALL".to_string(),
                style: EntityPlotStyle::default(),
                explode_dashes: false,
            },
            PlotEntity::Line {
                start: Point2::new(0.0, 0.5),
                end: Point2::new(2.0, 0.5),
                layer: "SITE-GRID".to_string(),
                style: EntityPlotStyle::default(),
                explode_dashes: false,
            },
            PlotEntity::Line {
                start: Point2::new(0.0, -0.2),
                end: Point2::new(0.5, -0.2),
                layer: "DETAIL-NOTES".to_string(),
                style: EntityPlotStyle::default(),
                explode_dashes: false,
            },
        ],
        viewports: vec![
            PlotViewport {
                id: "vp-plan-100".to_string(),
                paper_rect_mm: RectMm {
                    x_mm: 15.0,
                    y_mm: 20.0,
                    width_mm: 260.0,
                    height_mm: 360.0,
                },
                model_center: Point2::new(0.5, 0.0),
                scale_denominator: 100.0,
                frozen_layers: vec!["DETAIL-NOTES".to_string()],
                draw_border: true,
                title: Some("תכנית 1:100".to_string()),
            },
            PlotViewport {
                id: "vp-detail-20".to_string(),
                paper_rect_mm: RectMm {
                    x_mm: 295.0,
                    y_mm: 20.0,
                    width_mm: 280.0,
                    height_mm: 360.0,
                },
                model_center: Point2::new(0.5, 0.0),
                scale_denominator: 20.0,
                frozen_layers: vec!["SITE-GRID".to_string()],
                draw_border: true,
                title: Some("פרט 1:20".to_string()),
            },
        ],
        plot_style_table: PlotStyleTable::architectural_metric(),
        title_block: None,
        revision_overlay: None,
        compress_streams: true,
    };

    let (pdf_bytes, _) = plot_sheet_pdf(&spec).unwrap();
    let analyzed = analyze_pdf_bytes(&pdf_bytes, &AnalyzeOptions::default()).unwrap();
    let sheet = &analyzed.pages[0];

    let mut wall_paper_mm: Vec<f64> = sheet
        .entities
        .iter()
        .filter_map(|e| match e {
            CadEntity::Line {
                start,
                end,
                layer: Some(l),
                ..
            } if l == "A-WALL" => Some(pt_to_mm(start.distance_to(*end))),
            _ => None,
        })
        .collect();
    wall_paper_mm.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(wall_paper_mm.len(), 2);
    // 1.00 m @ 1:100 = 10.00 mm; 1.00 m @ 1:20 = 50.00 mm
    assert!((wall_paper_mm[0] - 10.0).abs() < 0.02);
    assert!((wall_paper_mm[1] - 50.0).abs() < 0.02);

    // Frozen layer check: SITE-GRID appears ONLY once (in 1:100), DETAIL-NOTES appears ONLY once (in 1:20)!
    let grid_count = sheet
        .entities
        .iter()
        .filter(|e| e.layer() == Some("SITE-GRID"))
        .count();
    let detail_count = sheet
        .entities
        .iter()
        .filter(|e| e.layer() == Some("DETAIL-NOTES"))
        .count();
    assert_eq!(grid_count, 1);
    assert_eq!(detail_count, 1);
}

#[test]
fn revision_cloud_change_table_and_proposal_sketch_overlay_on_existing_pdf() {
    // 1. Plot a clean base architectural sheet
    let base_spec = PlotSheetSpec {
        sheet_size: SheetSize::A3,
        orientation: SheetOrientation::Landscape,
        model_units: ModelUnits::Meters,
        default_scale_denominator: 50.0,
        layers: vec![PlotLayerSpec::simple("A-WALL", 4, 0.50)],
        entities: vec![PlotEntity::Line {
            start: Point2::new(0.0, 0.0),
            end: Point2::new(3.5, 0.0),
            layer: "A-WALL".to_string(),
            style: EntityPlotStyle::default(),
            explode_dashes: false,
        }],
        ..PlotSheetSpec::default()
    };
    let (base_pdf, _) = plot_sheet_pdf(&base_spec).unwrap();

    // 2. Overlay scalloped revision cloud + bilingual dimensional change table + default banner
    let overlay = RevisionOverlaySpec {
        clouds: vec![RevisionCloudSpec {
            polygon: vec![Point2::new(120.0, 110.0), Point2::new(180.0, 150.0)],
            coord_space: CloudCoordSpace::PaperMm,
            scallop_chord_mm: 6.0,
            revision_tag: Some("1".to_string()),
        }],
        changes: vec![RevisionChangeRow {
            tag: "1".to_string(),
            description_he: "הרחבת דלת חדר רחצה".to_string(),
            description_en: "Widen bathroom door".to_string(),
            clause: "ת״י 1918 חלק 2".to_string(),
            before_value: "70 ס״מ".to_string(),
            after_value: "80 ס״מ".to_string(),
        }],
        revision_color: None,
        proposal_sketch_banner: true,
        banner_he: None,
        banner_en: None,
        sketch_entities: vec![PlotEntity::Arc {
            center: Point2::new(2.0, 2.0),
            radius: 0.80,
            start_angle_rad: 0.0,
            end_angle_rad: PI * 0.5,
            layer: "PROPOSAL-SKETCH".to_string(),
            style: EntityPlotStyle::default(),
        }],
    };

    let (overlaid_pdf, _) =
        plot_overlay_on_existing_pdf(&base_pdf, 1, &overlay, Some(50.0), ModelUnits::Meters)
            .expect("overlay must succeed");

    let analyzed = analyze_pdf_bytes(&overlaid_pdf, &AnalyzeOptions::default()).unwrap();
    let sheet = &analyzed.pages[0];

    // Original base wall is intact
    let has_base_wall = sheet.entities.iter().any(|e| match e {
        CadEntity::Line {
            start,
            end,
            layer: Some(l),
            ..
        } if l == "A-WALL" => (start.distance_to(*end) * M_PER_PT * 50.0 - 3.50).abs() < 1e-3,
        _ => false,
    });
    assert!(has_base_wall, "base PDF wall must survive overlay intact");

    // Scalloped revision cloud arcs exist on REVISION-CLOUD layer
    let scallop_arcs = sheet
        .entities
        .iter()
        .filter(|e| matches!(e, CadEntity::Arc { layer: Some(l), .. } if l == "REVISION-CLOUD"))
        .count();
    assert!(
        scallop_arcs >= 20,
        "expected >= 20 scalloped revision cloud arcs, got {scallop_arcs}"
    );

    // Default proposal overlay banner & bilingual dimensional change table are present
    let all_texts: Vec<&str> = sheet
        .entities
        .iter()
        .filter_map(|e| match e {
            CadEntity::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        all_texts.contains(&PROPOSAL_SKETCH_BANNER_HE),
        "must contain default proposal overlay banner, got: {all_texts:?}"
    );
    assert!(
        all_texts.contains(&"ת״י 1918 חלק 2"),
        "must contain caller-supplied overlay note, got: {all_texts:?}"
    );
    assert!(
        all_texts.iter().any(|t| t.contains("הרחבת דלת חדר רחצה")),
        "must contain Hebrew change description, got: {all_texts:?}"
    );
}

#[test]
fn detects_scale_conflict_when_sheet_note_disagrees_with_drawn_dimension() {
    // Title block claims "קנ״מ 1:50", but the sheet was actually plotted at 1:100 ("fit-to-page" hazard)!
    let spec = PlotSheetSpec {
        sheet_size: SheetSize::A3,
        orientation: SheetOrientation::Landscape,
        model_units: ModelUnits::Meters,
        default_scale_denominator: 100.0, // physically 1:100!
        layers: vec![PlotLayerSpec::simple("A-ANNO-DIMS", 1, 0.18)],
        entities: vec![PlotEntity::DimensionLinear {
            p1: Point2::new(0.0, 0.0),
            p2: Point2::new(4.0, 0.0),
            offset: -0.5,
            text_override: Some("400".to_string()),
            layer: "A-ANNO-DIMS".to_string(),
            style: EntityPlotStyle::default(),
        }],
        title_block: Some(TitleBlockSpec {
            project_name_he: "בדיקת סתירת קנ״מ".to_string(),
            drawing_title_he: "תכנית".to_string(),
            sheet_number: "A-01".to_string(),
            scale_label: "קנ״מ 1:50".to_string(), // conflicting note!
            architect_name: "בדיקה".to_string(),
            date: "2026".to_string(),
            revision_code: None,
            draw_north_arrow: false,
        }),
        ..PlotSheetSpec::default()
    };

    let (pdf_bytes, _) = plot_sheet_pdf(&spec).unwrap();
    let analyzed = analyze_pdf_bytes(&pdf_bytes, &AnalyzeOptions::default()).unwrap();
    let sp = &analyzed.pages[0].scale_proposal;

    assert!(!sp.conflicts.is_empty(), "must flag 1:50 vs 1:100 conflict");
    assert_eq!(
        sp.scale_denominator,
        Some(100),
        "geometric vector measurement (1:100) must outweigh stale note (1:50)"
    );
    assert!(sp.confidence <= 0.55);
    assert!(sp.requires_user_confirmation);
}

#[test]
fn truetype_font_outline_embedding_and_cli_roundtrip() {
    // Test TrueType outline extraction via `ttf-parser` if a system Arial/Helvetica TTF exists on macOS/Linux
    let candidate_ttfs = [
        "/System/Library/Fonts/Supplemental/Arial.ttf",
        "/System/Library/Fonts/Supplemental/Courier New.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ];
    if let Some(path) = candidate_ttfs
        .iter()
        .find(|p| std::path::Path::new(p).exists())
    {
        let ttf_bytes = std::fs::read(path).unwrap();
        let spec = PlotSheetSpec {
            entities: vec![PlotEntity::Text {
                text: "SCALE 1:50".to_string(),
                position: Point2::new(0.0, 0.0),
                height_mm: 4.0,
                rotation_deg: 0.0,
                align: TextAlign::Start,
                layer: "0".to_string(),
                style: EntityPlotStyle::default(),
            }],
            ..PlotSheetSpec::default()
        };
        let (pdf_bytes, _) =
            plot_sheet_pdf_with_font(&spec, PlotFontSource::TrueTypeBytes(ttf_bytes)).unwrap();
        let analyzed = analyze_pdf_bytes(&pdf_bytes, &AnalyzeOptions::default()).unwrap();
        assert_eq!(
            analyzed.pages[0].scale_proposal.suggested_scale.as_deref(),
            Some("1:50")
        );
    }

    // Exercise the compiled `nimer-pdf-cad` CLI binary (`plot`, `analyze --json`, `calibrate-scale --json`, `plot-revision --proposal-sketch --json`)
    let bin = env!("CARGO_BIN_EXE_nimer-pdf-cad");
    let tmp_dir = std::env::temp_dir().join(format!("nimer_pdf_cad_cli_{}", std::process::id()));
    std::fs::create_dir_all(&tmp_dir).unwrap();

    let spec_path = tmp_dir.join("plan_spec.json");
    let out_pdf = tmp_dir.join("plan_out.pdf");
    let rev_pdf = tmp_dir.join("plan_rev.pdf");

    let cli_spec = PlotSheetSpec {
        default_scale_denominator: 50.0,
        entities: vec![
            PlotEntity::Line {
                start: Point2::new(0.0, 0.0),
                end: Point2::new(5.0, 0.0),
                layer: "A-WALL".to_string(),
                style: EntityPlotStyle::default(),
                explode_dashes: false,
            },
            PlotEntity::DimensionLinear {
                p1: Point2::new(0.0, 0.0),
                p2: Point2::new(5.0, 0.0),
                offset: -0.4,
                text_override: Some("500".to_string()),
                layer: "A-ANNO-DIMS".to_string(),
                style: EntityPlotStyle::default(),
            },
        ],
        ..PlotSheetSpec::default()
    };
    std::fs::write(&spec_path, serde_json::to_vec_pretty(&cli_spec).unwrap()).unwrap();

    // 1. CLI `plot --json`
    let plot_out = Command::new(bin)
        .args([
            "plot",
            spec_path.to_str().unwrap(),
            "-o",
            out_pdf.to_str().unwrap(),
            "--ctb",
            "monochrome",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(plot_out.status.success(), "{:?}", plot_out);
    let plot_json: serde_json::Value = serde_json::from_slice(&plot_out.stdout).unwrap();
    assert_eq!(plot_json["status"], "ok");

    // 2. CLI `calibrate-scale --json`
    let cal_out = Command::new(bin)
        .args(["calibrate-scale", out_pdf.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(cal_out.status.success(), "{:?}", cal_out);
    let cal_json: serde_json::Value = serde_json::from_slice(&cal_out.stdout).unwrap();
    assert_eq!(
        cal_json["pages"][0]["scale_proposal"]["suggested_scale"],
        "1:50"
    );
    assert_eq!(
        cal_json["pages"][0]["scale_proposal"]["requires_user_confirmation"],
        true
    );

    // 3. CLI `plot-revision --proposal-sketch --json` over existing PDF
    let rev_out = Command::new(bin)
        .args([
            "plot-revision",
            out_pdf.to_str().unwrap(),
            "-o",
            rev_pdf.to_str().unwrap(),
            "--proposal-sketch",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(rev_out.status.success(), "{:?}", rev_out);

    // 4. CLI `analyze --json` on revision PDF
    let an_out = Command::new(bin)
        .args(["analyze", rev_pdf.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(an_out.status.success(), "{:?}", an_out);
    let an_str = String::from_utf8(an_out.stdout).unwrap();
    assert!(an_str.contains(PROPOSAL_SKETCH_BANNER_HE));

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

fn build_minimal_raw_pdf(content_ops: &[u8]) -> Vec<u8> {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let content_id = doc.add_object(Stream::new(Dictionary::new(), content_ops.to_vec()));

    let mut page = Dictionary::new();
    page.set("Type", Object::Name(b"Page".to_vec()));
    page.set("Parent", Object::Reference(pages_id));
    page.set(
        "MediaBox",
        Object::Array(vec![
            Object::Integer(0),
            Object::Integer(0),
            Object::Real(841.89),
            Object::Real(595.28),
        ]),
    );
    page.set("Resources", Object::Dictionary(Dictionary::new()));
    page.set("Contents", Object::Reference(content_id));
    let page_id = doc.add_object(page);

    let mut pages = Dictionary::new();
    pages.set("Type", Object::Name(b"Pages".to_vec()));
    pages.set("Kids", Object::Array(vec![Object::Reference(page_id)]));
    pages.set("Count", Object::Integer(1));
    doc.objects.insert(pages_id, Object::Dictionary(pages));

    let mut catalog = Dictionary::new();
    catalog.set("Type", Object::Name(b"Catalog".to_vec()));
    catalog.set("Pages", Object::Reference(pages_id));
    catalog.set(
        "Lang",
        Object::String(b"he-IL".to_vec(), StringFormat::Literal),
    );
    let cat_id = doc.add_object(catalog);
    doc.trailer.set("Root", Object::Reference(cat_id));

    let mut out = Vec::new();
    doc.save_to(&mut out).unwrap();
    out
}

// ---------------------------------------------------------------------------
// Synthetic Helpers for Filter Chains, LZW, Predictors & Nested Forms
// ---------------------------------------------------------------------------

fn encode_ascii85(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let chunk = &data[i..data.len().min(i + 4)];
        if chunk.len() == 4 && chunk == [0, 0, 0, 0] {
            out.push(b'z');
            i += 4;
            continue;
        }
        let mut buf = [0_u8; 4];
        buf[..chunk.len()].copy_from_slice(chunk);
        let mut val = u32::from_be_bytes(buf);
        let mut digits = [0_u8; 5];
        for d in digits.iter_mut().rev() {
            *d = b'!' + (val % 85) as u8;
            val /= 85;
        }
        out.extend_from_slice(&digits[..chunk.len() + 1]);
        i += chunk.len();
    }
    out.extend_from_slice(b"~>");
    out
}

fn encode_flate_zlib(data: &[u8]) -> Vec<u8> {
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

fn encode_lzw(data: &[u8], early_change: i64) -> Vec<u8> {
    use std::collections::HashMap;
    struct BitWriter {
        bytes: Vec<u8>,
        cur: u8,
        bits_in_cur: u8,
    }
    impl BitWriter {
        fn write(&mut self, val: u32, width: u32) {
            for shift in (0..width).rev() {
                let bit = ((val >> shift) & 1) as u8;
                self.cur = (self.cur << 1) | bit;
                self.bits_in_cur += 1;
                if self.bits_in_cur == 8 {
                    self.bytes.push(self.cur);
                    self.cur = 0;
                    self.bits_in_cur = 0;
                }
            }
        }
        fn finish(mut self) -> Vec<u8> {
            if self.bits_in_cur > 0 {
                self.bytes.push(self.cur << (8 - self.bits_in_cur));
            }
            self.bytes
        }
    }

    let mut w = BitWriter {
        bytes: Vec::new(),
        cur: 0,
        bits_in_cur: 0,
    };
    let mut dict: HashMap<Vec<u8>, u32> = (0..=255u32).map(|b| (vec![b as u8], b)).collect();
    let mut next_code: u32 = 258;
    let mut code_width: u32 = 9;
    let early = early_change as u32;

    w.write(256, code_width); // CLEAR
    if !data.is_empty() {
        let mut cur = vec![data[0]];
        for &b in &data[1..] {
            let mut cand = cur.clone();
            cand.push(b);
            if dict.contains_key(&cand) {
                cur = cand;
            } else {
                w.write(dict[&cur], code_width);
                if next_code < 4096 {
                    dict.insert(cand, next_code);
                    next_code += 1;
                    let threshold = (1u32 << code_width).saturating_sub(early);
                    if next_code >= threshold && code_width < 12 {
                        code_width += 1;
                    }
                }
                cur = vec![b];
            }
        }
        w.write(dict[&cur], code_width);
    }
    w.write(257, code_width); // EOD
    w.finish()
}

fn encode_png_predictor_up_rows(raw: &[u8], columns: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut prev = vec![0_u8; columns];
    for row in raw.chunks(columns) {
        out.push(2); // PNG filter 2 = Up
        for (i, &b) in row.iter().enumerate() {
            out.push(b.wrapping_sub(prev[i]));
        }
        prev[..row.len()].copy_from_slice(row);
    }
    out
}

#[test]
fn decompresses_filter_chains_lzw_runlength_asciihex_and_predictors() {
    use nimer_pdf_cad::reader::decompress_pdf_stream;

    // 1. Chained /Filter [/ASCII85Decode /FlateDecode]
    let payload = b"0.5 w 0 0 m 120 0 l S\n";
    let chained_data = encode_ascii85(&encode_flate_zlib(payload));
    let mut dict = Dictionary::new();
    dict.set(
        "Filter",
        Object::Array(vec![
            Object::Name(b"ASCII85Decode".to_vec()),
            Object::Name(b"FlateDecode".to_vec()),
        ]),
    );
    let stream = Stream::new(dict, chained_data);
    assert_eq!(decompress_pdf_stream(&stream).unwrap(), payload);

    // Also test full PDF page with chained [/ASCII85Decode /FlateDecode] content stream
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let mut c_dict = Dictionary::new();
    c_dict.set(
        "Filter",
        Object::Array(vec![
            Object::Name(b"ASCII85Decode".to_vec()),
            Object::Name(b"FlateDecode".to_vec()),
        ]),
    );
    let content_id = doc.add_object(Stream::new(
        c_dict,
        encode_ascii85(&encode_flate_zlib(payload)),
    ));
    let mut page = Dictionary::new();
    page.set("Type", Object::Name(b"Page".to_vec()));
    page.set("Parent", Object::Reference(pages_id));
    page.set(
        "MediaBox",
        Object::Array(vec![
            Object::Integer(0),
            Object::Integer(0),
            Object::Real(400.0),
            Object::Real(300.0),
        ]),
    );
    page.set("Contents", Object::Reference(content_id));
    let page_id = doc.add_object(page);
    let mut pages = Dictionary::new();
    pages.set("Type", Object::Name(b"Pages".to_vec()));
    pages.set("Kids", Object::Array(vec![Object::Reference(page_id)]));
    pages.set("Count", Object::Integer(1));
    doc.objects.insert(pages_id, Object::Dictionary(pages));
    let mut catalog = Dictionary::new();
    catalog.set("Type", Object::Name(b"Catalog".to_vec()));
    catalog.set("Pages", Object::Reference(pages_id));
    let cat_id = doc.add_object(catalog);
    doc.trailer.set("Root", Object::Reference(cat_id));
    let mut pdf_buf = Vec::new();
    doc.save_to(&mut pdf_buf).unwrap();
    let analyzed = analyze_pdf_bytes(&pdf_buf, &AnalyzeOptions::default()).unwrap();
    let has_120 = analyzed.pages[0].entities.iter().any(|e| match e {
        CadEntity::Line { start, end, .. } => (start.distance_to(*end) - 120.0).abs() < 1e-3,
        _ => false,
    });
    assert!(has_120, "chained A85+Fl page stream must yield 120 pt line");

    // 2. PNG /Predictor 12 (Up row filter) with /Columns 4
    let raw_rows: Vec<u8> = vec![
        10, 20, 30, 40, // row 0
        15, 25, 35, 50, // row 1
        15, 10, 5, 250, // row 2 (wraps modulo 256)
    ];
    let png_up = encode_png_predictor_up_rows(&raw_rows, 4);
    let mut p_parms = Dictionary::new();
    p_parms.set("Predictor", Object::Integer(12));
    p_parms.set("Columns", Object::Integer(4));
    let mut p_dict = Dictionary::new();
    p_dict.set("Filter", Object::Name(b"FlateDecode".to_vec()));
    p_dict.set("DecodeParms", Object::Dictionary(p_parms));
    let p_stream = Stream::new(p_dict, encode_flate_zlib(&png_up));
    assert_eq!(decompress_pdf_stream(&p_stream).unwrap(), raw_rows);

    // 3. PNG /Predictor 15 exercising all 5 PNG row filters: 0=None, 1=Sub, 2=Up, 3=Average, 4=Paeth
    let mut all_filters = Vec::new();
    let cols = 4usize;
    let r0 = [10u8, 20, 30, 40];
    let r1 = [12u8, 25, 35, 45];
    let r2 = [20u8, 30, 40, 50];
    let r3 = [22u8, 36, 44, 58];
    let r4 = [30u8, 40, 52, 70];
    // Row 0: None (0)
    all_filters.push(0);
    all_filters.extend_from_slice(&r0);
    // Row 1: Sub (1)
    all_filters.push(1);
    for i in 0..cols {
        let left = if i > 0 { r1[i - 1] } else { 0 };
        all_filters.push(r1[i].wrapping_sub(left));
    }
    // Row 2: Up (2)
    all_filters.push(2);
    for i in 0..cols {
        all_filters.push(r2[i].wrapping_sub(r1[i]));
    }
    // Row 3: Average (3)
    all_filters.push(3);
    for i in 0..cols {
        let left = if i > 0 { r3[i - 1] } else { 0 } as u16;
        let up = r2[i] as u16;
        all_filters.push(r3[i].wrapping_sub(((left + up) / 2) as u8));
    }
    // Row 4: Paeth (4)
    let paeth = |a: u8, b: u8, c: u8| -> u8 {
        let (ai, bi, ci) = (a as i32, b as i32, c as i32);
        let p = ai + bi - ci;
        let (pa, pb, pc) = ((p - ai).abs(), (p - bi).abs(), (p - ci).abs());
        if pa <= pb && pa <= pc {
            a
        } else if pb <= pc {
            b
        } else {
            c
        }
    };
    all_filters.push(4);
    for i in 0..cols {
        let left = if i > 0 { r4[i - 1] } else { 0 };
        let up = r3[i];
        let ul = if i > 0 { r3[i - 1] } else { 0 };
        all_filters.push(r4[i].wrapping_sub(paeth(left, up, ul)));
    }
    let mut p15_parms = Dictionary::new();
    p15_parms.set("Predictor", Object::Integer(15));
    p15_parms.set("Columns", Object::Integer(cols as i64));
    let mut p15_dict = Dictionary::new();
    p15_dict.set("Filter", Object::Name(b"Fl".to_vec()));
    p15_dict.set("DecodeParms", Object::Dictionary(p15_parms));
    let p15_stream = Stream::new(p15_dict, encode_flate_zlib(&all_filters));
    let mut expected_p15 = Vec::new();
    for r in [r0, r1, r2, r3, r4] {
        expected_p15.extend_from_slice(&r);
    }
    assert_eq!(decompress_pdf_stream(&p15_stream).unwrap(), expected_p15);

    // 4. TIFF /Predictor 2 horizontal differencing
    let tiff_raw = vec![100u8, 105, 110, 102, 50, 60, 55, 80];
    let mut tiff_enc = tiff_raw.clone();
    for row in tiff_enc.chunks_mut(4) {
        for i in (1..4).rev() {
            row[i] = row[i].wrapping_sub(row[i - 1]);
        }
    }
    let mut t_parms = Dictionary::new();
    t_parms.set("Predictor", Object::Integer(2));
    t_parms.set("Colors", Object::Integer(1));
    t_parms.set("BitsPerComponent", Object::Integer(8));
    t_parms.set("Columns", Object::Integer(4));
    let mut t_dict = Dictionary::new();
    t_dict.set("Filter", Object::Name(b"FlateDecode".to_vec()));
    t_dict.set("DecodeParms", Object::Dictionary(t_parms));
    let t_stream = Stream::new(t_dict, encode_flate_zlib(&tiff_enc));
    assert_eq!(decompress_pdf_stream(&t_stream).unwrap(), tiff_raw);

    // 5. /LZWDecode with both /EarlyChange 1 (default) and /EarlyChange 0 (including KwKwK repeat!)
    let lzw_payload = b"ABABABABABABABAB0.5 w 10 10 m 90 10 l S\n";
    for early in [1_i64, 0_i64] {
        let mut lzw_parms = Dictionary::new();
        lzw_parms.set("EarlyChange", Object::Integer(early));
        let mut lzw_dict = Dictionary::new();
        lzw_dict.set("Filter", Object::Name(b"LZWDecode".to_vec()));
        lzw_dict.set("DecodeParms", Object::Dictionary(lzw_parms));
        let lzw_stream = Stream::new(lzw_dict, encode_lzw(lzw_payload, early));
        assert_eq!(
            decompress_pdf_stream(&lzw_stream).unwrap(),
            lzw_payload,
            "LZWDecode failed for EarlyChange={early}"
        );
    }

    // 6. /ASCIIHexDecode and /RunLengthDecode
    let mut ahx_dict = Dictionary::new();
    ahx_dict.set("Filter", Object::Name(b"AHx".to_vec()));
    let ahx_stream = Stream::new(ahx_dict, b"48 65 6C 6C 6F 5>".to_vec());
    assert_eq!(decompress_pdf_stream(&ahx_stream).unwrap(), b"HelloP");

    let mut rl_dict = Dictionary::new();
    rl_dict.set("Filter", Object::Name(b"RL".to_vec()));
    // Copy 3 bytes ('A','B','C'), repeat 'X' 4 times (257 - 253 = 4), EOD (128)
    let rl_stream = Stream::new(rl_dict, vec![2, b'A', b'B', b'C', 253, b'X', 128]);
    assert_eq!(decompress_pdf_stream(&rl_stream).unwrap(), b"ABCXXXX");
}

#[test]
fn xref_and_objstm_with_png_predictor_12_and_raised_limits() {
    use nimer_pdf_cad::reader::parse_tounicode_cmap;

    // 1. Verify `beginbfrange` accepts > 4096 entries (cap raised to 65536).
    let cmap_src = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap
1 begincodespacerange <0000> <FFFF> endcodespacerange
1 beginbfrange
<0000> <176F> <0041>
endbfrange
endcmap end end";
    let (cmap, is_two_byte) = parse_tounicode_cmap(cmap_src);
    assert!(is_two_byte);
    assert_eq!(cmap.len(), 6000, "beginbfrange must decode 6000 entries");
    assert_eq!(
        cmap.get(&0x176F).map(String::as_str),
        Some(
            char::from_u32(0x0041 + 0x176F)
                .unwrap()
                .to_string()
                .as_str()
        )
    );

    // 2. Build a PDF 1.5+ file with `/ObjStm` and `/XRef` compressed with FlateDecode + PNG `/Predictor 12`
    //    and indirect reference nesting depth 20 (exceeding the old cap of 8).
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let content_id = doc.add_object(Stream::new(
        Dictionary::new(),
        b"0.5 w 0 0 m 75 0 l S\n".to_vec(),
    ));
    let mut page = Dictionary::new();
    page.set("Type", Object::Name(b"Page".to_vec()));
    page.set("Parent", Object::Reference(pages_id));
    page.set(
        "MediaBox",
        Object::Array(vec![
            Object::Integer(0),
            Object::Integer(0),
            Object::Real(400.0),
            Object::Real(300.0),
        ]),
    );
    // Deep indirect reference chain of depth 20 for Resources -> empty dict
    let mut target_id = doc.add_object(Object::Dictionary(Dictionary::new()));
    for _ in 0..20 {
        target_id = doc.add_object(Object::Reference(target_id));
    }
    page.set("Resources", Object::Reference(target_id));
    page.set("Contents", Object::Reference(content_id));
    let page_id = doc.add_object(page);
    let mut pages = Dictionary::new();
    pages.set("Type", Object::Name(b"Pages".to_vec()));
    pages.set("Kids", Object::Array(vec![Object::Reference(page_id)]));
    pages.set("Count", Object::Integer(1));
    doc.objects.insert(pages_id, Object::Dictionary(pages));
    let mut catalog = Dictionary::new();
    catalog.set("Type", Object::Name(b"Catalog".to_vec()));
    catalog.set("Pages", Object::Reference(pages_id));
    let cat_id = doc.add_object(catalog);
    doc.trailer.set("Root", Object::Reference(cat_id));

    let mut pdf_buf = Vec::new();
    doc.save_to(&mut pdf_buf).unwrap();

    // Verify depth-20 indirect reference chain resolves cleanly (exceeding the old cap of 8).
    let analyzed = analyze_pdf_bytes(&pdf_buf, &AnalyzeOptions::default()).unwrap();
    let has_75 = analyzed.pages[0].entities.iter().any(|e| match e {
        CadEntity::Line { start, end, .. } => (start.distance_to(*end) - 75.0).abs() < 1e-3,
        _ => false,
    });
    assert!(has_75, "PDF with depth-20 indirect ref must load cleanly");

    // Verify standalone raw PDF 1.5 with BOTH a Flate-compressed `/ObjStm` (storing objects 1, 2, 3)
    // AND a PNG `/Predictor 12` `/XRef` stream pointing into it!
    let mut raw = Vec::new();
    raw.extend_from_slice(b"%PDF-1.5\n%\xE2\xE3\xCF\xD3\n");

    let o1 = b"<< /Type /Catalog /Pages 2 0 R >> ";
    let o2 = b"<< /Type /Pages /Kids [3 0 R] /Count 1 >> ";
    let o3 = b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R >>";
    let header = format!("1 0 2 {} 3 {} ", o1.len(), o1.len() + o2.len());
    let first_off = header.len();
    let mut objstm_plain = header.into_bytes();
    objstm_plain.extend_from_slice(o1);
    objstm_plain.extend_from_slice(o2);
    objstm_plain.extend_from_slice(o3);
    let objstm_enc = encode_flate_zlib(&objstm_plain);

    let c_bytes = b"0.5 w 0 0 m 55 0 l S\n";
    let off4 = raw.len();
    raw.extend_from_slice(format!("4 0 obj\n<< /Length {} >>\nstream\n", c_bytes.len()).as_bytes());
    raw.extend_from_slice(c_bytes);
    raw.extend_from_slice(b"\nendstream\nendobj\n");

    let off5 = raw.len();
    raw.extend_from_slice(
        format!(
            "5 0 obj\n<< /Type /ObjStm /N 3 /First {first_off} /Filter /FlateDecode /Length {} >>\nstream\n",
            objstm_enc.len()
        )
        .as_bytes(),
    );
    raw.extend_from_slice(&objstm_enc);
    raw.extend_from_slice(b"\nendstream\nendobj\n");

    let xref_off = raw.len();
    // W = [1, 4, 2] => 7 bytes per row
    let mut xref_rows = Vec::new();
    let push_entry = |buf: &mut Vec<u8>, t: u8, f2: u32, f3: u16| {
        buf.push(t);
        buf.extend_from_slice(&f2.to_be_bytes());
        buf.extend_from_slice(&f3.to_be_bytes());
    };
    push_entry(&mut xref_rows, 0, 0, 65535); // obj 0: free
    push_entry(&mut xref_rows, 2, 5, 0); // obj 1: inside ObjStm 5 index 0
    push_entry(&mut xref_rows, 2, 5, 1); // obj 2: inside ObjStm 5 index 1
    push_entry(&mut xref_rows, 2, 5, 2); // obj 3: inside ObjStm 5 index 2
    push_entry(&mut xref_rows, 1, off4 as u32, 0); // obj 4: content stream
    push_entry(&mut xref_rows, 1, off5 as u32, 0); // obj 5: ObjStm
    push_entry(&mut xref_rows, 1, xref_off as u32, 0); // obj 6: XRef

    let xref_enc = encode_flate_zlib(&encode_png_predictor_up_rows(&xref_rows, 7));
    raw.extend_from_slice(
        format!(
            "6 0 obj\n<< /Type /XRef /Size 7 /Root 1 0 R /W [1 4 2] /Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns 7 >> /Length {} >>\nstream\n",
            xref_enc.len()
        )
        .as_bytes(),
    );
    raw.extend_from_slice(&xref_enc);
    raw.extend_from_slice(
        format!("\nendstream\nendobj\nstartxref\n{xref_off}\n%%EOF\n").as_bytes(),
    );

    let analyzed_p12 = analyze_pdf_bytes(&raw, &AnalyzeOptions::default()).unwrap();
    let has_55 = analyzed_p12.pages[0].entities.iter().any(|e| match e {
        CadEntity::Line { start, end, .. } => (start.distance_to(*end) - 55.0).abs() < 1e-3,
        _ => false,
    });
    assert!(
        has_55,
        "ObjStm + XRef stream with PNG Predictor 12 must parse cleanly"
    );
}

#[test]
fn nested_form_xobject_matrix_stacking_and_cycle_safety() {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();

    // Inner Form XObject: draws a 20 pt line from (0,0) to (20,0) AND attempts to invoke outer (cycle!)
    let outer_id = doc.new_object_id();
    let mut inner_xobj_res = Dictionary::new();
    inner_xobj_res.set("LoopBack", Object::Reference(outer_id));
    let mut inner_res = Dictionary::new();
    inner_res.set("XObject", Object::Dictionary(inner_xobj_res));

    let mut inner_dict = Dictionary::new();
    inner_dict.set("Type", Object::Name(b"XObject".to_vec()));
    inner_dict.set("Subtype", Object::Name(b"Form".to_vec()));
    inner_dict.set(
        "BBox",
        Object::Array(vec![
            Object::Integer(0),
            Object::Integer(0),
            Object::Integer(100),
            Object::Integer(100),
        ]),
    );
    // Scale 3x and translate (+10, +20) inside outer's space
    inner_dict.set(
        "Matrix",
        Object::Array(vec![
            Object::Real(3.0),
            Object::Real(0.0),
            Object::Real(0.0),
            Object::Real(3.0),
            Object::Real(10.0),
            Object::Real(20.0),
        ]),
    );
    inner_dict.set("Resources", Object::Dictionary(inner_res));
    let inner_id = doc.add_object(Stream::new(
        inner_dict,
        b"0.5 w 0 0 m 20 0 l S /LoopBack Do\n".to_vec(),
    ));

    // Outer Form XObject: scale 2x and translate (+100, +50), calls /Inner
    let mut outer_xobj_res = Dictionary::new();
    outer_xobj_res.set("Inner", Object::Reference(inner_id));
    let mut outer_res = Dictionary::new();
    outer_res.set("XObject", Object::Dictionary(outer_xobj_res));

    let mut outer_dict = Dictionary::new();
    outer_dict.set("Type", Object::Name(b"XObject".to_vec()));
    outer_dict.set("Subtype", Object::Name(b"Form".to_vec()));
    outer_dict.set(
        "BBox",
        Object::Array(vec![
            Object::Integer(0),
            Object::Integer(0),
            Object::Integer(500),
            Object::Integer(500),
        ]),
    );
    outer_dict.set(
        "Matrix",
        Object::Array(vec![
            Object::Real(2.0),
            Object::Real(0.0),
            Object::Real(0.0),
            Object::Real(2.0),
            Object::Real(100.0),
            Object::Real(50.0),
        ]),
    );
    outer_dict.set("Resources", Object::Dictionary(outer_res));
    doc.objects.insert(
        outer_id,
        Object::Stream(Stream::new(outer_dict, b"/Inner Do\n".to_vec())),
    );

    let mut page_xobj_res = Dictionary::new();
    page_xobj_res.set("Outer", Object::Reference(outer_id));
    let mut page_res = Dictionary::new();
    page_res.set("XObject", Object::Dictionary(page_xobj_res));

    let content_id = doc.add_object(Stream::new(Dictionary::new(), b"/Outer Do\n".to_vec()));
    let mut page = Dictionary::new();
    page.set("Type", Object::Name(b"Page".to_vec()));
    page.set("Parent", Object::Reference(pages_id));
    page.set(
        "MediaBox",
        Object::Array(vec![
            Object::Integer(0),
            Object::Integer(0),
            Object::Real(600.0),
            Object::Real(400.0),
        ]),
    );
    page.set("Resources", Object::Dictionary(page_res));
    page.set("Contents", Object::Reference(content_id));
    let page_id = doc.add_object(page);
    let mut pages = Dictionary::new();
    pages.set("Type", Object::Name(b"Pages".to_vec()));
    pages.set("Kids", Object::Array(vec![Object::Reference(page_id)]));
    pages.set("Count", Object::Integer(1));
    doc.objects.insert(pages_id, Object::Dictionary(pages));
    let mut catalog = Dictionary::new();
    catalog.set("Type", Object::Name(b"Catalog".to_vec()));
    catalog.set("Pages", Object::Reference(pages_id));
    let cat_id = doc.add_object(catalog);
    doc.trailer.set("Root", Object::Reference(cat_id));

    let mut buf = Vec::new();
    doc.save_to(&mut buf).unwrap();

    let analyzed = analyze_pdf_bytes(&buf, &AnalyzeOptions::default()).unwrap();
    // Circular reference warning must be recorded without infinite recursion.
    assert!(
        analyzed
            .report
            .warnings
            .iter()
            .any(|w| w.contains("Circular Form XObject")),
        "expected cycle warning, got {:?}",
        analyzed.report.warnings
    );

    // Effective CTM: outer(2x, +100,+50) * inner(3x, +10,+20) => scale 6x, translate (120, 90).
    // Line (0,0)->(20,0) becomes (120,90)->(240,90) with length 120 pt and stroke width 0.5*6 = 3.0 pt.
    let line = analyzed.pages[0]
        .entities
        .iter()
        .find_map(|e| match e {
            CadEntity::Line {
                start, end, style, ..
            } => Some((*start, *end, style.line_width_pt)),
            _ => None,
        })
        .expect("must extract nested Form XObject line");
    assert!(line.0.distance_to(Point2::new(120.0, 90.0)) < 1e-3);
    assert!(line.1.distance_to(Point2::new(240.0, 90.0)) < 1e-3);
    assert!((line.2 - 3.0).abs() < 1e-3);
}

#[test]
fn hebrew_split_glyph_coalescing_bidi_and_symbol_stroke_table() {
    // 1. Verify NONE of the required architectural/Hebrew symbols emit the fallback box glyph!
    let mut fb =
        nimer_pdf_cad::font::PdfFontBuilder::new(PlotFontSource::BuiltinArchitecturalVector)
            .unwrap();
    let mut tmp_doc = Document::with_version("1.7");
    let required_symbols = [
        '±', '°', '²', '³', '₪', '⌀', 'Ø', '×', '–', '—', '׳', '״', '[', ']', '{', '}',
    ];
    let fallback_box_str =
        "68 w\n1 J\n1 j\n100 60 m\n440 60 l\n440 680 l\n100 680 l\n100 60 l\nS\n";
    let mut ops_check = String::new();
    for ch in required_symbols {
        ops_check.push_str(&fb.encode_logical_text_ops(&ch.to_string(), 10.0));
    }
    let font_res = fb.embed_into_document(&mut tmp_doc);
    let f1_id = font_res.get(b"F1").unwrap().as_reference().unwrap();
    let f1_dict = tmp_doc.get_object(f1_id).unwrap().as_dict().unwrap();
    let cp_id = f1_dict.get(b"CharProcs").unwrap().as_reference().unwrap();
    let cp_dict = tmp_doc.get_object(cp_id).unwrap().as_dict().unwrap();
    for (idx, ch) in required_symbols.iter().enumerate() {
        let gname = format!("g{:02X}", idx + 1);
        let sid = cp_dict
            .get(gname.as_bytes())
            .unwrap()
            .as_reference()
            .unwrap();
        let stream = tmp_doc.get_object(sid).unwrap().as_stream().unwrap();
        let text = String::from_utf8_lossy(&stream.content);
        assert!(
            !text.contains(fallback_box_str),
            "symbol '{ch}' (U+{:04X}) must not emit fallback box glyph!",
            *ch as u32
        );
    }

    // 2. Verify BiDi ordering keeps signed spot elevations & ratios strictly LTR inside Hebrew text!
    for (logical, expected_visual) in [
        ("מפלס ±0.00", "±0.00 סלפמ"),
        ("מפלס +3.20", "+3.20 סלפמ"),
        ("מפלס -1.50", "-1.50 סלפמ"),
        ("קנ״מ 1:50", "1:50 מ״נק"),
    ] {
        let vis: String = nimer_pdf_cad::layout_bidi_visual_order(logical)
            .into_iter()
            .map(|(_, c)| c)
            .collect();
        assert_eq!(vis, expected_visual, "BiDi visual mismatch for {logical}");
        assert_eq!(nimer_pdf_cad::visual_to_logical_rtl(&vis), logical);
    }

    // 3. Test split-glyph Hebrew coalescing in BOTH visual LTR AND RTL advancement!
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let cmap = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap
1 begincodespacerange <01> <20> endcodespacerange
13 beginbfchar
<01> <05DE>
<02> <05E4>
<03> <05DC>
<04> <05E1>
<05> <00B1>
<06> <0030>
<07> <002E>
<08> <002B>
<09> <0033>
<0A> <0032>
<0B> <002D>
<0C> <0031>
<0D> <0035>
endbfchar endcmap end end";
    let cmap_id = doc.add_object(Stream::new(Dictionary::new(), cmap.to_vec()));
    let mut fd = Dictionary::new();
    fd.set("Type", Object::Name(b"Font".to_vec()));
    fd.set("Subtype", Object::Name(b"Type1".to_vec()));
    fd.set("BaseFont", Object::Name(b"SplitHeb".to_vec()));
    fd.set("ToUnicode", Object::Reference(cmap_id));
    let fid = doc.add_object(fd);
    let mut fonts = Dictionary::new();
    fonts.set("F1", Object::Reference(fid));
    let mut res = Dictionary::new();
    res.set("Font", Object::Dictionary(fonts));

    // Line 1 (y=200): visual LTR single-glyph runs for "±0.00 סלפמ" -> "מפלס ±0.00"
    //   '±' x=50, '0' x=55.5, '.' x=61, '0' x=66.5, '0' x=72, (gap > 1.8), 'ס' x=82, 'ל' x=87.5, 'פ' x=93, 'מ' x=98.5
    // Line 2 (y=150): RTL-advancing single-glyph runs for "מפלס" + "+3.20":
    //   'מ' x=120, 'פ' x=114.5, 'ל' x=109, 'ס' x=103.5, then '+' x=70, '3' x=75.5, '.' x=81, '2' x=86.5, '0' x=92
    let ops = "\
BT /F1 10 Tf 1 0 0 1 50 200 Tm <05> Tj ET\n\
BT /F1 10 Tf 1 0 0 1 55.5 200 Tm <06> Tj ET\n\
BT /F1 10 Tf 1 0 0 1 61 200 Tm <07> Tj ET\n\
BT /F1 10 Tf 1 0 0 1 66.5 200 Tm <06> Tj ET\n\
BT /F1 10 Tf 1 0 0 1 72 200 Tm <06> Tj ET\n\
BT /F1 10 Tf 1 0 0 1 82 200 Tm <04> Tj ET\n\
BT /F1 10 Tf 1 0 0 1 87.5 200 Tm <03> Tj ET\n\
BT /F1 10 Tf 1 0 0 1 93 200 Tm <02> Tj ET\n\
BT /F1 10 Tf 1 0 0 1 98.5 200 Tm <01> Tj ET\n\
BT /F1 10 Tf 1 0 0 1 120 150 Tm <01> Tj ET\n\
BT /F1 10 Tf 1 0 0 1 114.5 150 Tm <02> Tj ET\n\
BT /F1 10 Tf 1 0 0 1 109 150 Tm <03> Tj ET\n\
BT /F1 10 Tf 1 0 0 1 103.5 150 Tm <04> Tj ET\n\
BT /F1 10 Tf 1 0 0 1 70 150 Tm <08> Tj ET\n\
BT /F1 10 Tf 1 0 0 1 75.5 150 Tm <09> Tj ET\n\
BT /F1 10 Tf 1 0 0 1 81 150 Tm <07> Tj ET\n\
BT /F1 10 Tf 1 0 0 1 86.5 150 Tm <0A> Tj ET\n\
BT /F1 10 Tf 1 0 0 1 92 150 Tm <06> Tj ET\n\
BT /F1 10 Tf 1 0 0 1 50 100 Tm <0B0C070D06> Tj ET\n";
    let cid = doc.add_object(Stream::new(Dictionary::new(), ops.as_bytes().to_vec()));
    let mut page = Dictionary::new();
    page.set("Type", Object::Name(b"Page".to_vec()));
    page.set("Parent", Object::Reference(pages_id));
    page.set(
        "MediaBox",
        Object::Array(vec![
            Object::Integer(0),
            Object::Integer(0),
            Object::Real(400.0),
            Object::Real(300.0),
        ]),
    );
    page.set("Resources", Object::Dictionary(res));
    page.set("Contents", Object::Reference(cid));
    let pid = doc.add_object(page);
    let mut pages = Dictionary::new();
    pages.set("Type", Object::Name(b"Pages".to_vec()));
    pages.set("Kids", Object::Array(vec![Object::Reference(pid)]));
    pages.set("Count", Object::Integer(1));
    doc.objects.insert(pages_id, Object::Dictionary(pages));
    let mut cat = Dictionary::new();
    cat.set("Type", Object::Name(b"Catalog".to_vec()));
    cat.set("Pages", Object::Reference(pages_id));
    let cat_id = doc.add_object(cat);
    doc.trailer.set("Root", Object::Reference(cat_id));
    let mut buf = Vec::new();
    doc.save_to(&mut buf).unwrap();

    let analyzed = analyze_pdf_bytes(&buf, &AnalyzeOptions::default()).unwrap();
    let texts: Vec<&str> = analyzed.pages[0]
        .entities
        .iter()
        .filter_map(|e| match e {
            CadEntity::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(texts.contains(&"מפלס ±0.00"), "texts: {texts:?}");
    assert!(texts.contains(&"מפלס +3.20"), "texts: {texts:?}");
    assert!(texts.contains(&"-1.50"), "texts: {texts:?}");

    // Spot elevations emitted into BOTH sheet entities AND canonical output!
    let elevs: Vec<f64> = analyzed.pages[0]
        .entities
        .iter()
        .filter_map(|e| match e {
            CadEntity::SpotElevation { elevation_m, .. } => Some(*elevation_m),
            _ => None,
        })
        .collect();
    assert_eq!(elevs.len(), 3, "expected 3 spot elevations, got {elevs:?}");
    assert!(elevs.iter().any(|&v| v.abs() < 1e-6));
    assert!(elevs.iter().any(|&v| (v - 3.20).abs() < 1e-6));
    assert!(elevs.iter().any(|&v| (v + 1.50).abs() < 1e-6));
}

#[test]
fn emits_structured_dimension_and_spot_elevation_records_in_canonical_output() {
    let spec = PlotSheetSpec {
        sheet_size: SheetSize::A3,
        orientation: SheetOrientation::Landscape,
        model_units: ModelUnits::Meters,
        default_scale_denominator: 50.0,
        layers: vec![
            PlotLayerSpec::simple("A-WALL", 4, 0.50),
            PlotLayerSpec::simple("A-ANNO-DIMS", 1, 0.18),
        ],
        entities: vec![
            PlotEntity::Line {
                start: Point2::new(0.0, 0.0),
                end: Point2::new(4.0, 0.0),
                layer: "A-WALL".to_string(),
                style: EntityPlotStyle::default(),
                explode_dashes: false,
            },
            PlotEntity::DimensionLinear {
                p1: Point2::new(0.0, 0.0),
                p2: Point2::new(4.0, 0.0),
                offset: -0.60,
                text_override: Some("400".to_string()),
                layer: "A-ANNO-DIMS".to_string(),
                style: EntityPlotStyle::default(),
            },
            PlotEntity::Text {
                text: "±0.00".to_string(),
                position: Point2::new(2.0, 1.0),
                height_mm: 2.5,
                rotation_deg: 0.0,
                align: TextAlign::Center,
                layer: "A-ANNO-DIMS".to_string(),
                style: EntityPlotStyle::default(),
            },
            PlotEntity::Text {
                text: "+3.20".to_string(),
                position: Point2::new(2.0, 1.6),
                height_mm: 2.5,
                rotation_deg: 0.0,
                align: TextAlign::Center,
                layer: "A-ANNO-DIMS".to_string(),
                style: EntityPlotStyle::default(),
            },
        ],
        ..PlotSheetSpec::default()
    };

    let (pdf_bytes, _) = plot_sheet_pdf(&spec).unwrap();
    let analyzed = analyze_pdf_bytes(&pdf_bytes, &AnalyzeOptions::default()).unwrap();
    let sheet = &analyzed.pages[0];

    assert_eq!(sheet.stats.recognized_dimensions, 1);
    assert_eq!(sheet.stats.recognized_spot_elevations, 2);

    let dim = sheet
        .entities
        .iter()
        .find_map(|e| match e {
            CadEntity::Dimension {
                p1,
                p2,
                dim_line_point,
                drawn_length_pt,
                written_override,
                has_ticks,
                ..
            } => Some((
                *p1,
                *p2,
                *dim_line_point,
                *drawn_length_pt,
                written_override.clone(),
                *has_ticks,
            )),
            _ => None,
        })
        .expect("must emit structured Dimension entity");
    assert!(dim.5, "DimensionLinear must match 45-deg ticks");
    assert_eq!(dim.4.as_deref(), Some("400"));
    assert!((dim.3 * M_PER_PT * 50.0 - 4.00).abs() < 0.01);
    assert!(dim.0.distance_to(dim.1) * M_PER_PT * 50.0 > 3.9);

    let env = sheet.to_canonical_envelope(analyzed.report.clone(), Some(50));
    let can_dim = env
        .drafting
        .iter()
        .find(|d| d.entity_type == "Dimension")
        .expect("CanonicalDocumentEnvelope must include Dimension record");
    assert!((can_dim.geometry["drawn_value"].as_f64().unwrap() - 4.00).abs() < 0.01);
    assert_eq!(can_dim.geometry["written_override"], "400");
    assert!(can_dim.geometry["p1"].is_array());
    assert!(can_dim.geometry["p2"].is_array());
    assert!(can_dim.geometry["dim_line_point"].is_array());

    let can_elevs: Vec<f64> = env
        .drafting
        .iter()
        .filter(|d| d.entity_type == "SpotElevation")
        .map(|d| d.geometry["elevation_m"].as_f64().unwrap())
        .collect();
    assert_eq!(can_elevs.len(), 2);
    assert!(can_elevs.iter().any(|&v| v.abs() < 1e-6));
    assert!(can_elevs.iter().any(|&v| (v - 3.20).abs() < 1e-6));
}
