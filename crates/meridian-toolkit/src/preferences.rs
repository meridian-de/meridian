//! What an app's window of settings is made of: the window's buttons, a
//! sidebar of pages, and pages of groups of rows, measured as apps' own
//! windows of settings are.

use std::rc::Rc;

use crate::{IntoView, Scroll, Widget};
use futures_util::StreamExt;
use meridian_loop::bus::Cut;
use meridian_motion::Spring;
use meridian_style::{DIM, Style};
use meridian_text::Font;
use zbus::zvariant::OwnedValue;

use crate::paint;

use crate::access::Role;
use crate::rows::ROW_SIDES;
use crate::view::{
    Align, Axis, Insets, Length, Paint, View, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook,
    WidgetMotion, column, empty, icon, label, scroll,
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
pub(crate) const PAGE_ENDS: f32 = 24.0;
pub(crate) const PAGE_SIDES: f32 = 24.0;
pub(crate) const NARROW_PAGE_SIDES: f32 = 16.0;
pub(crate) const NARROW_PAGE: f32 = 600.0;
pub(crate) const PAGE_MOST: f32 = 700.0;
pub(crate) const SECTION_SPACING: f32 = 6.0;
pub(crate) const SINGLE_LINE_HEADER: f32 = 34.0;

/// One of the window's own buttons.
#[non_exhaustive]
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
        Self::parse("appmenu:close")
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

    /// The layout the session's settings set.
    #[must_use]
    pub fn of_session() -> Self {
        let store = meridian_config::Store::desktop();
        Self::parse(
            &store
                .get::<meridian_config::groups::Windows>()
                .button_layout,
        )
    }

    /// Tells `told` the layout as the settings portal has it, and again
    /// each time it changes. Without a portal, loads [`Self::of_session`] off
    /// the UI thread and tells `told`. Followed until the handle is dropped.
    pub fn follow(told: impl Fn(Self) + 'static) -> Following {
        Following(meridian_loop::Task::start(async move {
            let local = meridian_loop::off_thread(Self::of_session)
                .await
                .unwrap_or_default();
            let Ok(bus) = meridian_loop::bus::session().await else {
                told(local);
                return;
            };
            let Ok(changes) = meridian_loop::bus::signals(
                &bus,
                (Some(PORTAL), PORTAL_PATH, PORTAL_SETTINGS),
                Some("SettingChanged"),
            )
            .await
            else {
                told(local);
                return;
            };
            let mut changes = std::pin::pin!(changes);
            let cut = Cut::default();
            let read_one = bus.call_method(
                Some(PORTAL),
                PORTAL_PATH,
                Some(PORTAL_SETTINGS),
                "ReadOne",
                &(WM_PREFERENCES, BUTTON_LAYOUT),
            );
            let read = cut
                .at(read_one, &mut changes)
                .await
                .and_then(|read| read.body().deserialize::<OwnedValue>());
            if let Ok(layout) = read
                && let Ok(layout) = String::try_from(layout)
            {
                told(Self::parse(&layout));
            } else {
                told(local);
            }
            while let Some(change) = changes.next().await {
                if cut.passes(&change)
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
#[must_use]
pub struct Following(#[expect(dead_code, reason = "held for its drop")] meridian_loop::Task);

impl std::fmt::Debug for Following {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Following").finish_non_exhaustive()
    }
}

/// A section's `title` among a sidebar's pages.
#[track_caller]
pub fn sidebar_title<M>(title: impl Into<String>) -> View<M> {
    crate::overlay![
        label(title)
            .font(Font::HEADING)
            .align(Align::Start, Align::Center)
            .margin(Insets {
                left: SIDEBAR_ITEM_SIDES,
                ..Insets::default()
            })
    ]
    .min_size(0.0, SIDEBAR_TITLE)
    .into()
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
        .color_transition(Spring::QUICK)
        .on_press(pressed)
        .role(Role::Tab)
        .accessible_name(title)
        .selected(chosen);
    if chosen {
        item.background(Paint::Foreground(0.1)).into()
    } else {
        item.into()
    }
}

/// A sidebar's `sections`, each a title and its items, scrolled when
/// they do not fit.
#[track_caller]
pub fn sidebar<M>(sections: impl IntoIterator<Item = (View<M>, Vec<View<M>>)>) -> Scroll<M> {
    let sections = sections.into_iter().map(|(title, items)| {
        let section_key = title.key;
        let items = items.into_iter().map(|mut item| {
            if item.key.is_some() && item.look.spring.is_none() {
                item = item.animate(Spring::SWIFT);
            }
            item
        });
        let mut section: View<M> = column([title].into_iter().chain(items))
            .spacing(SIDEBAR_SPACING)
            .animate(Spring::SWIFT)
            .into();
        if let Some(key) = section_key {
            section.key = Some(key);
        }
        section
    });
    scroll(
        Axis::Down,
        column(sections).spacing(SIDEBAR_SECTIONS).margin(Insets {
            top: 0.0,
            right: SIDEBAR_SIDES,
            bottom: SIDEBAR_SIDES,
            left: SIDEBAR_SIDES,
        }),
    )
    .bar_ends_with_corners(
        (0.0, crate::view::CornerClearance::None),
        (0.0, crate::view::CornerClearance::Panel),
    )
    .role(Role::TabList)
}

/// How wide a dialog of settings is, and how tall it grows before its
/// page scrolls.
pub(crate) const SETTINGS_DIALOG_WIDTH: f32 = 640.0;
pub(crate) const SETTINGS_DIALOG_MOST: f32 = 560.0;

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
    let groups: Vec<View<M>> = sections.into_iter().map(Into::into).collect();
    let sides = |sides: f32| Insets {
        top: 0.0,
        right: sides,
        bottom: PAGE_ENDS,
        left: sides,
    };
    Sections(
        crate::overlay![
            crate::view::form(
                PAGE_MOST - 2.0 * PAGE_SIDES,
                column(groups).spacing(PAGE_SPACING),
            )
            .margin(sides(PAGE_SIDES))
            .below_width(NARROW_PAGE, empty().margin(sides(NARROW_PAGE_SIDES)))
        ]
        .align(Align::Center, Align::Fill)
        .into(),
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

enum SettingsPage<M> {
    Sections {
        name: String,
        sections: Vec<Section<M>>,
    },
    Scroll {
        name: String,
        scroll: Box<crate::Scroll<M>>,
    },
}

type OnShow<M> = Rc<dyn Fn(usize) -> M>;
type OnSearch<M> = Rc<dyn Fn(String) -> M>;

impl<M> SettingsPage<M> {
    fn name(&self) -> &str {
        match self {
            Self::Sections { name, .. } | Self::Scroll { name, .. } => name,
        }
    }
}

/// A tabbed settings dialog, from [`settings_dialog`]. Switches pages
/// internally by default (no app tab-index state required), or can be
/// controlled via [`Self::shown`], with optional built-in search via
/// [`Self::search`].
#[must_use]
pub struct SettingsDialog<M> {
    sheet: View<M>,
    title: String,
    close: M,
    pages: Vec<SettingsPage<M>>,
    controlled: Option<(usize, OnShow<M>)>,
    search: Option<(String, OnSearch<M>)>,
    subpage: Option<(String, M, View<M>)>,
    width: f32,
    max_height: f32,
    scrim: bool,
}

/// A settings dialog titled `title`, closed by its header button, Escape, or
/// scrim telling `close`. Add pages with [`SettingsDialog::page`] or
/// [`SettingsDialog::page_scroll`].
#[track_caller]
pub fn settings_dialog<M: Clone + 'static>(
    title: impl Into<String>,
    close: M,
) -> SettingsDialog<M> {
    SettingsDialog {
        sheet: crate::dialog::modal_sheet(SETTINGS_DIALOG_WIDTH),
        title: title.into(),
        close,
        pages: Vec::new(),
        controlled: None,
        search: None,
        subpage: None,
        width: SETTINGS_DIALOG_WIDTH,
        max_height: SETTINGS_DIALOG_MOST,
        scrim: true,
    }
}

impl<M: Clone + 'static> SettingsDialog<M> {
    /// Adds a named page made of preference [`Section`]s (searchable when
    /// [`Self::search`] is enabled).
    pub fn page(
        mut self,
        name: impl Into<String>,
        sections: impl IntoIterator<Item = Section<M>>,
    ) -> Self {
        self.pages.push(SettingsPage::Sections {
            name: name.into(),
            sections: sections.into_iter().collect(),
        });
        self
    }

    /// Adds a named page with custom scrolled content.
    pub fn page_scroll(mut self, name: impl Into<String>, scroll: crate::Scroll<M>) -> Self {
        self.pages.push(SettingsPage::Scroll {
            name: name.into(),
            scroll: Box::new(scroll),
        });
        self
    }

    /// Controls which page index is shown from component state, telling
    /// `on_show` when another tab is chosen. Omit for uncontrolled tab
    /// switching inside the retained tree.
    pub fn shown(mut self, index: usize, on_show: impl Fn(usize) -> M + 'static) -> Self {
        self.controlled = Some((index, Rc::new(on_show)));
        self
    }

    /// Adds a search bar at the top of the settings dialog that filters
    /// sections across all pages by title, description, or row text.
    pub fn search(
        mut self,
        query: impl Into<String>,
        on_search: impl Fn(String) -> M + 'static,
    ) -> Self {
        self.search = Some((query.into(), Rc::new(on_search)));
        self
    }

    /// Overrides the dialog width (default 640 px).
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into().0;
        self
    }

    /// Overrides the maximum scrolled page height (default 560 px).
    pub fn max_height(mut self, max_height: impl Into<Length>) -> Self {
        self.max_height = max_height.into().0;
        self
    }

    /// Pushes a subpage over the settings tabs, sliding horizontally on
    /// [`Spring::SMOOTH`]. Clicking its back button, swiping back, or pressing
    /// Escape / Alt+Left tells `on_back`.
    pub fn subpage(
        mut self,
        title: impl Into<String>,
        on_back: M,
        content: impl IntoView<M>,
    ) -> Self {
        self.subpage = Some((title.into(), on_back, content.into()));
        self
    }

    /// Omits the backdrop scrim behind the dialog sheet.
    pub fn no_scrim(mut self) -> Self {
        self.scrim = false;
        self
    }
}

fn view_matches<M>(view: &mut View<M>, needle: &str, style: &Style) -> bool {
    use crate::view::{Boxed, Kind};
    if view
        .handlers
        .get()
        .and_then(|h| h.access.as_deref())
        .is_some_and(|a| {
            a.name
                .as_deref()
                .is_some_and(|s| s.to_lowercase().contains(needle))
                || a.description
                    .as_deref()
                    .is_some_and(|s| s.to_lowercase().contains(needle))
        })
    {
        return true;
    }
    if matches!(view.kind, Kind::Styled(_))
        && let Kind::Styled(make) = std::mem::replace(&mut view.kind, Kind::Empty)
    {
        view.kind = Kind::Overlay(vec![make(style)]);
    }
    let any =
        |children: &mut [View<M>]| children.iter_mut().any(|c| view_matches(c, needle, style));
    match &mut view.kind {
        Kind::Label(text) => text.text.to_lowercase().contains(needle),
        Kind::Boxed(Boxed { children, .. })
        | Kind::Overlay(children)
        | Kind::Centred(children)
        | Kind::Form(_, children) => any(children),
        Kind::Grid(grid) => any(&mut grid.children),
        Kind::Columns(columns) => any(&mut columns.children),
        Kind::Wrap(wrap) => any(&mut wrap.children),
        Kind::Stack(stack) => any(&mut stack.children),
        Kind::Scroll(scroll) => {
            view_matches(&mut scroll.content, needle, style)
                || scroll
                    .pinned
                    .as_deref_mut()
                    .is_some_and(|header| view_matches(header, needle, style))
        }
        Kind::Marquee(child, _) => view_matches(child, needle, style),
        Kind::Styled(_) => unreachable!("styled views are materialized above"),
        Kind::Entry(entry) => {
            entry.placeholder.to_lowercase().contains(needle)
                || (!entry.secret && entry.text.as_str().to_lowercase().contains(needle))
        }
        Kind::LazyGrid(_)
        | Kind::LazyList(_)
        | Kind::Icon(_)
        | Kind::Picture(_)
        | Kind::Spinner
        | Kind::Path(_)
        | Kind::Levels(_)
        | Kind::Empty
        | Kind::Kept(_) => false,
    }
}

fn section_matches<M>(sec: &mut Section<M>, needle: &str, style: &Style) -> bool {
    sec.title.to_lowercase().contains(needle)
        || sec.description.to_lowercase().contains(needle)
        || sec.items.iter_mut().any(|item| match item {
            SectionItem::Rows(rows) => rows
                .iter_mut()
                .any(|view| view_matches(view, needle, style)),
            SectionItem::View(view) => view_matches(view, needle, style),
        })
}

fn owned_tab_switcher<M: 'static>(names: &[String], active: usize) -> View<M> {
    let tabs: Vec<View<M>> = names
        .iter()
        .enumerate()
        .map(|(at, name)| {
            let tab = crate::button::button(name.clone());
            let tab = if at == active { tab } else { tab.flat() };
            let mut view: View<M> = tab
                .role(Role::Tab)
                .accessible_name(name.clone())
                .selected(at == active)
                .key(at)
                .into();
            view.handlers_mut().switch_page = Some(crate::view::Key::of(at));
            view
        })
        .collect();
    crate::navigation::switcher_capsule(tabs)
}

impl<M: Clone + 'static> From<SettingsDialog<M>> for View<M> {
    fn from(settings: SettingsDialog<M>) -> Self {
        let SettingsDialog {
            sheet,
            title,
            close,
            pages,
            controlled,
            search,
            subpage,
            width,
            max_height,
            scrim,
        } = settings;
        let query = search
            .as_ref()
            .map(|(q, _)| q.trim().to_lowercase())
            .unwrap_or_default();
        let search_bar = search.map(|(text, on_search)| {
            crate::rows::search_entry(&text, "", move |typed| on_search(typed))
                .margin(Insets {
                    top: 8.0,
                    right: PAGE_SIDES,
                    bottom: 4.0,
                    left: PAGE_SIDES,
                })
                .key("search")
        });
        let body = if query.is_empty() {
            settings_tabs(pages, controlled, max_height)
        } else {
            settings_search(pages, query, max_height)
        };
        let main_view: View<M> = crate::column![..search_bar, body].key("main").into();
        let subpage_back = subpage.as_ref().map(|(_, back, _)| back.clone());
        let content: View<M> = match subpage {
            Some((sub_title, on_back, sub_content)) => {
                let back_btn =
                    crate::button::icon_button("go-previous-symbolic", crate::i18n::tr!("back"))
                        .flat()
                        .small()
                        .on_press(on_back.clone());
                let sub_header = crate::row![
                    back_btn,
                    label(sub_title)
                        .font(Font::HEADING)
                        .ellipsize()
                        .align(Align::Start, Align::Center)
                        .expand_width(),
                ]
                .spacing(8.0)
                .margin(Insets {
                    top: 6.0,
                    right: PAGE_SIDES,
                    bottom: 6.0,
                    left: PAGE_SIDES,
                });
                let sub_body = scroll(Axis::Down, sub_content)
                    .bar_ends_with_corners(
                        (0.0, crate::view::CornerClearance::None),
                        (
                            0.0,
                            crate::view::CornerClearance::Scaled(crate::dialog::SHEET_RADIUS),
                        ),
                    )
                    .max_content_size(max_height)
                    .expand();
                let sub_view: View<M> = crate::column![sub_header, sub_body].key("subpage").into();
                let turned_back = on_back.clone();
                crate::carousel(
                    Axis::Across,
                    [main_view.enabled(false).hidden_from_access(), sub_view],
                )
                .page(1)
                .on_page_changed(move |_| turned_back.clone())
                .shortcut("Escape", on_back.clone())
                .shortcut("<Alt>Left", on_back)
                .into()
            }
            None => crate::carousel(Axis::Across, [main_view]).page(0).into(),
        };
        let mut dlg = crate::dialog::dialog_on_sheet(sheet, title, close, content).width(width);
        if let Some(back) = subpage_back {
            dlg = dlg.on_escape(back);
        }
        if !scrim {
            dlg = dlg.no_scrim();
        }
        dlg.into()
    }
}

fn settings_search<M: 'static>(
    pages: Vec<SettingsPage<M>>,
    query: String,
    max_height: f32,
) -> View<M> {
    crate::view::with_style(move |style| -> View<M> {
        let mut matched: Vec<Section<M>> = Vec::new();
        for page in pages {
            if let SettingsPage::Sections { sections: secs, .. } = page {
                matched.extend(
                    secs.into_iter().filter_map(|mut sec| {
                        section_matches(&mut sec, &query, style).then_some(sec)
                    }),
                );
            }
        }
        if matched.is_empty() {
            crate::empty_state("edit-find-symbolic", crate::i18n::tr!("no-results"))
                .min_size(0.0, 220.0)
                .into()
        } else {
            sections(matched)
                .scrolled()
                .bar_ends_with_corners(
                    (0.0, crate::view::CornerClearance::None),
                    (
                        0.0,
                        crate::view::CornerClearance::Scaled(crate::dialog::SHEET_RADIUS),
                    ),
                )
                .max_content_size(max_height)
                .into()
        }
    })
}

fn settings_tabs<M: 'static>(
    pages: Vec<SettingsPage<M>>,
    controlled: Option<(usize, OnShow<M>)>,
    max_height: f32,
) -> View<M> {
    let several = pages.len() > 1;
    let names: Vec<String> = pages.iter().map(|p| p.name().to_owned()).collect();
    let sheet_end = (
        0.0,
        crate::view::CornerClearance::Scaled(crate::dialog::SHEET_RADIUS),
    );
    let page_views: Vec<(String, crate::Scroll<M>)> = pages
        .into_iter()
        .map(|page| match page {
            SettingsPage::Sections { name, sections: s } => (
                name,
                sections(s)
                    .scrolled()
                    .bar_ends_with_corners((0.0, crate::view::CornerClearance::None), sheet_end),
            ),
            SettingsPage::Scroll { name, scroll } => (
                name,
                (*scroll)
                    .bar_ends_with_corners((0.0, crate::view::CornerClearance::None), sheet_end),
            ),
        })
        .collect();
    if let Some((shown, on_show)) = controlled {
        let shown_name = names.get(shown).cloned().unwrap_or_default();
        let stack = crate::stack(
            shown_name,
            page_views
                .into_iter()
                .map(|(name, page)| page.max_content_size(max_height).key(name)),
        )
        .crossfade(Spring::QUICK)
        .expand();
        crate::column![
            ..several.then(|| crate::view_switcher(names, shown, move |i| on_show(i))
                .align(Align::Center, Align::Start)
                .margin(Insets {
                    top: 8.0,
                    ..Insets::default()
                })),
            stack,
        ]
        .into()
    } else if several {
        let tabbed = page_views.into_iter().enumerate().map(|(at, (_, page))| {
            crate::column![
                owned_tab_switcher(&names, at)
                    .align(Align::Center, Align::Start)
                    .margin(Insets {
                        top: 8.0,
                        ..Insets::default()
                    }),
                page.max_content_size(max_height).expand(),
            ]
            .key(at)
        });
        crate::view::owned_tabs_stack(0_usize, tabbed)
            .crossfade(Spring::QUICK)
            .expand()
            .into()
    } else {
        page_views
            .into_iter()
            .next()
            .map_or_else(crate::empty, |(_, page)| {
                View::from(page.max_content_size(max_height).expand())
            })
    }
}

impl<M: Clone + 'static> IntoView<M> for SettingsDialog<M> {}

impl<M: Clone + 'static> Widget for SettingsDialog<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            sheet: change(self.sheet),
            ..self
        }
    }
}

enum SectionItem<M> {
    Rows(Vec<View<M>>),
    View(Box<View<M>>),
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
    items: Vec<SectionItem<M>>,
    unboxed: bool,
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
        items: Vec::new(),
        unboxed: false,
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

    /// Leaves row groups in this section directly on the surface without a
    /// card box or rim. Boxed groups are the default, including inside
    /// dialogs; use `unboxed` only for specific surfaces such as a sidebar
    /// panel where a second box would compete with the panel itself.
    pub fn unboxed(mut self) -> Self {
        self.unboxed = true;
        self
    }

    /// `rows` on a card (or unboxed when [`Self::unboxed`] is set), under what
    /// it holds already.
    #[track_caller]
    pub fn rows(mut self, rows: impl IntoIterator<Item = impl IntoView<M>>) -> Self {
        self.items.push(SectionItem::Rows(
            rows.into_iter().map(Into::into).collect(),
        ));
        self
    }

    /// A view under what it holds already.
    pub fn content(mut self, content: impl IntoView<M>) -> Self {
        self.items.push(SectionItem::View(Box::new(content.into())));
        self
    }

    /// Views under what it holds already.
    pub fn contents(mut self, contents: impl IntoIterator<Item = impl IntoView<M>>) -> Self {
        self.items.extend(
            contents
                .into_iter()
                .map(|c| SectionItem::View(Box::new(c.into()))),
        );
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
            items,
            unboxed,
        } = section;
        let access = column.handlers.access_mut();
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
        parts.extend(items.into_iter().map(|item| {
            let mut content: View<M> = match item {
                SectionItem::Rows(rows) => {
                    let list = crate::card_list(rows);
                    if unboxed {
                        list.unboxed().into()
                    } else {
                        list.into()
                    }
                }
                SectionItem::View(view) => *view,
            };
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
        let view: View<()> = settings_dialog("Settings", ())
            .page_scroll("Short", page(1))
            .page_scroll("Long", page(6))
            .shown(shown, |_| ())
            .no_scrim()
            .into();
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
    fn settings_dialog_switches_tabs_uncontrolled_and_filters_by_search() {
        use crate::{
            Context,
            rows::list_row,
            surface::{Component, Surface, WindowOptions, window},
            testing::Driver,
        };

        struct Host {
            query: String,
        }

        impl Component for Host {
            type Message = Option<String>;

            fn update(&mut self, msg: Option<String>) {
                if let Some(q) = msg {
                    self.query = q;
                }
            }

            fn view(&self, _: &Context) -> Vec<Surface<Option<String>>> {
                let dlg = settings_dialog("Preferences", None)
                    .page("General", [section("Appearance").rows([list_row("Theme")])])
                    .page("Network", [section("Proxy").rows([list_row("HTTP Proxy")])])
                    .search(self.query.clone(), Some);
                vec![window("prefs", WindowOptions::default(), dlg)]
            }
        }

        let mut driver = Driver::new(|_| Host {
            query: String::new(),
        });
        assert!(driver.shows("Theme"));
        assert!(!driver.shows("HTTP Proxy"));
        driver.press("Network");
        assert!(driver.shows("HTTP Proxy"));
        assert!(!driver.shows("Theme"));

        driver.send(Some("theme".to_owned()));
        assert!(driver.shows("Theme"));
        assert!(!driver.shows("HTTP Proxy"));

        driver.send(Some("nonexistent-setting".to_owned()));
        assert!(!driver.shows("Theme"));
        assert!(!driver.shows("HTTP Proxy"));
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

    #[test]
    fn settings_dialog_subpage_slides_in_and_returns_on_back() {
        use crate::{
            Context,
            rows::list_row,
            surface::{Component, Surface, WindowOptions, window},
            testing::Driver,
        };

        #[derive(Clone)]
        enum Msg {
            OpenSub,
            Back,
            Close,
        }

        struct Host {
            sub: bool,
        }

        impl Component for Host {
            type Message = Msg;

            fn update(&mut self, msg: Msg) {
                match msg {
                    Msg::OpenSub => self.sub = true,
                    Msg::Back => self.sub = false,
                    Msg::Close => {}
                }
            }

            fn view(&self, _: &Context) -> Vec<Surface<Msg>> {
                let mut dlg = settings_dialog("Preferences", Msg::Close).page(
                    "General",
                    [section("Advanced").rows([list_row("Proxy").on_press(Msg::OpenSub)])],
                );
                if self.sub {
                    dlg = dlg.subpage("Proxy", Msg::Back, label("Proxy details"));
                }
                vec![window("prefs", WindowOptions::default(), dlg)]
            }
        }

        let mut driver = Driver::new(|_| Host { sub: false });
        assert!(driver.shows("Proxy"));
        assert!(!driver.shows("Proxy details"));
        driver.press("Proxy");
        assert!(driver.shows("Proxy details"));
        driver.press(&crate::i18n::tr!("back"));
        assert!(!driver.shows("Proxy details"));
    }

    #[test]
    fn settings_dialog_subpage_escape_goes_back_even_when_header_close_is_focused() {
        use meridian_style::{Choices, Style};
        use meridian_text::Typesetter;

        use crate::{
            focus::Focus,
            view::{Keystroke, Keysym, Modifiers},
        };

        #[derive(Debug, Clone, PartialEq, Eq)]
        enum Msg {
            Back,
            Close,
        }

        fn find_close(node: &crate::tree::Node<Msg>) -> Option<meridian_canvas::NodeId> {
            if node.key == Some(crate::view::Key::of("close")) {
                return crate::input::id_of(node);
            }
            node.children.iter().find_map(find_close)
        }

        let view: View<Msg> = settings_dialog("Preferences", Msg::Close)
            .page("General", [section("Advanced").rows([label("Item")])])
            .subpage("Proxy", Msg::Back, label("Proxy details"))
            .into();
        let mut root = crate::draw::drawn(
            view.styled_in(&Style::new(Choices::default())),
            640.0,
            480.0,
        );
        let close_id = find_close(&root).expect("dialog header close button drawn");
        let mut focus = Focus::default();
        focus.keyboard(true);
        focus.focus_on(close_id);
        let mut typesetter = Typesetter::default();
        let mut told = Vec::new();
        let escape = Keystroke {
            keysym: Keysym::Escape,
            plain: Keysym::Escape,
            text: String::new(),
            modifiers: Modifiers::default(),
            pressed: true,
            repeat: false,
            keycode: 0,
            latin_keysym: None,
        };
        focus.key(&mut root, &escape, &mut typesetter, &mut told);
        assert_eq!(told, vec![Msg::Back]);
    }

    #[test]
    fn sidebar_and_card_list_scrollbars_clear_scaled_corners() {
        use meridian_style::{Choices, Style};

        for scale in [0.0, 0.5, 1.0, 1.5, 2.0] {
            let style = Style::new(Choices {
                corner_scale: scale,
                ..Choices::default()
            });
            let sb: View<()> = sidebar([(
                sidebar_title("Section"),
                vec![sidebar_item("user-home-symbolic", "Home", true, ())],
            )])
            .into();
            let sb_node = crate::draw::drawn(sb.styled_in(&style), 240.0, 300.0);
            let sb_scroll = crate::draw::find_scroll(&sb_node).expect("sidebar scroll");
            assert!(
                (sb_scroll.bar_ends.1 - crate::app_window::panel_radius(&style)).abs() < 1e-4,
                "scale={scale}: sidebar bar_ends {:?}",
                sb_scroll.bar_ends
            );

            let list: View<()> = crate::card_list([crate::list_row("Row")])
                .scrolled(120.0)
                .into();
            let list_node = crate::draw::drawn(list.styled_in(&style), 300.0, 200.0);
            let list_scroll = crate::draw::find_scroll(&list_node).expect("card list scroll");
            let expected = crate::controls::LIST_RADIUS * scale;
            assert!(
                (list_scroll.bar_ends.0 - expected).abs() < 1e-4
                    && (list_scroll.bar_ends.1 - expected).abs() < 1e-4,
                "scale={scale}: card list bar_ends {:?} expected {expected}",
                list_scroll.bar_ends
            );
        }
    }

    #[test]
    fn sidebar_reordered_keyed_items_glide_on_spring_swift() {
        use crate::draw::{Ids, drawn_with};
        use crate::tree::{Node, Place};
        use meridian_canvas::{Channel, Curve, Edit};
        use meridian_motion::Spring;
        use meridian_text::Typesetter;

        // Scroll -> column(sections) -> section column -> [title, item0, item1, item2]
        fn items_of(node: &Node<()>) -> &[Node<()>] {
            &node.children[0].children[0].children[1..]
        }

        let build = |names: &[&str]| -> View<()> {
            let rows = names
                .iter()
                .map(|&name| sidebar_item("folder-symbolic", name, false, ()).key(("bm", name)))
                .collect();
            sidebar([(sidebar_title("Bookmarks").key("sec-bookmarks"), rows)]).into()
        };

        let area = Place {
            x: 0.0,
            y: 0.0,
            width: 240.0,
            height: 300.0,
        };
        let mut typesetter = Typesetter::default();
        let mut ids = Ids::default();
        let mut root = Node::new(build(&["First", "Second", "Third"]));
        let mut edits = Vec::new();
        root.allocate(area, &mut typesetter);
        drawn_with(&mut root, &mut typesetter, &mut ids, &mut edits);

        let initial_groups: Vec<_> = items_of(&root)
            .iter()
            .map(|n| n.sent.group.as_ref().map(|(id, _)| *id))
            .collect();
        assert_eq!(initial_groups.len(), 3);

        let mut gone = Vec::new();
        root.update(build(&["Second", "First", "Third"]), &mut gone);
        edits.clear();
        root.allocate(area, &mut typesetter);
        drawn_with(&mut root, &mut typesetter, &mut ids, &mut edits);

        let moved = items_of(&root);
        assert_eq!(
            moved[0].sent.group.as_ref().map(|(id, _)| *id),
            initial_groups[1]
        );
        assert_eq!(
            moved[1].sent.group.as_ref().map(|(id, _)| *id),
            initial_groups[0]
        );

        let swift = Spring::SWIFT.response as f32;
        for group in [initial_groups[0].unwrap(), initial_groups[1].unwrap()] {
            assert!(
                edits.iter().any(|edit| matches!(
                    edit,
                    Edit::Animate(anim)
                        if anim.node == group
                            && anim.channel == Channel::Translation
                            && matches!(anim.curve, Curve::Spring { response } if (response - swift).abs() < 1e-4)
                )),
                "reordered sidebar row must glide on Spring::SWIFT Translation"
            );
        }
    }

    #[test]
    fn settings_dialog_subpage_hides_main_page_from_focus_and_access() {
        use meridian_style::{Choices, Style};

        use crate::{
            access::{self, Role},
            button,
            rows::list_row,
        };

        #[derive(Debug, Clone, PartialEq, Eq)]
        enum Msg {
            Main,
            Sub,
            Back,
            Close,
        }

        let view: View<Msg> = settings_dialog("Preferences", Msg::Close)
            .page(
                "General",
                [section("Advanced").rows([list_row("Main Row").on_press(Msg::Main)])],
            )
            .subpage("Proxy", Msg::Back, button("Sub Action").on_press(Msg::Sub))
            .into();
        let mut root = crate::draw::drawn(
            view.styled_in(&Style::new(Choices::default())),
            640.0,
            480.0,
        );
        let update = access::tree(&root, (Role::Window, ""), None, &[]);
        let labels: Vec<&str> = update.nodes.iter().filter_map(|(_, n)| n.label()).collect();
        assert!(labels.contains(&"Sub Action"));
        assert!(
            !labels.contains(&"Main Row"),
            "off-screen main settings page must be hidden from AccessKit: {labels:?}"
        );

        let told = crate::navigation::tab_and_activate(&mut root, 8);
        assert!(
            told.contains(&Msg::Sub),
            "subpage action must remain focusable"
        );
        assert!(
            !told.contains(&Msg::Main),
            "off-screen main settings page must not be Tab-focusable: {told:?}"
        );
    }

    #[test]
    fn settings_dialog_search_traverses_wrap_box_and_styled_views() {
        use crate::{
            Context,
            surface::{Component, Surface, WindowOptions, window},
            testing::Driver,
        };

        struct Host {
            query: String,
        }

        impl Component for Host {
            type Message = Option<String>;

            fn update(&mut self, msg: Option<String>) {
                if let Some(q) = msg {
                    self.query = q;
                }
            }

            fn view(&self, _: &Context) -> Vec<Surface<Option<String>>> {
                let dlg = settings_dialog("Preferences", None)
                    .page(
                        "General",
                        [
                            section("Tags")
                                .content(crate::wrap_box![label("Alpha"), label("Experimental")]),
                            section("Badges").content(crate::with_style(|_| label("Styled Badge"))),
                            section("Nested").content(crate::with_style(|_| {
                                crate::wrap_box![crate::with_style(|_| label("Nested Pill"))]
                            })),
                            section("Other").content(label("Plain Row")),
                        ],
                    )
                    .search(self.query.clone(), Some);
                vec![window("prefs", WindowOptions::default(), dlg)]
            }
        }

        let mut driver = Driver::new(|_| Host {
            query: String::new(),
        });

        driver.send(Some("experimental".to_owned()));
        assert!(
            driver.shows("Experimental"),
            "SettingsDialog search must match labels inside wrap_box!"
        );
        assert!(!driver.shows("Plain Row"));

        driver.send(Some("styled badge".to_owned()));
        assert!(
            driver.shows("Styled Badge"),
            "SettingsDialog search must match labels inside with_style"
        );
        assert!(!driver.shows("Plain Row"));

        driver.send(Some("nested pill".to_owned()));
        assert!(
            driver.shows("Nested Pill"),
            "SettingsDialog search must match nested styled and wrap_box labels"
        );
        assert!(!driver.shows("Plain Row"));
    }
}
