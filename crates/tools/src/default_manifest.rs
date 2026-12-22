//! The default `tools/manifest.json`, written on first launch.
//!
//! Asset globs were verified against the live GitHub APIs on 2026-12-04.
//! The `web:` prefix (mkvmerge) scrapes the project's download page - no
//! release API exists there, see `gh::web_release`.

use std::path::Path;

pub(crate) const DEFAULT_MANIFEST_JSON: &str = r#"{
  "schema_version": 1,
  "tools": {
    "svt-av1": {
      "display_name": "SVT-AV1-Essential (Uranite)",
      "repo": "Uranite/SVT-AV1-Essential-Builds",
      "binaries": ["SvtAv1EncApp.exe"],
      "optional": false,
      "asset_glob": "Windows_x86-64_ffms2_*.tar.xz",
      "variant_hints": ["x86-64-v3+znver2", "znver2", "icelake-server"],
      "install_dir": "svt-av1",
      "version_args": ["--version"]
    },
    "svt-fg": {
      "display_name": "SVT-FG / SCD-Essential (grain table + scene cuts)",
      "repo": "nekotrix/SVT-AV1-Essential",
      "binaries": ["SvtFgEssential.exe", "SvtScdEssential.exe"],
      "optional": true,
      "asset_glob": "SVT-AV1-*-Windows_Optimized.zip",
      "variant_hints": [],
      "install_dir": "svt-av1-companion",
      "version_args": ["--version"]
    },
    "ffmpeg": {
      "display_name": "FFmpeg / ffprobe (probe, audio encode, HDR extraction)",
      "repo": "BtbN/FFmpeg-Builds",
      "binaries": ["bin/ffmpeg.exe", "bin/ffprobe.exe"],
      "optional": false,
      "asset_glob": "ffmpeg-master-latest-win64-gpl.zip",
      "variant_hints": [],
      "install_dir": "ffmpeg",
      "version_args": ["-version"]
    },
    "dovi_tool": {
      "display_name": "dovi_tool (Dolby Vision)",
      "repo": "quietvoid/dovi_tool",
      "binaries": ["dovi_tool.exe"],
      "optional": true,
      "asset_glob": "*x86_64-pc-windows-msvc.zip",
      "variant_hints": [],
      "install_dir": "dovi_tool",
      "version_args": ["--version"]
    },
    "hdr10plus_tool": {
      "display_name": "hdr10plus_tool",
      "repo": "quietvoid/hdr10plus_tool",
      "binaries": ["hdr10plus_tool.exe"],
      "optional": true,
      "asset_glob": "*x86_64-pc-windows-msvc.zip",
      "variant_hints": [],
      "install_dir": "hdr10plus_tool",
      "version_args": ["--version"]
    },
    "mkvmerge": {
      "display_name": "mkvmerge (MKV assembly: tracks, chapters, Dolby Vision)",
      "repo": "web:mkvtoolnix",
      "binaries": ["mkvmerge.exe"],
      "optional": false,
      "asset_glob": "mkvtoolnix-64-bit-*.7z",
      "variant_hints": [],
      "install_dir": "mkvmerge",
      "version_args": ["--version"]
    },
    "fft3dneocl": {
      "display_name": "FFT3dNeoCL (VapourSynth denoise)",
      "repo": "HumbleUser33/FFT3dNeoCL",
      "binaries": ["fft3dneocl.dll"],
      "optional": true,
      "asset_glob": "*win-x64*.zip, fft3dneocl.dll",
      "variant_hints": [],
      "install_dir": "vapoursynth/plugins",
      "version_args": []
    }
  }
}
"#;

/// Tools a previous EssenCoder shipped and a later version dropped. Their
/// manifest rows are removed from existing installs (the update function
/// never deletes unknown ids - a hand-edited manifest stays untouched).
/// The tool's own install folder goes too: it is app-managed (the updater
/// wrote it), and with the row gone it would only sit there invisible.
const RETIRED_TOOLS: &[(&str, &str)] = &[
    // v0.6.6: the GPU SSIMULACRA2 metric lost its last user (the Denoise
    // analysis now measures size + XPSNR, docs/autofit-verdicts.md).
    ("vship", "vship"),
];

/// Display names a previous app version wrote for a tool it still ships.
/// An existing `tools/manifest.json` keeps its own wording forever (the
/// merge only ever ADDS tools), so a row whose label drifted wrong - the
/// MKV assembly moved from ffmpeg to mkvmerge in 0.5.0 - would stay wrong
/// on every updated install. Each entry: tool id, the exact stale labels
/// this app wrote, the correct one. A name the user typed by hand matches
/// none of the listed strings and is never touched.
const DISPLAY_NAME_FIXUPS: &[(&str, &[&str], &str)] = &[(
    "ffmpeg",
    &[
        "FFmpeg / ffprobe",
        "FFmpeg / ffprobe (mux + audio encode: Opus, FLAC, loudnorm)",
        "FFmpeg / ffprobe (mux + audio encode: Opus, FLAC, R128 gain)",
    ],
    "FFmpeg / ffprobe (probe, audio encode, HDR extraction)",
)];

/// Writes the default manifest only if none exists. Never overwrites a
/// manifest the user may have edited, but does append default tools that
/// appeared in a newer app version (existing entries are left untouched)
/// and removes the retired ones.
pub fn ensure_default_manifest(path: &Path) -> anyhow::Result<()> {
    if !path.exists() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, DEFAULT_MANIFEST_JSON)?;
        return Ok(());
    }
    let current = essencoder_core::ToolManifest::load(path)?;
    let defaults: essencoder_core::ToolManifest = serde_json::from_str(DEFAULT_MANIFEST_JSON)?;
    let mut tools = current.tools.clone();
    let mut added = false;
    for (id, info) in defaults.tools {
        if let std::collections::btree_map::Entry::Vacant(vac) = tools.entry(id) {
            vac.insert(info);
            added = true;
        }
    }
    let mut removed = false;
    for (id, folder) in RETIRED_TOOLS {
        if tools.remove(*id).is_some() {
            removed = true;
            if let Some(dir) = path.parent() {
                let _ = std::fs::remove_dir_all(dir.join(folder));
            }
        }
    }
    let mut renamed = false;
    for (id, stale, correct) in DISPLAY_NAME_FIXUPS {
        if let Some(info) = tools.get_mut(*id) {
            if stale.iter().any(|s| *s == info.display_name) {
                info.display_name = (*correct).to_string();
                renamed = true;
            }
        }
    }
    if added || removed || renamed {
        let merged = essencoder_core::ToolManifest {
            schema_version: current.schema_version,
            tools,
        };
        std::fs::write(path, merged.to_json_pretty()?)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_json_parses_and_has_the_companion_tools() {
        let m: essencoder_core::ToolManifest = serde_json::from_str(DEFAULT_MANIFEST_JSON).unwrap();
        let fg = m.tools.get("svt-fg").expect("svt-fg entry");
        assert_eq!(fg.repo, "nekotrix/SVT-AV1-Essential");
        assert_eq!(fg.binaries, ["SvtFgEssential.exe", "SvtScdEssential.exe"]);
        assert!(fg.optional);
        // mkvmerge: no release API anywhere (measured 2026-12-12), the
        // download page itself is the feed ("web:" prefix).
        let mkvmerge = m.tools.get("mkvmerge").expect("mkvmerge entry");
        assert_eq!(mkvmerge.repo, "web:mkvtoolnix");
        assert_eq!(mkvmerge.binaries, ["mkvmerge.exe"]);
        assert_eq!(mkvmerge.asset_glob, "mkvtoolnix-64-bit-*.7z");
        // The rule that keeps `tools/mkvmerge/` to what is actually run
        // (`install::prune_after_install`) keys on exactly those two fields:
        // an edit here must not silently switch the cleanup off.
        assert!(
            crate::install::prune_after_install(&mkvmerge.repo, &mkvmerge.binaries),
            "the shipped mkvmerge entry must be recognised as the suite it is"
        );
        // mkvmerge is NOT optional: since 0.5.0 it writes the final MKV.
        // (The flag only drives the Tools page's color for a missing row -
        // an existing user's manifest keeps what it had, the real gate is
        // the mux itself, which keeps the video and warns.)
        assert!(!mkvmerge.optional);
        // The shipped manifest must not name a retired tool (the migration
        // would be pointless, and the pins test forbids the pins table).
        assert!(!m.tools.contains_key("vship"));
    }

    #[test]
    fn ensure_manifest_removes_retired_rows_and_keeps_the_rest() {
        // An install from before v0.6.6: a vship row, a hand-added custom
        // row, and the updater's tools\vship folder on disk.
        let root = std::env::temp_dir().join("essencoder-manifest-retire");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("vship")).unwrap();
        std::fs::write(root.join("vship").join("libvship.dll"), b"not a dll").unwrap();
        let path = root.join("manifest.json");
        std::fs::write(
            &path,
            r#"{
  "schema_version": 1,
  "tools": {
    "svt-av1": {
      "display_name": "SVT-AV1 (old)",
      "repo": "someone/old",
      "binaries": ["SvtAv1EncApp.exe"],
      "optional": false,
      "asset_glob": "*.tar.xz",
      "variant_hints": [],
      "install_dir": "svt-av1",
      "version_args": ["--version"]
    },
    "vship": {
      "display_name": "VShip (GPU SSIMULACRA2)",
      "repo": "codeberg:Line-fr/Vship",
      "binaries": ["libvship.dll"],
      "optional": true,
      "asset_glob": "*.zip",
      "variant_hints": [],
      "install_dir": "vship",
      "version_args": []
    },
    "my-tool": {
      "display_name": "My hand-added tool",
      "repo": "someone/else",
      "binaries": ["my.exe"],
      "optional": true,
      "asset_glob": "*.zip",
      "variant_hints": [],
      "install_dir": "my-tool",
      "version_args": []
    }
  }
}"#,
        )
        .unwrap();
        ensure_default_manifest(&path).unwrap();
        let m = essencoder_core::ToolManifest::load(&path).unwrap();
        // Retired: the row is gone AND its updater-managed folder.
        assert!(!m.tools.contains_key("vship"), "vship row must be gone");
        assert!(!root.join("vship").exists(), "the vship folder must go too");
        // Hand-edited values survive untouched (the old display name stays).
        assert_eq!(m.tools["svt-av1"].display_name, "SVT-AV1 (old)");
        // Unknown (custom) ids are NOT retired tools - they stay.
        assert!(m.tools.contains_key("my-tool"));
        // New defaults appeared as before.
        assert!(m.tools.contains_key("mkvmerge"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn ensure_manifest_renames_stale_labels_and_keeps_hand_names() {
        // The MKV assembly moved from ffmpeg to mkvmerge in 0.5.0; an
        // install from before that still calls the row "... mux ...".
        let root = std::env::temp_dir().join("essencoder-manifest-labels");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("manifest.json");
        let mut m = essencoder_core::ToolManifest::from_json(DEFAULT_MANIFEST_JSON).unwrap();
        m.tools.get_mut("ffmpeg").unwrap().display_name =
            "FFmpeg / ffprobe (mux + audio encode: Opus, FLAC, loudnorm)".to_string();
        m.tools.get_mut("mkvmerge").unwrap().display_name = "My mux".to_string();
        std::fs::write(&path, m.to_json_pretty().unwrap()).unwrap();

        ensure_default_manifest(&path).unwrap();
        let after = essencoder_core::ToolManifest::load(&path).unwrap();
        // The label this app itself wrote gets corrected...
        assert_eq!(
            after.tools["ffmpeg"].display_name,
            "FFmpeg / ffprobe (probe, audio encode, HDR extraction)"
        );
        // ...a name the user typed stays exactly as it is.
        assert_eq!(after.tools["mkvmerge"].display_name, "My mux");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
