//! What the Control Center's card is made of: round buttons, and pages
//! with a way back and a list of choices.

use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Axis, Paint, Sides, View, column, icon, label, overlay, row, scroll, style::Style,
};

pub(super) const CIRCLE: f32 = 36.0;
pub(super) const SYMBOL: f32 = 16.0;
const PAGE_TITLE_FONT: &str = "Adwaita Sans Bold 12.5";
const PAGE_SPACING: f32 = 8.0;
const HEADING_SPACING: f32 = 12.0;
/// The most a page's list grows to before it scrolls.
const LIST_HEIGHT: f32 = 420.0;
const HEADING: f32 = 26.0;
const HEADING_PADDING: Sides = Sides {
    top: 10.0,
    right: 12.0,
    bottom: 2.0,
    left: 12.0,
};
const HEADING_FONT: &str = "Adwaita Sans Bold 10";
const HEADING_OPACITY: f32 = 0.6;
const CHOICE: f32 = 40.0;
const CHOICE_SIDES: f32 = 12.0;
const CHOICE_SPACING: f32 = 10.0;
pub(super) fn circle<M: Clone + 'static>(
    style: &Style,
    name: &str,
    tooltip: String,
    pressed: M,
) -> View<M> {
    overlay([icon(name, SYMBOL).align(Align::Center, Align::Center)])
        .least(CIRCLE, CIRCLE)
        .radius(CIRCLE / 2.0)
        .control(style, true)
        .tooltip(tooltip)
        .on_press(pressed)
        .align(Align::Start, Align::Center)
}

pub(super) fn pill<M: 'static>(style: &Style, content: View<M>) -> View<M> {
    overlay([content])
        .radius(f32::from(u8::MAX))
        .fill(Paint::Current(style.controls(style.glass).fill))
        .inset(style)
}

pub(super) fn page<M: Clone + 'static>(
    style: &Style,
    title: &str,
    end: Option<View<M>>,
    back: M,
    list: Vec<View<M>>,
) -> View<M> {
    let mut heading = vec![
        circle(style, "go-previous-symbolic", gettext("Back"), back),
        label(title)
            .font(PAGE_TITLE_FONT)
            .ellipsize()
            .expand(true, false)
            .align(Align::Start, Align::Center),
    ];
    heading.extend(end);
    column([
        row(heading).spacing(HEADING_SPACING),
        scroll(Axis::Down, column(list)).grows_to(LIST_HEIGHT),
    ])
    .spacing(PAGE_SPACING)
}

pub(super) fn heading<M: 'static>(text: &str, end: Option<View<M>>) -> View<M> {
    let mut parts = vec![
        label(text)
            .font(HEADING_FONT)
            .opacity(HEADING_OPACITY)
            .ellipsize()
            .expand(true, false)
            .align(Align::Start, Align::Center),
    ];
    parts.extend(end);
    row(parts).least(0.0, HEADING).margin(HEADING_PADDING)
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
        .collect();
    parts.push(
        label(text)
            .ellipsize()
            .expand(true, false)
            .align(Align::Start, Align::Center),
    );
    if checked {
        parts.push(icon("object-select-symbolic", SYMBOL).align(Align::End, Align::Center));
    }
    overlay([row(parts).spacing(CHOICE_SPACING).margin(Sides {
        top: 0.0,
        right: CHOICE_SIDES,
        bottom: 0.0,
        left: CHOICE_SIDES,
    })])
    .least(0.0, CHOICE)
    .radius(CHOICE / 2.0)
    .item_control(style, true)
    .on_press(pressed)
}
