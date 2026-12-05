# Film grain / photon noise findings (P5)

Measured 2026-12-05 with the bundled `SvtAv1EncApp.exe` v4.3.1-fast on two
short clips cut from `Test-samples\Sample2.mkv` (150 frames, 1280 wide,
yuv420p10le y4m, CRF 30):

- `clip.y4m` - a dark scene of the source (near-clean, noise energy 4.64);
- `clip-noisy.y4m` - the same scene plus ffmpeg `noise=alls=28` synthetic
  grain (energy 14.8-16.9 depending on preset).

"Energy" = mean absolute difference between horizontally adjacent luma
pixels of decoded frame 60, computed from a gray8 PNG (full frame, every
3rd pixel). Higher = more visible grain. Relative comparisons within one
clip are meaningful; absolute values are only this metric.

## Grain mode behaviour (what the app relies on)

| Configuration | Result |
|---|---|
| `--film-grain 12` (clean clip) | energy 4.64 -> 5.29 (+14%), grain synthesized |
| `--film-grain 12 --film-grain-denoise 1` | energy 4.98 (denoise + re-grain, between base and pure grain) |
| `--film-grain 12 --adaptive-film-grain 1` | energy 5.67 (+22%, strongest manual variant at this resolution) |
| Manual level sweep (noisy clip, preset 5) | level 6: 16.92, level 12: ~17, level 24: 18.32 -> level scales grain upward |
| `--photon-noise` alone (no `--film-grain`) | works: adds noise (energy 5.01 vs base 4.64) |
| `--photon-noise` ISO sweep (noisy clip, preset 5) | ISO 800: 16.74, 3200: 16.93, 12800: 17.42 -> higher ISO = more grain |
| `--film-grain X` **and** `--photon-noise` together | encoder log: `Both film-grain and photon-noise were specified; film-grain will be disabled` -> **never combine; the app's mutually exclusive modes are correct** |
| `--film-grain -1` (Auto-FGS), all presets 2-8, clean and noisy clips, multipliers 0/0.25/1/2 | **no measurable effect** (size within run-to-run noise, energy within +-0.2) |
| `--fgs-multiplier` outside Auto | only documented for `--film-grain -1`; the app only sends it there (verified correct) |

## Conclusions used in the UI

1. Photon noise is a **standalone** mode: no `--film-grain` needed, and the
   encoder kills film grain when photon noise is present. Keep the four
   modes mutually exclusive.
2. Auto-FGS is effectively a no-op in these tests -> the UI labels it
   "the effect is very subtle - use film grain for predictable results".
3. The encoder warns: `It is recommended to not use Film Grain for presets
   greater than 6 ... only used for debug purposes`. Speed words measured
   from the banner: slower=2, medium=5, fast=6, faster=8. Only **Faster**
   exceeds 6, so the UI shows an amber warning for Manual grain + Faster.
4. Photon noise warns `Transfer characteristics is not specified, photon
   noise will be defaulting to BT.709` when the color metadata is missing.
   The app always passes the probed `--transfer-characteristics` on piped
   encodes, so real encodes get the right table; the headless bench asserts
   this warning never appears.

## Other measured facts

- **The v4.3.1-fast build is not bit-deterministic**: two identical
  commands (even no grain at all) produce different bitstreams. Never test
  grain by hashing outputs; compare sizes/energies with tolerance, and do
  not promise byte-identical re-encodes.
- `--fgs-seed` accepts 1-65535 or -1 (anti-repetition sequence). The core
  clamps everything else into range; the UI exposes -1 (anti-repeat) and
  0 (encoder default: vary per frame).
- Grain flags coexist fine with `--dolby-vision-rpu` / `--hdr10plus-json` /
  mastering-display flags (the full-app bench encodes carry DV P10.1 +
  HDR10+ and `--film-grain 8` at the same time).

Open questions (parked, not blocking):

- LastBreeze's Auto-Boost preview levels 2-10 vs ISO: undocumented, and we
  deliberately do not copy their scale.
- Whether Auto-FGS needs specific content (real film grain, not synthetic
  noise) to show an effect.
