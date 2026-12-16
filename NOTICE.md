# Third-party notices

EssenCoder is licensed under the MIT license (see `LICENSE`). The portable
package bundles separate, unmodified tools that run as their own processes
(aggregation, not linking). Each tool stays under its own license, verified
against the upstream repository on 2026-12-06 (the mkvmerge line: 2026-12-12,
license confirmed GPL-2.0-only by the author on the project's forum).

The app's built-in updater downloads these tools from the repositories below;
the same URLs apply to the copies shipped in a pre-filled `tools/` folder.

| Tool | Purpose | Source | License |
|---|---|---|---|
| SvtAv1EncApp (SVT-AV1-Essential, Uranite builds) | AV1 encoder | https://github.com/nekotrix/SVT-AV1-Essential builds at https://github.com/Uranite/SVT-AV1-Essential-Builds | BSD-3-Clause-Clear |
| SvtFgEssential / SvtScdEssential | grain-table + scene-cut pre-analysis | https://github.com/nekotrix/SVT-AV1-Essential | BSD-3-Clause-Clear |
| FFmpeg / ffprobe (BtbN win64 GPL build) | decode helper, cropdetect, MKV mux | https://github.com/BtbN/FFmpeg-Builds (FFmpeg: https://ffmpeg.org) | GPL-3.0-or-later (bundled copy of the license: `tools/ffmpeg/LICENSE.txt`; full source available from the repos above) |
| VapourSynth R82 + vspipe | filter pipeline host | https://github.com/vapoursynth/vapoursynth | LGPL-2.1-only (bundled copy: `tools/vapoursynth/LICENSE.txt`) |
| Python 3.12 embeddable | runs VapourSynth scripts | https://www.python.org/downloads/ | PSF-2.0 |
| LSMASHSource (vapoursynth-lsmas wheel) | VapourSynth source filter | https://github.com/HomeOfAviSynthPlusEvolution/L-SMASH-Works | ISC AND LGPL-2.1-or-later |
| vs-zip | SSIMULACRA2 / XPSNR metrics (Auto-Boost) | https://pypi.org/project/vapoursynth-vszip/ | MIT |
| VShip (libvship.dll, Vulkan build) | GPU SSIMULACRA2 metric (Auto-Boost, optional) | https://codeberg.org/Line-fr/Vship | MIT |
| FFT3dNeoCL | GPU denoise plugin (optional) | https://github.com/HumbleUser33/FFT3dNeoCL | GPL-2.0-only |
| dovi_tool | Dolby Vision RPU handling (optional) | https://github.com/quietvoid/dovi_tool | MIT |
| hdr10plus_tool | HDR10+ JSON handling (optional) | https://github.com/quietvoid/hdr10plus_tool | MIT |
| mkvmerge (MKVToolNix, official 64-bit Windows build) | writes the final MKV: video, audio, subtitles, chapters, attachments, Dolby Vision record | https://mkvtoolnix.download/ (source: https://codeberg.org/mbunkus/mkvtoolnix) | GPL-2.0-only (full source from the links above) |

Built into the executable (not separate processes, linked in):

| Part | Purpose | Source | License |
|---|---|---|---|
| egui / eframe / egui_extras | the interface | https://github.com/emilk/egui | MIT OR Apache-2.0 |
| Phosphor icons (a 24-glyph subset embedded by `egui-phosphor`) | sidebar marks and button glyphs | https://github.com/amperl/egui-phosphor (icons: https://github.com/phosphor-icons/core) | MIT (both) |

The interface's text faces (Segoe UI, Segoe UI Semibold, Cascadia Mono) are
read from the user's own `C:\Windows\Fonts` at run time - nothing is copied
into the package.

Notes:

- The LastBreeze "Auto-Boost-Essential portable" package (GPL-3.0) is **not**
  bundled: the Auto-Boost pipeline is a re-implementation of the documented,
  MIT-licensed algorithm (https://github.com/nekotrix/auto-boost-algorithm).
- `tools/*/.installed.json` files are small provenance records written by the
  app's updater (repo, tag, date).
