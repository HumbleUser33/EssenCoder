# FFT3dNeoCL - driver-state performance anomaly (full diagnostic)

Date: 2026-12-08. Measured by hand over one day on a single machine, in the
context of the EssenCoder project (a portable Windows front end that drives
the plugin through VapourSynth; its repo holds this document and the repro
scripts).

Audience: whoever works on `HumbleUser33/FFT3dNeoCL`. Everything below is
reproducible with the script and the .vpy in this repo; the numbers are raw
`vspipe` stderr and `nvidia-smi` output, not model estimates. Second
audience: an in-repo session working on how EssenCoder drives the filter -
read the TL;DR symptoms, then "What EssenCoder runs today", before
changing anything; the "How to reproduce" rules (reboot reset, stdout to
NUL) apply to every measurement you take.

## TL;DR

**Symptom 1 - two discrete speed states.** The same machine, the same
`vspipe` command line and the same clip run in two discrete, reproducible
speed states:

| State | Chain throughput (single process) | Per-frame wall time |
|-------|------------------|---------------------|
| "Fast" | **51-65 fps** | 15.4-19.6 ms |
| "Slow" | **29-34 fps** | 29-34 ms |

The fast state appears only on the **first FFT3D use after the device was
left alone** (reboot, or tens of minutes without the chain); any use soon
after lands slow, even 2 minutes later. See "Refined model" for the table.

**Symptom 2 - multi-process scaling is unreliable.** Several vspipe
processes (separate OpenCL contexts) overlap the waiting *sometimes*: the
raw chain once measured ~119 fps aggregate at 4 workers, but the
production pipelines plateau far lower and *flat past 2-4 workers*
(fast pass ~63, scoring ~27-40 sampled-fps). Which session scales is part
of the open question - see "In-app scaling" and "Multi-process does not
unlock the scoring pipeline either".

**Classifying any single run** (this machine, this clip): a single-process
chain run at ≥50 fps was fast, 29-34 slow, 40-49 partial recovery.
(The sections written before the Refined model, further down, call these
two states "fresh" and "aged" - same states, the labels stuck.)
Two rules before measuring anything: a **reboot is the only deterministic
reset**, and vspipe's **stdout must go to NUL** (piping through
PowerShell caps results ~59 fps and already skewed one curve - see row 12
of "What is NOT the cause").

## Follow-up 2026-12-13: v1.1 is installed - the chronic slow state is gone, an sporadic infinite stall remains

The bundled plugin was updated to **v1.1** (map-mode default, `FFT3DNEOCL_XFER`,
`FFT3D_DEBUG_TIMING`) on 2026-12-08. Effect measured: the chronic two-speed
state of the sections below did not reappear - a 2026-12-12 probe ran the
chain at 93-99 fps single-process (docs/gpu-boost-findings.md), faster than
the best pre-v1.1 reading. What remains is **sporadic, apparently infinite
waits inside the OpenCL calls**, caught here with 2 s-granularity telemetry
(app-level reproduction of the EssenCoder auto-probe on `Sample-ORIG.mkv`,
4K HDR, first FFT3D use of the session):

| t | what happened |
|---|---------------|
| 08:36:12 | fresh `vspipe` (plugin v1.1) starts the 5-frame candidate step |
| ~08:36:2x | frame 1 completes (ffmpeg writes its PNG and exits, `-frames:v 1`) |
| 08:36:25 → 08:39:12 | vspipe **frozen**: CPU time pinned at 4.234 s, process alive; GPU 0 % utilization, P2, 41 W, no throttle-reason bits, device context still mapped; ffmpeg gone (so not a stdout-pipe wait) |
| 08:39:12 | app timeout kills it; **a fresh vspipe does the identical step in ~2 s**; every further step of the analysis runs at fast-state speed and the probe completes |
| 08:41 (same session, standalone) | the hung `.vpy` byte-for-byte plus variants, 6/6 pass in 0.6-2.1 s: full planes bt=3 at 20.6 fps, luma-only, single frame, and a 115-frame run at **69.3 fps** with `FFT3D_DEBUG_TIMING=1` healthy (chroma wall 1.57 ms/frame = h2d 0.27 + kern 0.61 + d2h 0.56 + other 0.12) |

So: content-independent, script-independent, transfer-mode-independent -
**session state**, the same family as the chronic state studied below, this
time with the wait never returning. The 2026-12-08 "frozen at ~5 s CPU for
20+ minutes" observation is the same phenomenon (that one was killed by
hand, which is also what clears it here). This machine's environment rules
out the usual suspects: `nvidia-smi -q` reports **GSP Firmware Version:
N/A** (so GSP is not involved here), TDR registry values are all default,
`HwSchMode` (HAGS) is not set.

Why one stuck wait freezes everything in-process, by the plugin's own
construction: the filter body is serialized by a `std::mutex`
(`plugin.cpp` 42-44), every instance shares **one command queue**
(`context.hpp` 53-72), and the per-frame path is a fully-blocking sequence
map→memcpy→unmap→kernels→…→map→memcpy→unmap→`clFinish`
(`pipeline.cpp` 548-569, 659-840). At most one OpenCL wait is ever
outstanding per process, so a lost completion equals a dead pipeline - the
pre-v1.1 chronic 29-34 fps was the mild version of the same waits, an
infinite wait is the severe version. EssenCoder's app-side response:
probe steps trimmed to one output frame, 45 s step budgets with two
fresh-process retries, and the multi-process fast pass (separate contexts
overlap the waits, "The 4-process result is the key one" below). No
in-plugin fix can *recover* an indefinite wait (OpenCL waits have no
timeout, and TDR cannot fire since the GPU hangs on nothing) - but the
Suggestions 1-3 (pinned rings, batched/overlapped syncs, real
`num_streams`) reduce how often a single submit sits unprotected and
should stay on the list. A `procdump -mm` of the next stuck vspipe will
be appended here (capture loop: `scripts/fft3d-hang-catch.ps1`).

Driver-branch context for the next repros (December 2026, public release
notes): this machine runs **610.88**; the 621.x branch (621.14 WHQL
onwards) **switched NVIDIA's OpenCL stack to the new Clang/NVVM 7.0
compiler by default** and fixed "video playback freeze" bugs (scoped to
RTX 50), while users reported G-SYNC stutter and Event-ID-153 issues
unfixed on that branch. Nothing published names our exact wait, but an
A/B of the two branches (610.88 vs a 621.x with the new OpenCL compiler)
is a cheap, reversible experiment for whoever reproduces this.

Catch-loop result, same day: `scripts/fft3d-hang-catch.ps1` ran the exact probe that hung at
08:36 (Sample-ORIG, fresh cache) **6 times with a 4-minute idle gap before each run - 6/6 clean,
no stall, identical verdict every time** (luma-only sigma 2.0, shrink -12.8%). So the wait is
sporadic (the 08:36 trigger involved a longer driver-session history than 4 minutes of
idleness), not deterministic, and the retry design is the right shape of defense. The dump
loop stays in `scripts/` for the next occurrence.

## Refined model, same day: the fast state is "first FFT3D use after the device was left alone"

The original model ("aging by itself after 25-40 min of session") was
wrong about *time*; a controlled reboot test plus a later in-session run
pin down what actually matters (production app, 1507-frame clip, the
app's own `fast pass finished` log lines, 2026-12-08 afternoon):

| Time | Mode | Fast-pass result |
|------|------|------------------|
| 14:03:22 | first encode after reboot #1, 4 parallel workers | 23.9 s - 63.0 fps aggregate (per-worker vspipe 17-20 fps) |
| 14:09:36 | 4 parallel workers, ~6 min later | 24.2 s - 62.2 fps |
| 14:13:48 | first encode after reboot #2, single pass | 26.7 s - **56.5 fps** (fast state) |
| 14:15:32 | single pass, ~2 min later | user-read ~30 fps (cancelled mid-pass, no completion line) |
| 14:33:32 | single pass, ~18 min later, **no reboot** - the FFT3D chain was unused meanwhile (only app tests without the plugin) | 29.3 s - **51.5 fps** (fast state again) |

- The two speeds are real and reproducible; a run with recent prior use
  is always the slow band (single-pass **29-34 fps** on this clip) and a
  first use after a reset the fast band (**51-65 fps**) - with occasional
  middle readings during partial recovery (43 fps once, after 73 min of
  idle).
- What restores the fast state is **the FFT3D chain being unused for a
  while** (~18 min was enough here), or a reboot - being the first run
  after boot works because boot resets the device. It is NOT session
  age: 2 minutes after a fast run, the next run is already slow.
- The parallel mode (4 workers) sits at **62-63 fps aggregate in either
  state** - it is the practical mitigation: it hides the slow state
  (~30 fps single) and its ceiling means the fast state (~51-65 fps
  single) gains it little. Same conclusion as the "In-app scaling"
  section: the plateau is the parallel pipeline itself.

Downstream consequence for upstream: a reboot is the deterministic
reset - plain non-use of the FFT3D chain *can* restore the fast state
(18 min did today) but is not guaranteed to (73 min of idle once yielded
only a middle 43 fps, and earlier the slow state survived 25-40 min
gaps), so a repro should compare run 1 vs run 2 across a reboot, or
classify every measurement by its measured fps. A loop without the gap
only ever measures the slow state.

Nothing changes between the states except the device/context history:
same clocks (see below), same GPU utilization (14-19%), same device-buffer
allocations, same PCIe link, no background load. The slow state takes any
use of the chain once it has been used recently (even 2 minutes ago); it
returns to fast only after the device has been left alone - always across
a reboot, sometimes after tens of minutes without the chain (partial
recoveries are observed: 43 fps after 73 min idle, 51.5 fps after ~18 min
of no-FFT3D-use) - the recovery window is not yet quantified.

Four concurrent single-threaded `vspipe` processes of the **raw chain** in
the slow state each still ran ~30 fps, i.e. **~119 fps aggregate - 3.5x
what one process gets** (probe script, 2026-12-08). In that configuration
the GPU is not the limit and the four contexts do not contend. What doubles
in the slow state is therefore a **per-process, per-frame wait inside the
submit/sync path of one OpenCL context**. Caveat: the later production
pipeline runs of the same day did *not* reproduce that perfect overlap
(fast pass plateaued at ~63 aggregate, scoring flat past 2 workers) - so
"multi contexts hide the wait" holds only sometimes, and the overlap
efficiency is itself session-dependent (symptom 2 in the TL;DR). The
plugin would be immune to the whole driver mystery if the per-frame path
overlapped inside one process instead of waiting (see "Suggestions").

## Environment

| | |
|---|---|
| GPU | NVIDIA GeForce RTX 4080 SUPER 16 GB |
| Driver | 610.88 (Windows; NVIDIA App global power mode "Prefer maximum performance", active in both states) |
| OS | Windows 11 Pro 10.0.26300 |
| CPU / RAM | Ryzen 7 9700X-class, 16 threads / 32 GB |
| Plugin | `fft3dneocl.dll` v1.0 (VapourSynth R82 portable, bundled by EssenCoder) |
| Clip | `Riddick-ORIG.mkv`, 3840x2160 HEVC 10-bit, 1507 frames |

The chain (also written by `scripts/fft3d-state-probe.ps1`):

```python
import vapoursynth as vs

core = vs.core
clip = core.lsmas.LWLibavSource(source=r'...\Riddick-ORIG.mkv')
clip = core.std.Crop(clip, left=0, top=280, right=0, bottom=280)   # -> 3840x1600
clip = core.fft3dneocl.FFT3D(clip, bt=5, sharpen=0.3)
clip = core.resize.Spline36(clip, width=1920, height=800)
clip.set_output()
```

Device buffers reported at init: `1269.4 + 2 x 323.5 MiB` (~1.9 GiB),
identical in both states.

## How to reproduce

```
.\scripts\fft3d-state-probe.ps1            # 3x back-to-back + 4-way concurrent
```

Single run, without the script (stdout must go to NUL - see the artifact
warning below):

```
vspipe -s 0 -e 299 -c y4m chain.vpy - 1>nul 2>err.txt   # fps line lands in err.txt
```

Schedule observed on 2026-12-08 (all standalone `vspipe`, no application
involved):

| Time | Event | Result |
|------|-------|--------|
| 09:39 | boot | |
| 09:45-09:48 | full production encode #1 (fast pass = this chain + SVT-AV1) | fast pass **65.5 fps** |
| ~09:52 | standalone probe, 300 frames | **62.8 fps** (still fast, 12 min after encode #1) |
| 10:02-10:05 | full production encode #2 (scoring with 6 GPU workers at 10:03, VRAM peak ~14 GB) | fast pass **64.2 fps** |
| 10:12 onward | standalone probes, back-to-back, nothing else running | **30.9 / 32.3 / 32.5 / 32.7 / 31.4 / 33.6 / 34.5 fps** |

So the flip happened ~1-9 min after encode #2's GPU scoring peak, without
any user action; and earlier it had survived 16+ min after encode #1's
identical peak. An early reading of this schedule - "aging once the device
has been up ~25-40 min" - was superseded the same afternoon by the
"Refined model" section: every use of the chain re-triggers the slow
state, so the back-to-back probes from 10:12 on are slow *by
construction*, and uptime per se is not the trigger.

Recovery curve (fast-pass runs of the full pipeline):

| Idle before run | fps |
|-----------------|-----|
| reboot | 65.5 |
| ~9.5 h (overnight, monitors off) | 61.8 |
| 73 min | 43.2 |
| 12 min | 31.4 |
| 2 min | 30.9 |

Long idle behaves like a boot, consistent with the device reaching a low
power state and re-initializing on wake.

## What is NOT the cause (measured)

| # | Hypothesis | Measurement that refutes it |
|---|------------|------------------------------|
| 1 | Thermal / power throttling | During an aged-state probe: 53 degC, 67 W, `clocks_event_reasons.active = 0x1` (none). Identical readings in both states. |
| 2 | Core clock state | In the aged state, `nvidia-smi -lgc 2790,2790` (admin) -> still **32.9 / 34.0 fps**. Fresh-state fast passes run at 2730-2790 under load, aged at 2580 - an 8% difference against a 2x slowdown. The NVIDIA App "Prefer maximum performance" mode was enabled in both states (idle pinned at 2580 MHz / 45 W in both). |
| 3 | Memory clock state | 12001 vs 11751 MHz reported depending on load; irrelevant given #2 - locked clocks change nothing. |
| 4 | PCIe link or volume | Link Gen4 x16 at full width in both states. y4m flow at 30 fps for this chain is ~1.1 GB/s, ~3% of Gen4 x16. |
| 5 | Spill to shared GPU memory (WDDM) | `\GPU Process Memory(pid_*)\...`: vspipe = **2224 MiB dedicated / 72 MiB shared in both states**, identical to the MiB. |
| 6 | VRAM pressure / fragmentation as a direct trigger | Aged-state probes run standalone at 3.8/16.4 GB used, no recent spike in the last minutes, and the state persists unchanged. |
| 7 | Background CPU contention | `\Process(*)\% Processor Time` top snapshot in the aged state: no process above 5%. Total CPU busy during a 33 fps probe: ~12%. |
| 8 | The driving app (egui GUI) redrawing | Killed the app, re-probed: still 31-34 fps. Reproduces with standalone `vspipe`, no application at all. |
| 9 | Another CUDA/OpenCL client time-slicing | `nvidia-smi --query-compute-apps`: no llama.cpp/CUDA compute process; only desktop D3D apps (Explorer etc.), present in both states. An LM Studio server was running; its log shows only `/models` polling, no inference. |
| 10 | Warm-up / JIT / cache within a run | Full 1507-frame aged run: **33.35 fps flat from the first second to the last** (telemetry at 1 Hz: clock, util, power constant; no ramp). |
| 11 | LSMAS index rebuild | Deleting the `.lwi` and re-running: still 33 fps in the aged state. |
| 12 | Measurement harness | stdout must be redirected to NUL. `vspipe ... | Out-Null` in PowerShell (or any pipe-to-PowerShell) caps the *aggregate* around ~59 fps and produced an earlier wrong scaling curve - see below. |

Task Manager note (for anyone re-running this): Task Manager's "3D" graph
reads ~95% while `nvidia-smi` and HWiNFO/NVAPI read 14-19%. That is counter
semantics (time-slice occupancy of the 3D engine vs actual SM activity);
`nvidia-smi` and NVAPI figures are used throughout here.

## Where the time goes

| Configuration | Wall / frame | GPU real work / frame | Note |
|---------------|-------------|-----------------------|------|
| Fresh, 1 process | 15.9 ms | ~8 ms equivalent | |
| Aged, 1 process | **29-30 ms** | ~8 ms equivalent | utilization still 14-19% |
| Aged, 4 processes | ~30 ms each | ~8 ms | **119 fps aggregate** |

`vspipe --filter-time` in the aged state (300 frames, 8.71 s wall):
`FFT3D 86.31 s` - the filter accumulates roughly **10x the wall time**
across its threads, i.e. threads sit blocked in the plugin's wait calls,
they do not crunch. Yesterday's variant matrix (same repo,
`docs/fft3d-performance.md`: luma-only, `bt=1`, block-size, resolution)
shows the same: cutting 2/3 of the GPU work does not move the frame time.
Kernel time itself was measured at ~3.6 ms of the ~25.7 ms attributed to
FFT3D in the aged state.

The 4-process result is the key one:

```
workers=1:  300f in 9.2s   -> 32.6 fps
workers=4:  each 300f in 9.0 / 11.8 / 10.1 / 9.7s -> 33.3 / 25.5 / 29.6 / 30.9 fps (~119 fps aggregate)
```

If the aged state were a hardware or scheduler limitation, 4 processes
would each slow to ~8 fps. If it were cross-process contention, the 4-way
per-process rate would drop. It does not: four OpenCL contexts overlap the
waiting perfectly, so the doubled cost is a **serial wait inside each
process's own frame path**, and the GPU sits ~2/3 idle even with four
contexts.

Re-read this with the caveat from the TL;DR: the perfect 4-way overlap is
a property of *this raw chain in this session*. The production pipelines
measured the same day reach an aggregate ceiling around 63 (fast pass,
encoder included) or flat ~30-40 (scoring) long before four independent
copies of the chain should pay - so the overlap is not guaranteed, and any
fix should be validated on the real pipelines, not only on this chain.

## In-app scaling: why EssenCoder caps the parallel fast pass at 4

The production app splits its Auto-Boost *fast pass* (this same FFT3D chain
plus a `SvtAv1EncApp` encoder per process, merged back into one IVF) over
N worker processes. Two production runs of `Riddick-ORIG.mkv` (1507 frames,
crop to 1920x800, identical settings) measured on 2026-12-08 confirm the
4-process curve and show it **flattening at 4**:

| Fast-pass workers | Per-worker vspipe | Aggregate fps | Fast-pass wall | Zones emitted |
|-------------------|-------------------|---------------|----------------|---------------|
| 4 (job #6) | ~17-19 fps | **62.9** | 24.0 s | 12 |
| 6 (job #8) | ~12 fps | **61.6** | 24.5 s | 14 |

Per-worker throughput fell from ~18 to ~12 fps when going 4 -> 6, so the
aggregate did **not** improve (in fact marginally regressed, within run-to-run
noise). Each additional segment start also forces an encoder keyframe, so
6 workers emitted **2 more zone boundaries** (at the segment starts
252 / 504 / 756 / 1008 / 1260) than 4 workers did, for zero speed gain and
no quality benefit (mean score 38.74 vs 38.73, identical CRF range).

This is the empirical justification for `boost::MAX_FASTPASS_JOBS = 4`
(the automatic sizing): the aggregate plateau is at 4 on this card, and
going higher only trades memory headroom (6 FFT3D workers load ~11.4 GiB of
device buffers, tight against ~14.7 GiB free) and boundary count for nothing.
The app does allow a manual override above the auto value (up to 8), with a
UI warning, for smaller machines that need to go the *other* way down.

## Multi-process does not unlock the scoring pipeline either (N-sweep, 2026-12-08)

The Auto-Boost *scoring* stage (LSMAS decode of source + fastpass, this FFT3D
chain, then a CPU metric) plateaued much lower than the fast pass in a direct
N-sweep: 1/2/4/6 workers = **26.5/39.7/39.3/38.2** sampled-fps aggregate, and
a variant with FFT3D removed still plateaued flat at ~50 (GPU 10-15 %) - so
the flatness is not OpenCL-specific either. XPSNR cost, `core.num_threads`
(1..16) and the fast/slow state were measured out as the ceiling (see
`docs/scoring-parallel-vship.md`, "Worker-count scaling"). During 6-worker
scoring the CPU reads ~100 % (6 x ~2.7 cores) with the GPU at ~30 % -
spin-waiting, consistent with the per-frame-wait model above, but with an
aggregate cap that more contexts cannot divide.

Note the tension: 2026-12-07 measured the FFT3D chain scaling to 4 workers
(30/43/51/59 fps), 2026-12-08 measured it flat past 2 in a different session.
Whether multi-process overlaps *the doubled wait* of the slow state at all is
apparently part of what the session decides. The app now auto-selects 2
scoring workers (`boost::GPU_SCORING_PLATEAU_WORKERS`, since renamed
`GPU_SCORING_AUTO_WORKERS` and lowered to auto = 1 by the 2026-12-10
production follow-up, see `docs/scoring-parallel-vship.md`), manual up
to 8, VRAM as hard ceiling.

Production follow-up 15:06 with the new auto value (2 workers, 8 threads
each): scoring took 18.8 s = **26.8 sampled-fps** on the same clip - zones
and mean score identical to the 6-worker runs, but the absolute plateau
value itself drifted (14.3-15.4 s at 6 workers that afternoon). Every
number above classifies its own session; none of them is a stable machine
constant.

## What EssenCoder runs today (before touching the filter from the app side)

Facts a session working on the filter *through this app* must not
re-derive:

- **The live call is `FFT3D(clip, bt=5, sharpen=0.3)`** (user profile).
  `filters::vpy_args` only emits non-default values, so sigma 2.0 and
  beta 1.0 never appear in the generated `.vpy` - they are the plugin's
  documented defaults, and the plugin does see them. The bare
  `FFT3D(clip)` seen in some captured scripts comes from test jobs that
  never changed a parameter.
- **Chain order**: crop to 3840x1600, then FFT3D, then Spline36 to
  1920x800 ("Denoise first", the default). "Resize first" makes FFT3D
  process ~1.5 MP instead of 6.1 MP - measured ~3.7x there
  (`docs/fft3d-performance.md`), the single biggest knob on the app side.
- **Three call sites** generate a filter chain: the Auto-Boost fast pass
  `.vpy` (feeds SVT-AV1), the metrics `.vpy` (feeds XPSNR/SSIMULACRA2),
  and the final encode `.vpy`. The grain-table pre-analysis
  (`filters::render_grain_vpy`) deliberately *never* runs the denoiser.
- **Process topology defaults**: fast pass single-process (parallel is
  opt-in; auto caps at `MAX_FASTPASS_JOBS`=4, manual ≤8); scoring auto =
  1 worker with a GPU denoiser (`GPU_SCORING_AUTO_WORKERS`, lowered from
  2 on 2026-12-10, manual
  ≤8), each pinned to `core.num_threads = cores/workers` and a
  RAM-derived cache. Worker counts live in `crates/core/src/boost.rs`,
  the scripts in `crates/core/src/filters.rs`.
- Open questions worth attacking with filter-side experiments:
  1. What exactly re-triggers the slow state (any OpenCL submit? device
     idle power state?) - `scripts/fft3d-state-probe.ps1` classifies a
     session in ~2 min.
  2. Whether structural parameters (`bt`, `planes`, block sizes) move the
     per-frame *wait* at all - the variant matrix showed cutting GPU
     work does not (kernel is ~3.6 ms of ~25.7 ms attributed).
  3. Where the ~2.7 cores/process spin during waits lives (plugin
     map/wait calls vs VapourSynth) - `FFT3D_DEBUG_TIMING` (Suggestion
     4) would answer it in one run.
  4. Whether real `num_streams` (Suggestion 3) buys one process what
     four processes get externally.

## Suspects

Ordered by how well they fit all the data (state flips on device
re-initialization; only the per-process serial path is affected; no
measurable hardware difference):

1. **WDDM submit/complete latency of the per-frame OpenCL path varies with
   driver session state.** FFT3D's frame path (inferred from behavior, the
   source is a fork of neo_FFT3D) does pageable host-buffer transfers plus
   synchronous per-frame waits. Pageable transfers through WDDM go through
   probe-and-lock + driver staging copies whose cost is known to depend on
   driver-internal pool state; a driver that has handled large multi-GB
   multi-context loads (the Auto-Boost scoring stage peaks ~14 GB over 6
   contexts) may keep a degraded staging/deferred-submit path until the
   device re-initializes. Everything the user can measure looks identical
   because the bytes on the wire are identical - only the latency path is
   worse.
2. **GSP/RM scheduling quantum change.** The device "learns" a workload
   pattern after tens of minutes and stretches timeslice wakeups for
   spiky/light-duty single-context clients (each FFT3D frame is a ~8 ms GPU
   burst separated by ~20 ms of CPU work). Multi-context clients hide it;
   long-deep-idle re-init resets it.
3. Some other driver-session resource (kernel validation cache, per-session
   allocation pools) - least likely, since per-frame cost, not init cost,
   is what changes.

The plugin cannot fix the driver, but it can make the frame path
insensitive to per-submit/per-wait latency, which is the only lever that
works from userspace.

## Suggestions (plugin-side)

1. **Pinned staging ring buffers.** One `CL_MEM_USE_HOST_PTR` (page-locked,
   e.g. via `VirtualAlloc` + registration, or `clAllocateMemory` path on
   NVIDIA's runtime) ring of N frames for H2D and M frames for D2H, with
   sub-buffer offsets. Kills per-frame probe-and-lock and the pageable
   double-copy.
2. **Batch and overlap the syncs.** No blocking `clEnqueueMapBuffer` /
   `clWaitForEvents` per plane / per step: enqueue all kernels for the
   frame on one queue, wait once (`clFinish` / single event). Even better,
   an async 3-stage pipeline (H2D | kernels | D2H) so frame N copies while
   frame N-1 computes. The fresh state proves the machine sustains
   15.9 ms/frame for this chain - the code path to get there already
   exists implicitly when the driver is fresh; the goal is to get it
   always.
3. **Make `num_streams` real** (currently documented as accepted for future
   use). With 2-3 streams/queues per instance, one process could hide its
   own submit latency the same way four processes do externally.
4. **Debug timing behind an env var** (e.g. `FFT3D_DEBUG_TIMING=1`): per
   leg H2D ms / kernels ms / D2H ms / wait ms printed every 100 frames.
   That alone would identify which leg doubles in the aged state - today
   the only observable is end-to-end fps.
5. **Harness warning for bug reports**: redirect stdout to NUL (`... -
   1>nul` on Windows). Piping y4m through a shell/PowerShell caps results
   (~59 fps aggregate measured) and has already skewed one scaling curve.

## Files in this repo

| Path | Role |
|------|------|
| `scripts/fft3d-state-probe.ps1` | This diagnostic's repro: 3 back-to-back single probes (stdout to NUL) + N-way concurrent, with clock/util/throttle and per-process dedicated/shared memory sampling. |
| `scripts/fft3d-perf.ps1` | Variant matrix (planes, bw/bh, resolution...) + worker scaling from 2026-12-07 (note: its §2 pipes stdout through PowerShell - superseded for scaling numbers). |
| `docs/fft3d-performance.md` | The variant matrix and what EssenCoder does with it. |
| `docs/scoring-parallel-vship.md` | The scoring stage's own measurements; its "Worker-count scaling" section holds the N-sweep table behind symptom 2. |
