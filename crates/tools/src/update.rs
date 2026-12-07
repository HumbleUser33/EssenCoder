//! Update checking: pick the right release asset for this machine and
//! decide whether an update (or first install) is available.

use std::path::{Path, PathBuf};

use anyhow::Result;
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
}

/// Picks the release + asset that should be installed on this machine.
/// Pure: `releases` newest-first, `variant_override` from settings.
///
/// Strategy: first non-prerelease release that has an asset matching
/// `asset_glob`; among matching assets prefer the variant override, then
/// the first `variant_hints` entry in order, then the first match.
pub fn select_asset<'a>(
    info: &ToolInfo,
    releases: &'a [GhRelease],
    variant_override: Option<&str>,
) -> Option<(&'a GhRelease, &'a GhAsset)> {
    for release in releases.iter().filter(|r| !r.prerelease) {
        let matching: Vec<&GhAsset> = release
            .assets
            .iter()
            .filter(|a| essencoder_core::version::matches_glob(&info.asset_glob, &a.name))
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
pub fn variant_token(asset_name: &str) -> Option<String> {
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
            .filter(|a| essencoder_core::version::matches_glob(asset_glob, &a.name))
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
            if is_installed
                && installed
                    .as_ref()
                    .map(|i| i.tag == release.tag_name)
                    .unwrap_or(false)
            {
                anyhow::bail!("{}: already up to date ({})", id, release.tag_name);
            }
            Ok(UpdatePlan {
                tool_id: id.clone(),
                display_name: info.display_name.clone(),
                action: if is_installed { "update" } else { "install" },
                current_version: status.and_then(|s| s.version.clone()),
                current_tag: installed.map(|i| i.tag),
                latest_tag: release.tag_name.clone(),
                asset_name: asset.name.clone(),
                url: asset.browser_download_url.clone(),
                size: asset.size,
                install_dir: info.install_dir.clone(),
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
                published_at: None,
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
                published_at: None,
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
}
