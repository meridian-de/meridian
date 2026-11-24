//! Devices drawn from the front in two tones of graphite, the body darker
//! than its face, color only where the real thing is lit: a screen in the
//! accent, a status light. The 24 px drawings are simpler ones of their
//! own; at 16 px a device is its symbolic drawing in mid graphite.

use std::io;

use crate::{
    draw::{
        circ, fill, fill_class, fill_with, float, line, num, rounded, rr_bottom, rr_top, scaled,
        svg,
    },
    marks::{CUT, LINE},
    theme::Theme,
    tones::{Tones, class, graphite as gr},
};

const LINKS: [(&str, &str); 3] = [
    ("drive-removable-media", "media-removable"),
    ("microphone", "audio-input-microphone"),
    ("printer", "printer-network"),
];

struct Pen {
    accent: Tones,
    lit: String,
    recording: String,
}

impl Pen {
    fn p(d: &str, colour: &str) -> String {
        fill(d, colour)
    }

    fn s(d: &str, colour: &str, width: f64) -> String {
        line(d, colour, width, "round")
    }

    fn r(x: f64, y: f64, w: f64, h: f64, r: f64, colour: &str) -> String {
        fill(&rounded(x, y, w, h, r), colour)
    }

    fn c(cx: f64, cy: f64, r: f64, colour: &str) -> String {
        fill(&circ(cx, cy, r), colour)
    }

    fn ra(&self, x: f64, y: f64, w: f64, h: f64, r: f64, tone: Tone) -> String {
        let (colour, class) = self.tone(tone);
        fill_class(&rounded(x, y, w, h, r), colour, class)
    }

    fn ca(&self, cx: f64, cy: f64, r: f64, tone: Tone) -> String {
        let (colour, class) = self.tone(tone);
        fill_class(&circ(cx, cy, r), colour, class)
    }

    fn tone(&self, tone: Tone) -> (&str, &'static str) {
        match tone {
            Tone::Base => (&self.accent.base, class::BASE),
            Tone::Light => (&self.accent.light, class::LIGHT),
            Tone::Pale => (&self.accent.pale, class::PALE),
        }
    }
}

#[derive(Clone, Copy)]
enum Tone {
    Base,
    Light,
    Pale,
}

use Tone::{Base, Light, Pale};

type P = Pen;

impl Pen {
    fn display64(&self) -> String {
        P::p("M27.5 44.5h9l1.6 8.5h-12.2z", gr::BASE)
            + &P::r(19.5, 51.5, 25.0, 4.5, 2.25, gr::BASE)
            + &P::r(4.0, 8.5, 56.0, 36.5, 5.0, gr::DEEP)
            + &self.ra(7.5, 12.0, 49.0, 29.5, 2.5, Base)
    }

    fn display64_at(&self, x: f64, y: f64, k: f64) -> String {
        format!(
            r#"<g transform="translate({} {}) scale({})">{}</g>"#,
            num(x),
            num(y),
            num(k),
            self.display64()
        )
    }

    fn disk64(&self, top: f64, height: f64, band: f64) -> String {
        let split = top + height - band;
        P::r(4.0, top, 56.0, height, 6.5, gr::BASE)
            + &P::r(4.0, split, 56.0, band, 6.5, gr::DEEP)
            + &P::p(
                &format!("M4 {}H60V{}H4Z", float(split), float(split + 6.5)),
                gr::DEEP,
            )
            + &P::c(51.0, split + band / 2.0, 2.3, &self.lit)
    }

    fn keys64() -> String {
        let mut keys = String::new();
        for y in [21.5, 28.0, 34.5] {
            for column in 0..8 {
                keys += &P::r(8.75 + f64::from(column) * 6.0, y, 4.5, 4.5, 1.2, gr::LIGHT);
            }
        }
        keys + &P::r(21.0, 41.0, 22.0, 3.8, 1.2, gr::LIGHT)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one table of drawings reads best whole"
    )]
    fn devices64(&self) -> Vec<(&'static str, String)> {
        let lit = self.lit.as_str();
        vec![
            (
                "computer",
                P::p(&rr_top(11.0, 14.5, 42.0, 29.0, 5.5), gr::DEEP)
                    + &self.ra(14.5, 18.0, 35.0, 21.5, 3.0, Base)
                    + &P::p(&rr_bottom(4.0, 42.5, 56.0, 7.0, 1.5, 4.0), gr::BASE)
                    + &P::p(&rr_bottom(25.5, 42.5, 13.0, 2.8, 0.0, 1.8), gr::DEEP),
            ),
            ("video-display", self.display64()),
            (
                "phone",
                P::r(19.0, 4.0, 26.0, 56.0, 8.0, gr::DEEP)
                    + &self.ra(22.0, 8.0, 20.0, 48.0, 5.0, Base)
                    + &self.ra(27.0, 50.5, 10.0, 2.2, 1.1, Pale),
            ),
            (
                "tablet",
                P::r(10.0, 4.0, 44.0, 56.0, 7.0, gr::DEEP)
                    + &self.ra(14.0, 8.0, 36.0, 48.0, 3.5, Base),
            ),
            (
                "drive-harddisk",
                P::r(6.0, 19.0, 52.0, 26.0, 7.0, gr::DEEP)
                    + &P::r(6.0, 29.0, 52.0, 16.0, 7.0, gr::BASE)
                    + &P::p("M6 29H58V36H6Z", gr::BASE)
                    + &P::r(12.0, 35.5, 22.0, 3.0, 1.5, gr::DEEP)
                    + &self.ca(49.0, 37.0, 2.4, Light),
            ),
            (
                "drive-multidisk",
                self.disk64(9.0, 21.5, 9.0) + &self.disk64(33.5, 21.5, 9.0),
            ),
            (
                "drive-removable-media",
                P::r(24.0, 4.0, 16.0, 13.5, 2.0, gr::BASE)
                    + &P::r(27.5, 8.0, 3.0, 3.0, 0.0, gr::INK)
                    + &P::r(33.5, 8.0, 3.0, 3.0, 0.0, gr::INK)
                    + &P::r(19.0, 15.5, 26.0, 44.5, 7.0, gr::DEEP)
                    + &P::c(32.0, 51.5, 2.3, lit),
            ),
            (
                "drive-optical",
                P::r(4.0, 19.0, 56.0, 26.0, 5.5, gr::BASE)
                    + &P::r(11.0, 30.0, 28.0, 3.5, 1.75, gr::DEEP)
                    + &P::p("M47 33l4-4.5 4 4.5z", gr::DEEP)
                    + &P::r(47.0, 35.0, 8.0, 1.8, 0.9, gr::DEEP),
            ),
            (
                "media-optical",
                fill_with(
                    "M32 4a28 28 0 1 0 0 56a28 28 0 1 0 0-56zM32 27a5 5 0 1 1 0 10a5 5 0 1 1 0-10z",
                    gr::BASE,
                    r#" fill-rule="evenodd""#,
                ) + &P::p(
                    "M39.3 9.7A23.5 23.5 0 0 1 49.9 17.1L41.7 23.3A13.2 13.2 0 0 0 35.9 19.3z\
                     M24.7 54.3A23.5 23.5 0 0 1 14.1 46.9L22.3 40.7A13.2 13.2 0 0 0 28.1 44.7z",
                    gr::LIGHT,
                ) + &fill_with(
                    "M32 21a11 11 0 1 0 0 22a11 11 0 1 0 0-22zM32 27a5 5 0 1 1 0 10a5 5 0 1 1 0-10z",
                    gr::DEEP,
                    r#" fill-rule="evenodd""#,
                ),
            ),
            (
                "media-flash",
                P::p(
                    "M15.5 4h24a2.5 2.5 0 0 1 1.75.73l11 11A2.5 2.5 0 0 1 53 17.5V56a4 4 0 0 1-4 4H15\
                     a4 4 0 0 1-4-4V8.5A4.5 4.5 0 0 1 15.5 4z",
                    gr::DEEP,
                ) + &[17.0, 23.0, 29.0, 35.0]
                    .map(|x| P::r(x, 8.5, 3.5, 10.0, 1.2, gr::LIGHT))
                    .concat()
                    + &P::r(16.5, 29.5, 31.0, 25.5, 3.0, gr::PAGE),
            ),
            (
                "media-floppy",
                P::p(
                    "M10 6h40.5l7.5 7.5V54a4 4 0 0 1-4 4H10a4 4 0 0 1-4-4V10a4 4 0 0 1 4-4z",
                    gr::DEEP,
                ) + &P::r(18.0, 6.0, 26.0, 17.5, 2.0, gr::BASE)
                    + &P::r(34.0, 10.0, 5.0, 10.0, 1.2, gr::DEEP)
                    + &P::r(13.0, 31.5, 38.0, 26.5, 3.0, gr::PAGE)
                    + &P::s("M19 39h26M19 45h18", gr::LIGHT, LINE),
            ),
            (
                "printer",
                P::r(17.5, 4.0, 29.0, 19.0, 2.5, gr::PAGE)
                    + &P::r(5.5, 18.5, 53.0, 26.0, 6.0, gr::BASE)
                    + &P::r(11.5, 36.0, 41.0, 5.0, 2.5, gr::DEEP)
                    + &P::r(15.5, 38.5, 33.0, 21.5, 2.5, gr::PAGE)
                    + &P::s("M21 46h22M21 51.5h15", gr::LIGHT, LINE)
                    + &P::c(49.5, 27.0, 2.3, lit),
            ),
            (
                "scanner",
                P::r(4.0, 24.5, 56.0, 22.0, 6.0, gr::BASE)
                    + &self.ra(9.5, 28.5, 45.0, 3.0, 1.5, Base)
                    + &P::r(4.0, 16.5, 56.0, 9.0, 4.5, gr::DEEP)
                    + &P::c(50.5, 39.5, 2.3, lit),
            ),
            (
                "input-keyboard",
                P::r(4.0, 17.0, 56.0, 30.0, 6.5, gr::DEEP) + &Self::keys64(),
            ),
            (
                "input-mouse",
                P::r(18.5, 6.0, 27.0, 52.0, 13.5, gr::DEEP)
                    + &line("M32 6v18M18.5 24h27", gr::BASE, CUT, "butt")
                    + &P::r(30.0, 10.5, 4.0, 9.0, 2.0, gr::LIGHT),
            ),
            (
                "input-gaming",
                r#"<g transform="translate(0 1)">"#.to_owned()
                    + &P::p(
                        "M18.5 16h27c7.4 0 11 5.4 12.4 12.8l1.6 10.6c.9 5.5-3.2 8.2-6.9 5.5l-5.8-5.5H17.2\
                         l-5.8 5.5c-3.7 2.7-7.8 0-6.9-5.5l1.6-10.6C7.5 21.4 11.1 16 18.5 16z",
                        gr::DEEP,
                    )
                    + &P::p(
                        "M19 22.8h3.4v3.6h3.6v3.4h-3.6v3.6H19v-3.6h-3.6v-3.4H19z",
                        gr::LIGHT,
                    )
                    + &P::c(42.5, 25.0, 2.6, gr::LIGHT)
                    + &P::c(47.8, 30.2, 2.6, gr::LIGHT)
                    + "</g>",
            ),
            (
                "input-tablet",
                P::r(4.0, 13.0, 56.0, 38.0, 6.5, gr::DEEP)
                    + &P::r(11.0, 19.0, 42.0, 26.0, 3.0, gr::BASE)
                    + r#"<g transform="rotate(40 40 30)">"#
                    + &P::p("M37.5 11a2.5 2.5 0 0 1 5 0V38l-2.5 5-2.5-5z", gr::DEEP)
                    + &P::p("M38.2 39.5h3.6L40 43z", gr::INK)
                    + "</g>",
            ),
            (
                "ebook-reader",
                P::r(11.0, 4.0, 42.0, 56.0, 6.5, gr::DEEP)
                    + &P::r(15.5, 8.5, 33.0, 41.0, 2.5, gr::PAGE)
                    + &P::s(
                        "M20 15h24M20 20.5h24M20 26h24M20 31.5h24M20 37h15",
                        gr::LIGHT,
                        LINE,
                    )
                    + &P::r(27.0, 53.0, 10.0, 2.6, 1.3, gr::BASE),
            ),
            (
                "multimedia-player",
                P::r(15.0, 4.0, 34.0, 56.0, 7.5, gr::DEEP)
                    + &self.ra(19.5, 8.5, 25.0, 19.0, 3.0, Base)
                    + &P::c(32.0, 43.5, 10.0, gr::BASE)
                    + &P::c(32.0, 43.5, 3.6, gr::DEEP),
            ),
            (
                "audio-headphones",
                scaled(
                    1.16,
                    32.0,
                    32.25,
                    &(P::s("M12 38V31a20 20 0 0 1 40 0V38", gr::DEEP, 5.0)
                        + &P::r(8.0, 34.0, 13.0, 22.0, 6.0, gr::BASE)
                        + &P::r(43.0, 34.0, 13.0, 22.0, 6.0, gr::BASE)),
                ),
            ),
            (
                "audio-headset",
                scaled(
                    1.04,
                    32.0,
                    31.5,
                    &(P::s("M11.5 37V28a20.5 20.5 0 0 1 41 0v9", gr::DEEP, 5.2)
                        + &P::r(5.5, 32.5, 14.0, 22.0, 6.5, gr::DEEP)
                        + &P::r(44.5, 32.5, 14.0, 22.0, 6.5, gr::DEEP)
                        + &P::r(14.5, 36.0, 4.0, 15.0, 2.0, gr::BASE)
                        + &P::r(45.5, 36.0, 4.0, 15.0, 2.0, gr::BASE)
                        + &P::s("M12.5 51.5c0 3 2.5 4.5 6.5 4.5h5", gr::DEEP, 3.5)
                        + &P::c(26.0, 56.0, 3.0, gr::DEEP)),
                ),
            ),
            (
                "audio-speakers",
                P::r(14.0, 4.0, 36.0, 56.0, 7.5, gr::DEEP)
                    + &P::c(32.0, 17.5, 6.8, gr::BASE)
                    + &P::c(32.0, 17.5, 2.6, gr::INK)
                    + &P::c(32.0, 40.5, 12.2, gr::BASE)
                    + &P::c(32.0, 40.5, 8.0, gr::DEEP)
                    + &P::c(32.0, 40.5, 3.5, gr::INK),
            ),
            (
                "microphone",
                P::s("M17.5 27.5a14.5 14.5 0 0 0 29 0M32 42v12", gr::DEEP, 3.8)
                    + &P::r(22.0, 54.0, 20.0, 5.5, 2.75, gr::BASE)
                    + &P::r(23.0, 4.0, 18.0, 31.0, 9.0, gr::DEEP)
                    + &P::s("M28 12.5h8M28 17.5h8M28 22.5h8", gr::LIGHT, LINE),
            ),
            (
                "camera-photo",
                P::p(
                    "M21 16.5l2-4.8a2.2 2.2 0 0 1 2-1.2h14a2.2 2.2 0 0 1 2 1.2l2 4.8z",
                    gr::DEEP,
                ) + &P::r(4.0, 16.0, 56.0, 38.0, 8.0, gr::DEEP)
                    + &P::c(32.0, 35.0, 12.5, gr::BASE)
                    + &P::c(32.0, 35.0, 8.2, gr::INK)
                    + &P::c(35.0, 32.0, 2.2, gr::PAGE)
                    + &P::r(47.0, 21.0, 7.5, 4.0, 1.5, gr::BASE),
            ),
            (
                "camera-video",
                P::r(4.0, 18.0, 40.0, 28.0, 7.0, gr::DEEP)
                    + &P::p(
                        "M44 26.5l13.8-6.8a1.4 1.4 0 0 1 2.2 1.2v22.2a1.4 1.4 0 0 1-2.2 1.2L44 37.5z",
                        gr::BASE,
                    )
                    + &P::c(12.5, 26.0, 2.5, &self.recording),
            ),
            (
                "camera-web",
                scaled(
                    1.16,
                    32.0,
                    31.75,
                    &(P::r(28.5, 40.5, 7.0, 9.5, 0.0, gr::BASE)
                        + &P::r(18.0, 49.5, 28.0, 6.5, 3.25, gr::BASE)
                        + &P::c(32.0, 25.5, 17.5, gr::DEEP)
                        + &P::c(32.0, 25.5, 8.5, gr::BASE)
                        + &P::c(32.0, 25.5, 5.5, gr::INK)
                        + &P::c(34.0, 23.5, 1.5, gr::PAGE)
                        + &P::c(32.0, 12.5, 1.6, lit)),
                ),
            ),
            (
                "modem",
                P::s("M18 35l-4-21M46 35l4-21", gr::DEEP, 3.6)
                    + &P::r(4.0, 33.0, 56.0, 20.0, 7.0, gr::BASE)
                    + &P::c(15.0, 43.0, 2.0, lit)
                    + &P::c(21.5, 43.0, 2.0, lit)
                    + &P::c(28.0, 43.0, 2.0, lit),
            ),
        ]
    }

    fn places64(&self) -> Vec<(&'static str, String)> {
        vec![
            (
                "network-server",
                P::r(14.0, 4.0, 36.0, 56.0, 6.5, gr::DEEP)
                    + &[9.5, 20.5, 31.5]
                        .map(|y| {
                            P::r(18.5, y, 27.0, 8.0, 2.2, gr::BASE)
                                + &P::c(41.0, y + 4.0, 1.8, &self.lit)
                        })
                        .concat()
                    + &P::s("M21 46.5h22M21 52h22", gr::LIGHT, LINE),
            ),
            (
                "network-workgroup",
                P::s("M32 22v8M14.5 38v-8h35v8", gr::DEEP, 3.0)
                    + &self.display64_at(19.5, 2.0, 0.39)
                    + &self.display64_at(2.0, 36.0, 0.39)
                    + &self.display64_at(37.0, 36.0, 0.39),
            ),
        ]
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one table of drawings reads best whole"
    )]
    fn devices24(&self) -> Vec<(&'static str, String)> {
        let lit = self.lit.as_str();
        vec![
            (
                "computer",
                P::p(&rr_top(4.0, 5.5, 16.0, 11.0, 2.2), gr::DEEP)
                    + &self.ra(5.5, 7.0, 13.0, 7.5, 1.1, Base)
                    + &P::p(&rr_bottom(1.5, 15.8, 21.0, 2.7, 0.5, 1.5), gr::BASE)
                    + &P::p(&rr_bottom(9.5, 15.8, 5.0, 1.1, 0.0, 0.7), gr::DEEP),
            ),
            (
                "video-display",
                P::r(9.5, 17.0, 5.0, 2.5, 0.0, gr::BASE)
                    + &P::r(7.0, 19.5, 10.0, 2.0, 1.0, gr::BASE)
                    + &P::r(2.0, 3.0, 20.0, 14.0, 2.2, gr::DEEP)
                    + &self.ra(3.5, 4.5, 17.0, 11.0, 1.2, Base),
            ),
            (
                "phone",
                P::r(7.0, 2.0, 10.0, 20.0, 3.0, gr::DEEP)
                    + &self.ra(8.5, 3.5, 7.0, 17.0, 1.8, Base)
                    + &self.ra(10.0, 18.5, 4.0, 1.0, 0.5, Pale),
            ),
            (
                "tablet",
                P::r(4.0, 2.0, 16.0, 20.0, 2.5, gr::DEEP)
                    + &self.ra(5.5, 3.5, 13.0, 17.0, 1.5, Base),
            ),
            (
                "drive-harddisk",
                P::r(2.5, 7.0, 19.0, 10.0, 2.6, gr::DEEP)
                    + &P::r(2.5, 11.0, 19.0, 6.0, 2.6, gr::BASE)
                    + &P::p("M2.5 11H21.5V13.5H2.5Z", gr::BASE)
                    + &P::r(5.0, 13.5, 8.0, 1.2, 0.6, gr::DEEP)
                    + &self.ca(18.0, 14.0, 1.1, Light),
            ),
            (
                "drive-multidisk",
                P::r(2.5, 3.5, 19.0, 7.5, 2.0, gr::DEEP)
                    + &P::r(2.5, 7.5, 19.0, 3.5, 1.8, gr::BASE)
                    + &P::c(18.5, 9.2, 1.0, lit)
                    + &P::r(2.5, 13.0, 19.0, 7.5, 2.0, gr::DEEP)
                    + &P::r(2.5, 17.0, 19.0, 3.5, 1.8, gr::BASE)
                    + &P::c(18.5, 18.7, 1.0, lit),
            ),
            (
                "drive-removable-media",
                P::r(9.0, 2.0, 6.0, 5.0, 1.0, gr::BASE)
                    + &P::r(7.0, 6.5, 10.0, 15.5, 2.5, gr::DEEP)
                    + &P::c(12.0, 18.5, 1.0, lit),
            ),
            (
                "drive-optical",
                P::r(2.0, 7.5, 20.0, 9.0, 2.2, gr::BASE)
                    + &P::r(4.5, 11.0, 10.0, 1.6, 0.8, gr::DEEP)
                    + &P::p("M17 12.8l1.6-2 1.6 2z", gr::DEEP),
            ),
            (
                "media-optical",
                fill_with(
                    "M12 2a10 10 0 1 0 0 20a10 10 0 1 0 0-20zM12 9.8a2.2 2.2 0 1 1 0 4.4a2.2 2.2 0 1 1 0-4.4z",
                    gr::BASE,
                    r#" fill-rule="evenodd""#,
                ) + &fill_with(
                    "M12 7.5a4.5 4.5 0 1 0 0 9a4.5 4.5 0 1 0 0-9zM12 9.8a2.2 2.2 0 1 1 0 4.4a2.2 2.2 0 1 1 0-4.4z",
                    gr::DEEP,
                    r#" fill-rule="evenodd""#,
                ),
            ),
            (
                "media-flash",
                P::p(
                    "M6 2h8.5l4.5 4.5V20a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2z",
                    gr::DEEP,
                ) + &[6.5, 9.0, 11.5]
                    .map(|x| P::r(x, 4.0, 1.4, 3.5, 0.4, gr::LIGHT))
                    .concat()
                    + &P::r(6.5, 11.5, 11.0, 8.5, 1.2, gr::PAGE),
            ),
            (
                "media-floppy",
                P::p(
                    "M4 2.5h13.5l3 3V20a1.5 1.5 0 0 1-1.5 1.5H4A1.5 1.5 0 0 1 2.5 20V4A1.5 1.5 0 0 1 4 2.5z",
                    gr::DEEP,
                ) + &P::r(7.0, 2.5, 9.5, 6.5, 0.8, gr::BASE)
                    + &P::r(13.0, 4.0, 2.0, 3.5, 0.4, gr::DEEP)
                    + &P::r(5.5, 12.0, 13.0, 9.5, 1.2, gr::PAGE)
                    + &P::s("M7.5 15h9M7.5 17.5h6", gr::LIGHT, 1.1),
            ),
            (
                "printer",
                P::r(6.5, 2.0, 11.0, 6.0, 1.0, gr::PAGE)
                    + &P::r(2.5, 7.0, 19.0, 9.5, 2.2, gr::BASE)
                    + &P::r(5.0, 13.5, 14.0, 2.0, 1.0, gr::DEEP)
                    + &P::r(6.0, 14.5, 12.0, 7.5, 1.0, gr::PAGE)
                    + &P::s("M8 17.5h8M8 19.5h5.5", gr::LIGHT, 1.0)
                    + &P::c(18.5, 10.0, 1.0, lit),
            ),
            (
                "scanner",
                P::r(2.0, 9.5, 20.0, 8.0, 2.2, gr::BASE)
                    + &self.ra(4.0, 11.0, 16.0, 1.4, 0.7, Base)
                    + &P::r(2.0, 6.0, 20.0, 3.8, 1.9, gr::DEEP)
                    + &P::c(18.5, 15.0, 1.0, lit),
            ),
            (
                "input-keyboard",
                P::r(2.0, 6.5, 20.0, 11.0, 2.4, gr::DEEP)
                    + &[8.5, 11.2]
                        .map(|y| {
                            [4.0, 7.2, 10.4, 13.6, 16.8]
                                .map(|x| P::r(x, y, 2.0, 1.8, 0.4, gr::LIGHT))
                                .concat()
                        })
                        .concat()
                    + &P::r(7.5, 14.2, 9.0, 1.6, 0.6, gr::LIGHT),
            ),
            (
                "input-mouse",
                P::r(7.0, 2.5, 10.0, 19.0, 5.0, gr::DEEP)
                    + &line("M12 2.5v6.5M7 9h10", gr::BASE, 0.9, "butt")
                    + &P::r(11.1, 4.2, 1.8, 3.2, 0.9, gr::LIGHT),
            ),
            (
                "input-gaming",
                P::p(
                    "M7 6.5h10c2.8 0 4.2 2 4.7 4.8l.6 4c.3 2-1.2 3-2.6 2l-2.2-2H6.5l-2.2 2c-1.4 1-2.9 0-2.6-2\
                     l.6-4C2.8 8.5 4.2 6.5 7 6.5z",
                    gr::DEEP,
                ) + &P::r(5.5, 10.0, 4.0, 1.4, 0.4, gr::LIGHT)
                    + &P::r(6.8, 8.7, 1.4, 4.0, 0.4, gr::LIGHT)
                    + &P::c(16.0, 9.5, 1.1, gr::LIGHT)
                    + &P::c(18.2, 11.5, 1.1, gr::LIGHT),
            ),
            (
                "input-tablet",
                P::r(2.0, 5.0, 20.0, 14.0, 2.4, gr::DEEP)
                    + &P::r(4.5, 7.5, 15.0, 9.0, 1.2, gr::BASE)
                    + &P::s("M11 15.5l6.5-6.5", gr::DEEP, 2.0),
            ),
            (
                "ebook-reader",
                P::r(4.5, 2.0, 15.0, 20.0, 2.4, gr::DEEP)
                    + &P::r(6.5, 4.0, 11.0, 14.0, 1.2, gr::PAGE)
                    + &P::s("M8.5 7h7M8.5 9.5h7M8.5 12h7M8.5 14.5h4.5", gr::LIGHT, 1.0)
                    + &P::r(10.0, 19.5, 4.0, 1.0, 0.5, gr::BASE),
            ),
            (
                "multimedia-player",
                P::r(6.0, 2.0, 12.0, 20.0, 2.8, gr::DEEP)
                    + &self.ra(7.5, 3.5, 9.0, 7.0, 1.2, Base)
                    + &P::c(12.0, 16.0, 3.8, gr::BASE)
                    + &P::c(12.0, 16.0, 1.5, gr::DEEP),
            ),
            (
                "audio-headphones",
                P::s("M4.5 14V11a7.5 7.5 0 0 1 15 0v3", gr::DEEP, 2.2)
                    + &P::r(2.5, 12.5, 5.0, 8.5, 2.4, gr::BASE)
                    + &P::r(16.5, 12.5, 5.0, 8.5, 2.4, gr::BASE),
            ),
            (
                "audio-headset",
                P::s("M4.5 13V10a7.5 7.5 0 0 1 15 0v3", gr::DEEP, 2.2)
                    + &P::r(2.5, 11.5, 5.0, 8.0, 2.4, gr::BASE)
                    + &P::r(16.5, 11.5, 5.0, 8.0, 2.4, gr::BASE)
                    + &P::s("M5 19.5c0 1.2 1 1.8 2.5 1.8h2.5", gr::DEEP, 1.5),
            ),
            (
                "audio-speakers",
                P::r(5.5, 2.0, 13.0, 20.0, 2.8, gr::DEEP)
                    + &P::c(12.0, 7.0, 2.5, gr::BASE)
                    + &P::c(12.0, 7.0, 1.0, gr::INK)
                    + &P::c(12.0, 15.2, 4.5, gr::BASE)
                    + &P::c(12.0, 15.2, 2.2, gr::INK),
            ),
            (
                "microphone",
                P::s("M6.5 10.5a5.5 5.5 0 0 0 11 0M12 16v4.5", gr::DEEP, 1.6)
                    + &P::r(8.5, 20.0, 7.0, 2.0, 1.0, gr::BASE)
                    + &P::r(8.5, 2.0, 7.0, 11.5, 3.5, gr::DEEP)
                    + &P::s("M10.5 5.5h3M10.5 8.2h3", gr::LIGHT, 1.0),
            ),
            (
                "camera-photo",
                P::p("M8 6.5l1-2h6l1 2z", gr::DEEP)
                    + &P::r(2.0, 6.2, 20.0, 14.0, 3.0, gr::DEEP)
                    + &P::c(12.0, 13.2, 4.8, gr::BASE)
                    + &P::c(12.0, 13.2, 3.0, gr::INK)
                    + &P::c(13.2, 12.0, 0.9, gr::PAGE),
            ),
            (
                "camera-video",
                P::r(2.0, 7.0, 14.5, 10.0, 2.6, gr::DEEP)
                    + &P::p(
                        "M16.5 10l5-2.5a.7.7 0 0 1 1 .6v7.8a.7.7 0 0 1-1 .6L16.5 14z",
                        gr::BASE,
                    )
                    + &P::c(5.2, 10.0, 1.1, &self.recording),
            ),
            (
                "camera-web",
                P::r(10.5, 15.0, 3.0, 4.0, 0.0, gr::BASE)
                    + &P::r(7.0, 18.5, 10.0, 2.5, 1.25, gr::BASE)
                    + &P::c(12.0, 9.5, 6.8, gr::DEEP)
                    + &P::c(12.0, 9.5, 3.4, gr::BASE)
                    + &P::c(12.0, 9.5, 2.0, gr::INK)
                    + &P::c(12.0, 4.5, 0.8, lit),
            ),
            (
                "modem",
                P::s("M7 13L5.5 5M17 13l1.5-8", gr::DEEP, 1.6)
                    + &P::r(2.0, 12.5, 20.0, 7.5, 2.6, gr::BASE)
                    + &P::c(6.0, 16.2, 1.0, lit)
                    + &P::c(9.2, 16.2, 1.0, lit)
                    + &P::c(12.4, 16.2, 1.0, lit),
            ),
        ]
    }

    fn places24(&self) -> Vec<(&'static str, String)> {
        vec![
            (
                "network-server",
                P::r(5.5, 2.0, 13.0, 20.0, 2.4, gr::DEEP)
                    + &[4.0, 8.5, 13.0]
                        .map(|y| {
                            P::r(7.5, y, 9.0, 3.0, 0.8, gr::BASE)
                                + &P::c(15.0, y + 1.5, 0.8, &self.lit)
                        })
                        .concat()
                    + &P::s("M8 18.5h8", gr::LIGHT, 1.1),
            ),
            (
                "network-workgroup",
                P::s("M12 9v3.5M6 15.5v-3h12v3", gr::DEEP, 1.4)
                    + &P::r(8.0, 2.5, 8.0, 6.0, 1.2, gr::DEEP)
                    + &self.ra(9.2, 3.7, 5.6, 3.6, 0.6, Base)
                    + &P::r(2.0, 15.0, 8.0, 6.0, 1.2, gr::DEEP)
                    + &self.ra(3.2, 16.2, 5.6, 3.6, 0.6, Base)
                    + &P::r(14.0, 15.0, 8.0, 6.0, 1.2, gr::DEEP)
                    + &self.ra(15.2, 16.2, 5.6, 3.6, 0.6, Base),
            ),
        ]
    }
}

/// Writes every device, and the network places drawn as devices.
pub fn write(theme: &Theme) -> io::Result<()> {
    let pen = Pen {
        accent: Tones::of("teal"),
        lit: Tones::of("green").base,
        recording: Tones::of("pink").base,
    };
    for size in ["scalable", "24x24", "16x16"] {
        theme.clear(size, "devices")?;
    }
    for (context, large, small) in [
        ("devices", pen.devices64(), pen.devices24()),
        ("places", pen.places64(), pen.places24()),
    ] {
        for ((name, large), (_, small)) in large.iter().zip(&small) {
            theme.write("scalable", context, name, &svg(large, 64))?;
            theme.write("24x24", context, name, &svg(small, 24))?;
            if let Some(tiny) = theme.symbolic(name)? {
                theme.write(
                    "16x16",
                    context,
                    name,
                    &tiny.replace(r##"fill="#2e3436""##, &format!(r#"fill="{}""#, gr::BASE)),
                )?;
            }
        }
    }
    for (target, name) in LINKS {
        for size in ["scalable", "24x24", "16x16"] {
            theme.link(size, "devices", name, target)?;
        }
    }
    for context in ["devices", "places"] {
        theme.mirror("16x16", context)?;
        theme.mirror("24x24", context)?;
    }
    Ok(())
}
