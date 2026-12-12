# Upstream bug report: WebM output with `--color-range 1` silently falls back to IVF

Ready to paste into <https://github.com/nekotrix/SVT-AV1-Essential/issues/new>.
(English, factual, with a minimal reproduction. All measurements from the
official v4.3.1-fast release binary, 2026-12-12.)

---

**Title:** `--color-range 1` alone: "color_config() parse failed" → WebM init fails, output silently falls back to IVF (a file named `.webm` is a DKIF stream)

**Version:**

```
SVT-AV1-Essential v4.3.1-fast (release)
  Clang version 22.1.8
  Commit Date:  2026-12-03 (2a341eb3a)
  FFMS2: Yes  WEBM: Yes  Dolby Vision: Yes  HDR10Plus: Yes
```

Windows 11 x64, official release binary.

## Reproduction

Any small y4m clip:

```
ffmpeg -f lavfi -i "testsrc=size=320x240:rate=24" -frames:v 24 base.y4m
```

Encode to a `.webm` output and ask for full range only:

```
SvtAv1EncApp.exe -i base.y4m -b out.webm --preset 10 --rc 0 --crf 30 --color-range 1
```

The encoder prints:

```
Encoding          av1c: color_config() parse failed.
webmenc> Failed to parse AV1 sequence header OBU.
Warning: WebM initialization failed, falling back to IVF
```

...and exits 0 with a "SUMMARY" block, so the caller has no hard error -
but `out.webm` is an **IVF** file: `ffprobe` reports `format_name=ivf` and
the first four bytes are `DKIF`.

## Combination matrix (same 24-frame clip, 8-bit and `yuv420p10le` 10-bit)

| flags | result |
| --- | --- |
| *(no color flags)* | WebM OK |
| `--color-range 0` | WebM OK |
| `--color-range 1` | **fails → IVF fallback** (8-bit and 10-bit alike) |
| `--color-range 1 --color-primaries 9 --transfer-characteristics 16 --matrix-coefficients 9` | WebM OK |

So `--color-range 1` is fine inside the AV1 bitstream (the fallback file
still probes `color_range=pc`, and the same four flags mux to WebM
without any warning) - it is only the WebM **container** writer's av1c /
color_config parsing that chokes when the range flag is the one set
value.

## Why it matters to front ends

A GUI front end (my app, EssenCoder) passes the source's range through as
`--color-range 1` for full-range (pc) sources. Two outcomes:

- Standalone `.webm` output: the user asks for WebM and silently gets an
  IVF elementary stream under a `.webm` name. Players sniff the content so
  playback usually still works, but the file type is wrong and any
  container-level color metadata (which the WebM writer would have
  carried) is lost.
- Intermediate `.webm` later remuxed by ffmpeg: harmless today only
  because ffmpeg probes the real content.

## Suggestions

- Fix the av1c/color_config parsing to accept the range flag (or map full
  range to WebM's "unspecified" colour range) so the WebM writer succeeds.
- If the fallback must stay: fail loudly (non-zero exit) rather than
  silently naming an IVF file `.webm`, or rename the output itself.

## Not verified

- Upstream SVT-AV1 (non-Essential) was not tested - if its WebM writer
  shares this code path, the same repro applies there.
