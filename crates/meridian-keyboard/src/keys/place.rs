//! Where the plate goes and how large it is: along the bottom of the display
//! the keyboard is on, whole, its keys a block in the middle, split or
//! narrowed to one side, or floating where it was dragged; each as tall as
//! it was last resized to, for landscape and portrait apart. Resized, a
//! frame with handles goes round it: a finger dragging it along the bottom
//! makes the keys taller or shorter, and near a side of the centered ones
//! wider or narrower; floating, near an edge or a corner it makes them
//! larger or smaller there, and further in it moves them.

use meridian_toolkit::{
    Align, Anchor, Finger, Insets, KeyboardInteractivity, Layer, LayerOptions, Output, Paint,
    Phase, Touch, View, WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial, column, empty,
    overlay,
    style::{Style, Tier, alpha},
};

use super::{
    Keys, Message,
    look::CARD_RADIUS,
    toolbar::{TOOLBAR_BELOW, TOOLBAR_HEIGHT, TOOLBAR_WIDTH},
};
use crate::kept::{Floating, Mode, Orientation};

/// The namespace Meridian knows the keyboard's surface by.
pub const NAMESPACE: &str = "keyboard";
const PADDING: Insets = Insets {
    top: 4.0,
    right: 6.0,
    bottom: 8.0,
    left: 6.0,
};
/// Floating, the room round the plate for its shadow, and its handle.
const FLOATING_MARGIN: Insets = Insets {
    top: 12.0,
    right: 12.0,
    bottom: 20.0,
    left: 12.0,
};
const HANDLE: f32 = 20.0;
const FLOATING_WIDTH: i32 = 380;
const FLOATING_ROW: i32 = 44;
const FLOATING_ABOVE: i32 = 96;
const NARROWEST: i32 = TOOLBAR_WIDTH as i32;
const CENTRED_WIDTH: i32 = 720;
const ROW_LOWEST: i32 = 32;
const ROW_TALLEST: i32 = 72;
const HEIGHT_LEAST: f64 = 0.7;
const HEIGHT_MOST: f64 = 1.5;
/// The one-handed keys: this much of the display's width, at most this.
const ONE_HANDED: f64 = 0.78;
const ONE_HANDED_WIDEST: i32 = 480;
/// How far in from an edge of the frame a finger takes that edge, floating
/// or at the sides of the centered keys.
const EDGE_REACH: f32 = 48.0;
const BUILT_IN: [&str; 3] = ["eDP", "LVDS", "DSI"];

/// Where the keyboard's surface is on the display: from its left and its
/// bottom, and how tall.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Frame {
    left: i32,
    bottom: i32,
    height: i32,
}

#[derive(Debug, Clone, Copy, Default)]
struct Edges {
    left: bool,
    right: bool,
    top: bool,
    bottom: bool,
}

/// What a finger drags: the floating plate's handle, which moves it, or the
/// frame round it while it is resized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grip {
    Handle,
    Frame,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resize {
    Start,
    Reset,
    Done,
}

/// A handle being dragged: by which finger, which edges, how the plate was
/// as it started, and where on the display the finger started.
pub struct Dragging {
    finger: Finger,
    edges: Option<Edges>,
    floating: (i32, i32, i32, i32),
    height: f64,
    centred: i32,
    from: (f32, f32),
    touched: Option<Frame>,
}

impl Keys {
    pub(super) fn output(&self) -> Option<&Output> {
        self.outputs
            .iter()
            .find(|output| {
                BUILT_IN
                    .iter()
                    .any(|prefix| output.name.starts_with(prefix))
            })
            .or_else(|| self.outputs.first())
    }

    pub(super) fn take_up_kept(&mut self) {
        let Some(orientation) =
            (self.output()).map(|output| Orientation::of(output.width, output.height))
        else {
            return;
        };
        self.orientation = orientation;
        self.height = if self.login_screen {
            1.0
        } else {
            self.kept.height(orientation)
        };
        self.centred = self.kept.centred_width(orientation);
        self.one_handed_side = self.kept.side();
        self.floating = self.kept.floating(orientation);
        let mode = match self.kept.mode(orientation) {
            _ if self.login_screen => Mode::Docked,
            _ if self.pulled => Mode::Floating,
            mode => mode,
        };
        self.apply_mode(mode);
    }

    pub(super) fn set_mode(&mut self, mode: Mode) {
        self.pulled = false;
        self.kept.set_mode(self.orientation, mode);
        self.apply_mode(mode);
    }

    fn apply_mode(&mut self, mode: Mode) {
        if self.mode != mode {
            self.let_go_of_presses();
        }
        self.mode = mode;
        self.put_accents_away();
        self.show_page();
        if mode == Mode::Floating {
            self.move_floating(0, 0);
        }
    }

    pub(super) fn swap_sides(&mut self) {
        self.one_handed_side = self.one_handed_side.other();
        self.kept.set_side(self.one_handed_side);
    }

    fn row_height(&self, display: &Output) -> i32 {
        if self.mode == Mode::Floating {
            self.floating_now(display).3
        } else {
            (suited_row(display) * self.height).round() as i32
        }
    }

    pub(super) fn floating_now(&self, display: &Output) -> (i32, i32, i32, i32) {
        let floating = self.floating;
        let widest = (display.width - 2 * CARD_RADIUS as i32).max(NARROWEST);
        let width = floating
            .width
            .unwrap_or(FLOATING_WIDTH)
            .clamp(NARROWEST, widest);
        let row = floating
            .row
            .unwrap_or(FLOATING_ROW)
            .clamp(ROW_LOWEST, ROW_TALLEST);
        let left = floating
            .left
            .unwrap_or((display.width - floating_surface_width(width)) / 2);
        let bottom = floating.bottom.unwrap_or(FLOATING_ABOVE);
        (left, bottom, width, row)
    }

    pub(super) fn centred_now(&self, display: &Output) -> i32 {
        self.centred
            .unwrap_or(CENTRED_WIDTH)
            .clamp(NARROWEST, self.widest_centred(display))
    }

    fn widest_centred(&self, display: &Output) -> i32 {
        let sides = 2 * self.kept.docked_gap() + (PADDING.left + PADDING.right) as i32;
        (display.width - sides).max(NARROWEST)
    }

    fn move_floating(&mut self, dx: i32, dy: i32) {
        let Some(display) = self.output().cloned() else {
            return;
        };
        let (left, bottom, width, row) = self.floating_now(&display);
        let (shown_width, shown_height) = self.surface_size(&display);
        let handled = self
            .dragging
            .as_ref()
            .is_some_and(|dragging| dragging.edges.is_none());
        let left = if self.pulled && handled {
            left + dx
        } else {
            (left + dx).clamp(0, (display.width - shown_width).max(0))
        };
        let bottom = (bottom - dy).clamp(0, (display.height - shown_height).max(0));
        self.floating = Floating {
            left: Some(left),
            bottom: Some(bottom),
            width: Some(width),
            row: Some(row),
        };
    }

    fn surface_size(&self, display: &Output) -> (i32, i32) {
        let rows = self.extras.rows() as f32;
        let row = self.row_height(display) as f32;
        let mut height = PADDING.top + TOOLBAR_HEIGHT + TOOLBAR_BELOW + rows * row + PADDING.bottom;
        let width = if self.mode == Mode::Floating {
            height += HANDLE + FLOATING_MARGIN.top + FLOATING_MARGIN.bottom;
            floating_surface_width(self.floating_now(display).2) as f32
        } else {
            height += self.kept.docked_gap() as f32;
            display.width as f32
        };
        (width.ceil() as i32, height.ceil() as i32)
    }

    pub(super) fn frame(&self, display: &Output) -> Frame {
        let (left, bottom) = if self.mode == Mode::Floating {
            let (left, bottom, _, _) = self.floating_now(display);
            (left, bottom)
        } else {
            (0, 0)
        };
        Frame {
            left,
            bottom,
            height: self.surface_size(display).1,
        }
    }

    pub(super) fn layer_options(&self, display: &Output) -> LayerOptions {
        let (anchor, margins) = if self.mode == Mode::Floating {
            let (left, bottom, _, _) = self.floating_now(display);
            (Anchor::Left | Anchor::Bottom, [0, 0, bottom, left])
        } else {
            (Anchor::Left | Anchor::Right | Anchor::Bottom, [0; 4])
        };
        LayerOptions {
            layer: Layer::Overlay,
            anchor,
            margins,
            // Its own keys type through the seat.
            keyboard: KeyboardInteractivity::None,
            output: Some(display.name.clone()),
            namespace: NAMESPACE.to_owned(),
            ..LayerOptions::default()
        }
    }

    pub(super) fn plate(&self, style: &Style, display: &Output) -> View<Message> {
        let row = self.row_height(display) as f32;
        let floating = self.mode == Mode::Floating;
        let mut content = vec![self.toolbar_view(), self.body(style, display, row)];
        if floating {
            content.push(handle());
        }
        let mut content = column(content);
        if self.mode == Mode::Centred {
            content = content
                .min_size(self.centred_now(display) as f32, 0.0)
                .align(Align::Center, Align::Fill);
        }
        let plate = column![content.margin(PADDING)];
        if floating {
            return frosted(plate.into(), Tier::Card)
                .radius(CARD_RADIUS)
                .margin(FLOATING_MARGIN);
        }
        let gap = self.kept.docked_gap() as f32;
        let plate = frosted(plate.into(), Tier::Bar);
        if gap > 0.0 {
            plate.radius(CARD_RADIUS).margin(Insets {
                top: 0.0,
                right: gap,
                bottom: gap,
                left: gap,
            })
        } else {
            plate
        }
    }

    /// The frame round the keys while they are resized, and its handles:
    /// at its corners and sides floating, at its top edge and, centered, its
    /// sides otherwise. They only show where it is taken: a finger anywhere
    /// on it drags it.
    pub(super) fn frame_view(&self, style: &Style) -> View<Message> {
        let accent = style.accent.background;
        let floating = self.mode == Mode::Floating;
        let centred = self.mode == Mode::Centred;
        let ends = [Align::Start, Align::Center, Align::End];
        let mut grips = Vec::new();
        for across in ends {
            for down in ends {
                let size = match (across, down) {
                    (Align::Center, Align::Center) => continue,
                    (Align::Center, _) => (48.0, 6.0),
                    (_, Align::Center) => (6.0, 48.0),
                    _ => (14.0, 14.0),
                };
                // Only the top's along the bottom of the display, and the
                // sides' of the centered keys.
                let top = (across, down) == (Align::Center, Align::Start);
                let at_side = across != Align::Center && down == Align::Center;
                if !(floating || top || centred && at_side) {
                    continue;
                }
                grips.push(
                    empty()
                        .min_size(size.0, size.1)
                        .radius(99.0)
                        .background(accent)
                        .margin(Insets::all(6.0))
                        .align(across, down),
                );
            }
        }
        overlay(grips)
            .expand()
            .radius(12.0)
            .background(alpha(accent, 0.12))
            .border(2.0, accent)
            .on_touch(|touch| Some(Message::Grip(Grip::Frame, touch)))
            .into()
    }

    pub(super) fn grip(&mut self, grip: Grip, touch: Touch) {
        let Some(display) = self.output().cloned() else {
            return;
        };
        let mut at = (touch.x, touch.y);
        // A finger is told where it is on the frame, which stays in the
        // middle of the display as the centered keys widen: where it is on
        // the surface instead, or each step would widen them further.
        if self.mode == Mode::Centred {
            at.0 += (display.width as f32 - touch.width) / 2.0;
        }
        match touch.phase {
            Phase::Down => {
                if self.dragging.is_some() {
                    return;
                }
                self.let_go_of_presses();
                let edges = match grip {
                    Grip::Handle => None,
                    Grip::Frame => self.edges_at((touch.x, touch.y), (touch.width, touch.height)),
                };
                let drawn = self.drawn.get();
                self.dragging = Some(Dragging {
                    finger: touch.finger,
                    edges,
                    floating: self.floating_now(&display),
                    height: self.height,
                    centred: self.centred_now(&display),
                    from: on_display(&display, at, drawn),
                    touched: matches!(touch.finger, Finger::Touch(_)).then_some(drawn),
                });
            }
            Phase::Moved => {
                let Some(dragging) = self
                    .dragging
                    .as_ref()
                    .filter(|dragging| dragging.finger == touch.finger)
                else {
                    return;
                };
                let frame = dragging.touched.unwrap_or_else(|| self.drawn.get());
                let to = on_display(&display, at, frame);
                self.follow_drag(&display, to);
            }
            Phase::Up | Phase::Cancelled => {
                if self
                    .dragging
                    .as_ref()
                    .is_none_or(|dragging| dragging.finger != touch.finger)
                {
                    return;
                }
                let moved = self
                    .dragging
                    .take()
                    .is_some_and(|dragging| dragging.edges.is_none());
                // Resized, it is kept once done.
                if !moved || self.resizing {
                    return;
                }
                // Off a side by more than a third, pulled keys go down; less,
                // they come back wholly on the display where let go, as a
                // finger moving them up or down drifts aside too.
                let (left, _, _, _) = self.floating_now(&display);
                let width = self.surface_size(&display).0;
                let off = (-left).max(left + width - display.width);
                if off > width / 3 {
                    meridian_control::tell("on-screen-keyboard off");
                } else {
                    self.move_floating(0, 0);
                    self.kept.set_floating(self.orientation, self.floating);
                }
            }
        }
    }

    fn edges_at(&self, (x, y): (f32, f32), (width, height): (f32, f32)) -> Option<Edges> {
        let near = Edges {
            left: x < EDGE_REACH,
            right: x > width - EDGE_REACH,
            top: y < EDGE_REACH,
            bottom: y > height - EDGE_REACH,
        };
        match self.mode {
            Mode::Floating => (near.left || near.right || near.top || near.bottom).then_some(near),
            Mode::Centred if near.left || near.right => Some(Edges {
                bottom: false,
                ..near
            }),
            _ => Some(Edges {
                top: true,
                ..Edges::default()
            }),
        }
    }

    /// Moves or resizes the plate as far as the handle dragged has gone,
    /// to `to` on the display, since it was taken.
    fn follow_drag(&mut self, display: &Output, to: (f32, f32)) {
        let Some(dragging) = &self.dragging else {
            return;
        };
        let (edges, start, height, centred, from) = (
            dragging.edges,
            dragging.floating,
            dragging.height,
            dragging.centred,
            dragging.from,
        );
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let (left, bottom, width, row) = start;
        let rows = self.extras.rows();
        let Some(edges) = edges else {
            self.floating = Floating {
                left: Some(left + dx.round() as i32),
                bottom: Some(bottom - dy.round() as i32),
                width: Some(width),
                row: Some(row),
            };
            self.move_floating(0, 0);
            return;
        };
        if self.mode != Mode::Floating {
            if edges.top {
                let tall = suited_row(display) * height * f64::from(rows);
                let scale = height * (tall - f64::from(dy)) / tall;
                self.height = scale.clamp(HEIGHT_LEAST, HEIGHT_MOST);
            }
            // Kept in the middle, the keys grow at both sides as one is
            // dragged.
            let grown = 2 * dx.round() as i32;
            let widest = self.widest_centred(display);
            if edges.right {
                self.centred = Some((centred + grown).clamp(NARROWEST, widest));
            }
            if edges.left {
                self.centred = Some((centred - grown).clamp(NARROWEST, widest));
            }
            return;
        }
        self.resize_floating(
            display,
            edges,
            start,
            (dx.round() as i32, dy.round() as i32),
        );
    }

    fn resize_floating(
        &mut self,
        display: &Output,
        edges: Edges,
        (left, bottom, width, row): (i32, i32, i32, i32),
        (dx, dy): (i32, i32),
    ) {
        let rows = self.extras.rows();
        let extra_width = floating_extra_width();
        let widest = (display.width - extra_width).max(NARROWEST);
        let mut floating = (left, bottom, width, row);
        if edges.right {
            let max_right = widest.min((display.width - left - extra_width).max(NARROWEST));
            floating.2 = (width + dx).clamp(NARROWEST, max_right);
        }
        if edges.left {
            let max_left = widest.min((left + width).max(NARROWEST));
            floating.2 = (width - dx).clamp(NARROWEST, max_left);
            floating.0 = left + width - floating.2;
        }
        if edges.top {
            let max_top = ((display.height - bottom - floating_chrome_height()).max(0) / rows)
                .clamp(ROW_LOWEST, ROW_TALLEST);
            floating.3 = (row - dy / rows).clamp(ROW_LOWEST, max_top);
        }
        if edges.bottom {
            let max_bottom = (row + bottom.max(0) / rows).clamp(ROW_LOWEST, ROW_TALLEST);
            floating.3 = (row + dy / rows).clamp(ROW_LOWEST, max_bottom);
            floating.1 = bottom - (floating.3 - row) * rows;
        }
        self.floating = Floating {
            left: Some(floating.0),
            bottom: Some(floating.1),
            width: Some(floating.2),
            row: Some(floating.3),
        };
        self.move_floating(0, 0);
    }

    pub(super) fn resize(&mut self, step: Resize) {
        match step {
            Resize::Start => {
                self.let_go_of_presses();
                self.resizing = true;
            }
            Resize::Reset => {
                if self.mode == Mode::Floating {
                    self.floating = Floating {
                        width: None,
                        row: None,
                        ..self.floating
                    };
                    self.move_floating(0, 0);
                } else {
                    self.height = 1.0;
                    self.centred = None;
                }
            }
            Resize::Done => {
                if self.mode == Mode::Floating {
                    self.move_floating(0, 0);
                }
                // Kept while still resizing, or the first kept would set the
                // plate out again as the rest was.
                self.kept
                    .set_size(self.orientation, self.height, self.centred, self.floating);
                self.resizing = false;
            }
        }
    }
}

/// How wide the one-handed keys are on `display`.
pub fn one_handed_width(display: &Output) -> i32 {
    ((f64::from(display.width) * ONE_HANDED).round() as i32).min(ONE_HANDED_WIDEST)
}

fn suited_row(display: &Output) -> f64 {
    (f64::from(display.height) * 0.07).clamp(44.0, 72.0)
}

fn floating_extra_width() -> i32 {
    (PADDING.left + PADDING.right + FLOATING_MARGIN.left + FLOATING_MARGIN.right).ceil() as i32
}

fn floating_chrome_height() -> i32 {
    (PADDING.top
        + TOOLBAR_HEIGHT
        + TOOLBAR_BELOW
        + PADDING.bottom
        + HANDLE
        + FLOATING_MARGIN.top
        + FLOATING_MARGIN.bottom)
        .ceil() as i32
}

/// How wide a floating surface is round keys `keys` wide: the plate's
/// padding and the room round it for its shadow.
fn floating_surface_width(keys: i32) -> i32 {
    let keys = (keys as f32).max(TOOLBAR_WIDTH);
    (keys + PADDING.left + PADDING.right + FLOATING_MARGIN.left + FLOATING_MARGIN.right).ceil()
        as i32
}

fn on_display(display: &Output, at: (f32, f32), frame: Frame) -> (f32, f32) {
    (
        frame.left as f32 + at.0,
        (display.height - frame.bottom - frame.height) as f32 + at.1,
    )
}

fn frosted(plate: View<Message>, tier: Tier) -> View<Message> {
    plate.part(tier).frost_of(Tier::Backdrop)
}

fn handle() -> View<Message> {
    overlay![
        empty()
            .min_size(48.0, 5.0)
            .radius(3.0)
            .background(Paint::Foreground(0.3))
            .align(Align::Center, Align::Center)
    ]
    .min_size(0.0, HANDLE)
    .on_touch(|touch| Some(Message::Grip(Grip::Handle, touch)))
    .into()
}
