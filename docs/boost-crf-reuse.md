# Does the Auto-Boost analysis depend on the final CRF?

Measured 2026-12-11, probe `scripts/probe-boost-crf-reuse.ps1`, raw report
`Test-samples\bench\boost-crf-report.md`.

> **Scope note (2026-12-15):** this page measured the **v2.0** maths. There a
> scene's correction was a **ratio** (`scene / global`) turned into quarters,
> so the CRF sensitivity came from the *divisor*: the same dB gap produced a
> different CRF at a different absolute level. Auto-Boost v2.1
> (`docs/auto-boost-v21.md`) corrects by an absolute **difference**
> `(global median - scene median) x 4`, which makes the mapping level-free -
> and also much steeper: 4 CRF per dB against roughly 0.8 CRF per dB at
> XPSNR 25 with the old formula, so the same gap drift moves the zones five
> times as far. A uniform dB shift still cancels (it cancels in a difference
> too), so the protocol below stays valid; only the question "how far do the
> per-scene gaps move" has to be answered again under the new multiplier.
> The verdict below is kept as the record of what was measured, and the cache
> carries `ALGO_VERSION`, so v2.0 entries are never served to v2.1 either way.
>
> **The v2.1 answer (same probe, re-run 2026-12-15):** the verdict **flipped**.
> The scene list stayed identical (0 boundary differences), but the per-scene
> boost decision moved by a median of up to **1.375 CRF** across the 12-step
> spread (up to 70 % of scenes over 0.5 CRF, sign flips in 2 of 4 cases) -
> above the 0.25 threshold the rule agreed before measuring. So the final CRF
> is now **part of** `boostcache::analysis_signature` (`crf={:.2}`): changing
> the CRF re-runs the fast pass and the scoring. The full table and the reading
> of the numbers: `docs/auto-boost-v21.md`.

## Why this matters

An Auto-Boost analysis cache must know what it may reuse. The fast pass is
encoded at the **user's CRF**: `run_fast_pass` (`crates/app/src/app/boost_passes.rs`)
clones the encode settings and only changes the speed preset, clears zones,
disables two-pass and grain. So the per-scene scores are measured at that
operating point, and a cache shared across CRFs is only correct while the
**ratios** the zone formula uses (`scene p15 / global average`, see
`boost::zone_crf`) stay where they were.

## Method (rule agreed before measuring)

One clip per case (720p, no filters: the CRF is the only variable), then a
**full pipeline per CRF** - a different output name each time so every run
really does its own fast pass + scoring - and, per CRF pair:

- the per-**frame** score delta: its mean is the CRF effect, its **stdev** is
  the part that is *not* uniform and therefore the only part that can move
  the ratios;
- the per-**scene** decision, i.e. the adjustment (`base CRF - zone CRF`,
  read from each run's `boost-state.json`): median / p90 / max |delta|, the
  share of scenes above 0.25 and above 0.5 CRF, and sign flips;
- the scene list itself (the fast pass keyframes).

Rule, applied to the **worst** case: median |dAdj| <= 0.25 and < 5 % of
scenes above 0.5 in every case -> reuse for any CRF; medians small but more
scenes moving -> reuse inside a measured CRF distance; any median > 0.25 ->
the CRF goes into the cache signature.

## Results (XPSNR, CRF 24 / 30 / 36, 24 runs, 65 scenes)

| case | content | scenes | HDR curve | worst median \|dAdj\| | worst share > 0.5 |
|---|---|---:|---|---:|---:|
| riddick-hdr | DV source as-is | 10 | yes (3/3) | 0 | 0 % |
| riddick-sdr | **same 60 s** tonemapped to BT.709 | 10 | no | 0 | 0 % |
| cyrano-2min | SDR, 120 s | 23 | no | 0.25 | 0 % |
| sample2-90s | HDR source | 22 | yes (3/3) | 0.25 | 0 % |

- **The scene list never moved**: same scene count and 0 different boundaries
  for every CRF pair of every case, so scores from another CRF always align
  scene by scene.
- The worst pair (sample2, 12 CRF steps): median 0.25, p90 0.5, max 0.5,
  13.6 % of scenes above 0.25, **0 % above 0.5, 0 sign flips**.
- Per-frame: a 6-step CRF change moves the mean score by 0.5-0.9 dB with a
  stdev of only 0.14-0.45 dB - two thirds of the effect is uniform, and a
  uniform shift cancels in the ratio.

**Verdict per the rule: reuse the analysis for any final CRF.** The CRF does
not belong in the cache signature; the base CRF (and `aggressive` /
`unshackle`) are re-applied when the zones are generated from the stored
scores, which is what `run_stages` already does.

## The mechanism: this encoder's CRF scale is flat in distortion

Measured directly, application out of the loop, 240 frames of the SDR clip,
bundled SVT-AV1-Essential v4.3.1-fast, `--speed faster`:

| CRF | bitstream | PSNR Y |
|---|---:|---:|
| 20 | 2 699 KB | 41.67 dB |
| 36 | 608 KB | 40.73 dB |
| 50 | 280 KB | 39.86 dB |

A 30-step CRF range divides the size by **9.6** while the distortion moves by
**1.8 dB**: the fork calibrates CRF on perception, not on PSNR, so the
distortion scale is compressed and a CRF change barely reorders the scenes
relative to each other. The CRF still controls file size - it just does not
control *which scenes are relatively hard*.

Related: for PQ/HDR sources the encoder prints
`HDR content with PQ transfer detected, switching to PQ-optimized curve`, a
different curve again. The probe deliberately includes the same 60 s twice
(HDR as-is, then tonemapped to BT.709) so the curve cannot explain the
result: both behaved the same.

## Reproducibility of the analysis (matters for the tests)

Two identical runs of the same clip and CRF:

- `fastpass.ivf` **not** byte-identical (the encoder is not bit-reproducible);
- per-frame scores differ on 43 of 480 samples, mean |delta| 0.00054 dB,
  max **0.058 dB**;
- the generated zone lists are **identical**.

Consequence for the future end-to-end test: compare the generated zones (or
output sizes with a tolerance), never the fast pass or output bytes.

## Decision for the cache (phases that follow)

> **Corrected 2026-12-15 (v2.1):** the re-measurement under v2.1's maths put
> the final CRF **into** the signature - see `docs/auto-boost-v21.md`. What
> holds unchanged: the scene list is CRF-stable, `aggressive` / `unshackle`
> stay free, and the storage rules below are exactly what shipped.

1. Signature: source path + size + mtime; `SvtAv1EncApp` stamp; the encode
   geometry (`crop` / resize / denoise and its parameters, bit depth); the
   metric; the sample step; the fast-pass speed. **No final CRF.**
2. Store per-sample scores, the sample step, the frame count and the keyframe
   list (that is all the pipeline needs after the fast pass), and drop the
   multi-GB `fastpass.ivf` once they are recorded; keep it only while a job is
   unfinished so resume still works.
3. The `aggressive` / `unshackle` / CRF choices stay free: zones are
   recomputed from the stored scores.
4. Reusing the same `.abtemp` folder after a **filter** change must stop
   happening: today `boost-state.json` is reused without checking what
   produced it, so an old crop silently feeds old scores. The signature
   closes that.

## Limits of this measurement

XPSNR only (SSIMULACRA2 CPU/GPU not exercised); 4 real sources and 65 scenes;
a 12-step CRF spread; 23.976/24 fps material. The absolute boost magnitudes
observed are small (mean adjustment ~0.3 CRF) - that is a property of this
encoder's flat curve, not of the caching question.

## Re-run

```powershell
.\scripts\probe-boost-crf-reuse.ps1                          # all cases, CRF 24/30/36
.\scripts\probe-boost-crf-reuse.ps1 -Cases cyrano-2min -Crfs "30,36"
.\scripts\probe-boost-crf-reuse.ps1 -Metric Ssimulacra2Gpu   # SSIMULACRA2 (GPU)
```
