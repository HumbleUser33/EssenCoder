//! The default `tools/manifest.json`, written on first launch.
//!
//! Asset globs were verified against the live GitHub APIs on 2026-12-04.
//! The `web:` prefix (mkvmerge) scrapes the project's download page - no
//! release API exists there, see `gh::web_release`.

use std::path::Path;

pub const DEFAULT_MANIFEST_JSON: &str = r#"{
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
      "display_name": "FFmpeg / ffprobe (mux + audio encode: Opus, FLAC, R128 gain)",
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
    },
    "vship": {
      "display_name": "VShip (GPU SSIMULACRA2, Denoise film analysis)",
      "repo": "codeberg:Line-fr/Vship",
      "binaries": ["libvship.dll"],
      "optional": true,
      "asset_glob": "FFVship_Vulkan.zip",
      "variant_hints": [],
      "install_dir": "vship",
      "version_args": []
    }
  }
}
"#;

/// Writes the default manifest only if none exists. Never overwrites a
/// manifest the user may have edited, but does append default tools that
/// appeared in a newer app version (existing entries are left untouched).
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
    if added {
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
        // VShip ships from Codeberg (Gitea API via the "codeberg:" prefix).
        let vship = m.tools.get("vship").expect("vship entry");
        assert_eq!(vship.repo, "codeberg:Line-fr/Vship");
        assert_eq!(vship.binaries, ["libvship.dll"]);
        assert_eq!(vship.asset_glob, "FFVship_Vulkan.zip");
        assert!(vship.optional);
        // mkvmerge: no release API anywhere (measured 2026-12-12), the
        // download page itself is the feed ("web:" prefix).
        let mkvmerge = m.tools.get("mkvmerge").expect("mkvmerge entry");
        assert_eq!(mkvmerge.repo, "web:mkvtoolnix");
        assert_eq!(mkvmerge.binaries, ["mkvmerge.exe"]);
        assert_eq!(mkvmerge.asset_glob, "mkvtoolnix-64-bit-*.7z");
        // mkvmerge is NOT optional: since 0.5.0 it writes the final MKV.
        // (The flag only drives the Tools page's color for a missing row -
        // an existing user's manifest keeps what it had, the real gate is
        // the mux itself, which keeps the video and warns.)
        assert!(!mkvmerge.optional);
    }
}
