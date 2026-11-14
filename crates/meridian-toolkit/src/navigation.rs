//! Going between an app's pages: pages pushed one over another and taken
//! back, a list beside what is open in it on a wide window, and what a
//! page shows when it has nothing to show.

use std::rc::Rc;

use meridian_style::Tier;

use crate::{
    access::Role,
    button::{button, icon_button},
    controls,
    i18n::gettext,
    view::{
        Align, Axis, LARGE_TITLE_FONT, Paint, Sides, TITLE_FONT, View, Widget, icon, label, pages,
        scroll,
    },
};

pub(crate) const CORNER_ROOM: f32 = 8.0;
/// From this wide on, a split view shows its list beside what is open.
pub const SPLIT_WIDTH: f32 = 720.0;
const LIST_SHARE: f32 = 0.25;
const LIST_LEAST: f32 = 320.0;
const LIST_MOST: f32 = 400.0;
const LIST_ROOM: f32 = 8.0;
const LIST_RADIUS: f32 = 7.0;
const STATUS_ICON: f32 = 64.0;
const STATUS_SPACING: f32 = 12.0;
const STATUS_WIDTH: f32 = 360.0;
const TABS_ROOM: f32 = 4.0;
const TABS_RADIUS: f32 = crate::button::REGULAR / 2.0 + TABS_ROOM;
pub(crate) const CAPSULE_ROOM: f32 = 3.0;
const TAB_HEIGHT: f32 = crate::button::REGULAR;
const TAB_LEAST: f32 = 120.0;
const TAB_MOST: f32 = 220.0;
const TAB_CLOSE: f32 = 26.0;
/// A mark of an index bar: how wide, and how tall at least.
const INDEX_WIDTH: f32 = 20.0;
const INDEX_MARK: f32 = 16.0;
const CRUMB_ARROW: f32 = 12.0;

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
                .on_press(back(at))
                .align(Align::Start, Align::Start)
                .margin(Sides::all(CORNER_ROOM));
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
        .shortcut("Escape", back(top))
        .shortcut("<Alt>Left", back(top))
        .into()
}

/// A list and what is open in it: side by side on a window `width` wide
/// from [`SPLIT_WIDTH`] on, the list floating on a card of its own, a
/// quarter of the window wide within bounds;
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
    let list_width = (width * LIST_SHARE).clamp(LIST_LEAST, LIST_MOST);
    let list = crate::overlay![list]
        .least(list_width, 0.0)
        .most_across(list_width)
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

/// Short marks down the side of a long list, as the first letters of its
/// sections: each tells what `pick` makes of its index as the pointer
/// presses it, and as a finger lands on the marks and slides along them.
pub fn index_bar<M: 'static>(
    marks: impl IntoIterator<Item = impl Into<String>>,
    pick: impl Fn(usize) -> M + 'static,
) -> View<M> {
    let marks: Vec<String> = marks.into_iter().map(Into::into).collect();
    let count = marks.len();
    let pick = Rc::new(pick);
    let shown: Vec<View<M>> = marks
        .into_iter()
        .enumerate()
        .map(|(at, mark)| {
            label(mark.clone())
                .font(crate::view::SMALL_FONT)
                .align(Align::Center, Align::Center)
                .least(INDEX_WIDTH, INDEX_MARK)
                .on_press(pick(at))
                .accessible_name(mark)
                .key(at)
                .into()
        })
        .collect();
    crate::column(shown)
        .align(Align::End, Align::Center)
        .on_touch(move |touch| {
            if !matches!(
                touch.phase,
                crate::view::Phase::Down | crate::view::Phase::Moved
            ) || count == 0
                || touch.height <= 0.0
            {
                return None;
            }
            let along = (touch.y / touch.height).clamp(0.0, 1.0);
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a share of a short list's length"
            )]
            let at = ((along * count as f32) as usize).min(count - 1);
            Some(pick(at))
        })
        .into()
}

/// A page's title and, when it has one, a subtitle under it, centered, as
/// a header shows what a pushed page is about.
pub fn window_title<M>(title: impl Into<String>, subtitle: impl Into<String>) -> View<M> {
    let subtitle: String = subtitle.into();
    crate::column![
        label(title)
            .font(crate::view::HEADING_FONT)
            .ellipsize()
            .align(Align::Center, Align::Center),
        ..(!subtitle.is_empty()).then(|| label(subtitle)
            .font(crate::view::SMALL_FONT)
            .opacity(meridian_style::DIM)
            .ellipsize()
            .align(Align::Center, Align::Center)),
    ]
    .align(Align::Center, Align::Center)
    .role(Role::Heading)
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

/// Small buttons together on a capsule of glass floating over a page, as
/// on a window's toolbar: as tall as a button at the regular size.
pub fn capsule<M>(buttons: impl IntoIterator<Item = impl Into<View<M>>>) -> View<M> {
    over_page(crate::overlay![
        crate::row(buttons).margin(Sides::all(CAPSULE_ROOM))
    ])
    .radius(crate::button::SMALL / 2.0 + CAPSULE_ROOM)
}

fn over_page<M>(bar: impl Into<View<M>>) -> View<M> {
    bar.into().styled(|look, style| {
        controls::part(look, style, Tier::Bar, style.card);
        look.box_shadow = None;
    })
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
            let tab = button(name.clone()).on_press(choose(at));
            let tab = if at == chosen { tab } else { tab.flat() };
            tab.role(Role::Tab)
                .accessible_name(name)
                .selected(at == chosen)
                .key(at)
                .into()
        })
        .collect();
    // Its tabs are buttons at the regular size.
    capsule(tabs)
        .radius(crate::button::REGULAR / 2.0 + CAPSULE_ROOM)
        .role(Role::TabList)
}

/// Documents open side by side as tabs on a capsule along the top, each
/// as wide as its title up to a limit and scrolled across when they do
/// not fit: the `shown` one of `titles` filled, a press on one telling
/// what `show` makes of its index, and its close button or the pointer's
/// middle button what `close` does.
pub fn tab_bar<M: Clone + 'static>(
    titles: impl IntoIterator<Item = impl Into<String>>,
    shown: usize,
    show: impl Fn(usize) -> M,
    close: impl Fn(usize) -> M,
) -> View<M> {
    let tabs: Vec<View<M>> = titles
        .into_iter()
        .enumerate()
        .map(|(at, title)| {
            let title: String = title.into();
            let closing = icon_button("window-close-symbolic", gettext("Close"))
                .flat()
                .least(TAB_CLOSE, TAB_CLOSE)
                .on_press(close(at))
                .align(Align::End, Align::Center);
            let tab = crate::row![
                label(title.clone())
                    .ellipsize()
                    .align(Align::Start, Align::Center)
                    .expand(true, false),
                closing,
            ]
            .spacing(4.0)
            .margin(Sides {
                left: 12.0,
                right: 4.0,
                ..Sides::default()
            });
            let tab = crate::overlay![tab]
                .least(TAB_LEAST, TAB_HEIGHT)
                .most_across(TAB_MOST)
                .radius(TAB_HEIGHT / 2.0)
                .hovered_fill(Paint::Current(0.06))
                .pressed_fill(Paint::Current(0.12))
                .on_press(show(at))
                .on_middle_press(close(at))
                .role(Role::Tab)
                .selected(at == shown)
                .accessible_name(title)
                .key(at);
            if at == shown {
                tab.fill(Paint::Current(0.1))
            } else {
                tab
            }
        })
        .collect();
    over_page(crate::overlay![
        scroll(Axis::Across, crate::row(tabs).spacing(4.0)).margin(Sides::all(TABS_ROOM))
    ])
    .radius(TABS_RADIUS)
    .role(Role::TabList)
    .align(Align::Fill, Align::Start)
}

/// A step of a path bar: its name, shown with its icon when it has one,
/// and what a press on it tells.
pub struct Crumb<M> {
    pub icon: Option<String>,
    pub name: String,
    pub open: M,
}

/// Where a page is, as the steps leading to it on a capsule, the last
/// the page itself; scrolled across to its end when they do not fit.
pub fn path_bar<M: Clone + 'static>(crumbs: Vec<Crumb<M>>) -> View<M> {
    let last = crumbs.len().saturating_sub(1);
    let path: Vec<&str> = crumbs.iter().map(|crumb| crumb.name.as_str()).collect();
    let generation = path.join("/");
    let mut steps: Vec<View<M>> = Vec::new();
    for (at, crumb) in crumbs.into_iter().enumerate() {
        if at > 0 {
            steps.push(
                icon("go-next-symbolic", CRUMB_ARROW)
                    .opacity(meridian_style::DIM)
                    .align(Align::Center, Align::Center)
                    .into(),
            );
        }
        let step = match &crumb.icon {
            Some(name) if at < last => icon_button(name, crumb.name.clone()),
            _ => button(crumb.name.clone()),
        };
        let step = if at == last { step } else { step.flat() };
        steps.push(step.on_press(crumb.open).key(at).into());
    }
    over_page(crate::overlay![
        scroll(
            Axis::Across,
            crate::row(steps).spacing(2.0).reveals(last, generation)
        )
        .margin(Sides::all(TABS_ROOM))
    ])
    .radius(TABS_RADIUS)
    .accessible_name(gettext("Location"))
}

#[cfg(test)]
mod tests {
    use meridian_style::{Choices, Style};

    use super::{
        Crumb, LIST_LEAST, LIST_MOST, capsule, path_bar, split_view, tab_bar, window_title,
    };
    use crate::{
        draw::drawn,
        tree::Shown,
        view::{View, empty, label},
    };

    #[test]
    fn bars_over_a_page_are_glass_casting_no_shadow() {
        let style = Style::new(Choices {
            glass: true,
            ..Choices::default()
        });
        let crumb = Crumb {
            icon: None,
            name: "Home".to_owned(),
            open: (),
        };
        let bars: [View<()>; 3] = [
            capsule([empty::<()>()]),
            tab_bar(["One"], 0, |_| (), |_| ()),
            path_bar(vec![crumb]),
        ];
        for bar in bars {
            let look = bar.styled_in(&style).look;
            assert!(look.glass.is_some());
            assert_eq!(look.box_shadow, None);
        }
    }

    #[test]
    #[expect(clippy::float_cmp, reason = "layout on whole pixels gives exact sizes")]
    fn a_split_views_list_takes_a_share_of_the_window_whatever_it_holds() {
        let width = |window: f32, text: &str| {
            let list = label::<()>(text).ellipsize();
            let root = drawn(split_view(window, list, None, ()), window, 600.0);
            root.children[0].place.width
        };
        let long = "A line far wider than the list ".repeat(4);
        assert_eq!(width(900.0, "Short"), LIST_LEAST);
        assert_eq!(width(900.0, &long), LIST_LEAST);
        assert_eq!(width(1440.0, &long), 360.0);
        assert_eq!(width(1800.0, "Short"), LIST_MOST);
    }

    #[test]
    fn a_subtitle_goes_under_the_title_only_when_there_is_one() {
        let labels = |subtitle: &str| {
            let root = drawn::<()>(window_title("Library", subtitle), 300.0, 60.0);
            root.children
                .iter()
                .filter(|child| matches!(child.shown, Shown::Label(_)))
                .count()
        };
        assert_eq!(labels("12 games"), 2);
        assert_eq!(labels(""), 1);
    }
}
