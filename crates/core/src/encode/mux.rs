//! The MKV assembly: mkvmerge --identify parsing, the mux plan the Muxing page
//! and the worker share, and the ONE mkvmerge call builder.
use super::settings::{
    AudioMode, AudioSettings, AudioTrack, MuxOverride, MuxSettings, MuxTarget, SubMode,
    SubSettings, SubTrack,
};

/// One finished `.opus` file replacing a chosen source track at mux time.
/// An Opus file carries no language or title of its own, so the source
/// track's identity is carried here and written back onto its mount with
/// `--language` / `--track-name` (mkvmerge mux, phase 0 measured 2026-12-15:
/// mkvmerge computes the per-track statistics tags - BPS and friends -
/// itself, so no ffprobe pass over the file is needed anymore).
#[derive(Debug, Clone, Copy)]
pub struct OpusMount<'a> {
    /// The SOURCE ffprobe stream index this file replaces.
    pub stream_index: u32,
    pub path: &'a std::path::Path,
    /// ISO language tag from the source track ("fre", "eng"...).
    pub language: Option<&'a str>,
    /// Track title from the source.
    pub title: Option<&'a str>,
}

/// One track mkvmerge sees in a file it is about to multiplex, parsed
/// from `mkvmerge --ui-language en --identify -J` (measured with the
/// bundled v104). Language / default / forced / name live in each
/// track's `properties`; Matroska cover art is reported as an
/// **attachment**, never as a track - so the audio (and subtitle)
/// tracks pair 1:1, in container order, with the probe's ffprobe list
/// on every file tested (the rip with three `attached_pic` streams is
/// exactly where an index-by-position shortcut would have broken).
#[derive(Debug, Clone, PartialEq)]
pub struct MkvTrack {
    /// mkvmerge's track ID within its file (the `<FileID>:<TID>` part).
    pub tid: u32,
    /// `"video"` / `"audio"` / `"subtitles"` / `"buttons"`.
    pub kind: String,
    /// mkvmerge's codec label ("TrueHD", "HDMV PGS"...).
    pub codec: String,
    /// ISO 639-2/3 tag ("eng"), `None` when the track declares nothing.
    pub language: Option<String>,
    pub default_track: bool,
    pub forced_track: bool,
    /// Track name ("Dolby TrueHD 5.1"), `None` when empty.
    pub name: Option<String>,
}

#[derive(serde::Deserialize)]
struct RawIdentFile {
    #[serde(default)]
    tracks: Vec<RawIdentTrack>,
}

#[derive(serde::Deserialize)]
struct RawIdentTrack {
    #[serde(default)]
    id: u32,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    codec: String,
    #[serde(default)]
    properties: RawIdentProps,
}

#[derive(serde::Deserialize, Default)]
struct RawIdentProps {
    #[serde(default)]
    language: Option<String>,
    #[serde(rename = "default_track", default)]
    default_track: bool,
    #[serde(rename = "forced_track", default)]
    forced_track: bool,
    #[serde(rename = "track_name", default)]
    track_name: Option<String>,
}

/// Parses the `--identify -J` JSON of one input file into its tracks.
/// Unreadable JSON yields an empty list - the caller must treat that as
/// "mkvmerge cannot see this file" and fail the mux loudly, never mux a
/// guessed track set.
pub fn identify_tracks(json: &str) -> Vec<MkvTrack> {
    let parsed: RawIdentFile = match serde_json::from_str(json) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    parsed
        .tracks
        .into_iter()
        .map(|t| MkvTrack {
            tid: t.id,
            kind: t.kind,
            codec: t.codec,
            language: t.properties.language.filter(|l| !l.is_empty()),
            default_track: t.properties.default_track,
            forced_track: t.properties.forced_track,
            name: t.properties.track_name.filter(|n| !n.is_empty()),
        })
        .collect()
}

/// mkvtoolnix's own tag XML flavor - measured with the bundled v104:
/// the plain Matroska-spec names (`<Target>`, `<SimpleTag>`, and any
/// `xmlns` attribute) are **rejected**, it wants `<Tag>` elements with
/// `<Simple>` children holding `<Name>`/`<String>`. One ENCODER tag:
/// `-T` drops the encoder's whole tag block (including the private
/// ENCODER_SETTINGS command line, the item 32 privacy fix), and this
/// writes the version-only line back.
pub fn mkvmerge_encoder_tag_xml(encoder: &str) -> String {
    let esc = encoder
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Tags>\n  <Tag>\n    <Simple>\n      <Name>ENCODER</Name>\n      <String>{esc}</String>\n    </Simple>\n  </Tag>\n</Tags>\n"
    )
}

/// Builds the `mkvmerge` call that writes the final MKV (the 0.5.0 mux
/// migration): file 0 is the freshly encoded video, file 1 the source
/// with the kept audio/subtitles, then one input per finished Opus
/// track. Facts measured with the bundled mkvmerge v104 (phase 0):
///
/// - `mov_text` (the MP4 subtitle whose refusal cost a 6 h encode its
///   mux, item 26) is read and written as text subtitles **natively** -
///   no ffmpeg pre-conversion anywhere;
/// - the **Dolby Vision configuration record** mkvmerge synthesizes
///   from the encoder's RPU survives a multi-input call (the separate
///   DV remux step of item 31 folds into this one invocation);
/// - `-T --no-global-tags` strips `ENCODER_SETTINGS` (privacy, item
///   32), and the version-only ENCODER tag comes back through
///   `tags_xml` ([`mkvmerge_encoder_tag_xml`]);
/// - mkvmerge computes the per-track statistics tags (BPS, DURATION,
///   NUMBER_OF_FRAMES, NUMBER_OF_BYTES) itself - MediaInfo shows every
///   track's bitrate, so the ffprobe OpusStats pass of item 44 is gone.
///
/// What kind of track a [`MuxOut`] entry is (drives the Muxing page's
/// rows and the per-file split of `--audio-tracks`/`--subtitle-tracks`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MuxKind {
    Video,
    Audio,
    Subtitle,
}

/// One track as it really lands in the output. `reference` is the
/// mkvmerge `FileID:TID` (0 = the encoded video, 1 = the source, 2.. =
/// the Opus and external-subtitle mounts); `target` names the track for
/// the Muxing page's per-track choices - `None` only when the probe
/// failed during an `All`-mode copy, where a track is still copied but
/// no choice can reference it.
#[derive(Debug, Clone, PartialEq)]
pub struct MuxOut {
    pub target: Option<MuxTarget>,
    pub kind: MuxKind,
    pub reference: String,
    pub delay_ms: i32,
}

/// The output track list - video, then audio in source order with the
/// Opus replacements in place, then the kept source subtitles, then the
/// external files in list order - computed once so the Muxing page and
/// the worker's mux can never disagree. `Err` names the first track that
/// cannot be mapped (the mux's refusal-over-guessing rule).
pub fn mux_plan(
    audio: &AudioSettings,
    subs: &SubSettings,
    probe_audio: &[crate::probe::Track],
    probe_subs: &[crate::probe::Track],
    mkv_audio_tids: &[u32],
    mkv_sub_tids: &[u32],
    opus: &[OpusMount<'_>],
) -> Result<Vec<MuxOut>, String> {
    let mut out = vec![MuxOut {
        target: Some(MuxTarget::Video),
        kind: MuxKind::Video,
        reference: "0:0".to_string(),
        delay_ms: 0,
    }];
    // Chosen tracks in container order (same rule the old ffmpeg mux used).
    let mut selected: Vec<&AudioTrack> = match audio.mode {
        AudioMode::Select => audio.tracks.iter().collect(),
        _ => Vec::new(),
    };
    selected.sort_by_key(|t| t.stream_index);
    // The Opus mounts and the external subtitle files are the inputs
    // after the source; their file ids are assigned in list order.
    let mut next_file = 2u32;
    match audio.mode {
        AudioMode::All => {
            // The positional pairing with the probe names each copied
            // track for the Muxing page; without a probe the track is
            // still copied, it simply cannot be referenced.
            for (i, tid) in mkv_audio_tids.iter().enumerate() {
                out.push(MuxOut {
                    target: probe_audio.get(i).map(|p| MuxTarget::Source(p.index)),
                    kind: MuxKind::Audio,
                    reference: format!("1:{tid}"),
                    delay_ms: 0,
                });
            }
        }
        AudioMode::None => {}
        AudioMode::Select => {
            // The pairing is positional (both lists are container
            // order): if the two tools disagree on the track count,
            // every later position could be wrong - fail loudly.
            if probe_audio.len() != mkv_audio_tids.len() {
                return Err(format!(
                    "the probe sees {} audio track(s), mkvmerge sees {} - cannot map them safely",
                    probe_audio.len(),
                    mkv_audio_tids.len()
                ));
            }
            for t in &selected {
                match opus.iter().find(|m| m.stream_index == t.stream_index) {
                    Some(_) => {
                        let file = next_file;
                        next_file += 1;
                        out.push(MuxOut {
                            target: Some(MuxTarget::Source(t.stream_index)),
                            kind: MuxKind::Audio,
                            reference: format!("{file}:0"),
                            delay_ms: t.delay_ms,
                        });
                    }
                    None => {
                        let tid = probe_audio
                            .iter()
                            .position(|p| p.index == t.stream_index)
                            .and_then(|i| mkv_audio_tids.get(i))
                            .copied();
                        match tid {
                            Some(tid) => out.push(MuxOut {
                                target: Some(MuxTarget::Source(t.stream_index)),
                                kind: MuxKind::Audio,
                                reference: format!("1:{tid}"),
                                delay_ms: t.delay_ms,
                            }),
                            None => {
                                return Err(format!(
                                    "chosen audio track {} is not in the source",
                                    t.stream_index
                                ))
                            }
                        }
                    }
                }
            }
        }
    }
    // The subtitles follow the exact same rules (the Subtitles page).
    match subs.mode {
        SubMode::All => {
            for (i, tid) in mkv_sub_tids.iter().enumerate() {
                out.push(MuxOut {
                    target: probe_subs.get(i).map(|p| MuxTarget::Source(p.index)),
                    kind: MuxKind::Subtitle,
                    reference: format!("1:{tid}"),
                    delay_ms: 0,
                });
            }
        }
        SubMode::None => {}
        SubMode::Select => {
            let mut sel: Vec<&SubTrack> = subs.tracks.iter().collect();
            sel.sort_by_key(|t| t.stream_index);
            // The same positional pairing as the audio: ffprobe index ->
            // mkvmerge TID, refusal over guessing.
            if probe_subs.len() != mkv_sub_tids.len() {
                return Err(format!(
                    "the probe sees {} subtitle track(s), mkvmerge sees {} - cannot map them safely",
                    probe_subs.len(),
                    mkv_sub_tids.len()
                ));
            }
            for t in &sel {
                let tid = probe_subs
                    .iter()
                    .position(|p| p.index == t.stream_index)
                    .and_then(|i| mkv_sub_tids.get(i))
                    .copied();
                match tid {
                    Some(tid) => out.push(MuxOut {
                        target: Some(MuxTarget::Source(t.stream_index)),
                        kind: MuxKind::Subtitle,
                        reference: format!("1:{tid}"),
                        delay_ms: t.delay_ms,
                    }),
                    None => {
                        return Err(format!(
                            "chosen subtitle track {} is not in the source",
                            t.stream_index
                        ))
                    }
                }
            }
        }
    }
    for f in &subs.external {
        let file = next_file;
        next_file += 1;
        out.push(MuxOut {
            target: Some(MuxTarget::External(f.path.clone())),
            kind: MuxKind::Subtitle,
            reference: format!("{file}:0"),
            delay_ms: f.delay_ms,
        });
    }
    Ok(out)
}

/// The plan in the real output order: the `order` entries first (only
/// the ones actually present, each at most once), everything else after
/// them in the plan's own order. Stale targets of another movie simply
/// drop out - the page rewrites the whole list on every move.
pub fn order_mux_out<'a>(plan: &'a [MuxOut], order: &[MuxTarget]) -> Vec<&'a MuxOut> {
    let mut taken = vec![false; plan.len()];
    let mut out: Vec<&MuxOut> = Vec::with_capacity(plan.len());
    for want in order {
        if let Some(i) = plan
            .iter()
            .enumerate()
            .find(|(i, e)| !taken[*i] && e.target.as_ref() == Some(want))
            .map(|(i, _)| i)
        {
            taken[i] = true;
            out.push(&plan[i]);
        }
    }
    for (i, e) in plan.iter().enumerate() {
        if !taken[i] {
            out.push(e);
        }
    }
    out
}

/// The source-file TIDs of the plan's entries of one kind (the
/// `--audio-tracks` / `--subtitle-tracks` lists).
fn source_tids(plan: &[MuxOut], kind: MuxKind) -> Vec<u32> {
    plan.iter()
        .filter(|e| e.kind == kind)
        .filter_map(|e| e.reference.strip_prefix("1:")?.parse().ok())
        .collect()
}

/// The Default/Forced checkboxes of one Muxing row (mkvmerge takes an
/// explicit 1/0; absent choices write nothing, and mkvmerge keeps the
/// source's own value for copied tracks).
fn default_forced_args(ov: Option<&MuxOverride>, tid: &str) -> Vec<String> {
    let Some(ov) = ov else {
        return Vec::new();
    };
    let mut a = Vec::new();
    if let Some(d) = ov.default_flag {
        a.extend([
            "--default-track-flag".to_string(),
            format!("{tid}:{}", d as u8),
        ]);
    }
    if let Some(f) = ov.forced_flag {
        a.extend([
            "--forced-display-flag".to_string(),
            format!("{tid}:{}", f as u8),
        ]);
    }
    a
}

/// All four track options of one Muxing row, scoped to the input file
/// they are written before. Empty strings count as "leave it".
fn track_flag_args(ov: Option<&MuxOverride>, tid: &str) -> Vec<String> {
    let Some(ov) = ov else {
        return Vec::new();
    };
    let mut a = default_forced_args(Some(ov), tid);
    if let Some(n) = ov.name.as_deref().filter(|s| !s.is_empty()) {
        a.extend(["--track-name".to_string(), format!("{tid}:{n}")]);
    }
    if let Some(l) = ov.language.as_deref().filter(|s| !s.is_empty()) {
        a.extend(["--language".to_string(), format!("{tid}:{l}")]);
    }
    a
}

/// The source never contributes a video track (`-D`; its cover art
/// stays as attachments and lands in the output like StaxRip's does).
/// `AudioMode::All` copies all its audio (the mkvmerge default),
/// `None` passes `-A`, and `Select` lists the chosen tracks' TIDs:
/// mapped from the ffprobe stream index by pairing the probe's audio
/// list with `mkv_audio_tids`, both in container order - a position
/// mismatch is refused, never guessed. The subtitles follow the exact
/// same rule (`SubSettings`, the Subtitles page; `-S` /
/// `--subtitle-tracks`); `external` files are added as their own inputs
/// after the Opus mounts, in list order. A per-track delay is
/// `--sync <TID>:<ms>` (positive = plays later, measured to land
/// verbatim in the track's timestamps). Everything the Muxing page
/// offers comes from `mux`: `keep_chapters` false passes
/// `--no-chapters`, `order` drives `--track-order` (default video →
/// audio → subtitles, so a replaced Opus track keeps its slot), and
/// `overrides` write `--default-track-flag`, `--forced-display-flag`,
/// `--track-name` and `--language` per track. `Err` names the first
/// unselectable track - a wrong choice beats a silent one, and the
/// worker's video-only fallback (item 28) keeps the encode.
#[allow(clippy::too_many_arguments)] // one parameter per mux input kind (audio, subs, Opus, tags)
pub fn mkvmerge_mux_args(
    video: &std::path::Path,
    source: &std::path::Path,
    output: &std::path::Path,
    audio: &AudioSettings,
    subs: &SubSettings,
    probe_audio: &[crate::probe::Track],
    probe_subs: &[crate::probe::Track],
    mkv_audio_tids: &[u32],
    mkv_sub_tids: &[u32],
    opus: &[OpusMount<'_>],
    tags_xml: Option<&std::path::Path>,
    mux: &MuxSettings,
) -> Result<Vec<String>, String> {
    let plan = mux_plan(
        audio,
        subs,
        probe_audio,
        probe_subs,
        mkv_audio_tids,
        mkv_sub_tids,
        opus,
    )?;
    // Source TIDs still coming from the source file, derived from the
    // plan (Select listed only the ones that survived the pairing).
    let kept_source = source_tids(&plan, MuxKind::Audio);
    let kept_subs = source_tids(&plan, MuxKind::Subtitle);

    let mut args = vec![
        "--ui-language".to_string(),
        "en".to_string(),
        "-o".to_string(),
        output.display().to_string(),
    ];
    // File 0, the encoded video: `-T` drops its stream tags, which is
    // where the encoder's private command line lives (item 32); the
    // version-only ENCODER tag is written back from the XML. The
    // Muxing page's video row edits land here (TID 0 of this file).
    args.extend(["-T".to_string(), "--no-global-tags".to_string()]);
    if let Some(xml) = tags_xml {
        args.extend(["--tags".to_string(), format!("0:{}", xml.display())]);
    }
    args.extend(track_flag_args(mux.override_for(&MuxTarget::Video), "0"));
    args.push(video.display().to_string());

    // File 1, the source: no video track, no rip tags (mkvmerge writes
    // fresh statistics), chapters per the Muxing page.
    let mut src = vec![
        "-D".to_string(),
        "-T".to_string(),
        "--no-global-tags".to_string(),
    ];
    if !mux.keep_chapters {
        src.push("--no-chapters".to_string());
    }
    if audio.mode == AudioMode::None {
        src.push("-A".to_string());
    } else if audio.mode == AudioMode::Select {
        if kept_source.is_empty() {
            src.push("-A".to_string());
        } else {
            let list: Vec<String> = kept_source.iter().map(|t| t.to_string()).collect();
            src.extend(["--audio-tracks".to_string(), list.join(",")]);
        }
    }
    // The subtitles follow the same exclusion rule (the Subtitles page).
    match subs.mode {
        SubMode::None => src.push("-S".to_string()),
        SubMode::Select => {
            if kept_subs.is_empty() {
                src.push("-S".to_string());
            } else {
                let list: Vec<String> = kept_subs.iter().map(|t| t.to_string()).collect();
                src.extend(["--subtitle-tracks".to_string(), list.join(",")]);
            }
        }
        SubMode::All => {}
    }
    // Delays and Muxing flags of every track still coming from the
    // source (the Opus mounts' and external files' own options are
    // written at their inputs).
    for e in &plan {
        let Some(tid) = e.reference.strip_prefix("1:") else {
            continue;
        };
        if e.delay_ms != 0 {
            src.extend(["--sync".to_string(), format!("{tid}:{}", e.delay_ms)]);
        }
        if let Some(t) = &e.target {
            src.extend(track_flag_args(mux.override_for(t), tid));
        }
    }
    args.extend(src);
    args.push(source.display().to_string());

    // Files 2.., the finished Opus tracks: an .opus file carries no
    // language or title, so the source track's identity is written here
    // (its options are scoped to the mount that follows them) - a
    // Muxing page choice wins over that identity.
    for e in &plan {
        if e.kind != MuxKind::Audio || e.reference.starts_with("1:") {
            continue; // video and source audio were written above
        }
        let Some(MuxTarget::Source(idx)) = e.target.clone() else {
            continue;
        };
        let Some(m) = opus.iter().find(|om| om.stream_index == idx) else {
            continue;
        };
        let ov = mux.override_for(&MuxTarget::Source(idx));
        let language = ov
            .and_then(|o| o.language.as_deref())
            .filter(|s| !s.is_empty())
            .or(m.language);
        let title = ov
            .and_then(|o| o.name.as_deref())
            .filter(|s| !s.is_empty())
            .or(m.title);
        if let Some(lang) = language {
            args.extend(["--language".to_string(), format!("0:{lang}")]);
        }
        if let Some(title) = title {
            args.extend(["--track-name".to_string(), format!("0:{title}")]);
        }
        if e.delay_ms != 0 {
            args.extend(["--sync".to_string(), format!("0:{}", e.delay_ms)]);
        }
        // The language and the name were written above with the
        // fallbacks; here only the two flag checkboxes come along.
        args.extend(default_forced_args(ov, "0"));
        args.push(m.path.display().to_string());
    }

    // The external subtitle files after the Opus mounts: mkvmerge reads
    // every subtitle format itself (text formats are converted by
    // mkvtoolnix, `.sup`/VobSub pass as image subtitles) - no ffmpeg
    // anywhere. Options written before a path are scoped to that input.
    for e in &plan {
        if e.kind != MuxKind::Subtitle || e.reference.starts_with("1:") {
            continue; // source subtitles went with the source file
        }
        let Some(MuxTarget::External(path)) = &e.target else {
            continue;
        };
        let Some(f) = subs.external.iter().find(|f| &f.path == path) else {
            continue;
        };
        if e.delay_ms != 0 {
            args.extend(["--sync".to_string(), format!("0:{}", f.delay_ms)]);
        }
        args.extend(track_flag_args(
            e.target.as_ref().and_then(|t| mux.override_for(t)),
            "0",
        ));
        args.push(f.path.display().to_string());
    }

    // Output order: the video keeps its slot first (players and tools
    // assume it is there - the Muxing page's arrows only move audio and
    // subtitles), then the page's moves, then everything else in the
    // plan's default order.
    let mut order: Vec<String> = vec![plan[0].reference.clone()];
    order.extend(
        order_mux_out(&plan[1..], &mux.order)
            .into_iter()
            .map(|e| e.reference.clone()),
    );
    args.extend(["--track-order".to_string(), order.join(",")]);
    Ok(args)
}
