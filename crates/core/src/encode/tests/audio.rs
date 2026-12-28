use super::*;

#[test]
fn opus_direct_fallback_mirrors_the_flac_pair_in_one_run() {
    // The rescue path (user report 2026-12-13): same source map, the
    // same one static gain and downmix as the FLAC pair, same libopus
    // settings (including the canonical surround layout) as step 3,
    // same explicit `-f opus` for the staged name - and no FLAC.
    let p = std::path::Path::new;
    // Original dynamics: this test pins the one static gain + downmix, and
    // a compressor would clutter the exact filter string it checks.
    let s = crate::encode::OpusSettings {
        reencode: true,
        dynamics: crate::encode::OpusDynamics::Original,
        ..Default::default()
    };
    let args = opus_direct_args(
        p("C:\\movie.mkv"),
        4,
        Some(1.1),
        &s,
        Some(6),
        p("C:\\cache\\opus-abc.opus.tmp-999"),
    )
    .join(" ");
    assert!(args.contains("-i C:\\movie.mkv -map 0:4"), "{args}");
    assert!(args.contains("-af volume=+1.1dB"), "{args}");
    assert!(
        args.contains("-c:a libopus -b:a 250k -vbr on -application audio"),
        "{args}"
    );
    assert!(args.contains("-channel_layout 5.1"), "{args}");
    assert!(
        args.contains("-f opus C:\\cache\\opus-abc.opus.tmp-999"),
        "{args}"
    );
    assert!(!args.contains("flac"), "{args}");
    // The gain is one number the whole track moves by: no
    // two-pass-loudnorm plumbing anywhere in the pipeline any more.
    assert!(!args.contains("loudnorm"), "{args}");
    assert!(!args.contains("measured_"), "{args}");
    // A mono downmix (the setting, as in every call site) replaces
    // the layout and the auto bitrate; with the gain after it, the
    // filter still comes first.
    let s_mono = crate::encode::OpusSettings {
        reencode: true,
        downmix: OpusDownmix::Mono,
        dynamics: crate::encode::OpusDynamics::Original,
        ..Default::default()
    };
    let args = opus_direct_args(
        p("C:\\movie.mkv"),
        4,
        Some(1.1),
        &s_mono,
        Some(6),
        p("C:\\cache\\opus-abc.opus.tmp-999"),
    )
    .join(" ");
    assert!(
        args.contains("-af volume=+1.1dB -ac 1 -c:a libopus -b:a 96k"),
        "{args}"
    );
    assert!(!args.contains("-channel_layout"), "{args}");
    // No gain to apply (normalize off, or a track already at its
    // target): no filter argument at all.
    let args = opus_direct_args(
        p("C:\\movie.mkv"),
        4,
        Some(0.0),
        &s,
        Some(6),
        p("C:\\cache\\opus-abc.opus.tmp-999"),
    )
    .join(" ");
    assert!(!args.contains("-af"), "{args}");
}

#[test]
fn opus_bitrate_is_auto_by_channel_count_or_manual() {
    let auto = crate::encode::OpusSettings::default();
    assert_eq!(opus_bitrate_kbps(&auto, Some(1)), 96);
    assert_eq!(opus_bitrate_kbps(&auto, Some(2)), 160);
    assert_eq!(opus_bitrate_kbps(&auto, Some(6)), 250); // 5.1
    assert_eq!(opus_bitrate_kbps(&auto, Some(7)), 300); // 6.1
    assert_eq!(opus_bitrate_kbps(&auto, Some(8)), 300); // 7.1
                                                        // A probe that did not report channels assumes stereo.
    assert_eq!(opus_bitrate_kbps(&auto, None), 160);
    let manual = crate::encode::OpusSettings {
        bitrate_kbps: 192,
        ..Default::default()
    };
    assert_eq!(opus_bitrate_kbps(&manual, Some(6)), 192);
    // The bitrate counts the EFFECTIVE channels: a 7.1 downmixed to stereo
    // pays the stereo rung, not 300.
    let down = crate::encode::OpusSettings {
        downmix: crate::encode::OpusDownmix::Stereo,
        ..Default::default()
    };
    assert_eq!(opus_bitrate_kbps(&down, Some(8)), 160);
}

#[test]
fn the_measure_pass_reads_the_track_and_throws_it_away() {
    let a = loudness_measure_args(std::path::Path::new(r"C:\v\movie.mkv"), 1).join(" ");
    assert!(a.contains(r#"-i C:\v\movie.mkv"#), "{a}");
    assert!(a.contains("-map 0:1"), "{a}");
    assert!(a.contains("-sn -vn"), "{a}");
    assert!(
        a.contains("-af volumedetect,ebur128=peak=true:framelog=quiet"),
        "{a}"
    );
    assert!(a.ends_with("-f null NUL"), "{a}");
    // The stats lines must stay: they carry the `time=` position the
    // audio progress bar reads.
    assert!(!a.contains("-nostats"), "{a}");
    // No dynamic normalization anywhere in the pipeline any more.
    assert!(!a.contains("loudnorm"), "{a}");
}

#[test]
fn ffmpeg_stats_lines_become_positions() {
    let pos = |s: &str| ffmpeg_time_secs(s).map(|v| (v * 1e6).round() / 1e6);
    // Real stats line captured from the bundled ffmpeg (CR-separated
    // stream, each of these is one split line).
    let line = "frame=    0 fps=0.0 q=0.0 size=  120320KiB time=00:01:23.45 bitrate=11808.0kbits/s speed=8.31x";
    assert_eq!(pos(line), Some(83.45));
    assert_eq!(pos("time=01:02:03.00"), Some(3723.0));
    assert_eq!(pos("time=00:00:00.00"), Some(0.0));
    // No fraction, and a truncated tail mid-digits still parses.
    assert_eq!(pos("time=00:10:00"), Some(600.0));
    assert_eq!(pos("time=00:01:2"), Some(62.0));
    // `N/A` (no position yet) and plain text are not positions.
    assert_eq!(ffmpeg_time_secs("time=N/A bitrate=N/A"), None);
    assert_eq!(ffmpeg_time_secs("size=N/A speed=N/A"), None);
    assert_eq!(ffmpeg_time_secs(""), None);
    // A longer word ending in time= (some tool's `runtime=5`) is not
    // ffmpeg's field - unless a real one follows on the same line.
    assert_eq!(ffmpeg_time_secs("runtime=12.5"), None);
    assert_eq!(pos("runtime=12.5 time=00:00:05.00"), Some(5.0));
}

#[test]
fn the_flac_step_touches_no_sample_at_all() {
    // Measured (90 s of an E-AC3 5.1 track, hashed with ffmpeg's md5
    // muxer): a clean write is reproducible (`49eec1…` twice), the same
    // write through `ebur128` hashes differently (`5417…`), through
    // `volumedetect` comes out **16-bit** instead of 24 (`173c…`) and
    // through both again a fourth way (`9588…`) - the analysis filters
    // take part in the encoder's sample-format negotiation. So the FLAC
    // carries no filter, and the (thrown-away) measurement reads it in a
    // pass of its own.
    let p = std::path::Path::new;
    let a = opus_flac_args(p(r"C:\v\m.mkv"), 2, p("a.flac")).join(" ");
    assert!(a.contains(r#"-i C:\v\m.mkv"#), "{a}");
    assert!(a.contains("-map 0:2"), "{a}");
    assert!(!a.contains("-af"), "{a}");
    assert!(!a.contains("-ac"), "{a}");
    assert!(a.ends_with("-c:a flac a.flac"), "{a}");
}

#[test]
fn the_whole_track_wins_over_the_fragment_block() {
    // THE regression v0.3.14 exists for, with the real text of the user's
    // `Hope.mkv` Korean track (2 h 36, E-AC3 5.1(side)): ffmpeg rebuilds
    // the filter graph at the stream start (`downmix medatata changed`)
    // and the discarded instance prints its summary FIRST - `volumedetect`
    // saw 552960 samples (1.92 s) and read -23.3 dB, `ebur128` read
    // -33.8 LUFS where the film is -20.3. StaxRip's first-match regex took
    // that fragment and applied +23.3 dB to a file needing +2.1 (a track
    // peaking at +8.7 dBFS); the block that saw the whole file is the one
    // that may be used.
    let text = "
[Parsed_volumedetect_0 @ 0000016c9107f5c0] n_samples: 0
[af#0:0 @ 0000016c93166300] Reconfiguring filter graph because downmix medatata changed
[Parsed_volumedetect_0 @ 0000016c9305e780] n_samples: 552960
[Parsed_volumedetect_0 @ 0000016c9305e780] mean_volume: -43.7 dB
[Parsed_volumedetect_0 @ 0000016c9305e780] max_volume: -23.3 dB
[Parsed_ebur128_1 @ 0000016c9319cfc0] Summary:
  Integrated loudness:
    I:         -33.8 LUFS
    Threshold: -44.6 LUFS
    LRA:         0.0 LU
    Threshold:   0.0 LUFS
  True peak:
    Peak:      -23.3 dBFS
[Parsed_volumedetect_0 @ 0000016c9320ef80] n_samples: 2705802624
[Parsed_volumedetect_0 @ 0000016c9320ef80] mean_volume: -31.2 dB
[Parsed_volumedetect_0 @ 0000016c9320ef80] max_volume: -2.6 dB
[Parsed_ebur128_1 @ 0000016c9320f880] Summary:
  Integrated loudness:
    I:         -20.3 LUFS
    Threshold: -31.9 LUFS
    LRA:        18.9 LU
    Threshold: -41.9 LUFS
  True peak:
    Peak:      -2.1 dBFS
";
    let l = parse_loudness(text).unwrap();
    assert_eq!(l.integrated, -20.3);
    assert_eq!(l.true_peak, -2.1);
    assert_eq!(l.lra, 18.9);
    assert_eq!(l.sample_peak, Some(-2.6));
    assert_eq!(l.blocks, 2);
}

#[test]
fn silence_is_no_measurement_at_all() {
    // A silent or empty track: ffmpeg prints `-inf`, which Rust happily
    // parses into a number, and handing that to a filter is what made
    // ffmpeg answer "Result too large" - a whole movie lost over a
    // message about the disk. No reading, so no gain, so no refusal.
    let text = "
[Parsed_volumedetect_0 @ 000001d74feac600] n_samples: 0
[Parsed_ebur128_0 @ 000001d74fed0b00] Summary:
  Integrated loudness:
    I:         -inf LUFS
    Threshold: -inf LUFS
    LRA:        -inf LU
    Threshold: -inf LUFS
  True peak:
    Peak:      -inf dBFS
";
    assert!(parse_loudness(text).is_none());
    assert!(parse_loudness("").is_none());
    assert!(parse_loudness("no summary here").is_none());
}

#[test]
fn a_number_no_file_can_hold_is_no_measurement() {
    // The text is full of numbers and still yields nothing: a 130 LUFS
    // loudness and a 55 dBTP peak are not measurements, and the old
    // first-match grabber would have used them without a word.
    let text = "
[Parsed_volumedetect_0 @ 1] n_samples: 100
[Parsed_volumedetect_0 @ 1] max_volume: 900.0 dB
[Parsed_ebur128_1 @ 1] Summary:
    I:         130.0 LUFS
    LRA:        99.0 LU
    Peak:      55.0 dBFS
";
    assert!(parse_loudness(text).is_none());
}

#[test]
fn one_block_reads_as_usually() {
    // The normal shape (no filter-graph rebuild): one block, used as is.
    let text = "
[Parsed_volumedetect_0 @ 1] n_samples: 17280000
[Parsed_volumedetect_0 @ 1] mean_volume: -36.7 dB
[Parsed_volumedetect_0 @ 1] max_volume: -8.8 dB
[Parsed_ebur128_1 @ 1] Summary:
    I:         -26.5 LUFS
    Threshold: -37.0 LUFS
    LRA:        14.0 LU
    Threshold: -47.0 LUFS
  True peak:
    Peak:      -8.7 dBFS
";
    let l = parse_loudness(text).unwrap();
    assert_eq!(l.integrated, -26.5);
    assert_eq!(l.true_peak, -8.7);
    assert_eq!(l.sample_peak, Some(-8.8));
    assert_eq!(l.blocks, 1);
}

#[test]
fn the_gain_reaches_the_target_without_ever_clipping() {
    // The reference film's Korean track as measured (-20.3 LUFS, sample
    // peak -2.6 dBFS, true peak -2.1 dBTP, 2 blocks).
    let l = Loudness {
        integrated: -20.3,
        lra: 18.9,
        sample_peak: Some(-2.6),
        true_peak: -2.1,
        blocks: 2,
    };
    // -20 LUFS is where it already sits: +0.3 dB, and its dynamic range
    // stays as it is (loudnorm had squeezed this very track 18.9 -> 10.6
    // LU while aiming at -24).
    let g = loudness_gain_db(&l, OpusTarget::Lufs20, true);
    assert_eq!(g.gain_db, 0.3);
    assert_eq!(g.limit, GainLimit::None);
    // -17 asks for +3.3 dB; only 1.1 dB of headroom is left, so that is
    // all it gets - and the log says why.
    let g = loudness_gain_db(&l, OpusTarget::Lufs17, true);
    assert_eq!(g.gain_db, 1.1);
    assert_eq!(g.limit, GainLimit::TruePeak);
    // -24 is quieter than the film: the shipped choice leaves it alone.
    let g = loudness_gain_db(&l, OpusTarget::Lufs24, true);
    assert_eq!(g.gain_db, 0.0);
    assert_eq!(g.limit, GainLimit::AlreadyAtTarget);
    // Same track, "turn it down too" on: the target applies both ways.
    let g = loudness_gain_db(&l, OpusTarget::Lufs24, false);
    assert_eq!(g.gain_db, -3.7);
    assert_eq!(g.limit, GainLimit::None);
    // StaxRip's aim (full scale): +2.1 dB for this film - not the +23.3
    // dB its fragment reading produced.
    let g = loudness_gain_db(&l, OpusTarget::Peak, true);
    assert_eq!(g.gain_db, 2.1);
    assert_eq!(g.limit, GainLimit::None);
}

#[test]
fn the_gain_is_capped_both_ways_and_rounding_stays_under_the_ceiling() {
    // A very quiet track with plenty of headroom: the +25 dB its -20
    // target asks for is capped at +20 and reported.
    let quiet = Loudness {
        integrated: -45.0,
        lra: 8.0,
        sample_peak: Some(-30.0),
        true_peak: -30.0,
        blocks: 1,
    };
    let g = loudness_gain_db(&quiet, OpusTarget::Lufs20, true);
    assert_eq!(g.gain_db, 20.0);
    assert_eq!(g.limit, GainLimit::RaiseCap);
    // A track already peaking above full scale: the shipped floor keeps
    // it as it is, and the reason is simply that it sits above the
    // target (a boost would have been stopped by the ceiling; a
    // reduction never is, since it cannot raise a peak).
    let hot = Loudness {
        integrated: -20.0,
        lra: 8.0,
        sample_peak: Some(-0.2),
        true_peak: 1.5,
        blocks: 1,
    };
    let g = loudness_gain_db(&hot, OpusTarget::Lufs24, true);
    assert_eq!(g.gain_db, 0.0);
    assert_eq!(g.limit, GainLimit::AlreadyAtTarget);
    let g = loudness_gain_db(&hot, OpusTarget::Lufs24, false);
    assert_eq!(g.gain_db, -4.0);
    assert_eq!(g.limit, GainLimit::None);
    // ... and the same file measured quiet but hot: the target wants
    // +10 dB, the ceiling has nothing to give, so nothing is applied.
    let quiet_hot = Loudness {
        integrated: -30.0,
        lra: 6.0,
        sample_peak: Some(0.0),
        true_peak: 0.5,
        blocks: 1,
    };
    let g = loudness_gain_db(&quiet_hot, OpusTarget::Lufs20, true);
    assert_eq!(g.gain_db, 0.0);
    assert_eq!(g.limit, GainLimit::TruePeak);
    // Rounding never lands past the ceiling: 1.16 dB of room must not
    // become 1.2 dB of gain.
    let edge = Loudness {
        integrated: -30.0,
        lra: 5.0,
        sample_peak: Some(-3.0),
        true_peak: -2.16,
        blocks: 1,
    };
    let g = loudness_gain_db(&edge, OpusTarget::Lufs17, true);
    assert_eq!(g.gain_db, 1.1);
    assert_eq!(g.limit, GainLimit::TruePeak);
}

#[test]
fn dynamics_soft_stacks_the_compressor_after_the_gain() {
    let p = std::path::Path::new;
    let s = OpusSettings {
        dynamics: OpusDynamics::Soft,
        ..Default::default()
    };
    // Gain first, then the compressor (it only ever pulls DOWN, so the
    // true-peak ceiling the gain respected still holds at the output).
    let a = opus_encode_args(p("a.flac"), p("a.opus"), &s, Some(2), Some(4.0)).join(" ");
    assert!(
        a.contains("-af volume=+4.0dB,acompressor=threshold=0.126:ratio=3:attack=30:release=350"),
        "{a}"
    );
    // A track kept at its own volume (gain 0 / unmeasurable) still gets
    // the compressor: there is contrast to ease even without a gain.
    let a = opus_encode_args(p("a.flac"), p("a.opus"), &s, Some(2), None).join(" ");
    assert!(a.contains("-af acompressor="), "{a}");
    assert!(!a.contains("volume="), "{a}");
    // Normalize off: the source sound stays exact - no filter at all,
    // the same gate the volume target has.
    let off = OpusSettings {
        dynamics: OpusDynamics::Soft,
        normalize: false,
        ..Default::default()
    };
    let a = opus_encode_args(p("a.flac"), p("a.opus"), &off, Some(2), Some(4.0)).join(" ");
    assert!(!a.contains("-af"), "{a}");
}

#[test]
fn dynamics_balanced_replaces_the_gain_with_dynamic_loudnorm() {
    let p = std::path::Path::new;
    let s = OpusSettings {
        dynamics: OpusDynamics::Balanced,
        target: OpusTarget::Lufs24,
        ..Default::default()
    };
    // The measured static gain is NOT applied on top: loudnorm's live
    // mode aims at the target itself, and `linear=false` is what forces
    // that mode (without it ffmpeg keeps the option to fall back to a
    // linear gain, i.e. exactly what Balanced means to avoid).
    let a = opus_encode_args(p("a.flac"), p("a.opus"), &s, Some(2), Some(4.0)).join(" ");
    assert!(
        a.contains("-af loudnorm=I=-24:TP=-1:LRA=11:linear=false"),
        "{a}"
    );
    assert!(!a.contains("volume="), "{a}");
    assert!(!a.contains("measured"), "{a}");
    // The Peak target has no LUFS to aim at: the aim falls back to -20
    // and the TP ceiling becomes full scale (the filter's own range).
    let peak = OpusSettings {
        dynamics: OpusDynamics::Balanced,
        target: OpusTarget::Peak,
        ..Default::default()
    };
    let a = opus_encode_args(p("a.flac"), p("a.opus"), &peak, Some(2), None).join(" ");
    assert!(a.contains("loudnorm=I=-20:TP=0:LRA=11:linear=false"), "{a}");
    // The FLAC-refused fallback mirrors it (the direct path, from the
    // source in one ffmpeg run).
    let a = opus_direct_args(p("a.mkv"), 1, Some(4.0), &s, Some(2), p("o.opus")).join(" ");
    assert!(
        a.contains("loudnorm=I=-24:TP=-1:LRA=11:linear=false"),
        "{a}"
    );
    assert!(!a.contains("volume="), "{a}");
}

#[test]
fn opus_step_maps_every_ui_option_to_the_verified_libopus_flag() {
    let p = std::path::Path::new;
    let base =
        opus_encode_args(p("a.flac"), p("a.opus"), &Default::default(), Some(6), None).join(" ");
    assert!(base.contains("-c:a libopus"), "{base}");
    assert!(base.contains("-b:a 250k"), "{base}"); // auto for 5.1
    assert!(base.contains("-vbr on"), "{base}");
    assert!(base.contains("-application audio"), "{base}");
    assert!(base.contains("-frame_duration 20"), "{base}");
    assert!(base.contains("-f opus"), "{base}"); // the staged cache name has no guessable extension
                                                 // 5.1 gets the canonical layout: ffmpeg's libopus rejects the
                                                 // source-typical "5.1(side)" (measured, the real-world failure).
    assert!(base.contains("-channel_layout 5.1"), "{base}");
    assert!(!base.contains("-packet_loss"), "{base}");
    assert!(!base.contains("apply_phase_inv"), "{base}"); // on is the codec default
    let s = crate::encode::OpusSettings {
        mode: OpusRateMode::Cvbr,
        tune: OpusTune::Speech,
        frame_ms: 10.0,
        packet_loss: 5,
        phase_inversion: false,
        ..Default::default()
    };
    let a = opus_encode_args(p("a.flac"), p("a.opus"), &s, Some(2), None).join(" ");
    assert!(a.contains("-b:a 160k"), "{a}");
    assert!(a.contains("-vbr constrained"), "{a}");
    assert!(a.contains("-application voip"), "{a}");
    assert!(a.contains("-frame_duration 10"), "{a}");
    assert!(a.contains("-packet_loss 5"), "{a}");
    assert!(a.contains("-apply_phase_inv false"), "{a}");
    // Stereo never carries the surround option.
    assert!(!a.contains("channel_layout"), "{a}");
    // A mono downmix of a 5.1 source: mono bitrate, no layout - the
    // downmix happens on the way in here, so this step says "-ac 1".
    let mono = opus_encode_args(
        p("a.flac"),
        p("a.opus"),
        &crate::encode::OpusSettings {
            downmix: OpusDownmix::Mono,
            ..Default::default()
        },
        Some(6),
        None,
    )
    .join(" ");
    assert!(mono.contains("-b:a 96k"), "{mono}");
    assert!(mono.contains("-ac 1"), "{mono}");
    assert!(!mono.contains("channel_layout"), "{mono}");
    let cbr = opus_encode_args(
        p("a.flac"),
        p("a.opus"),
        &crate::encode::OpusSettings {
            mode: OpusRateMode::Cbr,
            frame_ms: 2.5,
            ..Default::default()
        },
        Some(1),
        None,
    )
    .join(" ");
    assert!(cbr.contains("-vbr off"), "{cbr}");
    assert!(cbr.contains("-b:a 96k"), "{cbr}");
    assert!(cbr.contains("-frame_duration 2.5"), "{cbr}");
}

#[test]
fn the_opus_step_applies_the_gain_exactly_like_the_direct_path() {
    // Both paths must hand ffmpeg the same filter string, or the FLAC
    // relay would silently change the volume of the track it rescues.
    let p = std::path::Path::new;
    // Original dynamics: both paths must agree on the bare gain string,
    // which is what the FLAC relay shares with the direct rescue.
    let s = crate::encode::OpusSettings {
        downmix: OpusDownmix::Stereo,
        dynamics: crate::encode::OpusDynamics::Original,
        ..Default::default()
    };
    let want = "-af volume=-3.5dB -ac 2";
    let via_flac = opus_encode_args(p("a.flac"), p("a.opus"), &s, Some(6), Some(-3.5)).join(" ");
    let direct = opus_direct_args(p("m.mkv"), 1, Some(-3.5), &s, Some(6), p("a.opus")).join(" ");
    assert!(via_flac.contains(want), "{via_flac}");
    assert!(direct.contains(want), "{direct}");
    // No gain (normalize off, or a track that needs nothing): the
    // downmix stays, the filter disappears.
    let plain = opus_encode_args(p("a.flac"), p("a.opus"), &s, Some(6), None).join(" ");
    assert!(
        plain.contains("-c:a libopus") && !plain.contains("-af"),
        "{plain}"
    );
    assert!(plain.contains("-ac 2"), "{plain}");
}

#[test]
fn the_delay_written_in_a_track_name_is_found_and_words_are_not() {
    // The user's exact release label.
    assert_eq!(
        delay_from_name(
            "EAC3 6ch 48kHz 768Kbps 17ms English (ID1_[en] (English) 17ms {BTM DDP5.1 Atmos}.eac3)"
        ),
        Some(17)
    );
    assert_eq!(delay_from_name("768Kbps 17 ms stereo"), Some(17)); // space form
    assert_eq!(delay_from_name("German -24 ms"), Some(-24)); // signed
    assert_eq!(delay_from_name("delay=+30ms"), Some(30)); // '+' is no sign, just 30
    assert_eq!(delay_from_name("commentary 250ms track"), Some(250));
    // Never a plain word or a rate:
    assert_eq!(delay_from_name("BTM DDP5.1 Atmos"), None);
    assert_eq!(delay_from_name("6ch 48kHz 768Kbps"), None);
    assert_eq!(delay_from_name("1080msx"), None); // glued letter after ms
    assert_eq!(delay_from_name("abc17ms"), None); // glued letter before digits
    assert_eq!(delay_from_name(""), None);
    assert_eq!(delay_from_name("17ms"), Some(17)); // whole string
}
