//! A sidebar of pages beside the one that is open; on a narrow window the
//! sidebar and the page take turns.

use meridian_toolkit::Widget;
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};

use glib::Variant;
use meridian_i18n::{gettext, gettext_noop};
use meridian_modem::Modem;
use meridian_toolkit::{
    Align, Answer, Axis, ButtonLayout, Component, Context, Display, Keystroke, Keysym, Modifiers,
    Output, Paint, Role, Secret, Sender, Sides, Surface, Timer, View, WindowOptions, WindowState,
    WlSurface, alert, column, empty, header_bar, icon, label, overlay, paint, row, scroll,
    secret_entry, shade, sidebar, sidebar_item, sidebar_title, toast, window, window_buttons,
};

use crate::{
    about, appearance, applet_sources, applets, autostart, behaviour, bluetooth,
    connection_details, control_center, date_time, default_apps, displays, dock, edge_style, fonts,
    keyboard, mobile, mobile_network, mouse, multitasking, network, notifications, panel, power,
    privacy, rows::write, screen_time, search, shortcuts, sound, streaming, themes, users, wifi,
    window_rules,
};

/// A page of settings, made the first time it is shown.
pub trait Page {
    /// Hears every message the window does not take itself, and takes
    /// those that are its own.
    fn update(&mut self, _ui: &Ui, _message: &Message) {}

    fn view(&self, ui: &Ui) -> View<Message>;

    /// What it shows over the window, with the window shaded under it.
    fn dialog(&self, _ui: &Ui) -> Option<View<Message>> {
        None
    }

    /// What is lifted off it and dragged about, where it is on the window.
    fn lifted(&self) -> Option<View<Message>> {
        None
    }

    /// Hears that it is shown, or no longer is.
    fn showing(&mut self, _shown: bool) {}

    /// True while grabbing every keystroke (including Escape and compositor
    /// shortcuts) during shortcut capture.
    fn keeps_keys(&self) -> bool {
        false
    }
}

/// A question over the window and every dialog, asked by a page: its
/// heading and body, lines listed under them as written, a field to type
/// in with its placeholder, and the answers.
pub struct Asked {
    pub heading: String,
    pub body: String,
    pub listing: Option<String>,
    /// A button under what it lists, telling its message and leaving the
    /// question open.
    pub aside: Option<(String, Message)>,
    pub field: Option<String>,
    /// Its field holds a password, shown as dots and wiped as it goes.
    pub secret: bool,
    pub answers: Vec<Reply>,
}

/// An answer to a question, telling what `told` makes of the text typed;
/// one `needing_text` is pressed only once there is some.
pub struct Reply {
    pub label: String,
    pub look: Answer,
    pub told: Rc<dyn Fn(&str) -> Message>,
    pub needing_text: bool,
}

impl Reply {
    pub fn new(label: impl Into<String>, look: Answer, told: Message) -> Self {
        Self {
            label: label.into(),
            look,
            told: Rc::new(move |_| told.clone()),
            needing_text: false,
        }
    }

    /// One pressed only once some text is typed, which it tells.
    pub fn with_text(
        label: impl Into<String>,
        look: Answer,
        told: impl Fn(&str) -> Message + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            look,
            told: Rc::new(told),
            needing_text: true,
        }
    }

    /// One that only closes the question.
    pub fn close(label: impl Into<String>) -> Self {
        Self::new(label, Answer::Plain, Message::Refresh)
    }
}

impl Asked {
    pub fn new(heading: impl Into<String>, body: impl Into<String>, answers: Vec<Reply>) -> Self {
        Self {
            heading: heading.into(),
            body: body.into(),
            listing: None,
            aside: None,
            field: None,
            secret: false,
            answers,
        }
    }

    /// Tells that what `heading` names failed, and why.
    pub fn failure(heading: impl Into<String>, error: impl Into<String>) -> Self {
        Self::new(heading, error, vec![Reply::close(gettext("Close"))])
    }
}

const ASKED_FIELD: &str = "asked";

const DIALOG_HEADER: f32 = 47.0;
const DIALOG_CLEAR: f32 = 20.0;
const DIALOG_CLEAR_FROM: f32 = 680.0;
const DIALOG_CLEAR_GROWTH: f32 = 25.0 / 220.0;

const TOAST_FOR: Duration = Duration::from_secs(5);

type Make = fn(&Sender<Message>) -> Box<dyn Page>;

struct Entry {
    name: &'static str,
    title: &'static str,
    icon: &'static str,
    make: Option<Make>,
}

const fn entry(
    name: &'static str,
    title: &'static str,
    icon: &'static str,
    make: Option<Make>,
) -> Entry {
    Entry {
        name,
        title,
        icon,
        make,
    }
}

const SECTIONS: [(&str, &[Entry]); 5] = [
    (
        gettext_noop("Devices"),
        &[
            entry(
                "displays",
                gettext_noop("Displays"),
                "video-display-symbolic",
                Some(displays::page),
            ),
            entry(
                "wifi",
                gettext_noop("Wi-Fi"),
                "network-wireless-symbolic",
                Some(wifi::page),
            ),
            entry(
                mobile_network::NAME,
                gettext_noop("Mobile Network"),
                "network-cellular-signal-excellent-symbolic",
                Some(mobile_network::page),
            ),
            entry(
                "network",
                gettext_noop("Network"),
                "network-wired-symbolic",
                Some(network::page),
            ),
            entry(
                "bluetooth",
                gettext_noop("Bluetooth"),
                "bluetooth-symbolic",
                Some(bluetooth::page),
            ),
            entry(
                "sound",
                gettext_noop("Sound"),
                "audio-speakers-symbolic",
                Some(sound::page),
            ),
            entry(
                "power",
                gettext_noop("Power"),
                "power-profile-balanced-symbolic",
                Some(power::page),
            ),
            entry(
                "keyboard",
                gettext_noop("Keyboard"),
                "input-keyboard-symbolic",
                Some(keyboard::page),
            ),
            entry(
                "shortcuts",
                gettext_noop("Keyboard Shortcuts"),
                "preferences-desktop-keyboard-shortcuts-symbolic",
                Some(shortcuts::page),
            ),
            entry(
                "mouse",
                gettext_noop("Mouse & Touchpad"),
                "input-mouse-symbolic",
                Some(mouse::page),
            ),
        ],
    ),
    (
        gettext_noop("Look"),
        &[
            entry(
                "appearance",
                gettext_noop("Appearance"),
                "preferences-desktop-appearance-symbolic",
                Some(appearance::page),
            ),
            entry(
                "themes",
                gettext_noop("Themes"),
                "applications-graphics-symbolic",
                Some(themes::page),
            ),
            entry(
                "fonts",
                gettext_noop("Fonts"),
                "preferences-desktop-font-symbolic",
                Some(fonts::page),
            ),
        ],
    ),
    (
        gettext_noop("Desktop"),
        &[
            entry(
                "panel",
                gettext_noop("Panel"),
                "go-top-symbolic",
                Some(panel::page),
            ),
            entry(
                "control-center",
                gettext_noop("Control Center"),
                "view-grid-symbolic",
                Some(control_center::page),
            ),
            entry(
                "dock",
                gettext_noop("Dock"),
                "user-bookmarks-symbolic",
                Some(dock::page),
            ),
            entry(
                mobile::NAME,
                gettext_noop("Mobile"),
                "phone-symbolic",
                Some(mobile::page),
            ),
            entry(
                "notifications",
                gettext_noop("Notifications"),
                "preferences-system-notifications-symbolic",
                Some(notifications::page),
            ),
            entry(
                "behaviour",
                gettext_noop("Behaviour"),
                "preferences-system-symbolic",
                Some(behaviour::page),
            ),
            entry(
                "multitasking",
                gettext_noop("Multitasking"),
                "preferences-desktop-multitasking-symbolic",
                Some(multitasking::page),
            ),
            entry(
                "window-rules",
                gettext_noop("Window Rules"),
                "focus-windows-symbolic",
                Some(window_rules::page),
            ),
        ],
    ),
    (
        gettext_noop("Apps"),
        &[
            entry(
                "search",
                gettext_noop("Search"),
                "system-search-symbolic",
                Some(search::page),
            ),
            entry(
                "default-apps",
                gettext_noop("Default Apps"),
                "application-x-addon-symbolic",
                Some(default_apps::page),
            ),
            entry(
                "autostart",
                gettext_noop("Autostart"),
                "system-run-symbolic",
                Some(autostart::page),
            ),
        ],
    ),
    (
        gettext_noop("System"),
        &[
            entry(
                "streaming",
                gettext_noop("Streaming"),
                "network-transmit-symbolic",
                Some(streaming::page),
            ),
            entry(
                "date-time",
                gettext_noop("Date & Time"),
                "preferences-system-time-symbolic",
                Some(date_time::page),
            ),
            entry(
                "screen-time",
                gettext_noop("Screen Time"),
                "screen-time-symbolic",
                Some(screen_time::page),
            ),
            entry(
                "privacy",
                gettext_noop("Privacy & Security"),
                "preferences-system-privacy-symbolic",
                Some(privacy::page),
            ),
            entry(
                "users",
                gettext_noop("Users"),
                "system-users-symbolic",
                Some(users::page),
            ),
            entry(
                "about",
                gettext_noop("About"),
                "help-about-symbolic",
                Some(about::page),
            ),
        ],
    ),
];

/// Names pages went by before they were merged into others.
const FORMER_NAMES: [(&str, &str); 1] = [("passwords", "privacy")];

const NARROW: f32 = 640.0;
const SIDEBAR_SHARE: f32 = 0.25;
const SIDEBAR_LEAST: f32 = 180.0;
const SIDEBAR_MOST: f32 = 280.0;
const SIDEBAR_SIDES: f32 = 6.0;
const SEARCH_HEIGHT: f32 = 34.0;
const SEARCH_RADIUS: f32 = 9.0;
const SEARCH_SIDES: f32 = 9.0;
const SEARCH_SYMBOL_OPACITY: f32 = 0.55;
const FOUND_HEIGHT: f32 = 34.0;
const FOUND_RADIUS: f32 = 8.0;
const FOUND_INDENT: f32 = 42.0;

fn follow_modems(sender: &Sender<Message>) {
    let sender = sender.clone();
    glib::spawn_future_local(async move {
        let Ok(connection) = gio::bus_get_future(gio::BusType::System).await else {
            return;
        };
        let watch = meridian_modem::Watch::start(&connection, move |modems| {
            sender.send(Message::Modems(modems.into()));
        });
        // Followed for as long as Settings runs.
        std::mem::forget(watch);
    });
}

fn in_order() -> impl Iterator<Item = &'static Entry> {
    SECTIONS.iter().flat_map(|(_, pages)| pages.iter())
}

/// What is shown for a moment over the pages, which only one at a time
/// is: a combo row's menu, by the row's id.
#[derive(Default)]
pub struct Ui {
    open: Option<String>,
    drafts: HashMap<String, String>,
    editing: Option<String>,
    held: Option<&'static str>,
    expanded: HashSet<String>,
    outputs: Rc<[Output]>,
    modems: Rc<[Modem]>,
    height: f32,
    display: Option<Display>,
    motor: bool,
}

impl Ui {
    pub fn is_open(&self, id: &str) -> bool {
        self.open.as_deref() == Some(id)
    }

    pub fn is_expanded(&self, id: &str) -> bool {
        self.expanded.contains(id)
    }

    pub fn is_held(&self, key: &str) -> bool {
        self.held == Some(key)
    }

    /// How tall a dialog's content grows at most, filling the window
    /// but for room around it.
    pub fn dialog_room(&self) -> f32 {
        let clear = DIALOG_CLEAR + (self.height - DIALOG_CLEAR_FROM).max(0.0) * DIALOG_CLEAR_GROWTH;
        (self.height - DIALOG_HEADER - 2.0 * clear).max(DIALOG_HEADER)
    }

    /// The connection images are handed to the compositor on.
    pub fn display(&self) -> Option<&Display> {
        self.display.as_ref()
    }

    /// The displays there are.
    pub fn outputs(&self) -> &[Output] {
        &self.outputs
    }

    /// Whether the device has a vibration motor.
    pub fn motor(&self) -> bool {
        self.motor
    }

    /// The mobile modems `ModemManager` tells of.
    pub fn modems(&self) -> &[Modem] {
        &self.modems
    }

    pub fn draft(&self, id: &str) -> Option<&str> {
        self.drafts.get(id).map(String::as_str)
    }

    /// Whether the text row `id` has the keyboard's focus.
    pub fn editing(&self, id: &str) -> bool {
        self.editing.as_deref() == Some(id)
    }
}

/// Something done, told for a moment along the bottom of the window.
pub struct Toast {
    pub text: String,
    /// The label of its button, and what pressing it tells.
    pub action: Option<(String, Message)>,
    /// Told once it goes without its button pressed.
    pub gone: Option<Message>,
}

#[derive(Clone)]
pub enum Message {
    /// The page of this name, as other apps open it.
    Show(String),
    /// What is typed in the sidebar's search field.
    Search(String),
    /// The page of this name at the row of this key, as the search found it.
    Found(&'static str, &'static str),
    /// Back from the page to the sidebar, on a narrow window.
    Back,
    Close,
    /// Its window made, which choosers go over.
    Made(WlSurface),
    State(WindowState),
    Sized(f32, f32),
    /// Something a page shows changed.
    Refresh,
    Write(gio::Settings, &'static str, Variant),
    /// Several keys written as one choice.
    Writes(Vec<(gio::Settings, &'static str, Variant)>),
    /// A slider moved, still held or let go.
    Slide(gio::Settings, &'static str, Variant, bool),
    Open(String),
    Dismiss,
    Draft(String, String),
    /// A text row took the keyboard's focus, or lost it.
    Editing(String, bool),
    /// What is typed in a question's field that holds a password.
    AskedSecret(Secret),
    /// Escape, pressed with nothing else taking it: a dialog closes.
    Escape,
    /// A key struck while the page shown keeps every key.
    Struck(Keystroke),
    /// The compositor took back the shortcuts the page shown kept, with
    /// these modifiers held.
    ShortcutsTakenBack(Modifiers),
    /// Something done told for a moment, the same with a button, its
    /// going, and its button pressed, by its count.
    Toast(String),
    ToastWith(Rc<Toast>),
    ToastGone(u64),
    ToastAction(u64),
    /// What was typed in a field is read, or dropped.
    Undraft(String),
    /// An expander row opened or closed.
    Expand(String, bool),
    /// Each of these, in turn.
    Both(Rc<[Message]>),
    Ask(Rc<Asked>),
    /// Opens a chooser of files or of a folder, which tells what it chose.
    Choose(Rc<dyn Fn()>),
    Outputs(Rc<[Output]>),
    Motor(bool),
    Modems(Rc<[Modem]>),
    Buttons(ButtonLayout),
    Applets(applets::Owner, applets::Message),
    Sources(applet_sources::Message),
    Panel(edge_style::Message),
    Dock(edge_style::Message),
    ControlCenter(control_center::Message),
    WindowRules(window_rules::Message),
    Themes(themes::Message),
    Appearance(appearance::Message),
    Keyboard(keyboard::Message),
    Shortcuts(shortcuts::Message),
    Sound(sound::Message),
    Network(network::Message),
    Wifi(wifi::Message),
    MobileNetwork(mobile_network::Message),
    Mobile(mobile::Message),
    Displays(displays::Message),
    Bluetooth(bluetooth::Message),
    /// To the details of a saved connection shown.
    Details(connection_details::Message),
    /// The question's answer of this place.
    Answer(usize),
    Power(power::Message),
    Behaviour(behaviour::Message),
    Fonts(fonts::Message),
    DefaultApps(default_apps::Message),
    DateTime(date_time::Message),
    ScreenTime(screen_time::Message),
    Privacy(privacy::Message),
    Users(users::Message),
    Autostart(autostart::Message),
    Streaming(streaming::Message),
    About(about::Message),
}

pub struct Settings {
    sender: Sender<Message>,
    closed: bool,
    pages: Vec<Option<Box<dyn Page>>>,
    shown: usize,
    page_shown: bool,
    ui: Ui,
    asked: Option<Rc<Asked>>,
    asked_secret: Secret,
    toast: Option<(u64, Rc<Toast>)>,
    toasts: u64,
    toast_timer: Option<Timer>,
    buttons: ButtonLayout,
    state: WindowState,
    width: f32,
    search: String,
    found: Option<(&'static str, &'static str)>,
    found_count: u64,
}

impl Settings {
    /// Takes away toast `count` if it shows, telling what its button does
    /// when it was `pressed`, and otherwise what it tells once gone.
    fn end_toast(&mut self, count: u64, pressed: bool) {
        let Some((_, ended)) = self.toast.take_if(|(shown, _)| *shown == count) else {
            return;
        };
        self.toast_timer = None;
        let told = if pressed {
            ended.action.as_ref().map(|(_, told)| told)
        } else {
            ended.gone.as_ref()
        };
        if let Some(told) = told {
            self.update(told.clone());
        }
    }

    pub fn new(sender: Sender<Message>, display: Display) -> Self {
        let mut settings = Self {
            pages: in_order().map(|_| None).collect(),
            sender,
            closed: false,
            shown: 0,
            page_shown: false,
            ui: Ui {
                display: Some(display),
                ..Ui::default()
            },
            asked: None,
            asked_secret: Secret::default(),
            toast: None,
            toasts: 0,
            toast_timer: None,
            buttons: ButtonLayout::of_session(),
            state: WindowState::default(),
            width: 0.0,
            search: String::new(),
            found: None,
            found_count: 0,
        };
        settings.show(0);
        follow_modems(&settings.sender);
        let sender = settings.sender.clone();
        ButtonLayout::follow(move |buttons| sender.send(Message::Buttons(buttons)));
        settings
    }

    fn lists(&self, entry: &Entry, place: usize) -> bool {
        let wanted = match entry.name {
            mobile_network::NAME => !self.ui.modems.is_empty(),
            mobile::NAME => self.ui.outputs.iter().any(|output| output.mobile),
            _ => true,
        };
        wanted || place == self.shown
    }

    fn show(&mut self, at: usize) {
        if let Some(page) = self.pages[self.shown].as_mut()
            && self.shown != at
        {
            page.showing(false);
        }
        self.shown = at;
        self.ui.open = None;
        if self.pages[at].is_none()
            && let Some(make) = in_order().nth(at).and_then(|entry| entry.make)
        {
            self.pages[at] = Some(make(&self.sender));
        }
        if let Some(page) = self.pages[at].as_mut() {
            page.showing(true);
        }
    }

    fn narrow(&self) -> bool {
        self.width > 0.0 && self.width < NARROW
    }

    fn sidebar(&self, width: f32) -> View<Message> {
        let list = if self.search.trim().is_empty() {
            self.pages_list().key("pages")
        } else {
            self.found_list().key("found")
        };
        let start = (!self.buttons.start.is_empty())
            .then(|| window_buttons(&self.buttons.start, self.state, &Message::Close));
        let end = (self.narrow() && !self.buttons.end.is_empty())
            .then(|| window_buttons(&self.buttons.end, self.state, &Message::Close));
        column![
            header_bar(gettext("Settings"), start, end).key("header"),
            self.search_field().key("search"),
            list.expand(true, true),
        ]
        .least(width, 0.0)
        .expand(false, true)
        .fill(paint::SIDEBAR)
        .foreground(paint::ON_SIDEBAR)
        .into()
    }

    fn search_field(&self) -> View<Message> {
        let field = overlay![
            row![
                icon("system-search-symbolic", 16.0)
                    .opacity(SEARCH_SYMBOL_OPACITY)
                    .align(Align::Center, Align::Center),
                meridian_toolkit::entry(&self.search)
                    .placeholder(gettext("Search Settings"))
                    .role(Role::SearchInput)
                    .on_input(Message::Search)
                    .expand(true, false)
                    .align(Align::Fill, Align::Center)
                    .key("field"),
            ]
            .spacing(6.0)
            .margin(Sides {
                top: 0.0,
                right: SEARCH_SIDES,
                bottom: 0.0,
                left: SEARCH_SIDES,
            })
        ]
        .least(0.0, SEARCH_HEIGHT)
        .radius(SEARCH_RADIUS)
        .fill(Paint::Current(0.1))
        .focus_within();
        overlay![field].margin(Sides {
            top: 0.0,
            right: SIDEBAR_SIDES,
            bottom: SIDEBAR_SIDES,
            left: SIDEBAR_SIDES,
        })
    }

    fn pages_list(&self) -> View<Message> {
        let mut at = 0;
        let sections = SECTIONS.iter().map(|(title, entries)| {
            let items = entries
                .iter()
                .filter_map(|entry| {
                    let place = at;
                    at += 1;
                    self.lists(entry, place).then(|| {
                        sidebar_item(
                            entry.icon,
                            gettext(entry.title),
                            place == self.shown && !self.narrow(),
                            Message::Show(entry.name.to_owned()),
                        )
                        .key(entry.name)
                    })
                })
                .collect();
            (sidebar_title(gettext(*title)).key(*title), items)
        });
        sidebar(sections.collect::<Vec<_>>())
    }

    fn found_list(&self) -> View<Message> {
        let text = self.search.trim().to_lowercase();
        let mut items = Vec::new();
        for (place, entry) in in_order().enumerate() {
            if !self.lists(entry, place) {
                continue;
            }
            let indexed = meridian_pages::page(entry.name);
            let found = indexed.map_or_else(
                || gettext(entry.title).to_lowercase().contains(&text),
                |page| page.matches(&text),
            );
            if !found {
                continue;
            }
            items.push(
                sidebar_item(
                    entry.icon,
                    gettext(entry.title),
                    false,
                    Message::Show(entry.name.to_owned()),
                )
                .key(entry.name),
            );
            let rows = indexed.into_iter().flat_map(|page| page.rows_found(&text));
            items.extend(rows.map(|row| found_row(entry.name, row)));
        }
        if items.is_empty() {
            items.push(
                label(gettext("No Results"))
                    .opacity(SEARCH_SYMBOL_OPACITY)
                    .align(Align::Center, Align::Start)
                    .margin(Sides {
                        top: SIDEBAR_SIDES * 2.0,
                        ..Sides::default()
                    })
                    .key("none")
                    .into(),
            );
        }
        sidebar([(empty(), items)])
    }

    fn page(&self) -> View<Message> {
        let entry = in_order().nth(self.shown).expect("a page shown");
        let back = self.narrow().then(|| {
            overlay![icon("go-previous-symbolic", 16.0).align(Align::Center, Align::Center)]
                .least(34.0, 34.0)
                .radius(8.0)
                .hovered_fill(meridian_toolkit::Paint::Current(0.07))
                .pressed_fill(meridian_toolkit::Paint::Current(0.16))
                .on_press(Message::Back)
                .key("back")
        });
        let start = if self.narrow() && !self.buttons.start.is_empty() {
            Some(window_buttons(
                &self.buttons.start,
                self.state,
                &Message::Close,
            ))
        } else {
            None
        };
        let end = (!self.buttons.end.is_empty())
            .then(|| window_buttons(&self.buttons.end, self.state, &Message::Close));
        let content = match &self.pages[self.shown] {
            Some(page) => page.view(&self.ui),
            None => empty(),
        };
        let content = match self.found {
            Some((name, key)) if name == entry.name => content.reveals(key, self.found_count),
            _ => content,
        };
        column![
            header_bar(gettext(entry.title), start.into_iter().chain(back), end).key("header"),
            content.expand(true, true).key(entry.name),
        ]
        .expand(true, true)
        .fill(paint::WINDOW)
        .foreground(paint::ON_WINDOW)
        .into()
    }
}

impl Settings {
    fn question(&self, asked: &Asked) -> View<Message> {
        let text = self.ui.draft(ASKED_FIELD).unwrap_or_default();
        let mut extra: Vec<View<_>> = Vec::new();
        if let Some(listing) = &asked.listing {
            extra.push(
                scroll(
                    Axis::Down,
                    label(listing.clone())
                        .font("Monospace 9")
                        .wrap()
                        .align(Align::Start, Align::Start),
                )
                .grows_to(LISTING_HEIGHT)
                .key("listing")
                .into(),
            );
        }
        if let Some((text, told)) = &asked.aside {
            extra.push(
                applets::flat_button(None, Some(text.clone()), text, told.clone())
                    .align(Align::Center, Align::Start)
                    .key("aside"),
            );
        }
        if let Some(placeholder) = &asked.field {
            let submitted = asked.answers.len().checked_sub(1).map(Message::Answer);
            let field = if asked.secret {
                secret_entry(&self.asked_secret).on_secret_input(Message::AskedSecret)
            } else {
                meridian_toolkit::entry(text)
                    .on_input(|text| Message::Draft(ASKED_FIELD.to_owned(), text))
            };
            let field = field
                .placeholder(placeholder.clone())
                .take_focus(ASKED_FIELD)
                .align(Align::Fill, Align::Center)
                .margin(Sides {
                    left: 9.0,
                    right: 9.0,
                    ..Sides::default()
                });
            let field = match submitted {
                Some(submitted) => field.on_submit(submitted),
                None => field,
            };
            extra.push(
                overlay![field]
                    .least(0.0, 34.0)
                    .radius(9.0)
                    .fill(meridian_toolkit::Paint::Current(0.1))
                    .focus_within()
                    .key("field"),
            );
        }
        let extra = (!extra.is_empty()).then(|| column(extra).spacing(12.0).into());
        let answers = asked
            .answers
            .iter()
            .enumerate()
            .map(|(at, reply)| (reply.label.clone(), reply.look, Message::Answer(at)))
            .collect();
        alert(asked.heading.clone(), asked.body.clone(), extra, answers)
    }
}

/// How tall what a question lists is at most before it scrolls.
const LISTING_HEIGHT: f32 = 240.0;

fn found_row(page: &'static str, found: &meridian_pages::Row) -> View<Message> {
    let title = gettext(found.title);
    overlay![
        label(title.clone())
            .ellipsize()
            .align(Align::Start, Align::Center)
            .margin(Sides {
                top: 0.0,
                right: SEARCH_SIDES,
                bottom: 0.0,
                left: FOUND_INDENT,
            })
    ]
    .least(0.0, FOUND_HEIGHT)
    .radius(FOUND_RADIUS)
    .hovered_fill(paint::LIST_ROW_HOVER)
    .pressed_fill(paint::LIST_ROW_PRESSED)
    .on_press(Message::Found(page, found.key))
    .role(Role::Tab)
    .accessible_name(title)
    .key((page, found.key))
}

impl Component for Settings {
    type Message = Message;

    #[expect(clippy::too_many_lines, reason = "a case for each message")]
    fn update(&mut self, message: Message) {
        match message {
            Message::Show(name) => {
                let name = FORMER_NAMES
                    .iter()
                    .find_map(|&(former, now)| (former == name).then_some(now))
                    .unwrap_or(&name);
                if let Some(at) = in_order().position(|entry| entry.name == name) {
                    self.show(at);
                    self.page_shown = true;
                    self.found = None;
                } else {
                    tracing::warn!("no page {name}");
                }
            }
            Message::Search(text) => self.search = text,
            Message::Found(name, key) => {
                self.update(Message::Show(name.to_owned()));
                self.found = Some((name, key));
                self.found_count += 1;
            }
            Message::Back => self.page_shown = false,
            Message::Close => {
                if let Some(page) = self.pages[self.shown].as_mut() {
                    page.showing(false);
                }
                self.closed = true;
            }
            Message::Made(surface) => {
                if let Some(display) = self.ui.display.clone() {
                    meridian_toolkit::files::over(move || display.export(&surface));
                }
            }
            Message::State(state) => self.state = state,
            Message::Sized(width, height) => {
                self.width = width;
                self.ui.height = height;
            }
            Message::Write(settings, key, value) => {
                self.ui.open = None;
                self.ui.drafts.remove(key);
                write(&settings, key, &value);
            }
            Message::Writes(writes) => {
                self.ui.open = None;
                for (settings, key, value) in writes {
                    write(&settings, key, &value);
                }
            }
            Message::Slide(settings, key, value, held) => {
                self.ui.held = held.then_some(key);
                write(&settings, key, &value);
            }
            Message::Expand(id, open) => {
                if open {
                    self.ui.expanded.insert(id);
                } else {
                    self.ui.expanded.remove(&id);
                }
            }
            Message::Both(messages) => {
                for message in messages.iter() {
                    self.update(message.clone());
                }
            }
            Message::Draft(id, text) => {
                self.ui.drafts.insert(id, text);
            }
            Message::Editing(id, true) => self.ui.editing = Some(id),
            Message::Editing(id, false) => {
                if self.ui.editing == Some(id) {
                    self.ui.editing = None;
                }
            }
            Message::Toast(text) => self.update(Message::ToastWith(Rc::new(Toast {
                text,
                action: None,
                gone: None,
            }))),
            Message::ToastWith(toast) => {
                if let Some((replaced, _)) = self.toast {
                    self.end_toast(replaced, false);
                }
                self.toasts += 1;
                self.toast = Some((self.toasts, toast));
                self.toast_timer = Some(
                    self.sender
                        .after(TOAST_FOR, Message::ToastGone(self.toasts)),
                );
            }
            Message::ToastGone(count) => self.end_toast(count, false),
            Message::ToastAction(count) => self.end_toast(count, true),
            Message::Undraft(id) => {
                self.ui.drafts.remove(&id);
            }
            Message::Choose(choose) => choose(),
            Message::Outputs(outputs) => self.ui.outputs = outputs,
            Message::Motor(motor) => self.ui.motor = motor,
            Message::Buttons(buttons) => self.buttons = buttons,
            Message::Modems(modems) => {
                self.ui.modems = Rc::clone(&modems);
                let message = Message::Modems(modems);
                for page in self.pages.iter_mut().flatten() {
                    page.update(&self.ui, &message);
                }
            }
            Message::Ask(asked) => {
                self.ui.drafts.remove(ASKED_FIELD);
                self.asked_secret = Secret::default();
                self.asked = Some(asked);
            }
            Message::AskedSecret(text) => self.asked_secret = text,
            Message::Answer(at) => {
                let Some(asked) = self.asked.take() else {
                    return;
                };
                let typed = self.ui.drafts.remove(ASKED_FIELD).unwrap_or_default();
                let secret = std::mem::take(&mut self.asked_secret);
                // A password is taken as typed, spaces and all.
                let text = if asked.secret {
                    secret.as_str()
                } else {
                    typed.trim()
                };
                if let Some(reply) = asked.answers.get(at)
                    && !(reply.needing_text && text.trim().is_empty())
                {
                    self.update((reply.told)(text));
                } else {
                    self.asked_secret = secret;
                    self.asked = Some(asked);
                }
            }
            Message::Escape if self.asked.is_some() => {
                self.asked = None;
                self.asked_secret = Secret::default();
            }
            Message::Open(id) => self.ui.open = Some(id),
            Message::Dismiss => self.ui.open = None,
            message => {
                for page in self.pages.iter_mut().flatten() {
                    page.update(&self.ui, &message);
                }
            }
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Message>> {
        if self.closed {
            return Vec::new();
        }
        let width = self.width;
        let content = if self.narrow() {
            if self.page_shown {
                self.page()
            } else {
                self.sidebar(width).expand(true, true)
            }
        } else {
            let sidebar = (width * SIDEBAR_SHARE).clamp(SIDEBAR_LEAST, SIDEBAR_MOST);
            row![
                self.sidebar(sidebar - 1.0).key("sidebar"),
                empty().least(1.0, 0.0).fill(paint::SIDEBAR_RIM).key("line"),
                self.page().key("page"),
            ]
            .into()
        };
        let mut layers = vec![content.key("content")];
        if let Some(lifted) = self.pages[self.shown]
            .as_ref()
            .and_then(|page| page.lifted())
        {
            layers.push(lifted);
        }
        if let Some(dialog) = self.pages[self.shown]
            .as_ref()
            .and_then(|page| page.dialog(&self.ui))
        {
            layers.push(shade(None).key("shade"));
            layers.push(dialog.key("dialog"));
        }
        if let Some(asked) = &self.asked {
            layers.push(shade(None).key("asked shade"));
            layers.push(self.question(asked).key("asked"));
        }
        if let Some((count, shown)) = &self.toast {
            let action = (shown.action.as_ref())
                .map(|(label, _)| (label.clone(), Message::ToastAction(*count)));
            layers.push(
                toast(shown.text.clone(), action, Message::ToastGone(*count))
                    .key(("toast", *count)),
            );
        }
        let keeps_keys = self.pages[self.shown]
            .as_ref()
            .is_some_and(|page| page.keeps_keys());
        let root = overlay(layers)
            .on_sized(Message::Sized)
            .on_key(move |keystroke| {
                if keeps_keys {
                    Some(Message::Struck(keystroke.clone()))
                } else {
                    (keystroke.pressed && keystroke.keysym == Keysym::Escape)
                        .then_some(Message::Escape)
                }
            });
        let options = WindowOptions {
            title: gettext("Settings"),
            app_id: "org.meridian.Settings".to_owned(),
            size: (960, 680),
            least: (360, 294),
            parent: None,
            modal: false,
            corners: 0,
        };
        let window = window("settings", options, root)
            .on_close(Message::Close)
            .on_made(Message::Made)
            .on_window_state(Message::State);
        vec![if keeps_keys {
            window.keeps_shortcuts(Message::ShortcutsTakenBack)
        } else {
            window
        }]
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use super::in_order;

    fn sources(folder: &Path, text: &mut String) {
        for entry in fs::read_dir(folder).expect("the sources can be listed") {
            let path = entry.expect("a source").path();
            if path.is_dir() {
                sources(&path, text);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                text.push_str(&fs::read_to_string(&path).expect("a source can be read"));
            }
        }
    }

    #[test]
    fn the_search_knows_every_page_and_the_rows_on_it_are_there() {
        let mut text = String::new();
        sources(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut text,
        );
        for entry in in_order() {
            let page = meridian_pages::page(entry.name)
                .unwrap_or_else(|| panic!("{} is not searched", entry.name));
            assert_eq!(page.title, entry.title, "{}", entry.name);
            for row in page.rows {
                for word in [row.title, row.key] {
                    assert!(
                        text.contains(&format!("\"{word}\"")),
                        "{} has no {word}",
                        entry.name
                    );
                }
            }
        }
    }
}
