# Forcing GPU boost during encodes - investigation (and why the app does not)

Date: 2026-12-12. Question (from the user): during encodes, should EssenCoder
force the GPU into sustained high clocks - "a real load, not a light one that
merely wakes the GPU up" - so the filter stages stop being slow?

**Answer: no.** The clock lever was measured twice and does not move the
problem, and a "keep the GPU busy" helper would actively make the observed
anomaly worse. The shipped mitigations (parallel fast pass, auto worker
sizing) target the real cause.

## What the machine actually does (measured)

The final encode itself is CPU work (SVT-AV1). The GPU enters only for the
FFT3D denoise chain and the VShip scoring - both VapourSynth/OpenCL paths.
Everything below is the user's machine (RTX 4080 SUPER, driver 610.88, NVIDIA
App power mode "Prefer maximum performance").

| Fact | Where |
|------|-------|
| Idle clocks are already pinned high: 2580 MHz / 45 W at idle in every state ("Prefer maximum performance"), 2730-2790 MHz under the FFT3D chain. There is no clock ramp to fix. | `docs/fft3dneocl-diagnostic.md` "What is NOT the cause" row 2 |
| Locking the clocks as administrator (`nvidia-smi -lgc 2790,2790`) changes nothing: the slow state still measured **32.9 / 34.0 fps**. | same doc, row 2 |
| No within-run warm-up: a full 1507-frame run in the slow state was **33.35 fps flat from the first second to the last** (clock/util/power constant at 1 Hz). | same doc, row 10 |
| In every state the GPU is far from saturated during the chain (14-19% real utilization; ~8 ms of GPU work per 29-34 ms frame). More clock would speed up ~8 ms at most; the 2x loss is a per-process wait inside the driver submit path. | same doc "Where the time goes" |
| 2026-12-12 confirmation probe (`scripts/fft3d-state-probe.ps1`, same driver): single-process chain **93.4 / 99.1 / 97.0 fps** (an even *faster* fast-state band than December 8's 51-65), clock 2580-2790 MHz, throttle reason 0x1 (none), util 4-43%. Same machine, same driver, same clip, double the fps of a week ago - **the state is driver-session-internal, the clock is not what varies.** 4 concurrent workers ran ~30 each (aggregate 108) while one process alone got 97: which configuration is faster is itself session-dependent. | this probe, 2026-12-12 |

## Why a "keep the GPU busy during encodes" helper is the wrong medicine

The anomaly's recovery model is the opposite of a wake-up problem: the slow
state is re-triggered by **any recent use of the FFT3D chain**, and only
*non-use* (tens of minutes) or a reboot restores the fast one
(`docs/fft3dneocl-diagnostic.md`, "Refined model"). A light background load
started at encode time would:

1. do nothing for clocks (already pinned, first table),
2. keep the device in the recently-used condition - the very definition of
   the slow state,
3. add contention and power draw for a workload the GPU finishes in ~8 ms
   anyway.

Forcing boost would also not be portable: `nvidia-smi` is not a bundled
tool, `-lgc` needs elevation, and the app's rule is no system changes.

## What EssenCoder does instead (already shipped)

- **Parallel fast pass** (`boost.fastpass_parallel`, auto-sized): four
  separate OpenCL contexts overlap the per-frame wait - aggregate ~119-120
  fps in the slow state where one process gets ~30. This is the real,
  measured mitigation for the exact same wait that boosting cannot touch.
- **Auto worker sizing** from free VRAM / cores (`runner::dedicated_gpu_free_mib`,
  `boost::gpu_denoise_scoring_jobs`), so multi-context never spills.
- **"Resize before Denoise"** on the Resize page: cuts the FFT3D work ~3.7x
  (`docs/fft3d-performance.md`) - the biggest honest GPU-side lever.
- **State visibility**: every fast pass logs its duration and fps, and
  `scripts/fft3d-state-probe.ps1` classifies a session in ~2 minutes, so a
  slow encode can be told apart from a slow-state session without guessing.

## Decision

No GPU-boost option in the app. The question is closed with measurements:
the clock is never the limiter on this machine (locked-clock test, no-ramp
test, and a session that doubled its speed at the same clock), and the one
user-side lever the measurements support - not hammering the chain before
and while a fast run matters - the parallel mode already exploits.
