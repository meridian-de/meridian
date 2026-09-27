//! The lock itself: a window on every monitor with the time, the user and a
//! password field that all of them share, so whichever the compositor gives
//! the keyboard to takes the typing.

use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

use adw::prelude::*;
use gtk4_session_lock::Instance;
use zeroize::Zeroizing;

use crate::{
    fingerprint::{self, Reader, Scan},
    media::Media,
    notifications::Waiting,
    pam,
};

const SERVICE: &str = "meridian-lock";

// No wallpaper to sit on yet, so the lock paints its own dark backdrop.
const STYLE: &str = "
window.lock-screen {
    background: radial-gradient(circle at 50% 35%, #3d3846, #1e1e24 70%);
    color: white;
}
.lock-clock {
    font-size: 88px;
    font-weight: 300;
    font-feature-settings: \"tnum\";
}
.lock-date {
    font-size: 20px;
    font-weight: 500;
}
.lock-entry {
    min-width: 280px;
}
.lock-media, .lock-notifications {
    margin-top: 24px;
    padding: 10px 12px;
    min-width: 320px;
    border-radius: 18px;
    background: alpha(white, 0.08);
}
.lock-media .cover {
    border-radius: 8px;
}
";

pub struct Handlers {
    /// The compositor has covered every output.
    pub locked: Box<dyn Fn()>,
    /// The lock is gone, or never came about; true when it failed.
    pub ended: Box<dyn Fn(bool)>,
}

pub struct LockScreen {
    handlers: Handlers,
    instance: Instance,
    password: gtk::PasswordEntryBuffer,
    interface: Option<gio::Settings>,
    user: String,
    name: String,
    monitors: RefCell<Vec<Monitor>>,
    active: Cell<bool>,
    checking: Cell<bool>,
    generation: Cell<u32>,
    clock: RefCell<Option<glib::SourceId>>,
    reader: RefCell<Option<Rc<Reader>>>,
    media: RefCell<Option<Rc<Media>>>,
    waiting: RefCell<Option<Rc<Waiting>>>,
    hint: RefCell<String>,
}

struct Monitor {
    window: gtk::Window,
    clock: gtk::Label,
    date: gtk::Label,
    entry: gtk::PasswordEntry,
    feedback: gtk::Stack,
    hint: gtk::Label,
    spinner: adw::Spinner,
    status: gtk::Label,
}

impl LockScreen {
    pub fn new(interface: Option<gio::Settings>, handlers: Handlers) -> Rc<Self> {
        let user = glib::user_name().to_string_lossy().into_owned();
        let real_name = glib::real_name().to_string_lossy().into_owned();
        let name = if real_name.is_empty() || real_name == "Unknown" {
            user.clone()
        } else {
            real_name
        };
        let style = gtk::CssProvider::new();
        style.load_from_string(STYLE);
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &style,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        let screen = Rc::new(Self {
            handlers,
            instance: Instance::new(),
            password: gtk::PasswordEntryBuffer::new(),
            interface,
            user,
            name,
            monitors: RefCell::default(),
            active: Cell::new(false),
            checking: Cell::new(false),
            generation: Cell::new(0),
            clock: RefCell::default(),
            reader: RefCell::default(),
            media: RefCell::default(),
            waiting: RefCell::default(),
            hint: RefCell::default(),
        });
        let weak = Rc::downgrade(&screen);
        screen.instance.connect_monitor(move |_, monitor| {
            if let Some(screen) = weak.upgrade() {
                screen.add_monitor(monitor);
            }
        });
        let weak = Rc::downgrade(&screen);
        screen.instance.connect_locked(move |_| {
            if let Some(screen) = weak.upgrade() {
                (screen.handlers.locked)();
            }
        });
        let weak = Rc::downgrade(&screen);
        screen.instance.connect_failed(move |_| {
            if let Some(screen) = weak.upgrade() {
                screen.end(true);
            }
        });
        let weak = Rc::downgrade(&screen);
        screen.instance.connect_unlocked(move |_| {
            if let Some(screen) = weak.upgrade() {
                screen.end(false);
            }
        });
        screen
    }

    /// Does nothing while a lock is already up or being asked for.
    pub fn lock(self: &Rc<Self>) {
        if self.active.replace(true) {
            return;
        }
        self.generation.set(self.generation.get().wrapping_add(1));
        self.checking.set(false);
        self.password.delete_text(0, None);
        let weak = Rc::downgrade(self);
        let clock = glib::timeout_add_seconds_local(1, move || {
            weak.upgrade().map_or(glib::ControlFlow::Break, |screen| {
                screen.tick();
                glib::ControlFlow::Continue
            })
        });
        self.clock.replace(Some(clock));
        self.media.replace(Some(Media::follow()));
        self.waiting.replace(Some(Waiting::follow()));
        // The monitor signal fires for every monitor before this returns.
        self.instance.lock();
        self.tick();
        if self.active.get() {
            self.reader.replace(Some(self.read_fingers()));
        }
    }

    fn read_fingers(self: &Rc<Self>) -> Rc<Reader> {
        let (ready, told, matched, done) = (
            Rc::downgrade(self),
            Rc::downgrade(self),
            Rc::downgrade(self),
            Rc::downgrade(self),
        );
        Reader::start(
            &self.user,
            fingerprint::Handlers {
                ready: Box::new(move |scan| {
                    if let Some(screen) = ready.upgrade() {
                        screen.show_hint(match scan {
                            Scan::Press => "Or touch the fingerprint reader",
                            Scan::Swipe => "Or swipe a finger on the reader",
                        });
                    }
                }),
                told: Box::new(move |text| {
                    if let Some(screen) = told.upgrade()
                        && !screen.checking.get()
                    {
                        screen.show_status(text);
                    }
                }),
                matched: Box::new(move || {
                    if let Some(screen) = matched.upgrade() {
                        screen.unlock();
                    }
                }),
                done: Box::new(move || {
                    if let Some(screen) = done.upgrade() {
                        screen.show_hint("");
                    }
                }),
            },
        )
    }

    /// Ends the lock without a password, for the session manager.
    pub fn unlock(&self) {
        self.instance.unlock();
    }

    fn end(&self, failed: bool) {
        if !self.active.replace(false) {
            return;
        }
        self.checking.set(false);
        self.password.delete_text(0, None);
        if let Some(reader) = self.reader.take() {
            reader.stop();
        }
        self.media.take();
        self.waiting.take();
        self.hint.take();
        if let Some(clock) = self.clock.take() {
            clock.remove();
        }
        // The library destroys the windows it was given.
        self.monitors.take();
        (self.handlers.ended)(failed);
    }

    fn add_monitor(self: &Rc<Self>, monitor: &gtk::gdk::Monitor) {
        // A refused lock reports failure before the monitors, and a window
        // given to it then has nothing to be shown on.
        if !self.active.get() {
            return;
        }
        let window = gtk::Window::new();
        window.add_css_class("lock-screen");
        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.set_valign(gtk::Align::Center);
        content.set_halign(gtk::Align::Center);

        let clock = label("", "lock-clock");
        let date = label("", "lock-date");
        content.append(&clock);
        content.append(&date);
        if let Some(media) = self.media.borrow().as_ref() {
            content.append(&media.card());
        }
        if let Some(waiting) = self.waiting.borrow().as_ref() {
            content.append(&waiting.card());
        }

        let avatar = adw::Avatar::new(96, Some(&self.name), true);
        avatar.set_margin_top(64);
        content.append(&avatar);
        let name = label(&self.name, "title-2");
        name.set_margin_bottom(12);
        content.append(&name);

        let entry = gtk::PasswordEntry::new();
        entry.set_show_peek_icon(true);
        entry.set_property("placeholder-text", "Password");
        entry.add_css_class("lock-entry");
        entry.set_halign(gtk::Align::Center);
        // Every monitor edits the same text, whichever of them has the
        // keyboard.
        if let Some(text) = entry.delegate().and_downcast::<gtk::Text>() {
            text.set_buffer(&self.password);
        }
        content.append(&entry);

        // The spinner and the status share a line that is always there, so
        // the prompt does not jump when either shows up.
        let feedback = gtk::Stack::new();
        feedback.set_size_request(-1, 32);
        feedback.set_margin_top(6);
        let hint = label(&self.hint.borrow(), "dim-label");
        let spinner = adw::Spinner::new();
        let status = label("", "error");
        feedback.add_child(&hint);
        feedback.add_child(&spinner);
        feedback.add_child(&status);
        content.append(&feedback);
        window.set_child(Some(&content));

        let weak = Rc::downgrade(self);
        entry.connect_activate(move |_| {
            if let Some(screen) = weak.upgrade() {
                screen.submit();
            }
        });
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(screen) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if key != gtk::gdk::Key::Escape || screen.checking.get() {
                return glib::Propagation::Proceed;
            }
            screen.password.delete_text(0, None);
            glib::Propagation::Stop
        });
        window.add_controller(keys);
        let weak: Weak<Self> = Rc::downgrade(self);
        window.connect_destroy(move |window| {
            if let Some(screen) = weak.upgrade() {
                screen
                    .monitors
                    .borrow_mut()
                    .retain(|monitor| monitor.window != *window);
            }
        });

        self.monitors.borrow_mut().push(Monitor {
            window: window.clone(),
            clock,
            date,
            entry,
            feedback,
            hint,
            spinner,
            status,
        });
        self.set_checking(self.checking.get());
        self.tick();
        self.instance.assign_window_to_monitor(&window, monitor);
    }

    fn submit(self: &Rc<Self>) {
        if self.checking.get() || self.password.length() == 0 {
            return;
        }
        let password = Zeroizing::new(self.password.text().to_string());
        self.password.delete_text(0, None);
        self.set_checking(true);
        let generation = self.generation.get();
        let user = self.user.clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let verdict = gio::spawn_blocking(move || pam::authenticate(SERVICE, &user, &password))
                .await
                .unwrap_or_else(|_| pam::Verdict {
                    accepted: false,
                    message: Some("the password could not be checked".to_owned()),
                });
            let Some(screen) = weak.upgrade() else {
                return;
            };
            if generation != screen.generation.get() || !screen.active.get() {
                return;
            }
            if verdict.accepted {
                screen.unlock();
                return;
            }
            screen.set_checking(false);
            screen.show_status(verdict.message.as_deref().unwrap_or("Wrong password"));
        });
    }

    fn set_checking(&self, checking: bool) {
        self.checking.set(checking);
        for monitor in self.monitors.borrow().iter() {
            // Losing sensitivity with the focus inside leaves GtkText
            // without the focus-out it expects, so the focus leaves first.
            if checking {
                GtkWindowExt::set_focus(&monitor.window, None::<&gtk::Widget>);
            }
            monitor.entry.set_sensitive(!checking);
            if checking {
                monitor.feedback.set_visible_child(&monitor.spinner);
            } else if monitor.feedback.visible_child().as_ref()
                == Some(monitor.spinner.upcast_ref())
            {
                monitor.feedback.set_visible_child(&monitor.hint);
            }
            if !checking {
                monitor.entry.grab_focus();
            }
        }
    }

    fn show_hint(&self, text: &str) {
        self.hint.replace(text.to_owned());
        for monitor in self.monitors.borrow().iter() {
            monitor.hint.set_text(text);
        }
    }

    fn show_status(&self, text: &str) {
        for monitor in self.monitors.borrow().iter() {
            monitor.status.set_text(text);
            monitor.feedback.set_visible_child(&monitor.status);
        }
    }

    fn tick(&self) {
        let Ok(now) = glib::DateTime::now_local() else {
            return;
        };
        let twelve_hour = self
            .interface
            .as_ref()
            .is_some_and(|interface| interface.string("clock-format") == "12h");
        let time = now
            .format(if twelve_hour { "%-l:%M %p" } else { "%H:%M" })
            .unwrap_or_default();
        let date = now.format("%A, %B %-d").unwrap_or_default();
        for monitor in self.monitors.borrow().iter() {
            monitor.clock.set_text(&time);
            monitor.date.set_text(&date);
        }
    }
}

fn label(text: &str, style: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(text));
    label.set_justify(gtk::Justification::Center);
    label.set_wrap(true);
    label.add_css_class(style);
    label
}
