# Why the denoise strength became a user choice, not an auto rule

Date: 2026-12-19 (v0.6.6 phase B). Decision by the user after three measured
attempts to calibrate an automatic sigma rule. Code: `crates/core/src/autofit.rs`
(the probe), `crates/app/src/app/denoise_tab.rs` (the picker), cache
`crates/core/src/autofitcache.rs`.

## The attempts (each rule agreed BEFORE measuring)

1. **XPSNR-Y instead of SSIMULACRA2 with dB-mapped bars** (`scripts/probe-autofit-xpsnr.ps1`,
   report `Test-samples/bench/xpsnr-calib/autofit-xpsnr-calib.md`). The bar at
   sigma 3 (75/100) had to separate the same films side-for-side: it cannot -
   Ghostbusters (judged bad, 41.31 dB) sits ABOVE Endgame (judged good, 41.07 dB).
   Absolute XPSNR tracks how grainy the source is, not what the filter destroyed.

2. **vs-zip's CPU SSIMULACRA2 as a drop-in for VShip GPU**
   (`scripts/probe-autofit-vszip-ssim.ps1`, `vszip-ssim-check.md`): the two
   implementations of the "same" metric disagree by up to 17 points on HDR films
   - not interchangeable, no free compatibility.

3. **Human verdicts on real 25 s encodes** (`scripts/probe-autofit-verdicts.ps1`,
   22 files + 10 extras in `Test-samples/bench/verdicts/`): the user judged
   OK / BRUITÉ (too weak) / TROP ABÎMÉ (too strong) per candidate at CRF 28.

| Film | Desired strength | grain meter | XPSNR_Y @ s3 | YDIF flicker* |
|---|---|---|---|---|
| Hope | **none** | 8.0 % | 46.28 | 19.8 |
| Endgame | 2..3 (softest) | 10.6 % | 41.07 | 6.9 |
| Cyrano | >= 4 | 8.8 % | 37.77 | 9.2 |
| Ghostbusters | >= 4 | 10.9 % | 41.31 | 25.5 |
| See | 3..4 | 30.8 % | 40.60 | 0.7 |
| synth-noisy | 4 | 40.2 % | 36.43 | 0 |

\* `scripts/probe-source-noise.ps1` (median ffmpeg signalstats YDIF of the
judged off clips) - tracks camera motion, not grain: Hope 19.8 vs See 0.7.
Dead hypothesis, kept as a data point.

No threshold over grain meter / XPSNR / YDIF orders the films as the user
wants them. The eye judges content (a smoothed face, what kind of grain),
these metrics judge distance-to-source in a way whose absolute level is
dominated by the film's own noise. A per-film automatic strength rule that
matches this user is not reachable with the available metrics.

## The decision

`Analyze film` becomes a decision aid, not an oracle:

* the probe measures the sigma ladder (size saved per strength - the axis
  the PNG grain meter measures correctly) and renders one 1:1 comparison
  image per strength (off, 2, 3, 4, 5 - plus 6 above the 30 % very-grainy
  limit, where See at 30.8 % and the synthetic at 40.2 % sit and the calm
  judged films at <= 10.9 % do not),
* the user clicks the strength once per film; the choice is stored in the
  autofit cache (same source+geometry key as the fit) and served back on
  every later analysis of that film,
* the automatic "suggestion" degrades to the safe minimal rule: clean film
  (grain meter <= 8.5 %, the midpoint between the judged anchors Hope 8.0
  "none" and Endgame 10.6 "softest") -> off, anything else -> the SOFTEST
  rung (user tie rule 2026-12-19: softest when several are acceptable);
  even the clean verdict renders the pictures - the suggestion is a
  default button, not a locked door;
* XPSNR_Y (vs-zip) stays as an informational ladder column; VShip is
  removed from the shipped tools.

## Verdicts recorded from the bench (reference data, kept for future rules)

```
round 1: Endgame 2 OK 3 OK | Cyrano 2/3 BRUTE 4? 5? | Ghosts 2/3 BRUTE 4? 5?
         See 2 BRUTE 3 OK 4 OK 5 BAD | Hope 2 BAD 3 BAD | synth 2/3 BRUTE 4 OK 5 BAD
round 2 (2026-12-19 11:58): Cyrano 4/5, Ghostbusters 4/5, Riddick off/2/3,
         Sample off/2/3 encoded - grading optional (design decided meanwhile).
```
