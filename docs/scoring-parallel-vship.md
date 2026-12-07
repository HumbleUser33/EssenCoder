# Auto-Boost scoring: parallel CPU workers and the VShip GPU backend

Measured facts behind stage 2 (scoring) of the Auto-Boost pipeline, verified
on 2026-12-07 with the bundled toolchain (VapourSynth R82 portable, LSMAS
wheel, vs-zip wheel, ffmpeg BtbN) and VShip 5.1.2.

## Parallel scoring (multi-process, CPU metrics)

- `vspipe` supports `-s/--start N` and `-e/--end N` (inclusive, 0-based) on
  the **output clip**. Since the metrics `.vpy` already samples with
  `clip[::step]`, the ranges index *sampled* frames: `ceil(nframes/step)`
  samples split into up to 8 contiguous chunks (`sample_chunks` in
  `crates/core/src/boost.rs`).
- Concurrent LSMAS access to one source is safe: three simultaneous vspipe
  processes opened the same not-yet-indexed MKV, each scored its own range,
  no corruption, no lock failure (bundled LSMAS wheel, 2026-12-07).
- Each worker writes its own `props-<i>.json` (same incremental `vspipe -j`
  format); the app sums their frame counts for the progress bar and merges
  them in chunk order into the usual `props.json` (`merge_props_json`), so
  stage 3 is unaware of the chunking. Worker files are deleted after merge.
- Scores are identical to a single-process run: `scripts/test-boost.ps1`
  section 5 runs the same source once with 1 worker and once with 4 and
  compares every XPSNR value (the SVT-AV1 fast pass is deterministic for a
  fixed version/preset, so the frame pairs are the same).
- `scoring_jobs` (0 = auto: one process per core, capped at 8). Each worker
  decodes source + fast pass itself, so many workers cost RAM; the metrics
  `.vpy` sets `core.max_cache_size = 512` to keep each process modest.
- `core.max_threads` does **not** exist in R82 (AttributeError - verified);
  worker oversubscription is left to the OS scheduler, bounded by the
  worker cap.
- The GPU metric always runs a single process (VShip parallelises on the
  GPU itself).

## VShip (GPU SSIMULACRA2, upstream `--ssimu2 gpu`)

- VShip moved off GitHub: https://codeberg.org/Line-fr/Vship. License MIT.
  We use v5.1.2 (2026-10-06), asset `FFVship_Vulkan.zip`; inside,
  **`libvship.dll` alone is the VapourSynth plugin** (namespace `vship`,
  id `com.lumen.vship`). Dropping it next to the other plugins makes
  `core.vship` appear in the bundled R82 - verified, no other DLL from the
  zip is needed (`FFVship.exe`/`ffms2.dll` serve the standalone CLI).
- Filter call (same form upstream Auto-Boost uses):
  `core.vship.SSIMULACRA2(clip[::step], rec[::step], numStream=2)`;
  each output frame carries the float property **`_SSIMULACRA2`**
  (underscored - the vs-zip property is `SSIMULACRA2`). Both clips may be
  YUV 420/422/444 at 8 or 10 bit (blank 8- and 10-bit runs verified
  end-to-end through `vspipe -j`).
- `numStream` defaults to the VapourSynth thread count and VShip needs
  `9 * 4 * width * height * 4/3` bytes of VRAM **per stream** (~332 MB per
  stream at 4K), so it must be pinned; we use 2, like upstream (~664 MB at
  4K). The Vulkan backend runs on Nvidia, AMD and Intel; it needs the
  system `vulkan-1.dll` (present with any current GPU driver). Upstream
  warns against the AMD/HIP build on Windows; Vulkan is the portable
  choice.
- Availability: the app pre-checks `libvship.dll` in the runtime plugin
  folder before stage 2 and fails with a clear message (Tools page) rather
  than silently falling back to CPU, so the zones a user gets always match
  the metric they picked. The Tools updater installs the Codeberg zip via
  the `codeberg:` repo prefix (`gh::list_releases` - Gitea JSON shape, with
  `draft` releases filtered, verified against the live API).

## Speed context (measured on this machine, small clips unless noted)

- vship SSIMULACRA2 (Vulkan) beats vs-zip SSIMULACRA2 (CPU) several-fold;
  upstream's own table (RTX 4050): CPU vszip ~45 fps vs Vulkan vship
  ~166 fps at 1080p. XPSNR stays the fast, calibrated default.
- Scoring is minutes; the final pass is hours. The gains here matter but
  never dwarf the final encode.
