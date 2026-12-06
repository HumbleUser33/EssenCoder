# Dynamic HDR metadata and frame cropping

When you crop black bars, EssenCoder guarantees the dynamic HDR metadata
stays consistent with the new frame geometry.

## HDR10+ : always safe

HDR10+ per-scene metadata contains **luminance statistics only** (max/min
light levels measured on the picture). It never references pixel positions,
so cropping cannot make it wrong. Nothing to do.

## Dolby Vision : L5 is geometry, and gets recomputed

Dolby Vision RPU metadata blocks:

- **L1 / L2 / L8** (trim passes, light levels): luminance only - crop-safe.
- **L5 "active area"**: the letterbox/pillarbox **bar widths** the TV must
  remove after display. This is the only DV metadata that describes
  geometry.

The encoder re-embeds the source RPUs **verbatim** (verified in the
Essential source: `retrieve_dovi_rpu_for_frame` copies each parsed RPU to
the AV1 frames; nothing in `--crop` or `std.Crop` touches them). If the
bars were cropped by us but L5 still described the old frame, players
would crop the wrong region.

So when a crop is active and the source carries an RPU, EssenCoder runs a
guard before the encode:

1. `dovi_tool export -d level5=...` reads the current bar offsets;
2. each offset is reduced by the crop on the same side (clamped at 0:
   cropping into the picture can never make a bar negative);
3. `dovi_tool editor` writes a corrected RPU (offsets all zero after the
   shift -> the documented `"crop": true` zeroing);
4. frame 0 of the corrected RPU is **verified** against the expected
   offsets before it is handed to the encoder;
5. if any step fails, the encode proceeds **without the Dolby Vision
   layer** and says so loudly in the log - wrong metadata is worse than
   no metadata.

The encode log shows what happened, for example:

```
crop + Dolby Vision: checking the L5 active-area metadata...
DV L5 active area rewritten for the crop and verified (target L100 T100 R100 B100)
```

or

```
DV L5 active area already describes a full frame - crop consistent
```

Both paths are covered end-to-end by `scripts\test-crop.ps1` (section 5),
which injects fake bars with `dovi_tool inject-rpu` into a real P8
segment, crops it, and checks the encode log, the cropped size, and the
DOVI configuration record of the output MKV.

## Preview caveat

The crop **preview** decodes HDR frames without tone-mapping: colors can
look pale or dark. That is display-only; the check that matters there is
the crop geometry.

## Encoder quirk: the `--zones` log is garbled next to `--dolby-vision-rpu`

On v4.3.1-fast, whenever the encoder is given both `--zones` and
`--dolby-vision-rpu`, its own confirmation lines print a corrupt start
frame (an uninitialized-memory value):

```
Svt[info]:   Zone 1: frames 1275605286912-160, CRF 27.50
```

Measured on 2026-12-06 this is **log-only**: encoding a 48-frame clip
with one `10,47,55` zone, with and without an RPU, the per-packet sizes
and per-frame SSIM show the zone applied at frames 10-47 in both cases
(the RPU run's packets are just larger by a constant DV overhead). The
garbled start values even encode as `base + real_start`, i.e. the parsed
array is correct and only the printing reads something else.

So Auto-Boost + a Dolby Vision source works; do not trust the printed
zone start frames in the encoder log (the boundaries EssenCoder passes
are correct - `--zones` parses cleanly, `start > end` is rejected
upstream). Not tested: `--hdr10plus-json` with `--zones` (no HDR10+
sample on hand; HDR10+ extraction is a different code path).

A ready-to-paste upstream bug report with a minimal reproduction:
`docs/report-zones-dv-log.md`.
