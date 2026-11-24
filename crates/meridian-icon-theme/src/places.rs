//! Folders and places: flat in two tones of the accent, the tab and back
//! deep and the front its base, a place's emblem pale on the front. The
//! trash is graphite. On the 24 grid the emblems are set pixel by pixel;
//! at 16 px a place is its symbolic drawing in the accent.

mod emblems24;

use std::io;

use crate::{
    draw::{circ, f2, fill, fill_class, folded, line, rr, scaled, svg},
    marks::{CUT, Ink, LINE, ROUND, arc, gear, on_circle, poly, star},
    pixels,
    theme::Theme,
    tones::{Tones, class, graphite as gr},
};

/// Where an emblem stands on the 64 grid: the middle of the folder's front.
pub const EMBLEM_MIDDLE: (f64, f64) = (32.0, 38.0);

const OPEN_FRONT: &str = "M5.8 32.5H58.2Q59.9 32.5 59.7 34.2L57.37 50Q57 54 53 54H11Q7 54 6.63 50\
                          L4.3 34.2Q4.1 32.5 5.8 32.5Z";
const OPEN_FRONT24: &str = "M2.6 11.5h18.8a.7.7 0 0 1 .7.8l-1.2 7.4a1 1 0 0 1-1 .8H4.1a1 1 0 0 1-1-.8\
                            L1.9 12.3a.7.7 0 0 1 .7-.8z";

/// Names whose 16 px drawing is another's symbolic one.
const SYMBOLIC_ALIASES: [(&str, &str); 1] = [("folder-drag-accept", "folder-open")];

#[expect(
    clippy::too_many_lines,
    reason = "one table of drawings reads best whole"
)]
pub fn emblems(ink: &Ink) -> Vec<(&'static str, String)> {
    let page = folded(24.5, 28.0, 15.0, 20.0, 2.5, 5.0);
    let lines = |x: f64, ys: &[f64], widths: &[f64]| -> String {
        ys.iter()
            .zip(widths)
            .map(|(y, w)| rr(x, *y, *w, 2.0, 1.0))
            .collect()
    };
    let front = circ(28.5, 33.5, 3.6) + "M21.5 47c0-4.5 3-7.5 7-7.5s7 3 7 7.5Z";
    let back = circ(37.0, 32.5, 3.1) + "M30.5 45.5c0-4 2.6-6.5 6.5-6.5s6 2.5 6 6.5Z";
    let lock_body =
        rr(24.0, 36.5, 16.0, 11.5, 2.5) + &circ(32.0, 41.0, 1.8) + &rr(31.2, 41.4, 1.6, 3.6, 0.8);
    let bookmark = ink.rounded("M26 28.5h12v19l-6-5-6 5Z", ROUND);
    let slab = rr(22.0, 30.5, 20.0, 15.0, 3.0);
    let note = |cx: f64, cy: f64| format!("M{} {}a3.3 2.6 -20 1 0 .01 0Z", f2(cx), f2(cy));
    let (inner_a, inner_b) = (
        on_circle(33.0, 38.0, 4.5, -45.0),
        on_circle(33.0, 38.0, 4.5, 45.0),
    );
    let (outer_a, outer_b) = (
        on_circle(33.0, 38.0, 8.0, -45.0),
        on_circle(33.0, 38.0, 8.0, 45.0),
    );
    vec![
        (
            "folder-documents",
            ink.solid(&(page.clone() + &lines(27.5, &[35.0, 39.5, 44.0], &[9.0, 9.0, 6.0]))),
        ),
        (
            "folder-download",
            ink.solid(&rr(30.0, 28.0, 4.0, 9.0, 1.0))
                + &ink.rounded(&poly(&[(24.5, 35.5), (39.5, 35.5), (32.0, 42.5)]), ROUND)
                + &ink.solid(&rr(23.0, 45.5, 18.0, 3.0, 1.5)),
        ),
        (
            "folder-pictures",
            ink.solid(
                &(rr(22.0, 30.5, 20.0, 15.0, 2.5)
                    + &circ(36.5, 35.0, 2.0)
                    + &poly(&[
                        (24.5, 43.0),
                        (29.5, 36.8),
                        (33.0, 40.6),
                        (35.5, 38.2),
                        (39.5, 43.0),
                    ])),
            ),
        ),
        (
            "folder-music",
            ink.solid(&note(26.4, 43.1))
                + &ink.solid(&note(37.4, 41.1))
                + &ink.line("M29.3 44.8V32.7M40.3 42.8V30.7")
                + &ink.stroke("M29.3 32.8L40.3 30.8", 4.0, "butt"),
        ),
        (
            "folder-videos",
            ink.solid(
                &(rr(22.0, 30.5, 20.0, 15.0, 3.0)
                    + &poly(&[(29.5, 34.0), (29.5, 42.0), (36.5, 38.0)])),
            ),
        ),
        (
            "user-desktop",
            ink.solid(&rr(22.0, 29.5, 20.0, 13.5, 2.5))
                + &ink.solid(&rr(26.0, 45.5, 12.0, 3.0, 1.5)),
        ),
        (
            "folder-templates",
            ink.dashed(&rr(29.5, 30.0, 10.5, 13.5, 2.0), LINE, "3 3")
                + &ink.solid(&folded(22.5, 32.0, 12.5, 15.5, 2.5, 4.0)),
        ),
        (
            "folder-publicshare",
            scaled(
                0.9,
                32.0,
                38.0,
                &(format!(
                    r#"<clipPath id="apart"><path d="M0 0H64V64H0Z{}{}" clip-rule="evenodd"/></clipPath><g clip-path="url(#apart)">{}</g>"#,
                    circ(28.5, 33.5, 5.6),
                    "M19.5 49c0-6.5 4-11.5 9-11.5s9 5 9 11.5Z",
                    ink.solid(&back)
                ) + &ink.solid(&front)),
            ),
        ),
        (
            "user-home",
            ink.rounded("M32 28.5L41.5 36.5V47.5H35V41.5H29V47.5H22.5V36.5Z", ROUND),
        ),
        (
            "folder-applications",
            [(23.0, 29.0), (33.0, 29.0), (23.0, 39.0), (33.0, 39.0)]
                .map(|(x, y)| ink.solid(&rr(x, y, 8.0, 8.0, 2.5)))
                .concat(),
        ),
        (
            "folder-projects",
            ink.solid(&rr(22.0, 33.0, 20.0, 15.0, 3.0))
                + &ink.cut("M22 39h20v2H22Z")
                + &ink.solid(&rr(30.0, 37.5, 4.0, 5.0, 1.0))
                + &ink.line("M28 33v-2a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"),
        ),
        (
            "folder-temp",
            ink.solid(&rr(23.5, 27.5, 17.0, 3.0, 1.5))
                + &ink.solid(&rr(23.5, 45.5, 17.0, 3.0, 1.5))
                + &ink.solid(
                    "M25.5 32.5H38.5C38.5 35.6 35.3 36.8 33.2 38C35.3 39.2 38.5 40.4 38.5 43.5\
                     H25.5C25.5 40.4 28.7 39.2 30.8 38C28.7 36.8 25.5 35.6 25.5 32.5Z",
                ),
        ),
        ("folder-bookmark", bookmark.clone()),
        ("user-bookmarks", bookmark),
        (
            "folder-favorites",
            ink.rounded(&star(32.0, 38.5, 9.75, 4.3), ROUND),
        ),
        (
            "folder-backup",
            ink.solid(&rr(22.0, 40.0, 20.0, 8.0, 2.5))
                + &ink.cut(&circ(37.5, 44.0, 1.2))
                + &ink.line("M26.5 35.5a6 6 0 0 1 11-2.5")
                + &ink.rounded(&poly(&[(39.5, 29.5), (40.0, 36.0), (34.5, 34.0)]), ROUND),
        ),
        (
            "folder-recent",
            ink.solid(&circ(32.0, 38.0, 10.0)) + &ink.cut_line("M32 32.5V38.5l3.5 2.5", CUT),
        ),
        (
            "folder-books",
            ink.solid("M31 32C28 30 25 29 22 29.3V44.5C25 44.3 28 45.1 31 46.8Z")
                + &ink.solid("M33 32C36 30 39 29 42 29.3V44.5C39 44.3 36 45.1 33 46.8Z"),
        ),
        (
            "folder-camera",
            ink.solid(
                &(rr(22.0, 32.0, 20.0, 14.0, 3.0)
                    + &circ(32.0, 39.5, 4.6)
                    + &circ(32.0, 39.5, 2.4)),
            ) + &ink.rounded(
                &poly(&[(27.0, 33.0), (28.8, 29.5), (35.2, 29.5), (37.0, 33.0)]),
                ROUND,
            ),
        ),
        (
            "folder-cd",
            ink.solid(&(circ(32.0, 38.0, 10.0) + &circ(32.0, 38.0, 3.2)))
                + &ink.cut_line("M25.5 36a7 7 0 0 1 4.5-4.5", CUT),
        ),
        (
            "folder-cloud",
            ink.solid(&circ(27.5, 40.5, 5.0))
                + &ink.solid(&circ(33.5, 36.5, 6.5))
                + &ink.solid(&circ(38.0, 41.0, 4.5))
                + &ink.solid("M27.5 40.5h10.5v5H27.5Z"),
        ),
        (
            "folder-code",
            ink.solid(&slab)
                + &ink.cut_line(
                    "M28 34.5l-3 3.5 3 3.5M36 34.5l3 3.5-3 3.5M33.5 33.5l-3 9",
                    CUT,
                ),
        ),
        (
            "folder-development",
            ink.solid(&gear(32.0, 38.0, 10.0, 7.4, 3.0)),
        ),
        (
            "folder-games",
            ink.solid(
                &(rr(22.0, 32.0, 20.0, 13.0, 6.5)
                    + "M25.5 37.5h2v-2h2v2h2v2h-2v2h-2v-2h-2Z"
                    + &circ(35.5, 37.0, 1.4)
                    + &circ(38.5, 40.0, 1.4)),
            ),
        ),
        (
            "folder-git",
            ink.line("M27 31V45M37 34.5c0 5.5-10 4-10 9.5")
                + &ink.solid(&circ(27.0, 30.5, 2.8))
                + &ink.solid(&circ(27.0, 45.5, 2.8))
                + &ink.solid(&circ(37.0, 32.5, 2.8)),
        ),
        (
            "folder-image-people",
            ink.solid(
                &(rr(24.5, 28.0, 15.0, 20.0, 2.5)
                    + &circ(32.0, 35.0, 3.2)
                    + "M26.5 45.5c0-3.5 2.5-5.5 5.5-5.5s5.5 2 5.5 5.5Z"),
            ),
        ),
        (
            "folder-important",
            ink.rounded(&poly(&[(32.0, 29.5), (41.0, 46.0), (23.0, 46.0)]), 2.5)
                + &ink.cut(&(rr(30.9, 34.5, 2.2, 6.5, 1.1) + &circ(32.0, 43.1, 1.3))),
        ),
        (
            "folder-locked",
            ink.solid(&lock_body) + &ink.line("M28 36.5v-3a4 4 0 0 1 8 0v3"),
        ),
        (
            "folder-unlocked",
            ink.solid(&lock_body) + &ink.line("M28 36.5v-3a4 4 0 0 1 7.8-1.3"),
        ),
        (
            "folder-mail",
            ink.solid(&rr(22.0, 31.0, 20.0, 14.0, 2.5))
                + &ink.cut_line("M23.5 32.5L32 39l8.5-6.5", CUT),
        ),
        (
            "folder-network",
            ink.solid(&rr(28.5, 28.0, 7.0, 6.0, 1.5))
                + &ink.solid(&rr(22.0, 42.0, 7.0, 6.0, 1.5))
                + &ink.solid(&rr(35.0, 42.0, 7.0, 6.0, 1.5))
                + &ink.line("M32 34v4M25.5 42v-4h13v4"),
        ),
        (
            "folder-notes",
            ink.solid(
                &(rr(24.5, 29.0, 15.0, 19.0, 2.5)
                    + &circ(28.0, 32.5, 1.2)
                    + &circ(32.0, 32.5, 1.2)
                    + &circ(36.0, 32.5, 1.2)
                    + &lines(27.5, &[37.0, 41.5], &[9.0, 9.0])),
            ),
        ),
        (
            "folder-print",
            ink.solid(&rr(26.5, 28.0, 11.0, 4.0, 1.0))
                + &ink.solid(&rr(22.0, 34.0, 20.0, 10.0, 2.5))
                + &ink.cut(&rr(24.5, 39.5, 15.0, 9.0, 1.5))
                + &ink.solid(&rr(26.5, 39.5, 11.0, 8.5, 1.0)),
        ),
        (
            "folder-remote",
            ink.solid(&circ(32.0, 38.0, 10.0))
                + &ink.cut_line("M22 38h20", CUT)
                + &ink.cut_line("M32 28a4.2 10 0 1 0 0 20a4.2 10 0 1 0 0-20Z", CUT),
        ),
        (
            "folder-root",
            ink.line("M28.5 30l-2 16M37.5 30l-2 16M23.5 34.5h17M23 41.5h16.5"),
        ),
        (
            "folder-script",
            ink.solid(&slab) + &ink.cut_line("M26 34.5l3.5 3.5-3.5 3.5M32 42h5", CUT),
        ),
        (
            "folder-sound",
            ink.rounded(
                &poly(&[
                    (23.0, 34.5),
                    (27.0, 34.5),
                    (32.5, 29.5),
                    (32.5, 46.5),
                    (27.0, 41.5),
                    (23.0, 41.5),
                ]),
                ROUND,
            ) + &ink.line(&format!(
                "M{} {}A4.5 4.5 0 0 1 {} {}M{} {}A8 8 0 0 1 {} {}",
                f2(inner_a.0),
                f2(inner_a.1),
                f2(inner_b.0),
                f2(inner_b.1),
                f2(outer_a.0),
                f2(outer_a.1),
                f2(outer_b.0),
                f2(outer_b.1)
            )),
        ),
        (
            "folder-sync",
            ink.line("M24.5 37a7.5 7.5 0 0 1 13.5-4.5M39.5 39a7.5 7.5 0 0 1-13.5 4.5")
                + &ink.rounded(&poly(&[(40.5, 28.5), (40.5, 35.0), (34.0, 34.0)]), ROUND)
                + &ink.rounded(&poly(&[(23.5, 47.5), (23.5, 41.0), (30.0, 42.0)]), ROUND),
        ),
        (
            "folder-tar",
            ink.solid(&rr(22.0, 29.5, 20.0, 5.0, 1.5))
                + &ink.solid(&(rr(23.5, 36.5, 17.0, 11.0, 2.0) + &rr(29.0, 39.5, 6.0, 2.0, 1.0))),
        ),
        (
            "folder-text",
            ink.solid(&rr(23.0, 29.0, 18.0, 4.0, 1.5))
                + &ink.solid(&rr(30.0, 29.0, 4.0, 19.0, 1.5)),
        ),
        (
            "folder-torrent",
            ink.stroke("M25.5 30v8a6.5 6.5 0 0 0 13 0v-8", 5.5, "butt")
                + &ink.cut("M22 33h7v2h-7ZM35 33h7v2h-7Z"),
        ),
        (
            "folder-videocamera",
            ink.solid(&rr(22.0, 32.0, 14.0, 12.0, 2.5))
                + &ink.rounded(
                    &poly(&[(37.5, 36.0), (41.75, 33.2), (41.75, 42.8), (37.5, 40.0)]),
                    ROUND,
                ),
        ),
        (
            "folder-visiting",
            ink.solid(
                &(rr(24.5, 29.0, 15.0, 19.0, 2.5)
                    + &rr(29.5, 31.5, 5.0, 2.0, 1.0)
                    + &circ(32.0, 38.5, 2.8)
                    + "M27 45.5c0-2.6 2.2-4 5-4s5 1.4 5 4Z"),
            ),
        ),
        (
            "folder-wifi",
            ink.solid(&circ(32.0, 44.0, 2.3))
                + &ink.line(
                    &(arc(32.0, 44.0, 7.0, 225.0, 315.0) + &arc(32.0, 44.0, 12.5, 225.0, 315.0)),
                ),
        ),
        (
            "folder-activities",
            (0..6)
                .map(|dot| {
                    let (x, y) = on_circle(32.0, 38.0, 8.0, f64::from(dot) * 60.0);
                    ink.solid(&circ(x, y, 2.4))
                })
                .collect(),
        ),
    ]
}

fn folder(tones: &Tones) -> String {
    fill_class(&rr(4.0, 9.0, 24.0, 13.0, 4.5), &tones.deep, class::DEEP)
        + &fill_class(&rr(4.0, 14.0, 56.0, 38.0, 8.0), &tones.deep, class::DEEP)
        + &fill_class(&rr(4.0, 22.0, 56.0, 32.0, 8.0), &tones.base, class::BASE)
}

fn open(tones: &Tones) -> String {
    fill_class(&rr(7.0, 9.0, 22.0, 13.0, 4.5), &tones.deep, class::DEEP)
        + &fill_class(&rr(7.0, 14.0, 50.0, 38.0, 8.0), &tones.deep, class::DEEP)
        + &fill_class(&rr(11.0, 18.0, 40.0, 24.0, 3.0), &tones.page, "accent-page")
        + &fill_class(OPEN_FRONT, &tones.base, class::BASE)
}

fn folder24(tones: &Tones) -> String {
    fill_class(&rr(2.5, 4.5, 9.0, 5.0, 1.8), &tones.deep, class::DEEP)
        + &fill_class(&rr(2.5, 6.5, 19.0, 13.0, 3.0), &tones.deep, class::DEEP)
        + &fill_class(&rr(2.5, 9.5, 19.0, 11.0, 3.0), &tones.base, class::BASE)
}

fn open24(tones: &Tones) -> String {
    fill_class(&rr(3.5, 4.5, 8.0, 5.0, 1.8), &tones.deep, class::DEEP)
        + &fill_class(&rr(3.5, 6.5, 17.0, 9.0, 3.0), &tones.deep, class::DEEP)
        + &fill_class(&rr(5.0, 7.0, 13.0, 6.5, 1.0), &tones.page, "accent-page")
        + &fill_class(OPEN_FRONT24, &tones.base, class::BASE)
}

const TRASH_BODY: &str = "M15.5 18.5h33l-2.6 36.4a4 4 0 0 1-4 3.6H22.1a4 4 0 0 1-4-3.6z";

fn trash() -> String {
    fill(TRASH_BODY, gr::BASE)
        + &line("M24.5 25v27M32 25v27M39.5 25v27", gr::DEEP, 2.4, "round")
        + &line(
            "M25 12.5v-3a2.5 2.5 0 0 1 2.5-2.5h9a2.5 2.5 0 0 1 2.5 2.5v3",
            gr::DEEP,
            2.4,
            "round",
        )
        + &fill(&rr(10.5, 12.5, 43.0, 6.5, 3.25), gr::DEEP)
}

fn trash_full() -> String {
    r#"<g transform="translate(0 1.2)">"#.to_owned()
        + &fill("M18.5 22l2.6-10.5 10 2.4-1.5 9z", gr::PAGE)
        + &fill("M29.5 22l4.2-11.2 10.4 3.6-2.6 8.6z", gr::LIGHT)
        + &fill("M36.5 21.5l5.5-6.5 6.5 4.5-2 3z", gr::BASE)
        + &fill(
            "M15.5 20.5h33l-2.5 34.4a4 4 0 0 1-4 3.6H22.1a4 4 0 0 1-4-3.6z",
            gr::BASE,
        )
        + &line("M24.5 27v25M32 27v25M39.5 27v25", gr::DEEP, 2.4, "round")
        + r#"<g transform="rotate(-8 14 20)">"#
        + &line(
            "M25.2 12.5v-3a2.5 2.5 0 0 1 2.5-2.5h9a2.5 2.5 0 0 1 2.5 2.5v3",
            gr::DEEP,
            2.4,
            "round",
        )
        + &fill(&rr(10.7, 12.5, 43.0, 6.5, 3.25), gr::DEEP)
        + "</g></g>"
}

fn trash24() -> String {
    fill(
        "M6.5 7.5h11l-.95 12.6a1.5 1.5 0 0 1-1.5 1.4h-6.1a1.5 1.5 0 0 1-1.5-1.4z",
        gr::BASE,
    ) + &line("M10 10.5v8M14 10.5v8", gr::DEEP, 1.2, "round")
        + &line(
            "M9.5 5V4a1 1 0 0 1 1-1h3a1 1 0 0 1 1 1v1",
            gr::DEEP,
            1.0,
            "round",
        )
        + &fill(&rr(4.5, 4.5, 15.0, 3.0, 1.5), gr::DEEP)
}

fn trash_full24() -> String {
    fill("M8 9.5l.9-5 4.1.8-.6 4.2z", gr::PAGE)
        + &fill("M11.5 9.5l2.2-5.3 4 1.6-1.4 3.7z", gr::LIGHT)
        + &fill(
            "M6.5 8.5h11l-.9 11.6a1.5 1.5 0 0 1-1.5 1.4h-6.2a1.5 1.5 0 0 1-1.5-1.4z",
            gr::BASE,
        )
        + &line("M10 11.5v7M14 11.5v7", gr::DEEP, 1.2, "round")
        + r#"<g transform="rotate(-15 4 9.5)">"#
        + &line(
            "M9 7V6a1 1 0 0 1 1-1h3a1 1 0 0 1 1 1v1",
            gr::DEEP,
            1.0,
            "round",
        )
        + &fill(&rr(4.0, 7.0, 15.0, 3.0, 1.5), gr::DEEP)
        + "</g>"
}

/// Writes every folder and place but the network ones, which are drawn as
/// devices.
pub fn write(theme: &Theme) -> io::Result<()> {
    let tones = Tones::of("teal");
    let ink = Ink::accent(&tones);
    for size in ["scalable", "24x24", "16x16"] {
        theme.clear_but(
            size,
            "places",
            &["network-server.svg", "network-workgroup.svg"],
        )?;
    }
    let place = |name: &str, large: &str, small: &str| -> io::Result<()> {
        theme.write("scalable", "places", name, &svg(large, 64))?;
        theme.write("24x24", "places", name, &svg(small, 24))
    };
    place("folder", &folder(&tones), &folder24(&tones))?;
    place("folder-open", &open(&tones), &open24(&tones))?;
    place("folder-drag-accept", &open(&tones), &open24(&tones))?;
    for (name, emblem) in emblems(&ink) {
        let Some((_, rows)) = emblems24::EMBLEMS.iter().find(|(drawn, _)| *drawn == name) else {
            panic!("{name} has no 24 px emblem");
        };
        let small =
            folder24(&tones) + &pixels::set(rows, (12.0, 15.0), &tones.pale, Some(class::PALE));
        place(name, &(folder(&tones) + &emblem), &small)?;
    }
    place("user-trash", &trash(), &trash24())?;
    place("user-trash-full", &trash_full(), &trash_full24())?;

    for name in theme.names("scalable", "places")? {
        let drawn = SYMBOLIC_ALIASES
            .iter()
            .find(|(alias, _)| *alias == name)
            .map_or(name.as_str(), |(_, drawn)| drawn);
        let Some(tiny) = theme.symbolic(drawn)? else {
            panic!("{name} has no symbolic drawing");
        };
        let colour = if name.starts_with("user-trash") {
            format!(r#"fill="{}""#, gr::BASE)
        } else {
            format!(r#"class="{}" fill="{}""#, class::BASE, tones.base)
        };
        theme.write(
            "16x16",
            "places",
            &name,
            &tiny.replace(r##"fill="#2e3436""##, &colour),
        )?;
    }
    theme.mirror("16x16", "places")?;
    theme.mirror("24x24", "places")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_place_has_an_emblem_at_both_sizes() {
        let ink = Ink::accent(&Tones::of("teal"));
        let drawn: Vec<&str> = emblems(&ink).iter().map(|(name, _)| *name).collect();
        for (name, _) in emblems24::EMBLEMS {
            assert!(drawn.contains(name), "{name} has no 64 px emblem");
        }
        assert_eq!(drawn.len(), emblems24::EMBLEMS.len());
    }
}
