//! The phone: the modem followed as it comes and goes, its calls rung,
//! told and written into the records as they end, its text messages taken in
//! with no app open, and what apps and the lock screen ask of it answered
//! on the session bus as org.meridian.Phone.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use gio::{DBusConnection, DBusMethodInvocation};
use glib::{Variant, variant::ToVariant};
use meridian_phone::{Call, INTERFACE, INTROSPECTION, PATH, State, Status};
use meridian_records::{Records, Way};

use crate::{
    locked::Locked,
    modem::{self, Modem},
    notices::{self, DIALER, MESSAGES, Notice},
    sound::{Asked, Heard, Now, Sound},
};

const AUDIO: &str = "org.meridian.Audio";
const AUDIO_PATH: &str = "/org/meridian/Audio";
const DAEMON: &str = "org.meridian.Daemon";
const RING: &str = "phone-incoming-call";

fn now() -> i64 {
    glib::real_time() / 1_000_000
}

struct Live {
    call: Call,
    notice: Option<u32>,
    _state: gio::SignalSubscription,
}

struct Followed {
    modem: Modem,
    _added: Vec<gio::SignalSubscription>,
}

pub struct Phone {
    session: DBusConnection,
    system: Option<DBusConnection>,
    records: Records,
    modem: RefCell<Option<Followed>>,
    looked: Cell<u64>,
    calls: RefCell<Vec<Live>>,
    receiving: RefCell<HashMap<String, gio::SignalSubscription>>,
    sound: RefCell<Option<Sound>>,
    heard: Cell<Now>,
    ringing: Cell<bool>,
    locked: Cell<bool>,
    reading: RefCell<HashMap<String, String>>,
    texts_told: RefCell<HashMap<String, u32>>,
    missed_told: RefCell<HashMap<String, u32>>,
    allowed: RefCell<HashMap<String, bool>>,
    following: RefCell<Vec<gio::SignalSubscription>>,
    lock: RefCell<Option<Locked>>,
}

impl Phone {
    /// Puts the phone on `session` and starts following the modem on
    /// `system`, where there is a system bus.
    ///
    /// # Errors
    /// When the object cannot be registered.
    pub fn serve(
        session: &DBusConnection,
        system: Option<DBusConnection>,
    ) -> Result<Rc<Self>, glib::Error> {
        let records = zbus::blocking::Connection::session()
            .map(|connection| Records::on(connection.inner()))
            .map_err(|error| glib::Error::new(gio::IOErrorEnum::Failed, &error.to_string()))?;
        let phone = Rc::new(Self {
            session: session.clone(),
            records,
            system,
            modem: RefCell::default(),
            looked: Cell::new(0),
            calls: RefCell::default(),
            receiving: RefCell::default(),
            sound: RefCell::default(),
            heard: Cell::default(),
            ringing: Cell::new(false),
            locked: Cell::new(false),
            reading: RefCell::default(),
            texts_told: RefCell::default(),
            missed_told: RefCell::default(),
            allowed: RefCell::default(),
            following: RefCell::default(),
            lock: RefCell::default(),
        });
        let node = gio::DBusNodeInfo::for_xml(INTROSPECTION)?;
        let info = node
            .lookup_interface(INTERFACE)
            .ok_or_else(|| glib::Error::new(gio::IOErrorEnum::NotFound, INTERFACE))?;
        let weak = Rc::downgrade(&phone);
        session
            .register_object(PATH, &info)
            .method_call(move |_, sender, _, _, method, parameters, invocation| {
                if let Some(phone) = weak.upgrade() {
                    phone.asked(sender.unwrap_or_default(), method, &parameters, invocation);
                }
            })
            .build()?;
        phone.follow();
        Ok(phone)
    }

    fn follow(self: &Rc<Self>) {
        let mut following = Vec::new();
        let weak = Rc::downgrade(self);
        following.push(notices::on_action(&self.session, move |id, action| {
            if let Some(phone) = weak.upgrade() {
                phone.acted(id, &action);
            }
        }));
        let weak = Rc::downgrade(self);
        following.push(self.session.subscribe_to_signal(
            Some("org.freedesktop.DBus"),
            Some("org.freedesktop.DBus"),
            Some("NameOwnerChanged"),
            Some("/org/freedesktop/DBus"),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if let (Some(phone), Some((name, _, new))) = (
                    weak.upgrade(),
                    signal.parameters.get::<(String, String, String)>(),
                ) && new.is_empty()
                {
                    phone.allowed.borrow_mut().remove(&name);
                    phone.reading.borrow_mut().remove(&name);
                }
            },
        ));
        if let Some(system) = &self.system {
            let weak = Rc::downgrade(self);
            following.extend(Modem::on_modems(system, move || {
                if let Some(phone) = weak.upgrade() {
                    phone.look_for_modem();
                }
            }));
            let (weak, system) = (Rc::downgrade(self), system.clone());
            glib::spawn_future_local(async move {
                let followed = Locked::follow(&system, {
                    let weak = weak.clone();
                    move |locked| {
                        if let Some(phone) = weak.upgrade() {
                            phone.lock_changed(locked);
                        }
                    }
                })
                .await;
                if let Some(phone) = weak.upgrade() {
                    phone.lock.replace(followed);
                }
            });
        }
        self.following.replace(following);
        self.look_for_modem();
    }

    fn look_for_modem(self: &Rc<Self>) {
        let Some(system) = self.system.clone() else {
            return;
        };
        let look = self.looked.get() + 1;
        self.looked.set(look);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let found = Modem::find(&system).await;
            if let Some(phone) = weak.upgrade()
                && phone.looked.get() == look
            {
                phone.found(found);
            }
        });
    }

    fn found(self: &Rc<Self>, found: Option<Modem>) {
        let same = match (&*self.modem.borrow(), &found) {
            (Some(followed), Some(modem)) => {
                followed.modem.path() == modem.path()
                    && followed.modem.voice == modem.voice
                    && followed.modem.messaging == modem.messaging
            }
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        // The calls of a modem gone have ended with it.
        let gone: Vec<Live> = self.calls.borrow_mut().drain(..).collect();
        for live in gone {
            self.ended(live);
        }
        self.receiving.borrow_mut().clear();
        let Some(modem) = found else {
            self.modem.replace(None);
            self.changed();
            return;
        };
        let mut added = Vec::new();
        if modem.voice {
            let weak = Rc::downgrade(self);
            added.push(modem.on_call_added(move |path| {
                if let Some(phone) = weak.upgrade() {
                    phone.read_call(path);
                }
            }));
        }
        if modem.messaging {
            let weak = Rc::downgrade(self);
            added.push(modem.on_received(move |path| {
                if let Some(phone) = weak.upgrade() {
                    phone.read_sms(path);
                }
            }));
        }
        self.modem.replace(Some(Followed {
            modem: modem.clone(),
            _added: added,
        }));
        self.changed();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let calls = if modem.voice {
                modem.calls().await
            } else {
                Vec::new()
            };
            let messages = if modem.messaging {
                modem.messages().await
            } else {
                Vec::new()
            };
            let Some(phone) = weak.upgrade() else {
                return;
            };
            for call in calls {
                phone.follow_call(call);
            }
            for sms in messages {
                phone.take(sms);
            }
        });
    }

    fn modem(&self) -> Option<Modem> {
        self.modem
            .borrow()
            .as_ref()
            .map(|followed| followed.modem.clone())
    }

    fn status(&self) -> Status {
        let heard = self.heard.get();
        Status {
            modem: self
                .modem
                .borrow()
                .as_ref()
                .is_some_and(|followed| followed.modem.voice),
            calls: self
                .calls
                .borrow()
                .iter()
                .map(|live| live.call.clone())
                .collect(),
            can_speak: heard.can_speak,
            speaker: heard.speaker,
            can_mute: heard.can_mute,
            muted: heard.muted,
        }
    }

    fn changed(self: &Rc<Self>) {
        let calls = !self.calls.borrow().is_empty();
        if calls && self.sound.borrow().is_none() {
            let (told, heard) = async_channel::unbounded();
            let weak = Rc::downgrade(self);
            glib::spawn_future_local(async move {
                while let Ok(heard) = heard.recv().await {
                    let Some(phone) = weak.upgrade() else {
                        return;
                    };
                    phone.heard(&heard);
                }
            });
            self.sound.replace(Some(Sound::start(told)));
        } else if !calls && self.sound.borrow().is_some() {
            self.sound.replace(None);
            self.heard.set(Now::default());
        }
        let rings = self
            .calls
            .borrow()
            .iter()
            .any(|live| live.call.state == State::RingingIn);
        if rings != self.ringing.replace(rings) {
            let (method, parameters) = if rings {
                ("Ring", Some((RING,).to_variant()))
            } else {
                ("StopRinging", None)
            };
            self.session.call(
                Some(DAEMON),
                AUDIO_PATH,
                AUDIO,
                method,
                parameters.as_ref(),
                None,
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
                move |answer| {
                    if let Err(error) = answer {
                        tracing::warn!("cannot {method}: {error}");
                    }
                },
            );
        }
        let status = (self.status().wire(),).to_variant();
        if let Err(error) =
            self.session
                .emit_signal(None, PATH, INTERFACE, "Changed", Some(&status))
        {
            tracing::warn!("cannot tell how the phone changed: {error}");
        }
    }

    fn heard(self: &Rc<Self>, heard: &Heard) {
        match *heard {
            Heard::Now(now) => self.heard.set(now),
            // The call goes on without the sound server, as its speech never
            // passes through it.
            Heard::Lost(_) => self.heard.set(Now::default()),
        }
        self.changed();
    }

    fn read_call(self: &Rc<Self>, path: String) {
        let Some(modem) = self.modem() else {
            return;
        };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            if let (Some(call), Some(phone)) = (modem.read_call(&path).await, weak.upgrade()) {
                phone.follow_call(call);
            }
        });
    }

    fn follow_call(self: &Rc<Self>, call: modem::Call) {
        let Some(modem) = self.modem() else {
            return;
        };
        if call.state == State::Ended
            || self
                .calls
                .borrow()
                .iter()
                .any(|live| live.call.id == call.path)
        {
            return;
        }
        let (weak, path) = (Rc::downgrade(self), call.path.clone());
        let watched = modem.on_call_state(&call.path, move |state| {
            if let Some(phone) = weak.upgrade() {
                phone.state(&path, state);
            }
        });
        let began = now();
        let live = Live {
            call: Call {
                id: call.path.clone(),
                number: call.number,
                incoming: call.incoming,
                state: call.state,
                began,
                answered: (call.state == State::Active).then_some(began),
            },
            notice: None,
            _state: watched,
        };
        let rings = live.call.state.rings();
        let told = live.call.clone();
        self.calls.borrow_mut().push(live);
        // Read again, for a change between the first read and following it.
        let (weak, path) = (Rc::downgrade(self), call.path);
        glib::spawn_future_local(async move {
            if let (Some(call), Some(phone)) = (modem.read_call(&path).await, weak.upgrade()) {
                phone.state(&path, call.state);
            }
        });
        if rings {
            self.ring(&told);
        }
        self.changed();
    }

    fn ring(self: &Rc<Self>, call: &Call) {
        if !self.locked.get() {
            notices::activate(&self.session, DIALER);
        }
        let (weak, call) = (Rc::downgrade(self), call.clone());
        glib::spawn_future_local(async move {
            let Some(phone) = weak.upgrade() else {
                return;
            };
            let caller = phone.name_of(&call.number).await;
            let notice = Notice {
                app: DIALER,
                app_name: "Dialer",
                icon: "call-start",
                summary: &caller,
                body: "Calling",
                category: "call.incoming",
                actions: &[("decline", "Decline"), ("answer", "Answer")],
                ringing: true,
            };
            let Some(id) = notices::notify(&phone.session, &notice, 0).await else {
                return;
            };
            let mut calls = phone.calls.borrow_mut();
            match calls.iter_mut().find(|live| live.call.id == call.id) {
                Some(live) if live.call.state.rings() => live.notice = Some(id),
                // Answered, declined or gone while it was being told.
                _ => notices::close(&phone.session, id),
            }
        });
    }

    async fn name_of(&self, number: &str) -> String {
        match self.records.named(number).await {
            Ok(Some(named)) => named.name,
            Ok(None) => number.to_owned(),
            Err(error) => {
                tracing::warn!("cannot read whose number {number} is: {error}");
                number.to_owned()
            }
        }
    }

    fn state(self: &Rc<Self>, path: &str, state: State) {
        let mut calls = self.calls.borrow_mut();
        let Some(at) = calls.iter().position(|live| live.call.id == path) else {
            return;
        };
        let live = &mut calls[at];
        if live.call.state == state {
            return;
        }
        live.call.state = state;
        if !state.rings()
            && let Some(id) = live.notice.take()
        {
            notices::close(&self.session, id);
        }
        if state == State::Active && live.call.answered.is_none() {
            live.call.answered = Some(now());
        }
        if state == State::Ended {
            let live = calls.remove(at);
            drop(calls);
            self.ended(live);
        } else {
            drop(calls);
        }
        self.changed();
    }

    fn ended(self: &Rc<Self>, live: Live) {
        if let Some(id) = live.notice {
            notices::close(&self.session, id);
        }
        let call = live.call;
        let way = match (call.incoming, call.answered) {
            (false, _) => Way::Outgoing,
            (true, Some(_)) => Way::Incoming,
            (true, None) => Way::Missed,
        };
        let talked = call.answered.map_or(0, |answered| now() - answered);
        let (weak, modem) = (Rc::downgrade(self), self.modem());
        glib::spawn_future_local(async move {
            if let Some(modem) = modem {
                modem.forget_call(&call.id).await;
            }
            let Some(phone) = weak.upgrade() else {
                return;
            };
            if let Err(error) = phone
                .records
                .add_call(&call.number, way, call.began, talked)
                .await
            {
                tracing::warn!("cannot keep a call with {}: {error}", call.number);
            }
            if way == Way::Missed {
                phone.tell_missed(&call.number).await;
            }
        });
    }

    async fn tell_missed(&self, number: &str) {
        let caller = self.name_of(number).await;
        let notice = Notice {
            app: DIALER,
            app_name: "Dialer",
            icon: "call-missed",
            summary: "Missed Call",
            body: &caller,
            category: "call.missed",
            actions: &[],
            ringing: false,
        };
        let replaces = self.missed_told.borrow().get(number).copied().unwrap_or(0);
        if let Some(id) = notices::notify(&self.session, &notice, replaces).await {
            self.missed_told.borrow_mut().insert(number.to_owned(), id);
        }
    }

    fn acted(self: &Rc<Self>, id: u32, action: &str) {
        if let Some(number) = self
            .texts_told
            .borrow()
            .iter()
            .find_map(|(number, told)| (*told == id).then(|| number.clone()))
        {
            if action == "default" {
                notices::activate_action(&self.session, MESSAGES, "open", &number.to_variant());
            }
            return;
        }
        let Some(call) = self
            .calls
            .borrow()
            .iter()
            .find(|live| live.notice == Some(id))
            .map(|live| live.call.id.clone())
        else {
            return;
        };
        let Some(modem) = self.modem() else {
            return;
        };
        match action {
            "answer" => {
                glib::spawn_future_local(async move {
                    modem.accept(&call).await;
                });
                notices::activate(&self.session, DIALER);
            }
            "decline" => {
                glib::spawn_future_local(async move {
                    modem.hang_up(&call).await;
                });
            }
            _ => {}
        }
    }

    fn lock_changed(self: &Rc<Self>, locked: bool) {
        let was = self.locked.replace(locked);
        // Unlocked during a call, the lock screen hands it to the Dialer.
        if was && !locked && !self.calls.borrow().is_empty() {
            notices::activate(&self.session, DIALER);
        }
    }

    fn read_sms(self: &Rc<Self>, path: String) {
        let Some(modem) = self.modem() else {
            return;
        };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            if let (Some(sms), Some(phone)) = (modem.sms(&path).await, weak.upgrade()) {
                phone.take(sms);
            }
        });
    }

    fn take(self: &Rc<Self>, sms: modem::Sms) {
        let Some(modem) = self.modem() else {
            return;
        };
        if !sms.received {
            if self.receiving.borrow().contains_key(&sms.path) {
                return;
            }
            let (weak, path) = (Rc::downgrade(self), sms.path.clone());
            let waiting = modem.on_sms_changed(&sms.path, move || {
                if let Some(phone) = weak.upgrade() {
                    phone.read_sms(path.clone());
                }
            });
            self.receiving.borrow_mut().insert(sms.path, waiting);
            return;
        }
        self.receiving.borrow_mut().remove(&sms.path);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(phone) = weak.upgrade() else {
                return;
            };
            let kept = phone
                .records
                .add_text(
                    &sms.number,
                    &sms.text,
                    sms.at,
                    meridian_records::State::Received,
                )
                .await;
            match kept {
                Ok((_, added)) => {
                    modem.delete(&sms.path).await;
                    if added
                        && !phone
                            .reading
                            .borrow()
                            .values()
                            .any(|number| *number == sms.number)
                    {
                        phone.tell_text(&sms).await;
                    }
                }
                // Left on the modem, to be taken in once the records service answers.
                Err(error) => tracing::warn!("cannot keep a text from {}: {error}", sms.number),
            }
        });
    }

    async fn tell_text(&self, sms: &modem::Sms) {
        let sender = self.name_of(&sms.number).await;
        let notice = Notice {
            app: MESSAGES,
            app_name: "Messages",
            icon: "mail-message-new",
            summary: &sender,
            body: &sms.text,
            category: "im.received",
            actions: &[("default", "Open")],
            ringing: false,
        };
        let replaces = self
            .texts_told
            .borrow()
            .get(&sms.number)
            .copied()
            .unwrap_or(0);
        if let Some(id) = notices::notify(&self.session, &notice, replaces).await {
            self.texts_told.borrow_mut().insert(sms.number.clone(), id);
        }
    }

    async fn send(self: Rc<Self>, number: String, text: String) -> Result<i64, String> {
        let (id, _) = self
            .records
            .add_text(&number, &text, now(), meridian_records::State::Sending)
            .await
            .map_err(|error| error.to_string())?;
        let modem = self.modem().filter(|modem| modem.messaging);
        let weak = Rc::downgrade(&self);
        glib::spawn_future_local(async move {
            let sent = match modem {
                Some(modem) => modem.send(&number, &text).await,
                None => false,
            };
            let state = if sent {
                meridian_records::State::Sent
            } else {
                meridian_records::State::Failed
            };
            if let Some(phone) = weak.upgrade()
                && let Err(error) = phone.records.set_text_state(id, state).await
            {
                tracing::warn!("cannot tell a text to {number} {state:?}: {error}");
            }
        });
        Ok(id)
    }

    fn asked(
        self: &Rc<Self>,
        sender: &str,
        method: &str,
        parameters: &Variant,
        invocation: DBusMethodInvocation,
    ) {
        if !self.may_use(sender) {
            invocation.return_dbus_error(
                "org.freedesktop.DBus.Error.AccessDenied",
                "a sandboxed app has not been let use the phone",
            );
            return;
        }
        let refuse = |invocation: DBusMethodInvocation, why: &str| {
            invocation.return_gerror(glib::Error::new(gio::DBusError::Failed, why));
        };
        let modem = self.modem();
        match (method, modem) {
            ("Status", _) => invocation.return_value(Some(&(self.status().wire(),).to_variant())),
            ("Reading", _) => {
                let (number,): (String,) = parameters.get().unwrap_or_default();
                let mut reading = self.reading.borrow_mut();
                if number.is_empty() {
                    reading.remove(sender);
                } else {
                    reading.insert(sender.to_owned(), number);
                }
                invocation.return_value(None);
            }
            ("SetSpeaker" | "SetMuted", _) => {
                let (on,): (bool,) = parameters.get().unwrap_or_default();
                match &*self.sound.borrow() {
                    Some(sound) => {
                        sound.ask(if method == "SetSpeaker" {
                            Asked::Speaker(on)
                        } else {
                            Asked::Muted(on)
                        });
                        invocation.return_value(None);
                    }
                    None => refuse(invocation, "there is no call"),
                }
            }
            ("Send", _) => {
                let Some((number, text)) = parameters.get::<(String, String)>() else {
                    refuse(invocation, "Send takes a number and a text");
                    return;
                };
                let phone = Rc::clone(self);
                glib::spawn_future_local(async move {
                    match phone.send(number, text).await {
                        Ok(id) => invocation.return_value(Some(&(id,).to_variant())),
                        Err(why) => refuse(invocation, &format!("the text cannot be kept: {why}")),
                    }
                });
            }
            (_, None) => refuse(invocation, "there is no modem that makes calls"),
            (_, Some(modem)) => Self::ask_modem(method, parameters, modem, invocation),
        }
    }

    fn ask_modem(
        method: &str,
        parameters: &Variant,
        modem: Modem,
        invocation: DBusMethodInvocation,
    ) {
        let (first, second) = match parameters.n_children() {
            0 => (String::new(), String::new()),
            1 => (parameters.child_get::<String>(0), String::new()),
            _ => (
                parameters.child_get::<String>(0),
                parameters.child_get::<String>(1),
            ),
        };
        let method = method.to_owned();
        glib::spawn_future_local(async move {
            let done = match method.as_str() {
                "Dial" => {
                    if let Some(call) = modem.dial(first.trim()).await {
                        invocation.return_value(Some(&(call,).to_variant()));
                        return;
                    }
                    false
                }
                "Answer" => modem.accept(&first).await,
                "HangUp" => modem.hang_up(&first).await,
                "Swap" => modem.swap().await,
                "Tones" => modem.tones(&first, &second).await,
                _ => {
                    invocation.return_gerror(glib::Error::new(
                        gio::DBusError::UnknownMethod,
                        &format!("no method {method}"),
                    ));
                    return;
                }
            };
            if done {
                invocation.return_value(None);
            } else {
                invocation.return_gerror(glib::Error::new(
                    gio::DBusError::Failed,
                    &format!("the modem did not {method}"),
                ));
            }
        });
    }

    fn may_use(&self, sender: &str) -> bool {
        if let Some(&allowed) = self.allowed.borrow().get(sender) {
            return allowed;
        }
        // Asked once a caller, and in order: an answer awaited could let a
        // later call of the same caller go first.
        let pid = self
            .session
            .call_sync(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "GetConnectionUnixProcessID",
                Some(&(sender,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .ok()
            .and_then(|reply| reply.get::<(u32,)>())
            .map(|(pid,)| pid);
        let allowed = pid.is_some_and(|pid| !meridian_records::access::sandboxed(pid));
        self.allowed.borrow_mut().insert(sender.to_owned(), allowed);
        allowed
    }
}
