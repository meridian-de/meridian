//! What an app's window of settings is made of: the window's buttons, a
//! sidebar of pages, and pages of groups of rows, measured as apps' own
//! windows of settings are.

use crate::{IntoView, Scroll, Widget};
use futures_util::StreamExt;
use meridian_style::DIM;
use meridian_text::Font;
use zbus::{MatchRule, MessageStream, message::Type, zvariant::OwnedValue};

use crate::paint;

use crate::access::Role;
use crate::rows::ROW_SIDES;
use crate::view::{
    Align, Axis, Insets, Paint, View, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, column,
    empty, icon, label, scroll,
};

const WM_PREFERENCES: &str = "org.gnome.desktop.wm.preferences";
const BUTTON_LAYOUT: &str = "button-layout";
const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_SETTINGS: &str = "org.freedesktop.portal.Settings";

/// A page in the sidebar: this tall, this round, this far apart and from
/// the sidebar's sides; its icon this far in and its title after it.
pub(crate) const SIDEBAR_ITEM: f32 = 40.0;
pub(crate) const SIDEBAR_ITEM_RADIUS: f32 = 8.0;
pub(crate) const SIDEBAR_SPACING: f32 = 4.0;
pub(crate) const SIDEBAR_SIDES: f32 = 6.0;
pub(crate) const SIDEBAR_ITEM_SIDES: f32 = 14.0;
pub(crate) const SIDEBAR_ICON: f32 = 16.0;
pub(crate) const SIDEBAR_ICON_SPACING: f32 = 12.0;
pub(crate) const SIDEBAR_TITLE: f32 = 33.0;
pub(crate) const SIDEBAR_SECTIONS: f32 = 11.0;

pub(crate) const PAGE_SPACING: f32 = 24.0;
const PARTED: f32 = (PAGE_SPACING - 1.0) / 2.0;
pub(crate) const PAGE_ENDS: f32 = 24.0;
pub(crate) const PAGE_SIDES: f32 = 24.0;
pub(crate) const NARROW_PAGE_SIDES: f32 = 16.0;
pub(crate) const NARROW_PAGE: f32 = 600.0;
pub(crate) const PAGE_MOST: f32 = 700.0;
pub(crate) const SECTION_SPACING: f32 = 6.0;
pub(crate) const SINGLE_LINE_HEADER: f32 = 34.0;

/// One of the window's own buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowButton {
    Minimize,
    Maximize,
    Close,
}

/// Which of the window's buttons go at the start of a window and which at
/// the end, as `button-layout` says: `appmenu:minimize,close`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ButtonLayout {
    pub start: Vec<WindowButton>,
    pub end: Vec<WindowButton>,
}

impl Default for ButtonLayout {
    fn default() -> Self {
        Self::parse("appmenu:minimize,maximize,close")
    }
}

impl ButtonLayout {
    /// The buttons `layout` names, before and after its colon; names of
    /// what is not a button are passed over.
    #[must_use]
    pub fn parse(layout: &str) -> Self {
        let buttons = |side: &str| {
            side.split(',')
                .filter_map(|name| match name.trim() {
                    "minimize" => Some(WindowButton::Minimize),
                    "maximize" => Some(WindowButton::Maximize),
                    "close" => Some(WindowButton::Close),
                    _ => None,
                })
                .collect()
        };
        let (start, end) = layout.split_once(':').unwrap_or(("", layout));
        Self {
            start: buttons(start),
            end: buttons(end),
        }
    }

    /// The layout the session's settings set, none while windows show no
    /// buttons.
    #[must_use]
    pub fn of_session() -> Self {
        use meridian_config::groups::{WindowButtons, Windows};
        let store = meridian_config::Store::desktop();
        let set = store.get::<Windows>().button_layout;
        Self::parse(store.get::<WindowButtons>().layout(&set))
    }

    /// Tells `told` the layout as the settings portal has it, and again
    /// each time it changes. The portal leaves the buttons out where
    /// windows close by other means, as on a Mobile display alone, as soon
    /// as the displays change. Without a portal nothing is told, and
    /// [`Self::of_session`] stands. Followed until the handle is dropped.
    #[must_use]
    pub fn follow(told: impl Fn(Self) + 'static) -> Following {
        Following(meridian_loop::Task::start(async move {
            let Ok(bus) = crate::bus::session().await else {
                return;
            };
            let rule = MatchRule::builder()
                .msg_type(Type::Signal)
                .sender(PORTAL)
                .and_then(|rule| rule.path(PORTAL_PATH))
                .and_then(|rule| rule.interface(PORTAL_SETTINGS))
                .and_then(|rule| rule.member("SettingChanged"))
                .map(zbus::match_rule::Builder::build);
            let Ok(rule) = rule else {
                return;
            };
            let Ok(mut changes) = MessageStream::for_match_rule(rule, &bus, None).await else {
                return;
            };
            let read = bus
                .call_method(
                    Some(PORTAL),
                    PORTAL_PATH,
                    Some(PORTAL_SETTINGS),
                    "ReadOne",
                    &(WM_PREFERENCES, BUTTON_LAYOUT),
                )
                .await
                .and_then(|read| read.body().deserialize::<OwnedValue>());
            if let Ok(layout) = read
                && let Ok(layout) = String::try_from(layout)
            {
                told(Self::parse(&layout));
            }
            while let Some(change) = changes.next().await {
                if let Ok(change) = change
                    && let Ok((namespace, key, value)) =
                        change.body().deserialize::<(String, String, OwnedValue)>()
                    && namespace == WM_PREFERENCES
                    && key == BUTTON_LAYOUT
                    && let Ok(layout) = String::try_from(value)
                {
                    told(Self::parse(&layout));
                }
            }
        }))
    }
}

/// The window buttons' layout followed, while held.
pub struct Following(#[expect(dead_code, reason = "held for its drop")] meridian_loop::Task);

/// A section's `title` among a sidebar's pages.
#[track_caller]
pub fn sidebar_title<M>(title: impl Into<String>) -> View<M> {
    crate::overlay![
        label(title)
            .font(Font::HEADING)
            .align(Align::Start, Align::Center)
            .margin(Insets {
                left: SIDEBAR_SIDES,
                ..Insets::default()
            })
    ]
    .min_size(0.0, SIDEBAR_TITLE)
}

/// A page in a sidebar, by its `icon` and `title`, telling `pressed` when
/// pressed. The one `chosen` is filled, its icon and title in the accent.
#[track_caller]
pub fn sidebar_item<M>(
    icon_name: impl Into<String>,
    title: impl Into<String>,
    chosen: bool,
    pressed: M,
) -> View<M> {
    let title: String = title.into();
    let shown = crate::row![
        icon(icon_name, SIDEBAR_ICON).align(Align::Center, Align::Center),
        label(title.clone())
            .ellipsize()
            .align(Align::Start, Align::Center)
            .expand_width(),
    ]
    .spacing(SIDEBAR_ICON_SPACING)
    .margin(Insets {
        top: 0.0,
        right: SIDEBAR_ITEM_SIDES,
        bottom: 0.0,
        left: SIDEBAR_ITEM_SIDES,
    });
    let shown = if chosen {
        shown.foreground(paint::ACCENT_TEXT)
    } else {
        shown
    };
    let item = crate::overlay![shown]
        .min_size(0.0, SIDEBAR_ITEM)
        .radius(SIDEBAR_ITEM_RADIUS)
        .hover_background(paint::LIST_ROW_HOVER)
        .pressed_background(paint::LIST_ROW_PRESSED)
        .on_press(pressed)
        .role(Role::Tab)
        .accessible_name(title)
        .selected(chosen);
    if chosen {
        item.background(Paint::Foreground(0.1))
    } else {
        item
    }
}

/// A sidebar's `sections`, each a title and its items, scrolled when
/// they do not fit.
#[track_caller]
pub fn sidebar<M>(sections: impl IntoIterator<Item = (View<M>, Vec<View<M>>)>) -> Scroll<M> {
    let sections = sections
        .into_iter()
        .map(|(title, items)| column([title].into_iter().chain(items)).spacing(SIDEBAR_SPACING));
    scroll(
        Axis::Down,
        column(sections).spacing(SIDEBAR_SECTIONS).margin(Insets {
            top: 0.0,
            right: SIDEBAR_SIDES,
            bottom: SIDEBAR_SIDES,
            left: SIDEBAR_SIDES,
        }),
    )
    .role(Role::TabList)
}

/// How wide a dialog of settings is, and how tall it grows before its
/// page scrolls.
pub(crate) const SETTINGS_DIALOG_WIDTH: f32 = 640.0;
pub(crate) const SETTINGS_DIALOG_MOST: f32 = 600.0;

/// A page's sections one under another, from [`sections`], in a column a
/// wide window does not stretch, in the middle of the page.
#[must_use]
pub struct Sections<M>(View<M>);

/// `sections` one under another, in a column a wide window does not
/// stretch, in the middle of the page, laid out alike at every width but
/// for a narrow one, for a [`crate::Page::scrolled`] to scroll under its
/// toolbar or to scroll themselves with [`Sections::scrolled`].
#[track_caller]
pub fn sections<M>(sections: impl IntoIterator<Item = impl IntoView<M>>) -> Sections<M> {
    let mut parted = Vec::new();
    for (at, section) in sections.into_iter().enumerate() {
        if at > 0 {
            parted.push(
                empty()
                    .min_size(0.0, 1.0)
                    .background(Paint::Foreground(meridian_style::LINE))
                    .hidden_from_access(),
            );
        }
        parted.push(section.into());
    }
    let sides = |sides: f32| Insets {
        top: 0.0,
        right: sides,
        bottom: PAGE_ENDS,
        left: sides,
    };
    Sections(
        crate::overlay![
            crate::view::form(PAGE_MOST - 2.0 * PAGE_SIDES, column(parted).spacing(PARTED))
                .margin(sides(PAGE_SIDES))
                .below_width(NARROW_PAGE, empty().margin(sides(NARROW_PAGE_SIDES)))
        ]
        .align(Align::Center, Align::Fill),
    )
}

impl<M> Sections<M> {
    /// Them as a page of their own, scrolled when they do not fit.
    #[track_caller]
    pub fn scrolled(self) -> crate::Scroll<M> {
        scroll(
            Axis::Down,
            self.0.margin(Insets {
                top: PAGE_ENDS,
                ..Insets::default()
            }),
        )
    }
}

impl<M> From<Sections<M>> for View<M> {
    fn from(sections: Sections<M>) -> Self {
        sections.0
    }
}

impl<M> IntoView<M> for Sections<M> {}

impl<M> Widget for Sections<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self(change(self.0))
    }
}

/// A dialog of settings titled `title`: the page shown of `pages`, each
/// named, with a view switcher choosing among them over it when there are
/// several, telling what `show` makes of the index chosen; a button
/// closing it telling `close`.
#[track_caller]
pub fn settings_dialog<M: Clone + 'static>(
    title: impl Into<String>,
    pages: Vec<(String, crate::Scroll<M>)>,
    shown: usize,
    show: impl Fn(usize) -> M,
    close: M,
) -> View<M> {
    let several = pages.len() > 1;
    let names: Vec<String> = pages.iter().map(|(name, _)| name.clone()).collect();
    let shown_name = names.get(shown).cloned().unwrap_or_default();
    // Every page in a stack, for the dialog to be as large as the largest
    // whichever is shown: it keeps its size as its tabs are switched.
    let pages = crate::stack(
        shown_name,
        pages
            .into_iter()
            .map(|(name, page)| page.max_content_size(SETTINGS_DIALOG_MOST).key(name)),
    );
    let content = crate::column![
        ..several.then(|| crate::view_switcher(names, shown, show)
            .align(Align::Center, Align::Start)
            .margin(Insets {
                top: 8.0,
                ..Insets::default()
            })),
        pages,
    ];
    crate::dialog::dialog(title, SETTINGS_DIALOG_WIDTH, close, content)
}

/// A section of a page, from [`section`]: its title and a description
/// under it, a view at the end of its title, and what it holds under
/// them, rows on a card most often.
#[must_use]
pub struct Section<M> {
    column: View<M>,
    title: String,
    description: String,
    suffix: Option<View<M>>,
    content: Vec<View<M>>,
}

/// A section titled `title`, with nothing in it yet; none shows while
/// the title is empty.
#[track_caller]
pub fn section<M>(title: impl Into<String>) -> Section<M> {
    Section {
        column: column(Vec::<View<M>>::new()).into(),
        title: title.into(),
        description: String::new(),
        suffix: None,
        content: Vec::new(),
    }
}

impl<M> Section<M> {
    /// Its description, under its title; none while empty.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    /// A view at the end of its title, such as a button that adds to it.
    pub fn suffix(mut self, suffix: impl IntoView<M>) -> Self {
        self.suffix = Some(suffix.into());
        self
    }

    /// `rows` on a card, under what it holds already.
    #[track_caller]
    pub fn rows(mut self, rows: impl IntoIterator<Item = impl IntoView<M>>) -> Self {
        self.content.push(crate::card_list(rows).into());
        self
    }

    /// A view under what it holds already.
    pub fn content(mut self, content: impl IntoView<M>) -> Self {
        self.content.push(content.into());
        self
    }

    /// Views under what it holds already.
    pub fn contents(mut self, contents: impl IntoIterator<Item = impl IntoView<M>>) -> Self {
        self.content.extend(contents.into_iter().map(Into::into));
        self
    }
}

impl<M> From<Section<M>> for View<M> {
    fn from(section: Section<M>) -> Self {
        let Section {
            mut column,
            title,
            description,
            suffix,
            content,
        } = section;
        let access = column.handlers.access.get_or_insert_with(Box::default);
        access.role.get_or_insert(Role::Group);
        access.name.get_or_insert(title.clone());
        access.description.get_or_insert(description.clone());
        let mut parts: Vec<View<M>> = Vec::new();
        if !title.is_empty() || !description.is_empty() || suffix.is_some() {
            // The suffix on the title's line, the description under both.
            let title = (!title.is_empty()).then(|| {
                label(title)
                    .font(Font::HEADING)
                    .wrap()
                    .align(Align::Start, Align::Center)
            });
            let line = crate::row![
                crate::overlay(title)
                    .align(Align::Fill, Align::Center)
                    .expand_width(),
                ..suffix.map(|suffix| suffix.align(Align::End, Align::Center)),
            ]
            .spacing(SECTION_SPACING);
            let sides = Insets {
                left: ROW_SIDES,
                right: ROW_SIDES,
                ..Insets::default()
            };
            parts.push(if description.is_empty() {
                line.min_size(0.0, SINGLE_LINE_HEADER).margin(sides).into()
            } else {
                let description = label(description)
                    .wrap()
                    .opacity(DIM)
                    .align(Align::Start, Align::Center);
                crate::column![line, description]
                    .spacing(SECTION_SPACING)
                    .margin(Insets {
                        bottom: SECTION_SPACING,
                        ..sides
                    })
                    .into()
            });
        }
        parts.extend(content.into_iter().map(|mut content| {
            // Pictures, buttons and the like line up with the titles; rows
            // keep that room inside their hover fill already.
            if !keeps_row_sides(&content) {
                content.layout.margin.left += ROW_SIDES;
                content.layout.margin.right += ROW_SIDES;
            }
            content
        }));
        column.kind = View::from(crate::column(parts).spacing(SECTION_SPACING)).kind;
        column
    }
}

fn keeps_row_sides<M>(view: &View<M>) -> bool {
    use crate::view::Kind;
    if view.layout.margin.left >= ROW_SIDES || view.layout.padding.left >= ROW_SIDES {
        return true;
    }
    match &view.kind {
        Kind::Boxed(boxed) => boxed.children.first().is_some_and(keeps_row_sides),
        Kind::Overlay(children) | Kind::Form(_, children) => {
            children.first().is_some_and(keeps_row_sides)
        }
        _ => false,
    }
}

impl<M> IntoView<M> for Section<M> {}

impl<M> Widget for Section<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            column: change(self.column),
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use meridian_text::Typesetter;

    use super::*;
    use crate::tree::{Node, Place};
    use crate::view::Key;

    fn pages_height(shown: usize) -> f32 {
        fn stack(node: &Node<()>) -> Option<f32> {
            let pages = [Key::of("Short"), Key::of("Long")];
            if node
                .children
                .iter()
                .any(|child| child.key.is_some_and(|key| pages.contains(&key)))
            {
                return Some(node.place.height);
            }
            node.children.iter().find_map(stack)
        }
        let page = |rows: usize| {
            sections([section("Group").rows(
                (0..rows)
                    .map(|_| crate::view::label::<()>("Row").min_size(0.0, 40.0).into())
                    .collect::<Vec<View<()>>>(),
            )])
            .scrolled()
        };
        let view = settings_dialog(
            "Settings",
            vec![("Short".to_owned(), page(1)), ("Long".to_owned(), page(6))],
            shown,
            |_| (),
            (),
        );
        let mut node = Node::new(view);
        node.allocate(
            Place {
                x: 0.0,
                y: 0.0,
                width: 1000.0,
                height: 1000.0,
            },
            &mut Typesetter::default(),
        );
        stack(&node).expect("the pages")
    }

    #[test]
    fn a_settings_dialog_is_as_tall_whichever_page_is_shown() {
        let short = pages_height(0);
        assert!(short > 6.0 * 40.0, "as tall as the long page: {short}");
        assert!(
            (short - pages_height(1)).abs() < 0.5,
            "the same with the long one shown"
        );
    }

    #[test]
    fn a_button_layout_reads_the_buttons_on_each_side_of_its_colon() {
        assert_eq!(
            ButtonLayout::parse("close,minimize:appmenu"),
            ButtonLayout {
                start: vec![WindowButton::Close, WindowButton::Minimize],
                end: Vec::new(),
            }
        );
        assert_eq!(
            ButtonLayout::parse("appmenu:maximize, close"),
            ButtonLayout {
                start: Vec::new(),
                end: vec![WindowButton::Maximize, WindowButton::Close],
            }
        );
        assert_eq!(ButtonLayout::parse("close").end, [WindowButton::Close]);
    }
}
