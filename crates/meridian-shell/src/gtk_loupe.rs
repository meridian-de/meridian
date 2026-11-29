//! GTK4 apps show a loupe of their own over text a finger selects, and
//! Meridian shows one over every app's. The user's GTK stylesheet keeps a
//! block of Meridian's hiding GTK's, so there are never two: added when it
//! is missing, and nothing else in the file touched.

use std::{fs, io::Write, path::Path};

const MARK: &str = "/* Meridian: the desktop shows its own loupe";
const BLOCK: &str = "/* Meridian: the desktop shows its own loupe over text a finger selects. */
popover.magnifier {
    opacity: 0;
}
";

/// Adds the block to the user's GTK stylesheet, unless it is there.
pub fn keep_hidden() {
    let path = meridian_dirs::config_home().join("gtk-4.0").join("gtk.css");
    if let Err(error) = add_block(&path) {
        tracing::warn!(
            "GTK's own loupe stays, as {} was not written: {error}",
            path.display()
        );
    }
}

fn add_block(path: &Path) -> std::io::Result<()> {
    let kept = match fs::read_to_string(path) {
        Ok(kept) => kept,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    if kept.contains(MARK) {
        return Ok(());
    }
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let before = match kept.as_str() {
        "" => "",
        text if text.ends_with("\n\n") => "",
        text if text.ends_with('\n') => "\n",
        _ => "\n\n",
    };
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    write!(file, "{before}{BLOCK}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_block_goes_after_what_is_there_once() {
        let folder = std::env::temp_dir().join(format!("gtk-loupe-{}", std::process::id()));
        let path = folder.join("gtk-4.0").join("gtk.css");
        fs::create_dir_all(path.parent().expect("a folder")).expect("the folder made");
        fs::write(&path, "window { color: red; }").expect("the user's styles");
        add_block(&path).expect("added");
        add_block(&path).expect("left as it is");
        let written = fs::read_to_string(&path).expect("read back");
        assert_eq!(written, format!("window {{ color: red; }}\n\n{BLOCK}"));
        fs::remove_dir_all(folder).expect("cleaned up");
    }

    #[test]
    fn with_no_stylesheet_it_is_made_with_the_block_alone() {
        let folder = std::env::temp_dir().join(format!("gtk-loupe-new-{}", std::process::id()));
        let path = folder.join("gtk-4.0").join("gtk.css");
        add_block(&path).expect("made");
        assert_eq!(fs::read_to_string(&path).expect("read back"), BLOCK);
        fs::remove_dir_all(folder).expect("cleaned up");
    }
}
