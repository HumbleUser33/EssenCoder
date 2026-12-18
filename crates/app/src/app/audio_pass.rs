//! Standalone Opus audio encode: the StaxRip method run outside the
//! video pipeline so it can cook while the user still works on crop,
//! denoise or the encoder settings (the overlapped grain pass of item 8
//! is the pattern - own pid slot, own cancel, progress events).
//!
//! Per chosen track: **write the FLAC** (one decode of the source, a
//! bit-exact copy with no filter on it at all), **measure** that copy
//! (`volumedetect` + `ebur128`, its own pass because an analysis filter in
//! the write would touch the samples), **FLAC to Opus** (ffmpeg's libopus,
//! with the one static gain the measurement produced and the optional `-ac`
//! downmix applied on the way in). Tracks cook **in parallel**,
//! `MAX_AUDIO_JOBS` at a time. A failed FLAC step relays the track to one
//! direct `source -> Opus` run instead (no multi-GB file involved - the
//! 2026-12-13 field report).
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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use eframe::egui;
use essencoder_core::encode::{
    self, AudioMode, AudioSettings, Container, OpusSettings, OpusTarget,
};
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
/// out - the mux copies them). Channels feed the automatic bitrate, the
/// language and title only name the track in the log.
#[derive(Debug, Clone)]
pub(crate) struct AudioPassTrack {
    pub stream_index: u32,
    pub channels: Option<u32>,
    pub language: Option<String>,
    pub title: Option<String>,
    /// This track's length in seconds when the probe reported one: the
    /// denominator of the live percentage (None keeps the step-only bar).
    pub duration_secs: Option<f64>,
}

impl AudioPassTrack {
    /// `4 (kor) "BTM DDP5.1"` - the track the way the Audio page lists it,
    /// so a log line says which of a movie's six tracks it is about.
    fn words(&self) -> String {
        let mut s = self.stream_index.to_string();
        if let Some(lang) = self.language.as_deref().filter(|l| !l.trim().is_empty()) {
            s.push_str(&format!(" ({})", lang.trim()));
        }
        if let Some(title) = self.title.as_deref().filter(|t| !t.trim().is_empty()) {
            s.push_str(&format!(" \"{}\"", title.trim()));
        }
        s
    }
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
            language: src.language.clone(),
            title: src.title.clone(),
            // A movie's audio track is as long as the movie: the container
            // duration is an honest fallback when the stream has none.
            duration_secs: src
                .duration_secs
                .or((info.duration_secs > 0.0).then_some(info.duration_secs)),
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
    let version = run_prep_tool(&mut cmd, "audio: ffmpeg -version (diagnostics)", prep)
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

/// How many tracks the pass cooks at once. Every step is one
/// single-threaded ffmpeg child (the audio decoders, the loudness scanner
/// and libopus do not parallelize inside one process), so N tracks simply
/// means N cores - the only way this part of the job scales on a weak CPU.
/// Four covers the realistic cases (a film track, its commentary, a second
/// dub) without starving a video encode running beside the pass.
const MAX_AUDIO_JOBS: usize = 4;

/// The words of the progress bar's label - with tracks running side by
/// side the label lists each one's current step, e.g. `1: FLAC  4: measure`.
const LANE_WAIT: &str = "waiting";
const LANE_FLAC: &str = "FLAC";
const LANE_MEASURE: &str = "measure";
const LANE_MEASURE_SRC: &str = "measure (source)";
const LANE_OPUS: &str = "Opus";
const LANE_OPUS_DIRECT: &str = "Opus (direct)";
const LANE_DONE: &str = "done";

/// The volume target as the few words of a log line (`-20 LUFS`,
/// `full scale`).
fn target_words(target: OpusTarget) -> String {
    match target.lufs() {
        Some(t) => format!("{t} LUFS"),
        None => "full scale".to_string(),
    }
}

/// The one bar a parallel pass drives: the sum of every track's stages,
/// with a text naming what each track is doing right now - and a real
/// percentage inside: every track's running stage reports its position
/// (ffmpeg's `time=` stats, see `PassProgress::frac`), so the bar follows
/// the actual encode instead of jumping once per stage. Cancel is not
/// involved - the children of all tracks share the caller's pid slot.
struct PassProgress {
    total: usize,
    lanes: Mutex<Vec<PassLane>>,
    send: Arc<dyn Fn(WorkerEvent) + Send + Sync>,
}

/// One track's slice of the bar.
struct PassLane {
    idx: u32,
    step: &'static str,
    /// The track's length in seconds (None = no live percentage, the
    /// stage jumps as a whole).
    duration: Option<f64>,
    /// 0..1 position inside the running stage; 0.0 while waiting or done.
    frac: f64,
    /// Stages this track has finished (their sum over the lanes is the
    /// honest done - a stage counts when it ENDS).
    stages: usize,
}

/// A lane step the bar treats as activity (a running stage, not waiting
/// and not finished).
fn lane_active(step: &'static str) -> bool {
    step != LANE_WAIT && step != LANE_DONE
}

impl PassProgress {
    fn new(
        lanes: Vec<(u32, Option<f64>, &'static str)>,
        total: usize,
        send: Arc<dyn Fn(WorkerEvent) + Send + Sync>,
    ) -> Self {
        Self {
            total,
            lanes: Mutex::new(
                lanes
                    .into_iter()
                    .map(|(idx, duration, step)| PassLane {
                        idx,
                        step,
                        duration,
                        frac: 0.0,
                        stages: 0,
                    })
                    .collect(),
            ),
            send,
        }
    }

    /// The event for the bar: done = finished stages (integers stay for
    /// the fallback readers), progress = finished + the live fractions of
    /// the running stages, so parallel tracks add up honestly. A poisoned
    /// lanes list only costs one repaint.
    fn emit(&self, lanes: &[PassLane]) {
        let done: usize = lanes.iter().map(|l| l.stages).sum();
        let live: f64 = lanes
            .iter()
            .filter(|l| lane_active(l.step))
            .map(|l| l.frac)
            .sum();
        let label = lanes
            .iter()
            .map(|l| {
                if lane_active(l.step) && l.frac > 0.0 {
                    format!("{}: {} {:.0}%", l.idx, l.step, l.frac * 100.0)
                } else {
                    format!("{}: {}", l.idx, l.step)
                }
            })
            .collect::<Vec<_>>()
            .join("  ");
        let progress = ((done as f64 + live) / self.total as f64).clamp(0.0, 1.0);
        (self.send)(WorkerEvent::AudioProgress {
            done,
            total: self.total,
            label,
            progress,
        });
    }

    /// `step` is what the track is starting; the stage it leaves counts as
    /// finished right here (its fraction already carried the bar to ~100 %
    /// of that stage). The relay's extra measurement needs no widening: a
    /// track walks the same number of counted stages either way.
    fn step(&self, stream_index: u32, step: &'static str) {
        let Ok(mut lanes) = self.lanes.lock() else {
            return;
        };
        if let Some(lane) = lanes.iter_mut().find(|l| l.idx == stream_index) {
            if lane_active(lane.step) {
                lane.stages += 1;
            }
            lane.step = step;
            lane.frac = 0.0;
        }
        self.emit(&lanes);
    }

    /// Live position of the track's running stage: `secs` read from an
    /// ffmpeg stats line. Sends only on real movement (ffmpeg reports
    /// ~2 lines/s per child; four tracks would repaint the window 8x/s
    /// for nothing).
    fn frac(&self, stream_index: u32, secs: f64) {
        let Ok(mut lanes) = self.lanes.lock() else {
            return;
        };
        let Some(lane) = lanes.iter_mut().find(|l| l.idx == stream_index) else {
            return;
        };
        if !lane_active(lane.step) {
            return; // the child outlived its stage (cancel paths): nothing to place
        }
        let Some(dur) = lane.duration.filter(|d| *d > 0.0) else {
            return; // no known length: this stage moves as a whole
        };
        let p = (secs / dur).clamp(0.0, 0.995);
        if (p - lane.frac).abs() < 0.003 {
            return;
        }
        lane.frac = p;
        self.emit(&lanes);
    }

    /// The live-progress hook for the next child of `stream_index`: every
    /// ffmpeg `time=` position it prints becomes this lane's percentage.
    /// Set on [`Prep::progress`] right before the child starts (a `Prep`
    /// serves all stages of the track in turn).
    fn watch(self: &Arc<Self>, stream_index: u32) -> Option<Arc<dyn Fn(f64) + Send + Sync>> {
        let me = self.clone();
        Some(Arc::new(move |secs| me.frac(stream_index, secs)))
    }

    /// A track finished: its label says so (the stage it ended with is
    /// counted by the very transition into `done`).
    fn finish(&self, stream_index: u32) {
        self.step(stream_index, LANE_DONE);
    }
}

/// Runs the whole pass (all chosen non-Opus tracks) synchronously: the
/// tracks cook **in parallel**, each one through [`encode_track`].
/// Progress goes through `send` as `AudioProgress`; the caller reports
/// the end (`AudioDone`) so one wrapper covers page and job. The sender
/// is a shared handle because the live progress of every ffmpeg child
/// (its `time=` stats lines, see `encode::ffmpeg_time_secs`) reaches the
/// bar through the same channel.
pub(crate) fn run(
    req: &AudioPassReq,
    send: Arc<dyn Fn(WorkerEvent) + Send + Sync>,
) -> Result<Vec<OpusTrack>, String> {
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
    // What each track walks: the FLAC copy, the measurement over it (when a
    // gain is wanted), then the Opus encode.
    let pp = Arc::new(PassProgress::new(
        missing
            .iter()
            .map(|t| (t.stream_index, t.duration_secs, LANE_WAIT))
            .collect(),
        missing.len() * (2 + usize::from(req.opus.normalize)),
        send.clone(),
    ));
    // A track that fails ends the pass, so its siblings must stop at their
    // next checkpoint instead of finishing a whole movie for nothing. This
    // is NOT the user's Cancel (that lives on `req.cancel` and belongs to
    // whoever owns the pass - killing a video encode over an audio choice
    // failure would be wrong).
    let abort = AtomicBool::new(false);
    let slots = missing.len().min(MAX_AUDIO_JOBS.max(1));
    let mut results: Vec<Result<OpusTrack, String>> = Vec::with_capacity(missing.len());
    // The workers capture these by reference (`move` closures would take
    // the locals into the first worker).
    let pp = &pp;
    let send = &send;
    let abort = &abort;
    std::thread::scope(|scope| {
        let mut handles: Vec<std::thread::ScopedJoinHandle<'_, Result<OpusTrack, String>>> =
            Vec::with_capacity(slots);
        for t in &missing {
            // Fill a free slot; wait for one when all are busy.
            while handles.iter().filter(|h| !h.is_finished()).count() >= slots {
                if abort.load(Ordering::Relaxed) || req.cancel.is_cancelled() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            if abort.load(Ordering::Relaxed) || req.cancel.is_cancelled() {
                break;
            }
            handles.push(scope.spawn(move || encode_track(t, req, pp, &**send, abort)));
        }
        for h in handles {
            results.push(
                h.join()
                    .unwrap_or_else(|_| Err("an audio worker thread panicked".to_string())),
            );
        }
    });
    let mut errs: Vec<String> = Vec::new();
    for r in results {
        match r {
            Ok(t) => ready.push(t),
            Err(e) => errs.push(e),
        }
    }
    if !errs.is_empty() {
        return Err(errs.join(" / "));
    }
    ready.sort_by_key(|t| t.stream_index);
    Ok(ready)
}

/// Delete a track's intermediate FLAC and put the freed space in the log.
///
/// The FLAC is a full lossless copy of the source track - a 5.1 movie track
/// reaches gigabytes - and it exists only to feed the next ffmpeg child, so it
/// never outlives the step that needed it (the request from the field,
/// 2026-12-15: the file must be gone when the Opus encode is done). A refusal
/// is not worth losing a track over: `sweep_staged` and the Tools page still
/// own the folder's shapes.
fn drop_flac(flac: &Path, idx: u32, note: &str, send: &(dyn Fn(WorkerEvent) + Send + Sync)) {
    let freed = std::fs::metadata(flac).map(|m| m.len()).unwrap_or(0);
    if std::fs::remove_file(flac).is_ok() && freed > 0 {
        send(WorkerEvent::EncodeLine(format!(
            "audio: track {idx} FLAC removed{note} ({} MiB freed)",
            freed / (1u64 << 20)
        )));
    }
}

/// One track all the way to the cache: the FLAC copy of the source (no
/// filter on it), the loudness measurement over that copy, the Opus encode
/// with the one static gain it produced - or the dynamics filters the user
/// chose instead (Soft stacks a compressor after the gain, Balanced hands
/// the level to `loudnorm`'s dynamic mode; see `encode::OpusDynamics`).
/// Every step is a fresh, cancellable
/// child. A FLAC write that dies relays the track to one direct run instead
/// (the 2026-12-13 field report); its measurement then reads the source.
///
/// A track whose measurement yields nothing usable is still encoded, at the
/// source volume, and the log says so: losing a movie over a volume number
/// was the v0.3.13 failure this pipeline replaces.
fn encode_track(
    t: &AudioPassTrack,
    req: &AudioPassReq,
    pp: &Arc<PassProgress>,
    send: &(dyn Fn(WorkerEvent) + Send + Sync),
    abort: &AtomicBool,
) -> Result<OpusTrack, String> {
    let idx = t.stream_index;
    let mut prep = Prep {
        cancel: &req.cancel,
        pids: &req.pids,
        // Every ffmpeg step of this track lands in the Encode page's
        // "Commands run this job" card (it can run inside a video job).
        report: Some(send),
        // The stage hooks below: set right before each child, so its
        // ffmpeg `time=` stats drive this track's live percentage.
        progress: None,
    };
    let stopped = || abort.load(Ordering::Relaxed) || req.cancel.is_cancelled();
    let sig = opuscache::settings_signature(&req.opus, idx);
    let staged = opuscache::staged_path(&req.cache_dir, &req.source, &sig)
        .map_err(|e| format!("preparing the cache file: {e}"))?;
    // Keep the FLAC next to its staged Opus: big files are never copied
    // here, and `clear` (Tools page) owns the folder's shapes.
    let flac = PathBuf::from(format!("{}.flac", staged.display()));
    // One loudness reading over `input`: stream `0` for the single-stream
    // FLAC, the source's own index when there is no FLAC. `None` is a
    // result, not an error (see the module's policy above).
    let measure =
        |input: &Path, stream: u32, prep: &Prep| -> Result<Option<encode::Loudness>, String> {
            let mut cmd = Command::new(&req.ffmpeg);
            cmd.args(encode::loudness_measure_args(input, stream));
            let out = run_prep_tool(&mut cmd, &format!("audio track {idx}: loudness"), prep)
                .map_err(|e| format!("starting the loudness measurement: {e}"))?
                .ok_or_else(|| {
                    drop_flac(&flac, idx, " on cancel", send);
                    "cancelled".to_string()
                })?;
            if !out.status.success() {
                return Err(format!(
                    "loudness measurement failed on track {idx} ({})",
                    stderr_tail(&out.stderr)
                ));
            }
            Ok(encode::parse_loudness(&String::from_utf8_lossy(
                &out.stderr,
            )))
        };
    // 1. FLAC first: ONE decode of the source, a copy with nothing applied
    //    to it - which is what lets the measurement read the exact samples
    //    the encoder will get (see `encode::loudness_measure_af` for why the
    //    measurement cannot ride on this write).
    pp.step(idx, LANE_FLAC);
    prep.progress = pp.watch(idx);
    let started = std::time::Instant::now();
    let mut cmd = Command::new(&req.ffmpeg);
    cmd.args(encode::opus_flac_args(&req.source, idx, &flac));
    let out = run_prep_tool(&mut cmd, &format!("audio track {idx}: FLAC"), &prep)
        .map_err(|e| format!("starting the FLAC conversion: {e}"))?
        .ok_or_else(|| {
            drop_flac(&flac, idx, " on cancel", send);
            "cancelled".to_string()
        })?;
    // The child is over: no later tool (the failure context below) may
    // report positions as if it were this stage.
    prep.progress = None;
    let flac_ok = out.status.success();
    // Every stage logs its own duration: on a machine where the audio pass
    // runs longer than the video encode, this is what tells which step and
    // which track is slow (no repro needed).
    send(WorkerEvent::EncodeLine(format!(
        "audio: track {idx} FLAC {} MiB in {:.1} s{}",
        std::fs::metadata(&flac).map(|m| m.len()).unwrap_or(0) / (1u64 << 20),
        started.elapsed().as_secs_f64(),
        if flac_ok { "" } else { " (FAILED)" }
    )));
    let relay_note = if flac_ok {
        String::new()
    } else {
        // User report 2026-12-13: FLAC refused "Result too large" on a
        // movie-length 5.1 stream, on one machine only. The track is not
        // sunk with it - the log says what the field can say, and the
        // relay below takes over.
        let why = stderr_tail(&out.stderr);
        let partial = std::fs::metadata(&flac).map(|m| m.len()).unwrap_or(0);
        drop_flac(&flac, idx, " after the failure", send);
        send(WorkerEvent::EncodeLine(format!(
            "audio: the FLAC conversion failed on track {idx} after writing {} MiB ({why}) - retrying that track straight to Opus; {}",
            partial / (1u64 << 20),
            failure_context(&req.ffmpeg, &prep, &req.cache_dir)
        )));
        why
    };
    // 2. The measurement, over that copy: the same samples the encoder will
    //    read, and a FLAC decodes far cheaper than the source. Over the
    //    source when the FLAC is gone - the relay has no other choice, and
    //    the stage was in the plan either way.
    let mut gain_db = None;
    if req.opus.normalize {
        let (input, stream, lane) = if flac_ok {
            (flac.as_path(), 0, LANE_MEASURE)
        } else {
            (req.source.as_path(), idx, LANE_MEASURE_SRC)
        };
        pp.step(idx, lane);
        prep.progress = pp.watch(idx);
        let started = std::time::Instant::now();
        let reading = measure(input, stream, &prep)?;
        prep.progress = None;
        match reading {
            Some(l) => {
                let plan = encode::loudness_gain_db(&l, req.opus.target, req.opus.never_reduce);
                gain_db = (plan.gain_db != 0.0).then_some(plan.gain_db);
                // Worth a line only when it happened: two summaries mean ffmpeg
                // rebuilt the filter graph, and the first one is a fragment
                // (the v0.3.13 failure - `docs/loudness-measure-pitfall.md`).
                let blocks = if l.blocks > 1 {
                    format!(" ({} summary blocks, the whole-track one)", l.blocks)
                } else {
                    String::new()
                };
                send(WorkerEvent::EncodeLine(format!(
                    "audio: track {} measured in {:.1} s: I {:.1} LUFS, sample peak {}, true peak {:.1} dBTP, LRA {:.1} LU{blocks} -> gain {:+.1} dB to {}{}",
                    t.words(),
                    started.elapsed().as_secs_f64(),
                    l.integrated,
                    l.sample_peak
                        .map(|p| format!("{p:.1} dBFS"))
                        .unwrap_or_else(|| "unknown".to_string()),
                    l.true_peak,
                    l.lra,
                    plan.gain_db,
                    target_words(req.opus.target),
                    plan.limit.explain()
                )));
            }
            // The policy for a track nothing can be measured on: encode it,
            // at the volume it has. A wrong gain is worse than no gain, and
            // losing the movie is worse than both.
            None => {
                send(WorkerEvent::EncodeLine(format!(
                    "audio: track {} measured in {:.1} s but ffmpeg reported no usable loudness value - encoding at the source volume",
                    t.words(),
                    started.elapsed().as_secs_f64()
                )));
            }
        }
        // What the dynamics mode will actually do to this track (the
        // filters live in opus_encode_args; this line is the promise the
        // job log keeps, and the e2e anchor).
        match req.opus.dynamics {
            encode::OpusDynamics::Original => {}
            encode::OpusDynamics::Soft => send(WorkerEvent::EncodeLine(format!(
                "audio: track {} dynamics 'soft': a gentle compressor after the gain eases sustained loud passages (threshold -18 dBFS, ratio 3:1) - quiet parts untouched, contrast reduced",
                t.words()
            ))),
            encode::OpusDynamics::Balanced => send(WorkerEvent::EncodeLine(format!(
                "audio: track {} dynamics 'balanced': loudnorm dynamic mode to {} replaces the static gain - dialogue and action levelled in one pass, contrast clearly reduced",
                t.words(),
                target_words(req.opus.target)
            ))),
        }
    }
    if stopped() {
        drop_flac(&flac, idx, " on cancel", send);
        return Err("cancelled".to_string());
    }
    // 3. Opus, the one gain and the downmix applied on the way in: from the
    //    FLAC when it exists, straight from the source after a relay.
    if !flac_ok {
        pp.step(idx, LANE_OPUS_DIRECT);
        prep.progress = pp.watch(idx);
        return run_track_direct(t, req, &prep, pp, gain_db, &relay_note);
    }
    pp.step(idx, LANE_OPUS);
    prep.progress = pp.watch(idx);
    let started = std::time::Instant::now();
    let mut cmd = Command::new(&req.ffmpeg);
    let enc_args = encode::opus_encode_args(&flac, &staged, &req.opus, t.channels, gain_db);
    cmd.args(&enc_args);
    // The FLAC is this child's only input, so it ends with it on every path:
    // a spawn error used to leave a multi-gigabyte file until the next pass.
    let out = match run_prep_tool(&mut cmd, &format!("audio track {idx}: Opus"), &prep) {
        Ok(Some(out)) => out,
        Ok(None) => {
            drop_flac(&flac, idx, " on cancel", send);
            return Err("cancelled".to_string());
        }
        Err(e) => {
            drop_flac(&flac, idx, " (the Opus step could not start)", send);
            return Err(format!("starting the Opus encoder: {e}"));
        }
    };
    drop_flac(&flac, idx, "", send);
    let committed = if out.status.success() {
        opuscache::commit(&req.cache_dir, &req.source, &req.ffmpeg, &sig, &staged)
            .map_err(|e| format!("writing the cache entry: {e}"))
    } else {
        Err(format!(
            "the Opus encode failed on track {idx} ({})",
            stderr_tail(&out.stderr)
        ))
    };
    let path = committed?;
    send(WorkerEvent::EncodeLine(format!(
        "audio: track {idx} Opus written in {:.1} s",
        started.elapsed().as_secs_f64()
    )));
    pp.finish(idx);
    Ok(OpusTrack {
        stream_index: idx,
        path,
    })
}

/// The relay of a track whose FLAC write failed: one ffmpeg run from the
/// source straight into the staged cache file, with the same gain and the
/// same libopus settings as the normal path - and never a multi-GB
/// intermediate. Its progress hook is the caller's `prep` (already
/// pointing at this track's `Opus (direct)` lane).
fn run_track_direct(
    t: &AudioPassTrack,
    req: &AudioPassReq,
    prep: &Prep,
    pp: &Arc<PassProgress>,
    gain_db: Option<f64>,
    flac_why: &str,
) -> Result<OpusTrack, String> {
    let idx = t.stream_index;
    let sig = opuscache::settings_signature(&req.opus, idx);
    let staged = opuscache::staged_path(&req.cache_dir, &req.source, &sig)
        .map_err(|e| format!("preparing the cache file: {e}"))?;
    let mut cmd = Command::new(&req.ffmpeg);
    cmd.args(encode::opus_direct_args(
        &req.source,
        idx,
        gain_db,
        &req.opus,
        t.channels,
        &staged,
    ));
    let out = run_prep_tool(
        &mut cmd,
        &format!("audio track {idx}: Opus direct (no FLAC)"),
        prep,
    )
    .map_err(|e| format!("starting the Opus encoder: {e}"))?
    .ok_or_else(|| "cancelled".to_string())?;
    let committed = if out.status.success() {
        opuscache::commit(&req.cache_dir, &req.source, &req.ffmpeg, &sig, &staged)
            .map_err(|e| format!("writing the cache entry: {e}"))
    } else {
        Err(format!(
            "the FLAC conversion and the direct Opus retry both failed on track {idx} ({flac_why} / {})",
            stderr_tail(&out.stderr)
        ))
    };
    let path = committed?;
    pp.finish(idx);
    Ok(OpusTrack {
        stream_index: idx,
        path,
    })
}

/// Builds the mux replacements: the finished Opus files of the chosen
/// tracks, each carrying the source track's language and title (an
/// `.opus` file has none of its own). `available` may be a subset -
/// tracks without a file simply keep the copy path. mkvmerge computes
/// the track statistics tags itself, so nothing is measured here.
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
    /// Live fraction 0..1 of the whole pass (sum of the tracks' finished
    /// stages + their running-stage percentages). 0.0 until the first
    /// event - the bar then falls back to done/total steps.
    pub progress: f64,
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
        st.progress = 0.0;
        st.label = "starting...".to_string();
        st.ready.clear();
        st.sig = sig;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let send: Arc<dyn Fn(WorkerEvent) + Send + Sync> = Arc::new(move |ev| {
                tx.send(ev).ok();
                ctx.request_repaint();
            });
            let result = run(&req, send.clone());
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
        st.progress = 0.0;
        st.error = None;
    }

    pub(super) fn handle_audio_progress(
        &mut self,
        done: usize,
        total: usize,
        progress: f64,
        label: String,
    ) {
        let st = &mut self.encode.audio_pass;
        st.running = true;
        st.done = done;
        st.total = total;
        st.progress = progress;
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

    /// The FLAC is a full copy of a movie track (gigabytes): the field asked
    /// (2026-12-15) that it be gone when the Opus encode is done, visibly.
    #[test]
    fn dropping_the_flac_removes_it_and_reports_the_freed_space() {
        let dir = std::env::temp_dir().join("essencoder-test-dropflac");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("opus-abc.opus.tmp-1.flac");
        std::fs::write(&path, vec![0u8; 3 << 20]).unwrap();
        let lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = {
            let lines = lines.clone();
            move |ev: WorkerEvent| {
                if let WorkerEvent::EncodeLine(l) = ev {
                    lines.lock().unwrap().push(l);
                }
            }
        };
        drop_flac(&path, 2, "", &sink);
        assert!(!path.exists(), "the intermediate FLAC must be gone");
        let logged = lines.lock().unwrap().join("|");
        assert_eq!(logged, "audio: track 2 FLAC removed (3 MiB freed)");
        // Already gone (the cancel path, a crash sweep): nothing claimed,
        // nothing invented.
        drop_flac(&path, 2, " on cancel", &sink);
        assert_eq!(lines.lock().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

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
                    duration_secs: Some(7234.5),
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
        // The probe's stream duration feeds the live percentage; a track
        // without one (and a container duration of 0) has no percentage.
        assert_eq!(tracks[0].duration_secs, Some(7234.5));
        assert_eq!(tracks[1].duration_secs, None);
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

    /// The bar is honest: `done` counts finished stages, `progress` adds
    /// the live percentages of the running stages (tracks cooking side by
    /// side add up), and a track with no known duration contributes
    /// nothing until its stage ends.
    #[test]
    fn the_pass_bar_adds_live_fractions_across_tracks() {
        type BarEvent = (usize, usize, f64, String); // done, total, progress, label
        let events: Arc<Mutex<Vec<BarEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = {
            let events = events.clone();
            move |ev: WorkerEvent| {
                if let WorkerEvent::AudioProgress {
                    done,
                    total,
                    progress,
                    label,
                } = ev
                {
                    events.lock().unwrap().push((done, total, progress, label));
                }
            }
        };
        let pp = Arc::new(PassProgress::new(
            vec![(1, Some(100.0), LANE_WAIT), (2, None, LANE_WAIT)],
            4, // two stages per track
            Arc::new(sink),
        ));
        // Track 1 at half its FLAC: 0.5 stage of 4 live, nothing done.
        pp.step(1, LANE_FLAC);
        pp.frac(1, 50.0);
        {
            let last = events.lock().unwrap().last().unwrap().clone();
            assert_eq!((last.0, last.1), (0, 4), "{last:?}");
            assert!((last.2 - 0.125).abs() < 1e-9, "{last:?}");
            assert!(last.3.contains("1: FLAC 50%"), "{}", last.3);
        }
        // The FLAC ends, the measure runs a quarter of its way.
        pp.step(1, LANE_MEASURE);
        pp.frac(1, 25.0);
        {
            let last = events.lock().unwrap().last().unwrap().clone();
            assert_eq!((last.0, last.1), (1, 4), "{last:?}");
            assert!((last.2 - (1.0 + 0.25) / 4.0).abs() < 1e-9, "{last:?}");
        }
        // Track 2 starts (track 1's running measure still counts live) and
        // positions are ignored for it: no known length, no fake percent.
        pp.step(2, LANE_FLAC);
        let before = events.lock().unwrap().len();
        pp.frac(2, 80.0);
        {
            let e = events.lock().unwrap();
            assert_eq!(e.len(), before, "no length: the hook emits nothing");
            let last = e.last().unwrap();
            assert_eq!((last.0, last.1), (1, 4), "{last:?}");
            assert!((last.2 - (1.0 + 0.25) / 4.0).abs() < 1e-9, "{last:?}");
        }
        // It finishes anyway: a stage counts when it ends.
        pp.finish(2);
        {
            let last = events.lock().unwrap().last().unwrap().clone();
            assert_eq!((last.0, last.1), (2, 4), "{last:?}");
        }
    }
}
