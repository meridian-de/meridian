//! meridian-greeter, the login screen: the lock screen's face on every
//! monitor, run by mdm in a compositor of its own. Whoever is picked logs in through mdm, which
//! asks for what PAM wants, and once in, their session starts in the
//! desktop picked. The login screen ends once the session is in front, and
//! mdm starts it again for the next login.

mod keys;

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use adw::prelude::*;
use gio::DBusSignalFlags;
use gtk4_session_lock::Instance;
use meridian_dm::protocol::{self, Reply, Request, Session, User};
use meridian_i18n::gettext;
use meridian_motion::{Crossfade, Spring};

use meridian_face::{Battery, Face, Keyboard, Power, look};

const DM: &str = "the display manager";
const DEFAULT_SESSION: &str = "meridian";
const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";
const LOGIND_SESSION: &str = "org.freedesktop.login1.Session";

/// Runs the login screen until a session starts from it; failure when mdm
/// cannot be reached or the compositor refuses the lock.
fn main() -> glib::ExitCode {
    log();
    meridian_i18n::init();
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
            Err(error) => tracing::error!("{error}"),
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
    curtained: Cell<bool>,
    /// Its terminal is in front. A login goes on only while it is, so that
    /// none waits in the background on a password or a finger meant for
    /// the session in front.
    shown: Cell<bool>,
    talking: Cell<bool>,
    front: RefCell<Option<gio::SignalSubscription>>,
    failed: Cell<bool>,
    keyboard: RefCell<Option<Rc<Keyboard>>>,
    _keys: Option<Rc<keys::Keys>>,
    battery: RefCell<Option<Rc<Battery>>>,
}

struct Monitor {
    face: Face,
    login: Crossfade,
    people: gtk::Box,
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
            curtained: Cell::new(false),
            shown: Cell::new(true),
            talking: Cell::new(false),
            front: RefCell::default(),
            failed: Cell::new(false),
            keyboard: RefCell::default(),
            _keys: keys::Keys::follow_touch(),
            battery: RefCell::default(),
        });
        let weak = Rc::downgrade(&greeter);
        greeter.keyboard.replace(Some(Keyboard::follow(move || {
            if let Some(greeter) = weak.upgrade() {
                greeter.show_keyboard();
            }
        })));
        let weak = Rc::downgrade(&greeter);
        greeter.battery.replace(Some(Battery::follow(move || {
            if let Some(greeter) = weak.upgrade() {
                greeter.show_battery();
            }
        })));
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
                tracing::error!("the compositor refused the login screen");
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
                    tracing::warn!(
                        "no system bus to hear if the login screen is in front on: {error}"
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
                    tracing::warn!("logind has no session for the login screen: {error}");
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
            self.set_waiting(true);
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
        self.curtained.set(drawn);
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
        self.keyboard.take();
        self.battery.take();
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
                        tracing::error!("{DM} is gone");
                        greeter.failed.set(true);
                    }
                    // Unlocking a lock not yet taken does nothing, so
                    // nothing would end the login screen then.
                    if greeter.instance.is_locked() {
                        greeter.instance.unlock();
                    } else {
                        greeter.end();
                    }
                    return;
                };
                match serde_json::from_str::<Reply>(&line) {
                    Ok(reply) => greeter.hear(reply),
                    Err(error) => tracing::warn!("{DM} said {line}: {error}"),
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
            tracing::error!("cannot reach {DM}: {error}");
        }
        zeroize::Zeroize::zeroize(&mut line);
    }

    fn hear(self: &Rc<Self>, reply: Reply) {
        match reply {
            Reply::Users { users } => {
                self.users.replace(users);
                self.user.set(0);
                self.pick_session(self.their_session());
                self.show_users();
                self.log_in();
            }
            Reply::Sessions { sessions } => {
                self.sessions.replace(sessions);
                self.session.set(self.their_session());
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
                    look::refuse(&monitor.face.entry, true);
                }
            }
            Reply::Failed { text } => self.turned_down(&text),
            Reply::Started => {
                self.started.set(true);
                self.talking.set(false);
                self.draw_curtain(true);
                self.set_waiting(true);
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
            self.show_status(&gettext("No one can log in"));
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
            let entry = &monitor.face.entry;
            entry.set_property("placeholder-text", placeholder);
            if let Some(text) = entry.delegate().and_downcast::<gtk::Text>() {
                text.set_visibility(!secret);
            }
            entry.set_show_peek_icon(secret);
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
                monitor.login.show(&monitor.face.prompt, Spring::QUICK);
                monitor.face.entry.grab_focus();
            }
            return;
        }
        self.user.set(index);
        self.pick_session(self.their_session());
        self.answer.delete_text(0, None);
        self.forget_status();
        self.show_hint("");
        self.show_users();
        self.log_in();
    }

    fn add_monitor(self: &Rc<Self>, gdk_monitor: &gtk::gdk::Monitor) {
        let face = Face::new(&self.answer, Power::All, gdk_monitor);
        face.feedback.hint(&self.hint.borrow());
        let people = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::End)
            .halign(gtk::Align::Center)
            .width_request(280)
            .css_classes(["lock-menu"])
            .build();
        let login = Crossfade::default();
        face.set_bottom(&login);
        login.add(&face.prompt);
        login.add(&people);
        let curtain = gtk::Box::builder()
            .css_classes(["lock-curtain"])
            .can_target(false)
            .build();
        if self.started.get() && !self.shown.get() {
            curtain.add_css_class("drawn");
        }
        face.layers.add_overlay(&curtain);

        let weak = Rc::downgrade(self);
        face.entry.connect_activate(move |_| {
            if let Some(greeter) = weak.upgrade() {
                greeter.answer();
            }
        });
        let (shown, listed) = (login.clone(), people.clone());
        face.person
            .connect_clicked(move |_| shown.show(&listed, Spring::QUICK));
        face.window.add_controller(self.escape());
        let weak = Rc::downgrade(self);
        face.window.connect_destroy(move |window| {
            if let Some(greeter) = weak.upgrade() {
                greeter
                    .monitors
                    .borrow_mut()
                    .retain(|monitor| monitor.face.window != *window);
            }
        });
        let window = face.window.clone();
        self.monitors.borrow_mut().push(Monitor {
            face,
            login,
            people,
            curtain,
        });
        self.show_users();
        self.show_sessions();
        self.show_keyboard();
        self.show_battery();
        self.set_waiting(!self.asked.get());
        self.tick();
        self.instance.assign_window_to_monitor(&window, gdk_monitor);
    }

    fn show_keyboard(&self) {
        if let Some(keyboard) = self.keyboard.borrow().as_ref() {
            for monitor in self.monitors.borrow().iter() {
                monitor.face.show_keyboard(keyboard);
            }
        }
    }

    fn show_battery(&self) {
        if let Some(battery) = self.battery.borrow().as_ref() {
            for monitor in self.monitors.borrow().iter() {
                monitor.face.show_battery(battery);
            }
        }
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
            .find(|monitor| monitor.face.window.upcast_ref::<gtk::Widget>() == window)
        else {
            return;
        };
        if monitor.face.close_menu() {
        } else if monitor.login.shown().as_ref() == Some(monitor.people.upcast_ref()) {
            monitor.login.show(&monitor.face.prompt, Spring::QUICK);
            monitor.face.entry.grab_focus();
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
            let face = &monitor.face;
            face.name.set_text(shown);
            face.avatar.set_text(Some(shown));
            face.avatar.set_custom_image(picture(user).as_ref());
            face.person.set_can_target(users.len() > 1);
            face.person.set_focusable(users.len() > 1);
            monitor.login.show(&monitor.face.prompt, Spring::QUICK);
            while let Some(row) = monitor.people.first_child() {
                monitor.people.remove(&row);
            }
            for (index, other) in users.iter().enumerate() {
                let shown = other.real_name.as_deref().unwrap_or(&other.name);
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
                let avatar = adw::Avatar::new(48, Some(shown), true);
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
        let picked = sessions.get(self.session.get());
        for monitor in self.monitors.borrow().iter() {
            let face = &monitor.face;
            face.corner.desktop.set_visible(sessions.len() > 1);
            face.corner
                .desktop_name
                .set_text(picked.map_or("", |session| session.name.as_str()));
            while let Some(row) = face.corner.desktops.first_child() {
                face.corner.desktops.remove(&row);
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
                let opened = face.corner.desktop.clone();
                check.connect_toggled(move |check| {
                    if check.is_active()
                        && let Some(greeter) = weak.upgrade()
                    {
                        greeter.pick_session(index);
                        opened.set_active(false);
                    }
                });
                face.corner.desktops.append(&check);
            }
        }
    }

    fn their_session(&self) -> usize {
        let sessions = self.sessions.borrow();
        let users = self.users.borrow();
        let last = users
            .get(self.user.get())
            .and_then(|user| user.last_session.as_deref());
        last.and_then(|last| sessions.iter().position(|session| session.id == last))
            .or_else(|| {
                sessions
                    .iter()
                    .position(|session| session.id == DEFAULT_SESSION)
            })
            .unwrap_or(0)
    }

    fn pick_session(&self, index: usize) {
        self.session.set(index);
        let sessions = self.sessions.borrow();
        let picked = sessions.get(index);
        for monitor in self.monitors.borrow().iter() {
            monitor
                .face
                .corner
                .desktop_name
                .set_text(picked.map_or("", |session| session.name.as_str()));
            let mut check = monitor.face.corner.desktops.first_child();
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
        let spinning = waiting && self.shown.get() && !self.curtained.get();
        for monitor in self.monitors.borrow().iter() {
            let Face {
                window,
                entry,
                feedback,
                ..
            } = &monitor.face;
            // Losing sensitivity with the focus inside leaves GtkText
            // without the focus-out it expects, so the focus leaves first.
            if waiting {
                GtkWindowExt::set_focus(window, None::<&gtk::Widget>);
            }
            entry.set_sensitive(!waiting);
            if waiting {
                look::refuse(entry, false);
            }
            if spinning {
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
                entry.grab_focus();
            }
        }
    }

    fn show_hint(&self, text: &str) {
        self.hint.replace(text.to_owned());
        for monitor in self.monitors.borrow().iter() {
            let feedback = &monitor.face.feedback;
            feedback.hint(text);
            if self.asked.get() {
                feedback.stack.set_visible_child(&feedback.hint);
            }
        }
    }

    fn turned_down(self: &Rc<Self>, text: &str) {
        self.draw_curtain(false);
        self.show_status(text);
        self.log_in();
    }

    fn forget_status(&self) {
        for monitor in self.monitors.borrow().iter() {
            monitor.face.feedback.status.set_text("");
        }
    }

    fn show_status(&self, text: &str) {
        for monitor in self.monitors.borrow().iter() {
            let feedback = &monitor.face.feedback;
            feedback.status.set_text(text);
            feedback.stack.set_visible_child(&feedback.status);
        }
    }

    fn tick(&self) {
        let Some(now) = look::time_and_date(self.interface.as_ref()) else {
            return;
        };
        for monitor in self.monitors.borrow().iter() {
            monitor.face.show_time(&now);
        }
    }
}

fn picture(user: &User) -> Option<gtk::gdk::Texture> {
    look::picture(user.icon.as_deref()?)
}

fn settings_if_installed(schema: &str) -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?.lookup(schema, true)?;
    Some(gio::Settings::new(schema))
}

fn log() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::builder()
                .with_default_directive(tracing_subscriber::filter::LevelFilter::WARN.into())
                .from_env_lossy(),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .init();
}
