//! User settings stored next to the executable (`data/settings.json`),
//! so the app stays portable.

use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// Persisted user preferences. All fields have sensible defaults so a
/// missing or partial file never breaks startup.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    /// Force a specific release-asset substring for the encoder
    /// (e.g. "x86-64-v3") instead of auto-detecting the CPU variant.
    pub svt_variant_override: Option<String>,
    /// Last used encoder-tab settings (kept between runs).
    pub encode: crate::encode::EncodeSettings,
}

impl AppSettings {
    /// Variant override applies to the encoder only for now.
    pub fn variant_override_for(&self, tool_id: &str) -> Option<&str> {
        if tool_id == "svt-av1" {
            self.svt_variant_override.as_deref()
        } else {
            None
        }
    }

    /// Returns the settings file content, or defaults when the file is
    /// missing or unreadable (a broken file must not brick the app).
    pub fn load_or_default(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(path, json).with_context(|| format!("writing {}", path.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn missing_file_gives_defaults() {
        let s = AppSettings::load_or_default(&PathBuf::from("nonexistent-dir/x.json"));
        assert_eq!(s.svt_variant_override, None);
    }

    #[test]
    fn roundtrip() {
        let dir = std::env::temp_dir().join("essencoder-test-settings");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("settings.json");
        let s = AppSettings {
            svt_variant_override: Some("x86-64-v3".to_string()),
            ..Default::default()
        };
        s.save(&path).unwrap();
        let back = AppSettings::load_or_default(&path);
        assert_eq!(back.svt_variant_override.as_deref(), Some("x86-64-v3"));
        assert_eq!(
            back.encode,
            crate::encode::EncodeSettings::default(),
            "missing encode section must default"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn broken_file_gives_defaults() {
        let dir = std::env::temp_dir().join("essencoder-test-settings2");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, "not json").unwrap();
        let s = AppSettings::load_or_default(&path);
        assert_eq!(s.svt_variant_override, None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
