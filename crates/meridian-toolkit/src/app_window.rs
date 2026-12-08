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
use meridian_style::{Color, Tier};

use crate::{
    IntoView, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMotion,
    about::{About, about_dialog_sink},
    app::{Sender, Surface, window},
    button::{Button, icon_button},
    controls,
    dialog::scrim_sink,
    display::Display,
    i18n::tr,
    menu::{MenuItem, menu, submenu},
    navigation::{self, PillAction},
    paint,
    preferences::{ButtonLayout, Following, WindowButton},
    sender::{NotOpened, ToastAsk},
    shortcuts::{ShortcutSection, shortcuts_dialog_sink},
    surface::{WindowOptions, WindowState},
    view::{
        Align, Axis, Boxed, Drag, Finger, Insets, Keystroke, Kind, Modifiers, Placed, Side, Sink,
        View, Widget, empty, label, scroll,
    },
    window_buttons::window_buttons_sink,
};

/// How tall the toolbar over a page is at the default corner size.
pub const TOOLBAR: f32 = navigation::CAPSULE + 2.0 * INSET;
pub(crate) const SPLIT_WIDTH: f32 = 600.0;
#[cfg(test)]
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
/// How long a plain toast stays before dismissing itself.
const TOAST_PLAIN: Duration = Duration::from_secs(4);
/// How long a toast with an action button stays before dismissing itself.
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
    /// The toast telling so was closed.
    NotOpenedAway,
    /// The active toast was closed or expired.
    ToastAway,
    /// How many of its buffers' pixels a logical pixel of the window is.
    Scale(f32),
    /// The display output the window is currently on, or `None` if unentered.
    Output(Option<crate::Output>),
    /// The toolbar of the page of this title, as above, left these of its
    /// actions out for want of room, by their place among them.
    ActionsLeftOut(String, Vec<usize>),
    /// The toolbar of the page of this title measured this tall.
    ToolbarSized(String, f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    About,
    Shortcuts,
}

/// A widget that can sit in a page's toolbar ([`Page::leading`],
/// [`Page::action`], or [`Body::action`]). [`Button`] is styled for the
/// toolbar automatically; other widgets such as segmented toggles or fields
/// are placed as given.
pub trait ToolbarItem<M> {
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

/// A page of an app's window: what it shows, under a toolbar holding its
/// title, a back button when it was opened from another page, and its
/// actions at the end.
pub struct Page<M> {
    content: View<M>,
    scrolled: bool,
    under_toolbar: bool,
    toolbar_hidden: Option<bool>,
    title: Option<String>,
    subtitle: Option<String>,
    back: Option<M>,
    leading: Vec<View<M>>,
    up: Option<View<M>>,
    middle: Option<View<M>>,
    actions: Vec<View<M>>,
    menu: Vec<MenuItem<M>>,
    submenu: Option<Submenu<M>>,
    pinned: Option<View<M>>,
    sticky_overlay: Option<View<M>>,
    placed: Option<Rc<dyn Fn(Placed) -> M>>,
    pill: Option<View<M>>,
    over: Vec<View<M>>,
    background: Option<Color>,
    key: Option<crate::view::Key>,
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
            under_toolbar: false,
            toolbar_hidden: None,
            title: None,
            subtitle: None,
            back: None,
            leading: Vec::new(),
            up: None,
            middle: None,
            actions: Vec::new(),
            menu: Vec::new(),
            submenu: None,
            pinned: None,
            sticky_overlay: None,
            placed: None,
            pill: None,
            over: Vec::new(),
            background: None,
            key: None,
        }
    }

    /// Identifies this page across updates so single-page and split-view
    /// detail switches crossfade cleanly on [`Spring::QUICK`].
    #[must_use]
    pub fn key(mut self, key: impl Hash) -> Self {
        self.key = Some(crate::view::Key::of(key));
        self
    }

    /// A page scrolling `content`, which starts clear of the toolbar while
    /// the page rests at its top. Each title keeps a place of its own the
    /// page is scrolled to.
    pub fn scrolled(content: impl IntoView<M>) -> Self {
        Self {
            scrolled: true,
            ..Self::new(content)
        }
    }

    /// Lets a non-scrolled page's content run behind the floating toolbar
    /// pills from `y = 0` (for full-bleed canvases or custom scroll views
    /// that manage their own top fade via [`crate::Scroll::scroll_insets`]).
    #[must_use]
    pub fn under_toolbar(mut self) -> Self {
        self.under_toolbar = true;
        self
    }

    /// Hides the toolbar, the window's buttons with it, or shows it: for a
    /// page whose content is seen whole while nothing is done with it, as a
    /// picture or a video in a fullscreen window is. It fades out as it is
    /// hidden and comes back at once.
    #[must_use]
    pub fn toolbar_hidden(mut self, hidden: bool) -> Self {
        self.toolbar_hidden = Some(hidden);
        self
    }

    /// Overrides the page background with a flat color (including translucent
    /// colors over a clear canvas, without compositor glass blur).
    #[must_use]
    pub fn background(mut self, color: Color) -> Self {
        self.background = Some(color);
        self
    }

    /// What the page is, never the app's name: a page that is all the app
    /// shows has none. The toolbar shows it in its middle.
    #[must_use]
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Secondary context shown dimmed under the page's title without changing
    /// scroll-position keying.
    #[must_use]
    pub fn subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    /// A back button telling `back`, which Escape and Alt+Left tell too.
    #[must_use]
    pub fn back(mut self, back: M) -> Self {
        self.back = Some(back);
        self
    }

    /// `item` at the toolbar's start: history buttons, segmented toggles, or
    /// compact toolbar controls.
    #[must_use]
    pub fn leading(mut self, item: impl ToolbarItem<M>) -> Self {
        self.leading.push(item.into_toolbar_item());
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

    /// `view` pinned under the toolbar above page content without overlapping
    /// top rows (such as a search bar or banner).
    #[must_use]
    pub fn pinned(mut self, view: Option<View<M>>) -> Self {
        self.pinned = view;
        self
    }

    /// `view` overlaid under the toolbar over scrolled content without shifting
    /// the scroll offset, for mid-scroll sticky section headers.
    #[must_use]
    pub fn sticky_overlay(mut self, view: Option<View<M>>) -> Self {
        self.sticky_overlay = view;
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

    /// `item` at the toolbar's end, after those before it and before the
    /// window menu; a button is flat unless it is suggested or destructive.
    /// Short of room, actions leave for the window menu as items named as
    /// their buttons are, the last first: ranked 0, 1 and on from the last
    /// for views of the page's middle given an `overflow_priority`. The info
    /// sidebar's button leaves after all of them.
    #[must_use]
    pub fn action(mut self, item: impl ToolbarItem<M>) -> Self {
        self.actions.push(item.into_toolbar_item());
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

    /// `views` shown over the whole window above the page and sidebars, such
    /// as a dialog or sheet owned by this page.
    #[must_use]
    pub fn over(mut self, views: impl IntoIterator<Item = impl IntoView<M>>) -> Self {
        self.over.extend(views.into_iter().map(Into::into));
        self
    }

    /// A dialog shown over the whole window on behalf of this page.
    #[must_use]
    pub fn dialog(mut self, dialog: impl IntoView<M>) -> Self {
        self.over.push(dialog.into());
        self
    }
}

enum Panel<M> {
    Sidebar(View<M>),
    List {
        list: View<M>,
        back: M,
    },
    Pages {
        pages: Vec<Page<M>>,
        back: Rc<dyn Fn(usize) -> M>,
    },
}

/// Logical dimensions, compositor state, and active output reported by
/// [`Body::on_window_change`].
#[derive(Debug, Clone, PartialEq)]
pub struct WindowGeometry {
    pub width: f32,
    pub height: f32,
    pub state: WindowState,
    pub output: Option<crate::Output>,
}

/// What an app's window shows.
pub struct Body<M> {
    panel: Option<Panel<M>>,
    page: Option<Page<M>>,
    menu: Vec<Vec<MenuItem<M>>>,
    menu_footer: Vec<MenuItem<M>>,
    over: Vec<View<M>>,
    list_leading: Vec<View<M>>,
    list_title: Option<String>,
    actions: Vec<View<M>>,
    keys: Option<Keys<M>>,
    shortcuts: Vec<(String, M)>,
    documented_shortcuts: Vec<(String, String, String)>,
    shortcut_sections: Option<Vec<ShortcutSection>>,
    info: Option<View<M>>,
    sidebar_width: Option<(f32, f32)>,
    info_width: Option<(f32, f32)>,
    info_hidden_default: bool,
    info_open: Option<(bool, M)>,
    close: Option<M>,
    taken_back: Option<TakenBack<M>>,
    default_shortcuts: bool,
    window_title: Option<String>,
    window_menu: bool,
    pub(crate) window_change: Option<Rc<dyn Fn(WindowGeometry) -> M>>,
}

type Keys<M> = Rc<dyn Fn(&Keystroke) -> Option<M>>;

type TakenBack<M> = Rc<dyn Fn(Modifiers) -> M>;

impl<M> Body<M> {
    fn empty_with(panel: Option<Panel<M>>, page: Option<Page<M>>) -> Self {
        Self {
            panel,
            page,
            menu: Vec::new(),
            menu_footer: Vec::new(),
            over: Vec::new(),
            list_leading: Vec::new(),
            list_title: None,
            actions: Vec::new(),
            keys: None,
            shortcuts: Vec::new(),
            documented_shortcuts: Vec::new(),
            shortcut_sections: None,
            info: None,
            sidebar_width: None,
            info_width: None,
            info_hidden_default: false,
            info_open: None,
            close: None,
            taken_back: None,
            default_shortcuts: true,
            window_title: None,
            window_menu: true,
            window_change: None,
        }
    }

    /// `page` alone.
    pub fn page(page: Page<M>) -> Self {
        Self::empty_with(None, Some(page))
    }

    /// `sidebar`, the app's areas, at the window's side, and `page` beside
    /// it.
    pub fn sidebar(sidebar: impl IntoView<M>, page: Page<M>) -> Self {
        Self::empty_with(Some(Panel::Sidebar(sidebar.into())), Some(page))
    }

    /// `pages` stacked one over another, the last on top, sliding horizontally
    /// on [`Spring::SMOOTH`] as pages are pushed and popped. Each pushed page
    /// gets a back button on its toolbar; clicking it, swiping back, Escape,
    /// or Alt+Left tells what `back` makes of how many pages remain.
    pub fn pages(
        pages: impl IntoIterator<Item = Page<M>>,
        back: impl Fn(usize) -> M + 'static,
    ) -> Self {
        Self::empty_with(
            Some(Panel::Pages {
                pages: pages.into_iter().collect(),
                back: Rc::new(back),
            }),
            None,
        )
    }

    /// `list` at the window's side, and `open`, what is open from it,
    /// beside it. On a narrow window the list is its first page, and what
    /// is open is pushed over it with a back button telling `back`.
    pub fn list(list: impl IntoView<M>, open: Option<Page<M>>, back: M) -> Self {
        Self::empty_with(
            Some(Panel::List {
                list: list.into(),
                back,
            }),
            open,
        )
    }

    /// Enables or disables the toolkit's built-in window shortcuts
    /// (`<Control>w`, `<Control>q`, `<Control>question`, `F10`).
    #[must_use]
    pub fn default_shortcuts(mut self, enabled: bool) -> Self {
        self.default_shortcuts = enabled;
        self
    }

    /// Overrides the Wayland window title (`xdg_toplevel::set_title`) for this
    /// window, replacing [`Program::name`](crate::Program::name) dynamically.
    #[must_use]
    pub fn window_title(mut self, title: impl Into<String>) -> Self {
        self.window_title = Some(title.into());
        self
    }

    /// Controls whether the built-in window menu button (Shortcuts / About) is
    /// shown on this window (default `true`). When `false`, the button is
    /// omitted unless the page has its own menu items or overflowed actions.
    #[must_use]
    pub fn window_menu(mut self, show: bool) -> Self {
        self.window_menu = show;
        self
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

    /// Minimum and maximum widths for the leading sidebar or list panel,
    /// clamped and rounded to whole pixels.
    #[must_use]
    pub fn sidebar_width(mut self, min: f32, max: f32) -> Self {
        self.sidebar_width = Some((min.min(max), max.max(min)));
        self
    }

    /// Minimum and maximum widths for the trailing info sidebar, clamped and
    /// rounded to whole pixels.
    #[must_use]
    pub fn info_width(mut self, min: f32, max: f32) -> Self {
        self.info_width = Some((min.min(max), max.max(min)));
        self
    }

    /// Starts the trailing info sidebar hidden on wide windows until toggled.
    #[must_use]
    pub fn info_hidden_by_default(mut self) -> Self {
        self.info_hidden_default = true;
        self
    }

    /// Controls whether the trailing info sidebar is open; toggling it via
    /// the window menu, F8, or dismissing a floating sheet sends `on_toggle`.
    #[must_use]
    pub fn info_open(mut self, open: bool, on_toggle: M) -> Self {
        self.info_open = Some((open, on_toggle));
        self
    }

    /// `items` of the app's own in its window menu, under the page's and
    /// over Keyboard Shortcuts and About.
    #[must_use]
    pub fn menu(mut self, items: Vec<Vec<MenuItem<M>>>) -> Self {
        self.menu = items;
        self
    }

    /// Trailing window-menu items placed in their own section after Keyboard
    /// Shortcuts and About (for example a custom Quit action).
    #[must_use]
    pub fn menu_footer(mut self, items: Vec<MenuItem<M>>) -> Self {
        self.menu_footer = items;
        self
    }

    /// `views` over all of the window, under the dialogs of the window's
    /// own: an alert, a dialog, a toast.
    #[must_use]
    pub fn over(mut self, views: impl IntoIterator<Item = impl IntoView<M>>) -> Self {
        self.over.extend(views.into_iter().map(Into::into));
        self
    }

    /// `item` on the panel's top row, after those before it; a button is flat
    /// unless it is suggested or destructive.
    #[must_use]
    pub fn action(mut self, item: impl ToolbarItem<M>) -> Self {
        self.actions.push(item.into_toolbar_item());
        self
    }

    /// `item` at the start of the panel's top row, after any leading window
    /// buttons; shown in both wide and narrow layouts.
    #[must_use]
    pub fn list_leading(mut self, item: impl ToolbarItem<M>) -> Self {
        self.list_leading.push(item.into_toolbar_item());
        self
    }

    /// Title shown centered on the panel's top row in both wide and narrow
    /// layouts.
    #[must_use]
    pub fn list_title(mut self, title: impl Into<String>) -> Self {
        self.list_title = Some(title.into());
        self
    }

    /// `message` told by `accelerator` whatever the window shows, a page
    /// pushed over the list too.
    #[must_use]
    pub fn shortcut(mut self, accelerator: &str, message: M) -> Self {
        self.shortcuts.push((accelerator.to_owned(), message));
        self
    }

    /// Sets the shortcut sections shown in the window's Keyboard Shortcuts
    /// dialog, overriding startup sections passed to
    /// [`Program::shortcuts`](crate::Program::shortcuts) or
    /// [`AppWindow::shortcuts`]. Passing an empty `Vec` clears startup
    /// sections while keeping bindings added with [`Self::shortcut_in`].
    #[must_use]
    pub fn shortcuts(mut self, sections: Vec<ShortcutSection>) -> Self {
        self.shortcut_sections = Some(sections);
        self
    }

    /// Registers `accelerator` to send `message` and documents it under
    /// `section` as `label` in the window's Keyboard Shortcuts dialog.
    /// Sections sharing a title (including `"General"`) are merged.
    #[must_use]
    pub fn shortcut_in(
        mut self,
        section: impl Into<String>,
        label: impl Into<String>,
        accelerator: &str,
        message: M,
    ) -> Self {
        let accel = accelerator.to_owned();
        self.documented_shortcuts
            .push((section.into(), label.into(), accel.clone()));
        self.shortcuts.push((accel, message));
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

    /// Tells the app whenever the main window's logical size or compositor
    /// [`WindowState`] changes (for example to persist window dimensions and
    /// maximized state across sessions).
    #[must_use]
    pub fn on_window_change(mut self, changed: impl Fn(WindowGeometry) -> M + 'static) -> Self {
        self.window_change = Some(Rc::new(changed));
        self
    }
}

impl<M: 'static> Page<M> {
    /// The same page, mapping its messages through `told`.
    #[must_use]
    pub fn map<N: 'static>(self, told: impl Fn(M) -> N + 'static) -> Page<N> {
        let told: Rc<dyn Fn(M) -> N> = Rc::new(told);
        self.mapped(&told)
    }

    fn mapped<N: 'static>(self, told: &Rc<dyn Fn(M) -> N>) -> Page<N> {
        Page {
            content: self.content.mapped(told),
            key: self.key,
            scrolled: self.scrolled,
            under_toolbar: self.under_toolbar,
            toolbar_hidden: self.toolbar_hidden,
            background: self.background,
            title: self.title,
            subtitle: self.subtitle,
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
                .map(|item| item.mapped(told))
                .collect(),
            submenu: self.submenu.map(|submenu| Submenu {
                title: submenu.title,
                back: told(submenu.back),
                sections: (submenu.sections.into_iter())
                    .map(|section| {
                        (section.into_iter())
                            .map(|item| item.mapped(told))
                            .collect()
                    })
                    .collect(),
            }),
            pinned: self.pinned.map(|view| view.mapped(told)),
            sticky_overlay: self.sticky_overlay.map(|view| view.mapped(told)),
            placed: self.placed.map(|placed| {
                let told = Rc::clone(told);
                Rc::new(move |at| told(placed(at))) as Rc<dyn Fn(Placed) -> N>
            }),
            pill: self.pill.map(|view| view.mapped(told)),
            over: self
                .over
                .into_iter()
                .map(|view| view.mapped(told))
                .collect(),
        }
    }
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
    output: Option<crate::Output>,
    left_out: HashMap<String, Vec<usize>>,
    toolbar_heights: HashMap<String, f32>,
    toast: Option<ActiveToast>,
    toast_gen: u64,
    tell_not_opened: NotOpened,
    quit: Option<Rc<dyn Fn()>>,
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

struct Rooms {
    sidebar: f32,
    list: f32,
    info: f32,
    left: f32,
    right: f32,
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
                view.layout.leaves_out = true;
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
}

struct Chrome<'a, M> {
    window: &'a AppWindow,
    told: Dispatch<M>,
    close: Sink<M>,
    info_toggle: Sink<M>,
    menu: RefCell<Vec<Vec<MenuItem<M>>>>,
    menu_footer: RefCell<Vec<MenuItem<M>>>,
    leading: RefCell<Vec<View<M>>>,
    panel_title: RefCell<Option<String>>,
    actions: RefCell<Vec<View<M>>>,
    end_on_info: bool,
    sidebars: (Option<bool>, Option<bool>),
    show_window_menu: bool,
}

fn crossfade_keyed_page<M>(
    view: View<M>,
    page_key: Option<crate::view::Key>,
    stack_key: &'static str,
) -> View<M> {
    match page_key {
        Some(key) => crate::stack(key, [view.key(key)])
            .crossfade(Spring::QUICK)
            .key(stack_key)
            .into(),
        None => view,
    }
}

impl<M: Clone + 'static> Chrome<'_, M> {
    #[track_caller]
    fn circles(&self, buttons: &[WindowButton]) -> Option<View<M>> {
        self.window
            .shown_of(buttons)
            .next()
            .is_some()
            .then(|| window_buttons_sink(buttons, self.window.state, &self.close))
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
    fn info_top(&self, floating: bool, away: &Sink<M>) -> Option<View<M>> {
        if let Some(end) = self
            .end_on_info
            .then(|| self.circles(&self.window.layout.end))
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
                MenuItem::with_sink(name, told.sink(AppWindowMessage::Sidebar))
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
    fn panel_top(&self) -> Option<View<M>> {
        let start = self.start();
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

    /// The toolbar over the list page on a narrow window: the window's
    /// buttons, leading items, title, actions and the window menu, aligned
    /// with a page's toolbar capsules without extra bottom deadband.
    #[track_caller]
    fn narrow_list_top(&self) -> View<M> {
        let inset = self.window.inset();
        let start = self.start();
        let left = if start.is_some() {
            inset + PANEL_SIDES
        } else {
            inset
        };
        let end = self.end();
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
            .window_handle()
            .key("narrow-list-top")
    }

    #[track_caller]
    fn panel_of(
        top: Option<View<M>>,
        mut content: View<M>,
        width: f32,
        floating: bool,
        start: bool,
        inset: f32,
    ) -> View<M> {
        clear_panel_scroll_corners(&mut content, top.is_none(), true);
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
                    look.box_shadow = style
                        .shadows_enabled
                        .then(|| controls::cast(style.shadows.bar));
                    look.glass = None;
                }
            })
            .input_region()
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

    fn swipe_message(drag: Drag) -> AppWindowMessage {
        let along = if drag.finger == Finger::Pointer {
            0.0
        } else {
            drag.dx
        };
        AppWindowMessage::SidebarSwiped(along)
    }

    fn sidebar_button(&self) -> View<M> {
        let button: View<M> = self.told.sink(AppWindowMessage::Sidebar).attach_press(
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
    fn page(
        &self,
        page: Page<M>,
        start: bool,
        back: Option<M>,
        menu: bool,
        shows_sidebar: bool,
    ) -> View<M> {
        self.page_with_shortcuts(page, start, back, BackShortcuts::Bind, menu, shows_sidebar)
    }

    #[track_caller]
    #[expect(
        clippy::too_many_lines,
        reason = "assembles toolbar lanes, page content layout, and back shortcuts together"
    )]
    fn page_with_shortcuts(
        &self,
        page: Page<M>,
        start: bool,
        back: Option<M>,
        back_shortcuts: BackShortcuts,
        menu: bool,
        shows_sidebar: bool,
    ) -> View<M> {
        // The window's buttons are three small circles off any pill, as far
        // in as on the panel's top row.
        let inset = self.window.inset();
        let toolbar = self.window.toolbar_height();
        let toolbar_key = page.title.clone().unwrap_or_default();
        let has_subtitle =
            page.title.is_some() && page.subtitle.as_deref().is_some_and(|s| !s.is_empty());
        let bar_clearance = self.window.toolbar_height_for(&toolbar_key, has_subtitle);
        let docked_start = !start;
        let start = start.then(|| self.start()).flatten();
        let left = if start.is_some() {
            inset + PANEL_SIDES
        } else if docked_start {
            inset.max(TOOLBAR_SPACING)
        } else {
            inset
        };
        let end = self.end();
        let right = if end.is_some() {
            inset + PANEL_SIDES
        } else if self.end_on_info {
            inset.max(TOOLBAR_SPACING)
        } else {
            inset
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
        let title = Self::title(page.title.clone(), page.subtitle.clone());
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
        let mut bar = crate::centered_row(
            Self::lane(leading, Align::Start),
            middle,
            Self::lane(trailing, Align::End),
        )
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
        let bar = self.told.attach_toolbar_size(bar, toolbar_key);
        let bar = match page.toolbar_hidden {
            None => Some(bar),
            Some(false) => Some(bar.animate(SLIDE)),
            Some(true) => None,
        };
        let below = if page.pill.is_some() {
            navigation::PILL + navigation::PILL_BOTTOM
        } else {
            0.0
        };
        let bottom_corner = if self.end_on_info {
            crate::view::CornerClearance::None
        } else {
            crate::view::CornerClearance::Scaled(meridian_style::WINDOW_RADIUS)
        };
        let background = page
            .background
            .map_or(paint::WINDOW, crate::view::Paint::Color);
        let placed = |view: View<M>| match page.placed {
            Some(placed) => view.on_placed(move |at| placed(at)),
            None => view,
        };
        let shown: View<M> =
            if !page.scrolled && !page.under_toolbar && page.toolbar_hidden.is_none() {
                let stacked =
                    Self::stack_with_pinned(page.pinned, placed(page.content)).margin(Insets {
                        bottom: below,
                        ..Insets::default()
                    });
                let below_bar: View<M> = match page.sticky_overlay {
                    Some(sticky) => {
                        crate::overlay![stacked.expand(), sticky.align(Align::Fill, Align::Start)]
                            .into()
                    }
                    None => stacked,
                };
                let bar = bar.expect("static visible toolbar");
                crate::overlay![
                    crate::column![bar, below_bar.expand()].expand(),
                    ..page.pill
                ]
                .expand()
                .clip()
                .background(background)
                .into()
            } else {
                let sticky_over = page.sticky_overlay.map(|sticky| {
                    sticky.align(Align::Fill, Align::Start).margin(Insets {
                        top: bar_clearance,
                        ..Insets::default()
                    })
                });
                let (body, pinned_over) = if page.scrolled {
                    let content = placed(Self::scrolled(
                        page.content,
                        page.title,
                        bar_clearance,
                        below,
                        bottom_corner,
                        page.pinned,
                    ));
                    (content, sticky_over)
                } else if page.under_toolbar {
                    let pinned_view = page.pinned.map(|pinned| {
                        pinned.align(Align::Fill, Align::Start).margin(Insets {
                            top: bar_clearance,
                            ..Insets::default()
                        })
                    });
                    let pinned = match (pinned_view, sticky_over) {
                        (Some(p), Some(s)) => Some(crate::overlay![p, s].into()),
                        (p, s) => p.or(s),
                    };
                    (placed(page.content), pinned)
                } else {
                    let stacked = Self::stack_with_pinned(page.pinned, placed(page.content));
                    (
                        stacked.margin(Insets {
                            top: if page.toolbar_hidden == Some(true) {
                                0.0
                            } else {
                                bar_clearance
                            },
                            bottom: below,
                            ..Insets::default()
                        }),
                        sticky_over,
                    )
                };
                crate::overlay![body.expand(), ..pinned_over, ..bar, ..page.pill]
                    .expand()
                    .clip()
                    .background(background)
                    .into()
            };
        match back.filter(|_| matches!(back_shortcuts, BackShortcuts::Bind)) {
            Some(back) => shown
                .shortcut("Escape", back.clone())
                .shortcut("<Alt>Left", back),
            None => shown,
        }
    }
}

#[derive(Clone, Copy)]
enum BackShortcuts {
    Bind,
    Skip,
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
        let away = self.told.sink(AppWindowMessage::SidebarAway);
        let top = self.panel_top();
        let rows = if narrow {
            away.clone().attach_picked(sidebar)
        } else {
            sidebar
        };
        let inset = self.window.inset();
        let panel = Self::panel_of(top, rows, width, narrow, true, inset);
        let panel = slid(panel, docked || out, -(width + inset));
        let panel = if out {
            let panel = away.clone().attach_shortcut(panel, "Escape");
            let panel = away.clone().attach_shortcut(panel, SIDEBAR_KEY);
            let panel = if self.sidebars.1.is_some() {
                self.info_toggle.clone().attach_shortcut(panel, INFO_KEY)
            } else {
                panel
            };
            self.told
                .attach_drag_across(panel, Self::swipe_message)
                .modal()
        } else {
            panel
        };
        let page_key = page.key;
        let page = self.page(page, !docked, None, true, narrow);
        let page = crossfade_keyed_page(page, page_key, "sidebar-page-stack");
        let page = if narrow && !out {
            self.told
                .attach_edge_swipe(page, SWIPE_EDGE, Self::swipe_message)
        } else {
            page
        };
        crate::overlay![
            crate::overlay![page]
                .margin(Insets {
                    left: left_room,
                    ..Insets::default()
                })
                .key("page"),
            faded_shade(out, away).key("shade"),
            panel.key("sidebar"),
        ]
        .into()
    }

    #[track_caller]
    fn with_list(
        &self,
        list: View<M>,
        page: Option<Page<M>>,
        back: M,
        narrow: bool,
        width: f32,
        left_room: f32,
    ) -> View<M> {
        let docked = !narrow && left_room > 0.0;
        let inset = self.window.inset();
        let (base, panel_content, top) = if narrow {
            let has_detail = page.is_some();
            // Build the visible detail page before the off-screen list header
            // so the visible page receives `menu` and `menu_footer`.
            let detail = page.map(|page| {
                self.page(page, true, Some(back.clone()), true, false)
                    .key("detail")
            });
            let first: View<M> = crate::column![self.narrow_list_top(), list.expand()]
                .background(paint::WINDOW)
                .key("list")
                .into();
            let first = if has_detail {
                first.enabled(false).hidden_from_access()
            } else {
                first
            };
            let mut pages = vec![first];
            if let Some(detail) = detail {
                pages.push(detail);
            }
            let shown = usize::from(has_detail);
            let turned = back;
            let carousel: View<M> = crate::carousel(Axis::Across, pages)
                .page(shown)
                .on_page_changed(move |_| turned.clone())
                .into();
            (carousel, empty(), None)
        } else {
            let top = self.panel_top();
            let detail = page.unwrap_or_else(|| Page::new(empty()));
            let page_key = detail.key;
            let detail = self.page(detail, !docked, None, true, false);
            let detail = crossfade_keyed_page(detail, page_key, "detail-stack");
            (detail, list, top)
        };
        let panel = Self::panel_of(top, panel_content, width, false, true, inset);
        let panel = slid(panel, docked, -(width + inset));
        crate::overlay![
            crate::overlay![base]
                .margin(Insets {
                    left: left_room,
                    ..Insets::default()
                })
                .key("page"),
            panel.key("list-panel"),
        ]
        .into()
    }

    #[track_caller]
    fn with_pages(&self, pages: Vec<Page<M>>, back: &Rc<dyn Fn(usize) -> M>) -> View<M> {
        if pages.is_empty() {
            return self.page(Page::new(empty()), true, None, true, false);
        }
        let top = pages.len().saturating_sub(1);
        // Build from top down so the visible page claims `menu` and `menu_footer`.
        let mut views: Vec<View<M>> = pages
            .into_iter()
            .enumerate()
            .rev()
            .map(|(at, page)| {
                let view = self
                    .page_with_shortcuts(
                        page,
                        true,
                        (at > 0).then(|| back(at)),
                        BackShortcuts::Skip,
                        true,
                        false,
                    )
                    .key(("page", at));
                if at < top {
                    view.enabled(false).hidden_from_access()
                } else {
                    view
                }
            })
            .collect();
        views.reverse();
        let turned = Rc::clone(back);
        let shown = crate::carousel(Axis::Across, views)
            .page(top)
            .on_page_changed(move |at| turned(at + 1));
        if top == 0 {
            return shown.into();
        }
        shown
            .shortcut("Escape", back(top))
            .shortcut("<Alt>Left", back(top))
            .into()
    }

    #[track_caller]
    fn info_sidebar(
        &self,
        info: View<M>,
        width: f32,
        docked: bool,
        shown: bool,
        out: bool,
        away: Sink<M>,
    ) -> [View<M>; 2] {
        let inset = self.window.inset();
        let panel = Self::panel_of(
            self.info_top(!docked, &away),
            info,
            width,
            !docked,
            false,
            inset,
        );
        let panel = slid(panel, shown, width + inset);
        let panel = if shown {
            panel.slide_fade_transition(SLIDE, width + inset, 0.0)
        } else {
            panel
        };
        let panel = if out {
            let panel = away.clone().attach_shortcut(panel, "Escape");
            let panel = away.clone().attach_shortcut(panel, INFO_KEY);
            let panel = if self.sidebars.0.is_some() {
                self.told
                    .sink(AppWindowMessage::Sidebar)
                    .attach_shortcut(panel, SIDEBAR_KEY)
            } else {
                panel
            };
            panel.modal()
        } else {
            panel
        };
        [faded_shade(out, away).key("info shade"), panel.key("info")]
    }

    fn stack_with_pinned(pinned: Option<View<M>>, content: View<M>) -> View<M> {
        match pinned {
            Some(pinned) => {
                crate::column![pinned.align(Align::Fill, Align::Start), content.expand()].into()
            }
            None => content,
        }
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

    /// `content` of the page titled `title` scrolled under the toolbar,
    /// with `below` to spare after it and an optional `pinned` header below
    /// the toolbar.
    #[track_caller]
    fn scrolled(
        content: View<M>,
        title: Option<String>,
        toolbar: f32,
        below: f32,
        bottom_corner: crate::view::CornerClearance,
        pinned: Option<View<M>>,
    ) -> View<M> {
        let column = crate::column![content]
            .margin(Insets {
                top: toolbar,
                bottom: below,
                ..Insets::default()
            })
            .key("scroll-content");
        // Its bar, and what is sticky in it, keep clear of the toolbar; its
        // bar keeps clear of the window's corner too.
        let view = View::from(scroll(Axis::Down, column).key(("page", title)))
            .bar_ends_with_corners(
                (toolbar, crate::view::CornerClearance::None),
                (0.0, bottom_corner),
            )
            .covered(toolbar);
        match pinned {
            Some(header) => view.pinned_header(header.align(Align::Fill, Align::Start)),
            None => view,
        }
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
            layout: ButtonLayout::of_session(),
            _following: following,
            state: WindowState::default(),
            width: None,
            height: None,
            sidebar_hidden: false,
            sidebar_out: false,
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

    fn sidebar_width_for(&self, width: f32) -> f32 {
        let (sb_min, sb_max) = self
            .sidebar_bounds
            .get()
            .unwrap_or((SIDEBAR_LEAST, SIDEBAR_MOST));
        (width * SIDEBAR_SHARE).clamp(sb_min, sb_max).round()
    }

    fn list_width_for(&self, width: f32) -> f32 {
        let (list_min, list_max) = self.sidebar_bounds.get().unwrap_or((LIST_LEAST, LIST_MOST));
        (width * LIST_SHARE).clamp(list_min, list_max).round()
    }

    fn info_width_for(&self, width: f32) -> f32 {
        let (info_min, info_max) = self
            .info_bounds
            .get()
            .unwrap_or((SIDEBAR_LEAST, SIDEBAR_MOST));
        (width * SIDEBAR_SHARE).clamp(info_min, info_max).round()
    }

    fn left_room_for(&self, width: f32) -> f32 {
        if self.narrow() || self.sidebar_hidden {
            return 0.0;
        }
        let inset = self.inset();
        if self.has_sidebar.get() {
            self.sidebar_width_for(width) + inset
        } else if self.has_list.get() {
            self.list_width_for(width) + inset
        } else {
            0.0
        }
    }

    /// Applies `message` to the window's state.
    pub fn update(&mut self, message: AppWindowMessage) {
        let _ = self.update_changed(message);
    }

    /// Applies `message` to the window's state and reports whether its views
    /// need to be described again.
    #[expect(
        clippy::too_many_lines,
        reason = "handles all AppWindowMessage variants and reports whether view state changed"
    )]
    pub fn update_changed(&mut self, message: AppWindowMessage) -> bool {
        match message {
            AppWindowMessage::Layout(layout) => {
                let changed = self.layout != layout;
                self.layout = layout;
                changed
            }
            AppWindowMessage::State(state) => {
                let changed = self.state != state;
                self.state = state;
                changed
            }
            AppWindowMessage::Sized(width, height) => {
                let was_width = self.width;
                let was_narrow = self.narrow();
                let was_info_docks = self.info_docks();
                let was_sidebar = was_width.map(|w| self.sidebar_width_for(w));
                let was_list = was_width.map(|w| self.list_width_for(w));
                let was_info = was_width.map(|w| self.info_width_for(w));
                self.width = Some(width);
                self.height = Some(height);
                let now_narrow = self.narrow();
                let now_info_docks = self.info_docks();
                let mut changed = was_width.is_none()
                    || self.size_read.get()
                    || was_narrow != now_narrow
                    || was_info_docks != now_info_docks
                    || (self.has_sidebar.get()
                        && was_sidebar != Some(self.sidebar_width_for(width)))
                    || (self.has_list.get()
                        && !now_narrow
                        && was_list != Some(self.list_width_for(width)))
                    || (self.has_info.get() && was_info != Some(self.info_width_for(width)));
                if !now_narrow && self.sidebar_out {
                    self.sidebar_out = false;
                    changed = true;
                }
                if now_info_docks && self.info_out {
                    self.info_out = false;
                    changed = true;
                }
                changed
            }
            AppWindowMessage::Sidebar => {
                if self.narrow() {
                    self.sidebar_out = !self.sidebar_out;
                    self.info_out = false;
                } else {
                    self.sidebar_hidden = !self.sidebar_hidden;
                    self.sidebar_out = false;
                }
                true
            }
            AppWindowMessage::SidebarAway => {
                let changed = self.sidebar_out;
                self.sidebar_out = false;
                changed
            }
            AppWindowMessage::SidebarSwiped(along) if self.narrow() => {
                let was = (self.sidebar_out, self.info_out);
                if along >= SWIPE_FAR {
                    self.sidebar_out = true;
                    self.info_out = false;
                } else if along <= -SWIPE_FAR {
                    self.sidebar_out = false;
                }
                was != (self.sidebar_out, self.info_out)
            }
            AppWindowMessage::SidebarSwiped(_) => false,
            AppWindowMessage::Info => {
                self.info_toggled = true;
                if self.info_docks() {
                    self.info_hidden = !self.info_hidden;
                    self.info_out = false;
                } else {
                    self.info_out = !self.info_out;
                    self.sidebar_out = false;
                }
                true
            }
            AppWindowMessage::InfoAway => {
                let changed = self.info_out;
                self.info_out = false;
                changed
            }
            AppWindowMessage::About => {
                self.show(Shown::About);
                true
            }
            AppWindowMessage::Shortcuts => {
                self.show(Shown::Shortcuts);
                true
            }
            AppWindowMessage::Dismissed => self.shown.take().is_some(),
            AppWindowMessage::Scale(scale) => {
                let changed = self.scale.to_bits() != scale.to_bits();
                self.scale = scale;
                changed
            }
            AppWindowMessage::Output(output) => {
                let changed = self.output != output;
                self.output = output;
                changed
            }
            AppWindowMessage::ActionsLeftOut(title, actions) => {
                let changed = self.left_out.get(&title) != Some(&actions);
                self.left_out.insert(title, actions);
                changed
            }
            AppWindowMessage::ToolbarSized(title, height) => {
                if !height.is_finite() || height <= 0.0 {
                    return false;
                }
                let base = self.toolbar_height();
                let effective = height.ceil().max(base);
                let previous = self.toolbar_heights.get(&title).copied().unwrap_or(base);
                if (effective - previous).abs() < 0.5 {
                    return false;
                }
                if (effective - base).abs() < 0.5 {
                    self.toolbar_heights.remove(&title);
                } else {
                    self.toolbar_heights.insert(title, effective);
                }
                true
            }
            AppWindowMessage::Open(uri) => {
                if let Some(display) = &self.display {
                    let not_opened = Rc::clone(&self.tell_not_opened);
                    crate::sender::Command::open(display, &uri, Some(not_opened));
                }
                false
            }
            AppWindowMessage::NotOpened(uri) => {
                self.toast_gen = self.toast_gen.wrapping_add(1);
                self.toast = Some(ActiveToast {
                    generation: self.toast_gen,
                    text: tr!("could-not-open", what = &named(&uri)),
                    action: None,
                    timeout: TOAST_FOR,
                });
                true
            }
            AppWindowMessage::NotOpenedAway | AppWindowMessage::ToastAway => {
                self.toast.take().is_some()
            }
        }
    }

    fn show(&mut self, shown: Shown) {
        self.sidebar_out = false;
        self.info_out = false;
        self.shown = Some(shown);
    }

    fn rooms(&self, width: f32, info_hidden_default: bool, controlled_info: Option<bool>) -> Rooms {
        let inset = self.inset();
        let sidebar = self.sidebar_width_for(width);
        let list = self.list_width_for(width);
        let left = self.left_room_for(width);
        let info = self.info_width_for(width);
        let info_docked = info_docks(width, left, info, inset);
        let (info_shown, info_out) = if let Some(open) = controlled_info {
            (open, !info_docked && open)
        } else {
            let hidden = if !self.info_toggled && info_hidden_default {
                true
            } else {
                self.info_hidden
            };
            let out = !info_docked && self.info_out;
            let shown = if info_docked { !hidden } else { out };
            (shown, out)
        };
        self.info_visible.set(info_shown);
        let right = if self.has_info.get() && info_docked && info_shown {
            info + inset
        } else {
            0.0
        };
        Rooms {
            sidebar,
            list,
            info,
            left,
            right,
            info_docked,
            info_shown,
            info_out,
        }
    }

    fn info_docks(&self) -> bool {
        self.width.is_none_or(|width| {
            info_docks(
                width,
                self.left_room_for(width),
                self.info_width_for(width),
                self.inset(),
            )
        })
    }

    fn inset(&self) -> f32 {
        self.inset.get()
    }

    fn toolbar_height(&self) -> f32 {
        navigation::capsule_height() + 2.0 * self.inset()
    }

    fn toolbar_height_for(&self, title: &str, has_subtitle: bool) -> f32 {
        let base = self.toolbar_height();
        if let Some(&measured) = self.toolbar_heights.get(title) {
            return measured.max(base);
        }
        if has_subtitle {
            base.max(SUBTITLE_CAPSULE + 2.0 * self.inset())
        } else {
            base
        }
    }

    /// Whether the window is too narrow for a panel beside its page.
    #[must_use]
    pub fn narrow(&self) -> bool {
        self.width.is_some_and(|width| width < SPLIT_WIDTH)
    }

    /// How wide and tall the window was last laid out, once it has been.
    #[must_use]
    pub fn size(&self) -> Option<(f32, f32)> {
        self.size_read.set(true);
        self.width.zip(self.height)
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
        crate::app::WindowFacts {
            narrow,
            scale: self.scale,
            size: self.width.zip(self.height),
            state: self.state,
            output: self.output.clone(),
            sidebar_open: if narrow {
                self.sidebar_out
            } else {
                !self.sidebar_hidden
            },
            sidebar_floating: narrow,
            info_open,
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

    #[expect(
        clippy::too_many_lines,
        reason = "the window's parts and its keys in one place"
    )]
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
        let narrow = self.narrow();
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
            info_hidden_default,
            info_open,
            close: asked_first,
            taken_back,
            default_shortcuts,
            window_title,
            window_menu,
            window_change: _,
        } = body;
        if let Some(title) = window_title {
            options.title = title;
        }
        self.default_shortcuts.set(default_shortcuts);
        self.body_shortcut_sections.replace(shortcut_sections);
        self.body_bound_shortcuts.replace(
            shortcuts
                .iter()
                .filter_map(|(accel, _)| crate::accelerator::canonical(accel))
                .collect(),
        );
        {
            let mut sections: Vec<ShortcutSection> = Vec::new();
            for (section, label, accel) in documented_shortcuts {
                merge_shortcut_section(
                    &mut sections,
                    &ShortcutSection {
                        title: section,
                        shortcuts: vec![(label, vec![accel])],
                    },
                );
            }
            self.body_shortcuts.replace(sections);
        }
        if let Some(page) = &mut page {
            over.splice(0..0, std::mem::take(&mut page.over));
        }
        if let Some(Panel::Pages { pages, .. }) = &mut panel
            && let Some(top) = pages.last_mut()
        {
            over.splice(0..0, std::mem::take(&mut top.over));
        }
        let close = asked_first.map_or(close, Sink::Tell);
        let (controlled_info, info_toggle, info_away) = match info_open {
            Some((open, on_toggle)) => (
                Some(open),
                Sink::Tell(on_toggle.clone()),
                Sink::Tell(on_toggle),
            ),
            None => (
                None,
                told.sink(AppWindowMessage::Info),
                told.sink(AppWindowMessage::InfoAway),
            ),
        };
        self.has_sidebar
            .set(matches!(panel, Some(Panel::Sidebar(_))));
        self.has_list.set(matches!(panel, Some(Panel::List { .. })));
        self.has_info.set(info.is_some());
        self.sidebar_bounds.set(sidebar_width);
        self.info_bounds.set(info_width);
        let Rooms {
            sidebar: sidebar_width,
            list: list_width,
            info: info_width,
            left: left_room,
            right: right_room,
            info_docked,
            info_shown,
            info_out,
        } = self.rooms(width, info_hidden_default, controlled_info);
        let chrome = Chrome {
            window: self,
            told: told.clone(),
            close: close.clone(),
            info_toggle: info_toggle.clone(),
            menu: RefCell::new(menu),
            menu_footer: RefCell::new(menu_footer),
            leading: RefCell::new(list_leading),
            panel_title: RefCell::new(list_title),
            actions: RefCell::new(actions),
            end_on_info: right_room > 0.0,
            sidebars: (
                match &panel {
                    Some(Panel::Sidebar(_)) => Some(if narrow {
                        self.sidebar_out
                    } else {
                        !self.sidebar_hidden
                    }),
                    Some(Panel::List { .. }) if !narrow => Some(!self.sidebar_hidden),
                    _ => None,
                },
                self.has_info.get().then_some(info_shown),
            ),
            show_window_menu: window_menu,
        };
        let sidebar_out = narrow && self.sidebar_out;
        let main = match panel {
            None => {
                let page = page.unwrap_or_else(|| Page::new(empty()));
                let page_key = page.key;
                let view = chrome.page(page, true, None, true, false);
                crossfade_keyed_page(view, page_key, "page-stack")
            }
            Some(Panel::Sidebar(sidebar)) => {
                let page = page.unwrap_or_else(|| Page::new(empty()));
                chrome.with_sidebar(sidebar, page, sidebar_width, left_room, narrow, sidebar_out)
            }
            Some(Panel::List { list, back }) => {
                chrome.with_list(list, page, back, narrow, list_width, left_room)
            }
            Some(Panel::Pages { pages, back }) => chrome.with_pages(pages, &back),
        };
        let main = main
            .margin(Insets {
                right: right_room,
                ..Insets::default()
            })
            .key("main");
        let info = info.map(|info| {
            chrome.info_sidebar(
                info,
                info_width,
                info_docked,
                info_shown,
                info_out,
                info_away,
            )
        });
        // The sidebars slide and fade as they are put away and come back,
        // the page widening and narrowing with them.
        let shown = View::from(crate::overlay![main, ..info.into_iter().flatten()]).transition(
            SLIDE,
            (left_room > 0.0, sidebar_out, right_room > 0.0, info_out),
        );
        let dialog = self.dialog(&told);
        let active_toast = self.active_toast(&told);
        let root =
            told.attach_sized(crate::overlay![shown, ..over, ..active_toast, ..dialog].into());
        let root = shortcuts
            .into_iter()
            .fold(root, |root, (accelerator, message)| {
                root.shortcut(&accelerator, message)
            });
        let root = if default_shortcuts {
            let root = if self.app_overrides_shortcut("<Control>w") {
                root
            } else {
                close.clone().attach_shortcut(root, "<Control>w")
            };
            let root = if self.app_overrides_shortcut("<Control>q") {
                root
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
            told.sink(AppWindowMessage::Sidebar)
                .attach_shortcut(root, SIDEBAR_KEY)
        } else {
            root
        };
        let root = if self.has_info.get() {
            info_toggle.attach_shortcut(root, INFO_KEY)
        } else {
            root
        };
        let root = match keys {
            Some(keys) => root.on_key(move |keystroke| keys(keystroke)),
            None => root,
        };
        let window = window(key, options, root);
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

    #[track_caller]
    fn dialog<M: Clone + 'static>(&self, told: &Dispatch<M>) -> Option<View<M>> {
        self.shown.map(|shown| {
            let dismissed = told.sink(AppWindowMessage::Dismissed);
            let opening = told.clone();
            match shown {
                Shown::About => about_dialog_sink(&self.about, dismissed, move |uri| {
                    opening.sink(AppWindowMessage::Open(uri))
                }),
                Shown::Shortcuts => shortcuts_dialog_sink(&self.all_shortcuts(), dismissed),
            }
        })
    }

    fn active_toast<M: Clone + 'static>(&self, told: &Dispatch<M>) -> Option<View<M>> {
        let active = self.toast.as_ref()?;
        let dismiss = told.sink(AppWindowMessage::ToastAway);
        let mut toast = crate::dialog::toast_sink(active.text.clone(), dismiss.clone());
        if let Some((label, action)) = &active.action {
            let act = Rc::clone(action);
            let dismiss_after = told.clone();
            let run = Sink::Run(Rc::new(move || {
                act();
                if let Dispatch::Run(run) = &dismiss_after {
                    run(AppWindowMessage::ToastAway);
                }
            }));
            toast = toast.action_sink(label.clone(), run);
        }
        if !self.state.suspended {
            toast = toast.timeout(active.timeout);
        }
        Some(toast.key(("app-toast", active.generation)).into())
    }

    fn app_overrides_shortcut(&self, accel: &str) -> bool {
        let Some(target) = crate::accelerator::canonical(accel) else {
            return false;
        };
        let matches = |candidate: &str| {
            crate::accelerator::canonical(candidate).as_deref() == Some(target.as_str())
        };
        let overridden = self.body_shortcut_sections.borrow();
        let app_sections: &[ShortcutSection] = overridden.as_deref().unwrap_or(&self.shortcuts);
        self.body_bound_shortcuts
            .borrow()
            .iter()
            .any(|bound| bound == &target)
            || app_sections
                .iter()
                .flat_map(|section| &section.shortcuts)
                .flat_map(|(_, accels)| accels)
                .any(|candidate| matches(candidate))
            || self
                .body_shortcuts
                .borrow()
                .iter()
                .flat_map(|section| &section.shortcuts)
                .flat_map(|(_, accels)| accels)
                .any(|candidate| matches(candidate))
    }

    fn all_shortcuts(&self) -> Vec<ShortcutSection> {
        let mut shortcuts = Vec::new();
        let mut has_help = false;
        if self.default_shortcuts.get() {
            if !self.app_overrides_shortcut("<Control>question") {
                shortcuts.push((
                    tr!("keyboard-shortcuts"),
                    vec!["<Control>question".to_owned()],
                ));
                has_help = true;
            }
            if !self.app_overrides_shortcut("<Control>w") {
                shortcuts.push((tr!("close-window"), vec!["<Control>w".to_owned()]));
            }
            if !self.app_overrides_shortcut("<Control>q") {
                shortcuts.push((tr!("quit"), vec!["<Control>q".to_owned()]));
            }
        }
        let insert_at = usize::from(has_help);
        if self.has_info.get() {
            shortcuts.insert(
                insert_at,
                (
                    tr!("show-or-hide-the-info-sidebar"),
                    vec![INFO_KEY.to_owned()],
                ),
            );
        }
        if self.has_sidebar.get() || (self.has_list.get() && !self.narrow()) {
            shortcuts.insert(
                insert_at,
                (
                    tr!("show-or-hide-the-sidebar"),
                    vec![SIDEBAR_KEY.to_owned()],
                ),
            );
        }
        let mut merged = Vec::new();
        if !shortcuts.is_empty() {
            merged.push(ShortcutSection {
                title: tr!("general"),
                shortcuts,
            });
        }
        let overridden = self.body_shortcut_sections.borrow();
        let app_sections: &[ShortcutSection] = overridden.as_deref().unwrap_or(&self.shortcuts);
        for section in app_sections {
            merge_shortcut_section(&mut merged, section);
        }
        for section in self.body_shortcuts.borrow().iter() {
            merge_shortcut_section(&mut merged, section);
        }
        merged
    }
}

fn merge_shortcut_section(target: &mut Vec<ShortcutSection>, incoming: &ShortcutSection) {
    if let Some(existing) = target.iter_mut().find(|s| s.title == incoming.title) {
        for (label, accels) in &incoming.shortcuts {
            if let Some((_, existing_accels)) =
                existing.shortcuts.iter_mut().find(|(l, _)| l == label)
            {
                for accel in accels {
                    if !existing_accels.contains(accel) {
                        existing_accels.push(accel.clone());
                    }
                }
            } else {
                existing.shortcuts.push((label.clone(), accels.clone()));
            }
        }
    } else {
        target.push(incoming.clone());
    }
}

fn info_docks(width: f32, left_room: f32, info: f32, inset: f32) -> bool {
    width - left_room - (info + inset) >= PAGE_LEAST
}

fn clear_panel_scroll_corners<M>(view: &mut View<M>, at_top: bool, at_bottom: bool) {
    let is_default = |corner| {
        matches!(
            corner,
            crate::view::CornerClearance::Scaled(base)
                if (base - crate::tree::BAR_ENDS).abs() < 1e-4
        )
    };
    match &mut view.kind {
        crate::view::Kind::Scroll(scroll) if scroll.axis == Axis::Down => {
            if is_default(scroll.bar_ends.start_corner) {
                scroll.bar_ends.start_corner = if at_top {
                    crate::view::CornerClearance::Panel
                } else {
                    crate::view::CornerClearance::None
                };
            }
            if at_bottom && is_default(scroll.bar_ends.end_corner) {
                scroll.bar_ends.end_corner = crate::view::CornerClearance::Panel;
            }
        }
        crate::view::Kind::Overlay(children) => {
            for child in children {
                clear_panel_scroll_corners(child, at_top, at_bottom);
            }
        }
        crate::view::Kind::Boxed(boxed) if boxed.axis == Axis::Down => {
            let len = boxed.children.len();
            if let Some(first) = boxed.children.first_mut() {
                clear_panel_scroll_corners(first, at_top, at_bottom && len == 1);
            }
            if len > 1
                && let Some(last) = boxed.children.last_mut()
            {
                clear_panel_scroll_corners(last, false, at_bottom);
            }
        }
        _ => {}
    }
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
fn faded_shade<M: Clone>(shown: bool, away: Sink<M>) -> View<M> {
    scrim_sink(Some(away))
        .opacity(if shown { 1.0 } else { 0.0 })
        .enabled(shown)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        button::button,
        draw::drawn,
        focus,
        rows::toggle_group,
        tree::Node,
        view::{Key, Keysym},
    };

    fn noop_run() -> Rc<dyn Fn(AppWindowMessage)> {
        Rc::new(|_| {})
    }

    fn find_key<M>(node: &Node<M>, target: Key) -> Option<(&Node<M>, f32, f32)> {
        if node.key == Some(target) {
            return Some((node, node.place.x, node.place.y));
        }
        for child in &node.children {
            if let Some((found, x, y)) = find_key(child, target) {
                return Some((found, node.place.x + x, node.place.y + y));
            }
        }
        None
    }

    fn find_all_with_press<'a, M>(node: &'a Node<M>, out: &mut Vec<&'a Node<M>>) {
        if node.handlers.pressable() && node.layout.gives_way.is_some() {
            out.push(node);
        }
        for child in &node.children {
            find_all_with_press(child, out);
        }
    }

    #[test]
    fn page_new_clears_toolbar_pinned_and_action_pill() {
        let _loop = meridian_loop::Loop::new().expect("loop");
        let win = AppWindow::on_run(None, About::default(), &noop_run());
        let body = Body::page(
            Page::new(empty().expand().key("content"))
                .title("Processes")
                .subtitle("142 running")
                .pinned(Some(empty().min_size(0.0, 40.0).key("pinned")))
                .action_pill([PillAction::new("user-trash-symbolic", "End", Some(()))]),
        );
        let surface = win.managed_window(
            "main",
            WindowOptions::default(),
            body,
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        let root = drawn(surface.into_root(), 800.0, 600.0);

        let (toolbar, _, _) = find_key(&root, Key::of("toolbar")).expect("toolbar node");
        let (pinned, _, pinned_y) = find_key(&root, Key::of("pinned")).expect("pinned node");
        let (content, _, content_y) = find_key(&root, Key::of("content")).expect("content node");

        assert!(
            (pinned_y - toolbar.place.height).abs() < 0.5,
            "pinned starts right below toolbar: {pinned_y} vs {}",
            toolbar.place.height
        );
        assert!(
            (content_y - (toolbar.place.height + pinned.place.height)).abs() < 0.5,
            "content starts below pinned without overlap: {content_y} vs {}",
            toolbar.place.height + pinned.place.height
        );
        let expected_bottom = 600.0 - (navigation::PILL + navigation::PILL_BOTTOM);
        assert!(
            (content_y + content.place.height - expected_bottom).abs() < 0.5,
            "content reserves bottom clearance for action pill: end={} vs {expected_bottom}",
            content_y + content.place.height
        );
    }

    #[test]
    fn page_scrolled_offsets_content_below_pinned_header() {
        let _loop = meridian_loop::Loop::new().expect("loop");
        let win = AppWindow::on_run(None, About::default(), &noop_run());
        let body = Body::page(
            Page::scrolled(empty::<()>().min_size(0.0, 1200.0).key("content"))
                .title("Library")
                .pinned(Some(empty().min_size(0.0, 44.0).key("pinned"))),
        );
        let surface = win.managed_window(
            "main",
            WindowOptions::default(),
            body,
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        let root = drawn(surface.into_root(), 800.0, 600.0);

        let (pinned, _, pinned_y) = find_key(&root, Key::of("pinned")).expect("pinned node");
        let (_, _, content_y) = find_key(&root, Key::of("content")).expect("content node");

        assert!(
            (pinned_y - TOOLBAR).abs() < 0.5,
            "pinned starts right below toolbar: {pinned_y}"
        );
        assert!(
            (content_y - (TOOLBAR + pinned.place.height)).abs() < 0.5,
            "scrolled content starts below pinned without overlap: {content_y} vs {}",
            TOOLBAR + pinned.place.height
        );
    }

    #[test]
    fn toolbar_text_buttons_overflow_before_shrinking_across_widths() {
        let _loop = meridian_loop::Loop::new().expect("loop");
        let layout_at = |width: f32| {
            let win = AppWindow::on_run(None, About::default(), &noop_run());
            let body = Body::page(
                Page::new(empty().expand())
                    .title("Workspace Settings")
                    .leading(toggle_group(
                        [
                            crate::rows::Toggle::text("Apps", ()),
                            crate::rows::Toggle::text("Tree", ()),
                        ],
                        Some(0),
                    ))
                    .action(
                        button("Sync Repository")
                            .icon("emblem-synchronizing-symbolic")
                            .on_press(()),
                    )
                    .action(button("Export Report").on_press(())),
            );
            let surface = win.managed_window(
                "main",
                WindowOptions::default(),
                body,
                noop_run(),
                Rc::new(|| {}),
                1.0,
            );
            let root = drawn(surface.into_root(), width, 600.0);
            let mut actions = Vec::new();
            find_all_with_press(&root, &mut actions);
            actions
                .into_iter()
                .map(|node| (node.left_out, node.place.width))
                .collect::<Vec<_>>()
        };

        let narrow = layout_at(380.0);
        assert_eq!(narrow.len(), 2);
        assert!(
            narrow.iter().any(|&(left_out, _)| left_out),
            "at 380 px at least one text action overflows into the window menu: {narrow:?}"
        );
        for &(left_out, w) in &narrow {
            if !left_out {
                assert!(w >= 90.0, "kept text button must not clip to 'S...': {w}");
            }
        }

        let medium = layout_at(800.0);
        for &(left_out, w) in &medium {
            if !left_out {
                assert!(
                    w >= 90.0,
                    "at 800 px kept text button stays full width: {w}"
                );
            }
        }

        let wide = layout_at(1200.0);
        assert!(
            wide.iter().all(|&(left_out, w)| !left_out && w >= 90.0),
            "at 1200 px all text buttons stay visible at full width: {wide:?}"
        );
    }

    #[test]
    fn body_shortcut_in_registers_key_and_merges_duplicate_sections() {
        let _loop = meridian_loop::Loop::new().expect("loop");
        let win = AppWindow::on_run(None, About::default(), &noop_run()).shortcuts(vec![
            ShortcutSection {
                title: tr!("general"),
                shortcuts: vec![("New Tab".to_owned(), vec!["<Control>t".to_owned()])],
            },
        ]);
        let body = Body::page(Page::new(empty().expand()))
            .shortcut_in(tr!("general"), "Save", "<Control>s", "save")
            .shortcut_in("View", "Refresh", "<Control>r", "refresh");
        let surface = win.managed_window(
            "main",
            WindowOptions::default(),
            body,
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        let mut root = drawn(surface.into_root(), 800.0, 600.0);
        let ctrl = Modifiers {
            control: true,
            ..Modifiers::default()
        };
        let mut told = Vec::new();
        let mut focus = focus::Focus::default();
        let mut typesetter = meridian_text::Typesetter::default();
        focus.key(
            &mut root,
            &Keystroke {
                keysym: Keysym::s,
                plain: Keysym::s,
                text: "s".to_owned(),
                modifiers: ctrl,
                pressed: true,
                repeat: false,
                keycode: 0,
                latin_keysym: None,
            },
            &mut typesetter,
            &mut told,
        );
        focus.key(
            &mut root,
            &Keystroke {
                keysym: Keysym::r,
                plain: Keysym::r,
                text: "r".to_owned(),
                modifiers: ctrl,
                pressed: true,
                repeat: false,
                keycode: 0,
                latin_keysym: None,
            },
            &mut typesetter,
            &mut told,
        );
        assert_eq!(told, vec!["save", "refresh"]);

        let all = win.all_shortcuts();
        let general_count = all.iter().filter(|s| s.title == tr!("general")).count();
        assert_eq!(general_count, 1, "General sections must be merged: {all:?}");
        let general = all.iter().find(|s| s.title == tr!("general")).unwrap();
        assert!(general.shortcuts.iter().any(|(l, _)| l == "New Tab"));
        assert!(general.shortcuts.iter().any(|(l, _)| l == "Save"));
        assert!(all.iter().any(|s| s.title == "View"));
    }

    #[test]
    fn body_shortcuts_overrides_startup_sections_live_while_dialog_is_open() {
        fn collect_labels<M>(node: &crate::tree::Node<M>, out: &mut Vec<String>) {
            if let crate::tree::Shown::Label(lbl) = &node.shown {
                out.push(lbl.label.text.clone());
            }
            for child in &node.children {
                collect_labels(child, out);
            }
        }

        let _loop = meridian_loop::Loop::new().expect("loop");
        let style = meridian_style::Style::new(meridian_style::Choices::default());
        let mut win = AppWindow::on_run(None, About::default(), &noop_run()).shortcuts(vec![
            ShortcutSection {
                title: "Startup".to_owned(),
                shortcuts: vec![
                    ("Old Action".to_owned(), vec!["<Control>o".to_owned()]),
                    ("Custom Close".to_owned(), vec!["<Control>w".to_owned()]),
                ],
            },
        ]);
        win.update(AppWindowMessage::Shortcuts);

        let render_labels = |win: &AppWindow, body: Body<&'static str>| {
            let root = drawn(
                win.managed_window(
                    "main",
                    WindowOptions::default(),
                    body,
                    noop_run(),
                    Rc::new(|| {}),
                    1.0,
                )
                .into_root()
                .styled_in(&style),
                800.0,
                600.0,
            );
            let mut labels = Vec::new();
            collect_labels(&root, &mut labels);
            labels
        };

        let close_label = tr!("close-window");

        let initial = render_labels(&win, Body::page(Page::new(empty().expand())));
        assert!(initial.iter().any(|l| l == "Old Action"));
        assert!(initial.iter().any(|l| l == "Custom Close"));
        assert!(!initial.iter().any(|l| l == &close_label));

        let live_one = render_labels(
            &win,
            Body::page(Page::new(empty().expand())).shortcuts(vec![ShortcutSection {
                title: "Dynamic".to_owned(),
                shortcuts: vec![("Live Reload".to_owned(), vec!["<Control>r".to_owned()])],
            }]),
        );
        assert!(
            live_one.iter().any(|l| l == "Live Reload"),
            "open shortcuts dialog must display Body::shortcuts sections"
        );
        assert!(
            !live_one.iter().any(|l| l == "Old Action"),
            "Body::shortcuts must override startup sections"
        );
        assert!(
            live_one.iter().any(|l| l == &close_label),
            "replacing startup <Control>w restores built-in Close Window"
        );

        let live_two = render_labels(
            &win,
            Body::page(Page::new(empty().expand())).shortcuts(vec![ShortcutSection {
                title: "Dynamic".to_owned(),
                shortcuts: vec![("Second Action".to_owned(), vec!["<Control>b".to_owned()])],
            }]),
        );
        assert!(live_two.iter().any(|l| l == "Second Action"));
        assert!(!live_two.iter().any(|l| l == "Live Reload"));

        let cleared = render_labels(
            &win,
            Body::page(Page::new(empty().expand()))
                .shortcuts(Vec::new())
                .shortcut_in("Editing", "Save", "<Control>s", "save"),
        );
        assert!(cleared.iter().any(|l| l == "Save"));
        assert!(!cleared.iter().any(|l| l == "Old Action"));
        assert!(!cleared.iter().any(|l| l == "Second Action"));
        assert!(cleared.iter().any(|l| l == &close_label));

        let restored = render_labels(&win, Body::page(Page::new(empty().expand())));
        assert!(restored.iter().any(|l| l == "Old Action"));
        assert!(!restored.iter().any(|l| l == "Save"));
    }

    #[test]
    fn body_default_shortcuts_false_omits_builtin_window_shortcuts() {
        let _loop = meridian_loop::Loop::new().expect("loop");
        let win = AppWindow::on_run(None, About::default(), &noop_run());
        let body = Body::page(Page::new(empty::<&'static str>().expand())).default_shortcuts(false);
        let surface = win.managed_window(
            "no_defaults",
            WindowOptions::default(),
            body,
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        let _root = drawn(surface.into_root(), 800.0, 600.0);
        let all = win.all_shortcuts();
        assert!(
            all.is_empty(),
            "no default shortcuts or empty General section: {all:?}"
        );

        let localized = AppWindow::on_run(None, About::default(), &noop_run()).shortcuts(vec![
            ShortcutSection {
                title: "Общие".to_owned(),
                shortcuts: vec![("Новая вкладка".to_owned(), vec!["<Control>t".to_owned()])],
            },
        ]);
        let body = Body::page(Page::new(empty::<&'static str>().expand())).default_shortcuts(false);
        let surface = localized.managed_window(
            "localized",
            WindowOptions::default(),
            body,
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        let _root = drawn(surface.into_root(), 800.0, 600.0);
        let all = localized.all_shortcuts();
        assert_eq!(
            all.len(),
            1,
            "must not prepend an empty General heading: {all:?}"
        );
        assert_eq!(all[0].title, "Общие");
    }

    #[test]
    fn overriding_ctrl_w_omits_builtin_close_window_while_keeping_f10_and_details_label() {
        fn has_f10_menu<M>(node: &crate::tree::Node<M>) -> bool {
            node.handlers.get().and_then(|h| h.opened_by.as_deref()) == Some("F10")
                || node.children.iter().any(has_f10_menu)
        }

        let _loop = meridian_loop::Loop::new().expect("loop");
        let win = AppWindow::on_run(None, About::default(), &noop_run());
        let closed = Rc::new(Cell::new(false));
        let mark_closed = Rc::clone(&closed);
        let body = Body::page(Page::new(empty::<&'static str>().expand()))
            .info(empty::<&'static str>().expand())
            .shortcut_in("Tabs", "Close Tab", "<Control>w", "close-tab")
            .shortcut_in("General", "Close Window", "<Control><Shift>w", "close-win");
        let surface = win.managed_window(
            "tabs",
            WindowOptions::default(),
            body,
            noop_run(),
            Rc::new(move || mark_closed.set(true)),
            1.0,
        );
        let mut root = drawn(surface.into_root(), 900.0, 600.0);

        assert!(
            has_f10_menu(&root),
            "overriding Ctrl+W must not require disabling F10"
        );

        let mut focus = focus::Focus::default();
        let mut typesetter = meridian_text::Typesetter::default();
        focus.keyboard(true);
        let ctrl_w = Keystroke {
            keysym: crate::view::Keysym::w,
            plain: crate::view::Keysym::w,
            text: String::new(),
            modifiers: Modifiers {
                control: true,
                ..Modifiers::default()
            },
            pressed: true,
            repeat: false,
            keycode: 0,
            latin_keysym: None,
        };
        let mut told = Vec::new();
        focus.key(&mut root, &ctrl_w, &mut typesetter, &mut told);
        assert_eq!(
            told,
            ["close-tab"],
            "overridden Ctrl+W must deliver the app shortcut"
        );
        assert!(
            !closed.get(),
            "built-in Ctrl+W close handler must not run when overridden by app"
        );

        let all = win.all_shortcuts();
        let general = all
            .iter()
            .find(|s| s.title == tr!("general"))
            .expect("General section");
        let close_window = general
            .shortcuts
            .iter()
            .find(|(label, _)| label == &tr!("close-window"))
            .expect("Close Window entry");
        assert_eq!(
            close_window.1,
            vec!["<Control><Shift>w".to_owned()],
            "built-in Ctrl+W must be omitted when overridden by app"
        );
        let details = general
            .shortcuts
            .iter()
            .find(|(_, accels)| accels.iter().any(|a| a == INFO_KEY))
            .expect("F8 Details shortcut");
        assert_eq!(details.0, "Show or Hide Details");
    }

    #[test]
    fn page_background_and_toolbar_hidden_collapse_inset() {
        fn has_translucent_bg<M>(node: &crate::tree::Node<M>) -> bool {
            let own = node.look.fill.is_some_and(|f| {
                matches!(
                    f,
                    crate::view::Fill::Paint(crate::view::Paint::Color(c))
                        if (c[3] - 0.7).abs() < 1e-4
                )
            });
            own || node.children.iter().any(has_translucent_bg)
        }
        fn find_key_y<M>(
            node: &crate::tree::Node<M>,
            key: crate::view::Key,
            y: f32,
        ) -> Option<f32> {
            let y = y + node.place.y;
            if node.key == Some(key) {
                return Some(y);
            }
            node.children
                .iter()
                .find_map(|child| find_key_y(child, key, y))
        }
        let _loop = meridian_loop::Loop::new().expect("loop");
        let win = AppWindow::on_run(None, About::default(), &noop_run());
        let bg = [0.1, 0.2, 0.3, 0.7];
        let page = Page::new(empty::<&'static str>().expand().key("content"))
            .toolbar_hidden(true)
            .background(bg);
        let body = Body::page(page);
        let surface = win.managed_window(
            "translucent",
            WindowOptions::default(),
            body,
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        let root = drawn(surface.into_root(), 400.0, 300.0);
        assert!(
            has_translucent_bg(&root),
            "page must apply flat translucent background color"
        );
        let content_y = find_key_y(&root, crate::view::Key::of("content"), 0.0).expect("content");
        assert!(
            content_y.abs() < 0.5,
            "toolbar_hidden(true) must collapse top inset to 0, got {content_y}"
        );
        let _program = crate::Program::<()>::new("org.example.Multi").multi_instance();
    }

    #[test]
    fn body_pages_and_narrow_list_use_animated_page_carousels() {
        fn has_paged_carousel<M>(node: &crate::tree::Node<M>) -> bool {
            let own = matches!(
                &node.shown,
                crate::tree::Shown::Scroll(scrolled) if scrolled.paged.is_some()
            );
            own || node.children.iter().any(has_paged_carousel)
        }
        let _loop = meridian_loop::Loop::new().expect("loop");
        let mut win = AppWindow::on_run(None, About::default(), &noop_run());
        win.update(AppWindowMessage::Sized(400.0, 600.0));

        let pages_body = Body::pages(
            [
                Page::new(label("Root")).title("Home"),
                Page::new(label("Detail")).title("Item"),
            ],
            |left| left,
        );
        let pages_surface = win.managed_window(
            "pages",
            WindowOptions::default(),
            pages_body,
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        let mut pages_root = drawn(pages_surface.into_root(), 400.0, 600.0);
        assert!(
            has_paged_carousel(&pages_root),
            "Body::pages renders pages inside a horizontal carousel"
        );

        let mut told = Vec::new();
        let mut focus = focus::Focus::default();
        let mut typesetter = meridian_text::Typesetter::default();
        focus.key(
            &mut pages_root,
            &Keystroke {
                keysym: Keysym::Escape,
                plain: Keysym::Escape,
                text: String::new(),
                modifiers: Modifiers::default(),
                pressed: true,
                repeat: false,
                keycode: 0,
                latin_keysym: None,
            },
            &mut typesetter,
            &mut told,
        );
        assert_eq!(told, vec![1], "Escape pops top page to remaining count 1");

        let list_body = Body::list(
            label("Sidebar list"),
            Some(Page::new(label("Open item")).title("Item")),
            "back",
        );
        let list_surface = win.managed_window(
            "list",
            WindowOptions::default(),
            list_body,
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        let list_root = drawn(list_surface.into_root(), 400.0, 600.0);
        assert!(
            has_paged_carousel(&list_root),
            "narrow Body::list renders list + detail inside a horizontal carousel"
        );
    }

    #[test]
    fn resize_skips_rebuild_when_layout_facts_are_unchanged() {
        let _loop = meridian_loop::Loop::new().expect("loop");
        let mut win = AppWindow::on_run(None, About::default(), &noop_run());
        let style = meridian_style::Style::new(meridian_style::Choices::default());
        let base_cx = crate::Context::of(&style);

        // Plain page without sidebars: initial size triggers rebuild, later resizes do not
        // until narrow threshold is crossed or size() is read.
        let _: crate::Surface<()> = win.managed_window(
            "plain",
            WindowOptions::default(),
            Body::page(Page::new(label("Body"))),
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        assert!(win.update_changed(AppWindowMessage::Sized(900.0, 600.0)));
        assert!(!win.update_changed(AppWindowMessage::Sized(950.0, 620.0)));
        assert!(!win.update_changed(AppWindowMessage::Sized(1000.0, 700.0)));
        // Crossing narrow breakpoint triggers rebuild.
        assert!(win.update_changed(AppWindowMessage::Sized(500.0, 700.0)));
        assert!(!win.update_changed(AppWindowMessage::Sized(520.0, 700.0)));

        // Reading cx.size() opts back into rebuilds on every resize.
        win.reset_size_read();
        let cx = win.context(&base_cx);
        let _ = cx.size();
        win.note_size_read(cx.size_read.get());
        assert!(win.update_changed(AppWindowMessage::Sized(525.0, 700.0)));

        // Sidebar window rebuilds only when rounded sidebar width changes (or breakpoint crosses).
        win.reset_size_read();
        let _: crate::Surface<()> = win.managed_window(
            "sidebar",
            WindowOptions::default(),
            Body::sidebar(label("Nav"), Page::new(label("Main"))),
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        assert!(win.update_changed(AppWindowMessage::Sized(1200.0, 700.0)));
        // Past 1120px, sidebar clamps at SIDEBAR_MOST (280px), so resize skips rebuild.
        assert!(!win.update_changed(AppWindowMessage::Sized(1250.0, 720.0)));
        // Between 880..1120px, 1px resize keeps rounded width equal; 4px resize changes it.
        assert!(win.update_changed(AppWindowMessage::Sized(1000.0, 720.0)));
        assert!(!win.update_changed(AppWindowMessage::Sized(1001.0, 720.0)));
        assert!(win.update_changed(AppWindowMessage::Sized(1004.0, 720.0)));
    }

    #[test]
    fn window_menu_false_still_shows_app_supplied_menu_items() {
        fn has_popover<M>(node: &crate::tree::Node<M>) -> bool {
            node.closed_popover.is_some() || node.children.iter().any(has_popover)
        }
        let _loop = meridian_loop::Loop::new().expect("loop");
        let win = AppWindow::on_run(None, About::default(), &noop_run());
        let body = Body::page(Page::new(label("Body")))
            .menu(vec![vec![MenuItem::new("Export", ())]])
            .window_menu(false);
        let surface: crate::Surface<()> = win.managed_window(
            "custom-menu",
            WindowOptions::default(),
            body,
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        let node = drawn(surface.into_root(), 700.0, 500.0);
        assert!(
            has_popover(&node),
            "app-supplied .menu() items should remain accessible when window_menu(false) hides built-ins"
        );
    }

    #[test]
    fn toolbar_and_sidebar_align_across_corner_presets() {
        let _loop = meridian_loop::Loop::new().expect("loop");
        for (scale, expected_inset) in [(0.0, 3.0), (0.5, 3.0), (1.0, 5.0), (1.5, 8.0), (2.0, 10.0)]
        {
            let style = meridian_style::Style::new(meridian_style::Choices {
                corner_scale: scale,
                ..meridian_style::Choices::default()
            });
            let mut win = AppWindow::on_run(None, About::default(), &noop_run());
            win.update(AppWindowMessage::Sized(900.0, 600.0));
            let body = Body::sidebar(
                empty().expand(),
                Page::scrolled(empty::<()>().min_size(0.0, 1200.0))
                    .title("Appearance")
                    .leading(icon_button("go-previous-symbolic", "Back").on_press(())),
            );
            let surface = win.managed_window(
                "main",
                WindowOptions::default(),
                body,
                noop_run(),
                Rc::new(|| {}),
                scale,
            );
            let root = drawn(surface.into_root().styled_in(&style), 900.0, 600.0);

            let (sidebar, sidebar_x, sidebar_y) =
                find_key(&root, Key::of("sidebar")).expect("sidebar");
            let (toolbar, _, toolbar_y) = find_key(&root, Key::of("toolbar")).expect("toolbar");
            let (_, title_x, title_y) = find_key(&root, Key::of("title")).expect("title");
            let (leading, leading_x, leading_y) =
                find_key(&root, Key::of("leading")).expect("leading pill");

            assert!(
                (sidebar_x - expected_inset).abs() < 0.5
                    && (sidebar_y - expected_inset).abs() < 0.5,
                "scale={scale}: sidebar at ({sidebar_x}, {sidebar_y}), expected inset {expected_inset}"
            );
            assert!(
                (toolbar.place.height - super::toolbar_height(scale)).abs() < 0.5,
                "scale={scale}: toolbar height {}, expected {}",
                toolbar.place.height,
                super::toolbar_height(scale)
            );
            assert!(
                (toolbar_y).abs() < 0.5 && (title_y - sidebar_y).abs() < 0.5,
                "scale={scale}: title_y={title_y} must align with sidebar_y={sidebar_y}"
            );
            assert!(
                (leading_y - sidebar_y).abs() < 0.5,
                "scale={scale}: leading pill y={leading_y} must align with sidebar_y={sidebar_y}"
            );
            let gap_after_sidebar = leading_x - (sidebar_x + sidebar.place.width);
            let expected_gap = expected_inset.max(TOOLBAR_SPACING);
            assert!(
                (gap_after_sidebar - expected_gap).abs() < 0.5,
                "scale={scale}: docked sidebar gap {gap_after_sidebar} vs {expected_gap}"
            );
            assert!(
                (leading.place.height - navigation::CAPSULE).abs() < 0.5,
                "scale={scale}: capsule height {}",
                leading.place.height
            );

            let scrolled = crate::draw::find_scroll(&root).expect("page scroll");
            let expected_bar_bottom = meridian_style::WINDOW_RADIUS * scale;
            assert!(
                (scrolled.bar_ends.1 - expected_bar_bottom).abs() < 0.01,
                "scale={scale}: scroll bar_ends {:?} expected bottom {expected_bar_bottom}",
                scrolled.bar_ends
            );
            let _ = title_x;

            let plain_surface = win.managed_window(
                "plain",
                WindowOptions::default(),
                Body::page(
                    Page::new(empty::<()>().expand())
                        .title("Plain")
                        .leading(icon_button("go-previous-symbolic", "Back").on_press(())),
                ),
                noop_run(),
                Rc::new(|| {}),
                scale,
            );
            let plain_root = drawn(plain_surface.into_root().styled_in(&style), 900.0, 600.0);
            let (_, plain_leading_x, plain_leading_y) =
                find_key(&plain_root, Key::of("leading")).expect("plain leading");
            assert!(
                (plain_leading_x - expected_inset).abs() < 0.5
                    && (plain_leading_y - expected_inset).abs() < 0.5,
                "scale={scale}: plain leading at ({plain_leading_x}, {plain_leading_y}) expected ({expected_inset}, {expected_inset})"
            );
        }
    }

    #[test]
    fn left_buttons_panel_top_and_right_edge_align_across_corner_presets() {
        let _loop = meridian_loop::Loop::new().expect("loop");
        for (scale, expected_inset) in [(0.0, 3.0), (0.5, 3.0), (1.0, 5.0), (1.5, 8.0), (2.0, 10.0)]
        {
            let style = meridian_style::Style::new(meridian_style::Choices {
                corner_scale: scale,
                ..meridian_style::Choices::default()
            });
            let mut left_win = AppWindow::on_run(None, About::default(), &noop_run());
            left_win.update(AppWindowMessage::Sized(900.0, 600.0));
            left_win.update(AppWindowMessage::Layout(ButtonLayout::parse(
                "close,minimize,maximize:",
            )));
            let panel_action_surface = left_win.managed_window(
                "left",
                WindowOptions::default(),
                Body::sidebar(
                    empty().expand(),
                    Page::new(empty::<()>().expand()).title("Left"),
                )
                .action(icon_button("list-add-symbolic", "Add").on_press(())),
                noop_run(),
                Rc::new(|| {}),
                scale,
            );
            let left_root = drawn(
                panel_action_surface.into_root().styled_in(&style),
                900.0,
                600.0,
            );
            let (left_sidebar, _, left_sidebar_y) =
                find_key(&left_root, Key::of("sidebar")).expect("left sidebar");
            let panel_top = &left_sidebar.children[0];
            assert!(
                (panel_top.place.height - navigation::CAPSULE).abs() < 0.5,
                "scale={scale}: panel_top height {} must stay CAPSULE ({})",
                panel_top.place.height,
                navigation::CAPSULE
            );
            let (left_toolbar, _, _) =
                find_key(&left_root, Key::of("toolbar")).expect("left toolbar");
            let panel_center = left_sidebar_y + panel_top.place.y + panel_top.place.height / 2.0;
            let toolbar_center = left_toolbar.place.height / 2.0;
            assert!(
                (panel_center - toolbar_center).abs() < 0.5,
                "scale={scale}: panel_center={panel_center} toolbar_center={toolbar_center}"
            );
            let (trailing_pill, trailing_x, _) =
                find_key(&left_root, Key::of("trailing")).expect("trailing menu pill");
            let right_edge_gap = 900.0 - (trailing_x + trailing_pill.place.width);
            assert!(
                (right_edge_gap - expected_inset).abs() < 0.5,
                "scale={scale}: right edge gap {right_edge_gap} expected {expected_inset}"
            );
        }
    }

    #[test]
    fn floating_info_sidebar_blocks_scrim_clicks_traps_modal_and_has_close_button() {
        let _loop = meridian_loop::Loop::new().expect("loop");
        let messages = Rc::new(RefCell::new(Vec::new()));
        let sink_msgs = Rc::clone(&messages);
        let run: Rc<dyn Fn(AppWindowMessage)> =
            Rc::new(move |msg| sink_msgs.borrow_mut().push(msg));
        let mut win = AppWindow::on_run(None, About::default(), &run);
        win.update(AppWindowMessage::Sized(360.0, 600.0));
        win.update(AppWindowMessage::Info);

        let body = Body::page(
            Page::new(empty().expand())
                .title("Chat")
                .action(icon_button("edit-find-symbolic", "Find").on_press("find")),
        )
        .shortcut("<Control>f", "ctrl-f")
        .keys(|k| k.pressed.then_some("bg-key"))
        .info(
            crate::column![
                crate::entry("search")
                    .min_size(120.0, 34.0)
                    .key("info-entry")
            ]
            .expand(),
        );
        let surface = win.managed_window(
            "main",
            WindowOptions::default(),
            body,
            run,
            Rc::new(|| {}),
            1.0,
        );
        let mut root = drawn(surface.into_root(), 360.0, 600.0);

        let (info_panel, _, _) = find_key(&root, Key::of("info")).expect("floating info panel");
        assert!(
            info_panel.handlers.modal(),
            "floating info sidebar must be modal"
        );

        let click =
            |fingers: &mut crate::input::Fingers, root: &mut crate::tree::Node<&str>, x, y| {
                let now = std::time::Instant::now();
                let mut out = Vec::new();
                for input in [
                    crate::seat::Input::Down {
                        by: Finger::Pointer,
                        x,
                        y,
                        keys: Modifiers::default(),
                    },
                    crate::seat::Input::Up {
                        by: Finger::Pointer,
                    },
                ] {
                    fingers.take(root, &input, now, now, &mut out, &mut Vec::new());
                }
            };

        // Clicking an Entry inside the floating info sidebar must not fall through to the scrim.
        let (entry_node, entry_x, entry_y) =
            find_key(&root, Key::of("info-entry")).expect("info entry");
        let (click_x, click_y) = (
            entry_x + entry_node.place.width / 2.0,
            entry_y + entry_node.place.height / 2.0,
        );
        let mut fingers = crate::input::Fingers::default();
        click(&mut fingers, &mut root, click_x, click_y);
        assert!(
            messages.borrow().is_empty(),
            "clicking entry inside floating info must not fire InfoAway: {:?}",
            messages.borrow()
        );

        // Background shortcuts and Body::keys must not fire while floating info is modal.
        let mut focus = focus::Focus::default();
        let mut typesetter = meridian_text::Typesetter::default();
        focus.keyboard(true);
        let key_a = Keystroke {
            keysym: crate::view::Keysym::a,
            plain: crate::view::Keysym::a,
            text: "a".to_owned(),
            modifiers: Modifiers::default(),
            pressed: true,
            repeat: false,
            keycode: 0,
            latin_keysym: None,
        };
        let mut told = Vec::new();
        focus.key(&mut root, &key_a, &mut typesetter, &mut told);
        assert!(
            told.is_empty(),
            "background Body::keys must not fire under modal info sidebar: {told:?}"
        );

        // Floating info sidebar has a close button that dismisses it.
        let (close_btn, close_x, close_y) =
            find_key(&root, Key::of("info-close")).expect("floating info close button");
        let (bx, by) = (
            close_x + close_btn.place.width / 2.0,
            close_y + close_btn.place.height / 2.0,
        );
        click(&mut fingers, &mut root, bx, by);
        assert!(
            matches!(messages.borrow().as_slice(), [AppWindowMessage::InfoAway]),
            "close button should dismiss floating info: {:?}",
            messages.borrow()
        );
    }

    #[test]
    fn body_list_supports_leading_title_tight_narrow_top_and_animated_slide() {
        let _loop = meridian_loop::Loop::new().expect("loop");
        let mut win = AppWindow::on_run(None, About::default(), &noop_run());
        win.update(AppWindowMessage::Layout(ButtonLayout::parse(
            "appmenu:minimize,maximize,close",
        )));

        let build = |win: &AppWindow, width: f32, height: f32| {
            let body = Body::list(
                label("Rows").key("list-body"),
                Some(Page::new(label("Open")).title("Detail")),
                "back",
            )
            .list_leading(
                icon_button("avatar-default-symbolic", "Account")
                    .on_press("account")
                    .key("list-lead"),
            )
            .list_title("Threads")
            .action(
                icon_button("list-add-symbolic", "New")
                    .on_press("new")
                    .key("list-add"),
            );
            let surface = win.managed_window(
                "list",
                WindowOptions::default(),
                body,
                noop_run(),
                Rc::new(|| {}),
                1.0,
            );
            drawn(surface.into_root(), width, height)
        };

        // Wide layout: panel-top has leading item, title, and action; F9 / Sidebar slides it off.
        win.update(AppWindowMessage::Sized(960.0, 600.0));
        let wide = build(&win, 960.0, 600.0);
        assert!(find_key(&wide, Key::of("list-lead")).is_some());
        assert!(find_key(&wide, Key::of("panel-title")).is_some());
        assert!(find_key(&wide, Key::of("list-add")).is_some());
        let (panel, _, _) = find_key(&wide, Key::of("list-panel")).expect("wide list panel");
        assert!(panel.look.offset.x.abs() < 0.01 && panel.look.opacity > 0.99);

        win.update(AppWindowMessage::Sidebar);
        let hidden = build(&win, 960.0, 600.0);
        let (panel, _, _) = find_key(&hidden, Key::of("list-panel")).expect("hidden list panel");
        assert!(
            panel.look.offset.x < -200.0 && panel.look.opacity == 0.0,
            "hidden list panel must slide off left edge: offset={:?} opacity={}",
            panel.look.offset,
            panel.look.opacity
        );

        // Narrow layout: narrow-list-top aligns capsules at top inset with no extra bottom gap.
        win.update(AppWindowMessage::Sized(400.0, 600.0));
        let narrow = build(&win, 400.0, 600.0);
        assert!(find_key(&narrow, Key::of("list-lead")).is_some());
        assert!(find_key(&narrow, Key::of("list-title")).is_some());
        assert!(find_key(&narrow, Key::of("list-add")).is_some());
        let (top, _, top_y) =
            find_key(&narrow, Key::of("narrow-list-top")).expect("narrow list top");
        let (_, _, body_y) = find_key(&narrow, Key::of("list-body")).expect("list body");
        assert!(
            (top_y - INSET).abs() < 0.5 && (top.place.height - navigation::CAPSULE).abs() < 0.5,
            "narrow list top should sit at inset with capsule height: y={top_y} h={}",
            top.place.height
        );
        assert!(
            body_y <= INSET + navigation::CAPSULE + 1.0,
            "list body should start directly under narrow top bar without extra gap: body_y={body_y}"
        );
    }

    #[test]
    fn body_list_animates_sidebar_slide_across_narrow_resize() {
        use crate::draw::{Ids, drawn_with};
        use crate::tree::{Node, Place};
        use meridian_canvas::{Channel, Edit};
        use meridian_style::{Choices, Style};
        use meridian_text::Typesetter;

        let _loop = meridian_loop::Loop::new().expect("loop");
        let mut win = AppWindow::on_run(None, About::default(), &noop_run());
        let style = Style::new(Choices::default());
        let mut typesetter = Typesetter::default();
        let mut ids = Ids::default();

        let make_view = |win: &AppWindow| {
            let body = Body::list(
                label("Rows").key("list-body"),
                Some(Page::new(label("Open")).title("Detail")),
                "back",
            );
            win.managed_window(
                "list",
                WindowOptions::default(),
                body,
                noop_run(),
                Rc::new(|| {}),
                1.0,
            )
            .into_root()
            .styled_in(&style)
        };

        let paint_at = |root: &mut Node<&'static str>,
                        width: f32,
                        height: f32,
                        typesetter: &mut Typesetter,
                        ids: &mut Ids| {
            root.allocate(
                Place {
                    x: 0.0,
                    y: 0.0,
                    width,
                    height,
                },
                typesetter,
            );
            let mut edits = Vec::new();
            drawn_with(root, typesetter, ids, &mut edits);
            edits
        };

        win.update(AppWindowMessage::Sized(960.0, 600.0));
        let mut root = Node::new(make_view(&win));
        let _ = paint_at(&mut root, 960.0, 600.0, &mut typesetter, &mut ids);
        let panel_id = find_key(&root, Key::of("list-panel"))
            .and_then(|(node, _, _)| node.sent.group.as_ref().map(|(id, _)| *id))
            .expect("wide list-panel node id");
        let page_id = find_key(&root, Key::of("page"))
            .and_then(|(node, _, _)| node.sent.group.as_ref().map(|(id, _)| *id))
            .expect("wide page node id");

        // Resize across SPLIT_WIDTH to narrow: list-panel slides out and page glides left.
        win.update(AppWindowMessage::Sized(400.0, 600.0));
        let mut gone = Vec::new();
        root.update(make_view(&win), &mut gone);
        let edits = paint_at(&mut root, 400.0, 600.0, &mut typesetter, &mut ids);
        assert!(
            edits.iter().any(|edit| matches!(
                edit,
                Edit::Animate(anim) if anim.node == panel_id && anim.channel == Channel::Translation
            )),
            "narrowing across split width must animate list-panel translation"
        );
        assert!(
            edits.iter().any(|edit| matches!(
                edit,
                Edit::Animate(anim) if anim.node == panel_id && anim.channel == Channel::Opacity
            )),
            "narrowing across split width must animate list-panel opacity"
        );
        assert!(
            edits.iter().any(|edit| matches!(
                edit,
                Edit::Animate(anim) if anim.node == page_id && anim.channel == Channel::Translation
            )),
            "narrowing across split width must animate page translation"
        );

        // Resize back across SPLIT_WIDTH to wide: list-panel slides back in and page glides right.
        win.update(AppWindowMessage::Sized(960.0, 600.0));
        root.update(make_view(&win), &mut gone);
        let edits = paint_at(&mut root, 960.0, 600.0, &mut typesetter, &mut ids);
        assert!(
            edits.iter().any(|edit| matches!(
                edit,
                Edit::Animate(anim) if anim.node == panel_id && anim.channel == Channel::Translation
            )),
            "widening across split width must animate list-panel back in"
        );
        assert!(
            edits.iter().any(|edit| matches!(
                edit,
                Edit::Animate(anim) if anim.node == page_id && anim.channel == Channel::Translation
            )),
            "widening across split width must animate page back right"
        );
    }

    #[test]
    fn panel_of_sets_scrollbar_corner_clearance_on_list_and_info_scrolls() {
        use crate::tree::Shown;
        use meridian_style::{Choices, Style};

        let _loop = meridian_loop::Loop::new().expect("loop");
        let mut win = AppWindow::on_run(None, About::default(), &noop_run());
        win.update(AppWindowMessage::Sized(1100.0, 600.0));

        for scale in [0.0_f32, 1.0, 2.0] {
            let style = Style::new(Choices {
                corner_scale: scale,
                ..Choices::default()
            });
            let list_content = crate::overlay![
                crate::column![
                    crate::rows::search_bar(false, empty()),
                    scroll(Axis::Down, empty().min_size(0.0, 1200.0))
                        .expand()
                        .key("list-scroll"),
                ]
                .expand(),
                empty().min_size(40.0, 40.0).align(Align::End, Align::End),
            ]
            .expand();
            let info_content = scroll(Axis::Down, empty().min_size(0.0, 1200.0))
                .expand()
                .key("info-scroll");
            let body = Body::list(
                list_content,
                Some(Page::new(label("Open")).title("Detail")),
                "back",
            )
            .info(info_content);
            let surface = win.managed_window(
                "panel-scrolls",
                WindowOptions::default(),
                body,
                noop_run(),
                Rc::new(|| {}),
                scale,
            );
            let root = drawn(surface.into_root().styled_in(&style), 1100.0, 600.0);
            let expected = panel_radius(&style);

            let (list_node, _, _) =
                find_key(&root, Key::of("list-scroll")).expect("list scroll node");
            let Shown::Scroll(list_scrolled) = &list_node.shown else {
                panic!("expected scroll node for list-scroll");
            };
            assert!(
                (list_scrolled.bar_ends.1 - expected).abs() < 1e-4,
                "scale={scale}: list scroll bottom clearance {:?}, expected {expected}",
                list_scrolled.bar_ends
            );

            let (info_node, _, _) =
                find_key(&root, Key::of("info-scroll")).expect("info scroll node");
            let Shown::Scroll(info_scrolled) = &info_node.shown else {
                panic!("expected scroll node for info-scroll");
            };
            // Docked right info sits below window buttons at its top, so top is 0 and bottom clears the panel corner.
            assert!(
                info_scrolled.bar_ends.0.abs() < 1e-4
                    && (info_scrolled.bar_ends.1 - expected).abs() < 1e-4,
                "scale={scale}: info scroll clearance {:?}, expected (0.0, {expected})",
                info_scrolled.bar_ends
            );
        }
    }

    #[test]
    fn body_list_crossfades_keyed_detail_page_and_slides_out_info_sidebar_when_cleared() {
        let _loop = meridian_loop::Loop::new().expect("loop");
        let style = meridian_style::Style::new(meridian_style::Choices::default());
        let mut win = AppWindow::on_run(None, About::default(), &noop_run());
        win.update(AppWindowMessage::Sized(1100.0, 600.0));

        let build = |win: &mut AppWindow, detail_key: &'static str, with_info: bool| {
            let mut body = Body::list(
                empty().min_size(100.0, 200.0),
                Some(Page::new(label(detail_key)).key(detail_key)),
                "back",
            );
            if with_info {
                body = body.info(empty().min_size(180.0, 200.0));
            }
            win.managed_window(
                "main",
                WindowOptions::default(),
                body,
                noop_run(),
                Rc::new(|| {}),
                1.0,
            )
            .into_root()
            .styled_in(&style)
        };

        let mut node = crate::tree::Node::new(build(&mut win, "one", true));
        let mut typesetter = meridian_text::Typesetter::default();
        let mut ids = crate::draw::Ids::default();
        let mut draw_next = |node: &mut crate::tree::Node<&'static str>,
                             next: Option<View<&'static str>>| {
            let mut gone = Vec::new();
            if let Some(view) = next {
                node.update(view, &mut gone);
            }
            node.allocate_root(
                crate::tree::Place {
                    x: 0.0,
                    y: 0.0,
                    width: 1100.0,
                    height: 600.0,
                },
                &mut typesetter,
            );
            let mut edits = Vec::new();
            crate::draw::drawn_with(node, &mut typesetter, &mut ids, &mut edits);
            edits
        };

        let _ = draw_next(&mut node, None);
        let switched = draw_next(&mut node, Some(build(&mut win, "two", true)));
        assert!(
            switched.iter().any(|edit| matches!(
                edit,
                meridian_canvas::Edit::Animate(meridian_canvas::Animation {
                    channel: meridian_canvas::Channel::Opacity,
                    ..
                })
            )),
            "changing Page::key crossfades wide detail pane"
        );

        let cleared = draw_next(&mut node, Some(build(&mut win, "two", false)));
        assert!(
            cleared.iter().any(|edit| matches!(
                edit,
                meridian_canvas::Edit::Animate(meridian_canvas::Animation {
                    channel: meridian_canvas::Channel::Translation,
                    target,
                    ..
                }) if target[0] > 50.0
            )),
            "clearing Body::info while open slides sidebar out horizontally"
        );
    }

    #[test]
    fn body_sidebar_crossfades_keyed_detail_page_in_wide_and_narrow_modes() {
        let _loop = meridian_loop::Loop::new().expect("loop");
        let style = meridian_style::Style::new(meridian_style::Choices::default());

        for (width, with_info, mode) in [(1100.0, true, "wide"), (480.0, false, "narrow")] {
            let mut win = AppWindow::on_run(None, About::default(), &noop_run());
            win.update(AppWindowMessage::Sized(width, 600.0));

            let build = |win: &mut AppWindow, page_key: &'static str| {
                let mut body = Body::sidebar(
                    empty().min_size(100.0, 200.0),
                    Page::new(label(page_key)).key(page_key),
                );
                if with_info {
                    body = body.info(empty().min_size(180.0, 200.0));
                }
                win.managed_window(
                    "main",
                    WindowOptions::default(),
                    body,
                    noop_run(),
                    Rc::new(|| {}),
                    1.0,
                )
                .into_root()
                .styled_in(&style)
            };

            let mut node = crate::tree::Node::new(build(&mut win, "one"));
            let mut typesetter = meridian_text::Typesetter::default();
            let mut ids = crate::draw::Ids::default();
            let mut draw_next = |node: &mut crate::tree::Node<&'static str>,
                                 next: Option<View<&'static str>>| {
                let mut gone = Vec::new();
                if let Some(view) = next {
                    node.update(view, &mut gone);
                }
                node.allocate_root(
                    crate::tree::Place {
                        x: 0.0,
                        y: 0.0,
                        width,
                        height: 600.0,
                    },
                    &mut typesetter,
                );
                let mut edits = Vec::new();
                crate::draw::drawn_with(node, &mut typesetter, &mut ids, &mut edits);
                edits
            };

            let _ = draw_next(&mut node, None);
            let switched = draw_next(&mut node, Some(build(&mut win, "two")));
            assert!(
                switched.iter().any(|edit| matches!(
                    edit,
                    meridian_canvas::Edit::Animate(meridian_canvas::Animation {
                        channel: meridian_canvas::Channel::Opacity,
                        ..
                    })
                )),
                "changing Page::key must crossfade Body::sidebar detail page in {mode} mode"
            );
        }
    }

    #[test]
    fn body_page_crossfades_when_page_key_changes() {
        let _loop = meridian_loop::Loop::new().expect("loop");
        let style = meridian_style::Style::new(meridian_style::Choices::default());
        let mut win = AppWindow::on_run(None, About::default(), &noop_run());
        win.update(AppWindowMessage::Sized(800.0, 600.0));

        let build = |win: &mut AppWindow, page: Page<&'static str>| {
            win.managed_window(
                "main",
                WindowOptions::default(),
                Body::page(page),
                noop_run(),
                Rc::new(|| {}),
                1.0,
            )
            .into_root()
            .styled_in(&style)
        };

        let mut node = crate::tree::Node::new(build(
            &mut win,
            Page::new(label("unlocking")).key("unlocking"),
        ));
        let mut typesetter = meridian_text::Typesetter::default();
        let mut ids = crate::draw::Ids::default();
        let mut draw_next = |node: &mut crate::tree::Node<&'static str>,
                             next: Option<View<&'static str>>| {
            let mut gone = Vec::new();
            if let Some(view) = next {
                node.update(view, &mut gone);
            }
            node.allocate_root(
                crate::tree::Place {
                    x: 0.0,
                    y: 0.0,
                    width: 800.0,
                    height: 600.0,
                },
                &mut typesetter,
            );
            let mut edits = Vec::new();
            crate::draw::drawn_with(node, &mut typesetter, &mut ids, &mut edits);
            edits
        };

        let _ = draw_next(&mut node, None);
        let switched = draw_next(
            &mut node,
            Some(build(
                &mut win,
                Page::scrolled(label("locked")).key("locked"),
            )),
        );
        assert!(
            switched.iter().any(|edit| matches!(
                edit,
                meridian_canvas::Edit::Animate(meridian_canvas::Animation {
                    channel: meridian_canvas::Channel::Opacity,
                    ..
                })
            )),
            "changing Page::key on Body::page crossfades across Page::new and Page::scrolled"
        );
    }

    #[test]
    fn touch_density_enlarges_panel_top_and_narrow_list_top_to_capsule_height() {
        let _loop = meridian_loop::Loop::new().expect("loop");
        let style = meridian_style::Style::new(meridian_style::Choices::default());
        crate::density::with_touch(true, || {
            let expected = navigation::capsule_height();
            assert!(expected > navigation::CAPSULE);

            let mut wide = AppWindow::on_run(None, About::default(), &noop_run());
            wide.update(AppWindowMessage::Sized(900.0, 600.0));
            let wide_surface = wide.managed_window(
                "wide",
                WindowOptions::default(),
                Body::sidebar(empty().expand(), Page::new(empty::<()>().expand()))
                    .list_title("Places"),
                noop_run(),
                Rc::new(|| {}),
                1.0,
            );
            let wide_node = drawn(wide_surface.into_root().styled_in(&style), 900.0, 600.0);
            let (panel_top, _, _) =
                find_key(&wide_node, Key::of("panel-top")).expect("panel-top present");
            assert!(
                (panel_top.place.height - expected).abs() < 0.5,
                "touch panel-top height {} must match capsule_height {expected}",
                panel_top.place.height
            );

            let mut narrow = AppWindow::on_run(None, About::default(), &noop_run());
            narrow.update(AppWindowMessage::Sized(420.0, 600.0));
            let narrow_surface = narrow.managed_window(
                "narrow",
                WindowOptions::default(),
                Body::list(empty().expand(), None, ()).list_title("Places"),
                noop_run(),
                Rc::new(|| {}),
                1.0,
            );
            let narrow_node = drawn(narrow_surface.into_root().styled_in(&style), 420.0, 600.0);
            let (narrow_top, _, _) = find_key(&narrow_node, Key::of("narrow-list-top"))
                .expect("narrow-list-top present");
            assert!(
                (narrow_top.place.height - expected).abs() < 0.5,
                "touch narrow-list-top height {} must match capsule_height {expected}",
                narrow_top.place.height
            );
        });
    }

    #[test]
    fn resizing_from_narrow_to_medium_keeps_floating_info_sidebar_open() {
        let _loop = meridian_loop::Loop::new().expect("loop");
        let build_sidebar = |win: &AppWindow| {
            let _ = win.managed_window(
                "main",
                WindowOptions::default(),
                Body::sidebar(empty().expand(), Page::new(empty::<()>().expand()))
                    .info(empty().expand()),
                noop_run(),
                Rc::new(|| {}),
                1.0,
            );
        };

        let mut win = AppWindow::on_run(None, About::default(), &noop_run());
        win.update(AppWindowMessage::Sized(500.0, 600.0));
        build_sidebar(&win);
        win.update(AppWindowMessage::Info);
        assert!(win.info_out);
        build_sidebar(&win);
        assert!(win.facts().info_open && win.facts().info_floating);

        win.update(AppWindowMessage::Sized(650.0, 600.0));
        assert!(
            !win.info_docks(),
            "info sidebar cannot dock at 650 px when primary sidebar docks at 205 px"
        );
        assert!(
            win.info_out,
            "floating info sidebar must stay open after resizing from 500 px to 650 px"
        );
        build_sidebar(&win);
        assert!(win.facts().info_open && win.facts().info_floating);

        win.update(AppWindowMessage::Sized(850.0, 600.0));
        assert!(win.info_docks());
        assert!(!win.info_out);

        let build_list = |win: &AppWindow| {
            let _ = win.managed_window(
                "list",
                WindowOptions::default(),
                Body::list(
                    empty().expand(),
                    Some(Page::new(empty::<()>().expand())),
                    (),
                )
                .info(empty().expand()),
                noop_run(),
                Rc::new(|| {}),
                1.0,
            );
        };
        let mut list_win = AppWindow::on_run(None, About::default(), &noop_run());
        list_win.update(AppWindowMessage::Sized(500.0, 600.0));
        build_list(&list_win);
        list_win.update(AppWindowMessage::Info);
        assert!(list_win.info_out);
        list_win.update(AppWindowMessage::Sized(650.0, 600.0));
        assert!(!list_win.info_docks());
        assert!(list_win.info_out);
    }

    #[test]
    fn body_pages_hides_offscreen_lower_pages_from_focus_and_access() {
        let _loop = meridian_loop::Loop::new().expect("loop");
        let mut win = AppWindow::on_run(None, About::default(), &noop_run());
        win.update(AppWindowMessage::Sized(400.0, 600.0));

        let body = Body::pages(
            [
                Page::new(button("Root Action").on_press(1)).title("Home"),
                Page::new(button("Detail Action").on_press(2)).title("Item"),
            ],
            |left| left + 100,
        );
        let surface = win.managed_window(
            "pages",
            WindowOptions::default(),
            body,
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        let mut root = drawn(surface.into_root(), 400.0, 600.0);
        let update = crate::access::tree(&root, (crate::access::Role::Window, ""), None, &[]);
        let labels: Vec<&str> = update.nodes.iter().filter_map(|(_, n)| n.label()).collect();
        assert!(labels.contains(&"Detail Action"));
        assert!(
            !labels.contains(&"Root Action"),
            "off-screen lower page must be hidden from AccessKit: {labels:?}"
        );

        let told = crate::navigation::tab_and_activate(&mut root, 8);
        assert!(told.contains(&2), "top page action must remain focusable");
        assert!(
            !told.contains(&1),
            "off-screen lower page must not be Tab-focusable: {told:?}"
        );
    }

    #[test]
    fn page_leading_controls_are_preserved_after_back_button() {
        let _loop = meridian_loop::Loop::new().expect("loop");
        let mut win = AppWindow::on_run(None, About::default(), &noop_run());
        win.update(AppWindowMessage::Sized(480.0, 600.0));
        let labels_of = |root: &crate::tree::Node<i32>| -> Vec<String> {
            crate::access::tree(root, (crate::access::Role::Window, ""), None, &[])
                .nodes
                .into_iter()
                .filter_map(|(_, n)| n.label().map(str::to_owned))
                .collect()
        };
        let back_label = tr!("back");

        let page = Page::new(label("Body"))
            .title("Item")
            .back(1)
            .leading(button("Filter").on_press(2))
            .leading(button("Refresh").on_press(3));
        let surface = win.managed_window(
            "detail",
            WindowOptions::default(),
            Body::page(page),
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        let root = drawn(surface.into_root(), 480.0, 600.0);
        let (leading, _, _) = find_key(&root, Key::of("leading")).expect("leading capsule");
        let row = &leading.children[0];
        assert_eq!(row.children.len(), 3, "back button plus both leading items");
        assert!(row.children[0].key == Some(Key::of("back")));
        assert!(row.children[0].place.x < row.children[1].place.x);
        assert!(row.children[1].place.x < row.children[2].place.x);
        let labels = labels_of(&root);
        assert!(labels.contains(&back_label));
        assert!(labels.iter().any(|l| l == "Filter"));
        assert!(labels.iter().any(|l| l == "Refresh"));

        let list_body = Body::list(
            label("List"),
            Some(
                Page::new(label("Detail"))
                    .title("Detail")
                    .leading(button("Pin").on_press(2)),
            ),
            1,
        );
        let list_surface = win.managed_window(
            "narrow-list",
            WindowOptions::default(),
            list_body,
            noop_run(),
            Rc::new(|| {}),
            1.0,
        );
        let list_labels = labels_of(&drawn(list_surface.into_root(), 480.0, 600.0));
        assert!(list_labels.contains(&back_label));
        assert!(list_labels.iter().any(|l| l == "Pin"));
    }

    #[test]
    fn component_update_changed_skips_view_rebuild_on_same_breakpoint_resize() {
        #[derive(Clone)]
        enum Msg {
            Window(AppWindowMessage),
            Close,
        }

        struct Host {
            window: AppWindow,
            views: Cell<usize>,
        }

        impl crate::Component for Host {
            type Message = Msg;

            fn update(&mut self, message: Msg) {
                let _ = self.update_changed(message);
            }

            fn update_changed(&mut self, message: Msg) -> bool {
                match message {
                    Msg::Window(msg) => self.window.update_changed(msg),
                    Msg::Close => true,
                }
            }

            fn view(&self, cx: &crate::Context) -> Vec<crate::Surface<Msg>> {
                self.views.set(self.views.get() + 1);
                vec![self.window.window(
                    "main",
                    WindowOptions::default(),
                    Body::page(Page::new(label("Hello")).title("Main")),
                    Msg::Window,
                    Msg::Close,
                    cx.style.corner_scale,
                )]
            }
        }

        let mut driver = crate::testing::Driver::new(|sender| Host {
            window: AppWindow::new(None, About::default(), &sender, Msg::Window),
            views: Cell::new(0),
        });
        let settled_views = driver.with(|c| c.views.get());

        driver
            .sender()
            .send(Msg::Window(AppWindowMessage::Sized(900.0, 620.0)));
        driver
            .sender()
            .send(Msg::Window(AppWindowMessage::Sized(960.0, 640.0)));
        driver
            .sender()
            .send(Msg::Window(AppWindowMessage::ToolbarSized(
                "Main".to_owned(),
                TOOLBAR,
            )));
        driver.settle();
        assert_eq!(
            driver.with(|c| c.views.get()),
            settled_views,
            "same-breakpoint resizes and no-op toolbar sizes must not rebuild view()"
        );

        driver
            .sender()
            .send(Msg::Window(AppWindowMessage::Sized(500.0, 640.0)));
        driver.settle();
        assert_eq!(
            driver.with(|c| c.views.get()),
            settled_views + 1,
            "crossing SPLIT_WIDTH must trigger a view() rebuild"
        );
    }

    fn lay_out_at_text_scale<M: 'static>(
        view: View<M>,
        width: f32,
        height: f32,
        scale: f64,
    ) -> crate::tree::Node<M> {
        let mut typesetter = meridian_text::Typesetter::default();
        typesetter.follow_session("", scale);
        let mut root = crate::tree::Node::new(view);
        root.allocate_root(
            crate::tree::Place {
                x: 0.0,
                y: 0.0,
                width,
                height,
            },
            &mut typesetter,
        );
        root
    }

    fn assert_subtitle_clearance<M>(root: &crate::tree::Node<M>, scale: f64, scrolled: bool) {
        let (bar, _, _) = find_key(root, Key::of("toolbar")).expect("toolbar");
        let (title, _, title_y) = find_key(root, Key::of("title")).expect("title pill");
        let (pinned, _, pinned_y) = find_key(root, Key::of("pinned")).expect("pinned");
        let (_, _, content_y) = find_key(root, Key::of("content")).expect("content");
        let title_text = &title.children[0];

        assert!(
            title_text.place.y >= navigation::CAPSULE_ROOM - 0.5
                && title.place.height
                    >= title_text.place.height + 2.0 * navigation::CAPSULE_ROOM - 0.5,
            "scale={scale} scrolled={scrolled}: subtitle pill lacks vertical inset: pill_h={} text_h={} text_y={}",
            title.place.height,
            title_text.place.height,
            title_text.place.y
        );
        assert!(
            title_y >= INSET - 0.5
                && bar.place.height >= title_y + title.place.height + INSET - 0.5,
            "scale={scale} scrolled={scrolled}: subtitle pill overflows toolbar inset: bar_h={} title_y={} title_h={}",
            bar.place.height,
            title_y,
            title.place.height
        );
        assert!(
            pinned_y >= bar.place.height - 0.5,
            "scale={scale} scrolled={scrolled}: pinned header ({pinned_y}) overlaps toolbar ({})",
            bar.place.height
        );
        assert!(
            content_y >= pinned_y + pinned.place.height - 0.5,
            "scale={scale} scrolled={scrolled}: content ({content_y}) overlaps pinned ({} + {})",
            pinned_y,
            pinned.place.height
        );
    }

    #[test]
    fn page_subtitle_pill_and_toolbar_clear_pinned_and_content_across_text_scales() {
        let _loop = meridian_loop::Loop::new().expect("loop");
        let pending = Rc::new(RefCell::new(Vec::<AppWindowMessage>::new()));
        let push = Rc::clone(&pending);
        let run: Rc<dyn Fn(AppWindowMessage)> = Rc::new(move |msg| push.borrow_mut().push(msg));
        let mut win = AppWindow::on_run(None, About::default(), &run);

        let plain = win.managed_window(
            "plain",
            WindowOptions::default(),
            Body::page(
                Page::new(empty::<()>().expand().key("content"))
                    .title("Processes")
                    .pinned(Some(empty().min_size(0.0, 40.0).key("pinned"))),
            ),
            Rc::clone(&run),
            Rc::new(|| {}),
            1.0,
        );
        let plain_root = lay_out_at_text_scale(plain.into_root(), 800.0, 600.0, 1.0);
        let (plain_bar, _, _) = find_key(&plain_root, Key::of("toolbar")).expect("toolbar");
        let (_, _, plain_pinned_y) = find_key(&plain_root, Key::of("pinned")).expect("pinned");
        assert!((plain_bar.place.height - TOOLBAR).abs() < 0.5);
        assert!((plain_pinned_y - TOOLBAR).abs() < 0.5);

        for scale in [1.0_f64, 1.5_f64] {
            for scrolled in [false, true] {
                let build = |win: &AppWindow| {
                    let page = if scrolled {
                        Page::scrolled(empty::<()>().min_size(0.0, 1200.0).key("content"))
                    } else {
                        Page::new(empty::<()>().expand().key("content"))
                    }
                    .title("Processes")
                    .subtitle("142 running")
                    .pinned(Some(empty().min_size(0.0, 40.0).key("pinned")));
                    win.managed_window(
                        "sub",
                        WindowOptions::default(),
                        Body::page(page),
                        Rc::clone(&run),
                        Rc::new(|| {}),
                        1.0,
                    )
                };
                let mut root = lay_out_at_text_scale(build(&win).into_root(), 800.0, 600.0, scale);
                root.tell_laid_out(&mut Vec::new());
                let msgs: Vec<_> = pending.borrow_mut().drain(..).collect();
                if msgs.into_iter().any(|msg| win.update_changed(msg)) {
                    root = lay_out_at_text_scale(build(&win).into_root(), 800.0, 600.0, scale);
                }
                assert_subtitle_clearance(&root, scale, scrolled);
            }
        }
    }
}
