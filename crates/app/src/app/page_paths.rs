//! Output and temporary path naming for the encode pipeline. Pure string
//! and path maths - no I/O - so the rules (where the mux temp lands, what
//! the generated `.vpy` is called) are unit-tested without a disk.

use std::path::{Path, PathBuf};

use essencoder_core::encode::Container;

/// `Sample.mkv` -> `Sample.av1.webm` / `Sample.av1.mkv` (same folder).
pub(crate) fn default_output(source: &Path, container: Container) -> String {
    source
        .with_extension(format!("av1.{}", container.as_str()))
        .display()
        .to_string()
}

/// Output path for the test encode, derived from the user's output
/// (keeps the container extension of that output).
pub(crate) fn test_output_for(output: &str) -> String {
    let path = Path::new(output);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "output".to_string());
    let ext = match path.extension().and_then(|e| e.to_str()) {
        Some("mkv") => "mkv",
        _ => "webm",
    };
    path.parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!("{stem}-test.{ext}"))
        .display()
        .to_string()
}

/// Where the encoder writes for the MKV pipeline: a temporary WebM that
/// ffmpeg copy-muxes (with the source's audio/subtitles) into the final
/// `.mkv`, then deletes.
pub(crate) fn mux_temp_path(final_out: &Path) -> PathBuf {
    let stem = final_out
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "output".to_string());
    final_out.with_file_name(format!("{stem}.mux-temp.webm"))
}

/// For a Dolby Vision output: mkvmerge's intermediate file. The encoder's
/// temp video is remuxed here first so it becomes real Matroska carrying
/// the container-level **Dolby Vision configuration record** ffmpeg cannot
/// write, then swapped into the mux-temp path (AGENTS.md item 31).
pub(crate) fn dvstep_temp_path(final_out: &Path) -> PathBuf {
    let stem = final_out
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "output".to_string());
    final_out.with_file_name(format!("{stem}.dvstep-temp.mkv"))
}

/// The generated `.vpy` goes next to the output file for debugging.
pub(crate) fn vpy_path_for(output: &Path) -> PathBuf {
    output.with_extension("essencoder.vpy")
}

/// Temporary dynamic-HDR extraction file (DV RPU / HDR10+ JSON), next to
/// the encoder output and deleted once the encode is through.
pub(crate) fn dyn_meta_temp_path(encode_out: &Path, suffix: &str) -> PathBuf {
    let stem = encode_out
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "output".to_string());
    encode_out.with_file_name(format!("{stem}.{suffix}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_paths() {
        assert_eq!(
            default_output(Path::new(r"C:\v\Sample.mkv"), Container::WebM),
            r"C:\v\Sample.av1.webm"
        );
        assert_eq!(
            default_output(Path::new(r"C:\v\Sample.mkv"), Container::Mkv),
            r"C:\v\Sample.av1.mkv"
        );
        assert_eq!(
            test_output_for(r"C:\v\Sample.av1.webm"),
            r"C:\v\Sample.av1-test.webm"
        );
        assert_eq!(
            test_output_for(r"C:\v\Sample.av1.mkv"),
            r"C:\v\Sample.av1-test.mkv"
        );
        assert_eq!(
            mux_temp_path(Path::new(r"C:\v\Sample.av1.mkv")),
            PathBuf::from(r"C:\v\Sample.av1.mux-temp.webm")
        );
    }

    #[test]
    fn vpy_next_to_output() {
        assert_eq!(
            vpy_path_for(Path::new(r"C:\v\Sample.av1.webm")),
            PathBuf::from(r"C:\v\Sample.av1.essencoder.vpy")
        );
    }
}
