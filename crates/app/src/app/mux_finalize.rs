//! The tail of every encode: what happens to the finished video.
//!
//! Moved whole out of `spawn_worker` in the 0.7 review - the logic and
//! every log line are the worker's own, this file only holds it where a
//! ~1 700-line function could no longer be read. Two paths:
//!
//! - **MKV**: ONE mkvmerge call copies video + audio + subtitles into the
//!   final file (and carries the Dolby Vision container record). A mux
//!   failure is NOT an encode failure: the finished video is kept under a
//!   clear name and the job reports done-with-warning (item 28).
//! - **WebM**: the encoder wrote the final file itself; the
//!   `ENCODER_SETTINGS` tag (privacy: it holds the command line) is
//!   stripped by a copy remux.
//!
//! `mux_and_finalize` returns the kept-video path when (and only when)
//! the mux failed and the file was saved as video-only.

use std::io::Read;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex};

use crossbeam_channel::Sender;

use eframe::egui;
use essencoder_core::encode::{DynamicHdr, EncodeSettings};
use essencoder_core::probe::VideoInfo;

use super::audio_pass::{self, AudioSlot, OpusTrack};
use super::encode_worker::JobLog;
use super::page_paths::dyn_meta_temp_path;
use super::prep::{note_command, run_prep_tool, Prep};
use super::WorkerEvent;

/// Everything the tail needs, borrowed from the worker's scope. The
/// field names match the worker's locals so the moved code reads the
/// same on both sides.
pub(crate) struct MuxPass<'a> {
    pub send: &'a (dyn Fn(WorkerEvent) + Send + Sync),
    pub log: Arc<JobLog>,
    pub tx: Sender<WorkerEvent>,
    pub ctx: egui::Context,
    pub cancel: &'a essencoder_runner::Cancel,
    pub pid_slot: &'a Mutex<Vec<u32>>,
    pub prep: &'a Prep<'a>,
    pub settings: &'a EncodeSettings,
    pub source: PathBuf,
    pub output: PathBuf,
    pub encode_out: PathBuf,
    pub ffprobe: Option<PathBuf>,
    pub video: &'a Option<VideoInfo>,
    pub dyn_hdr: &'a DynamicHdr,
    pub dyn_temps: &'a mut Vec<PathBuf>,
    pub audio_rx: &'a Option<std::sync::mpsc::Receiver<Result<Vec<OpusTrack>, String>>>,
    pub audio_slot: Option<Arc<AudioSlot>>,
    pub ok: bool,
    pub mux_target: Option<PathBuf>,
    pub why: &'a mut String,
    pub audio_why: &'a mut Option<String>,
}

pub(crate) fn mux_and_finalize(pass: MuxPass<'_>) -> Option<PathBuf> {
    let MuxPass {
        send,
        log,
        tx,
        ctx,
        cancel,
        pid_slot,
        prep,
        settings,
        source,
        output,
        encode_out,
        ffprobe,
        video,
        dyn_hdr,
        dyn_temps,
        audio_rx,
        audio_slot,
        ok,
        mux_target,
        why,
        audio_why,
    } = pass;
    // Second step for the MKV container: copy-mux the temporary WebM
    // together with the source's audio/subtitle tracks: ONE mkvmerge
    // call copies them in (nothing is re-encoded). TrueHD,
    // DTS/DTS-HD, E-AC-3 and PGS are invalid in WebM but fine in
    // Matroska.
    // A MUX FAILURE IS NOT AN ENCODE FAILURE (the Avengers job: 6 h of
    // video marked failed over a subtitle codec): the finished video
    // is kept under a clear name, the partial MKV garbage is deleted,
    // and the job reports done-with-warning instead of failed.
    let mut kept_video: Option<PathBuf> = None;
    if let Some(final_out) = &mux_target {
        if ok && !cancel.is_cancelled() {
            let mut mux_warning: Option<String> = None;
            // The finished Opus files, waiting for the pass if it is
            // still cooking (the last track of a long film can still
            // be encoding when the video finishes). An audio failure
            // never loses the encode: the mux falls back to copying
            // the source tracks and the job carries a warning.
            let audio_ready: Vec<OpusTrack> = {
                let mut waited = false;
                let wait_and_log = |waited: &mut bool| {
                    if !*waited {
                        send(WorkerEvent::EncodeLine(
                            "mux: waiting for the audio encode to finish...".to_string(),
                        ));
                        *waited = true;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(250));
                };
                let mut result: Option<Result<Vec<OpusTrack>, String>> = None;
                if let Some(rx) = &audio_rx {
                    loop {
                        match rx.try_recv() {
                            Ok(r) => {
                                result = Some(r);
                                break;
                            }
                            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                result = Some(Err("the audio encode thread died".to_string()));
                                break;
                            }
                            Err(std::sync::mpsc::TryRecvError::Empty) => wait_and_log(&mut waited),
                        }
                    }
                } else if let Some(slot) = &audio_slot {
                    // Joined page pass: its thread writes the result.
                    loop {
                        let taken = slot.result.lock().unwrap().clone();
                        if let Some(r) = taken {
                            result = Some(r);
                            break;
                        }
                        wait_and_log(&mut waited);
                    }
                }
                match result {
                    Some(Ok(tracks)) => {
                        if !tracks.is_empty() {
                            let msg = format!("audio: {} track(s) ready for the mux", tracks.len());
                            log.line(&msg);
                            send(WorkerEvent::EncodeLine(msg));
                        }
                        tracks
                    }
                    Some(Err(why)) => {
                        let msg = format!("audio fell back to copies: {why}");
                        log.line(&msg);
                        send(WorkerEvent::EncodeLine(msg));
                        *audio_why = Some(format!("{why} - the source tracks are muxed as copies"));
                        Vec::new()
                    }
                    None => Vec::new(),
                }
            };
            // The final MKV mux (the 0.5.0 migration): ONE mkvmerge
            // call writes video + audio + subtitles. It also makes the
            // container carry the **Dolby Vision configuration record**
            // from the RPU the encoder embedded - measured to survive
            // a multi-input call, so the separate DV remux step of
            // item 31 folds into this one - it reads every subtitle
            // format mkvtoolnix supports (the mov_text rescue of item
            // 26 became a native mkvmerge feature), and it writes the
            // per-track statistics tags itself (the ffprobe OpusStats
            // pass of item 44 is gone). ffmpeg keeps the Opus chain,
            // cropdetect and the Annex-B extractions - it is simply
            // no longer the muxer, so an MKV job needs mkvmerge.
            let mkvmerge = essencoder_tools::paths::tools_dir()
                .join("mkvmerge")
                .join("mkvmerge.exe");
            if !mkvmerge.is_file() {
                mux_warning = Some(
                    "mkvmerge not found for the MKV mux step (install it on the Tools page)"
                        .to_string(),
                );
            }
            // mkvmerge numbers tracks **per input**, and cover art
            // sits in its attachments list rather than among tracks:
            // the Audio page's ffprobe stream indexes pair with these
            // track ids by position (pure `mkvmerge_mux_args` refuses
            // to guess when the two tools disagree).
            let mut mkv_audio_tids: Vec<u32> = Vec::new();
            let mut mkv_sub_tids: Vec<u32> = Vec::new();
            if mux_warning.is_none() {
                let mut id_cmd = Command::new(&mkvmerge);
                id_cmd
                    .args(["--ui-language", "en", "--identify", "-J"])
                    .arg(&source);
                match run_prep_tool(&mut id_cmd, "mux: source track scan", prep) {
                    Ok(Some(out)) if out.status.success() => {
                        let tracks = essencoder_core::encode::identify_tracks(
                            &String::from_utf8_lossy(&out.stdout),
                        );
                        mkv_audio_tids = tracks
                            .iter()
                            .filter(|t| t.kind == "audio")
                            .map(|t| t.tid)
                            .collect();
                        mkv_sub_tids = tracks
                            .iter()
                            .filter(|t| t.kind == "subtitles")
                            .map(|t| t.tid)
                            .collect();
                        if tracks.is_empty() {
                            let msg =
                                "the MKV mux: mkvmerge listed no track in the source".to_string();
                            log.line(&msg);
                            send(WorkerEvent::EncodeLine(msg));
                            mux_warning =
                                Some("mkvmerge could not read the source tracks".to_string());
                        }
                    }
                    Ok(Some(out)) => {
                        let tail = String::from_utf8_lossy(&out.stderr);
                        let msg = format!(
                            "the MKV mux: mkvmerge --identify exited with {}: {}",
                            out.status,
                            tail.trim()
                        );
                        log.line(&msg);
                        send(WorkerEvent::EncodeLine(msg));
                        mux_warning = Some("the source track scan failed".to_string());
                    }
                    // Cancelled inside the scan: the safety net below
                    // keeps the finished file.
                    Ok(None) => {
                        mux_warning = Some("cancelled during the source track scan".into());
                    }
                    Err(err) => {
                        let msg = format!("could not start mkvmerge --identify ({err})");
                        log.line(&msg);
                        send(WorkerEvent::EncodeLine(msg));
                        mux_warning = Some(format!("the source track scan failed: {err}"));
                    }
                }
            }
            // The encoder version (its own ENCODER stream tag on the
            // temp file) comes back through the tags XML: `-T` drops
            // the encoder's whole tag block, which is exactly what
            // removes the private command line (the item 32 privacy
            // fix, measured to work together with `--tags`). A missing
            // XML only costs the version line, never the mux.
            let tags_xml: Option<PathBuf> = if mux_warning.is_none() {
                ffprobe.as_ref().and_then(|fp| {
                    let mut tag_cmd = Command::new(fp);
                    tag_cmd
                        .args([
                            "-v",
                            "error",
                            "-select_streams",
                            "v:0",
                            "-show_entries",
                            "stream_tags=ENCODER",
                            "-of",
                            "default=nw=1:nk=1",
                        ])
                        .arg(&encode_out);
                    let version = essencoder_runner::run_capture(&mut tag_cmd)
                        .ok()
                        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
                        .filter(|s| !s.is_empty())?;
                    let path = dyn_meta_temp_path(&encode_out, "essencoder-tags.xml");
                    if std::fs::write(
                        &path,
                        essencoder_core::encode::mkvmerge_encoder_tag_xml(&version),
                    )
                    .is_ok()
                    {
                        dyn_temps.push(path.clone());
                        Some(path)
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            let mut mux_built: Option<Vec<String>> = None;
            if mux_warning.is_none() {
                let probe_audio: Vec<essencoder_core::probe::Track> = video
                    .as_ref()
                    .map(|info| info.audio.clone())
                    .unwrap_or_default();
                let probe_subs: Vec<essencoder_core::probe::Track> = video
                    .as_ref()
                    .map(|info| info.subtitles.clone())
                    .unwrap_or_default();
                // An external subtitle file that vanished since it was
                // added (moved, cleaned up) is skipped with a log line:
                // a subtitle must never cost the movie, like the audio
                // fallbacks (items 28 and 42). mkvmerge would otherwise
                // refuse the whole call over one missing input.
                let mut subs = settings.subs.clone();
                let mut dropped_subs = 0;
                subs.external.retain(|f| {
                    let ok = f.path.is_file();
                    if !ok {
                        dropped_subs += 1;
                        log.line(&format!(
                            "mux: subtitle file not found, skipped: {}",
                            f.path.display()
                        ));
                    }
                    ok
                });
                if dropped_subs > 0 {
                    send(WorkerEvent::EncodeLine(format!(
                        "mux: {dropped_subs} subtitle file(s) not found, skipped"
                    )));
                }
                let mounts = audio_pass::opus_mounts(&settings.audio, video.as_ref(), &audio_ready);
                if !mounts.is_empty() {
                    send(WorkerEvent::EncodeLine(format!(
                        "mux: {} track(s) mounted from the finished Opus files",
                        mounts.len()
                    )));
                }
                // Chapters per the Muxing page (kept unless the user
                // turns them off).
                match essencoder_core::encode::mkvmerge_mux_args(
                    &encode_out,
                    &source,
                    final_out,
                    &settings.audio,
                    &subs,
                    &probe_audio,
                    &probe_subs,
                    &mkv_audio_tids,
                    &mkv_sub_tids,
                    &mounts,
                    tags_xml.as_deref(),
                    &settings.mux,
                ) {
                    Err(w) => {
                        let msg = format!("the MKV mux refused: {w}");
                        log.line(&msg);
                        send(WorkerEvent::EncodeLine(msg));
                        mux_warning = Some(w);
                    }
                    Ok(args) => {
                        if dyn_hdr.rpu.is_some() {
                            let msg = "mux: writing the container record with mkvmerge \
                                     (Dolby Vision)..."
                                .to_string();
                            log.line(&msg);
                            send(WorkerEvent::EncodeLine(msg));
                        }
                        send(WorkerEvent::EncodeLine(format!(
                            "muxing audio/subtitle tracks... mkvmerge {}",
                            args.join(" ")
                        )));
                        mux_built = Some(args);
                    }
                }
            }
            if let Some(args) = &mux_built {
                let mut mux_cmd = Command::new(&mkvmerge);
                mux_cmd.args(args);
                note_command(&send, "mux", &mux_cmd);
                match essencoder_runner::StreamedChild::spawn(&mut mux_cmd) {
                    Ok(mut mc) => {
                        super::prep::register_child(pid_slot, cancel, mc.pid());
                        if let Some(stdout) = mc.take_stdout() {
                            std::thread::spawn(move || {
                                let mut sink = Vec::new();
                                let _ = stdout.take(1024 * 1024).read_to_end(&mut sink);
                            });
                        }
                        if let Some(merr) = mc.take_stderr() {
                            let logm = log.clone();
                            let txm = tx.clone();
                            let ctxm = ctx.clone();
                            std::thread::spawn(move || {
                                essencoder_core::lineio::for_each_line(merr, |line| {
                                    let trimmed = line.trim();
                                    if !trimmed.is_empty() {
                                        logm.line(&format!("mkvmerge: {trimmed}"));
                                        txm.send(WorkerEvent::EncodeLine(format!(
                                            "mkvmerge: {trimmed}"
                                        )))
                                        .ok();
                                        ctxm.request_repaint();
                                    }
                                });
                            });
                        }
                        let mstatus = mc.wait();
                        pid_slot.lock().unwrap().clear();
                        // Readable exit code, not the Debug struct:
                        // this line lands in the user's job log.
                        log.line(&format!(
                            "mux exited: {}",
                            match &mstatus {
                                Ok(s) => s.to_string(),
                                Err(err) => err.to_string(),
                            }
                        ));
                        match mstatus {
                            Ok(s) if s.success() => {
                                let _ = std::fs::remove_file(&encode_out);
                                if dyn_hdr.rpu.is_some() {
                                    log.line("mkvmerge: Dolby Vision record written");
                                }
                            }
                            Ok(s) => {
                                mux_warning = Some(format!("mkvmerge exited with {s}"));
                            }
                            Err(err) => {
                                mux_warning = Some(format!("{err}"));
                            }
                        }
                    }
                    Err(err) => {
                        mux_warning = Some(format!("could not start mkvmerge: {err}"));
                    }
                }
            }
            if let Some(w) = mux_warning {
                // Keep the finished video: drop the partial MKV the
                // failed muxer left (292 bytes of header on the real
                // case) and rename the complete WebM to a clear name.
                let _ = std::fs::remove_file(final_out);
                // A failed mkvmerge never produced the MKV (it writes
                // its own temp and renames only at the end), so the
                // kept file is always the encoder's WebM.
                let kept = final_out.with_extension("video-only.webm");
                let kept = if std::fs::rename(&encode_out, &kept).is_ok() {
                    kept
                } else {
                    // Same-volume rename cannot really fail, but never
                    // lose the file over it: keep the temp path.
                    encode_out.clone()
                };
                *why = format!(
                    "mux failed ({w}) - the finished video is kept at {} (video \
                         only); fix the cause above and start the job again",
                    kept.display()
                );
                log.line(why);
                send(WorkerEvent::EncodeLine(
                    "mux failed: the video is NOT lost - kept, see the log".to_string(),
                ));
                kept_video = Some(kept);
            }
        } else {
            // Failed or cancelled: the temporary WebM is never
            // muxed, so drop it (a cancelled encoder still exits
            // with an error code, hence no `ok` check here).
            let _ = std::fs::remove_file(&encode_out);
        }
    }
    // WebM output: the encoder wrote the final file itself, and that
    // file carries ENCODER_SETTINGS - the full command line with
    // temp/cache paths and the user's name (the MKV mux deletes the
    // tag; there is no encoder option to not write it, verified
    // against --full-help). Same privacy strip as a copy remux here,
    // cancellable and never able to fail the finished encode.
    if ok && mux_target.is_none() && !cancel.is_cancelled() {
        let ffmpeg = ffprobe
            .as_ref()
            .map(|p| p.with_file_name("ffmpeg.exe"))
            .or_else(|| {
                Some(
                    essencoder_tools::paths::tools_dir()
                        .join("ffmpeg")
                        .join("bin")
                        .join("ffmpeg.exe"),
                )
            })
            .filter(|p| p.is_file());
        match ffmpeg {
            None => {
                log.line(
                    "privacy strip skipped: ffmpeg not found, the WebM keeps its \
                         encoder-settings tag",
                );
            }
            Some(exe) => {
                let stripped = output.with_extension("webm.strip-temp.webm");
                let _ = std::fs::remove_file(&stripped);
                let args = vec![
                    "-hide_banner".to_string(),
                    "-loglevel".to_string(),
                    "error".to_string(),
                    "-y".to_string(),
                    "-i".to_string(),
                    output.display().to_string(),
                    "-map".to_string(),
                    "0".to_string(),
                    "-c".to_string(),
                    "copy".to_string(),
                    "-metadata:s:v:0".to_string(),
                    "ENCODER_SETTINGS=".to_string(),
                    stripped.display().to_string(),
                ];
                match run_prep_tool(Command::new(&exe).args(&args), "privacy strip (WebM)", prep) {
                    Ok(Some(st)) if st.status.success() => {
                        // std rename replaces the destination on Windows.
                        if std::fs::rename(&stripped, &output).is_ok() {
                            log.line(
                                "encoder-settings tag removed from the output (it held \
                                     the command line with local paths)",
                            );
                        } else {
                            let _ = std::fs::remove_file(&stripped);
                            log.line(
                                "privacy strip: could not replace the output, it keeps \
                                     its encoder-settings tag (contents untouched)",
                            );
                        }
                    }
                    Ok(Some(st)) => {
                        let _ = std::fs::remove_file(&stripped);
                        log.line(&format!(
                            "privacy strip: ffmpeg exited with {} - the output keeps its \
                                 encoder-settings tag (contents untouched)",
                            st.status
                        ));
                    }
                    Ok(None) => {
                        let _ = std::fs::remove_file(&stripped);
                    }
                    Err(err) => {
                        let _ = std::fs::remove_file(&stripped);
                        log.line(&format!(
                            "privacy strip: could not run ffmpeg ({err}) - the output \
                                 keeps its encoder-settings tag"
                        ));
                    }
                }
            }
        }
    }
    kept_video
}
