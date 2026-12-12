use std::rc::Rc;

use meridian_text::Font;

use crate::{
    WidgetInput, WidgetLayout, WidgetLook, WidgetMotion,
    button::{Button, icon_button},
    i18n::tr,
    menu::{MenuItem, menu, submenu},
    navigation,
    preferences::WindowButton,
    view::{Align, Boxed, Insets, Kind, Side, Sink, View, Widget, empty, label},
    window_buttons::{Backdrop, window_buttons_sink},
};

use super::{
    AppWindowMessage, MIDDLE_LEAST, PANEL_SIDES, Page, SLIDE, TITLE_SIDES, TOOLBAR_SPACING,
    chrome::Chrome, page::Submenu,
};

/// A widget that can sit in a page's toolbar ([`Page::leading`],
/// [`Page::action`], or [`Body::action`](super::Body::action)). [`Button`] is
/// styled for the toolbar automatically; other widgets such as segmented
/// toggles or fields are placed as given.
pub trait ToolbarItem<M> {
    /// Converts this widget into a toolbar-ready [`View`].
    fn into_toolbar_item(self) -> View<M>;
}

impl<M> ToolbarItem<M> for Button<M> {
    fn into_toolbar_item(self) -> View<M> {
        self.on_toolbar().into()
    }
}

impl<M> ToolbarItem<M> for View<M> {
    fn into_toolbar_item(self) -> View<M> {
        self
    }
}

impl<M> ToolbarItem<M> for crate::widgets::Row<M> {
    fn into_toolbar_item(self) -> View<M> {
        self.into()
    }
}

impl<M> ToolbarItem<M> for crate::widgets::Column<M> {
    fn into_toolbar_item(self) -> View<M> {
        self.into()
    }
}

impl<M: 'static> ToolbarItem<M> for crate::rows::SearchEntry<M> {
    fn into_toolbar_item(self) -> View<M> {
        self.into()
    }
}

impl<M: 'static> ToolbarItem<M> for crate::rows::Dropdown<M> {
    fn into_toolbar_item(self) -> View<M> {
        self.flat().into()
    }
}

impl<M> ToolbarItem<M> for crate::widgets::Entry<M> {
    fn into_toolbar_item(self) -> View<M> {
        self.into()
    }
}

impl<M> ToolbarItem<M> for crate::widgets::Label<M> {
    fn into_toolbar_item(self) -> View<M> {
        self.into()
    }
}

impl<M> ToolbarItem<M> for crate::widgets::Icon<M> {
    fn into_toolbar_item(self) -> View<M> {
        self.into()
    }
}

impl<M> ToolbarItem<M> for crate::widgets::Stack<M> {
    fn into_toolbar_item(self) -> View<M> {
        self.into()
    }
}

impl<M> ToolbarItem<M> for crate::widgets::Overlay<M> {
    fn into_toolbar_item(self) -> View<M> {
        self.into()
    }
}

fn item_of<M: Clone>(button: &View<M>) -> Option<MenuItem<M>> {
    let handlers = button.handlers.get()?;
    if handlers.opens_popover {
        return None;
    }
    let pressed = handlers.press.clone()?;
    let name = handlers
        .access
        .as_ref()
        .and_then(|access| access.name.clone())
        .or_else(|| first_label(button))?;
    Some(MenuItem::new(name, pressed).enabled(!handlers.insensitive))
}

fn first_label<M>(view: &View<M>) -> Option<String> {
    match &view.kind {
        Kind::Label(text) if !text.text.is_empty() => Some(text.text.clone()),
        Kind::Boxed(Boxed { children, .. })
        | Kind::Overlay(children)
        | Kind::Centred(children)
        | Kind::Form(_, children) => children.iter().find_map(first_label),
        Kind::Stack(stack) => stack.children.iter().find_map(first_label),
        Kind::Grid(grid) => grid.children.iter().find_map(first_label),
        Kind::Columns(columns) => columns.children.iter().find_map(first_label),
        _ => None,
    }
}

impl<M: Clone + 'static> Chrome<'_, M> {
    #[track_caller]
    fn circles(&self, buttons: &[WindowButton], backdrop: Backdrop) -> Option<View<M>> {
        self.window
            .shown_of(buttons)
            .next()
            .is_some()
            .then(|| window_buttons_sink(buttons, self.window.state, &self.close, backdrop))
    }

    #[track_caller]
    fn start(&self, backdrop: Backdrop) -> Option<View<M>> {
        self.circles(&self.window.layout.start, backdrop)
    }

    #[track_caller]
    fn end(&self, backdrop: Backdrop) -> Option<View<M>> {
        (!self.end_on_info)
            .then(|| self.circles(&self.window.layout.end, backdrop))
            .flatten()
    }

    #[track_caller]
    pub(super) fn info_top(&self, floating: bool, away: &Sink<M>) -> Option<View<M>> {
        if let Some(end) = self
            .end_on_info
            .then(|| self.circles(&self.window.layout.end, Backdrop::Flat(None)))
            .flatten()
        {
            return Some(
                crate::row![empty().expand_width(), end]
                    .margin(Insets {
                        right: PANEL_SIDES,
                        ..Insets::default()
                    })
                    .min_size(0.0, navigation::capsule_height())
                    .window_handle()
                    .into(),
            );
        }
        floating.then(|| {
            let close = crate::window_buttons::close_button_sink(away.clone())
                .align(Align::End, Align::Center)
                .key("info-close");
            crate::row![empty().expand_width(), close]
                .margin(Insets {
                    right: PANEL_SIDES,
                    ..Insets::default()
                })
                .min_size(0.0, navigation::capsule_height())
                .window_handle()
                .into()
        })
    }

    #[track_caller]
    fn menu_button(&self, page: Vec<MenuItem<M>>, shown: Option<Submenu<M>>) -> View<M> {
        let told = &self.told;
        let mut button: View<M> = icon_button("view-more-horizontal-symbolic", tr!("window-menu"))
            .on_toolbar()
            .key("menu")
            .into();
        let handlers = button.handlers_mut();
        handlers.opens_popover = true;
        if self.window.default_shortcuts.get() && !self.window.app_overrides_shortcut("F10") {
            handlers.opened_by = Some("F10".to_owned());
        }
        let about = tr!("about-name", name = &self.window.about.name);
        let mut sections: Vec<Vec<MenuItem<M>>> =
            (!page.is_empty()).then_some(page).into_iter().collect();
        sections.extend(self.menu.take());
        if self.show_window_menu {
            let (sidebar, info) = self.sidebars;
            let sidebar = sidebar.map(|shown| {
                let name = if shown {
                    tr!("hide-sidebar")
                } else {
                    tr!("show-sidebar")
                };
                MenuItem::with_sink(name, self.sidebar_toggle.clone())
            });
            let info = info.map(|shown| {
                let name = if shown {
                    tr!("hide-details")
                } else {
                    tr!("show-details")
                };
                MenuItem::with_sink(name, self.info_toggle.clone())
            });
            let shortcuts = MenuItem::with_sink(
                tr!("keyboard-shortcuts"),
                told.sink(AppWindowMessage::Shortcuts),
            );
            sections.push(
                sidebar
                    .into_iter()
                    .chain(info)
                    .chain([shortcuts])
                    .chain([MenuItem::with_sink(
                        about,
                        told.sink(AppWindowMessage::About),
                    )])
                    .collect(),
            );
        }
        let footer = self.menu_footer.take();
        if !footer.is_empty() {
            sections.push(footer);
        } else if self.show_window_menu
            && let Some(quit) = &self.window.quit
        {
            sections.push(vec![MenuItem::with_sink(
                tr!("quit"),
                Sink::Run(Rc::clone(quit)),
            )]);
        }
        match shown {
            Some(shown) => button.owned_popover(
                Side::Bottom,
                submenu(shown.title, shown.back.clone(), shown.sections),
                Some(shown.back),
            ),
            None => button.owned_popover(Side::Bottom, menu(sections), None),
        }
    }

    fn has_app_menu(&self) -> bool {
        self.menu.borrow().iter().any(|section| !section.is_empty())
            || !self.menu_footer.borrow().is_empty()
    }

    #[track_caller]
    pub(super) fn panel_top(&self) -> Option<View<M>> {
        let start = self.start(Backdrop::Flat(None));
        let leading = self.leading.take();
        let title = self.panel_title.take();
        let actions = self.actions.take();
        if start.is_none() && leading.is_empty() && title.is_none() && actions.is_empty() {
            return None;
        }
        let leading = (!leading.is_empty())
            .then(|| View::from(crate::row(leading).spacing(navigation::CAPSULE_ROOM)));
        let actions = (!actions.is_empty())
            .then(|| View::from(crate::row(actions).spacing(navigation::CAPSULE_ROOM)));
        let centered = |part: View<M>| part.align(Align::Start, Align::Center);
        let top: View<M> = match title {
            Some(title) => {
                let start_lane =
                    Self::lane(vec![(start, "start"), (leading, "leading")], Align::Start);
                let middle = label(title)
                    .font(Font::HEADING)
                    .ellipsize()
                    .align(Align::Center, Align::Center)
                    .margin(Insets::x(TOOLBAR_SPACING))
                    .key("panel-title");
                let end_lane = Self::lane(vec![(actions, "actions")], Align::End);
                crate::centered_row(start_lane, middle, end_lane)
            }
            None => crate::row![
                ..start.into_iter().map(centered),
                ..leading.into_iter().map(centered),
                empty().expand_width(),
                ..actions.into_iter().map(centered),
            ]
            .spacing(TOOLBAR_SPACING)
            .into(),
        };
        Some(
            top.margin(Insets::x(PANEL_SIDES))
                .min_size(0.0, navigation::capsule_height())
                .window_handle()
                .key("panel-top"),
        )
    }

    #[track_caller]
    pub(super) fn narrow_list_top(&self) -> View<M> {
        let inset = self.window.inset();
        let start = self.start(Backdrop::Flat(None));
        let left = if start.is_some() {
            inset + PANEL_SIDES
        } else {
            inset
        };
        let end = self.end(Backdrop::Flat(None));
        let right = if end.is_some() {
            inset + PANEL_SIDES
        } else {
            inset
        };
        let leading = self.leading.take();
        let leading = (!leading.is_empty()).then(|| navigation::capsule(leading));
        let title = self.panel_title.take();
        let actions = self.actions.take();
        let actions = (!actions.is_empty()).then(|| navigation::capsule(actions));
        let menu = (self.show_window_menu || self.has_app_menu())
            .then(|| navigation::capsule([self.menu_button(Vec::new(), None)]));
        let leading_lane = Self::lane(vec![(start, "start"), (leading, "leading")], Align::Start);
        let trailing_lane = Self::lane(
            vec![(actions, "actions"), (menu, "trailing"), (end, "end")],
            Align::End,
        );
        let middle = Self::title(title, None)
            .align(Align::Center, Align::Center)
            .margin(Insets::x(TOOLBAR_SPACING))
            .key("list-title");
        crate::centered_row(leading_lane, middle, trailing_lane)
            .margin(Insets {
                top: inset,
                right,
                bottom: 0.0,
                left,
            })
            .min_size(0.0, navigation::capsule_height())
            .align(Align::Fill, Align::Start)
            .window_handle()
            .key("narrow-list-top")
    }

    #[track_caller]
    fn lane(parts: Vec<(Option<View<M>>, &'static str)>, align: Align) -> View<M> {
        let parts = parts
            .into_iter()
            .filter_map(|(part, key)| Some(part?.key(key)));
        View::from(crate::row(parts).spacing(TOOLBAR_SPACING)).align(align, Align::Center)
    }

    fn sidebar_button(&self) -> View<M> {
        let button: View<M> = self.sidebar_toggle.clone().attach_press(
            icon_button("sidebar-show-symbolic", tr!("show-sidebar"))
                .on_toolbar()
                .into(),
        );
        navigation::capsule([button])
    }

    fn leading_buttons(back: Option<M>, extra: Vec<View<M>>) -> Vec<View<M>> {
        let mut buttons = Vec::with_capacity(extra.len() + usize::from(back.is_some()));
        if let Some(back) = back {
            buttons.push(
                icon_button("go-previous-symbolic", tr!("back"))
                    .on_toolbar()
                    .on_press(back)
                    .key("back")
                    .into(),
            );
        }
        buttons.extend(extra);
        buttons
    }

    #[track_caller]
    fn trailing(
        &self,
        title: String,
        actions: Vec<View<M>>,
        (items, submenu): (Vec<MenuItem<M>>, Option<Submenu<M>>),
        menu: bool,
    ) -> [Option<View<M>>; 2] {
        let left_out = self
            .window
            .left_out
            .get(&title)
            .cloned()
            .unwrap_or_default();
        let mut moved = Vec::new();
        let count = actions.len();
        let actions: Vec<View<M>> = (actions.into_iter().enumerate())
            .map(
                |(at, action)| match menu.then(|| item_of(&action)).flatten() {
                    Some(item) => {
                        if left_out.contains(&at) {
                            moved.push(item);
                        }
                        action.overflow_priority(u32::try_from(count - 1 - at).unwrap_or(u32::MAX))
                    }
                    None => action,
                },
            )
            .collect();
        let items: Vec<MenuItem<M>> = moved.into_iter().chain(items).collect();
        let actions = (!actions.is_empty()).then(|| {
            let row = self.told.attach_overflow(
                crate::row(actions).spacing(navigation::CAPSULE_ROOM).into(),
                title,
            );
            navigation::pill(row, Insets::all(navigation::CAPSULE_ROOM)).collapse_when_empty()
        });
        let show_menu = menu
            && (self.show_window_menu
                || self.has_app_menu()
                || !items.is_empty()
                || submenu.is_some());
        let window_menu =
            show_menu.then(|| navigation::capsule([self.menu_button(items, submenu)]));
        [actions, window_menu]
    }

    #[track_caller]
    fn title(title: Option<String>, subtitle: Option<String>) -> View<M> {
        let Some(title) = title else {
            return empty();
        };
        let (content, room): (View<M>, Insets) = match subtitle.filter(|sub| !sub.is_empty()) {
            Some(sub) => (
                crate::column![
                    label(title)
                        .font(Font::HEADING)
                        .ellipsize()
                        .align(Align::Center, Align::Center),
                    label(sub)
                        .font(Font::SMALL)
                        .opacity(meridian_style::DIM)
                        .ellipsize()
                        .align(Align::Center, Align::Center),
                ]
                .align(Align::Center, Align::Center)
                .into(),
                Insets::xy(TITLE_SIDES, navigation::CAPSULE_ROOM),
            ),
            None => (
                label(title)
                    .font(Font::HEADING)
                    .ellipsize()
                    .align(Align::Center, Align::Center)
                    .into(),
                Insets::x(TITLE_SIDES),
            ),
        };
        navigation::pill(content, room)
    }

    #[track_caller]
    fn page_middle(
        middle: Option<View<M>>,
        title: Option<String>,
        subtitle: Option<String>,
    ) -> View<M> {
        let title = Self::title(title, subtitle);
        let middle = middle.unwrap_or(title);
        // One the page keyed keeps its key, which it may focus it by.
        let middle = match middle.key {
            Some(_) => middle,
            None => middle.key("title"),
        };
        // The middle keeps the lanes' spacing from them, however short of
        // room the toolbar is.
        (middle.align(Align::Center, Align::Center))
            .margin(Insets {
                left: TOOLBAR_SPACING,
                right: TOOLBAR_SPACING,
                ..Insets::default()
            })
            .shrink_limit(MIDDLE_LEAST)
    }

    #[track_caller]
    fn drop_cramped_switcher(&self, page: &mut Page<M>, toolbar_key: &str) -> bool {
        let has_switcher = page.toolbar_hidden != Some(true)
            && page.middle.as_ref().is_some_and(|v| v.layout.is_switcher);
        if has_switcher && self.window.switcher_dropped.contains_key(toolbar_key) {
            let switcher = page.middle.take().expect("checked above");
            let switcher_row = crate::overlay![switcher.align(Align::Center, Align::Start)]
                .margin(Insets {
                    top: 0.0,
                    right: TOOLBAR_SPACING,
                    bottom: 6.0,
                    left: TOOLBAR_SPACING,
                })
                .key("pinned-switcher")
                .into();
            page.pinned = Some(match page.pinned.take() {
                Some(existing) => crate::column![switcher_row, existing].into(),
                None => switcher_row,
            });
        }
        has_switcher
    }

    #[track_caller]
    pub(super) fn page_toolbar(
        &self,
        page: &mut Page<M>,
        start: bool,
        back: Option<M>,
        menu: bool,
        shows_sidebar: bool,
    ) -> (Option<View<M>>, f32) {
        // The window's buttons are three small circles off any pill, as far
        // in as on the panel's top row.
        let inset = self.window.inset();
        let toolbar = self.window.toolbar_height();
        let toolbar_key = page.title.clone().unwrap_or_default();
        let has_switcher = self.drop_cramped_switcher(page, &toolbar_key);
        let subtitle = page.subtitle.take();
        let has_subtitle = page.middle.is_none()
            && page.title.is_some()
            && subtitle.as_deref().is_some_and(|s| !s.is_empty());
        let bar_clearance = self.window.toolbar_height_for(&toolbar_key, has_subtitle);
        let docked_start = !start;
        let backdrop = if page.under_toolbar {
            Backdrop::Floating
        } else {
            Backdrop::Flat(page.background)
        };
        let start = start.then(|| self.start(backdrop)).flatten();
        let left = Self::edge_margin(start.is_some(), docked_start, inset);
        let end = self.end(backdrop);
        let right = Self::edge_margin(end.is_some(), self.end_on_info, inset);
        let leading = Self::leading_buttons(back, std::mem::take(&mut page.leading));
        let [actions, window_menu] = self.trailing(
            page.title.clone().unwrap_or_default(),
            std::mem::take(&mut page.actions),
            (std::mem::take(&mut page.menu), page.submenu.take()),
            menu,
        );
        let leading_capsule = (!leading.is_empty()).then(|| navigation::capsule(leading));
        let up = page.up.take().map(|up| navigation::capsule([up]));
        let sidebar = shows_sidebar.then(|| self.sidebar_button());
        let leading_lane = Self::lane(
            vec![
                (start, "start"),
                (sidebar, "sidebar"),
                (leading_capsule, "leading"),
                (up, "up"),
            ],
            Align::Start,
        );
        let trailing_lane = Self::lane(
            vec![
                (actions, "actions"),
                (window_menu, "trailing"),
                (end, "end"),
            ],
            Align::End,
        );
        let middle = Self::page_middle(page.middle.take(), page.title.clone(), subtitle);
        let mut bar = crate::centered_row(leading_lane, middle, trailing_lane)
            .margin(Insets {
                right,
                left,
                ..Insets::default()
            })
            .min_size(0.0, toolbar)
            .window_handle()
            .align(Align::Fill, Align::Start)
            .key("toolbar");
        bar.layout.padding = Insets::y(inset);
        let bar = self.told.attach_toolbar_size(bar, toolbar_key.clone());
        let bar = if has_switcher {
            self.told.attach_middle_fit(bar, toolbar_key)
        } else {
            bar
        };
        let bar = match page.toolbar_hidden {
            None => Some(bar),
            Some(false) => Some(bar.animate(SLIDE)),
            Some(true) => None,
        };
        (bar, bar_clearance)
    }

    fn edge_margin(has_window_buttons: bool, adjoins_docked_panel: bool, inset: f32) -> f32 {
        if has_window_buttons {
            inset + PANEL_SIDES
        } else if adjoins_docked_panel {
            inset.max(TOOLBAR_SPACING)
        } else {
            inset
        }
    }
}
