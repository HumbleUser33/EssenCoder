# Upstream bug report: any option value over 2047 characters hard-crashes the encoder (strcpy_s `__fastfail`, 0xc0000409)

Ready to paste into <https://github.com/nekotrix/SVT-AV1-Essential/issues/new>.
(English, factual, with a minimal reproduction.)

---

**Title:** Any option value longer than 2047 characters kills the process (`strcpy_s` parameter-validation `__fastfail`, exit `0xc0000409`) — long `--zones` lists are unusable

**Version:**

```
SVT [version]:	SVT-AV1-Essential Encoder Lib v4.3.1-fast
SVT [build]  :	Clang 22.1.8	 64 bit
LIB Build date:	Dec  4 2026 00:05:57
```

Windows 11 x64, official release binary (`pgo-build-2026-12-03`).

## Reproduction

Any small input, e.g.:

```
ffmpeg -f lavfi -i "testsrc=size=640x360:rate=24,format=yuv420p" -frames:v 1200 u.y4m
```

Build a `--zones` value ~2500 characters long (200 entries, perfectly
valid zones), and encode:

```powershell
$zones = (0..199 | ForEach-Object { "$($_ * 3),$($_ * 3 + 2),$(30 + ($_ % 8) * 0.25)" }) -join ';'
SvtAv1EncApp.exe -i u.y4m -b out.ivf --preset 10 --rc 0 --crf 33 --zones $zones
```

## Observed

The encoder prints its banner and then the process dies immediately —
before encoding a single frame, without any error message. Exit status
`0xc0000409` (`STATUS_STACK_BUFFER_OVERRUN`). Windows Error Reporting
records the faulting application **and** the faulting module as
`SvtAv1EncApp.exe` itself, exception code `0xc0000409`.

## Expected

Either the zones working (they parse correctly once under the length
limit, and 200 zones is a small list), or a clean `SVT_ERROR` with a
non-zero exit code — not an unhandled fast-fail.

## Measured boundary

Same generator, sweeping the argument length (60 frames encoded per
run):

| `--zones` value length | Result |
| --- | --- |
| 2024 chars | encodes normally |
| 2049 chars | `0xc0000409`, process dies at once |

The crash depends on the **byte length of the value only** — zone
count, zone sizes, input content, container and Dolby Vision were all
ruled out by varying one at a time (e.g. 128 zones crash at 2313
chars but pass at 1535 chars; 80 zones pass at 1995 chars).

## Root cause (from the source)

`Source/App/app_config.c`:

```c
#define COMMAND_LINE_MAX_SIZE 2048              // line 53
...
strcpy_s(configStr, COMMAND_LINE_MAX_SIZE, argv[j]);   // line 2267 (find_token_in_args)
```

Every CLI option value is `strcpy_s`'d into a fixed 2048-byte
`config_string` buffer. In the MSVC CRT, a source string longer than
the destination buffer is an invalid parameter: the invalid-parameter
handler runs and terminates the process via `__fastfail` — hence
`0xc0000409` with no message, and the WER entry pointing at
`SvtAv1EncApp.exe`.

(The library-side zone parser `svt_aom_parse_zones` /
`parse_zones_string` in `enc_settings.c` allocates dynamically and is
fine; only the CLI argument-copying buffer is the problem.)

## Impact

Auto-Boost style front ends generate one zone per scene: a feature
film easily produces 1000+ zones (~16 KB of `--zones` value), so the
final pass of every long title hard-crashes within seconds — exactly
the failure we get on a 2 h 11 min film with 1378 zones (the encoder
dies ~4 s after start, before printing its `Parsed N zones:` block).
Front-end workarounds (merging zones down below ~2000 characters)
reduce the per-scene precision the algorithm exists to provide.

## Suggested fixes

- Give `--zones` a dynamically sized copy (the parser already handles
  any length), or grow the buffer to the CLI maximum (32767); or
- bounds-check the token value first and fail with a clear
  `SVT_ERROR("option value too long (N > %d characters)", COMMAND_LINE_MAX_SIZE - 1)`.

## Possible workaround (front-end side, verified)

The config-file path (`read_config_file` → `read_word`) builds each
word with `realloc` and never touches the 2048 buffer, so a long zone
list already survives when it is passed through `-c` instead of the
command line:

```
# zones.cfg — internal option name, no dashes
# (writing "--zones" there prints "Config File contains unknown token")
Zones 0,109,30.5;110,219,32.25;...
```

```powershell
SvtAv1EncApp.exe -i in.mkv -b out.ivf --rc 0 --crf 33 -c zones.cfg
```

Verified on the same v4.3.1-fast binary: a 1378-zone value (24 114
characters) written to a config file prints `Parsed 1378 zones` and
encodes normally (exit 0). Command-line options keep priority over the
file, so a front end can pass everything else on the CLI and only the
zone list through the file. This is a usable workaround today, not a
replacement for the fix above — the CLI path should still not
`__fastfail` on a long value.

## Environment

- Encoder run exactly as shown above (Windows PowerShell 5.1).
- Separate pre-existing issue, for cross-reference only: with
  `--dolby-vision-rpu` the `Parsed N zones:` print shows garbage start
  frames (misformatted `uint32_t` fields). That one is cosmetic; this
  crash is not related and reproduces without any Dolby Vision input.
