//! Update checking: pick the right release asset for this machine and
//! decide whether an update (or first install) is available.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use essencoder_core::{AppSettings, ToolInfo, ToolManifest};
use serde::{Deserialize, Serialize};

use crate::discover::ToolStatus;
use crate::gh::{self, GhAsset, GhRelease};

/// Written next to the installed binaries (`.installed.json`) so we know
/// exactly which release we are running - tags are not always semver.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledInfo {
    pub tool_id: String,
    pub tag: String,
    pub asset: String,
    /// sha256 of the downloaded archive (hex, lowercase).
    pub sha256: String,
    pub installed_at: String,
    /// sha256 (hex) of every manifest binary right after install, keyed by
    /// the manifest-relative name. Lets a scan notice files the user swapped
    /// by hand (plugin DLLs carry no version to compare against). Absent in
    /// records written by older versions, which then stay trusted.
    #[serde(default)]
    pub binaries: BTreeMap<String, String>,
}

impl InstalledInfo {
    pub fn path(tools_root: &Path, install_dir: &str) -> PathBuf {
        tools_root.join(install_dir).join(".installed.json")
    }

    pub fn read(tools_root: &Path, install_dir: &str) -> Option<Self> {
        let text = std::fs::read_to_string(Self::path(tools_root, install_dir)).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn write(&self, tools_root: &Path, install_dir: &str) -> Result<()> {
        let path = Self::path(tools_root, install_dir);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }

    /// Hash the current bytes of the manifest binaries under
    /// `tools/<install_dir>` (a missing file is skipped, never fatal).
    pub fn hash_binaries(
        tools_root: &Path,
        install_dir: &str,
        binaries: &[String],
    ) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for name in binaries {
            let path = tools_root.join(install_dir).join(name);
            if let Ok(hash) = crate::install::sha256_of_file(&path) {
                out.insert(name.clone(), hash);
            }
        }
        out
    }

    /// True while every recorded binary hash still matches the file on
    /// disk. Nothing recorded (pre-hash installs) stays trusted.
    pub fn verify_binaries(&self, tools_root: &Path, install_dir: &str) -> bool {
        self.binaries.iter().all(|(name, hash)| {
            let path = tools_root.join(install_dir).join(name);
            crate::install::sha256_of_file(&path).is_ok_and(|h| &h == hash)
        })
    }
}

/// Adopt a manual update: the user already put new binaries in place
/// (typically a plugin DLL with no detectable version), so record the
/// latest known tag plus fresh hashes instead of downloading again.
pub fn mark_up_to_date(
    manifest: &ToolManifest,
    tools_root: &Path,
    tool_id: &str,
    tag: &str,
) -> Result<InstalledInfo> {
    let info = manifest
        .tools
        .get(tool_id)
        .with_context(|| format!("unknown tool {tool_id}"))?;
    let installed = InstalledInfo {
        tool_id: tool_id.to_string(),
        tag: tag.to_string(),
        asset: String::new(),
        sha256: String::new(),
        installed_at: crate::install::now_utc_ish(),
        binaries: InstalledInfo::hash_binaries(tools_root, &info.install_dir, &info.binaries),
    };
    installed.write(tools_root, &info.install_dir)?;
    Ok(installed)
}

/// One proposed update/install, ready to be shown to the user.
#[derive(Debug, Clone)]
pub struct UpdatePlan {
    pub tool_id: String,
    pub display_name: String,
    /// "update" when something is installed, "install" otherwise.
    pub action: &'static str,
    pub current_version: Option<String>,
    pub current_tag: Option<String>,
    pub latest_tag: String,
    pub asset_name: String,
    pub url: String,
    pub size: u64,
    /// Install directory, relative to `tools/`.
    pub install_dir: String,
    /// Manifest binary names (relative to `install_dir`), so the install
    /// can record their hashes for future verification.
    pub binaries: Vec<String>,
    /// The artifact is a whole suite and only `binaries` of it can ever be
    /// run here: after the swap, remove the rest of the folder
    /// (`install::prune_after_install`). False for every tool that ships
    /// runtime files beside its executable.
    pub prune_unlisted: bool,
    /// The release's own checksum side-car for `asset_name`
    /// (`checksums.sha256` or `<asset_name>.sha256`), when the project
    /// publishes one. The installer reads it when no fingerprint of this
    /// build covers the artifact.
    pub checksum_asset: Option<String>,
    pub checksum_url: Option<String>,
}

/// Picks the release + asset that should be installed on this machine.
/// Pure: `releases` newest-first, `variant_override` from settings.
///
/// Strategy: first non-prerelease release that has an asset matching
/// `asset_glob`; among matching assets prefer the variant override, then
/// the first `variant_hints` entry in order, then the first match.
pub(crate) fn select_asset<'a>(
    info: &ToolInfo,
    releases: &'a [GhRelease],
    variant_override: Option<&str>,
) -> Option<(&'a GhRelease, &'a GhAsset)> {
    for release in releases.iter().filter(|r| !r.prerelease) {
        let matching: Vec<&GhAsset> = release
            .assets
            .iter()
            .filter(|a| essencoder_core::version::matches_any_glob(&info.asset_glob, &a.name))
            .collect();
        if matching.is_empty() {
            continue;
        }
        let chosen = variant_override
            .and_then(|ov| matching.iter().copied().find(|a| contains_ci(&a.name, ov)))
            .or_else(|| {
                info.variant_hints.iter().find_map(|hint| {
                    matching
                        .iter()
                        .copied()
                        .find(|a| contains_ci(&a.name, hint))
                })
            })
            .unwrap_or(matching[0]);
        return Some((release, chosen));
    }
    None
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    let (h, n): (String, String) = (haystack.to_lowercase(), needle.trim().to_lowercase());
    !n.is_empty() && h.contains(&n)
}

/// Extract the CPU-variant token from a release asset name:
/// `Windows_x86-64_ffms2_icelake-server+znver5.tar.xz` -> `icelake-server+znver5`.
pub(crate) fn variant_token(asset_name: &str) -> Option<String> {
    let tail = asset_name.rsplit('_').next()?;
    let stem = tail
        .trim_end_matches(".tar.xz")
        .trim_end_matches(".tar.gz")
        .trim_end_matches(".zip");
    if stem == tail || stem.is_empty() || stem.contains(' ') {
        None
    } else {
        Some(stem.to_string())
    }
}

/// List the CPU variants offered by the newest release with matching
/// assets (deduplicated, in release order). Used by the variant picker.
pub fn list_variants(repo: &str, asset_glob: &str) -> Result<Vec<String>> {
    let releases = gh::list_releases(repo)?;
    for release in releases.iter().filter(|r| !r.prerelease) {
        let mut out: Vec<String> = Vec::new();
        for asset in release
            .assets
            .iter()
            .filter(|a| essencoder_core::version::matches_any_glob(asset_glob, &a.name))
        {
            if let Some(v) = variant_token(&asset.name) {
                if !out.contains(&v) {
                    out.push(v);
                }
            }
        }
        if !out.is_empty() {
            return Ok(out);
        }
    }
    anyhow::bail!("no release asset matches \"{asset_glob}\"")
}

/// Honest "already up to date" for an installed tool that carries **no**
/// `.installed.json` - the case of a binary shipped inside the portable
/// zip (the packager keeps the exe but the app never installed it). Then
/// the only truth available is the version the probe read from the binary
/// itself: equal to the release tag's short form means up to date, and no
/// update may be offered. A version that differs (or is missing) keeps
/// today's behavior: a plan. The comparison ignores a leading `v`
/// (`mkvmerge --version` says "v104.0", the page tags it "104.0").
pub(crate) fn version_matches_tag(version: Option<&str>, tag: &str) -> bool {
    let Some(version) = version else { return false };
    let short = essencoder_core::version::short_version(tag);
    let short = short.trim().trim_start_matches('v');
    !short.is_empty() && version.trim().trim_start_matches('v') == short
}

/// Checks every tool against GitHub and returns the applicable plans.
pub fn plan_updates(
    manifest: &ToolManifest,
    tools_root: &Path,
    statuses: &[ToolStatus],
    settings: &AppSettings,
) -> Vec<Result<UpdatePlan>> {
    manifest
        .tools
        .iter()
        .map(|(id, info)| {
            let releases = gh::list_releases(&info.repo)?;
            let status = statuses.iter().find(|s| s.id == *id);
            let installed = InstalledInfo::read(tools_root, &info.install_dir);
            let Some((release, asset)) =
                select_asset(info, &releases, settings.variant_override_for(id))
            else {
                anyhow::bail!("{}: no release asset matches \"{}\"", id, info.asset_glob);
            };
            let is_installed = status.map(|s| s.installed).unwrap_or(false);
            let recorded_match = installed
                .as_ref()
                .is_some_and(|i| i.tag == release.tag_name);
            // No install record to compare the tag against (zip-shipped
            // binary): fall back to the version the binary reports.
            let probed_match = installed.is_none()
                && version_matches_tag(
                    status.and_then(|s| s.version.as_deref()),
                    &release.tag_name,
                );
            if is_installed && (recorded_match || probed_match) {
                anyhow::bail!(
                    "{}: already up to date ({})",
                    id,
                    essencoder_core::version::short_version(&release.tag_name)
                );
            }
            // A remote string used as a file name and as the sha256 lookup
            // key: only its plain file name is kept.
            let asset_name = crate::install::safe_asset_name(&asset.name).with_context(|| {
                format!(
                    "{id}: release asset {:?} is not a plain file name",
                    asset.name
                )
            })?;
            // The side-car that can vouch for it, in the same release.
            let checksum = gh::checksum_source(&release.assets, &asset.name);
            Ok(UpdatePlan {
                tool_id: id.clone(),
                display_name: info.display_name.clone(),
                action: if is_installed { "update" } else { "install" },
                current_version: status.and_then(|s| s.version.clone()),
                current_tag: installed.map(|i| i.tag),
                latest_tag: release.tag_name.clone(),
                asset_name,
                url: asset.browser_download_url.clone(),
                size: asset.size,

                install_dir: info.install_dir.clone(),
                binaries: info.binaries.clone(),
                prune_unlisted: crate::install::prune_after_install(&info.repo, &info.binaries),
                checksum_asset: checksum.as_ref().map(|(name, _)| name.clone()),
                checksum_url: checksum.as_ref().map(|(_, url)| url.clone()),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use essencoder_core::MANIFEST_SCHEMA_VERSION;

    fn tool() -> ToolInfo {
        ToolInfo {
            display_name: "SVT-AV1-Essential".to_string(),
            repo: "Uranite/SVT-AV1-Essential-Builds".to_string(),
            binaries: vec!["SvtAv1EncApp.exe".to_string()],
            optional: false,
            asset_glob: "Windows_x86-64_ffms2_*.tar.xz".to_string(),
            variant_hints: vec![
                "x86-64-v3+znver2".to_string(),
                "znver2".to_string(),
                "icelake-server".to_string(),
            ],
            install_dir: "svt-av1".to_string(),
            version_args: vec!["--version".to_string()],
        }
    }

    /// Real asset names from the 2026-12-03 Uranite release.
    fn releases() -> Vec<GhRelease> {
        let names = [
            "Linux_x86-64_ffms2_x86-64-v3+znver2.tar.xz",
            "Linux_x86-64_ffms2_znver2.tar.xz",
            "macOS_arm64_ffms2_armv8.5-a+simd+crypto+apple-m3.tar.xz",
            "Windows_arm64_ffms2_armv8.7-a+crypto+sm4+sha3+fp16+sve+sve2+oryon-1.tar.xz",
            "Windows_x86-64_ffms2_icelake-server+znver5.tar.xz",
            "Windows_x86-64_ffms2_x86-64-v3+znver2.tar.xz",
            "Windows_x86-64_ffms2_znver2.tar.xz",
        ];
        vec![
            GhRelease {
                tag_name: "pgo-build-2026-12-03-2a341eb3a".to_string(),
                prerelease: false,
                draft: false,
                assets: names
                    .iter()
                    .map(|n| GhAsset {
                        name: n.to_string(),
                        browser_download_url: format!("https://example/{n}"),
                        size: 12_345_678,
                    })
                    .collect(),
            },
            GhRelease {
                tag_name: "pgo-build-2026-11-21-360e2088d".to_string(),
                prerelease: false,
                draft: false,
                assets: vec![GhAsset {
                    name: "Windows_x86-64_ffms2_znver2.tar.xz".to_string(),
                    browser_download_url: "https://example/old".to_string(),
                    size: 12_000_000,
                }],
            },
        ]
    }

    #[test]
    fn picks_default_variant_from_real_assets() {
        let rels = releases();
        let (rel, asset) = select_asset(&tool(), &rels, None).unwrap();
        assert_eq!(rel.tag_name, "pgo-build-2026-12-03-2a341eb3a");
        // Safe universal default first, never Linux/macOS/arm64.
        assert_eq!(asset.name, "Windows_x86-64_ffms2_x86-64-v3+znver2.tar.xz");
    }

    #[test]
    fn variant_override_wins() {
        let rels = releases();
        // "ffms2_znver2" only matches the plain znver2 build (the combined
        // build spells it "x86-64-v3+znver2").
        let (_, asset) = select_asset(&tool(), &rels, Some("ffms2_znver2")).unwrap();
        assert_eq!(asset.name, "Windows_x86-64_ffms2_znver2.tar.xz");
        let (_, asset) = select_asset(&tool(), &rels, Some("icelake")).unwrap();
        assert_eq!(
            asset.name,
            "Windows_x86-64_ffms2_icelake-server+znver5.tar.xz"
        );
    }

    #[test]
    fn skips_releases_without_matching_assets() {
        // Newest release has no Windows x86-64 ffms2 asset: fall through.
        let mut rels = releases();
        rels[0].assets.retain(|a| a.name.starts_with("Linux"));
        let (rel, _) = select_asset(&tool(), &rels, None).unwrap();
        assert_eq!(rel.tag_name, "pgo-build-2026-11-21-360e2088d");
    }

    #[test]
    fn no_match_returns_none() {
        let mut t = tool();
        t.asset_glob = "nothing-matches-*.zip".to_string();
        assert!(select_asset(&t, &releases(), None).is_none());
    }

    #[test]
    fn picks_raw_dll_release_over_older_zip() {
        // Real FFT3dNeoCL assets: v1.1 ships only `fft3dneocl.dll`, v1.0 a
        // zip. The list glob must find the newest one (regression: the app
        // said "already up to date (v1.0)" because the dll never matched).
        let t = ToolInfo {
            asset_glob: "*win-x64*.zip, fft3dneocl.dll".to_string(),
            variant_hints: vec![],
            ..tool()
        };
        let rels = vec![
            GhRelease {
                tag_name: "FFT3dNeoCL-v1.1".to_string(),
                prerelease: false,
                draft: false,
                assets: vec![GhAsset {
                    name: "fft3dneocl.dll".to_string(),
                    browser_download_url: "https://example/dll".to_string(),
                    size: 311_296,
                }],
            },
            GhRelease {
                tag_name: "FFT3dNeoCL-v1.0".to_string(),
                prerelease: false,
                draft: false,
                assets: vec![GhAsset {
                    name: "FFT3dNeoCL-v1.0-win-x64.zip".to_string(),
                    browser_download_url: "https://example/zip".to_string(),
                    size: 152_383,
                }],
            },
        ];
        let (rel, asset) = select_asset(&t, &rels, None).unwrap();
        assert_eq!(rel.tag_name, "FFT3dNeoCL-v1.1");
        assert_eq!(asset.name, "fft3dneocl.dll");
    }

    #[test]
    fn variant_token_from_real_asset_names() {
        assert_eq!(
            variant_token("Windows_x86-64_ffms2_icelake-server+znver5.tar.xz").as_deref(),
            Some("icelake-server+znver5")
        );
        assert_eq!(
            variant_token("Windows_x86-64_ffms2_x86-64-v3+znver2.tar.xz").as_deref(),
            Some("x86-64-v3+znver2")
        );
        assert_eq!(
            variant_token("Windows_x86-64_ffms2_znver2.tar.xz").as_deref(),
            Some("znver2")
        );
        // No variant suffix.
        assert_eq!(variant_token("Windows_x86-64_ffms2"), None);
    }

    #[test]
    fn manifest_default_json_parses() {
        let m = essencoder_core::ToolManifest::from_json(
            crate::default_manifest::DEFAULT_MANIFEST_JSON,
        )
        .unwrap();
        assert_eq!(m.schema_version, MANIFEST_SCHEMA_VERSION);
        assert!(m.tools.contains_key("svt-av1"));
        assert!(m.tools.contains_key("ffmpeg"));
    }

    #[test]
    fn zip_shipped_binary_matches_latest_by_probed_version() {
        // The packaged-zip case (roadmap item 57): no `.installed.json`
        // next to a zip-shipped exe, so the probe's version is the only
        // evidence. Real strings: `mkvmerge --version` prints
        // "mkvmerge v104.0 ('Chimera') 64-bit" -> probe "104.0"; the
        // download page tags the same release "104.0".
        assert!(version_matches_tag(Some("104.0"), "104.0"));
        assert!(version_matches_tag(Some("5.1.2"), "v5.1.2"));
        assert!(version_matches_tag(Some(" v104.0 "), "104.0"));
        // A different version must still get its update plan.
        assert!(!version_matches_tag(Some("94.0.0"), "104.0"));
        // ffmpeg tags its rolling build "latest": a version proves
        // nothing there, the plan stays as it was.
        assert!(!version_matches_tag(Some("8.0.1"), "latest"));
        // A probe that read nothing keeps the old behavior (a plan).
        assert!(!version_matches_tag(None, "104.0"));
    }

    #[test]
    fn old_installed_record_stays_trusted() {
        // Records written before binary hashing must still parse and
        // verify (nothing recorded = nothing to check).
        let json = r#"{"tool_id":"x","tag":"v1","asset":"a.zip","sha256":"ab","installed_at":"2026-12-04T00:00:00Z"}"#;
        let info: InstalledInfo = serde_json::from_str(json).unwrap();
        assert!(info.binaries.is_empty());
        assert!(info.verify_binaries(std::path::Path::new("/nonexistent"), "x"));
    }

    #[test]
    fn mark_up_to_date_adopts_manual_install() {
        let root = std::env::temp_dir().join("essencoder-adopt-test");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("svt-av1")).unwrap();
        std::fs::write(root.join("svt-av1/SvtAv1EncApp.exe"), b"first").unwrap();

        let mut tools = std::collections::BTreeMap::new();
        tools.insert("svt-av1".to_string(), tool());
        let manifest = essencoder_core::ToolManifest {
            schema_version: MANIFEST_SCHEMA_VERSION,
            tools,
        };

        let info = mark_up_to_date(&manifest, &root, "svt-av1", "v9").unwrap();
        assert_eq!(info.tag, "v9");
        assert_eq!(info.binaries.len(), 1);
        let stored = InstalledInfo::read(&root, "svt-av1").unwrap();
        assert!(stored.verify_binaries(&root, "svt-av1"));

        // Replacing the binary again is noticed.
        std::fs::write(root.join("svt-av1/SvtAv1EncApp.exe"), b"second").unwrap();
        assert!(!InstalledInfo::read(&root, "svt-av1")
            .unwrap()
            .verify_binaries(&root, "svt-av1"));

        std::fs::remove_dir_all(&root).unwrap();
    }
}
