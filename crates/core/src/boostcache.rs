//! Persistent cache of the Auto-Boost analyses (the fast pass + the scoring).
//!
//! The two analysis passes are the expensive part of Auto-Boost: the fast
//! pass encodes the whole source once and the scoring compares every sampled
//! frame against it - together they cost a large share of a movie's encode.
//! What they produce, though, is only a per-scene quality number and the scene
//! list, and both depend on the source, the encoder, the geometry that was
//! actually encoded and the analysis settings - including the final CRF,
//! because the fast pass runs at the job's CRF. The fast pass is what makes
//! the scores CRF-specific under v2.1's formula, and that was measured, not
//! assumed: `docs/auto-boost-v21.md` (the v2.1 probe: a 12-step CRF spread
//! moves per-scene decisions by a median of up to 1.375 CRF, so the CRF
//! entered the key) and `docs/boost-crf-reuse.md` (the same probe under the
//! old v2.0 ratio maths, where reuse across any CRF *was* safe - kept as the
//! record).
//!
//! So a re-encode at the same CRF - another profile, a different output
//! name, or a resume - must not pay for the analysis again: the samples and
//! the scene list are kept here, and the zones are re-derived from them
//! (with the `aggressive` / `unshackle` choice of the moment, which stays
//! out of the key).
//!
//! Files live in `data/boostcache/` (portable): one `.json` payload per
//! analysis plus one `.meta.json` stamp. An entry is valid only while the
//! source's size + mtime, the encoder's size + mtime and the caller's
//! signature are unchanged - a cheap `stat`, never a tool run. Cache files
//! are **never** deleted automatically; the Tools page has a clear button.
//!
//! Note what is *not* stored here: the fast pass bitstream (gigabytes, and
//! not byte-reproducible anyway - measured) and the final zones (they follow
//! from the samples and the current CRF, so they are recomputed).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::encode::EncodeSettings;
use crate::hdrcache::{fnv1a64, stamp_of};

/// The cache key of an analysis: everything that changes the per-frame
/// scores or the scene list, expressed exactly as the fast pass sees it.
///
/// - the analysis knobs: sampling step, fast-pass speed, **and the final
///   CRF** - the fast pass is encoded at the job's CRF, so its scores are
///   CRF-specific (see the measured note below);
/// - what was encoded: the encode `.vpy` script text (filters with all
///   their parameters, resize, in-pipeline crop) or, without filters, the
///   encoder's own `--crop` value;
/// - the encoder options the fast pass inherits from the job (tune, the
///   `--mbr` cap, custom args) - they change the fast-pass bitstream the
///   metric compares against.
///
/// The CRF enters the key because of a measurement, and it reversed the
/// old verdict: under v2.0's ratio formula a 12-step CRF spread moved no
/// decision by more than 0.5 CRF (`docs/boost-crf-reuse.md`), but v2.1's
/// absolute dB difference (multiplier 4) makes the same spread move
/// per-scene decisions by a median of up to 1.375 CRF, 70% of scenes over
/// 0.5 - reusing another CRF's scores would shift the zones by about a
/// CRF (`docs/auto-boost-v21.md`, `scripts/probe-boost-crf-reuse.ps1`).
/// Still NOT in it, and measured safe both ways: the `aggressive` /
/// `unshackle` zone-maths flags (they scale the correction after the
/// cache), the output name, and `fastpass_parallel` - reusing an analysis
/// made with fewer segment keyframes is always valid (it just keeps that
/// scene list).
///
/// The source and the encoder binaries are the stamps, not the signature.
pub fn analysis_signature(
    settings: &EncodeSettings,
    crop_arg: Option<&str>,
    vpy_text: Option<&str>,
) -> String {
    let boost = settings.boost;
    let feed = match vpy_text {
        Some(text) => format!("vpy:{}", crate::caches::hash_hex(text)),
        None => match crop_arg {
            Some(crop) => format!("direct:crop={crop}"),
            None => "direct".to_string(),
        },
    };
    // serde_json of the whole pipeline: every filter parameter, in field
    // order - and any future filter is covered without touching this line.
    let filters = serde_json::to_string(&settings.filters).unwrap_or_default();
    format!(
        "algo={ALGO_VERSION};crf={:.2};step={};fast={};feed={feed};tune={};mbr={};custom={};filters={filters}",
        settings.crf,
        boost.sample_step_clamped(),
        boost.fast_speed_clamped().as_str(),
        settings.tune.as_flag(),
        settings
            .max_bitrate
            .map_or_else(|| "off".to_string(), |v| v.to_string()),
        settings.custom_args.trim(),
    )
}

/// The zone maths this cache is compatible with. Bump it whenever the
/// Auto-Boost formula changes: cached scores are raw metric values, but a
/// different formula means a different analysis (v2.1 replaced the mean +
/// 15th percentile with medians and moved the correction to a dB
/// difference). An old entry simply misses and is recomputed.
pub const ALGO_VERSION: &str = "boost-v2.1";

/// Everything Auto-Boost's zone maths needs after the two analysis passes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Analysis {
    /// Frames the fast pass produced (the samples line up with these).
    pub nframes: u64,
    /// Metric sampling step that produced `samples` (one value per step).
    pub sample_step: u64,
    /// One metric value per sampled frame, in frame order.
    pub samples: Vec<f64>,
    /// Scene starts (the fast pass keyframes): sorted, the first is 0.
    pub keyframes: Vec<u64>,
    /// Display only: the CRF the fast pass was encoded at. It is part of the
    /// lookup key, so a hit always matches the job's own CRF - the number is
    /// kept for the log line naming where the scores came from.
    pub crf: f64,
}

impl Analysis {
    /// A usable analysis has at least one sample and one scene.
    fn is_usable(&self) -> bool {
        self.nframes > 0 && !self.samples.is_empty() && !self.keyframes.is_empty()
    }
}

/// The stamp written next to each analysis: everything a lookup must find
/// unchanged to reuse it. Paths are stored verbatim (a differently typed path
/// is a miss, never a wrong reuse).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub source: PathBuf,
    pub source_size: u64,
    pub source_mtime: (u64, u32),
    /// `SvtAv1EncApp`: its version and its CRF curve decide the scores.
    pub encoder: PathBuf,
    pub encoder_size: u64,
    pub encoder_mtime: (u64, u32),
    /// What the analysis actually saw, built by the caller (the CRF, the
    /// sampling step, fast-pass speed, the geometry: crop/resize/filters and
    /// the encoder options that reach the fast pass). The final CRF IS part
    /// of it (v2.1 measurement - see `analysis_signature`).
    pub signature: String,
    /// Display only: how many scenes this entry covers.
    pub scenes: usize,
}

fn data_name(source: &Path, signature: &str) -> String {
    let mut bytes = source.as_os_str().as_encoded_bytes().to_vec();
    bytes.push(0xff); // no path/signature splice can mimic another pair
    bytes.extend_from_slice(signature.as_bytes());
    format!("boost-{:016x}.json", fnv1a64(&bytes))
}

fn meta_path(data: &Path) -> PathBuf {
    let mut s = data.as_os_str().to_os_string();
    s.push(".meta");
    PathBuf::from(s)
}

fn source_matches(e: &Entry, source: &Path) -> bool {
    let Ok((size, secs, nanos)) = stamp_of(source) else {
        return false; // the source vanished: its scores are worthless anyway
    };
    e.source == source && e.source_size == size && e.source_mtime == (secs, nanos)
}

fn encoder_matches(e: &Entry, encoder: &Path) -> bool {
    let Ok((size, secs, nanos)) = stamp_of(encoder) else {
        return false; // the Tools updater replaced the encoder: new scores
    };
    e.encoder == encoder && e.encoder_size == size && e.encoder_mtime == (secs, nanos)
}

/// The cached analysis for this exact (source, encoder, signature) triple, or
/// `None` (missing, corrupt, or anything in the stamp changed). Never runs a
/// tool: only `stat` calls.
pub fn lookup(
    cache_dir: &Path,
    source: &Path,
    encoder: &Path,
    signature: &str,
) -> Option<Analysis> {
    let data = cache_dir.join(data_name(source, signature));
    let meta = std::fs::read_to_string(meta_path(&data)).ok()?;
    let entry: Entry = serde_json::from_str(&meta).ok()?;
    if entry.signature != signature
        || !source_matches(&entry, source)
        || !encoder_matches(&entry, encoder)
    {
        return None;
    }
    // The stamp can outlive the payload only through manual meddling, and a
    // half-written payload never carries a stamp (see `store`).
    let text = std::fs::read_to_string(&data).ok()?;
    let analysis: Analysis = serde_json::from_str(&text).ok()?;
    analysis.is_usable().then_some(analysis)
}

/// Copies a fresh analysis into the cache and writes its stamp. A failed copy
/// or stamp leaves no half-entry the next run could trust: the payload lands
/// under a name no lookup reads, is renamed into place, and the stamp is
/// written last.
pub fn store(
    cache_dir: &Path,
    source: &Path,
    encoder: &Path,
    signature: &str,
    analysis: &Analysis,
) -> std::io::Result<PathBuf> {
    if !analysis.is_usable() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the analysis has no samples",
        ));
    }
    let (source_size, (source_secs, source_nanos)) = {
        let (size, secs, nanos) = stamp_of(source)?;
        (size, (secs, nanos))
    };
    let (encoder_size, encoder_secs, encoder_nanos) = stamp_of(encoder)?;
    std::fs::create_dir_all(cache_dir)?;
    let name = data_name(source, signature);
    let tmp = cache_dir.join(format!("{name}.tmp-{}", std::process::id()));
    let data = cache_dir.join(&name);
    std::fs::write(
        &tmp,
        serde_json::to_vec(analysis).map_err(std::io::Error::other)?,
    )?;
    std::fs::rename(&tmp, &data)?;
    let entry = Entry {
        source: source.to_path_buf(),
        source_size,
        source_mtime: (source_secs, source_nanos),
        encoder: encoder.to_path_buf(),
        encoder_size,
        encoder_mtime: (encoder_secs, encoder_nanos),
        signature: signature.to_string(),
        scenes: analysis.keyframes.len(),
    };
    std::fs::write(
        meta_path(&data),
        serde_json::to_vec_pretty(&entry).map_err(std::io::Error::other)?,
    )?;
    Ok(data)
}

/// Deletes every cached analysis and its stamp. Returns how many analyses
/// went away. The folder itself stays (empty): it is the app's own data
/// folder, not user content.
pub fn clear(cache_dir: &Path) -> std::io::Result<usize> {
    let mut removed = 0;
    match std::fs::read_dir(cache_dir) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let path = entry.path();
                let name = path.file_name().map(|s| s.to_string_lossy().into_owned());
                let Some(name) = name else { continue };
                // Payloads are `boost-<hash>.json`; anything else in the
                // folder (a stamp, a leftover .tmp) goes with them.
                let is_payload = name.starts_with("boost-")
                    && name.ends_with(".json")
                    && !name.ends_with(".json.meta");
                if !path.is_file() {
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

    /// A unique temp folder per test (deleted when the test ends - test
    /// fixtures, not user files).
    struct TmpDir(PathBuf);
    impl TmpDir {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "essencoder-boostcache-{name}-{}-{}",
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

    fn write(path: &Path, bytes: impl AsRef<[u8]>) {
        std::fs::write(path, bytes).unwrap();
    }

    struct Fixture {
        _tmp: TmpDir,
        source: PathBuf,
        encoder: PathBuf,
        cache: PathBuf,
    }
    fn fixture(name: &str) -> Fixture {
        let tmp = TmpDir::new(name);
        let source = tmp.0.join("movie.mkv");
        let encoder = tmp.0.join("SvtAv1EncApp.exe");
        write(&source, b"mkv bytes");
        write(&encoder, b"svt v1");
        Fixture {
            cache: tmp.0.join("boostcache"),
            _tmp: tmp,
            source,
            encoder,
        }
    }

    fn analysis() -> Analysis {
        Analysis {
            nframes: 1439,
            sample_step: 3,
            samples: vec![37.2, 38.75, 39.0, 36.125],
            keyframes: vec![0, 161, 300],
            crf: 30.0,
        }
    }

    #[test]
    fn store_then_lookup_returns_the_same_analysis() {
        let f = fixture("reuse");
        let sig = "metric=XPSNR;step=3;fast=faster;geometry=direct";
        assert!(lookup(&f.cache, &f.source, &f.encoder, sig).is_none());
        let stored = store(&f.cache, &f.source, &f.encoder, sig, &analysis()).unwrap();
        assert_eq!(
            lookup(&f.cache, &f.source, &f.encoder, sig).as_ref(),
            Some(&analysis())
        );
        // One payload + one stamp, nothing else.
        let files: Vec<_> = std::fs::read_dir(&f.cache)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(files.len(), 2, "{files:?}");
        assert!(stored
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("boost-"));
    }

    #[test]
    fn a_different_analysis_settings_signature_is_a_miss() {
        let f = fixture("sig");
        let stored = "metric=XPSNR;step=3;fast=faster;geometry=direct";
        store(&f.cache, &f.source, &f.encoder, stored, &analysis()).unwrap();
        // Another metric, step, speed or geometry never reads that entry -
        // those all change the scores.
        for sig in [
            "metric=SSIMULACRA2;step=3;fast=faster;geometry=direct",
            "metric=XPSNR;step=1;fast=faster;geometry=direct",
            "metric=XPSNR;step=3;fast=medium;geometry=direct",
            "metric=XPSNR;step=3;fast=faster;geometry=vpy:aaaa",
        ] {
            assert!(
                lookup(&f.cache, &f.source, &f.encoder, sig).is_none(),
                "{sig}"
            );
        }
    }

    #[test]
    fn a_changed_source_or_encoder_invalidates_the_entry() {
        let f = fixture("stamps");
        let sig = "metric=XPSNR;step=3;fast=faster;geometry=direct";
        store(&f.cache, &f.source, &f.encoder, sig, &analysis()).unwrap();
        // The source was re-muxed (same name, other bytes): its scores lie.
        write(&f.source, b"bigger mkv bytes");
        assert!(lookup(&f.cache, &f.source, &f.encoder, sig).is_none());
        // A fresh analysis for the new source is served again...
        store(&f.cache, &f.source, &f.encoder, sig, &analysis()).unwrap();
        assert!(lookup(&f.cache, &f.source, &f.encoder, sig).is_some());
        // And the Tools updater replacing the encoder invalidates too: its
        // CRF curve may be another one.
        write(&f.encoder, b"svt v2 longer");
        assert!(lookup(&f.cache, &f.source, &f.encoder, sig).is_none());
    }

    #[test]
    fn a_payload_without_a_stamp_is_never_served() {
        let f = fixture("no-stamp");
        std::fs::create_dir_all(&f.cache).unwrap();
        let sig = "s";
        write(
            &f.cache.join(data_name(&f.source, sig)),
            serde_json::to_vec(&analysis()).unwrap(),
        );
        assert!(lookup(&f.cache, &f.source, &f.encoder, sig).is_none());
    }

    #[test]
    fn an_analysis_without_samples_is_never_served_or_stored() {
        let f = fixture("empty");
        let sig = "s";
        let mut broken = analysis();
        broken.samples.clear();
        assert!(store(&f.cache, &f.source, &f.encoder, sig, &broken).is_err());
        // And a payload written by hand with no samples is refused too.
        std::fs::create_dir_all(&f.cache).unwrap();
        let data = f.cache.join(data_name(&f.source, sig));
        write(&data, serde_json::to_vec(&broken).unwrap());
        write(
            &meta_path(&data),
            serde_json::to_vec(&Entry {
                source: f.source.clone(),
                source_size: stamp_of(&f.source).unwrap().0,
                source_mtime: (
                    stamp_of(&f.source).unwrap().1,
                    stamp_of(&f.source).unwrap().2,
                ),
                encoder: f.encoder.clone(),
                encoder_size: stamp_of(&f.encoder).unwrap().0,
                encoder_mtime: (
                    stamp_of(&f.encoder).unwrap().1,
                    stamp_of(&f.encoder).unwrap().2,
                ),
                signature: sig.to_string(),
                scenes: 0,
            })
            .unwrap(),
        );
        assert!(lookup(&f.cache, &f.source, &f.encoder, sig).is_none());
    }

    #[test]
    fn the_zone_maths_flags_leave_the_signature_alone() {
        // Aggressive / unshackle / force-new change how the zones are DERIVED
        // from the scores (or whether the cache is consulted at all), never
        // the scores themselves: a re-encode with a different choice reuses
        // the analysis and re-runs the maths. (The CRF, by contrast, IS in
        // the key - the v2.1 measurement, see the test below.)
        let base = analysis_signature(&EncodeSettings::default(), None, None);
        let other = EncodeSettings {
            speed: crate::encode::Speed::Faster,
            boost: crate::boost::AutoBoostSettings {
                aggressive: true,
                unshackle: true,
                force_new: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(base, analysis_signature(&other, None, None));
    }

    #[test]
    fn the_signature_names_the_zone_maths_version() {
        // An entry cached by an older formula must never be served to a new
        // one: the version is part of the key, so it misses and re-runs.
        assert!(
            analysis_signature(&EncodeSettings::default(), None, None).contains(ALGO_VERSION),
            "signature lacks the algo version"
        );
    }

    #[test]
    fn the_crf_is_part_of_the_key() {
        // The measured v2.1 decision (docs/auto-boost-v21.md): a 12-step CRF
        // spread moves per-scene decisions by a median of up to 1.375 CRF,
        // so another CRF's scores must never be served. v2.0's ratio maths
        // did not need this - do not "optimise" it away without re-measuring.
        let hi = EncodeSettings {
            crf: 36.0,
            ..Default::default()
        };
        assert_ne!(
            analysis_signature(&EncodeSettings::default(), None, None),
            analysis_signature(&hi, None, None)
        );
    }

    #[test]
    fn everything_the_fast_pass_actually_sees_changes_the_signature() {
        let base = analysis_signature(&EncodeSettings::default(), None, None);
        type Case = (&'static str, fn(&mut EncodeSettings));
        let cases: Vec<Case> = vec![
            ("step", |s| s.boost.sample_step = 1),
            ("crf", |s| s.crf = 36.0),
            ("fast speed", |s| {
                s.boost.fast_speed = crate::encode::Speed::Medium
            }),
            ("tune", |s| s.tune = crate::encode::Tune::Vq),
            ("mbr", |s| s.max_bitrate = Some(4000)),
            ("custom", |s| {
                s.custom_args = "--bitrate-depth 10".to_string()
            }),
            ("denoise", |s| s.filters.denoise.enabled = true),
            ("resize", |s| s.filters.resize.enabled = true),
        ];
        for (what, change) in &cases {
            let mut s = EncodeSettings::default();
            change(&mut s);
            assert_ne!(base, analysis_signature(&s, None, None), "{what}");
        }
        // Direct mode: the crop goes in as text; vpy mode: the script does,
        // and any pixel of it.
        assert_ne!(
            base,
            analysis_signature(&EncodeSettings::default(), Some("0:64:0:0"), None)
        );
        let v = analysis_signature(&EncodeSettings::default(), None, Some("clip = a.Crop(0)"));
        assert_ne!(
            v,
            analysis_signature(&EncodeSettings::default(), None, Some("clip = a.Crop(8)"))
        );
        assert_ne!(base, v);
    }

    #[test]
    fn clear_removes_payloads_and_stamps_and_tolerates_an_absent_folder() {
        let f = fixture("clear");
        assert_eq!(clear(&f.cache).unwrap(), 0);
        let sig = "s";
        store(&f.cache, &f.source, &f.encoder, sig, &analysis()).unwrap();
        assert_eq!(clear(&f.cache).unwrap(), 1);
        assert!(lookup(&f.cache, &f.source, &f.encoder, sig).is_none());
        let left: Vec<_> = std::fs::read_dir(&f.cache).unwrap().flatten().collect();
        assert!(left.is_empty(), "{left:?}");
    }
}
