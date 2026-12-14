# The loudness measurement trap (why v0.3.14 replaced the volume normalize)

Two field reports and one comparison against StaxRip, all traced to a single
cause: **ffmpeg prints more than one loudness summary, and the first one is a
lie.** Everything below was measured with the bundled ffmpeg build on the
user's own files (dates 2026-12-13 and 2026-12-14).

## The two failures

| What the user saw | File | Cause |
| --- | --- | --- |
| The Opus step died with `Result too large` on one machine only, on a full-length movie | `Hope.mkv`, 2 h 36, track 4 (e-AC3 5.1 Korean) | the value handed to a filter was `-inf` |
| The encoded film sounded crushed and clipped (MediaInfo true peak `+8.7 dBFS`) | same film, encoded by StaxRip | the gain came from a 1.92 s fragment of the track |

`Result too large` is not a disk or a size error: it is ffmpeg refusing an
option value. `measured_I=-inf` (loudnorm) or any other non-finite dB number
produces exactly that message and kills the encode of the track. Rust parses
ffmpeg's `-inf` text into a real `f64`, so a value read from ffmpeg has to be
checked with `is_finite()` before it goes back into a command line -
`encode::parse_db` does that for every dB we read.

## The reference file

`C:\Users\Bruno\Desktop\Hope\Hope.mkv`, stream 4, 2 h 36 min, e-AC3 5.1(side),
Korean, title "BTM DDP5.1". Measured over the **whole** track:

| Number | Value |
| --- | --- |
| Integrated loudness (EBU R128) | **-20.3 LUFS** |
| Loudness range | 18.9 LU |
| True peak | -2.1 dBTP |
| Sample peak | -2.6 dBFS |
| Correct gain to -20 LUFS | **+0.3 dB** (to -17: +1.1 dB, held back by the true peak) |

## What ffmpeg really prints

Reading that track from position 0, ffmpeg rebuilds the filter graph once
(`Reconfiguring filter graph because downmix medatata changed` - the typo is
ffmpeg's) because the container's channel metadata differs from what the
decoder reports. The discarded instance still prints its own summary, **before**
the real one:

| Summary block | Samples it saw | `volumedetect` max_volume | `ebur128` I |
| --- | --- | --- | --- |
| first (discarded instance) | 552 960 = **1.92 s** of a 2 h 36 film | **-23.3 dB** | **-33.8 LUFS** |
| second (the whole track) | the film's real length | -2.6 dB | -20.3 LUFS |

The fragment numbers are *finite and plausible*: filtering out only the
obviously-bad values (-inf, out-of-range) does not help. A first-match reader
gets -23.3 dB, decides the track needs +23.3 dB of gain, and applies it to a
film that needed +0.3. That is the +8.7 dBFS clipping in StaxRip's output.
The same trap with `ebur128` returns -33.8 LUFS where the film is -20.3: a
13.5 dB error that looks completely normal in a log.

The block that saw the whole track wins, always:

- `ebur128`: the **last** valid `Summary:` block (the instance that reached
  the end of the stream).
- `volumedetect`: the group whose `n_samples:` is **largest** - the sample
  count is what identifies the instance, and a few million against the hours
  of a film says "fragment" without any guessing (a group with `n_samples: 0`
  is a graph ffmpeg threw away before it saw a single sample).

`encode::parse_loudness` implements exactly that, and the unit test
`the_whole_track_wins_over_the_fragment_block` uses this file's real text.

The reconfig only happens when reading a container from position 0: a `-ss`
window, or reading the FLAC copy, prints a single block. So the trap is
invisible on short test clips - which is why it needed a real movie to show up.

## Why the measurement is its own pass

An earlier plan folded the scanner into the FLAC write (measure while writing,
no second read). Measured with ffmpeg's md5 muxer over 90 s of that track, all
four chains with identical output metadata (s32, 5.1(side), 48 kHz,
`bits_per_raw_sample 24`):

| Chain | Sample hash | Note |
| --- | --- | --- |
| clean copy | `49eec1…` | reproducible run to run |
| `ebur128` | `5417…` | different samples |
| `volumedetect` | `173c…` | **16-bit**, half the file |
| both | `9588…` | different again |

The analysis filters take part in the encoder's sample-format negotiation, so
"measure while writing" writes something else than a copy. A bit-exact FLAC is
what makes a track cacheable and re-measurable, so the FLAC stays clean and
the (thrown-away) measurement reads it afterwards. Cheap: 55.3 s for the whole
2 h 36 film through `ebur128`, 14.5 s through `volumedetect`, decoding the
source; a FLAC decode is faster still. For comparison, `loudnorm` - the filter
the old pipeline measured with - took **427.3 s** for the same track.

## Why no `loudnorm` at all

`loudnorm` is a dynamic compressor: it moves the volume over time to squeeze a
track into a loudness target. On this film, measured:

| | Integrated | True peak | Loudness range |
| --- | --- | --- | --- |
| source | -20.3 LUFS | -2.1 dBTP | **18.9 LU** |
| StaxRip output (gain from the fragment) | -0.3 LUFS | **+8.7 dBFS** | 16.9 LU |
| EssenCoder 0.3.13 (`loudnorm`) | -23.6 LUFS | +1.7 dBFS | **10.6 LU** |
| EssenCoder 0.3.14 (one static gain, -20 target) | -20 LUFS | under -1 dBTP | 18.9 LU |

The 18.9 -> 10.6 LU collapse is the film losing its quiet passages and its
loud ones at the same time: that is what "sounds crushed" was. One static gain
(`volume=+0.3dB`) moves the whole track by the same number of decibels, so the
dynamic range comes out untouched and the peaks stay where they were.

## The rule that shipped (v0.3.14)

Per track, over the FLAC copy of that track:

1. `volumedetect,ebur128=peak=true:framelog=quiet` over the whole track
   (`encode::loudness_measure_args`), parsed as above.
2. `gain = min(target - integrated, ceiling - true_peak)`, where the ceiling is
   **-1.0 dBTP** (0 dBTP when the user picked the Peak target); then capped at
   **±20 dB**, then rounded to tenths of a dB - rounding never lands past the
   ceiling that limited the gain.
3. With the shipped volume floor on ("never go quieter than the source"), a
   negative gain becomes 0 dB: a film already louder than the target is left
   alone. The Audio page's "Volume target" offers -20 (default), -24 (the
   streaming standard, what EssenCoder and StaxRip normalized to before), -17
   and Peak to full scale.
4. **Nothing measurable is a result, not an error**: a digital-silence track
   answers `Peak: -inf dBFS`, so the reading is refused, the track is encoded at
   its source volume, and the log says so. A wrong gain is worse than no gain,
   and losing a movie is worse than both.

The log line for a track carries everything, so a field report can be read
without a repro (this one is the source-measuring case - over the FLAC copy the
block note disappears, over the source a surround track prints two):

```
audio: track 4 (spa "BTM DDP5.1") measured in 55.3 s: I -20.3 LUFS, sample peak -2.6 dBFS,
true peak -2.1 dBTP, LRA 18.9 LU (2 summary blocks, the whole-track one)
-> gain +0.3 dB to -20 LUFS
```

and `--audio-gain <file>` (`scripts/check-audio-gain.ps1`) answers the same
question for a file without encoding anything. Run on the reference film with
the shipped v0.3.14 build, that is:

```
$ EssenCoder.exe --audio-gain Hope.mkv --audio-gain-at 4
measuring track 4 (kor - eac3 - 6 ch - 48 kHz - 640 kb/s  "BTM DDP5.1")...
track 4 (kor "BTM DDP5.1") [eac3 6 ch]: I -20.3 LUFS, LRA 18.9 LU, true peak -2.1 dBTP,
   sample peak -2.6 dBFS (2 summary blocks, the whole-track one)
   -20 LUFS: +0.3 dB  |  -24 LUFS: +0.0 dB (already at or above the target)
   |  -17 LUFS: +1.1 dB (no headroom left: limited by the true peak)  |  full scale: +2.1 dB
AUDIOGAIN stream=4 codec=eac3 channels=6 lang=kor I=-20.3 LRA=18.9 TP=-2.1 SP=-2.6 blocks=2 t20=+0.3 t24=+0.0/AtOrAboveTarget t17=+1.1/TruePeak tp=+2.1
AUDIOGAIN stream=4 floor=off t20=+0.3 t24=-3.7 t17=+1.1/TruePeak tp=+2.1
```

Two things to read in that output: `blocks=2` is the trap showing up on the
real file, and the app picked the whole-track block (the reading equals the
independent measurement above). And the four numbers are the four choices of
the Audio page: a film that is already at -20.3 gets **+0.3 dB** at -20,
nothing at -24 (the floor), and only +1.1 of the +3.3 dB that -17 would want
because its true peak has nothing left to give - StaxRip's +23.3 dB sits
exactly where that ceiling is.
