//! Portable path layout: everything lives next to the executable.

use std::path::{Path, PathBuf};

/// Folder containing `EssenCoder.exe`.
pub fn app_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// `tools/` - bundled modules, all paths inside are relative to it.
pub fn tools_dir() -> PathBuf {
    app_dir().join("tools")
}

/// `data/` - user state kept portable next to the app (no registry).
pub fn data_dir() -> PathBuf {
    app_dir().join("data")
}

pub fn manifest_path() -> PathBuf {
    tools_dir().join("manifest.json")
}

pub fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

/// Ensure the runtime folder layout exists (called once at startup).
pub fn ensure_layout() -> std::io::Result<()> {
    std::fs::create_dir_all(tools_dir())?;
    std::fs::create_dir_all(data_dir())?;
    Ok(())
}
