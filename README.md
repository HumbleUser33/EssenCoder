# EssenCoder

A light, fast, **portable** Windows front end for [SVT-AV1-Essential](https://github.com/nekotrix/SVT-AV1-Essential),
built in Rust with [egui](https://github.com/emilk/egui). Think "simplified
StaxRip, only for SVT-AV1-Essential with its special features": it drives
proven console tools (the encoder, FFmpeg, VapourSynth, mkvmerge) as child
processes — nothing is rewritten — and wraps them in a
simple, guided pipeline: pick a file, set a few pages, encode.

Unzip anywhere (even a USB stick) and run. No installer, no registry, no admin.

## Download

Grab the latest portable package on the [Releases page](../../releases/latest):
unzip, run `EssenCoder.exe`, done. Requires 64-bit Windows 10/11 on an
x86-64 CPU. Everything the app writes stays inside its own folder.

## Features

- **SVT-AV1-Essential**: quality/preset sliders plus the full option list,
  generated from the installed encoder (`--full-help`), so it always matches
  the version you run.
- **Auto-Boost pipeline** (the Essential algorithm, v2.1): fast pass at the
  authors' `--preset 10` → per-frame XPSNR scoring (multi-process) → per-scene
  CRF zones → final pass, with resume, a cached analysis, and cancel at any
  point.
- **Film grain**: the encoder's own tools (`--photon-noise`, `--film-grain`,
  `--adaptive-film-grain`) and the Essential grain-table pre-analysis - which
  runs when the pipeline denoises (it measures the grain FFT3D removes), with
  an option to run it *under* the Auto-Boost scoring to save a few seconds.
- **VapourSynth filters**: crop, resize and FFT3D GPU denoise through
  generated `.vpy` scripts, with reusable filter profiles.
- **HDR aware**: HDR10/HDR10+ flags, Dolby Vision RPU handling with an
  active-area guard that re-computes (and verifies) the L5 metadata for any
  crop — and drops the DV layer rather than ship wrong geometry. A Dolby
  Vision profile 5 RPU passes through untouched, so a DV-capable player
  renders the right colors.
- **Crop**: black-bar detection (`cropdetect`, measured — not the rounded
  default) with a 1:1 full-frame preview, pan sliders and a loupe that
  shows the crop boundary and the exact pixel distances to every edge.
- **Auto film analysis**: one ~1-minute probe picks the FFT3D denoise
  strength from real frames of your movie (grain meter + SSIMULACRA2 on
  GPU), with 1:1 comparison pictures of the result.
- **Audio**: keep or drop each source track, or re-encode them to Opus
  with a single static loudness gain (measured over the whole track,
  surround layouts included), per-track delay.
- **Subtitles**: pick source tracks or add external `.srt`/`.ass`/`.vtt`
  files, each with its own delay.
- **Muxing**: the MKV is assembled by one `mkvmerge` call — track order,
  names, languages, Default/Forced flags and chapters are all editable,
  and the Dolby Vision record or HDR10+ side data ride along.
- **Job queue**: queue several files with frozen settings, persisted
  between runs; a scheduled start begins the queue by itself (the app
  keeps the PC awake); a "Commands run this job" card lists every tool's
  exact command line, copy-pasteable.
- **Profiles**: save a whole settings set as JSON, load it on any file.
- **Built-in updater**: the Tools screen downloads and version-checks every
  bundled tool from its official repository, and unpacks nothing before
  the download's SHA-256 matches a fingerprint shipped with the app.
- **Caches that make re-encodes cheap**: finished analyses (grain,
  Auto-Boost scores, HDR metadata, source indexes, encoded Opus tracks)
  are stored per movie — a second encode of the same file skips the
  work. Everything is counted and clearable on the Tools page, and
  nothing is ever deleted automatically.

## Building from source

You need Rust stable (MSVC toolchain on Windows) — nothing else:

```
cargo build --release
```

The first run opens the Tools screen: click **Update all** and the app
downloads the encoder, FFmpeg, VapourSynth and friends into its own `tools/`
folder. Everything else (profiles, logs, queue) lives in `data/`.

Packaging a portable release (release build + `tools/` + smoke test + zip and
SHA-256) is one command:

```
powershell -ExecutionPolicy Bypass -File scripts\package.ps1
```

## Third-party tools and licenses

EssenCoder itself is MIT-licensed (see [`LICENSE`](LICENSE)). The portable
package bundles separate, unmodified console tools, each under its own
license — [`NOTICE.md`](NOTICE.md) lists them all with sources. The Auto-Boost
pipeline is a re-implementation of the documented
[MIT-licensed algorithm](https://github.com/nekotrix/auto-boost-algorithm).

## Acknowledgements

- [nekotrix](https://github.com/nekotrix) for SVT-AV1-Essential, the
  Auto-Boost algorithm and the grain-table tools, and for
  [StaxRip](https://github.com/staxrip/staxrip) as the inspiration.
- All upstream authors named in [`NOTICE.md`](NOTICE.md).
- Made with Qwen 3.8 Flash Next Unsloth UD IQ4 XS V31 local AI on 2x RTX 3090, 128GB DRAM
