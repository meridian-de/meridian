//! How a bar looks in the style `org.meridian.panel` sets: across its
//! display in the session's colors, or one chosen, as islands floating
//! clear of the edge, as a bar floating whole, or hung from the edge with
//! its ends flaring into it; and the room it keeps from windows.

use meridian_applets::{Lane, Placement};
use meridian_toolkit::{
    Align, Anchor, KeyboardInteractivity, Layer, LayerOptions, Output, Sides, Spring, Surface,
    View,
    canvas::{Color, Driver},
    centred_row, empty, layer, overlay,
    style::Style,
};

use super::{Bars, Message, header};
use crate::{
    edge::{self, ATTACHED_RADIUS, Edge, Look, Shade},
    room,
};

/// How tall a bar is, or a floating one's islands, at least and at most,
/// as `height` in `org.meridian.panel` sets it.
const HEIGHTS: (i32, i32) = (32, 64);
const FLOATING_PADDING: f32 = 4.0;
const SHADOW_ROOM: f32 = 10.0;
const SCHEME_SIDES: f32 = 4.0;
const ISLAND_SIDES: f32 = 3.0;
const ATTACHED_SIDES: f32 = 6.0;
const TINT_REACH: u32 = 16;

pub(super) fn thickness(look: Look, height: f32) -> f32 {
    if look.floats() {
        height + 2.0 * FLOATING_PADDING
    } else {
        height
    }
}

impl Bars {
    pub(super) fn look(&self) -> Look {
        Look::named(
            &self.string("style", "scheme"),
            &self.string("solid-color", "#000000"),
        )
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
        let gap = room::beside(FLOATING_PADDING);
        #[expect(clippy::cast_precision_loss, reason = "widths on a display")]
        let (width, percent) = (output.width as f32, percent as f32);
        gap + ((width - 2.0 * gap).max(0.0) * (100.0 - percent) / 200.0).floor()
    }

    pub(super) fn apart(&self, output: &str) -> Option<f32> {
        self.mobile_bar(output).then(|| self.passed(output, false))
    }

    pub(super) fn island(
        &self,
        style: &Style,
        run: View<Message>,
        apart: Option<f32>,
    ) -> View<Message> {
        let height = self.height();
        let run = run.margin(sides(ISLAND_SIDES));
        if let Some(until) = apart {
            let plate = edge::plain_or_glass(style, empty().radius(height / 2.0)).driven_until(
                Driver::ControlCenter,
                until,
                header::FADED,
            );
            return overlay([plate, run.foreground(edge::foreground(style))]).least(0.0, height);
        }
        let island = overlay([run]).least(0.0, height).radius(height / 2.0);
        edge::plain_or_glass(style, island)
    }

    pub(super) fn zone(&self) -> i32 {
        let look = self.look();
        let height = thickness(look, self.height());
        let clear = if look.floats() {
            #[expect(clippy::cast_possible_truncation, reason = "a few pixels")]
            room::given_to_tiles(FLOATING_PADDING as i32)
        } else {
            0
        };
        #[expect(clippy::cast_possible_truncation, reason = "the height of a bar")]
        let height = height as i32;
        height - clear
    }

    pub(super) fn strip(&self, style: &Style, output: &Output) -> Surface<Message> {
        let look = self.look();
        let exclusive_zone = self.zone();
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
        // On a Mobile display it only shows: a finger down from anywhere on
        // it is Meridian's, bringing the Control Center in. It is measured
        // over the bar alone, not the header's room under it.
        let mobile = self.mobile_bar(&output.name);
        let root = if mobile {
            self.with_header(style, output, root)
        } else {
            root
        };
        let name = output.name.clone();
        let strip = layer(&output.name, options, root);
        let strip = if mobile {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "the height of a bar"
            )]
            strip.measured_over(thickness(look, self.height()) as u32)
        } else {
            strip
        };
        let strip = strip
            .on_made(move |surface| Message::Made(name.clone(), surface))
            .on_shown(Message::Shown)
            .on_covered({
                let name = output.name.clone();
                move |covered| Message::Covered(name.clone(), covered)
            });
        let strip = if look.plateless() {
            let name = output.name.clone();
            strip.on_behind(move |light| Message::Behind(name.clone(), light))
        } else {
            strip
        };
        if look == Look::AppColor {
            let name = output.name.clone();
            strip.on_tint(TINT_REACH, move |tint| Message::Tint(name.clone(), tint))
        } else {
            strip
        }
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
        let laid = || {
            let place = |lane: Option<View<Message>>, across: Align| {
                lane.map_or_else(empty, |lane| {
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
            room::beside(FLOATING_PADDING),
            (output.width as f32 - 2.0 * side).max(0.0),
        );
        let aimed = |bar: View<Message>, across: f32, height: f32| {
            bar.least(across, height)
                .most_across(across)
                .align(Align::Center, Align::Fill)
        };
        let height = self.height();
        // On a Mobile display the plate fades out on its own as the bar
        // becomes the Control Center's header, what is on it staying.
        let apart = self.apart(&output.name);
        match look {
            Look::Transparent | Look::AppColor | Look::Scheme | Look::Solid(_) => {
                let lanes = overlay([laid().margin(sides(SCHEME_SIDES))]).least(0.0, height);
                self.across(style, look, output, lanes, apart)
            }
            Look::Floating => aimed(overlay([laid()]), width, height)
                .margin(Sides {
                    top: FLOATING_PADDING,
                    right: edge,
                    bottom: FLOATING_PADDING,
                    left: edge,
                })
                .foreground(window.foreground)
                .solid(),
            Look::FloatingBar => {
                let lanes = overlay([laid().margin(sides(ISLAND_SIDES))]);
                let bar = if let Some(until) = apart {
                    let plate = edge::plain_or_glass(style, empty().radius(height / 2.0));
                    let plated = plated(plate, lanes, edge::foreground(style), until);
                    aimed(plated, width, height).solid()
                } else {
                    let bar = aimed(lanes, width, height).radius(height / 2.0);
                    edge::plain_or_glass(style, bar).solid()
                };
                overlay([bar]).margin(Sides {
                    top: FLOATING_PADDING,
                    right: edge,
                    bottom: FLOATING_PADDING,
                    left: edge,
                })
            }
            Look::Attached => {
                let flare = side.min(ATTACHED_RADIUS);
                let bar = if let Some(until) = apart {
                    let plate = edge::attached(style, Edge::Top, flare, height, empty());
                    let lanes = laid()
                        .margin(sides(ATTACHED_SIDES + flare))
                        .least(0.0, height)
                        .align(Align::Fill, Align::Start);
                    plated(plate, lanes, edge::foreground(style), until)
                } else {
                    let lanes = laid().margin(sides(ATTACHED_SIDES));
                    edge::attached(style, Edge::Top, flare, height, lanes)
                };
                aimed(bar, width + 2.0 * flare, 0.0).margin(Sides {
                    right: (edge - flare).max(0.0),
                    left: (edge - flare).max(0.0),
                    ..Sides::default()
                })
            }
        }
    }
    fn across(
        &self,
        style: &Style,
        look: Look,
        output: &Output,
        lanes: View<Message>,
        apart: Option<f32>,
    ) -> View<Message> {
        let tint = self
            .tints
            .get(&output.name)
            .filter(|_| look == Look::AppColor);
        match (look, tint) {
            (_, Some(&color)) => match apart {
                Some(until) => overlay([
                    empty().fill(color).recolors(Spring::SWIFT).driven_until(
                        Driver::ControlCenter,
                        until,
                        header::FADED,
                    ),
                    edge::plateless(lanes, Shade::of(color)),
                ]),
                None => edge::tinted(lanes, color),
            },
            (Look::Scheme, _) => match apart {
                Some(until) => {
                    let plate = edge::across(style, Edge::Top, empty());
                    plated(plate, lanes, edge::foreground(style), until).solid()
                }
                None => edge::across(style, Edge::Top, lanes).solid(),
            },
            (Look::Solid(color), _) => match apart {
                Some(until) => {
                    plated(empty().fill(color), lanes, edge::text_on(color), until).solid()
                }
                None => edge::solid(lanes, color).solid(),
            },
            _ => {
                let shade = self.shades.get(&output.name).copied().unwrap_or_default();
                edge::plateless(lanes, shade)
            }
        }
    }
}

fn plated(
    plate: View<Message>,
    part: View<Message>,
    foreground: Color,
    until: f32,
) -> View<Message> {
    overlay([
        plate.driven_until(Driver::ControlCenter, until, header::FADED),
        part.foreground(foreground),
    ])
}

fn sides(across: f32) -> Sides {
    Sides {
        top: 0.0,
        right: across,
        bottom: 0.0,
        left: across,
    }
}
