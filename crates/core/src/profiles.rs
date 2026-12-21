//! Named profiles: a saved snapshot of every encode setting, stored as
//! `data/profiles/<name>.json` (portable). A profile is what makes a look
//! reusable: denoise + resize + rate control + grain + Auto-Boost in one
//! click, for the next film.
//!
//! Quality `zones` are deliberately NOT part of a profile: they were
//! computed from one specific video's Auto-Boost analysis and would be
//! meaningless (or harmful) on another. Saving clears them, and the next
//! Auto-Boost run regenerates them.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::encode::EncodeSettings;

/// Schema version of a profile file.
pub(crate) const PROFILE_SCHEMA_VERSION: u32 = 1;

/// A saved setup, as it lives on disk.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub schema_version: u32,
    pub name: String,
    pub settings: EncodeSettings,
}

/// Turns whatever the user typed into a safe file name: no path separators,
/// no `.` / `..`, no control characters, no leading/trailing spaces, and a
/// length a Windows path can take. Returns `None` when nothing is left.
pub(crate) fn sanitize_name(raw: &str) -> Option<String> {
    let mut out = String::new();
    for c in raw.trim().chars() {
        match c {
            // Anything that could escape the profiles folder or confuse the OS.
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => out.push('-'),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    // Collapse runs of spaces so "my   look" becomes "my look".
    let collapsed: Vec<&str> = out.split_whitespace().collect();
    let mut name = collapsed.join(" ");
    if name.chars().count() > 60 {
        name = name.chars().take(60).collect();
        name = name.trim_end().to_string();
    }
    while name.ends_with('.') {
        name.pop();
    }
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    Some(name)
}

/// Path of a profile file (the name is sanitized by the caller, `list` and
/// `load` do it themselves).
pub(crate) fn profile_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.json"))
}

/// Writes (or replaces) a profile and returns its path.
pub fn save_profile(dir: &Path, name: &str, settings: &EncodeSettings) -> Result<PathBuf> {
    let Some(name) = sanitize_name(name) else {
        bail!("profile name is empty after cleaning - use letters or digits");
    };
    let mut settings = settings.clone();
    settings.zones.clear(); // zones belong to one video, see the module doc
    settings.boost.force_new = false; // one-shot override, never part of a profile
    let profile = Profile {
        schema_version: PROFILE_SCHEMA_VERSION,
        name: name.clone(),
        settings,
    };
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = profile_path(dir, &name);
    let json = serde_json::to_string_pretty(&profile).context("serializing profile")?;
    std::fs::write(&path, json).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

/// Reads one profile file. A file from a newer schema version is refused
/// rather than half-read.
pub fn load_profile(dir: &Path, name: &str) -> Result<Profile> {
    let Some(name) = sanitize_name(name) else {
        bail!("invalid profile name");
    };
    let path = profile_path(dir, &name);
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("reading profile {}", path.display()))?;
    let profile: Profile =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    if profile.schema_version != PROFILE_SCHEMA_VERSION {
        bail!(
            "profile '{name}' has schema version {} (this build expects {PROFILE_SCHEMA_VERSION})",
            profile.schema_version
        );
    }
    Ok(profile)
}

/// One line describing what a profile turns on - shown next to its name.
pub fn summary(settings: &EncodeSettings) -> String {
    use crate::encode::RateControl::*;

    let mut parts = vec![
        format!("{}/{}", settings.speed.as_str(), settings.container.label()),
        match settings.rate_control {
            Crf => format!("CRF {}", settings.crf),
            Vbr => format!("VBR {} kb/s", settings.target_bitrate),
            Cbr => format!("CBR {} kb/s", settings.target_bitrate),
        },
    ];
    if settings.filters.crop.is_active() {
        parts.push("crop".to_string());
    }
    if settings.filters.denoise.enabled {
        parts.push(format!("denoise {}", settings.filters.denoise.sigma));
    }
    if settings.filters.resize.enabled {
        parts.push(format!(
            "resize {}x{}",
            settings.filters.resize.width, settings.filters.resize.height
        ));
    }
    match settings.audio.mode {
        crate::encode::AudioMode::All => {}
        crate::encode::AudioMode::None => parts.push("no audio".to_string()),
        crate::encode::AudioMode::Select => {
            parts.push(format!("audio {} chosen", settings.audio.tracks.len()));
        }
    }
    // Subtitles only show up when they deviate from "copy every source
    // track, no extra files" (the default and the pre-0.5.0 behavior).
    let ext = settings.subs.external.len();
    match settings.subs.mode {
        crate::encode::SubMode::All if ext == 0 => {}
        crate::encode::SubMode::All => parts.push(format!("subs +{ext} file(s)")),
        crate::encode::SubMode::None if ext == 0 => parts.push("no subs".to_string()),
        crate::encode::SubMode::None => parts.push(format!("subs {ext} file(s) only")),
        crate::encode::SubMode::Select => parts.push(if ext == 0 {
            format!("subs {} chosen", settings.subs.tracks.len())
        } else {
            format!("subs {} chosen +{ext} file(s)", settings.subs.tracks.len())
        }),
    }
    // Muxing choices surface only when something was touched (an empty
    // override entry never reaches a saved profile anyway - the page
    // creates one the moment a widget edits it).
    if !settings.mux.is_plain() {
        if !settings.mux.keep_chapters {
            parts.push("no chapters".to_string());
        }
        if !settings.mux.order.is_empty() {
            parts.push("reordered".to_string());
        }
        if !settings.mux.overrides.is_empty() {
            parts.push("track edits".to_string());
        }
    }
    // The HDR block only names itself when something was forced or declined
    // (auto everywhere = the pre-block behavior, nothing worth showing).
    if !settings.hdr.is_default() {
        parts.push("hdr edits".to_string());
    }
    if settings.grain.mode != crate::encode::GrainMode::Off {
        parts.push(format!("grain {:?}", settings.grain.mode));
    }
    if settings.boost.enabled {
        // The metric is no longer a choice (XPSNR only, upstream v2.1), so
        // the line names the one setting that does change the result cost.
        parts.push(format!(
            "boost 1 in {}",
            settings.boost.sample_step_clamped()
        ));
    }
    if !settings.custom_args.trim().is_empty() {
        // Truncated: the point is to see that a profile carries options the
        // sliders do not, not to read them all here.
        let custom: String = settings.custom_args.trim().chars().take(40).collect();
        parts.push(format!("custom {custom}"));
    }
    parts.join(" - ")
}

/// Every profile in the folder, sorted by name: `(name, one-line summary)`.
/// A file that cannot be parsed is skipped silently - the page only offers
/// what can actually be loaded.
pub fn list_profiles(dir: &Path) -> Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(err) => return Err(err).with_context(|| format!("reading {}", dir.display())),
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(profile) = serde_json::from_str::<Profile>(&text) else {
            continue;
        };
        if profile.schema_version != PROFILE_SCHEMA_VERSION {
            continue;
        }
        out.push((stem, summary(&profile.settings)));
    }
    out.sort_by_key(|(name, _)| name.to_lowercase());
    Ok(out)
}

/// Removes one profile file.
pub fn delete_profile(dir: &Path, name: &str) -> Result<()> {
    let Some(name) = sanitize_name(name) else {
        bail!("invalid profile name");
    };
    let path = profile_path(dir, &name);
    std::fs::remove_file(&path).with_context(|| format!("deleting {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::{Container, GrainMode, Speed};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "essencoder-profiles-{tag}-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sample() -> EncodeSettings {
        EncodeSettings {
            speed: Speed::Slow,
            container: Container::Mkv,
            crf: 22.5,
            ..Default::default()
        }
    }

    #[test]
    fn sanitize_keeps_plain_names() {
        assert_eq!(sanitize_name("My look").as_deref(), Some("My look"));
        assert_eq!(
            sanitize_name("  grainy   1080p  ").as_deref(),
            Some("grainy 1080p")
        );
    }

    #[test]
    fn sanitize_neutralises_path_tricks() {
        assert_eq!(
            sanitize_name("../../etc/passwd").as_deref(),
            Some("..-..-etc-passwd")
        );
        assert_eq!(sanitize_name("a\\b:c").as_deref(), Some("a-b-c"));
        assert_eq!(sanitize_name("..").as_deref(), None);
        assert_eq!(sanitize_name("   ").as_deref(), None);
        assert_eq!(sanitize_name("...").as_deref(), None);
        assert_eq!(sanitize_name("tab\tname").as_deref(), Some("tabname"));
        // Long names stay inside a Windows-friendly length.
        let long = sanitize_name(&"x".repeat(200)).unwrap();
        assert_eq!(long.chars().count(), 60);
    }

    #[test]
    fn save_load_round_trip() {
        let dir = TempDir::new("roundtrip");
        let mut s = sample();
        s.grain.mode = GrainMode::Photon;
        s.boost.force_new = true; // one-shot: must not travel in a profile
        s.zones.push(crate::encode::Zone {
            start: 0,
            end: 100,
            quality: 20.0,
        });
        let path = save_profile(&dir.0, "Grainy MKV", &s).unwrap();
        assert!(path.exists());
        let back = load_profile(&dir.0, "Grainy MKV").unwrap();
        assert_eq!(back.name, "Grainy MKV");
        assert_eq!(back.schema_version, PROFILE_SCHEMA_VERSION);
        // Everything survives except the per-video zones and the one-shot.
        assert_eq!(back.settings.speed, Speed::Slow);
        assert_eq!(back.settings.crf, 22.5);
        assert_eq!(back.settings.grain.mode, GrainMode::Photon);
        assert!(back.settings.zones.is_empty());
        assert!(!back.settings.boost.force_new);
    }

    #[test]
    fn custom_args_survive_and_show_in_the_summary() {
        let dir = TempDir::new("custom");
        let mut s = sample();
        s.custom_args = "  --hierarchical-tier 2  ".to_string();
        save_profile(&dir.0, "Custom", &s).unwrap();
        let back = load_profile(&dir.0, "Custom").unwrap();
        // Raw text, spaces included.
        assert_eq!(back.settings.custom_args, s.custom_args);
        let line = summary(&s);
        assert!(line.contains("custom --hierarchical-tier 2"), "{line}");
        assert!(!summary(&sample()).contains("custom"), "{line}");
    }

    #[test]
    fn list_is_sorted_and_skips_junk() {
        let dir = TempDir::new("list");
        save_profile(&dir.0, "beta", &sample()).unwrap();
        save_profile(&dir.0, "Alpha", &sample()).unwrap();
        std::fs::write(dir.0.join("broken.json"), "not json").unwrap();
        std::fs::write(dir.0.join("notes.txt"), "hello").unwrap();
        std::fs::write(
            dir.0.join("future.json"),
            r#"{"schema_version": 99, "name": "future", "settings": {}}"#,
        )
        .unwrap();
        let names: Vec<String> = list_profiles(&dir.0)
            .unwrap()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        assert_eq!(names, vec!["Alpha".to_string(), "beta".to_string()]);
    }

    #[test]
    fn list_on_missing_folder_is_empty() {
        let dir = TempDir::new("missing");
        let missing = dir.0.join("nope");
        assert_eq!(list_profiles(&missing).unwrap(), Vec::new());
    }

    #[test]
    fn summary_shows_what_is_on() {
        let mut s = sample();
        assert_eq!(summary(&s), "slow/MKV - CRF 22.5");
        s.filters.denoise.enabled = true;
        s.filters.denoise.sigma = 2.0;
        s.boost.enabled = true;
        assert_eq!(
            summary(&s),
            "slow/MKV - CRF 22.5 - denoise 2 - boost 1 in 1"
        );
    }

    #[test]
    fn summary_mentions_subtitles_choices() {
        use crate::encode::{SubFile, SubMode, SubSettings, SubTrack};
        let mut s = sample();
        // The default (every source subtitle, no file) stays invisible:
        // exactly the pre-0.5.0 behavior, nothing worth a line.
        assert_eq!(s.subs, SubSettings::default());
        assert_eq!(summary(&s), "slow/MKV - CRF 22.5");
        s.subs.mode = SubMode::None;
        assert_eq!(summary(&s), "slow/MKV - CRF 22.5 - no subs");
        s.subs.external.push(SubFile {
            path: std::path::PathBuf::from("C:\\s.eng.srt"),
            delay_ms: 0,
        });
        assert_eq!(summary(&s), "slow/MKV - CRF 22.5 - subs 1 file(s) only");
        s.subs.mode = SubMode::Select;
        s.subs.tracks.push(SubTrack {
            stream_index: 4,
            delay_ms: 0,
        });
        assert_eq!(
            summary(&s),
            "slow/MKV - CRF 22.5 - subs 1 chosen +1 file(s)"
        );
        s.subs.external.clear();
        assert_eq!(summary(&s), "slow/MKV - CRF 22.5 - subs 1 chosen");
        // All copies everything: invisible unless files were added too.
        s.subs.mode = SubMode::All;
        assert_eq!(summary(&s), "slow/MKV - CRF 22.5");
        s.subs.external.push(SubFile {
            path: std::path::PathBuf::from("C:\\s.eng.srt"),
            delay_ms: 0,
        });
        assert_eq!(summary(&s), "slow/MKV - CRF 22.5 - subs +1 file(s)");
    }

    #[test]
    fn summary_mentions_muxing_edits() {
        use crate::encode::MuxTarget;
        let mut s = sample();
        // The default Muxing page state stays invisible.
        assert!(s.mux.is_plain());
        assert_eq!(summary(&s), "slow/MKV - CRF 22.5");
        s.mux.keep_chapters = false;
        assert_eq!(summary(&s), "slow/MKV - CRF 22.5 - no chapters");
        s.mux.order = vec![MuxTarget::Source(4)];
        s.mux.override_mut(&MuxTarget::Video).default_flag = Some(false);
        assert_eq!(
            summary(&s),
            "slow/MKV - CRF 22.5 - no chapters - reordered - track edits"
        );
    }

    #[test]
    fn delete_removes_the_file() {
        let dir = TempDir::new("delete");
        save_profile(&dir.0, "gone", &sample()).unwrap();
        delete_profile(&dir.0, "gone").unwrap();
        assert!(!profile_path(&dir.0, "gone").exists());
        assert!(delete_profile(&dir.0, "gone").is_err());
    }

    #[test]
    fn loading_a_newer_schema_fails() {
        let dir = TempDir::new("schema");
        std::fs::write(
            dir.0.join("next.json"),
            r#"{"schema_version": 7, "name": "next", "settings": {}}"#,
        )
        .unwrap();
        let err = load_profile(&dir.0, "next").unwrap_err().to_string();
        assert!(err.contains("schema version 7"), "{err}");
    }
}
