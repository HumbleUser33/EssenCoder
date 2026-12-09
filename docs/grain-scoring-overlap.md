# Grain table under the Auto-Boost scoring

The Grain page option **"Overlap scoring"** (`GrainSettings::overlap_scoring`,
default **off**) runs the grain-table pre-analysis at the same time as the
Auto-Boost scoring stage instead of after it. The job ends earlier and the
analysis gets its own progress bar stacked under the main one.

## When it applies

One rule decides, in code (`GrainSettings::overlap_scoring_active`, unit
tested) - the UI never re-derives it:

- grain mode **Table** with the **Auto** strength (not Difference),
- **Auto-Boost enabled** for a real CRF encode (test encodes run neither),
- `SvtFgEssential` installed.

Fallbacks to today's sequential pass (correct, just not faster):

- the Difference strength: it writes a multi-gigabyte denoised `.y4m` and
  saturates the GPU - overlapping it would double the disk and GPU peak;
- a resume whose scores are already cached: there is no scoring stage left
  to overlap, so the analysis runs after `run_stages` like before;
- any job with the option off (the default).

## How the hard parts are closed

- **LSMAS index race (the roadmap blocker).** The grain feed reads the
  source through the same `.lwi` as the scoring script, and concurrent
  index *creation* corrupts it. The grain thread therefore starts only
  from the scoring entry inside `run_stages`, right after a
  single-process `vspipe --info` prime of every index the scoring script
  instantiates. From there the grain feed only reads finished indexes.
  Parallel scoring skips its own second prime (the `primed` parameter).
- **Join on every path.** `std::thread::scope` spawns the analysis, so
  success, scoring error and panic all join it before the worker moves
  on. On a scoring error or cancel, the grain children are killed first:
  the analysis reads EOF and the join cannot wait a full analysis out.
- **Two pid slots.** Cancel kills `pids` (pipeline/scoring/encoder) and
  `grain_pids` (the analysis feed and `SvtFgEssential`); each stage
  drains only its own list, so no stage can wipe another's children.
  `register_pid` closes the spawn-vs-click race: the cancel side stores
  the flag *before* draining, and each spawn re-checks the flag *after*
  registering, self-killing if the click landed in between (unit tested).
- **No slowdown of scoring.** Overlapped children run at
  `BELOW_NORMAL_PRIORITY_CLASS` (runner helper).
- **Own temp list.** The analysis pushes its temp files to a private
  list merged into the worker's after the join, so cleanup and the
  cancel path still remove every file.
- **Errors keep their old semantics:** a failed analysis only drops the
  grain, never the encode. The log lines of the two stages interleave;
  they already carry distinct prefixes.

## Progress bars

The analysis emits `WorkerEvent::GrainProgress` (same `EncodeProgress`
payload, its own lane) while `run_stages` keeps the main lane. The
Encode page and the queue row stack the grain bar under the main bar
(soft blue fill, `analyzing (grain table) X / N frames ...`), frozen
where it finished until the job ends. Sequential runs keep the single
main bar exactly as before.

## Measured

2026-12-09, `test-boost.ps1` §10, 60 s of 720p real-grain clip, fast
machine: **8.4 s sequential vs 7.4 s overlapped** (~12 %). The saving is
`min(scoring, analysis)` minus contention, so it grows with the movie:
on the production sample (Riddick 1507 frames) scoring is ~13 s and the
analysis ~16 s - the same ~13 s saving on a ~90 s job.
