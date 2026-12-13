//! Auto-Boost-Essential quality-consistency pipeline (pure logic).
//!
//! The maths follows the upstream script
//! <https://github.com/nekotrix/auto-boost-algorithm> (MIT): encode a fast
//! pass, read its keyframes as scene boundaries, score every frame against
//! the source (XPSNR or SSIMULACRA2), then move each scene's CRF away from
//! the base value proportionally to how much its 15th-percentile score
//! deviates from the global average. This module is only the calculation:
//! the app drives the actual child processes.
//!
//! Metric facts verified on the bundled tools (2026-12):
//! - `vspipe -j props.json script.vpy --` writes one JSON object of frame
//!   properties per frame; vs-zip exposes `XPSNR_Y/U/V` and `SSIMULACRA2`
//!   (value `null` where the maths produced infinity).
//! - `ffprobe -skip_frame nokey -show_entries frame=pts` lists the keyframe
//!   frame numbers of the fast-pass IVF.

use serde::{Deserialize, Serialize};

use crate::encode::{format_quarter, Speed, Zone};

/// Frames evaluated per metric sample (`clip[::N]`, upstream skips 2 of 3).
pub(crate) const METRIC_SAMPLE_STEP: u64 = 3;

/// Perceptual metric used to score the fast pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum BoostMetric {
    /// vs-zip `XPSNR` (fast; the upstream default).
    #[default]
    Xpsnr,
    /// vs-zip `SSIMULACRA2` (slower, finer on grainy content).
    Ssimulacra2,
    /// VShip `SSIMULACRA2` (GPU, Vulkan; the upstream `--ssimu2 gpu`
    /// path). Same metric as vs-zip, published as the `_SSIMULACRA2`
    /// frame property.
    Ssimulacra2Gpu,
}

impl BoostMetric {
    pub const ALL: [BoostMetric; 3] = [
        BoostMetric::Xpsnr,
        BoostMetric::Ssimulacra2,
        BoostMetric::Ssimulacra2Gpu,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            BoostMetric::Xpsnr => "XPSNR",
            BoostMetric::Ssimulacra2 => "SSIMULACRA2",
            BoostMetric::Ssimulacra2Gpu => "SSIMULACRA2 (GPU)",
        }
    }
}

/// Upper bound on parallel scoring workers (each vspipe decodes the
/// source and the fast pass itself; more is memory for no gain).
pub const MAX_SCORING_JOBS: usize = 8;

/// Auto count for scoring workers when a GPU denoiser is in the chain.
/// A controlled N-sweep over the real metrics pipeline, 2026-12-08 (RTX
/// 4080 SUPER, Riddick 4K clip, `docs/scoring-parallel-vship.md`),
/// plateaued past two workers (1/2/4/6 = 26.5/39.7/39.3/38.2
/// sampled-fps aggregate), and the 2026-12-09 real-job follow-up found
/// auto=2 no better end to end while it visibly slows the grain-table
/// analysis that can run beside the scoring (`docs/grain-scoring-
/// overlap.md`) - so auto is a single worker. A manual count stays
/// honoured (up to `MAX_SCORING_JOBS`, under the VRAM ceiling): sessions
/// do vary, and many-core users can climb.
pub const GPU_SCORING_AUTO_WORKERS: usize = 1;

/// Auto-Boost options, persisted inside `EncodeSettings`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoBoostSettings {
    pub enabled: bool,
    /// Speed of the analysis pass. Upstream only accepts medium/fast/faster;
    /// slower choices are clamped up.
    pub fast_speed: Speed,
    pub metric: BoostMetric,
    /// Frames scored per metric sample (`clip[::N]`). Upstream uses 3;
    /// 2 or 1 are more precise (and slower) on short or mixed scenes.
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
    /// Doubles the correction factor (stronger CRF swings).
    pub aggressive: bool,
    /// Allows CRF moves of +-10 instead of +-5.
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
            fast_speed: Speed::Faster,
            metric: BoostMetric::Xpsnr,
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
    /// The analysis pass never runs slower than medium (upstream rule).
    pub fn fast_speed_clamped(self) -> Speed {
        match self.fast_speed {
            Speed::Slower | Speed::Slow | Speed::Medium => Speed::Medium,
            Speed::Fast => Speed::Fast,
            Speed::Faster => Speed::Faster,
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
    /// for auto (0), user values clamped to 1..`MAX_SCORING_JOBS`, and
    /// always 1 for the GPU metric (VShip runs its own GPU streams).
    /// A GPU denoiser in the chain is sized separately, by
    /// [`AutoBoostSettings::gpu_denoise_scoring_jobs`].
    pub fn scoring_jobs_resolved(self, detected_cores: usize) -> usize {
        if self.metric == BoostMetric::Ssimulacra2Gpu {
            return 1;
        }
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
        if self.metric == BoostMetric::Ssimulacra2Gpu {
            return 1; // VShip itself owns the GPU streams.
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

/// Combines the three XPSNR planes the way upstream does: convert to MSE
/// (max value 255), weight `(4*Y + U + V) / 6`, back to dB.
pub(crate) fn weighted_xpsnr(y: f64, u: f64, v: f64) -> f64 {
    let max_sq = 255.0_f64 * 255.0;
    let mse_y = max_sq / 10f64.powf(y / 10.0);
    let mse_u = max_sq / 10f64.powf(u / 10.0);
    let mse_v = max_sq / 10f64.powf(v / 10.0);
    let weighted = (4.0 * mse_y + mse_u + mse_v) / 6.0;
    10.0 * (max_sq / weighted).log10()
}

/// The 15th percentile used by upstream, i.e. Python
/// `statistics.quantiles(sorted, n=100)[14]` with the default exclusive
/// method: virtual 1-based position `15 * (len + 1) / 100`, linearly
/// interpolated, and linearly extrapolated past the first/last point when
/// the position falls outside the data (this happens for scenes under 7
/// frames - verified against Python 3.12).
pub(crate) fn exclusive_p15(sorted: &[f64]) -> f64 {
    match sorted.len() {
        0 => 0.0,
        1 => sorted[0],
        n => {
            let pos = 15.0 * (n as f64 + 1.0) / 100.0;
            let n = n as f64;
            if pos <= 1.0 {
                sorted[0] + (pos - 1.0) * (sorted[1] - sorted[0])
            } else if pos >= n {
                sorted[n as usize - 1]
                    + (pos - n) * (sorted[n as usize - 1] - sorted[n as usize - 2])
            } else {
                let j = pos.floor() as usize; // 1-based slot -> indices j-1, j
                let frac = pos - j as f64;
                sorted[j - 1] + frac * (sorted[j] - sorted[j - 1])
            }
        }
    }
}

/// Upstream aggregation of one scene (or all frames): negative scores are
/// clamped to 0, then mean and 15th percentile are computed.
/// Returns `(average, p15)`.
pub fn aggregate(scores: &[f64]) -> (f64, f64) {
    if scores.is_empty() {
        return (0.0, 0.0);
    }
    let mut sorted: Vec<f64> = scores
        .iter()
        .map(|s| if *s < 0.0 { 0.0 } else { *s })
        .collect();
    let average = sorted.iter().sum::<f64>() / sorted.len() as f64;
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    (average, exclusive_p15(&sorted))
}

/// Final CRF of one scene, following the upstream formula:
/// `adjustment = ceil((1 - scene_p15 / global_avg) * multiplier * 4) / 4`
/// (multiplier 20, 40 when aggressive), `new_crf = base - adjustment`,
/// adjustment clamped to +-5 (or +-10 when unshackled).
pub(crate) fn zone_crf(
    scene_p15: f64,
    global_average: f64,
    base_crf: f64,
    aggressive: bool,
    unshackle: bool,
) -> f64 {
    if global_average <= 0.0 {
        return base_crf;
    }
    let multiplier = if aggressive { 40.0 } else { 20.0 };
    let adjustment = ((1.0 - scene_p15 / global_average) * multiplier * 4.0).ceil() / 4.0;
    let limit = if unshackle { 10.0 } else { 5.0 };
    if adjustment < -limit {
        base_crf + limit
    } else if adjustment > limit {
        base_crf - limit
    } else {
        base_crf - adjustment
    }
}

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
    let (global_average, _) = aggregate(&frame_scores[..last_frame.min(frame_scores.len())]);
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
        let (_, p15) = aggregate(slice);
        let quality = zone_crf(p15, global_average, base_crf, aggressive, unshackle);
        zones.push(Zone {
            start,
            end: end - 1,
            quality: (quality * 4.0).round() / 4.0,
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

/// Extracts per-frame metric scores from the JSON written by `vspipe -j`.
/// Infinity arrives as `null` and becomes 100.0, exactly like upstream maps
/// an "inf" XPSNR property.
pub fn scores_from_props_json(json_text: &str, metric: BoostMetric) -> Result<Vec<f64>, String> {
    let frames: Vec<serde_json::Value> =
        serde_json::from_str(json_text).map_err(|e| format!("metric json: {e}"))?;
    let mut scores = Vec::with_capacity(frames.len());
    for (i, frame) in frames.iter().enumerate() {
        let number = |key: &str| -> Result<f64, String> {
            match frame.get(key) {
                Some(serde_json::Value::Number(n)) => n
                    .as_f64()
                    .ok_or_else(|| format!("frame {i}: {key} is not a float")),
                Some(serde_json::Value::Null) => Ok(100.0),
                _ => Err(format!("frame {i}: missing {key}")),
            }
        };
        match metric {
            BoostMetric::Xpsnr => {
                let y = number("XPSNR_Y")?;
                let u = number("XPSNR_U")?;
                let v = number("XPSNR_V")?;
                scores.push(weighted_xpsnr(y, u, v));
            }
            BoostMetric::Ssimulacra2 => scores.push(number("SSIMULACRA2")?),
            // VShip (GPU) uses the underscored property name.
            BoostMetric::Ssimulacra2Gpu => scores.push(number("_SSIMULACRA2")?),
        }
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
    /// existed were made with the upstream 3.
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

fn default_sample_step() -> u64 {
    METRIC_SAMPLE_STEP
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
        // Old job/profile JSON never mentions the field - the container's
        // #[serde(default)] must fill in false, never fail to parse.
        let s: AutoBoostSettings =
            serde_json::from_str(r#"{"enabled": true, "metric": "Xpsnr"}"#).unwrap();
        assert!(s.enabled);
        assert!(!s.force_new);
    }

    fn zone_quality(zones: &[Zone]) -> Vec<f64> {
        zones.iter().map(|z| z.quality).collect()
    }

    #[test]
    fn p15_matches_python_statistics_quantiles() {
        // Reference values computed with Python 3.12
        // `statistics.quantiles(sorted, n=100)[14]`.
        assert_eq!(exclusive_p15(&[]), 0.0);
        assert_eq!(exclusive_p15(&[5.0]), 5.0);
        approx(
            exclusive_p15(&[1.0, 2.0, 3.0, 4.0]),
            0.75,
            "four points extrapolate below 1",
        );
        approx(
            exclusive_p15(&[10.0, 20.0]),
            4.5,
            "extrapolation past first gap",
        );
        approx(
            exclusive_p15(&(10..=29).step_by(2).map(|v| v as f64).collect::<Vec<f64>>()),
            11.3,
            "ten points",
        );
        let mut data = vec![
            3.2, 8.1, 4.4, 9.9, 1.1, 7.7, 2.2, 6.6, 5.5, 0.0, 8.8, 3.3, 9.0, 2.5, 7.0, 4.0, 6.0,
            1.5, 8.0, 5.0, 2.0, 9.5, 3.0, 6.5, 0.5, 7.5, 4.5, 8.5, 1.0, 5.8, 2.8, 9.2,
        ];
        data.sort_by(|a, b| a.partial_cmp(b).unwrap());
        approx(exclusive_p15(&data), 1.48, "32 points");
    }

    #[test]
    fn aggregate_clamps_negative_scores() {
        let (avg, p15) = aggregate(&[-5.0, -1.0, 0.0, 10.0]);
        approx(avg, 2.5, "negatives count as zero");
        assert!(p15 >= 0.0);
    }

    #[test]
    fn weighted_xpsnr_matches_documented_formula() {
        // Identical planes: weighting is neutral.
        let w = weighted_xpsnr(30.0, 30.0, 30.0);
        approx(w, 30.0, "equal planes");
        // Hand computation: mse = 255^2/10^(s/10), weighted = (4Y+U+V)/6,
        // back to dB. For (20, 10, 30): mse = 650.25 / 6502.5 / 65.025,
        // weighted = 1528.0875, score = 10*log10(65025/1528.0875).
        let w = weighted_xpsnr(20.0, 10.0, 30.0);
        approx(w, 16.289321377282636, "formula");
    }

    #[test]
    fn zone_crf_moves_and_clamps() {
        // Scene scoring below average -> lower CRF (more bits).
        let crf = zone_crf(20.0, 25.0, 30.0, false, false);
        approx(crf, 26.0, "1 - 20/25 = 0.2 -> 4 quarters down");
        // Better than average -> higher CRF (fewer bits). 33.75 instead of
        // 34 because 1 - 30/25 is 0.19999... in IEEE-754, so ceil lands one
        // quarter short: the upstream Python has the same float behaviour.
        let crf = zone_crf(30.0, 25.0, 30.0, false, false);
        approx(crf, 33.75, "0.2 above -> ~4 quarters up");
        // Clamp at +-5 (normal) and +-10 (unshackled).
        approx(zone_crf(0.0, 25.0, 30.0, false, false), 25.0, "clamped -5");
        approx(zone_crf(50.0, 25.0, 30.0, false, false), 35.0, "clamped +5");
        approx(
            zone_crf(0.0, 25.0, 30.0, true, true),
            20.0,
            "aggressive unshackled -10",
        );
        // Adjustment is quantized to quarters: ceil(0.04 * 20 * 4) / 4 = 1.
        approx(
            zone_crf(24.0, 25.0, 30.0, false, false),
            29.0,
            "quarter quantization",
        );
    }

    #[test]
    fn generate_zones_slices_scenes() {
        // 3 scenes: [0..100), [100..200), [200..250). Scene 2 scores much
        // worse than the average -> gets a lower CRF.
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
        assert!(zones[1].quality < 30.0, "hard scene gets more bits");
        assert!(zones[0].quality > 30.0, "easy scene saves bits");
        assert_eq!(zone_quality(&zones)[2], zone_quality(&zones)[0]);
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
    fn scores_from_props_maps_inf_to_100() {
        let json = r#"[
            {"XPSNR_Y": null, "XPSNR_U": null, "XPSNR_V": null},
            {"XPSNR_Y": 30.0, "XPSNR_U": 30.0, "XPSNR_V": 30.0}
        ]"#;
        let scores = scores_from_props_json(json, BoostMetric::Xpsnr).unwrap();
        approx(scores[0], 100.0, "null -> 100");
        approx(scores[1], 30.0, "equal planes stay 30");

        let json = r#"[{"SSIMULACRA2": 88.5}, {"SSIMULACRA2": null}]"#;
        let scores = scores_from_props_json(json, BoostMetric::Ssimulacra2).unwrap();
        approx(scores[0], 88.5, "plain score");
        approx(scores[1], 100.0, "null -> 100");

        assert!(scores_from_props_json(r#"[{"XPSNR_Y": 1.0}]"#, BoostMetric::Xpsnr).is_err());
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
            signature: "metric=XPSNR".to_string(),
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
        // produced with the upstream 3.
        let old = r#"{"stage":2,"nframes":1507,"zones":[]}"#;
        let state = BoostState::from_json(old).unwrap();
        assert_eq!(state.sample_step, METRIC_SAMPLE_STEP);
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
        assert_eq!(AutoBoostSettings::default().sample_step_clamped(), 3);
        // Old job files without the field keep the upstream step.
        let legacy: AutoBoostSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.sample_step_clamped(), 3);
        assert_eq!(
            AutoBoostSettings {
                sample_step: 1,
                ..Default::default()
            }
            .sample_step_clamped(),
            1
        );
        assert_eq!(
            AutoBoostSettings {
                sample_step: 0,
                ..Default::default()
            }
            .sample_step_clamped(),
            3
        );
        assert_eq!(
            AutoBoostSettings {
                sample_step: 99,
                ..Default::default()
            }
            .sample_step_clamped(),
            3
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
        // GPU metric: always one process, whatever the setting says.
        let gpu = AutoBoostSettings {
            metric: BoostMetric::Ssimulacra2Gpu,
            scoring_jobs: 8,
            ..Default::default()
        };
        assert_eq!(gpu.scoring_jobs_resolved(16), 1);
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
        // The GPU metric still wins: one process whatever the VRAM.
        let both = AutoBoostSettings {
            metric: BoostMetric::Ssimulacra2Gpu,
            ..Default::default()
        };
        assert_eq!(
            both.gpu_denoise_scoring_jobs(16, Some(24_000), 1920 * 1080),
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
        let scores = scores_from_props_json(&merged, BoostMetric::Xpsnr).unwrap();
        assert_eq!(scores.len(), 3);
        // Chunk order preserved: scores strictly descend (a's frames are
        // first, b's single worse frame last).
        assert!(scores[0] > scores[1] && scores[1] > scores[2], "{scores:?}");
        // A truncated worker file (cancelled hard) surfaces as an error.
        assert!(merge_props_json(vec!["[\n\t{\"XPSNR_Y\": 40".to_string()].into_iter()).is_err());
    }

    #[test]
    fn gpu_metric_reads_the_underscored_property() {
        // Shape written by vship through vspipe -j (verified with the
        // bundled plugin, v5.1.2 Vulkan).
        let json = r#"[{"_SSIMULACRA2": -12.5}, {"_SSIMULACRA2": 80.0}]"#;
        let scores = scores_from_props_json(json, BoostMetric::Ssimulacra2Gpu).unwrap();
        assert_eq!(scores, [-12.5, 80.0]);
        // The CPU name must not satisfy the GPU parse.
        let cpu_json = r#"[{"SSIMULACRA2": 80.0}]"#;
        assert!(scores_from_props_json(cpu_json, BoostMetric::Ssimulacra2Gpu).is_err());
    }

    #[test]
    fn fast_speed_is_clamped_to_medium_at_least() {
        assert_eq!(
            AutoBoostSettings::default().fast_speed_clamped(),
            Speed::Faster
        );
        assert_eq!(
            AutoBoostSettings {
                fast_speed: Speed::Slower,
                ..Default::default()
            }
            .fast_speed_clamped(),
            Speed::Medium
        );
    }

    fn approx(value: f64, expected: f64, msg: &str) {
        assert!(
            (value - expected).abs() < 1e-6,
            "{msg}: {value} != {expected}"
        );
    }
}
