//! Consolidated standalone typography conformance suite for `shapr`.

use skrifa::FontRef;
use skrifa::MetadataProvider;

use shapr::{
    BreakOpportunity, FEAT_FINA, FEAT_INIT, FEAT_ISOL, FEAT_MEDI, FontFaceLoadState,
    FontFaceRegistry, FontResolutionLog, GlyphSlot, ScriptKind, SystemFontFallback, TextDirection,
    VariableAxisConfig, WhiteSpaceMode, assign_arabic_joining_masks, detect_base_direction,
    detect_paragraph_direction, find_line_breaks, group_devanagari_clusters, group_runs,
    is_combining_mark, is_prohibited_break, measure_run_width_opentype_cached,
    measure_shaped_width, mirror_paired_bracket, needs_shaping, parse_font_face_rule,
    read_kern_pair_px, record_shaped_run, reorder_visual, resolve_levels, shape_clusters,
    shape_paragraph, shape_run_opentype, shape_run_opentype_detailed_identified,
    text_bidi::classify_bidi, text_shaping::classify_char, unshape_arabic_to_base, wrap_with_uax14,
};

static ORLO_SANS_REGULAR: &[u8] = include_bytes!("../assets/fonts/orlo/OrloSans-Regular.ttf");
static ORLO_SANS_VAR: &[u8] = include_bytes!("../assets/fonts/orlo/OrloSans[opsz,wght].ttf");
static ORLO_ARABIC_VAR: &[u8] = include_bytes!("../assets/fonts/orlo/OrloArabic[opsz,wght].ttf");

#[test]
fn arabic_joining_and_lam_alef_ligature_shaping() {
    let chars: Vec<char> = "سلام".chars().collect();
    let mut slots: Vec<GlyphSlot> = chars
        .iter()
        .enumerate()
        .map(|(i, _)| GlyphSlot {
            glyph_id: skrifa::GlyphId::new(i as u32 + 1),
            cluster: i as u32,
            feature_mask: 0,
        })
        .collect();
    assign_arabic_joining_masks(&chars, &mut slots);
    assert_eq!(slots[0].feature_mask, FEAT_INIT);
    assert_eq!(slots[1].feature_mask, FEAT_MEDI);
    assert_eq!(slots[2].feature_mask, FEAT_FINA);
    assert_eq!(slots[3].feature_mask, FEAT_ISOL);

    let font = FontRef::new(ORLO_ARABIC_VAR).expect("OrloArabic variable font");
    let lam_alef = shape_run_opentype(
        &font,
        "لا",
        ScriptKind::Arabic,
        TextDirection::Rtl,
        24.0,
        VariableAxisConfig::default(),
    );
    assert!(
        !lam_alef.is_empty() && lam_alef.len() <= 2,
        "expected Lam-Alef ligature or compact shaped glyphs, got {}",
        lam_alef.len()
    );
    assert!(lam_alef.iter().all(|g| g.x_advance >= 0.0));

    let word = shape_run_opentype(
        &font,
        "العربية",
        ScriptKind::Arabic,
        TextDirection::Rtl,
        20.0,
        VariableAxisConfig::default(),
    );
    assert!(!word.is_empty());
    let total_w: f32 = word.iter().map(|g| g.x_advance).sum();
    assert!(total_w > 0.0, "expected positive Arabic word advance");
}

#[test]
fn mixed_arabic_latin_bidi_levels_runs_and_mirroring() {
    let text = "مرحبا hello (2026) عالم";
    let dir = detect_paragraph_direction(text, classify_char);
    assert_eq!(dir, TextDirection::Rtl);
    assert_eq!(detect_base_direction(text), TextDirection::Rtl);

    let chars: Vec<char> = text.chars().collect();
    let scripts: Vec<ScriptKind> = chars.iter().copied().map(classify_char).collect();
    let classes: Vec<_> = chars
        .iter()
        .zip(scripts.iter())
        .map(|(&ch, &sc)| classify_bidi(ch, sc))
        .collect();
    let levels = resolve_levels(&chars, &classes, 1);
    assert_eq!(levels.len(), chars.len());
    assert!(levels.iter().any(|&l| l % 2 == 1), "expected RTL level");
    assert!(levels.iter().any(|&l| l % 2 == 0), "expected LTR level");

    let mut runs = group_runs(&chars, &scripts, &levels, &classes);
    assert!(runs.len() >= 3);
    reorder_visual(&mut runs);

    let shaped = shape_paragraph(text, TextDirection::Rtl, 16.0);
    assert!(!shaped.is_empty());
    assert_eq!(mirror_paired_bracket('('), ')');
    assert_eq!(mirror_paired_bracket(')'), '(');
    assert_eq!(mirror_paired_bracket('['), ']');
    assert_eq!(mirror_paired_bracket('A'), 'A');
}

#[test]
fn malay_and_english_prose_shaping_and_wrapping() {
    let font = FontRef::new(ORLO_SANS_REGULAR).expect("OrloSans-Regular");
    let prose = "Selamat datang ke pelayar moden. Fast rendering and clear typography matter.";
    let clusters = shape_clusters(prose, Some(&font), 16.0, VariableAxisConfig::default());
    assert!(!clusters.is_empty());
    let total_w = measure_shaped_width(prose, Some(&font), 16.0, VariableAxisConfig::default());
    assert!(total_w > 100.0);

    let lines = wrap_with_uax14(prose, 200.0, WhiteSpaceMode::Normal, |seg| {
        measure_shaped_width(seg, Some(&font), 16.0, VariableAxisConfig::default())
    });
    assert!(
        lines.len() >= 2,
        "expected prose to wrap into >= 2 lines, got {lines:?}"
    );
    let breaks = find_line_breaks(prose);
    assert!(
        breaks
            .iter()
            .any(|&(_, kind)| kind == BreakOpportunity::Allowed)
    );
}

#[test]
fn variable_fonts_respond_to_weight_axis_config() {
    let sans = FontRef::new(ORLO_SANS_VAR).expect("OrloSans variable");
    let arabic = FontRef::new(ORLO_ARABIC_VAR).expect("OrloArabic variable");
    let light = VariableAxisConfig {
        weight: 300.0,
        ..VariableAxisConfig::default()
    };
    let bold = VariableAxisConfig {
        weight: 700.0,
        ..VariableAxisConfig::default()
    };

    let w_light = measure_shaped_width("Typography", Some(&sans), 24.0, light);
    let w_bold = measure_shaped_width("Typography", Some(&sans), 24.0, bold);
    assert!(w_light > 0.0 && w_bold > 0.0);
    assert_ne!(
        w_light.to_bits(),
        w_bold.to_bits(),
        "expected variable weight 300 and 700 widths to differ"
    );

    let ar_light = shape_run_opentype(
        &arabic,
        "مرحبا",
        ScriptKind::Arabic,
        TextDirection::Rtl,
        24.0,
        light,
    );
    let ar_bold = shape_run_opentype(
        &arabic,
        "مرحبا",
        ScriptKind::Arabic,
        TextDirection::Rtl,
        24.0,
        bold,
    );
    assert!(!ar_light.is_empty() && !ar_bold.is_empty());
}

#[test]
fn combining_marks_latin_and_arabic_harakat() {
    assert!(is_combining_mark('\u{0301}'));
    assert!(is_combining_mark('\u{0650}'));
    assert!(is_combining_mark('\u{0652}'));
    assert!(!is_combining_mark('e'));

    let sans = FontRef::new(ORLO_SANS_REGULAR).expect("OrloSans-Regular");
    let latin_clusters = shape_clusters(
        "e\u{0301}",
        Some(&sans),
        16.0,
        VariableAxisConfig::default(),
    );
    assert!(!latin_clusters.is_empty());
    let base_w = measure_shaped_width("e", Some(&sans), 16.0, VariableAxisConfig::default());
    let combined_w = measure_shaped_width(
        "e\u{0301}",
        Some(&sans),
        16.0,
        VariableAxisConfig::default(),
    );
    assert!(base_w > 0.0 && combined_w > 0.0);

    let arabic = FontRef::new(ORLO_ARABIC_VAR).expect("OrloArabic variable");
    let harakat = shape_run_opentype(
        &arabic,
        "بِسْمِ",
        ScriptKind::Arabic,
        TextDirection::Rtl,
        24.0,
        VariableAxisConfig::default(),
    );
    assert!(!harakat.is_empty());
    let advance: f32 = harakat.iter().map(|g| g.x_advance).sum();
    assert!(advance > 0.0);
}

#[test]
fn complex_script_detection_devanagari_clusters_and_unshape() {
    assert!(needs_shaping("مرحبا"));
    assert!(needs_shaping("नमस्ते"));
    assert!(needs_shaping("日本語"));
    assert!(!needs_shaping("plain ASCII text"));

    let clusters = group_devanagari_clusters("नमस्ते");
    assert!(
        clusters.len() >= 2 && clusters.len() < "नमस्ते".chars().count(),
        "unexpected Devanagari clusters: {clusters:?}"
    );
    assert_eq!(unshape_arabic_to_base("\u{FEFB}"), "لا");
}

#[test]
fn font_fallback_unicode_range_and_resolution_log() {
    let mut reg = FontFaceRegistry::new();
    let rule_text =
        "font-family: 'CustomArabic'; src: url('ar.woff2'); unicode-range: U+0600-06FF;";
    let mut rule = parse_font_face_rule(rule_text).expect("parse @font-face");
    rule.load_state = FontFaceLoadState::Loaded;
    reg.register(rule);
    assert_eq!(reg.faces().len(), 1);
    assert!(reg.faces()[0].covers_char('م'));
    assert!(!reg.faces()[0].covers_char('A'));

    let fallback = SystemFontFallback::discover();
    let _chain = fallback.fallback_chain(Some("sans-serif"), 400, false, 'A');

    let mut log = FontResolutionLog::new();
    let req = vec!["CustomArabic".to_owned(), "sans-serif".to_owned()];
    record_shaped_run(&req, "Orlo Arabic", false, "سلام", &[10, 11, 12], &mut log);
    record_shaped_run(&req, "Orlo Sans", true, "Hello", &[4, 0, 5], &mut log);
    assert_eq!(log.len(), 2);
    assert_eq!(
        log.resolved_families(),
        vec!["Orlo Arabic".to_owned(), "Orlo Sans".to_owned()]
    );
    assert_eq!(log.records()[1].missing_glyphs, 1);

    #[cfg(feature = "bundled-fonts")]
    {
        assert!(!shapr::resolve_bundled_orlo_font(None, 400, false).is_empty());
        assert!(!shapr::resolve_bundled_web_font(Some("sans-serif"), 400, false).is_empty());
    }
}

#[test]
fn width_cache_consistency_kerning_and_detailed_run() {
    let font = FontRef::new(ORLO_SANS_REGULAR).expect("OrloSans-Regular");
    let axes = VariableAxisConfig::default();
    let first = measure_run_width_opentype_cached(
        &font,
        None,
        "AVATAR",
        ScriptKind::Latin,
        TextDirection::Ltr,
        18.0,
        axes,
    );
    let second = measure_run_width_opentype_cached(
        &font,
        None,
        "AVATAR",
        ScriptKind::Latin,
        TextDirection::Ltr,
        18.0,
        axes,
    );
    assert!((first - second).abs() < 1e-4);
    assert!(first > 0.0);

    let detailed = shape_run_opentype_detailed_identified(
        &font,
        None,
        "Typography",
        ScriptKind::Latin,
        TextDirection::Ltr,
        18.0,
        axes,
    );
    assert_eq!(detailed.glyphs.len(), detailed.gpos_adjusted.len());
    assert!(!detailed.glyphs.is_empty());

    let _kern = read_kern_pair_px(&font, 'A', 'V', 18.0);
    assert!(font.charmap().map('A').is_some());
}

#[test]
fn uax14_line_breaking_and_whitespace_modes() {
    assert!(is_prohibited_break('A', '\u{00A0}'));
    assert!(is_prohibited_break('\u{00A0}', 'B'));
    assert!(is_prohibited_break('a', '.'));

    let text = "one two\nthree four";
    let single_line = "one two three four";
    let measure = |s: &str| s.len() as f32 * 8.0;

    let normal = wrap_with_uax14(text, 60.0, WhiteSpaceMode::Normal, measure);
    let nowrap = wrap_with_uax14(single_line, 60.0, WhiteSpaceMode::NoWrap, measure);
    let pre = wrap_with_uax14(text, 60.0, WhiteSpaceMode::Pre, measure);
    let pre_wrap = wrap_with_uax14(text, 60.0, WhiteSpaceMode::PreWrap, measure);

    assert!(normal.len() >= 2);
    assert_eq!(nowrap.len(), 1);
    assert_eq!(pre.len(), 2, "Pre honors explicit newline only");
    assert!(pre_wrap.len() >= 2);
}
