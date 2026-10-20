//! The rows a boxed list is made of: a field under its title, a switch,
//! a choice among a few.

use meridian_style::{DIM, DISABLED, Style, Tier};

use crate::{
    controls::switch,
    view::{
        Align, DEFAULT_FONT, Paint, SMALL_FONT, Side, Sides, View, column, entry, icon, label,
        overlay, row,
    },
};

/// How tall what is in a row is at least, and how far it is from the
/// row's top and bottom, and from its sides.
const ROW: f32 = 50.0;
const ROW_ENDS: f32 = 2.0;
const ROW_SIDES: f32 = 14.0;
const ROW_SPACING: f32 = 12.0;
/// What goes after an entry row's field: icons this large, in a box
/// this large.
const SUFFIX_ICON: f32 = 16.0;
const SUFFIX: f32 = 34.0;
const FLOATED_TOP: f32 = 6.0;
const FIELD_TOP: f32 = 24.0;
const MENU_RADIUS: f32 = 12.0;
const MENU_WIDTH: f32 = 120.0;
const MENU_PADDING: f32 = 6.0;
const MENU_ROW: f32 = 37.0;
const MENU_ROW_SIDES: f32 = 12.0;
const MENU_ROW_RADIUS: f32 = 6.0;

fn line<M>(style: &Style, content: View<M>, pressed: Option<M>) -> View<M> {
    let line = overlay([content.least(0.0, ROW).margin(Sides {
        top: ROW_ENDS,
        right: ROW_SIDES,
        bottom: ROW_ENDS,
        left: ROW_SIDES,
    })]);
    let Some(pressed) = pressed else {
        return line;
    };
    let shades = style.list_row();
    line.hovered_fill(Paint::Current(shades.hover))
        .pressed_fill(Paint::Current(shades.pressed))
        .on_press(pressed)
}

/// A row with its `title`, and its `subtitle` under it unless that is
/// empty, `prefixes` before them and `suffixes` after; pressed, it tells
/// `pressed`. The title and subtitle are what they say, never markup.
pub fn action_row<M>(
    style: &Style,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    prefixes: impl IntoIterator<Item = View<M>>,
    suffixes: impl IntoIterator<Item = View<M>>,
    pressed: Option<M>,
) -> View<M> {
    let mut parts: Vec<View<M>> = prefixes
        .into_iter()
        .map(|prefix| prefix.align(Align::Center, Align::Center))
        .collect();
    parts.push(titles(title.into(), subtitle.into()));
    parts.extend(
        suffixes
            .into_iter()
            .map(|suffix| suffix.align(Align::Center, Align::Center)),
    );
    line(style, row(parts).spacing(ROW_SPACING), pressed)
}

fn titles<M>(title: String, subtitle: String) -> View<M> {
    let mut titles = vec![label(title).wrap().align(Align::Start, Align::Center)];
    if !subtitle.is_empty() {
        titles.push(
            label(subtitle)
                .font(SMALL_FONT)
                .wrap()
                .opacity(DIM)
                .align(Align::Start, Align::Center),
        );
    }
    column(titles)
        .align(Align::Fill, Align::Center)
        .expand(true, false)
        .key("titles")
}

/// A box for what goes after an entry row's field, `content` in its
/// middle.
pub fn suffix<M>(content: View<M>) -> View<M> {
    overlay([content.align(Align::Center, Align::Center)])
        .least(SUFFIX, SUFFIX)
        .radius(SUFFIX / 2.0)
        .align(Align::Center, Align::Center)
}

/// A row `field` fills, `suffixes` after it, under its `title`: the title
/// stands in for the field while it is `empty` and not `focused`, and goes
/// over it, smaller, otherwise. A pencil marks it while it has not the
/// focus, which shows round the row.
pub fn entry_row<M>(
    style: &Style,
    title: impl Into<String>,
    focused: bool,
    empty: bool,
    field: View<M>,
    suffixes: impl IntoIterator<Item = View<M>>,
) -> View<M> {
    let floated = focused || !empty;
    let title = label(title)
        .font(if floated { SMALL_FONT } else { DEFAULT_FONT })
        .opacity(DIM)
        .align(
            Align::Start,
            if floated { Align::Start } else { Align::Center },
        )
        .margin(Sides {
            top: if floated { FLOATED_TOP } else { 0.0 },
            ..Sides::default()
        })
        .key("title");
    let field = field
        .margin(Sides {
            top: if floated { FIELD_TOP } else { 0.0 },
            bottom: if floated { FLOATED_TOP } else { 0.0 },
            ..Sides::default()
        })
        .expand(true, false)
        .key("field");
    let editable = overlay([title, field]).expand(true, false).key("editable");
    let pencil =
        (!focused).then(|| suffix(icon("document-edit-symbolic", SUFFIX_ICON)).key("pencil"));
    line(
        style,
        row([editable].into_iter().chain(pencil).chain(suffixes)).spacing(6.0),
        None,
    )
    .focus_within()
}

/// A row with its `title`, its `subtitle` unless empty, and a switch,
/// `on` or off, which pressing the row flips, telling `flipped`.
pub fn switch_row<M: Clone>(
    style: &Style,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    on: bool,
    flipped: M,
) -> View<M> {
    line(
        style,
        row([titles(title.into(), subtitle.into()), switch(style, on)]).spacing(ROW_SPACING),
        Some(flipped),
    )
}

/// A row with its `title`, its `subtitle` unless empty, and which of
/// `choices` is `chosen`; pressed, it tells `opened`, and while `open` the
/// choices show in a menu beside it, opening on the one chosen, Up and
/// Down moving on from there and Home and End to the ends, telling
/// `picked` with the one pressed, or `dismissed` once pressed outside.
#[expect(
    clippy::too_many_arguments,
    reason = "what the row shows and what it tells"
)]
pub fn combo_row<M: Clone + 'static>(
    style: &Style,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    choices: &[String],
    chosen: usize,
    open: bool,
    opened: M,
    picked: impl Fn(usize) -> M,
    dismissed: M,
) -> View<M> {
    let mut value = row([
        label(choices.get(chosen).cloned().unwrap_or_default())
            .ellipsize()
            .align(Align::End, Align::Center),
        icon("pan-down-symbolic", 16.0).align(Align::Center, Align::Center),
    ])
    .spacing(6.0)
    .align(Align::End, Align::Center);
    if open {
        let menu = column(choices.iter().enumerate().map(|(at, choice)| {
            let item = overlay([row([
                label(choice.clone()).align(Align::Start, Align::Center),
                icon("object-select-symbolic", 16.0)
                    .align(Align::Center, Align::Center)
                    .opacity(if at == chosen { 1.0 } else { 0.0 }),
            ])
            .spacing(6.0)
            .align(Align::Start, Align::Center)
            .margin(Sides {
                top: 0.0,
                right: MENU_ROW_SIDES,
                bottom: 0.0,
                left: MENU_ROW_SIDES,
            })])
            .least(0.0, MENU_ROW)
            .radius(MENU_ROW_RADIUS)
            .hovered_fill(Paint::Current(style.row_hover()))
            .pressed_fill(Paint::Current(style.list_row().pressed))
            .on_press(picked(at));
            // The keys go on from the one chosen, as the menu opens.
            if at == chosen {
                item.autofocus()
            } else {
                item
            }
        }))
        .arrows()
        .margin(Sides::all(MENU_PADDING));
        let card = overlay([menu])
            .least(MENU_WIDTH, 0.0)
            .radius(MENU_RADIUS)
            .part(style, Tier::Menu);
        value = value
            .popover(Side::Bottom, card)
            .on_popover_dismissed(dismissed);
    }
    let content = row([titles(title.into(), subtitle.into()), value]).spacing(ROW_SPACING);
    line(style, content, Some(opened))
}

const SPIN_FIELD: f32 = 48.0;
const SPIN_BUTTON: f32 = 30.0;
const SPIN_SPACING: f32 = 10.0;

/// The steps a spin row's value is kept within and moved by.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Steps {
    pub lower: f64,
    pub upper: f64,
    pub step: f64,
}

impl Steps {
    fn within(self, value: f64) -> f64 {
        value.clamp(self.lower, self.upper)
    }
}

/// A row with its `title`, its `subtitle` unless empty, and a number:
/// `text` in a field, typed in telling `edited`, then a button down and a
/// button up a step. What is typed is read as Enter is pressed or the
/// field is left, `set` told the number within `steps`, as it is told the
/// number a button gives.
#[expect(
    clippy::too_many_arguments,
    reason = "what the row shows and what it tells"
)]
pub fn spin_row<M: Clone + 'static>(
    style: &Style,
    title: impl Into<String>,
    subtitle: impl Into<String>,
    text: &str,
    value: f64,
    steps: Steps,
    edited: impl Fn(String) -> M + 'static,
    set: impl Fn(f64) -> M + 'static,
) -> View<M> {
    let typed = text
        .trim()
        .parse::<f64>()
        .map_or(value, |typed| steps.within(typed));
    let read = set(typed);
    let left = read.clone();
    let field = entry(text)
        .digits()
        .centred()
        .most_across(SPIN_FIELD)
        .on_input(edited)
        .on_submit(read)
        .on_focus(move |_| left.clone())
        .align(Align::End, Align::Center)
        .key("field");
    let button = |name: &str, to: f64, can: bool| {
        overlay([icon(name, 16.0).align(Align::Center, Align::Center)])
            .least(SPIN_BUTTON, SPIN_BUTTON)
            .radius(SPIN_BUTTON / 2.0)
            .fill(Paint::Current(0.1))
            .hovered_fill(Paint::Current(0.15))
            .pressed_fill(Paint::Current(0.3))
            .on_press(set(steps.within(to)))
            .sensitive(can)
            .opacity(if can { 1.0 } else { DISABLED })
            .key(name.to_owned())
    };
    let content = row([
        titles(title.into(), subtitle.into()),
        field,
        button(
            "list-remove-symbolic",
            value - steps.step,
            value > steps.lower,
        ),
        button("list-add-symbolic", value + steps.step, value < steps.upper),
    ])
    .spacing(SPIN_SPACING);
    line(style, content, None).focus_within()
}
