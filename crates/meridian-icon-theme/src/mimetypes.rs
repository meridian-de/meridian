//! File types: a page tinted in its type's hue, the fold a darker tint,
//! the type's mark in the hue's deep ink. The mark is drawn in the
//! emblems' grammar, the place's own emblem where a place shares the
//! meaning, 1.25 times as large as on a folder; on the 24 grid it is set
//! pixel by pixel, at 16 px on whole pixels.

use std::io;

use crate::{
    draw::{circ, f2, float, folded, num, rounded, rr, svg},
    marks::{CUT, Ink, MARK_SCALE, ROUND, poly},
    pixels, places,
    theme::Theme,
    tones::{Tones, graphite as gr},
};

const TYPES: [(&str, &str, &str); 21] = [
    ("text", "text-x-generic", "slate"),
    ("blank", "application-x-generic", "slate"),
    ("document", "x-office-document", "blue"),
    ("spreadsheet", "x-office-spreadsheet", "green"),
    ("presentation", "x-office-presentation", "orange"),
    ("pdf", "application-pdf", "pink"),
    ("image", "image-x-generic", "violet"),
    ("audio", "audio-x-generic", "pink"),
    ("video", "video-x-generic", "violet"),
    ("archive", "package-x-generic", "amber"),
    ("code", "text-x-script", "blue"),
    ("font", "font-x-generic", "slate"),
    ("executable", "application-x-executable", "slate"),
    ("calendar", "x-office-calendar", "orange"),
    ("contacts", "x-office-address-book", "amber"),
    ("drawing", "x-office-drawing", "violet"),
    ("library", "application-x-sharedlib", "slate"),
    ("firmware", "application-x-firmware", "green"),
    ("certificate", "application-certificate", "amber"),
    ("symlink", "inode-symlink", "slate"),
    ("model", "model-x-generic", "teal"),
];

const TEMPLATES: [&str; 4] = ["document", "spreadsheet", "presentation", "drawing"];

const AS_PLACE: [(&str, &str); 6] = [
    ("image", "folder-pictures"),
    ("audio", "folder-music"),
    ("video", "folder-videos"),
    ("archive", "folder-tar"),
    ("code", "folder-code"),
    ("executable", "folder-script"),
];

const LINKS: [(&str, &[&str]); 7] = [
    (
        "text-x-script",
        &[
            "text-x-csrc",
            "text-x-chdr",
            "text-x-c++src",
            "text-x-c++hdr",
            "text-x-objcsrc",
            "text-x-objc++src",
            "text-rust",
            "text-x-python",
            "text-x-python3",
            "application-x-shellscript",
            "text-x-java",
            "text-x-go",
            "application-javascript",
            "application-typescript",
            "text-css",
            "text-html",
            "text-x-makefile",
            "text-x-csharp",
            "text-x-kotlin",
            "text-x-scala",
            "text-x-vala",
            "text-x-lua",
            "application-x-ruby",
            "application-x-perl",
            "application-x-php",
            "text-x-meson",
            "text-x-cmake",
            "text-x-qml",
            "application-vnd.dart",
            "text-x-haskell",
            "text-x-fortran",
        ],
    ),
    ("text-x-generic", &["text-plain"]),
    ("application-x-generic", &["text-x-preview"]),
    (
        "package-x-generic",
        &["application-x-addon", "x-package-repository"],
    ),
    ("x-office-address-book", &["x-office-addressbook"]),
    ("model-x-generic", &["model"]),
    ("../places/folder", &["inode-directory"]),
];

const MARK_MIDDLE: (f64, f64) = (32.0, 36.5);

struct Page {
    sheet: String,
    fold: &'static str,
    dashes: &'static str,
}

fn page(size: u32) -> Page {
    match size {
        64 => Page {
            sheet: folded(12.0, 4.0, 40.0, 56.0, 8.0, 14.0),
            fold: "M38 4L52 18H42.5Q38 18 38 13.5Z",
            dashes: "3.2 2.2",
        },
        24 => Page {
            sheet: folded(4.5, 2.5, 15.0, 19.0, 2.2, 5.5),
            fold: "M14 2.5L19.5 8H15.5Q14 8 14 6.5Z",
            dashes: "2 1.3",
        },
        _ => Page {
            sheet: "M4.5 1.5H9.5L12.5 4.5V13.5a1 1 0 0 1-1 1H4.5a1 1 0 0 1-1-1V2.5a1 1 0 0 1 1-1Z"
                .to_owned(),
            fold: "M9.5 1.5V4.5H12.5Z",
            dashes: "",
        },
    }
}

fn sheet(size: u32, sheet: &str, fold: &str, dashed: bool) -> String {
    let Page {
        sheet: d,
        fold: corner,
        dashes,
    } = page(size);
    let dash = if dashed {
        format!(r#" stroke="{fold}" stroke-dasharray="{dashes}""#)
    } else {
        String::new()
    };
    format!(r#"<path d="{d}" fill="{sheet}"{dash}/><path d="{corner}" fill="{fold}"/>"#)
}

#[expect(
    clippy::too_many_lines,
    reason = "one table of drawings reads best whole"
)]
fn mark64(kind: &str, ink: &Ink) -> String {
    if let Some((_, place)) = AS_PLACE.iter().find(|(drawn, _)| *drawn == kind) {
        return places::emblems(ink)
            .into_iter()
            .find(|(name, _)| name == place)
            .map(|(_, emblem)| emblem)
            .expect("the place a mark is drawn as has an emblem");
    }
    let bars = || {
        [(29.5, 18.0), (34.5, 18.0), (39.5, 18.0), (44.5, 11.0)]
            .map(|(y, w)| ink.solid(&rr(23.0, y, w, 3.0, 1.5)))
            .concat()
    };
    match kind {
        "text" | "document" => bars(),
        "pdf" => [
            rr(23.0, 29.5, 8.0, 8.0, 1.5),
            rr(33.0, 29.5, 8.0, 3.0, 1.5),
            rr(33.0, 34.5, 8.0, 3.0, 1.5),
            rr(23.0, 39.5, 18.0, 3.0, 1.5),
            rr(23.0, 44.5, 12.0, 3.0, 1.5),
        ]
        .map(|d| ink.solid(&d))
        .concat(),
        "spreadsheet" => ink.solid(
            &(rr(22.5, 29.5, 19.0, 17.0, 2.5)
                + &rr(25.0, 35.0, 4.5, 3.5, 0.8)
                + &rr(31.5, 35.0, 7.5, 3.5, 0.8)
                + &rr(25.0, 40.5, 4.5, 3.5, 0.8)
                + &rr(31.5, 40.5, 7.5, 3.5, 0.8)),
        ),
        "presentation" => {
            ink.solid(
                &(rr(22.0, 28.5, 20.0, 13.0, 2.0)
                    + &rr(25.5, 34.5, 3.0, 4.0, 0.6)
                    + &rr(30.5, 32.0, 3.0, 6.5, 0.6)
                    + &rr(35.5, 30.5, 3.0, 8.0, 0.6)),
            ) + &ink.line("M32 43.5v3M27.5 47h9")
        }
        "font" => {
            ink.solid("M30 29.5h4l7 18h-4.2l-1.6-4.4h-6.4l-1.6 4.4H23ZM32 34.5l-2.1 5.6h4.2Z")
        }
        "calendar" => {
            ink.solid(
                &(rr(23.0, 30.5, 18.0, 17.0, 2.5)
                    + &[
                        (26.0, 37.0),
                        (30.5, 37.0),
                        (35.0, 37.0),
                        (26.0, 41.5),
                        (30.5, 41.5),
                    ]
                    .map(|(x, y)| rr(x, y, 3.0, 3.0, 0.6))
                    .concat()),
            ) + &ink.cut("M23 33.5h18v1.5H23Z")
                + &ink.line("M27.5 29v3M36.5 29v3")
        }
        "contacts" => ink.solid(
            &(rr(22.0, 30.5, 20.0, 15.0, 2.5)
                + &circ(28.0, 36.0, 2.4)
                + "M23.8 43c0-2.5 1.9-4 4.2-4s4.2 1.5 4.2 4Z"
                + &rr(34.0, 35.0, 5.5, 2.0, 1.0)
                + &rr(34.0, 39.0, 5.5, 2.0, 1.0)),
        ),
        "drawing" => {
            ink.line("M25.25 42C26.5 36 30.5 32.25 36.5 31.25")
                + &ink.solid(&rr(22.5, 42.0, 5.5, 5.5, 1.5))
                + &ink.solid(&rr(36.5, 28.5, 5.5, 5.5, 1.5))
        }
        "library" => format!(
            r#"<g transform="rotate(-40 32 38)">{}{}{}</g>"#,
            ink.line(&rr(23.0, 35.0, 10.5, 6.0, 3.0)),
            ink.cut(&rr(29.0, 36.0, 3.0, 4.0, 1.0)),
            ink.line(&rr(30.5, 35.0, 10.5, 6.0, 3.0))
        ),
        "firmware" => {
            ink.solid(&(rr(25.0, 31.0, 14.0, 14.0, 2.0) + &rr(29.0, 35.0, 6.0, 6.0, 1.0)))
                + &[27.0, 31.0, 35.0]
                    .map(|x| {
                        ink.solid(&rr(x, 27.5, 2.0, 3.5, 0.6))
                            + &ink.solid(&rr(x, 45.0, 2.0, 3.5, 0.6))
                    })
                    .concat()
                + &[33.0, 37.0, 41.0]
                    .map(|y| {
                        ink.solid(&rr(21.5, y, 3.5, 2.0, 0.6))
                            + &ink.solid(&rr(39.0, y, 3.5, 2.0, 0.6))
                    })
                    .concat()
        }
        "certificate" => {
            ink.solid(&poly(&[
                (28.5, 37.5),
                (28.5, 47.5),
                (32.0, 45.0),
                (35.5, 47.5),
                (35.5, 37.5),
            ])) + &ink.cut(&circ(32.0, 34.5, 6.8))
                + &ink.solid(&circ(32.0, 34.5, 5.5))
        }
        "symlink" => {
            ink.line("M24 46.5v-4.5a7 7 0 0 1 7-7h4")
                + &ink.rounded(&poly(&[(35.0, 30.0), (41.0, 35.0), (35.0, 40.0)]), ROUND)
        }
        "model" => {
            ink.rounded(
                &poly(&[
                    (32.0, 28.5),
                    (40.5, 33.25),
                    (40.5, 42.75),
                    (32.0, 47.5),
                    (23.5, 42.75),
                    (23.5, 33.25),
                ]),
                ROUND,
            ) + &ink.cut_line("M24 33.55L32 38l8-4.45M32 38v9", CUT)
        }
        _ => String::new(),
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one table of drawings reads best whole"
)]
fn mark24(kind: &str) -> &'static [&'static str] {
    match kind {
        "text" | "document" => &[
            "#########",
            ".........",
            "#########",
            ".........",
            "#########",
            ".........",
            "######...",
        ],
        "pdf" => &[
            "####.####",
            "####.....",
            "####.####",
            ".........",
            "#########",
            ".........",
            "######...",
        ],
        "spreadsheet" => &[
            "#########",
            "#########",
            "#..#....#",
            "#########",
            "#..#....#",
            "#########",
        ],
        "presentation" => &[
            "#########",
            "######.##",
            "####.#.##",
            "##.#.#.##",
            "#########",
            "....#....",
            "..#####..",
        ],
        "image" => &[
            "#########",
            "######.##",
            "###.#####",
            "##...#.##",
            "#.......#",
            "#########",
        ],
        "audio" => &[
            "...######",
            "...######",
            "...#....#",
            "...#....#",
            ".###..###",
            "####.####",
            "###..###.",
        ],
        "video" => &[
            "#########",
            "###.#####",
            "###..####",
            "###...###",
            "###..####",
            "###.#####",
            "#########",
        ],
        "archive" => &[
            "#########",
            "#########",
            ".........",
            ".#######.",
            ".##...##.",
            ".#######.",
            ".#######.",
        ],
        "code" => &[
            "#########",
            "#########",
            "###.#.###",
            "##.###.##",
            "###.#.###",
            "#########",
            "#########",
        ],
        "executable" => &[
            "#########",
            "##.######",
            "###.#####",
            "##.######",
            "#####...#",
            "#########",
        ],
        "font" => &[
            "...###...",
            "..##.##..",
            "..##.##..",
            ".##...##.",
            ".#######.",
            "##.....##",
            "##.....##",
        ],
        "calendar" => &[
            "..#...#..",
            "#########",
            ".........",
            "#########",
            "##.#.#.##",
            "#########",
            "##.#.####",
            "#########",
        ],
        "contacts" => &[
            "#########",
            "##.##...#",
            "#...#####",
            "#...##..#",
            "#########",
        ],
        "drawing" => &[
            "......###",
            "......###",
            ".....+###",
            "....#....",
            "...#.....",
            "###......",
            "###......",
            "###......",
        ],
        "library" => &[
            ".###.###.",
            "#..#.#..#",
            "#..###..#",
            "#..#.#..#",
            ".###.###.",
        ],
        "firmware" => &[
            "..#.#.#..",
            ".#######.",
            "###...###",
            ".##...##.",
            "###...###",
            ".#######.",
            "..#.#.#..",
        ],
        "certificate" => &[
            "..###..", ".#####.", ".#####.", "..###..", ".##.##.", ".##.##.", ".#...#.",
        ],
        "symlink" => &[
            ".....#..", ".....##.", "..######", ".##..##.", ".#...#..", "##......", "##......",
        ],
        "model" => &[
            "...###...",
            ".#######.",
            "#.#####.#",
            "##.###.##",
            "####.####",
            "####.####",
            ".###.###.",
            "...#.#...",
        ],
        _ => &[],
    }
}

/// Each type's mark at 16 px, on whole pixels: `ink` the mark, `page` the
/// page showing through it, `on_ink` a light part on the ink.
#[expect(
    clippy::too_many_lines,
    reason = "one table of drawings reads best whole"
)]
fn mark16(kind: &str, ink: &str, page: &str, on_ink: &str) -> String {
    let plain = |d: &str, width: Option<&str>| {
        let width = width
            .map(|w| format!(r#" stroke-width="{w}""#))
            .unwrap_or_default();
        format!(r#"<path d="{d}" stroke="{ink}"{width}/>"#)
    };
    let box_ = |x: f64, y: f64, w: f64, h: f64, r: f64, colour: &str| {
        format!(r#"<path d="{}" fill="{colour}"/>"#, rounded(x, y, w, h, r))
    };
    let dot = |x: f64, y: f64, r: f64, colour: &str| {
        format!(
            r#"<circle cx="{}" cy="{}" r="{}" fill="{colour}"/>"#,
            num(x),
            num(y),
            float(r)
        )
    };
    let stroked = |d: &str, colour: &str, width: f64| {
        format!(
            r#"<path d="{d}" fill="none" stroke="{colour}" stroke-width="{}" stroke-linecap="round" stroke-linejoin="round"/>"#,
            num(width)
        )
    };
    let filled = |d: &str, colour: &str| format!(r#"<path d="{d}" fill="{colour}"/>"#);
    let frame = |x: f64, y: f64, w: f64, h: f64, r: f64, width: f64| {
        format!(
            r#"<path d="{}" fill="none" stroke="{ink}" stroke-width="{}" stroke-linejoin="round"/>"#,
            rounded(x, y, w, h, r),
            num(width)
        )
    };
    match kind {
        "text" => plain("M5 7.5h6M5 9.5h6M5 11.5h4", None),
        "document" => plain("M5 7h4", Some("2")) + &plain("M5 10.5h6M5 12.5h4", None),
        "spreadsheet" => {
            box_(5.0, 7.0, 6.0, 5.0, 0.0, ink)
                + &format!(r#"<path d="M5 9.5h6M7.5 7v5" stroke="{page}"/>"#)
        }
        "presentation" => box_(5.0, 7.0, 6.0, 4.0, 0.0, ink) + &box_(7.0, 11.0, 2.0, 2.0, 0.0, ink),
        "pdf" => {
            box_(5.0, 6.0, 3.0, 3.0, 0.0, ink) + &plain("M9 6.5h2M9 8.5h2M5 10.5h6M5 12.5h4", None)
        }
        "image" => {
            filled("M6 9h1v1h1v1h2v-1h1v1h1v2H4v-2h1v-1h1z", ink)
                + &box_(9.0, 6.0, 2.0, 2.0, 0.5, ink)
        }
        "audio" => {
            format!(r#"<path d="M7.5 12V7.5l3-.75V11" fill="none" stroke="{ink}"/>"#)
                + &dot(6.5, 12.1, 1.2, ink)
                + &dot(9.5, 11.1, 1.2, ink)
        }
        "video" => box_(5.0, 7.0, 6.0, 5.0, 1.2, ink) + &filled("M7.25 8v3l2.25-1.5z", page),
        "archive" => {
            box_(4.0, 6.0, 8.0, 2.0, 0.0, ink)
                + &box_(5.0, 9.0, 6.0, 4.0, 0.0, ink)
                + &filled("M7 10h2v1H7z", page)
        }
        "code" => {
            box_(4.0, 7.0, 8.0, 5.0, 1.0, ink)
                + &filled(
                    "M6 8h1v1H6zM5 9h1v1H5zM6 10h1v1H6zM9 8h1v1H9zM10 9h1v1h-1zM9 10h1v1H9z",
                    page,
                )
        }
        "font" => stroked("M5 13l2.25-5.75h.5L10 13M5.9 11.2h3.2", ink, 1.1),
        "executable" => {
            box_(5.0, 7.0, 6.0, 5.0, 1.0, ink) + &stroked("M6.5 8.5L8 9.75 6.5 11", on_ink, 0.9)
        }
        "calendar" => {
            box_(5.0, 8.0, 6.0, 5.0, 0.0, ink)
                + &plain("M6.5 6.5V8M9.5 6.5V8", None)
                + &format!(r#"<path d="M5 9.5h6" stroke="{page}" stroke-width=".8"/>"#)
        }
        "contacts" => {
            box_(5.0, 7.0, 6.0, 5.0, 1.0, ink)
                + &dot(7.0, 9.2, 0.9, page)
                + &format!(r#"<path d="M9 8.5h1.5M9 10.5h1.5" stroke="{page}"/>"#)
        }
        "drawing" => {
            stroked("M5 12C5.5 9 9 8 11 9", ink, 1.1)
                + &box_(4.0, 11.0, 2.0, 2.0, 0.3, ink)
                + &box_(10.0, 8.0, 2.0, 2.0, 0.3, ink)
        }
        "library" => frame(4.5, 8.5, 4.0, 3.0, 1.5, 1.0) + &frame(7.5, 8.5, 4.0, 3.0, 1.5, 1.0),
        "firmware" => {
            plain(
                "M6.5 7v1M9.5 7v1M6.5 12v1M9.5 12v1M5 8.5h1M5 10.5h1M10 8.5h1M10 10.5h1",
                None,
            ) + &box_(6.0, 8.0, 4.0, 4.0, 0.6, ink)
        }
        "certificate" => {
            plain("M5 6.5h6", None)
                + &filled("M8.8 12.2L8.4 14L9.5 13.5L10.6 14L10.2 12.2Z", ink)
                + &dot(9.5, 11.0, 1.8, ink)
        }
        "symlink" => stroked(
            "M5.5 12.5c0-2.5 1.5-3.5 4-3.5M8.5 7.5L10 9l-1.5 1.5",
            ink,
            1.1,
        ),
        "model" => {
            filled("M8 7l3 1.7v3.5L8 13.9 5 12.2V8.7z", ink)
                + &filled("M8 7.6l2.2 1.25L8 10.1 5.8 8.85z", page)
        }
        _ => String::new(),
    }
}

fn icon64(kind: &str, tones: &Tones, dashed: bool) -> String {
    let mark = mark64(kind, &Ink::page(tones));
    let (x, y) = MARK_MIDDLE;
    let (ex, ey) = places::EMBLEM_MIDDLE;
    let placed = if mark.is_empty() {
        mark
    } else {
        format!(
            r#"<g transform="translate({} {}) scale({}) translate({} {})">{mark}</g>"#,
            f2(x),
            f2(y),
            f2(MARK_SCALE),
            f2(-ex),
            f2(-ey)
        )
    };
    svg(&(sheet(64, &tones.page, &tones.fold, dashed) + &placed), 64)
}

fn icon24(kind: &str, tones: &Tones, dashed: bool) -> String {
    let rows = mark24(kind);
    let mark = if rows.is_empty() {
        String::new()
    } else {
        pixels::set(rows, (12.0, 14.5), &tones.ink, None)
    };
    svg(&(sheet(24, &tones.page, &tones.fold, dashed) + &mark), 24)
}

fn icon16(kind: &str, tones: &Tones) -> String {
    svg(
        &(sheet(16, &tones.page, &tones.fold, false)
            + &mark16(kind, &tones.ink, &tones.page, &tones.pale)),
        16,
    )
}

fn image_missing(theme: &Theme) -> io::Result<()> {
    let (deep, page_tone, fold) = (gr::DEEP, gr::PAGE, gr::LIGHT);
    let pink = Tones::of("pink");
    let frame = |x: f64, y: f64, w: f64, h: f64, r: f64, width: f64| {
        format!(
            r#"<path d="{}" fill="none" stroke="{deep}" stroke-width="{}" stroke-linejoin="round"/>"#,
            rounded(x, y, w, h, r),
            num(width)
        )
    };
    let dot = |x: f64, y: f64, r: &str| {
        format!(
            r#"<circle cx="{}" cy="{}" r="{r}" fill="{}"/>"#,
            num(x),
            num(y),
            pink.base
        )
    };
    let cross = |d: &str, width: f64| {
        format!(
            r#"<path d="{d}" fill="none" stroke="{}" stroke-width="{}" stroke-linecap="round" stroke-linejoin="round"/>"#,
            pink.pale,
            num(width)
        )
    };
    let filled = |d: &str| format!(r#"<path d="{d}" fill="{deep}"/>"#);
    theme.write(
        "scalable",
        "status",
        "image-missing",
        &svg(
            &(sheet(64, page_tone, fold, false)
                + &frame(19.5, 27.0, 26.0, 20.5, 3.0, 2.6)
                + &filled("M22.5 45l6.5-8 4.5 5 3-3.2 6 6.2z")
                + &dot(44.0, 48.0, "8")
                + &cross("M41 45l6 6M47 45l-6 6", 2.2)),
            64,
        ),
    )?;
    theme.write(
        "24x24",
        "status",
        "image-missing",
        &svg(
            &(sheet(24, page_tone, fold, false)
                + &frame(7.0, 10.5, 10.0, 8.0, 1.5, 1.3)
                + &filled("M8 17.5l2.5-3 1.75 2 1.25-1.25 2.5 2.25z")
                + &dot(16.5, 17.5, "3.8")
                + &cross("M15 16l3 3M18 16l-3 3", 1.3)),
            24,
        ),
    )?;
    theme.write(
        "16x16",
        "status",
        "image-missing",
        &svg(
            &(sheet(16, page_tone, fold, false)
                + &filled("M5 10h1v1h1v1h2v-1h1v1h1v1H4v-2h1z")
                + &dot(11.5, 11.5, "3.0")
                + &cross("M10.2 10.2l2.6 2.6M12.8 10.2l-2.6 2.6", 1.1)),
            16,
        ),
    )
}

/// Writes every file type, its templates and the names linked to it, and
/// the icon for a missing picture.
pub fn write(theme: &Theme) -> io::Result<()> {
    for size in ["scalable", "24x24", "16x16"] {
        theme.clear(size, "mimetypes")?;
        theme.clear(size, "status")?;
    }
    for (kind, name, hue) in TYPES {
        let tones = Tones::of(hue);
        theme.write("scalable", "mimetypes", name, &icon64(kind, &tones, false))?;
        theme.write("24x24", "mimetypes", name, &icon24(kind, &tones, false))?;
        theme.write("16x16", "mimetypes", name, &icon16(kind, &tones))?;
        if TEMPLATES.contains(&kind) {
            let template = format!("{name}-template");
            theme.write(
                "scalable",
                "mimetypes",
                &template,
                &icon64(kind, &tones, true),
            )?;
            theme.write("24x24", "mimetypes", &template, &icon24(kind, &tones, true))?;
            theme.link("16x16", "mimetypes", &template, name)?;
        }
    }
    image_missing(theme)?;
    for size in ["scalable", "24x24", "16x16"] {
        for (target, names) in LINKS {
            for name in names {
                theme.link(size, "mimetypes", name, target)?;
            }
        }
    }
    for context in ["mimetypes", "status"] {
        theme.mirror("16x16", context)?;
        theme.mirror("24x24", context)?;
    }
    Ok(())
}
