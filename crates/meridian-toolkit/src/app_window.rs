//! What every app's main window has around its pages: the window's own
//! buttons in a capsule at its corner, a main menu with the app's keyboard
//! shortcuts and its about dialog, and the keys that close it.

use std::{hash::Hash, rc::Rc};

use crate::{
    about::{About, about_dialog},
    app::{Sender, Surface, window},
    button::{REGULAR, icon_button},
    dialog::shade,
    display::Display,
    i18n::gettext,
    menu::{MenuItem, menu},
    navigation::{CAPSULE_ROOM, CORNER_ROOM, capsule},
    preferences::{ButtonLayout, WindowButton},
    shortcuts::{ShortcutSection, shortcuts_dialog},
    surface::{WindowOptions, WindowState},
    view::{Align, Side, Sides, View, Widget, WindowControl},
};

/// What an app's window is told of, through the message of the app's own
/// that carries it.
#[derive(Debug, Clone)]
pub enum AppWindowMessage {
    /// Which of the window's buttons go at its start and its end.
    Layout(ButtonLayout),
    State(WindowState),
    /// The main menu opened, or closed.
    Menu(bool),
    About,
    Shortcuts,
    /// The dialog shown was closed.
    Dismissed,
    /// A link of the about dialog was pressed.
    Open(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    About,
    Shortcuts,
}

/// The main window of an app, as every app has it, kept by the app's
/// component and told what its message carries.
pub struct AppWindow {
    display: Display,
    about: About,
    shortcuts: Vec<ShortcutSection>,
    layout: ButtonLayout,
    state: WindowState,
    menu: bool,
    shown: Option<Shown>,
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
        let sender = sender.clone();
        ButtonLayout::follow(move |layout| sender.send(told(AppWindowMessage::Layout(layout))));
        Self {
            display: display.clone(),
            about,
            shortcuts: Vec::new(),
            layout: ButtonLayout::of_session(),
            state: WindowState::default(),
            menu: false,
            shown: None,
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
            AppWindowMessage::Menu(open) => self.menu = open,
            AppWindowMessage::About => self.show(Shown::About),
            AppWindowMessage::Shortcuts => self.show(Shown::Shortcuts),
            AppWindowMessage::Dismissed => self.shown = None,
            AppWindowMessage::Open(uri) => {
                let context = self.display.launch_context();
                if let Err(error) = gio::AppInfo::launch_default_for_uri(&uri, Some(&context)) {
                    tracing::warn!("cannot open {uri}: {error}");
                }
            }
        }
    }

    fn show(&mut self, shown: Shown) {
        self.menu = false;
        self.shown = Some(shown);
    }

    /// How far in from the window's start and its end its buttons reach
    /// along its top, with the gap after them: the least a page touching
    /// a top corner of the window keeps clear there, none where there are
    /// no buttons.
    #[must_use]
    pub fn room(&self) -> Sides {
        let room = |buttons: &[WindowButton]| match self.shown_of(buttons).count() {
            0 => 0.0,
            #[expect(clippy::cast_precision_loss, reason = "at most three buttons")]
            count => count as f32 * REGULAR + 2.0 * (CAPSULE_ROOM + CORNER_ROOM),
        };
        Sides {
            left: room(&self.layout.start),
            right: room(&self.layout.end),
            ..Sides::default()
        }
    }

    fn shown_of<'a>(&self, buttons: &'a [WindowButton]) -> impl Iterator<Item = WindowButton> + 'a {
        let no_maximize = self.state.no_maximize;
        buttons
            .iter()
            .copied()
            .filter(move |&button| button != WindowButton::Maximize || !no_maximize)
    }

    /// The main menu's button, for the capsule at the top of the app's
    /// first page: `items` of the app's own over Keyboard Shortcuts and
    /// About, each telling what `told` makes of it.
    pub fn menu_button<M: Clone + 'static>(
        &self,
        items: Vec<Vec<MenuItem<M>>>,
        told: impl Fn(AppWindowMessage) -> M,
    ) -> View<M> {
        let button = icon_button("open-menu-symbolic", gettext("Main Menu"))
            .flat()
            .pill()
            .on_press(told(AppWindowMessage::Menu(true)));
        if !self.menu {
            return button.into();
        }
        let about = gettext("About {name}").replace("{name}", &self.about.name);
        let mut sections = items;
        sections.push(vec![
            MenuItem::new(
                gettext("Keyboard Shortcuts"),
                told(AppWindowMessage::Shortcuts),
            ),
            MenuItem::new(about, told(AppWindowMessage::About)),
        ]);
        button
            .popover(Side::Bottom, menu(sections))
            .on_popover_dismissed(told(AppWindowMessage::Menu(false)))
            .into()
    }

    /// The main window, known by `key` among the component's surfaces and
    /// made as `options` say: `root` under the window's buttons and the
    /// dialog shown. `close` is told as it is asked to close, by its
    /// button, Ctrl+W, Ctrl+Q or the compositor.
    pub fn window<M: Clone + 'static>(
        &self,
        key: impl Hash,
        options: WindowOptions,
        root: impl Into<View<M>>,
        told: impl Fn(AppWindowMessage) -> M + 'static,
        close: M,
    ) -> Surface<M> {
        let told: Rc<dyn Fn(AppWindowMessage) -> M> = Rc::new(told);
        let corner = |buttons: &[WindowButton], align: Align| {
            let shown: Vec<View<M>> = self
                .shown_of(buttons)
                .map(|button| self.window_button(button, &close))
                .collect();
            (!shown.is_empty()).then(|| {
                capsule(shown)
                    .align(align, Align::Start)
                    .margin(Sides::all(CORNER_ROOM))
            })
        };
        let dialog = self.shown.map(|shown| {
            let dismissed = told(AppWindowMessage::Dismissed);
            let opening = Rc::clone(&told);
            let dialog = match shown {
                Shown::About => about_dialog(&self.about, dismissed.clone(), move |uri| {
                    opening(AppWindowMessage::Open(uri))
                }),
                Shown::Shortcuts => shortcuts_dialog(&self.all_shortcuts(), dismissed.clone()),
            };
            crate::overlay![shade(Some(dismissed)), dialog]
        });
        let mut root = crate::overlay![
            root.into(),
            ..corner(&self.layout.start, Align::Start),
            ..corner(&self.layout.end, Align::End),
            ..dialog,
        ]
        .shortcut("<Control>w", close.clone())
        .shortcut("<Control>q", close.clone())
        .shortcut("<Control>question", told(AppWindowMessage::Shortcuts));
        // On the whole window, as what had the focus may be outside the
        // dialog.
        if self.shown.is_some() {
            root = root.shortcut("Escape", told(AppWindowMessage::Dismissed));
        }
        let state = Rc::clone(&told);
        window(key, options, root)
            .on_close(close)
            .on_window_state(move |changed| state(AppWindowMessage::State(changed)))
    }

    fn window_button<M: Clone + 'static>(&self, button: WindowButton, close: &M) -> View<M> {
        let (name, called) = match button {
            WindowButton::Minimize => ("window-minimize-symbolic", gettext("Minimize")),
            WindowButton::Maximize if self.state.maximized => {
                ("window-restore-symbolic", gettext("Restore"))
            }
            WindowButton::Maximize => ("window-maximize-symbolic", gettext("Maximize")),
            WindowButton::Close => ("window-close-symbolic", gettext("Close")),
        };
        let shown = icon_button(name, called).flat().pill().key(name);
        match button {
            WindowButton::Minimize => shown.on_press_window(WindowControl::Minimize).into(),
            WindowButton::Maximize => shown.on_press_window(WindowControl::Maximize).into(),
            WindowButton::Close => shown.on_press(close.clone()).into(),
        }
    }

    fn all_shortcuts(&self) -> Vec<ShortcutSection> {
        let general = ShortcutSection {
            title: gettext("General"),
            shortcuts: vec![
                (
                    gettext("Keyboard Shortcuts"),
                    vec!["<Control>question".to_owned()],
                ),
                (gettext("Close Window"), vec!["<Control>w".to_owned()]),
                (gettext("Quit"), vec!["<Control>q".to_owned()]),
            ],
        };
        std::iter::once(general)
            .chain(self.shortcuts.iter().cloned())
            .collect()
    }
}
