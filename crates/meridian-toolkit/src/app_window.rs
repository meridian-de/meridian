//! What every app's main window is: a panel floating inset at its side
//! when it has a sidebar or a list, and one at its other side for details
//! of what the page shows, its page under a toolbar on the window's ground,
//! the window's own buttons, a window menu with the app's keyboard
//! shortcuts and its about dialog, and the keys that close it.

use meridian_text::Font;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    hash::Hash,
    path::Path,
    rc::Rc,
    time::Duration,
};

use meridian_motion::Spring;
use meridian_style::Tier;

use crate::{
    IntoView, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMotion,
    about::{About, about_dialog},
    app::{Sender, Surface, window},
    button::{Button, icon_button},
    controls,
    dialog::scrim,
    display::Display,
    i18n::tr,
    menu::{MenuItem, menu, submenu},
    navigation::{self, PillAction, large_title},
    paint,
    preferences::{ButtonLayout, Following, WindowButton},
    sender::NotOpened,
    shortcuts::{ShortcutSection, shortcuts_dialog},
    surface::{WindowOptions, WindowState},
    view::{
        Align, Axis, Drag, Finger, Insets, Keystroke, Modifiers, Placed, Side, View, Widget, empty,
        label, scroll,
    },
    window_buttons::window_buttons,
};

/// How tall the toolbar over a page is.
pub const TOOLBAR: f32 = 52.0;
pub(crate) const SPLIT_WIDTH: f32 = 720.0;
/// How tall the row of a page's large title is on a phone, which is how
/// far the page scrolls before the title goes onto the toolbar.
pub(crate) const LARGE_TITLE: f32 = 48.0;
pub(crate) const TOOLBAR_SIDES: f32 = (TOOLBAR - navigation::CAPSULE) / 2.0;
pub(crate) const TOOLBAR_SPACING: f32 = 8.0;
/// How narrow the middle of the toolbar, a title or a path with what is
/// beside it, gets before the actions leave for the window menu.
pub(crate) const MIDDLE_LEAST: f32 = 240.0;
const TITLE_SIDES: f32 = 14.0;
pub(crate) const INSET: f32 = 5.0;
/// Room before the window's buttons on the panel's top row.
pub(crate) const PANEL_SIDES: f32 = 13.0;
pub(crate) const PANEL_TOP: f32 = 10.0;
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
const SWIPE_EDGE: f32 = 16.0;
const SWIPE_FAR: f32 = 40.0;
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
    /// Show or Hide Sidebar in the window menu, or its key, was pressed.
    Sidebar,
    /// The sidebar shown over the page was done with: a row picked, or a
    /// press beside it.
    SidebarAway,
    /// A finger swiped in from the start of a narrow window, or across the
    /// sidebar shown over the page, this far along.
    SidebarSwiped(f32),
    /// Show or Hide Details in the window menu, or the info sidebar's key,
    /// was pressed, or a button an app has for it.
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
    /// The page of this title, or the page without one for an empty
    /// title, scrolled its content under the toolbar, or back out: past
    /// its large title where it opens with one.
    ScrolledUnder(String, bool),
    /// The toolbar of the page of this title, as above, left these of its
    /// actions out for want of room, by their place among them.
    ActionsLeftOut(String, Vec<usize>),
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
    leading: Vec<View<M>>,
    up: Option<View<M>>,
    middle: Option<View<M>>,
    actions: Vec<View<M>>,
    menu: Vec<MenuItem<M>>,
    submenu: Option<Submenu<M>>,
    pinned: Option<View<M>>,
    placed: Option<Rc<dyn Fn(Placed) -> M>>,
    pill: Option<View<M>>,
}

struct Submenu<M> {
    title: String,
    back: M,
    sections: Vec<Vec<MenuItem<M>>>,
}

impl<M> Page<M> {
    /// A page showing `content`, which starts [`TOOLBAR`] down to be clear
    /// of the toolbar while it rests at its top.
    pub fn new(content: impl IntoView<M>) -> Self {
        Self {
            content: content.into(),
            scrolled: false,
            title: None,
            back: None,
            leading: Vec::new(),
            up: None,
            middle: None,
            actions: Vec::new(),
            menu: Vec::new(),
            submenu: None,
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
    /// shows has none. The toolbar shows it in its middle.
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

    /// `button` at the toolbar's start: for history controls such as Back
    /// and Forward.
    #[must_use]
    pub fn leading(mut self, button: Button<M>) -> Self {
        self.leading.push(button.on_toolbar().into());
        self
    }

    /// `button` going up to the page's parent, on a pill of its own after
    /// the history buttons.
    #[must_use]
    pub fn up(mut self, button: Button<M>) -> Self {
        self.up = Some(button.on_toolbar().into());
        self
    }

    /// `view` in the middle of the toolbar in the title's place, as a view
    /// switcher.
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

    /// `button` at the toolbar's end, after those before it and before the
    /// window menu; flat unless it is suggested or destructive. Short of
    /// room, the actions leave for the window menu as items named as their
    /// buttons are, the last first: ranked 0, 1 and on from the last for
    /// views of the page's middle given an `overflow_priority`. The info
    /// sidebar's button leaves after all of them.
    #[must_use]
    pub fn action(mut self, button: Button<M>) -> Self {
        self.actions.push(button.on_toolbar().into());
        self
    }

    /// `items` the page can do that its buttons do not show, first in the
    /// window menu over the app's own: at most five, one that destroys
    /// last.
    #[must_use]
    pub fn menu(mut self, items: Vec<MenuItem<M>>) -> Self {
        self.menu = items;
        self
    }

    /// The window menu showing `sections` under `title` in place of its
    /// items, as an item of it opening a submenu asks: `back` is told by
    /// the item going back and as the menu closes, for it to open on its
    /// own items again.
    #[must_use]
    pub fn submenu(
        mut self,
        title: impl Into<String>,
        back: M,
        sections: Vec<Vec<MenuItem<M>>>,
    ) -> Self {
        self.submenu = Some(Submenu {
            title: title.into(),
            back,
            sections,
        });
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
    /// else floating over it from that edge once shown. F8 and Show Details
    /// in the window menu hide and show it, as does
    /// [`AppWindowMessage::Info`].
    #[must_use]
    pub fn info(mut self, info: impl IntoView<M>) -> Self {
        self.info = Some(info.into());
        self
    }

    /// `items` of the app's own in its window menu, under the page's and
    /// over Keyboard Shortcuts and About.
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

    /// `button` on the panel's top row, after those before it; flat unless
    /// it is suggested or destructive.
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
            leading: (self.leading.into_iter())
                .map(|view| view.mapped(told))
                .collect(),
            up: self.up.map(|view| view.mapped(told)),
            middle: self.middle.map(|view| view.mapped(told)),
            actions: (self.actions.into_iter())
                .map(|view| view.mapped(told))
                .collect(),
            menu: (self.menu.into_iter())
                .map(|item| item.mapped(&**told))
                .collect(),
            submenu: self.submenu.map(|submenu| Submenu {
                title: submenu.title,
                back: told(submenu.back),
                sections: (submenu.sections.into_iter())
                    .map(|section| {
                        (section.into_iter())
                            .map(|item| item.mapped(&**told))
                            .collect()
                    })
                    .collect(),
            }),
            pinned: self.pinned.map(|view| view.mapped(told)),
            placed: self.placed.map(|placed| {
                let told = Rc::clone(told);
                Rc::new(move |at| told(placed(at))) as Rc<dyn Fn(Placed) -> N>
            }),
            pill: self.pill.map(|view| view.mapped(told)),
        }
    }
}

/// The main window of an app, as every app has it, kept by the component
/// the app runs in.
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
    inset: Cell<f32>,
    shown: Option<Shown>,
    mobile: bool,
    scrolled_under: Option<String>,
    left_out: HashMap<String, Vec<usize>>,
    not_opened: Option<String>,
    tell_not_opened: NotOpened,
}

fn item_of<M: Clone>(button: &View<M>) -> Option<MenuItem<M>> {
    let handlers = button.handlers.get()?;
    if handlers.opens_popover {
        return None;
    }
    let pressed = handlers.press.clone()?;
    let name = handlers.access.as_ref()?.name.clone()?;
    Some(MenuItem::new(name, pressed).sensitive(!handlers.insensitive))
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
    sidebars: (Option<bool>, Option<bool>),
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
                .min_size(0.0, self.window.panel_row())
                .window_handle()
                .into(),
        )
    }

    #[track_caller]
    fn menu_button(&self, page: Vec<MenuItem<M>>, shown: Option<Submenu<M>>) -> View<M> {
        let told = &self.told;
        let mut button: View<M> = icon_button("view-more-horizontal-symbolic", tr!("window-menu"))
            .flat()
            .small()
            .key("menu")
            .into();
        let handlers = button.handlers_mut();
        handlers.opens_popover = true;
        handlers.opened_by = Some("F10".to_owned());
        let about = tr!("about-name", name = &self.window.about.name);
        let mut sections: Vec<Vec<MenuItem<M>>> =
            (!page.is_empty()).then_some(page).into_iter().collect();
        sections.extend(self.menu.take());
        let (sidebar, info) = self.sidebars;
        let sidebar = sidebar.map(|shown| {
            let name = if shown {
                tr!("hide-sidebar")
            } else {
                tr!("show-sidebar")
            };
            MenuItem::new(name, told(AppWindowMessage::Sidebar))
        });
        let info = info.map(|shown| {
            let name = if shown {
                tr!("hide-details")
            } else {
                tr!("show-details")
            };
            MenuItem::new(name, told(AppWindowMessage::Info))
        });
        // A phone has no keyboard to show the shortcuts of.
        let mobile = self.window.mobile;
        let shortcuts = (!mobile)
            .then(|| MenuItem::new(tr!("keyboard-shortcuts"), told(AppWindowMessage::Shortcuts)));
        sections.push(
            sidebar
                .into_iter()
                .chain(info)
                .chain(shortcuts)
                .chain([MenuItem::new(about, told(AppWindowMessage::About))])
                .collect(),
        );
        let button = match shown {
            Some(shown) => button.owned_popover(
                Side::Bottom,
                submenu(shown.title, shown.back.clone(), shown.sections),
                Some(shown.back),
            ),
            None => button.owned_popover(Side::Bottom, menu(sections), None),
        };
        if mobile {
            button.popover_along_bottom()
        } else {
            button
        }
    }

    #[track_caller]
    fn top_row(&self, height: f32, left: f32, end: bool, menu: bool) -> View<M> {
        let end = end.then(|| self.end()).flatten();
        let right = if end.is_some() {
            self.window.inset() + PANEL_SIDES
        } else {
            TOOLBAR_SIDES
        };
        let actions = self.actions.take();
        let actions = (!actions.is_empty()).then(|| navigation::capsule(actions));
        let menu = menu.then(|| navigation::capsule([self.menu_button(Vec::new(), None)]));
        let start = self.start().into_iter();
        let end = actions.into_iter().chain(menu).chain(end);
        let centered = |pill: View<M>| pill.align(Align::Start, Align::Center);
        crate::row![
            ..start.map(centered),
            empty().expand_width(),
            ..end.map(centered)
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
    fn panel_top(&self) -> Option<View<M>> {
        (self.start().is_some() || !self.actions.borrow().is_empty())
            .then(|| self.top_row(self.window.panel_row(), PANEL_SIDES, false, false))
    }

    #[track_caller]
    fn panel_of(
        top: Option<View<M>>,
        content: View<M>,
        width: f32,
        floating: bool,
        start: bool,
        inset: f32,
    ) -> View<M> {
        let content = if top.is_some() {
            content
        } else {
            content.margin(Insets {
                top: PANEL_TOP,
                ..Insets::default()
            })
        };
        let panel: View<M> = crate::column![..top, content.expand()]
            .fixed_width(width)
            .expand_height()
            .radius_within(meridian_style::WINDOW_RADIUS, inset)
            .clip()
            .into();
        panel
            .styled(move |look, style| {
                controls::part(look, style, Tier::Card, style.sidebar);
                // Docked, it floats beside the page as the toolbar's pills
                // do and casts their shadow; over the page, the cards'.
                if !floating {
                    look.box_shadow = Some(controls::cast(style.shadows.bar));
                    look.glass = None;
                }
            })
            .margin(Insets {
                top: inset,
                right: if start { 0.0 } else { inset },
                bottom: inset,
                left: if start { inset } else { 0.0 },
            })
            .align(if start { Align::Start } else { Align::End }, Align::Fill)
    }

    #[track_caller]
    fn lane(parts: Vec<(Option<View<M>>, &'static str)>, align: Align) -> View<M> {
        let parts = parts
            .into_iter()
            .filter_map(|(part, key)| Some(part?.key(key)));
        View::from(crate::row(parts).spacing(TOOLBAR_SPACING)).align(align, Align::Center)
    }

    fn swiped(&self) -> impl Fn(Drag) -> M + 'static {
        let told = Rc::clone(&self.told);
        move |drag| {
            let along = if drag.finger == Finger::Pointer {
                0.0
            } else {
                drag.dx
            };
            told(AppWindowMessage::SidebarSwiped(along))
        }
    }

    fn sidebar_button(&self) -> View<M> {
        let button: View<M> = icon_button("sidebar-show-symbolic", tr!("show-sidebar"))
            .flat()
            .small()
            .on_press((self.told)(AppWindowMessage::Sidebar))
            .into();
        navigation::capsule([button])
    }

    fn leading_buttons(back: Option<M>, extra: Vec<View<M>>) -> Vec<View<M>> {
        match back {
            Some(back) => vec![
                icon_button("go-previous-symbolic", tr!("back"))
                    .flat()
                    .small()
                    .on_press(back)
                    .key("back")
                    .into(),
            ],
            None => extra,
        }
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
        let items = moved.into_iter().chain(items).collect();
        let told = Rc::clone(&self.told);
        // A capsule telling which of its buttons it left out, and taking
        // no room once all of them have.
        let actions = (!actions.is_empty()).then(|| {
            let row = crate::row(actions)
                .spacing(navigation::CAPSULE_ROOM)
                .on_overflow(move |left| {
                    told(AppWindowMessage::ActionsLeftOut(title.clone(), left))
                });
            navigation::pill(row, Insets::all(navigation::CAPSULE_ROOM)).collapse_when_empty()
        });
        let window_menu = menu.then(|| navigation::capsule([self.menu_button(items, submenu)]));
        [actions, window_menu]
    }

    #[track_caller]
    fn page(
        &self,
        page: Page<M>,
        start: bool,
        back: Option<M>,
        menu: bool,
        shows_sidebar: bool,
    ) -> View<M> {
        // The window's buttons are three small circles off any pill, as far
        // in as on the panel's top row.
        let start = start.then(|| self.start()).flatten();
        let left = if start.is_some() {
            self.window.inset() + PANEL_SIDES
        } else {
            TOOLBAR_SIDES
        };
        let end = self.end();
        let right = if end.is_some() {
            self.window.inset() + PANEL_SIDES
        } else {
            TOOLBAR_SIDES
        };
        let back = page.back.or(back);
        let leading = Self::leading_buttons(back.clone(), page.leading);
        let [actions, window_menu] = self.trailing(
            page.title.clone().unwrap_or_default(),
            page.actions,
            (page.menu, page.submenu),
            menu,
        );
        let grouped =
            |buttons: Vec<View<M>>| (!buttons.is_empty()).then(|| navigation::capsule(buttons));
        let large = page
            .title
            .clone()
            .filter(|_| page.scrolled && self.window.mobile);
        let title = self.title(page.title.clone(), large.is_some());
        let up = page.up.map(|up| navigation::capsule([up]));
        let sidebar = shows_sidebar.then(|| self.sidebar_button());
        let leading = vec![
            (start, "start"),
            (sidebar, "sidebar"),
            (grouped(leading), "leading"),
            (up, "up"),
        ];
        let trailing = vec![
            (actions, "actions"),
            (window_menu, "trailing"),
            (end, "end"),
        ];
        let middle = page.middle.unwrap_or(title);
        // One the page keyed keeps its key, which it may focus it by.
        let middle = match middle.key {
            Some(_) => middle,
            None => middle.key("title"),
        };
        // The middle keeps the lanes' spacing from them, however short of
        // room the toolbar is.
        let middle = (middle.align(Align::Center, Align::Center))
            .margin(Insets {
                left: TOOLBAR_SPACING,
                right: TOOLBAR_SPACING,
                ..Insets::default()
            })
            .shrink_limit(MIDDLE_LEAST);
        let bar = crate::centered_row(
            Self::lane(leading, Align::Start),
            middle,
            Self::lane(trailing, Align::End),
        )
        .margin(Insets {
            right,
            left,
            ..Insets::default()
        })
        .min_size(0.0, TOOLBAR)
        .window_handle()
        .align(Align::Fill, Align::Start)
        .key("toolbar");
        let content = if page.scrolled {
            let below = if page.pill.is_some() {
                navigation::PILL + navigation::PILL_BOTTOM
            } else {
                0.0
            };
            self.scrolled(page.content, page.title, large.as_deref(), below)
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
        let shown = crate::overlay![content.expand(), ..pinned, bar, ..page.pill]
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
        let top = self.panel_top();
        let rows = if narrow {
            sidebar.on_pick_within(away.clone())
        } else {
            sidebar
        };
        let inset = self.window.inset();
        let panel = Self::panel_of(top, rows, width, narrow, true, inset);
        let panel = slid(panel, docked || out, -(width + inset));
        let panel = if out {
            panel
                .shortcut("Escape", away.clone())
                .on_drag_along(Axis::Across, self.swiped())
        } else {
            panel
        };
        let page = self.page(page, !docked, None, true, narrow);
        // Only while the app is used by touch, so that the pointer presses
        // what is at the window's very start.
        let edge = (narrow && !out && crate::density::touch()).then(|| {
            empty()
                .min_width(SWIPE_EDGE)
                .align(Align::Start, Align::Fill)
                .on_drag_along(Axis::Across, self.swiped())
                .key("edge")
        });
        crate::overlay![
            page.margin(Insets {
                left: left_room,
                ..Insets::default()
            })
            .key("page"),
            ..edge,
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
            (true, Some(page)) => self.page(page, true, Some(back), true, false),
            (true, None) => crate::column![
                self.top_row(TOOLBAR, self.window.inset() + PANEL_SIDES, true, true),
                list.expand(),
            ]
            .background(paint::WINDOW)
            .into(),
            (false, page) => {
                let top = self.panel_top();
                let page = page.unwrap_or_else(|| Page::new(empty()));
                beside(
                    Self::panel_of(top, list, width, false, true, self.window.inset()),
                    self.page(page, false, None, true, false),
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
        let inset = self.window.inset();
        let panel = Self::panel_of(self.info_top(), info, width, !docked, false, inset);
        let panel = slid(panel, shown, width + inset);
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
        let under = self.window.scrolled_under.as_ref() == Some(&title);
        let title = navigation::pill(
            label(title)
                .font(Font::HEADING)
                .ellipsize()
                .align(Align::Center, Align::Center),
            Insets::x(TITLE_SIDES),
        );
        if !large {
            return title;
        }
        title
            .opacity(if under { 1.0 } else { 0.0 })
            .animate(Spring::QUICK)
            .hidden_from_access()
    }

    #[track_caller]
    fn scrolled(
        &self,
        content: View<M>,
        title: Option<String>,
        large: Option<&str>,
        below: f32,
    ) -> View<M> {
        let heading = large.map(|large| {
            large_title(large)
                .min_size(0.0, LARGE_TITLE)
                .margin(Insets {
                    left: TOOLBAR_SIDES,
                    right: TOOLBAR_SIDES,
                    ..Insets::default()
                })
        });
        let column = crate::column![..heading, content].margin(Insets {
            top: TOOLBAR,
            bottom: below,
            ..Insets::default()
        });
        // Its bar, and what is sticky in it, keep clear of the toolbar; its
        // bar keeps clear of the window's corner too.
        let scrolled = View::from(scroll(Axis::Down, column).key(("page", title.clone())))
            .bar_ends(TOOLBAR, meridian_style::WINDOW_RADIUS)
            .covered(TOOLBAR);
        // Under the toolbar once anything has gone under it, or the large
        // title the page opens with.
        let past = if large.is_some() { LARGE_TITLE } else { 1.0 };
        let told = Rc::clone(&self.told);
        let title = title.unwrap_or_default();
        scrolled.on_scrolled_past(past, move |under| {
            told(AppWindowMessage::ScrolledUnder(title.clone(), under))
        })
    }
}

impl AppWindow {
    /// A window on `display`, or with none under a test's driver, for a
    /// [`crate::Component`] that manages one or more windows of its own.
    pub fn new<M: 'static>(
        display: Option<&Display>,
        about: About,
        sender: &Sender<M>,
        told: impl Fn(AppWindowMessage) -> M + 'static,
    ) -> Self {
        Self::on(display, about, sender, told)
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
            inset: Cell::new(INSET),
            shown: None,
            mobile,
            scrolled_under: None,
            left_out: HashMap::new(),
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

    /// Starts with the sidebar hidden on wide windows.
    #[must_use]
    pub fn sidebar_hidden(mut self, hidden: bool) -> Self {
        self.sidebar_hidden = hidden;
        self
    }

    /// Starts with the info sidebar hidden on wide windows.
    #[must_use]
    pub fn info_hidden(mut self, hidden: bool) -> Self {
        self.info_hidden = hidden;
        self
    }

    /// Whether the sidebar is hidden on wide windows.
    #[must_use]
    pub fn is_sidebar_hidden(&self) -> bool {
        self.sidebar_hidden
    }

    /// Whether the info sidebar is hidden on wide windows.
    #[must_use]
    pub fn is_info_hidden(&self) -> bool {
        self.info_hidden
    }

    /// `cx` with this window's size and narrow/mobile state filled in.
    #[must_use]
    pub fn context(&self, cx: &crate::Context) -> crate::Context {
        crate::Context {
            style: cx.style,
            window: Some(self.facts()),
        }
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
            AppWindowMessage::SidebarSwiped(along) if self.narrow() => {
                if along >= SWIPE_FAR {
                    self.sidebar_out = true;
                    self.info_out = false;
                } else if along <= -SWIPE_FAR {
                    self.sidebar_out = false;
                }
            }
            AppWindowMessage::SidebarSwiped(_) => {}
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
            AppWindowMessage::ScrolledUnder(title, under) => {
                self.scrolled_under = under.then_some(title);
            }
            AppWindowMessage::ActionsLeftOut(title, actions) => {
                self.left_out.insert(title, actions);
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
        let inset = self.inset();
        let sidebar = (width * SIDEBAR_SHARE).clamp(SIDEBAR_LEAST, SIDEBAR_MOST);
        let left = match panel {
            Some(Panel::Sidebar(_)) if !narrow && !self.sidebar_hidden => sidebar + inset,
            Some(Panel::List { .. }) if !narrow => {
                (width * LIST_SHARE).clamp(LIST_LEAST, LIST_MOST) + inset
            }
            _ => 0.0,
        };
        self.left_room.set(left);
        let info_docked = info_docks(width, left, inset);
        let info_out = !info_docked && self.info_out;
        let info_shown = if info_docked {
            !self.info_hidden
        } else {
            info_out
        };
        let right = if self.has_info.get() && info_docked && info_shown {
            sidebar + inset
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
            .is_none_or(|width| info_docks(width, self.left_room.get(), self.inset()))
    }

    fn inset(&self) -> f32 {
        self.inset.get()
    }

    fn panel_row(&self) -> f32 {
        TOOLBAR - 2.0 * self.inset()
    }

    /// Whether the window is too narrow for a panel beside its page.
    #[must_use]
    pub fn narrow(&self) -> bool {
        self.width.is_some_and(|width| width < SPLIT_WIDTH)
    }

    /// How wide and tall the window was last laid out, once it has been.
    #[must_use]
    pub fn size(&self) -> Option<(f32, f32)> {
        self.width.zip(self.height)
    }

    pub(crate) fn facts(&self) -> crate::app::WindowFacts {
        let narrow = self.narrow();
        let info_docked = self.info_docks();
        crate::app::WindowFacts {
            narrow,
            mobile: self.mobile,
            size: self.width.zip(self.height),
            state: self.state,
            sidebar_open: if narrow {
                self.sidebar_out
            } else {
                !self.sidebar_hidden
            },
            sidebar_floating: narrow,
            info_open: if info_docked {
                !self.info_hidden
            } else {
                self.info_out
            },
            info_floating: !info_docked,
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
    #[expect(
        clippy::too_many_lines,
        reason = "the window's parts and its keys in one place"
    )]
    pub fn window<M: Clone + 'static>(
        &self,
        key: impl Hash,
        options: WindowOptions,
        body: Body<M>,
        told: impl Fn(AppWindowMessage) -> M + 'static,
        close: M,
        corner_scale: f32,
    ) -> Surface<M> {
        self.inset.set((INSET * corner_scale.max(0.5)).round());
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
            sidebars: (
                matches!(panel, Some(Panel::Sidebar(_))).then_some(if narrow {
                    self.sidebar_out
                } else {
                    !self.sidebar_hidden
                }),
                self.has_info.get().then_some(info_shown),
            ),
        };
        let sidebar_out = narrow && self.sidebar_out;
        let main = match panel {
            None => {
                let page = page.unwrap_or_else(|| Page::new(empty()));
                chrome.page(page, true, None, true, false)
            }
            Some(Panel::Sidebar(sidebar)) => {
                let page = page.unwrap_or_else(|| Page::new(empty()));
                chrome.with_sidebar(sidebar, page, sidebar_width, left_room, narrow, sidebar_out)
            }
            Some(Panel::List { list, back }) => {
                chrome.with_list(list, page, back, narrow, left_room - self.inset())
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
            .on_sized(move |width, height| sized(AppWindowMessage::Sized(width, height)));
        let root = shortcuts
            .into_iter()
            .fold(root, |root, (accelerator, message)| {
                root.shortcut(&accelerator, message)
            });
        let root = root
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

fn info_docks(width: f32, left_room: f32, inset: f32) -> bool {
    let info = (width * SIDEBAR_SHARE).clamp(SIDEBAR_LEAST, SIDEBAR_MOST) + inset;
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
