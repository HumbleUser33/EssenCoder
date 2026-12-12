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

## Update 2026-12-10: the same configuration hard-crashed at scale (0xc0000409)

A full feature encode (2 h 11 min, 151 248 frames, 2160p HDR10/Dolby
Vision profile 7 source) reached the final pass with all three options
at once: **1378 `--zones`** (Auto-Boost output) + `--dolby-vision-rpu` +
`--fgs-table` (and `--speed slower`). The encoder died about 4 s after
starting, having consumed ~17 input frames:

- exit status `0xc0000409` (STATUS_STACK_BUFFER_OVERRUN / `__fastfail`);
- Windows Error Reporting: faulting application **and** faulting module
  `SvtAv1EncApp.exe` (timestamp `0x6b1203fd`), exception code
  `0xc0000409` - the encoder binary itself, no third-party module;
- it never printed the `Parsed N zones:` verification block, nor the
  "HDR content with PQ transfer detected" line that normally appears
  1-4 s after the banner - i.e. it died in the zones/DV configuration
  stage, before encoding began. The feeding `vspipe` then logged
  `fwrite() call failed ... errno: 32` (broken pipe): a consequence.

The failure was not caused by the front end (no cancel, its process kept
running and logged everything) and did not reproduce in the 48-frame
minimal repro above, so this is scale-dependent.

**Resolution 2026-12-10:** the crash has nothing to do with Dolby
Vision after all - a controlled repro (1000 zones on a *non*-DV source
crashes, 250 zones with DV crash, the same 250-zone line through the
app's own pipe crashes, and the direct CLI crashes at any option value
over 2047 characters) pinned it on the encoder CLI's fixed
2048-byte option buffer (`COMMAND_LINE_MAX_SIZE` + `strcpy_s` in
`app_config.c`) fast-failing on long values. Full minimal repro in
`docs/report-zones-2048-crash.md`; the `Parsed zones` misprint above
is a separate, cosmetic bug.

## Update 2026-12-12: the misprint is NOT DV-specific - it also hits the `-c` config file, corrupting start **and** end frames

While verifying that the config-file handoff (the #52 workaround,
`-c zones.cfg`) applies its zones at the real frames, the print bug
reproduced **without any Dolby Vision involvement**:

300-frame y4m, `--crf 30`, zones `0,99,20;100,199,45;200,299,20` passed
as `-c zones.cfg` (`Zones 0,99,20;...` - the realloc'd config-word path
in `read_config_file`/`read_word`, no 2048 cap):

```
Svt[info]: Parsed 3 zones:
Svt[info]:   Zone 1: frames 2224793059328-2224793059427, CRF 20.00
Svt[info]:   Zone 2: frames 2224793059428-2224793059527, CRF 45.00
Svt[info]:   Zone 3: frames 2224793059528-2224793059627, CRF 20.00
```

Real zones are 0-99 / 100-199 / 200-299: one constant is added to every
start **and** end (the zone-to-zone differences are correct: 99/100
spans intact), and like the DV case the constant is garbage that changes
every process (observed across runs: `2907692859392`, `2314987372544`,
`2224793059328`). So the earlier "DV RPU path configured earlier"
hypothesis is too narrow - and unlike the CLI+DV case (ends printed
correctly), here both values print corrupt.

And again the encode itself is correct - measured by
`scripts/test-zones-apply.ps1` (in this repo): per-frame PSNR against
the source, config-file run vs CLI run, bit-for-bit comparable recipes:
window means 49.3 / 39.3 / 49.3 dB **identical between the two runs**,
transitions measured at frames 99 and 201 (the ±1 frame of encoder
lookahead slack), equal output sizes. Only the verification print is
broken; the parsed list is intact on both paths.
