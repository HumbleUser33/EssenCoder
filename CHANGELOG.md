# Changelog

All notable changes to EssenCoder, newest release first.

## 0.6.7 - 2026-12-19

- **Opening a movie now builds its source index right away, in the
  background.** Until now the first encode of a long film paid for the
  source index (LSMAS `.lwi`) inside its own preflight - several silent
  minutes before the first frame. The Video page now shows a "Source index"
  row that builds it while you set the other options, with real
  percentage, speed and ETA, and every feature that needs the index waits
  for it instead of rebuilding it. Two tools never work on one index at the
  same time (that corrupts it), and a half-written index is never trusted -
  it is detected and rebuilt.
- **"Analyze film" on the Denoise page became a strength picker with
  pictures.** Three measured attempts to pick the denoise strength
  automatically (XPSNR bars, SSIMULACRA2 experiments, and 25 s real encodes
  of 8 films judged by eye - see `docs/autofit-verdicts.md`) showed that no
  metric ranks films the way the eye does. The probe now measures every
  strength (sigma 2 to 5, plus 6 on very grainy films) and shows one
  magnified 1:1 picture per strength in the same fixed frame: click through
  them, and "Use this strength" writes your choice and REMEMBERS it for
  that film - the next analysis opens on your pick. The measured numbers
  stay as information (size saved, XPSNR dB); the automatic suggestion is
  deliberately the softest strength, and clean films are still suggested
  off - but the pictures are there in both cases, so a borderline reading
  can be overruled.
- **The picker pictures can now be panned.** Until now each strength showed
  one small 1:1 window auto-chosen where the grain is strongest - nowhere
  else on the frame could be inspected. Two sliders (like the Crop page's
  preview) now move that window over the WHOLE frame: on the first move the
  app quietly renders the full frame for each strength in the background
  (a few seconds each, and only until you close the app), the view starts
  exactly on the measured grain region, and a button returns to it. Any
  strength without a finished full-frame picture simply keeps its small
  one - nothing about the analysis changes.
- **The picker numbers say what they measure.** "Removes 10.7% of the frame
  complexity" sounded like a quality judgement: it is the lossless PNG byte
  size of the test frames - what an encoder has to describe, a better
  file-size forecast than a beauty score. And the dB column is now labelled
  as a distance: measured films sat 0.2 dB apart with the better-looking
  one ON TOP, which is exactly why the pictures do the picking.
- **VShip is no longer shipped.** Its GPU metric was the last reason to
  carry it; the analysis that used it now measures size + XPSNR (the same
  metric Auto-Boost scoring uses) and the pictures do the judging. Install
  size and one external download less; a fresh VapourSynth setup is one
  component smaller - and existing installs lose the now-useless VShip row
  from the Tools page by themselves (anything you added by hand stays).

## 0.6.5 - 2026-12-19

- **The grain analysis now starts beside the fast pass, not just beside the
  scoring.** With the Grain page option on ("Overlap analysis", Auto-Boost +
  FFT3D), the scene-cut detection and the grain table start at the very
  beginning of the Auto-Boost analysis instead of waiting for the scoring:
  they only ever read the source file, so the fast pass's tens of minutes
  are no longer spent in front of them. On the Cyrano sample the final pass
  could begin ~50 s earlier; on a 3 h movie, 45-75 min (first encode only -
  the caches make later ones free). Results are unchanged: each tool still
  analyses the whole film in one process.
- **The scene-cut detector now reads the frames through the app's pipe**
  (whenever VapourSynth is installed - which the grain table feature already
  requires). It used to open the movie with its own decoder, which rebuilt
  its index from scratch on every analysis (several silent minutes on a
  movie) and decoded the film twice. Measured over five real films: identical
  cut lists on healthy files, 10-25% faster, and on the one film with a
  damaged video stream the new list is the correct one - it lines up with the
  frames the encoder actually receives, while the old decoder was 4 frames
  ahead there. If the pipe ever fails, the app automatically falls back to
  the old file mode and says so in the log.
- **Scene-cut detection shows real progress (the "frozen 0%" mystery solved).**
  The grain analysis's first phase (detecting scene cuts) reads the whole movie
  file, and the detector tool prints nothing while it runs - on a 3 h 4K film
  that silence lasts minutes during indexing and about an hour while counting,
  so a healthy job looked stuck (a user cancelled one after 2 h 51). The app now
  turns on the tool's hidden progress switch (`SVT_SCD_PROGRESS`), reads its
  counter, and the grain bar shows real frames, speed and ETA; until the first
  count arrives the bar says plainly "opening and indexing the source". A log
  line marks the moment counting starts, so the log now proves how long each
  phase took.
- **A grain feed that never delivers a frame says so.** If the analysis gets
  stuck before its very first frame, after 3 minutes the log states it and
  quotes the feed's last error lines (they used to be thrown away) - instead
  of a silent 0%.
- **Honest log line when the final pass waits on the grain analysis**: after
  the Auto-Boost scoring finishes, if the grain scan is still running, the job
  log now says "final pass: waiting for the grain analysis" rather than being
  quiet about the wait.
- **Tools page: the "CPU variant" list loads on first open** - it used to stay
  empty ("(auto)" only) until a full "Check for updates" had been run.
- Fixed a typo in the Auto-Boost "Scoring workers" tooltip ("auto auto").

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
