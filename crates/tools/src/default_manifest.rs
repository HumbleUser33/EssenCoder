//! The default `tools/manifest.json`, written on first launch.
//!
//! Asset globs were verified against the live GitHub APIs on 2026-12-04.
//! `.7z` assets (VapourSynth) are not extractable in P0 and will show a
//! clear error; manual install instructions come with P2/P3.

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
    "ffmpeg": {
      "display_name": "FFmpeg / ffprobe",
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
    "fft3dneocl": {
      "display_name": "FFT3dNeoCL (VapourSynth denoise)",
      "repo": "HumbleUser33/FFT3dNeoCL",
      "binaries": ["fft3dneocl.dll"],
      "optional": true,
      "asset_glob": "*win-x64*.zip",
      "variant_hints": [],
      "install_dir": "vapoursynth/plugins",
      "version_args": ["--version"]
    }
  }
}
"#;

/// Writes the default manifest only if none exists.
/// Never overwrites a manifest the user may have edited.
pub fn ensure_default_manifest(path: &Path) -> anyhow::Result<()> {
    if !path.exists() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, DEFAULT_MANIFEST_JSON)?;
    }
    Ok(())
}
