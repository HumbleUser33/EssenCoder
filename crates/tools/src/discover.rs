//! Discovery of installed tools and local version probing.

use std::path::{Path, PathBuf};

use essencoder_core::{ToolInfo, ToolManifest};
use essencoder_runner::run_capture;

/// What we know about one tool after a startup scan.
#[derive(Debug, Clone)]
pub struct ToolStatus {
    pub id: String,
    pub display_name: String,
    pub optional: bool,
    /// All required binaries are present.
    pub installed: bool,
    /// Binaries that were not found (relative paths), for the UI.
    pub missing: Vec<String>,
    /// Version parsed from `--version` output, if available.
    pub version: Option<String>,
    /// First line of the version output (details for the UI).
    pub detail: String,
    /// Tag recorded by the updater in `.installed.json`, if any.
    pub installed_tag: Option<String>,
    /// Installed binaries no longer match the hashes recorded at install
    /// time: swapped by hand (the usual way to update a plugin DLL) or
    /// damaged. Only meaningful when `installed`.
    pub installed_modified: bool,
}

pub fn discover_tools(manifest: &ToolManifest, tools_root: &Path) -> Vec<ToolStatus> {
    manifest
        .tools
        .iter()
        .map(|(id, info)| probe(id, info, tools_root))
        .collect()
}

/// Absolute path of an installed tool binary. `binary` is relative to the
/// tool's install dir ("" = the tool's first binary). None when the tool
/// is unknown to the manifest or the file does not exist.
pub fn binary_path(
    manifest: &ToolManifest,
    tools_root: &Path,
    tool_id: &str,
    binary: &str,
) -> Option<PathBuf> {
    let info = manifest.tools.get(tool_id)?;
    let rel = if binary.is_empty() {
        info.binaries.first()?
    } else {
        binary
    };
    let path = bin_path(info, tools_root, rel);
    path.is_file().then_some(path)
}

fn probe(id: &str, info: &ToolInfo, tools_root: &Path) -> ToolStatus {
    let mut status = ToolStatus {
        id: id.to_string(),
        display_name: info.display_name.clone(),
        optional: info.optional,
        installed: true,
        missing: Vec::new(),
        version: None,
        detail: String::new(),
        installed_tag: None,
        installed_modified: false,
    };

    for bin in &info.binaries {
        if !bin_path(info, tools_root, bin).is_file() {
            status.installed = false;
            status.missing.push(bin.clone());
        }
    }

    if let Some(first) = info.binaries.first() {
        let path = bin_path(info, tools_root, first);
        let is_dll = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("dll"));
        if path.is_file() && !is_dll {
            let (version, detail) = query_version(&path, &info.version_args);
            status.version = version;
            status.detail = detail;
        }
    }
    if status.installed {
        if let Some(installed) = crate::update::InstalledInfo::read(tools_root, &info.install_dir) {
            let verified = installed.verify_binaries(tools_root, &info.install_dir);
            status.installed_tag = Some(installed.tag);
            status.installed_modified = !verified;
        }
    }
    status
}

fn bin_path(info: &ToolInfo, tools_root: &Path, bin: &str) -> PathBuf {
    tools_root.join(&info.install_dir).join(bin)
}

/// Runs `<bin> <args...>` and extracts a version from stdout or stderr
/// (tools are inconsistent about which stream `--version` goes to).
/// Empty `args` means "not probeable" (e.g. a plugin DLL): no command.
fn query_version(path: &Path, args: &[String]) -> (Option<String>, String) {
    if args.is_empty() {
        return (None, String::new());
    }
    let mut cmd = std::process::Command::new(path);
    cmd.args(args);
    match run_capture(&mut cmd) {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let combined = format!("{stdout}{stderr}");
            let detail = combined
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .trim()
                .to_string();
            (essencoder_core::version::extract_version(&combined), detail)
        }
        Err(err) => (None, format!("version probe failed: {err}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::InstalledInfo;
    use essencoder_core::MANIFEST_SCHEMA_VERSION;
    use std::collections::BTreeMap;

    fn manifest(binaries: &[&str]) -> ToolManifest {
        let mut tools = BTreeMap::new();
        tools.insert(
            "plug".to_string(),
            ToolInfo {
                display_name: "Plugin".to_string(),
                repo: "u/r".to_string(),
                binaries: binaries.iter().map(|b| b.to_string()).collect(),
                optional: true,
                asset_glob: "*.zip".to_string(),
                variant_hints: Vec::new(),
                install_dir: "plug".to_string(),
                version_args: vec!["--version".to_string()],
            },
        );
        ToolManifest {
            schema_version: MANIFEST_SCHEMA_VERSION,
            tools,
        }
    }

    #[test]
    fn scan_reads_tag_and_detects_hand_replaced_dll() {
        let root = std::env::temp_dir().join("essencoder-discover-scan");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("plug")).unwrap();
        let dll = root.join("plug").join("plug.dll");
        std::fs::write(&dll, b"one").unwrap();

        let m = manifest(&["plug.dll"]);
        // No `.installed.json`: installed but nothing to compare against.
        let s = &discover_tools(&m, &root)[0];
        assert!(s.installed && s.installed_tag.is_none() && !s.installed_modified);
        // A DLL is never executed for a version probe: no junk detail.
        assert!(s.version.is_none() && s.detail.is_empty());

        // A recorded install matches: clean state.
        let info = InstalledInfo {
            tool_id: "plug".to_string(),
            tag: "v1".to_string(),
            asset: "v1.zip".to_string(),
            sha256: "x".to_string(),
            installed_at: "2026-12-08T00:00:00Z".to_string(),
            binaries: InstalledInfo::hash_binaries(&root, "plug", &m.tools["plug"].binaries),
        };
        info.write(&root, "plug").unwrap();
        let s = &discover_tools(&m, &root)[0];
        assert_eq!(s.installed_tag.as_deref(), Some("v1"));
        assert!(!s.installed_modified);

        // The user swaps the DLL by hand: the hashes now disagree.
        std::fs::write(&dll, b"two").unwrap();
        let s = &discover_tools(&m, &root)[0];
        assert!(s.installed_modified, "manual swap must be noticed");

        std::fs::remove_dir_all(&root).unwrap();
    }
}
