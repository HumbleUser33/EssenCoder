# Project: portable AV1 encoder front end (Rust, Windows)

## Goal

A light, fast, portable Windows application in Rust with a simple GUI that:

1. Encodes video with **SVT-AV1-Essential** (latest, currently v4.0.1-Essential) - https://github.com/nekotrix/SVT-AV1-Essential
2. Is a **simplified StaxRip**: wraps console tools, supports filters through VapourSynth, job queue - https://github.com/staxrip/staxrip
3. Integrates the **Auto-Boost-Essential** per-scene CRF algorithm - https://github.com/nekotrix/auto-boost-algorithm (portable reference: https://github.com/LastBreeze/Auto-Boost-Essential-portable)
4. Supports the encoder's built-in grain tools (`--photon-noise`, `--photon-noise-chroma`, `--film-grain`, `--adaptive-film-grain`).

"All in Rust" means: the application and orchestration are Rust. Third-party tools (SvtAv1EncApp, ffmpeg, mkvmerge, VapourSynth + plugins) are bundled in a `tools/` folder and driven as child processes. Do not rewrite the encoder.

## Rules for the agent

- The user is not a developer by training and works with an AI agent ("vibe coding"). Explain decisions in French, briefly. Write code, comments and commit messages in English.
- Never invent encoder flags, VapourSynth plugin names or crate APIs. Check `SvtAv1EncApp.exe --full-help`, the repos above (gh_grep / WebFetch) and Context7 ("use context7") first. If something cannot be verified, say so and add a TODO instead of guessing.
- Work in small phases. After each phase: `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, then a short summary and what the user should test by hand.
- Ask before adding a dependency heavier than a few hundred KB, and before changing the GUI framework.
- Keep logic in pure, tested functions (command-line builders, zone maths, .vpy generation). Keep I/O at the edges.
- Portable only: paths relative to the executable, no registry, no PATH changes.
- Respect licenses: the LastBreeze portable package is GPL-3.0. Check the license of any code before copying it; prefer re-implementing from the documented algorithm.
- Context7 is for Rust crates and libraries (eframe, tokio, serde, windows, ...). For SvtAv1EncApp options the source of truth is `--full-help` of the bundled binary plus the Essential repo's Docs/Parameters.md, not Context7.

## Skills available (load with `@name` or let the model call them)

`svt-av1-essential`, `av1-film-grain`, `auto-boost-essential`, `staxrip-lite-design`, `vapoursynth-pipeline`, `rust-windows-portable-app`.

## Roadmap

0. ✅ Cargo workspace, CI-less local checks, empty egui window, tools-check screen (finds and versions SvtAv1EncApp, ffmpeg, mkvmerge).
1. ✅ Single-file encode with SVT-AV1-Essential: presets (`--speed`, `--quality`), progress bar, cancel, log.
2. ✅ Job model (JSON, `schema_version`), queue screen, MKV mux with audio and subtitles.
3. ✅ VapourSynth filters: `.vpy` generation, vspipe to encoder piping, filter profiles.
4. ✅ Auto-Boost pipeline: fast pass, metrics (vs-zip), zone generation in Rust, final pass, resume. See `crates/core/src/boost.rs` and `scripts/test-boost.ps1`.
5. ✅ Grain UI (photon noise / film grain) based on findings from real test encodes.
5b. ✅ Crop module: encoder-native `--crop` (direct) / `std.Crop` (`.vpy`, Auto-Boost aligned), ffmpeg cropdetect + image preview (PPM→texture) - see `crates/core/src/crop.rs` and `scripts/test-crop.ps1`.
5c. ✅ Dynamic HDR crop guard: Dolby Vision L5 active area re-computed for the crop + verified before the encode (drop DV layer on any failure); HDR10+ proven geometry-free - see `crates/core/src/dovi_guard.rs` and `docs/hdr-crop-accuracy.md`. Note: with `--dolby-vision-rpu` set, the encoder's own "Zone N: frames X-Y" log prints a corrupt start frame - **log-only**, zones verifiably apply at the real boundaries (see `docs/report-zones-dv-log.md`); Auto-Boost + DV works.
5d. ✅ Grain table pre-analysis (`SvtFgEssential` v1.1.0 + `SvtScdEssential`, shipped in the Essential release zips): Auto (`--strength -1`) and Difference (`--target`) modes, encoder embeds the `filmgrn1` table via `--fgs-table` alone. See `crates/core/src/fgtable.rs` and `scripts/test-grain.ps1`.
5e. ✅ Grain analysis never runs the denoiser: Auto feeds a geometry-only `.vpy` (`filters::render_grain_vpy` - grain is measured before FFT3D removes it, 31.6→124 fps measured), Diff writes its target from the pipeline when filters are on. Feed command lines and analysis fps are logged; the app log persists (`data/logs/app.log` + `app-previous.log`). See `docs/film-grain-findings.md` item 10.
6. ✅ Portable packaging: `scripts/package.ps1` - release build, portable folder (exe + `tools/` + `LICENSE`/`NOTICE.md`/`README.txt`, ffplay and `__pycache__` dropped), headless smoke encode run with the packaged files only, zip + SHA-256. `NOTICE.md` lists every bundled tool with its upstream license (verified 2026-12-06); the GPL LastBreeze package is never bundled (Auto-Boost is a re-implementation of the MIT algorithm).
7. ✅ Left-sidebar UI, pages in pipeline order (Tools, Video, Crop, Denoise, Resize, AV1, Grain, Auto-Boost, Encode, Profiles): the old monolithic `encode_tab.rs` is split into one file per page under `crates/app/src/app/`; the queue is a section of the Encode page, the crop preview is large. `crates/app/src/app.rs` has headless render tests that draw every page (empty and fully loaded) without a window.
7b. ✅ Profiles: a whole `EncodeSettings` set saved as `data/profiles/<name>.json` - save / load / list (with a one-line summary) / delete / reset. Per-video Auto-Boost zones are never stored. See `crates/core/src/profiles.rs`.
7c. ✅ Detailed Video page: ffprobe now runs with `-show_chapters`; the page shows container (format, size, muxer, tags), the main stream (profile, chroma, bit depth, field order, pixel aspect + display ratio, frames), HDR/DV metadata including the mastering display, and every audio / subtitle track with language, profile, channels and default/forced flags. See `crates/core/src/probe.rs` (`Track`, `Chapter`).
7d. ✅ Scoring speed-up: multi-process scoring (`vspipe -s/-e` chunks, merged props, identical scores proven in `scripts/test-boost.ps1` §5) and a `SSIMULACRA2 (GPU)` metric via VShip 5.1.2 (Codeberg, Vulkan build - the plugin is `libvship.dll` alone, property `_SSIMULACRA2`, `numStream=2`; the Tools updater handles `codeberg:` repos). See `crates/core/src/boost.rs` and `docs/scoring-parallel-vship.md`. Package also shrank: `.pdb` symbols and the companion's duplicate encoder are no longer shipped. Note: parallel scoring primes the shared LSMAS `.lwi` index first with a single `vspipe --info` (concurrent index creation of the fresh `fastpass.ivf` corrupts it - 8-worker crash measured 2026-12-08); worker failures report the vspipe stderr tail instead of only the plugin hint.
7e. ✅ Scoring memory fix (measured crashes on 4K HDR): each worker's `.vpy` pins `core.num_threads = cores/workers` and a RAM-derived `core.max_cache_size` (`boost::scoring_worker_budget`, RAM from `runner::installed_ram_mib`). `core.max_threads` does not exist in R82 - only `core.num_threads` does.
7f. ✅ FFT3D performance understood (`docs/fft3d-performance.md`): the plugin serializes frames per process (1 internal OpenCL queue) and is frame-transfer-bound, not compute-bound (GPU 14% at 4K) - so scoring workers are now sized by **free VRAM** (`runner::dedicated_gpu_free_mib` via DXGI + `boost::gpu_denoise_scoring_jobs`, 400 MiB/MP, unknown VRAM -> 1 worker; measured 4 workers = 1.9x, e2e in `scripts/test-boost.ps1` §7) instead of a hard 1. `filters::denoise_resolution` feeds the maths; the Resize page documents the 3.7x of denoising after resize.
7g. ✅ FFT3D two-speed anomaly diagnosed (2026-12-08): the identical chain runs **63-65 fps while the GPU driver session is fresh** (boot or >= ~1 h deep idle) and settles at **30-34 fps** after ~25-40 min, until the device re-initializes - and everything else is measured identical: clocks (an admin `-lgc 2790,2790` changed nothing), per-process dedicated/shared VRAM (2224/72 MiB), PCIe Gen4 x16, temperature, background load; the old 1.9x worker curve was skewed by a stdout-through-PowerShell consumer artifact, corrected to ~3.7x at 4 workers with NUL redirect. What doubles is a per-process, per-frame wait in the plugin's OpenCL path: 4 concurrent vspipe processes still each run ~28-30 fps (**aggregate ~100-120 fps, GPU stays 2/3 idle**). Full ruled-out table + repro for the upstream plugin issue: `docs/fft3dneocl-diagnostic.md`; `scripts/fft3d-state-probe.ps1` classifies fresh vs aged in ~2 min. The fast pass log line now always records its duration + fps. Mitigation: parallel fast pass (item 7h).
7h. ✅ Parallel fast pass (opt-in): the piped (`.vpy`) Auto-Boost fast pass can split the frame range over segment workers (`vspipe -s/-e | SvtAv1EncApp`, merged back into one `fastpass.ivf` by the new pure `core::ivf` module - DKIF header + per-segment stream-shape + consecutive-pts validation, global pts renumbering, frame-count rewrite, a truncated worker fails loudly). `boost.fastpass_parallel` is **off by default** (each segment starts with a keyframe = a few extra zone boundaries at nearly identical CRF - the Auto-Boost page checkbox spells out the trade-off); `boost.fastpass_workers` 0 = auto (free-VRAM sized with FFT3D like scoring, half-cores otherwise, cap `MAX_FASTPASS_JOBS`=4, measured) or a manual 1..`MAX_FASTPASS_JOBS_MANUAL`=8 honoured as requested, the page showing a red warning when a manual FFT3D count exceeds the free-VRAM fit (`AutoBoostSettings::fastpass_vram_fit`). One `vspipe --info` runs first: it sizes the split and primes the shared LSMAS `.lwi` (note: a trailing `--` after the script makes R82 vspipe print no `--info` report - measured; skipped entirely when the option is off). Direct-file fast passes stay single-process (no GPU stall to hide). e2e: `scripts/test-boost.ps1` §8 (opted-in long source) + §9 (manual count honoured), §2 checks the default stays single.
8. ⏸ Deferred (deliberately, 2026-12-08) - overlap the grain-table pre-analysis under the Auto-Boost stages (measured ~10 % wall-clock on a full job: grain 16 s under fast pass + scoring). Kept sequential because the safe version is a delicate refactor of the encode worker, not a quick win; the reasoning to redo it in one go:
   - **LSMAS/FFMS index creation race.** Grain Auto with a filter pipeline re-reads the source through vspipe/LSMAS - the *same* `.lwi` the fast pass creates. Starting grain from t=0 reintroduces the concurrent-creation corruption fought in `4784463`; grain must start only AFTER the fast pass stage wrote the index (reads-only then = safe). That needs `run_stages` to expose a "fast pass done" callback (split the stage machine).
   - **Difference mode stays sequential.** Diff first writes a full denoised `.y4m` (multi-GB, heavy GPU vspipe) - overlapping it doubles the disk+GPU peak. Only Auto overlaps.
   - **Progress bar.** Grain emits `GrainTable` progress at 4 points; concurrent with scoring it flickers the bar. Add a `suppress_progress` flag on `GrainPass` (log-only while overlapped).
   - **Error/cancel path.** The boost block early-returns with temp cleanup; a scoped thread must be joined on every path (cancel included) or it deadlocks/panics - restructure that block around the scope.
   - **Needs its own e2e test** (no current test runs boost AND grain Table together).

## Environment

Windows 11, PowerShell. Local model via OpenCode. Rust stable (MSVC). Node 22.13+ is only needed for the Context7 setup CLI.
