//! The phone: the modem followed as it comes and goes, its calls rung,
//! told and written into the records as they end, its text messages taken in
//! with no app open, and what apps and the lock screen ask of it answered
//! on the session bus as org.meridian.Phone.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use futures_util::StreamExt;
use meridian_loop::{
    Task,
    bus::{self, INTROSPECTABLE, Outbox, PEER, PROPERTIES, Refusal, Return, error},
};
use meridian_phone::{Call, INTERFACE, INTROSPECTION, PATH, State, Status};
use meridian_records::{Records, Way};
use zbus::{
    Connection, Message, MessageStream,
    fdo::DBusProxy,
    message::Type as MessageType,
    names::BusName,
    proxy::CacheProperties,
    zvariant::{OwnedValue, Value},
};

use crate::{
    locked,
    modem::{self, Modem},
    notices::{self, DIALER, MESSAGES, Notice},
    sound::{Asked, Heard, Now, Sound},
};

const AUDIO: &str = "org.meridian.Audio";
const AUDIO_PATH: &str = "/org/meridian/Audio";
const DAEMON: &str = "org.meridian.Daemon";
const RING: &str = "phone-incoming-call";

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

struct Live {
    call: Call,
    notice: Option<u32>,
    _state: Task,
}

struct Followed {
    modem: Modem,
    _added: Vec<Task>,
}

/// The phone's one object answers every call itself, on the loop's thread
/// in the order they come; replies and signals go out in the order they
/// are made.
pub struct Phone {
    session: Connection,
    outbox: Outbox,
    bus: DBusProxy<'static>,
    system: Option<Connection>,
    records: Records,
    modem: RefCell<Option<Followed>>,
    looked: Cell<u64>,
    calls: RefCell<Vec<Live>>,
    receiving: RefCell<HashMap<String, Task>>,
    sound: RefCell<Option<Sound>>,
    heard: Cell<Now>,
    ringing: Cell<bool>,
    locked: Cell<bool>,
    reading: RefCell<HashMap<String, String>>,
    texts_told: RefCell<HashMap<String, u32>>,
    missed_told: RefCell<HashMap<String, u32>>,
    allowed: RefCell<HashMap<String, bool>>,
    looking_up: RefCell<meridian_records::access::Lookups>,
    following: RefCell<Vec<Task>>,
}

impl Phone {
    /// Puts the phone on `session`, answering the calls in `calls`, read
    /// since before the name was taken and asking the bus over `lookup`
    /// who callers are, and starts following the modem on `system`, where
    /// there is a system bus.
    ///
    /// # Errors
    /// When the bus cannot be asked who callers are.
    pub async fn serve(
        session: &Connection,
        lookup: &Connection,
        system: Option<Connection>,
        calls: MessageStream,
    ) -> zbus::Result<Rc<Self>> {
        let bus = DBusProxy::builder(lookup)
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        let mut leaving = DBusProxy::builder(session)
            .cache_properties(CacheProperties::No)
            .build()
            .await?
            .receive_name_owner_changed()
            .await?;
        let phone = Rc::new(Self {
            session: session.clone(),
            outbox: Outbox::new(session),
            bus,
            records: Records::on(session),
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
            looking_up: RefCell::default(),
            following: RefCell::default(),
        });
        let weak = Rc::downgrade(&phone);
        let answering = Task::start(async move {
            let mut calls = calls;
            while let Some(message) = calls.next().await {
                let Some(phone) = weak.upgrade() else {
                    return;
                };
                if let Ok(message) = message {
                    phone.dispatch(message).await;
                }
            }
        });
        let weak = Rc::downgrade(&phone);
        let forgetting = Task::start(async move {
            while let Some(signal) = leaving.next().await {
                let (Some(phone), Ok(args)) = (weak.upgrade(), signal.args()) else {
                    continue;
                };
                if args.new_owner.is_none() {
                    phone.looking_up.borrow_mut().left(args.name.as_str());
                    phone.allowed.borrow_mut().remove(args.name.as_str());
                    phone.reading.borrow_mut().remove(args.name.as_str());
                }
            }
        });
        phone.following.borrow_mut().extend([answering, forgetting]);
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
        if let Some(system) = &self.system {
            let weak = Rc::downgrade(self);
            following.push(Modem::on_modems(system, move || {
                if let Some(phone) = weak.upgrade() {
                    phone.look_for_modem();
                }
            }));
            let weak = Rc::downgrade(self);
            following.push(locked::follow(system, move |locked| {
                if let Some(phone) = weak.upgrade() {
                    phone.lock_changed(locked);
                }
            }));
        }
        self.following.borrow_mut().extend(following);
        self.look_for_modem();
    }

    fn look_for_modem(self: &Rc<Self>) {
        let Some(system) = self.system.clone() else {
            return;
        };
        let look = self.looked.get() + 1;
        self.looked.set(look);
        let weak = Rc::downgrade(self);
        meridian_loop::spawn(async move {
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
        meridian_loop::spawn(async move {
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
            meridian_loop::spawn(async move {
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
            let session = self.session.clone();
            meridian_loop::spawn(async move {
                let answer = if rings {
                    session
                        .call_method(Some(DAEMON), AUDIO_PATH, Some(AUDIO), "Ring", &(RING,))
                        .await
                } else {
                    session
                        .call_method(Some(DAEMON), AUDIO_PATH, Some(AUDIO), "StopRinging", &())
                        .await
                };
                if let Err(error) = answer {
                    tracing::warn!("cannot ring or stop ringing: {error}");
                }
            });
        }
        self.outbox
            .signal(PATH, INTERFACE, "Changed", &(self.status().wire(),));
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
        meridian_loop::spawn(async move {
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
        meridian_loop::spawn(async move {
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
        meridian_loop::spawn(async move {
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
                notices::activate_action(&self.session, MESSAGES, "open", Value::from(number));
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
                meridian_loop::spawn(async move {
                    modem.accept(&call).await;
                });
                notices::activate(&self.session, DIALER);
            }
            "decline" => {
                meridian_loop::spawn(async move {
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
        meridian_loop::spawn(async move {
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
        meridian_loop::spawn(async move {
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
        meridian_loop::spawn(async move {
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

    async fn dispatch(self: &Rc<Self>, call: Message) {
        let header = call.header();
        if header.message_type() != MessageType::MethodCall {
            return;
        }
        let (Some(path), Some(member)) = (header.path(), header.member()) else {
            return;
        };
        let (path, member) = (path.as_str().to_owned(), member.as_str().to_owned());
        let interface = header
            .interface()
            .map_or("", |name| name.as_str())
            .to_owned();
        let sender = header.sender().map_or("", |name| name.as_str()).to_owned();
        drop(header);
        let answer = match interface.as_str() {
            PEER => bus::peer(&member),
            INTROSPECTABLE if member == "Introspect" => {
                Ok(Return::with((bus::introspect(&path, PATH, INTROSPECTION),)))
            }
            _ if path != PATH => Err((error::UNKNOWN_OBJECT, format!("no object {path}"))),
            PROPERTIES => match member.as_str() {
                "GetAll" => Ok(Return::with((HashMap::<String, OwnedValue>::new(),))),
                _ => Err((
                    error::UNKNOWN_PROPERTY,
                    "the phone has no properties".to_owned(),
                )),
            },
            interface => match bus::has_method(INTROSPECTION, interface, &member) {
                // Asked before it is answered and before any later call is
                // read: an answer awaited elsewhere could let a later call
                // of the same caller go first.
                Ok(()) if !self.may_use(&sender).await => Err((
                    error::ACCESS_DENIED,
                    "a sandboxed app has not been let use the phone".to_owned(),
                )),
                Ok(()) => {
                    self.asked(&sender, &member, call);
                    return;
                }
                Err(unknown) => Err(unknown),
            },
        };
        self.outbox.reply(&call, answer);
    }

    fn asked(self: &Rc<Self>, sender: &str, method: &str, call: Message) {
        let refuse = |why: &str| Err((error::FAILED, why.to_owned()));
        let modem = self.modem();
        let answer: Result<Return, Refusal> = match (method, modem) {
            ("Status", _) => Ok(Return::with((self.status().wire(),))),
            ("Reading", _) => bus::args::<(String,)>(&call).map(|(number,)| {
                let mut reading = self.reading.borrow_mut();
                if number.is_empty() {
                    reading.remove(sender);
                } else {
                    reading.insert(sender.to_owned(), number);
                }
                Return::empty()
            }),
            ("SetSpeaker" | "SetMuted", _) => {
                bus::args::<(bool,)>(&call).and_then(|(on,)| match &*self.sound.borrow() {
                    Some(sound) => {
                        sound.ask(if method == "SetSpeaker" {
                            Asked::Speaker(on)
                        } else {
                            Asked::Muted(on)
                        });
                        Ok(Return::empty())
                    }
                    None => refuse("there is no call"),
                })
            }
            ("Send", _) => match bus::args::<(String, String)>(&call) {
                Ok((number, text)) => {
                    let phone = Rc::clone(self);
                    meridian_loop::spawn(async move {
                        let sent = match Rc::clone(&phone).send(number, text).await {
                            Ok(id) => Ok(Return::with((id,))),
                            Err(why) => refuse(&format!("the text cannot be kept: {why}")),
                        };
                        phone.outbox.reply(&call, sent);
                    });
                    return;
                }
                Err(refused) => Err(refused),
            },
            (_, None) => refuse("there is no modem that makes calls"),
            (_, Some(modem)) => {
                self.ask_modem(method, call, modem);
                return;
            }
        };
        self.outbox.reply(&call, answer);
    }

    fn ask_modem(self: &Rc<Self>, method: &str, call: Message, modem: Modem) {
        let (first, second) = bus::body::<(String, String)>(&call)
            .or_else(|| bus::body::<(String,)>(&call).map(|(first,)| (first, String::new())))
            .unwrap_or_default();
        let (method, outbox) = (method.to_owned(), self.outbox.clone());
        meridian_loop::spawn(async move {
            let done = match method.as_str() {
                "Dial" => match modem.dial(first.trim()).await {
                    Some(dialled) => {
                        outbox.reply(&call, Ok(Return::with((dialled,))));
                        return;
                    }
                    None => false,
                },
                "Answer" => modem.accept(&first).await,
                "HangUp" => modem.hang_up(&first).await,
                "Swap" => modem.swap().await,
                "Tones" => modem.tones(&first, &second).await,
                _ => {
                    outbox.reply(
                        &call,
                        Err((error::UNKNOWN_METHOD, format!("no method {method}"))),
                    );
                    return;
                }
            };
            let answer = if done {
                Ok(Return::empty())
            } else {
                Err((error::FAILED, format!("the modem did not {method}")))
            };
            outbox.reply(&call, answer);
        });
    }

    async fn may_use(&self, sender: &str) -> bool {
        if let Some(&allowed) = self.allowed.borrow().get(sender) {
            return allowed;
        }
        let Ok(name) = BusName::try_from(sender) else {
            return false;
        };
        self.looking_up.borrow_mut().start(sender);
        let pid = self.bus.get_connection_unix_process_id(name).await;
        let here = self.looking_up.borrow_mut().end(sender);
        let Some(allowed) = allowed_from(&pid) else {
            return false;
        };
        if here {
            self.allowed.borrow_mut().insert(sender.to_owned(), allowed);
        }
        allowed && here
    }
}

fn allowed_from(pid: &zbus::fdo::Result<u32>) -> Option<bool> {
    match *pid {
        Err(zbus::fdo::Error::NameHasNoOwner(_)) => None,
        Ok(pid) => Some(!meridian_records::access::sandboxed(pid)),
        Err(_) => Some(false),
    }
}

#[cfg(test)]
mod tests {
    use super::allowed_from;

    #[test]
    fn a_caller_gone_from_the_bus_before_it_is_asked_about_is_not_kept() {
        let gone = zbus::fdo::Error::NameHasNoOwner(":1.9".to_owned());
        assert_eq!(allowed_from(&Err(gone)), None);
        let unanswered = zbus::fdo::Error::Failed("no answer".to_owned());
        assert_eq!(allowed_from(&Err(unanswered)), Some(false));
        assert_eq!(allowed_from(&Ok(std::process::id())), Some(true));
    }
}
