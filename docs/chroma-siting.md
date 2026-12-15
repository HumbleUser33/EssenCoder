# Chroma siting: why the encode does not repeat the source's line

Asked 2026-12-15, on a real job (`data/logs/encode-1797325650.log`): the AV1
output says *chroma location = left (MPEG2)* while the source says
*Top Left (co-sited)*. Important? Measured: no - and here is what the two
lines actually are, so the question does not have to come back.

## What was measured

Both files, with the bundled ffprobe (`tools/ffmpeg/bin/ffprobe.exe`, one
command, `-select_streams v:0`):

| file | codec | pix_fmt | `chroma_location` |
|---|---|---|---|
| `Hope-ORIG.mkv` (source) | hevc | yuv420p10le | `topleft` |
| `Hope-ORIG.av1.mkv` (our encode) | av1 | yuv420p10le | **`unspecified`** |

So the bitstream we write makes **no claim at all**. The encoder agrees:

```
--chroma-sample-position   Chroma sample position, default is 'unknown'
                           ['unknown', 'vertical'/'left', 'colocated'/'topleft']
```

(`--full-help` of the bundled `SvtAv1EncApp.exe` v4.3.1-fast. We never pass
the option, so it stays `unknown`.)

A reader that prints `left (MPEG2)` for that file is therefore filling in its
**own** default for an unsignalled 4:2:0 stream: Matroska has no chroma-siting
element of its own, and the AV1 sequence header says `unknown`, so there is
nothing in the file to read "left" out of.

## What the flag means, and what it does not

Chroma siting answers one question for subsampled video: for the block of
luma pixels a chroma sample stands for, *where* is that sample placed. Two
families of names exist and ffmpeg keeps both - `left` (MPEG-2 style:
co-sited horizontally, mid-row) and `topleft` (JPEG style: co-sited on both
axes). AV1's field is smaller: unknown, vertical, colocated.

What matters here is that the flag is a **label on existing samples**, not a
resampling. Something only shifts chroma if it re-places the samples, and in
this pipeline:

- an unfiltered job hands the container to the encoder, which encodes the
  planes it decodes;
- a filtered job streams y4m from vspipe; the denoise touches values, and
  only the Resize page changes chroma geometry, at the grid it is given.

Nothing in EssenCoder moves chroma by half a pixel. The practical exposure of
a wrong siting is a half-sample vertical offset when a *player* upsamples
chroma - the case people hit with interlaced material, not with the
progressive files this app encodes - and the AV1 round trip is self-consistent
either way: the encoder and the decoder of the output both work from the same
field in the same bitstream.

## Decision: document it, do not send the flag

The shipped behaviour stays (upstream's, and the AV1 default): the output
states nothing. Two small things were added instead:

- the Video page now reads the source's `chroma_location` and puts it next to
  the subsampling (`4:2:0 - 10-bit - yuv420p10le - siting co-sited (top left)`,
  with this answer in the hover text) - `VideoInfo::chroma_location` and
  `chroma_siting_label` in `crates/core/src/probe.rs`;
- this file.

## If exact parity is ever wanted

It is a one-flag change, and the honest way to do it is to measure first:

1. `--chroma-sample-position colocated` (or `vertical` for a `left` source) on
   the encode of the same clip, from the same pipeline.
2. `ffprobe` the result - `chroma_location` should now answer `topleft` (or
   `left`), which proves the flag travelled through the mux.
3. **Look at it.** AV1 uses `chroma_sample_position` inside inter prediction
   (chroma motion-vector derivation), so declaring a position is not purely
   cosmetic: a wrong value is a real mismatch. Measure per-frame PSNR against
   the source the way `scripts/test-zones-apply.ps1` does (not packet sizes),
   on both encodes, and keep the flag only where it comes out equal or better.
4. The mapping would come from the probe (`topleft` -> `colocated`,
   `left` -> `vertical`, anything else -> leave `unknown`), next to the colour
   flags in `crates/app/src/app/encode_worker.rs` ("color flags:"), so the
   command preview mirrors it automatically.
