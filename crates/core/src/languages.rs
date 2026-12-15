//! The language list the Muxing page offers, generated from the bundled
//! mkvmerge (`scripts/gen-language-list.ps1`). Never hand-written: it
//! is exactly what mkvtoolnix knows, so every entry it offers is one
//! `--language` accepts. Rows that carry an ISO 639-2 code are kept -
//! the ~1000 languages a track is actually named in (a few merge into
//! one code; the first name listed wins, matching what a user searches).

/// One language: the ISO 639-2 code mkvmerge writes into the file (the
/// three-letter tag MediaInfo shows), the ISO 639-1 code when the
/// language has one (display only), and the English name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Language {
    pub code: &'static str,
    pub iso1: &'static str,
    pub name: &'static str,
}

const TSV: &str = include_str!("../assets/languages.tsv");

/// Parses one TSV line, `<iso2>\t<iso1>\t<name>` (the ISO 639-1 field
/// is empty for languages without a two-letter code).
fn parse_line(line: &'static str) -> Option<Language> {
    let mut cols = line.split('\t');
    let code = cols.next()?.trim();
    let iso1 = cols.next()?.trim();
    let name = cols.next()?.trim();
    if code.is_empty() || name.is_empty() {
        return None;
    }
    Some(Language { code, iso1, name })
}

/// All languages, sorted by name (what the generation script wrote).
pub fn all() -> &'static [Language] {
    static ALL: std::sync::OnceLock<Vec<Language>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| {
        TSV.lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(parse_line)
            .collect()
    })
}

/// The display name for a code, "eng - English" style; `None` for an
/// unknown or empty code (the caller shows the raw value then - mkvmerge
/// may have accepted a free-text tag, and it must stay visible).
pub fn name_of(code: &str) -> Option<&'static str> {
    if code.is_empty() {
        return None;
    }
    Some(all().iter().find(|l| l.code == code)?.name)
}

/// The ISO 639-1 hint for a code ("eng" -> Some("en")), for the
/// "dut / nl - Dutch" display.
pub fn iso1_of(code: &str) -> Option<&'static str> {
    all()
        .iter()
        .find(|l| l.code == code)
        .filter(|l| !l.iso1.is_empty())
        .map(|l| l.iso1)
}

/// The list filtered by a search word (case-insensitive substring of
/// the name, or a code prefix) - empty search returns everything.
pub fn search(query: &str) -> Vec<Language> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return all().to_vec();
    }
    all()
        .iter()
        .filter(|l| {
            l.name.to_lowercase().contains(&q)
                || l.code.starts_with(&q)
                || (!l.iso1.is_empty() && l.iso1.starts_with(&q))
        })
        .copied()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_generated_table_parses_and_names_the_common_codes() {
        let all = all();
        assert!(all.len() > 400, "only {} languages parsed", all.len());
        assert_eq!(name_of("eng"), Some("English"));
        assert_eq!(name_of("fre"), Some("French"));
        assert_eq!(name_of("dut"), Some("Dutch"));
        assert_eq!(name_of("und"), Some("Undetermined"));
        // Unknown or empty codes have no name (the caller shows the raw
        // value, it must not look like a real language name).
        assert_eq!(name_of("xxx"), None);
        assert_eq!(name_of(""), None);
        assert_eq!(iso1_of("dut"), Some("nl"));
        assert_eq!(iso1_of("und"), None);
    }

    #[test]
    fn search_matches_name_code_and_iso1() {
        let hits = search("dutch");
        assert!(hits.iter().any(|l| l.code == "dut"));
        assert!(search("eng").iter().any(|l| l.code == "eng"));
        assert!(search("nl").iter().any(|l| l.code == "dut"));
        assert!(search("").len() >= all().len());
        assert!(search("zzzznothing").is_empty());
    }
}
