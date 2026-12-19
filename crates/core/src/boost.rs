//! Auto-Boost-Essential quality-consistency pipeline (pure logic).
//!
//! The maths follows the upstream script
//! <https://github.com/nekotrix/auto-boost-algorithm> (MIT) at **v2.1**
//! (2026-12-09): encode a fast pass, read its keyframes as scene
//! boundaries, score every frame against the source with **XPSNR**, then
//! move each scene's CRF away from the base value proportionally to how
//! much the scene's **median** score deviates from the global median:
//! `(global_median - scene_median) * 4`, clamped to +-5 (8 aggressive,
//! 10 unshackled), rounded to quarter CRF steps, final CRF bounded to the
//! encoder's 1..=70. This module is only the calculation: the app drives
//! the actual child processes.
//!
//! What v2.1 changed over the v2.0 port this file used to follow
//! (read from the upstream source, `Auto-Boost-Essential.py` v2.1):
//! - SSIMULACRA2 is gone upstream ("wasn't showing benefits over xpsnr
//!   anymore, yet noticeably slower"), so the metric choice is gone here
//!   too: the zone maths works in absolute dB (`ecart × multiplier`), and
//!   an SSIMULACRA2 number on a different scale would produce nonsense.
//! - the 15th percentile and the mean became a plain **median** (per scene
//!   and globally), which is also what makes sampling safe for us;
//! - every XPSNR plane is capped at [`XPSNR_PLANE_CAP`] dB before
//!   weighting, and the resulting CRF is clamped to 1..=70.
//!
//! Metric facts verified on the bundled tools (2026-12):
//! - `vspipe -j props.json script.vpy --` writes one JSON object of frame
//!   properties per frame; vs-zip exposes `XPSNR_Y/XPSNR_U/XPSNR_V`
//!   (value `null` where the maths produced infinity).
//! - `ffprobe -skip_frame nokey -show_entries frame=pts` lists the keyframe
//!   frame numbers of the fast-pass IVF.

use serde::{Deserialize, Serialize};

use crate::encode::{format_quarter, Zone};

/// Frames evaluated per metric sample (`clip[::N]`).
///
/// Upstream v2.1 scores **every** frame: the sampling that v2.0 did here
/// (`clip[::3]`) disappeared with the new maths. We keep it as a speed
/// knob because scoring is the dominant Auto-Boost cost on a feature
/// (`docs/scoring-parallel-vship.md`), and v2.1's reference is a
/// **median** - robust to sampling in a way the old 15th percentile was
/// not. The step is measured too (`scripts/probe-boost-sample-step.ps1`,
/// 2026-12-15): 1-in-3 kept every scene MEDIAN shift under 0.2 dB, but on
/// one source 2 of 23 scenes crossed a quarter-CRF rounding line and moved
/// the encoder's instruction by up to 1.0 CRF - so the shipped default is 1,
/// upstream's choice; 2 and 3 stay for anyone who wants to pay less time
/// for that (see `docs/auto-boost-v21.md`).
pub(crate) const METRIC_SAMPLE_STEP: u64 = 1;

/// Upper bound on parallel scoring workers (each vspipe decodes the
/// source and the fast pass itself; more is memory for no gain).
pub const MAX_SCORING_JOBS: usize = 8;

/// Auto count for scoring workers when a GPU denoiser is in the chain.
/// A controlled N-sweep over the real metrics pipeline, 2026-12-08 (RTX
/// 4080 SUPER, Riddick 4K clip, `docs/scoring-parallel-vship.md`),
/// plateaued past two workers (1/2/4/6 = 26.5/39.7/39.3/38.2
/// sampled-fps aggregate), and the 2026-12-09 real-job follow-up found
/// auto=2 no better end to end while it visibly slows the grain-table
/// analysis that runs beside the fast pass and the scoring
/// (`docs/grain-scoring-overlap.md`) - so auto is a single worker. A manual count stays
/// honoured (up to `MAX_SCORING_JOBS`, under the VRAM ceiling): sessions
/// do vary, and many-core users can climb.
pub const GPU_SCORING_AUTO_WORKERS: usize = 1;

/// Auto-Boost options, persisted inside `EncodeSettings`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoBoostSettings {
    pub enabled: bool,
    /// Encoder preset of the analysis encode (fast pass): **10**, what
    /// upstream Auto-Boost-Essential v2.1 runs (`--preset 10`). The
    /// Essential fork treats `--speed` as overriding the preset, so the
    /// fast pass sends `--preset N` INSTEAD of the word
    /// (`encode::use_fast_pass_preset`). Lower presets analyse slightly
    /// better for a lot more time; values outside 2..=13 fall back to 10.
    pub fast_preset: u8,
    /// Frames scored per metric sample (`clip[::N]`). Default 1 (every
    /// frame, upstream v2.1's choice - and the measured one, see
    /// `METRIC_SAMPLE_STEP`); 2 and 3 stay for shorter scoring passes.
    /// The removed `metric` field of earlier versions needs no migration:
    /// serde ignores the key of an old `settings.json` / profile / job file.
    pub sample_step: u32,
    /// Parallel scoring processes (vspipe workers over frame ranges).
    /// Default **1**: the measured pipelines plateau at one worker for
    /// the GPU metric and for a GPU denoiser, and a single worker keeps
    /// the overlapped grain analysis fast (`docs/scoring-parallel-
    /// vship.md`, `docs/grain-scoring-overlap.md`). 0 = auto: one per
    /// core, capped at `MAX_SCORING_JOBS` - a manual count stays
    /// honoured too, many-core users can still climb.
    pub scoring_jobs: u32,
    /// Split the fast pass over several `vspipe -s/-e | SvtAv1EncApp`
    /// segment processes (merged back into one IVF). Off by default:
    /// every segment starts with its own keyframe, which adds a few zone
    /// boundaries to the final encode (their neighbour CRFs are nearly
    /// always identical, so the picture impact is nil - but it is a
    /// difference). Pays off mainly with a GPU denoiser in the chain.
    pub fastpass_parallel: bool,
    /// Fast-pass workers: 0 = auto (sized by free VRAM with FFT3D, half
    /// the cores otherwise, cap `MAX_FASTPASS_JOBS`). A manual count is
    /// honoured up to `MAX_FASTPASS_JOBS_MANUAL` without checking it
    /// against memory - with FFT3D each worker loads ~2 GiB of device
    /// buffers at 4K, so an ambitious count can exhaust VRAM or RAM.
    pub fastpass_workers: u32,
    /// Stronger correction: multiplier 5 instead of 4, and CRF moves of
    /// up to +-8 instead of +-5 (upstream `--aggressive`).
    pub aggressive: bool,
    /// Allows CRF moves of +-10 instead of +-5 (upstream `--unshackle`).
    pub unshackle: bool,
    /// One-shot checkbox from the Auto-Boost page: the encode that
    /// starts (or the job that gets queued) while it is on skips the
    /// analysis cache and the `.abtemp` resume and redoes the fast pass
    /// and the scoring - the fresh results then replace the cached
    /// entry. The app clears the flag as soon as something consumes it,
    /// and profiles never save it, so the cached fast path cannot be
    /// switched off by surprise. It is deliberately NOT part of the
    /// analysis cache signature: it says *not* to look, not *what* was
    /// analysed.
    pub force_new: bool,
}

impl Default for AutoBoostSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            fast_preset: 10,
            sample_step: METRIC_SAMPLE_STEP as u32,
            scoring_jobs: 1,
            fastpass_parallel: false,
            fastpass_workers: 0,
            aggressive: false,
            unshackle: false,
            force_new: false,
        }
    }
}

impl AutoBoostSettings {
    /// The fast pass preset: a value outside the encoder's sane range
    /// (2..=13; below 2 there is no reason for an analysis encode, above
    /// 13 the encoder rejects it) or missing from an old file falls back
    /// to upstream's 10.
    pub fn fast_preset_clamped(self) -> u8 {
        match self.fast_preset {
            2..=13 => self.fast_preset,
            _ => 10,
        }
    }

    /// The sampling step, clamped to 1..8 (0 or absurd values from an
    /// edited job file fall back to the upstream 3).
    pub fn sample_step_clamped(self) -> u64 {
        match self.sample_step {
            1..=8 => self.sample_step as u64,
            _ => METRIC_SAMPLE_STEP,
        }
    }

    /// Effective number of scoring worker processes: `detected_cores`
    /// for auto (0), user values clamped to 1..`MAX_SCORING_JOBS`.
    /// (Earlier versions also forced a single worker for the GPU metric -
    /// VShip ran its own streams; with XPSNR only, that case is gone.)
    pub fn scoring_jobs_resolved(self, detected_cores: usize) -> usize {
        self.wanted_scoring_jobs(detected_cores)
    }

    fn wanted_scoring_jobs(self, detected_cores: usize) -> usize {
        match self.scoring_jobs {
            0 => detected_cores,
            n => n as usize,
        }
        .clamp(1, MAX_SCORING_JOBS)
    }

    /// Scoring workers when a GPU denoiser (FFT3D) is in the chain.
    /// FFT3dNeoCL serializes frames inside a process (one OpenCL queue,
    /// `num_streams` fixed at 1) and waits on CPU<->GPU transfers, so
    /// one worker keeps the card at ~14% and separate vspipe processes
    /// (separate contexts) can overlap - 2026-12-07 measured a scaling
    /// curve up to 4 workers (`docs/fft3d-performance.md`). A controlled
    /// N-sweep over the whole scoring pipeline on 2026-12-08
    /// (`docs/scoring-parallel-vship.md`) instead plateaued past two,
    /// and the real-job follow-up (2026-12-09) found no end-to-end gain
    /// over one worker while the overlapped grain analysis slows down,
    /// so the **auto** count is `GPU_SCORING_AUTO_WORKERS` (1); a manual
    /// count is still honoured, since whether scaling continues past 1
    /// seems to depend on the session and on the machine (many-core
    /// CPUs). **Free VRAM is always the hard ceiling**:
    /// each worker loads ~2.1 GiB of device buffers at 4K (measured
    /// 1269+323+323 MiB), and `vram_free_mib = None` (unknown, or no
    /// DXGI) keeps the old crash-proof single worker.
    pub fn gpu_denoise_scoring_jobs(
        self,
        detected_cores: usize,
        vram_free_mib: Option<u64>,
        denoise_pixels: u64,
    ) -> usize {
        let mut wanted = self.wanted_scoring_jobs(detected_cores);
        if self.scoring_jobs == 0 {
            wanted = wanted.min(GPU_SCORING_AUTO_WORKERS);
        }
        let Some(free) = vram_free_mib.filter(|f| *f >= 1536) else {
            return 1;
        };
        // Conservative VRAM cost per worker: 400 MiB per megapixel of
        // the frames the denoiser receives (measured ~2.1 GiB at
        // 6.1 MP with three planes, bt=5, plus per-process overhead),
        // with 512 MiB of free VRAM kept in reserve for the desktop.
        let per_worker_mib = (denoise_pixels / 1_000_000).max(2) * 400;
        let by_vram = (free.saturating_sub(512) / per_worker_mib).max(1) as usize;
        wanted.min(by_vram)
    }

    /// Effective number of fast-pass segment workers (see
    /// [`AutoBoostSettings::fastpass_parallel`]). The 600-frame floor
    /// applies to manual counts too: splitting a short pass only adds
    /// keyframes, the worker start-up eats any gain.
    pub fn fastpass_jobs_resolved(
        self,
        detected_cores: usize,
        gpu_denoise: bool,
        vram_free_mib: Option<u64>,
        denoise_pixels: u64,
        nframes: u64,
    ) -> usize {
        if !self.fastpass_parallel {
            return 1;
        }
        match self.fastpass_workers {
            0 => fastpass_jobs(
                detected_cores,
                gpu_denoise,
                vram_free_mib,
                denoise_pixels,
                nframes,
            ),
            _ if nframes < 600 => 1,
            n => (n as usize).clamp(1, MAX_FASTPASS_JOBS_MANUAL),
        }
    }

    /// How many fast-pass workers the free VRAM could hold with a GPU
    /// denoiser in the chain - for the UI's manual-count memory warning.
    /// `None` = no GPU denoiser (nothing VRAM-bound to warn about) or
    /// VRAM unknown.
    pub fn fastpass_vram_fit(
        gpu_denoise: bool,
        vram_free_mib: Option<u64>,
        denoise_pixels: u64,
    ) -> Option<usize> {
        if !gpu_denoise {
            return None;
        }
        let free = vram_free_mib.filter(|f| *f >= 1536)?;
        let per_worker_mib = (denoise_pixels / 1_000_000).max(2) * 400;
        Some(((free.saturating_sub(512) / per_worker_mib) as usize).max(1))
    }
}

/// VapourSynth budget for one scoring worker process (what the metrics
/// `.vpy` pins as `core.num_threads` / `core.max_cache_size`).
#[derive(Debug, Clone, Copy)]
pub struct WorkerBudget {
    pub threads: usize,
    pub cache_mib: u64,
}

/// Compute the per-worker budget. `vspipe` defaults to one scheduler
/// thread per core and every in-flight frame pair is pinned RAM (~25 MB
/// at 4K 10-bit), so with several workers each process must shrink or
/// they thrash ("Memory usage still over the limit" flushes - measured
/// on a 4K HDR sample). Cache share: a third of the per-worker RAM
/// slice, clamped so a lone worker still holds a useful window.
/// `core.num_threads` and `core.max_cache_size` are both settable in
/// the bundled R82 (verified; `core.max_threads` does not exist).
pub fn scoring_worker_budget(cores: usize, workers: usize, total_ram_mib: u64) -> WorkerBudget {
    let workers = workers.max(1) as u64;
    WorkerBudget {
        threads: (cores.max(1) as u64 / workers).max(1) as usize,
        cache_mib: (total_ram_mib / workers / 3).clamp(512, 3072),
    }
}

/// Splits `samples` scored frames into up to `jobs` contiguous inclusive
/// `[first, last]` sample ranges of equal size (what `vspipe -s/-e`
/// expects, indexing the sampled clip). Never yields empty ranges, so
/// with few samples there are fewer chunks than jobs.
pub fn sample_chunks(samples: u64, jobs: usize) -> Vec<(u64, u64)> {
    if samples == 0 {
        return Vec::new();
    }
    let per = samples.div_ceil(jobs.max(1) as u64);
    (0..samples)
        .step_by(per as usize)
        .map(|s| (s, (s + per - 1).min(samples - 1)))
        .collect()
}

/// Cap on automatic parallel fast-pass workers: throughput scaled
/// near-linearly to 4 concurrent vspipe+encoder processes on the test
/// box (RTX 4080 SUPER, 16 threads) before RAM and disk contention
/// flatten it, and 4 already turns a ~46 s aged-state fast pass into
/// ~15 s. Going higher buys little and risks VRAM.
/// See `docs/fft3dneocl-diagnostic.md`.
pub const MAX_FASTPASS_JOBS: usize = 4;

/// Hard cap for a manually requested fast-pass worker count. The auto
/// sizing stops at `MAX_FASTPASS_JOBS` (the only curve measured); above
/// it the user chooses knowingly - the UI warns that memory may not
/// cover it (each FFT3D worker loads ~2 GiB of device buffers at 4K).
pub(crate) const MAX_FASTPASS_JOBS_MANUAL: usize = 8;

/// Worker count for the Auto-Boost fast pass (each one runs
/// `vspipe -s/-e | SvtAv1EncApp` on its own frame range, merged back into
/// one IVF). Only the `.vpy` (filter) path parallelises: without filters
/// the pass is a plain multi-threaded encode with no per-frame GPU stall.
///
/// `gpu_denoise` picks the sizing rule, matching the two fast-pass shapes
/// measured 2026-12-08:
/// - **GPU denoiser** (FFT3D): one process caps at ~30 fps because it
///   serialises per-frame GPU submits and blocks on pageable copies, while
///   separate OpenCL contexts overlap on the idle card (~4x at 4 workers) -
///   so the limit is free VRAM, same 400 MiB/megapixel rule as scoring,
///   never more than `MAX_FASTPASS_JOBS`. `vram_free_mib = None` (no DXGI)
///   keeps the safe single worker.
/// - **Filters only** (crop/resize, no GPU): vspipe is CPU-cheap and the
///   encoder is the work; two workers already saturate the card-free CPU
///   unless there are cores to spare, so cap at half the cores.
///
/// A very short pass is not split (worker start-up - OpenCL context plus
/// first kernels ~1-2 s - would eat the whole gain).
pub(crate) fn fastpass_jobs(
    cores: usize,
    gpu_denoise: bool,
    vram_free_mib: Option<u64>,
    denoise_pixels: u64,
    nframes: u64,
) -> usize {
    if nframes < 600 {
        return 1;
    }
    if !gpu_denoise {
        return (cores / 2).clamp(1, MAX_FASTPASS_JOBS);
    }
    let Some(free) = vram_free_mib.filter(|f| *f >= 1536) else {
        return 1;
    };
    let per_worker_mib = (denoise_pixels / 1_000_000).max(2) * 400;
    let by_vram = (free.saturating_sub(512) / per_worker_mib) as usize;
    by_vram.clamp(1, MAX_FASTPASS_JOBS)
}

/// Concatenates the `vspipe -j` outputs of the parallel scoring workers
/// (in chunk order) into one document with the shape the single-process
/// props.json has, so stage 3 is unaware of the chunking.
pub fn merge_props_json(texts: impl Iterator<Item = String>) -> Result<String, String> {
    let mut all: Vec<serde_json::Value> = Vec::new();
    for (i, text) in texts.enumerate() {
        let mut frames: Vec<serde_json::Value> = serde_json::from_str(&text).map_err(|e| {
            format!("scoring worker {i} wrote no valid props ({e}) - rerun the scoring stage")
        })?;
        all.append(&mut frames);
    }
    serde_json::to_string_pretty(&all).map_err(|e| format!("merging props: {e}"))
}

/// Counts the complete frame objects written so far into a `vspipe -j`
/// props.json while it is still being written: one compact JSON object
/// per line (verified with the bundled vspipe). The trailing `]` and a
/// partially written last line simply do not match.
pub fn count_props_frames(text: &str) -> u64 {
    text.lines()
        .filter(|l| {
            let l = l.trim();
            l.starts_with('{') && (l.ends_with('}') || l.ends_with("},"))
        })
        .count() as u64
}

/// Every XPSNR plane is capped at this many dB before weighting, exactly
/// like upstream v2.1 (`min(score, 60.0)`). It keeps a near-perfect frame
/// (an identical pair gives an infinite XPSNR, which vs-zip reports as
/// `null`) from pulling a scene's median out of the usable range.
pub(crate) const XPSNR_PLANE_CAP: f64 = 60.0;

/// Combines the three XPSNR planes the way upstream v2.1 does: cap each
/// plane at [`XPSNR_PLANE_CAP`] dB, convert to MSE, weight
/// `(4*Y + U + V) / 6`, back to dB.
pub(crate) fn weighted_xpsnr(y: f64, u: f64, v: f64) -> f64 {
    let capped = |s: f64| s.min(XPSNR_PLANE_CAP);
    let weighted = (4.0 * 10f64.powf(-capped(y) / 10.0)
        + 10f64.powf(-capped(u) / 10.0)
        + 10f64.powf(-capped(v) / 10.0))
        / 6.0;
    -10.0 * weighted.log10()
}

/// The reference upstream v2.1 uses for one scene **and** for the whole
/// encode: the median (Python `statistics.median` - the middle value, or
/// the mean of the two middle ones for an even count). Unlike the old
/// mean + 15th percentile pair, a median needs no clamping of negative
/// or extreme scores. An empty slice is 0.0 (no scene, no adjustment).
pub fn median(scores: &[f64]) -> f64 {
    if scores.is_empty() {
        return 0.0;
    }
    let mut sorted: Vec<f64> = scores.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    }
}

/// The quarter-step rounding of upstream v2.1, `round(x * 4) / 4` with
/// Python's round-half-to-even (`0.125 -> 0.0`, `0.375 -> 0.5`).
fn quarter_round(value: f64) -> f64 {
    (value * 4.0).round_ties_even() / 4.0
}

/// Final CRF of one scene, the upstream v2.1 formula:
/// `adjustment = (global_median - scene_median) * multiplier` (4.0, or 5.0
/// when `aggressive`), clamped to +-5 (+-8 aggressive, +-10 when
/// `unshackle`), rounded to quarter CRF steps, then
/// `new_crf = base_crf - adjustment` bounded to the encoder's 1..=70
/// (the same legal CRF range as `--cqp`).
///
/// Note this is a plain **difference** of dB scores, where v2.0 used a
/// ratio: the measured consequence for the analysis cache is in
/// `docs/auto-boost-v21.md`.
pub(crate) fn scene_crf(
    scene_median: f64,
    global_median: f64,
    base_crf: f64,
    aggressive: bool,
    unshackle: bool,
) -> f64 {
    let multiplier = if aggressive { 5.0 } else { 4.0 };
    let limit = if unshackle {
        10.0
    } else if aggressive {
        8.0
    } else {
        5.0
    };
    let raw = (global_median - scene_median) * multiplier;
    let adjustment = quarter_round(raw.clamp(-limit, limit));
    (base_crf - adjustment).clamp(CRF_RANGE.0, CRF_RANGE.1)
}

/// The CRF bounds upstream v2.1 clamps every zone to (`max(1.0,
/// min(70.0, ...))`).
const CRF_RANGE: (f64, f64) = (1.0, 70.0);

/// Expands per-sample scores back to per-frame (`clip[::step]` was used):
/// each sample covers `step` frames.
pub fn samples_to_frames(samples: &[f64], step: u64) -> Vec<f64> {
    let step = step.max(1) as usize;
    let mut out = Vec::with_capacity(samples.len() * step);
    for s in samples {
        for _ in 0..step {
            out.push(*s);
        }
    }
    out
}

/// Generates the zones from the keyframe list and the per-frame scores.
/// `keyframes` must be sorted and start at 0 (see `parse_keyframe_pts`).
/// Scenes are half-open `[start, next_start)`; the last one ends at
/// `nframes`, zone ends are inclusive like `--zones` expects.
pub fn generate_zones(
    keyframes: &[u64],
    nframes: u64,
    frame_scores: &[f64],
    base_crf: f64,
    aggressive: bool,
    unshackle: bool,
) -> Vec<Zone> {
    if keyframes.is_empty() || frame_scores.is_empty() || nframes == 0 {
        return Vec::new();
    }
    let last_frame = nframes as usize;
    let global_median = median(&frame_scores[..last_frame.min(frame_scores.len())]);
    let mut zones = Vec::with_capacity(keyframes.len());
    for (i, &start) in keyframes.iter().enumerate() {
        if start >= nframes {
            break;
        }
        let end = if i + 1 < keyframes.len() {
            keyframes[i + 1].min(nframes).max(start + 1)
        } else {
            nframes
        };
        let slice = &frame_scores[start as usize..(end as usize).min(frame_scores.len())];
        if slice.is_empty() {
            continue;
        }
        zones.push(Zone {
            start,
            end: end - 1,
            quality: scene_crf(
                median(slice),
                global_median,
                base_crf,
                aggressive,
                unshackle,
            ),
        });
    }
    zones
}

/// Parses `ffprobe -skip_frame nokey -show_entries frame=pts -of csv=p=0`
/// output into frame indices: unique, sorted, always starting at 0.
pub fn parse_keyframe_pts(text: &str) -> Vec<u64> {
    let mut frames: Vec<u64> = Vec::new();
    for line in text.lines() {
        if let Some(n) = line
            .trim()
            .split(',')
            .next()
            .and_then(|w| w.trim().parse::<i64>().ok())
        {
            if n >= 0 {
                let n = n as u64;
                if frames.last() != Some(&n) {
                    frames.push(n);
                }
            }
        }
    }
    frames.sort_unstable();
    frames.dedup();
    if frames.first() != Some(&0) {
        frames.insert(0, 0);
    }
    frames
}

/// Parses one stderr line of `vspipe -p` ("Frame: 12/168") for the metrics
/// progress bar.
pub fn parse_vspipe_progress(line: &str) -> Option<(u64, u64)> {
    let rest = line.trim().strip_prefix("Frame:")?;
    let (done, total) = rest.trim().split_once('/')?;
    let done = done.trim().parse().ok()?;
    let total = total.trim().parse().ok()?;
    Some((done, total))
}

/// Extracts the per-frame XPSNR scores from the JSON written by `vspipe -j`.
/// An infinite score (an identical frame pair) arrives as `null` and
/// becomes [`XPSNR_PLANE_CAP`], the value upstream's `min(score, 60)` cap
/// would give it.
pub fn scores_from_props_json(json_text: &str) -> Result<Vec<f64>, String> {
    let frames: Vec<serde_json::Value> =
        serde_json::from_str(json_text).map_err(|e| format!("metric json: {e}"))?;
    let mut scores = Vec::with_capacity(frames.len());
    for (i, frame) in frames.iter().enumerate() {
        let number = |key: &str| -> Result<f64, String> {
            match frame.get(key) {
                Some(serde_json::Value::Number(n)) => n
                    .as_f64()
                    .ok_or_else(|| format!("frame {i}: {key} is not a float")),
                Some(serde_json::Value::Null) => Ok(XPSNR_PLANE_CAP),
                _ => Err(format!("frame {i}: missing {key}")),
            }
        };
        let y = number("XPSNR_Y")?;
        let u = number("XPSNR_U")?;
        let v = number("XPSNR_V")?;
        scores.push(weighted_xpsnr(y, u, v));
    }
    Ok(scores)
}

/// What stages of the pipeline are complete, so an interrupted job can
/// resume. Persisted as JSON next to the fast pass.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoostState {
    /// Highest finished stage: 1 = fast pass, 2 = metrics, 3 = zones.
    pub stage: u32,
    /// Frames in the fast pass (metrics must line up).
    pub nframes: u64,
    /// The metric sampling step props.json was produced with. Stored so a
    /// resume expands the old samples with the right step even if the
    /// setting changed in between; state files written before this field
    /// existed were made with 3 (the shipped default then), so the serde
    /// fallback below is deliberately NOT the current default.
    #[serde(default = "default_sample_step")]
    pub sample_step: u64,
    /// The scene starts probed from the fast pass (stage 3+ reads them).
    /// Recorded because the multi-GB fast pass itself is dropped once the
    /// analysis is known: a resume of a finished analysis needs the scene
    /// list, not the video. State files written before this field existed
    /// re-probe it (they still have the fast pass).
    #[serde(default)]
    pub keyframes: Vec<u64>,
    /// The analysis cache signature (`boostcache::analysis_signature`)
    /// that produced this state. A resume folder may only be reused while
    /// it matches - otherwise an old crop or denoise silently feeds old
    /// scores. Empty = written before this check existed: redo once.
    #[serde(default)]
    pub signature: String,
    /// Generated zones (stage 3+).
    pub zones: Vec<Zone>,
}

/// The fallback for a `boost-state.json` written BEFORE the `sample_step`
/// field existed. Those scores were produced at the step shipped then (3),
/// not at today's default - expanding them at 1 would misalign every
/// sample against the frame grid. Do not "fix" this to METRIC_SAMPLE_STEP.
fn default_sample_step() -> u64 {
    3
}

impl Default for BoostState {
    fn default() -> Self {
        Self {
            stage: 0,
            nframes: 0,
            sample_step: METRIC_SAMPLE_STEP,
            keyframes: Vec::new(),
            signature: String::new(),
            zones: Vec::new(),
        }
    }
}

impl BoostState {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn from_json(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok()
    }
}

/// Human-readable zone summary for the log (e.g. CRF range).
pub fn zones_summary(zones: &[Zone]) -> String {
    let Some(first) = zones.first() else {
        return "no zones".to_string();
    };
    let mut lo = first.quality;
    let mut hi = first.quality;
    for z in zones {
        lo = lo.min(z.quality);
        hi = hi.max(z.quality);
    }
    format!(
        "{} zones, CRF {} to {}",
        zones.len(),
        format_quarter(lo),
        format_quarter(hi)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_file_written_before_force_new_loads_with_it_off() {
        // Old job/profile JSON never mentions force_new - the container's
        // #[serde(default)] must fill in false, never fail to parse. It also
        // still carries the `metric` key of the versions that had a metric
        // choice: a dropped field must be ignored, not an error.
        let s: AutoBoostSettings =
            serde_json::from_str(r#"{"enabled": true, "metric": "Ssimulacra2"}"#).unwrap();
        assert!(s.enabled);
        assert!(!s.force_new);
    }

    fn zone_quality(zones: &[Zone]) -> Vec<f64> {
        zones.iter().map(|z| z.quality).collect()
    }

    #[test]
    fn median_matches_python_statistics_median() {
        assert_eq!(median(&[]), 0.0);
        assert_eq!(median(&[5.0]), 5.0);
        approx(median(&[1.0, 2.0, 3.0]), 2.0, "odd count");
        approx(
            median(&[3.0, 1.0, 4.0, 2.0]),
            2.5,
            "even count averages the pair",
        );
        approx(
            median(&[-5.0, 40.0, 41.0, 42.0, 43.0]),
            41.0,
            "outliers ignored",
        );
    }

    #[test]
    fn quarter_rounding_is_bankers_like_python_round() {
        // Upstream: `round(adjustment * 4.0) / 4.0`, and Python's round()
        // is half-to-even. 0.125 and 0.375 are exact in binary, so the tie
        // is real, not a float accident.
        approx(quarter_round(0.125), 0.0, "0.5 rounds to the even 0");
        approx(quarter_round(0.375), 0.5, "1.5 rounds to the even 2");
        approx(quarter_round(-0.125), 0.0, "negative tie");
        approx(quarter_round(1.3), 1.25, "plain nearest");
    }

    #[test]
    fn weighted_xpsnr_matches_documented_formula() {
        // Identical planes: weighting is neutral.
        approx(weighted_xpsnr(30.0, 30.0, 30.0), 30.0, "equal planes");
        // Upstream v2.1: (4*10^(-Y/10) + 10^(-U/10) + 10^(-V/10)) / 6,
        // then -10*log10. Hand value for (20, 10, 30): 16.2893... dB
        // (the same number the old 255^2 formulation produced - the
        // factors cancel).
        approx(
            weighted_xpsnr(20.0, 10.0, 30.0),
            16.289321377282636,
            "formula",
        );
    }

    #[test]
    fn weighted_xpsnr_caps_every_plane_at_60_db() {
        // A lossless plane (infinite XPSNR) must not run away: every plane
        // is capped before weighting, so 1000 dB behaves like the cap.
        approx(
            weighted_xpsnr(1000.0, 20.0, 20.0),
            weighted_xpsnr(60.0, 20.0, 20.0),
            "luma plane capped",
        );
        approx(weighted_xpsnr(90.0, 90.0, 90.0), 60.0, "all planes capped");
    }

    #[test]
    fn scene_crf_moves_clamps_and_bounds() {
        // (global - scene) * 4: a scene 0.5 dB below the reference gets
        // 2 CRF more bits.
        approx(
            scene_crf(24.5, 25.0, 30.0, false, false),
            28.0,
            "0.5 dB down",
        );
        approx(scene_crf(25.5, 25.0, 30.0, false, false), 32.0, "0.5 dB up");
        approx(
            scene_crf(24.9375, 25.0, 30.0, false, false),
            29.75,
            "quarter quantization (0.0625 dB below * 4 = 0.25)",
        );
        // Limits: +-5 normal, +-8 aggressive (also a steeper 5x multiplier),
        // +-10 when unshackled - unshackle wins over aggressive, like
        // upstream's `10 if unshackle else (8 if aggressive else 5)`.
        approx(scene_crf(0.0, 25.0, 30.0, false, false), 25.0, "clamped -5");
        approx(
            scene_crf(0.0, 25.0, 30.0, true, false),
            22.0,
            "aggressive -8",
        );
        approx(
            scene_crf(0.0, 25.0, 30.0, true, true),
            20.0,
            "unshackled -10",
        );
        approx(
            scene_crf(50.0, 25.0, 30.0, false, false),
            35.0,
            "clamped +5",
        );
        // The CRF itself never leaves the encoder's legal 1..=70 - v2.0
        // could ask for CRF 0.25 or 80 out of a base near the border.
        approx(scene_crf(10.0, 25.0, 2.0, true, true), 1.0, "low bound");
        approx(scene_crf(40.0, 25.0, 69.0, true, true), 70.0, "high bound");
    }

    #[test]
    fn generate_zones_slices_scenes() {
        // 3 scenes: [0..100), [100..200), [200..250). Scene 2 scores 20 dB
        // under the global median of 30 dB -> the clamp gives it the full
        // -5 CRF; the two 30 dB scenes stay exactly at the base CRF.
        let mut scores = vec![30.0; 250];
        for s in &mut scores[100..200] {
            *s = 10.0;
        }
        let zones = generate_zones(&[0, 100, 200], 250, &scores, 30.0, false, false);
        assert_eq!(zones.len(), 3);
        assert_eq!(zones[0].start, 0);
        assert_eq!(zones[0].end, 99);
        assert_eq!(zones[1].start, 100);
        assert_eq!(
            zones[2].end, 249,
            "last zone is inclusive to the last frame"
        );
        assert_eq!(zone_quality(&zones), vec![30.0, 25.0, 30.0]);
    }

    #[test]
    fn generate_zones_handles_edge_cases() {
        assert!(generate_zones(&[], 100, &[1.0; 100], 30.0, false, false).is_empty());
        assert!(generate_zones(&[0], 0, &[1.0], 30.0, false, false).is_empty());
        // Keyframes past the frame count are ignored; a short score list is
        // not indexed out of bounds.
        let zones = generate_zones(&[0, 50, 400], 100, &[20.0; 60], 30.0, false, false);
        assert_eq!(zones.len(), 2);
        assert_eq!(zones[1].end, 99);
    }

    #[test]
    fn keyframe_parsing_is_sane() {
        assert_eq!(parse_keyframe_pts("0\n72\n120\n"), vec![0, 72, 120]);
        // Missing leading 0 is repaired, junk and duplicates dropped.
        assert_eq!(parse_keyframe_pts("72\n72\nabc\n120\n"), vec![0, 72, 120]);
        assert_eq!(parse_keyframe_pts(""), vec![0]);
    }

    #[test]
    fn vspipe_progress_lines_parse() {
        assert_eq!(parse_vspipe_progress("Frame: 12/168"), Some((12, 168)));
        assert_eq!(parse_vspipe_progress("  Frame: 3/3  "), Some((3, 3)));
        assert_eq!(parse_vspipe_progress("Output 30 frames"), None);
    }

    #[test]
    fn scores_from_props_maps_infinity_to_the_plane_cap() {
        let json = r#"[
            {"XPSNR_Y": null, "XPSNR_U": null, "XPSNR_V": null},
            {"XPSNR_Y": 30.0, "XPSNR_U": 30.0, "XPSNR_V": 30.0}
        ]"#;
        let scores = scores_from_props_json(json).unwrap();
        approx(scores[0], 60.0, "null (identical frame) -> the 60 dB cap");
        approx(scores[1], 30.0, "equal planes stay 30");

        assert!(scores_from_props_json(r#"[{"XPSNR_Y": 1.0}]"#).is_err());
    }

    #[test]
    fn samples_expand_to_frames() {
        assert_eq!(
            samples_to_frames(&[1.0, 2.0], 3),
            vec![1.0, 1.0, 1.0, 2.0, 2.0, 2.0]
        );
        assert_eq!(samples_to_frames(&[1.0], 0), vec![1.0]);
    }

    #[test]
    fn state_round_trips() {
        let state = BoostState {
            stage: 3,
            nframes: 491,
            sample_step: 3,
            keyframes: vec![0, 240],
            signature: "algo=boost-v2.1;step=3".to_string(),
            zones: vec![Zone {
                start: 0,
                end: 99,
                quality: 28.25,
            }],
        };
        assert_eq!(BoostState::from_json(&state.to_json()), Some(state));
        assert_eq!(BoostState::from_json("not json"), None);
    }

    #[test]
    fn state_written_before_sample_step_stays_compatible() {
        // Old boost-state.json files have no sample_step: they were
        // produced with 3 (the shipped default then), which is what the
        // serde fallback pins - NOT the current METRIC_SAMPLE_STEP.
        let old = r#"{"stage":2,"nframes":1507,"zones":[]}"#;
        let state = BoostState::from_json(old).unwrap();
        assert_eq!(state.sample_step, 3);
    }

    #[test]
    fn count_props_frames_tracks_incremental_writes() {
        // Shape written by vspipe -j while it runs: one object per line,
        // no closing bracket yet; the half-written last line must not count.
        let partial =
            "[\n{\"XPSNR_Y\": 40.1, \"XPSNR_U\": 44.0, \"XPSNR_V\": 45.2},\n{\"XPSNR_Y\": 39";
        assert_eq!(count_props_frames(partial), 1);
        let more = "[\n{\"a\":1},\n{\"a\":2},\n{\"a\":3}\n]";
        assert_eq!(count_props_frames(more), 3);
        assert_eq!(count_props_frames(""), 0);
        assert_eq!(count_props_frames("[\n"), 0);
    }

    #[test]
    fn sample_step_setting_defaults_and_clamps() {
        // 1 = every frame (upstream v2.1's choice, and the measured default:
        // the step probe found 1-in-3 moved two scenes up to 1 CRF).
        assert_eq!(AutoBoostSettings::default().sample_step_clamped(), 1);
        // Old job files without the field get the shipped default too - a
        // job re-scores anyway, so no old-samples hazard here (the hazard
        // is for resume state files, pinned in the test below).
        let legacy: AutoBoostSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.sample_step_clamped(), 1);
        assert_eq!(
            AutoBoostSettings {
                sample_step: 3,
                ..Default::default()
            }
            .sample_step_clamped(),
            3
        );
        assert_eq!(
            AutoBoostSettings {
                sample_step: 0,
                ..Default::default()
            }
            .sample_step_clamped(),
            1
        );
        assert_eq!(
            AutoBoostSettings {
                sample_step: 99,
                ..Default::default()
            }
            .sample_step_clamped(),
            1
        );
    }

    #[test]
    fn scoring_jobs_resolves_auto_and_clamps() {
        let auto = AutoBoostSettings::default();
        // The shipped default is a single worker (measured plateaus,
        // docs/scoring-parallel-vship.md); 0 stays available as auto.
        assert_eq!(auto.scoring_jobs, 1);
        // Old job files without the field land on the same single worker.
        let legacy: AutoBoostSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.scoring_jobs, 1);
        let zero = AutoBoostSettings {
            scoring_jobs: 0,
            ..Default::default()
        };
        assert_eq!(zero.scoring_jobs_resolved(16), 8); // capped
        assert_eq!(zero.scoring_jobs_resolved(3), 3);
        assert_eq!(zero.scoring_jobs_resolved(0), 1); // never 0 workers
        let two = AutoBoostSettings {
            scoring_jobs: 2,
            ..Default::default()
        };
        assert_eq!(two.scoring_jobs_resolved(16), 2);
        assert_eq!(
            AutoBoostSettings {
                scoring_jobs: 99,
                ..Default::default()
            }
            .scoring_jobs_resolved(16),
            MAX_SCORING_JOBS
        );
    }

    #[test]
    fn gpu_denoise_jobs_auto_uses_a_single_worker() {
        let auto = AutoBoostSettings::default();
        // Auto is one worker whatever the machine: the 2026-12-08 N-sweep
        // plateaued past two (RTX 4080 SUPER, 4K) and the 2026-12-09
        // real-job follow-up saw no end-to-end gain over one while the
        // overlapped grain analysis slowed down.
        assert_eq!(
            auto.gpu_denoise_scoring_jobs(16, Some(11_776), 3840 * 1600),
            GPU_SCORING_AUTO_WORKERS
        );
        // Unknown VRAM or a nearly-full card: the old crash-proof single worker.
        assert_eq!(auto.gpu_denoise_scoring_jobs(16, None, 3840 * 1600), 1);
        assert_eq!(
            auto.gpu_denoise_scoring_jobs(16, Some(1_200), 3840 * 1600),
            1
        );
        // Cheap frames do not lift the auto count either.
        assert_eq!(
            auto.gpu_denoise_scoring_jobs(16, Some(11_776), 1920 * 1080),
            GPU_SCORING_AUTO_WORKERS
        );
        // A user-set count is a request: honoured past the plateau (some
        // sessions do keep scaling, 2026-12-07), never above what VRAM fits.
        let many = AutoBoostSettings {
            scoring_jobs: 8,
            ..Default::default()
        };
        assert_eq!(
            many.gpu_denoise_scoring_jobs(16, Some(24_000), 3840 * 1600),
            MAX_SCORING_JOBS
        );
        assert_eq!(
            many.gpu_denoise_scoring_jobs(16, Some(6_000), 3840 * 1600),
            2
        );
        let one = AutoBoostSettings {
            scoring_jobs: 1,
            ..Default::default()
        };
        assert_eq!(
            one.gpu_denoise_scoring_jobs(16, Some(11_776), 3840 * 1600),
            1
        );
    }

    #[test]
    fn fastpass_jobs_sizes_by_cores_or_vram() {
        // Filters only (no GPU denoiser): half the cores, capped at 4.
        assert_eq!(fastpass_jobs(16, false, None, 0, 2000), 4);
        assert_eq!(fastpass_jobs(4, false, None, 0, 2000), 2);
        assert_eq!(fastpass_jobs(2, false, None, 0, 2000), 1);
        // GPU denoiser: sized by free VRAM (400 MiB/MP), capped at 4.
        assert_eq!(fastpass_jobs(16, true, Some(11_776), 3840 * 1600, 2000), 4);
        assert_eq!(fastpass_jobs(16, true, Some(6_000), 3840 * 1600, 2000), 2);
        // Unknown or nearly-full VRAM keeps the safe single worker.
        assert_eq!(fastpass_jobs(16, true, None, 3840 * 1600, 2000), 1);
        assert_eq!(fastpass_jobs(16, true, Some(1_200), 3840 * 1600, 2000), 1);
        // A short pass is never split (worker start-up eats the gain).
        assert_eq!(fastpass_jobs(16, true, Some(11_776), 3840 * 1600, 100), 1);
    }

    #[test]
    fn fastpass_parallel_defaults_off() {
        let auto = AutoBoostSettings::default();
        assert!(!auto.fastpass_parallel);
        assert_eq!(auto.fastpass_workers, 0);
        // Old job files without the fields stay on the single fast pass.
        let legacy: AutoBoostSettings = serde_json::from_str("{}").unwrap();
        assert!(!legacy.fastpass_parallel);
        assert_eq!(legacy.fastpass_workers, 0);
        // Off means off, whatever the machine could run.
        assert_eq!(
            auto.fastpass_jobs_resolved(16, true, Some(11_776), 3840 * 1600, 2000),
            1
        );
        let on = AutoBoostSettings {
            fastpass_parallel: true,
            ..Default::default()
        };
        assert_eq!(
            on.fastpass_jobs_resolved(16, true, Some(11_776), 3840 * 1600, 2000),
            4
        );
    }

    #[test]
    fn fastpass_manual_workers_honoured_and_bounded() {
        let six = AutoBoostSettings {
            fastpass_parallel: true,
            fastpass_workers: 6,
            ..Default::default()
        };
        // Manual beats the auto VRAM cap (6 instead of 4)...
        assert_eq!(
            six.fastpass_jobs_resolved(16, true, Some(11_776), 3840 * 1600, 2000),
            6
        );
        // ...but never past the hard manual cap.
        let many = AutoBoostSettings {
            fastpass_parallel: true,
            fastpass_workers: 99,
            ..Default::default()
        };
        assert_eq!(
            many.fastpass_jobs_resolved(16, true, Some(11_776), 3840 * 1600, 2000),
            MAX_FASTPASS_JOBS_MANUAL
        );
        // The short-pass floor applies to manual counts too.
        assert_eq!(
            six.fastpass_jobs_resolved(16, true, Some(11_776), 3840 * 1600, 300),
            1
        );
    }

    #[test]
    fn fastpass_vram_fit_for_the_ui_warning() {
        // No GPU denoiser: nothing VRAM-bound to warn about.
        assert_eq!(
            AutoBoostSettings::fastpass_vram_fit(false, Some(4096), 0),
            None
        );
        // Unknown VRAM: the UI must not invent a fit.
        assert_eq!(
            AutoBoostSettings::fastpass_vram_fit(true, None, 3840 * 1600),
            None
        );
        // 4K (6.14 MP -> 2400 MiB/worker) on a 16 GB card: 6 workers fit
        // the free VRAM - the fit is raw, the auto cap is a separate rule.
        assert_eq!(
            AutoBoostSettings::fastpass_vram_fit(true, Some(15_018), 3840 * 1600),
            Some(6)
        );
        // A nearly-full card fits one.
        assert_eq!(
            AutoBoostSettings::fastpass_vram_fit(true, Some(2_000), 3840 * 1600),
            Some(1)
        );
    }

    #[test]
    fn scoring_worker_budget_splits_threads_and_sizes_cache() {
        // 16 cores, 32 GB: 8 workers -> 2 threads each, ~1.3 GB cache each.
        let b = scoring_worker_budget(16, 8, 32_768);
        assert_eq!((b.threads, b.cache_mib), (2, 1_365));
        // Single worker keeps every core and a roomy (capped) cache.
        let b = scoring_worker_budget(16, 1, 32_768);
        assert_eq!((b.threads, b.cache_mib), (16, 3_072));
        // Tiny RAM: cache floor keeps one 4K pipeline from thrashing.
        let b = scoring_worker_budget(16, 8, 2_048);
        assert_eq!((b.threads, b.cache_mib), (2, 512));
        // Never 0 threads, whatever the machine reports.
        let b = scoring_worker_budget(1, 4, 4_096);
        assert_eq!((b.threads, b.cache_mib), (1, 512));
        let b = scoring_worker_budget(0, 0, 0);
        assert_eq!((b.threads, b.cache_mib), (1, 512));
    }

    #[test]
    fn sample_chunks_cover_the_samples_in_order() {
        assert_eq!(sample_chunks(0, 4), []);
        assert_eq!(sample_chunks(100, 1), [(0, 99)]);
        assert_eq!(
            sample_chunks(100, 4),
            [(0, 24), (25, 49), (50, 74), (75, 99)]
        );
        // Uneven split: last chunk shorter, no empty chunk.
        assert_eq!(sample_chunks(10, 3), [(0, 3), (4, 7), (8, 9)]);
        // Fewer samples than jobs: fewer chunks.
        assert_eq!(sample_chunks(2, 8), [(0, 0), (1, 1)]);
        // Exhaustive property: contiguous and complete.
        let chunks = sample_chunks(97, 5);
        assert_eq!(chunks[0].0, 0);
        assert_eq!(*chunks.last().unwrap(), (80, 96));
        for w in chunks.windows(2) {
            assert_eq!(w[0].1 + 1, w[1].0);
        }
        let total: u64 = chunks.iter().map(|(a, b)| b - a + 1).sum();
        assert_eq!(total, 97);
    }

    #[test]
    fn merge_props_json_concatenates_in_order() {
        let a = "[\n\t{\"XPSNR_Y\": 40.0, \"XPSNR_U\": 44.0, \"XPSNR_V\": 45.0},\n\t{\"XPSNR_Y\": 39.0, \"XPSNR_U\": 43.0, \"XPSNR_V\": 44.0}\n]";
        let b = "[\n\t{\"XPSNR_Y\": 38.0, \"XPSNR_U\": 42.0, \"XPSNR_V\": 43.0}\n]";
        let merged = merge_props_json(vec![a.to_string(), b.to_string()].into_iter()).unwrap();
        let scores = scores_from_props_json(&merged).unwrap();
        assert_eq!(scores.len(), 3);
        // Chunk order preserved: scores strictly descend (a's frames are
        // first, b's single worse frame last).
        assert!(scores[0] > scores[1] && scores[1] > scores[2], "{scores:?}");
        // A truncated worker file (cancelled hard) surfaces as an error.
        assert!(merge_props_json(vec!["[\n\t{\"XPSNR_Y\": 40".to_string()].into_iter()).is_err());
    }

    #[test]
    fn fast_preset_defaults_upstream_and_clamps() {
        assert_eq!(AutoBoostSettings::default().fast_preset_clamped(), 10);
        // A job/settings file written before this field existed (it stored
        // the `fast_speed` word) still loads: serde ignores the unknown key
        // and the struct default gives upstream's preset 10.
        let old: AutoBoostSettings =
            serde_json::from_str(r#"{"enabled": true, "fast_speed": "Faster"}"#).unwrap();
        assert!(old.enabled);
        assert_eq!(old.fast_preset_clamped(), 10);
        assert_eq!(
            AutoBoostSettings {
                fast_preset: 8,
                ..Default::default()
            }
            .fast_preset_clamped(),
            8
        );
        // An old edited file with an absurd value falls back to 10.
        assert_eq!(
            AutoBoostSettings {
                fast_preset: 0,
                ..Default::default()
            }
            .fast_preset_clamped(),
            10
        );
    }

    fn approx(value: f64, expected: f64, msg: &str) {
        assert!(
            (value - expected).abs() < 1e-6,
            "{msg}: {value} != {expected}"
        );
    }
}
