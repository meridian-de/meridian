//! The desktop's parts and controls in the session's style: what every
//! component makes its cards and buttons of, so that none paints its own.

use std::rc::Rc;

use meridian_canvas::{Color, Contrast, Point};
use meridian_motion::Spring;
use meridian_style::{Card, Scheme, Shadow, Style, Tier};

use crate::access::Role;
use crate::haptics::Feel;
use crate::paint;
use crate::view::{
    Align, BoxShadow, Glass, HEADING_FONT, Look, Paint, Phase, Segment, Sides, Touch, Trace, View,
    column, empty, icon, label, overlay, path, row, stack,
};

const RADIO: f32 = 20.0;
const RADIO_DOT: f32 = 6.0;
const RADIO_RING: f32 = 0.15;
const CHECK_RADIUS: f32 = 6.0;
const CHECK_TICK: f32 = 14.0;
const SWATCH_RING: Color = [1.0, 1.0, 1.0, 0.18];
const LEVEL: f32 = 6.0;
const LEVEL_TRACK: f32 = 0.15;
const BATTERY_BODY: (f32, f32) = (1.45, 0.72);
const BATTERY_WRITTEN_ACROSS: f32 = 2.0;
const BATTERY_NUB: (f32, f32) = (0.1, 0.3);
const BATTERY_INSET: f32 = 2.0;
const BATTERY_OUTLINE: f32 = 0.5;
const BATTERY_UNDER_WRITING: f32 = 0.45;
const BATTERY_FONT: &str = "Adwaita Sans Bold 8";
/// How tall a progress bar is, how wide at least, and how much of the
/// color drawn on it its track is.
const PROGRESS: f32 = 8.0;
const PROGRESS_LEAST: f32 = 150.0;
const PROGRESS_TRACK: f32 = 0.15;

/// A patch of `color`, ringed faintly so that it shows on a card of much
/// the same color. Its corners are its own.
pub fn swatch<M>(color: Color) -> View<M> {
    empty().fill(color).border(1.0, SWATCH_RING)
}

/// The symbolic icon `name`, `size` pixels across, fading into another
/// put in its place.
pub fn symbol<M>(name: &str, size: f32) -> View<M> {
    stack(name, [icon(name, size).key(name)]).crossfade(Spring::QUICK)
}

/// How full something is, `level` of `top`: a faint pill filled in the
/// color drawn on it, and in the destructive color past 1 where `top`
/// lets it go further. The fill glides to a level it changes to.
pub fn level<M>(level: f32, top: f32) -> View<M> {
    let share = |part: f32| part / top.max(f32::EPSILON);
    let round = LEVEL / 2.0;
    let louder = level > 1.0;
    let normal = empty()
        .share_across(share(level.min(1.0)))
        .radii(if louder {
            [round, 0.0, 0.0, round]
        } else {
            [round; 4]
        })
        .fill(Paint::Current(1.0))
        .animate(Spring::QUICK);
    let mut parts = Vec::new();
    if louder {
        parts.push(
            empty()
                .share_across(share(level))
                .radius(round)
                .fill(paint::DESTRUCTIVE)
                .animate(Spring::QUICK),
        );
    }
    parts.push(normal);
    overlay(parts)
        .least(0.0, LEVEL)
        .radius(round)
        .fill(Paint::Current(LEVEL_TRACK))
}

/// What a battery's icon shows of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Charge {
    /// How full it is, from 0 to 1.
    pub level: f32,
    /// Charging, which a bolt after it shows.
    pub charging: bool,
    pub tint: Tint,
    /// Its percentage written inside it.
    pub written: bool,
}

/// What colors a battery: green on its charger, amber saving power or
/// low, red nearly empty; otherwise the color around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tint {
    Plain,
    Plugged,
    Low,
    Critical,
}

impl Tint {
    /// The tint of a battery `percentage` full, on its charger or not and
    /// with Power Saver on or not, at the percentages it is `low` and
    /// `critical` at.
    pub fn of(percentage: f64, plugged: bool, saving: bool, low: f64, critical: f64) -> Self {
        if plugged {
            Self::Plugged
        } else if percentage <= critical {
            Self::Critical
        } else if saving || percentage <= low {
            Self::Low
        } else {
            Self::Plain
        }
    }
}

/// A battery lying on its side, `height` pixels tall at most: an outline
/// with a nub at its right end, filled from the left as far as it is
/// charged, in the color its tint gives it or that around it; its
/// percentage written in it when asked, the fill faint under it; and a bolt
/// after it while it charges.
pub fn battery<M>(charge: &Charge, height: f32) -> View<M> {
    let tinted = match charge.tint {
        Tint::Plain => None,
        Tint::Plugged => Some(paint::SUCCESS_TEXT),
        Tint::Low => Some(paint::WARNING_TEXT),
        Tint::Critical => Some(paint::ERROR_TEXT),
    };
    let tint = |view: View<M>| match tinted {
        Some(tint) => view.foreground(tint),
        None => view,
    };
    let across = if charge.written {
        BATTERY_WRITTEN_ACROSS
    } else {
        BATTERY_BODY.0
    } * height;
    let down = BATTERY_BODY.1 * height;
    let round = down / 4.0;
    let level = charge.level.clamp(0.0, 1.0);
    let fill = tint(
        empty()
            .share_across(level)
            .radius((round - BATTERY_INSET / 2.0).max(1.0))
            .fill(Paint::Current(if charge.written {
                BATTERY_UNDER_WRITING
            } else {
                1.0
            }))
            .animate(Spring::QUICK),
    );
    let mut inside = vec![overlay([fill]).margin(Sides::all(BATTERY_INSET))];
    if charge.written {
        inside.push(
            label(format!("{}", (level * 100.0).round()))
                .font(BATTERY_FONT)
                .align(Align::Center, Align::Center),
        );
    }
    let body = overlay(inside)
        .least(across, down)
        .radius(round)
        .border(1.0, Paint::Current(BATTERY_OUTLINE));
    let nub = empty()
        .least(BATTERY_NUB.0 * height, BATTERY_NUB.1 * height)
        .radii([0.0, round, round, 0.0])
        .fill(Paint::Current(BATTERY_OUTLINE))
        .align(Align::Start, Align::Center);
    let mut parts = vec![body.align(Align::Start, Align::Center), nub];
    if charge.charging {
        parts.push(tint(
            path(
                vec![
                    Segment::Move(0.62, 0.0),
                    Segment::Line(0.08, 0.58),
                    Segment::Line(0.46, 0.58),
                    Segment::Line(0.34, 1.0),
                    Segment::Line(0.92, 0.4),
                    Segment::Line(0.54, 0.4),
                    Segment::Close,
                ],
                Trace::Fill(Paint::Current(1.0)),
            )
            .least(down * 0.6, down)
            .align(Align::Start, Align::Center),
        ));
    }
    row(parts).spacing(1.0)
}

/// How far something has got, `fraction` of the way: a faint pill filled
/// in `fill`, as the accent's or a signal's background, up to there.
pub fn progress<M>(fill: impl Into<Paint>, fraction: f32) -> View<M> {
    let round = PROGRESS / 2.0;
    let fraction = fraction.clamp(0.0, 1.0);
    overlay([empty()
        .share_across(fraction)
        .radius(round)
        .fill(fill.into())])
    .least(PROGRESS_LEAST, PROGRESS)
    .radius(round)
    .fill(Paint::Current(PROGRESS_TRACK))
    .role(Role::ProgressIndicator)
    .measured(f64::from(fraction) * 100.0, (0.0, 100.0))
}

/// One choice among others: a faint ring, or, chosen, a disc in the
/// accent with a dot in it.
pub fn radio<M>(chosen: bool) -> View<M> {
    let disc = overlay([empty()
        .least(RADIO_DOT, RADIO_DOT)
        .radius(RADIO_DOT / 2.0)
        .fill(Paint::Current(1.0))
        .align(Align::Center, Align::Center)
        .opacity(if chosen { 1.0 } else { 0.0 })])
    .least(RADIO, RADIO)
    .align(Align::Center, Align::Center)
    .radius(RADIO / 2.0)
    .role(Role::RadioButton)
    .toggled(chosen);
    if chosen {
        disc.fill(paint::ACCENT).foreground(paint::ON_ACCENT)
    } else {
        disc.border(2.0, Paint::Current(RADIO_RING))
    }
}

/// One of a few that may each be chosen: a faint rounded square, or,
/// checked, one in the accent with a tick in it.
pub fn check<M>(checked: bool) -> View<M> {
    let tick = icon("object-select-symbolic", CHECK_TICK)
        .align(Align::Center, Align::Center)
        .opacity(if checked { 1.0 } else { 0.0 });
    let square = overlay([tick])
        .least(RADIO, RADIO)
        .align(Align::Center, Align::Center)
        .radius(CHECK_RADIUS)
        .role(Role::CheckBox)
        .toggled(checked);
    if checked {
        square.fill(paint::ACCENT).foreground(paint::ON_ACCENT)
    } else {
        square.border(2.0, Paint::Current(RADIO_RING))
    }
}

const TOOLTIP: f32 = 28.0;
const TOOLTIP_SIDES: f32 = 10.0;

pub(crate) fn tooltip<M>(text: &str) -> View<M> {
    overlay([label(text)
        .margin(Sides {
            top: 0.0,
            right: TOOLTIP_SIDES,
            bottom: 0.0,
            left: TOOLTIP_SIDES,
        })
        .align(Align::Fill, Align::Center)])
    .least(0.0, TOOLTIP)
    .radius(TOOLTIP / 2.0)
    .part(Tier::Menu)
}

const CARD_BUTTON: f32 = 46.0;

/// A button along the bottom of a card, its words bold on a pill filled
/// as a control, set into the card's glass when `on_glass`.
pub fn card_button<M>(text: impl Into<String>, on_glass: bool) -> View<M> {
    overlay([label(text).font(HEADING_FONT).ellipsize().margin(Sides {
        top: 5.0,
        right: 10.0,
        bottom: 5.0,
        left: 10.0,
    })])
    .least(0.0, CARD_BUTTON)
    .radius(CARD_BUTTON / 2.0)
    .control(on_glass)
}

const SLIDER: f32 = 34.0;
const SLIDER_SIDES: f32 = 12.0;
const TRACK: f32 = 4.0;
const KNOB_PAST: f32 = 8.0;
const HELD_KNOB: f32 = 1.3;
const LEVEL_LIGHT: Color = [1.0, 1.0, 1.0, 0.55];
const HOVERED_KNOB: Color = WHITE;
const WHITE: Color = [1.0, 1.0, 1.0, 1.0];

/// Where something is set along a slider, `value` from none to all of
/// it: a faint track filled in the accent up to a knob, which grows while
/// `held`. A finger or the pointer landing on it sets it where it lands,
/// and moving slides it, each time telling `slid` the value it is set to
/// and whether it is still held.
pub fn slider<M: 'static>(
    value: f32,
    held: bool,
    slid: impl Fn(f32, bool) -> M + 'static,
) -> View<M> {
    track_and_knob(value, Some(1.0), None, paint::KNOB, held, slid)
}

/// Where something is set between two ends, `value` from one to the
/// other, as [`slider`] is but with its track not filled and its middle
/// marked under it, as a balance between left and right is.
pub fn balance_slider<M: 'static>(
    value: f32,
    held: bool,
    slid: impl Fn(f32, bool) -> M + 'static,
) -> View<M> {
    let middle = empty()
        .least(1.0, MARK)
        .fill(Paint::Current(0.3))
        .align(Align::Center, Align::End);
    overlay([
        track_and_knob(value, None, None, paint::KNOB, held, slid),
        middle,
    ])
}

const MARK: f32 = 6.0;

/// A volume's slider, `value` from none to `top`: the track past 1 filled
/// in the destructive color, louder than normal, and lit over it up to
/// `level` of `top`, as loud as the sound heard is. The light glides to a
/// level it changes to. It tells `slid` values from none to `top`.
pub fn volume_slider<M: 'static>(
    value: f32,
    top: f32,
    level: f32,
    held: bool,
    slid: impl Fn(f32, bool) -> M + 'static,
) -> View<M> {
    let top = top.max(f32::EPSILON);
    track_and_knob(
        value / top,
        Some(1.0 / top),
        Some(level / top),
        paint::KNOB,
        held,
        move |share, held| slid(share * top, held),
    )
}

/// A slider as the Control Center's are, `value` from none to `top`: its
/// knob white in either style, and the track past 1 filled in the
/// destructive color, as a volume louder than normal is. It tells
/// `slid` values from none to `top`.
pub fn card_slider<M: 'static>(
    value: f32,
    top: f32,
    held: bool,
    slid: impl Fn(f32, bool) -> M + 'static,
) -> View<M> {
    let top = top.max(f32::EPSILON);
    track_and_knob(
        value / top,
        Some(1.0 / top),
        None,
        Paint::Color(WHITE),
        held,
        move |share, held| slid(share * top, held),
    )
}

fn track_and_knob<M: 'static>(
    value: f32,
    normal: Option<f32>,
    level: Option<f32>,
    knob: Paint,
    held: bool,
    slid: impl Fn(f32, bool) -> M + 'static,
) -> View<M> {
    let value = value.clamp(0.0, 1.0);
    let round = TRACK / 2.0;
    let mut filled = Vec::new();
    if let Some(normal) = normal {
        let louder = value > normal;
        if louder {
            filled.push(
                empty()
                    .share_across(value)
                    .align(Align::Start, Align::Fill)
                    .radius(round)
                    .fill(paint::DESTRUCTIVE),
            );
        }
        filled.push(
            empty()
                .share_across(value.min(normal))
                .align(Align::Start, Align::Fill)
                .radii(if louder {
                    [round, 0.0, 0.0, round]
                } else {
                    [round; 4]
                })
                .fill(paint::ACCENT),
        );
    }
    if let Some(level) = level {
        filled.push(
            empty()
                .share_across(level.clamp(0.0, 1.0))
                .align(Align::Start, Align::Fill)
                .radius(round)
                .fill(LEVEL_LIGHT)
                .animate(Spring::QUICK),
        );
    }
    let track = overlay(filled)
        .least(0.0, TRACK)
        .radius(round)
        .fill(Paint::Current(0.15))
        .hovered_fill(Paint::Current(0.2))
        .align(Align::Fill, Align::Center)
        .margin(Sides {
            left: SLIDER_SIDES,
            right: SLIDER_SIDES,
            ..Sides::default()
        });
    let knob = overlay([empty()
        .least(KNOB, KNOB)
        .radius(KNOB / 2.0)
        .fill(knob)
        .hovered_fill(HOVERED_KNOB)
        .box_shadow(BoxShadow {
            offset: Point { x: 0.0, y: 2.0 },
            blur: 4.0,
            spread: 0.0,
            color: [0.0, 0.0, 0.024, 0.2],
            inset: false,
        })])
    .radius(KNOB / 2.0)
    .styled(|look, style| {
        let ring = match style.scheme {
            Scheme::Light => 0.1,
            Scheme::Dark => 0.35,
        };
        look.box_shadow = Some(BoxShadow {
            offset: Point::default(),
            blur: 0.0,
            spread: 1.0,
            color: [0.0, 0.0, 0.024, ring],
            inset: false,
        });
    })
    .scale(if held { HELD_KNOB } else { 1.0 })
    .animate(Spring::QUICK);
    let rail = overlay([overlay([knob])
        .least(KNOB, KNOB)
        .align(Align::Along(value), Align::Center)])
    .least(0.0, SLIDER)
    .margin(Sides {
        left: SLIDER_SIDES - KNOB_PAST,
        right: SLIDER_SIDES - KNOB_PAST,
        ..Sides::default()
    });
    let slid = Rc::new(slid);
    let set = Rc::clone(&slid);
    let slider = overlay([track, rail])
        .on_touch(move |touch| {
            let held = matches!(touch.phase, Phase::Down | Phase::Moved);
            Some(slid(share_at(&touch), held))
        })
        .feels_touch(|touch| {
            let share = share_at(touch);
            (share <= 0.0 || share >= 1.0).then_some(Feel::Control)
        });
    adjusted(slider, value, move |share| set(share, false))
}

fn share_at(touch: &Touch) -> f32 {
    // The knob's middle goes from one end of the track to the other but
    // for its own width, less how far it reaches past them.
    let ends = SLIDER_SIDES + KNOB / 2.0 - KNOB_PAST;
    let along = (touch.width - 2.0 * ends).max(f32::EPSILON);
    ((touch.x - ends) / along).clamp(0.0, 1.0)
}

fn adjusted<M: 'static>(slider: View<M>, value: f32, set: impl Fn(f32) -> M + 'static) -> View<M> {
    slider.role(Role::Slider).focusable(true).adjustable(
        f64::from(value) * 100.0,
        (0.0, 100.0),
        5.0,
        move |percent| {
            #[expect(clippy::cast_possible_truncation, reason = "a share of a slider")]
            let share = (percent / 100.0) as f32;
            set(share)
        },
    )
}

const KNOB: f32 = 20.0;
const KNOB_INSET: f32 = 3.0;
const LIST_RADIUS: f32 = 12.0;

/// On or off: a knob at one end of its track, in the accent while on,
/// sliding to the other end on [`Spring::SWIFT`] as it flips.
pub fn switch<M>(on: bool) -> View<M> {
    let knob = empty()
        .least(KNOB, KNOB)
        .radius(KNOB / 2.0)
        .fill(paint::KNOB)
        .box_shadow(BoxShadow {
            offset: Point { x: 0.0, y: 2.0 },
            blur: 4.0,
            spread: 0.0,
            color: [0.0, 0.0, 0.024, 0.2],
            inset: false,
        })
        .margin(Sides::all(KNOB_INSET))
        .align(if on { Align::End } else { Align::Start }, Align::Center)
        .animate(Spring::SWIFT);
    let track = overlay([knob])
        .radius(KNOB / 2.0 + KNOB_INSET)
        .least(2.0 * (KNOB + KNOB_INSET), KNOB + 2.0 * KNOB_INSET)
        .align(Align::Center, Align::Center)
        .role(Role::Switch)
        .toggled(on);
    if on {
        track.fill(paint::ACCENT).foreground(paint::ON_ACCENT)
    } else {
        track
            .fill(Paint::Current(0.15))
            .hovered_fill(Paint::Current(0.2))
            .pressed_fill(Paint::Current(0.25))
    }
}

/// `rows` boxed together, a line between each, `radius` round, or as
/// round as most lists for none: set into the glass of the part they are
/// on when `on_glass` and the style has glass, else a card of their own.
pub fn boxed_list<M>(
    on_glass: bool,
    radius: Option<f32>,
    rows: impl IntoIterator<Item = View<M>>,
) -> View<M> {
    let radius = radius.unwrap_or(LIST_RADIUS);
    let rows: Vec<_> = rows.into_iter().collect();
    let bottom_row = rows.len().saturating_sub(1);
    let mut boxed = Vec::new();
    for (at, row) in rows.into_iter().enumerate() {
        if at > 0 {
            boxed.push(empty().least(0.0, 1.0).fill(paint::LIST_SEPARATOR));
        }
        // Each row's corners as the list's, for its focus ring.
        let top = if at == 0 { radius } else { 0.0 };
        let bottom = if at == bottom_row { radius } else { 0.0 };
        boxed.push(row.radii([top, top, bottom, bottom]));
    }
    column(boxed)
        .radius(radius)
        .clip()
        .styled(move |look, style| {
            if on_glass && style.glass {
                set_in(look, style, true, style.controls(true).fill);
            } else {
                look.fill = Some(style.list.background.into());
                look.foreground = Some(style.list.foreground.into());
                look.box_shadow = Some(cast(style.list.shadow));
            }
        })
}

fn cast(shadow: Shadow) -> BoxShadow {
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

fn contrast(style: &Style) -> Contrast {
    if style.glass(Tier::Card).dark_content {
        Contrast::Light
    } else {
        Contrast::Dark
    }
}

fn tier_glass(style: &Style, tier: Tier) -> Glass {
    Glass {
        frost: style.glass(tier).frost,
        contrast: contrast(style),
        opacity: 1.0,
    }
}

fn part(look: &mut Look, style: &Style, tier: Tier, plain: Card) {
    if style.glass {
        let glass = style.glass(tier);
        look.glass = Some(tier_glass(style, tier));
        look.fill = Some(glass.fill.into());
        look.foreground = Some(glass.foreground.into());
        look.border = Some((1.0, glass.rim.into()));
    } else if tier == Tier::Backdrop {
        look.fill = Some(style.backdrop.background.into());
        look.foreground = Some(style.card.foreground.into());
    } else {
        look.fill = Some(plain.background.into());
        look.foreground = Some(plain.foreground.into());
        look.border = Some((1.0, plain.rim.into()));
    }
    let depth = match tier {
        Tier::Bar => Some(style.shadows.bar),
        Tier::Card => Some(style.shadows.card),
        Tier::Dialog => Some(style.shadows.dialog),
        Tier::Menu => Some(style.shadows.menu),
        Tier::Backdrop => None,
    };
    if let Some(depth) = depth {
        look.box_shadow = Some(cast(depth));
    }
}

fn shaded(look: &mut Look, fill: Option<f32>, hover: f32, pressed: f32) {
    if let Some(fill) = fill {
        look.fill = Some(Paint::Current(fill).into());
    }
    look.hovered = Some(Paint::Current(hover).into());
    look.pressed = Some(Paint::Current(pressed).into());
}

fn inset(look: &mut Look, style: &Style) {
    if style.glass {
        look.border = Some((1.0, style.inset().rim.into()));
    }
}

fn set_in(look: &mut Look, style: &Style, on_glass: bool, fill: f32) {
    look.fill = Some(Paint::Current(fill).into());
    if on_glass {
        inset(look, style);
    }
}

fn control(look: &mut Look, style: &Style, on_glass: bool) {
    let shades = style.controls(on_glass && style.glass);
    shaded(look, None, shades.hover, shades.pressed);
    set_in(look, style, on_glass, shades.fill);
}

fn signal(look: &mut Look, fill: Color, on: Color) {
    look.fill = Some(fill.into());
    look.hovered = Some(fill.into());
    look.pressed = Some(fill.into());
    look.foreground = Some(on.into());
}

fn chosen(look: &mut Look, style: &Style, on_glass: bool) {
    let fill = if on_glass && style.glass {
        style.glass(Tier::Card).accent
    } else {
        style.accent.background
    };
    signal(look, fill, style.accent.foreground);
}

impl<M> View<M> {
    /// A part of the desktop of `tier`: glass, tinted and rimmed as the
    /// tier is, where the style has glass, and the plain card otherwise.
    /// Either casts the tier's shadow and sets the color what is on it is
    /// drawn in. Its corners are its own.
    #[must_use]
    pub fn part(self, tier: Tier) -> Self {
        self.styled(move |look, style| part(look, style, tier, style.card))
    }

    /// A dialog over everything: glass and shadowed as [`Tier::Dialog`]
    /// parts are, and in the dialog's colors where the style has no
    /// glass.
    #[must_use]
    pub fn dialog(self) -> Self {
        self.styled(|look, style| part(look, style, Tier::Dialog, style.dialog))
    }

    /// The glass of a part of `tier` under its fill, for one drawn in
    /// pieces of its own.
    #[must_use]
    pub fn tier_glass(self, tier: Tier) -> Self {
        self.styled(move |look, style| look.glass = Some(tier_glass(style, tier)))
    }

    /// Its glass, where it has any, as blurred as the glass of a part of
    /// `tier`: keys over home as blurred as the backdrop, for its icons
    /// and names not to read through them.
    #[must_use]
    pub fn frost_of(self, tier: Tier) -> Self {
        self.styled(move |look, style| {
            if let Some(glass) = &mut look.glass {
                glass.frost = style.glass(tier).frost;
            }
        })
    }

    /// A control filled in shades of the color drawn on it, at rest,
    /// under the pointer and pressed. One `on_glass`, set into a part's
    /// glass, is glass too, a little more blurred and rimmed, and filled
    /// lightly enough for it to show.
    #[must_use]
    pub fn control(self, on_glass: bool) -> Self {
        self.styled(move |look, style| control(look, style, on_glass))
    }

    /// A control pressed as its component says, for one whose presses a
    /// view around it reads, as a key of a keyboard: filled at rest or
    /// pressed, and never for the pointer over it.
    #[must_use]
    pub fn held_control(self, on_glass: bool, pressed: bool) -> Self {
        self.styled(move |look, style| {
            let shades = style.controls(on_glass && style.glass);
            let fill = if pressed { shades.pressed } else { shades.fill };
            set_in(look, style, on_glass, fill);
        })
    }

    /// Set into the glass of the part it is on, rimmed, where the style
    /// has glass.
    #[must_use]
    pub fn inset(self) -> Self {
        self.styled(inset)
    }

    /// A control with no fill at rest, filled only under the pointer and
    /// pressed.
    #[must_use]
    pub fn flat_control(self) -> Self {
        self.styled(|look, style| {
            let shades = style.controls(false);
            shaded(look, None, shades.hover, shades.pressed);
        })
    }

    /// A button of a bar: no fill at rest, filled under the pointer and
    /// pressed, and as pressed while the menu it opens is `open`. One
    /// `on_glass` is set into the bar's glass while it is filled.
    #[must_use]
    pub fn bar_control(self, on_glass: bool, open: bool) -> Self {
        self.styled(move |look, style| {
            let shades = style.controls(false);
            shaded(
                look,
                open.then_some(shades.pressed),
                shades.hover,
                shades.pressed,
            );
            look.ringless = true;
            if on_glass && style.glass {
                look.touched_only = !open;
                inset(look, style);
            }
        })
    }

    /// A control filled only under the pointer, pressed, or showing the
    /// focus, which it shows by its fill alone, as a menu's item; one
    /// `on_glass` is set into the part's glass only then.
    #[must_use]
    pub fn item_control(self, on_glass: bool) -> Self {
        self.styled(move |look, style| {
            let on_glass = on_glass && style.glass;
            let shades = style.controls(on_glass);
            shaded(look, None, shades.fill, shades.hover);
            look.focused = Some(Paint::Current(shades.fill).into());
            look.ringless = true;
            if on_glass {
                look.touched_only = true;
                inset(look, style);
            }
        })
    }

    /// One of icons laid out together, as the apps of a grid: filled only
    /// under the pointer, and in the pressed shade while `chosen`, set into
    /// the glass of what it is on only then. Being chosen is how it shows
    /// the focus, so it has no ring.
    #[must_use]
    pub fn icon_control(self, chosen: bool) -> Self {
        self.styled(move |look, style| {
            let shades = style.controls(style.glass);
            if chosen {
                look.fill = Some(Paint::Current(shades.pressed).into());
            } else {
                shaded(look, None, shades.fill, shades.fill);
            }
            look.ringless = true;
            look.touched_only = !chosen;
            inset(look, style);
        })
    }

    /// Selected or active control in the accent color; on glass it tints
    /// the backdrop so glass remains visible.
    #[must_use]
    pub fn chosen(self, on_glass: bool) -> Self {
        self.styled(move |look, style| chosen(look, style, on_glass))
    }

    /// A tile that is on, or a choice that is chosen, tinted over the glass
    /// it is on; without glass, a tile as it is off, what is on it telling.
    #[must_use]
    pub fn tile_on(self) -> Self {
        self.styled(|look, style| {
            if !style.glass {
                control(look, style, true);
                return;
            }
            let on = style.tile_on();
            inset(look, style);
            look.border = Some((1.0, on.rim.into()));
            look.fill = Some(on.fill.into());
            look.hovered = Some(on.hover.into());
            look.pressed = Some(on.pressed.into());
        })
    }

    /// What is on, lit whatever is behind it, set into the glass of the
    /// part it is on; without glass, plainly in the accent.
    #[must_use]
    pub fn lit(self) -> Self {
        self.styled(|look, style| {
            if !style.glass {
                chosen(look, style, false);
                return;
            }
            let (lit, on) = style.lit();
            inset(look, style);
            look.border = Some((1.0, lit.rim.into()));
            look.fill = Some(lit.fill.into());
            look.hovered = Some(lit.hover.into());
            look.pressed = Some(lit.pressed.into());
            look.foreground = Some(on.into());
        })
    }

    /// A row of a list on a card: filled under the pointer, and in the
    /// accent while `chosen`, set into the card's glass then. Being chosen
    /// is how it shows the focus, so it has no ring.
    #[must_use]
    pub fn list_item(self, chosen: bool) -> Self {
        self.styled(move |look, style| {
            if chosen {
                self::chosen(look, style, true);
                inset(look, style);
            } else {
                look.hovered = Some(Paint::Current(style.row_hover()).into());
            }
            look.ringless = true;
        })
    }

    /// A control that destroys what it is for, in the destructive red.
    #[must_use]
    pub fn destructive(self, on_glass: bool) -> Self {
        self.styled(move |look, style| {
            let fill = if on_glass && style.glass {
                style.glass(Tier::Card).destructive
            } else {
                style.destructive.background
            };
            signal(look, fill, style.destructive.foreground);
        })
    }
}

#[cfg(test)]
#[expect(clippy::float_cmp, reason = "colours are compared as they were given")]
mod tests {
    use meridian_canvas::{Edit, NodeData};
    use meridian_style::{Choices, Scheme, Style, Tier, alpha};

    use crate::{draw::drawn_edits, view::empty};

    fn style(glass: bool) -> Style {
        Style::new(Choices {
            scheme: Scheme::Dark,
            glass,
            ..Choices::default()
        })
    }

    fn nodes(edits: &[Edit]) -> Vec<&NodeData> {
        edits
            .iter()
            .filter_map(|edit| match edit {
                Edit::Node { node, .. } => Some(node),
                _ => None,
            })
            .collect()
    }

    fn rectangles(edits: &[Edit]) -> Vec<meridian_canvas::Rectangle> {
        nodes(edits)
            .into_iter()
            .filter_map(|node| match node {
                NodeData::Rectangle(rectangle) => Some(*rectangle),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_battery_is_filled_as_far_as_it_is_charged_in_the_colour_of_its_tint() {
        let style = style(false);
        let charge = |level, tint, written| super::Charge {
            level,
            charging: false,
            tint,
            written,
        };
        let height = 20.0;
        let inner = |across: f32| across * height - 2.0 * super::BATTERY_INSET;
        let edits = drawn_edits(
            super::battery::<()>(&charge(0.3, super::Tint::Critical, false), height)
                .styled_in(&style),
            100.0,
            height,
        );
        let fill = rectangles(&edits)
            .into_iter()
            .find(|rectangle| rectangle.color == style.error.color)
            .expect("a fill in red");
        let plain = inner(super::BATTERY_BODY.0);
        assert!((fill.rect.width - 0.3 * plain).abs() < 0.01, "{fill:?}");

        let edits = drawn_edits(
            super::battery::<()>(&charge(0.8, super::Tint::Plugged, true), height)
                .styled_in(&style),
            100.0,
            height,
        );
        let faint = meridian_style::alpha(style.success.color, super::BATTERY_UNDER_WRITING);
        let fill = rectangles(&edits)
            .into_iter()
            .find(|rectangle| rectangle.color == faint)
            .expect("a faint green fill under the percentage");
        let written = inner(super::BATTERY_WRITTEN_ACROSS);
        assert!((fill.rect.width - 0.8 * written).abs() < 0.01, "{fill:?}");
        assert!(
            nodes(&edits)
                .iter()
                .any(|node| matches!(node, NodeData::Text(_)))
        );
    }

    #[test]
    fn a_battery_on_its_charger_is_green_and_otherwise_red_nearly_empty_and_amber_low() {
        use super::Tint;
        assert_eq!(Tint::of(3.0, true, true, 20.0, 5.0), Tint::Plugged);
        assert_eq!(Tint::of(5.0, false, false, 20.0, 5.0), Tint::Critical);
        assert_eq!(Tint::of(4.0, false, true, 20.0, 5.0), Tint::Critical);
        assert_eq!(Tint::of(20.0, false, false, 20.0, 5.0), Tint::Low);
        assert_eq!(Tint::of(70.0, false, true, 20.0, 5.0), Tint::Low);
        assert_eq!(Tint::of(21.0, false, false, 20.0, 5.0), Tint::Plain);
    }

    #[test]
    fn a_paint_of_the_style_is_the_style_s_own_in_each_style() {
        let window = |scheme| {
            let style = Style::new(Choices {
                scheme,
                ..Choices::default()
            });
            let edits = drawn_edits(
                empty::<()>().fill(crate::paint::WINDOW).styled_in(&style),
                40.0,
                40.0,
            );
            (rectangles(&edits)[0].color, style.dialog.background)
        };
        for scheme in [Scheme::Light, Scheme::Dark] {
            let (drawn, styled) = window(scheme);
            assert_eq!(drawn, styled);
        }
        assert_ne!(window(Scheme::Light).0, window(Scheme::Dark).0);
    }

    #[test]
    fn a_paint_of_the_style_at_an_opacity_keeps_following_the_style() {
        let style = style(false);
        let edits = drawn_edits(
            empty::<()>()
                .fill(crate::paint::ACCENT.opacity(0.5))
                .styled_in(&style),
            40.0,
            40.0,
        );
        let accent = style.accent.background;
        assert_eq!(rectangles(&edits)[0].color, alpha(accent, 0.5));
    }

    #[test]
    fn a_view_made_in_the_style_is_made_in_the_surface_s() {
        let light = [1.0, 1.0, 0.0, 1.0];
        let dark = [0.0, 0.0, 1.0, 1.0];
        let drawn = |scheme| {
            let style = Style::new(Choices {
                scheme,
                ..Choices::default()
            });
            let view = crate::with_style(move |style: &Style| {
                empty::<()>().fill(match style.scheme {
                    Scheme::Light => light,
                    Scheme::Dark => dark,
                })
            });
            rectangles(&drawn_edits(view.styled_in(&style), 40.0, 40.0))[0].color
        };
        assert_eq!(drawn(Scheme::Light), light);
        assert_eq!(drawn(Scheme::Dark), dark);
    }

    #[test]
    fn what_is_said_of_a_part_after_it_wins_over_the_part_s_own() {
        let red = [1.0, 0.0, 0.0, 1.0];
        let edits = drawn_edits(
            empty::<()>()
                .part(Tier::Card)
                .fill(red)
                .styled_in(&style(false)),
            100.0,
            40.0,
        );
        let fill = rectangles(&edits)[0];
        assert_eq!(fill.color, red);
        assert!(fill.border.is_some(), "the card's rim is kept");
    }

    #[test]
    fn a_part_is_glass_while_the_style_has_it_and_a_card_otherwise() {
        let glassy = style(true);
        let edits = drawn_edits(
            empty::<()>().part(Tier::Bar).styled_in(&glassy),
            100.0,
            40.0,
        );
        let nodes = nodes(&edits);
        let glass = nodes.iter().find_map(|node| match node {
            NodeData::Glass(glass) => Some(glass),
            _ => None,
        });
        assert_eq!(glass.map(|glass| glass.frost), Some(3));
        let fill = nodes.iter().find_map(|node| match node {
            NodeData::Rectangle(rectangle) => Some(rectangle),
            _ => None,
        });
        let fill = fill.expect("a fill");
        assert_eq!(fill.color, glassy.glass(Tier::Bar).fill);
        assert!(nodes.iter().any(|node| matches!(node, NodeData::Shadow(_))));

        let plain = style(false);
        let edits = drawn_edits(empty::<()>().part(Tier::Bar).styled_in(&plain), 100.0, 40.0);
        let nodes = self::nodes(&edits);
        assert!(!nodes.iter().any(|node| matches!(node, NodeData::Glass(_))));
        let fill = nodes.iter().find_map(|node| match node {
            NodeData::Rectangle(rectangle) => Some(rectangle),
            _ => None,
        });
        let fill = fill.expect("a fill");
        assert_eq!(fill.color, plain.card.background);
        assert_eq!(fill.border.map(|border| border.color), Some(plain.card.rim));

        let edits = drawn_edits(empty::<()>().dialog().styled_in(&plain), 100.0, 40.0);
        let fill = self::nodes(&edits).into_iter().find_map(|node| match node {
            NodeData::Rectangle(rectangle) => Some(rectangle),
            _ => None,
        });
        assert_eq!(fill.map(|fill| fill.color), Some(plain.dialog.background));
    }

    #[test]
    fn a_control_is_shaded_in_what_is_drawn_on_it() {
        let edits = drawn_edits(
            empty::<()>()
                .foreground([1.0; 4])
                .control(true)
                .styled_in(&style(false)),
            100.0,
            40.0,
        );
        let fill = nodes(&edits).into_iter().find_map(|node| match node {
            NodeData::Rectangle(rectangle) => Some(rectangle.color),
            _ => None,
        });
        // Without glass, a control set into a part is filled as any other.
        assert_eq!(fill, Some([1.0, 1.0, 1.0, 0.1]));
    }

    #[test]
    fn an_icon_control_is_lit_only_while_chosen_or_under_the_pointer() {
        let drawn = |glass, chosen| {
            let edits = drawn_edits(
                empty::<()>()
                    .foreground([1.0; 4])
                    .icon_control(chosen)
                    .styled_in(&style(glass)),
                100.0,
                40.0,
            );
            let nodes = nodes(&edits);
            let fill = nodes.iter().find_map(|node| match node {
                NodeData::Rectangle(rectangle) => Some(rectangle.color),
                _ => None,
            });
            let rimmed = nodes.iter().any(
                |node| matches!(node, NodeData::Rectangle(rectangle) if rectangle.border.is_some()),
            );
            (fill, rimmed)
        };
        assert_eq!(drawn(false, false), (None, false));
        assert_eq!(drawn(false, true), (Some([1.0, 1.0, 1.0, 0.22]), false));
        assert!(!drawn(true, false).1, "set into the glass at rest");
        assert!(drawn(true, true).1, "chosen, not set into the glass");
    }

    #[test]
    fn a_held_control_is_filled_pressed_as_its_component_says() {
        let fill = |pressed| {
            let edits = drawn_edits(
                empty::<()>()
                    .foreground([1.0; 4])
                    .held_control(true, pressed)
                    .styled_in(&style(false)),
                100.0,
                40.0,
            );
            nodes(&edits).into_iter().find_map(|node| match node {
                NodeData::Rectangle(rectangle) => Some(rectangle.color),
                _ => None,
            })
        };
        assert_eq!(fill(false), Some([1.0, 1.0, 1.0, 0.1]));
        assert_eq!(fill(true), Some([1.0, 1.0, 1.0, 0.22]));
    }

    #[test]
    fn a_radio_chosen_is_an_accent_disc_with_a_dot_and_otherwise_a_faint_ring() {
        let dark = style(false);
        let rectangles = |chosen| {
            let edits = drawn_edits(super::radio::<()>(chosen).styled_in(&dark), 20.0, 20.0);
            nodes(&edits)
                .into_iter()
                .filter_map(|node| match node {
                    NodeData::Rectangle(rectangle) => Some(*rectangle),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let chosen = rectangles(true);
        assert_eq!(chosen[0].color, dark.accent.background);
        assert_eq!(chosen[0].radii, [10.0; 4]);
        assert_eq!(chosen[1].color, dark.accent.foreground);
        assert_eq!(chosen[1].rect.width, 6.0);
        let ring = rectangles(false)[0];
        let border = ring.border.expect("a ring");
        assert_eq!(border.width, 2.0);
        assert_eq!(border.color[3], 0.15);
    }

    #[test]
    fn a_level_fills_its_share_and_past_1_in_red() {
        let dark = style(false);
        let rectangles = |level, top| {
            let edits = drawn_edits(super::level::<()>(level, top).styled_in(&dark), 100.0, 6.0);
            nodes(&edits)
                .into_iter()
                .filter_map(|node| match node {
                    NodeData::Rectangle(rectangle) => Some(*rectangle),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let normal = rectangles(0.5, 1.0);
        assert_eq!(normal.len(), 2);
        assert_eq!(normal[0].color[3], 0.15);
        assert_eq!(normal[1].rect.width, 50.0);
        assert_eq!(normal[1].radii, [3.0; 4]);
        let louder = rectangles(1.5, 2.0);
        assert_eq!(louder[1].color, dark.destructive.background);
        assert_eq!(louder[1].rect.width, 75.0);
        assert_eq!(louder[2].rect.width, 50.0);
        assert_eq!(louder[2].radii, [3.0, 0.0, 0.0, 3.0]);
    }

    #[test]
    fn a_card_slider_fills_red_past_normal_and_has_a_white_knob() {
        let dark = style(false);
        let rectangles = |value| {
            let edits = drawn_edits(
                super::card_slider(value, 1.5, false, |_, _| ()).styled_in(&dark),
                124.0,
                34.0,
            );
            nodes(&edits)
                .into_iter()
                .filter_map(|node| match node {
                    NodeData::Rectangle(rectangle) => Some(*rectangle),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let louder = rectangles(1.2);
        let red = louder
            .iter()
            .find(|rectangle| rectangle.color == dark.destructive.background)
            .expect("a louder part");
        assert_eq!(red.rect.width, 80.0);
        let accent = louder
            .iter()
            .find(|rectangle| rectangle.color == dark.accent.background)
            .expect("a normal part");
        assert!((accent.rect.width - 100.0 / 1.5).abs() < 1e-3);
        assert!(louder.iter().any(|rectangle| rectangle.color == [1.0; 4]));
        let normal = rectangles(0.75);
        assert!(
            !normal
                .iter()
                .any(|rectangle| rectangle.color == dark.destructive.background)
        );
    }

    #[test]
    fn a_switch_on_is_in_the_accent_with_its_knob_at_the_far_end() {
        let dark = style(false);
        let drawn = |on| drawn_edits(super::switch::<()>(on).styled_in(&dark), 46.0, 26.0);
        let rectangles = |edits: &[Edit]| {
            nodes(edits)
                .into_iter()
                .filter_map(|node| match node {
                    NodeData::Rectangle(rectangle) => Some(*rectangle),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let knob_at = |edits: &[Edit]| {
            nodes(edits)
                .into_iter()
                .filter_map(|node| match node {
                    NodeData::Group(group) => Some(group.translation.x),
                    _ => None,
                })
                .fold(0.0, f32::max)
        };
        let on = drawn(true);
        assert_eq!(rectangles(&on)[0].color, dark.accent.background);
        assert_eq!(rectangles(&on)[1].color, dark.knob());
        assert_eq!(knob_at(&on), 23.0);
        let off = drawn(false);
        assert_eq!(rectangles(&off)[0].color[3], 0.15);
        assert_eq!(knob_at(&off), 3.0);
    }

    #[test]
    fn a_boxed_list_parts_its_rows_with_lines_and_rounds_only_its_ends() {
        let dark = style(false);
        let rows = (0..3).map(|_| empty::<()>().least(0.0, 50.0));
        let edits = drawn_edits(
            super::boxed_list(false, None, rows).styled_in(&dark),
            300.0,
            152.0,
        );
        let rectangles: Vec<_> = nodes(&edits)
            .into_iter()
            .filter_map(|node| match node {
                NodeData::Rectangle(rectangle) => Some(*rectangle),
                _ => None,
            })
            .collect();
        assert_eq!(rectangles[0].color, dark.list.background);
        let lines = rectangles
            .iter()
            .filter(|rectangle| rectangle.color == dark.list.separator)
            .count();
        assert_eq!(lines, 2);
        assert!(
            nodes(&edits)
                .iter()
                .any(|node| matches!(node, NodeData::Shadow(_)))
        );
        let node = crate::draw::drawn(
            super::boxed_list(
                false,
                Some(20.0),
                (0..3).map(|_| empty::<()>().least(0.0, 50.0)),
            )
            .styled_in(&dark),
            300.0,
            152.0,
        );
        let radii: Vec<_> = node
            .children
            .iter()
            .step_by(2)
            .map(|row| row.look.radii)
            .collect();
        assert_eq!(
            radii,
            [[20.0, 20.0, 0.0, 0.0], [0.0; 4], [0.0, 0.0, 20.0, 20.0]]
        );
    }
}
