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
    /// The tool has not been probed yet (the background scan has not
    /// answered): the UI shows "scanning..." instead of installed/missing.
    pub scanning: bool,
}

/// Sequential scan: probe every tool one after another. The app uses
/// [`discover_tools_parallel`]; this stays as the readable reference the
/// parallel scan's tests compare against (same statuses, manifest order) -
/// test-only, which is exactly that role.
#[cfg(test)]
pub(crate) fn discover_tools(manifest: &ToolManifest, tools_root: &Path) -> Vec<ToolStatus> {
    manifest
        .tools
        .iter()
        .map(|(id, info)| probe(id, info, tools_root))
        .collect()
}

/// A "not probed yet" status: the Tools page shows it while the
/// background scan runs, until the tool's real answer arrives.
pub fn placeholder_status(id: &str, info: &ToolInfo) -> ToolStatus {
    ToolStatus {
        id: id.to_string(),
        display_name: info.display_name.clone(),
        optional: info.optional,
        installed: false,
        missing: Vec::new(),
        version: None,
        detail: "scanning...".to_string(),
        installed_tag: None,
        installed_modified: false,
        scanning: true,
    }
}

/// [`discover_tools`] answering **in parallel**: one short-lived thread
/// per manifest tool, so the wall time is the slowest probe (vspipe
/// starting Python, ~1 s) instead of the sum. `on_status(index, status)`
/// fires as each answer arrives; the returned Vec keeps the manifest
/// order, so a UI can fill its rows one by one without ever reordering.
/// The thread count is bounded by construction (one per tool: 6-8 today).
/// A probe that panics degrades to a not-installed row instead of
/// losing the entry.
pub fn discover_tools_parallel(
    manifest: &ToolManifest,
    tools_root: &Path,
    mut on_status: impl FnMut(usize, ToolStatus),
) -> Vec<ToolStatus> {
    let count = manifest.tools.len();
    let (tx, rx) = std::sync::mpsc::channel::<(usize, ToolStatus)>();
    // Plain threads (not thread::scope): the receive loop below runs while
    // they are still working, so answers stream in one by one instead of
    // all arriving when the slowest probe ends. A panic in one thread only
    // loses that row - the join below turns it into a failure entry.
    let handles: Vec<_> = manifest
        .tools
        .iter()
        .enumerate()
        .map(|(index, (id, info))| {
            let (tx, id, info, tools_root) = (
                tx.clone(),
                id.clone(),
                info.clone(),
                tools_root.to_path_buf(),
            );
            // A closed channel only means the app vanished mid-scan.
            (
                index,
                std::thread::spawn(move || tx.send((index, probe(&id, &info, &tools_root))).ok()),
            )
        })
        .collect();
    drop(tx);
    let mut slots: Vec<Option<ToolStatus>> = (0..count).map(|_| None).collect();
    for (index, status) in rx {
        on_status(index, status.clone());
        slots[index] = Some(status);
    }
    for (index, handle) in handles {
        if handle.join().is_err() && slots[index].is_none() {
            let (id, info) = manifest.tools.iter().nth(index).unwrap();
            let mut s = placeholder_status(id, info);
            s.scanning = false;
            s.detail = "version probe failed: the scan thread died".to_string();
            on_status(index, s.clone());
            slots[index] = Some(s);
        }
    }
    slots
        .into_iter()
        .zip(manifest.tools.iter())
        .map(|(slot, (id, info))| {
            slot.unwrap_or_else(|| {
                let mut s = placeholder_status(id, info);
                s.scanning = false;
                s.detail = "version probe failed: the scan thread died".to_string();
                s
            })
        })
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
        scanning: false,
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
    fn parallel_scan_keeps_the_manifest_order() {
        // Two rows (a DLL that is never executed, so the probes are pure
        // file IO): every tool must answer once, and the Vec order must be
        // the manifest order whatever the completion order is.
        let root = std::env::temp_dir().join("essencoder-discover-parallel");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("plug")).unwrap();
        std::fs::write(root.join("plug").join("plug.dll"), b"one").unwrap();
        let mut m = manifest(&["plug.dll"]);
        let mut second = m.tools["plug"].clone();
        second.display_name = "Plugin 2".to_string();
        m.tools.insert("plug2".to_string(), second);

        let answers = std::sync::Mutex::new(Vec::new());
        let statuses = discover_tools_parallel(&m, &root, |index, status| {
            assert_eq!(status.id, m.tools.keys().nth(index).unwrap().as_str());
            assert!(!status.scanning, "an answer must not still say scanning");
            answers.lock().unwrap().push(index);
        });
        let ids: Vec<&str> = statuses.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["plug", "plug2"], "manifest order preserved");
        assert_eq!(answers.lock().unwrap().len(), 2, "each tool answered");
        // Same facts as the sequential scan.
        assert!(statuses[0].installed && statuses[1].installed);
        std::fs::remove_dir_all(&root).unwrap();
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
