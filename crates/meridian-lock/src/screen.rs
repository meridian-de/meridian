//! The lock itself: the face the login screen has too on every monitor,
//! over the wallpaper, frosted, with a call, what is playing and the
//! notifications waiting under the time. Every monitor shares the password, so whichever
//! the compositor gives the keyboard to takes the typing. Where the person
//! has a PIN, mdm keeping it, the lock asks for that first.

use meridian_toolkit::Widget;
use std::{path::PathBuf, rc::Rc, time::Duration};

use gio::prelude::*;
use meridian_dm::pin;
use meridian_face::{Face, Line, Parts, Power, Said};
use meridian_i18n::{gettext, ngettext_f};
use meridian_toolkit::{
    Component, Context, Display, KeptPicture, Locking, Output, Secret, Sender, SessionLock, Spring,
    Surface, Timer, View,
    canvas::Filter,
    lock_surface, picture,
    style::{Choices, Scheme},
};
use zeroize::Zeroizing;

use crate::{
    call::{self, Calls},
    fingerprint::{self, Reader, Scan},
    media::{self, Media},
    notifications::{self, App, Waiting},
    pam,
};

const SERVICE: &str = "meridian-lock";
const ICONS: &str = "/var/lib/AccountsService/icons";
/// How long a lock waits for the wallpaper to be read before it goes up
/// without it, fading it in once read.
const WALLPAPER_WAIT: Duration = Duration::from_millis(500);
/// The wallpaper, frosted. It is drawn larger than the screen so that its
/// blurred edges, faded to nothing, fall outside.
const FROST: Filter = Filter {
    blur: 48.0,
    brightness: 0.72,
    saturation: 1.3,
};
const WALLPAPER_SCALE: f32 = 1.1;

pub struct Handlers {
    /// The compositor has covered every output.
    pub locked: Box<dyn Fn()>,
    /// The lock is gone, or never came about; true when it failed.
    pub ended: Box<dyn Fn(bool)>,
    /// Escape was let go with nothing typed and no menu open.
    pub blank: Box<dyn Fn()>,
}

#[derive(Clone)]
pub enum Message {
    Lock,
    /// Ends the lock without a password, for the session manager.
    Unlock,
    Told(Locking),
    /// The wallpaper in this file was read, or could not be.
    Read(PathBuf, bool),
    /// The wallpaper was waited for long enough.
    Raise,
    WallpaperChanged,
    Outputs(Vec<Output>),
    Face(Said),
    /// What PAM made of the password typed for the lock of this count.
    Checked(u32, Rc<pam::Verdict>),
    /// The PIN the person has for the lock of this count: how many digits,
    /// and how many tries are left.
    Pin(u32, u8, u8),
    /// What mdm made of the PIN typed for the lock of this count, none when
    /// it could not be asked.
    PinChecked(u32, Option<pin::Reply>),
    Fingers(Fingers),
    Media(media::Told),
    Call(call::Told),
    Waiting(Vec<App>),
}

/// What the fingerprint reader told.
#[derive(Clone)]
pub enum Fingers {
    Ready(Scan),
    Told(String),
    Matched,
    Done,
}

struct Wallpaper {
    path: PathBuf,
    _kept: KeptPicture,
}

pub struct Screen {
    display: Display,
    sender: Sender<Message>,
    handlers: Handlers,
    interface: Option<gio::Settings>,
    background: Option<gio::Settings>,
    user: String,
    name: String,
    outputs: Vec<Output>,
    active: bool,
    lock: Option<SessionLock>,
    locked: bool,
    face: Option<Face>,
    checking: bool,
    pin: Option<(u8, u8)>,
    generation: u32,
    reader: Option<Rc<Reader>>,
    media: Option<Media>,
    calls: Option<Calls>,
    waiting: Option<Waiting>,
    apps: Vec<App>,
    wallpaper: Option<Wallpaper>,
    reading: Option<Wallpaper>,
    wallpaper_wait: Option<Timer>,
    blank_on_release: bool,
}

impl Screen {
    pub fn new(
        display: &Display,
        sender: Sender<Message>,
        interface: Option<gio::Settings>,
        background: Option<gio::Settings>,
        handlers: Handlers,
    ) -> Self {
        let user = glib::user_name().to_string_lossy().into_owned();
        let real_name = glib::real_name().to_string_lossy().into_owned();
        let name = if real_name.is_empty() || real_name == "Unknown" {
            user.clone()
        } else {
            real_name
        };
        let outputs = sender.clone();
        display.on_outputs(move |listed| outputs.send(Message::Outputs(listed.to_vec())));
        let caps_lock = sender.clone();
        display.on_caps_lock(move |on| caps_lock.send(Message::Face(Said::CapsLock(on))));
        let screen = Self {
            display: display.clone(),
            outputs: display.outputs(),
            sender,
            handlers,
            interface,
            background,
            user,
            name,
            active: false,
            lock: None,
            locked: false,
            face: None,
            checking: false,
            pin: None,
            generation: 0,
            reader: None,
            media: None,
            calls: None,
            waiting: None,
            apps: Vec::new(),
            wallpaper: None,
            reading: None,
            wallpaper_wait: None,
            blank_on_release: false,
        };
        screen.follow_wallpaper_settings();
        screen
    }

    fn follow_wallpaper_settings(&self) {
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
                let sender = self.sender.clone();
                settings.connect_changed(Some(key), move |_, _| {
                    sender.send(Message::WallpaperChanged);
                });
            }
        }
    }

    fn lock(&mut self) {
        if self.active {
            return;
        }
        self.active = true;
        self.generation = self.generation.wrapping_add(1);
        self.checking = false;
        self.pin = None;
        let mut face = Face::new(Power::Suspend, &self.display, &self.sender, Message::Face);
        face.name.clone_from(&self.name);
        face.picture = Some(PathBuf::from(ICONS).join(&self.user)).filter(|path| path.is_file());
        self.face = Some(face);
        let (sender, generation) = (self.sender.clone(), self.generation);
        glib::spawn_future_local(async move {
            let state = gio::spawn_blocking(|| pin::ask(&pin::Request::State)).await;
            match state {
                Ok(Ok(pin::Reply::State {
                    length: Some(length),
                    left,
                })) => sender.send(Message::Pin(generation, length, left)),
                Ok(Err(error)) => tracing::debug!("no PIN to ask for: {error}"),
                _ => {}
            }
        });
        self.media = Some(Media::follow(&self.display, &self.sender, Message::Media));
        self.calls = Some(Calls::follow(&self.sender, Message::Call));
        self.waiting = Some(Waiting::follow(&self.sender, Message::Waiting));
        // Waits briefly so the wallpaper appears on the first frame instead of the backdrop,
        // unless it takes long to read.
        if self.read_wallpaper() {
            self.raise();
        } else {
            self.wallpaper_wait = Some(self.sender.after(WALLPAPER_WAIT, Message::Raise));
        }
    }

    fn raise(&mut self) {
        self.wallpaper_wait = None;
        if !self.active || self.lock.is_some() {
            return;
        }
        self.lock = Some(SessionLock::new(&self.display, &self.sender, Message::Told));
        let sender = self.sender.clone();
        let told = move |fingers| sender.send(Message::Fingers(fingers));
        let (ready, said, matched, done) = (told.clone(), told.clone(), told.clone(), told);
        self.reader = Some(Reader::start(
            &self.user,
            fingerprint::Handlers {
                ready: Box::new(move |scan| ready(Fingers::Ready(scan))),
                told: Box::new(move |text| said(Fingers::Told(text.to_owned()))),
                matched: Box::new(move || matched(Fingers::Matched)),
                done: Box::new(move || done(Fingers::Done)),
            },
        ));
    }

    fn read_wallpaper(&mut self) -> bool {
        let Some(path) = self
            .wallpaper_uri()
            .and_then(|uri| gio::File::for_uri(&uri).path())
        else {
            self.wallpaper = None;
            self.reading = None;
            return true;
        };
        if self
            .wallpaper
            .as_ref()
            .is_some_and(|wallpaper| wallpaper.path == path)
        {
            self.reading = None;
            return true;
        }
        if self
            .reading
            .as_ref()
            .is_some_and(|reading| reading.path == path)
        {
            return false;
        }
        let sender = self.sender.clone();
        let read = path.clone();
        self.reading = Some(Wallpaper {
            _kept: self.display.read_picture(&path, move |done| {
                sender.send(Message::Read(read, done));
            }),
            path,
        });
        false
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

    fn read(&mut self, path: &PathBuf, done: bool) {
        if self
            .reading
            .as_ref()
            .is_none_or(|reading| reading.path != *path)
        {
            return;
        }
        let reading = self.reading.take();
        if done {
            self.wallpaper = reading;
        } else {
            tracing::warn!(
                "no wallpaper on the lock: {} cannot be read",
                path.display()
            );
        }
        if self.active && self.lock.is_none() {
            self.raise();
        }
    }

    fn unlock(&mut self) {
        if let Some(lock) = &self.lock {
            lock.unlock();
        }
        self.end(false);
    }

    fn end(&mut self, failed: bool) {
        if !self.active {
            return;
        }
        self.active = false;
        self.locked = false;
        self.checking = false;
        self.lock = None;
        self.face = None;
        if let Some(reader) = self.reader.take() {
            reader.stop();
        }
        self.media = None;
        self.calls = None;
        self.waiting = None;
        self.apps.clear();
        self.reading = None;
        self.wallpaper_wait = None;
        self.blank_on_release = false;
        (self.handlers.ended)(failed);
    }

    fn told(&mut self, locking: Locking) {
        match locking {
            Locking::Locked => {
                self.locked = true;
                (self.handlers.locked)();
            }
            // Before it held, the compositor refused it; after, the session
            // was unlocked some other way.
            Locking::Finished => self.end(!self.locked),
        }
    }

    fn said(&mut self, said: Said) {
        let Some(face) = &mut self.face else {
            return;
        };
        match face.update(said) {
            Some(Said::Submitted) if face.pin.is_some() => self.submit_pin(),
            Some(Said::Submitted) => self.submit(),
            Some(Said::SwitchEntry) if !self.checking => {
                let length = match face.pin {
                    Some(_) => None,
                    None => self.pin.map(|(length, _)| usize::from(length)),
                };
                face.ask_pin(length);
                face.line = Line::Hint;
            }
            Some(Said::Escape { pressed: true, .. }) if !self.checking => {
                self.blank_on_release = face.password.is_empty();
                face.password = Secret::default();
            }
            Some(Said::Escape { pressed: false, .. })
                if std::mem::take(&mut self.blank_on_release) =>
            {
                (self.handlers.blank)();
            }
            _ => {}
        }
    }

    fn submit(&mut self) {
        let Some(face) = &mut self.face else {
            return;
        };
        if self.checking || face.password.is_empty() {
            return;
        }
        let password = Zeroizing::new(std::mem::take(&mut face.password).as_str().to_owned());
        self.checking = true;
        face.waiting = true;
        face.line = Line::Busy;
        let generation = self.generation;
        let user = self.user.clone();
        let sender = self.sender.clone();
        // The password lets the PIN be tried again after wrong ones.
        let reset = self.pin.is_some_and(|(_, left)| left < pin::TRIES);
        glib::spawn_future_local(async move {
            let verdict = gio::spawn_blocking(move || {
                let verdict = pam::authenticate(SERVICE, &user, &password);
                if verdict.accepted && reset {
                    let reset = pin::Request::Reset { password };
                    if let Err(error) = pin::ask(&reset) {
                        tracing::warn!("the PIN's tries are not counted again: {error}");
                    }
                }
                verdict
            })
            .await
            .unwrap_or_else(|_| pam::Verdict {
                accepted: false,
                message: Some(gettext("the password could not be checked")),
            });
            sender.send(Message::Checked(generation, Rc::new(verdict)));
        });
    }

    fn submit_pin(&mut self) {
        let Some(face) = &mut self.face else {
            return;
        };
        if self.checking || face.password.is_empty() {
            return;
        }
        let typed = Zeroizing::new(std::mem::take(&mut face.password).as_str().to_owned());
        self.checking = true;
        face.waiting = true;
        face.line = Line::Busy;
        let (sender, generation) = (self.sender.clone(), self.generation);
        glib::spawn_future_local(async move {
            let reply = gio::spawn_blocking(move || pin::ask(&pin::Request::Check { pin: typed }))
                .await
                .ok()
                .and_then(|reply| {
                    reply
                        .inspect_err(|error| {
                            tracing::warn!("the PIN could not be checked: {error}");
                        })
                        .ok()
                });
            sender.send(Message::PinChecked(generation, reply));
        });
    }

    fn pin_known(&mut self, generation: u32, length: u8, left: u8) {
        if generation != self.generation || !self.active {
            return;
        }
        self.pin = Some((length, left));
        let Some(face) = &mut self.face else {
            return;
        };
        face.pin_offered = left > 0;
        // Not while a password typed already is checked, nor over what is
        // being typed.
        if left > 0 && !self.checking && face.password.is_empty() && face.pin.is_none() {
            face.ask_pin(Some(usize::from(length)));
        }
    }

    fn pin_checked(&mut self, generation: u32, reply: Option<&pin::Reply>) {
        if generation != self.generation || !self.active {
            return;
        }
        if reply == Some(&pin::Reply::Right) {
            self.unlock();
            return;
        }
        self.checking = false;
        let Some(face) = &mut self.face else {
            return;
        };
        face.waiting = false;
        face.refuse();
        match reply {
            Some(&pin::Reply::Wrong { left }) => {
                if let Some((_, known)) = &mut self.pin {
                    *known = left;
                }
                face.line = Line::Status(ngettext_f(
                    "Wrong PIN, {left} try left",
                    "Wrong PIN, {left} tries left",
                    u32::from(left),
                    &[("left", &left.to_string())],
                ));
            }
            Some(pin::Reply::Spent) => {
                if let Some((_, known)) = &mut self.pin {
                    *known = 0;
                }
                face.pin_offered = false;
                face.ask_pin(None);
                face.line = Line::Status(gettext("Too many wrong PINs: enter the password"));
            }
            _ => {
                face.pin_offered = false;
                face.ask_pin(None);
                face.line = Line::Status(gettext("The PIN cannot be checked: enter the password"));
            }
        }
    }

    fn checked(&mut self, generation: u32, verdict: &pam::Verdict) {
        if generation != self.generation || !self.active {
            return;
        }
        if verdict.accepted {
            self.unlock();
            return;
        }
        self.checking = false;
        if let Some(face) = &mut self.face {
            face.waiting = false;
            face.line = Line::Status(
                verdict
                    .message
                    .clone()
                    .unwrap_or_else(|| gettext("Wrong password")),
            );
            face.refuse();
        }
    }

    fn fingers(&mut self, fingers: Fingers) {
        if matches!(fingers, Fingers::Matched) {
            self.unlock();
            return;
        }
        let Some(face) = &mut self.face else {
            return;
        };
        match fingers {
            Fingers::Ready(Scan::Press) => face.hint = gettext("Or touch the fingerprint reader"),
            Fingers::Ready(Scan::Swipe) => face.hint = gettext("Or swipe a finger on the reader"),
            Fingers::Told(text) if !self.checking => face.line = Line::Status(text),
            Fingers::Done => face.hint.clear(),
            Fingers::Told(_) | Fingers::Matched => {}
        }
    }

    fn backdrop<M>(&self) -> Option<View<M>> {
        let (shown, opacity) = match (&self.wallpaper, &self.reading) {
            (Some(wallpaper), _) => (wallpaper, 1.0),
            (None, Some(reading)) => (reading, 0.0),
            (None, None) => return None,
        };
        Some(
            picture(&shown.path)
                .filter(FROST)
                .scale(WALLPAPER_SCALE)
                .opacity(opacity)
                .animate(Spring::SLOW),
        )
    }
}

impl Component for Screen {
    type Message = Message;

    fn update(&mut self, message: Message) {
        match message {
            Message::Lock => self.lock(),
            Message::Unlock => self.unlock(),
            Message::Told(locking) => self.told(locking),
            Message::Read(path, done) => self.read(&path, done),
            Message::Raise => self.raise(),
            Message::WallpaperChanged => {
                if self.active {
                    self.read_wallpaper();
                }
            }
            Message::Outputs(outputs) => self.outputs = outputs,
            Message::Face(said) => self.said(said),
            Message::Checked(generation, verdict) => self.checked(generation, &verdict),
            Message::Pin(generation, length, left) => self.pin_known(generation, length, left),
            Message::PinChecked(generation, reply) => self.pin_checked(generation, reply.as_ref()),
            Message::Fingers(fingers) => self.fingers(fingers),
            Message::Media(told) => {
                if let Some(media) = &mut self.media {
                    media.update(told);
                }
            }
            Message::Call(told) => {
                if let Some(calls) = &mut self.calls {
                    calls.update(told);
                }
            }
            Message::Waiting(apps) => self.apps = apps,
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Message>> {
        let (Some(lock), Some(face)) = (&self.lock, &self.face) else {
            return Vec::new();
        };
        self.outputs
            .iter()
            .map(|output| {
                let cards = self
                    .calls
                    .as_ref()
                    .and_then(|calls| calls.card(Message::Call))
                    .into_iter()
                    .chain(
                        self.media
                            .as_ref()
                            .and_then(|media| media.card(Message::Media)),
                    )
                    .chain(notifications::card_of(&self.apps))
                    .collect();
                let parts = Parts {
                    backdrop: self.backdrop(),
                    cards,
                    ..Parts::default()
                };
                lock_surface(lock, &output.name, face.view(output, Message::Face, parts))
            })
            .collect()
    }

    fn choices(&self, session: Choices) -> Choices {
        Choices {
            scheme: Scheme::Dark,
            ..session
        }
    }
}
