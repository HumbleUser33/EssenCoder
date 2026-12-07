//! GitHub Releases API access (read-only, unauthenticated).

use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;

pub const USER_AGENT: &str = concat!("EssenCoder/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, Deserialize)]
pub struct GhRelease {
    pub tag_name: String,
    #[serde(default)]
    pub prerelease: bool,
    /// Codeberg (Gitea) also lists drafts; GitHub hides them unauthenticated.
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub assets: Vec<GhAsset>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GhAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

/// List the most recent releases of `owner/repo` (newest first).
/// A `codeberg:` prefix on `repo` queries Codeberg instead (its Gitea
/// API serves the same JSON shape); VShip moved off GitHub.
pub fn list_releases(repo: &str) -> Result<Vec<GhRelease>> {
    let (url, api, github_accept) = match repo.strip_prefix("codeberg:") {
        Some(path) => (
            format!("https://codeberg.org/api/v1/repos/{path}/releases?limit=20"),
            "Codeberg",
            false,
        ),
        None => (
            format!("https://api.github.com/repos/{repo}/releases?per_page=20"),
            "GitHub",
            true,
        ),
    };
    let mut req = ureq::get(&url).header("User-Agent", USER_AGENT);
    if github_accept {
        req = req.header("Accept", "application/vnd.github+json");
    }
    let mut resp = req
        .call()
        .with_context(|| format!("{api} API request for {repo}"))?;
    let mut releases: Vec<GhRelease> = resp
        .body_mut()
        .read_json()
        .with_context(|| format!("parsing {api} releases for {repo}"))?;
    releases.retain(|r| !r.draft);
    Ok(releases)
}

/// Download `url` to `dest`, streaming (release archives are ~100 MB).
/// Calls `on_progress(bytes_downloaded)` roughly per chunk.
/// Returns the number of bytes written.
pub fn download(url: &str, dest: &Path, on_progress: &mut dyn FnMut(u64)) -> Result<u64> {
    let mut resp = ureq::get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .with_context(|| format!("downloading {url}"))?;
    if resp.status().is_server_error() {
        anyhow::bail!("download failed: HTTP {} for {url}", resp.status());
    }
    let mut file =
        std::fs::File::create(dest).with_context(|| format!("creating {}", dest.display()))?;
    let mut reader = resp.body_mut().as_reader();
    let mut buf = [0u8; 128 * 1024];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf).context("reading download stream")?;
        if n == 0 {
            break;
        }
        std::io::Write::write_all(&mut file, &buf[..n])?;
        total += n as u64;
        on_progress(total);
    }
    Ok(total)
}
