//! Builds Meridian's cursor themes as Xcursor files from their SVG sources
//! and the table of each cursor's hotspot, other names and animation.
//!
//! `meridian-cursor-theme SOURCES OUT` writes each theme to `OUT/<theme>`:
//! the graphite one only its `cursors`, which go in Meridian's icon theme
//! under that theme's index, the others an index of their own as well.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
};

use resvg::{tiny_skia, usvg};
use serde::Deserialize;

const CANVAS: u32 = 24;
const SIZES: [u32; 7] = [24, 32, 36, 48, 64, 72, 96];
const INK: &str = "#1b1c20";
const EDGE: &str = "#fff";
const SPIN: &str = "rotate(0 ";
const IMAGE: u32 = 0xfffd_0002;

const GREEN: &str = "#1fa64a";
const BLUE: &str = "#1a73e8";
const RED: &str = "#e0352b";
const WHITE_IN_CLASSIC: &[&str] = &["pointer", "grab", "grabbing", "cell"];

const THEMES: [Theme; 4] = [
    Theme {
        name: "Meridian",
        comment: None,
        ink: INK,
        swapped: Swapped::None,
        accents: &[],
    },
    Theme {
        name: "Meridian-Light",
        comment: Some("White cursors with a graphite edge"),
        ink: INK,
        swapped: Swapped::All,
        accents: &[],
    },
    Theme {
        name: "Meridian-Classic",
        comment: Some("Black cursors with a white edge, white hands with a black edge"),
        ink: "#000",
        swapped: Swapped::Only(WHITE_IN_CLASSIC),
        accents: &[],
    },
    Theme {
        name: "Meridian-Colour",
        comment: Some("Black and white cursors with coloured badges and signs"),
        ink: "#000",
        swapped: Swapped::Only(WHITE_IN_CLASSIC),
        accents: &[
            ("copy", GREEN),
            ("alias", BLUE),
            ("help", BLUE),
            ("progress", BLUE),
            ("wait", BLUE),
            ("no-drop", RED),
            ("not-allowed", RED),
        ],
    },
];

struct Theme {
    name: &'static str,
    comment: Option<&'static str>,
    ink: &'static str,
    swapped: Swapped,
    /// Cursors whose ink is a color of their own; a badge cursor's arrow
    /// is `default`'s, so its color goes to the badge alone.
    accents: &'static [(&'static str, &'static str)],
}

enum Swapped {
    None,
    All,
    Only(&'static [&'static str]),
}

impl Swapped {
    fn contains(&self, cursor: &str) -> bool {
        match self {
            Self::None => false,
            Self::All => true,
            Self::Only(cursors) => cursors.contains(&cursor),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    hotspot: [f64; 2],
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default = "still")]
    frames: u32,
    #[serde(default)]
    delay: u32,
}

fn still() -> u32 {
    1
}

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("{0}: {1}")]
    File(PathBuf, io::Error),
    #[error("{0}: {1}")]
    Table(PathBuf, toml::de::Error),
    #[error("cursor {0}: {1}")]
    Svg(String, usvg::Error),
    #[error("cursor {0} has {1} frames but nothing carrying {SPIN:?} to turn")]
    NoSpin(String, u32),
    #[error("cursor {0} cannot be drawn {1} pixels square")]
    Size(String, u32),
}

struct Image {
    size: u32,
    hotspot: [u32; 2],
    delay: u32,
    pixels: Vec<u8>,
}

fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1);
    let (Some(sources), Some(out), None) = (arguments.next(), arguments.next(), arguments.next())
    else {
        eprintln!("usage: meridian-cursor-theme SOURCES OUT");
        return ExitCode::from(2);
    };
    match build(Path::new(&sources), Path::new(&out)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("meridian-cursor-theme: {error}");
            ExitCode::FAILURE
        }
    }
}

fn build(sources: &Path, out: &Path) -> Result<(), Error> {
    let table_file = sources.join("cursors.toml");
    let table =
        fs::read_to_string(&table_file).map_err(|error| Error::File(table_file.clone(), error))?;
    let table: BTreeMap<String, Cursor> =
        toml::from_str(&table).map_err(|error| Error::Table(table_file, error))?;
    let originals = table
        .keys()
        .map(|name| {
            let file = sources.join(format!("{name}.svg"));
            fs::read_to_string(&file)
                .map(|source| (name.clone(), source))
                .map_err(|error| Error::File(file, error))
        })
        .collect::<Result<BTreeMap<_, _>, _>>()?;
    std::thread::scope(|scope| {
        let built: Vec<_> = THEMES
            .iter()
            .map(|theme| scope.spawn(|| write_theme(theme, &table, &originals, out)))
            .collect();
        built.into_iter().try_for_each(|thread| {
            thread
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        })
    })
}

fn write_theme(
    theme: &Theme,
    table: &BTreeMap<String, Cursor>,
    originals: &BTreeMap<String, String>,
    out: &Path,
) -> Result<(), Error> {
    let folder = out.join(theme.name);
    let cursors = folder.join("cursors");
    match fs::remove_dir_all(&cursors) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            return Err(Error::File(cursors, error));
        }
        _ => {}
    }
    fs::create_dir_all(&cursors).map_err(|error| Error::File(cursors.clone(), error))?;
    if let Some(comment) = theme.comment {
        let index = folder.join("index.theme");
        let text = format!("[Icon Theme]\nName={}\nComment={comment}\n", theme.name);
        fs::write(&index, text).map_err(|error| Error::File(index, error))?;
    }
    let sources: BTreeMap<String, String> = originals
        .iter()
        .map(|(name, source)| (name.clone(), recoloured(source, name, theme)))
        .collect();
    for (name, cursor) in table {
        let mut images = Vec::new();
        for size in SIZES {
            let hotspot = held(cursor.hotspot, size);
            for frame in frames(name, &sources[name], cursor.frames)? {
                images.push(Image {
                    size,
                    hotspot,
                    delay: cursor.delay,
                    pixels: drawn(name, &frame, size, &sources)?,
                });
            }
        }
        let file = cursors.join(name);
        fs::write(&file, xcursor(&images)).map_err(|error| Error::File(file, error))?;
        for alias in &cursor.aliases {
            let link = cursors.join(alias);
            std::os::unix::fs::symlink(name, &link).map_err(|error| Error::File(link, error))?;
        }
    }
    Ok(())
}

fn recoloured(source: &str, cursor: &str, theme: &Theme) -> String {
    let source = if theme.swapped.contains(cursor) {
        source
            .replace(EDGE, "\0")
            .replace(INK, EDGE)
            .replace('\0', INK)
    } else {
        source.to_owned()
    };
    let ink = theme
        .accents
        .iter()
        .find(|(accented, _)| *accented == cursor)
        .map_or(theme.ink, |(_, ink)| ink);
    source.replace(INK, ink)
}

fn held(point: [f64; 2], size: u32) -> [u32; 2] {
    let scale = f64::from(size) / f64::from(CANVAS);
    point.map(|unit| ((unit * scale).floor().max(0.0) as u32).min(size - 1))
}

fn frames(cursor: &str, source: &str, count: u32) -> Result<Vec<String>, Error> {
    if count <= 1 {
        return Ok(vec![source.to_owned()]);
    }
    if !source.contains(SPIN) {
        return Err(Error::NoSpin(cursor.to_owned(), count));
    }
    Ok((0..count)
        .map(|frame| {
            let angle = 360.0 * f64::from(frame) / f64::from(count);
            source.replace(SPIN, &format!("rotate({angle} "))
        })
        .collect())
}

fn drawn(
    cursor: &str,
    source: &str,
    size: u32,
    sources: &BTreeMap<String, String>,
) -> Result<Vec<u8>, Error> {
    let options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: usvg::ImageHrefResolver::default_data_resolver(),
            resolve_string: Box::new(|href, options| {
                let shown = sources.get(href.strip_suffix(".svg")?)?;
                usvg::Tree::from_data_nested(shown.as_bytes(), options)
                    .ok()
                    .map(usvg::ImageKind::SVG)
            }),
        },
        ..usvg::Options::default()
    };
    let tree = usvg::Tree::from_str(source, &options)
        .map_err(|error| Error::Svg(cursor.to_owned(), error))?;
    let mut pixmap =
        tiny_skia::Pixmap::new(size, size).ok_or_else(|| Error::Size(cursor.to_owned(), size))?;
    let drawn = tree.size();
    let transform =
        tiny_skia::Transform::from_scale(size as f32 / drawn.width(), size as f32 / drawn.height());
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    let mut pixels = pixmap.take();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Ok(pixels)
}

fn xcursor(images: &[Image]) -> Vec<u8> {
    const HEADER: u32 = 16;
    const IMAGE_HEADER: u32 = 36;
    let count = u32::try_from(images.len()).expect("a cursor has a few dozen images");
    let mut file = Vec::new();
    let words = |file: &mut Vec<u8>, words: &[u32]| {
        for word in words {
            file.extend(word.to_le_bytes());
        }
    };
    file.extend(b"Xcur");
    words(&mut file, &[HEADER, 0x1_0000, count]);
    let mut position = HEADER + count * 12;
    for image in images {
        words(&mut file, &[IMAGE, image.size, position]);
        position += IMAGE_HEADER + image.size * image.size * 4;
    }
    for image in images {
        words(
            &mut file,
            &[
                IMAGE_HEADER,
                IMAGE,
                image.size,
                1,
                image.size,
                image.size,
                image.hotspot[0],
                image.hotspot[1],
                image.delay,
            ],
        );
        file.extend(&image.pixels);
    }
    file
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/cursors");

    fn word(file: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(file[at..at + 4].try_into().unwrap())
    }

    fn sources(theme: &Theme) -> BTreeMap<String, String> {
        fs::read_dir(SOURCES)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "svg"))
            .map(|path| {
                let name = path.file_stem().unwrap().to_string_lossy().into_owned();
                let source = recoloured(&fs::read_to_string(&path).unwrap(), &name, theme);
                (name, source)
            })
            .collect()
    }

    #[test]
    fn an_xcursor_file_says_where_each_image_is() {
        let image = |size: u32, value: u8| Image {
            size,
            hotspot: [1, 2],
            delay: 60,
            pixels: vec![value; (size * size * 4) as usize],
        };
        let file = xcursor(&[image(2, 7), image(3, 9)]);
        assert_eq!(&file[..4], b"Xcur");
        assert_eq!([word(&file, 4), word(&file, 12)], [16, 2]);
        for (entry, (size, value)) in [(2, 7), (3, 9)].into_iter().enumerate() {
            let toc = 16 + entry * 12;
            assert_eq!([word(&file, toc), word(&file, toc + 4)], [IMAGE, size]);
            let at = word(&file, toc + 8) as usize;
            let header: Vec<u32> = (0..9).map(|index| word(&file, at + index * 4)).collect();
            assert_eq!(header, [36, IMAGE, size, 1, size, size, 1, 2, 60]);
            assert_eq!(file[at + 36], value);
        }
        assert_eq!(file.len(), 16 + 2 * 12 + 2 * 36 + (4 + 9) * 4);
    }

    #[test]
    fn a_swapped_cursor_trades_ink_and_edge_before_taking_the_theme_s_ink() {
        let classic = &THEMES[2];
        let source = r##"<path fill="#fff" stroke="#1b1c20"/>"##;
        assert_eq!(
            recoloured(source, "pointer", classic),
            r##"<path fill="#000" stroke="#fff"/>"##
        );
        assert_eq!(
            recoloured(source, "default", classic),
            r##"<path fill="#fff" stroke="#000"/>"##
        );
        assert_eq!(
            recoloured(source, "copy", &THEMES[3]),
            r##"<path fill="#fff" stroke="#1fa64a"/>"##
        );
    }

    #[test]
    fn a_badge_cursor_draws_the_arrow_it_shows_from_another_file() {
        let theme = &THEMES[0];
        let sources = sources(theme);
        let copy = drawn("copy", &sources["copy"], 24, &sources).unwrap();
        // Inside the arrow's body, drawn only through default.svg; the
        // shadow's filter rounds the ink a little.
        let at = (10 * 24 + 7) * 4;
        let ink = [0x20, 0x1c, 0x1b, 0xff];
        assert!(
            copy[at..at + 4]
                .iter()
                .zip(ink)
                .all(|(&channel, wanted)| channel.abs_diff(wanted) <= 4),
            "{:?}",
            &copy[at..at + 4]
        );
    }

    #[test]
    fn a_hotspot_is_the_pixel_holding_the_point_at_every_size() {
        assert_eq!(held([5.6, 3.1], 24), [5, 3]);
        assert_eq!(held([5.6, 3.1], 96), [22, 12]);
        assert_eq!(held([12.5, 12.5], 36), [18, 18]);
        assert_eq!(held([24.0, -1.0], 24), [23, 0]);
    }

    #[test]
    fn an_animated_cursor_turns_its_part_an_equal_step_each_frame() {
        let source = r#"<g transform="rotate(0 12 12)"/>"#;
        let turned = frames("wait", source, 4).unwrap();
        assert_eq!(turned[1], r#"<g transform="rotate(90 12 12)"/>"#);
        assert_eq!(turned.len(), 4);
        assert!(matches!(
            frames("wait", "<g/>", 4),
            Err(Error::NoSpin(_, 4))
        ));
    }

    #[test]
    fn every_cursor_of_the_table_is_built_in_every_theme_with_its_other_names() {
        let out =
            std::env::temp_dir().join(format!("meridian-cursor-theme-{}", std::process::id()));
        build(Path::new(SOURCES), &out).unwrap();
        let table: BTreeMap<String, Cursor> =
            toml::from_str(&fs::read_to_string(Path::new(SOURCES).join("cursors.toml")).unwrap())
                .unwrap();
        assert_eq!(
            sources(&THEMES[0]).keys().collect::<Vec<_>>(),
            table.keys().collect::<Vec<_>>()
        );
        for theme in &THEMES {
            let folder = out.join(theme.name);
            assert_eq!(
                folder.join("index.theme").exists(),
                theme.comment.is_some(),
                "{}",
                theme.name
            );
            for (name, cursor) in &table {
                let file = fs::read(folder.join("cursors").join(name)).unwrap();
                let images = SIZES.len() as u32 * cursor.frames;
                assert_eq!(word(&file, 12), images, "{} {name}", theme.name);
                for alias in &cursor.aliases {
                    let link = fs::read_link(folder.join("cursors").join(alias)).unwrap();
                    assert_eq!(link, Path::new(name));
                }
            }
        }
        fs::remove_dir_all(out).unwrap();
    }
}
