use super::*;

#[test]
fn mux_audio_modes_mkvmerge() {
    let p = std::path::Path::new;
    let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
    let (probe, psubs, tids, subs) = mux_fixture();
    // Default (All): mkvmerge copies every audio/subtitle of the
    // source by itself - only the exclusions and the order pin appear.
    let all = mkvmerge_mux_args(
        v,
        s,
        o,
        &AudioSettings::default(),
        &SubSettings::default(),
        &probe,
        &psubs,
        &tids,
        &subs,
        &[],
        None,
        &MuxSettings::default(),
    )
    .unwrap()
    .join(" ");
    // The source keeps no video (that is what we just encoded) and no
    // rip tags; chapters come along (the 0.5.0 decision).
    assert!(all.contains("-D -T --no-global-tags C:\\src.mkv"), "{all}");
    assert!(!all.contains("-A"), "{all}");
    assert!(!all.contains("--audio-tracks"), "{all}");
    assert!(!all.contains("--no-chapters"), "{all}");
    assert!(all.contains("--track-order 0:0,1:1,1:2,1:4,1:6"), "{all}");
    // None: the source contributes no audio, subtitles still pass.
    let none = AudioSettings {
        mode: AudioMode::None,
        tracks: Vec::new(),
        opus: Default::default(),
    };
    let args = mkvmerge_mux_args(
        v,
        s,
        o,
        &none,
        &SubSettings::default(),
        &probe,
        &psubs,
        &tids,
        &subs,
        &[],
        None,
        &MuxSettings::default(),
    )
    .unwrap()
    .join(" ");
    assert!(args.contains("-A"), "{args}");
    assert!(args.contains("--track-order 0:0,1:6"), "{args}");
    // Chapters off (the Muxing toggle) lands on the source file.
    let args = mkvmerge_mux_args(
        v,
        s,
        o,
        &AudioSettings::default(),
        &SubSettings::default(),
        &probe,
        &psubs,
        &tids,
        &subs,
        &[],
        None,
        &MuxSettings {
            keep_chapters: false,
            ..Default::default()
        },
    )
    .unwrap()
    .join(" ");
    assert!(
        args.contains("--no-global-tags --no-chapters C:\\src.mkv"),
        "{args}"
    );
    // An empty selection is silence, like None.
    let empty = AudioSettings {
        mode: AudioMode::Select,
        tracks: Vec::new(),
        opus: Default::default(),
    };
    let args = mkvmerge_mux_args(
        v,
        s,
        o,
        &empty,
        &SubSettings::default(),
        &probe,
        &psubs,
        &tids,
        &subs,
        &[],
        None,
        &MuxSettings::default(),
    )
    .unwrap()
    .join(" ");
    assert!(
        args.contains("-A") && args.contains("--track-order 0:0,1:6"),
        "{args}"
    );
}

#[test]
fn mux_select_maps_probe_indices_to_mkvmerge_tids() {
    let p = std::path::Path::new;
    let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
    let (probe, psubs, tids, subs) = mux_fixture();
    // Chosen by ffprobe index (5: +250 ms, 3: none, 2: -100 ms): they
    // sort to probe order 2, 3, 5 and map onto mkvmerge TIDs 1, 2, 4.
    let sel = AudioSettings {
        mode: AudioMode::Select,
        tracks: vec![
            AudioTrack {
                stream_index: 5,
                delay_ms: 250,
            },
            AudioTrack {
                stream_index: 3,
                delay_ms: 0,
            },
            AudioTrack {
                stream_index: 2,
                delay_ms: -100,
            },
        ],
        opus: Default::default(),
    };
    let args = mkvmerge_mux_args(
        v,
        s,
        o,
        &sel,
        &SubSettings::default(),
        &probe,
        &psubs,
        &tids,
        &subs,
        &[],
        None,
        &MuxSettings::default(),
    )
    .unwrap()
    .join(" ");
    assert!(args.contains("--audio-tracks 1,2,4"), "{args}");
    // Delays are per source track, positive plays later.
    assert!(args.contains("--sync 1:-100"), "{args}");
    assert!(args.contains("--sync 4:250"), "{args}");
    assert_eq!(args.matches("--sync").count(), 2, "{args}");
    assert!(args.contains("--track-order 0:0,1:1,1:2,1:4,1:6"), "{args}");
}

#[test]
fn mux_select_refuses_tracks_it_cannot_map() {
    let p = std::path::Path::new;
    let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
    let (probe, psubs, tids, subs) = mux_fixture();
    // The mux-fallback trigger: a chosen stream the source lacks.
    let bad = AudioSettings {
        mode: AudioMode::Select,
        tracks: vec![AudioTrack {
            stream_index: 999,
            delay_ms: 0,
        }],
        opus: Default::default(),
    };
    let err = mkvmerge_mux_args(
        v,
        s,
        o,
        &bad,
        &SubSettings::default(),
        &probe,
        &psubs,
        &tids,
        &subs,
        &[],
        None,
        &MuxSettings::default(),
    )
    .expect_err("must not mux a ghost track");
    assert!(err.contains("audio track 999"), "{err}");
    // A probe and an identify that disagree on the audio count could
    // map every later choice onto the wrong track - refused, not guessed.
    let sel = AudioSettings {
        mode: AudioMode::Select,
        tracks: vec![AudioTrack {
            stream_index: 2,
            delay_ms: 0,
        }],
        opus: Default::default(),
    };
    let err = mkvmerge_mux_args(
        v,
        s,
        o,
        &sel,
        &SubSettings::default(),
        &probe,
        &psubs,
        &[1],
        &subs,
        &[],
        None,
        &MuxSettings::default(),
    )
    .expect_err("a track-count mismatch must be loud");
    assert!(err.contains("cannot map them safely"), "{err}");
}

#[test]
fn mux_opus_files_replace_their_source_tracks() {
    let p = std::path::Path::new;
    let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
    let (probe, psubs, tids, subs) = mux_fixture();
    // ffprobe track 2 (100 ms, replaced), 3 (0, copied), 5 (100 ms,
    // replaced): the finished Opus files take inputs 2 and 3, the
    // source keeps only TID 2, and the output order keeps each
    // replacement in its source slot (never after the subtitles).
    let sel = AudioSettings {
        mode: AudioMode::Select,
        tracks: vec![
            AudioTrack {
                stream_index: 2,
                delay_ms: 100,
            },
            AudioTrack {
                stream_index: 3,
                delay_ms: 0,
            },
            AudioTrack {
                stream_index: 5,
                delay_ms: 100,
            },
        ],
        opus: Default::default(),
    };
    let opus = [
        OpusMount {
            stream_index: 2,
            path: p("C:\\cache\\a.opus"),
            language: Some("eng"),
            title: Some(" surround 5.1 "),
        },
        OpusMount {
            stream_index: 5,
            path: p("C:\\cache\\b.opus"),
            language: None,
            title: None,
        },
    ];
    let args = mkvmerge_mux_args(
        v,
        s,
        o,
        &sel,
        &SubSettings::default(),
        &probe,
        &psubs,
        &tids,
        &subs,
        &opus,
        None,
        &MuxSettings::default(),
    )
    .unwrap()
    .join(" ");
    // The source keeps exactly the one copied track (TID 2 of 1,2,4).
    assert!(args.contains("--audio-tracks 2"), "{args}");
    // Options scoped to the mount they precede: identity first, then
    // the file. b.opus had nothing to carry - no options before it.
    assert!(
            args.contains("--language 0:eng --track-name 0: surround 5.1  --sync 0:100 C:\\cache\\a.opus --sync 0:100 C:\\cache\\b.opus"),
            "{args}"
        );
    // Replacements hold their audio slot, before the subtitle.
    assert!(args.contains("--track-order 0:0,2:0,1:2,3:0,1:6"), "{args}");
    // Never the replaced source track: TID 1 (for ffprobe 2) and
    // TID 4 (for ffprobe 5) are absent from the selection.
    assert!(!args.contains("--audio-tracks 1"), "{args}");
}

#[test]
fn mux_strips_encoder_tags_and_writes_the_version_back() {
    // The encoder writes its full command line (temp/cache paths,
    // user name) into the ENCODER_SETTINGS video-track tag. `-T`
    // drops the encoder's whole tag block - that is what removes it
    // (measured, and what the item 32 privacy fix became under
    // mkvmerge) - and the version-only ENCODER tag comes back from
    // the XML. Without the XML the strip still happens, it just
    // leaves no ENCODER tag behind.
    let p = std::path::Path::new;
    let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
    let (probe, psubs, tids, subs) = mux_fixture();
    let args = mkvmerge_mux_args(
        v,
        s,
        o,
        &AudioSettings::default(),
        &SubSettings::default(),
        &probe,
        &psubs,
        &tids,
        &subs,
        &[],
        Some(p("C:\\t.xml")),
        &MuxSettings::default(),
    );
    let args = args.unwrap();
    let joined = args.join(" ");
    // File 0: tags dropped + the XML, all BEFORE the video path.
    let i_video = args
        .iter()
        .position(|a| a == "v.webm")
        .expect("the video must be an input");
    let head = args[..i_video].join(" ");
    assert!(
        head.contains("-T --no-global-tags --tags 0:C:\\t.xml"),
        "{head}"
    );
    // Both inputs are tag-stripped (the rip's statistics go too).
    assert_eq!(args.iter().filter(|a| **a == "-T").count(), 2, "{joined}");
    assert!(
        joined.ends_with("--track-order 0:0,1:1,1:2,1:4,1:6"),
        "{joined}"
    );
    // Without the XML there is simply no --tags argument.
    let plain = mkvmerge_mux_args(
        v,
        s,
        o,
        &AudioSettings::default(),
        &SubSettings::default(),
        &probe,
        &psubs,
        &tids,
        &subs,
        &[],
        None,
        &MuxSettings::default(),
    )
    .unwrap()
    .join(" ");
    assert!(!plain.contains("--tags"), "{plain}");
}

#[test]
fn mux_subtitle_modes_and_select_mapping() {
    let p = std::path::Path::new;
    let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
    let (probe, psubs, tids, subs) = mux_fixture();
    let audio = AudioSettings::default();
    // None: the source contributes no subtitle at all.
    let none = SubSettings {
        mode: SubMode::None,
        tracks: Vec::new(),
        external: Vec::new(),
    };
    let args = mkvmerge_mux_args(
        v,
        s,
        o,
        &audio,
        &none,
        &probe,
        &psubs,
        &tids,
        &subs,
        &[],
        None,
        &MuxSettings::default(),
    )
    .unwrap()
    .join(" ");
    assert!(args.contains("-S"), "{args}");
    assert!(
        args.contains("--track-order 0:0,1:1,1:2,1:4"),
        "no subtitle in the order: {args}"
    );
    // Select: ffprobe 7 maps to TID 6 (the positional pairing), with
    // its delay on the source file.
    let sel = SubSettings {
        mode: SubMode::Select,
        tracks: vec![
            SubTrack {
                stream_index: 99,
                delay_ms: 0,
            },
            SubTrack {
                stream_index: 7,
                delay_ms: -200,
            },
        ],
        external: Vec::new(),
    };
    let err = mkvmerge_mux_args(
        v,
        s,
        o,
        &audio,
        &sel,
        &probe,
        &psubs,
        &tids,
        &subs,
        &[],
        None,
        &MuxSettings::default(),
    )
    .expect_err("a chosen subtitle the source lacks must not be muxed");
    assert!(err.contains("subtitle track 99"), "{err}");
    let sel = SubSettings {
        mode: SubMode::Select,
        tracks: vec![SubTrack {
            stream_index: 7,
            delay_ms: -200,
        }],
        external: Vec::new(),
    };
    let args = mkvmerge_mux_args(
        v,
        s,
        o,
        &audio,
        &sel,
        &probe,
        &psubs,
        &tids,
        &subs,
        &[],
        None,
        &MuxSettings::default(),
    )
    .unwrap()
    .join(" ");
    assert!(args.contains("--subtitle-tracks 6"), "{args}");
    assert!(args.contains("--sync 6:-200"), "{args}");
    assert!(!args.contains("-S "), "{args}");
    // An empty selection drops every source subtitle.
    let empty = SubSettings {
        mode: SubMode::Select,
        tracks: Vec::new(),
        external: Vec::new(),
    };
    let args = mkvmerge_mux_args(
        v,
        s,
        o,
        &audio,
        &empty,
        &probe,
        &psubs,
        &tids,
        &subs,
        &[],
        None,
        &MuxSettings::default(),
    )
    .unwrap()
    .join(" ");
    assert!(
        args.contains("-S") && args.contains("--track-order 0:0,1:1,1:2,1:4"),
        "{args}"
    );
    // A probe and an identify that disagree on the subtitle count are
    // refused, exactly like the audio.
    let err = mkvmerge_mux_args(
        v,
        s,
        o,
        &audio,
        &sel,
        &probe,
        &psubs,
        &tids,
        &[],
        &[],
        None,
        &MuxSettings::default(),
    )
    .expect_err("a subtitle track-count mismatch must be loud");
    assert!(err.contains("subtitle track(s)"), "{err}");
}

#[test]
fn mux_external_subtitle_files_are_their_own_inputs() {
    let p = std::path::Path::new;
    let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
    let (probe, psubs, tids, subs) = mux_fixture();
    let audio = AudioSettings::default();
    // One kept source subtitle, then the two files: their inputs
    // start after the Opus mounts (2 here), each delay rides on its
    // own mount, and the order lists them after the source subtitle.
    let sset = SubSettings {
        mode: SubMode::All,
        tracks: Vec::new(),
        external: vec![
            SubFile {
                path: p("C:\\subs\\forced.srt").to_path_buf(),
                delay_ms: 250,
            },
            SubFile {
                path: p("C:\\subs\\commentary.ass").to_path_buf(),
                delay_ms: 0,
            },
        ],
    };
    let args = mkvmerge_mux_args(
        v,
        s,
        o,
        &audio,
        &sset,
        &probe,
        &psubs,
        &tids,
        &subs,
        &[],
        None,
        &MuxSettings::default(),
    )
    .unwrap()
    .join(" ");
    assert!(
        args.contains("--sync 0:250 C:\\subs\\forced.srt C:\\subs\\commentary.ass"),
        "{args}"
    );
    assert!(
        args.contains("--track-order 0:0,1:1,1:2,1:4,1:6,2:0,3:0"),
        "{args}"
    );
    // Subtitles None from the source, the files still come along
    // (-S only ever sits on the source file).
    let sset = SubSettings {
        mode: SubMode::None,
        tracks: Vec::new(),
        external: vec![SubFile {
            path: p("C:\\subs\\forced.srt").to_path_buf(),
            delay_ms: 0,
        }],
    };
    let args = mkvmerge_mux_args(
        v,
        s,
        o,
        &audio,
        &sset,
        &probe,
        &psubs,
        &tids,
        &subs,
        &[],
        None,
        &MuxSettings::default(),
    )
    .unwrap()
    .join(" ");
    assert!(args.contains("-S"), "{args}");
    assert!(args.contains("--track-order 0:0,1:1,1:2,1:4,2:0"), "{args}");
    // With Opus mounts, the subtitle files continue the input numbering.
    let audio_sel = AudioSettings {
        mode: AudioMode::Select,
        tracks: vec![AudioTrack {
            stream_index: 2,
            delay_ms: 0,
        }],
        opus: Default::default(),
    };
    let opus = [OpusMount {
        stream_index: 2,
        path: p("C:\\cache\\a.opus"),
        language: None,
        title: None,
    }];
    let sset = SubSettings {
        mode: SubMode::None,
        tracks: Vec::new(),
        external: vec![SubFile {
            path: p("C:\\subs\\x.srt").to_path_buf(),
            delay_ms: 0,
        }],
    };
    let args = mkvmerge_mux_args(
        v,
        s,
        o,
        &audio_sel,
        &sset,
        &probe,
        &psubs,
        &tids,
        &subs,
        &opus,
        None,
        &MuxSettings::default(),
    )
    .unwrap()
    .join(" ");
    assert!(
        args.contains("--track-order 0:0,2:0,3:0"),
        "opus 2:0 then the subtitle file 3:0: {args}"
    );
}

#[test]
fn mux_plan_names_every_output_track_for_the_page() {
    // The fixture: probe audio 2/3/5 -> TIDs 1/2/4, probe subtitle 7
    // -> TID 6, plus one external file (input 2). Every entry the
    // Muxing page must show and be able to name.
    let (probe, psubs, tids, subs) = mux_fixture();
    let sset = SubSettings {
        mode: SubMode::All,
        tracks: Vec::new(),
        external: vec![SubFile {
            path: std::path::PathBuf::from("C:\\s.eng.srt"),
            delay_ms: 100,
        }],
    };
    let plan = mux_plan(
        &AudioSettings::default(),
        &sset,
        &probe,
        &psubs,
        &tids,
        &subs,
        &[],
    )
    .unwrap();
    let described: Vec<String> = plan
        .iter()
        .map(|e| format!("{:?} {:?} {} {}", e.kind, e.target, e.reference, e.delay_ms))
        .collect();
    assert_eq!(
        described,
        vec![
            "Video Some(Video) 0:0 0",
            "Audio Some(Source(2)) 1:1 0",
            "Audio Some(Source(3)) 1:2 0",
            "Audio Some(Source(5)) 1:4 0",
            "Subtitle Some(Source(7)) 1:6 0",
            "Subtitle Some(External(\"C:\\\\s.eng.srt\")) 2:0 100",
        ],
        "{described:?}"
    );
}

#[test]
fn mux_order_moves_tracks_and_ignores_stale_targets() {
    let p = std::path::Path::new;
    let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
    let (probe, psubs, tids, subs) = mux_fixture();
    let ext = SubFile {
        path: p("C:\\s.eng.srt").to_path_buf(),
        delay_ms: 0,
    };
    let sset = SubSettings {
        mode: SubMode::All,
        tracks: Vec::new(),
        external: vec![ext.clone()],
    };
    // Second audio first, the external file after it; the video and
    // everything else keep their place; the 999 entry (another
    // movie's selection) is ignored, not refused.
    let mux = MuxSettings {
        keep_chapters: true,
        order: vec![
            MuxTarget::Source(3),
            MuxTarget::External(ext.path.clone()),
            MuxTarget::Source(999),
        ],
        overrides: Vec::new(),
    };
    let args = mkvmerge_mux_args(
        v,
        s,
        o,
        &AudioSettings::default(),
        &sset,
        &probe,
        &psubs,
        &tids,
        &subs,
        &[],
        None,
        &mux,
    )
    .unwrap()
    .join(" ");
    assert!(
        args.contains("--track-order 0:0,1:2,2:0,1:1,1:4,1:6"),
        "{args}"
    );
}

#[test]
fn mux_overrides_land_on_the_right_input() {
    let p = std::path::Path::new;
    let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
    let (probe, psubs, tids, subs) = mux_fixture();
    let ext_path = p("C:\\s.eng.srt").to_path_buf();
    let sset = SubSettings {
        mode: SubMode::All,
        tracks: Vec::new(),
        external: vec![SubFile {
            path: ext_path.clone(),
            delay_ms: 0,
        }],
    };
    let mut mux = MuxSettings::default();
    mux.override_mut(&MuxTarget::Video).default_flag = Some(false);
    mux.override_mut(&MuxTarget::Source(3)).name = Some("Directors cut".into());
    mux.override_mut(&MuxTarget::Source(3)).forced_flag = Some(false);
    mux.override_mut(&MuxTarget::Source(7)).language = Some("dut".into());
    // Empty strings and absent choices write nothing (cleared edits).
    mux.override_mut(&MuxTarget::Source(2)).name = Some("".into());
    // A target that is not in the output cannot add arguments.
    mux.override_mut(&MuxTarget::Source(32)).language = Some("spa".into());
    let ov_ext = mux.override_mut(&MuxTarget::External(ext_path));
    ov_ext.name = Some("Forced".into());
    ov_ext.default_flag = Some(true);
    ov_ext.forced_flag = Some(true);
    let args = mkvmerge_mux_args(
        v,
        s,
        o,
        &AudioSettings::default(),
        &sset,
        &probe,
        &psubs,
        &tids,
        &subs,
        &[],
        None,
        &mux,
    )
    .unwrap();
    let joined = args.join(" ");
    // The video row: TID 0 of the video file, before its path.
    let i_video = args.iter().position(|a| a == "v.webm").unwrap();
    let head = args[..i_video].join(" ");
    assert!(head.contains("--default-track-flag 0:0"), "{head}");
    // Source tracks: TIDs of file 1, options sit on the source input.
    let i_source = args.iter().position(|a| a == "C:\\src.mkv").unwrap();
    let src = args[i_video..i_source].join(" ");
    assert!(src.contains("--track-name 2:Directors cut"), "{src}");
    assert!(src.contains("--forced-display-flag 2:0"), "{src}");
    assert!(src.contains("--language 6:dut"), "{src}");
    assert!(!src.contains("spa"), "unselected target ignored: {src}");
    assert!(
        !src.contains("--track-name 1:"),
        "empty name skipped: {src}"
    );
    // The external file: its own options right before its path.
    let i_ext = args
        .iter()
        .position(|a| a == "C:\\s.eng.srt")
        .expect("the file must be an input");
    let block = args[i_ext - 6..i_ext].join(" ");
    assert!(
        !block.contains("--language 0:dut"),
        "the dut choice belongs to the subtitle 1:6: {block}"
    );
    assert!(block.contains("--track-name 0:Forced"), "{block}");
    assert!(block.contains("--default-track-flag 0:1"), "{block}");
    assert!(block.contains("--forced-display-flag 0:1"), "{block}");
    assert!(joined.contains("--track-order"), "{joined}");
}

#[test]
fn mux_override_beats_the_opus_tracks_source_identity() {
    let p = std::path::Path::new;
    let (v, s, o) = (p("v.webm"), p("C:\\src.mkv"), p("C:\\out.mkv"));
    let (probe, psubs, tids, subs) = mux_fixture();
    // Audio 2 goes to Opus; its mount carries the source language and
    // title, the Muxing page row wins over both.
    let audio = AudioSettings {
        mode: AudioMode::Select,
        tracks: vec![AudioTrack {
            stream_index: 2,
            delay_ms: 0,
        }],
        opus: Default::default(),
    };
    let opus = [OpusMount {
        stream_index: 2,
        path: p("C:\\cache\\a.opus"),
        language: Some("eng"),
        title: Some("Surround"),
    }];
    let mut mux = MuxSettings::default();
    let ov = mux.override_mut(&MuxTarget::Source(2));
    ov.language = Some("jpn".into());
    ov.default_flag = Some(true);
    let args = mkvmerge_mux_args(
        v,
        s,
        o,
        &audio,
        &SubSettings::default(),
        &probe,
        &psubs,
        &tids,
        &subs,
        &opus,
        None,
        &mux,
    )
    .unwrap();
    let joined = args.join(" ");
    assert!(joined.contains("--language 0:jpn"), "{joined}");
    assert!(joined.contains("--default-track-flag 0:1"), "{joined}");
    let i_opus = args.iter().position(|a| a == "C:\\cache\\a.opus").unwrap();
    let block = args[i_opus - 4..i_opus].join(" ");
    assert!(
        !block.contains("eng"),
        "the source language gave way: {block}"
    );
    assert!(block.contains("--track-name 0:Surround"), "{block}");
}

#[test]
fn encoder_tag_xml_holds_the_version_escaped() {
    // mkvtoolnix's own flavor (phase 0 measured): <Tags><Tag><Simple>
    // with <Name>/<String> - the plain Matroska names are rejected.
    let xml = mkvmerge_encoder_tag_xml("SVT-AV1-Essential v4.3.1-fast");
    assert!(xml.contains("<Name>ENCODER</Name>"), "{xml}");
    assert!(
        xml.contains("<String>SVT-AV1-Essential v4.3.1-fast</String>"),
        "{xml}"
    );
    let tricky = mkvmerge_encoder_tag_xml("a & <b>");
    assert!(
        tricky.contains("<String>a &amp; &lt;b&gt;</String>"),
        "{tricky}"
    );
}

#[test]
fn identify_tracks_reads_mkvmerge_json() {
    // Captured shape (mkvmerge v104, --identify -J, real file): a
    // video, a TrueHD audio with name/language and rip statistics
    // tags, and a PGS subtitle. Properties the builder does not need
    // (uids, statistics tags) must not break the parse.
    let json = r#"{
            "container": { "properties": {}, "recognized": true, "supported": true, "type": "Matroska" },
            "file_name": "C:\\movies\\Sample-ORIG.mkv",
            "tracks": [
                { "codec": "HEVC/H.265/MPEG-H", "id": 0,
                  "properties": { "default_track": true, "language": "eng" }, "type": "video" },
                { "codec": "TrueHD", "id": 1,
                  "properties": { "audio_channels": 6, "default_track": true, "forced_track": false,
                    "language": "eng", "language_ietf": "en", "tag_bps": "3912036",
                    "track_name": "Dolby TrueHD 5.1", "uid": 14393756816668309432 },
                  "type": "audio" },
                { "codec": "HDMV PGS", "id": 6,
                  "properties": { "default_track": true, "forced_track": true,
                    "language": "und", "track_name": "" },
                  "type": "subtitles" }
            ]
        }"#;
    let tracks = identify_tracks(json);
    assert_eq!(tracks.len(), 3);
    assert_eq!(tracks[0].kind, "video");
    let audio = &tracks[1];
    assert_eq!(
        (audio.tid, audio.kind.as_str(), audio.codec.as_str()),
        (1, "audio", "TrueHD")
    );
    assert_eq!(audio.language.as_deref(), Some("eng"));
    assert!(audio.default_track && !audio.forced_track);
    assert_eq!(audio.name.as_deref(), Some("Dolby TrueHD 5.1"));
    // An empty track name is no name; "und" is a declared language.
    assert_eq!(tracks[2].name, None);
    assert_eq!(tracks[2].language.as_deref(), Some("und"));
    assert!(tracks[2].forced_track);
    // Unreadable JSON is an empty list (the caller fails the mux then).
    assert!(identify_tracks("not json").is_empty());
    assert!(identify_tracks("{}").is_empty());
}
