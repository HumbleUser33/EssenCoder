//! Download, checksum, extract and activate a release archive.
//!
//! Zip archives are extracted with the `zip` crate; `.tar.xz` / `.tar.gz`
//! with Windows' built-in `tar.exe` (bsdtar, present on Windows 10+);
//! a raw `.dll` / `.exe` asset is activated as-is.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

use crate::gh;
use crate::update::{InstalledInfo, UpdatePlan};

pub struct InstallReport {
    pub tool_id: String,
    pub tag: String,
    pub sha256: String,
    pub install_dir: PathBuf,
}

/// Full install flow for one plan. `on_progress(bytes)` is forwarded from
/// the download. Steps: download to `data/downloads`, sha256, extract to
/// a staging folder, swap it in as `tools/<install_dir>`, record metadata.
pub fn install_release(
    plan: &UpdatePlan,
    tools_root: &Path,
    data_dir: &Path,
    on_progress: &mut dyn FnMut(u64),
) -> Result<InstallReport> {
    let downloads = data_dir.join("downloads");
    std::fs::create_dir_all(&downloads)?;
    // The plan's name is already sanitized where the plan is built; doing it
    // again here keeps a hand-built `UpdatePlan` from writing outside
    // `data/downloads`.
    let archive = downloads.join(safe_asset_name(&plan.asset_name)?);

    let bytes = gh::download(&plan.url, &archive, on_progress)
        .with_context(|| format!("downloading {}", plan.asset_name))?;
    if plan.size > 0 && bytes != plan.size {
        bail!(
            "download incomplete for {}: got {bytes} of {} bytes",
            plan.asset_name,
            plan.size
        );
    }
    let sha256 = sha256_of_file(&archive)?;

    let target = tools_root.join(&plan.install_dir);
    let staging = tools_root.join(format!(".staging-{}", plan.tool_id));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;

    let extract_result = extract(&archive, &staging);
    if let Err(err) = extract_result {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(err);
    }
    // Nothing moves into `tools/` before the tree is proven to be what it
    // claims (see `assert_tree_contained`).
    if let Err(err) = assert_tree_contained(&staging) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(err);
    }

    activate(&staging, &target)?;

    std::fs::remove_file(&archive).ok();

    let installed = InstalledInfo {
        tool_id: plan.tool_id.clone(),
        tag: plan.latest_tag.clone(),
        asset: plan.asset_name.clone(),
        sha256: sha256.clone(),
        installed_at: now_utc_ish(),
        binaries: InstalledInfo::hash_binaries(tools_root, &plan.install_dir, &plan.binaries),
    };
    installed.write(tools_root, &plan.install_dir)?;

    Ok(InstallReport {
        tool_id: plan.tool_id.clone(),
        tag: plan.latest_tag.clone(),
        sha256,
        install_dir: target,
    })
}

/// `sha256 <file>` as lowercase hex.
pub(crate) fn sha256_of_file(path: &Path) -> Result<String> {
    use std::io::Read;
    let mut file =
        std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 128 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn extract(archive: &Path, dest: &Path) -> Result<()> {
    let name = archive
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if name.ends_with(".zip") {
        extract_zip(archive, dest)
    } else if name.ends_with(".tar.xz")
        || name.ends_with(".tar.gz")
        || name.ends_with(".tar")
        || name.ends_with(".7z")
    {
        // bsdtar sniffs the format from the content, so the MKVToolNix
        // portable `.7z` extracts here exactly like a `.tar.xz` (measured).
        extract_with_bsdtar(archive, dest)
    } else if name.ends_with(".dll") || name.ends_with(".exe") {
        // Some releases ship the raw binary directly (FFT3dNeoCL v1.1 is
        // just `fft3dneocl.dll`): the download is already the payload.
        std::fs::copy(archive, dest.join(&name))
            .map(|_| ())
            .with_context(|| format!("staging raw binary {name}"))
    } else {
        bail!("unsupported archive format: {name} (supports .zip, .tar.xz and .7z)")
    }
}

fn extract_zip(archive: &Path, dest: &Path) -> Result<()> {
    let file = std::fs::File::open(archive)?;
    let mut zip = zip::ZipArchive::new(file).context("open zip archive")?;
    // `extract` sanitizes entry paths (rejects traversal / absolute).
    zip.extract(dest).context("extracting zip archive")?;
    Ok(())
}

fn extract_with_bsdtar(archive: &Path, dest: &Path) -> Result<()> {
    let mut cmd = std::process::Command::new("tar");
    cmd.arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(dest)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null());
    let status = essencoder_runner::run_status(&mut cmd)
        .context("running tar.exe (bsdtar) - is Windows 10+ installed correctly?")?;
    if !status.success() {
        bail!("tar failed extracting {}", archive.display());
    }
    Ok(())
}

/// The plain file name of a release asset.
///
/// Asset names arrive from the release API (or are built locally for the
/// `web:` source). One carrying a path - `../../EssenCoder.exe` - would be
/// written outside `data/downloads`, and the manifest's `asset_glob` is not
/// a guard for the three patterns that start with `*` (a leading `*` matches
/// `../` too). Reduce to the last component and re-check it.
pub(crate) fn safe_asset_name(name: &str) -> Result<String> {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default().trim();
    if last.is_empty() || last == "." || last == ".." || last.contains(':') || last.contains('\0') {
        bail!("release asset name {name:?} is not a plain file name");
    }
    Ok(last.to_string())
}

/// Lowercased string form of a canonical path, without a trailing separator.
/// Windows paths are case-insensitive, so the containment test compares
/// lowercased forms; on Unix the case is kept by the OS and the lowercase
/// key stays a valid injective prefix test for our own paths.
fn path_key(p: &Path) -> String {
    p.to_string_lossy()
        .to_lowercase()
        .trim_end_matches(['/', '\\'])
        .to_string()
}

/// True when `entry` is `root` itself or sits under it. Both must already be
/// canonical (symlinks and `..` resolved by `std::fs::canonicalize`).
fn path_within(root: &Path, entry: &Path) -> bool {
    let (r, e) = (path_key(root), path_key(entry));
    e == r || e.starts_with(&format!("{r}{}", std::path::MAIN_SEPARATOR))
}

/// Refuse to activate an extracted tree that is not what it looks like.
///
/// Zip entries are sanitized by the `zip` crate itself (`file_name_sanitized`
/// rejects traversal, drive prefixes and reserved names), but `.7z` and
/// `.tar.*` are unpacked by Windows' own `tar.exe`, and `activate` then moves
/// the whole tree into `tools/` - which the app subsequently executes. So
/// before that move, every entry must (a) not be a symbolic link (no upstream
/// tool archive needs one, and a link is how an extraction escapes a folder),
/// and (b) still resolve inside the staging folder once canonicalized, which
/// also covers a junction pointing elsewhere. A directory cycle is impossible
/// once links are rejected, so the stack walk terminates.
fn assert_tree_contained(root: &Path) -> Result<()> {
    let root = std::fs::canonicalize(root)
        .with_context(|| format!("canonicalizing {}", root.display()))?;
    let mut dirs = vec![root.clone()];
    while let Some(dir) = dirs.pop() {
        for entry in
            std::fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))?
        {
            let path = entry?.path();
            if std::fs::symlink_metadata(&path)
                .with_context(|| format!("inspecting {}", path.display()))?
                .file_type()
                .is_symlink()
            {
                bail!(
                    "the archive contains a symbolic link ({}), which EssenCoder will not install",
                    path.display()
                );
            }
            let canon = std::fs::canonicalize(&path)
                .with_context(|| format!("canonicalizing {}", path.display()))?;
            if !path_within(&root, &canon) {
                bail!(
                    "the archive escapes its staging folder ({} inside {})",
                    path.display(),
                    root.display()
                );
            }
            if canon.is_dir() {
                dirs.push(canon);
            }
        }
    }
    Ok(())
}

/// Move the extracted payload into place. If the staging folder holds a
/// single top-level directory, its content is what gets activated.
/// The old directory is renamed to `.old-<id>` and removed best-effort.
pub(crate) fn activate(staging: &Path, target: &Path) -> Result<()> {
    let payload = single_root_child(staging).unwrap_or_else(|| staging.to_path_buf());

    let old = target.with_file_name(format!(
        "{}.old",
        target
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "tool".to_string())
    ));
    if target.exists() {
        let _ = std::fs::remove_dir_all(&old);
        std::fs::rename(target, &old).with_context(|| {
            format!(
                "cannot replace {}: close any running encode first",
                target.display()
            )
        })?;
    }
    std::fs::create_dir_all(
        target
            .parent()
            .context("install target has no parent directory")?,
    )?;
    std::fs::rename(&payload, target)
        .with_context(|| format!("activating {} -> {}", payload.display(), target.display()))?;
    let _ = std::fs::remove_dir_all(&old);
    let _ = std::fs::remove_dir_all(staging);
    Ok(())
}

fn single_root_child(dir: &Path) -> Option<PathBuf> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir).ok()? {
        entries.push(entry.ok()?.path());
    }
    if entries.len() == 1 && entries[0].is_dir() {
        Some(entries.remove(0))
    } else {
        None
    }
}

/// Minimal UTC timestamp without pulling in chrono: "2026-12-04T15:30:00Z".
pub fn now_utc_ish() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (days, secs_of_day) = (secs / 86_400, secs % 86_400);
    let (y, m, d) = civil_from_days(days as i64);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60
    )
}

/// Howard Hinnant's civil_from_days algorithm (public domain).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_and_calendar() {
        // 2000-01-01 is the leap epoch used in the algorithm.
        let (y, m, d) = civil_from_days(0); // 1970-01-01
        assert_eq!((y, m, d), (1970, 1, 1));
        let (y, m, d) = civil_from_days(20_791); // 2026-12-04
        assert_eq!((y, m, d), (2026, 12, 4));
        let s = now_utc_ish();
        assert!(s.ends_with('Z') && s.len() == 20, "got {s}");
    }

    #[test]
    fn sha256_of_known_content() {
        let dir = std::env::temp_dir().join("essencoder-sha-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        std::fs::write(&path, b"abc").unwrap();
        // Well-known NIST test vector.
        assert_eq!(
            sha256_of_file(&path).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn single_root_detection() {
        let dir = std::env::temp_dir().join("essencoder-single-root");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("only")).unwrap();
        assert_eq!(single_root_child(&dir).unwrap(), dir.join("only"));
        std::fs::create_dir_all(dir.join("second")).unwrap();
        assert!(single_root_child(&dir).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_asset_name_is_reduced_to_its_plain_file_name() {
        assert_eq!(safe_asset_name("ffmpeg.zip").unwrap(), "ffmpeg.zip");
        // A name carrying a path loses the path (the file would otherwise be
        // written outside data/downloads).
        assert_eq!(safe_asset_name("../../evil.zip").unwrap(), "evil.zip");
        assert_eq!(safe_asset_name("a\\b\\c.zip").unwrap(), "c.zip");
        for bad in ["", "   ", "../", "..", "C:x", "a\0.zip"] {
            assert!(safe_asset_name(bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn containment_needs_the_folder_itself_not_a_string_prefix() {
        let tools = Path::new(if cfg!(windows) {
            r"C:\v\tools"
        } else {
            "/v/tools"
        });
        let root = tools.join(".staging-ffmpeg");
        assert!(path_within(&root, &root), "the root contains itself");
        assert!(path_within(&root, &root.join("bin").join("ffmpeg.exe")));
        assert!(!path_within(&root, tools), "the parent is not inside");
        assert!(!path_within(&root, &tools.join("elsewhere").join("x.dll")));
        // The trap this exists for: a sibling whose NAME starts with the
        // staging name must not pass a naive starts_with test.
        assert!(!path_within(
            &root,
            &tools.join(".staging-ffmpeg-x").join("payload.exe")
        ));
    }

    #[test]
    fn an_extracted_tree_must_stay_in_staging() {
        let dir = std::env::temp_dir().join("essencoder-install-contained");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join("bin").join("ffmpeg.exe"), b"exe").unwrap();
        assert!(
            assert_tree_contained(&dir).is_ok(),
            "an ordinary nested tree is fine"
        );

        // A symbolic link is refused outright: no tool archive needs one,
        // and it is the classic way out of a staging folder. Creating links
        // needs a privilege on Windows, so an impossibility here is skipped.
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file("bin/ffmpeg.exe", dir.join("link.dll"));
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink("bin/ffmpeg.exe", dir.join("link.dll"));
        match made {
            Ok(()) => {
                let err = assert_tree_contained(&dir).unwrap_err().to_string();
                assert!(err.contains("symbolic link"), "{err}");
            }
            Err(err) => eprintln!("skipping the symlink half of the test: {err}"),
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn raw_dll_asset_is_staged_as_is() {
        let dir = std::env::temp_dir().join("essencoder-raw-dll");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("staging")).unwrap();
        let archive = dir.join("fft3dneocl.dll");
        std::fs::write(&archive, b"dll-bytes").unwrap();
        extract(&archive, &dir.join("staging")).unwrap();
        assert_eq!(
            std::fs::read(dir.join("staging/fft3dneocl.dll")).unwrap(),
            b"dll-bytes"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
