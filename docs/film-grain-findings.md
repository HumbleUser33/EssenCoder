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
  noise) to show an effect. -> ANSWERED by the grain-table work below: the
  estimator rejects synthetic testsrc2 noise ("0 frame(s) produced grain
  parameters"); real footage is required.

## Grain table mode (`SvtFgEssential`, added 2026-12-06)

`SvtFgEssential` (v1.1.0) and `SvtScdEssential` (v1.0.0) ship **inside the
SVT-AV1-Essential release zips** next to the encoder
(`Tool/SvtFgEssential/` in the repo; README there is the CLI reference).
They write standard `filmgrn1` grain tables that `SvtAv1EncApp` embeds with
`--fgs-table <path>` - alone, no `--film-grain` flag needed (measured:
adding `--film-grain -1` on top changed nothing; the docs' "only through
the SvtAv1Enc interface" wording is outdated, the CLI flag works).

Verified recipes (Riddick 4 s 720p segment; sobel YAVG = grain energy):

| Run | Size | Grain energy | Notes |
|---|---|---|---|
| plain CRF 30 | 293,127 B | 71.3 | baseline |
| `--fgs-table` from Auto (`--strength -1`) | 304,166 B (+3.8%) | 75.9 | grain modelled and embedded |
| `--fgs-table` from Difference | (see 3 above) | ~+ | denoised encode + grain from original-minus-denoised |

Key facts the implementation relies on:

1. **Auto mode** (`--strength -1`) estimates from the source itself
   (motion-compensated temporal residual, engine shared with the encoder's
   `--film-grain -1`). It is **single-threaded**; measured ~250 fps at
   720p, so it is a cheap pre-pass. The tool warns that results are
   substantially better with `--keyframes` from `SvtScdEssential`
   ("`SvtScdEssential in.mkv scenes.cfg`" then `--keyframes scenes.cfg` -
   accepted directly). Our worker runs SCD first (direct-input case).
2. **Difference mode** (`--target`, upstream WIP): `--source` = the GRAINY
   original, `--target` = the DENOISED copy, both must match frame count.
   FFMS2/pipe mixing between the two is restricted ("Source and target bit
   depths differ", "Target ended before source" on raw pipes: a raw pipe
   target is silently misread as 16-bit storage). The only invocation that
   produced a correct table: grainy video as a **y4m pipe on stdin** +
   denoised video as a **`.y4m` file** target. Hence the app converts the
   encoded (denoised) video to a temporary `.y4m` first, with a 40 GiB
   disk guard (`DIFF_REFERENCE_MAX_BYTES`).
3. Grain amplitude **scales with the coded resolution** (maintainer,
   discussion #43): a 4K table on a 1080p encode is too strong. The app
   therefore analyses at the coded resolution: geometry (crop/resize) is
   applied, **the denoiser never is** (see 10), and an ffmpeg `crop=`
   stream is used when only a crop is active.
4. Feeding a table on top of an encode that already keeps the original
   grain stacks grain ("could look ugly", discussion #43). Table mode is
   thus most useful on denoised encodes: the analysis measures the
   ORIGINAL grain (before the denoiser removes it) so the table re-adds
   what the film had.
5. `--photon-noise` overrides `--fgs-table` (encoder warning) - the modes
   stay mutually exclusive in the UI.
6. Analysis verdict parsing: the tool's line "Processed N frame(s) in
   t.s; M frame(s) produced grain parameters." - `M == 0` means nothing
   was found (synthetic test patterns do this); the app then encodes
   without the table instead of shipping an empty model.
7. The encoder prints **no** grain-related log line when embedding a table
   -> e2e tests must assert on the analysis line + output size/energy,
   never on encoder logs (`scripts/test-grain.ps1`).
 8. ffmpeg's y4m muxer **refuses a 10-bit source** unless told otherwise:
    `'yuv420p10le' is not an official yuv4mpegpipe pixel format. Use
    '-strict -1'` then "Conversion failed!". Every feed of a HDR/10-bit file
    (crop, filters, difference mode) needs `-strict -1`, or the analysis
    silently produces no table.
 9. Progress: `SvtFgEssential` writes nothing before its summary, and the
    producers' stderr counters are untrustworthy: vspipe only prints
    `Frame: n/N` with `-p`, and redirected stderr of both tools is
    block-buffered (the exact reason the Auto-Boost scoring pass reads
    `props.json`). The app therefore **pumps the y4m stream itself**
    (`core::y4m::pump_frames`): frames are framed by the header's W/H/C
    size and counted as they flow to the tool, which works identically for
    ffmpeg and vspipe. Measured on a 4K HDR sample, 300 frames: 10.2s
    through the pipe versus ~10s with the tool's own FFMS2 reader, and the
    table is **byte-identical** (48762 bytes both ways at 120 frames,
    `--seed -1`), so counting is free. The FFMS2 file read only remains
    when ffmpeg is missing.
10. **The denoiser is excluded from the analysis (2026-12-07).** Auto +
    filters used to feed the *encode* `.vpy`, so FFT3D (OpenCL) ran during
    the grain pre-analysis: it capped the stage at the FFT3D throughput
    (measured 31.2 fps on Riddick 1080p vs 124 fps for the same chain
    without FFT3D; `--filter-time`: FFT3D = 81% of the time, mode
    "parreq", GPU barely 25% used, `max_cache_size` 2048 changed
    nothing - plugin-side limits). That is also wrong in principle: FFT3D
    removes grain, so the analysis was estimating the denoiser's leftovers
    instead of the film grain to re-synthesize. Auto now feeds a
    dedicated `.vpy` (`filters::render_grain_vpy`: crop + resize, never
    the denoiser). Diff mode: the `--target` "denoised copy" only exists
    as the filtered stream when filters are on, so it is now written from
    the pipeline's `.vpy` (before, ffmpeg converted the *un-denoised*
    source - a wrong target). Both feed commands and the analysis fps are
    logged (`grain feed: ...`, `grain table ready: ... (s, fps)`), and
    the app-level log persists to `data/logs/app.log`.

11. **The pre-analysis needs the denoiser (2026-12-15, v0.4.0).** Auto
    strength on a job *without* FFT3D did nothing useful: the tool measures
    grain on the frames before the denoiser, and with no denoiser those are
    exactly the frames the encoder encodes - grain included. A table on top
    of an encode that keeps its grain stacks grain (item 4, "could look
    ugly"), so such a job now skips SvtScd/SvtFg entirely and lets the
    encoder handle the grain: `--film-grain -1 --fgs-seed -1`, the exact
    flags upstream Auto-Boost-Essential's `-fg` adds to its final pass. The
    encoder's own analysis is free (it runs while encoding) and reads the
    same frames the encode uses, so resolution and geometry are right by
    construction. The single source of truth for the rule is
    `GrainSettings::table_analysis_needed(fft3d_enabled)`: Difference mode
    is never skipped (it compares the grainy original with a denoised copy
    by design), the Grain page says what will run in an amber line, and the
    worker logs the reason once. Related: `--fgs-multiplier` now travels as
    the exact slider value (the encoder takes a double in 0..=2) instead of
    being rounded to quarter steps, so the tool path and the encoder path
    apply the same amplitude for the same setting.
    Two side effects of the rule, both handled: the scene-cut pre-pass used
    to be skipped on the piped path (`!piped`), and Auto is now ALWAYS
    piped - so `SvtScdEssential`, which reads the source file itself (never
    the filter chain, and frame-count aligned with the analysed stream by
    crop/resize/FFT3D), runs in both forms now; otherwise the option would
    simply have become dead. `graincache` went to signature `sig-v2` for the
    same reason: a table estimated without the keyframe list is not served
    any more (one re-analysis per film). Measured on the Riddick 4 s 720p
    cut (`scripts/test-grain.ps1`, sobel YAVG grain energy): no grain mode at
    all 291,424 B / 71.3; the new internal path (`--film-grain -1 --fgs-seed
    -1`, no FFT3D) 292,690 B / **75.9** - on real footage the encoder's own
    analysis does register (item 4's "no measurable effect" was measured on
    clean and synthetically-noised clips); the external table on an FFT3D
    encode 249,739 B / 73.5 (smaller because the film is denoised, grain
    re-added on top). The encoder's own grain warning (`It is recommended to
    not use Film Grain for presets greater than 6 ...`, i.e. our "Faster"
    speed) fires for a **manual** `--film-grain 20` only - measured on the
    bundled v4.3.1-fast, `--film-grain -1` at preset 8 prints nothing - so
    the Grain page keeps that amber warning on the Manual mode alone.

12. **Scene-cut detection timing and the `SVT_SCD_PROGRESS` switch
    (2026-12-18/19 field report).** A 3 h 4K DV P5 WEB-DL (30 GB,
    266 165 frames) job ran the detector under the scoring overlap for
    2 h 51 with zero output; the user cancelled and the job failed - the
    bar showed a frozen "0 / 266 165 frames" (the app's own feed counter,
    not the tool's: on a redirected pipe the tool prints nothing). Run by
    hand on the same machine (`SVT_SCD_PROGRESS=1`), the same file takes
    ~4 min of silent FFMS2 open + index, then the analysis runs at
    77 fps: **about 1 h total, no hang** - under two saturated scoring
    workers plus below-normal priority it simply crawls, invisibly. Path
    length was checked and ruled out (163 chars; a >260 path fails
    `FFMS2: Cannot open` in 0.06 s, not after hours). Found in
    `svt_scd_tool.c` (Essential-v4.3.1): `scd_progress_enabled()` reads
    the env var `SVT_SCD_PROGRESS` (any value except 0/false/off) BEFORE
    falling back to `isatty(stderr)`, and the monitor thread renders
    `[#####-----] 1234/266165  45.60 fps  elapsed 01:23  eta 05:31` to
    stderr flushed every 500 ms. The app now sets the variable, parses
    the line (`fgtable::scd_progress_line`, CR-split like the encoder
    progress) and the grain lane shows the real frames/fps/ETA; before
    the first line it sweeps with an explicit "opening and indexing the
    source" label. Side fix from the same report: the grain analysis feed
    (vspipe/ffmpeg producer) used to drain its stderr into the void, so a
    stall at frame 0 left no trace - the last lines are now kept and a
    watchdog logs `grain feed: no frame after 180 s ...` naming them.
    Consequence for the user: the scene-cut list is cached per source
    once it completes, so the cost is one pass per movie (item 10 of the
    overlap notes in AGENTS.md, roadmap item 57).

App behavior: `GrainMode::Table` runs SCD + FG before the final pass when
the pipeline denoises (otherwise the encoder analyses itself, item 11),
passes `--fgs-table <temp>` (never `--film-grain`), removes the temps with
the other dynamic-HDR temps, and skips the pre-analysis for test-sample
encodes (it reads the whole source). Any failure (tool missing, analysis
error, no grain found, diff guard tripped) logs a warning and encodes
without grain - same policy as the DV/HDR10+ layers.

