use super::*;

#[test]
fn color_meta_maps_hdr_probe() {
    // ffprobe names of Sample.mkv (DV P7.6 / HDR10 base layer).
    let info = crate::probe::VideoInfo {
        color_primaries: Some("bt2020".into()),
        color_transfer: Some("smpte2084".into()),
        color_matrix: Some("bt2020nc".into()),
        color_range: Some("tv".into()),
        ..Default::default()
    };
    let meta = color_meta(&info);
    assert_eq!(
        meta.build_args(),
        vec![
            "--color-primaries",
            "9",
            "--transfer-characteristics",
            "16",
            "--matrix-coefficients",
            "9",
            "--color-range",
            "0"
        ]
    );
}

#[test]
fn hdr_meta_empty_for_sdr() {
    let mut info = crate::probe::VideoInfo::default();
    assert!(hdr_meta(&info).is_empty());
    info.hdr.hdr10 = true;
    info.hdr.max_cll = 1000;
    let meta = hdr_meta(&info);
    assert!(!meta.is_empty());
    assert_eq!(meta.max_cll, 1000);
}

#[test]
fn color_meta_sdr_and_unknown() {
    let info = crate::probe::VideoInfo {
        color_primaries: Some("bt709".into()),
        color_transfer: Some("bt709".into()),
        color_matrix: Some("bt709".into()),
        color_range: None,
        ..Default::default()
    };
    let meta = color_meta(&info);
    assert_eq!(meta.primaries, Some(1));
    assert_eq!(meta.transfer, Some(1));
    assert_eq!(meta.matrix, Some(1));
    assert_eq!(meta.range, None);

    let empty = color_meta(&crate::probe::VideoInfo::default());
    assert!(empty.is_empty());
    assert!(empty.build_args().is_empty());
}

#[test]
fn dynamic_hdr_plan_selects_the_layers() {
    use crate::probe::HdrInfo;
    let dv7 = HdrInfo {
        dovi_profile: Some(7),
        ..Default::default()
    };
    // DV P8 hybrid: RPU *and* HDR10+ are extracted (encoder takes both flags).
    let dv8 = HdrInfo {
        dovi_profile: Some(8),
        hdr10_plus: true,
        ..Default::default()
    };
    let plus = HdrInfo {
        hdr10_plus: true,
        ..Default::default()
    };
    let rpu_only = HdrInfo {
        dovi_rpu_present: true,
        ..Default::default()
    };
    assert_eq!(
        dynamic_hdr_plan(&dv7, false),
        DynamicHdrPlan {
            extract_rpu: true,
            extract_hdr10plus: false
        }
    );
    assert!(dynamic_hdr_plan(&dv7, true).is_none()); // test encode: --skip misaligns the lists
    assert_eq!(
        dynamic_hdr_plan(&dv8, false),
        DynamicHdrPlan {
            extract_rpu: true,
            extract_hdr10plus: true
        }
    );
    assert_eq!(
        dynamic_hdr_plan(&plus, false),
        DynamicHdrPlan {
            extract_rpu: false,
            extract_hdr10plus: true
        }
    );
    assert!(dynamic_hdr_plan(&rpu_only, false).extract_rpu);
    assert!(dynamic_hdr_plan(&HdrInfo::default(), false).is_none());
    // Profile 5: the RPU extracts and re-embeds untouched (the player
    // does the color conversion from it - the StaxRip route, proven
    // 2026-12-12 with mkvmerge writing the container's DV record).
    let dv5 = HdrInfo {
        dovi_profile: Some(5),
        ..Default::default()
    };
    assert!(dynamic_hdr_plan(&dv5, false).extract_rpu);
    // A hybrid carries HDR10+ on top: both layers extract.
    let dv5_plus = HdrInfo {
        dovi_profile: Some(5),
        hdr10_plus: true,
        ..Default::default()
    };
    assert_eq!(
        dynamic_hdr_plan(&dv5_plus, false),
        DynamicHdrPlan {
            extract_rpu: true,
            extract_hdr10plus: true
        }
    );
}

#[test]
fn p5_stamp_pins_bt2020_pq_full_range_and_no_matrix() {
    // Exactly StaxRip's working P5 flags; a matrix flag (bt2020nc)
    // would mis-derive RGB from the ICtCp pixels, so it must stay None.
    let m = p5_color_stamp();
    assert_eq!(m.primaries, Some(9));
    assert_eq!(m.transfer, Some(16));
    assert_eq!(m.matrix, None);
    assert_eq!(m.range, Some(1));
    assert_eq!(
        m.build_args().join(" "),
        "--color-primaries 9 --transfer-characteristics 16 --color-range 1"
    );
}

#[test]
fn annexb_detour_only_for_hevc_in_mp4_style_containers() {
    // The real Avengers case: hevc inside the mov family.
    assert!(hevc_needs_annexb_detour("mov,mp4,m4a,3gp,3g2,mj2", "hevc"));
    assert!(hevc_needs_annexb_detour("mp4", "hevc"));
    assert!(hevc_needs_annexb_detour("mpegts", "hevc"));
    // Matroska (Ghostbusters) and raw bitstreams read directly.
    assert!(!hevc_needs_annexb_detour("matroska,webm", "hevc"));
    assert!(!hevc_needs_annexb_detour("hevc", "hevc"));
    // Never for another codec (an AV1 mp4 would break the bsf anyway).
    assert!(!hevc_needs_annexb_detour("mov,mp4,m4a,3gp,3g2,mj2", "av1"));
    let args = ffmpeg_hevc_annexb_args(
        std::path::Path::new("C:\\v\\movie.mp4"),
        std::path::Path::new("C:\\v\\out.hevc"),
    );
    let joined = args.join(" ");
    assert!(
        joined.contains("-bsf:v hevc_mp4toannexb -f hevc"),
        "{joined}"
    );
    assert!(joined.contains("-map 0:v:0 -c copy"), "{joined}");
}

#[test]
fn profile_is_parsed_from_dovi_tool_info_json() {
    // Shape of `dovi_tool info -f 0` (dovi_tool 2.3.4, real P5 source).
    assert_eq!(
        parse_dovi_profile_info("{\n  \"dovi_profile\": 5,\n"),
        Some(5)
    );
    assert_eq!(parse_dovi_profile_info("\"dovi_profile\":8 }"), Some(8));
    assert_eq!(parse_dovi_profile_info("no json here"), None);
    assert_eq!(parse_dovi_profile_info("\"dovi_profile\": ,"), None);
}

#[test]
fn p81_conversion_forces_bt2020_pq_but_keeps_the_range() {
    let m = dovi_p81_color_meta(Some(1));
    assert_eq!(
        m.build_args(),
        [
            "--color-primaries",
            "9",
            "--transfer-characteristics",
            "16",
            "--matrix-coefficients",
            "9",
            "--color-range",
            "1"
        ]
    );
    // Unknown source range: the encoder stays unspecified on that one.
    let no_range = dovi_p81_color_meta(None).build_args();
    assert!(
        !no_range.contains(&"--color-range".to_string()),
        "{no_range:?}"
    );
    // The editor config the mode 3 conversion writes.
    assert_eq!(dovi_p5_to_p81_edit_json(), "{\n    \"mode\": 3\n}");
}

// ---- the HDR page: overrides, texts, custom layers ----------

#[test]
fn hdr_block_defaults_keep_the_auto_flags_exactly() {
    // An all-auto block changes nothing, on either path: merged == auto,
    // and an auto None (direct input sends no color flags) stays None.
    let auto = ColorMeta {
        primaries: Some(9),
        transfer: Some(16),
        matrix: Some(9),
        range: Some(0),
        chroma_sample: None,
    };
    let s = HdrSignalling::default();
    assert_eq!(color_with_overrides(Some(&auto), &s), Some(auto));
    assert_eq!(color_with_overrides(None, &s), None);
    let auto_hdr = HdrMeta {
        mastering: None,
        max_cll: 600,
        max_fall: 180,
        mastering_text: None,
        content_light_text: None,
    };
    assert_eq!(
        hdr_with_overrides(Some(&auto_hdr), &s).as_ref(),
        Some(&auto_hdr)
    );
    assert_eq!(hdr_with_overrides(None, &s), None);
    assert!(s.is_default());
}

#[test]
fn hdr_block_forces_flags_even_where_auto_sends_none() {
    // Direct file input (auto = None): a forced primaries and the chroma
    // siting must still reach the encoder.
    let s = HdrSignalling {
        primaries: Some(9),
        chroma_sample: Some(2),
        ..Default::default()
    };
    let c = color_with_overrides(None, &s).unwrap();
    assert_eq!(
        c.build_args(),
        ["--color-primaries", "9", "--chroma-sample-position", "2"]
    );
    // A forced value beats the probed one, the probed fields keep theirs.
    let auto = ColorMeta {
        primaries: Some(1),
        transfer: Some(1),
        ..Default::default()
    };
    let c = color_with_overrides(Some(&auto), &s).unwrap();
    assert_eq!(c.primaries, Some(9));
    assert_eq!(c.transfer, Some(1));
    assert!(!s.is_default());
}

#[test]
fn hdr_block_texts_beat_the_probed_values() {
    let auto = HdrMeta {
        mastering: None,
        max_cll: 600,
        max_fall: 180,
        mastering_text: None,
        content_light_text: None,
    };
    let text = "G(0.3,0.6)B(0.15,0.06)R(0.64,0.33)WP(0.3127,0.329)L(4000,0.5)";
    let s = HdrSignalling {
        mastering: Some(text.to_string()),
        content_light: Some("0,0".to_string()),
        ..Default::default()
    };
    let m = hdr_with_overrides(Some(&auto), &s).unwrap();
    let args = m.build_args();
    assert_eq!(&args[0..2], ["--mastering-display", text]);
    assert_eq!(&args[2..4], ["--content-light", "0,0"]);
}

#[test]
fn mastering_display_text_gate_is_all_or_nothing() {
    // What HdrMeta itself writes must be accepted (round trip, same fixture
    // as `hdr_flags_match_full_help_format`).
    let md = crate::probe::MasteringDisplay {
        r_x: 35400,
        r_y: 14600,
        g_x: 8500,
        g_y: 39850,
        b_x: 6550,
        b_y: 2300,
        wp_x: 15635,
        wp_y: 16450,
        min_luminance: 1,
        max_luminance: 10000000,
    };
    let written = mastering_display_text(&md);
    assert_eq!(
        validated_mastering_display(&written),
        Some(written.as_str())
    );
    for bad in [
        "G(0.17,0.797)B(0.131,0.046)R(0.708,0.292)L(1000,0.0001)",
        "G(1.7,0.797)B(0.131,0.046)R(0.708,0.292)WP(0.3127,0.329)L(1000,0.0001)",
        "G(0.17,0.797)B(0.131,0.046)R(0.708,0.292)WP(0.3127,0.329)L(0.0001,1000)",
        "g(0.17,0.797)B(0.131,0.046)R(0.708,0.292)WP(0.3127,0.329)L(1000,0.0001)",
        "G(0.17, 0.797)B(0.131,0.046)R(0.708,0.292)WP(0.3127,0.329)L(1000,0.0001)",
        "G(0.17,0.797)B(0.131,0.046)R(0.708,0.292)WP(0.3127,0.329)L(1000,0.0001) extra",
        "",
    ] {
        assert_eq!(validated_mastering_display(bad), None, "{bad}");
    }
}

#[test]
fn content_light_text_gate() {
    assert_eq!(validated_content_light("1000,400"), Some("1000,400"));
    assert_eq!(validated_content_light(" 0,0 "), Some("0,0"));
    for bad in [
        "1000",
        "1000,400,",
        "a,0",
        "-1,0",
        "70000,0",
        "1000, 400",
        "1.5,2",
    ] {
        assert_eq!(validated_content_light(bad), None, "{bad}");
    }
}

#[test]
fn invalid_texts_fall_back_to_the_auto_values() {
    // A half-typed override never reaches the encoder (the page shows it
    // red meanwhile): the merge silently keeps the probed shape.
    let auto = HdrMeta {
        mastering: None,
        max_cll: 600,
        max_fall: 180,
        mastering_text: None,
        content_light_text: None,
    };
    let s = HdrSignalling {
        mastering: Some("G(9,9)B(0,0)R(0,0)WP(0,0)L(1,0)".to_string()),
        content_light: Some("nope".to_string()),
        ..Default::default()
    };
    let m = hdr_with_overrides(Some(&auto), &s).unwrap();
    assert_eq!(m.build_args(), ["--content-light", "600,180"]);
}

#[test]
fn custom_layer_fields_are_off_by_default_and_old_skip_keys_load() {
    // The "don't embed" checkboxes are gone (HDR is always embedded when
    // present); a settings file saved while they existed must still load,
    // serde ignoring the retired keys.
    let s: HdrSignalling =
        serde_json::from_str(r#"{ "skip_dolby_vision": true, "skip_hdr10plus": true }"#).unwrap();
    assert!(s.is_default());
    assert_eq!(s.custom_rpu, None);
    assert_eq!(s.custom_hdr10plus_json, None);
    let s = HdrSignalling {
        custom_rpu: Some("D:\\fixes\\film.rpu".to_string()),
        ..Default::default()
    };
    assert!(!s.is_default());
    // Round trip through the profile/job serialization.
    let text = serde_json::to_string(&s).unwrap();
    assert_eq!(serde_json::from_str::<HdrSignalling>(&text).unwrap(), s);
    // A ticked box with no path yet is stored as an empty string and still
    // counts as "nothing edited" (no "hdr edits" in a profile summary, and
    // the encode reads the source's layer).
    let s = HdrSignalling {
        custom_rpu: Some("   ".to_string()),
        ..Default::default()
    };
    assert!(s.is_default());
}

#[test]
fn color_lists_match_the_encoder_help() {
    assert_eq!(
        color_code_label(COLOR_PRIMARIES, 9),
        "9 bt2020 - BT.2020, BT.2100"
    );
    // A code the encoder does not list shows whole rather than vanishing.
    assert_eq!(
        color_code_label(COLOR_PRIMARIES, 3),
        "3 (not in the encoder's list)"
    );
    assert_eq!(color_code_short(COLOR_TRANSFER, 16), "smpte2084");
    assert_eq!(color_code_short(COLOR_TRANSFER, 3), "3");
    assert_eq!(color_code_short(COLOR_MATRIX, 14), "ictcp");
}
