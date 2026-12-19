//! User-typed custom encoder arguments: the banned-flag guard (the app's
//! plumbing must not be taken over) and the filtered parse.

/// Builds the full SvtAv1EncApp argument vector (excluding argv[0]).
///
/// `sample` is set for a test encode (`--skip`/`--frames`).
/// `color` is only passed for piped (y4m) input, where the stream itself
/// carries no color metadata.
/// `crop` is the `--crop` value (`W:H:X:Y`, see `crate::crop`): only for
/// direct file input, the piped path crops inside the `.vpy` instead.
/// Options the app must keep control of: (flag, why). Input, output, the
/// progress reporting the progress bar parses, and the switches that would
/// make the encoder print and exit instead of encoding.
const BANNED_FLAGS: &[(&str, &str)] = &[
    ("-i", "the source is chosen on the Video page"),
    ("--input", "the source is chosen on the Video page"),
    ("-b", "the output is chosen on the Encode page"),
    ("--output", "the output is chosen on the Encode page"),
    (
        "-c",
        "the app uses the encoder config file for long zone lists",
    ),
    (
        "--config",
        "the app uses the encoder config file for long zone lists",
    ),
    (
        "-o",
        "it dumps the raw reconstructed video next to the encode",
    ),
    (
        "--recon",
        "it dumps the raw reconstructed video next to the encode",
    ),
    ("--progress", "the progress bar reads the encoder's output"),
    (
        "--no-progress",
        "the progress bar reads the encoder's output",
    ),
    ("--help", "the encoder would only print its help and exit"),
    (
        "--version",
        "the encoder would only print its version and exit",
    ),
];

/// Splits the free-text "custom options" field into encoder arguments:
/// whitespace separated, double quotes keep one value together.
pub fn parse_custom_args(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    for c in text.chars() {
        match c {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Explains the first option the custom field must not contain, if any.
pub fn custom_args_problem(args: &[String]) -> Option<String> {
    for arg in args {
        let name = arg.split('=').next().unwrap_or(arg);
        if let Some((flag, why)) = BANNED_FLAGS.iter().find(|(f, _)| *f == name) {
            return Some(format!("{flag} cannot be set here: {why}"));
        }
    }
    None
}

/// The custom field as arguments to append, with anything the app owns
/// dropped. A dropped flag also swallows its value, recognisable because a
/// value never starts with `-` (which also means a boolean flag like
/// `--no-progress` does not eat the flag coming after it).
pub(crate) fn custom_args_filtered(text: &str) -> Vec<String> {
    let parsed = parse_custom_args(text);
    let mut out = Vec::new();
    let mut skip_value = false;
    for (i, arg) in parsed.iter().enumerate() {
        if skip_value {
            skip_value = false;
            continue;
        }
        let name = arg.split('=').next().unwrap_or(arg);
        if BANNED_FLAGS.iter().any(|(f, _)| *f == name) {
            let has_value =
                !arg.contains('=') && parsed.get(i + 1).is_some_and(|next| !next.starts_with('-'));
            skip_value = has_value;
            continue;
        }
        out.push(arg.clone());
    }
    out
}
