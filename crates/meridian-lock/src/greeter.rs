//! The login screen: the lock screen's look on every monitor, run by mdm
//! in a compositor of its own. Whoever is picked logs in through mdm, which
//! asks for what PAM wants, and once in, their session starts in the
//! desktop picked. The login screen stays on its terminal through the
//! session, for the next login once it is in front again.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use adw::prelude::*;
use gio::DBusSignalFlags;
use gtk4_session_lock::Instance;
use meridian_dm::protocol::{self, Reply, Request, Session, User};

use crate::look::{self, Feedback, column, label};

const DM: &str = "the display manager";
const DEFAULT_SESSION: &str = "meridian";
const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";
const LOGIND_SESSION: &str = "org.freedesktop.login1.Session";

/// Runs the login screen until a session starts from it; failure when mdm
/// cannot be reached or the compositor refuses the lock.
pub fn run() -> glib::ExitCode {
    let application = adw::Application::builder()
        .application_id("org.meridian.Greeter")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let greeter: Rc<RefCell<Option<Rc<Greeter>>>> = Rc::default();
    let started = Rc::clone(&greeter);
    application.connect_activate(move |application| {
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
        add_slate_accent();
        match Greeter::start(application) {
            Ok(greeter) => {
                started.replace(Some(greeter));
            }
            Err(error) => eprintln!("meridian-lock: {error}"),
        }
    });
    let status = application.run_with_args::<&str>(&[]);
    match greeter.take() {
        Some(greeter) if !greeter.failed.get() => status,
        _ => glib::ExitCode::FAILURE,
    }
}

fn add_slate_accent() {
    let style = gtk::CssProvider::new();
    style.load_from_string(include_str!("greeter.css"));
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &style,
            gtk::STYLE_PROVIDER_PRIORITY_USER,
        );
    }
}

struct Greeter {
    application: adw::Application,
    _hold: gio::ApplicationHoldGuard,
    instance: Instance,
    output: gio::OutputStream,
    interface: Option<gio::Settings>,
    answer: gtk::PasswordEntryBuffer,
    users: RefCell<Vec<User>>,
    user: Cell<usize>,
    sessions: RefCell<Vec<Session>>,
    session: Cell<usize>,
    asked: Cell<bool>,
    hint: RefCell<String>,
    monitors: RefCell<Vec<Monitor>>,
    clock: RefCell<Option<glib::SourceId>>,
    started: Cell<bool>,
    /// Its terminal is in front. A login goes on only while it is, so that
    /// none waits in the background on a password or a finger meant for
    /// the session in front.
    shown: Cell<bool>,
    talking: Cell<bool>,
    front: RefCell<Option<gio::SignalSubscription>>,
    failed: Cell<bool>,
}

struct Monitor {
    window: gtk::Window,
    clock: gtk::Label,
    date: gtk::Label,
    login: gtk::Stack,
    avatar: adw::Avatar,
    name: gtk::Label,
    others: gtk::Button,
    people: gtk::Box,
    entry: gtk::PasswordEntry,
    feedback: Feedback,
    desktops: gtk::Box,
    desktop: gtk::ToggleButton,
    power: gtk::ToggleButton,
    curtain: gtk::Box,
}

#[derive(Debug, thiserror::Error)]
enum StartError {
    #[error("{} is not set", protocol::SOCKET_VARIABLE)]
    NoSocket,
    #[error("cannot reach {DM} at {path}: {source}")]
    Unreachable {
        path: String,
        #[source]
        source: glib::Error,
    },
}

impl Greeter {
    fn start(application: &adw::Application) -> Result<Rc<Self>, StartError> {
        let path = std::env::var(protocol::SOCKET_VARIABLE).map_err(|_| StartError::NoSocket)?;
        let connection = SocketClientExt::connect(
            &gio::SocketClient::new(),
            &gio::UnixSocketAddress::new(std::path::Path::new(&path)),
            gio::Cancellable::NONE,
        )
        .map_err(|source| StartError::Unreachable { path, source })?;
        let input = gio::DataInputStream::new(&connection.input_stream());
        look::add_style();
        let greeter = Rc::new(Self {
            application: application.clone(),
            _hold: application.hold(),
            instance: Instance::new(),
            output: connection.output_stream(),
            interface: settings_if_installed("org.gnome.desktop.interface"),
            answer: gtk::PasswordEntryBuffer::new(),
            users: RefCell::default(),
            user: Cell::new(0),
            sessions: RefCell::default(),
            session: Cell::new(0),
            asked: Cell::new(false),
            hint: RefCell::default(),
            monitors: RefCell::default(),
            clock: RefCell::default(),
            started: Cell::new(false),
            shown: Cell::new(true),
            talking: Cell::new(false),
            front: RefCell::default(),
            failed: Cell::new(false),
        });
        greeter.follow_lock();
        greeter.follow_front();
        greeter.listen(input, connection);
        greeter.send(&Request::Users);
        greeter.send(&Request::Sessions);
        let weak = Rc::downgrade(&greeter);
        let clock = glib::timeout_add_seconds_local(1, move || {
            weak.upgrade().map_or(glib::ControlFlow::Break, |greeter| {
                greeter.tick();
                glib::ControlFlow::Continue
            })
        });
        greeter.clock.replace(Some(clock));
        greeter.instance.lock();
        Ok(greeter)
    }

    fn follow_lock(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.instance.connect_monitor(move |_, monitor| {
            if let Some(greeter) = weak.upgrade() {
                greeter.add_monitor(monitor);
            }
        });
        let weak = Rc::downgrade(self);
        self.instance.connect_failed(move |_| {
            if let Some(greeter) = weak.upgrade() {
                eprintln!("meridian-lock: the compositor refused the login screen");
                greeter.failed.set(true);
                greeter.end();
            }
        });
        let weak = Rc::downgrade(self);
        self.instance.connect_unlocked(move |_| {
            if let Some(greeter) = weak.upgrade() {
                greeter.end();
            }
        });
    }

    fn follow_front(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let bus = match gio::bus_get_future(gio::BusType::System).await {
                Ok(bus) => bus,
                Err(error) => {
                    eprintln!(
                        "meridian-lock: no system bus to hear if the login screen is in front on: {error}"
                    );
                    return;
                }
            };
            // "auto" is the caller's own session.
            let path = match bus
                .call_future(
                    Some(LOGIND),
                    LOGIND_PATH,
                    LOGIND_MANAGER,
                    "GetSession",
                    Some(&("auto",).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    -1,
                )
                .await
            {
                Ok(reply) => reply.child_value(0).str().map(str::to_owned),
                Err(error) => {
                    eprintln!("meridian-lock: logind has no session for the login screen: {error}");
                    return;
                }
            };
            let (Some(greeter), Some(path)) = (weak.upgrade(), path) else {
                return;
            };
            let weak = Rc::downgrade(&greeter);
            let subscription = bus.subscribe_to_signal(
                Some(LOGIND),
                Some("org.freedesktop.DBus.Properties"),
                Some("PropertiesChanged"),
                Some(&path),
                Some(LOGIND_SESSION),
                DBusSignalFlags::NONE,
                move |signal| {
                    let active = signal
                        .parameters
                        .get::<(String, HashMap<String, glib::Variant>, Vec<String>)>()
                        .and_then(|(_, changed, _)| changed.get("Active")?.get::<bool>());
                    if let (Some(greeter), Some(active)) = (weak.upgrade(), active) {
                        greeter.set_shown(active);
                    }
                },
            );
            greeter.front.replace(Some(subscription));
        });
    }

    fn set_shown(self: &Rc<Self>, shown: bool) {
        if self.shown.replace(shown) == shown {
            return;
        }
        if shown {
            self.draw_curtain(false);
            self.forget_status();
            // Who can log in, and into what, may have changed meanwhile.
            self.send(&Request::Users);
            self.send(&Request::Sessions);
        } else {
            if self.talking.replace(false) {
                self.send(&Request::Cancel);
            }
            self.asked.set(false);
            self.answer.delete_text(0, None);
            self.set_waiting(true);
        }
    }

    fn draw_curtain(&self, drawn: bool) {
        for monitor in self.monitors.borrow().iter() {
            if drawn {
                monitor.curtain.add_css_class("drawn");
            } else {
                monitor.curtain.remove_css_class("drawn");
            }
        }
    }

    fn end(&self) {
        if let Some(clock) = self.clock.take() {
            clock.remove();
        }
        self.monitors.take();
        self.application.quit();
    }

    fn listen(self: &Rc<Self>, input: gio::DataInputStream, connection: gio::SocketConnection) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            // Kept open for as long as mdm is heard.
            let _connection = connection;
            loop {
                let line = input.read_line_utf8_future(glib::Priority::DEFAULT).await;
                let Some(greeter) = weak.upgrade() else {
                    return;
                };
                let Ok(Some(line)) = line else {
                    if !greeter.started.get() {
                        eprintln!("meridian-lock: {DM} is gone");
                        greeter.failed.set(true);
                    }
                    greeter.instance.unlock();
                    return;
                };
                match serde_json::from_str::<Reply>(&line) {
                    Ok(reply) => greeter.hear(reply),
                    Err(error) => eprintln!("meridian-lock: {DM} said {line}: {error}"),
                }
            }
        });
    }

    fn send(&self, request: &Request) {
        let mut line = Vec::new();
        if let Err(error) = protocol::send(&mut line, request)
            .map_err(|error| error.to_string())
            .and_then(|()| {
                self.output
                    .write_all(&line, gio::Cancellable::NONE)
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            })
        {
            eprintln!("meridian-lock: cannot reach {DM}: {error}");
        }
        zeroize::Zeroize::zeroize(&mut line);
    }

    fn hear(self: &Rc<Self>, reply: Reply) {
        match reply {
            Reply::Users { users } => {
                self.users.replace(users);
                self.user.set(0);
                self.show_users();
                self.log_in();
            }
            Reply::Sessions { sessions } => {
                let chosen = sessions
                    .iter()
                    .position(|session| session.id == DEFAULT_SESSION)
                    .unwrap_or(0);
                self.sessions.replace(sessions);
                self.session.set(chosen);
                self.show_sessions();
            }
            Reply::Prompt { text, secret } => self.ask(&text, secret),
            Reply::Message { text, error } => {
                if error {
                    self.show_status(&text);
                } else {
                    self.show_hint(&text);
                }
            }
            Reply::Authenticated => {
                let session = self
                    .sessions
                    .borrow()
                    .get(self.session.get())
                    .map_or_else(|| DEFAULT_SESSION.to_owned(), |session| session.id.clone());
                self.send(&Request::Start { session });
            }
            Reply::Refused { text } => {
                self.turned_down(&text);
                for monitor in self.monitors.borrow().iter() {
                    look::refuse(&monitor.entry, true);
                }
            }
            Reply::Failed { text } => self.turned_down(&text),
            Reply::Started => {
                self.started.set(true);
                self.talking.set(false);
                self.set_waiting(true);
                self.draw_curtain(true);
            }
        }
    }

    fn log_in(&self) {
        if !self.shown.get() {
            return;
        }
        let Some(user) = self
            .users
            .borrow()
            .get(self.user.get())
            .map(|user| user.name.clone())
        else {
            self.show_status("No one can log in");
            return;
        };
        self.asked.set(false);
        self.talking.set(true);
        self.set_waiting(true);
        self.send(&Request::LogIn { user });
    }

    fn ask(&self, text: &str, secret: bool) {
        self.asked.set(true);
        let placeholder = text.trim().trim_end_matches(':');
        for monitor in self.monitors.borrow().iter() {
            monitor.entry.set_property("placeholder-text", placeholder);
            if let Some(text) = monitor.entry.delegate().and_downcast::<gtk::Text>() {
                text.set_visibility(!secret);
            }
            monitor.entry.set_show_peek_icon(secret);
        }
        self.set_waiting(false);
    }

    fn answer(&self) {
        if !self.asked.get() {
            return;
        }
        self.asked.set(false);
        let mut request = Request::Answer {
            text: self.answer.text().into(),
        };
        self.answer.delete_text(0, None);
        self.forget_status();
        self.set_waiting(true);
        self.send(&request);
        if let Request::Answer { text } = &mut request {
            zeroize::Zeroize::zeroize(text);
        }
    }

    fn pick_user(self: &Rc<Self>, index: usize) {
        if index == self.user.get() {
            for monitor in self.monitors.borrow().iter() {
                monitor.login.set_visible_child_name("you");
                monitor.entry.grab_focus();
            }
            return;
        }
        self.user.set(index);
        self.answer.delete_text(0, None);
        self.forget_status();
        self.show_hint("");
        self.show_users();
        self.log_in();
    }

    fn add_monitor(self: &Rc<Self>, gdk_monitor: &gtk::gdk::Monitor) {
        let window = gtk::Window::new();
        window.add_css_class("lock-screen");
        let top = column("lock-top");
        let clock = label("", "lock-clock");
        let date = label("", "lock-date");
        top.append(&clock);
        top.append(&date);

        let you = column("lock-you");
        let avatar = adw::Avatar::new(72, None, true);
        you.append(&avatar);
        let name = label("", "title-3");
        // The name picks another person, when there is anyone else.
        let others = gtk::Button::builder()
            .child(&name)
            .css_classes(["flat"])
            .halign(gtk::Align::Center)
            .build();
        others.set_margin_bottom(4);
        you.append(&others);
        let entry = look::password_entry(&self.answer);
        you.append(&entry);
        let feedback = Feedback::new(&self.hint.borrow());
        you.append(&feedback.stack);
        let people = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::End)
            .halign(gtk::Align::Center)
            .width_request(280)
            .css_classes(["lock-menu"])
            .build();
        let login = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .vhomogeneous(false)
            .valign(gtk::Align::End)
            .css_classes(["lock-bottom"])
            .build();
        login.add_named(&you, Some("you"));
        login.add_named(&people, Some("people"));

        let Corner {
            widget: corner,
            desktops,
            desktop,
            power,
        } = Corner::new(&entry);

        let content = gtk::CenterBox::builder()
            .orientation(gtk::Orientation::Vertical)
            .start_widget(&top)
            .end_widget(&login)
            .build();
        let layers = gtk::Overlay::new();
        layers.set_child(Some(&content));
        layers.add_overlay(&corner);
        let curtain = gtk::Box::builder()
            .css_classes(["lock-curtain"])
            .can_target(false)
            .build();
        if self.started.get() && !self.shown.get() {
            curtain.add_css_class("drawn");
        }
        layers.add_overlay(&curtain);
        window.set_child(Some(&layers));

        let weak = Rc::downgrade(self);
        entry.connect_activate(move |_| {
            if let Some(greeter) = weak.upgrade() {
                greeter.answer();
            }
        });
        let shown = login.clone();
        others.connect_clicked(move |_| shown.set_visible_child_name("people"));
        window.add_controller(self.escape());
        let weak = Rc::downgrade(self);
        window.connect_destroy(move |window| {
            if let Some(greeter) = weak.upgrade() {
                greeter
                    .monitors
                    .borrow_mut()
                    .retain(|monitor| monitor.window != *window);
            }
        });
        self.monitors.borrow_mut().push(Monitor {
            window: window.clone(),
            clock,
            date,
            login,
            avatar,
            name,
            others,
            people,
            entry,
            feedback,
            desktops,
            desktop,
            power,
            curtain,
        });
        self.show_users();
        self.show_sessions();
        self.set_waiting(!self.asked.get());
        self.tick();
        self.instance.assign_window_to_monitor(&window, gdk_monitor);
    }

    fn escape(self: &Rc<Self>) -> gtk::EventControllerKey {
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |controller, key, _, _| {
            let Some(greeter) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if key != gtk::gdk::Key::Escape {
                return glib::Propagation::Proceed;
            }
            if let Some(window) = controller.widget() {
                greeter.back(&window);
            }
            glib::Propagation::Stop
        });
        keys
    }

    fn back(&self, window: &gtk::Widget) {
        let monitors = self.monitors.borrow();
        let Some(monitor) = monitors
            .iter()
            .find(|monitor| monitor.window.upcast_ref::<gtk::Widget>() == window)
        else {
            return;
        };
        if monitor.desktop.is_active() || monitor.power.is_active() {
            monitor.desktop.set_active(false);
            monitor.power.set_active(false);
        } else if monitor.login.visible_child_name().as_deref() == Some("people") {
            monitor.login.set_visible_child_name("you");
            monitor.entry.grab_focus();
        } else {
            self.answer.delete_text(0, None);
        }
    }

    fn show_users(self: &Rc<Self>) {
        let users = self.users.borrow();
        let Some(user) = users.get(self.user.get()) else {
            return;
        };
        let shown = user.real_name.as_deref().unwrap_or(&user.name);
        for monitor in self.monitors.borrow().iter() {
            monitor.name.set_text(shown);
            monitor.avatar.set_text(Some(shown));
            monitor.avatar.set_custom_image(picture(user).as_ref());
            monitor.others.set_can_target(users.len() > 1);
            monitor.login.set_visible_child_name("you");
            while let Some(row) = monitor.people.first_child() {
                monitor.people.remove(&row);
            }
            for (index, other) in users.iter().enumerate() {
                let shown = other.real_name.as_deref().unwrap_or(&other.name);
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
                let avatar = adw::Avatar::new(32, Some(shown), true);
                avatar.set_custom_image(picture(other).as_ref());
                row.append(&avatar);
                row.append(&gtk::Label::new(Some(shown)));
                let button = gtk::Button::builder()
                    .child(&row)
                    .css_classes(["flat"])
                    .build();
                let weak = Rc::downgrade(self);
                button.connect_clicked(move |_| {
                    if let Some(greeter) = weak.upgrade() {
                        greeter.pick_user(index);
                    }
                });
                monitor.people.append(&button);
            }
        }
    }

    fn show_sessions(self: &Rc<Self>) {
        let sessions = self.sessions.borrow();
        for monitor in self.monitors.borrow().iter() {
            monitor.desktop.set_visible(sessions.len() > 1);
            while let Some(row) = monitor.desktops.first_child() {
                monitor.desktops.remove(&row);
            }
            let mut group: Option<gtk::CheckButton> = None;
            for (index, session) in sessions.iter().enumerate() {
                let check = gtk::CheckButton::builder()
                    .label(&session.name)
                    .active(index == self.session.get())
                    .build();
                check.set_group(group.as_ref());
                group.get_or_insert_with(|| check.clone());
                let weak = Rc::downgrade(self);
                let opened = monitor.desktop.clone();
                check.connect_toggled(move |check| {
                    if check.is_active()
                        && let Some(greeter) = weak.upgrade()
                    {
                        greeter.pick_session(index);
                        opened.set_active(false);
                    }
                });
                monitor.desktops.append(&check);
            }
        }
    }

    fn pick_session(&self, index: usize) {
        self.session.set(index);
        for monitor in self.monitors.borrow().iter() {
            let mut check = monitor.desktops.first_child();
            for _ in 0..index {
                check = check.and_then(|check| check.next_sibling());
            }
            if let Some(check) = check.and_downcast::<gtk::CheckButton>()
                && !check.is_active()
            {
                check.set_active(true);
            }
        }
    }

    fn set_waiting(&self, waiting: bool) {
        for monitor in self.monitors.borrow().iter() {
            // Losing sensitivity with the focus inside leaves GtkText
            // without the focus-out it expects, so the focus leaves first.
            if waiting {
                GtkWindowExt::set_focus(&monitor.window, None::<&gtk::Widget>);
            }
            monitor.entry.set_sensitive(!waiting);
            let feedback = &monitor.feedback;
            if waiting {
                look::refuse(&monitor.entry, false);
                feedback.stack.set_visible_child(&feedback.spinner);
            } else if feedback.stack.visible_child().as_ref() == Some(feedback.spinner.upcast_ref())
            {
                // What went wrong stays up while the next try is asked for.
                if feedback.status.text().is_empty() {
                    feedback.stack.set_visible_child(&feedback.hint);
                } else {
                    feedback.stack.set_visible_child(&feedback.status);
                }
            }
            if !waiting {
                monitor.entry.grab_focus();
            }
        }
    }

    fn show_hint(&self, text: &str) {
        self.hint.replace(text.to_owned());
        for monitor in self.monitors.borrow().iter() {
            monitor.feedback.hint.set_text(text);
            if !self.asked.get() {
                continue;
            }
            monitor
                .feedback
                .stack
                .set_visible_child(&monitor.feedback.hint);
        }
    }

    fn turned_down(self: &Rc<Self>, text: &str) {
        self.draw_curtain(false);
        self.show_status(text);
        self.log_in();
    }

    fn forget_status(&self) {
        for monitor in self.monitors.borrow().iter() {
            monitor.feedback.status.set_text("");
        }
    }

    fn show_status(&self, text: &str) {
        for monitor in self.monitors.borrow().iter() {
            monitor.feedback.status.set_text(text);
            monitor
                .feedback
                .stack
                .set_visible_child(&monitor.feedback.status);
        }
    }

    fn tick(&self) {
        let Some((time, date)) = look::time_and_date(self.interface.as_ref()) else {
            return;
        };
        for monitor in self.monitors.borrow().iter() {
            monitor.clock.set_text(&time);
            monitor.date.set_text(&date);
        }
    }
}

struct Corner {
    widget: gtk::Box,
    desktops: gtk::Box,
    desktop: gtk::ToggleButton,
    power: gtk::ToggleButton,
}

impl Corner {
    fn new(entry: &gtk::PasswordEntry) -> Self {
        let desktops = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let menu_pages = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .vhomogeneous(false)
            .hhomogeneous(false)
            .css_classes(["lock-menu"])
            .build();
        menu_pages.add_named(&desktops, Some("desktops"));
        menu_pages.add_named(&power_menu(), Some("power"));
        let menu = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideUp)
            .child(&menu_pages)
            .halign(gtk::Align::End)
            .build();
        let desktop = gtk::ToggleButton::builder()
            .icon_name("preferences-desktop-display-symbolic")
            .tooltip_text("Desktop")
            .css_classes(["circular", "flat"])
            .build();
        let power = gtk::ToggleButton::builder()
            .icon_name("system-shutdown-symbolic")
            .tooltip_text("Power Off, Restart or Suspend")
            .css_classes(["circular", "flat"])
            .build();
        let buttons = gtk::Box::builder()
            .spacing(8)
            .halign(gtk::Align::End)
            .build();
        buttons.append(&desktop);
        buttons.append(&power);
        let widget = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .halign(gtk::Align::End)
            .valign(gtk::Align::End)
            .margin_end(24)
            .margin_bottom(24)
            .build();
        widget.append(&menu);
        widget.append(&buttons);
        for (button, other, page) in [(&desktop, &power, "desktops"), (&power, &desktop, "power")] {
            let (menu, pages, entry) = (menu.clone(), menu_pages.clone(), entry.clone());
            let other = other.clone();
            button.connect_toggled(move |button| {
                if button.is_active() {
                    other.set_active(false);
                    pages.set_visible_child_name(page);
                    menu.set_reveal_child(true);
                } else if !other.is_active() {
                    menu.set_reveal_child(false);
                    entry.grab_focus();
                }
            });
        }
        Self {
            widget,
            desktops,
            desktop,
            power,
        }
    }
}

fn power_menu() -> gtk::Box {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
    for (label, method) in [
        ("Suspend", "Suspend"),
        ("Restart", "Reboot"),
        ("Power Off", "PowerOff"),
    ] {
        let button = gtk::Button::builder()
            .label(label)
            .css_classes(["flat"])
            .build();
        button.connect_clicked(move |_| power(method));
        list.append(&button);
    }
    list
}

fn power(method: &'static str) {
    glib::spawn_future_local(async move {
        let bus = match gio::bus_get_future(gio::BusType::System).await {
            Ok(bus) => bus,
            Err(error) => {
                eprintln!("meridian-lock: no system bus to {method} on: {error}");
                return;
            }
        };
        if let Err(error) = bus
            .call_future(
                Some(LOGIND),
                LOGIND_PATH,
                LOGIND_MANAGER,
                method,
                Some(&(true,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await
        {
            eprintln!("meridian-lock: logind refused to {method}: {error}");
        }
    });
}

fn picture(user: &User) -> Option<gtk::gdk::Texture> {
    gtk::gdk::Texture::from_filename(user.icon.as_deref()?).ok()
}

fn settings_if_installed(schema: &str) -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?.lookup(schema, true)?;
    Some(gio::Settings::new(schema))
}
