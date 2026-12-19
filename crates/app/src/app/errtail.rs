//! Shared rendering of a failed child process's stderr.
//!
//! Several passes (audio, film analysis, index pre-warm) all need the same
//! thing from a failed tool: the last few non-empty lines in one readable
//! line, short enough for a log row, cut on a character boundary (a tool
//! error can carry non-ASCII, and slicing mid-character panics in a worker
//! under `panic=abort`). That clamp was patched into every copy at once in
//! the 0.7 review - so it lives here now, once.
//!
//! The scoring pass (`boost_passes::stderr_tail`) deliberately does NOT
//! use this: it works on already-streamed `String` lines and starts at the
//! last error-looking line - a different selection, pinned by tests.

/// Last `keep` non-empty lines of `stderr`, joined with " | " and clamped
/// through [`clamp_tail`] to `max` characters.
pub(crate) fn stderr_tail(stderr: &[u8], keep: usize, max: usize) -> String {
    let text = String::from_utf8_lossy(stderr);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(keep);
    clamp_tail(&lines[start..].join(" | "), max)
}

/// Keep the last `max` bytes of `joined`, on a character boundary, marked
/// with a leading `...` when it was cut.
pub(crate) fn clamp_tail(joined: &str, max: usize) -> String {
    if joined.len() > max {
        let mut cut = joined.len() - max;
        while !joined.is_char_boundary(cut) {
            cut += 1;
        }
        format!("...{}", &joined[cut..])
    } else {
        joined.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_last_lines_joined() {
        let stderr = b"line one\n\nline two\nline three\n";
        assert_eq!(stderr_tail(stderr, 2, 300), "line two | line three");
    }

    #[test]
    fn empty_or_blank_input_is_empty_string() {
        assert_eq!(stderr_tail(b"", 4, 300), "");
        assert_eq!(stderr_tail(b"  \n\t\n", 4, 300), "");
    }

    #[test]
    fn clamps_on_a_character_boundary() {
        // 3-byte euro signs: a naive byte cut lands inside one (1400 % 3
        // == 2) - the helper must step to the boundary instead of panicking.
        let s = "a".repeat(1000) + &"€".repeat(500); // 2 500 bytes
        let clamped = clamp_tail(&s, 100);
        assert_eq!(clamped, format!("...{}", "€".repeat(33)));
    }

    #[test]
    fn short_input_passes_through() {
        assert_eq!(clamp_tail("plain", 300), "plain");
    }
}
