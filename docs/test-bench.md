# Test bench

`scripts/test-bench.ps1` runs an end-to-end check of the whole encode
pipeline without any clicking. It is safe to run at any time (Windows
PowerShell 5.1):

```powershell
.\scripts\test-bench.ps1              # full bench, about 10 minutes
.\scripts\test-bench.ps1 -SkipEncodes # GUI launch + checks only
.\scripts\test-bench.ps1 -SkipMpc     # skip the MPC-HC playback step
```

What it checks, in order:

1. **GUI launch** - starts `target\debug\EssenCoder.exe`, verifies the
   window appears and stays up, takes a screenshot (`gui.png`) and closes
   the app.
2. **Headless encodes** - runs `EssenCoder.exe --headless <job.json>` on
   three bench jobs (Sample2.mkv = DV P8 + HDR10+ with Manual grain 8,
   Sample.mkv = DV P7.6 with Manual grain 8, and a small Sample.mkv run
   with Photon noise ISO 3200 + chroma) resized so they finish in a few
   minutes. The canonical job files live in `scripts\bench\` and are
   copied to the working folder `Test-samples\bench\` on each run. For
   each result it verifies:
   - the DV (and HDR10+) extraction and the mux step appear in the log;
   - the encoder got the configured grain flags, a film-grain job never
     shows photon flags (and vice versa), and the photon job never shows
     the encoder's "defaulting to BT.709" warning (proves the transfer
     characteristics were passed through the pipe);
   - the output is AV1 at the requested size, with the audio copied;
   - every frame carries Dolby Vision RPU, HDR10+ (SMPTE2094-40 where the
     source has it) and mastering display side data (ffprobe); content
     light is only required when the source carries a real value - a 0/0
     SEI is a "not specified" placeholder and the app correctly does not
     write `--content-light 0,0` for it;
   - MediaInfo reports "Dolby Vision" and "SMPTE ST 2094-40";
   - the duration matches the source;
   - no `.mux-temp`/`.dvtemp.rpu`/`.hdr10plus-temp.json` files are left.
3. **Cancel** - starts an encode and cancels it after 40 s: exit code 3,
   no final output, no leftover temp files.
4. **Playback** - opens `Sample2.bench.mkv` in MPC-HC, waits 22 s, checks
   it neither crashed nor closed, screenshots the window (`mpc.png`).

Everything is written to `Test-samples\bench\report.md` (PASS/FAIL per
check); the script exit code is the number of failures. The bench outputs
(`*.bench.mkv`, logs, screenshots) are throwaway - delete the folder
contents freely.

## Headless mode

`EssenCoder.exe --headless <jobs.json>` runs the first queued job of a
`jobs.json` file (same format as `data\jobs.json`) with no window and
prints the encode log to stdout. Exit codes: `0` success, `1` encode
failed, `2` setup error (bad file, missing tool, output exists),
`3` cancelled. `--cancel-after <secs>` cancels the running encode after
the given delay - used by the bench to test cancellation.
