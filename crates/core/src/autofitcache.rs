//! Persistent cache of the auto FFT3D fitting probe (`autofit` module).
//!
//! The probe reads brightness statistics over the film and runs a few
//! 5-frame windows through vspipe and the metric plugin - minutes per
//! movie. Its answer depends only on the source (pixels and crop
//! geometry), the HDR-ness of the feed and the analysis tools (ffmpeg,
//! vspipe + the FFT3D plugin, vs-zip) - never on the final CRF or any
//! other encode setting. Re-encoding the same movie must not pay for it
//! again, so each finished probe lands here - together with the user's
//! strength pick for that film ([`record_choice`]), which turns the next
//! analysis of the same movie into one click.
//!
//! Files live in `data/autofitcache/` (portable): one `.json` payload
//! per probe plus one stamp. An entry is valid only while the source's
//! size + mtime, every tool's size + mtime and the caller's signature
//! are unchanged - a cheap `stat`, never a tool run. Cache files are
//! **never** deleted automatically; the Tools page has a clear button.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::autofit::{AutoFitDecision, ProbeMeasurements, SampleInfo};
use crate::graincache::ToolStamp;
use crate::hdrcache::{fnv1a64, stamp_of};

/// What a finished probe stores: the raw per-frame numbers (so the UI
/// can re-display them on a cache hit) and the decision derived from
/// them, plus the optional 1:1 comparison pictures (`.ppm` files named
/// through [`sample_path`] - a clean film or a pre-feature entry has
/// none, old payloads without the field still load).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fit {
    pub measurements: ProbeMeasurements,
    pub decision: AutoFitDecision,
    #[serde(default)]
    pub samples: Option<SampleInfo>,
}

impl Fit {
    /// A usable fit measured at least one frame.
    fn is_usable(&self) -> bool {
        !self.measurements.frames.is_empty()
    }
}

/// The stamp written next to each fit: everything a lookup must find
/// unchanged to reuse it. Paths are stored verbatim (a differently typed
/// path is a miss, never a wrong reuse).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub source: PathBuf,
    pub source_size: u64,
    pub source_mtime: (u64, u32),
    /// ffmpeg, vspipe, the FFT3D plugin and VShip: any update may move
    /// the numbers.
    pub tools: Vec<ToolStamp>,
    /// The probe feed (crop geometry, HDR tonemap path) - built by the
    /// caller.
    pub signature: String,
}

fn data_name(source: &Path, signature: &str) -> String {
    let mut bytes = source.as_os_str().as_encoded_bytes().to_vec();
    bytes.push(0xff); // no path/signature splice can mimic another pair
    bytes.extend_from_slice(signature.as_bytes());
    format!("autofit-{:016x}.json", fnv1a64(&bytes))
}

/// Where one 1:1 comparison picture lives next to its fit (`kind` is
/// `off` or a ladder rung `s2`..`s6`). Same key as the payload, so a fit
/// and its pictures always come and go together - `clear` removes both.
pub fn sample_path(cache_dir: &Path, source: &Path, signature: &str, kind: &str) -> PathBuf {
    let stem = data_name(source, signature).replace(".json", "");
    cache_dir.join(format!("{stem}.sample-{kind}.ppm"))
}

fn meta_path(data: &Path) -> PathBuf {
    let mut s = data.as_os_str().to_os_string();
    s.push(".meta");
    PathBuf::from(s)
}

fn source_matches(e: &Entry, source: &Path) -> bool {
    let Ok((size, secs, nanos)) = stamp_of(source) else {
        return false; // the source vanished: the fit is worthless anyway
    };
    e.source == source && e.source_size == size && e.source_mtime == (secs, nanos)
}

fn tools_match(e: &Entry, tools: &[&Path]) -> bool {
    e.tools.len() == tools.len()
        && e.tools.iter().zip(tools).all(|(st, path)| {
            let Ok((size, secs, nanos)) = stamp_of(path) else {
                return false; // a tool was replaced by the updater
            };
            st.path == *path && st.size == size && st.mtime == (secs, nanos)
        })
}

/// The cached fit for this exact (source, tools, signature) triple, or
/// `None` (missing, corrupt, or anything in the stamp changed). Never
/// runs a tool: only `stat` calls.
pub fn lookup(cache_dir: &Path, source: &Path, tools: &[&Path], signature: &str) -> Option<Fit> {
    let data = cache_dir.join(data_name(source, signature));
    let meta = std::fs::read_to_string(meta_path(&data)).ok()?;
    let entry: Entry = serde_json::from_str(&meta).ok()?;
    if entry.signature != signature
        || !source_matches(&entry, source)
        || !tools_match(&entry, tools)
    {
        return None;
    }
    // A half-written payload never carries a stamp (see `store`); a stamp
    // outliving its payload can only come from manual meddling.
    let text = std::fs::read_to_string(&data).ok()?;
    let fit: Fit = serde_json::from_str(&text).ok()?;
    fit.is_usable().then_some(fit)
}

/// Writes a fresh fit into the cache and stamps it. A failed write
/// leaves no half-entry the next run could trust: the payload lands
/// under a name no lookup reads, is renamed into place, and the stamp
/// goes last.
pub fn store(
    cache_dir: &Path,
    source: &Path,
    tools: &[&Path],
    signature: &str,
    fit: &Fit,
) -> std::io::Result<PathBuf> {
    if !fit.is_usable() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the probe measured no frame",
        ));
    }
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
    let tmp = cache_dir.join(format!(
        "{}.tmp-{}",
        data_name(source, signature),
        std::process::id()
    ));
    std::fs::write(
        &tmp,
        serde_json::to_vec_pretty(fit).map_err(std::io::Error::other)?,
    )?;
    std::fs::rename(&tmp, &data)?;
    let entry = Entry {
        source: source.to_path_buf(),
        source_size,
        source_mtime,
        tools: tool_stamps,
        signature: signature.to_string(),
    };
    std::fs::write(
        meta_path(&data),
        serde_json::to_vec_pretty(&entry).map_err(std::io::Error::other)?,
    )?;
    Ok(data)
}

/// Store the user's strength pick on the cached fit (`Some(0.0)` = "no
/// denoiser", `None` = reset to the automatic suggestion): the payload is
/// rewritten with `decision.chosen`, the stamp untouched - the pick
/// belongs to the same (source, tools, signature) entry, and a hit serves
/// it back as the pre-selected strength. The probe measured minutes; the
/// pick click must never re-run anything. A missing or corrupt payload is
/// an error (the next probe writes a whole entry anyway).
pub fn record_choice(
    cache_dir: &Path,
    source: &Path,
    signature: &str,
    sigma: Option<f64>,
) -> std::io::Result<()> {
    let data = cache_dir.join(data_name(source, signature));
    let text = std::fs::read_to_string(&data)?;
    let mut fit: Fit = serde_json::from_str(&text).map_err(std::io::Error::other)?;
    fit.decision.chosen = sigma;
    let tmp = cache_dir.join(format!(
        "{}.tmp-{}",
        data_name(source, signature),
        std::process::id()
    ));
    std::fs::write(
        &tmp,
        serde_json::to_vec_pretty(&fit).map_err(std::io::Error::other)?,
    )?;
    std::fs::rename(&tmp, &data)
}

/// Deletes every cached fit and stamp. Returns the number of payloads
/// removed. The folder itself stays (empty): it is the app's own data
/// folder, not user content.
pub fn clear(cache_dir: &Path) -> std::io::Result<usize> {
    let mut removed = 0;
    match std::fs::read_dir(cache_dir) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let path = entry.path();
                let name = path
                    .file_name()
                    .map(|s| s.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                if !path.is_file() {
                    continue;
                }
                // Payloads match the data-name shape; their stamps end
                // in ".meta", the crash leftovers in ".tmp-<pid>", and
                // the 1:1 comparison pictures in ".ppm".
                let is_payload = name.starts_with("autofit-")
                    && name.ends_with(".json")
                    && !name.contains(".tmp-");
                let is_leftover = name.starts_with("autofit-")
                    && (name.ends_with(".meta")
                        || name.contains(".tmp-")
                        || name.ends_with(".ppm"));
                if !is_leftover && !(is_payload && !name.ends_with(".json.meta")) {
                    continue;
                }
                if std::fs::remove_file(&path).is_ok() && is_payload {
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
    use crate::autofit::decide;

    /// A unique temp folder per test (deleted when the test ends - test
    /// fixtures, not user files).
    struct TmpDir(PathBuf);
    impl TmpDir {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "essencoder-autofitcache-{name}-{}-{}",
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

    fn fixture(name: &str) -> (TmpDir, PathBuf, Vec<PathBuf>, PathBuf) {
        let tmp = TmpDir::new(name);
        let source = tmp.0.join("movie.mkv");
        write(&source, b"mkv bytes");
        let tools: Vec<PathBuf> = ["ffmpeg.exe", "vspipe.exe", "fft3dneocl.dll", "vszip.dll"]
            .iter()
            .map(|t| {
                let p = tmp.0.join(t);
                write(&p, b"tool v1");
                p
            })
            .collect();
        let cache = tmp.0.join("autofitcache");
        (tmp, source, tools, cache)
    }

    fn fit() -> Fit {
        let m = ProbeMeasurements {
            frames: vec![10, 600],
            png_off: vec![1_000_000, 1_000_000],
            png_probe: vec![850_000, 850_000],
            png_y2: vec![900_000, 900_000],
            png_y3: vec![800_000, 800_000],
            xpsnr_y2: vec![90.0, 90.0],
            xpsnr_y3: vec![80.0, 80.0],
            ..Default::default()
        };
        Fit {
            measurements: m.clone(),
            decision: decide(&m),
            samples: None,
        }
    }

    fn tool_refs(tools: &[PathBuf]) -> Vec<&Path> {
        tools.iter().map(|p| p.as_path()).collect()
    }

    #[test]
    fn store_then_lookup_reuses_the_probe() {
        let (_tmp, source, tools, cache) = fixture("reuse");
        let sig = "autofit-v1;crop=0-0-0-0;hdr=1";
        assert!(lookup(&cache, &source, &tool_refs(&tools), sig).is_none());
        store(&cache, &source, &tool_refs(&tools), sig, &fit()).unwrap();
        let got = lookup(&cache, &source, &tool_refs(&tools), sig).unwrap();
        assert_eq!(got, fit());
        assert!(got.decision.denoise);
    }

    #[test]
    fn another_feed_signature_is_a_miss() {
        let (_tmp, source, tools, cache) = fixture("sig");
        store(&cache, &source, &tool_refs(&tools), "crop=0;hdr=1", &fit()).unwrap();
        assert!(lookup(&cache, &source, &tool_refs(&tools), "crop=8;hdr=1").is_none());
        assert!(lookup(&cache, &source, &tool_refs(&tools), "crop=0;hdr=0").is_none());
    }

    #[test]
    fn a_changed_source_or_updated_tool_invalidates_the_entry() {
        let (_tmp, source, tools, cache) = fixture("change");
        let sig = "s";
        store(&cache, &source, &tool_refs(&tools), sig, &fit()).unwrap();
        // Any rewrite touches the mtime: the source stamp no longer matches.
        write(&source, b"re-cut mkv bytes");
        assert!(lookup(&cache, &source, &tool_refs(&tools), sig).is_none());
        // vs-zip updated: its XPSNR numbers may move (fresh entry for it first).
        store(&cache, &source, &tool_refs(&tools), sig, &fit()).unwrap();
        write(&tools[3], b"vszip v2 longer");
        assert!(lookup(&cache, &source, &tool_refs(&tools), sig).is_none());
    }

    #[test]
    fn an_usable_fit_only_stores_measured_frames() {
        let (_tmp, source, tools, cache) = fixture("empty");
        let empty = Fit {
            measurements: ProbeMeasurements::default(),
            decision: decide(&ProbeMeasurements::default()),
            samples: None,
        };
        assert!(store(&cache, &source, &tool_refs(&tools), "s", &empty).is_err());
    }

    #[test]
    fn clear_removes_payloads_stamps_and_tmp_crashes() {
        let (_tmp, source, tools, cache) = fixture("clear");
        assert_eq!(clear(&cache).unwrap(), 0); // absent folder is not an error
        store(&cache, &source, &tool_refs(&tools), "s", &fit()).unwrap();
        write(
            &cache.join("autofit-0000000000000000.json.tmp-999"),
            b"crash",
        );
        assert_eq!(clear(&cache).unwrap(), 1);
        assert!(lookup(&cache, &source, &tool_refs(&tools), "s").is_none());
        let left: Vec<_> = std::fs::read_dir(&cache).unwrap().flatten().collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn samples_round_trip_and_clear_with_their_entry() {
        let (_tmp, source, tools, cache) = fixture("samples");
        let mut f = fit();
        f.samples = Some(SampleInfo {
            frame: 1200,
            region: [960, 540, 480, 270],
            kinds: vec!["off".to_string(), "s2".to_string(), "s3".to_string()],
        });
        store(&cache, &source, &tool_refs(&tools), "s", &f).unwrap();
        let got = lookup(&cache, &source, &tool_refs(&tools), "s").unwrap();
        assert_eq!(got.samples, f.samples);
        // The picture paths follow the entry key (same file stem).
        let p = sample_path(&cache, &source, "s", "s3");
        assert!(p
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with(".sample-s3.ppm"));
        write(&p, b"P6 2 2 255 pixel data");
        assert_eq!(clear(&cache).unwrap(), 1);
        assert!(!p.exists(), "a cleared entry leaves no orphan pictures");
    }

    #[test]
    fn record_choice_survives_a_lookup_and_can_reset() {
        let (_tmp, source, tools, cache) = fixture("choice");
        let sig = "s";
        store(&cache, &source, &tool_refs(&tools), sig, &fit()).unwrap();
        assert_eq!(
            lookup(&cache, &source, &tool_refs(&tools), sig)
                .unwrap()
                .decision
                .chosen,
            None
        );
        record_choice(&cache, &source, sig, Some(4.0)).unwrap();
        let got = lookup(&cache, &source, &tool_refs(&tools), sig).unwrap();
        assert_eq!(got.decision.chosen, Some(4.0));
        // The measured fit is untouched under the pick.
        assert_eq!(got.measurements, fit().measurements);
        // "no denoiser" and the reset travel the same way.
        record_choice(&cache, &source, sig, Some(0.0)).unwrap();
        assert_eq!(
            lookup(&cache, &source, &tool_refs(&tools), sig)
                .unwrap()
                .decision
                .chosen,
            Some(0.0)
        );
        record_choice(&cache, &source, sig, None).unwrap();
        assert_eq!(
            lookup(&cache, &source, &tool_refs(&tools), sig)
                .unwrap()
                .decision
                .chosen,
            None
        );
        // No entry: an honest error, never a silent write.
        assert!(record_choice(&cache, &source, "other-sig", Some(3.0)).is_err());
    }

    #[test]
    fn a_pre_sample_payload_still_loads() {
        // Cache files written before the pictures existed: the field is
        // absent, the entry must still be usable (samples: None).
        let json = r#"{"measurements":{"frames":[10],"png_off":[1000],"png_probe":[800],
            "png_y2":[900],"png_y3":[700],"qual_y2":[90.0],"qual_y3":[80.0]},
            "decision":{"denoise":true,"sigma":2.0,"shrink_pct":12.0,
            "qual_y2":90.0,"qual_y3":80.0,"reason":"x"}}"#;
        let loaded: Fit = serde_json::from_str(json).unwrap();
        assert_eq!(loaded.samples, None);
        assert_eq!(loaded.measurements.frames, vec![10]);
    }
}
