//! GitHub Releases API access (read-only, unauthenticated).

use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;

const USER_AGENT: &str = concat!("EssenCoder/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct GhRelease {
    pub tag_name: String,
    #[serde(default)]
    pub prerelease: bool,
    /// Codeberg (Gitea) also lists drafts; GitHub hides them unauthenticated.
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub assets: Vec<GhAsset>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct GhAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

/// List the most recent releases of `owner/repo` (newest first).
/// A `codeberg:` prefix on `repo` queries Codeberg instead (its Gitea
/// API serves the same JSON shape); VShip moved off GitHub. A `web:`
/// prefix scrapes the project's download page (see [`web_release`]).
pub(crate) fn list_releases(repo: &str) -> Result<Vec<GhRelease>> {
    if repo.starts_with("web:") {
        return web_release(repo);
    }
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

/// The `web:` sources: projects whose Windows builds exist only on their
/// own download site, with no release API at all. Verified 2026-12-12 for
/// MKVToolNix: GitHub has no repo, Codeberg has no releases, and no
/// LATEST-VERSION.txt is served - only `downloads.html` names the current
/// build. A changed page makes the check fail cleanly; an installed binary
/// is never affected.
fn web_release(repo: &str) -> Result<Vec<GhRelease>> {
    let Some(source) = repo.strip_prefix("web:") else {
        anyhow::bail!("not a web: source: {repo}");
    };
    match source {
        "mkvtoolnix" => mkvtoolnix_release(),
        other => anyhow::bail!("no web source known for \"{other}\" (add it in gh.rs)"),
    }
}

/// Scrape the MKVToolNix downloads page and synthesize one release: the
/// newest 64-bit Windows portable `.7z`. Windows' own `tar` (bsdtar) reads
/// that archive, so `install.rs` extracts it like a `.tar.xz`. The page
/// lists only the current release; the version-token maximum just guards
/// against a page that ever lists several.
fn mkvtoolnix_release() -> Result<Vec<GhRelease>> {
    let page = "https://mkvtoolnix.download/downloads.html";
    let mut resp = ureq::get(page)
        .header("User-Agent", USER_AGENT)
        .call()
        .with_context(|| format!("fetching {page}"))?;
    let html = resp
        .body_mut()
        .read_to_string()
        .with_context(|| format!("reading {page}"))?;
    let Some((tag, url)) = parse_mkvtoolnix_links(&html) else {
        anyhow::bail!("{page} no longer lists a \"mkvtoolnix-64-bit-<version>.7z\" download");
    };
    // The page gives no file size, and a plan with size 0 froze the
    // download bar at 0% (the UI divides by the total - 0.5.0 bug,
    // roadmap item 57). A HEAD on the derived URL asks the server.
    let size = head_content_length(&url);
    Ok(vec![GhRelease {
        tag_name: tag.clone(),
        prerelease: false,
        draft: false,
        assets: vec![GhAsset {
            name: format!("mkvtoolnix-64-bit-{tag}.7z"),
            browser_download_url: url,
            size: size.unwrap_or(0),
        }],
    }])
}

/// `Content-Length` of a HEAD response, `None` on any doubt (the caller
/// degrades to the animated no-total bar). Only ever asked for one file
/// the app is about to download anyway.
fn head_content_length(url: &str) -> Option<u64> {
    let resp = ureq::head(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .ok()?;
    let value = resp.headers().get("content-length")?.to_str().ok()?;
    parse_content_length(Some(value.trim()))
}

/// Pure half of [`head_content_length`]: an absent, unparsable or zero
/// value is "no size known", never a total to divide a bar by.
fn parse_content_length(value: Option<&str>) -> Option<u64> {
    value?.parse::<u64>().ok().filter(|n| *n > 0)
}

/// Pure half of [`mkvtoolnix_release`]: find `mkvtoolnix-64-bit-<ver>.7z`
/// tokens in the page HTML, return the newest version's `(version, url)`.
/// The site's documented layout is
/// `https://mkvtoolnix.download/windows/releases/<ver>/mkvtoolnix-64-bit-<ver>.7z`
/// (verified live 2026-12-12), so the URL is derived from the version
/// rather than trusted from the surrounding href.
fn parse_mkvtoolnix_links(html: &str) -> Option<(String, String)> {
    const MARKER: &str = "mkvtoolnix-64-bit-";
    let mut best: Option<(Vec<u64>, String)> = None;
    let mut from = 0;
    while let Some(rel) = html[from..].find(MARKER) {
        let start = from + rel + MARKER.len();
        let tail = &html[start..];
        let Some(ver_end) = tail.find(".7z") else {
            break;
        };
        let ver = &tail[..ver_end];
        if ver.is_empty() || ver.len() > 20 || !ver.chars().all(|c| c.is_ascii_digit() || c == '.')
        {
            // Not a version (or a marker glued to unrelated text): resume
            // just after this marker so a real link inside the tail is
            // still found, and the scan always makes progress.
            from = start + 1;
            continue;
        }
        from = start + ver_end + 3;
        let parts: Vec<u64> = ver.split('.').map(|p| p.parse().unwrap_or(0)).collect();
        if best
            .as_ref()
            .is_none_or(|(bp, _)| cmp_version_parts(&parts, bp) > std::cmp::Ordering::Equal)
        {
            best = Some((parts, ver.to_string()));
        }
    }
    let (_, ver) = best?;
    Some((
        ver.clone(),
        format!("https://mkvtoolnix.download/windows/releases/{ver}/mkvtoolnix-64-bit-{ver}.7z"),
    ))
}

fn cmp_version_parts(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    for i in 0..a.len().max(b.len()) {
        let ord = a
            .get(i)
            .copied()
            .unwrap_or(0)
            .cmp(&b.get(i).copied().unwrap_or(0));
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    std::cmp::Ordering::Equal
}

/// The asset of the same release that can vouch for `chosen` (its name and
/// download URL), decided by [`crate::pins::pick_checksum_asset`]: the
/// `<chosen>.sha256` sibling, else a `checksums.sha256` summary.
pub(crate) fn checksum_source(assets: &[GhAsset], chosen: &str) -> Option<(String, String)> {
    let names: Vec<String> = assets.iter().map(|a| a.name.clone()).collect();
    let picked = crate::pins::pick_checksum_asset(&names, chosen)?;
    assets
        .iter()
        .find(|a| a.name == picked)
        .map(|a| (a.name.clone(), a.browser_download_url.clone()))
}

/// A small side-car file (a checksum) into memory. Anything over `max_bytes`
/// is refused: this is called with a URL from a release API, and a huge
/// "checksum file" must not be able to make the app allocate wildly.
pub(crate) fn download_bytes(url: &str, max_bytes: u64) -> Result<Vec<u8>> {
    let mut resp = ureq::get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .with_context(|| format!("fetching {url}"))?;
    if resp.status().is_server_error() {
        anyhow::bail!("fetch failed: HTTP {} for {url}", resp.status());
    }
    let mut buf = Vec::new();
    resp.body_mut()
        .as_reader()
        .take(max_bytes + 1)
        .read_to_end(&mut buf)
        .with_context(|| format!("reading {url}"))?;
    if buf.len() as u64 > max_bytes {
        anyhow::bail!("{url} is bigger than {max_bytes} bytes, which is not a checksum file");
    }
    Ok(buf)
}

/// Download `url` to `dest`, streaming (release archives are ~100 MB).
/// Calls `on_progress(bytes_downloaded)` roughly per chunk.
/// Returns the number of bytes written.
pub(crate) fn download(url: &str, dest: &Path, on_progress: &mut dyn FnMut(u64)) -> Result<u64> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mkvtoolnix_page_yields_the_current_build() {
        // Shape captured from the live downloads.html (Windows section table).
        let html = r#"<td><a href="windows/releases/104.0/mkvtoolnix-64-bit-104.0.7z">
            mkvtoolnix-64-bit-104.0.7z</a></td>"#;
        let (tag, url) = parse_mkvtoolnix_links(html).expect("one link");
        assert_eq!(tag, "104.0");
        assert_eq!(
            url,
            "https://mkvtoolnix.download/windows/releases/104.0/mkvtoolnix-64-bit-104.0.7z"
        );
    }

    #[test]
    fn content_length_only_counts_a_real_size() {
        // A HEAD answered with the 24x MB portable archive.
        assert_eq!(parse_content_length(Some("24222980")), Some(24_222_980));
        // Absent header, junk, or a zero total: no size known, so the
        // download bar animates instead of dividing by zero forever.
        assert_eq!(parse_content_length(None), None);
        assert_eq!(parse_content_length(Some("")), None);
        assert_eq!(parse_content_length(Some("n/a")), None);
        assert_eq!(parse_content_length(Some("0")), None);
        assert_eq!(parse_content_length(Some("-5")), None);
    }

    #[test]
    fn mkvtoolnix_page_with_several_versions_picks_the_newest() {
        // Numeric compare, not lexical: 9.10 beats 104 only on the major;
        // 99.0 must beat 9.9 and 100.0.
        let html = "mkvtoolnix-64-bit-9.9.0.7z mkvtoolnix-64-bit-100.0.7z \
                    mkvtoolnix-64-bit-99.0.7z mkvtoolnix-64-bit-9.10.0.7z";
        let (tag, _) = parse_mkvtoolnix_links(html).unwrap();
        assert_eq!(tag, "100.0");
    }

    #[test]
    fn mkvtoolnix_page_without_a_usable_link_is_none() {
        assert!(parse_mkvtoolnix_links("no archive here").is_none());
        // A marker whose tail is not a version must not poison the search,
        // and must not loop forever either.
        assert_eq!(
            parse_mkvtoolnix_links("mkvtoolnix-64-bit-beta <td> mkvtoolnix-64-bit-104.0.7z")
                .unwrap()
                .0,
            "104.0"
        );
    }
}
