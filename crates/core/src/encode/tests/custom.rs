use super::*;

#[test]
fn custom_args_quoted_value_stays_one_argument() {
    assert_eq!(
        parse_custom_args(r#"  --film-grain   "3 - 5"  --fgs-seed 7 "#),
        vec!["--film-grain", "3 - 5", "--fgs-seed", "7"]
    );
    assert_eq!(parse_custom_args("   "), Vec::<String>::new());
    assert_eq!(parse_custom_args(""), Vec::<String>::new());
}

#[test]
fn custom_args_cannot_take_over_the_app_plumbing() {
    let mut s = settings();
    s.custom_args = "-i other.mkv -b wrong.webm --no-progress --crf=27".to_string();
    assert!(custom_args_problem(&parse_custom_args(&s.custom_args)).is_some());
    let args = build_encode_args(
        &s,
        std::path::Path::new("in.y4m"),
        std::path::Path::new("out.webm"),
        None,
        None,
        None,
        None,
        None,
    );
    // The app's own input/output survive untouched...
    assert_eq!(args.iter().filter(|a| a.as_str() == "-i").count(), 1);
    assert_eq!(args.iter().filter(|a| a.as_str() == "-b").count(), 1);
    assert!(!args.iter().any(|a| a.contains("wrong.webm")));
    assert!(!args.iter().any(|a| a == "--no-progress"));
    // ...and the = form of an allowed flag still gets through.
    assert!(args.iter().any(|a| a == "--crf=27"));
}

#[test]
fn filtering_drops_a_flag_with_its_value_but_not_the_next_flag() {
    // "-i" owns a value, "--no-progress" does not: the flag after it
    // must survive.
    assert_eq!(
        custom_args_filtered("-i other.mkv --mbr 5000"),
        vec!["--mbr", "5000"]
    );
    assert_eq!(
        custom_args_filtered("--no-progress --crf=27"),
        vec!["--crf=27"]
    );
    assert_eq!(custom_args_filtered("-b"), Vec::<String>::new());
}

#[test]
fn empty_custom_args_change_nothing() {
    let base = build_encode_args(
        &settings(),
        std::path::Path::new("in.y4m"),
        std::path::Path::new("out.webm"),
        None,
        None,
        None,
        None,
        None,
    );
    let mut s = settings();
    s.custom_args = "  ".to_string();
    let padded = build_encode_args(
        &s,
        std::path::Path::new("in.y4m"),
        std::path::Path::new("out.webm"),
        None,
        None,
        None,
        None,
        None,
    );
    assert_eq!(base, padded);
}
