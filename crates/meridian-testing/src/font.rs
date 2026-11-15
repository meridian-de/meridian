//! The font text in a session is set in, kept with the tests so that text
//! comes out the same on every machine whatever fonts it has installed.

use std::{fs, path::Path};

/// Inter, under the SIL Open Font License beside it.
pub const FONT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/fonts/InterVariable.ttf");
/// Its family, the interface font of a session.
pub const FONT_FAMILY: &str = "Inter Variable";

/// Has text this process sets in [`FONT_FAMILY`] set in [`FONT`], ahead of
/// a copy of the family installed.
pub fn register_font() {
    meridian_text::register_font_file(Path::new(FONT)).expect("the tests' font read");
}

/// Adds [`FONT`] to the fonts of the session's programs, as their user's
/// own, and takes it alone for its family, so that they set text in it
/// whichever copy of the family is installed.
pub(crate) fn write_font_config(config_home: &Path) {
    let folder = Path::new(FONT).parent().expect("the font's folder");
    let config = format!(
        r#"<?xml version="1.0"?>
<!DOCTYPE fontconfig SYSTEM "urn:fontconfig:fonts.dtd">
<fontconfig>
  <dir>{folder}</dir>
  <selectfont>
    <rejectfont><pattern><patelt name="family"><string>{FONT_FAMILY}</string></patelt></pattern></rejectfont>
    <acceptfont><pattern><patelt name="file"><string>{FONT}</string></patelt></pattern></acceptfont>
  </selectfont>
</fontconfig>
"#,
        folder = folder.display()
    );
    let directory = config_home.join("fontconfig");
    fs::create_dir_all(&directory).expect("a directory for the font configuration");
    fs::write(directory.join("fonts.conf"), config).expect("the font configuration written");
}
