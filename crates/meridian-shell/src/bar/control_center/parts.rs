//! What the Control Center's card is made of: round buttons, and pages
//! with a way back and a list of choices.

use meridian_locale::tr;
use meridian_toolkit::{
    Align, Axis, Font, Insets, Spring, View, Weight, WidgetAccess, WidgetInput, WidgetLayout,
    WidgetLook, WidgetMotion, column, icon, label, overlay, row, scroll, style::Style,
    surface::WidgetMaterial,
};

const CIRCLE: f32 = 34.0;
const CIRCLE_SYMBOL: f32 = 16.0;
pub(super) const TOP_BUTTON: f32 = 34.0;
pub(super) const TOP_SYMBOL: f32 = 18.0;
pub(super) const SYMBOL: f32 = 16.0;
pub(super) const PAGE_TITLE_FONT: Font = Font::BODY.weight(Weight::SEMI_BOLD).size(12.0);
const PAGE_SPACING: f32 = 7.0;
const HEADING_SPACING: f32 = 10.0;
/// The most a page's list grows to before it scrolls.
const LIST_HEIGHT: f32 = 364.0;
const HEADING: f32 = 23.0;
const HEADING_PADDING: Insets = Insets {
    top: 9.0,
    right: 10.0,
    bottom: 2.0,
    left: 10.0,
};
const HEADING_FONT: Font = Font::HEADING.size(10.0);
const HEADING_OPACITY: f32 = 0.6;
const CHOICE: f32 = 38.0;
const CHOICE_SIDES: f32 = 16.0;
const CHOICE_SPACING: f32 = 9.0;
const CHOICE_FONT: Font = Font::BODY.weight(Weight::SEMI_BOLD);
const CHOICES_SPACING: f32 = 4.0;
const CHOSEN: Spring = Spring::SWIFT;
pub(super) fn circle<M: Clone + 'static>(name: &str, tooltip: String, pressed: M) -> View<M> {
    overlay![icon(name, CIRCLE_SYMBOL).align(Align::Center, Align::Center)]
        .min_size(CIRCLE, CIRCLE)
        .radius(meridian_toolkit::style::control_radius(CIRCLE))
        .control(true)
        .tooltip(tooltip)
        .on_press(pressed)
        .align(Align::Start, Align::Center)
        .into()
}

pub(super) fn top_button<M: Clone + 'static>(
    backed: bool,
    name: &str,
    tooltip: String,
    pressed: M,
) -> View<M> {
    top_face(backed, icon(name, TOP_SYMBOL).into(), tooltip, pressed)
}

pub(super) fn top_face<M: Clone + 'static>(
    backed: bool,
    face: View<M>,
    tooltip: String,
    pressed: M,
) -> View<M> {
    let button = overlay![face.align(Align::Center, Align::Center)]
        .min_size(TOP_BUTTON, TOP_BUTTON)
        .radius(meridian_toolkit::style::control_radius(TOP_BUTTON));
    if backed {
        button.control(true)
    } else {
        button.item_control(true)
    }
    .tooltip(tooltip)
    .on_press(pressed)
    .align(Align::Start, Align::Center)
    .into()
}

pub(super) fn page<M: Clone + 'static>(
    title: &str,
    end: Option<View<M>>,
    back: M,
    list: Vec<View<M>>,
) -> View<M> {
    let mut heading = vec![
        circle("go-previous-symbolic", tr!("back"), back),
        label(title)
            .font(PAGE_TITLE_FONT)
            .ellipsize()
            .expand_width()
            .align(Align::Start, Align::Center)
            .into(),
    ];
    heading.extend(end);
    column![
        row(heading).spacing(HEADING_SPACING),
        scroll(Axis::Down, column(list).spacing(CHOICES_SPACING)).max_content_size(LIST_HEIGHT),
    ]
    .spacing(PAGE_SPACING)
    .into()
}

pub(super) fn heading<M: 'static>(text: &str, end: Option<View<M>>) -> View<M> {
    row![
        label(text)
            .font(HEADING_FONT)
            .opacity(HEADING_OPACITY)
            .ellipsize()
            .expand_width()
            .align(Align::Start, Align::Center),
        ..end,
    ]
    .min_size(0.0, HEADING)
    .margin(HEADING_PADDING)
    .into()
}

pub(super) fn choice<M: Clone + 'static>(
    style: &Style,
    name: Option<&str>,
    text: &str,
    checked: bool,
    pressed: M,
) -> View<M> {
    let mut parts: Vec<View<M>> = name
        .map(|name| icon(name, SYMBOL).align(Align::Start, Align::Center))
        .into_iter()
        .map(Into::into)
        .collect();
    parts.push(
        label(text)
            .font(CHOICE_FONT)
            .ellipsize()
            .expand_width()
            .align(Align::Start, Align::Center)
            .into(),
    );
    let choice = overlay![row(parts).spacing(CHOICE_SPACING).margin(Insets {
        top: 0.0,
        right: CHOICE_SIDES,
        bottom: 0.0,
        left: CHOICE_SIDES,
    })]
    .min_size(0.0, CHOICE)
    .radius(meridian_toolkit::style::control_radius(CHOICE));
    if checked && style.glass {
        choice.tile_on()
    } else if checked {
        choice.chosen(false)
    } else {
        choice.item_control(true)
    }
    .on_press(pressed)
    .animate(CHOSEN)
    .into()
}
