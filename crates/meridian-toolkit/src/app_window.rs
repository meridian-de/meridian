//! What every app's main window is: a panel floating inset at its side
//! when it has a sidebar or a list, and one at its other side for details
//! of what the page shows, its page under a toolbar on the window's ground,
//! the window's own buttons, a window menu with the app's keyboard
//! shortcuts and its about dialog, and the keys that close it.

mod body;
mod chrome;
mod page;
mod state;
#[cfg(test)]
mod tests;
mod toolbar;

pub use self::{
    body::{Body, WindowGeometry},
    page::Page,
    toolbar::ToolbarItem,
};

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    hash::Hash,
    rc::Rc,
    time::Duration,
};

use meridian_motion::Spring;

#[cfg(test)]
use crate::Sender;
use crate::{
    WidgetInput, WidgetLayout, WidgetMotion,
    about::About,
    app::{Surface, window},
    display::Display,
    navigation,
    preferences::{ButtonLayout, Following},
    sender::{NotOpened, ToastAsk},
    shortcuts::ShortcutSection,
    surface::{WindowOptions, WindowState},
    view::{Axis, Drag, Insets, Sink, View, Widget, empty},
};

use self::{
    body::{Keys, Panel, TakenBack},
    chrome::{Chrome, crossfade_keyed_page},
};

/// How tall the toolbar over a page is at the default corner size.
pub const TOOLBAR: f32 = navigation::CAPSULE + 2.0 * INSET;
pub(crate) const SPLIT_WIDTH: f32 = 600.0;
#[cfg(any(test, feature = "testing"))]
pub(crate) const TOOLBAR_SIDES: f32 = INSET;
pub(crate) const TOOLBAR_SPACING: f32 = 8.0;
/// How narrow the middle of the toolbar, a title or a path with what is
/// beside it, gets before the actions leave for the window menu.
pub(crate) const MIDDLE_LEAST: f32 = 240.0;
const TITLE_SIDES: f32 = 14.0;
const SUBTITLE_CAPSULE: f32 = 43.0;
pub(crate) const INSET: f32 = 5.0;
/// Room before the window's buttons on the panel's top row.
pub(crate) const PANEL_SIDES: f32 = 13.0;
pub(crate) const PANEL_TOP: f32 = 10.0;

pub(crate) fn window_inset(corner_scale: f32) -> f32 {
    (INSET * corner_scale.max(0.5)).round()
}

/// How tall the toolbar over a page is at `corner_scale` in the current
/// touch density; call during view description so [`crate::touch_density`]
/// reflects the component being described.
pub fn toolbar_height(corner_scale: f32) -> f32 {
    navigation::capsule_height() + 2.0 * window_inset(corner_scale)
}

pub(crate) fn panel_radius(style: &meridian_style::Style) -> f32 {
    let inset = window_inset(style.corner_scale);
    let gap = if style.simple_corners {
        inset
    } else {
        inset / meridian_style::CONTINUOUS
    };
    (meridian_style::WINDOW_RADIUS * style.corner_scale - gap).max(0.0)
}
pub(crate) const SIDEBAR_SHARE: f32 = 0.25;
pub(crate) const SIDEBAR_LEAST: f32 = 200.0;
pub(crate) const SIDEBAR_MOST: f32 = 280.0;
pub(crate) const LIST_SHARE: f32 = 0.3;
pub(crate) const LIST_LEAST: f32 = 240.0;
pub(crate) const LIST_MOST: f32 = 380.0;
pub(crate) const PAGE_LEAST: f32 = 400.0;
pub(crate) const SLIDE: Spring = Spring::QUICK;
const TOAST_PLAIN: Duration = Duration::from_secs(4);
const TOAST_ACTION: Duration = Duration::from_secs(8);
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
    /// The active toast was closed or expired.
    ToastAway,
    /// How many of its buffers' pixels a logical pixel of the window is.
    Scale(f32),
    /// The display output the window is currently on, or `None` if unentered.
    Output(Option<crate::surface::Output>),
    /// The toolbar of the page of this title, as above, left these of its
    /// actions out for want of room, by their place among them.
    ActionsLeftOut(String, Vec<usize>),
    /// The toolbar of the page of this title measured this tall.
    ToolbarSized(String, f32),
    /// The toolbar of the page of this title had `available` width for its
    /// middle view, whose natural width measured `natural`.
    ToolbarMiddleFit(String, f32, f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    About,
    Shortcuts,
}

struct ActiveToast {
    generation: u64,
    text: String,
    action: Option<(String, Rc<dyn Fn()>)>,
    timeout: Duration,
}

/// The main window of an app, as every app has it, kept by the component
/// the app runs in.
pub struct AppWindow {
    display: Option<Display>,
    about: About,
    shortcuts: Vec<ShortcutSection>,
    body_shortcut_sections: RefCell<Option<Vec<ShortcutSection>>>,
    body_shortcuts: RefCell<Vec<ShortcutSection>>,
    body_bound_shortcuts: RefCell<Vec<String>>,
    layout: ButtonLayout,
    _following: Following,
    state: WindowState,
    width: Option<f32>,
    height: Option<f32>,
    sidebar_hidden: bool,
    sidebar_out: bool,
    sidebar_toggled: bool,
    sidebar_hidden_default: Cell<bool>,
    sidebar_controlled: Cell<Option<bool>>,
    info_hidden: bool,
    info_out: bool,
    info_toggled: bool,
    info_visible: Cell<bool>,
    has_sidebar: Cell<bool>,
    has_list: Cell<bool>,
    has_info: Cell<bool>,
    size_read: Cell<bool>,
    default_shortcuts: Cell<bool>,
    sidebar_bounds: Cell<Option<(f32, f32)>>,
    info_bounds: Cell<Option<(f32, f32)>>,
    inset: Cell<f32>,
    shown: Option<Shown>,
    scale: f32,
    output: Option<crate::surface::Output>,
    left_out: HashMap<String, Vec<usize>>,
    toolbar_heights: HashMap<String, f32>,
    switcher_dropped: HashMap<String, f32>,
    toast: Option<ActiveToast>,
    toast_gen: u64,
    tell_not_opened: NotOpened,
    quit: Option<Rc<dyn Fn()>>,
}

struct Rooms {
    sidebar: f32,
    list: f32,
    info: f32,
    left: f32,
    right: f32,
    sidebar_shown: bool,
    sidebar_out: bool,
    info_docked: bool,
    info_shown: bool,
    info_out: bool,
}

enum Dispatch<M> {
    Tell(Rc<dyn Fn(AppWindowMessage) -> M>),
    Run(Rc<dyn Fn(AppWindowMessage)>),
}

impl<M> Clone for Dispatch<M> {
    fn clone(&self) -> Self {
        match self {
            Self::Tell(told) => Self::Tell(Rc::clone(told)),
            Self::Run(run) => Self::Run(Rc::clone(run)),
        }
    }
}

impl<M: 'static> Dispatch<M> {
    fn sink(&self, message: AppWindowMessage) -> Sink<M> {
        match self {
            Self::Tell(told) => Sink::Tell(told(message)),
            Self::Run(run) => {
                let run = Rc::clone(run);
                Sink::Run(Rc::new(move || run(message.clone())))
            }
        }
    }

    fn attach_edge_swipe(
        &self,
        mut view: View<M>,
        edge: f32,
        map: impl Fn(Drag) -> AppWindowMessage + 'static,
    ) -> View<M> {
        view.handlers_mut().drag_edge = Some(edge);
        self.attach_drag_across(view, map)
    }

    fn attach_drag_across(
        &self,
        mut view: View<M>,
        map: impl Fn(Drag) -> AppWindowMessage + 'static,
    ) -> View<M> {
        match self {
            Self::Tell(told) => {
                let told = Rc::clone(told);
                view.on_drag_along(Axis::Across, move |drag| told(map(drag)))
            }
            Self::Run(run) => {
                let run = Rc::clone(run);
                view.handlers_mut().drag_along = Some(Axis::Across);
                view.run_mut().drag = Some(Rc::new(move |drag| run(map(drag))));
                view
            }
        }
    }

    fn attach_overflow(&self, mut view: View<M>, title: String) -> View<M> {
        match self {
            Self::Tell(told) => {
                let told = Rc::clone(told);
                view.on_overflow(move |left| {
                    told(AppWindowMessage::ActionsLeftOut(title.clone(), left))
                })
            }
            Self::Run(run) => {
                let run = Rc::clone(run);
                view.run_mut().left_out = Some(Rc::new(move |left| {
                    run(AppWindowMessage::ActionsLeftOut(title.clone(), left));
                }));
                view
            }
        }
    }

    fn attach_sized(&self, mut view: View<M>) -> View<M> {
        match self {
            Self::Tell(told) => {
                let told = Rc::clone(told);
                view.on_sized(move |width, height| told(AppWindowMessage::Sized(width, height)))
            }
            Self::Run(run) => {
                let run = Rc::clone(run);
                view.run_mut().sized = Some(Rc::new(move |width, height| {
                    run(AppWindowMessage::Sized(width, height));
                }));
                view
            }
        }
    }

    fn attach_toolbar_size(&self, mut view: View<M>, title: String) -> View<M> {
        match self {
            Self::Tell(told) => {
                let told = Rc::clone(told);
                view.on_sized(move |_, height| {
                    told(AppWindowMessage::ToolbarSized(title.clone(), height))
                })
            }
            Self::Run(run) => {
                let run = Rc::clone(run);
                view.run_mut().sized = Some(Rc::new(move |_, height| {
                    run(AppWindowMessage::ToolbarSized(title.clone(), height));
                }));
                view
            }
        }
    }

    fn attach_middle_fit(&self, mut view: View<M>, title: String) -> View<M> {
        match self {
            Self::Tell(told) => {
                let told = Rc::clone(told);
                view.handlers_mut().middle_fit = Some(Rc::new(move |available, natural| {
                    told(AppWindowMessage::ToolbarMiddleFit(
                        title.clone(),
                        available,
                        natural,
                    ))
                }));
                view
            }
            Self::Run(run) => {
                let run = Rc::clone(run);
                view.run_mut().middle_fit = Some(Rc::new(move |available, natural| {
                    run(AppWindowMessage::ToolbarMiddleFit(
                        title.clone(),
                        available,
                        natural,
                    ));
                }));
                view
            }
        }
    }
}

struct WindowBindings<M> {
    shortcuts: Vec<(String, M)>,
    default_shortcuts: bool,
    sidebar_toggle: Sink<M>,
    info_toggle: Sink<M>,
    keys: Option<Keys<M>>,
}

impl AppWindow {
    /// A window on `display`, or with none under a test's driver, for a
    /// [`crate::surface::Component`] that manages one or more windows of its own.
    #[cfg(test)]
    pub fn new<M: 'static>(
        display: Option<&Display>,
        about: About,
        sender: &Sender<M>,
        told: impl Fn(AppWindowMessage) -> M + 'static,
    ) -> Self {
        Self::on(display, about, sender, told)
    }

    #[cfg(test)]
    pub(crate) fn on<M: 'static>(
        display: Option<&Display>,
        about: About,
        sender: &Sender<M>,
        told: impl Fn(AppWindowMessage) -> M + 'static,
    ) -> Self {
        let sender = sender.clone();
        let run: Rc<dyn Fn(AppWindowMessage)> = Rc::new(move |msg| sender.send(told(msg)));
        Self::on_run(display, about, &run)
    }

    pub(crate) fn on_run(
        display: Option<&Display>,
        about: About,
        run: &Rc<dyn Fn(AppWindowMessage)>,
    ) -> Self {
        let laying = Rc::clone(run);
        let following = ButtonLayout::follow(move |layout| {
            laying(AppWindowMessage::Layout(layout));
        });
        let telling = Rc::clone(run);
        let tell_not_opened: NotOpened =
            Rc::new(move |uri| telling(AppWindowMessage::NotOpened(uri)));
        Self {
            display: display.cloned(),
            about,
            shortcuts: Vec::new(),
            body_shortcut_sections: RefCell::new(None),
            body_shortcuts: RefCell::new(Vec::new()),
            body_bound_shortcuts: RefCell::new(Vec::new()),
            layout: ButtonLayout::default(),
            _following: following,
            state: WindowState::default(),
            width: None,
            height: None,
            sidebar_hidden: false,
            sidebar_out: false,
            sidebar_toggled: false,
            sidebar_hidden_default: Cell::new(false),
            sidebar_controlled: Cell::new(None),
            info_hidden: false,
            info_out: false,
            info_toggled: false,
            info_visible: Cell::new(false),
            has_sidebar: Cell::new(false),
            has_list: Cell::new(false),
            has_info: Cell::new(false),
            size_read: Cell::new(false),
            default_shortcuts: Cell::new(true),
            sidebar_bounds: Cell::new(None),
            info_bounds: Cell::new(None),
            inset: Cell::new(INSET),
            shown: None,
            scale: 1.0,
            output: None,
            left_out: HashMap::new(),
            toolbar_heights: HashMap::new(),
            switcher_dropped: HashMap::new(),
            toast: None,
            toast_gen: 0,
            tell_not_opened,
            quit: None,
        }
    }

    pub(crate) fn on_quit(mut self, quit: Rc<dyn Fn()>) -> Self {
        self.quit = Some(quit);
        self
    }

    pub(crate) fn show_toast(&mut self, ask: ToastAsk) {
        self.toast_gen = self.toast_gen.wrapping_add(1);
        let timeout = if ask.action.is_some() {
            TOAST_ACTION
        } else {
            TOAST_PLAIN
        };
        self.toast = Some(ActiveToast {
            generation: self.toast_gen,
            text: ask.text,
            action: ask.action,
            timeout,
        });
    }

    /// The app's own `shortcuts`, listed after those every window has;
    /// overridden per frame when [`Body::shortcuts`] is set.
    #[must_use]
    pub fn shortcuts(mut self, shortcuts: Vec<ShortcutSection>) -> Self {
        self.shortcuts = shortcuts;
        self
    }

    /// `cx` with this window's size and narrow state filled in.
    #[must_use]
    pub fn context(&self, cx: &crate::Context) -> crate::Context {
        crate::Context {
            style: cx.style,
            window: Some(self.facts()),
            size_read: Cell::new(false),
        }
    }

    pub(crate) fn reset_size_read(&self) {
        self.size_read.set(false);
    }

    pub(crate) fn note_size_read(&self, read: bool) {
        if read {
            self.size_read.set(true);
        }
    }

    /// Whether the window is too narrow for a panel beside its page.
    #[must_use]
    pub fn narrow(&self) -> bool {
        self.width.is_some_and(|width| width < SPLIT_WIDTH)
    }

    pub(crate) fn geometry(&self) -> Option<WindowGeometry> {
        let (width, height) = self.width.zip(self.height)?;
        Some(WindowGeometry {
            width,
            height,
            state: self.state,
            output: self.output.clone(),
        })
    }

    pub(crate) fn facts(&self) -> crate::app::WindowFacts {
        let narrow = self.narrow();
        let info_docked = self.info_docks();
        let info_open = if self.has_info.get() {
            self.info_visible.get()
        } else if info_docked {
            !self.info_hidden
        } else {
            self.info_out
        };
        let sidebar_open = match self.sidebar_controlled.get() {
            Some(open) => open,
            None if narrow => self.sidebar_out,
            None => !self.docked_sidebar_hidden(),
        };
        crate::app::WindowFacts {
            narrow,
            scale: self.scale,
            size: self.width.zip(self.height),
            state: self.state,
            output: self.output.clone(),
            sidebar_open,
            sidebar_floating: narrow,
            info_open,
            info_floating: !info_docked,
        }
    }

    /// The main window, known by `key` among the component's surfaces and
    /// made as `options` say, showing `body` with the dialog shown over it.
    /// `close` is told as it is asked to close, by its button, Ctrl+W,
    /// Ctrl+Q or the compositor, unless `body` has another told then.
    #[cfg(test)]
    pub fn window<M: Clone + 'static>(
        &self,
        key: impl Hash,
        options: WindowOptions,
        body: Body<M>,
        told: impl Fn(AppWindowMessage) -> M + 'static,
        close: M,
        corner_scale: f32,
    ) -> Surface<M> {
        self.build_window(
            key,
            options,
            body,
            Dispatch::Tell(Rc::new(told)),
            Sink::Tell(close),
            corner_scale,
        )
    }

    pub(crate) fn managed_window<M: Clone + 'static>(
        &self,
        key: impl Hash,
        options: WindowOptions,
        body: Body<M>,
        run: Rc<dyn Fn(AppWindowMessage)>,
        close: Rc<dyn Fn()>,
        corner_scale: f32,
    ) -> Surface<M> {
        self.build_window(
            key,
            options,
            body,
            Dispatch::Run(run),
            Sink::Run(close),
            corner_scale,
        )
    }

    fn build_window<M: Clone + 'static>(
        &self,
        key: impl Hash,
        mut options: WindowOptions,
        body: Body<M>,
        told: Dispatch<M>,
        close: Sink<M>,
        corner_scale: f32,
    ) -> Surface<M> {
        self.inset.set(window_inset(corner_scale));
        let width = self.width.unwrap_or(options.size.0 as f32);
        let Body {
            mut panel,
            mut page,
            menu,
            menu_footer,
            mut over,
            list_leading,
            list_title,
            actions,
            keys,
            shortcuts,
            documented_shortcuts,
            shortcut_sections,
            info,
            sidebar_width,
            info_width,
            sidebar_hidden_default,
            sidebar_open,
            info_hidden_default,
            info_open,
            close: asked_first,
            taken_back,
            default_shortcuts,
            window_title,
            window_menu,
            toast_bottom,
            window_change: _,
        } = body;
        if let Some(title) = window_title {
            options.title = title;
        }
        self.record_body_shortcuts(
            default_shortcuts,
            shortcut_sections,
            &shortcuts,
            documented_shortcuts,
        );
        collect_page_overlays(&mut page, &mut panel, &mut over);
        let close = asked_first.map_or(close, Sink::Tell);
        let (controlled_sidebar, sidebar_toggle, sidebar_away) = resolve_panel_controls(
            sidebar_open,
            &told,
            AppWindowMessage::Sidebar,
            AppWindowMessage::SidebarAway,
        );
        let (controlled_info, info_toggle, info_away) = resolve_panel_controls(
            info_open,
            &told,
            AppWindowMessage::Info,
            AppWindowMessage::InfoAway,
        );
        self.has_sidebar
            .set(matches!(panel, Some(Panel::Sidebar(_))));
        self.has_list.set(matches!(panel, Some(Panel::List { .. })));
        self.has_info.set(info.is_some());
        self.sidebar_bounds.set(sidebar_width);
        self.info_bounds.set(info_width);
        self.sidebar_hidden_default.set(sidebar_hidden_default);
        self.sidebar_controlled.set(controlled_sidebar);
        let rooms = self.rooms(
            width,
            sidebar_hidden_default,
            controlled_sidebar,
            info_hidden_default,
            controlled_info,
        );
        let chrome = Chrome {
            window: self,
            told: told.clone(),
            close: close.clone(),
            sidebar_toggle: sidebar_toggle.clone(),
            sidebar_away,
            info_toggle: info_toggle.clone(),
            menu: RefCell::new(menu),
            menu_footer: RefCell::new(menu_footer),
            leading: RefCell::new(list_leading),
            panel_title: RefCell::new(list_title),
            actions: RefCell::new(actions),
            end_on_info: rooms.right > 0.0,
            sidebars: self.sidebar_visibility(panel.as_ref(), &rooms),
            show_window_menu: window_menu,
        };
        let shown = self.compose_body(&chrome, panel, page, info, &rooms, info_away);
        let dialog = self.dialog(&told);
        let active_toast = self.active_toast(&told, toast_bottom);
        let root =
            told.attach_sized(crate::overlay![shown, ..over, ..active_toast, ..dialog].into());
        let bindings = WindowBindings {
            shortcuts,
            default_shortcuts,
            sidebar_toggle,
            info_toggle,
            keys,
        };
        let root = self.attach_window_shortcuts(root, bindings, &told, &close);
        bind_window_surface(window(key, options, root), close, told, taken_back)
    }

    fn sidebar_visibility<M>(
        &self,
        panel: Option<&Panel<M>>,
        rooms: &Rooms,
    ) -> (Option<bool>, Option<bool>) {
        let narrow = self.narrow();
        let leading = match panel {
            Some(Panel::Sidebar(_)) => Some(rooms.sidebar_shown),
            Some(Panel::List { .. }) if !narrow => Some(rooms.sidebar_shown),
            _ => None,
        };
        (leading, self.has_info.get().then_some(rooms.info_shown))
    }

    fn compose_body<M: Clone + 'static>(
        &self,
        chrome: &Chrome<'_, M>,
        panel: Option<Panel<M>>,
        page: Option<Page<M>>,
        info: Option<View<M>>,
        rooms: &Rooms,
        info_away: Sink<M>,
    ) -> View<M> {
        let narrow = self.narrow();
        let sidebar_out = rooms.sidebar_out;
        let main = match panel {
            None => {
                let page = page.unwrap_or_else(|| Page::new(empty()));
                let page_key = page.key;
                let view = chrome.page(page, true, None, true, false);
                crossfade_keyed_page(view, page_key, "page-stack")
            }
            Some(Panel::Sidebar(sidebar)) => {
                let page = page.unwrap_or_else(|| Page::new(empty()));
                chrome.with_sidebar(
                    sidebar,
                    page,
                    rooms.sidebar,
                    rooms.left,
                    narrow,
                    sidebar_out,
                )
            }
            Some(Panel::List { list, back }) => {
                chrome.with_list(list, page, back, narrow, rooms.list, rooms.left)
            }
            Some(Panel::Pages { pages, back }) => chrome.with_pages(pages, &back),
        };
        let main = main
            .margin(Insets {
                right: rooms.right,
                ..Insets::default()
            })
            .key("main");
        let info = info.map(|info| {
            chrome.info_sidebar(
                info,
                rooms.info,
                rooms.info_docked,
                rooms.info_shown,
                rooms.info_out,
                info_away,
            )
        });
        // The sidebars slide and fade as they are put away and come back,
        // the page widening and narrowing with them.
        View::from(crate::overlay![main, ..info.into_iter().flatten()]).transition(
            SLIDE,
            (
                rooms.left > 0.0,
                sidebar_out,
                rooms.right > 0.0,
                rooms.info_out,
            ),
        )
    }

    fn attach_window_shortcuts<M: Clone + 'static>(
        &self,
        root: View<M>,
        bindings: WindowBindings<M>,
        told: &Dispatch<M>,
        close: &Sink<M>,
    ) -> View<M> {
        let narrow = self.narrow();
        let root = bindings
            .shortcuts
            .into_iter()
            .fold(root, |root, (accelerator, message)| {
                root.shortcut(&accelerator, message)
            });
        let root = if bindings.default_shortcuts {
            let root = if self.app_overrides_shortcut("<Control>w") {
                root
            } else {
                close.clone().attach_shortcut(root, "<Control>w")
            };
            let root = if self.app_overrides_shortcut("<Control>q") {
                root
            } else if let Some(quit) = &self.quit {
                Sink::Run(Rc::clone(quit)).attach_shortcut(root, "<Control>q")
            } else {
                close.clone().attach_shortcut(root, "<Control>q")
            };
            if self.app_overrides_shortcut("<Control>question") {
                root
            } else {
                told.sink(AppWindowMessage::Shortcuts)
                    .attach_shortcut(root, "<Control>question")
            }
        } else {
            root
        };
        let root = if self.has_sidebar.get() || (self.has_list.get() && !narrow) {
            bindings.sidebar_toggle.attach_shortcut(root, SIDEBAR_KEY)
        } else {
            root
        };
        let root = if self.has_info.get() {
            bindings.info_toggle.attach_shortcut(root, INFO_KEY)
        } else {
            root
        };
        match bindings.keys {
            Some(keys) => root.on_key(move |keystroke| keys(keystroke)),
            None => root,
        }
    }
}

fn resolve_panel_controls<M: Clone + 'static>(
    controlled: Option<(bool, M)>,
    told: &Dispatch<M>,
    toggle: AppWindowMessage,
    away: AppWindowMessage,
) -> (Option<bool>, Sink<M>, Sink<M>) {
    match controlled {
        Some((open, on_toggle)) => (
            Some(open),
            Sink::Tell(on_toggle.clone()),
            Sink::Tell(on_toggle),
        ),
        None => (None, told.sink(toggle), told.sink(away)),
    }
}

fn collect_page_overlays<M>(
    page: &mut Option<Page<M>>,
    panel: &mut Option<Panel<M>>,
    over: &mut Vec<View<M>>,
) {
    if let Some(page) = page {
        over.splice(0..0, std::mem::take(&mut page.over));
    }
    if let Some(Panel::Pages { pages, .. }) = panel
        && let Some(top) = pages.last_mut()
    {
        over.splice(0..0, std::mem::take(&mut top.over));
    }
}

fn bind_window_surface<M: 'static>(
    window: Surface<M>,
    close: Sink<M>,
    told: Dispatch<M>,
    taken_back: Option<TakenBack<M>>,
) -> Surface<M> {
    let window = match close {
        Sink::Tell(close) => window.on_close(close),
        Sink::Run(close) => window.on_close_run(close),
    };
    let window = match told {
        Dispatch::Tell(told) => {
            let state = Rc::clone(&told);
            let output = Rc::clone(&told);
            window
                .on_window_state(move |changed| state(AppWindowMessage::State(changed)))
                .on_output_info(move |info| output(AppWindowMessage::Output(info)))
                .on_scale(move |scale| told(AppWindowMessage::Scale(scale)))
        }
        Dispatch::Run(run) => {
            let state = Rc::clone(&run);
            let output = Rc::clone(&run);
            window
                .on_window_state_run(move |changed| state(AppWindowMessage::State(changed)))
                .on_output_info_run(move |info| output(AppWindowMessage::Output(info)))
                .on_scale_run(move |scale| run(AppWindowMessage::Scale(scale)))
        }
    };
    match taken_back {
        Some(taken_back) => window.keeps_shortcuts(move |held| taken_back(held)),
        None => window,
    }
}
