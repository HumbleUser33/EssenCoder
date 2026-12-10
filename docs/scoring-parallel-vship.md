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
- `scoring_jobs` (0 = auto: one process per core, capped at 8).
- **RAM/VRAM budget (why the naive version thrashed).** A vspipe scores
  with `core.num_threads` scheduler threads **by default = every core**,
  and every in-flight frame pair is pinned RAM (~25 MB at 4K 10-bit).
  With 8 workers that is 8x the core count of threads and the frame cache
  blows past `core.max_cache_size`, so VapourSynth repeatedly logs
  "Memory usage still over the limit, flushing pipeline" and scoring
  grinds to ~0.3 fps (measured on a 4K HDR sample). Fix: the metrics
  `.vpy` pins `core.num_threads = cores/workers` and a per-worker
  `core.max_cache_size` sized from installed RAM
  (`boost::scoring_worker_budget`: RAM/workers/3, clamped 512..3072 MiB).
  Both properties are settable in R82 (verified); `core.max_threads` does
  **not** exist (AttributeError - verified), only `core.num_threads`.
  Installed RAM is read with `GetPhysicallyInstalledSystemMemory`
  (`runner::installed_ram_mib`).
- **Shared LSMAS index is built once, single-process.** Every scoring
  worker opens `fastpass.ivf`, and LSMAS writes its `.lwi` index next to
  a source on first open - concurrent creation corrupts it. Measured
  2026-12-08 with 8 workers on the real Riddick file: workers died with
  "Unexpected end of file while reading index entry", "lsmas: failed to
  get video track" or truncated clips ("XPSNR: all input clips must have
  the same length"); another run survived only because LSMAS rebuilt the
  index after the failed read. `run_metrics_parallel` now runs
  `vspipe --info` on the metrics script first (instantiates every
  `LWLibavSource`, writes the indexes), then the workers only share
  finished indexes. Concurrent *reads* are safe.
- The worker-failure message now carries the failing vspipe's last
  stderr lines instead of only the plugin hint (a real index race once
  surfaced as "is the vs-zip plugin installed?").
- **GPU filters and worker count.** A GPU metric (VShip) always scores
  in a single process. A GPU denoiser (FFT3D) no longer does: its frames
  are serialized per process while the card idles, so overlapping
  workers *can* pay off - but the measured plateau is low and the auto
  choice is now **1** (section "Worker-count scaling" below); a manual
  count is honoured, and free VRAM (measured ~2.1 GiB of OpenCL buffers
  per process at 4K) is the hard safety ceiling either way. The metrics
  `.vpy` runs the same filter chain as the encode, so FFT3D (OpenCL) is
  in it too: each vspipe loads its own device buffers (~1.9 GiB at 4K
  with three planes), and over-filling VRAM is what crashed 8 workers
  back then. The grain-table pre-analysis never runs the denoiser at
  all (`filters::render_grain_vpy`, see `docs/film-grain-findings.md`
  item 10).
- The GPU metric always runs a single process (VShip parallelises on the
  GPU itself).

## Worker-count scaling, measured (2026-12-08, Riddick 4K job)

The field complaint: stage 2 always runs at ~32 sampled-fps aggregate,
"never above", whatever the worker count. Direct N-sweep of the real
`metrics.vpy` (threads=2 as generated, 300 samples, one session, vspipe
per range as the app runs them):

| Workers | FFT3D + XPSNR (full) | no-FFT3D variant |
|---------|----------------------|------------------|
| 1 | 26.5 fps | 50.8 fps |
| 2 | 39.7 fps | - |
| 4 | 39.3 fps | 52 fps |
| 6 | 38.2 fps | 47 fps |

- **Past 2 workers the throughput is flat** - 6 workers just share the
  same ceiling (6 x 6.4 = the observed 33-38). Only 1->2 buys anything
  (+~50 %).
- Ruled out as the ceiling: **XPSNR** (swapping in `std.PlaneStats`
  changed nothing), **`core.num_threads`** (1/2/4/8/16: 20-28 fps,
  flat), and the **fast/slow FFT3D state** of `docs/fft3dneocl-diagnostic.md`
  - production runs show scoring durations rock-solid at 14.3-15.4 s
  while the fast pass of the same job swings 28.5 -> 62.9 fps. The
  scoring "32" matching the slow-state number is a coincidence of two
  different bottlenecks.
- Removing FFT3D raises the flat ceiling 38 -> ~50, so the denoiser is
  worth ~25 % of it; the rest is a global serialization still not
  pinned down. During 6-worker scoring the CPU looks 100 % busy
  (~2.7 cores x 6) with the GPU at ~30 % - per `docs/fft3dneocl-diagnostic.md`
  that is processes spin-waiting, not computing.
- This partially contradicts 2026-12-07 (`docs/fft3d-performance.md`:
  1/2/3/4 = 30/43/51/59, scaling to 4). Whether scaling continues past
  2 appears session-dependent, like the two-speed anomaly itself. The
  first consequence chosen was **auto = 2** - and the follow-up below
  moved it to **auto = 1** (`boost::GPU_SCORING_AUTO_WORKERS`); a manual
  count up to 8 remains for the sessions that do scale, still under the
  free-VRAM cap.

## Follow-up: auto dropped to 1 (2026-12-10)

The N-sweep above measured scoring alone. In production the scoring
often runs **beside the grain-table pre-analysis**
(`docs/grain-scoring-overlap.md`), and there the extra FFT3D scoring
worker was net negative: real jobs showed no scoring gain past 1 (the
sweep's 1->2 +50 % did not reproduce once the grain feed shared the
card) while the second vspipe stole device and RAM from the overlapped
analysis. So the auto sizing for a GPU denoiser is now **1**; the
manual range (1..8) still buys the multi-worker behaviour on the
sessions and CPUs where the sweep above does hold.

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
