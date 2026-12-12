//! Persistent cache of the dynamic HDR metadata extractions (DV RPU /
//! HDR10+ JSON). Extracting with `dovi_tool` or `hdr10plus_tool` takes a
//! few real seconds on long files and the result depends only on the
//! source and the tool, so the same source re-encoded twice (or with a
//! different CRF) does not need to pay for it again.
//!
//! Files live in `data/hdrcache/` (portable, next to the exe): one data
//! file plus one small JSON stamp per entry. An entry is valid only while
//! the source's size + mtime **and** the tool's size + mtime are
//! unchanged - a cheap `stat`, never a tool run. Cache files are **never**
//! deleted automatically (they stay useful across profiles and settings);
//! the Tools page has a manual "Clear metadata cache" button.
//!
//! Only the *raw* extraction is cached: the Dolby Vision crop guard
//! rewrites the L5 metadata per crop, and that per-crop result is never
//! written back here (it is only valid for the crop that produced it).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Which layer an entry holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerKind {
    /// Dolby Vision RPU (`dovi_tool extract`).
    DolbyVisionRpu,
    /// Dolby Vision RPU converted profile 5 → 8.1 (`dovi_tool editor`,
    /// mode 3). Separate from the raw extraction: the same source's two
    /// RPUs are different files, and an old raw entry must never be
    /// served for a P5 source that needs the conversion.
    DolbyVisionRpu81,
    /// HDR10+ JSON (`hdr10plus_tool extract`).
    Hdr10PlusJson,
}

impl LayerKind {
    /// File name stem + extension of the cached data file.
    fn file_name(self, hash: &str) -> String {
        match self {
            Self::DolbyVisionRpu => format!("dovi-{hash}.rpu"),
            Self::DolbyVisionRpu81 => format!("dovi-p81-{hash}.rpu"),
            Self::Hdr10PlusJson => format!("hdr10plus-{hash}.json"),
        }
    }
}

/// The stamp written next to each cached file: everything a lookup must
/// find unchanged to reuse the entry. Paths are stored verbatim (a
/// differently-typed path is treated as a different source: conservative,
/// never a wrong reuse).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// The source the metadata was extracted from.
    pub source: PathBuf,
    pub source_size: u64,
    /// Source mtime as (secs, nanos) since the UNIX epoch (JSON-friendly).
    pub source_mtime: (u64, u32),
    /// Tool binary identity (a tool update must invalidate).
    pub tool: PathBuf,
    pub tool_size: u64,
    pub tool_mtime: (u64, u32),
}

/// FNV-1a 64-bit: a tiny, stable (version-independent) hash for turning
/// a path into a file name. This is not a security primitive - a hit is
/// only ever trusted after `Entry` matches the real files, so even a hash
/// collision cannot serve wrong data. Shared with `graincache`.
pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in bytes {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn source_hash(source: &Path) -> String {
    format!("{:016x}", fnv1a64(source.as_os_str().as_encoded_bytes()))
}

pub(crate) fn stamp_path(data_path: &Path) -> PathBuf {
    let mut s = data_path.as_os_str().to_os_string();
    s.push(".json");
    PathBuf::from(s)
}

/// (size, mtime-secs, mtime-nanos) of a file, as the stamps record them.
/// Shared with `graincache`.
pub(crate) fn stamp_of(path: &Path) -> std::io::Result<(u64, u64, u32)> {
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a file",
        ));
    }
    let mtime = meta.modified()?;
    let d = mtime
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default(); // pre-epoch times never come from NTFS
    Ok((meta.len(), d.as_secs(), d.subsec_nanos()))
}

fn entry_matches(e: &Entry, source: &Path, tool: &Path) -> bool {
    let (Ok((src_size, src_secs, src_nanos)), Ok((tool_size, tool_secs, tool_nanos))) =
        (stamp_of(source), stamp_of(tool))
    else {
        return false; // source or tool vanished: not usable anyway
    };
    e.source == source
        && e.source_size == src_size
        && e.source_mtime == (src_secs, src_nanos)
        && e.tool == tool
        && e.tool_size == tool_size
        && e.tool_mtime == (tool_secs, tool_nanos)
}

/// Returns the cached data file when a still-valid entry exists for this
/// exact `(source, tool)` pair, `None` otherwise (missing, corrupt stamp,
/// or any size/mtime changed). Never touches the tool.
pub fn lookup(cache_dir: &Path, kind: LayerKind, source: &Path, tool: &Path) -> Option<PathBuf> {
    let data = cache_dir.join(kind.file_name(&source_hash(source)));
    let stamp = std::fs::read_to_string(stamp_path(&data)).ok()?;
    let entry: Entry = serde_json::from_str(&stamp).ok()?;
    if !entry_matches(&entry, source, tool) {
        return None;
    }
    // The stamp can outlive the data file only through manual meddling;
    // check before handing the path out.
    data.is_file().then_some(data)
}

/// Copies a fresh extraction into the cache and writes its stamp. Returns
/// the cache path the encoder should read. A failed copy or stamp leaves
/// no half-entry the next run could trust (the stamp is written last, and
/// a data file without a stamp is never served).
pub fn store(
    cache_dir: &Path,
    kind: LayerKind,
    source: &Path,
    tool: &Path,
    extracted: &Path,
) -> std::io::Result<PathBuf> {
    let (source_size, source_mtime) = {
        let (size, secs, nanos) = stamp_of(source)?;
        (size, (secs, nanos))
    };
    let (tool_size, tool_mtime) = {
        let (size, secs, nanos) = stamp_of(tool)?;
        (size, (secs, nanos))
    };
    std::fs::create_dir_all(cache_dir)?;
    let data = cache_dir.join(kind.file_name(&source_hash(source)));
    // Copy to a name no lookup reads, then rename: a reader (or a crash)
    // never sees a half-written file under the real name.
    let tmp = cache_dir.join(format!(
        "{}.tmp-{}",
        kind.file_name(&source_hash(source)),
        std::process::id()
    ));
    std::fs::copy(extracted, &tmp)?;
    std::fs::rename(&tmp, &data)?;
    let entry = Entry {
        source: source.to_path_buf(),
        source_size,
        source_mtime,
        tool: tool.to_path_buf(),
        tool_size,
        tool_mtime,
    };
    std::fs::write(
        stamp_path(&data),
        serde_json::to_vec_pretty(&entry).map_err(std::io::Error::other)?,
    )?;
    Ok(data)
}

/// Deletes every cached entry (data + stamps). Returns the number of
/// data files removed. The folder itself stays (empty): it is the app's
/// own data folder, not user content.
pub fn clear(cache_dir: &Path) -> std::io::Result<usize> {
    let mut removed = 0;
    match std::fs::read_dir(cache_dir) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let path = entry.path();
                let is_entry =
                    path.is_file() && (path.extension().is_some_and(|e| e == "rpu" || e == "json"));
                if !is_entry {
                    continue;
                }
                if std::fs::remove_file(&path).is_ok()
                    && path.extension().is_some_and(|e| e == "rpu")
                {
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
                "essencoder-hdrcache-{name}-{}-{}",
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
        tool: PathBuf,
        cache: PathBuf,
    }
    fn fixture(name: &str) -> Fixture {
        let tmp = TmpDir::new(name);
        let source = tmp.0.join("movie.mkv");
        let tool = tmp.0.join("dovi_tool.exe");
        let cache = tmp.0.join("hdrcache");
        write(&source, b"mkv bytes");
        write(&tool, b"tool v1");
        Fixture {
            tmp,
            source,
            tool,
            cache,
        }
    }

    #[test]
    fn keys_are_stable_and_path_specific() {
        // Same path -> same name (a re-run finds its own entry)...
        let a = source_hash(Path::new(r"C:\v\Movie.mkv"));
        assert_eq!(a, source_hash(Path::new(r"C:\v\Movie.mkv")));
        // ...different paths -> different names.
        assert_ne!(a, source_hash(Path::new(r"C:\v\movie.mkv")));
        assert!(LayerKind::DolbyVisionRpu
            .file_name("ab")
            .starts_with("dovi-ab"));
        assert!(LayerKind::Hdr10PlusJson
            .file_name("ab")
            .starts_with("hdr10plus-ab"));
    }

    #[test]
    fn store_then_lookup_reuses_the_extraction() {
        let f = fixture("reuse");
        let extracted = f.tmp.0.join("out.rpu");
        write(&extracted, b"rpu payload");
        assert!(lookup(&f.cache, LayerKind::DolbyVisionRpu, &f.source, &f.tool).is_none());
        let cached = store(
            &f.cache,
            LayerKind::DolbyVisionRpu,
            &f.source,
            &f.tool,
            &extracted,
        )
        .unwrap();
        assert_eq!(std::fs::read(&cached).unwrap(), b"rpu payload");
        assert_eq!(
            lookup(&f.cache, LayerKind::DolbyVisionRpu, &f.source, &f.tool).as_deref(),
            Some(cached.as_path())
        );
        // The other layer never reads this entry.
        assert!(lookup(&f.cache, LayerKind::Hdr10PlusJson, &f.source, &f.tool).is_none());
        // ... and neither does the converted-P5 variant (own file name).
        assert!(lookup(&f.cache, LayerKind::DolbyVisionRpu81, &f.source, &f.tool).is_none());
    }

    #[test]
    fn a_changed_source_invalidates_the_entry() {
        let f = fixture("src-change");
        let extracted = f.tmp.0.join("out.rpu");
        write(&extracted, b"rpu payload");
        let cached = store(
            &f.cache,
            LayerKind::DolbyVisionRpu,
            &f.source,
            &f.tool,
            &extracted,
        )
        .unwrap();
        // A newer mtime at the same size (a re-mux keeps the size all the
        // time): tested by editing the stamp, std cannot set an mtime.
        let stamp_file = stamp_path(&cached);
        let mut entry: Entry =
            serde_json::from_str(&std::fs::read_to_string(&stamp_file).unwrap()).unwrap();
        entry.source_mtime.0 += 1;
        std::fs::write(&stamp_file, serde_json::to_vec(&entry).unwrap()).unwrap();
        assert!(lookup(&f.cache, LayerKind::DolbyVisionRpu, &f.source, &f.tool).is_none());
        // And a plain size change too.
        write(&f.source, b"bigger mkv bytes");
        assert!(lookup(&f.cache, LayerKind::DolbyVisionRpu, &f.source, &f.tool).is_none());
    }

    #[test]
    fn a_updated_tool_invalidates_the_entry() {
        let f = fixture("tool-change");
        let extracted = f.tmp.0.join("out.rpu");
        write(&extracted, b"rpu payload");
        store(
            &f.cache,
            LayerKind::DolbyVisionRpu,
            &f.source,
            &f.tool,
            &extracted,
        )
        .unwrap();
        // The Tools updater replaced dovi_tool: its output may differ.
        write(&f.tool, b"tool v2 longer");
        assert!(lookup(&f.cache, LayerKind::DolbyVisionRpu, &f.source, &f.tool).is_none());
    }

    #[test]
    fn a_differently_typed_path_is_a_miss_not_a_wrong_hit() {
        let f = fixture("case");
        let extracted = f.tmp.0.join("out.rpu");
        write(&extracted, b"rpu payload");
        store(
            &f.cache,
            LayerKind::DolbyVisionRpu,
            &f.source,
            &f.tool,
            &extracted,
        )
        .unwrap();
        let upper = PathBuf::from(f.source.to_string_lossy().to_uppercase());
        assert!(lookup(&f.cache, LayerKind::DolbyVisionRpu, &upper, &f.tool).is_none());
    }

    #[test]
    fn a_data_file_without_a_stamp_is_never_served() {
        let f = fixture("no-stamp");
        std::fs::create_dir_all(&f.cache).unwrap();
        write(&f.cache.join("manual.rpu"), b"orphan");
        assert!(lookup(&f.cache, LayerKind::DolbyVisionRpu, &f.source, &f.tool).is_none());
    }

    #[test]
    fn clear_removes_the_cache_and_survives_an_absent_folder() {
        let f = fixture("clear");
        // Nothing cached yet: not an error, zero removed.
        assert_eq!(clear(&f.cache).unwrap(), 0);
        let extracted = f.tmp.0.join("out.rpu");
        write(&extracted, b"rpu payload");
        store(
            &f.cache,
            LayerKind::DolbyVisionRpu,
            &f.source,
            &f.tool,
            &extracted,
        )
        .unwrap();
        assert!(lookup(&f.cache, LayerKind::DolbyVisionRpu, &f.source, &f.tool).is_some());
        assert_eq!(clear(&f.cache).unwrap(), 1);
        assert!(lookup(&f.cache, LayerKind::DolbyVisionRpu, &f.source, &f.tool).is_none());
        // Data and stamp both gone.
        let left: Vec<_> = std::fs::read_dir(&f.cache).unwrap().flatten().collect();
        assert!(left.is_empty(), "{left:?}");
    }
}
