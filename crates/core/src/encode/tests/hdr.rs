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
