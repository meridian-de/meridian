//! What an app's window of settings is made of: header bars with the
//! window's buttons, a sidebar of pages, and pages of groups of rows,
//! measured as apps' own windows of settings are.

use crate::Widget;
use crate::i18n::gettext;
use gio::prelude::*;
use meridian_style::DIM;

use crate::paint;

use crate::access::Role;
use crate::surface::WindowState;
use crate::view::{
    Align, Axis, HEADING_FONT, Paint, Sides, View, WindowControl, column, empty, icon, label, row,
    scroll,
};

const WM_PREFERENCES: &str = "org.gnome.desktop.wm.preferences";
const BUTTON_LAYOUT: &str = "button-layout";
const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_SETTINGS: &str = "org.freedesktop.portal.Settings";

/// How tall a header bar is, and how far its buttons are from its ends.
pub const HEADER_BAR: f32 = 47.0;
const HEADER_SIDES: f32 = 12.0;
const WINDOW_BUTTON: f32 = 24.0;
const WINDOW_BUTTONS_SPACING: f32 = 13.0;
const WINDOW_BUTTON_ICON: f32 = 16.0;

/// A page in the sidebar: this tall, this round, this far apart and from
/// the sidebar's sides; its icon this far in and its title after it.
const SIDEBAR_ITEM: f32 = 40.0;
const SIDEBAR_ITEM_RADIUS: f32 = 8.0;
const SIDEBAR_SPACING: f32 = 4.0;
const SIDEBAR_SIDES: f32 = 6.0;
const SIDEBAR_ITEM_SIDES: f32 = 14.0;
const SIDEBAR_ICON: f32 = 16.0;
const SIDEBAR_ICON_SPACING: f32 = 12.0;
const SIDEBAR_TITLE: f32 = 33.0;
const SIDEBAR_SECTIONS: f32 = 11.0;

const PAGE_SPACING: f32 = 24.0;
const PAGE_ENDS: f32 = 24.0;
const PAGE_SIDES: f32 = 12.0;
const PAGE_MOST: f32 = 600.0;
const PAGE_TIGHTENING: f32 = 400.0;
const GROUP_SPACING: f32 = 6.0;
const SINGLE_LINE_HEADER: f32 = 34.0;

/// One of the window's own buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowButton {
    Minimize,
    Maximize,
    Close,
}

/// Which of the window's buttons go at the start of its header bars and
/// which at the end, as `button-layout` says: `appmenu:minimize,close`.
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

    /// The session's layout, or the usual one where it keeps none.
    #[must_use]
    pub fn of_session() -> Self {
        crate::style::installed(WM_PREFERENCES)
            .map(|settings| Self::parse(&settings.string(BUTTON_LAYOUT)))
            .unwrap_or_default()
    }

    /// Tells `told` the layout as the settings portal has it, and again
    /// each time it changes. The portal leaves the buttons out where
    /// windows close by other means, as on a Mobile display alone, as soon
    /// as the displays change. Without a portal nothing is told, and
    /// [`Self::of_session`] stands.
    pub fn follow(told: impl Fn(Self) + 'static) {
        glib::spawn_future_local(async move {
            let Ok(connection) = gio::bus_get_future(gio::BusType::Session).await else {
                return;
            };
            let told = std::rc::Rc::new(told);
            let heard = std::rc::Rc::clone(&told);
            let changes = connection.subscribe_to_signal(
                Some(PORTAL),
                Some(PORTAL_SETTINGS),
                Some("SettingChanged"),
                Some(PORTAL_PATH),
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    if let Some((namespace, key, value)) =
                        signal.parameters.get::<(String, String, glib::Variant)>()
                        && namespace == WM_PREFERENCES
                        && key == BUTTON_LAYOUT
                        && let Some(layout) = value.str()
                    {
                        heard(Self::parse(layout));
                    }
                },
            );
            // Followed for as long as the app runs.
            std::mem::forget(changes);
            let read = connection
                .call_future(
                    Some(PORTAL),
                    PORTAL_PATH,
                    PORTAL_SETTINGS,
                    "ReadOne",
                    Some(&(WM_PREFERENCES, BUTTON_LAYOUT).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    -1,
                )
                .await;
            if let Ok(read) = read
                && let Some(layout) = read.try_child_value(0).and_then(|value| value.as_variant())
                && let Some(layout) = layout.str()
            {
                told(Self::parse(layout));
            }
        });
    }
}

/// The window's `buttons`, closing it telling `close`; the maximize button
/// shows that it restores while the window is maximized, and is left out
/// where the compositor offers no maximizing.
pub fn window_buttons<M: Clone>(
    buttons: &[WindowButton],
    state: WindowState,
    close: &M,
) -> View<M> {
    let shown = buttons
        .iter()
        .filter(|&&button| button != WindowButton::Maximize || !state.no_maximize);
    row(shown.map(|&button| {
        let (name, called, pressed) = match button {
            WindowButton::Minimize => ("window-minimize-symbolic", gettext("Minimize"), None),
            WindowButton::Maximize if state.maximized => {
                ("window-restore-symbolic", gettext("Restore"), None)
            }
            WindowButton::Maximize => ("window-maximize-symbolic", gettext("Maximize"), None),
            WindowButton::Close => (
                "window-close-symbolic",
                gettext("Close"),
                Some(close.clone()),
            ),
        };
        let shown =
            crate::overlay![icon(name, WINDOW_BUTTON_ICON).align(Align::Center, Align::Center)]
                .accessible_name(called)
                .least(WINDOW_BUTTON, WINDOW_BUTTON)
                .radius(WINDOW_BUTTON / 2.0)
                .fill(Paint::Current(0.1))
                .hovered_fill(Paint::Current(0.15))
                .pressed_fill(Paint::Current(0.3))
                .align(Align::Center, Align::Center)
                .key(name);
        match (button, pressed) {
            (_, Some(pressed)) => shown.on_press(pressed),
            (WindowButton::Minimize, None) => shown.on_press_window(WindowControl::Minimize),
            _ => shown.on_press_window(WindowControl::Maximize),
        }
    }))
    .spacing(WINDOW_BUTTONS_SPACING)
    .into()
}

/// A bar across the top of a pane that moves the window: `title` in its
/// middle, `start` and `end` at its ends.
pub fn header_bar<M>(
    title: impl Into<String>,
    start: impl IntoIterator<Item = View<M>>,
    end: impl IntoIterator<Item = View<M>>,
) -> View<M> {
    let ends = row(start
        .into_iter()
        .map(|view| view.align(Align::Start, Align::Center))
        .chain([empty().expand(true, false)])
        .chain(
            end.into_iter()
                .map(|view| view.align(Align::End, Align::Center)),
        ))
    .spacing(6.0)
    .margin(Sides {
        top: 0.0,
        right: HEADER_SIDES,
        bottom: 0.0,
        left: HEADER_SIDES,
    });
    crate::overlay![
        ends,
        label(title)
            .font(HEADING_FONT)
            .ellipsize()
            .align(Align::Center, Align::Center),
    ]
    .least(0.0, HEADER_BAR)
    .moves_window()
}

/// A section's `title` among a sidebar's pages.
pub fn sidebar_title<M>(title: impl Into<String>) -> View<M> {
    crate::overlay![
        label(title)
            .font(HEADING_FONT)
            .align(Align::Start, Align::Center)
            .margin(Sides {
                left: SIDEBAR_SIDES,
                ..Sides::default()
            })
    ]
    .least(0.0, SIDEBAR_TITLE)
}

/// A page in a sidebar, by its `icon` and `title`, filled while it is the
/// one `chosen`, telling `pressed` when pressed.
pub fn sidebar_item<M>(
    icon_name: impl Into<String>,
    title: impl Into<String>,
    chosen: bool,
    pressed: M,
) -> View<M> {
    let title: String = title.into();
    let item = crate::overlay![
        crate::row![
            icon(icon_name, SIDEBAR_ICON).align(Align::Center, Align::Center),
            label(title.clone())
                .ellipsize()
                .align(Align::Start, Align::Center)
                .expand(true, false),
        ]
        .spacing(SIDEBAR_ICON_SPACING)
        .margin(Sides {
            top: 0.0,
            right: SIDEBAR_ITEM_SIDES,
            bottom: 0.0,
            left: SIDEBAR_ITEM_SIDES,
        })
    ]
    .least(0.0, SIDEBAR_ITEM)
    .radius(SIDEBAR_ITEM_RADIUS)
    .hovered_fill(paint::LIST_ROW_HOVER)
    .pressed_fill(paint::LIST_ROW_PRESSED)
    .on_press(pressed)
    .role(Role::Tab)
    .accessible_name(title)
    .selected(chosen);
    if chosen {
        item.fill(Paint::Current(0.1))
    } else {
        item
    }
}

/// A sidebar's `sections`, each a title and its items, scrolled when
/// they do not fit.
pub fn sidebar<M>(sections: impl IntoIterator<Item = (View<M>, Vec<View<M>>)>) -> View<M> {
    let sections = sections
        .into_iter()
        .map(|(title, items)| column([title].into_iter().chain(items)).spacing(SIDEBAR_SPACING));
    scroll(
        Axis::Down,
        column(sections).spacing(SIDEBAR_SECTIONS).margin(Sides {
            top: 0.0,
            right: SIDEBAR_SIDES,
            bottom: SIDEBAR_SIDES,
            left: SIDEBAR_SIDES,
        }),
    )
    .role(Role::TabList)
    .into()
}

/// How wide a dialog of settings is, and how tall it grows before its
/// page scrolls.
const PREFERENCES_DIALOG_WIDTH: f32 = 640.0;
const PREFERENCES_DIALOG_MOST: f32 = 600.0;

/// A page of `groups` one under another, scrolled when they do not fit,
/// in a column a wide window does not stretch.
pub fn preferences_page<M>(groups: impl IntoIterator<Item = View<M>>) -> crate::Scroll<M> {
    scroll(
        Axis::Down,
        crate::overlay![column(groups).spacing(PAGE_SPACING).margin(Sides {
            top: PAGE_ENDS,
            right: PAGE_SIDES,
            bottom: PAGE_ENDS,
            left: PAGE_SIDES,
        })]
        .clamp(PAGE_MOST, PAGE_TIGHTENING),
    )
}

/// A dialog of settings titled `title`: the page shown of `pages`, each
/// named, with a view switcher choosing among them over it when there are
/// several, telling what `show` makes of the index chosen; a button
/// closing it telling `close`.
pub fn preferences_dialog<M: Clone + 'static>(
    title: impl Into<String>,
    pages: Vec<(String, crate::Scroll<M>)>,
    shown: usize,
    show: impl Fn(usize) -> M,
    close: M,
) -> View<M> {
    let several = pages.len() > 1;
    let names: Vec<String> = pages.iter().map(|(name, _)| name.clone()).collect();
    let page = pages
        .into_iter()
        .nth(shown)
        .map(|(name, page)| page.grows_to(PREFERENCES_DIALOG_MOST).key(name));
    let content = crate::column![
        ..several.then(|| crate::view_switcher(names, shown, show)
            .align(Align::Center, Align::Start)
            .margin(Sides {
                top: 8.0,
                ..Sides::default()
            })),
        ..page,
    ];
    crate::dialog::dialog(title, PREFERENCES_DIALOG_WIDTH, close, content)
}

/// A group of settings: its `title` and `description` over `content`,
/// each left out when empty, and `suffix` at the end of its title.
pub fn preferences_group<M>(
    title: impl Into<String>,
    description: impl Into<String>,
    suffix: Option<View<M>>,
    content: impl IntoIterator<Item = View<M>>,
) -> View<M> {
    let (title, description) = (title.into(), description.into());
    let said = (title.clone(), description.clone());
    let mut parts: Vec<View<M>> = Vec::new();
    if !title.is_empty() || !description.is_empty() || suffix.is_some() {
        let mut titles = Vec::new();
        if !title.is_empty() {
            titles.push(
                label(title)
                    .font(HEADING_FONT)
                    .wrap()
                    .align(Align::Start, Align::Center),
            );
        }
        let single_line = description.is_empty();
        if !single_line {
            titles.push(
                label(description)
                    .wrap()
                    .opacity(DIM)
                    .align(Align::Start, Align::Center),
            );
        }
        let titles = column(titles)
            .spacing(GROUP_SPACING)
            .align(Align::Fill, Align::Center)
            .expand(true, false);
        let header = crate::row![
            titles,
            ..suffix.map(|suffix| suffix.align(Align::End, Align::Center)),
        ]
        .spacing(GROUP_SPACING);
        parts.push(if single_line {
            header.least(0.0, SINGLE_LINE_HEADER).into()
        } else {
            header
                .margin(Sides {
                    bottom: GROUP_SPACING,
                    ..Sides::default()
                })
                .into()
        });
    }
    parts.extend(content);
    column(parts)
        .spacing(GROUP_SPACING)
        .role(Role::Group)
        .accessible_name(said.0)
        .accessible_description(said.1)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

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
