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

#[test]
fn upright_only_fonts_preserve_synthetic_skew_and_static_fonts_preserve_embolden() {
    let manrope = Path::new("/usr/share/meridian/fonts/Manrope[wght].ttf");
    if manrope.is_file() {
        register_font_file(manrope).expect("Manrope font");
        let mut typesetter = Typesetter::default();
        let italic = typesetter.set("Italic", &Font::from_description("Manrope Italic 16"), None);
        assert!(
            (italic.runs[0].skew - 14.0).abs() < 0.01,
            "Manrope italic must carry synthetic 14-deg skew, got {}",
            italic.runs[0].skew
        );
        let upright = typesetter.set("Regular", &Font::from_description("Manrope 16"), None);
        assert!(upright.runs[0].skew.abs() < f32::EPSILON);
    }

    let static_regular =
        Path::new("/usr/share/fonts/google-droid-sans-fonts/DroidSansFallbackFull.ttf");
    if static_regular.is_file() {
        register_font_file(static_regular).expect("static regular font");
        let mut typesetter = Typesetter::default();
        let bold = typesetter.set(
            "Bold",
            &Font::from_description("Droid Sans Fallback Bold 16"),
            None,
        );
        if typesetter.source(&bold.runs[0].font).map(|(p, _)| p)
            == Some(static_regular.to_path_buf())
        {
            assert!(
                bold.runs[0].embolden,
                "static regular-only font asked for Bold must request synthetic embolden"
            );
        }
    }
}
