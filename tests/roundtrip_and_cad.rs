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
