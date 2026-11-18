//! What every app's main window is: a panel floating inset at its side
//! when it has a sidebar or a list, and one at its other side for details
//! of what the page shows, its page under a toolbar floating over it, the
//! window's own buttons, a main menu with the app's keyboard shortcuts and
//! its about dialog, and the keys that close it.

use meridian_text::Font;
use std::{
    cell::{Cell, RefCell},
    hash::Hash,
    path::Path,
    rc::Rc,
    time::Duration,
};

use meridian_motion::Spring;
use meridian_style::{Tier, alpha};

use crate::{
    IntoView, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMotion,
    about::{About, about_dialog},
    app::{Sender, Surface, window},
    button::{Button, icon_button},
    controls,
    dialog::scrim,
    display::Display,
    i18n::tr,
    menu::{MenuItem, menu},
    navigation::{self, PillAction, capsule, large_title},
    paint,
    preferences::{ButtonLayout, Following, WindowButton},
    sender::NotOpened,
    shortcuts::{ShortcutSection, shortcuts_dialog},
    surface::{WindowOptions, WindowState},
    view::{
        Align, Axis, Fill, Insets, Keystroke, Modifiers, Paint, Placed, Side, View, Widget, empty,
        label, scroll,
    },
    window_buttons::window_buttons,
};

/// How tall the toolbar over a page is.
pub const TOOLBAR: f32 = 52.0;
pub(crate) const SPLIT_WIDTH: f32 = 720.0;
pub(crate) const FADE: f32 = 12.0;
/// How far down a page's content starts, to be clear of the toolbar while
/// the page rests at its top.
pub const UNDER_TOOLBAR: f32 = TOOLBAR + FADE;
/// How tall the row of a page's large title is on a phone, which is how
/// far the page scrolls before the title goes onto the toolbar.
pub(crate) const LARGE_TITLE: f32 = 48.0;
/// The share of the toolbar the page's color covers whole before it fades.
pub(crate) const SOLID: f32 = 0.6;
pub(crate) const VEIL: f32 = 0.7;
pub(crate) const CAPSULE: f32 = crate::button::SMALL + 2.0 * crate::navigation::CAPSULE_ROOM;
pub(crate) const TOOLBAR_SIDES: f32 = 12.0;
pub(crate) const TOOLBAR_SPACING: f32 = 8.0;
pub(crate) const INSET: f32 = 5.0;
pub(crate) const PANEL_RADIUS: f32 = 15.0;
/// The panel's top row: as tall as puts the window's buttons on the
/// toolbar's line, and room before them.
pub(crate) const PANEL_ROW: f32 = TOOLBAR - 2.0 * INSET;
pub(crate) const PANEL_SIDES: f32 = 13.0;
pub(crate) const SIDEBAR_SHARE: f32 = 0.25;
pub(crate) const SIDEBAR_LEAST: f32 = 200.0;
pub(crate) const SIDEBAR_MOST: f32 = 280.0;
pub(crate) const LIST_SHARE: f32 = 0.3;
pub(crate) const LIST_LEAST: f32 = 280.0;
pub(crate) const LIST_MOST: f32 = 380.0;
pub(crate) const PAGE_LEAST: f32 = 400.0;
pub(crate) const SLIDE: Spring = Spring::QUICK;
const TOAST_FOR: Duration = Duration::from_secs(5);
const SIDEBAR_KEY: &str = "F9";
const INFO_KEY: &str = "F8";

/// What an app's window is told of, through the message of the app's own
/// that carries it.
#[derive(Debug, Clone)]
pub enum AppWindowMessage {
    /// Which of the window's buttons go at its start and its end.
    Layout(ButtonLayout),
    State(WindowState),
    /// How wide and tall the window is laid out.
    Sized(f32, f32),
    /// The sidebar button, or its key, was pressed.
    Sidebar,
    /// The sidebar shown over the page was done with: a row picked, or a
    /// press beside it.
    SidebarAway,
    /// The info sidebar's key was pressed, or a button an app has for it.
    Info,
    /// The info sidebar shown over the page was done with.
    InfoAway,
    About,
    Shortcuts,
    /// The dialog shown was closed.
    Dismissed,
    /// A link of the about dialog was pressed.
    Open(String),
    /// Nothing opened the link or file the app asked to open.
    NotOpened(String),
    /// The toast telling so was closed.
    NotOpenedAway,
    /// Whether the window is on a display laid out as a phone's.
    Mobile(bool),
    /// The page of this title scrolled its large title under the toolbar,
    /// or back out.
    TitleUnder(String, bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    About,
    Shortcuts,
}

/// A page of an app's window: what it shows, under a toolbar holding its
/// title, a back button when it was opened from another page, and its
/// actions at the end.
pub struct Page<M> {
    content: View<M>,
    scrolled: bool,
    title: Option<String>,
    back: Option<M>,
    middle: Option<View<M>>,
    actions: Vec<View<M>>,
    pinned: Option<View<M>>,
    placed: Option<Rc<dyn Fn(Placed) -> M>>,
    pill: Option<View<M>>,
}

impl<M> Page<M> {
    /// A page showing `content`, which starts [`UNDER_TOOLBAR`] down to be
    /// clear of the toolbar while it rests at its top.
    pub fn new(content: impl IntoView<M>) -> Self {
        Self {
            content: content.into(),
            scrolled: false,
            title: None,
            back: None,
            middle: None,
            actions: Vec::new(),
            pinned: None,
            placed: None,
            pill: None,
        }
    }

    /// A page scrolling `content`, which starts clear of the toolbar while
    /// the page rests at its top. On a phone the page's title opens it,
    /// large, and goes onto the toolbar as it scrolls under it. Each title
    /// keeps a place of its own the page is scrolled to.
    pub fn scrolled(content: impl IntoView<M>) -> Self {
        Self {
            scrolled: true,
            ..Self::new(content)
        }
    }

    /// What the page is, never the app's name: a page that is all the app
    /// shows has none.
    #[must_use]
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// A back button telling `back`, which Escape and Alt+Left tell too.
    #[must_use]
    pub fn back(mut self, back: M) -> Self {
        self.back = Some(back);
        self
    }

    /// `view` in the middle of the toolbar, as a view switcher.
    #[must_use]
    pub fn middle(mut self, view: impl IntoView<M>) -> Self {
        self.middle = Some(view.into());
        self
    }

    /// `view` kept under the toolbar over what scrolls, as a group's header
    /// kept in sight while its rows still are.
    #[must_use]
    pub fn pinned(mut self, view: Option<View<M>>) -> Self {
        self.pinned = view;
        self
    }

    /// What `placed` makes of where the page's scrolled view is laid out,
    /// told as it shows and each time that changes: the frame the places
    /// of what scrolls in it are measured against.
    #[must_use]
    pub fn on_placed(mut self, placed: impl Fn(Placed) -> M + 'static) -> Self {
        self.placed = Some(Rc::new(placed));
        self
    }

    /// `button` at the toolbar's end, after those before it, on one
    /// capsule with them and the main menu where that is beside them; flat
    /// unless it is suggested or destructive.
    #[must_use]
    pub fn action(mut self, button: Button<M>) -> Self {
        self.actions.push(button.on_toolbar().into());
        self
    }

    /// `actions` on what is chosen on the page, on its
    /// [`navigation::action_pill`] at its bottom; what the page scrolls
    /// keeps room after it to come out from under the pill.
    #[must_use]
    pub fn action_pill(mut self, actions: impl IntoIterator<Item = PillAction<M>>) -> Self {
        self.pill = Some(navigation::action_pill(actions).key("pill"));
        self
    }
}

enum Panel<M> {
    Sidebar(View<M>),
    List {
        list: View<M>,
        back: M,
    },
}

/// What an app's window shows.
pub struct Body<M> {
    panel: Option<Panel<M>>,
    page: Option<Page<M>>,
    menu: Vec<Vec<MenuItem<M>>>,
    over: Vec<View<M>>,
    actions: Vec<View<M>>,
    keys: Option<Keys<M>>,
    shortcuts: Vec<(String, M)>,
    info: Option<View<M>>,
    close: Option<M>,
    taken_back: Option<TakenBack<M>>,
}

type Keys<M> = Rc<dyn Fn(&Keystroke) -> Option<M>>;

type TakenBack<M> = Rc<dyn Fn(Modifiers) -> M>;

impl<M> Body<M> {
    /// `page` alone.
    pub fn page(page: Page<M>) -> Self {
        Self {
            panel: None,
            page: Some(page),
            menu: Vec::new(),
            over: Vec::new(),
            actions: Vec::new(),
            keys: None,
            shortcuts: Vec::new(),
            info: None,
            close: None,
            taken_back: None,
        }
    }

    /// `sidebar`, the app's areas, at the window's side, and `page` beside
    /// it.
    pub fn sidebar(sidebar: impl IntoView<M>, page: Page<M>) -> Self {
        Self {
            panel: Some(Panel::Sidebar(sidebar.into())),
            page: Some(page),
            menu: Vec::new(),
            over: Vec::new(),
            actions: Vec::new(),
            keys: None,
            shortcuts: Vec::new(),
            info: None,
            close: None,
            taken_back: None,
        }
    }

    /// `list` at the window's side, and `open`, what is open from it,
    /// beside it. On a narrow window the list is its first page, and what
    /// is open is pushed over it with a back button telling `back`.
    pub fn list(list: impl IntoView<M>, open: Option<Page<M>>, back: M) -> Self {
        Self {
            panel: Some(Panel::List {
                list: list.into(),
                back,
            }),
            page: open,
            menu: Vec::new(),
            over: Vec::new(),
            actions: Vec::new(),
            keys: None,
            shortcuts: Vec::new(),
            info: None,
            close: None,
            taken_back: None,
        }
    }

    /// `info`, details of what the page shows, in a sidebar at the
    /// window's other side: docked beside the page while there is room,
    /// else floating over it from that edge once shown. F8 hides and shows
    /// it, as does [`AppWindowMessage::Info`].
    #[must_use]
    pub fn info(mut self, info: impl IntoView<M>) -> Self {
        self.info = Some(info.into());
        self
    }

    /// `items` of the app's own in its main menu, over Keyboard Shortcuts
    /// and About.
    #[must_use]
    pub fn menu(mut self, items: Vec<Vec<MenuItem<M>>>) -> Self {
        self.menu = items;
        self
    }

    /// `views` over all of the window, under the dialogs of the window's
    /// own: an alert, a dialog, a toast.
    #[must_use]
    pub fn over(mut self, views: impl IntoIterator<Item = impl IntoView<M>>) -> Self {
        self.over.extend(views.into_iter().map(Into::into));
        self
    }

    /// `button` on the panel's top row, after those before it, on one
    /// capsule with the main menu; flat unless it is suggested or
    /// destructive.
    #[must_use]
    pub fn action(mut self, button: Button<M>) -> Self {
        self.actions.push(button.on_toolbar().into());
        self
    }

    /// `message` told by `accelerator` whatever the window shows, a page
    /// pushed over the list too.
    #[must_use]
    pub fn shortcut(mut self, accelerator: &str, message: M) -> Self {
        self.shortcuts.push((accelerator.to_owned(), message));
        self
    }

    /// What `struck` makes of each key no view with the focus takes, as a
    /// keypad typing wherever the focus is.
    #[must_use]
    pub fn keys(mut self, struck: impl Fn(&Keystroke) -> Option<M> + 'static) -> Self {
        self.keys = Some(Rc::new(struck));
        self
    }

    /// `message` told in place of closing as the window is asked to close,
    /// by its button, Ctrl+W, Ctrl+Q or the compositor: for an app that
    /// asks first whether to keep what is unsaved, and then closes with
    /// [`Sender::close`].
    #[must_use]
    pub fn on_close(mut self, message: M) -> Self {
        self.close = Some(message);
        self
    }

    /// Has the window take every key, the compositor's shortcuts too, as
    /// while a shortcut is being recorded, and the app told what
    /// `taken_back` makes of the modifiers held as the compositor takes
    /// them back, which it does on a shortcut of its own.
    #[must_use]
    pub fn keeps_shortcuts(mut self, taken_back: impl Fn(Modifiers) -> M + 'static) -> Self {
        self.taken_back = Some(Rc::new(taken_back));
        self
    }
}

impl<M: 'static> Body<M> {
    pub(crate) fn mapped<N: 'static>(self, told: &Rc<dyn Fn(M) -> N>) -> Body<N> {
        let Self {
            panel,
            page,
            menu,
            over,
            actions,
            keys,
            shortcuts,
            info,
            close,
            taken_back,
        } = self;
        let views = |views: Vec<View<M>>| -> Vec<View<N>> {
            views.into_iter().map(|view| view.mapped(told)).collect()
        };
        let keys = keys.map(|keys| {
            let told = Rc::clone(told);
            Rc::new(move |keystroke: &Keystroke| keys(keystroke).map(&*told)) as Keys<N>
        });
        Body {
            panel: panel.map(|panel| match panel {
                Panel::Sidebar(sidebar) => Panel::Sidebar(sidebar.mapped(told)),
                Panel::List { list, back } => Panel::List {
                    list: list.mapped(told),
                    back: told(back),
                },
            }),
            page: page.map(|page| page.mapped(told)),
            menu: (menu.into_iter())
                .map(|section| {
                    (section.into_iter())
                        .map(|item| item.mapped(&**told))
                        .collect()
                })
                .collect(),
            over: views(over),
            actions: views(actions),
            keys,
            shortcuts: (shortcuts.into_iter())
                .map(|(accelerator, message)| (accelerator, told(message)))
                .collect(),
            info: info.map(|info| info.mapped(told)),
            close: close.map(&**told),
            taken_back: taken_back.map(|taken_back| {
                let told = Rc::clone(told);
                Rc::new(move |held| told(taken_back(held))) as TakenBack<N>
            }),
        }
    }
}

impl<M: 'static> Page<M> {
    fn mapped<N: 'static>(self, told: &Rc<dyn Fn(M) -> N>) -> Page<N> {
        Page {
            content: self.content.mapped(told),
            scrolled: self.scrolled,
            title: self.title,
            back: self.back.map(&**told),
            middle: self.middle.map(|view| view.mapped(told)),
            actions: (self.actions.into_iter())
                .map(|view| view.mapped(told))
                .collect(),
            pinned: self.pinned.map(|view| view.mapped(told)),
            placed: self.placed.map(|placed| {
                let told = Rc::clone(told);
                Rc::new(move |at| told(placed(at))) as Rc<dyn Fn(Placed) -> N>
            }),
            pill: self.pill.map(|view| view.mapped(told)),
        }
    }
}

/// The main window of an app, as every app has it, kept by the app's
/// component and told what its message carries.
pub struct AppWindow {
    display: Option<Display>,
    about: About,
    shortcuts: Vec<ShortcutSection>,
    layout: ButtonLayout,
    _following: Following,
    state: WindowState,
    width: Option<f32>,
    height: Option<f32>,
    sidebar_hidden: bool,
    sidebar_out: bool,
    info_hidden: bool,
    info_out: bool,
    has_sidebar: Cell<bool>,
    has_info: Cell<bool>,
    left_room: Cell<f32>,
    shown: Option<Shown>,
    mobile: bool,
    title_under: Option<String>,
    not_opened: Option<String>,
    tell_not_opened: NotOpened,
}

struct Rooms {
    sidebar: f32,
    left: f32,
    right: f32,
    info_docked: bool,
    info_shown: bool,
    info_out: bool,
}

type Told<M> = Rc<dyn Fn(AppWindowMessage) -> M>;

struct Chrome<'a, M> {
    window: &'a AppWindow,
    told: Told<M>,
    close: M,
    menu: RefCell<Vec<Vec<MenuItem<M>>>>,
    actions: RefCell<Vec<View<M>>>,
    end_on_info: bool,
}

impl<M: Clone + 'static> Chrome<'_, M> {
    #[track_caller]
    fn circles(&self, buttons: &[WindowButton]) -> Option<View<M>> {
        self.window
            .shown_of(buttons)
            .next()
            .is_some()
            .then(|| window_buttons(buttons, self.window.state, &self.close))
    }

    #[track_caller]
    fn start(&self) -> Option<View<M>> {
        self.circles(&self.window.layout.start)
    }

    #[track_caller]
    fn end(&self) -> Option<View<M>> {
        (!self.end_on_info)
            .then(|| self.circles(&self.window.layout.end))
            .flatten()
    }

    #[track_caller]
    fn info_top(&self) -> Option<View<M>> {
        let end = self
            .end_on_info
            .then(|| self.circles(&self.window.layout.end))
            .flatten()?;
        Some(
            crate::row![empty().expand_width(), end]
                .margin(Insets {
                    right: PANEL_SIDES,
                    ..Insets::default()
                })
                .min_size(0.0, PANEL_ROW)
                .window_handle()
                .into(),
        )
    }

    #[track_caller]
    fn sidebar_button(&self) -> View<M> {
        icon_button("sidebar-show-symbolic", tr!("show-sidebar"))
            .flat()
            .small()
            .on_press((self.told)(AppWindowMessage::Sidebar))
            .key("sidebar")
            .into()
    }

    #[track_caller]
    fn info_button(&self) -> View<M> {
        icon_button("sidebar-show-right-symbolic", tr!("show-details"))
            .flat()
            .small()
            .on_press((self.told)(AppWindowMessage::Info))
            .key("info button")
            .into()
    }

    #[track_caller]
    fn menu_button(&self) -> View<M> {
        let told = &self.told;
        let mut button: View<M> = icon_button("open-menu-symbolic", tr!("main-menu"))
            .flat()
            .small()
            .key("menu")
            .into();
        button.handlers.opens_popover = true;
        let about = tr!("about-name", name = &self.window.about.name);
        let mut sections = self.menu.take();
        sections.push(vec![
            MenuItem::new(tr!("keyboard-shortcuts"), told(AppWindowMessage::Shortcuts)),
            MenuItem::new(about, told(AppWindowMessage::About)),
        ]);
        button.owned_popover(Side::Bottom, menu(sections), None)
    }

    #[track_caller]
    fn top_row(&self, sidebar: bool, height: f32, left: f32, end: bool) -> View<M> {
        let end = end.then(|| self.end()).flatten();
        let right = if end.is_some() {
            INSET + PANEL_SIDES
        } else {
            (height - CAPSULE) / 2.0
        };
        let buttons = sidebar
            .then(|| self.sidebar_button())
            .into_iter()
            .chain(self.actions.take())
            .chain([self.menu_button()]);
        crate::row![
            ..self.start(),
            empty().expand_width(),
            capsule(buttons).align(Align::Start, Align::Center),
            ..end,
        ]
        .spacing(TOOLBAR_SPACING)
        .margin(Insets {
            right,
            left,
            ..Insets::default()
        })
        .min_size(0.0, height)
        .window_handle()
        .into()
    }

    #[track_caller]
    fn panel_of(
        top: Option<View<M>>,
        content: View<M>,
        width: f32,
        floating: bool,
        start: bool,
    ) -> View<M> {
        let panel: View<M> = crate::column![..top, content.expand()]
            .min_size(width, 0.0)
            .max_width(width)
            .expand_height()
            .radius(PANEL_RADIUS)
            .clip()
            .into();
        panel
            .styled(move |look, style| {
                controls::part(look, style, Tier::Card, style.sidebar);
                // Nothing in a window casts a shadow.
                look.box_shadow = None;
                if !floating {
                    look.glass = None;
                }
            })
            .margin(Insets {
                top: INSET,
                right: if start { 0.0 } else { INSET },
                bottom: INSET,
                left: if start { INSET } else { 0.0 },
            })
            .align(if start { Align::Start } else { Align::End }, Align::Fill)
    }

    #[track_caller]
    fn page(
        &self,
        page: Page<M>,
        start: bool,
        sidebar: bool,
        back: Option<M>,
        menu: bool,
    ) -> View<M> {
        let start = start.then(|| self.start()).flatten();
        let left = if start.is_some() {
            INSET + PANEL_SIDES
        } else {
            TOOLBAR_SIDES
        };
        let end = self.end();
        let right = if end.is_some() {
            INSET + PANEL_SIDES
        } else {
            TOOLBAR_SIDES
        };
        let back = page.back.or(back);
        let back_button = back.clone().map(|back| {
            icon_button("go-previous-symbolic", tr!("back"))
                .flat()
                .small()
                .on_press(back)
                .key("back")
                .into()
        });
        let leading: Vec<View<M>> = sidebar
            .then(|| self.sidebar_button())
            .into_iter()
            .chain(back_button)
            .collect();
        let info = self.window.has_info.get().then(|| self.info_button());
        let trailing: Vec<View<M>> = page
            .actions
            .into_iter()
            .chain(info)
            .chain(menu.then(|| self.menu_button()))
            .collect();
        let grouped = |buttons: Vec<View<M>>| (!buttons.is_empty()).then(|| capsule(buttons));
        let large = page
            .title
            .clone()
            .filter(|_| page.scrolled && self.window.mobile);
        let title = self.title(page.title.clone(), large.is_some());
        // Keyed, each part glides from where it was as the page widens or
        // narrows, whichever parts come and go beside it.
        let centred = |key: &'static str| {
            move |view: View<M>| view.align(Align::Start, Align::Center).key(key)
        };
        let bar = crate::row![
            ..start.map(centred("start")),
            ..grouped(leading).map(centred("leading")),
            title.expand_width().key("title"),
            ..grouped(trailing).map(centred("trailing")),
            ..end.map(centred("end")),
        ]
        .spacing(TOOLBAR_SPACING)
        .margin(Insets {
            right,
            left,
            ..Insets::default()
        })
        .min_size(0.0, TOOLBAR);
        let bar = crate::overlay![
            bar,
            ..page
                .middle
                .map(|middle| middle.align(Align::Center, Align::Center)),
        ]
        .window_handle()
        .align(Align::Fill, Align::Start)
        .key("toolbar");
        let content = if page.scrolled {
            let below = if page.pill.is_some() {
                navigation::PILL + navigation::PILL_BOTTOM
            } else {
                0.0
            };
            self.scrolled(page.content, page.title, large, below)
        } else {
            page.content
        };
        let content = match page.placed {
            Some(placed) => content.on_placed(move |at| placed(at)),
            None => content,
        };
        let pinned = page.pinned.map(|pinned| {
            pinned.align(Align::Fill, Align::Start).margin(Insets {
                top: TOOLBAR,
                ..Insets::default()
            })
        });
        let shown = crate::overlay![content.expand(), ..pinned, band(), bar, ..page.pill]
            .expand()
            .clip()
            .background(paint::WINDOW);
        match back {
            Some(back) => shown
                .shortcut("Escape", back.clone())
                .shortcut("<Alt>Left", back),
            None => shown,
        }
    }
}

impl<M: Clone + 'static> Chrome<'_, M> {
    /// `sidebar`, `width` wide, docked at the window's side taking
    /// `left_room` of it, else on a `narrow` window floating over `page`
    /// while it is `out`, and slid away otherwise.
    #[track_caller]
    fn with_sidebar(
        &self,
        sidebar: View<M>,
        page: Page<M>,
        width: f32,
        left_room: f32,
        narrow: bool,
        out: bool,
    ) -> View<M> {
        let docked = left_room > 0.0;
        let away = (self.told)(AppWindowMessage::SidebarAway);
        let top = self.top_row(true, PANEL_ROW, PANEL_SIDES, false);
        let rows = if narrow {
            sidebar.on_pick_within(away.clone())
        } else {
            sidebar
        };
        let panel = Self::panel_of(Some(top), rows, width, narrow, true);
        let panel = slid(panel, docked || out, -(width + INSET));
        let panel = if out {
            panel.shortcut("Escape", away.clone())
        } else {
            panel
        };
        let page = self.page(page, !docked, !docked, None, false);
        crate::overlay![
            page.margin(Insets {
                left: left_room,
                ..Insets::default()
            })
            .key("page"),
            faded_shade(out, away).key("shade"),
            panel.key("sidebar"),
        ]
    }

    #[track_caller]
    fn with_list(
        &self,
        list: View<M>,
        page: Option<Page<M>>,
        back: M,
        narrow: bool,
        width: f32,
    ) -> View<M> {
        match (narrow, page) {
            (true, Some(page)) => self.page(page, true, false, Some(back), false),
            (true, None) => crate::column![
                self.top_row(false, TOOLBAR, INSET + PANEL_SIDES, true),
                list.expand(),
            ]
            .background(paint::WINDOW)
            .into(),
            (false, page) => {
                let top = self.top_row(false, PANEL_ROW, PANEL_SIDES, false);
                let page = page.unwrap_or_else(|| Page::new(empty()));
                beside(
                    Self::panel_of(Some(top), list, width, false, true),
                    self.page(page, false, false, None, false),
                )
            }
        }
    }

    #[track_caller]
    fn info_sidebar(
        &self,
        info: View<M>,
        width: f32,
        docked: bool,
        shown: bool,
        out: bool,
    ) -> [View<M>; 2] {
        let away = (self.told)(AppWindowMessage::InfoAway);
        let panel = Self::panel_of(self.info_top(), info, width, !docked, false);
        let panel = slid(panel, shown, width + INSET);
        let panel = if out {
            panel.shortcut("Escape", away.clone())
        } else {
            panel
        };
        [faded_shade(out, away).key("info shade"), panel.key("info")]
    }

    #[track_caller]
    fn title(&self, title: Option<String>, large: bool) -> View<M> {
        let Some(title) = title else {
            return empty();
        };
        let under = self.window.title_under.as_ref() == Some(&title);
        let title = label(title)
            .font(Font::TITLE)
            .ellipsize()
            .align(Align::Start, Align::Center);
        if !large {
            return title.into();
        }
        title
            .opacity(if under { 1.0 } else { 0.0 })
            .animate(Spring::QUICK)
            .hidden_from_access()
            .into()
    }

    #[track_caller]
    fn scrolled(
        &self,
        content: View<M>,
        title: Option<String>,
        large: Option<String>,
        below: f32,
    ) -> View<M> {
        let top = if large.is_some() {
            TOOLBAR
        } else {
            UNDER_TOOLBAR
        };
        let heading = large.clone().map(|large| {
            large_title(large)
                .min_size(0.0, LARGE_TITLE)
                .margin(Insets {
                    left: TOOLBAR_SIDES,
                    right: TOOLBAR_SIDES,
                    ..Insets::default()
                })
        });
        let column = crate::column![..heading, content].margin(Insets {
            top,
            bottom: below,
            ..Insets::default()
        });
        // Its bar, and what is sticky in it, keep clear of the toolbar; its
        // bar keeps clear of the window's corner too.
        let scrolled = View::from(scroll(Axis::Down, column).key(("page", title)))
            .bar_ends(TOOLBAR, meridian_style::WINDOW_RADIUS)
            .covered(TOOLBAR);
        match large {
            Some(large) => {
                let told = Rc::clone(&self.told);
                scrolled.on_scrolled_past(LARGE_TITLE, move |under| {
                    told(AppWindowMessage::TitleUnder(large.clone(), under))
                })
            }
            None => scrolled,
        }
    }
}

#[track_caller]
fn band<M>() -> View<M> {
    let height = TOOLBAR + FADE;
    let veiled = |style: &meridian_style::Style| if style.glass { VEIL } else { 1.0 };
    crate::overlay![
        empty().min_size(0.0, height).styled(move |look, style| {
            if style.glass {
                look.glass = Some(crate::view::Glass {
                    fade: height - TOOLBAR * SOLID,
                    ..controls::tier_glass(style, Tier::Bar)
                });
            }
        }),
        crate::column![
            empty()
                .min_size(0.0, TOOLBAR * SOLID)
                .styled(move |look, style| {
                    let page = style.dialog.background;
                    look.fill = Some(Fill::Paint(Paint::Color(alpha(page, veiled(style)))));
                }),
            empty()
                .min_size(0.0, TOOLBAR * (1.0 - SOLID) + FADE)
                .styled(move |look, style| {
                    let page = style.dialog.background;
                    look.fill = Some(Fill::Gradient {
                        top: alpha(page, veiled(style)),
                        bottom: alpha(page, 0.0),
                    });
                }),
        ],
    ]
    .align(Align::Fill, Align::Start)
    .hidden_from_access()
}

impl AppWindow {
    /// The window of the app `about` tells of, on `display`. The component
    /// is told through `sender` what `told` makes of each change of the
    /// session's window buttons.
    pub fn new<M: 'static>(
        display: &Display,
        about: About,
        sender: &Sender<M>,
        told: impl Fn(AppWindowMessage) -> M + 'static,
    ) -> Self {
        Self::on(Some(display), about, sender, told)
    }

    pub(crate) fn on<M: 'static>(
        display: Option<&Display>,
        about: About,
        sender: &Sender<M>,
        told: impl Fn(AppWindowMessage) -> M + 'static,
    ) -> Self {
        let told = Rc::new(told);
        let (laying, telling) = (sender.clone(), sender.clone());
        let laid = Rc::clone(&told);
        let following = ButtonLayout::follow(move |layout| {
            laying.send(laid(AppWindowMessage::Layout(layout)));
        });
        let tell_not_opened: NotOpened =
            Rc::new(move |uri| telling.send(told(AppWindowMessage::NotOpened(uri))));
        // Until the window is on a display, as the only one there is.
        let outputs = display.map(Display::outputs).unwrap_or_default();
        let mobile = matches!(outputs.as_slice(), [only] if only.mobile);
        Self {
            display: display.cloned(),
            about,
            shortcuts: Vec::new(),
            layout: ButtonLayout::of_session(),
            _following: following,
            state: WindowState::default(),
            width: None,
            height: None,
            sidebar_hidden: false,
            sidebar_out: false,
            info_hidden: false,
            info_out: false,
            has_sidebar: Cell::new(false),
            has_info: Cell::new(false),
            left_room: Cell::new(0.0),
            shown: None,
            mobile,
            title_under: None,
            not_opened: None,
            tell_not_opened,
        }
    }

    /// The app's own `shortcuts`, listed after those every window has.
    #[must_use]
    pub fn shortcuts(mut self, shortcuts: Vec<ShortcutSection>) -> Self {
        self.shortcuts = shortcuts;
        self
    }

    pub fn update(&mut self, message: AppWindowMessage) {
        match message {
            AppWindowMessage::Layout(layout) => self.layout = layout,
            AppWindowMessage::State(state) => self.state = state,
            AppWindowMessage::Sized(width, height) => {
                self.width = Some(width);
                self.height = Some(height);
                if !self.narrow() {
                    self.sidebar_out = false;
                }
                if self.info_docks() {
                    self.info_out = false;
                }
            }
            AppWindowMessage::Sidebar => {
                if self.narrow() {
                    self.sidebar_out = !self.sidebar_out;
                    self.info_out = false;
                } else {
                    self.sidebar_hidden = !self.sidebar_hidden;
                    self.sidebar_out = false;
                }
            }
            AppWindowMessage::SidebarAway => self.sidebar_out = false,
            AppWindowMessage::Info => {
                if self.info_docks() {
                    self.info_hidden = !self.info_hidden;
                    self.info_out = false;
                } else {
                    self.info_out = !self.info_out;
                    self.sidebar_out = false;
                }
            }
            AppWindowMessage::InfoAway => self.info_out = false,
            AppWindowMessage::About => self.show(Shown::About),
            AppWindowMessage::Shortcuts => self.show(Shown::Shortcuts),
            AppWindowMessage::Dismissed => self.shown = None,
            AppWindowMessage::Mobile(mobile) => self.mobile = mobile,
            AppWindowMessage::TitleUnder(title, under) => {
                self.title_under = under.then_some(title);
            }
            AppWindowMessage::Open(uri) => {
                if let Some(display) = &self.display {
                    let not_opened = Rc::clone(&self.tell_not_opened);
                    crate::sender::Command::open(display, &uri, Some(not_opened));
                }
            }
            AppWindowMessage::NotOpened(uri) => self.not_opened = Some(uri),
            AppWindowMessage::NotOpenedAway => self.not_opened = None,
        }
    }

    fn show(&mut self, shown: Shown) {
        self.sidebar_out = false;
        self.info_out = false;
        self.shown = Some(shown);
    }

    fn rooms<M>(&self, width: f32, panel: Option<&Panel<M>>) -> Rooms {
        let narrow = self.narrow();
        let sidebar = (width * SIDEBAR_SHARE).clamp(SIDEBAR_LEAST, SIDEBAR_MOST);
        let left = match panel {
            Some(Panel::Sidebar(_)) if !narrow && !self.sidebar_hidden => sidebar + INSET,
            Some(Panel::List { .. }) if !narrow => {
                (width * LIST_SHARE).clamp(LIST_LEAST, LIST_MOST) + INSET
            }
            _ => 0.0,
        };
        self.left_room.set(left);
        let info_docked = info_docks(width, left);
        let info_out = !info_docked && self.info_out;
        let info_shown = if info_docked {
            !self.info_hidden
        } else {
            info_out
        };
        let right = if self.has_info.get() && info_docked && info_shown {
            sidebar + INSET
        } else {
            0.0
        };
        Rooms {
            sidebar,
            left,
            right,
            info_docked,
            info_shown,
            info_out,
        }
    }

    fn info_docks(&self) -> bool {
        self.width
            .is_none_or(|width| info_docks(width, self.left_room.get()))
    }

    /// Whether the window is too narrow for a panel beside its page.
    #[must_use]
    pub fn narrow(&self) -> bool {
        self.width.is_some_and(|width| width < SPLIT_WIDTH)
    }

    /// How tall the window was last laid out.
    #[must_use]
    pub fn height(&self) -> Option<f32> {
        self.height
    }

    pub(crate) fn facts(&self) -> crate::app::WindowFacts {
        crate::app::WindowFacts {
            narrow: self.narrow(),
            mobile: self.mobile,
            size: self.width.zip(self.height),
        }
    }

    fn shown_of<'a>(&self, buttons: &'a [WindowButton]) -> impl Iterator<Item = WindowButton> + 'a {
        let no_maximize = self.state.no_maximize;
        buttons
            .iter()
            .copied()
            .filter(move |&button| button != WindowButton::Maximize || !no_maximize)
    }

    /// The main window, known by `key` among the component's surfaces and
    /// made as `options` say, showing `body` with the dialog shown over it.
    /// `close` is told as it is asked to close, by its button, Ctrl+W,
    /// Ctrl+Q or the compositor, unless `body` has another told then.
    pub fn window<M: Clone + 'static>(
        &self,
        key: impl Hash,
        options: WindowOptions,
        body: Body<M>,
        told: impl Fn(AppWindowMessage) -> M + 'static,
        close: M,
    ) -> Surface<M> {
        let told: Told<M> = Rc::new(told);
        #[expect(clippy::cast_precision_loss, reason = "a window's width")]
        let width = self.width.unwrap_or(options.size.0 as f32);
        let narrow = self.narrow();
        let Body {
            panel,
            page,
            menu,
            over,
            actions,
            keys,
            shortcuts,
            info,
            close: asked_first,
            taken_back,
        } = body;
        let close = asked_first.unwrap_or(close);
        self.has_sidebar
            .set(matches!(panel, Some(Panel::Sidebar(_))));
        self.has_info.set(info.is_some());
        let Rooms {
            sidebar: sidebar_width,
            left: left_room,
            right: right_room,
            info_docked,
            info_shown,
            info_out,
        } = self.rooms(width, panel.as_ref());
        let chrome = Chrome {
            window: self,
            told: Rc::clone(&told),
            close: close.clone(),
            menu: RefCell::new(menu),
            actions: RefCell::new(actions),
            end_on_info: right_room > 0.0,
        };
        let sidebar_out = narrow && self.sidebar_out;
        let main = match panel {
            None => {
                let page = page.unwrap_or_else(|| Page::new(empty()));
                chrome.page(page, true, false, None, true)
            }
            Some(Panel::Sidebar(sidebar)) => {
                let page = page.unwrap_or_else(|| Page::new(empty()));
                chrome.with_sidebar(sidebar, page, sidebar_width, left_room, narrow, sidebar_out)
            }
            Some(Panel::List { list, back }) => {
                chrome.with_list(list, page, back, narrow, left_room - INSET)
            }
        };
        let main = main
            .margin(Insets {
                right: right_room,
                ..Insets::default()
            })
            .key("main");
        let info = info.map(|info| {
            chrome.info_sidebar(info, sidebar_width, info_docked, info_shown, info_out)
        });
        // The sidebars slide and fade as they are put away and come back,
        // the page widening and narrowing with them.
        let shown = crate::overlay![main, ..info.into_iter().flatten()].transition(
            SLIDE,
            (left_room > 0.0, sidebar_out, right_room > 0.0, info_out),
        );
        let dialog = self.dialog(&told);
        let not_opened = self.not_opened_toast(&told);
        let sized = Rc::clone(&told);
        let root = crate::overlay![shown, ..over, ..not_opened, ..dialog]
            .on_sized(move |width, height| sized(AppWindowMessage::Sized(width, height)))
            .shortcut("<Control>w", close.clone())
            .shortcut("<Control>q", close.clone())
            .shortcut("<Control>question", told(AppWindowMessage::Shortcuts));
        let root = if self.has_sidebar.get() {
            root.shortcut(SIDEBAR_KEY, told(AppWindowMessage::Sidebar))
        } else {
            root
        };
        let root = if self.has_info.get() {
            root.shortcut(INFO_KEY, told(AppWindowMessage::Info))
        } else {
            root
        };
        let root = match keys {
            Some(keys) => root.on_key(move |keystroke| keys(keystroke)),
            None => root,
        };
        let root = shortcuts
            .into_iter()
            .fold(root, |root, (accelerator, message)| {
                root.shortcut(&accelerator, message)
            });
        let state = Rc::clone(&told);
        let mobile = Rc::clone(&told);
        let window = window(key, options, root)
            .on_close(close)
            .on_window_state(move |changed| state(AppWindowMessage::State(changed)))
            .on_mobile(move |on| mobile(AppWindowMessage::Mobile(on)));
        match taken_back {
            Some(taken_back) => window.keeps_shortcuts(move |held| taken_back(held)),
            None => window,
        }
    }

    #[track_caller]
    fn dialog<M: Clone + 'static>(&self, told: &Told<M>) -> Option<View<M>> {
        self.shown.map(|shown| {
            let dismissed = told(AppWindowMessage::Dismissed);
            let opening = Rc::clone(told);
            let dialog = match shown {
                Shown::About => about_dialog(&self.about, dismissed.clone(), move |uri| {
                    opening(AppWindowMessage::Open(uri))
                }),
                Shown::Shortcuts => shortcuts_dialog(&self.all_shortcuts(), dismissed.clone()),
            };
            crate::overlay![scrim(Some(dismissed)), dialog,]
        })
    }

    fn not_opened_toast<M: Clone + 'static>(&self, told: &Told<M>) -> Option<View<M>> {
        self.not_opened.as_deref().map(|uri| {
            crate::dialog::toast(
                tr!("could-not-open", what = &named(uri)),
                told(AppWindowMessage::NotOpenedAway),
            )
            .timeout(TOAST_FOR)
            .into()
        })
    }

    fn all_shortcuts(&self) -> Vec<ShortcutSection> {
        let mut shortcuts = vec![
            (
                tr!("keyboard-shortcuts"),
                vec!["<Control>question".to_owned()],
            ),
            (tr!("close-window"), vec!["<Control>w".to_owned()]),
            (tr!("quit"), vec!["<Control>q".to_owned()]),
        ];
        if self.has_info.get() {
            shortcuts.insert(
                1,
                (
                    tr!("show-or-hide-the-info-sidebar"),
                    vec![INFO_KEY.to_owned()],
                ),
            );
        }
        if self.has_sidebar.get() {
            shortcuts.insert(
                1,
                (
                    tr!("show-or-hide-the-sidebar"),
                    vec![SIDEBAR_KEY.to_owned()],
                ),
            );
        }
        let general = ShortcutSection {
            title: tr!("general"),
            shortcuts,
        };
        std::iter::once(general)
            .chain(self.shortcuts.iter().cloned())
            .collect()
    }
}

fn info_docks(width: f32, left_room: f32) -> bool {
    let info = (width * SIDEBAR_SHARE).clamp(SIDEBAR_LEAST, SIDEBAR_MOST) + INSET;
    width - left_room - info >= PAGE_LEAST
}

#[track_caller]
fn slid<M>(panel: View<M>, shown: bool, away: f32) -> View<M> {
    if shown {
        return panel;
    }
    panel
        .offset(away, 0.0)
        .opacity(0.0)
        .enabled(false)
        .hidden_from_access()
}

#[track_caller]
fn faded_shade<M: Clone>(shown: bool, away: M) -> View<M> {
    scrim(Some(away))
        .opacity(if shown { 1.0 } else { 0.0 })
        .enabled(shown)
}

#[track_caller]
fn beside<M>(panel: View<M>, page: View<M>) -> View<M> {
    crate::row![panel, page.expand()].into()
}

fn named(uri: &str) -> String {
    meridian_desktop::exec::path_of_uri(uri)
        .as_deref()
        .and_then(Path::file_name)
        .map_or_else(
            || uri.to_owned(),
            |name| name.to_string_lossy().into_owned(),
        )
}
