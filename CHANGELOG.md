# Changelog

All notable changes to EssenCoder, newest release first.

## Unreleased

- **The interface follows the window.** Measured at the app's minimum width:
  the Video page's track cards (Audio / Subtitle / Chapters) no longer run
  past the right edge - the note on each row is truncated with `…` and its
  full sentence in the tooltip, and every card now ends exactly where the
  cards above it end, with the page's own gap between the side-by-side pair
  (a row wider than its column had quietly widened the whole page - the
  track rows became fixed-width cells, so nothing overflows anymore); the Audio page's quiet sentences wrap with
  the window again; the AV1 command-line preview box now spans the page
  like the box above it instead of hugging its text; the Muxing page's
  track-title field grows with the window (the language and flag columns
  keep their measured widths, so every row stays aligned). On the Encode
  page the queue toolbar is two fixed rows - job actions on top, list
  management below - and the log has three tabs instead of four: "Command
  line" is gone, "Commands run this job" is now "Command lines", and while
  nothing has run yet that tab shows what a run *would* execute.
- **The Opus audio work gained a queue.** The Audio page button is now
  "Add this audio to the queue": queue the Opus plan of several movies and
  the app cooks them one at a time while you keep working (a film's tracks
  already encode in parallel with each other). Each row can be cancelled,
  "Stop queue" clears everything, and finished files land in the Opus
  cache, where every later encode of that film finds them. Audio you never
  queued is not forgotten - a video encode of the film runs the same pass
  itself while it encodes (that is the default, and a job started while
  the identical audio is being encoded right now joins it instead of
  encoding twice). The queue itself is not saved: closing EssenCoder drops
  the waiting entries (finished files stay), and closing the window now
  asks first when the queue still has films left.
- **An update of mkvmerge from the Tools page no longer installs the whole
  MKVToolNix suite.** The official archive *is* the suite: the executable this
  app runs, plus a GUI, three more tools, translations and documentation
  (measured on a real install: 259.8 MB unpacked, of which 27.0 MB is
  `mkvmerge.exe`). The portable zip has always shipped only what is used; an
  install through the app now ends the same way - the folder keeps the muxer
  and its install record, and the log says how many files were removed and how
  much space that freed. A file that cannot be removed (an antivirus still
  holding the executable written a second ago) is counted and reported, never
  a failed install.

## 0.8.5 - 2026-12-21

- **The HDR page's Chroma siting row now says what auto really is**:
  `auto (unknown - encoder default)` instead of `nothing sent` - the
  encoder's own default for that flag is "unknown", and sending nothing
  IS that value. No command line changes.
- **A Copy button beside the Mastering display and Content light
  fields.** The detected values were only visible as gray placeholder
  text inside the field, which cannot be selected - so they could not be
  taken anywhere without retyping them. Copy hands over the value that
  will actually be used: yours when you typed a valid one, the source's
  otherwise (and it is disabled when the file carries no such block).
- **A filtered HDR10 encode no longer loses its mastering display**
  (found while building the button above). ffprobe prints the mastering
  values as rationals in two shapes - `"35400/50000"` on some files,
  `"11878269/16777216"` (= 0.708) on others. The parse took the
  numerator only, so on the second shape every coordinate landed on the
  65535 clamp and the whole block was rejected as a "nothing configured"
  placeholder: the pages said "none found" for a file that carries it,
  and a filtered encode sent no `--mastering-display` (the output lost
  the block an HDR10 player maps the picture by). The value is now
  evaluated as a fraction and re-scaled, which is right for both shapes.
  Measured end to end on a real HDR10 cut (`scripts/test-hdr-static.ps1`,
  20 checks: the flags reach the encoder, the file carries both blocks
  back; the test fails with the old parse).
- **The AV1 page's custom-options box tells the truth.** Its gray
  example was `--hierarchical-tier 2` - a flag the encoder does not
  have (it is `--hierarchical-levels`). The example now shows two real
  options, and the text above the box says that while it is empty
  nothing extra is sent. New button below: **Open the colour & HDR
  metadata help (Appendix A.2)** - the encoder's own number lists for
  the color primaries / transfer / matrix / range / chroma siting
  options, in Notepad, exactly like the full-help button.
- **The Muxing page tracks can be dragged.** Grab a track by its name
  and drop it on another row - the frame shows where it lands. That is
  the practical answer to the 32-subtitle movie, where walking a track
  to the top one arrow-click at a time was hopeless. The arrows stay for
  one-slot nudges, and nothing about the file changes: a drag writes the
  same track order the arrows write (measured: the Muxing e2e passes
  unchanged). A plain click on a name is just a click, never a move.
- **The Encode page's four log areas became one tabbed panel.** Command
  line, Commands run this job, Encoder output and App log now take turns
  in a single box that fills the rest of the window - each tab carries
  its line count, every command still copies, and starting an encode
  lands you on the encoder's own output. This also deleted the fragile
  layout that measured the app log's height from the PREVIOUS frame (the
  trick that once clipped the "App log" header under the window border):
  one content at a time needs no measuring, it simply fills what is
  left.
- **The queue can now drop several jobs at once and re-run the failed
  ones.** The row checkboxes are a real multi-select: tick any number of
  jobs and "Remove selected (N)" clears them all. New button
  **"Re-run failed (N)"** queues a fresh copy (new id, same settings) of
  every job that failed or finished with a warning - the originals stay
  for reference, and one press can never duplicate a copy that is still
  waiting.
- **Fixed on the way: a queue holding a failed job could not be
  saved.** Serde cannot write a string-carrying `Failed` state inside the
  job file's tagged format, so `jobs.json` rejected the whole list the
  moment one job failed - the queue came back empty after a restart.
  The state's shape changed (same data, saveable now) and a round-trip
  test pins every job state. An unreadable queue file is announced the
  same way now: it used to look like an empty queue, and the next save
  would have replaced it without a word.
- **The strength picker shows your own settings too.** After an analysis, a
  new **Your settings** picture joins the Reference and the measured
  strengths: the same frame and the same window, filtered by the FFT3D
  settings you have on the page right now - exactly the line the encoder
  would run. It renders on a click (one picture, a few seconds, no encode),
  its caption quotes the filter line it was rendered with, and the Resize
  page is deliberately left out so every picture stays on the same pixels.
  "Use this strength" stays disabled while this picture is shown: it is
  what you already have, not a strength to apply.
- **A Pause button on a running encode.** It freezes the encoder process
  itself, so the filter pipeline feeding it fills the pipe and stops with
  it, and Resume picks the work up on the very frame it left: the file is
  not touched while paused and nothing is lost. It sits next to Cancel on
  the Encode page and in the queue's toolbar, the progress bar reads
  `paused - ...` while frozen, and it is dead until the final encode really
  runs (freezing the Auto-Boost analysis would only make the wait longer).
  Cancel always wins: it unfreezes the encoder first, so a pause can never
  hold a job hostage nor leave a frozen process behind. Measured
  (`scripts/test-pause.ps1`): the same job plain, then paused - the same
  frame count, the same file within the noise a plain repeat already has,
  and a run that costs exactly the hold; cancelled while frozen - the
  encoder resumed before the kill, no orphan process.

## 0.8.0 - 2026-12-21

- **The Grain page moved below Auto-Boost** in the sidebar - the order
  the work really happens in (the grain table is analysed beside the
  Auto-Boost fast pass since 0.6.5).
- **Opening a movie resets the Denoise page**: the film analysis
  verdict, ladder and comparison pictures, a running pass, and the
  FFT3D tick all belonged to the previous file - they are now stopped,
  cleared and unchecked (the analysis cache survives, so re-analysing
  that film later still serves the stored fit and pick).
- **The Muxing page now shows what the source really carries**: unset
  widgets read `lang: source (fre)`, `default: source (no)`, and the
  title field carries the source's real title (in full on hover,
  `not set` when the file has none). Display only - no command
  changes.
- **New HDR page** in the sidebar, between Resize and AV1: Primaries /
  Transfer / Matrix / Range / Chroma siting combos that start on
  `auto (bt2020)` - the name shows what auto sends, from the source's own
  metadata - editable Mastering display and Content light fields (a wrong
  form says so under the field and keeps the source's values), and Dolby
  Vision / HDR10+ rows showing what the probe detected. The AV1 page is
  single-column again. All-default sends exactly what was sent before.
- **Dolby Vision and HDR10+ are always embedded** when the source carries
  them (a player does the SDR conversion). What replaces the choice:
  "Use my RPU file" / "Use my JSON file" sends YOUR file instead of the
  source's layer - nothing is extracted, and a cropped picture still goes
  through the same active-area check (a file that does not match the crop
  drops the layer rather than shipping it misaligned). A path that is not
  a readable file falls back to the source's layer and says so.
- **The command-line preview now also explains the HDR flags**: with no
  filters, the encoder reads the source's mastering display and content
  light itself, so the file carries them even though the line shows no
  flag (measured) - the flags appear when the picture goes through
  VapourSynth.
- **"Preview the command line"** button on the AV1 page: a read-only
  snapshot of the encoder lines (fast pass + final encode) at the
  click - files the job writes at run time show as `TBD` with a note,
  and a custom option that duplicates an app flag shows resolved the
  way the encoder reads it ("your --crf replaces the app's 28").
  Indicative only - nothing runs; the exact lines stay in "Commands
  run this job" on the Encode page.
- **Rust dependencies raised** after the weekly `cargo audit`: `serde_json`
   1.0.154 → 1.0.157 (RUSTSEC-2026-0650 / -0649 / -0659 - a crafted JSON
   could bypass the nesting limit and crash the app) and `serde`
   1.0.229 → 1.0.230 (that release was pulled from crates.io). A patch
   bump with no API change; what the audit still lists as warnings, and
   why those crates never reach the shipped Windows binary, is written
   down in `SECURITY.md`.

## 0.7.0 - 2026-12-19

The "ultra clean" release: a full read of every screen, every help text
and the whole code base, with encoding behaviour frozen - the same
movie settings produce the same command lines as 0.6.7.

- **Stale and wrong claims corrected, page by page** (checked against
  the code, and against the bundled tools where they differed): the
  Audio page attributed the track delay to ffmpeg when mkvmerge applies
  it since 0.5.0, described the old Opus order and a complexity rule
  that does not exist; the Subtitles page still promised SRT
  conversion; the Video page could claim HDR10-player compatibility for
  a Dolby Vision profile that means exactly the opposite; the Denoise
  page still named the renamed button "Apply"; unsourced claims ("a
  preset above 10 drops weak scenes", "raise the workers on many-core
  CPUs") are gone; help texts no longer point at documentation files
  the portable zip does not ship, and no longer show literal
  `\n` or markdown that egui drew as-is.
- **Every control now says what it does.** The Tools row for ffmpeg
  stopped claiming the MKV mux (mkvmerge does that since 0.5.0 - old
  installs get a one-time label fix that never touches a row you
  renamed); "update check finished: 0 tool(s) available" now says the
  truth (every tool is up to date); the scene-cut progress bar
  describes the pipe feed the detector really uses. The controls that
  had no hover help while every neighbour did got one: the whole
  Denoise grid, the AV1 page's rate-control row, the Resize and Crop
  fields, the Audio frame-size and downmix, and a dozen buttons.
- **Help texts condensed, one word per thing.** Same facts, fewer
  words (~4 % of the long texts, the Auto-Boost page alone by 15 %):
  "the fast pass", "the final encode", "the source", "The authors'
  default" - every measured number that justifies a default stayed.
- **Safer destructive clicks and one Cancel.** Deleting a cache now
  asks twice, like deleting a profile (one cache holds tens of minutes
  of analysis); the Encode page no longer shows a dead red Cancel
  during a queue run; the disabled Muxing arrows explain why they are
  disabled; a refused "Encode" click names its reason on the page
  instead of only in the collapsed log; a failed queue save or a
  failed job's reason stays visible instead of flashing once.
- **Closing the window now asks about every long job.** Until now the
  red-X guard covered encodes and queue jobs; a separate audio encode
  or film analysis died silently. The dialog names the work that is
  running, and "Quit anyway" stops all of it.
- **Honest logs.** Auto-Boost announces 1/4 to 4/4; a job that ends
  "Done WITH WARNING" writes that warning (and the kept video's path)
  into app.log too; mux failures print a readable exit code instead of
  a debug struct.
- **Crash and orphan windows closed in the worker threads** (invisible
  when nothing happens): a missing grain tool is now a logged skip
  instead of a rare panic that took the whole app with it; children
  spawned between a Cancel click and their start are now caught and
  killed; stderr cuts no longer panic on non-ASCII text.
- **The internals got the same review as the texts** (behaviour
  frozen): the 5 500-line command builder is now seven domain files,
  the encode worker's final assembly its own file, five copies of the
  "last lines of stderr" logic became one, shared widgets (progress
  lanes, pan sliders, muted hint text) appear across the pages, and
  the crates' public surface was narrowed to what the app really
  calls. 416 unit tests, and the end-to-end suite re-run green: all
16 scripts.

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
