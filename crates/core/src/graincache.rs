//! Persistent cache of the film-grain TABLE pre-analyses (Auto mode).
//!
//! The Auto pre-analysis reads every frame of the source (scene cuts,
//! then the estimation: tens of minutes on a full movie), yet the table
//! it writes depends only on the source, the exact feed the tools saw
//! (the geometry: crop/resize of the analysed frames), the estimation
//! settings (multiplier, scene-cut list) and the two analysis tools.
//! Re-encoding the same movie with a new CRF or another profile must
//! therefore not pay for the analysis again.
//!
//! Files live in `data/graincache/` (portable, next to the exe): one
//! `.tbl` table plus one small JSON stamp per entry. An entry is valid
//! only while the source's size + mtime, the tools' size + mtime and
//! the caller's signature are unchanged - a cheap `stat`, never a tool
//! run. Cache files are **never** deleted automatically (they stay
//! useful across profiles and settings); the Tools page has a manual
//! clear button next to the metadata cache one.
//!
//! Only the Auto estimation is cached. Difference mode compares the
//! source against the fully filtered (denoised) video and takes an
//! extra external grainy reference: many more inputs to key on, and it
//! is rarely re-run - left uncached.
//!
//! The scene-cut pre-pass (`SvtScdEssential`, [`scenes_lookup`] /
//! [`scenes_store`]) is cached separately, under its own key: it depends
//! on nothing but the source, the detector binary, and how the frames
//! reach the detector - no geometry, no multiplier. A re-analysis forced
//! by a new multiplier therefore skips the detection pass entirely and
//! starts the estimation immediately.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::hdrcache::{fnv1a64, stamp_of, stamp_path};

/// One analysis tool's identity (a tool update must invalidate).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolStamp {
    pub path: PathBuf,
    pub size: u64,
    /// mtime as (secs, nanos) since the UNIX epoch (JSON-friendly).
    pub mtime: (u64, u32),
}

/// The stamp written next to each cached table: everything a lookup must
/// find unchanged to reuse the entry. Paths are stored verbatim (a
/// differently-typed path is a miss, never a wrong reuse).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// The source the table was analysed from.
    pub source: PathBuf,
    pub source_size: u64,
    pub source_mtime: (u64, u32),
    /// `SvtFgEssential` and (when present) `SvtScdEssential`.
    pub tools: Vec<ToolStamp>,
    /// Everything the table depends on beyond the files (the feed form,
    /// the multiplier, the scene-cut flag) - built by the caller through
    /// [`analysis_signature`].
    pub signature: String,
}

/// Hash of the geometry-only `.vpy` text fed to the analysis: the script
/// content carries the source path, the crop and the resize, so a change
/// there means a different table; the temp file's *location* never does.
pub fn feed_vpy_hash(script: &str) -> String {
    crate::caches::hash_hex(script)
}

/// The settings part of a cache key. `feed` describes HOW the tools got
/// their frames (`ffms2`, `ffmpeg:<crop>` or `vpy:<feed_vpy_hash>`); the
/// multiplier is normalised exactly like `fgtable::fg_auto_args` does
/// (absent means 1, the tool clamps 0..2), so equivalent settings share
/// one entry instead of splitting the cache.
pub fn analysis_signature(feed: &str, multiplier: f64, scene_cuts: bool) -> String {
    let mult = if (multiplier - 1.0).abs() > f64::EPSILON {
        multiplier.clamp(0.0, 2.0)
    } else {
        1.0
    };
    // v2 (v0.4.0): the scene-cut keyframe list is now handed to the
    // estimator on the piped path too (it used to be direct-input only), so
    // a table written without it is not served any more - one re-analysis
    // per film, and every entry from here on is the better estimate.
    format!("sig-v2;feed={feed};mult={mult};cuts={scene_cuts}")
}

/// Data file name: source + signature. A collision cannot serve a wrong
/// table - the stamp must match before a path is ever handed out.
fn data_name(source: &Path, signature: &str) -> String {
    let mut bytes = source.as_os_str().as_encoded_bytes().to_vec();
    bytes.push(0xff); // no path/signature splice can mimic another pair
    bytes.extend_from_slice(signature.as_bytes());
    format!("fgtable-{:016x}.tbl", fnv1a64(&bytes))
}

fn source_matches(e: &Entry, source: &Path) -> bool {
    let Ok((size, secs, nanos)) = stamp_of(source) else {
        return false; // the source vanished: the table is unusable anyway
    };
    e.source == source && e.source_size == size && e.source_mtime == (secs, nanos)
}

fn tools_match(e: &Entry, tools: &[&Path]) -> bool {
    e.tools.len() == tools.len()
        && e.tools.iter().zip(tools).all(|(st, path)| {
            let Ok((size, secs, nanos)) = stamp_of(path) else {
                return false; // a tool vanished or was replaced by the updater
            };
            st.path == *path && st.size == size && st.mtime == (secs, nanos)
        })
}

/// Returns the cached table when a still-valid entry exists for this
/// exact (source, tools, signature) triple; `None` otherwise (missing,
/// corrupt stamp, or anything in the stamp changed). Never runs a tool.
pub fn lookup(
    cache_dir: &Path,
    source: &Path,
    tools: &[&Path],
    signature: &str,
) -> Option<PathBuf> {
    let data = cache_dir.join(data_name(source, signature));
    let stamp = std::fs::read_to_string(stamp_path(&data)).ok()?;
    let entry: Entry = serde_json::from_str(&stamp).ok()?;
    if entry.signature != signature
        || !source_matches(&entry, source)
        || !tools_match(&entry, tools)
    {
        return None;
    }
    // The stamp can outlive the data file only through manual meddling;
    // check before handing the path out.
    data.is_file().then_some(data)
}

/// Copies a freshly analysed table into the cache and writes its stamp.
/// A failed copy or stamp leaves no half-entry the next run could trust
/// (the stamp is written last, and a data file without a stamp is never
/// served).
pub fn store(
    cache_dir: &Path,
    source: &Path,
    tools: &[&Path],
    signature: &str,
    produced: &Path,
) -> std::io::Result<PathBuf> {
    let (source_size, source_mtime) = {
        let (size, secs, nanos) = stamp_of(source)?;
        (size, (secs, nanos))
    };
    let tool_stamps = tools
        .iter()
        .map(|t| {
            let (size, secs, nanos) = stamp_of(t)?;
            Ok(ToolStamp {
                path: t.to_path_buf(),
                size,
                mtime: (secs, nanos),
            })
        })
        .collect::<std::io::Result<Vec<_>>>()?;
    std::fs::create_dir_all(cache_dir)?;
    let data = cache_dir.join(data_name(source, signature));
    // Copy to a name no lookup reads, then rename: a reader (or a crash)
    // never sees a half-written file under the real name.
    let tmp = cache_dir.join(format!(
        "{}.tmp-{}",
        data_name(source, signature),
        std::process::id()
    ));
    std::fs::copy(produced, &tmp)?;
    std::fs::rename(&tmp, &data)?;
    let entry = Entry {
        source: source.to_path_buf(),
        source_size,
        source_mtime,
        tools: tool_stamps,
        signature: signature.to_string(),
    };
    std::fs::write(
        stamp_path(&data),
        serde_json::to_vec_pretty(&entry).map_err(std::io::Error::other)?,
    )?;
    Ok(data)
}

/// Signature marker of a scene-cut list entry: those files depend on
/// the source, the detector and the **frame feed** only - never on the
/// feed geometry or the estimation settings (crop/resize/denoise preserve
/// the frame count and order, so the list stays aligned with the
/// analysed stream either way). `feed` is `"pipe"` (the y4m feed from
/// the app's LSMAS `.vpy`, the default since 2026-12-19) or `"file"`
/// (the detector's own FFMS2 reader, the fallback): on a stream with
/// damaged GOP references the two decoders disagree on frame placement
/// by a few frames (`Test-samples/bench/scd-pipe-probe.md`), so the two
/// lists must never be served for each other. v2 replaced the v1
/// file-only marker when the pipe became the primary feed.
const SCENES_SIG: &str = "scenes-v2";

/// The scene-cut stamp's full signature: mode marker + frame feed.
fn scenes_sig(feed: &str) -> String {
    format!("{SCENES_SIG};feed={feed}")
}

/// Data file name of a scene-cut list: source only (the stamp below
/// still validates everything before a path is handed out).
fn scenes_name(source: &Path) -> String {
    format!(
        "scenes-{:016x}.cfg",
        fnv1a64(source.as_os_str().as_encoded_bytes())
    )
}

/// Returns the cached scene-cut list when a still-valid entry exists
/// for this (source, detector, feed) triple; `None` otherwise. Never
/// runs a tool.
pub fn scenes_lookup(cache_dir: &Path, source: &Path, scd: &Path, feed: &str) -> Option<PathBuf> {
    let data = cache_dir.join(scenes_name(source));
    let stamp = std::fs::read_to_string(stamp_path(&data)).ok()?;
    let entry: Entry = serde_json::from_str(&stamp).ok()?;
    if entry.signature != scenes_sig(feed)
        || !source_matches(&entry, source)
        || !tools_match(&entry, &[scd])
    {
        return None;
    }
    data.is_file().then_some(data)
}

/// Copies a freshly detected scene-cut list into the cache and writes
/// its stamp (last, so a crash never leaves a trusted half-entry).
pub fn scenes_store(
    cache_dir: &Path,
    source: &Path,
    scd: &Path,
    produced: &Path,
    feed: &str,
) -> std::io::Result<PathBuf> {
    let (source_size, secs, nanos) = stamp_of(source)?;
    let (t_size, t_secs, t_nanos) = stamp_of(scd)?;
    std::fs::create_dir_all(cache_dir)?;
    let data = cache_dir.join(scenes_name(source));
    let tmp = cache_dir.join(format!(
        "{}.tmp-{}",
        scenes_name(source),
        std::process::id()
    ));
    std::fs::copy(produced, &tmp)?;
    std::fs::rename(&tmp, &data)?;
    let entry = Entry {
        source: source.to_path_buf(),
        source_size,
        source_mtime: (secs, nanos),
        tools: vec![ToolStamp {
            path: scd.to_path_buf(),
            size: t_size,
            mtime: (t_secs, t_nanos),
        }],
        signature: scenes_sig(feed),
    };
    std::fs::write(
        stamp_path(&data),
        serde_json::to_vec_pretty(&entry).map_err(std::io::Error::other)?,
    )?;
    Ok(data)
}

/// Deletes every cached table, scene-cut list and stamp. Returns the
/// number of analysis files removed. The folder itself stays (empty):
/// it is the app's own data folder, not user content.
pub fn clear(cache_dir: &Path) -> std::io::Result<usize> {
    let mut removed = 0;
    match std::fs::read_dir(cache_dir) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let path = entry.path();
                let ext = path
                    .extension()
                    .map(|s| s.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                if !path.is_file() || (ext != "tbl" && ext != "json" && ext != "cfg") {
                    continue;
                }
                if std::fs::remove_file(&path).is_ok() && (ext == "tbl" || ext == "cfg") {
                    removed += 1;
                }
            }
        }
        // No folder at all: nothing was ever cached, not an error.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unique temp folder per test (deleted when the test ends - test
    /// fixtures, not user files).
    struct TmpDir(PathBuf);
    impl TmpDir {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "essencoder-graincache-{name}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TmpDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write(path: &Path, bytes: &[u8]) {
        std::fs::write(path, bytes).unwrap();
    }

    struct Fixture {
        tmp: TmpDir,
        source: PathBuf,
        fg: PathBuf,
        scd: PathBuf,
        cache: PathBuf,
    }
    fn fixture(name: &str) -> Fixture {
        let tmp = TmpDir::new(name);
        let source = tmp.0.join("movie.mkv");
        let fg = tmp.0.join("SvtFgEssential.exe");
        let scd = tmp.0.join("SvtScdEssential.exe");
        let cache = tmp.0.join("graincache");
        write(&source, b"mkv bytes");
        write(&fg, b"fg v1");
        write(&scd, b"scd v1");
        Fixture {
            tmp,
            source,
            fg,
            scd,
            cache,
        }
    }

    fn table(f: &Fixture) -> PathBuf {
        let t = f.tmp.0.join("grain.tbl");
        write(&t, b"fgs table payload");
        t
    }

    #[test]
    fn store_then_lookup_reuses_the_analysis() {
        let f = fixture("reuse");
        let sig = analysis_signature("ffms2", 1.0, true);
        let produced = table(&f);
        assert!(lookup(&f.cache, &f.source, &[&f.fg, &f.scd], &sig).is_none());
        let cached = store(&f.cache, &f.source, &[&f.fg, &f.scd], &sig, &produced).unwrap();
        assert_eq!(std::fs::read(&cached).unwrap(), b"fgs table payload");
        assert_eq!(
            lookup(&f.cache, &f.source, &[&f.fg, &f.scd], &sig).as_deref(),
            Some(cached.as_path())
        );
    }

    #[test]
    fn another_settings_signature_is_a_miss() {
        let f = fixture("sig");
        let produced = table(&f);
        let sig = analysis_signature("ffms2", 1.0, true);
        store(&f.cache, &f.source, &[&f.fg, &f.scd], &sig, &produced).unwrap();
        // A different multiplier or a different feed never reads the entry.
        assert!(lookup(
            &f.cache,
            &f.source,
            &[&f.fg, &f.scd],
            &analysis_signature("ffms2", 0.8, true)
        )
        .is_none());
        assert!(lookup(
            &f.cache,
            &f.source,
            &[&f.fg, &f.scd],
            &analysis_signature("vpy:aaaa", 1.0, true)
        )
        .is_none());
        // Negative values clamp to 0 exactly like the tool does, so they
        // share one entry.
        assert_eq!(
            analysis_signature("ffms2", -1.0, false),
            analysis_signature("ffms2", 0.0, false)
        );
        // Out-of-range values normalise like the tool clamps them.
        assert_eq!(
            analysis_signature("ffms2", 5.0, false),
            analysis_signature("ffms2", 2.0, false)
        );
        // The default 1 (the tool gets no flag) differs from any real flag,
        // exactly like `fgtable::fg_auto_args` treats it.
        assert_ne!(
            analysis_signature("ffms2", 1.0, false),
            analysis_signature("ffms2", 1.0 + 1e-9, false)
        );
    }

    #[test]
    fn the_vpy_feed_hash_follows_the_script_not_its_location() {
        let a = feed_vpy_hash("clip = core.lsmas.LWLibSource(r'C:\\a.mkv')");
        assert_eq!(
            a,
            feed_vpy_hash("clip = core.lsmas.LWLibSource(r'C:\\a.mkv')")
        );
        assert_ne!(
            a,
            feed_vpy_hash("clip = core.lsmas.LWLibSource(r'C:\\b.mkv')")
        );
        assert_ne!(a, feed_vpy_hash("clip = core.std.Crop(clip, 0, 8)"));
    }

    #[test]
    fn a_changed_source_invalidates_the_entry() {
        let f = fixture("src-change");
        let sig = analysis_signature("ffms2", 1.0, true);
        let cached = store(&f.cache, &f.source, &[&f.fg, &f.scd], &sig, &table(&f)).unwrap();
        // A newer mtime at the same size: tested through the stamp (std
        // cannot set an mtime) - the re-cut of the same clip behaves so.
        let stamp_file = stamp_path(&cached);
        let mut entry: Entry =
            serde_json::from_str(&std::fs::read_to_string(&stamp_file).unwrap()).unwrap();
        entry.source_mtime.0 += 1;
        std::fs::write(&stamp_file, serde_json::to_vec(&entry).unwrap()).unwrap();
        assert!(lookup(&f.cache, &f.source, &[&f.fg, &f.scd], &sig).is_none());
        // And a plain size change (a re-encode of the source into it).
        write(&f.source, b"bigger mkv bytes");
        assert!(lookup(&f.cache, &f.source, &[&f.fg, &f.scd], &sig).is_none());
    }

    #[test]
    fn an_updated_tool_or_a_missing_scd_invalidates_the_entry() {
        let f = fixture("tool-change");
        let sig = analysis_signature("ffms2", 1.0, true);
        store(&f.cache, &f.source, &[&f.fg, &f.scd], &sig, &table(&f)).unwrap();
        // The Tools updater replaced SvtFgEssential: its estimates may differ.
        write(&f.fg, b"fg v2 longer");
        assert!(lookup(&f.cache, &f.source, &[&f.fg, &f.scd], &sig).is_none());
        // The scene-cut tool uninstalled: a different tool set, a miss.
        write(&f.fg, b"fg v1");
        assert!(lookup(&f.cache, &f.source, &[&f.fg], &sig).is_none());
    }

    #[test]
    fn a_data_file_without_a_stamp_is_never_served() {
        let f = fixture("no-stamp");
        std::fs::create_dir_all(&f.cache).unwrap();
        let sig = analysis_signature("ffms2", 1.0, true);
        write(&f.cache.join(data_name(&f.source, &sig)), b"orphan payload");
        assert!(lookup(&f.cache, &f.source, &[&f.fg, &f.scd], &sig).is_none());
    }

    #[test]
    fn clear_removes_the_cache_and_survives_an_absent_folder() {
        let f = fixture("clear");
        assert_eq!(clear(&f.cache).unwrap(), 0);
        let sig = analysis_signature("ffms2", 1.0, true);
        store(&f.cache, &f.source, &[&f.fg, &f.scd], &sig, &table(&f)).unwrap();
        assert!(lookup(&f.cache, &f.source, &[&f.fg, &f.scd], &sig).is_some());
        assert_eq!(clear(&f.cache).unwrap(), 1);
        assert!(lookup(&f.cache, &f.source, &[&f.fg, &f.scd], &sig).is_none());
        // Data and stamp both gone.
        let left: Vec<_> = std::fs::read_dir(&f.cache).unwrap().flatten().collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn scene_lists_round_trip_under_their_own_key() {
        let f = fixture("scenes");
        let cfg = f.tmp.0.join("scenes.cfg");
        write(&cfg, b"ForceKeyFrames : 0f,240f,480f\n");
        assert!(scenes_lookup(&f.cache, &f.source, &f.scd, "pipe").is_none());
        let cached = scenes_store(&f.cache, &f.source, &f.scd, &cfg, "pipe").unwrap();
        assert_eq!(
            std::fs::read(&cached).unwrap(),
            b"ForceKeyFrames : 0f,240f,480f\n"
        );
        assert_eq!(
            scenes_lookup(&f.cache, &f.source, &f.scd, "pipe").as_deref(),
            Some(cached.as_path())
        );
        // The scene list does not care about the table entry (and vice
        // versa): a table lookup never finds it, a scenes lookup never
        // finds a table.
        let sig = analysis_signature("ffms2", 1.0, true);
        store(&f.cache, &f.source, &[&f.fg, &f.scd], &sig, &table(&f)).unwrap();
        assert_eq!(clear(&f.cache).unwrap(), 2); // table + scene list
        let left: Vec<_> = std::fs::read_dir(&f.cache).unwrap().flatten().collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn a_pipe_scene_list_is_never_served_to_the_file_reader() {
        // The two decoders disagree on a stream with broken GOP
        // references, so a list detected through the y4m pipe must never
        // answer a file-mode lookup (or vice versa).
        let f = fixture("scenes-feed");
        let cfg = f.tmp.0.join("scenes.cfg");
        write(&cfg, b"ForceKeyFrames : 0f,2790f\n");
        scenes_store(&f.cache, &f.source, &f.scd, &cfg, "pipe").unwrap();
        assert!(scenes_lookup(&f.cache, &f.source, &f.scd, "pipe").is_some());
        assert!(scenes_lookup(&f.cache, &f.source, &f.scd, "file").is_none());
        // One entry per source: re-detecting in file mode overwrites it,
        // and from then on only the file mode may use it.
        scenes_store(&f.cache, &f.source, &f.scd, &cfg, "file").unwrap();
        assert!(scenes_lookup(&f.cache, &f.source, &f.scd, "file").is_some());
        assert!(scenes_lookup(&f.cache, &f.source, &f.scd, "pipe").is_none());
    }

    #[test]
    fn a_scene_list_follows_its_source_and_its_detector() {
        let f = fixture("scenes-change");
        let cfg = f.tmp.0.join("scenes.cfg");
        write(&cfg, b"ForceKeyFrames : 0f\n");
        scenes_store(&f.cache, &f.source, &f.scd, &cfg, "pipe").unwrap();
        assert!(scenes_lookup(&f.cache, &f.source, &f.scd, "pipe").is_some());
        // The movie behind the path changed (size + mtime): the cuts
        // may be anywhere else now.
        write(&f.source, b"different mkv");
        assert!(scenes_lookup(&f.cache, &f.source, &f.scd, "pipe").is_none());
    }

    #[test]
    fn an_updated_detector_invalidates_its_scene_lists() {
        let f = fixture("scenes-detector");
        let cfg = f.tmp.0.join("scenes.cfg");
        write(&cfg, b"ForceKeyFrames : 0f\n");
        scenes_store(&f.cache, &f.source, &f.scd, &cfg, "pipe").unwrap();
        // The Tools updater replaced SvtScdEssential: its verdict may differ.
        write(&f.scd, b"scd v2 longer");
        assert!(scenes_lookup(&f.cache, &f.source, &f.scd, "pipe").is_none());
    }
}
