//! Pictures of a cursor theme's cursors, read from its Xcursor files, for
//! the themes to be told apart before one is picked.

use std::path::{Path, PathBuf};

const SHOWN: [&[&str]; 3] = [
    &["default", "left_ptr"],
    &["pointer", "hand2", "hand1"],
    &["text", "xterm"],
];

const MAGIC: &[u8; 4] = b"Xcur";
const IMAGE: u32 = 0xfffd_0002;
const ENTRY: usize = 12;
const IMAGE_HEADER: usize = 36;

/// A cursor's picture: its size, and its pixels as the file keeps them,
/// four bytes each, blue first, with the color premultiplied.
#[derive(Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// The folder of the cursor theme `id` in the first of `bases` that has
/// one.
pub fn folder(bases: &[PathBuf], id: &str) -> Option<PathBuf> {
    bases
        .iter()
        .map(|base| base.join(id).join("cursors"))
        .find(|folder| folder.is_dir())
}

/// The pointer, the hand and the text cursor in `folder`, those it has, at
/// the size nearest `size`.
pub fn pictures(folder: &Path, size: u32) -> Vec<Picture> {
    SHOWN
        .iter()
        .filter_map(|names| {
            let bytes = names
                .iter()
                .find_map(|name| std::fs::read(folder.join(name)).ok())?;
            picture(&bytes, size)
        })
        .collect()
}

fn picture(bytes: &[u8], size: u32) -> Option<Picture> {
    if bytes.get(..4)? != MAGIC {
        return None;
    }
    let header = word(bytes, 4)? as usize;
    let entries = word(bytes, 12)? as usize;
    let images = (0..entries.min(bytes.len() / ENTRY))
        .filter_map(|index| {
            let at = header.checked_add(index * ENTRY)?;
            (word(bytes, at)? == IMAGE).then_some((word(bytes, at + 4)?, word(bytes, at + 8)?))
        })
        .collect::<Vec<_>>();
    let &(_, position) = images
        .iter()
        .min_by_key(|(nominal, _)| nominal.abs_diff(size))?;
    let at = position as usize;
    let (width, height) = (word(bytes, at + 16)?, word(bytes, at + 20)?);
    let start = at + IMAGE_HEADER;
    let length = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    let pixels = bytes.get(start..start.checked_add(length)?)?.to_vec();
    Some(Picture {
        width,
        height,
        pixels,
    })
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    let word = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(word.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xcursor(images: &[(u32, u32)]) -> Vec<u8> {
        let mut file = Vec::new();
        let header = 16u32;
        let count = u32::try_from(images.len()).unwrap();
        for word in [u32::from_le_bytes(*MAGIC), header, 0x1_0000, count] {
            file.extend(word.to_le_bytes());
        }
        let mut position = header + count * 12;
        for &(size, _) in images {
            for word in [IMAGE, size, position] {
                file.extend(word.to_le_bytes());
            }
            position += 36 + size * size * 4;
        }
        for &(size, pixel) in images {
            for word in [36, IMAGE, size, 1, size, size, 0, 0, 0] {
                file.extend(u32::to_le_bytes(word));
            }
            for _ in 0..size * size {
                file.extend(pixel.to_le_bytes());
            }
        }
        file
    }

    #[test]
    fn the_image_nearest_the_size_asked_for_is_read() {
        let file = xcursor(&[(24, 0xff00_00ff), (48, 0xffff_0000), (96, 0xff00_ff00)]);
        let picture = picture(&file, 64).unwrap();
        assert_eq!((picture.width, picture.height), (48, 48));
        assert_eq!(picture.pixels[..4], [0x00, 0x00, 0xff, 0xff]);
        assert_eq!(picture.pixels.len(), 48 * 48 * 4);
    }

    #[test]
    fn a_file_cut_short_or_of_another_kind_is_no_picture() {
        let file = xcursor(&[(24, 0xffff_ffff)]);
        assert_eq!(picture(&file[..file.len() - 1], 24), None);
        assert_eq!(picture(b"#!/bin/sh\n", 24), None);
        assert_eq!(picture(&[], 24), None);
    }

    #[test]
    fn the_cursors_a_theme_has_are_found_by_any_of_their_names() {
        let folder = std::env::temp_dir().join(format!("meridian-cursors-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("left_ptr"), xcursor(&[(24, 1)])).unwrap();
        std::fs::write(folder.join("xterm"), xcursor(&[(32, 2)])).unwrap();
        let found = pictures(&folder, 32);
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(
            found
                .iter()
                .map(|picture| picture.width)
                .collect::<Vec<_>>(),
            [24, 32]
        );
    }
}
