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
    /// One-time flip (v0.3.10): the default container became MKV. An
    /// older `settings.json` stores the WebM that was simply the default
    /// back then, which would outlive the change - on the first load
    /// after the upgrade MKV is applied once and the flag is persisted,
    /// so a later deliberate WebM choice is honoured.
    pub mkv_default_applied: bool,
    /// One-time flip (v2.1 sampling probe, 2026-12-15): the scoring step
    /// default became 1 (score every frame). An older `settings.json`
    /// stores the 3 that was simply the default back then, which would
    /// outlive the change - the first load after the upgrade applies 1
    /// once and persists the flag, so a later deliberate 2/3 choice is
    /// honoured (and a manual 1/2 stored before it is never touched).
    pub sample_step_one_applied: bool,
    /// One-time flip (v0.4.0): the shipped defaults became `--speed slower`
    /// and CRF 28. An older `settings.json` stores the `Slow` and the `0.0`
    /// that were simply the values back then - the derived default really was
    /// CRF 0.0, i.e. a `--crf 0` nobody chose - which would outlive the
    /// change. The first load after the upgrade applies the new pair once and
    /// persists the flag, so a later deliberate `Slow` or CRF is honoured; a
    /// stored CRF above 0 was typed by someone and is never touched.
    pub slower_crf28_applied: bool,
    /// Last used settings (kept between runs).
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
        let mut s: Self = match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => Self::default(),
        };
        if !s.mkv_default_applied {
            s.mkv_default_applied = true;
            s.encode.container = crate::encode::Container::Mkv;
            // The scoring-worker default moved to a single worker with
            // the same release (measured plateaus): an "auto" left over
            // from before is the old default, not a choice - a manual
            // 2/4/8 stays as it is.
            if s.encode.boost.scoring_jobs == 0 {
                s.encode.boost.scoring_jobs = 1;
            }
            // Persist immediately: the flip must happen exactly once,
            // even if the app closes before any other save.
            let _ = s.save(path);
        }
        if !s.sample_step_one_applied {
            s.sample_step_one_applied = true;
            // The step probe (scripts/probe-boost-sample-step.ps1) showed
            // 1-in-3 can move the encoder's per-scene CRF by up to 1.0 -
            // a stored 3 is the old default, not a choice.
            if s.encode.boost.sample_step == 3 {
                s.encode.boost.sample_step = 1;
            }
            let _ = s.save(path);
        }
        if !s.slower_crf28_applied {
            s.slower_crf28_applied = true;
            // "Slow" in an old file is the value the app shipped with, not a
            // decision (the AV1 page offers all five and remembers the last).
            if s.encode.speed == crate::encode::Speed::Slow {
                s.encode.speed = crate::encode::Speed::Slower;
            }
            // A CRF of 0 cannot come from the page (its slider starts at 14):
            // it is the derived default an older build stored and never showed.
            if s.encode.crf == 0.0 {
                s.encode.crf = crate::encode::default_crf();
            }
            let _ = s.save(path);
        }
        s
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

    #[test]
    fn missing_file_gives_defaults() {
        // A path that cannot exist; note the migration may still write a
        // fresh settings file, so keep it under the temp dir.
        let dir = std::env::temp_dir().join("essencoder-test-settings-missing");
        let _ = std::fs::remove_dir_all(&dir);
        let s = AppSettings::load_or_default(&dir.join("nope\\x.json"));
        assert_eq!(s.svt_variant_override, None);
        let _ = std::fs::remove_dir_all(&dir);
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

    #[test]
    fn old_webm_settings_flip_to_mkv_once() {
        let dir = std::env::temp_dir().join("essencoder-test-settings3");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        // A settings.json written by a pre-MKV-default version: explicit
        // WebM, and the old "auto" scoring workers.
        std::fs::write(
            &path,
            r#"{ "encode": { "container": "WebM", "boost": { "scoring_jobs": 0 } } }"#,
        )
        .unwrap();
        let s = AppSettings::load_or_default(&path);
        assert_eq!(s.encode.container, crate::encode::Container::Mkv);
        assert_eq!(
            s.encode.boost.scoring_jobs, 1,
            "the old auto default becomes one worker"
        );
        // The flip is persisted: a deliberate WebM choice after it sticks.
        let again = AppSettings::load_or_default(&path);
        assert!(again.mkv_default_applied);
        again.save(&path).unwrap();
        let webm = {
            let mut w = AppSettings::load_or_default(&path);
            w.encode.container = crate::encode::Container::WebM;
            w.save(&path).unwrap();
            w
        };
        assert_eq!(webm.encode.container, crate::encode::Container::WebM);
        let kept = AppSettings::load_or_default(&path);
        assert_eq!(
            kept.encode.container,
            crate::encode::Container::WebM,
            "a post-upgrade WebM choice must survive"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn migration_keeps_a_manual_worker_count() {
        let dir = std::env::temp_dir().join("essencoder-test-settings4");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{ "encode": { "boost": { "scoring_jobs": 4 } } }"#).unwrap();
        let s = AppSettings::load_or_default(&path);
        assert_eq!(s.encode.boost.scoring_jobs, 4);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn migration_turns_the_old_default_step_into_one_once() {
        let dir = std::env::temp_dir().join("essencoder-test-settings5");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        // A settings.json from the release that still defaulted to step 3.
        std::fs::write(&path, r#"{ "encode": { "boost": { "sample_step": 3 } } }"#).unwrap();
        let s = AppSettings::load_or_default(&path);
        assert_eq!(
            s.encode.boost.sample_step, 1,
            "the old stored default becomes 1"
        );
        // The flip persisted: a deliberate 3 after the upgrade sticks.
        let mut again = AppSettings::load_or_default(&path);
        assert!(again.sample_step_one_applied);
        again.encode.boost.sample_step = 3;
        again.save(&path).unwrap();
        let kept = AppSettings::load_or_default(&path);
        assert_eq!(
            kept.encode.boost.sample_step, 3,
            "a post-upgrade 3 choice must survive"
        );
        // A manual 2 stored BEFORE the flip is not the old default: kept.
        std::fs::write(&path, r#"{ "encode": { "boost": { "sample_step": 2 } } }"#).unwrap();
        let two = AppSettings::load_or_default(&path);
        assert_eq!(two.encode.boost.sample_step, 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn migration_applies_the_slower_crf28_defaults_once() {
        let dir = std::env::temp_dir().join("essencoder-test-settings6");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        // A settings.json from a release whose derived defaults were `Slow`
        // and CRF 0.0 (measured: a real install stored "crf": 0.0).
        std::fs::write(&path, r#"{ "encode": { "speed": "Slow", "crf": 0.0 } }"#).unwrap();
        let s = AppSettings::load_or_default(&path);
        assert_eq!(s.encode.speed, crate::encode::Speed::Slower);
        assert_eq!(s.encode.crf, crate::encode::default_crf());
        // Persisted: choices made after the upgrade are never touched again.
        let mut again = AppSettings::load_or_default(&path);
        assert!(again.slower_crf28_applied);
        again.encode.speed = crate::encode::Speed::Slow;
        again.encode.crf = 30.0;
        again.save(&path).unwrap();
        let kept = AppSettings::load_or_default(&path);
        assert_eq!(
            kept.encode.speed,
            crate::encode::Speed::Slow,
            "a post-upgrade Slow choice must survive"
        );
        assert_eq!(kept.encode.crf, 30.0);
        // A CRF a person typed before the upgrade is not the old default.
        std::fs::write(&path, r#"{ "encode": { "crf": 32.0 } }"#).unwrap();
        let typed = AppSettings::load_or_default(&path);
        assert_eq!(typed.encode.crf, 32.0, "a stored CRF above 0 is a choice");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
