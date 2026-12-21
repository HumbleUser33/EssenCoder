//! VapourSynth filter settings and the pure `.vpy` script generator.
//!
//! Parameter names are the authoritative list dumped from the installed
//! `fft3dneocl.dll` (VapourSynth function signature); names, order and
//! defaults match the original neo_FFT3D. Default values below come from
//! the FFT3dNeoCL parameter manual (docs/params-en.md of the plugin repo).
//!
//! Parameters the plugin accepts but ignores on GPU (`measure`, `opt`,
//! `ncpu`, `mt`) and the rejected `pshow` are not exposed.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// Sentinel for "same as the plugin default / leave out of the call".
pub const AUTO: f64 = -1.0;

/// `core.fft3dneocl.FFT3D(...)` - OpenCL GPU denoiser (fft3dneocl.dll).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DenoiseSettings {
    pub enabled: bool,
    /// Denoise strength, 8-bit scale (plugin default 2.0).
    pub sigma: f64,
    /// Wiener floor, >= 1.0 (default 1.0 = maximum strength).
    pub beta: f64,
    /// Temporal mode: -1 sharpen only, 0 Kalman, 1 2D, 2..=5 3D (default 3).
    pub bt: i32,
    /// `planes`: which of Y/U/V to filter (default all).
    pub plane_y: bool,
    pub plane_u: bool,
    pub plane_v: bool,
    /// Block size, powers of two 16..=128 (default 32x32).
    pub bw: i32,
    pub bh: i32,
    /// Overlap, -1 = plugin default (bw/3).
    pub ow: i32,
    pub oh: i32,
    /// 0 half-cosine (default), 1 cubic, 2 raised-cosine.
    pub wintype: i32,
    /// Field-aware tiling for true interlaced sources.
    pub interlaced: bool,
    /// Grid compensation, 0..=1 (default 1.0).
    pub degrid: f64,
    /// Kalman motion trust, 1..=5 (default 2.0; only used with bt=0).
    pub kratio: f64,
    // Sharpen pass.
    pub sharpen: f64,
    pub scutoff: f64,
    pub svr: f64,
    pub smin: f64,
    pub smax: f64,
    // Dehalo pass.
    pub dehalo: f64,
    pub hr: f64,
    pub ht: f64,
    // Noise-pattern mode. AUTO (-1) on sigma2..4 means "same as sigma".
    pub pfactor: f64,
    pub pframe: i64,
    pub px: i32,
    pub py: i32,
    pub pcutoff: f64,
    pub sigma2: f64,
    pub sigma3: f64,
    pub sigma4: f64,
    // Untouched borders in pixels.
    pub crop_l: u32,
    pub crop_t: u32,
    pub crop_r: u32,
    pub crop_b: u32,
    // GPU selection.
    pub device_id: i32,
    /// -1 = auto-pick the best OpenCL device.
    pub platform_id: i32,
}

impl Default for DenoiseSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            sigma: 2.0,
            beta: 1.0,
            bt: 3,
            plane_y: true,
            plane_u: true,
            plane_v: true,
            bw: 32,
            bh: 32,
            ow: -1,
            oh: -1,
            wintype: 0,
            interlaced: false,
            degrid: 1.0,
            kratio: 2.0,
            sharpen: 0.0,
            scutoff: 0.3,
            svr: 1.0,
            smin: 4.0,
            smax: 20.0,
            dehalo: 0.0,
            hr: 2.0,
            ht: 50.0,
            pfactor: 0.0,
            pframe: 0,
            px: 0,
            py: 0,
            pcutoff: 0.1,
            sigma2: AUTO,
            sigma3: AUTO,
            sigma4: AUTO,
            crop_l: 0,
            crop_t: 0,
            crop_r: 0,
            crop_b: 0,
            device_id: 0,
            platform_id: -1,
        }
    }
}

impl DenoiseSettings {
    /// The exact `clip = core.fft3dneocl.FFT3D(...)` line the encode's
    /// `.vpy` gets from these settings, `""` when the filter is off (the
    /// single source of truth shared with `push_denoise`). The Denoise
    /// page's "Your settings" picture renders with this line, so what it
    /// shows is byte-for-byte what a real encode would apply.
    pub fn vpy_filter_line(&self) -> String {
        if !self.enabled {
            return String::new();
        }
        let args = self.vpy_args();
        if args.is_empty() {
            "clip = core.fft3dneocl.FFT3D(clip)".to_string()
        } else {
            format!("clip = core.fft3dneocl.FFT3D(clip, {args})")
        }
    }

    /// Keyword arguments for the FFT3D call. Only non-default values are
    /// emitted, so the generated script stays readable and future plugin
    /// default changes do not silently alter old profiles.
    fn vpy_args(&self) -> String {
        let mut a: Vec<String> = Vec::new();
        if (self.sigma - 2.0).abs() > f64::EPSILON {
            a.push(format!("sigma={}", fmt_f(self.sigma)));
        }
        if (self.beta - 1.0).abs() > f64::EPSILON {
            a.push(format!("beta={}", fmt_f(self.beta)));
        }
        if self.bt != 3 {
            a.push(format!("bt={}", self.bt));
        }
        let planes = [(self.plane_y, 0), (self.plane_u, 1), (self.plane_v, 2)]
            .into_iter()
            .filter(|(on, _)| *on)
            .map(|(_, i)| i.to_string())
            .collect::<Vec<_>>();
        if planes.len() != 3 {
            a.push(format!("planes=[{}]", planes.join(", ")));
        }
        if self.bw != 32 {
            a.push(format!("bw={}", self.bw));
        }
        if self.bh != 32 {
            a.push(format!("bh={}", self.bh));
        }
        if self.ow >= 0 {
            a.push(format!("ow={}", self.ow));
        }
        if self.oh >= 0 {
            a.push(format!("oh={}", self.oh));
        }
        if self.wintype != 0 {
            a.push(format!("wintype={}", self.wintype));
        }
        if self.interlaced {
            a.push("interlaced=1".to_string());
        }
        if (self.degrid - 1.0).abs() > f64::EPSILON {
            a.push(format!("degrid={}", fmt_f(self.degrid)));
        }
        if self.bt == 0 && (self.kratio - 2.0).abs() > f64::EPSILON {
            a.push(format!("kratio={}", fmt_f(self.kratio)));
        }
        if self.sharpen > 0.0 {
            a.push(format!("sharpen={}", fmt_f(self.sharpen)));
            if (self.scutoff - 0.3).abs() > f64::EPSILON {
                a.push(format!("scutoff={}", fmt_f(self.scutoff)));
            }
            if (self.svr - 1.0).abs() > f64::EPSILON {
                a.push(format!("svr={}", fmt_f(self.svr)));
            }
            if (self.smin - 4.0).abs() > f64::EPSILON {
                a.push(format!("smin={}", fmt_f(self.smin)));
            }
            if (self.smax - 20.0).abs() > f64::EPSILON {
                a.push(format!("smax={}", fmt_f(self.smax)));
            }
        }
        if self.dehalo > 0.0 {
            a.push(format!("dehalo={}", fmt_f(self.dehalo)));
            if (self.hr - 2.0).abs() > f64::EPSILON {
                a.push(format!("hr={}", fmt_f(self.hr)));
            }
            if (self.ht - 50.0).abs() > f64::EPSILON {
                a.push(format!("ht={}", fmt_f(self.ht)));
            }
        }
        for (name, value) in [
            ("sigma2", self.sigma2),
            ("sigma3", self.sigma3),
            ("sigma4", self.sigma4),
        ] {
            if value > 0.0 && (value - self.sigma).abs() > f64::EPSILON {
                a.push(format!("{name}={}", fmt_f(value)));
            }
        }
        if self.pfactor > 0.0 {
            a.push(format!("pfactor={}", fmt_f(self.pfactor)));
            if self.pframe > 0 {
                a.push(format!("pframe={}", self.pframe));
            }
            if self.px > 0 {
                a.push(format!("px={}", self.px));
            }
            if self.py > 0 {
                a.push(format!("py={}", self.py));
            }
            if (self.pcutoff - 0.1).abs() > f64::EPSILON {
                a.push(format!("pcutoff={}", fmt_f(self.pcutoff)));
            }
        }
        for (name, value) in [
            ("l", self.crop_l),
            ("t", self.crop_t),
            ("r", self.crop_r),
            ("b", self.crop_b),
        ] {
            if value > 0 {
                a.push(format!("{name}={value}"));
            }
        }
        if self.device_id != 0 {
            a.push(format!("device_id={}", self.device_id));
        }
        if self.platform_id >= 0 {
            a.push(format!("platform_id={}", self.platform_id));
        }
        a.join(", ")
    }
}

/// VapourSynth built-in resizers (zimg). Enum name == filter attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ResizeKernel {
    Spline16,
    /// StaxRip's default downscaler.
    #[default]
    Spline36,
    Spline64,
    Lanczos,
    Bicubic,
    Bilinear,
    Point,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ResizeSettings {
    pub enabled: bool,
    /// Target width when enabled (height is derived when `keep_aspect`).
    pub width: u32,
    /// Ignored when `keep_aspect` is set.
    pub height: u32,
    pub kernel: ResizeKernel,
    /// Derive the height from the source display aspect ratio.
    pub keep_aspect: bool,
}

impl Default for ResizeSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            width: 1920,
            height: 1080,
            kernel: ResizeKernel::default(),
            keep_aspect: true,
        }
    }
}

/// Which comes first: denoise or resize. Denoising after the resize is
/// much faster (fewer pixels) and usually good enough; denoising at full
/// resolution keeps more information for the filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FilterOrder {
    #[default]
    DenoiseFirst,
    ResizeFirst,
}

/// The whole filter pipeline (persisted inside `EncodeSettings`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FilterSettings {
    /// Black-bar crop. When nothing else in the pipeline is active the
    /// crop runs encoder-native (`--crop`) instead of through VapourSynth.
    pub crop: crate::crop::CropSettings,
    pub denoise: DenoiseSettings,
    pub resize: ResizeSettings,
    pub order: FilterOrder,
}

impl FilterSettings {
    /// True when at least one VapourSynth filter would run (=> use the
    /// VapourSynth pipe). A crop alone does not force the pipe - unless
    /// the encoder cannot crop the source itself (raw `.y4m` and the
    /// like, see `crate::crop::encoder_supports_native_crop`).
    pub fn active(&self) -> bool {
        self.denoise.enabled || self.resize.enabled
    }

    /// Whether this encode must be piped through VapourSynth.
    pub fn needs_pipe(&self, source: &Path) -> bool {
        self.active()
            || (self.crop.is_active() && !crate::crop::encoder_supports_native_crop(source))
    }

    /// Frame size after the crop (unchanged when disabled/invalid).
    pub(crate) fn post_crop_size(&self, src_width: u32, src_height: u32) -> (u32, u32) {
        self.crop
            .apply(src_width, src_height)
            .map(|(w, h, _, _)| (w, h))
            .unwrap_or((src_width, src_height))
    }

    /// Final frame size after the whole pipeline (info card + previews).
    pub fn output_size(&self, src_width: u32, src_height: u32) -> (u32, u32) {
        let (w, h) = self.post_crop_size(src_width, src_height);
        self.resize_target(w, h)
    }

    /// Final resize target: keeps the source aspect (even dimensions) when
    /// requested, otherwise uses the user values verbatim.
    pub(crate) fn resize_target(&self, src_width: u32, src_height: u32) -> (u32, u32) {
        let r = &self.resize;
        if !r.enabled {
            return (src_width, src_height);
        }
        if r.keep_aspect && src_width > 0 && src_height > 0 {
            let height = (r.width as f64 * src_height as f64 / src_width as f64).round() as u32;
            let height = if height % 2 == 1 { height - 1 } else { height };
            (r.width.max(2), height.max(2))
        } else {
            (r.width.max(2), r.height.max(2))
        }
    }

    /// The frame size the GPU denoiser actually receives: the cropped
    /// frame with `DenoiseFirst`, the resize target with `ResizeFirst`.
    /// This drives FFT3dNeoCL's cost: its buffers and its time scale
    /// with these pixels (measured 2026-12-07: 25.7 ms/frame at
    /// 3840x1600 vs 2.8 ms at 1920x800, ~2.1 GiB of device buffers for
    /// the 4K case - `docs/fft3d-performance.md`).
    pub fn denoise_resolution(&self, src_width: u32, src_height: u32) -> (u32, u32) {
        match self.order {
            FilterOrder::DenoiseFirst => self.post_crop_size(src_width, src_height),
            FilterOrder::ResizeFirst => self.output_size(src_width, src_height),
        }
    }
}

/// Where the app keeps the LSMAS index of `source` inside its own index
/// cache: `lwi-<hash>.lwi`, the hash covering the lowercased source path,
/// the file's current size and mtime. LSMAS reuses an existing index
/// without checking the file behind it (measured with the bundled R82 +
/// vapoursynth-lsmas 2026-12-11: replacing the video left the old index
/// loading silently), so the stamp is part of the name - a changed source
/// gets a fresh index, and the stale one waits in the cache for the Tools
/// page clear (nothing is ever auto-deleted, `CacheKind::Index`). This
/// also keeps the user's video folders clean: LSMAS' default is a `.lwi`
/// right next to the movie, invisible to the app and never removed.
pub fn lsmas_cached_index_path(
    index_dir: &std::path::Path,
    source: &std::path::Path,
    size: u64,
    mtime_secs: u64,
) -> std::path::PathBuf {
    let key = format!(
        "{}|{size}|{mtime_secs}",
        source.display().to_string().to_lowercase()
    );
    index_dir.join(format!("lwi-{}.lwi", crate::caches::hash_hex(&key)))
}

/// Deletes every index in the cache folder, returning how many went. The
/// Tools page owns the click; nothing calls this automatically. A stale
/// `.lwi` next to a video (the pre-cache default, or another app's) is
/// never touched - this only clears the app's own folder.
pub fn clear_index_cache(index_dir: &Path) -> std::io::Result<usize> {
    let mut removed = 0;
    for entry in std::fs::read_dir(index_dir)? {
        let path = entry?.path();
        if path.is_file() && path.extension().is_some_and(|e| e == "lwi") {
            std::fs::remove_file(&path)?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// Percent (0-100) from one LSMAS index-build progress line, None for
/// anything else. Measured format (VapourSynth R82 + vapoursynth-lsmas,
/// redirected stderr, segments separated by a bare `\r`):
/// `Creating lwi index file 1%` ... `Creating lwi index file 100%` -
/// one line per percent, so the indexing bar can be real while the
/// `.lwi` is built (a warm index prints nothing: no line, no progress).
pub fn lsmas_index_percent(line: &str) -> Option<u8> {
    let rest = line.trim().strip_prefix("Creating lwi index file")?;
    let num = rest.trim().strip_suffix('%')?.trim();
    num.parse().ok().filter(|p: &u8| *p <= 100)
}

/// Formats floats the way the plugin manual writes them (1 -> 1.0), with
/// slider last-bit noise trimmed: dragging to 0.3 stores
/// 0.30000000000000004, which would land verbatim in the `.vpy` - we round
/// to six decimals (faithful at the denoise-parameter scale) and drop the
/// trailing zeros. Values outside the fixed-friendly range keep Rust's
/// shortest representation.
fn fmt_f(value: f64) -> String {
    if !value.is_finite() || !(1e-4..1e12).contains(&value.abs()) {
        return value.to_string();
    }
    if value.fract() == 0.0 {
        return format!("{value:.1}");
    }
    let mut s = format!("{value:.6}");
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    if s == "-0" {
        return "0".to_string();
    }
    s
}

/// Python string literal for a Windows path.
fn py_path(path: &Path) -> String {
    let text = path.display().to_string();
    if !text.contains('\'') && !text.ends_with('\\') {
        format!("r'{text}'")
    } else {
        // Escape backslashes and quotes for a plain literal.
        let escaped = text.replace('\\', "\\\\").replace('\'', "\\'");
        format!("'{escaped}'")
    }
}

/// The `LWLibavSource` reader line. `index` pins the `.lwi` into the app's
/// index cache (`lsmas_cached_index_path`); without it LSMAS writes next to
/// the source, where a replaced file is silently re-read with the stale
/// index (measured 2026-12-11).
fn lsmas_source_line(var: &str, source: &Path, index: Option<&Path>) -> String {
    let mut line = format!(
        "{var} = core.lsmas.LWLibavSource(source={}",
        py_path(source)
    );
    match index {
        Some(idx) => line.push_str(&format!(", cachefile={})", py_path(idx))),
        None => line.push(')'),
    }
    line
}

/// Renders a complete `.vpy` script. `src_width`/`src_height` come from the
/// ffprobe info card and are used for the aspect-ratio-preserving resize.
/// `source_index` is the app-managed `.lwi` location (see
/// `lsmas_cached_index_path`); `None` falls back to LSMAS' own naming.
pub fn render_vpy(
    source: &Path,
    source_index: Option<&Path>,
    settings: &FilterSettings,
    src_width: u32,
    src_height: u32,
) -> String {
    let mut lines: Vec<String> = vec![
        "# Generated by EssenCoder - do not edit, it is rewritten on every run.".to_string(),
        "import vapoursynth as vs".to_string(),
        String::new(),
        "core = vs.core".to_string(),
        lsmas_source_line("clip", source, source_index),
    ];
    // The crop always runs first: denoise, resize and the Auto-Boost
    // metrics then all see the same cropped frame as the final encode.
    push_crop(settings, &mut lines);
    match settings.order {
        FilterOrder::DenoiseFirst => {
            push_denoise(settings, &mut lines);
            push_resize(settings, src_width, src_height, &mut lines);
        }
        FilterOrder::ResizeFirst => {
            push_resize(settings, src_width, src_height, &mut lines);
            push_denoise(settings, &mut lines);
        }
    }
    lines.push("clip.set_output()".to_string());
    lines.push(String::new());
    lines.join("\n")
}

/// Grain-table analysis `.vpy`: the encode's geometry (crop + resize) but
/// **never the denoiser**. `SvtFgEssential` estimates the film grain to
/// re-synthesize it, so it must see the frames *before* denoising -
/// measuring after FFT3D estimates what the denoiser left behind and puts
/// the GPU to work for nothing (measured on a 1080p sample 2026-12-07:
/// 31.6 fps with FFT3D in the chain vs 124 fps without). Geometry is kept
/// because grain amplitude scales with the coded resolution.
pub fn render_grain_vpy(
    source: &Path,
    source_index: Option<&Path>,
    settings: &FilterSettings,
    src_width: u32,
    src_height: u32,
) -> String {
    let mut lines: Vec<String> = vec![
        "# Generated by EssenCoder (grain-table analysis) - do not edit.".to_string(),
        "import vapoursynth as vs".to_string(),
        String::new(),
        "core = vs.core".to_string(),
        lsmas_source_line("clip", source, source_index),
    ];
    push_crop(settings, &mut lines);
    push_resize(settings, src_width, src_height, &mut lines);
    lines.push("clip.set_output()".to_string());
    lines.push(String::new());
    lines.join("\n")
}

/// `.vpy` feeding the **scene-cut detector** (`SvtScdEssential` via a y4m
/// pipe): the source with **no filter at all** - the detector only needs
/// the frame order and content boundaries, and the point of the pipe is
/// that the frames come from the same decoder as the grain feed and the
/// encode itself (LSMAS + the shared `.lwi`). Measured 2026-12-19 over
/// five real titles (`Test-samples/bench/scd-pipe-probe.md`): the cut
/// list is identical to the tool's own FFMS2 file input on every clean
/// file, and on the one damaged stream (broken GOP references, where the
/// two decoders disagree) the LSMAS list is the one that matches the
/// frames the encoder actually receives - the file-mode list is 4 frames
/// ahead there. FFMS2 file mode also rebuilds its index from scratch on
/// every run and decodes the movie twice; this route decodes once.
pub fn render_scd_vpy(source: &Path, source_index: Option<&Path>) -> String {
    let lines: Vec<String> = vec![
        "# Generated by EssenCoder (scene-cut detection) - do not edit.".to_string(),
        "import vapoursynth as vs".to_string(),
        String::new(),
        "core = vs.core".to_string(),
        lsmas_source_line("clip", source, source_index),
        "clip.set_output()".to_string(),
        String::new(),
    ];
    lines.join("\n")
}

/// `.vpy` for the Auto-Boost metrics stage (Phase 4): compares the
/// (filtered) source against the fast-pass encode frame by frame with
/// **XPSNR** (vs-zip, the only metric upstream v2.1 keeps), on every
/// `step`-th frame. The reference uses the exact same filter chain as the
/// encode, so the clips line up.
#[allow(clippy::too_many_arguments)]
pub fn render_boost_vpy(
    source: &Path,
    fastpass: &Path,
    source_index: Option<&Path>,
    settings: &FilterSettings,
    src_width: u32,
    src_height: u32,
    step: u64,
    budget: crate::boost::WorkerBudget,
) -> String {
    let threads = budget.threads;
    let cache_mib = budget.cache_mib;
    // XPSNR only evaluates the temporal blend when asked (upstream passes
    // temporal=False).
    let metric_call = format!("core.vszip.XPSNR(clip[::{step}], rec[::{step}], temporal=False)");
    let mut lines: Vec<String> = vec![
        "# Generated by EssenCoder (Auto-Boost metrics) - do not edit.".to_string(),
        "import vapoursynth as vs".to_string(),
        String::new(),
        "core = vs.core".to_string(),
        // vspipe defaults to one scheduler thread per core; each thread
        // pins frames in RAM, so when scoring runs as several processes
        // each one gets its share of threads and a cache sized from the
        // remaining RAM (see boost::scoring_worker_budget).
        format!("core.num_threads = {threads}"),
        format!("core.max_cache_size = {cache_mib}"),
        lsmas_source_line("clip", source, source_index),
    ];
    // The crop always runs first: denoise, resize and the Auto-Boost
    // metrics then all see the same cropped frame as the final encode.
    push_crop(settings, &mut lines);
    match settings.order {
        FilterOrder::DenoiseFirst => {
            push_denoise(settings, &mut lines);
            push_resize(settings, src_width, src_height, &mut lines);
        }
        FilterOrder::ResizeFirst => {
            push_resize(settings, src_width, src_height, &mut lines);
            push_denoise(settings, &mut lines);
        }
    }
    lines.extend([
        format!(
            "rec = core.lsmas.LWLibavSource(source={})",
            py_path(fastpass)
        ),
        // The encode can differ in bit depth from the source; the metric
        // requires both clips to share one format.
        "if clip.format != rec.format:".to_string(),
        "    clip = clip.resize.Bilinear(format=rec.format)".to_string(),
        format!("{metric_call}.set_output()"),
        String::new(),
    ]);
    lines.join("\n")
}

fn push_crop(settings: &FilterSettings, lines: &mut Vec<String>) {
    let crop = settings.crop;
    if !crop.is_active() {
        return;
    }
    lines.push(format!(
        "clip = core.std.Crop(clip, left={}, top={}, right={}, bottom={})",
        crop.left, crop.top, crop.right, crop.bottom
    ));
}

fn push_denoise(settings: &FilterSettings, lines: &mut Vec<String>) {
    let line = settings.denoise.vpy_filter_line();
    if !line.is_empty() {
        lines.push(line);
    }
}

fn push_resize(
    settings: &FilterSettings,
    src_width: u32,
    src_height: u32,
    lines: &mut Vec<String>,
) {
    if !settings.resize.enabled {
        return;
    }
    // Aspect and target are derived from the *cropped* frame.
    let (cw, ch) = settings.post_crop_size(src_width, src_height);
    let (w, h) = settings.resize_target(cw, ch);
    lines.push(format!(
        "clip = core.resize.{}(clip, width={w}, height={h})",
        kernel_name(settings.resize.kernel)
    ));
}

fn kernel_name(kernel: ResizeKernel) -> &'static str {
    match kernel {
        ResizeKernel::Spline16 => "Spline16",
        ResizeKernel::Spline36 => "Spline36",
        ResizeKernel::Spline64 => "Spline64",
        ResizeKernel::Lanczos => "Lanczos",
        ResizeKernel::Bicubic => "Bicubic",
        ResizeKernel::Bilinear => "Bilinear",
        ResizeKernel::Point => "Point",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crop_on_a_raw_source_needs_the_pipe_too() {
        let mut f = FilterSettings::default();
        assert!(!f.needs_pipe(Path::new(r"C:\v\movie.mkv")));
        f.crop.bottom = 16;
        // A crop alone is still encoder-native on a container ...
        assert!(!f.needs_pipe(Path::new(r"C:\v\movie.mkv")));
        // ... but a raw .y4m has to go through std.Crop.
        assert!(f.needs_pipe(Path::new(r"C:\v\movie.y4m")));
        f.crop = Default::default();
        f.resize.enabled = true;
        assert!(f.needs_pipe(Path::new(r"C:\v\movie.mkv")));
    }

    fn source() -> std::path::PathBuf {
        Path::new(r"C:\video\Sample.mkv").to_path_buf()
    }

    #[test]
    fn plain_source_only() {
        let s = FilterSettings::default();
        assert!(!s.active());
        let vpy = render_vpy(&source(), None, &s, 3840, 2160);
        assert!(
            vpy.contains("clip = core.lsmas.LWLibavSource(source=r'C:\\video\\Sample.mkv')"),
            "{vpy}"
        );
        assert!(!vpy.contains("FFT3D"));
        assert!(!vpy.contains("resize"));
        assert!(vpy.contains("clip.set_output()"));
    }

    #[test]
    fn the_index_cache_name_follows_the_source_and_its_stamp() {
        // The name drives the "first run" label and cache reuse: same file
        // -> same name, any change of the file -> a different name, so LSMAS
        // (which never checks the source behind an index itself) can only
        // ever read an index made for the exact current file.
        let dir = std::path::Path::new(r"C:\app\data\lsmasindex");
        let same = std::path::Path::new(r"C:\video\Sample.mkv");
        let p = lsmas_cached_index_path(dir, same, 1000, 500);
        let again =
            lsmas_cached_index_path(dir, std::path::Path::new(r"c:\VIDEO\Sample.mkv"), 1000, 500);
        assert_eq!(p, again, "case-insensitive Windows paths share one index");
        assert!(p.starts_with(dir), "{p:?}");
        assert!(p.to_string_lossy().ends_with(".lwi"), "{p:?}");
        assert_ne!(
            p,
            lsmas_cached_index_path(dir, same, 1001, 500),
            "size change"
        );
        assert_ne!(
            p,
            lsmas_cached_index_path(dir, same, 1000, 501),
            "mtime change"
        );
        assert_ne!(
            p,
            lsmas_cached_index_path(dir, std::path::Path::new(r"C:\video\Other.mkv"), 1000, 500),
            "other file"
        );
    }

    #[test]
    fn an_index_path_lands_in_the_script_as_cachefile() {
        let s = FilterSettings::default();
        let vpy = render_vpy(
            &source(),
            Some(std::path::Path::new(r"C:\app\data\lsmasindex\lwi-abc.lwi")),
            &s,
            1920,
            1080,
        );
        assert!(
            vpy.contains(
                "clip = core.lsmas.LWLibavSource(source=r'C:\\video\\Sample.mkv', cachefile=r'C:\\app\\data\\lsmasindex\\lwi-abc.lwi')"
            ),
            "{vpy}"
        );
        // The fast-pass reference of a metrics script keeps LSMAS' own
        // naming: that index lives and dies with the job's temp folder.
        let b = render_boost_vpy(
            &source(),
            Path::new(r"C:\tmp\fastpass.ivf"),
            None,
            &s,
            1920,
            1080,
            3,
            crate::boost::WorkerBudget {
                threads: 16,
                cache_mib: 2048,
            },
        );
        assert!(
            b.contains("rec = core.lsmas.LWLibavSource(source=r'C:\\tmp\\fastpass.ivf')"),
            "{b}"
        );
        assert!(!b.contains("cachefile"), "{b}");
    }

    #[test]
    fn lsmas_index_percent_reads_the_measured_lines() {
        // Captured verbatim from a redirected `vspipe --info` (R82): one
        // line per percent, 1 %..100 %.
        assert_eq!(lsmas_index_percent("Creating lwi index file 1%"), Some(1));
        assert_eq!(lsmas_index_percent("Creating lwi index file 37%"), Some(37));
        assert_eq!(
            lsmas_index_percent("Creating lwi index file 100%"),
            Some(100)
        );
        // Anything else is not a progress line (a warm index prints no
        // such line at all, and errors must not fake a percent).
        assert_eq!(lsmas_index_percent("Creating lwi index file"), None);
        assert_eq!(lsmas_index_percent("Creating lwi index file 3.7%"), None);
        assert_eq!(lsmas_index_percent("Creating lwi index file 101%"), None);
        assert_eq!(lsmas_index_percent("vspipe: could not open input"), None);
        assert_eq!(lsmas_index_percent(""), None);
    }

    #[test]
    fn defaults_emit_no_arguments() {
        let mut s = FilterSettings::default();
        s.denoise.enabled = true;
        let vpy = render_vpy(&source(), None, &s, 3840, 2160);
        assert!(vpy.contains("clip = core.fft3dneocl.FFT3D(clip)"), "{vpy}");
    }

    #[test]
    fn fft3d_line_is_one_source_for_encode_and_picture() {
        // The "Your settings" picture on the Denoise page renders with
        // `vpy_filter_line()`; the encode writes its line through
        // `push_denoise`. Both must produce THE SAME string, or the
        // picture would lie about what the encode applies.
        let mut s = FilterSettings::default();
        s.denoise.enabled = true;
        s.denoise.sigma = 2.5;
        s.denoise.plane_u = false;
        s.denoise.plane_v = false;
        let line = s.denoise.vpy_filter_line();
        assert!(line.contains("sigma=2.5"), "{line}");
        assert!(line.contains("planes=[0]"), "{line}");
        assert!(render_vpy(&source(), None, &s, 3840, 2160).contains(&line));
        // Off = no line at all (the picture then is the raw film, and the
        // encode really runs no filter).
        s.denoise.enabled = false;
        assert_eq!(s.denoise.vpy_filter_line(), "");
        assert!(
            !render_vpy(&source(), None, &s, 3840, 2160).contains("FFT3D"),
            "disabled denoise must emit no filter line"
        );
    }

    #[test]
    fn crop_is_the_first_filter() {
        let mut s = FilterSettings {
            crop: crate::crop::CropSettings {
                left: 0,
                top: 140,
                right: 0,
                bottom: 140,
            },
            ..Default::default()
        };
        s.denoise.enabled = true;
        let vpy = render_vpy(&source(), None, &s, 1920, 1080);
        let crop_at = vpy
            .find("core.std.Crop(clip, left=0, top=140, right=0, bottom=140)")
            .unwrap();
        let fft_at = vpy.find("FFT3D").unwrap();
        assert!(crop_at < fft_at, "Crop must run before denoise:\n{vpy}");
    }

    #[test]
    fn resize_uses_post_crop_dimensions() {
        let mut s = FilterSettings {
            crop: crate::crop::CropSettings {
                top: 140,
                bottom: 140,
                ..Default::default()
            },
            ..Default::default()
        };
        s.resize.enabled = true;
        s.resize.width = 1280;
        s.resize.keep_aspect = true;
        // 1920x1080 -> crop to 1920x800 -> aspect keeps 1280x532 (even).
        let vpy = render_vpy(&source(), None, &s, 1920, 1080);
        assert!(vpy.contains("width=1280, height=532"), "{vpy}");
        assert_eq!(s.output_size(1920, 1080), (1280, 532));
        // Without resize the output is just the cropped frame.
        s.resize.enabled = false;
        assert_eq!(s.output_size(1920, 1080), (1920, 800));
    }

    #[test]
    fn boost_vpy_crops_the_reference() {
        let s = FilterSettings {
            crop: crate::crop::CropSettings {
                left: 8,
                right: 8,
                ..Default::default()
            },
            ..Default::default()
        };
        let vpy = render_boost_vpy(
            &source(),
            Path::new(r"C:\tmp\fastpass.ivf"),
            None,
            &s,
            1920,
            1080,
            3,
            crate::boost::WorkerBudget {
                threads: 16,
                cache_mib: 2048,
            },
        );
        assert!(
            vpy.contains("core.std.Crop(clip, left=8, top=0, right=8, bottom=0)"),
            "{vpy}"
        );
        // The crop must come before the metric reference loads the fast pass.
        assert!(vpy.find("std.Crop").unwrap() < vpy.find("rec = ").unwrap());
    }

    #[test]
    fn custom_denoise_all_params() {
        let mut s = FilterSettings::default();
        s.denoise.enabled = true;
        s.denoise.sigma = 3.0;
        s.denoise.bt = 4;
        s.denoise.plane_u = false;
        s.denoise.plane_v = false;
        s.denoise.bw = 64;
        s.denoise.ow = 16;
        s.denoise.sharpen = 1.5;
        s.denoise.sigma2 = 3.5;
        s.denoise.sigma3 = 2.0;
        s.denoise.device_id = 1;
        s.denoise.crop_l = 8;
        let vpy = render_vpy(&source(), None, &s, 3840, 2160);
        assert!(vpy.contains(
            "FFT3D(clip, sigma=3.0, bt=4, planes=[0], bw=64, ow=16, sharpen=1.5, sigma2=3.5, sigma3=2.0, l=8, device_id=1)"
        ), "{vpy}");
    }

    #[test]
    fn float_formatting_is_clean() {
        // Slider arithmetic stores last-bit noise; the emitted text is clean.
        assert_eq!(fmt_f(0.30000000000000004), "0.3");
        assert_eq!(fmt_f(0.1 + 0.2), "0.3");
        assert_eq!(fmt_f(1.5), "1.5");
        assert_eq!(fmt_f(2.005), "2.005");
        assert_eq!(fmt_f(0.123456789), "0.123457");
        // Whole values keep the one-decimal manual style.
        assert_eq!(fmt_f(3.0), "3.0");
        assert_eq!(fmt_f(-1.0), "-1.0");
        // Out of the fixed range: shortest repr, never "0".
        assert_eq!(fmt_f(1e-6), "0.000001");
    }

    #[test]
    fn vpy_args_trims_slider_noise() {
        let s = DenoiseSettings {
            enabled: true,
            sharpen: 0.30000000000000004,
            ..Default::default()
        };
        let args = s.vpy_args();
        assert!(args.contains("sharpen=0.3"), "{args}");
        assert!(!args.contains("0.30000000000000004"), "{args}");
    }

    #[test]
    fn resize_keeps_aspect_even() {
        let mut s = FilterSettings::default();
        s.resize.enabled = true;
        s.resize.width = 1920;
        // 4K 16:9 -> exactly 1080.
        assert_eq!(s.resize_target(3840, 2160), (1920, 1080));
        // Odd aspect -> even height (3840:1608 -> 1920:804).
        assert_eq!(s.resize_target(3840, 1608), (1920, 804));
        // Odd computed height is rounded down to even.
        assert_eq!(s.resize_target(3000, 1001), (1920, 640));
    }

    #[test]
    fn resize_fixed_when_aspect_off() {
        let mut s = FilterSettings::default();
        s.resize.enabled = true;
        s.resize.keep_aspect = false;
        s.resize.width = 1280;
        s.resize.height = 960;
        let vpy = render_vpy(&source(), None, &s, 3840, 2160);
        assert!(
            vpy.contains("core.resize.Spline36(clip, width=1280, height=960)"),
            "{vpy}"
        );
    }

    #[test]
    fn order_switch_changes_script() {
        let mut s = FilterSettings::default();
        s.denoise.enabled = true;
        s.resize.enabled = true;
        s.order = FilterOrder::ResizeFirst;
        let vpy = render_vpy(&source(), None, &s, 3840, 2160);
        let den = vpy.find("FFT3D").unwrap();
        let res = vpy.find("resize").unwrap();
        assert!(res < den, "{vpy}");
        s.order = FilterOrder::DenoiseFirst;
        let vpy = render_vpy(&source(), None, &s, 3840, 2160);
        assert!(vpy.find("FFT3D").unwrap() < vpy.find("resize").unwrap());
    }

    #[test]
    fn path_with_quote_is_escaped() {
        let s = FilterSettings::default();
        let vpy = render_vpy(Path::new(r"C:\it's\Sample.mkv"), None, &s, 1920, 1080);
        assert!(
            vpy.contains(r#"clip = core.lsmas.LWLibavSource(source='C:\\it\'s\\Sample.mkv')"#),
            "{vpy}"
        );
    }

    #[test]
    fn active_flag_covers_both_filters() {
        let mut s = FilterSettings::default();
        assert!(!s.active());
        s.resize.enabled = true;
        assert!(s.active());
    }

    #[test]
    fn boost_vpy_xpsnr_plain_source() {
        let s = FilterSettings::default();
        let fastpass = Path::new(r"C:\video\Sample.abtemp\fastpass.ivf");
        let vpy = render_boost_vpy(
            &source(),
            fastpass,
            None,
            &s,
            1920,
            1080,
            3,
            crate::boost::WorkerBudget {
                threads: 16,
                cache_mib: 2048,
            },
        );
        assert!(
            vpy.contains(
                "rec = core.lsmas.LWLibavSource(source=r'C:\\video\\Sample.abtemp\\fastpass.ivf')"
            ),
            "{vpy}"
        );
        assert!(vpy.contains("if clip.format != rec.format:"), "{vpy}");
        assert!(
            vpy.contains("core.vszip.XPSNR(clip[::3], rec[::3], temporal=False).set_output()"),
            "{vpy}"
        );
        assert!(!vpy.contains("FFT3D"));
    }

    #[test]
    fn boost_vpy_includes_the_filters() {
        let mut s = FilterSettings::default();
        s.denoise.enabled = true;
        let vpy = render_boost_vpy(
            &source(),
            Path::new(r"C:\tmp\f.ivf"),
            None,
            &s,
            1920,
            1080,
            3,
            crate::boost::WorkerBudget {
                threads: 8,
                cache_mib: 1024,
            },
        );
        assert!(vpy.contains("clip = core.fft3dneocl.FFT3D(clip)"), "{vpy}");
        assert!(
            vpy.contains("core.vszip.XPSNR(clip[::3], rec[::3], temporal=False).set_output()"),
            "{vpy}"
        );
    }

    #[test]
    fn denoise_resolution_follows_the_order() {
        // The VRAM/speed sizing needs the resolution the GPU denoiser
        // receives: cropped frame first, resize target when resizing
        // first.
        let mut s = FilterSettings::default();
        s.crop.top = 280;
        s.crop.bottom = 280;
        s.resize.enabled = true;
        s.resize.width = 1920;
        s.resize.keep_aspect = true;
        assert_eq!(s.denoise_resolution(3840, 2160), (3840, 1600));
        s.order = FilterOrder::ResizeFirst;
        assert_eq!(s.denoise_resolution(3840, 2160), (1920, 800));
    }

    #[test]
    fn grain_vpy_keeps_geometry_but_never_the_denoiser() {
        // The grain analysis must measure the film grain BEFORE FFT3D
        // removes it (and without spending GPU time on it).
        let mut s = FilterSettings::default();
        s.denoise.enabled = true;
        s.crop.left = 8;
        s.resize.enabled = true;
        s.resize.width = 1920;
        s.resize.height = 800;
        let vpy = render_grain_vpy(&source(), None, &s, 1920, 1360);
        assert!(
            vpy.contains("core.std.Crop(clip, left=8, top=0, right=0, bottom=0)"),
            "{vpy}"
        );
        assert!(vpy.contains("core.resize.Spline36"), "{vpy}");
        assert!(!vpy.contains("fft3dneocl"), "{vpy}");
        assert!(vpy.contains("clip.set_output()"), "{vpy}");
    }

    #[test]
    fn scd_vpy_is_the_raw_source_with_the_shared_index() {
        // The scene-cut detector sees the movie through the SAME decoder as
        // the grain feed and the encode: no filter of any kind, and the
        // `.lwi` pinned into the app's index cache.
        let vpy = render_scd_vpy(
            &source(),
            Some(Path::new(r"C:\app\data\lsmasindex\lwi-abc.lwi")),
        );
        assert!(
            vpy.contains(
                "clip = core.lsmas.LWLibavSource(source=r'C:\\video\\Sample.mkv', cachefile=r'C:\\app\\data\\lsmasindex\\lwi-abc.lwi')"
            ),
            "{vpy}"
        );
        assert!(!vpy.contains("std.Crop"), "{vpy}");
        assert!(!vpy.contains("resize"), "{vpy}");
        assert!(!vpy.contains("fft3dneocl"), "{vpy}");
        assert!(vpy.contains("clip.set_output()"), "{vpy}");
        // Without a cache location the script still renders (LSMAS' own
        // naming) - the fast-pass node has its own throwaway `.lwi`.
        let bare = render_scd_vpy(&source(), None);
        assert!(
            bare.contains("LWLibavSource(source=r'C:\\video\\Sample.mkv')"),
            "{bare}"
        );
    }

    #[test]
    fn boost_vpy_pins_the_worker_budget() {
        let s = FilterSettings::default();
        let vpy = render_boost_vpy(
            &source(),
            Path::new(r"C:\tmp\f.ivf"),
            None,
            &s,
            3840,
            2160,
            2,
            crate::boost::WorkerBudget {
                threads: 8,
                cache_mib: 1536,
            },
        );
        // Every scoring call is XPSNR (upstream v2.1 dropped SSIMULACRA2),
        // here on every 2nd frame.
        assert!(
            vpy.contains("core.vszip.XPSNR(clip[::2], rec[::2], temporal=False).set_output()"),
            "{vpy}"
        );
        // Both budget lines reflect the passed values (not the vspipe
        // per-core default that made multi-worker scoring thrash RAM).
        assert!(vpy.contains("core.num_threads = 8"), "{vpy}");
        assert!(vpy.contains("core.max_cache_size = 1536"), "{vpy}");
    }
}
