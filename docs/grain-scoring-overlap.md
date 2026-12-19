# Grain table beside the Auto-Boost analysis

The Grain page option **"Overlap analysis"** (`GrainSettings::overlap_scoring`,
default **off**) runs the grain-table pre-analysis at the same time as the
**whole** Auto-Boost analysis - the fast pass and the scoring - instead of
after it. The job ends earlier and the analysis gets its own progress bar
stacked under the main one.

**2026-12-19 - early start.** The chain used to start at the scoring entry,
for historical reasons, not dependency ones: the grain analysis (scene-cut
detection, then the table) reads nothing but the **source** - never the
fast pass, the scores or the zones. It now starts at the analysis entry,
right before the fast pass, so the fast pass' wall time is no longer inside
the grain chain's critical path. Cyrano log pair of the same day: the grain
chain (scene cuts ~21 s + table ~77 s) finished ~100 s after the analysis
start instead of ~137 s (fast pass 37 s + grain after it) - the final pass
could begin ~50 s earlier. The field name `overlap_scoring` stays (job and
settings files keep loading).

**2026-12-19 - detector feed.** Since the same day the scene-cut detector
is fed the frames through the app's raw y4m pipe (`vspipe -c y4m
<raw-source .vpy> - | SvtScdEssential -`) whenever VapourSynth is set up,
instead of opening the file with its own FFMS2 reader: identical lists on
clean files, 10-25% faster, the tool's silent multi-minute index rebuild
disappears, and on streams with damaged GOP references the pipe list is the
one aligned with the frames the encoder actually receives
(`Test-samples/bench/scd-pipe-probe.md`). The FFMS2 file mode stays as the
automatic fallback (no VapourSynth, or a failed pipe attempt - both logged).

## When it applies

One rule decides, in code (`GrainSettings::overlap_scoring_active`, unit
tested) - the UI never re-derives it:

- grain mode **Table** with the **Auto** strength (not Difference),
- **Auto-Boost enabled** for a real CRF encode (test encodes run neither),
- `SvtFgEssential` installed.

Fallbacks to today's sequential pass (correct, just not faster):

- the Difference strength: it writes a multi-gigabyte denoised `.y4m` and
  saturates the GPU - overlapping it would double the disk and GPU peak;
- a resume whose scores are already cached: there is no analysis stage left
  to overlap, so the analysis runs after `run_stages` like before;
- any job with the option off (the default).

## How the hard parts are closed

- **LSMAS index race (the roadmap blocker).** The grain feed reads the
  source through the same `.lwi` as the fast pass and the scoring script,
  and concurrent index *creation* corrupts it. The grain thread therefore
  starts only from the analysis entry inside `run_stages`, right after a
  single-process `vspipe --info` prime of the source index. From there the
  grain feed only reads finished indexes. The metrics script also indexes
  the job's fresh `fastpass.ivf`: `run_metrics_parallel` primes that one
  single-process before its own scoring workers (it did not exist when the
  grain thread started).
- **Join on every path.** `std::thread::scope` spawns the analysis, so
  success, fast pass or scoring error and panic all join it before the
  worker moves on. On an error or cancel, the grain children are killed
  first: the analysis reads EOF and the join cannot wait a full analysis
  out.
- **Two pid slots.** Cancel kills `pids` (pipeline/fast pass/scoring/
  encoder) and `grain_pids` (the scene-cut detector, the analysis feed and
  `SvtFgEssential`); each stage drains only its own list, so no stage can
  wipe another's children. `register_pid` closes the spawn-vs-click race:
  the cancel side stores the flag *before* draining, and each spawn
  re-checks the flag *after* registering, self-killing if the click landed
  in between (unit tested).
- **No slowdown of the passes that matter.** Overlapped children run at
  `BELOW_NORMAL_PRIORITY_CLASS` (runner helper) - which matters even more
  now that they share the fast pass' window, not just the short scoring
  one.
- **Own temp list.** The analysis pushes its temp files to a private
  list merged into the worker's after the join, so cleanup and the
  cancel path still remove every file.
- **Errors keep their old semantics:** a failed analysis only drops the
  grain, never the encode. The log lines of the two lanes interleave;
  they already carry distinct prefixes. When the analysis is still
  running at the final pass' turn, the worker logs
  "final pass: waiting for the grain analysis to finish".

## Progress bars

The analysis emits `WorkerEvent::GrainProgress` (same `EncodeProgress`
payload, its own lane) while `run_stages` keeps the main lane. The
Encode page and the queue row stack the grain bar under the main bar
(soft blue fill, `analyzing (grain table) X / N frames ...`), frozen
where it finished until the job ends. Sequential runs keep the single
main bar exactly as before. The scene-cut phase inside the lane is the
detector's own frame counter (`docs/film-grain-findings.md` item 12).

## Measured

2026-12-09, `test-boost.ps1` §10, 60 s of 720p real-grain clip, fast
machine: **8.4 s sequential vs 7.4 s overlapped** (~12 %). The saving is
`min(analysis, analysis-pipeline)` minus contention, so it grows with the
movie: on the production sample (Riddick 1507 frames) scoring is ~13 s and
the analysis ~16 s - the same ~13 s saving on a ~90 s job.

2026-12-19 (early start): the overlapped window is now the whole analysis,
so on a movie the saving is the fast pass itself - Cyrano test sample
(4912 frames): fast pass 37-50 s + scoring ~15 s in front of a ~100 s
grain chain (scene cuts ~21 s + table ~77 s); the chain now runs fully
inside that window and no longer delays the final pass, ~50 s earlier
(`Test-samples` log pair `Cyrano-ORIG.av1.mkv` / `Cyrano-ORIG.av122.mkv`).
