# Upstream bug report: `--zones` confirmation log prints corrupt start frames when `--dolby-vision-rpu` is given

Ready to paste into <https://github.com/nekotrix/SVT-AV1-Essential/issues/new>.
(English, factual, with a minimal reproduction.)

---

**Title:** `--zones`: printed "Parsed N zones" start frames are garbage when `--dolby-vision-rpu` is also passed (encoding itself applies the zones correctly)

**Version:**

```
SVT [version]:	SVT-AV1-Essential Encoder Lib v4.3.1-fast
SVT [build]  :	Clang 22.1.8	 64 bit
LIB Build date:	Dec  4 2026 00:05:57
```

Windows 11 x64, official release binary.

## Reproduction

Any 8-bit 420 y4m clip (e.g. `ffmpeg -f lavfi -i "testsrc=size=640x360:rate=24,format=yuv420p" -frames:v 48 u.y4m`)
plus any Dolby Vision RPU (`dovi_tool extract-rpu -i any-dv-file.mkv -o r.rpu`).

Encode with zones **and** the RPU:

```
SvtAv1EncApp.exe -i u.y4m -b out.ivf --preset 10 --rc 0 --crf 30 ^
  --zones "10,47,55" --dolby-vision-rpu r.rpu --hide-banner 1
```

Output:

```
Svt[info]: Parsed 1 zone:
Svt[info]:   Zone 1: frames 2027224563722-47, CRF 55.00
```

Without `--dolby-vision-rpu` the same command prints the correct line:

```
Svt[info]:   Zone 1: frames 10-47, CRF 55.00
```

Observations from ~10 runs:

- The bogus start looks like uninitialized heap/pointer values and changes
  every run (seen: `1275605286912`, `1606317768704`, `1992864825344`,
  `2027224563722`, `2516850835456`, `2555505541120`);
- with an 11-zone string every zone shows the same constant base added to
  its start (`...912`, `...073`, `...212`, `...345`, ... - i.e.
  `base + real_start`), while end frames and qualities print correctly;
- `--svtav1-params zones=...` is affected too (there even the end value
  gets a second bogus base: `Zone 1: frames 2516850835456-1043677052951`);
- flag order (`--zones` before or after `--dolby-vision-rpu`) makes no
  difference; file input and piped y4m input behave the same;
- not tested: `--hdr10plus-json` + `--zones` (no HDR10+ sample at hand).

## The encode itself is correct (so this appears log-only)

Measured the 48-frame clip above, with and without the RPU:

- per-packet sizes: frames 0-9 are large (CRF 30), frames 10-47 drop to
  roughly the CRF 55 size + a constant per-frame DV overhead - the zone
  boundary lands at frame 10 in **both** runs;
- per-frame SSIM against the source is identical between the run with the
  RPU and the run without (`0.9968 / 0.9953 / 0.9943` for frames 0-9 /
  10-19 / 20-47), i.e. the runtime zones use the correct boundaries.

So the parsed array (`config_struct->parsed_zones`) seems intact and only
the verification print in `parse_zones_string` / the `"zones"` branch of
`svt_av1_enc_parse_parameter` (`Source/Lib/Globals/enc_settings.c`, the
`Zone %d: frames %llu-%llu` loop) reads something else for `start_frame`
when a DV RPU path has been configured earlier.

Still, since the printed line exists precisely "for verification", a
front-end cannot tell a cosmetic print bug apart from real corruption
without measuring outputs - it would be great to fix, or to note in
`Docs/Parameters.md`.

## Environment

- `dovi_tool` 3.6.1 for the RPU extraction
- Encoder run exactly as shown above (Windows PowerShell)
