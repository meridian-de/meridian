//! Going between an app's pages: pages pushed one over another and taken
//! back, a list beside what is open in it on a wide window, and what a
//! page shows when it has nothing to show.

use std::rc::Rc;

use meridian_style::Tier;

use crate::{
    access::Role,
    button::{button, icon_button},
    i18n::gettext,
    view::{
        Align, Axis, Keysym, LARGE_TITLE_FONT, Sides, TITLE_FONT, View, Widget, icon, label, pages,
    },
};

const BACK_ROOM: f32 = 8.0;
/// From this wide on, a split view shows its list beside what is open.
pub const SPLIT_WIDTH: f32 = 720.0;
const LIST_WIDTH: f32 = 340.0;
const LIST_ROOM: f32 = 8.0;
const LIST_RADIUS: f32 = 7.0;
const STATUS_ICON: f32 = 64.0;
const STATUS_SPACING: f32 = 12.0;
const STATUS_WIDTH: f32 = 360.0;
const CAPSULE_ROOM: f32 = 4.0;
const CAPSULE_RADIUS: f32 = crate::button::REGULAR / 2.0 + CAPSULE_ROOM;

/// `stacked` pages shown one over another, the last on top. Each one
/// pushed has a back button at its top left; it, a finger or the pointer
/// dragging the page right, Escape and Alt+Left take it back, telling what
/// `back` makes of how many pages are left.
pub fn navigation<M: 'static>(
    stacked: impl IntoIterator<Item = impl Into<View<M>>>,
    back: impl Fn(usize) -> M + 'static,
) -> View<M> {
    let back: Rc<dyn Fn(usize) -> M> = Rc::new(back);
    let stacked: Vec<View<M>> = stacked
        .into_iter()
        .enumerate()
        .map(|(at, page)| {
            let page = page.into();
            if at == 0 {
                return page;
            }
            let button = icon_button("go-previous-symbolic", gettext("Back"))
                .pill()
                .on_press(back(at))
                .align(Align::Start, Align::Start)
                .margin(Sides::all(BACK_ROOM));
            crate::overlay![page, button]
        })
        .collect();
    let top = stacked.len().saturating_sub(1);
    let turned = Rc::clone(&back);
    let shown = pages(Axis::Across, stacked)
        .showing(top)
        .on_turned(move |at| turned(at + 1));
    if top == 0 {
        return shown.into();
    }
    shown
        .on_key(move |struck| {
            let going_back = struck.keysym == Keysym::Escape
                || (struck.keysym == Keysym::Left && struck.modifiers.alt);
            (struck.pressed && going_back).then(|| back(top))
        })
        .into()
}

/// A list and what is open in it: side by side on a window `width` wide
/// from [`SPLIT_WIDTH`] on, the list floating on a card of its own;
/// narrower, what is open pushed over the list as [`navigation`] pushes
/// it, its back button telling `back`.
pub fn split_view<M: Clone + 'static>(
    width: f32,
    list: impl Into<View<M>>,
    open: Option<View<M>>,
    back: M,
) -> View<M> {
    if width < SPLIT_WIDTH {
        let stacked = std::iter::once(list.into()).chain(open);
        return navigation(stacked, move |_| back.clone());
    }
    let list = crate::overlay![list]
        .least(LIST_WIDTH, 0.0)
        .expand(false, true)
        .radius(LIST_RADIUS)
        .clip()
        .part(Tier::Card)
        .margin(Sides::all(LIST_ROOM));
    crate::row![list, ..open.map(|open| open.expand(true, true))].into()
}

/// What a page shows in place of what it has none of: `icon_name` large
/// and dim, `title`, and what to do about it.
pub fn status_page<M>(
    icon_name: &str,
    title: impl Into<String>,
    description: impl Into<String>,
) -> View<M> {
    let description: String = description.into();
    crate::column![
        icon(icon_name, STATUS_ICON)
            .opacity(0.5)
            .align(Align::Center, Align::Start),
        label(title)
            .font(TITLE_FONT)
            .centred()
            .align(Align::Center, Align::Start),
        ..(!description.is_empty()).then(|| label(description)
            .wrap()
            .centred()
            .opacity(0.7)
            .at_most(STATUS_WIDTH)
            .align(Align::Center, Align::Start)),
    ]
    .spacing(STATUS_SPACING)
    .align(Align::Center, Align::Center)
    .expand(true, true)
    .into()
}

/// A page's title, large, at the top of its first page.
pub fn large_title<M>(title: impl Into<String>) -> View<M> {
    label(title)
        .font(LARGE_TITLE_FONT)
        .ellipsize()
        .align(Align::Start, Align::Center)
        .into()
}

/// Buttons together on a capsule of glass, floating over a page.
pub fn capsule<M>(buttons: impl IntoIterator<Item = impl Into<View<M>>>) -> View<M> {
    crate::overlay![crate::row(buttons).margin(Sides::all(CAPSULE_ROOM))]
        .radius(CAPSULE_RADIUS)
        .part(Tier::Bar)
}

/// A page's views as tabs on a capsule floating over it, `chosen` of
/// `names` marked; pressing one tells what `choose` makes of its index.
pub fn view_switcher<M: 'static>(
    names: impl IntoIterator<Item = impl Into<String>>,
    chosen: usize,
    choose: impl Fn(usize) -> M,
) -> View<M> {
    let tabs: Vec<View<M>> = names
        .into_iter()
        .enumerate()
        .map(|(at, name)| {
            let name: String = name.into();
            let tab = button(name.clone()).pill().on_press(choose(at));
            let tab = if at == chosen { tab } else { tab.flat() };
            tab.role(Role::Tab)
                .accessible_name(name)
                .selected(at == chosen)
                .key(at)
                .into()
        })
        .collect();
    capsule(tabs).role(Role::TabList)
}
