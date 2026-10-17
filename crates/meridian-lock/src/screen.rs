//! The lock itself: the face the login screen has too on every monitor,
//! over the wallpaper, frosted, with what is playing and the notifications
//! waiting under the time. Every monitor shares the password, so whichever
//! the compositor gives the keyboard to takes the typing.

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::{Rc, Weak},
    time::Duration,
};

use adw::prelude::*;
use gtk4_session_lock::Instance;
use meridian_i18n::gettext;
use zeroize::Zeroizing;

use meridian_face::{Battery, Face, Keyboard, Power, look};

use crate::{
    fingerprint::{self, Reader, Scan},
    media::Media,
    notifications::Waiting,
    pam,
};

const SERVICE: &str = "meridian-lock";
const ICONS: &str = "/var/lib/AccountsService/icons";
/// How long a lock waits for the wallpaper to load before it goes up
/// without it, fading it in once loaded.
const WALLPAPER_WAIT: Duration = Duration::from_millis(500);

pub struct Handlers {
    /// The compositor has covered every output.
    pub locked: Box<dyn Fn()>,
    /// The lock is gone, or never came about; true when it failed.
    pub ended: Box<dyn Fn(bool)>,
    /// Escape was let go with nothing typed and no menu open.
    pub blank: Box<dyn Fn()>,
}

pub struct LockScreen {
    handlers: Handlers,
    instance: Instance,
    password: gtk::PasswordEntryBuffer,
    interface: Option<gio::Settings>,
    background: Option<gio::Settings>,
    wallpaper: RefCell<Option<(PathBuf, gtk::gdk::Texture)>>,
    wallpaper_load: RefCell<Option<glib::JoinHandle<()>>>,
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
    keyboard: RefCell<Option<Rc<Keyboard>>>,
    battery: RefCell<Option<Rc<Battery>>>,
    picture: RefCell<Option<gtk::gdk::Texture>>,
}

struct Monitor {
    face: Face,
    wallpaper: gtk::Picture,
}

impl LockScreen {
    pub fn new(
        interface: Option<gio::Settings>,
        background: Option<gio::Settings>,
        handlers: Handlers,
    ) -> Rc<Self> {
        let user = glib::user_name().to_string_lossy().into_owned();
        let real_name = glib::real_name().to_string_lossy().into_owned();
        let name = if real_name.is_empty() || real_name == "Unknown" {
            user.clone()
        } else {
            real_name
        };
        look::add_style();
        let screen = Rc::new(Self {
            handlers,
            instance: Instance::new(),
            password: gtk::PasswordEntryBuffer::new(),
            interface,
            background,
            wallpaper: RefCell::default(),
            wallpaper_load: RefCell::default(),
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
            keyboard: RefCell::default(),
            battery: RefCell::default(),
            picture: RefCell::default(),
        });
        screen.follow_wallpaper_settings();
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

    fn follow_wallpaper_settings(self: &Rc<Self>) {
        let watched = [
            (&self.interface, &["color-scheme"][..]),
            (
                &self.background,
                &["picture-uri", "picture-uri-dark", "picture-options"][..],
            ),
        ];
        for (settings, keys) in watched {
            let Some(settings) = settings else {
                continue;
            };
            for key in keys {
                let weak = Rc::downgrade(self);
                settings.connect_changed(Some(key), move |_, _| {
                    if let Some(screen) = weak.upgrade()
                        && screen.active.get()
                    {
                        screen.load_wallpaper(|| {});
                    }
                });
            }
        }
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
        self.picture
            .replace(look::picture(&format!("{ICONS}/{}", self.user)));
        let weak = Rc::downgrade(self);
        self.keyboard.replace(Some(Keyboard::follow(move || {
            if let Some(screen) = weak.upgrade() {
                screen.show_keyboard();
            }
        })));
        let weak = Rc::downgrade(self);
        self.battery.replace(Some(Battery::follow(move || {
            if let Some(screen) = weak.upgrade() {
                screen.show_battery();
            }
        })));
        // Waits briefly so the wallpaper appears on the first frame instead of the backdrop,
        // unless it takes long to load.
        let weak = Rc::downgrade(self);
        self.load_wallpaper(move || {
            if let Some(screen) = weak.upgrade() {
                screen.raise();
            }
        });
    }

    fn raise(self: &Rc<Self>) {
        // The monitor signal fires for every monitor before this returns.
        self.instance.lock();
        self.tick();
        if self.active.get() {
            self.reader.replace(Some(self.read_fingers()));
        }
    }

    fn load_wallpaper(self: &Rc<Self>, ready: impl FnOnce() + 'static) {
        let Some(path) = self
            .wallpaper_uri()
            .and_then(|uri| gio::File::for_uri(&uri).path())
        else {
            self.wallpaper.take();
            if let Some(earlier) = self.wallpaper_load.take() {
                earlier.abort();
            }
            for monitor in self.monitors.borrow().iter() {
                monitor
                    .wallpaper
                    .set_paintable(None::<&gtk::gdk::Paintable>);
                monitor.wallpaper.remove_css_class("loaded");
            }
            ready();
            return;
        };
        if self
            .wallpaper
            .borrow()
            .as_ref()
            .is_some_and(|(loaded, _)| *loaded == path)
        {
            ready();
            return;
        }
        let ready = Rc::new(Cell::new(Some(ready)));
        let go = move || {
            if let Some(ready) = ready.take() {
                ready();
            }
        };
        glib::timeout_add_local_once(WALLPAPER_WAIT, go.clone());
        let weak = Rc::downgrade(self);
        let loading = glib::spawn_future_local(async move {
            let file = path.clone();
            let loaded = gio::spawn_blocking(move || gtk::gdk::Texture::from_filename(file)).await;
            let Some(screen) = weak.upgrade() else {
                return;
            };
            match loaded {
                Ok(Ok(texture)) => {
                    for monitor in screen.monitors.borrow().iter() {
                        show_wallpaper(&monitor.wallpaper, &texture);
                    }
                    screen.wallpaper.replace(Some((path, texture)));
                }
                Ok(Err(error)) => {
                    tracing::warn!("no wallpaper on the lock: {error}");
                }
                Err(_) => {}
            }
            go();
        });
        if let Some(earlier) = self.wallpaper_load.replace(Some(loading)) {
            earlier.abort();
        }
    }

    fn wallpaper_uri(&self) -> Option<String> {
        let background = self.background.as_ref()?;
        if background.string("picture-options") == "none" {
            return None;
        }
        let dark = self
            .interface
            .as_ref()
            .is_some_and(|interface| interface.string("color-scheme") == "prefer-dark");
        let dark_picture = background.string("picture-uri-dark");
        let uri = if dark && !dark_picture.is_empty() {
            dark_picture
        } else {
            background.string("picture-uri")
        };
        (!uri.is_empty()).then(|| uri.into())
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
                        screen.show_hint(&match scan {
                            Scan::Press => gettext("Or touch the fingerprint reader"),
                            Scan::Swipe => gettext("Or swipe a finger on the reader"),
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
        self.keyboard.take();
        self.battery.take();
        self.hint.take();
        if let Some(loading) = self.wallpaper_load.take() {
            loading.abort();
        }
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
        let face = Face::new(&self.password, Power::Suspend, monitor);
        let wallpaper = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Cover)
            .can_target(false)
            .css_classes(["lock-wallpaper"])
            .build();
        if let Some((_, texture)) = self.wallpaper.borrow().as_ref() {
            show_wallpaper(&wallpaper, texture);
        }
        face.layers.set_child(Some(&wallpaper));
        if let Some(media) = self.media.borrow().as_ref() {
            face.top.append(&media.card());
        }
        if let Some(waiting) = self.waiting.borrow().as_ref() {
            face.top.append(&waiting.card());
        }
        face.name.set_text(&self.name);
        face.avatar.set_text(Some(&self.name));
        face.avatar.set_custom_image(self.picture.borrow().as_ref());
        face.feedback.hint(&self.hint.borrow());

        let weak = Rc::downgrade(self);
        face.entry.connect_activate(move |_| {
            if let Some(screen) = weak.upgrade() {
                screen.submit();
            }
        });
        let keys = gtk::EventControllerKey::new();
        // The displays go off as Escape is let go: input, its release
        // among it, lights them again.
        let blank_on_release = Rc::new(Cell::new(false));
        let weak = Rc::downgrade(self);
        let blanking = Rc::clone(&blank_on_release);
        keys.connect_key_pressed(move |controller, key, _, _| {
            let Some(screen) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if key != gtk::gdk::Key::Escape || screen.checking.get() {
                return glib::Propagation::Proceed;
            }
            let closed = controller.widget().is_some_and(|window| {
                screen
                    .monitors
                    .borrow()
                    .iter()
                    .find(|monitor| monitor.face.window.upcast_ref::<gtk::Widget>() == &window)
                    .is_some_and(|monitor| monitor.face.close_menu())
            });
            if !closed {
                blanking.set(screen.password.text().is_empty());
                screen.password.delete_text(0, None);
            }
            glib::Propagation::Stop
        });
        let weak = Rc::downgrade(self);
        keys.connect_key_released(move |_, key, _, _| {
            if key == gtk::gdk::Key::Escape
                && blank_on_release.replace(false)
                && let Some(screen) = weak.upgrade()
            {
                (screen.handlers.blank)();
            }
        });
        face.window.add_controller(keys);
        let weak: Weak<Self> = Rc::downgrade(self);
        face.window.connect_destroy(move |window| {
            if let Some(screen) = weak.upgrade() {
                screen
                    .monitors
                    .borrow_mut()
                    .retain(|monitor| monitor.face.window != *window);
            }
        });

        let window = face.window.clone();
        self.monitors.borrow_mut().push(Monitor { face, wallpaper });
        self.show_keyboard();
        self.show_battery();
        self.set_checking(self.checking.get());
        self.tick();
        self.instance.assign_window_to_monitor(&window, monitor);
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
                    message: Some(gettext("the password could not be checked")),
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
            let wrong = verdict.message.unwrap_or_else(|| gettext("Wrong password"));
            screen.show_status(&wrong);
            for monitor in screen.monitors.borrow().iter() {
                look::refuse(&monitor.face.entry, true);
            }
        });
    }

    fn set_checking(&self, checking: bool) {
        self.checking.set(checking);
        for monitor in self.monitors.borrow().iter() {
            let Face {
                window,
                entry,
                feedback,
                ..
            } = &monitor.face;
            // Losing sensitivity with the focus inside leaves GtkText
            // without the focus-out it expects, so the focus leaves first.
            if checking {
                GtkWindowExt::set_focus(window, None::<&gtk::Widget>);
            }
            entry.set_sensitive(!checking);
            if checking {
                look::refuse(entry, false);
                feedback.stack.set_visible_child(&feedback.spinner);
            } else if feedback.stack.visible_child().as_ref() == Some(feedback.spinner.upcast_ref())
            {
                feedback.stack.set_visible_child(&feedback.hint);
            }
            if !checking {
                entry.grab_focus();
            }
        }
    }

    fn show_hint(&self, text: &str) {
        self.hint.replace(text.to_owned());
        for monitor in self.monitors.borrow().iter() {
            monitor.face.feedback.hint(text);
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

fn show_wallpaper(picture: &gtk::Picture, texture: &gtk::gdk::Texture) {
    picture.set_paintable(Some(texture));
    picture.add_css_class("loaded");
}
