//! Persistent cache of the re-encoded Opus audio tracks.
//!
//! Re-encoding the same movie with a different CRF or another video
//! profile must not pay for the audio again: the Opus encode of a track
//! depends only on the source, the chosen track, the encode settings and
//! ffmpeg itself - never on the video settings or the delay (delay is a
//! mux-time concern). One finished `.opus` per track is kept in
//! `data/opuscache/` with a JSON stamp, valid while the source's and
//! ffmpeg's size + mtime and the caller's settings signature are
//! unchanged (a cheap `stat`, never a tool run).
//!
//! Opus files are big (tens to hundreds of MB), so unlike the small
//! analysis caches there is no copy into place: the caller encodes
//! straight into [`staged_path`] and [`commit`] renames that file under
//! its real name and writes the stamp last. A crash leaves only an
//! `.opus.tmp-<pid>` no lookup serves; `clear` (Tools page) sweeps them.
//! Cache files are **never** deleted automatically.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::encode::{OpusDynamics, OpusSettings};
use crate::hdrcache::{fnv1a64, stamp_of, stamp_path};

/// The encode side of the cache key: everything the finished `.opus`
/// depends on beyond the source file. The stream index keeps two chosen
/// tracks of one source apart; the video settings and the delay are
/// deliberately absent (the item 17 logic for audio: a different final
/// CRF reuses the encode).
///
/// `opus-v2`: v0.3.14 replaced the two-pass `loudnorm` with one static gain
/// computed from a validated measurement, so a file made by the old method
/// is not the file this pipeline would write and must never be served for
/// it. The volume target and `never_reduce` ARE in the key (they change the
/// sound); the version bump means every movie is encoded once more with the
/// new method, then the cache replays as before.
///
/// The `dynamics` mode is in the key for every mode except `Original`: the
/// suffix-free shape is, and stays, the key of the files encoded without a
/// compressor (those written before the option, and `Original` ones since).
/// This is deliberately not tied to the shipped default, which 0.9 flipped
/// to `Soft` - a Soft request must carry its own key even though it is the
/// default now (the item 45 pattern for the other options stays: a default
/// a user never touched must not re-encode their movies, and Original
/// installs never touched anything).
pub fn settings_signature(s: &OpusSettings, stream_index: u32) -> String {
    let mut sig = format!(
        "opus-v2;idx={stream_index};br={};mode={:?};tune={:?};frame={};loss={};downmix={:?};norm={};phase={};target={:?};floor={}",
        s.bitrate_kbps,
        s.mode,
        s.tune,
        s.frame_ms,
        s.packet_loss,
        s.downmix,
        s.normalize,
        s.phase_inversion,
        s.target,
        s.never_reduce
    );
    // The suffix marker is keyed on `Original` itself, never on
    // `OpusDynamics::default()`: the no-suffix shape is the historical key
    // of files encoded without a compressor (before the option, and in
    // `Original` since), and a `Soft` request must never look like one of
    // them just because 0.9 made `Soft` the shipped default.
    if s.dynamics != OpusDynamics::Original {
        sig.push_str(&format!(";dyn={:?}", s.dynamics));
    }
    sig
}

/// Data file name: source + signature. A collision cannot serve a wrong
/// track - the stamp must match before a path is ever handed out.
fn data_name(source: &Path, signature: &str) -> String {
    let mut bytes = source.as_os_str().as_encoded_bytes().to_vec();
    bytes.push(0xff); // no path/signature splice can mimic another pair
    bytes.extend_from_slice(signature.as_bytes());
    format!("opus-{:016x}.opus", fnv1a64(&bytes))
}

/// The stamp written next to each cached track: everything a lookup must
/// find unchanged to reuse the entry. Paths are stored verbatim (a
/// differently-typed path is a miss, never a wrong reuse).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// The source the track was taken from.
    pub source: PathBuf,
    pub source_size: u64,
    pub source_mtime: (u64, u32),
    /// The ffmpeg that produced the file (a tool update may change the
    /// encoder's behavior - invalidate).
    pub ffmpeg: PathBuf,
    pub ffmpeg_size: u64,
    pub ffmpeg_mtime: (u64, u32),
    /// [`settings_signature`] at encode time.
    pub signature: String,
}

/// Where the caller must encode the Opus file: a name no lookup reads
/// (it carries the real hash, so [`commit`] is a same-folder rename),
/// created inside the cache folder - never copied from elsewhere, big
/// files make a second write pointless.
pub fn staged_path(cache_dir: &Path, source: &Path, signature: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(cache_dir)?;
    Ok(cache_dir.join(format!(
        "{}.tmp-{}",
        data_name(source, signature),
        std::process::id()
    )))
}

/// Renames the staged encode into the cache and writes its stamp last
/// (a half-entry is never served: lookups require the stamp, and a data
/// file without one is dead weight `clear` removes).
pub fn commit(
    cache_dir: &Path,
    source: &Path,
    ffmpeg: &Path,
    signature: &str,
    staged: &Path,
) -> std::io::Result<PathBuf> {
    let (source_size, s_secs, s_nanos) = stamp_of(source)?;
    let (ffmpeg_size, f_secs, f_nanos) = stamp_of(ffmpeg)?;
    let data = cache_dir.join(data_name(source, signature));
    std::fs::rename(staged, &data)?;
    let entry = Entry {
        source: source.to_path_buf(),
        source_size,
        source_mtime: (s_secs, s_nanos),
        ffmpeg: ffmpeg.to_path_buf(),
        ffmpeg_size,
        ffmpeg_mtime: (f_secs, f_nanos),
        signature: signature.to_string(),
    };
    std::fs::write(
        stamp_path(&data),
        serde_json::to_vec_pretty(&entry).map_err(std::io::Error::other)?,
    )?;
    Ok(data)
}

/// Returns the cached `.opus` when a still-valid entry exists for this
/// exact (source, ffmpeg, signature) triple; `None` otherwise (missing,
/// corrupt stamp, or anything in the stamp changed). Never runs a tool.
pub fn lookup(cache_dir: &Path, source: &Path, ffmpeg: &Path, signature: &str) -> Option<PathBuf> {
    let data = cache_dir.join(data_name(source, signature));
    let stamp = std::fs::read_to_string(stamp_path(&data)).ok()?;
    let entry: Entry = serde_json::from_str(&stamp).ok()?;
    let (size, secs, nanos) = stamp_of(source).ok()?;
    if entry.signature != signature
        || entry.source != source
        || entry.source_size != size
        || entry.source_mtime != (secs, nanos)
    {
        return None;
    }
    let (size, secs, nanos) = stamp_of(ffmpeg).ok()?;
    if entry.ffmpeg != ffmpeg || entry.ffmpeg_size != size || entry.ffmpeg_mtime != (secs, nanos) {
        return None;
    }
    // The stamp can outlive the data file only through manual meddling;
    // check before handing the path out.
    data.is_file().then_some(data)
}

/// Deletes every cached track, stamp and staged leftover. The folder
/// itself stays (empty): it is the app's own data folder, not user
/// content.
pub fn clear(cache_dir: &Path) -> std::io::Result<usize> {
    let mut removed = 0;
    match std::fs::read_dir(cache_dir) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let path = entry.path();
                // The folder holds only our three file shapes (data,
                // stamp, staged) - everything in it is ours to remove.
                if !path.is_file() {
                    continue;
                }
                if std::fs::remove_file(&path).is_ok() {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    if name.ends_with(".opus") {
                        removed += 1;
                    }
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

    use crate::testtmp::TmpDir;

    fn write(path: &Path, bytes: &[u8]) {
        std::fs::write(path, bytes).unwrap();
    }

    struct Fixture {
        /// Kept only so the temp folder outlives the fixture (Drop cleans it).
        #[allow(dead_code)]
        tmp: TmpDir,
        source: PathBuf,
        ffmpeg: PathBuf,
        cache: PathBuf,
    }
    fn fixture(name: &str) -> Fixture {
        let tmp = TmpDir::new(name);
        let source = tmp.0.join("movie.mkv");
        let ffmpeg = tmp.0.join("ffmpeg.exe");
        let cache = tmp.0.join("opuscache");
        write(&source, b"mkv bytes");
        write(&ffmpeg, b"ffmpeg v1");
        Fixture {
            tmp,
            source,
            ffmpeg,
            cache,
        }
    }

    fn settings() -> OpusSettings {
        OpusSettings::default()
    }

    /// Encode straight into the staged name and commit it, like the worker.
    fn produce(f: &Fixture, sig: &str, payload: &[u8]) -> PathBuf {
        let staged = staged_path(&f.cache, &f.source, sig).unwrap();
        write(&staged, payload);
        commit(&f.cache, &f.source, &f.ffmpeg, sig, &staged).unwrap()
    }

    #[test]
    fn stage_then_commit_reuses_the_encode() {
        let f = fixture("reuse");
        let sig = settings_signature(&settings(), 1);
        assert!(lookup(&f.cache, &f.source, &f.ffmpeg, &sig).is_none());
        let cached = produce(&f, &sig, b"opus bytes");
        assert_eq!(std::fs::read(&cached).unwrap(), b"opus bytes");
        assert_eq!(
            lookup(&f.cache, &f.source, &f.ffmpeg, &sig).as_deref(),
            Some(cached.as_path())
        );
        // Nothing staged remains after the rename.
        let staged_left: Vec<_> = std::fs::read_dir(&f.cache)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.path()
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .contains(".tmp-")
            })
            .collect();
        assert!(staged_left.is_empty());
    }

    #[test]
    fn a_staged_file_is_never_served() {
        let f = fixture("staged");
        let sig = settings_signature(&settings(), 1);
        let staged = staged_path(&f.cache, &f.source, &sig).unwrap();
        write(&staged, b"half encoded");
        assert!(lookup(&f.cache, &f.source, &f.ffmpeg, &sig).is_none());
    }

    #[test]
    fn another_track_or_another_setting_is_a_miss() {
        let f = fixture("sig");
        let sig = settings_signature(&settings(), 1);
        produce(&f, &sig, b"opus bytes");
        // The other chosen track of the same source never reads it.
        assert!(lookup(
            &f.cache,
            &f.source,
            &f.ffmpeg,
            &settings_signature(&settings(), 2)
        )
        .is_none());
        // Every encode-affecting setting splits the entry; the video side
        // is not in the signature at all.
        let mut s = settings();
        s.bitrate_kbps = 160;
        assert!(lookup(&f.cache, &f.source, &f.ffmpeg, &settings_signature(&s, 1)).is_none());
        let mut s = settings();
        s.normalize = false;
        assert!(lookup(&f.cache, &f.source, &f.ffmpeg, &settings_signature(&s, 1)).is_none());
        let mut s = settings();
        s.mode = crate::encode::OpusRateMode::Cbr;
        assert!(lookup(&f.cache, &f.source, &f.ffmpeg, &settings_signature(&s, 1)).is_none());
    }

    #[test]
    fn every_volume_choice_has_its_own_entry() {
        // The volume target and the never-go-quieter choice change the
        // sound, so they split the cache; the shipped defaults carry the
        // v0.3.14 method marker (`opus-v2`), which is what keeps a file
        // encoded by the old `loudnorm` pipeline from being served.
        let f = fixture("volume");
        let default = settings_signature(&settings(), 1);
        assert!(default.starts_with("opus-v2;"), "{default}");
        let mut peak = settings();
        peak.target = crate::encode::OpusTarget::Peak;
        let peak_sig = settings_signature(&peak, 1);
        let mut quiet = settings();
        quiet.never_reduce = false;
        let quiet_sig = settings_signature(&quiet, 1);
        assert_ne!(default, peak_sig);
        assert_ne!(default, quiet_sig);
        assert_ne!(peak_sig, quiet_sig);
        produce(&f, &default, b"opus -20");
        assert!(lookup(&f.cache, &f.source, &f.ffmpeg, &peak_sig).is_none());
        produce(&f, &peak_sig, b"opus peak");
        assert_eq!(
            std::fs::read(lookup(&f.cache, &f.source, &f.ffmpeg, &default).unwrap()).unwrap(),
            b"opus -20"
        );
        assert_eq!(
            std::fs::read(lookup(&f.cache, &f.source, &f.ffmpeg, &peak_sig).unwrap()).unwrap(),
            b"opus peak"
        );
    }

    #[test]
    fn only_original_keeps_the_historical_suffix_free_key() {
        // The no-suffix key shape belongs to `Original` forever - it is what
        // every file written before the option carried. The 0.9 flip of the
        // shipped default to Soft must NOT let a Soft key look like that
        // (the signature function is keyed on `Original`, not on
        // `default()`), or a compressor-less file would be served for a
        // Soft request.
        let f = fixture("dynamics");
        let mut original = settings();
        original.dynamics = crate::encode::OpusDynamics::Original;
        let orig_sig = settings_signature(&original, 1);
        assert!(!orig_sig.contains("dyn"), "{orig_sig}");
        let soft_sig = settings_signature(&settings(), 1); // the new default is Soft
        assert!(soft_sig.contains(";dyn=Soft"), "{soft_sig}");
        let mut balanced = settings();
        balanced.dynamics = crate::encode::OpusDynamics::Balanced;
        let bal_sig = settings_signature(&balanced, 1);
        assert!(bal_sig.contains(";dyn=Balanced"), "{bal_sig}");
        assert_ne!(soft_sig, orig_sig);
        assert_ne!(bal_sig, orig_sig);
        assert_ne!(soft_sig, bal_sig);
        // And the split is real, not just words: the modes keep their own
        // files side by side.
        produce(&f, &orig_sig, b"opus original");
        produce(&f, &soft_sig, b"opus soft");
        assert_eq!(
            std::fs::read(lookup(&f.cache, &f.source, &f.ffmpeg, &orig_sig).unwrap()).unwrap(),
            b"opus original"
        );
        assert_eq!(
            std::fs::read(lookup(&f.cache, &f.source, &f.ffmpeg, &soft_sig).unwrap()).unwrap(),
            b"opus soft"
        );
    }

    #[test]
    fn a_changed_source_or_a_updated_ffmpeg_invalidates_the_entry() {
        let f = fixture("stamps");
        let sig = settings_signature(&settings(), 1);
        let cached = produce(&f, &sig, b"opus bytes");
        assert!(lookup(&f.cache, &f.source, &f.ffmpeg, &sig).is_some());
        // The source was replaced (a re-cut at the same size still moves
        // the mtime; both are checked through the stamp).
        write(&f.source, b"bigger mkv");
        assert!(lookup(&f.cache, &f.source, &f.ffmpeg, &sig).is_none());
        write(&f.source, b"mkv bytes");
        let stamp_file = stamp_path(&cached);
        let mut entry: Entry =
            serde_json::from_str(&std::fs::read_to_string(&stamp_file).unwrap()).unwrap();
        entry.ffmpeg_mtime.0 += 1;
        std::fs::write(&stamp_file, serde_json::to_vec(&entry).unwrap()).unwrap();
        assert!(lookup(&f.cache, &f.source, &f.ffmpeg, &sig).is_none());
    }

    #[test]
    fn a_data_file_without_a_stamp_is_never_served() {
        let f = fixture("no-stamp");
        std::fs::create_dir_all(&f.cache).unwrap();
        let sig = settings_signature(&settings(), 1);
        write(&f.cache.join(data_name(&f.source, &sig)), b"orphan");
        assert!(lookup(&f.cache, &f.source, &f.ffmpeg, &sig).is_none());
    }

    #[test]
    fn clear_removes_tracks_stamps_and_staged_crashes() {
        let f = fixture("clear");
        assert_eq!(clear(&f.cache).unwrap(), 0);
        let sig = settings_signature(&settings(), 1);
        produce(&f, &sig, b"opus bytes");
        let staged = staged_path(&f.cache, &f.source, &settings_signature(&settings(), 2)).unwrap();
        write(&staged, b"crashed mid-encode");
        assert_eq!(clear(&f.cache).unwrap(), 1);
        assert!(lookup(&f.cache, &f.source, &f.ffmpeg, &sig).is_none());
        let left: Vec<_> = std::fs::read_dir(&f.cache).unwrap().flatten().collect();
        assert!(left.is_empty(), "{left:?}");
    }
}
