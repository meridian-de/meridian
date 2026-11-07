//! How a bar looks in the style `org.meridian.panel` sets: across its
//! display in the session's colors, or one chosen, as islands floating
//! clear of the edge, as a bar floating whole, or hung from the edge with
//! its ends flaring into it; and the room it keeps from windows.

use meridian_applets::{Lane, Placement};
use meridian_toolkit::{
    Align, Anchor, BoxShadow, KeyboardInteractivity, Layer, LayerOptions, Output, Paint, Segment,
    Sides, Spring, Surface, Trace, View,
    canvas::{Color, Point},
    centred_row, empty, layer, overlay, path,
    style::{Style, Tier},
    tier_glass,
};

use super::{Bars, Message};
use crate::room;

/// How tall a bar is, or a floating one's islands, at least and at most,
/// as `height` in `org.meridian.panel` sets it.
const HEIGHTS: (i32, i32) = (32, 64);
const FLOATING_PADDING: f32 = 4.0;
const SHADOW_ROOM: f32 = 10.0;
const ATTACHED_RADIUS: f32 = 12.0;
const SCHEME_SIDES: f32 = 4.0;
const ISLAND_SIDES: f32 = 3.0;
const ATTACHED_SIDES: f32 = 6.0;
const SCHEME_FILL: f32 = 0.88;
const ISLAND_FILL: f32 = 0.92;
const SCHEME_LINE: f32 = 0.08;
const ISLAND_RIM: f32 = 0.06;
const FLARE_STEPS: u16 = 12;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Look {
    Scheme,
    Solid(Color),
    Floating,
    FloatingBar,
    Attached,
}

impl Look {
    fn casts(self) -> bool {
        matches!(self, Self::Floating | Self::FloatingBar | Self::Attached)
    }

    fn floats(self) -> bool {
        matches!(self, Self::Floating | Self::FloatingBar)
    }

    pub(super) fn glass(self) -> bool {
        !matches!(self, Self::Solid(_))
    }

    pub(super) fn height(self, height: f32) -> f32 {
        if self.floats() {
            height + 2.0 * FLOATING_PADDING
        } else {
            height
        }
    }
}

impl Bars {
    pub(super) fn look(&self) -> Look {
        match self.string("style", "scheme").as_str() {
            "solid" => Look::Solid(
                meridian_accent::parse(&self.string("solid-color", "#000000"))
                    .map_or([0.0, 0.0, 0.0, 1.0], meridian_accent::rgba),
            ),
            "floating" => Look::Floating,
            "floating-bar" => Look::FloatingBar,
            "attached" => Look::Attached,
            _ => Look::Scheme,
        }
    }

    pub(super) fn height(&self) -> f32 {
        let height = self
            .settings
            .as_ref()
            .filter(|settings| settings.has_key("height"))
            .map_or(HEIGHTS.0, |settings| {
                settings.int("height").clamp(HEIGHTS.0, HEIGHTS.1)
            });
        #[expect(clippy::cast_precision_loss, reason = "the height of a bar")]
        {
            height as f32
        }
    }

    fn side(&self, look: Look, output: &Output) -> f32 {
        if !matches!(look, Look::Floating | Look::FloatingBar | Look::Attached) {
            return 0.0;
        }
        let percent = self
            .settings
            .as_ref()
            .filter(|settings| settings.has_key("width"))
            .map_or(100, |settings| settings.int("width").clamp(30, 100));
        let gap = room_beside();
        #[expect(clippy::cast_precision_loss, reason = "widths on a display")]
        {
            (gap + (output.width - 2 * gap).max(0) * (100 - percent) / 200) as f32
        }
    }

    pub(super) fn strip(&self, style: &Style, output: &Output) -> Surface<Message> {
        let look = self.look();
        let height = look.height(self.height());
        let clear = if look.floats() {
            #[expect(clippy::cast_possible_truncation, reason = "a few pixels")]
            room::given_to_tiles(FLOATING_PADDING as i32)
        } else {
            0
        };
        #[expect(clippy::cast_possible_truncation, reason = "the height of a bar")]
        let exclusive_zone = height as i32 - clear;
        let options = LayerOptions {
            layer: Layer::Top,
            anchor: Anchor::Top | Anchor::Left | Anchor::Right,
            exclusive_zone,
            // The app menu is for the window that has the focus, so clicking
            // the bar must leave it there.
            keyboard: KeyboardInteractivity::None,
            output: Some(output.name.clone()),
            namespace: "panel".to_owned(),
            // The strip its shadow fades out in lets clicks through.
            passive: true,
            ..LayerOptions::default()
        };
        let placed: &[Placement] = self.placed.get(&output.name).map_or(&[], Vec::as_slice);
        let lanes = Lane::ALL.map(|lane| self.lane(style, look, output, lane, placed));
        let bar = self.body(style, look, output, lanes);
        let root = if look.casts() {
            overlay([bar]).margin(Sides {
                bottom: SHADOW_ROOM,
                ..Sides::default()
            })
        } else {
            bar
        };
        let name = output.name.clone();
        layer(&output.name, options, root)
            .on_made(move |surface| Message::Made(name.clone(), surface))
            .on_shown(Message::Shown)
            .on_covered({
                let name = output.name.clone();
                move |covered| Message::Covered(name.clone(), covered)
            })
    }

    fn body(
        &self,
        style: &Style,
        look: Look,
        output: &Output,
        lanes: [Option<View<Message>>; 3],
    ) -> View<Message> {
        let [start, center, end] = lanes;
        let window = style.dialog;
        // A press or a tap beside the applets opens the Control Center.
        let name = output.name.clone();
        let beside = move || {
            let (pressed, secondary) = (name.clone(), name.clone());
            empty()
                .on_press(Message::Beside(pressed))
                .on_secondary_press(move |_, _| Message::Beside(secondary.clone()))
        };
        let laid = |islands: Option<&dyn Fn(View<Message>) -> View<Message>>| {
            let place = |lane: Option<View<Message>>, across: Align| {
                lane.map_or_else(empty, |lane| {
                    let lane = match islands {
                        Some(island) => island(lane),
                        None => lane,
                    };
                    // Its applets glide within it, so it glides too: one
                    // growing moves the lane as far as it moves those after
                    // it the other way, and they stay where they are.
                    lane.animate(Spring::SWIFT).align(across, Align::Center)
                })
            };
            overlay([
                beside(),
                centred_row(
                    place(start, Align::Start),
                    place(center, Align::Center),
                    place(end, Align::End),
                ),
            ])
        };
        let side = self.side(look, output);
        // Wider than set where its applets need it, up to as far in as
        // tiled windows, about its middle.
        #[expect(clippy::cast_precision_loss, reason = "widths on a display")]
        let (edge, width) = (
            room_beside() as f32,
            (output.width as f32 - 2.0 * side).max(0.0),
        );
        let aimed = |bar: View<Message>, across: f32, height: f32| {
            bar.least(across, height)
                .most_across(across)
                .align(Align::Center, Align::Fill)
        };
        let height = self.height();
        match look {
            Look::Scheme => {
                let lanes = laid(None).margin(sides(SCHEME_SIDES));
                let bar = overlay([lanes]).least(0.0, height);
                if style.glass {
                    bar.part(style, Tier::Bar).radius(0.0)
                } else {
                    bar.fill(alpha(window.background, SCHEME_FILL))
                        .foreground(window.foreground)
                        .box_shadow(line_under(alpha(window.foreground, SCHEME_LINE)))
                }
                .solid()
            }
            Look::Solid(color) => overlay([laid(None).margin(sides(SCHEME_SIDES))])
                .least(0.0, height)
                .fill(color)
                .foreground(text_on(color))
                .solid(),
            Look::Floating => {
                let island = |lane: View<Message>| {
                    let island = overlay([lane.margin(sides(ISLAND_SIDES))])
                        .least(0.0, height)
                        .radius(height / 2.0);
                    plain_or_glass(style, island)
                };
                aimed(overlay([laid(Some(&island))]), width, height)
                    .margin(Sides {
                        top: FLOATING_PADDING,
                        right: edge,
                        bottom: FLOATING_PADDING,
                        left: edge,
                    })
                    .foreground(window.foreground)
                    .solid()
            }
            Look::FloatingBar => {
                let bar = aimed(
                    overlay([laid(None).margin(sides(ISLAND_SIDES))]),
                    width,
                    height,
                )
                .radius(height / 2.0);
                overlay([plain_or_glass(style, bar).solid()]).margin(Sides {
                    top: FLOATING_PADDING,
                    right: edge,
                    bottom: FLOATING_PADDING,
                    left: edge,
                })
            }
            Look::Attached => {
                let flare = side.min(ATTACHED_RADIUS);
                let bar = attached(style, flare, height, laid(None));
                aimed(bar, width + 2.0 * flare, 0.0).margin(Sides {
                    right: (edge - flare).max(0.0),
                    left: (edge - flare).max(0.0),
                    ..Sides::default()
                })
            }
        }
    }
}

fn room_beside() -> i32 {
    match room::outer_gap() {
        #[expect(clippy::cast_possible_truncation, reason = "a few pixels")]
        0 => FLOATING_PADDING as i32,
        gap => gap,
    }
}

fn attached(style: &Style, flare: f32, height: f32, lanes: View<Message>) -> View<Message> {
    let radii = [0.0, 0.0, ATTACHED_RADIUS, ATTACHED_RADIUS];
    let (fill, foreground) = if style.glass {
        let glass = style.glass(Tier::Bar);
        (glass.fill, glass.foreground)
    } else {
        (style.dialog.background, style.dialog.foreground)
    };
    let mut body = vec![];
    if style.glass {
        body.push(empty().glass(tier_glass(style, Tier::Bar)).radii([
            -flare,
            -flare,
            ATTACHED_RADIUS,
            ATTACHED_RADIUS,
        ]));
    }
    body.push(empty().fill(fill).radii(radii).box_shadow(depth(style)));
    if style.glass {
        // Its rim runs along its free edge alone: along the others it
        // meets the edge and its flares.
        body.push(
            empty()
                .radii(radii)
                .box_shadow(line_under(style.glass(Tier::Bar).rim)),
        );
    }
    body.push(lanes.margin(sides(ATTACHED_SIDES)));
    // Over each other, the flares at the ends: in a row the body would be
    // given all it takes, past the room there is.
    let body = overlay(body)
        .least(0.0, height)
        .margin(Sides {
            right: flare,
            left: flare,
            ..Sides::default()
        })
        .solid();
    overlay([
        flare_view(flare, fill, true).align(Align::Start, Align::Start),
        body,
        flare_view(flare, fill, false).align(Align::End, Align::Start),
    ])
    .foreground(foreground)
}

fn plain_or_glass(style: &Style, part: View<Message>) -> View<Message> {
    if style.glass {
        return part.part(style, Tier::Bar);
    }
    let window = style.dialog;
    part.fill(alpha(window.background, ISLAND_FILL))
        .foreground(window.foreground)
        .border(1.0, alpha(window.foreground, ISLAND_RIM))
        .box_shadow(depth(style))
}

fn flare_view(width: f32, fill: Color, start: bool) -> View<Message> {
    if width <= 0.0 {
        return empty();
    }
    // Filled from the edge down to the quarter circle whose middle is the
    // flare's bottom corner away from the bar.
    let corner = if start { 0.0 } else { 1.0 };
    let toward = if start { 1.0 } else { 0.0 };
    let mut segments = vec![Segment::Move(corner, 0.0), Segment::Line(toward, 0.0)];
    segments.push(Segment::Line(toward, 1.0));
    for step in 1..FLARE_STEPS {
        let angle = std::f32::consts::FRAC_PI_2 * f32::from(step) / f32::from(FLARE_STEPS);
        let across = angle.cos();
        let x = if start { across } else { 1.0 - across };
        segments.push(Segment::Line(x, 1.0 - angle.sin()));
    }
    segments.push(Segment::Close);
    path(segments, Trace::Fill(Paint::Color(fill))).least(width, width)
}

fn depth(style: &Style) -> BoxShadow {
    let shadow = style.shadows.bar;
    BoxShadow {
        offset: Point {
            x: shadow.x,
            y: shadow.y,
        },
        blur: shadow.blur,
        spread: shadow.spread,
        color: shadow.color,
        inset: false,
    }
}

fn line_under(color: Color) -> BoxShadow {
    BoxShadow {
        offset: Point { x: 0.0, y: -1.0 },
        blur: 0.0,
        spread: 0.0,
        color,
        inset: true,
    }
}

fn sides(across: f32) -> Sides {
    Sides {
        top: 0.0,
        right: across,
        bottom: 0.0,
        left: across,
    }
}

fn alpha(color: Color, amount: f32) -> Color {
    [color[0], color[1], color[2], color[3] * amount]
}

fn text_on(background: Color) -> Color {
    let linear = |channel: f32| {
        if channel <= 0.040_45 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    };
    let luminance = 0.2126 * linear(background[0])
        + 0.7152 * linear(background[1])
        + 0.0722 * linear(background[2]);
    if 1.05 / (luminance + 0.05) >= (luminance + 0.05) / 0.05 {
        [1.0; 4]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

#[cfg(test)]
mod tests {
    use super::text_on;

    #[test]
    fn a_colour_chosen_has_the_text_most_seen_on_it() {
        let white = text_on([0.0, 0.0, 0.0, 1.0]);
        assert!(white.iter().all(|&channel| channel > 0.99), "{white:?}");
        let black = text_on([1.0, 1.0, 0.8, 1.0]);
        assert!(
            black[..3].iter().all(|&channel| channel < 0.01),
            "{black:?}"
        );
    }
}
