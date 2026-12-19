# Upstream improvement report: SvtScdEssential is silent for the whole
# FFMS2 open + index phase, so a movie-long run reads as a hang

Ready to paste into <https://github.com/nekotrix/SVT-AV1-Essential/issues/new>.
(English, factual, measurements from the shipping tool.)

---

**Title:** `SvtScdEssential`: please print something before the frame loop
(and document `SVT_SCD_PROGRESS`) — a driven-as-a-subprocess run is silent
even for hours, which users report as a hang

**Version:** `SvtScdEssential` v1.0.0, from the Essential-v4.3.1 release
zip (Windows x64 binaries).

## Context

EssenCoder (an open-source encoder front end, <https://github.com/HumbleUser33/EssenCoder>)
runs the tool as a child process for the Auto-Boost-Essential + grain-table
pipeline, with stderr redirected to a pipe. Two facts from the source
(`Tool/SvtScdEssential/svt_scd_tool.c`):

1. `scd_progress_enabled()` reads the environment variable
   `SVT_SCD_PROGRESS` **before** falling back to `isatty(stderr)` — with a
   redirected stderr the tool prints nothing at all unless that (undocumented)
   variable is set.
2. Even with progress enabled, the first render only happens **after**
   `init_ffms2()` completed — and that call does the whole
   `FFMS_CreateIndexer` + `FFMS_DoIndexing2` + first-frame decode in total
   silence.

## Measured (2026-12-19, Ryzen + NVMe)

Source: 30 GB 4K HEVC 10-bit DV P5 MP4, 266 165 frames (3 h 5 m):

| Phase | Duration | Output on terminal stderr |
|---|---|---|
| FFMS2 open + index + frame 0 | ~4 min | **none** |
| Analysis loop | ~56 min (`77.58 fps`) | live progress line, good |

Same file on the same machine under two busy scoring worker processes: the
loop drops to a few fps and the silent-index + slow-loop combination looked
exactly like an infinite hang — a real user cancelled a healthy job after
2 h 51. Path length was ruled out (163 chars; >260 fails `FFMS2: Cannot
open` in 0.06 s). A 157 MB 4K HEVC sample indexes in ~1 s, so the silent
phase scales with the file.

## What we did (works — this is a report, not a blocker)

We set `SVT_SCD_PROGRESS=1` and parse the `N/M ... fps` line from the
pipe (CR-split, flushed every 500 ms — thanks, it works great); the front
end now shows a real counter. So request 2 below is already met in code,
just not in the docs.

Follow-up the same day: our default path now feeds the tool y4m frames
through our own decoder (`vspipe -c y4m <raw source> - | SvtScdEssential -`,
the tool's own `-` input) instead of letting FFMS2 open the file — which
sidesteps the whole silent-index + double-decode issue for us. Requests 1-4
stay worthwhile for the tool's file-input mode (standalone runs, and our
fallback when the pipe is unavailable).

## Requests

1. **Print one line before `init_ffms2()` starts** — something like
   `Opening and indexing <path> ...` — so any script or front end (and
   anyone watching a terminal) can tell "indexing" from "stuck". Bonus:
   FFMS2 has `FFMS_SetProgressCallback`, so the index phase itself could
   report a percent like the LSMAS index does.
2. **Document `SVT_SCD_PROGRESS`** in the tool README and/or `--help`
   (we only found it by reading the source).
3. Consider enabling the progress line by default even on a non-tty
   stderr (it costs one flushed line per 500 ms, and anything that wants
   it clean can set `SVT_SCD_PROGRESS=0`).
4. **Reuse an existing FFMS2 index when present** — `FFMS_InitIndex` +
   `FFMS_ReadIndex` before falling back to `CreateIndexer` +
   `DoIndexing2`. Right now a file the user (or another tool) already
   indexed is scanned from scratch every run: in file-input mode the tool
   decodes the whole movie twice (once to index, once to analyze), and a
   front end cannot share the cost across runs. A one-time
   `--ffindex <path>` flag (or honoring `<source>.ffindex` next to the
   file, with the usual rebuild-on-mismatch check) would remove the
   silent phase entirely on the second and later runs — it is the one
   movie-scale cost in the pipeline that no caller can cache for you.

Thanks for the tool — the `--keyframes` handoff into `SvtFgEssential`
works well, and the progress line itself is exactly the right shape.
