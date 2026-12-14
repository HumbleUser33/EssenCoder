//! Standalone Opus audio encode: the StaxRip method run outside the
//! video pipeline so it can cook while the user still works on crop,
//! denoise or the encoder settings (the overlapped grain pass of item 8
//! is the pattern - own pid slot, own cancel, progress events).
//!
//! Per chosen track: **find gain** (loudnorm summary over the source,
//! measured exactly once, before any conversion - verified in StaxRip's
//! `Audio.vb`), **convert to FLAC** (the measured values applied, optional
//! `-ac` downmix), **FLAC to Opus** (ffmpeg's libopus). A failed FLAC step
//! relays the track to one direct `source -> loudnorm -> Opus` run
//! instead (no multi-GB file involved - the 2026-12-13 field report).
//! Finished files
//! live in `data/opuscache/` (see `essencoder_core::opuscache`): the
//! cache key is source + ffmpeg + encode settings + track - never the
//! video CRF, never the delay - so a new encode of the same movie reuses
//! them instantly. Tracks that already are Opus are never re-encoded
//! (lossy over lossy); the mux simply copies them.
//!
//! One audio slot per app: the Audio page button starts a pass, and a
//! video job whose plan matches the running pass *attaches* to its shared
//! result instead of duplicating the work.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use eframe::egui;
use essencoder_core::encode::{self, AudioMode, AudioSettings, Container, OpusSettings};
use essencoder_core::opuscache;
use essencoder_core::probe::VideoInfo;

use super::prep::{run_prep_tool, Prep};
use super::{EssenCoderApp, WorkerEvent};

/// One finished Opus encode: which source stream it replaces, and where
/// the file lives.
#[derive(Debug, Clone)]
pub(crate) struct OpusTrack {
    pub stream_index: u32,
    pub path: PathBuf,
}

/// A chosen track the pass will encode (already-Opus tracks are filtered
/// out - the mux copies them). Channels feed the automatic bitrate.
#[derive(Debug, Clone)]
pub(crate) struct AudioPassTrack {
    pub stream_index: u32,
    pub channels: Option<u32>,
}

/// Everything a pass needs, owned, so the worker thread (page button or
/// video job) runs independently of the GUI state. `cancel`/`pids` are
/// the caller's slot: the page Cancel button or the encode job's Cancel.
pub(crate) struct AudioPassReq {
    pub ffmpeg: PathBuf,
    pub source: PathBuf,
    pub cache_dir: PathBuf,
    pub opus: OpusSettings,
    /// Chosen tracks still needing an encode, sorted by stream index.
    pub tracks: Vec<AudioPassTrack>,
    /// Identity of this exact pass (see [`audio_pass_sig`]).
    pub sig: String,
    pub cancel: Arc<essencoder_runner::Cancel>,
    pub pids: Arc<Mutex<Vec<u32>>>,
}

/// The tracks the audio encode needs (None = nothing to encode: copy
/// mode, WebM container, or every chosen track already is Opus), with
/// the pass signature: the source path + one per-track cache signature.
/// Two requests with the same signature describe the same finished
/// files - that is what lets a video job attach to a running page pass.
fn wanted(
    mkv: bool,
    source: &Path,
    info: &VideoInfo,
    audio: &AudioSettings,
) -> Option<(Vec<AudioPassTrack>, String)> {
    if !mkv || audio.mode != AudioMode::Select || !audio.opus.reencode {
        return None;
    }
    let mut tracks: Vec<AudioPassTrack> = Vec::new();
    for t in &audio.tracks {
        let Some(src) = info.audio.iter().find(|s| s.index == t.stream_index) else {
            continue; // the source does not have it: the mux fails loudly, the pass must not guess
        };
        if src.codec.eq_ignore_ascii_case("opus") {
            continue; // lossy over lossy: copied instead
        }
        tracks.push(AudioPassTrack {
            stream_index: t.stream_index,
            channels: src.channels,
        });
    }
    if tracks.is_empty() {
        return None;
    }
    tracks.sort_by_key(|t| t.stream_index);
    let mut sigs: Vec<String> = tracks
        .iter()
        .map(|t| opuscache::settings_signature(&audio.opus, t.stream_index))
        .collect();
    sigs.sort();
    // The source path leads the signature: two different movies with the
    // same chosen indexes are never the same pass. Windows paths compare
    // case-insensitively, so the signature lowercases (display form: an
    // identity, never a path handed to the OS).
    let sig = format!(
        "src={}::{}",
        source.to_string_lossy().to_lowercase(),
        sigs.join("|")
    );
    Some((tracks, sig))
}

/// The signature of the pass these settings describe (None = nothing to
/// encode). The GUI uses it to decide whether a job can attach to the
/// running page pass; the worker builds the real plan with the same
/// [`wanted`] code, so the two can never drift apart.
pub(crate) fn audio_sig_for(
    mkv: bool,
    source: &Path,
    info: &VideoInfo,
    audio: &AudioSettings,
) -> Option<String> {
    wanted(mkv, source, info, audio).map(|(_, sig)| sig)
}

/// The result handoff between a page pass and the video jobs that attach
/// to it: written once by the pass thread, polled by the job at mux time.
#[derive(Default)]
pub(crate) struct AudioSlot {
    /// The pass identity (the same string a job computes for itself).
    pub sig: Mutex<Option<String>>,
    /// Some = the pass is over. Never rewritten.
    pub result: Mutex<Option<Result<Vec<OpusTrack>, String>>>,
}

impl AudioSlot {
    pub(crate) fn sig_matches(&self, sig: &str) -> bool {
        self.sig.lock().is_ok_and(|g| g.as_deref() == Some(sig))
    }
}

/// One ffmpeg failure's stderr tail: the last ten non-empty lines. The
/// one-line version used to hide the real reason behind ffmpeg's generic
/// final message ("Error opening output files: Result too large" printed
/// only that; the stream/size context sat above it), so the whole tail
/// goes into the log now.
fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(10);
    let tail = lines[start..].join(" | ");
    const MAX: usize = 1000;
    if tail.len() > MAX {
        let mut cut = tail.len() - MAX;
        while !tail.is_char_boundary(cut) {
            cut += 1;
        }
        format!("...{}", &tail[cut..])
    } else {
        tail
    }
}

/// What the field can say about an audio write failure the moment it
/// happens (the 2026-12-13 report: "Result too large" on one machine only,
/// cause unidentified): ffmpeg's version line and the cache volume's
/// filesystem + free space, so the log answers it without a repro.
/// Never fails, never aborts (a Cancel here just weakens the report).
fn failure_context(ffmpeg: &Path, prep: &Prep, cache_dir: &Path) -> String {
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-version"]);
    let version = run_prep_tool(&mut cmd, prep)
        .ok()
        .flatten()
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .next()
                .map(|l| l.trim().to_string())
        })
        .unwrap_or_else(|| "ffmpeg version unknown".to_string());
    let volume = match essencoder_runner::volume_info(cache_dir) {
        Some((fs, free)) => format!(
            "cache volume: {fs}, {:.1} GiB free",
            free as f64 / (1u64 << 30) as f64
        ),
        None => "cache volume: unknown".to_string(),
    };
    format!("{version}, {volume}")
}

/// ffprobe once over a finished cache file (duration, packets, size):
/// what lets the mux write the per-track statistics tags MediaInfo reads
/// for the bitrate and stream size. None on any trouble - the mux then
/// just omits the tags, exactly like the Encode-page preview.
pub(crate) fn opus_file_stats(ffprobe: &Path, file: &Path) -> Option<encode::OpusStats> {
    let out = essencoder_runner::run_capture(Command::new(ffprobe).args([
        "-v",
        "error",
        "-count_packets",
        "-select_streams",
        "a:0",
        "-show_entries",
        "stream=nb_read_packets",
        "-show_entries",
        "format=duration,size",
        "-print_format",
        "json",
        file.to_string_lossy().as_ref(),
    ]))
    .ok()?;
    encode::parse_opus_stats(&String::from_utf8_lossy(&out.stdout))
}

/// Deletes staged files (`opus-<hash>.opus.tmp-<pid>[.flac]`) left by a
/// killed run: a dead process cannot clean up, its pid says it is gone.
fn sweep_stale(cache_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(cache_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        let Some(rest) = name.strip_prefix("opus-") else {
            continue;
        };
        let Some(idx) = rest.find(".tmp-") else {
            continue;
        };
        let pid_txt = &rest[idx + ".tmp-".len()..];
        let pid_txt = pid_txt.split('.').next().unwrap_or(pid_txt);
        let Ok(pid) = pid_txt.parse::<u32>() else {
            continue;
        };
        if pid != std::process::id() && !essencoder_runner::pid_alive(pid) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Runs the whole pass (all chosen non-Opus tracks) synchronously.
/// Progress goes through `send` as `AudioProgress`; the caller reports
/// the end (`AudioDone`) so one wrapper covers page and job.
pub(crate) fn run(
    req: &AudioPassReq,
    send: &(dyn Fn(WorkerEvent) + Send + Sync),
) -> Result<Vec<OpusTrack>, String> {
    let prep = Prep {
        cancel: &req.cancel,
        pids: &req.pids,
    };
    sweep_stale(&req.cache_dir);
    let mut ready: Vec<OpusTrack> = Vec::new();
    let mut missing: Vec<&AudioPassTrack> = Vec::new();
    for t in &req.tracks {
        let sig = opuscache::settings_signature(&req.opus, t.stream_index);
        match opuscache::lookup(&req.cache_dir, &req.source, &req.ffmpeg, &sig) {
            Some(path) => ready.push(OpusTrack {
                stream_index: t.stream_index,
                path,
            }),
            None => missing.push(t),
        }
    }
    if missing.is_empty() {
        if !ready.is_empty() {
            send(WorkerEvent::EncodeLine(format!(
                "audio: {} track(s) reused from the Opus cache",
                ready.len()
            )));
        }
        return Ok(ready); // the cache answered for everything: no child runs at all
    }
    if !ready.is_empty() {
        send(WorkerEvent::EncodeLine(format!(
            "audio: {} track(s) reused from the Opus cache",
            ready.len()
        )));
    }
    let stages_per_track = 2 + usize::from(req.opus.normalize);
    let total = missing.len() * stages_per_track;
    let mut done = 0;
    for (i, t) in missing.iter().enumerate() {
        let of_n = format!("audio track {} of {}", i + 1, missing.len());
        let sig = opuscache::settings_signature(&req.opus, t.stream_index);
        let staged = opuscache::staged_path(&req.cache_dir, &req.source, &sig)
            .map_err(|e| format!("preparing the cache file: {e}"))?;
        // Keep the FLAC next to its staged Opus: big files are never
        // copied here, and `clear` (Tools page) owns the folder's shapes.
        let flac = PathBuf::from(format!("{}.flac", staged.display()));
        let step = |label: &str, done: &mut usize| {
            send(WorkerEvent::AudioProgress {
                done: *done,
                total,
                label: format!("{of_n}: {label}"),
            });
            *done += 1;
        };
        // 1. Find gain - on the SOURCE, once (StaxRip's NormalizeFF:
        //    the measured values are applied in the FLAC step; there is
        //    no second measurement anywhere in the method).
        let measured = if req.opus.normalize {
            step("find gain (loudness measurement)", &mut done);
            let mut cmd = Command::new(&req.ffmpeg);
            cmd.args(encode::loudnorm_measure_args(&req.source, t.stream_index));
            let out = run_prep_tool(&mut cmd, &prep)
                .map_err(|e| format!("starting the loudness measurement: {e}"))?
                .ok_or_else(|| "cancelled".to_string())?;
            if !out.status.success() {
                let _ = std::fs::remove_file(&flac);
                return Err(format!(
                    "loudness measurement failed on track {} ({})",
                    t.stream_index,
                    stderr_tail(&out.stderr)
                ));
            }
            match encode::parse_loudnorm_summary(&String::from_utf8_lossy(&out.stderr)) {
                Some(m) => Some(m),
                None => {
                    return Err(format!(
                        "ffmpeg printed no loudnorm summary for track {}",
                        t.stream_index
                    ))
                }
            }
        } else {
            None
        };
        // 2. Convert to FLAC (measured loudnorm applied, optional
        //    downmix) - with a relay (user report 2026-12-13: FLAC
        //    refused "Result too large" writing a movie-length 5.1
        //    stream on one machine, volume-side cause unidentified): a
        //    failed FLAC step does not sink the track, the Opus is
        //    re-tried directly from the source right away.
        step("converting to FLAC", &mut done);
        let mut cmd = Command::new(&req.ffmpeg);
        cmd.args(encode::opus_flac_args(
            &req.source,
            t.stream_index,
            measured,
            req.opus.downmix,
            &flac,
        ));
        let out = run_prep_tool(&mut cmd, &prep)
            .map_err(|e| format!("starting the FLAC conversion: {e}"))?
            .ok_or_else(|| {
                let _ = std::fs::remove_file(&flac);
                "cancelled".to_string()
            })?;
        let flac_why = if out.status.success() {
            None
        } else {
            let why = stderr_tail(&out.stderr);
            // What the FLAC step managed to write before it died, the
            // single most telling number for a volume-side write refusal.
            let partial = std::fs::metadata(&flac).map(|m| m.len()).unwrap_or(0);
            let _ = std::fs::remove_file(&flac);
            send(WorkerEvent::EncodeLine(format!(
                "audio: the FLAC conversion failed on track {} after writing {} MiB ({}) - retrying that track straight to Opus; {}",
                t.stream_index,
                partial / (1u64 << 20),
                why,
                failure_context(&req.ffmpeg, &prep, &req.cache_dir)
            )));
            Some(why)
        };
        // 3. Encode Opus: from the FLAC when that step worked, directly
        //    from the source (same measurement, same libopus settings)
        //    after a relay - one ffmpeg run that never writes a
        //    multi-GB file.
        step(
            if flac_why.is_some() {
                "encoding Opus (direct, no FLAC)"
            } else {
                "encoding Opus"
            },
            &mut done,
        );
        let mut cmd = Command::new(&req.ffmpeg);
        if flac_why.is_some() {
            cmd.args(encode::opus_direct_args(
                &req.source,
                t.stream_index,
                measured,
                &req.opus,
                t.channels,
                &staged,
            ));
        } else {
            cmd.args(encode::opus_encode_args(
                &flac, &staged, &req.opus, t.channels,
            ));
        }
        let out = run_prep_tool(&mut cmd, &prep)
            .map_err(|e| format!("starting the Opus encoder: {e}"))?
            .ok_or_else(|| {
                let _ = std::fs::remove_file(&flac);
                "cancelled".to_string()
            })?;
        let committed = if out.status.success() {
            opuscache::commit(&req.cache_dir, &req.source, &req.ffmpeg, &sig, &staged)
                .map_err(|e| format!("writing the cache entry: {e}"))
        } else if let Some(why) = flac_why {
            Err(format!(
                "the FLAC conversion and the direct Opus retry both failed on track {} ({why} / {})",
                t.stream_index,
                stderr_tail(&out.stderr)
            ))
        } else {
            Err(format!(
                "the Opus encode failed on track {} ({})",
                t.stream_index,
                stderr_tail(&out.stderr)
            ))
        };
        let _ = std::fs::remove_file(&flac);
        ready.push(OpusTrack {
            stream_index: t.stream_index,
            path: committed?,
        });
    }
    ready.sort_by_key(|t| t.stream_index);
    Ok(ready)
}

/// Builds the mux replacements: the finished Opus files of the chosen
/// tracks, each carrying the source track's language and title (an
/// `.opus` file has none of its own). `available` may be a subset -
/// tracks without a file simply keep the copy path. The stats stay None
/// here: the worker measures them with one ffprobe per file at mux time
/// (the Encode-page preview shows the command without those tags).
pub(crate) fn opus_mounts<'a>(
    settings: &AudioSettings,
    info: Option<&'a VideoInfo>,
    available: &'a [OpusTrack],
) -> Vec<encode::OpusMount<'a>> {
    let mut out = Vec::new();
    for t in &settings.tracks {
        let Some(fin) = available.iter().find(|f| f.stream_index == t.stream_index) else {
            continue;
        };
        let src = info.and_then(|i| i.audio.iter().find(|s| s.index == t.stream_index));
        out.push(encode::OpusMount {
            stream_index: t.stream_index,
            path: &fin.path,
            language: src.and_then(|s| s.language.as_deref()),
            title: src.and_then(|s| s.title.as_deref()),
            stats: None,
        });
    }
    out
}

/// UI state of the Audio page's own pass. The pid slot belongs to the
/// page (the job's inline pass uses the EncodeRun's slot); the shared
/// slot hands the result to any video job that attaches.
#[derive(Default)]
pub(crate) struct AudioPassState {
    pub running: bool,
    pub done: usize,
    pub total: usize,
    pub label: String,
    pub error: Option<String>,
    /// Finished tracks of the last pass (page or job - the mux reads
    /// them again from the cache, this is display state).
    pub ready: Vec<OpusTrack>,
    pub cancel: Arc<essencoder_runner::Cancel>,
    pub pids: Arc<Mutex<Vec<u32>>>,
    /// The running page pass's hand-off slot (cleared when it ends).
    pub shared: Option<Arc<AudioSlot>>,
    /// Signature of the running pass (attach key).
    pub sig: String,
}

impl EssenCoderApp {
    /// The finished Opus files for the current settings (cache hits only,
    /// one `stat` per track - used by the Encode-page command preview and
    /// the Audio page status line).
    pub(crate) fn cached_opus_tracks(&self) -> Vec<OpusTrack> {
        let settings = &self.encode.settings;
        if settings.container != Container::Mkv || !settings.audio.opus.reencode {
            return Vec::new();
        }
        let (Some(info), Some(source)) = (self.encode.info.as_ref(), self.encode.source.as_ref())
        else {
            return Vec::new();
        };
        let Some(ffmpeg) = essencoder_tools::binary_path(
            &self.manifest,
            &essencoder_tools::paths::tools_dir(),
            "ffmpeg",
            "bin/ffmpeg.exe",
        ) else {
            return Vec::new();
        };
        let cache =
            essencoder_core::caches::CacheKind::Opus.dir(&essencoder_tools::paths::data_dir());
        let mut out = Vec::new();
        for t in &settings.audio.tracks {
            let Some(src) = info.audio.iter().find(|s| s.index == t.stream_index) else {
                continue;
            };
            if src.codec.eq_ignore_ascii_case("opus") {
                continue;
            }
            let sig = opuscache::settings_signature(&settings.audio.opus, t.stream_index);
            if let Some(path) = opuscache::lookup(&cache, source, &ffmpeg, &sig) {
                out.push(OpusTrack {
                    stream_index: t.stream_index,
                    path,
                });
            }
        }
        out
    }

    /// Start the Audio page pass on its own thread. Tools and settings
    /// are captured now; the thread touches no GUI state.
    pub(super) fn start_audio_pass(&mut self, ctx: &egui::Context) {
        let st = &mut self.encode.audio_pass;
        if st.running {
            return;
        }
        st.error = None;
        let source = match &self.encode.source {
            Some(s) => s.clone(),
            None => {
                st.error = Some("open a video first".to_string());
                return;
            }
        };
        let info = match self.encode.info.as_ref() {
            Some(i) => i.clone(),
            None => {
                st.error = Some("open a video first".to_string());
                return;
            }
        };
        if self.encode.settings.container != Container::Mkv {
            st.error = Some("the container is WebM - it holds video only".to_string());
            return;
        }
        let ffmpeg = match essencoder_tools::binary_path(
            &self.manifest,
            &essencoder_tools::paths::tools_dir(),
            "ffmpeg",
            "bin/ffmpeg.exe",
        ) {
            Some(p) => p,
            None => {
                st.error = Some("ffmpeg not installed - use the Tools page".to_string());
                return;
            }
        };
        let st = &mut self.encode.audio_pass;
        let Some(req) = build_req(
            ffmpeg,
            &source,
            &info,
            &self.encode.settings.audio,
            st.cancel.clone(),
            st.pids.clone(),
        ) else {
            st.error = Some(
                "nothing to encode: tick tracks, or the chosen ones are already Opus".to_string(),
            );
            return;
        };
        let sig = req.sig.clone();
        let slot = Arc::new(AudioSlot::default());
        *slot.sig.lock().unwrap() = Some(sig.clone());
        st.shared = Some(slot.clone());
        st.running = true;
        st.done = 0;
        st.total = 0;
        st.label = "starting...".to_string();
        st.ready.clear();
        st.sig = sig;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let send = |ev: WorkerEvent| {
                tx.send(ev).ok();
                ctx.request_repaint();
            };
            let result = run(&req, &send);
            *slot.result.lock().unwrap() = Some(result.clone());
            send(WorkerEvent::AudioDone(result));
        });
    }

    /// Cancel the page pass: raise the flag (wakes the kernel waits, the
    /// children kill themselves there) and kill every registered pid.
    pub(super) fn cancel_audio_pass(&mut self) {
        let st = &self.encode.audio_pass;
        st.cancel.signal();
        let pids: Vec<u32> = match st.pids.lock() {
            Ok(mut v) => std::mem::take(&mut *v),
            Err(_) => Vec::new(),
        };
        for pid in pids {
            let _ = essencoder_runner::kill_pid(pid);
        }
    }

    pub(super) fn handle_audio_started(&mut self) {
        let st = &mut self.encode.audio_pass;
        st.running = true;
        st.error = None;
    }

    pub(super) fn handle_audio_progress(&mut self, done: usize, total: usize, label: String) {
        let st = &mut self.encode.audio_pass;
        st.running = true;
        st.done = done;
        st.total = total;
        st.label = label;
    }

    pub(super) fn handle_audio_done(&mut self, result: Result<Vec<OpusTrack>, String>) {
        let st = &mut self.encode.audio_pass;
        st.running = false;
        st.label.clear();
        st.shared = None;
        match result {
            Ok(tracks) => {
                st.done = st.total;
                st.error = None;
                st.ready = tracks;
            }
            Err(why) => {
                st.ready.clear();
                if why != "cancelled" {
                    st.error = Some(why);
                }
            }
        }
    }
}

/// The page/job request for the current settings (None = nothing to
/// encode). Shared with the worker through [`wanted`] so both compute the
/// identical signature.
pub(crate) fn build_req(
    ffmpeg: PathBuf,
    source: &Path,
    info: &VideoInfo,
    settings: &AudioSettings,
    cancel: Arc<essencoder_runner::Cancel>,
    pids: Arc<Mutex<Vec<u32>>>,
) -> Option<AudioPassReq> {
    let (tracks, sig) = wanted(true, source, info, settings)?;
    Some(AudioPassReq {
        ffmpeg,
        source: source.to_path_buf(),
        cache_dir: essencoder_core::caches::CacheKind::Opus
            .dir(&essencoder_tools::paths::data_dir()),
        opus: settings.opus.clone(),
        tracks,
        sig,
        cancel,
        pids,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use essencoder_core::encode::AudioTrack;
    use essencoder_core::probe::Track;

    /// Tracks 1 (5.1 DTS) + 3 (stereo AAC) encode, track 2 already is Opus.
    fn info() -> VideoInfo {
        VideoInfo {
            audio: vec![
                Track {
                    index: 1,
                    codec: "dts".into(),
                    channels: Some(6),
                    language: Some("eng".into()),
                    title: Some("DTS-HD MA 768Kbps 17ms".into()),
                    ..Default::default()
                },
                Track {
                    index: 2,
                    codec: "opus".into(),
                    channels: Some(2),
                    ..Default::default()
                },
                Track {
                    index: 3,
                    codec: "aac".into(),
                    channels: Some(2),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    fn settings(idxs: &[u32], reencode: bool) -> AudioSettings {
        AudioSettings {
            mode: AudioMode::Select,
            tracks: idxs
                .iter()
                .map(|&i| AudioTrack {
                    stream_index: i,
                    delay_ms: 0,
                })
                .collect(),
            opus: OpusSettings {
                reencode,
                ..Default::default()
            },
        }
    }

    #[test]
    fn wanted_skips_copy_modes_opus_tracks_and_missing_streams() {
        let src = Path::new("C:\\movies\\film.mkv");
        // Copy mode and the WebM container ask for nothing.
        assert!(wanted(true, src, &info(), &settings(&[1], false)).is_none());
        assert!(wanted(false, src, &info(), &settings(&[1], true)).is_none());
        // A track that already is Opus is copied, never re-encoded.
        assert!(wanted(true, src, &info(), &settings(&[2], true)).is_none());
        // A chosen stream the source lacks (prune may not have run yet) is
        // not guessed at.
        assert!(wanted(true, src, &info(), &settings(&[9], true)).is_none());
        // The mixed case: only the encodable tracks, sorted by index.
        let (tracks, sig) = wanted(true, src, &info(), &settings(&[3, 2, 1], true)).unwrap();
        assert_eq!(
            tracks.iter().map(|t| t.stream_index).collect::<Vec<_>>(),
            vec![1, 3]
        );
        assert_eq!(tracks[0].channels, Some(6));
        assert!(!sig.is_empty());
    }

    #[test]
    fn signature_is_the_source_plus_the_track_cache_signatures() {
        let i = info();
        let s = settings(&[1, 3], true);
        // Windows paths are case-insensitive: one identity, one signature.
        let a = wanted(true, Path::new("C:\\Movies\\Film.mkv"), &i, &s)
            .unwrap()
            .1;
        let b = wanted(true, Path::new("c:\\movies\\film.mkv"), &i, &s)
            .unwrap()
            .1;
        assert_eq!(a, b);
        // Another movie is another pass.
        let c = wanted(true, Path::new("D:\\other.mkv"), &i, &s).unwrap().1;
        assert_ne!(a, c);
        // So is another encode setting (a track cache signature moves with it).
        let mut changed = s.clone();
        changed.opus.bitrate_kbps = 128;
        let d = wanted(true, Path::new("C:\\Movies\\Film.mkv"), &i, &changed)
            .unwrap()
            .1;
        assert_ne!(a, d);
        // The order of the chosen tracks does not matter.
        let e = wanted(
            true,
            Path::new("C:\\Movies\\Film.mkv"),
            &i,
            &settings(&[3, 1], true),
        )
        .unwrap()
        .1;
        assert_eq!(a, e);
    }

    #[test]
    fn opus_mounts_carry_language_and_title_from_the_probe() {
        let fin = vec![
            OpusTrack {
                stream_index: 1,
                path: "c:\\cache\\a.opus".into(),
            },
            OpusTrack {
                stream_index: 3,
                path: "c:\\cache\\b.opus".into(),
            },
        ];
        let i = info();
        let m = opus_mounts(&settings(&[1, 3], true), Some(&i), &fin);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].stream_index, 1);
        assert_eq!(m[0].language, Some("eng"));
        assert_eq!(m[0].title, Some("DTS-HD MA 768Kbps 17ms"));
        assert_eq!(m[1].language, None);
        // A finished file whose track was deselected is not mounted.
        let m = opus_mounts(&settings(&[1], true), Some(&i), &fin);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].stream_index, 1);
        // No probe: the files still mount, just without metadata.
        let m = opus_mounts(&settings(&[1, 3], true), None, &fin);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].language, None);
    }
}
