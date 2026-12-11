use std::path::{Path, PathBuf};

use meridian_text::{Font, Typesetter, register_font_file};

const TESTS_FONT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../meridian-testing/fonts/InterVariable.ttf"
);

#[test]
fn a_font_registered_from_a_file_sets_text_and_is_named_by_it() {
    register_font_file(Path::new(TESTS_FONT)).expect("the tests' font");
    let mut typesetter = Typesetter::default();
    let set = typesetter.set("Keyboard", &Font::BODY.family("Inter Variable"), None);
    let sources: Vec<_> = set
        .runs
        .iter()
        .map(|run| typesetter.source(&run.font))
        .collect();
    assert_eq!(sources, [Some((PathBuf::from(TESTS_FONT), 0))]);
}

#[test]
fn features_a_description_turns_on_change_the_glyphs() {
    // A family whose digits are as wide as their shapes unless asked.
    register_font_file(Path::new(TESTS_FONT)).expect("the tests' font");
    let proportional = "Inter Variable 11";
    let mut typesetter = Typesetter::default();
    let widths = |typesetter: &mut Typesetter, font: &Font| {
        ["1111", "0000"].map(|digits| typesetter.set(digits, font, None).width)
    };
    let [ones, zeros] = widths(&mut typesetter, &Font::from_description(proportional));
    assert!(ones < zeros - 1.0, "{ones} and {zeros}");
    let tabular = Font::from_description(&format!("{proportional} #tnum=1"));
    let [ones, zeros] = widths(&mut typesetter, &tabular);
    assert!((ones - zeros).abs() < 1e-3, "{ones} and {zeros}");
    let tabular = Font::from_description(&format!("{proportional} #zero")).tabular();
    let [ones, zeros] = widths(&mut typesetter, &tabular);
    assert!((ones - zeros).abs() < 1e-3, "{ones} and {zeros}");
    typesetter.follow_session(proportional, 1.0);
    let [ones, zeros] = widths(&mut typesetter, &Font::BODY);
    assert!(ones < zeros - 1.0, "{ones} and {zeros}");
    let [ones, zeros] = widths(&mut typesetter, &Font::BODY.tabular());
    assert!((ones - zeros).abs() < 1e-3, "{ones} and {zeros}");
    typesetter.follow_session(&format!("{proportional} #tnum=1"), 1.0);
    let [ones, zeros] = widths(&mut typesetter, &Font::BODY);
    assert!(
        (ones - zeros).abs() < 1e-3,
        "interface #tnum=1 must propagate to Font::BODY: {ones} and {zeros}"
    );
}
