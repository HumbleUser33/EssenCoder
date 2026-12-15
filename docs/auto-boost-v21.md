# Auto-Boost-Essential v2.1 - what EssenCoder ports

Upstream: <https://github.com/nekotrix/auto-boost-algorithm> (`Auto-Boost-Essential.py`,
tag `v2.1`). MIT. The port is written from that source and its README - the
GPL LastBreeze portable package is never read or shipped.

## What upstream v2.1 changed

| area | v2.0 (what EssenCoder shipped) | v2.1 |
|---|---|---|
| metric | XPSNR **or** SSIMULACRA2 (a user choice) | XPSNR only - SSIMULACRA2 dropped ("no real quality benefit over XPSNR, significantly slower") |
| scene reference | 15th percentile of the scene scores vs the mean of all scores | **median** of the scene scores vs the **median** of all scores (median-of-medians) |
| correction | `1 - scene/global`, scaled, ceil to quarters | **absolute dB difference** `(global median - scene median) * 4`, nearest quarter (Python ties-to-even) |
| limits | +-5 CRF, +-10 unshackled | +-5, **+-8 aggressive** (multiplier 4 -> 5), +-10 unshackled |
| plane cap | none (a lossless plane reported infinity) | every XPSNR plane capped at **60 dB** before weighting |
| CRF bound | none | result clamped to the encoder's legal **1..=70** |
| sampling | every 3rd frame (`clip[::3]`) | **every frame** |
| fast pass | its own encode call with filters | `--preset 10`, direct FFMS2 input (upstream has no filter pipeline) - **adopted** 2026-12-15, see the decision below |
| keyframes | ffprobe reads | parsed from the AV1 IVF itself (OBU walk) |

## What this port does (phase 1, the maths)

`crates/core/src/boost.rs`:

- `median()` replaces `exclusive_p15()`/`aggregate()` - Python
  `statistics.median` semantics: sorts, averages the two middle values for an
  even count.
- `weighted_xpsnr()` clamps each plane to `XPSNR_PLANE_CAP` (60 dB) and is
  otherwise the upstream expression
  `(4*10^(-Y/10) + 10^(-U/10) + 10^(-V/10)) / 6`, back to dB. (The old
  `255^2` MSE formulation gave the same number: the factor cancels; the
  documented form is used so the two implementations can be compared digit for
  digit.)
- `quarter_round()` = `round(x * 4) / 4` with **ties to even** (`f64::round_ties_even`,
  stable since Rust 1.77) - `ceil` (v2.0) and the common "away from zero"
  round both drift a quarter on exact halves, which are frequent here because
  the multiplier is an integer and scores are quantized.
- `scene_crf(global_median, scene_median, base_crf, aggressive, unshackle)`
  is the whole correction; `CRF_RANGE` (1.0..=70.0) is applied after it.
- `generate_zones()` takes the median of the frames it slices.
- `scores_from_props_json()` has no metric parameter any more (XPSNR only),
  and a `null` plane - what vs-zip prints for a bit-identical frame, real
  infinity - becomes the 60 dB cap, not the old fake 100.
- `AutoBoostSettings` lost the `metric` field. Old job/profile/settings files
  keep loading: serde ignores the unknown `metric` key (unit-tested), and the
  profiles summary line now shows the sampling step instead.
- `filters::render_boost_vpy()` lost the metric parameter: the scoring `.vpy`
  always calls `core.vszip.XPSNR(clip[::step], rec[::step], temporal=False)`.
- `boostcache::ALGO_VERSION` (`boost-v2.1`) is part of the analysis signature,
  so an entry written by the v2.0 maths is **not** served to this one - it
  misses and re-runs.

The GPU scoring path (VShip `SSIMULACRA2`) was removed from Auto-Boost: the
plugin stays in `tools/` because the Denoise page's "Analyze film" uses it for
its detail check (`autofit.rs`), and the Tools page still installs it.

## What EssenCoder keeps doing differently (on purpose)

Upstream is a single-file script for one clip on one machine; the app is a
queue with a GUI. These differences are deliberate and stay:

1. **Filters.** Upstream removed its filter pipeline (it now pipes nothing and
   encodes the source with FFMS2 directly, so a crop/denoise/resize job cannot
   be analysed). EssenCoder's fast pass and scoring both run through the same
   VapourSynth script as the encode (`render_boost_vpy`), so a denoised or
   resized movie is scored on exactly what will be encoded.
2. **`sample_step` stays as an option.** Upstream scores every frame, and the
   measurement below made **1 the shipped default** too. 2 and 3 remain in the
   Auto-Boost page: v2.1 compares **medians**, so a coarse step barely moves
   the scene medians themselves - what it can still do is push a scene across
   a quarter-CRF rounding line (measured, see below).
3. **Resume and caches.** `boost-state.json`, the analysis cache, the grain
   cache and the `.lwi` index cache have no upstream counterpart.
4. **Parallelism.** Multiple scoring workers (`sample_chunks`) and the optional
   segmented fast pass (`core::ivf`) exist only here.
5. **Scene detection.** Both use the encoder's own keyframes. The app now
   reads them from the fast pass's own AV1 stream
   (`core::ivf::ivf_scenes`, the upstream OBU walk re-implemented, phase 2 of
   this port) - verified identical to ffprobe's `skip_frame nokey` list on a
   real fast pass, with ffprobe kept as the fallback and the test oracle.
    The saving is structural rather than a benchmark number: the walk reads
    OBU headers and seeks over the payloads (never a decode, never a copy),
    while ffprobe decodes every frame of a file that can be gigabytes. A chat
    report once quoted "500x" for it - that ratio was never measured, so it
    is not repeated here.

## Measured: the final CRF enters the analysis cache key (2026-12-15)

`scripts/probe-boost-crf-reuse.ps1` (4 real clips: a DV/HDR cut, its tonemapped
SDR twin, a 2-min SDR film cut, a 90 s SDR cut; CRF 24 / 30 / 36; the rule was
agreed before measuring: a median |decision change| above 0.25 CRF puts the CRF
in the key):

| case | scenes | worst median \|dAdj\| | worst share > 0.5 CRF | sign flips | verdict |
|---|---|---|---|---|---|
| riddick-hdr | 10 | 1.375 | 70 % | 3/10 | CRF in the signature |
| riddick-sdr | 10 | 1.375 | 70 % | 2/10 | CRF in the signature |
| cyrano-2min | 23 | 0.5 | 43.5 % | 1/23 | CRF in the signature |
| sample2-90s | 22 | 0.625 | 50 % | 0/22 | CRF in the signature |

The **scene list never moved** (0 boundary differences in every pair), so the
fast pass's keyframes stay cache-safe; what moves is the set of scores. The
per-frame delta is mostly uniform (its mean tracks the CRF step), but the part
that is not (stdev 0.14 - 0.45 dB) is exactly what shifts the scene medians the
formula compares - and multiplied by 4 that is a whole CRF. v2.0's ratio
formula divided this by the mean score (~25-40 dB), which is why the same
probe said "reuse across any CRF" back then (`docs/boost-crf-reuse.md`).

Implementation: `analysis_signature` gained `crf={:.2}`. Consequences, all
intended: changing the final CRF re-runs the fast pass and the scoring;
`aggressive` / `unshackle` still reuse (they act after the cache); profiles,
output names and resume at the same CRF still reuse. `test-boost.ps1` §12 pins
both directions (same CRF reuses, another CRF re-analyses).

## Measured: the scoring step, the default becomes 1 (2026-12-15)

`scripts/probe-boost-sample-step.ps1` (same kind of clips, CRF 30, one full
Auto-Boost run per step, rule agreed before measuring: median |decision
change| <= 0.25 CRF, **no** scene above 0.5 and at most one sign flip
everywhere, else the default flips to scoring every frame):

| case | scenes | scene-median score noise | median \|dAdj\| | max \|dAdj\| | scenes > 0.5 CRF | verdict |
|---|---|---|---|---|---|---|
| riddick-hdr | 10 | 0.009 dB (max 0.046) | 0 | 0.25 | 0 % | neutral |
| cyrano-2min | 23 | 0.021 dB (max 0.19) | 0 | **1.0** | **8.7 %** | **NOT neutral** |
| sample2-90s | 22 | 0.012 dB (max 0.065) | 0 | 0.25 | 0 % | neutral |

The story has the same shape as the CRF one: scoring 1 in 3 keeps every scene
**median** within ~0.02 dB (max 0.19), which sounds free - until the x4
multiplier and the quarter-CRF rounding get their turn. Two scenes of Cyrano
sat close enough to a rounding line that the noise flipped their instruction
by up to a full CRF, exactly the case the pre-announced rule guards against.
The scene lists were identical again.

Implementation: `METRIC_SAMPLE_STEP` (the default of `AutoBoostSettings`) is
now **1**. The measured wall price was 0 to +1 s on these clips (XPSNR
scoring is fast; only very long filtered sources pay much). `BoostState`'s
serde fallback for old `.abtemp` state files WITHOUT the `sample_step` field
stays pinned to 3 - those old scores really were taken every 3rd frame.
The combo on the Auto-Boost page lists 1 first, and
`probe-boost-crf-reuse.ps1` now records "sample step: default (1)".

## Decided 2026-12-15 by the rule "the authors calibrated this" (no probe)

The last two open questions were closed by decision, not by measurement: the
user's rule for this transition is to ship v2.1's own settings. (The two
earlier questions of this list WERE measured the same day and are answered
above: the final CRF joined the cache signature, the scoring default became 1.)

1. **The fast pass now sends `--preset 10`, exactly like upstream.** Its
   `--fast-speed` knob has no default, and with no value the script emits
   `--preset 10` (verified in the v2.1 source: `if fast_speed is None:
   encoder_params += '--preset 10 '`); a `--speed` word appears only when the
   user passes one. The Essential fork documents `--speed` as *overriding the
   preset*, so the two cannot be sent together:
   `encode::use_fast_pass_preset()` swaps the builder's own `--speed <word>`
   pair for `--preset N` and leaves every other argument in place - including
   a `--speed` the user put in the custom args, which stays later in the list
   and keeps the encoder's last-wins priority (unit-tested).
   `AutoBoostSettings::fast_preset` (**10**) replaces the old `fast_speed`
   word: job / profile / settings files written before still load (serde
   ignores the unknown key, unit-tested) and get 10. The Auto-Boost page
   offers preset 8 / 10 / 12 with 10 labelled "(authors)" - a small extension
   of upstream's knob (upstream: preset 10 or a speed word), never a slower
   default.
   `--full-help` of the shipped binary: *"Encoder preset ... Higher presets
   means faster encodes, but with a quality tradeoff, default is 4 [-1-13]"* -
   preset 10 is therefore a FAST preset; an earlier draft of this document
   called it "the slowest preset, VOD", which was simply wrong.
   Consequences, both intended: the analysis-cache signature now carries
   `fast-preset=10`, so every cached analysis is re-run once after the update,
   and an `.abtemp` left by an older build fails its signature check and is
   re-analysed rather than resumed with old-preset scores.
2. **No constant-CRF vs v2.0 vs v2.1 consistency A/B**: dropped by the same
   rule. EssenCoder ships the v2.1 parameters as they are.
