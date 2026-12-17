//! Version-string helpers and a small case-insensitive glob matcher.
//! Pure functions used by the tools crate.

/// Extract the first version-looking token (`digits.digits[.digits]`)
/// from a line of program output. Used to normalize `--version` output
/// across tools that all format it differently.
pub fn extract_version(text: &str) -> Option<String> {
    let bytes: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == '.') {
            i += 1;
        }
        let token: String = bytes[start..i].iter().collect();
        let trimmed = token.trim_matches('.');
        let parts: Vec<&str> = trimmed.split('.').collect();
        if parts.len() >= 2
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.parse::<u64>().is_ok())
        {
            return Some(trimmed.to_string());
        }
    }
    None
}

/// Case-insensitive glob with `*` only (no `?`, no classes).
pub(crate) fn matches_glob(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    glob(&p, &n)
}

/// Display-only short form of a release tag: the first `1.2`-style number
/// in the tag ("FFT3dNeoCL-v1.1" -> "1.1", "v5.1.2" -> "5.1.2", and a
/// whole leading run: "104.0" -> "104.0", never "4.0"), otherwise the tag
/// unchanged ("latest", "pgo-build-2026-12-03-2a341eb3a").
pub fn short_version(tag: &str) -> String {
    let b: Vec<char> = tag.chars().collect();
    let mut i = 0;
    while i < b.len() {
        if !b[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        // The token starts at a whole run of digits (`104`, not its tail
        // `4`) - a `digits . digits` match inside a longer number is not
        // a version boundary.
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i + 1 < b.len() && b[i] == '.' && b[i + 1].is_ascii_digit() {
            let mut end = i;
            while end + 1 < b.len() && b[end] == '.' && b[end + 1].is_ascii_digit() {
                end += 1;
                while end < b.len() && b[end].is_ascii_digit() {
                    end += 1;
                }
            }
            return b[start..end].iter().collect();
        }
    }
    tag.to_string()
}

/// Like `matches_glob` but the pattern may be a comma-separated list
/// (e.g. `"*win-x64*.zip, fft3dneocl.dll"`: a release may ship an
/// archive or the raw binary directly).
pub fn matches_any_glob(patterns: &str, name: &str) -> bool {
    patterns
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .any(|p| matches_glob(p, name))
}

fn glob(p: &[char], n: &[char]) -> bool {
    if p.is_empty() {
        return n.is_empty();
    }
    if p[0] == '*' {
        // Try every split point for the wildcard.
        for skip in 0..=n.len() {
            if glob(&p[1..], &n[skip..]) {
                return true;
            }
        }
        false
    } else if !n.is_empty() && p[0] == n[0] {
        glob(&p[1..], &n[1..])
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_version_from_real_output() {
        assert_eq!(
            extract_version("SvtAv1EncApp v4.3.1").as_deref(),
            Some("4.3.1")
        );
        assert_eq!(
            extract_version("ffmpeg version 7.1-essentials_build").as_deref(),
            Some("7.1")
        );
        assert_eq!(extract_version("dovi_tool 2.6.2").as_deref(), Some("2.6.2"));
        assert_eq!(extract_version("VapourSynth R68").as_deref(), None);
        assert_eq!(extract_version("no digits here").as_deref(), None);
    }

    #[test]
    fn glob_matching() {
        assert!(matches_glob(
            "*windows*msvc*.zip",
            "SvtAv1-windows-msvc-x86_64.zip"
        ));
        assert!(matches_glob(
            "*windows*msvc*.zip",
            "SVTAV1-WINDOWS-MSVC.zip"
        ));
        assert!(!matches_glob("*windows*msvc*.zip", "svt-av1-linux.tar.xz"));
        assert!(matches_glob("*.7z", "ffmpeg.7z"));
        assert!(!matches_glob("*.7z", "ffmpeg.zip"));
        assert!(matches_glob("*", "anything"));
    }

    #[test]
    fn short_version_from_real_tags() {
        assert_eq!(short_version("FFT3dNeoCL-v1.1"), "1.1");
        assert_eq!(short_version("v5.1.2"), "5.1.2");
        assert_eq!(short_version("2.3.4"), "2.3.4");
        assert_eq!(short_version("v4.3.1-fgs_hotfix-Essential"), "4.3.1");
        // Whole leading digit run: MKVToolNix moved to two-part versions
        // ("104.0"), and the old scanner cut inside the number ("4.0").
        assert_eq!(short_version("104.0"), "104.0");
        assert_eq!(short_version("96.0.0"), "96.0.0");
        assert_eq!(short_version("v10.0"), "10.0");
        // No number: keep the tag verbatim.
        assert_eq!(short_version("latest"), "latest");
        assert_eq!(
            short_version("pgo-build-2026-12-03-2a341eb3a"),
            "pgo-build-2026-12-03-2a341eb3a"
        );
    }

    #[test]
    fn any_glob_matches_lists() {
        let list = "*win-x64*.zip, fft3dneocl.dll";
        assert!(matches_any_glob(list, "FFT3dNeoCL-v1.0-win-x64.zip"));
        assert!(matches_any_glob(list, "fft3dneocl.dll"));
        assert!(!matches_any_glob(list, "FFT3dNeoCL-v1.0-linux.tar.xz"));
        // Single patterns keep working, empty parts are ignored.
        assert!(matches_any_glob("*.zip", "a.zip"));
        assert!(!matches_any_glob("", "a.zip"));
    }
}
