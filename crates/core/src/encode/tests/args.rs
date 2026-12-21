use super::*;

#[test]
fn custom_args_are_appended_last_so_they_win() {
    let mut s = settings();
    s.custom_args = "--hierarchical-tier 2 --crf 24".to_string();
    let args = build_encode_args(
        &s,
        std::path::Path::new("in.y4m"),
        std::path::Path::new("out.webm"),
        None,
        None,
        None,
        None,
        None,
    );
    assert_eq!(
        args[args.len() - 4..],
        ["--hierarchical-tier", "2", "--crf", "24"]
    );
    // The app's own CRF is still there, just earlier: the encoder keeps
    // the last occurrence (verified against the bundled binary).
    let crf_positions: Vec<usize> = args
        .iter()
        .enumerate()
        .filter(|(_, a)| a.as_str() == "--crf")
        .map(|(i, _)| i)
        .collect();
    assert_eq!(crf_positions.len(), 2);
    assert_eq!(args[crf_positions[0] + 1], "32");
    assert_eq!(args[crf_positions[1] + 1], "24");
}

#[test]
fn crf_default_line() {
    let args = build_encode_args(
        &settings(),
        std::path::Path::new("in.mkv"),
        std::path::Path::new("out.webm"),
        None,
        None,
        None,
        None,
        None,
    );
    assert_eq!(args[0], "-i");
    assert_eq!(args[1], "in.mkv");
    assert_eq!(args[2], "-b");
    assert_eq!(args[3], "out.webm");
    let joined = args.join(" ");
    assert!(joined.contains("--speed fast"), "{joined}");
    assert!(joined.contains("--rc 0"), "{joined}");
    assert!(joined.contains("--crf 32"), "{joined}");
    assert!(joined.contains("--hide-banner 1"), "{joined}");
    assert!(!joined.contains("--mbr"), "{joined}");
}

#[test]
fn fast_pass_preset_replaces_the_speed_word() {
    // The builder always emits `--speed <word>` in its header block;
    // the fast pass swaps it for the numeric preset and keeps every
    // other argument, order included.
    let base = build_encode_args(
        &settings(),
        std::path::Path::new("in.mkv"),
        std::path::Path::new("fast.ivf"),
        None,
        None,
        None,
        None,
        None,
    );
    let out = use_fast_pass_preset(&base, 10);
    let joined = out.join(" ");
    assert!(joined.contains("--preset 10"), "{joined}");
    assert!(!joined.contains("--speed"), "{joined}");
    assert!(joined.contains("--crf 32"), "{joined}");
    // A user --speed sitting later in the list (custom args) must
    // survive untouched: only the builder's own pair is swapped.
    let mut with_custom = base.clone();
    with_custom.extend(["--speed".to_string(), "faster".to_string()]);
    let out = use_fast_pass_preset(&with_custom, 8);
    let tail = out.join(" ");
    assert!(tail.contains("--preset 8"), "{tail}");
    assert!(tail.ends_with("--speed faster"), "{tail}");
}

#[test]
fn tune_flag_always_present() {
    // Default = the encoder's own default (1, PSNR): old job files
    // without the field keep their exact previous behaviour.
    let joined = build_encode_args(
        &settings(),
        std::path::Path::new("in.mkv"),
        std::path::Path::new("out.webm"),
        None,
        None,
        None,
        None,
        None,
    )
    .join(" ");
    assert!(joined.contains("--tune 1"), "{joined}");

    for (tune, value) in [
        (Tune::Vq, "0"),
        (Tune::Psnr, "1"),
        (Tune::Ssim, "2"),
        (Tune::Iq, "3"),
        (Tune::MsSsim, "4"),
        (Tune::Vmaf, "5"),
    ] {
        let mut s = settings();
        s.tune = tune;
        let joined = build_encode_args(
            &s,
            std::path::Path::new("in.mkv"),
            std::path::Path::new("out.webm"),
            None,
            None,
            None,
            None,
            None,
        )
        .join(" ");
        assert!(joined.contains(&format!("--tune {value}")), "{joined}");
    }
}

#[test]
fn vbr_two_pass_line() {
    let mut s = settings();
    s.rate_control = RateControl::Vbr;
    s.target_bitrate = 8000;
    s.two_pass = true;
    let joined = build_encode_args(
        &s,
        std::path::Path::new("in.mkv"),
        std::path::Path::new("out.webm"),
        None,
        None,
        None,
        None,
        None,
    )
    .join(" ");
    assert!(joined.contains("--rc 1"), "{joined}");
    assert!(joined.contains("--tbr 8000"), "{joined}");
    assert!(joined.contains("--passes 2"), "{joined}");
}

#[test]
fn zones_and_grain_line() {
    let mut s = settings();
    s.crf = 33.25;
    s.zones = vec![
        Zone {
            start: 0,
            end: 119,
            quality: 30.5,
        },
        Zone {
            start: 120,
            end: 239,
            quality: 35.0,
        },
    ];
    s.grain.mode = GrainMode::Auto;
    s.grain.fgs_multiplier = 1.25;
    s.grain.fgs_seed = Some(4242);
    let joined = build_encode_args(
        &s,
        std::path::Path::new("in.mkv"),
        std::path::Path::new("out.webm"),
        None,
        None,
        None,
        None,
        None,
    )
    .join(" ");
    assert!(joined.contains("--crf 33.25"), "{joined}");
    assert!(joined.contains("--zones 0,119,30.5;120,239,35"), "{joined}");
    assert!(joined.contains("--film-grain -1"), "{joined}");
    assert!(joined.contains("--fgs-multiplier 1.25"), "{joined}");
    assert!(joined.contains("--fgs-seed 4242"), "{joined}");
}

#[test]
fn build_encode_args_fits_giant_zone_lists() {
    // Zone lists loaded from pre-fix queue files must never reach
    // the encoder over the strcpy_s limit either.
    let mut s = settings();
    s.zones = (0..500u64)
        .map(|i| Zone {
            start: i * 3,
            end: i * 3 + 2,
            quality: 30.0 + (i % 8) as f64 * 0.25,
        })
        .collect();
    let args = build_encode_args(
        &s,
        std::path::Path::new("in.mkv"),
        std::path::Path::new("out.webm"),
        None,
        None,
        None,
        None,
        None,
    );
    let zone_arg = args
        .windows(2)
        .find(|w| w[0] == "--zones")
        .map(|w| w[1].clone())
        .expect("--zones present");
    assert!(
        zone_arg.len() <= ZONES_ARG_MAX_CHARS,
        "len {}",
        zone_arg.len()
    );
}

#[test]
fn long_zones_go_through_the_config_file() {
    let mut s = settings();
    s.zones = (0..500u64)
        .map(|i| Zone {
            start: i * 3,
            end: i * 3 + 2,
            quality: 30.0 + (i % 8) as f64 * 0.25,
        })
        .collect();
    assert!(zones_need_config_file(&s.zones));
    let args = build_encode_args_with_zones_cfg(
        &s,
        std::path::Path::new("in.mkv"),
        std::path::Path::new("out.webm"),
        None,
        None,
        None,
        None,
        None,
        Some(std::path::Path::new("out.essencoder-zones.cfg")),
    );
    let joined = args.join(" ");
    assert!(joined.contains("-c out.essencoder-zones.cfg"), "{joined}");
    assert!(!joined.contains("--zones"), "{joined}");
    // The file carries the config token ("Zones", no dashes - the
    // encoder rejects "--zones" there) and the exact CLI value.
    let text = zones_config_text(&s.zones).unwrap();
    assert!(text.starts_with("Zones 0,2,30;"), "{}", &text[..20]);
    assert!(text.ends_with('\n'));
    assert_eq!(
        text.trim_end().strip_prefix("Zones ").unwrap(),
        zones_to_arg(&s.zones).unwrap()
    );
    // Short lists never take the file, even if a path is offered:
    // no file was written in that case, so -c must not appear.
    s.zones = vec![Zone {
        start: 0,
        end: 5,
        quality: 30.0,
    }];
    assert!(!zones_need_config_file(&s.zones));
    let args = build_encode_args_with_zones_cfg(
        &s,
        std::path::Path::new("in.mkv"),
        std::path::Path::new("out.webm"),
        None,
        None,
        None,
        None,
        None,
        Some(std::path::Path::new("unused.cfg")),
    );
    assert!(args.join(" ").contains("--zones 0,5,30"));
    assert!(zones_config_text(&[]).is_none());
}

#[test]
fn manual_and_photon_grain_lines() {
    let mut s = settings();
    s.grain.mode = GrainMode::Manual;
    s.grain.manual_level = 12;
    s.grain.adaptive = true;
    let joined = build_encode_args(
        &s,
        std::path::Path::new("in.mkv"),
        std::path::Path::new("out.webm"),
        None,
        None,
        None,
        None,
        None,
    )
    .join(" ");
    assert!(joined.contains("--film-grain 12"), "{joined}");
    assert!(joined.contains("--adaptive-film-grain 1"), "{joined}");
    assert!(!joined.contains("--fgs-multiplier"), "{joined}");

    let mut s2 = settings();
    s2.grain.mode = GrainMode::Photon;
    s2.grain.photon_iso = 3200;
    s2.grain.photon_chroma = true;
    let joined2 = build_encode_args(
        &s2,
        std::path::Path::new("in.mkv"),
        std::path::Path::new("out.webm"),
        None,
        None,
        None,
        None,
        None,
    )
    .join(" ");
    assert!(joined2.contains("--photon-noise 3200"), "{joined2}");
    assert!(joined2.contains("--photon-noise-chroma 1"), "{joined2}");
    assert!(!joined2.contains("--film-grain"), "{joined2}");
}

#[test]
fn fgs_seed_accepts_minus_one_and_clamps_others() {
    // -1 is the encoder's anti-repetition sequence; other values are
    // forced into the documented 1-65535 range.
    let mut s = settings();
    s.grain.mode = GrainMode::Auto;
    s.grain.fgs_seed = Some(-1);
    let anti = build_encode_args(
        &s,
        std::path::Path::new("in.mkv"),
        std::path::Path::new("out.webm"),
        None,
        None,
        None,
        None,
        None,
    )
    .join(" ");
    assert!(anti.contains("--fgs-seed -1"), "{anti}");

    s.grain.fgs_seed = Some(0);
    let lo = build_encode_args(
        &s,
        std::path::Path::new("in.mkv"),
        std::path::Path::new("out.webm"),
        None,
        None,
        None,
        None,
        None,
    )
    .join(" ");
    assert!(lo.contains("--fgs-seed 1"), "{lo}");

    s.grain.fgs_seed = Some(99_999);
    let hi = build_encode_args(
        &s,
        std::path::Path::new("in.mkv"),
        std::path::Path::new("out.webm"),
        None,
        None,
        None,
        None,
        None,
    )
    .join(" ");
    assert!(hi.contains("--fgs-seed 65535"), "{hi}");
}

#[test]
fn crop_flag_only_for_direct_input() {
    // Direct file input with a crop: the encoder's own --crop.
    let joined = build_encode_args(
        &settings(),
        std::path::Path::new("in.mkv"),
        std::path::Path::new("out.webm"),
        None,
        None,
        None,
        None,
        Some("1920:800:0:140"),
    )
    .join(" ");
    assert!(joined.contains("--crop 1920:800:0:140"), "{joined}");
    // Without a crop value nothing is emitted (piped path crops in the .vpy).
    let joined = build_encode_args(
        &settings(),
        std::path::Path::new("-"),
        std::path::Path::new("out.webm"),
        None,
        None,
        None,
        None,
        None,
    )
    .join(" ");
    assert!(!joined.contains("--crop"), "{joined}");
}

#[test]
fn test_sample_adds_skip_and_frames() {
    let sample = SampleRange {
        start_seconds: 12.0,
        duration_seconds: 10.0,
        fps: 23.976,
    };
    let joined = build_encode_args(
        &settings(),
        std::path::Path::new("in.mkv"),
        std::path::Path::new("test.webm"),
        Some(sample),
        None,
        None,
        None,
        None,
    )
    .join(" ");
    // 12 * 23.976 = 287.7 -> 288 ; 10 * 23.976 = 239.76 -> 240
    assert!(joined.contains("--skip 288"), "{joined}");
    assert!(joined.contains("--frames 240"), "{joined}");
}

#[test]
fn hdr_flags_match_full_help_format() {
    let meta = HdrMeta {
        mastering: Some(crate::probe::MasteringDisplay {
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
        }),
        max_cll: 600,
        max_fall: 180,
        mastering_text: None,
        content_light_text: None,
    };
    let args = meta.build_args();
    assert_eq!(args[0], "--mastering-display");
    // Float format verified against the bundled v4.3.1-fast: the codes
    // (0.00002 / 0.0001 units) become 0..1 coords and cd/m2, and the
    // SPS then carries the exact source values (trace_headers check).
    assert_eq!(
        args[1],
        "G(0.17,0.797)B(0.131,0.046)R(0.708,0.292)WP(0.3127,0.329)L(1000,0.0001)"
    );
    assert_eq!(args[2], "--content-light");
    assert_eq!(args[3], "600,180");
    assert!(HdrMeta::default().is_empty());
}

#[test]
fn color_flags_reach_the_command_line() {
    let meta = ColorMeta {
        primaries: Some(9),
        transfer: Some(16),
        matrix: Some(9),
        range: Some(0),
        chroma_sample: None,
    };
    let joined = build_encode_args(
        &settings(),
        std::path::Path::new("-"),
        std::path::Path::new("out.webm"),
        None,
        Some(&meta),
        None,
        None,
        None,
    )
    .join(" ");
    assert!(joined.contains("--color-primaries 9"), "{joined}");
    assert!(joined.contains("--transfer-characteristics 16"), "{joined}");
    assert!(joined.contains("--matrix-coefficients 9"), "{joined}");
    assert!(joined.contains("--color-range 0"), "{joined}");
}

#[test]
fn dynamic_hdr_flags_reach_the_command_line() {
    let dyn_hdr = DynamicHdr {
        rpu: Some(std::path::PathBuf::from("out.dvtemp.rpu")),
        hdr10plus_json: None,
    };
    let joined = build_encode_args(
        &settings(),
        std::path::Path::new("in.mkv"),
        std::path::Path::new("out.webm"),
        None,
        None,
        None,
        Some(&dyn_hdr),
        None,
    )
    .join(" ");
    assert!(
        joined.contains("--dolby-vision-rpu out.dvtemp.rpu"),
        "{joined}"
    );
    assert!(!joined.contains("--hdr10plus-json"), "{joined}");
    assert!(DynamicHdr::default().is_empty());

    let ex = dovi_extract_args(
        std::path::Path::new("in.mkv"),
        std::path::Path::new("tmp.rpu"),
    );
    assert_eq!(ex, ["extract-rpu", "-i", "in.mkv", "-o", "tmp.rpu"]);
    let ex = hdr10plus_extract_args(
        std::path::Path::new("in.mkv"),
        std::path::Path::new("tmp.json"),
    );
    assert_eq!(ex, ["extract", "-i", "in.mkv", "-o", "tmp.json"]);
}
