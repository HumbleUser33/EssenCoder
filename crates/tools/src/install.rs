//! Download, checksum, extract and activate a release archive.
//!
//! Zip archives are extracted with the `zip` crate; `.tar.xz` / `.tar.gz`
//! with Windows' built-in `tar.exe` (bsdtar, present on Windows 10+);
//! a raw `.dll` / `.exe` asset is activated as-is.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};

use crate::gh;
use crate::pins::{self, Decision, UnknownFingerprint};
use crate::update::{InstalledInfo, UpdatePlan};

/// What said the bytes were right, before anything was unpacked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    /// A fingerprint this build ships with, or the project's own checksum.
    Verified(pins::Verified),
    /// Nothing vouched for it and the user confirmed the printed sha256.
    UserConfirmed,
}

impl Trust {
    /// Wording for the log line.
    pub fn label(self) -> String {
        match self {
            Trust::Verified(v) => format!("verified against {}", v.label()),
            Trust::UserConfirmed => "accepted because you confirmed this fingerprint".to_string(),
        }
    }
}

#[derive(Debug)]
pub struct InstallReport {
    pub tool_id: String,
    pub tag: String,
    pub sha256: String,
    pub verified: Trust,
    pub install_dir: PathBuf,
}

/// Where a downloaded artifact waits: `data/downloads/<asset name>`.
fn archive_path(data_dir: &Path, asset_name: &str) -> Result<PathBuf> {
    let downloads = data_dir.join("downloads");
    std::fs::create_dir_all(&downloads)?;
    // The plan's name is already sanitized where the plan is built; doing it
    // again here keeps a hand-built `UpdatePlan` from writing outside
    // `data/downloads`.
    Ok(downloads.join(safe_asset_name(asset_name)?))
}

/// Full install flow for one plan. `on_progress(bytes)` is forwarded from the
/// download, `on_log` receives what the verification did. Steps: download to
/// `data/downloads`, **verify the fingerprint**, extract to a staging folder,
/// check the tree is contained, swap it in as `tools/<install_dir>`, record
/// metadata.
///
/// An artifact with no known fingerprint is NOT installed: the error is an
/// [`UnknownFingerprint`] carrying its sha256, and the downloaded file is kept
/// so [`install_confirmed`] can finish without downloading 100 MB twice.
pub fn install_release(
    plan: &UpdatePlan,
    tools_root: &Path,
    data_dir: &Path,
    on_progress: &mut dyn FnMut(u64),
    on_log: &mut dyn FnMut(&str),
) -> Result<InstallReport> {
    let archive = archive_path(data_dir, &plan.asset_name)?;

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
    let trust = match verify(plan, &sha256, on_log) {
        Ok(trust) => trust,
        Err(err) => {
            let unknown = err.downcast_ref::<UnknownFingerprint>().is_some();
            if !unknown {
                // A refused artifact never stays around and was never
                // unpacked; the message says why. An unknown one is kept
                // deliberately: the user may still confirm this exact file.
                let _ = std::fs::remove_file(&archive);
            }
            return Err(err);
        }
    };
    finish(plan, tools_root, &archive, sha256, trust)
}

/// Second half of the flow, after the user confirmed an unknown fingerprint.
/// The confirmed sha256 must still be the sha256 of the kept file: if the
/// bytes moved underneath us, something else wrote into `data/downloads` and
/// the install stops rather than re-deciding.
pub fn install_confirmed(
    plan: &UpdatePlan,
    tools_root: &Path,
    data_dir: &Path,
    confirmed_sha256: &str,
) -> Result<InstallReport> {
    let archive = archive_path(data_dir, &plan.asset_name)?;
    if !archive.is_file() {
        bail!(
            "{} is no longer in data/downloads - run the install again to download it",
            plan.asset_name
        );
    }
    let sha256 = sha256_of_file(&archive)?;
    if !sha256.eq_ignore_ascii_case(confirmed_sha256.trim()) {
        let _ = std::fs::remove_file(&archive);
        bail!(
            "the downloaded file is no longer the one you confirmed ({sha256} now, you confirmed \
             {confirmed_sha256}) - refusing, run the install again"
        );
    }
    finish(plan, tools_root, &archive, sha256, Trust::UserConfirmed)
}

/// Drop a kept-but-declined download (the user cancelled the confirm step).
pub fn discard_download(plan: &UpdatePlan, data_dir: &Path) {
    if let Ok(archive) = archive_path(data_dir, &plan.asset_name) {
        let _ = std::fs::remove_file(&archive);
    }
}

fn finish(
    plan: &UpdatePlan,
    tools_root: &Path,
    archive: &Path,
    sha256: String,
    trust: Trust,
) -> Result<InstallReport> {
    let target = tools_root.join(&plan.install_dir);
    let staging = tools_root.join(format!(".staging-{}", plan.tool_id));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;

    let extract_result = extract(archive, &staging);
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

    std::fs::remove_file(archive).ok();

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
        verified: trust,
        install_dir: target,
    })
}

/// What the bytes that arrived are allowed to be, judged **before** anything
/// is unpacked (see [`crate::pins`]). `log` narrates the decision so a
/// refusal is never a mystery in the app log.
fn verify(plan: &UpdatePlan, sha256: &str, log: &mut dyn FnMut(&str)) -> Result<Trust> {
    let pinned = pins::Pins::embedded().expected(&plan.tool_id, &plan.latest_tag, &plan.asset_name);
    // The pin is the value an attacker cannot change, so when one exists no
    // file the release itself publishes is even fetched.
    let upstream = match (pinned.is_none(), &plan.checksum_asset, &plan.checksum_url) {
        (true, Some(name), Some(url)) => match fetch_checksum(url, &plan.asset_name) {
            Ok(Some(expected)) => Some(expected),
            Ok(None) => {
                log(&format!(
                    "{} does not name {} - falling back to asking you",
                    name, plan.asset_name
                ));
                None
            }
            Err(err) => {
                // No verdict from upstream: not a green light either.
                log(&format!(
                    "could not read {name} ({err:#}) - falling back to asking you"
                ));
                None
            }
        },
        (true, _, _) => {
            log("this project publishes no checksum for this artifact");
            None
        }
        (false, _, _) => None,
    };
    decide(plan, sha256, pinned, upstream.as_deref())
}

/// The pure half of [`verify`], so every branch is unit-tested.
fn decide(
    plan: &UpdatePlan,
    sha256: &str,
    pinned: Option<&str>,
    upstream: Option<&str>,
) -> Result<Trust> {
    match pins::judge(pinned, upstream, sha256) {
        Decision::Accepted(verified) => Ok(Trust::Verified(verified)),
        Decision::Mismatch(m) => bail!(
            "FINGERPRINT MISMATCH for {} ({}): expected {} by {}, the file that arrived is {} - \
             it was not installed",
            plan.asset_name,
            plan.latest_tag,
            m.expected,
            m.source,
            sha256
        ),
        Decision::Unknown => Err(UnknownFingerprint {
            tool_id: plan.tool_id.clone(),
            asset: plan.asset_name.clone(),
            sha256: sha256.to_string(),
        }
        .into()),
    }
}

/// The sha256 a project's own checksum file claims for `asset` (`None` when
/// the file simply does not mention it).
fn fetch_checksum(url: &str, asset: &str) -> Result<Option<String>> {
    // 1 MiB is generous: the largest measured one (BtbN, every build of a
    // rolling release) is a few hundred KB.
    let bytes = gh::download_bytes(url, 1024 * 1024)?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(pins::parse_checksums(&text, asset))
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
    fn a_pinned_hit_and_a_miss_and_nothing_known_decide_differently() {
        let plan = UpdatePlan {
            tool_id: "dovi_tool".into(),
            display_name: "dovi_tool (Dolby Vision)".into(),
            action: "update",
            current_version: None,
            current_tag: None,
            latest_tag: "1.7.2".into(),
            asset_name: "dovi_tool-1.7.2-x86_64-pc-windows-msvc.zip".into(),
            url: "https://example.invalid/a.zip".into(),
            size: 900_000,
            install_dir: "dovi_tool".into(),
            binaries: vec!["dovi_tool.exe".into()],
            checksum_asset: None,
            checksum_url: None,
        };
        // A pin this build carries, matching: installed, and the log says where
        // the expectation came from.
        let ok = decide(&plan, "aa", Some("AA"), None).unwrap();
        assert_eq!(ok, Trust::Verified(pins::Verified::Pinned));
        assert!(
            ok.label().contains("shipped with EssenCoder"),
            "{}",
            ok.label()
        );
        // A pin, not matching: a hard refusal naming both values.
        let err = decide(&plan, "bb", Some("aa"), Some("bb"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("FINGERPRINT MISMATCH"), "{err}");
        assert!(err.contains("expected aa"), "{err}");
        assert!(err.contains("the file that arrived is bb"), "{err}");
        // Nothing known at all: the typed error the app turns into its
        // confirm step (and `install_release` keeps the file for).
        let err = decide(&plan, "cc", None, None).unwrap_err();
        let unknown = err
            .downcast_ref::<UnknownFingerprint>()
            .expect("the unknown case must carry its own type");
        assert_eq!(unknown.sha256, "cc");
        assert!(format!("{unknown}").contains("no fingerprint"), "{unknown}");
        // The upstream-only path is reported with its own wording.
        let ok = decide(&plan, "dd", None, Some("dd")).unwrap();
        assert_eq!(ok, Trust::Verified(pins::Verified::Upstream));
        assert!(ok.label().contains("checksum file"), "{}", ok.label());
    }

    #[test]
    fn confirming_installs_the_kept_file_and_only_that_file() {
        let dir = std::env::temp_dir().join("essencoder-confirm");
        let _ = std::fs::remove_dir_all(&dir);
        let data = dir.join("data");
        let plan = UpdatePlan {
            tool_id: "dovi_tool".into(),
            display_name: "dovi_tool (Dolby Vision)".into(),
            action: "install",
            current_version: None,
            current_tag: None,
            latest_tag: "1.7.2".into(),
            asset_name: "dovi_tool.zip".into(),
            url: "https://example.invalid/a.zip".into(),
            size: 3,
            install_dir: "dovi_tool".into(),
            binaries: vec!["dovi_tool.exe".into()],
            checksum_asset: None,
            checksum_url: None,
        };
        // No file on disk (the user let it expire / cleaned data/): say so.
        let err = install_confirmed(&plan, &dir.join("tools"), &data, "aa")
            .unwrap_err()
            .to_string();
        assert!(err.contains("no longer in data/downloads"), "{err}");

        // A different file arrived since the question was asked: refuse, and
        // do not leave the surprising bytes behind.
        std::fs::create_dir_all(data.join("downloads")).unwrap();
        let kept = data.join("downloads").join("dovi_tool.zip");
        std::fs::write(&kept, b"new").unwrap();
        let other = sha256_of_file(&kept).unwrap();
        let err = install_confirmed(&plan, &dir.join("tools"), &data, "aa")
            .unwrap_err()
            .to_string();
        assert!(err.contains("no longer the one you confirmed"), "{err}");
        assert!(!kept.exists(), "a refused file is deleted");

        // The confirmed bytes are still there: the sha check passes (the
        // install then fails on the fake archive, which is the point - the
        // hash gate is what this test covers, and `other` proves it).
        std::fs::write(&kept, b"new").unwrap();
        let err = install_confirmed(&plan, &dir.join("tools"), &data, &other).unwrap_err();
        assert!(
            !err.to_string().contains("confirmed"),
            "the hash must pass: {err}"
        );
        std::fs::remove_dir_all(&dir).ok();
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
