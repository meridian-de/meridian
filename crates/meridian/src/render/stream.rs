//! What sets another machine's workspace apart: a ring in the accent a little
//! apart from its pictures in the overview, a chip under one of them with the
//! machine's name and how well the stream arrives, a button on its picture in
//! the strip to end it while the pointer is over that, its pictures dimmed
//! while it is still, its picture darkened with a word and buttons to close
//! it or connect again once it is lost, and the question asked in the place
//! of its card thrown away.

use super::{
    Painter,
    rounded::{Radii, RoundedRect},
};
use crate::{
    geometry::{Logical, Point, Rectangle},
    overview::{WHITE_INK, WorkspaceThumbnail},
    scene::Id,
    stream_workspaces::{Asking, MOST_BARS, Question, Stream},
    typeset::Text,
};

/// How far a ring is from the picture it goes round, and how wide it is: in
/// the strip, and round the big picture.
pub const STRIP_RING: (f64, f64) = (4.0, 2.0);
pub const CARD_RING: (f64, f64) = (6.0, 3.0);
const CHIP_HEIGHT: f64 = 26.0;
const STRIP_CHIP_HEIGHT: f64 = 18.0;
const CHIP_BELOW: f64 = 14.0;
const STRIP_CHIP_BELOW: f64 = 9.0;
/// The room under a big picture its chip takes, as far again under the
/// chip included.
pub const CHIP_ROOM: f64 = 2.0 * CHIP_BELOW + CHIP_HEIGHT;
const CHIP_SIDES: f64 = 0.45;
const CHIP_ICON: f64 = 0.62;
const CHIP_GAP: f64 = 5.0;
const BAR_WIDTH: f64 = 2.5;
const BAR_GAP: f64 = 1.5;
const BAR_HEIGHTS: [f64; MOST_BARS as usize] = [0.45, 0.72, 1.0];
const CHIP_COLOR: [f32; 4] = [0.0, 0.0, 0.0, 0.6];
const BAR_OFF: [f32; 4] = [0.35, 0.35, 0.35, 0.35];
/// The button ending it, on the top right corner of its picture in the strip,
/// and the cross in it.
pub const CLOSE_SIZE: f64 = 18.0;
const CLOSE_ICON: f64 = 12.0;
const CLOSE_COLOR: [f32; 4] = [0.92, 0.92, 0.92, 1.0];
const CLOSE_INK: [f32; 4] = [0.18, 0.18, 0.2, 1.0];
/// How dark a still picture is drawn, and one of a stream lost.
pub const STILL_SHADE: f32 = 0.28;
pub const LOST_SHADE: f32 = 0.58;
const PLAIN_COLOR: [f32; 4] = [0.18, 0.18, 0.18, 0.18];
/// Premultiplied red, as a window thrown away has round it.
pub const THROWN_COLOR: [f32; 4] = crate::overview::CLOSE_RIM_COLOR;

type Button<'a> = (&'a Text, Rectangle<f64, Logical>, Id, [f32; 4]);

/// The button ending a stream on its picture in the strip framed so.
pub fn close_button(picture: Rectangle<f64, Logical>) -> Rectangle<f64, Logical> {
    Rectangle::new(
        Point::from((
            picture.loc.x + picture.size.w - CLOSE_SIZE / 2.0 + 4.0,
            picture.loc.y - CLOSE_SIZE / 2.0 - 4.0,
        )),
        (CLOSE_SIZE, CLOSE_SIZE).into(),
    )
}

impl Painter<'_> {
    pub(super) fn stream_ring(
        &mut self,
        id: crate::scene::Id,
        (frame, radius): (Rectangle<f64, Logical>, f64),
        (gap, width): (f64, f64),
        color: [f32; 4],
        alpha: f32,
    ) {
        let reach = gap + width;
        let origin = self.place.origin.to_f64();
        self.shape(
            RoundedRect::new(
                id,
                Rectangle::new(
                    frame.loc - origin - Point::from((reach, reach)),
                    (frame.size.w + 2.0 * reach, frame.size.h + 2.0 * reach).into(),
                ),
                color,
                Radii::all(radius + reach),
                alpha,
            )
            .hollowed([width; 4]),
        );
    }

    pub(super) fn stream_shade(
        &mut self,
        id: crate::scene::Id,
        (frame, radius): (Rectangle<f64, Logical>, f64),
        shade: f32,
        alpha: f32,
    ) {
        let origin = self.place.origin.to_f64();
        self.shape(RoundedRect::new(
            id,
            Rectangle::new(frame.loc - origin, frame.size),
            [0.0, 0.0, 0.0, shade],
            Radii::all(radius),
            alpha,
        ));
    }

    pub(super) fn stream_chip(
        &mut self,
        stream: &Stream,
        frame: Rectangle<f64, Logical>,
        strip: bool,
        alpha: f32,
    ) {
        let (height, below) = if strip {
            (STRIP_CHIP_HEIGHT, STRIP_CHIP_BELOW)
        } else {
            (CHIP_HEIGHT, CHIP_BELOW)
        };
        let scale = height / CHIP_HEIGHT;
        let (sides, icon, gap) = (CHIP_SIDES * height, CHIP_ICON * height, CHIP_GAP * scale);
        let name = stream.named.size.upscale(scale);
        let (bar, bar_gap) = (BAR_WIDTH * scale, BAR_GAP * scale);
        let bars = f64::from(MOST_BARS) * bar + f64::from(MOST_BARS - 1) * bar_gap;
        let width = 2.0 * sides + icon + gap + name.w + gap + bars;
        let top = frame.loc.y + frame.size.h + below;
        let left = frame.loc.x + (frame.size.w - width) / 2.0;
        let origin = self.place.origin.to_f64();
        let middle = top + height / 2.0;
        let mut x = left + sides;
        let pixels = (icon * self.place.scale.x).ceil() as u32;
        if let Some(found) = self.assets.theme_icons.icon(
            &["video-display-symbolic"],
            crate::render::icon::Drawing::square(pixels, self.place.scale.x),
        ) {
            self.icon(
                stream.ids.chip_icon,
                found.texture,
                Rectangle::new(
                    Point::from((x, middle - icon / 2.0)) - origin,
                    (icon, icon).into(),
                ),
                WHITE_INK,
                alpha,
            );
        }
        x += icon + gap;
        self.text(
            &stream.named,
            Point::from((x, middle - name.h / 2.0)),
            (scale, scale),
            WHITE_INK,
            alpha,
        );
        x += name.w + gap;
        let tallest = icon * 0.95;
        for (at, (&id, share)) in stream.ids.bars.iter().zip(BAR_HEIGHTS).enumerate() {
            let tall = tallest * share;
            let lit = (at as u32) < stream.signal;
            self.shape(RoundedRect::new(
                id,
                Rectangle::new(
                    Point::from((x, middle + tallest / 2.0 - tall)) - origin,
                    (bar, tall).into(),
                ),
                if lit { WHITE_INK } else { BAR_OFF },
                Radii::all(bar / 2.0),
                alpha,
            ));
            x += bar + bar_gap;
        }
        self.shape(RoundedRect::new(
            stream.ids.chip,
            Rectangle::new(Point::from((left, top)) - origin, (width, height).into()),
            CHIP_COLOR,
            Radii::all(height / 2.0),
            alpha,
        ));
    }

    pub(super) fn stream_in_strip(
        &mut self,
        stream: &Stream,
        (thumbnail, radius): (&WorkspaceThumbnail, f64),
        (shown, closer, color): (bool, bool, [f32; 4]),
        alpha: f32,
    ) {
        if closer {
            self.stream_close(stream, thumbnail.frame, alpha);
        }
        let (gap, width) = STRIP_RING;
        let gap = if shown { gap + 1.0 } else { gap };
        self.stream_ring(
            stream.ids.strip_ring,
            (thumbnail.frame, radius),
            (gap, width),
            color,
            alpha,
        );
        if !shown {
            self.stream_chip(stream, thumbnail.frame, true, alpha);
        }
        if !shown || stream.lost.is_some() {
            self.stream_shade(
                stream.ids.strip_shade,
                (thumbnail.frame, radius),
                STILL_SHADE,
                alpha,
            );
        }
    }

    fn stream_close(&mut self, stream: &Stream, frame: Rectangle<f64, Logical>, alpha: f32) {
        let origin = self.place.origin.to_f64();
        let close = close_button(frame);
        let inset = (CLOSE_SIZE - CLOSE_ICON) / 2.0;
        let pixels = (CLOSE_ICON * self.place.scale.x).ceil() as u32;
        if let Some(found) = self.assets.theme_icons.icon(
            &["window-close-symbolic"],
            crate::render::icon::Drawing::square(pixels, self.place.scale.x),
        ) {
            self.icon(
                stream.ids.close_icon,
                found.texture,
                Rectangle::new(
                    close.loc - origin + Point::from((inset, inset)),
                    (CLOSE_ICON, CLOSE_ICON).into(),
                ),
                CLOSE_INK,
                alpha,
            );
        }
        self.shape(RoundedRect::new(
            stream.ids.close,
            Rectangle::new(close.loc - origin, close.size),
            CLOSE_COLOR,
            Radii::all(CLOSE_SIZE / 2.0),
            alpha,
        ));
    }

    pub(super) fn stream_lost(
        &mut self,
        stream: &Stream,
        (frame, radius, scale): (Rectangle<f64, Logical>, f64, f64),
        accent: [f32; 4],
        alpha: f32,
    ) {
        let Some(lost) = &stream.lost else {
            return;
        };
        let at = lost.places(frame, scale);
        self.words_and_buttons(
            (&lost.text, at.text),
            [
                (&lost.close, at.close, stream.ids.lost_close, PLAIN_COLOR),
                (&lost.connect, at.connect, stream.ids.connect, accent),
            ],
            scale,
            alpha,
        );
        self.stream_shade(stream.ids.shade, (frame, radius), LOST_SHADE, alpha);
    }

    fn words_and_buttons(
        &mut self,
        (text, at): (&Text, Point<f64, Logical>),
        buttons: [Button<'_>; 2],
        scale: f64,
        alpha: f32,
    ) {
        let origin = self.place.origin.to_f64();
        self.text(text, at, (scale, scale), WHITE_INK, alpha);
        for (label, button, id, color) in buttons {
            let size = label.size.upscale(scale);
            self.text(
                label,
                Point::from((
                    button.loc.x + (button.size.w - size.w) / 2.0,
                    button.loc.y + (button.size.h - size.h) / 2.0,
                )),
                (scale, scale),
                WHITE_INK,
                alpha,
            );
            self.shape(RoundedRect::new(
                id,
                Rectangle::new(button.loc - origin, button.size),
                color,
                Radii::all(button.size.h / 2.0),
                alpha,
            ));
        }
    }
}

impl Painter<'_> {
    pub(super) fn stream_question(
        &mut self,
        stream: &Stream,
        (question, at): (&Question, Asking),
        alpha: f32,
    ) {
        self.words_and_buttons(
            (&question.text, at.text),
            [
                (&question.keep, at.keep, stream.ids.keep, PLAIN_COLOR),
                (&question.end, at.end, stream.ids.end, THROWN_COLOR),
            ],
            1.0,
            alpha,
        );
    }

    pub(super) fn accent(&self) -> [f32; 4] {
        let [r, g, b, _] = meridian_accent::rgba(self.look.accent);
        [r, g, b, 1.0]
    }

    pub(super) fn spread_stream(
        &mut self,
        stream: &Stream,
        window: &crate::window::Window,
        pose: crate::animation::Pose,
        overview: &crate::overview::Overview,
        shown: bool,
    ) {
        let radius = overview.card_radius(self.now);
        let alpha = pose.alpha;
        let width = window.frame().size.w;
        let scale = if width > 0 {
            pose.frame.size.w / f64::from(width)
        } else {
            1.0
        };
        let accent = self.accent();
        self.stream_lost(stream, (pose.frame, radius, scale), accent, alpha);
        let content = overview.content(self.now) as f32;
        let color = ring_color(accent, overview.close_rim(window.id, self.now));
        self.stream_ring(
            stream.ids.ring,
            (pose.frame, radius),
            CARD_RING,
            color,
            alpha * content,
        );
        if shown {
            self.stream_chip(stream, pose.frame, false, alpha * content);
        }
        self.rounded = Some(radius);
    }
}

pub(super) fn ring_color(accent: [f32; 4], thrown: f32) -> [f32; 4] {
    std::array::from_fn(|at| accent[at] + (THROWN_COLOR[at] - accent[at]) * thrown)
}
