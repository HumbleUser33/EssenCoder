use super::*;

#[test]
fn shipped_defaults_are_slower_and_crf_28() {
    // A fresh install (no data/settings.json) starts here - and the old
    // derived default was crf 0.0, i.e. a real `--crf 0`.
    let d = EncodeSettings::default();
    assert_eq!(d.speed, Speed::Slower);
    assert_eq!(d.crf, 28.0);
    assert_eq!(d.container, Container::Mkv);
    assert_eq!(d.rate_control, RateControl::Crf);
    let joined = build_encode_args(
        &d,
        std::path::Path::new("in.mkv"),
        std::path::Path::new("out.mkv"),
        None,
        None,
        None,
        None,
        None,
    )
    .join(" ");
    assert!(joined.contains("--speed slower"), "{joined}");
    assert!(joined.contains("--crf 28"), "{joined}");
}

#[test]
fn mux_settings_defaults_load_prune_and_stay_plain() {
    // An old job/profile/settings file has no "mux" field at all:
    // chapters stay on, nothing else is claimed.
    let m: MuxSettings = serde_json::from_str("{}").unwrap();
    assert!(m.keep_chapters && m.order.is_empty() && m.overrides.is_empty());
    assert!(m.is_plain());
    let m: MuxSettings = serde_json::from_str(r#"{"keep_chapters": false}"#).unwrap();
    assert!(!m.keep_chapters);
    // Prune drops moves of vanished tracks and half-edited rows.
    let mut m = MuxSettings {
        order: vec![MuxTarget::Source(2), MuxTarget::Source(999)],
        ..Default::default()
    };
    m.override_mut(&MuxTarget::Source(2)).language = Some("dut".into());
    m.override_mut(&MuxTarget::Source(3));
    let has = |t: &MuxTarget| matches!(t, MuxTarget::Source(2) | MuxTarget::Video);
    m.prune_to(has);
    assert_eq!(m.order, vec![MuxTarget::Source(2)]);
    assert_eq!(m.overrides.len(), 1);
    assert!(!m.is_plain());
    // A name cleared back to empty is no claim either.
    let mut m2 = MuxSettings::default();
    m2.override_mut(&MuxTarget::Video).name = Some("".into());
    assert!(m2.is_plain());
}

#[test]
fn dynamics_default_is_original_for_every_older_file() {
    // Every settings/profile/job file written before the option has no
    // key - and no key means exactly what those files did.
    let old = r#"{"reencode": true, "bitrate_kbps": 250, "target": "Lufs24"}"#;
    let s: OpusSettings = serde_json::from_str(old).unwrap();
    assert_eq!(s.dynamics, OpusDynamics::Original);
    // Original adds no filter: the command is the one from before.
    let p = std::path::Path::new;
    let a = opus_encode_args(p("a.flac"), p("a.opus"), &s, Some(2), Some(4.0)).join(" ");
    assert!(a.contains("-af volume=+4.0dB"), "{a}");
    assert!(!a.contains("acompressor"), "{a}");
    assert!(!a.contains("loudnorm"), "{a}");
}

#[test]
fn a_fresh_install_starts_on_soft_while_old_files_stay_original() {
    // 0.9: the shipped default is Soft for settings.json files that do not
    // exist yet (and so for every settings built in memory - profiles,
    // test jobs). A file already on disk carries its own value or, when it
    // predates the option, the enum fallback - Original, the sound it made.
    assert_eq!(OpusSettings::default().dynamics, OpusDynamics::Soft);
    let fresh: OpusSettings = serde_json::from_str("{}").unwrap();
    assert_eq!(
        fresh.dynamics,
        OpusDynamics::Original,
        "no key = the old sound"
    );
    // Soft rides the encode: the static gain stays, the compressor follows.
    let p = std::path::Path::new;
    let a = opus_encode_args(
        p("a.flac"),
        p("a.opus"),
        &OpusSettings::default(),
        Some(2),
        Some(4.0),
    )
    .join(" ");
    assert!(a.contains("volume=+4.0dB"), "{a}");
    assert!(a.contains("acompressor=threshold=0.126"), "{a}");
}

#[test]
fn the_volume_target_defaults_and_lists_its_four_choices() {
    // The shipped default, and the number behind each label of the
    // Audio page combo.
    assert_eq!(OpusTarget::default(), OpusTarget::Lufs20);
    assert_eq!(OpusTarget::Lufs20.lufs(), Some(-20.0));
    assert_eq!(OpusTarget::Lufs24.lufs(), Some(-24.0));
    assert_eq!(OpusTarget::Lufs17.lufs(), Some(-17.0));
    assert_eq!(OpusTarget::Peak.lufs(), None);
    for t in [
        OpusTarget::Lufs20,
        OpusTarget::Lufs24,
        OpusTarget::Lufs17,
        OpusTarget::Peak,
    ] {
        assert!(!t.label().is_empty(), "every target needs its combo label");
    }
}

#[test]
fn an_old_opus_file_keeps_the_target_it_was_encoded_with() {
    // v0.3.13 wrote a `measure` key and normalized to -24 LUFS: such a
    // file must load as -24 (what it is), not as the new -20 default,
    // and `never_reduce` comes in on.
    let old: crate::encode::OpusSettings =
        serde_json::from_str(r#"{ "reencode": true, "measure": "Staxrip" }"#).unwrap();
    assert!(old.reencode);
    assert!(old.normalize);
    assert_eq!(old.target, OpusTarget::Lufs24);
    assert!(old.never_reduce);
    let old: crate::encode::OpusSettings =
        serde_json::from_str(r#"{ "measure": "OfficialR128" }"#).unwrap();
    assert_eq!(old.target, OpusTarget::Lufs24);
    // A file that knows nothing about either (v0.3.12 and before, or the
    // `opus: {}` of the test suite) gets the shipped default.
    let legacy: crate::encode::OpusSettings = serde_json::from_str("{}").unwrap();
    assert_eq!(legacy.target, OpusTarget::Lufs20);
    assert!(legacy.never_reduce);
    // An explicit target wins, and it round-trips through the new keys.
    let new: crate::encode::OpusSettings =
        serde_json::from_str(r#"{ "measure": "Staxrip", "target": "Peak" }"#).unwrap();
    assert_eq!(new.target, OpusTarget::Peak);
    let json = serde_json::to_string(&new).unwrap();
    assert!(json.contains("\"target\":\"Peak\""), "{json}");
    assert!(json.contains("\"never_reduce\":true"), "{json}");
    assert!(!json.contains("measure"), "{json}");
}

#[test]
fn opus_settings_defaults_survive_old_files() {
    // An AudioSettings JSON written before the feature (no "opus" key).
    let old: crate::encode::AudioSettings =
        serde_json::from_str(r#"{"mode":"Select","tracks":[{"stream_index":1,"delay_ms":0}]}"#)
            .unwrap();
    assert!(!old.opus.reencode); // copies, like the old app did
    assert!(old.opus.normalize); // StaxRip's default for when it IS used
    assert!(old.opus.phase_inversion);
    assert_eq!(old.opus.frame_ms, 20.0);
    // And an explicit partial opus block keeps its values + defaults.
    let part: crate::encode::AudioSettings = serde_json::from_str(
        r#"{"mode":"Select","tracks":[],"opus":{"reencode":true,"bitrate_kbps":256}}"#,
    )
    .unwrap();
    assert!(part.opus.reencode);
    assert_eq!(part.opus.bitrate_kbps, 256);
    assert!(part.opus.normalize);
    // Round trip keeps everything.
    let json = serde_json::to_string(&part).unwrap();
    let back: crate::encode::AudioSettings = serde_json::from_str(&json).unwrap();
    assert_eq!(back, part);
}

#[test]
fn audio_settings_survive_json_and_legacy_files() {
    let sel = AudioSettings {
        mode: AudioMode::Select,
        tracks: vec![AudioTrack {
            stream_index: 3,
            delay_ms: -250,
        }],
        opus: Default::default(),
    };
    let json = serde_json::to_string(&sel).unwrap();
    assert_eq!(serde_json::from_str::<AudioSettings>(&json).unwrap(), sel);
    // A settings file written before the Audio page: no `audio` key
    // at all -> the old "copy everything" behaviour.
    let old: EncodeSettings = serde_json::from_str(r#"{"crf": 30.0}"#).unwrap();
    assert_eq!(old.audio, AudioSettings::default());
    assert_eq!(old.audio.mode, AudioMode::All);
}

#[test]
fn prune_drops_tracks_the_source_does_not_have() {
    let mut a = AudioSettings {
        mode: AudioMode::Select,
        tracks: vec![
            AudioTrack {
                stream_index: 2,
                delay_ms: 100,
            },
            AudioTrack {
                stream_index: 9,
                delay_ms: 0,
            },
        ],
        opus: Default::default(),
    };
    a.prune_to(|i| i < 5);
    assert_eq!(a.tracks.len(), 1);
    assert_eq!(a.tracks[0].stream_index, 2);
    // Delay survives the prune.
    assert_eq!(a.tracks[0].delay_ms, 100);
}

#[test]
fn grain_overlap_option_defaults_off_and_needs_context() {
    assert!(!GrainSettings::default().overlap_scoring);
    let mut t = GrainSettings {
        mode: GrainMode::Table,
        overlap_scoring: true,
        ..Default::default()
    };
    assert!(t.overlap_scoring_active(true, true));
    assert!(
        !t.overlap_scoring_active(false, true),
        "no Auto-Boost, nothing to overlap"
    );
    assert!(
        !t.overlap_scoring_active(true, false),
        "no denoiser: the analysis does not run at all, nothing to overlap"
    );
    t.table_diff = true;
    assert!(
        !t.overlap_scoring_active(true, true),
        "Diff strength stays sequential"
    );
    t.table_diff = false;
    t.mode = GrainMode::Auto;
    assert!(
        !t.overlap_scoring_active(true, true),
        "only the Table pre-analysis overlaps"
    );
    // Job/profile files written before the field load with it off.
    assert!(
        !serde_json::from_str::<GrainSettings>("{}")
            .unwrap()
            .overlap_scoring
    );
}

#[test]
fn table_grain_without_a_denoiser_lets_the_encoder_analyse() {
    // The external SvtFg/SCD analysis only earns its keep when FFT3D
    // removes grain: with no denoiser the Table/Auto job gets upstream's
    // final-pass grain flags instead, and the Difference strength (which
    // compares two videos) keeps waiting for its table.
    let table = GrainSettings {
        mode: GrainMode::Table,
        ..Default::default()
    };
    assert!(table.table_analysis_needed(true));
    assert!(!table.table_analysis_needed(false));
    assert_eq!(
        table.build_args(false).join(" "),
        "--film-grain -1 --fgs-seed -1"
    );
    // The amplitude shown for Table/Auto travels to the internal mode.
    assert_eq!(
        GrainSettings {
            fgs_multiplier: 1.4,
            ..table.clone()
        }
        .build_args(false)
        .join(" "),
        "--film-grain -1 --fgs-multiplier 1.4 --fgs-seed -1"
    );
    // A seed the user set in the Auto mode survives the switch.
    assert_eq!(
        GrainSettings {
            fgs_seed: Some(4242),
            ..table.clone()
        }
        .build_args(false)
        .join(" "),
        "--film-grain -1 --fgs-seed 4242"
    );
    // With FFT3D (or Diff) nothing is emitted: the worker appends
    // `--fgs-table` once the analysis wrote it.
    assert!(table.build_args(true).is_empty());
    let diff = GrainSettings {
        mode: GrainMode::Table,
        table_diff: true,
        ..Default::default()
    };
    assert!(diff.table_analysis_needed(false));
    assert!(diff.build_args(false).is_empty());
    // Through the full builder: the pipeline flag comes from the job.
    let mut s = settings();
    s.grain.mode = GrainMode::Table;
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
    assert!(joined.contains("--film-grain -1"), "{joined}");
    s.filters.denoise.enabled = true;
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
    assert!(!joined.contains("--film-grain"), "{joined}");
}

#[test]
fn fit_path_makes_the_container_win_over_the_file_name() {
    let p = std::path::Path::new(r"C:\v\Sample.av1.webm");
    assert_eq!(
        Container::Mkv.fit_path(p),
        std::path::PathBuf::from(r"C:\v\Sample.av1.mkv")
    );
    // Already matching: untouched, including case.
    assert_eq!(Container::WebM.fit_path(p), p);
    assert_eq!(
        Container::WebM.fit_path(std::path::Path::new("out.WEBM")),
        std::path::PathBuf::from("out.WEBM")
    );
    // A foreign or missing extension gets one; dots in the stem stay.
    assert_eq!(
        Container::Mkv.fit_path(std::path::Path::new("film.2026.mp4")),
        std::path::PathBuf::from("film.2026.mkv")
    );
    assert_eq!(
        Container::Mkv.fit_path(std::path::Path::new("out")),
        std::path::PathBuf::from("out.mkv")
    );
}
