//! The desktop's parts and controls in the session's style: what every
//! component makes its cards and buttons of, so that none paints its own.

use meridian_text::Font;
use std::rc::Rc;

use meridian_canvas::{Color, Contrast, Point};
use meridian_motion::Spring;
use meridian_style::{Card, Scheme, Shadow, Style, Tier};

use crate::access::Role;
use crate::haptics::Haptic;
use crate::paint;
use crate::view::{
    Align, BoxShadow, Glass, Insets, Length, Look, Paint, Phase, Segment, Touch, Trace, View,
    WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial, WidgetMotion, empty, icon,
    label, overlay, path, row, stack,
};
use crate::{IntoView, Widget};

pub(crate) const RADIO: f32 = 20.0;
pub(crate) const RADIO_DOT: f32 = 6.0;
pub(crate) const RING: f32 = 1.5;
pub(crate) const RADIO_RING: f32 = 0.12;
pub(crate) const CHECK_TICK: f32 = 14.0;
const SWATCH_RING: Color = [1.0, 1.0, 1.0, 0.18];
pub(crate) const LEVEL: f32 = 6.0;
pub(crate) const LEVEL_TRACK: f32 = 0.15;
const BATTERY_BODY: (f32, f32) = (1.45, 0.72);
pub(crate) const BATTERY_WRITTEN_ACROSS: f32 = 2.0;
const BATTERY_NUB: (f32, f32) = (0.1, 0.3);
pub(crate) const BATTERY_INSET: f32 = 2.0;
pub(crate) const BATTERY_OUTLINE: f32 = 0.5;
pub(crate) const BATTERY_UNDER_WRITING: f32 = 0.45;
const BATTERY_FONT: Font = Font::HEADING.size(8.0);
/// How tall a progress bar is, how wide at least, and how much of the
/// color drawn on it its track is.
pub(crate) const PROGRESS: f32 = 8.0;
pub(crate) const PROGRESS_LEAST: f32 = 150.0;
pub(crate) const PROGRESS_TRACK: f32 = 0.15;

/// A patch of `color`, ringed faintly so that it shows on a card of much
/// the same color. Its corners are its own.
#[track_caller]
pub fn swatch<M>(color: Color) -> View<M> {
    empty().background(color).border(1.0, SWATCH_RING)
}

/// The symbolic icon `name`, `size` pixels across, fading into another
/// put in its place.
#[track_caller]
pub fn symbol<M>(name: &str, size: f32) -> View<M> {
    stack(name, [icon(name, size).key(name)])
        .crossfade(Spring::QUICK)
        .into()
}

/// How full something is, `level` of `top`: a faint pill filled in the
/// color drawn on it, and in the destructive color past 1 where `top`
/// lets it go further. The fill glides to a level it changes to.
#[track_caller]
pub fn level_bar<M>(level: f32, top: f32) -> View<M> {
    let share = |part: f32| part / top.max(f32::EPSILON);
    let round = LEVEL / 2.0;
    let louder = level > 1.0;
    let normal = empty()
        .width_fraction(share(level.min(1.0)))
        .radii(if louder {
            [round, 0.0, 0.0, round]
        } else {
            [round; 4]
        })
        .background(Paint::Foreground(1.0))
        .animate(Spring::QUICK);
    let mut parts = Vec::new();
    if louder {
        parts.push(
            empty()
                .width_fraction(share(level))
                .radius(round)
                .background(paint::DESTRUCTIVE)
                .animate(Spring::QUICK),
        );
    }
    parts.push(normal);
    overlay(parts)
        .min_size(0.0, LEVEL)
        .radius(round)
        .background(Paint::Foreground(LEVEL_TRACK))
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
#[track_caller]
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
            .width_fraction(level)
            .radius((round - BATTERY_INSET / 2.0).max(1.0))
            .background(Paint::Foreground(if charge.written {
                BATTERY_UNDER_WRITING
            } else {
                1.0
            }))
            .animate(Spring::QUICK),
    );
    let mut inside = vec![crate::overlay![fill].margin(Insets::all(BATTERY_INSET))];
    if charge.written {
        inside.push(
            label(format!("{}", (level * 100.0).round()))
                .font(BATTERY_FONT)
                .align(Align::Center, Align::Center)
                .into(),
        );
    }
    let body = overlay(inside)
        .min_size(across, down)
        .radius(round)
        .border(1.0, Paint::Foreground(BATTERY_OUTLINE));
    let nub = empty()
        .min_size(BATTERY_NUB.0 * height, BATTERY_NUB.1 * height)
        .radii([0.0, round, round, 0.0])
        .background(Paint::Foreground(BATTERY_OUTLINE))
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
                Trace::Fill(Paint::Foreground(1.0)),
            )
            .min_size(down * 0.6, down)
            .align(Align::Start, Align::Center),
        ));
    }
    row(parts).spacing(1.0).into()
}

/// How far something has got, `fraction` of the way: a faint pill filled
/// in `fill`, as the accent's or a signal's background, up to there.
#[track_caller]
pub fn progress<M>(fill: impl Into<Paint>, fraction: f32) -> View<M> {
    let round = PROGRESS / 2.0;
    let fraction = fraction.clamp(0.0, 1.0);
    crate::overlay![
        empty()
            .width_fraction(fraction)
            .radius(round)
            .background(fill.into())
    ]
    .min_size(PROGRESS_LEAST, PROGRESS)
    .radius(round)
    .background(Paint::Foreground(PROGRESS_TRACK))
    .role(Role::ProgressIndicator)
    .accessible_progress(f64::from(fraction) * 100.0, (0.0, 100.0))
}

/// One choice among others: a faint ring, or, chosen, a disc in the
/// accent with a dot in it.
#[track_caller]
pub fn radio<M>(chosen: bool) -> View<M> {
    let disc = crate::overlay![
        empty()
            .min_size(RADIO_DOT, RADIO_DOT)
            .radius(RADIO_DOT / 2.0)
            .background(Paint::Foreground(1.0))
            .align(Align::Center, Align::Center)
            .opacity(if chosen { 1.0 } else { 0.0 })
    ]
    .min_size(RADIO, RADIO)
    .align(Align::Center, Align::Center)
    .radius(RADIO / 2.0)
    .role(Role::RadioButton)
    .toggled(chosen);
    if chosen {
        disc.background(paint::ACCENT).foreground(paint::ON_ACCENT)
    } else {
        disc.border(RING, Paint::Foreground(RADIO_RING))
    }
}

/// One of a few that may each be chosen: a faint ring, or, checked, a
/// disc in the accent with a tick in it.
#[track_caller]
pub fn check<M>(checked: bool) -> View<M> {
    let tick = icon("object-select-symbolic", CHECK_TICK)
        .align(Align::Center, Align::Center)
        .opacity(if checked { 1.0 } else { 0.0 });
    let disc = crate::overlay![tick]
        .min_size(RADIO, RADIO)
        .align(Align::Center, Align::Center)
        .radius(RADIO / 2.0)
        .role(Role::CheckBox)
        .toggled(checked);
    if checked {
        disc.background(paint::ACCENT).foreground(paint::ON_ACCENT)
    } else {
        disc.border(RING, Paint::Foreground(RADIO_RING))
    }
}

pub(crate) const TOOLTIP: f32 = 28.0;
pub(crate) const TOOLTIP_SIDES: f32 = 10.0;

#[track_caller]
pub(crate) fn tooltip<M>(text: &str) -> View<M> {
    crate::overlay![
        label(text)
            .margin(Insets {
                top: 0.0,
                right: TOOLTIP_SIDES,
                bottom: 0.0,
                left: TOOLTIP_SIDES,
            })
            .align(Align::Fill, Align::Center)
    ]
    .min_size(0.0, TOOLTIP)
    .radius(TOOLTIP / 2.0)
    .part(Tier::Menu)
}

pub(crate) const SLIDER: f32 = 34.0;
pub(crate) const SLIDER_SIDES: f32 = 12.0;
pub(crate) const TRACK: f32 = 4.0;
pub(crate) const KNOB_PAST: f32 = 8.0;
pub(crate) const HELD_KNOB: f32 = 1.3;
const LEVEL_LIGHT: Color = [1.0, 1.0, 1.0, 0.55];
const HOVERED_KNOB: Color = WHITE;
const WHITE: Color = [1.0, 1.0, 1.0, 1.0];

/// Where something is set along a slider, `value` from none to all of
/// it: a faint track filled in the accent up to a knob, which grows while
/// it is held. A finger or the pointer landing on it sets it where it lands,
/// and moving slides it, each time telling `slid` the value it is set to
/// and whether it is still held.
#[track_caller]
pub fn slider<M: 'static>(value: f32, slid: impl Fn(f32, bool) -> M + 'static) -> View<M> {
    track_and_knob(value, Some(1.0), None, None, paint::KNOB, slid)
}

/// Where something is set between two ends, `value` from one to the
/// other, as [`slider`] is but with its track not filled and its middle
/// marked under it, as a balance between left and right is. Slid near its
/// middle, it rests there.
#[track_caller]
pub fn balance_slider<M: 'static>(value: f32, slid: impl Fn(f32, bool) -> M + 'static) -> View<M> {
    let middle = empty()
        .min_size(1.0, MARK)
        .background(Paint::Foreground(0.3))
        .align(Align::Center, Align::End);
    crate::overlay![
        track_and_knob(value, None, None, Some(0.5), paint::KNOB, slid),
        middle,
    ]
}

pub(crate) const MARK: f32 = 6.0;

/// A volume's slider, `value` from none to `top`: the track past 1 filled
/// in the destructive color, louder than normal, and lit over it up to
/// `level` of `top`, as loud as the sound heard is. The light glides to a
/// level it changes to. It tells `slid` values from none to `top`.
#[track_caller]
pub fn volume_slider<M: 'static>(
    value: f32,
    top: f32,
    level: f32,
    slid: impl Fn(f32, bool) -> M + 'static,
) -> View<M> {
    let top = top.max(f32::EPSILON);
    track_and_knob(
        value / top,
        Some(1.0 / top),
        Some(level / top),
        None,
        paint::KNOB,
        move |share, held| slid(share * top, held),
    )
}

/// A slider as the Control Center's are, `value` from none to `top`: its
/// knob white in either style, and the track past 1 filled in the
/// destructive color, as a volume louder than normal is. It tells
/// `slid` values from none to `top`.
#[track_caller]
pub fn card_slider<M: 'static>(
    value: f32,
    top: f32,
    slid: impl Fn(f32, bool) -> M + 'static,
) -> View<M> {
    let top = top.max(f32::EPSILON);
    track_and_knob(
        value / top,
        Some(1.0 / top),
        None,
        None,
        Paint::Color(WHITE),
        move |share, held| slid(share * top, held),
    )
}

#[track_caller]
fn track_and_knob<M: 'static>(
    value: f32,
    normal: Option<f32>,
    level: Option<f32>,
    parks: Option<f32>,
    knob: Paint,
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
                    .width_fraction(value)
                    .align(Align::Start, Align::Fill)
                    .radius(round)
                    .background(paint::DESTRUCTIVE),
            );
        }
        filled.push(
            empty()
                .width_fraction(value.min(normal))
                .align(Align::Start, Align::Fill)
                .radii(if louder {
                    [round, 0.0, 0.0, round]
                } else {
                    [round; 4]
                })
                .background(paint::ACCENT),
        );
    }
    if let Some(level) = level {
        filled.push(
            empty()
                .width_fraction(level.clamp(0.0, 1.0))
                .align(Align::Start, Align::Fill)
                .radius(round)
                .background(LEVEL_LIGHT)
                .animate(Spring::QUICK),
        );
    }
    let track = overlay(filled)
        .min_size(0.0, TRACK)
        .radius(round)
        .background(Paint::Foreground(0.15))
        .hover_background(Paint::Foreground(0.2))
        .align(Align::Fill, Align::Center)
        .margin(Insets {
            left: SLIDER_SIDES,
            right: SLIDER_SIDES,
            ..Insets::default()
        });
    let knob = crate::overlay![
        empty()
            .min_size(KNOB, KNOB)
            .radius(KNOB / 2.0)
            .background(knob)
            .hover_background(HOVERED_KNOB)
            .box_shadow(BoxShadow {
                offset: Point { x: 0.0, y: 2.0 },
                blur: 4.0,
                spread: 0.0,
                color: [0.0, 0.0, 0.024, 0.2],
                inset: false,
            })
    ]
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
    .animate(Spring::QUICK)
    .held_scale(HELD_KNOB);
    let rail = crate::overlay![
        crate::overlay![knob]
            .min_size(KNOB, KNOB)
            .align(Align::Fraction(value), Align::Center)
    ]
    .min_size(0.0, SLIDER)
    .margin(Insets {
        left: SLIDER_SIDES - KNOB_PAST,
        right: SLIDER_SIDES - KNOB_PAST,
        ..Insets::default()
    });
    let slid = Rc::new(slid);
    let set = Rc::clone(&slid);
    let slider = crate::overlay![track, rail]
        .on_touch(move |touch| {
            let held = matches!(touch.phase, Phase::Down | Phase::Moved);
            Some(slid(share_at(&touch, parks), held))
        })
        .touch_haptic(move |touch| {
            let share = share_at(touch, parks);
            (share <= 0.0 || share >= 1.0 || Some(share) == parks).then_some(Haptic::Control)
        });
    adjusted(slider, value, move |share| set(share, false))
}

fn share_at(touch: &Touch, parks: Option<f32>) -> f32 {
    // The knob's middle goes from one end of the track to the other but
    // for its own width, less how far it reaches past them.
    let ends = SLIDER_SIDES + KNOB / 2.0 - KNOB_PAST;
    let along = (touch.width - 2.0 * ends).max(f32::EPSILON);
    let share = ((touch.x - ends) / along).clamp(0.0, 1.0);
    match parks {
        Some(park) if ((share - park) * along).abs() <= PARK => park,
        _ => share,
    }
}

pub(crate) const PARK: f32 = 8.0;

#[track_caller]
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

pub(crate) const KNOB: f32 = 20.0;
pub(crate) const KNOB_INSET: f32 = 3.0;
pub(crate) const LIST_RADIUS: f32 = 12.0;

/// On or off: a knob at one end of its track, in the accent while on,
/// sliding to the other end on [`Spring::SWIFT`] as it flips.
#[track_caller]
pub fn switch<M>(on: bool) -> View<M> {
    let knob = empty()
        .min_size(KNOB, KNOB)
        .radius(KNOB / 2.0)
        .background(paint::KNOB)
        .box_shadow(BoxShadow {
            offset: Point { x: 0.0, y: 1.0 },
            blur: 6.0,
            spread: 0.0,
            color: [0.0, 0.0, 0.024, 0.35],
            inset: false,
        })
        .margin(Insets::all(KNOB_INSET))
        .align(if on { Align::End } else { Align::Start }, Align::Center)
        .animate(Spring::SWIFT);
    let track = crate::overlay![knob]
        .radius(KNOB / 2.0 + KNOB_INSET)
        .min_size(2.0 * (KNOB + KNOB_INSET), KNOB + 2.0 * KNOB_INSET)
        .align(Align::Center, Align::Center)
        .role(Role::Switch)
        .toggled(on);
    if on {
        track.background(paint::ACCENT).foreground(paint::ON_ACCENT)
    } else {
        track
            .background(Paint::Foreground(0.15))
            .hover_background(Paint::Foreground(0.2))
            .pressed_background(Paint::Foreground(0.25))
    }
}

/// Rows on one card, from [`card_list`], a line between each: a card of
/// their own, or set into the glass of the part they are on.
#[must_use]
pub struct CardList<M> {
    column: View<M>,
    rows: Vec<View<M>>,
    on_glass: bool,
    radius: f32,
}

/// `rows` on one card, a line between each, as round as lists are.
#[track_caller]
pub fn card_list<M>(rows: impl IntoIterator<Item = impl IntoView<M>>) -> CardList<M> {
    CardList {
        column: crate::column(Vec::<View<M>>::new()).into(),
        rows: rows.into_iter().map(Into::into).collect(),
        on_glass: false,
        radius: LIST_RADIUS,
    }
}

impl<M> CardList<M> {
    /// Set into the glass of the part it is on, when the style has glass,
    /// rather than on a card of its own.
    pub fn on_glass(mut self) -> Self {
        self.on_glass = true;
        self
    }

    /// How round its corners are, and the outer corners of its first and
    /// last rows, for their focus rings.
    pub fn radius(mut self, radius: impl Into<Length>) -> Self {
        self.radius = radius.into().0;
        self
    }
}

impl<M> From<CardList<M>> for View<M> {
    fn from(card_list: CardList<M>) -> Self {
        let CardList {
            mut column,
            rows,
            on_glass,
            radius,
        } = card_list;
        let bottom_row = rows.len().saturating_sub(1);
        let mut lined = Vec::new();
        for (at, row) in rows.into_iter().enumerate() {
            if at > 0 {
                lined.push(empty().min_size(0.0, 1.0).background(paint::LIST_SEPARATOR));
            }
            // Each row's corners as the list's, for its focus ring.
            let top = if at == 0 { radius } else { 0.0 };
            let bottom = if at == bottom_row { radius } else { 0.0 };
            lined.push(row.radii([top, top, bottom, bottom]));
        }
        column.kind = View::from(crate::column(lined)).kind;
        column.radius(radius).clip().styled(move |look, style| {
            if on_glass && style.glass {
                set_in(look, style, true, style.controls(true).fill);
            } else {
                look.fill = Some(style.list.background.into());
                look.foreground = Some(style.list.foreground.into());
                look.box_shadow = Some(cast(style.list.shadow));
            }
        })
    }
}

impl<M> IntoView<M> for CardList<M> {}

impl<M> Widget for CardList<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            column: change(self.column),
            ..self
        }
    }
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

pub(crate) fn tier_glass(style: &Style, tier: Tier) -> Glass {
    Glass {
        frost: style.glass(tier).frost,
        contrast: contrast(style),
        opacity: 1.0,
        fade: 0.0,
    }
}

pub(crate) fn part(look: &mut Look, style: &Style, tier: Tier, plain: Card) {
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

pub(crate) fn shaded(look: &mut Look, fill: Option<f32>, hover: f32, pressed: f32) {
    if let Some(fill) = fill {
        look.fill = Some(Paint::Foreground(fill).into());
    }
    look.hovered = Some(Paint::Foreground(hover).into());
    look.pressed = Some(Paint::Foreground(pressed).into());
}

pub(crate) fn inset(look: &mut Look, style: &Style) {
    if style.glass {
        look.border = Some((1.0, style.inset().rim.into()));
    }
}

pub(crate) fn set_in(look: &mut Look, style: &Style, on_glass: bool, fill: f32) {
    look.fill = Some(Paint::Foreground(fill).into());
    if on_glass {
        inset(look, style);
    }
}

pub(crate) fn control(look: &mut Look, style: &Style, on_glass: bool) {
    let shades = style.controls(on_glass && style.glass);
    shaded(look, None, shades.hover, shades.pressed);
    set_in(look, style, on_glass, shades.fill);
}

pub(crate) fn signal(look: &mut Look, fill: Color, on: Color) {
    look.fill = Some(fill.into());
    look.hovered = Some(mixed(fill, on, SIGNAL_HOVER).into());
    look.pressed = Some(mixed(fill, [0.0, 0.0, 0.0, 1.0], SIGNAL_PRESSED).into());
    look.foreground = Some(on.into());
}

pub(crate) const SIGNAL_HOVER: f32 = 0.1;
pub(crate) const SIGNAL_PRESSED: f32 = 0.15;

fn mixed(color: Color, toward: Color, share: f32) -> Color {
    let [red, green, blue, alpha] = color;
    let mix = |from: f32, to: f32| from + (to - from) * share;
    [
        mix(red, toward[0]),
        mix(green, toward[1]),
        mix(blue, toward[2]),
        alpha,
    ]
}

pub(crate) fn flat(look: &mut Look, style: &Style) {
    let shades = style.controls(false);
    shaded(look, None, shades.hover, shades.pressed);
}

pub(crate) fn destructive(look: &mut Look, style: &Style, on_glass: bool) {
    let fill = if on_glass && style.glass {
        style.glass(Tier::Card).destructive
    } else {
        style.destructive.background
    };
    signal(look, fill, style.destructive.foreground);
}

pub(crate) fn chosen(look: &mut Look, style: &Style, on_glass: bool) {
    let fill = if on_glass && style.glass {
        style.glass(Tier::Card).accent
    } else {
        style.accent.background
    };
    signal(look, fill, style.accent.foreground);
}

#[cfg(test)]
#[expect(clippy::float_cmp, reason = "colours are compared as they were given")]
mod tests {
    use meridian_canvas::{Edit, NodeData};
    use meridian_style::{Choices, Scheme, Style, Tier, alpha};

    use crate::{
        WidgetLayout, WidgetLook, WidgetMaterial,
        draw::drawn_edits,
        view::{View, empty},
    };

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
    fn a_balance_slid_near_its_middle_rests_there() {
        let at = |x: f32| {
            super::share_at(
                &crate::view::Touch {
                    finger: crate::view::Finger::Pointer,
                    phase: crate::view::Phase::Moved,
                    x,
                    y: 10.0,
                    width: 220.0,
                    height: 20.0,
                },
                Some(0.5),
            )
        };
        assert_eq!(at(110.0 + super::PARK - 1.0), 0.5, "near the middle");
        assert_eq!(at(110.0 - super::PARK + 1.0), 0.5);
        assert!(at(110.0 + super::PARK + 2.0) > 0.5, "slid on past it");
        assert!(at(110.0 - super::PARK - 2.0) < 0.5);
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
                empty::<()>()
                    .background(crate::paint::WINDOW)
                    .styled_in(&style),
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
                .background(crate::paint::ACCENT.opacity(0.5))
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
                empty::<()>().background(match style.scheme {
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
                .background(red)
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
        assert_eq!(fill.color, plain.overlay.background);
        assert_eq!(fill.border.map(|border| border.color), Some(plain.overlay.rim));

        let edits = drawn_edits(empty::<()>().dialog().styled_in(&plain), 100.0, 40.0);
        let fill = self::nodes(&edits).into_iter().find_map(|node| match node {
            NodeData::Rectangle(rectangle) => Some(rectangle),
            _ => None,
        });
        assert_eq!(fill.map(|fill| fill.color), Some(plain.overlay.background));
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
        let shades = style(false).controls(false);
        assert_eq!(fill, Some([1.0, 1.0, 1.0, shades.fill]));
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
        let pressed = style(false).controls(false).pressed;
        assert_eq!(drawn(false, true), (Some([1.0, 1.0, 1.0, pressed]), false));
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
        let shades = style(false).controls(false);
        assert_eq!(fill(false), Some([1.0, 1.0, 1.0, shades.fill]));
        assert_eq!(fill(true), Some([1.0, 1.0, 1.0, shades.pressed]));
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
        assert_eq!(border.width, 1.5);
        assert_eq!(border.color[3], 0.12);
    }

    #[test]
    fn a_check_box_is_as_round_as_a_radio_and_a_faint_ring_unchecked() {
        let dark = style(false);
        let first = |checked| {
            let edits = drawn_edits(super::check::<()>(checked).styled_in(&dark), 20.0, 20.0);
            rectangles(&edits)[0]
        };
        assert_eq!(first(true).radii, [10.0; 4]);
        assert_eq!(first(true).color, dark.accent.background);
        let ring = first(false);
        assert_eq!(ring.radii, [10.0; 4]);
        assert_eq!(ring.border.expect("a ring").width, 1.5);
    }

    #[test]
    fn a_level_fills_its_share_and_past_1_in_red() {
        let dark = style(false);
        let rectangles = |level, top| {
            let edits = drawn_edits(
                super::level_bar::<()>(level, top).styled_in(&dark),
                100.0,
                6.0,
            );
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
                super::card_slider(value, 1.5, |_, _| ()).styled_in(&dark),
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
    fn a_card_list_parts_its_rows_with_lines_and_rounds_only_its_ends() {
        let dark = style(false);
        let rows = (0..3).map(|_| empty::<()>().min_size(0.0, 50.0));
        let edits = drawn_edits(
            View::from(super::card_list(rows)).styled_in(&dark),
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
            View::from(
                super::card_list((0..3).map(|_| empty::<()>().min_size(0.0, 50.0))).radius(20.0),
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
