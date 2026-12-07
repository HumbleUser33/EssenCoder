# FFT3dNeoCL performance (measured 2026-12-07)

Why the GPU denoiser caps the pipeline at ~30 fps while the GPU shows
only 10-17% utilization, and what EssenCoder does about it.

Plugin: `fft3dneocl.dll` v1.0 (fork of neo_FFT3D ported to OpenCL) -
https://github.com/HumbleUser33/FFT3dNeoCL.
Machine: RTX 4080 SUPER 16 GB, Ryzen 7 9700X-class 16 threads, 32 GB RAM.
Harness: `vspipe -c y4m --filter-time` on 300 frames of the real chain
(LWLibavSource -> Crop 3840x1600 -> FFT3D -> Spline36 1920x800),
GPU utilization sampled every 300 ms with `nvidia-smi`
(reproducible with `scripts/fft3d-perf.ps1`).

## The chain that was slow

`FFT3D(clip, bt=5, sharpen=0.3)` on the cropped 4K frame (DenoiseFirst,
the default order), feeding the Auto-Boost fast pass: 27.5-31 fps whole
pipeline; FFT3D's `--filter-time` share ~81%, i.e. ~25.7 ms/frame.

## Variants measured (300 frames each)

| Variant                                   | fps | FFT3D ms/frame | GPU util | Device buffers |
|-------------------------------------------|-----|----------------|----------|----------------|
| base (FFT3D at 3840x1600, bt=5, 3 planes) | 30.1 | 25.7 | 14% | 1916 MiB |
| `core.num_threads = 1`                    | 29.4 | 24.4 | 13% | same |
| `planes=[0]` (luma only, ~1/3 GPU work)   | 30.1 | 23.6 | 12% | 1739 MiB |
| `bt=1` (no temporal window)               | 36.9 | 24.4 | 16% |  507 MiB |
| `bw=64 bh=64` (4x fewer blocks)           | 28.0 | 27.4 | 17% | 1809 MiB |
| `sharpen=0`                               | 29.4 | 25.5 | 14% | 1916 MiB |
| **resize first (FFT3D at 1920x800)**      | **111.1** | **2.8** | 14% | 500 MiB |

Concurrent whole-pipeline vspipe processes (base chain, split frame
ranges, aggregate throughput):

| Workers | Aggregate fps | Speed-up | VRAM peak (idle baseline ~4.2 GB) |
|---------|---------------|----------|-----------------------------------|
| 1 | 30.5 | - | +2.3 GB |
| 2 | 42.7 | 1.40x | +4.4 GB |
| 3 | 50.8 | 1.67x | +6.4 GB |
| 4 | 58.9 | 1.93x | +8.5 GB |

## What this means

1. **The plugin serializes frames inside one process.** `num_threads=1`
   costs nothing; the plugin's `num_streams` parameter is documented as
   "accepted for future use; the result is identical for any value" -
   one internal OpenCL queue.
2. **It is not compute-bound.** Removing two thirds of the GPU work
   (`planes=[0]`) or the whole temporal window (`bt=1`, 4x less device
   buffers) barely moves the frame time. Kernel launches are batched
   well enough (`bw=64` does not help either).
3. **Frame time scales with transferred pixels, and the GPU sits idle
   ~85% of the time.** The per-frame cost follows byte volume: 4K crop
   (9.2 MB/MP plane set) ~25.7 ms vs 1080p ~2.8 ms at the same 14% GPU
   utilization. CPU<->GPU frame copies (pageable staging memory, a
   known weak point of NVIDIA's OpenCL runtime) plus one synchronous
   queue dominate; the actual FFT math is a few ms of that.
4. **Different processes = different GPU contexts**, so several vspipe
   workers overlap those idle gaps: ~1.9x at 4 workers until VRAM runs
   out (~2.1 GiB of device buffers per instance at 4K, measured).

## What EssenCoder does (implemented 2026-12-07)

- **Auto-Boost scoring**: workers are sized from `dedicated_gpu_free_mib()`
  (DXGI local-memory budget minus current usage) - 400 MiB per
  megapixel of the frames the denoiser receives, 512 MiB desktop margin,
  instead of the old hard "1 worker". VRAM unknown -> 1 worker (the old
  crash-proof behaviour). See `boost::gpu_denoise_scoring_jobs`.
- **`filters::denoise_resolution`** feeds that maths with the size the
  denoiser actually receives (cropped frame or resize target).
- The Resize page's Order control documents the measured 3.7x + 8x
  VRAM saving of "resize, then denoise".

## What would fix the root cause (upstream)

Draft for a GitHub issue on `HumbleUser33/FFT3dNeoCL` (not posted):

> FFT3D keeps the GPU at ~14% at 4K (RTX 4080 SUPER): time scales with
> transferred bytes, not FFT work (luma-only and bt=1 cost the same),
> `num_threads` makes no difference, and concurrent processes scale to
> ~1.9x. Likely causes: one internal command queue (`num_streams` is a
> no-op) and pageable host buffers - could the host<->device copies use
> pinned memory and an async 3-queue pipeline (H2D | kernels | D2H), so
> frame N copies while frame N-1 computes? The frame is independent per
> process, so even a per-frame-event `clWait` restructure would help.
