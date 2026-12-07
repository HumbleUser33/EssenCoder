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
    };

    for bin in &info.binaries {
        if !bin_path(info, tools_root, bin).is_file() {
            status.installed = false;
            status.missing.push(bin.clone());
        }
    }

    if let Some(first) = info.binaries.first() {
        let path = bin_path(info, tools_root, first);
        if path.is_file() {
            let (version, detail) = query_version(&path, &info.version_args);
            status.version = version;
            status.detail = detail;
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
