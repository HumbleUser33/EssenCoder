//! `tools/manifest.json`: the list of external modules the app manages.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::MANIFEST_SCHEMA_VERSION;

/// One external tool (encoder, filters, helper binaries).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolInfo {
    /// Name shown in the UI.
    pub display_name: String,
    /// GitHub repository as `owner/repo`, used by the update checker.
    /// A `codeberg:` prefix queries Codeberg, a `web:` prefix scrapes the
    /// project's own download site (see `tools::gh::list_releases`).
    pub repo: String,
    /// Binaries that must exist for the tool to count as installed,
    /// relative to the tool's install directory.
    pub binaries: Vec<String>,
    /// Optional tools never block encoding.
    #[serde(default)]
    pub optional: bool,
    /// Glob (`*` wildcard, case-insensitive) matching the GitHub release
    /// asset to download.
    pub asset_glob: String,
    /// Substrings used to pick the best asset when several match the glob
    /// (e.g. CPU variants). Checked in order, case-insensitive.
    #[serde(default)]
    pub variant_hints: Vec<String>,
    /// Install directory, relative to `tools/`.
    pub install_dir: String,
    /// Command used to read the local version (arguments after the first
    /// word are fixed), e.g. `["--version"]`.
    #[serde(default = "default_version_args")]
    pub version_args: Vec<String>,
}

fn default_version_args() -> Vec<String> {
    vec!["--version".to_string()]
}

/// Whole manifest file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolManifest {
    pub schema_version: u32,
    pub tools: BTreeMap<String, ToolInfo>,
}

impl ToolManifest {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading manifest {}", path.display()))?;
        Self::from_json(&text).with_context(|| format!("parsing manifest {}", path.display()))
    }

    pub fn from_json(text: &str) -> Result<Self> {
        let manifest: Self = serde_json::from_str(text)?;
        if manifest.schema_version != MANIFEST_SCHEMA_VERSION {
            bail!(
                "unsupported manifest schema_version {} (this build supports {})",
                manifest.schema_version,
                MANIFEST_SCHEMA_VERSION
            );
        }
        Ok(manifest)
    }

    pub fn to_json_pretty(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ToolManifest {
        let mut tools = BTreeMap::new();
        tools.insert(
            "svt-av1".to_string(),
            ToolInfo {
                display_name: "SVT-AV1-Essential".to_string(),
                repo: "Uranite/SVT-AV1-Essential-Builds".to_string(),
                binaries: vec!["SvtAv1EncApp.exe".to_string()],
                optional: false,
                asset_glob: "*windows*msvc*.zip".to_string(),
                variant_hints: vec!["znver5".to_string(), "x86-64-v3".to_string()],
                install_dir: "svt-av1".to_string(),
                version_args: vec!["--version".to_string()],
            },
        );
        ToolManifest {
            schema_version: MANIFEST_SCHEMA_VERSION,
            tools,
        }
    }

    #[test]
    fn roundtrip_json() {
        let m = sample();
        let json = m.to_json_pretty().unwrap();
        let back = ToolManifest::from_json(&json).unwrap();
        assert_eq!(back.tools.len(), 1);
        let t = back.tools.get("svt-av1").unwrap();
        assert_eq!(t.repo, "Uranite/SVT-AV1-Essential-Builds");
        assert_eq!(t.version_args, vec!["--version".to_string()]);
    }

    #[test]
    fn rejects_unknown_schema_version() {
        let mut m = sample();
        m.schema_version = 99;
        let json = serde_json::to_string(&m).unwrap();
        assert!(ToolManifest::from_json(&json).is_err());
    }

    #[test]
    fn rejects_unknown_fields() {
        let json = r#"{ "schema_version": 1, "tools": {}, "extra": 1 }"#;
        assert!(ToolManifest::from_json(json).is_err());
    }
}
