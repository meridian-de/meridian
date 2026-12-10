//! Thumbnails as the freedesktop thumbnail specification keeps them, made
//! by whatever program made them: a PNG in the cache's `thumbnails`,
//! named for the MD5 of the file's address, in a folder for its size.

use std::fmt::Write;
use std::path::PathBuf;

use md5::{Digest, Md5};

/// The largest thumbnail kept of the file at `uri`.
pub fn of(uri: &str) -> Option<PathBuf> {
    let name = name_of(uri);
    let thumbnails = meridian_dirs::cache_home().join("thumbnails");
    ["xx-large", "x-large", "large", "normal"]
        .iter()
        .map(|size| thumbnails.join(size).join(&name))
        .find(|path| path.is_file())
}

pub fn name_of(uri: &str) -> String {
    let mut name = String::with_capacity(36);
    for byte in Md5::digest(uri.as_bytes()) {
        write!(name, "{byte:02x}").expect("writing hex digits to String cannot fail");
    }
    name.push_str(".png");
    name
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_thumbnail_is_named_for_its_file_s_address() {
        // The specification's own example.
        assert_eq!(
            super::name_of("file:///home/jens/photos/me.png"),
            "c6ee772d9e49320e97ec29a7eb5b1697.png"
        );
    }
}
