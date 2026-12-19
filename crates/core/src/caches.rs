//! The app's analysis caches as a set: where they live and how big they are.
//!
//! Every cache lives in its own folder under `data/` (portable, next to the
//! exe) and is owned by its own module: [`crate::hdrcache`] (Dolby Vision /
//! HDR10+ extractions), [`crate::graincache`] (film-grain tables),
//! [`crate::boostcache`] (Auto-Boost analyses), [`crate::autofitcache`]
//! (auto FFT3D fittings) and the LSMAS source indexes
//! ([`crate::filters`]). Those modules write and read entries; this one
//! only answers the two questions the Tools page asks about the whole set:
//! how much is there, and is it time to tell the user.
//!
//! Nothing is ever deleted automatically: a cache entry costs disk but saves
//! real minutes (grain) or hours (Auto-Boost) of analysis, and the user
//! decides when that trade stops being worth it. Past
//! [`SOFT_LIMIT_BYTES`] the Tools page says so and offers the clear buttons -
//! it does not remove anything by itself.

use std::path::{Path, PathBuf};

/// One cache folder under `data/`. Adding a cache means adding a variant:
/// the Tools page lists them from [`CacheKind::ALL`], so it follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheKind {
    /// `data/hdrcache`: the DV RPU / HDR10+ JSON extractions.
    Metadata,
    /// `data/graincache`: film-grain tables from the Table-mode analysis.
    Grain,
    /// `data/boostcache`: Auto-Boost analyses (scene scores + scene list).
    Boost,
    /// `data/autofitcache`: auto FFT3D fitting probes (the 5-frame bench).
    AutoFit,
    /// `data/opuscache`: re-encoded Opus audio tracks.
    Opus,
    /// `data/lsmasindex`: the LSMAS (VapourSynth) source indexes.
    Index,
}

impl CacheKind {
    /// Every cache the app knows about, in Tools page order.
    pub const ALL: &'static [CacheKind] = &[
        CacheKind::Metadata,
        CacheKind::Grain,
        CacheKind::Boost,
        CacheKind::AutoFit,
        CacheKind::Opus,
        CacheKind::Index,
    ];

    /// Folder name under `data/` - the single place these names are written.
    pub(crate) const fn dir_name(self) -> &'static str {
        match self {
            CacheKind::Metadata => "hdrcache",
            CacheKind::Grain => "graincache",
            CacheKind::Boost => "boostcache",
            CacheKind::AutoFit => "autofitcache",
            CacheKind::Opus => "opuscache",
            CacheKind::Index => "lsmasindex",
        }
    }

    /// The folder of this cache inside a `data` directory.
    pub fn dir(self, data_dir: &Path) -> PathBuf {
        data_dir.join(self.dir_name())
    }

    /// Short name for a UI row.
    pub const fn label(self) -> &'static str {
        match self {
            CacheKind::Metadata => "Metadata cache",
            CacheKind::Grain => "Grain analysis cache",
            CacheKind::Boost => "Auto-Boost analysis cache",
            CacheKind::AutoFit => "Auto denoise probe cache",
            CacheKind::Opus => "Opus audio cache",
            CacheKind::Index => "Source index cache",
        }
    }

    /// What the folder holds and what removing it costs the next encode.
    pub const fn description(self) -> &'static str {
        match self {
            CacheKind::Metadata => {
                "Dolby Vision / HDR10+ extractions, kept so re-encodes skip the extraction"
            }
            CacheKind::Grain => {
                "film-grain analyses (every frame read once) and their scene-cut lists, kept \
                 so re-encodes skip the analysis"
            }
            CacheKind::Boost => {
                "Auto-Boost analyses (per-scene scores + scene list), kept so re-encoding at \
                 the same CRF with another profile skips the fast pass and the scoring"
            }
            CacheKind::AutoFit => {
                "auto FFT3D fittings (brightness probe over a few frames), kept so re-encodes \
                 of the same film answer the Auto denoise button instantly"
            }
            CacheKind::Opus => {
                "re-encoded Opus audio tracks (FLAC -> loudness measure -> Opus), kept so a new \
                 video encode of the same movie with the same audio settings reuses them; files \
                 made before v0.3.14 use another method and are never served - clearing frees them"
            }
            CacheKind::Index => {
                "VapourSynth source indexes (.lwi) kept out of the video folders and reused \
                 by every encode of the same file"
            }
        }
    }

    /// Hover text of the clear button: what a click really costs.
    pub const fn clear_hover(self) -> &'static str {
        match self {
            CacheKind::Metadata => {
                "delete every cached extraction (they will be re-extracted \
                 on the next encode that needs them)"
            }
            CacheKind::Grain => {
                "delete every cached film-grain analysis and scene-cut list (they will be \
                 analyzed again on the next encode that needs them)"
            }
            CacheKind::Boost => {
                "delete every cached Auto-Boost analysis (the next encode of that \
                 source redoes the fast pass and the scoring)"
            }
            CacheKind::AutoFit => {
                "delete every cached auto-denoise probe (the next Auto analysis of that \
                 source re-runs the brightness probe and the test frames)"
            }
            CacheKind::Opus => {
                "delete every cached Opus track (the next encode with those audio settings \
                 re-encodes it - minutes per track)"
            }
            CacheKind::Index => {
                "delete every cached source index (the next encode of a source rebuilds \
                 its index - a few minutes on a long movie)"
            }
        }
    }
}

/// FNV-1a 64-bit of a text as 16 hex digits: turns a generated script or a
/// command line into a stable cache-key part. Not a security primitive - a
/// cache hit is only trusted after the stamps matched the real files.
pub(crate) fn hash_hex(text: &str) -> String {
    format!("{:016x}", crate::hdrcache::fnv1a64(text.as_bytes()))
}

/// What one cache folder holds right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheStat {
    pub kind: CacheKind,
    /// Every file in the folder (payloads and their stamps together).
    pub files: usize,
    pub bytes: u64,
}

impl CacheStat {
    fn empty(kind: CacheKind) -> Self {
        CacheStat {
            kind,
            files: 0,
            bytes: 0,
        }
    }
}

/// Total cache size where the Tools page starts warning (1 GiB). A warning
/// only: the app never deletes a cache on its own.
pub const SOFT_LIMIT_BYTES: u64 = 1024 * 1024 * 1024;

/// Counts the files and bytes of every known cache folder. A folder that was
/// never used reads as empty (not an error): a fresh install has none.
pub fn scan(data_dir: &Path) -> Vec<CacheStat> {
    CacheKind::ALL
        .iter()
        .map(|kind| {
            let mut stat = CacheStat::empty(*kind);
            walk(&kind.dir(data_dir), &mut stat);
            stat
        })
        .collect()
}

/// Depth-first, so a cache that later grows subfolders (one per entry) is
/// still counted honestly. A folder that cannot be read stops at nothing:
/// the number is a display value, never a correctness one.
fn walk(dir: &Path, stat: &mut CacheStat) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            walk(&path, stat);
        } else {
            stat.files += 1;
            stat.bytes += meta.len();
        }
    }
}

pub fn total_files(stats: &[CacheStat]) -> usize {
    stats.iter().map(|s| s.files).sum()
}

pub fn total_bytes(stats: &[CacheStat]) -> u64 {
    stats.iter().map(|s| s.bytes).sum()
}

/// Whether the total passed the point where the Tools page should warn.
pub const fn over_limit(bytes: u64) -> bool {
    bytes > SOFT_LIMIT_BYTES
}

/// Size as a person reads it: `"480 MB"`, never `"503316480 bytes"`.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 || value >= 100.0 {
        format!("{} {}", value.round() as u64, UNITS[unit])
    } else {
        format!("{:.1} {}", value, UNITS[unit])
    }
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
                "essencoder-caches-{name}-{}-{}",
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

    fn write(path: &Path, len: usize) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, vec![b'x'; len]).unwrap();
    }

    #[test]
    fn a_fresh_install_reads_as_empty_without_an_error() {
        let tmp = TmpDir::new("fresh");
        let stats = scan(&tmp.0);
        assert_eq!(stats.len(), CacheKind::ALL.len());
        assert!(stats.iter().all(|s| s.files == 0 && s.bytes == 0));
        assert_eq!(total_bytes(&stats), 0);
    }

    #[test]
    fn each_cache_is_counted_in_its_own_folder() {
        let tmp = TmpDir::new("own");
        write(&CacheKind::Metadata.dir(&tmp.0).join("a.json"), 10);
        write(&CacheKind::Metadata.dir(&tmp.0).join("a.json.json"), 5);
        write(&CacheKind::Grain.dir(&tmp.0).join("b.tbl"), 100);
        // Files outside the known cache folders are not the caches' business.
        write(&tmp.0.join("profiles.json"), 9999);

        let stats = scan(&tmp.0);
        let meta = stats
            .iter()
            .find(|s| s.kind == CacheKind::Metadata)
            .copied()
            .unwrap();
        let grain = stats
            .iter()
            .find(|s| s.kind == CacheKind::Grain)
            .copied()
            .unwrap();
        assert_eq!((meta.files, meta.bytes), (2, 15));
        assert_eq!((grain.files, grain.bytes), (1, 100));
        assert_eq!((total_files(&stats), total_bytes(&stats)), (3, 115));
    }

    #[test]
    fn a_cache_with_subfolders_is_counted_whole() {
        let tmp = TmpDir::new("nested");
        write(&CacheKind::Grain.dir(&tmp.0).join("top.tbl"), 1);
        write(&CacheKind::Grain.dir(&tmp.0).join("deep/inner.tbl"), 7);
        let stats = scan(&tmp.0);
        let grain = stats
            .iter()
            .find(|s| s.kind == CacheKind::Grain)
            .copied()
            .unwrap();
        assert_eq!((grain.files, grain.bytes), (2, 8));
    }

    #[test]
    fn the_warning_starts_above_one_gibibyte_not_at_it() {
        assert!(!over_limit(SOFT_LIMIT_BYTES));
        assert!(over_limit(SOFT_LIMIT_BYTES + 1));
        assert!(!over_limit(0));
        assert_eq!(SOFT_LIMIT_BYTES, 1024 * 1024 * 1024);
    }

    #[test]
    fn a_script_hash_follows_the_content_not_the_path() {
        assert_eq!(
            hash_hex("clip = core.std.Crop(clip, 0, 8)"),
            hash_hex("clip = core.std.Crop(clip, 0, 8)")
        );
        assert_ne!(
            hash_hex("clip = core.std.Crop(clip, 0, 8)"),
            hash_hex("clip = core.std.Crop(clip, 0, 16)")
        );
        assert_eq!(hash_hex("x").len(), 16);
    }

    #[test]
    fn sizes_are_written_the_way_a_person_reads_them() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(999), "999 B");
        assert_eq!(human_size(1024), "1.0 KB");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(500 * 1024 * 1024), "500 MB");
        assert_eq!(human_size(1024 * 1024 * 1024), "1.0 GB");
        assert_eq!(human_size(SOFT_LIMIT_BYTES + 100 * 1024 * 1024), "1.1 GB");
    }
}
