# Changelog

All notable changes to EssenCoder, newest release first.

## 0.6.2 - 2026-12-18

- **Video page: the Chapters block is no longer a small scroll box** - it
  grows as tall as the chapter list, like the Subtitle tracks card beside
  it (the page's own scroll reaches the end).
- **Audio encode with real progress bars**: the FLAC / measure / Opus steps
  of the Opus audio encode now move continuously with the track's actual
  position (ffmpeg's live `time=` stats), with the per-track percentages in
  the label (`1: FLAC 63% · 3: measure 12%`) instead of one jump per step.
  A track whose container gives no duration keeps the old step bar - never
  a made-up percentage.
- **Audio page: a "Dynamics" choice for the Opus re-encode** (MKV jobs):
  **Original** (the default, exactly the sound of every previous release -
  one static gain, the film's own contrast preserved), **Soft** (after the
  gain, a gentle compressor pulls sustained loud passages down a few dB -
  dialogue does not move and a fast hit keeps its punch) and **Balanced**
  (StaxRip-style leveling: dialogue and action brought toward each other
  around the volume target). Applies with Normalize on; neither new mode
  adds a pass over the audio, 5.1 stays 5.1, and cached tracks are
  untouched - the modes only re-encode when actually chosen.

## 0.6.1 - 2026-12-17

- **Tools page: the "Check for updates" button now reacts the moment you click
  it.** The button disables and reads "Checking for updates..." (animated
  dots), and every row of the table shows "checking..." in its Latest column
  until GitHub has been asked about that tool. Before, the click changed
  nothing visible for several seconds - the requests run one per tool and all
  answers land together - so it read as a dead button (user report).

## 0.6.0 - 2026-12-17

The interface + field pass over the reports collected during the v0.5.0 week.

- **Tools page / updater**: the download progress bar now moves (the MKVToolNix
  `.7z` size is fetched with a HEAD request; a fake "(0 MB)" is never shown),
  a pending update keeps a usable version label when the asset name carries
  none, packaged installs keep their `.installed.json` records, and the VShip
  row now says what it is for: "VShip (GPU SSIMULACRA2, Denoise film
  analysis)".
- **Readable selected text on the amber accent**: text selected in fields and
  sliders, and the progress-bar labels, are dark-on-amber everywhere instead
  of amber-on-amber.
- The **grain analysis bar** got its own warm colour, apart from the main
  encode bar and the audio lane's green.
- **Encode page**: "Start queue" is a proper primary button; queue rows are
  selected with real checkboxes; the window cannot be resized below 1024 px
  (the Muxing table used to get cut).
- **Cards**: bordered boxes fill their row and share one panel colour; the
  Video page shows the subtitle and chapters lists side by side; the Audio
  page no longer runs its per-track text past the window edge.
- **"Commands run this job"**: every child process an encode job starts is
  listed on the Encode page as a copy-pasteable command line (quoted exactly
  like Windows does), written to the per-encode log file (`command [label]:
  ...`) and printed by the headless mode (`[cmd] label: line`). Covers the
  previously silent prep tools too: dovi_tool, hdr10plus_tool, the source-
  index priming, cropdetect, the privacy strip.
- **Grain overlap (Auto-Boost + grain table)**: the scene-cut pre-pass no
  longer looks like it waits for the scoring. The bar says "grain analysis -
  detecting scene cuts" with an animated sweep; the detector now stops
  instantly on Cancel (it was unregistered, so Cancel did nothing while it
  ran) and runs at below-normal priority; and the cut list is **cached per
  movie** (`data/graincache`, counted and clearable on the Tools page) - a
  re-analysis with a new Amplitude starts the grain estimation immediately
  instead of re-reading the whole film.
- `test-boost.ps1` now builds the exe before testing it (it used to run
  whatever binary was left from the last build).

## 0.5.0 - 2026-12-15

- The MKV assembly is a single `mkvmerge` call (it becomes a required tool).
- New **Subtitles page**: keep all / none / selected source tracks, external
  `.srt`/`.ass`/`.vtt` files, per-track delay.
- New **Muxing page**: every track as it lands in the output - order, name,
  language, Default/Forced flags, chapters.

## 0.4.0 - 2026-12-15

- Shipped defaults `--speed slower` + CRF 28 (an untouched profile no longer
  encodes at CRF 0).
- The audio pass is visible in the job log; FLAC intermediates are removed
  with the space they freed stated.
- Chroma-siting label on the Video page (documentation of a measured parity
  question; no encoder change).
