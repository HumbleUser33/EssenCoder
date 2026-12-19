//! Per-scene CRF zones: quarter formatting, the 2048-char CLI merge fallback
//! (upstream #52) and the config-file form that carries long lists.
use super::settings::Zone;

/// Formats a quarter-step value with the shortest representation:
/// 32.0 -> "32", 32.25 -> "32.25", 32.5 -> "32.5".
pub(crate) fn format_quarter(value: f64) -> String {
    let quarters = (value * 4.0).round() as i64;
    if quarters % 4 == 0 {
        (quarters / 4).to_string()
    } else if quarters % 2 == 0 {
        format!("{}.5", quarters / 4)
    } else {
        format!("{}.{:02}", quarters / 4, (quarters % 4) * 25)
    }
}

/// Builds the zones string `start,end,quality;...` (`--zones`).
pub(crate) fn zones_to_arg(zones: &[Zone]) -> Option<String> {
    if zones.is_empty() {
        return None;
    }
    Some(
        zones
            .iter()
            .map(|z| format!("{},{},{}", z.start, z.end, format_quarter(z.quality)))
            .collect::<Vec<_>>()
            .join(";"),
    )
}

/// Hard character limit for the `--zones` argument value.
///
/// SvtAv1EncApp copies every command-line value into a fixed
/// 2048-byte buffer (`COMMAND_LINE_MAX_SIZE` in `app_config.c`) with
/// `strcpy_s`: a value longer than 2047 characters trips the CRT
/// parameter check and the encoder `__fastfail`s with `0xc0000409`
/// before encoding starts. Measured on v4.3.1-fast (2024 chars
/// encode, 2049 chars crash the process); keep a little margin.
/// See `docs/report-zones-2048-crash.md`.
pub const ZONES_ARG_MAX_CHARS: usize = 2000;

/// Merges adjacent zones until the `--zones` argument fits `max_len`
/// characters (see [`ZONES_ARG_MAX_CHARS`]).
///
/// TODO(upstream#52): delete this function and both call sites once
/// the bundled SVT-AV1-Essential carries the native fix for the
/// 2048-byte option-value fastfail (nekotrix/SVT-AV1-Essential#52).
/// The `-c` config-file handoff (zones_config_text) stays: it also
/// dodges the 32 767-char Windows command-line limit. See AGENTS.md
/// roadmap 15b.
///
/// Each merge takes the neighbouring pair with the smallest quality
/// gap (ties: the shorter combined span) and replaces it with one
/// zone whose quality is the span-weighted mean, rounded to a quarter
/// step. Frame coverage is preserved: the first start, the last end
/// and gapless continuity are identical before and after. Lists that
/// already fit come back unchanged.
pub fn fit_zones_arg(zones: &[Zone], max_len: usize) -> Vec<Zone> {
    let mut out: Vec<Zone> = zones.to_vec();
    while out.len() > 1 && zones_to_arg(&out).is_some_and(|s| s.len() > max_len) {
        // Nearest-quality neighbouring pair to fuse.
        let mut best = 0usize;
        let mut best_gap = f64::MAX;
        let mut best_len = u64::MAX;
        for i in 0..out.len() - 1 {
            let (a, b) = (out[i], out[i + 1]);
            let gap = (a.quality - b.quality).abs();
            let len = a.end.saturating_sub(a.start) + b.end.saturating_sub(b.start) + 2;
            if gap < best_gap || (gap == best_gap && len < best_len) {
                best = i;
                best_gap = gap;
                best_len = len;
            }
        }
        let (a, b) = (out[best], out[best + 1]);
        let la = a.end.saturating_sub(a.start) + 1;
        let lb = b.end.saturating_sub(b.start) + 1;
        let mean = (a.quality * la as f64 + b.quality * lb as f64) / (la + lb) as f64;
        out[best] = Zone {
            start: a.start,
            end: b.end,
            quality: (mean * 4.0).round() / 4.0,
        };
        out.remove(best + 1);
    }
    out
}

/// True when the zone list is too long for the command line and must
/// go through the encoder's `-c` config file instead (see
/// [`ZONES_ARG_MAX_CHARS`] for why).
pub fn zones_need_config_file(zones: &[Zone]) -> bool {
    zones_to_arg(zones).is_some_and(|a| a.len() > ZONES_ARG_MAX_CHARS)
}

/// The `-c` config-file content carrying the zone list: the encoder's
/// config reader allocates words dynamically (no 2048 cap) and feeds
/// them to the same zone parser. The token is the internal name,
/// without dashes - `--zones` is rejected as an unknown token (both
/// verified against v4.3.1-fast). Command-line options keep priority
/// over the file, so the caller must NOT also pass `--zones`.
pub fn zones_config_text(zones: &[Zone]) -> Option<String> {
    zones_to_arg(zones).map(|arg| format!("Zones {arg}\n"))
}
