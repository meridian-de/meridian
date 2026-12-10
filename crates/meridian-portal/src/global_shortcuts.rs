//! org.freedesktop.impl.portal.GlobalShortcuts: shortcuts an app has work
//! whatever window has the keyboard. The user is asked once which an app
//! may have; what they allow is kept with Meridian's keybindings, where
//! Settings changes it, and the compositor takes the keys from the session.

use meridian_locale::tr;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::{Rc, Weak},
    sync::{Arc, Mutex},
};

use futures_channel::{mpsc, oneshot};
use futures_util::StreamExt;
use meridian_config::{
    Group, Store,
    groups::{self, AppShortcut},
};
use meridian_toolkit::accelerator;
use zbus::zvariant::{ObjectPath, OwnedObjectPath};

use crate::{
    options,
    portal::{self, Bus, Call, OBJECT_PATH, Properties, Refusal, Registration, Response, Return},
    protocols::shortcuts::meridian_shortcut_v1::{self, MeridianShortcutV1},
    question::{self, Extra, Question, Text},
    request::Request,
    session,
    wayland::{Sink, Wayland},
};

const NAME: &str = "org.freedesktop.impl.portal.GlobalShortcuts";
const INTERFACE: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.GlobalShortcuts">
    <method name="CreateSession">
      <arg type="o" name="handle" direction="in"/>
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="BindShortcuts">
      <arg type="o" name="handle" direction="in"/>
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="a(sa{sv})" name="shortcuts" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="ListShortcuts">
      <arg type="o" name="handle" direction="in"/>
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="ConfigureShortcuts">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
    </method>
    <signal name="Activated">
      <arg type="o" name="session_handle" direction="out"/>
      <arg type="s" name="shortcut_id" direction="out"/>
      <arg type="t" name="timestamp" direction="out"/>
      <arg type="a{sv}" name="options" direction="out"/>
    </signal>
    <signal name="Deactivated">
      <arg type="o" name="session_handle" direction="out"/>
      <arg type="s" name="shortcut_id" direction="out"/>
      <arg type="t" name="timestamp" direction="out"/>
      <arg type="a{sv}" name="options" direction="out"/>
    </signal>
    <signal name="ShortcutsChanged">
      <arg type="o" name="session_handle" direction="out"/>
      <arg type="a(sa{sv})" name="shortcuts" direction="out"/>
    </signal>
    <property name="version" type="u" access="read"/>
  </interface>
</node>"#;
const VERSION: u32 = 2;

type Described = Vec<(String, Properties)>;

enum Approval {
    Granted(Vec<(String, String)>),
    Refused(Response),
}

struct Asked {
    id: String,
    description: String,
    preferred: Option<String>,
}

struct Held {
    id: String,
    description: String,
    accelerator: String,
    shortcut: Option<MeridianShortcutV1>,
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Some(shortcut) = self.shortcut.take() {
            shortcut.destroy();
        }
    }
}

struct AppSession {
    path: String,
    app_id: String,
    held: RefCell<Vec<Held>>,
    bound: Arc<Mutex<Vec<String>>>,
    presses: mpsc::UnboundedSender<(String, bool, u32)>,
    cancel_bind: RefCell<Vec<oneshot::Sender<()>>>,
    _registration: session::Exported,
    _listening: meridian_loop::Task,
}

impl AppSession {
    fn on_close(&self) -> oneshot::Receiver<()> {
        let (sender, receiver) = oneshot::channel();
        let mut cancel_bind = self.cancel_bind.borrow_mut();
        cancel_bind.retain(|existing| !existing.is_canceled());
        cancel_bind.push(sender);
        receiver
    }

    fn cancel_pending_binds(&self) {
        for cancel in self.cancel_bind.borrow_mut().drain(..) {
            let _ = cancel.send(());
        }
    }
    fn described(&self) -> Described {
        let bound = self.bound.lock().expect("the bound shortcuts");
        self.held
            .borrow()
            .iter()
            .map(|held| {
                let trigger = if bound.contains(&held.id) {
                    accelerator::label(&held.accelerator)
                } else {
                    String::new()
                };
                let details = Properties::from([
                    (
                        "description".to_owned(),
                        portal::owned(held.description.as_str()),
                    ),
                    ("trigger_description".to_owned(), portal::owned(trigger)),
                ]);
                (held.id.clone(), details)
            })
            .collect()
    }

    fn results(&self) -> portal::Results {
        portal::Results::from([("shortcuts".to_owned(), portal::owned(self.described()))])
    }
}

pub struct GlobalShortcuts {
    _registration: Registration,
    _shortcuts: Rc<Shortcuts>,
}

struct Shortcuts {
    bus: Bus,
    wayland: Option<Rc<Wayland>>,
    sessions: RefCell<HashMap<String, Rc<AppSession>>>,
    weak: Weak<Self>,
}

impl GlobalShortcuts {
    pub fn export(bus: &Bus, wayland: Option<&Rc<Wayland>>) -> Result<Self, Refusal> {
        let shortcuts = Rc::new_cyclic(|weak| Shortcuts {
            bus: bus.clone(),
            wayland: wayland.cloned(),
            sessions: RefCell::default(),
            weak: weak.clone(),
        });
        let weak = Rc::downgrade(&shortcuts);
        let following =
            meridian_loop::follow(&Store::desktop(), &[groups::Shortcuts::NAME], move |_| {
                if let Some(shortcuts) = weak.upgrade() {
                    shortcuts.follow_kept();
                }
            });
        if let Some(following) = following {
            following.keep();
        }
        let answering = Rc::clone(&shortcuts);
        let registration = bus.register(
            OBJECT_PATH,
            (NAME, INTERFACE),
            portal::version(VERSION),
            move |call| answering.answer(call),
        )?;
        Ok(Self {
            _registration: registration,
            _shortcuts: shortcuts,
        })
    }
}

impl Shortcuts {
    fn answer(&self, call: Call) {
        let method = call.member();
        let answered = match method.as_str() {
            "CreateSession" => call
                .args::<(OwnedObjectPath, OwnedObjectPath, String, Properties)>()
                .and_then(|(_, path, app_id, _)| self.create(path.as_str(), app_id, call.sender()))
                .map(|()| portal::response(Response::Success, portal::Results::new())),
            "BindShortcuts" => {
                type Arguments = (
                    OwnedObjectPath,
                    OwnedObjectPath,
                    Vec<(String, Properties)>,
                    String,
                    Properties,
                );
                match call.args::<Arguments>() {
                    Ok((handle, path, asked, parent_window, _)) => {
                        let Some(shortcuts) = self.weak.upgrade() else {
                            return;
                        };
                        let asked = asked.into_iter().map(asked_of).collect();
                        meridian_loop::spawn(async move {
                            let answer = shortcuts
                                .bind(handle.as_str(), path.as_str(), asked, &parent_window)
                                .await;
                            call.reply(answer);
                        });
                        return;
                    }
                    Err(refused) => Err(refused),
                }
            }
            "ListShortcuts" => call
                .args::<(OwnedObjectPath, OwnedObjectPath)>()
                .and_then(|(_, path)| self.session(path.as_str()))
                .map(|session| portal::response(Response::Success, session.results())),
            "ConfigureShortcuts" => {
                open_settings();
                Ok(Return::empty())
            }
            _ => Err(portal::unknown_method(&method)),
        };
        call.reply(answered);
    }

    fn session(&self, path: &str) -> Result<Rc<AppSession>, Refusal> {
        self.sessions
            .borrow()
            .get(path)
            .cloned()
            .ok_or_else(|| portal::denied(format!("no global shortcuts session at {path}")))
    }

    fn is_active(&self, session: &Rc<AppSession>) -> bool {
        self.sessions
            .borrow()
            .get(&session.path)
            .is_some_and(|held| Rc::ptr_eq(held, session))
    }

    fn create(&self, path: &str, app_id: String, owner: Option<String>) -> Result<(), Refusal> {
        if self.sessions.borrow().contains_key(path) {
            return Err(portal::invalid(format!(
                "there is already a session at {path}"
            )));
        }
        let weak = self.weak.clone();
        let registration = session::export(&self.bus, path, owner, move |path| {
            if let Some(shortcuts) = weak.upgrade() {
                if let Some(session) = shortcuts.sessions.borrow_mut().remove(path) {
                    session.cancel_pending_binds();
                    drop(session);
                }
                if let Some(wayland) = &shortcuts.wayland {
                    wayland.flush();
                }
            }
        })?;
        let (presses, mut heard) = mpsc::unbounded::<(String, bool, u32)>();
        let (bus, signalled) = (self.bus.clone(), path.to_owned());
        let listening = meridian_loop::Task::start(async move {
            while let Some((id, down, time)) = heard.next().await {
                let signal = if down { "Activated" } else { "Deactivated" };
                let session = ObjectPath::try_from(signalled.as_str()).expect("a session's path");
                bus.emit(
                    OBJECT_PATH,
                    NAME,
                    signal,
                    &(session, id, u64::from(time), Properties::new()),
                );
            }
        });
        self.sessions.borrow_mut().insert(
            path.to_owned(),
            Rc::new(AppSession {
                path: path.to_owned(),
                app_id,
                held: RefCell::default(),
                bound: Arc::default(),
                presses,
                cancel_bind: RefCell::default(),
                _registration: registration,
                _listening: listening,
            }),
        );
        Ok(())
    }

    fn kept() -> Vec<AppShortcut> {
        Store::desktop().get::<groups::Shortcuts>().apps
    }

    async fn approve_shortcuts(
        &self,
        handle: &str,
        session: &Rc<AppSession>,
        kept: &[AppShortcut],
        unseen: &[&Asked],
        parent_window: &str,
    ) -> Result<Approval, Refusal> {
        if !question::can_ask() {
            return Ok(Approval::Refused(Response::Other));
        }
        let taken: Vec<&str> = kept
            .iter()
            .filter(|kept| kept.app_id != session.app_id)
            .map(|kept| kept.accelerator.as_str())
            .collect();
        let proposed: Vec<(&Asked, String)> = unseen
            .iter()
            .map(|asked| {
                let accelerator = asked
                    .preferred
                    .clone()
                    .filter(|preferred| !taken.contains(&preferred.as_str()))
                    .unwrap_or_default();
                (*asked, accelerator)
            })
            .collect();
        let mut request = Request::export(&self.bus, handle)?;
        let closed = session.on_close();
        let granted = request
            .unless_closed_or(closed, ask(&session.app_id, &proposed, parent_window))
            .await;
        if granted != Some(true) || !self.is_active(session) {
            return Ok(Approval::Refused(Response::Cancelled));
        }
        if !session.app_id.is_empty() {
            save_allowed(&session.app_id, &proposed).await;
            if !self.is_active(session) {
                return Ok(Approval::Refused(Response::Cancelled));
            }
        }
        Ok(Approval::Granted(
            proposed
                .into_iter()
                .map(|(asked, accelerator)| (asked.id.clone(), accelerator))
                .collect(),
        ))
    }

    async fn bind(
        &self,
        handle: &str,
        path: &str,
        mut asked: Vec<Asked>,
        parent_window: &str,
    ) -> Result<Return, Refusal> {
        let session = self.session(path)?;
        let Some(wayland) = self.wayland.clone() else {
            return Ok(portal::response(Response::Other, portal::Results::new()));
        };
        let mut seen = HashSet::new();
        asked.retain(|item| seen.insert(item.id.clone()));
        let kept = Self::kept();
        let remembers = !session.app_id.is_empty();
        let mut chosen: HashMap<String, String> = kept
            .iter()
            .filter(|kept| remembers && kept.app_id == session.app_id)
            .map(|kept| (kept.id.clone(), kept.accelerator.clone()))
            .collect();
        let unseen: Vec<&Asked> = asked
            .iter()
            .filter(|asked| !chosen.contains_key(&asked.id))
            .collect();
        if !unseen.is_empty() {
            match self
                .approve_shortcuts(handle, &session, &kept, &unseen, parent_window)
                .await?
            {
                Approval::Granted(approved) => chosen.extend(approved),
                Approval::Refused(response) => {
                    return Ok(portal::response(response, portal::Results::new()));
                }
            }
        }
        if !self.is_active(&session) {
            return Ok(portal::response(
                Response::Cancelled,
                portal::Results::new(),
            ));
        }
        let held = asked
            .into_iter()
            .map(|asked| Held {
                accelerator: chosen.remove(&asked.id).unwrap_or_default(),
                id: asked.id,
                description: asked.description,
                shortcut: None,
            })
            .collect();
        session.held.replace(held);
        take_keys(&wayland, &session, |_| true).await;
        if !self.is_active(&session) {
            session.held.borrow_mut().clear();
            wayland.flush();
            return Ok(portal::response(
                Response::Cancelled,
                portal::Results::new(),
            ));
        }
        Ok(portal::response(Response::Success, session.results()))
    }

    fn follow_kept(&self) {
        let Some(wayland) = self.wayland.clone() else {
            return;
        };
        let kept = Self::kept();
        let sessions: Vec<Rc<AppSession>> = self.sessions.borrow().values().cloned().collect();
        for session in sessions {
            let mut changed = Vec::new();
            for held in session.held.borrow_mut().iter_mut() {
                let accelerator = kept
                    .iter()
                    .find(|kept| kept.app_id == session.app_id && kept.id == held.id)
                    .map(|kept| &kept.accelerator);
                if let Some(accelerator) = accelerator.filter(|&kept| *kept != held.accelerator) {
                    held.accelerator.clone_from(accelerator);
                    changed.push(held.id.clone());
                }
            }
            if changed.is_empty() {
                continue;
            }
            let (bus, wayland) = (self.bus.clone(), Rc::clone(&wayland));
            meridian_loop::spawn(async move {
                take_keys(&wayland, &session, |id| {
                    changed.iter().any(|changed| changed == id)
                })
                .await;
                let path = ObjectPath::try_from(session.path.as_str()).expect("a session's path");
                bus.emit(
                    OBJECT_PATH,
                    NAME,
                    "ShortcutsChanged",
                    &(path, session.described()),
                );
            });
        }
    }
}

async fn take_keys(wayland: &Wayland, session: &AppSession, which: impl Fn(&str) -> bool) {
    for held in session.held.borrow_mut().iter_mut() {
        if !which(&held.id) {
            continue;
        }
        if let Some(shortcut) = held.shortcut.take() {
            shortcut.destroy();
        }
        let id = held.id.clone();
        session
            .bound
            .lock()
            .expect("the bound shortcuts")
            .retain(|bound| *bound != id);
        if held.accelerator.is_empty() {
            continue;
        }
        let (bound, presses) = (Arc::clone(&session.bound), session.presses.clone());
        held.shortcut = wayland.bind_shortcut(
            &held.accelerator,
            Sink::new(move |event| match event {
                meridian_shortcut_v1::Event::Bound => {
                    bound.lock().expect("the bound shortcuts").push(id.clone());
                }
                meridian_shortcut_v1::Event::Pressed { time } => {
                    let _ = presses.unbounded_send((id.clone(), true, time));
                }
                meridian_shortcut_v1::Event::Released { time } => {
                    let _ = presses.unbounded_send((id.clone(), false, time));
                }
                _ => {}
            }),
        );
    }
    let (sink, mut answered) = Sink::channel();
    wayland.sync(sink);
    answered.next().await;
}

async fn save_allowed(app_id: &str, proposed: &[(&Asked, String)]) {
    let allowed: Vec<AppShortcut> = proposed
        .iter()
        .map(|(asked, accelerator)| AppShortcut {
            app_id: app_id.to_owned(),
            id: asked.id.clone(),
            description: asked.description.clone(),
            accelerator: accelerator.clone(),
        })
        .collect();
    let kept = meridian_loop::off_thread(move || {
        Store::desktop().update(|shortcuts: &mut groups::Shortcuts| {
            for entry in allowed {
                if !shortcuts
                    .apps
                    .iter()
                    .any(|existing| existing.app_id == entry.app_id && existing.id == entry.id)
                {
                    shortcuts.apps.push(entry);
                }
            }
        })
    })
    .await;
    match kept {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => tracing::warn!("cannot keep the shortcuts allowed: {error}"),
        Err(_) => tracing::warn!("saving allowed shortcuts panicked"),
    }
}

async fn ask(app_id: &str, proposed: &[(&Asked, String)], parent_window: &str) -> bool {
    let shortcuts = proposed
        .iter()
        .map(|(asked, accelerator)| {
            let keys = (!accelerator.is_empty()).then(|| accelerator::label(accelerator));
            (asked.description.clone(), keys)
        })
        .collect();
    let text = Text {
        title: tr!("shortcuts"),
        subtitle: tr!("allow-shortcuts-in-every-app"),
        body: tr!(
            "app-wants-these-shortcuts-to-work",
            app = &question::app_name(app_id)
        ),
        deny_label: tr!("dont-allow"),
        grant_label: tr!("allow"),
        icon: "preferences-desktop-keyboard-shortcuts-symbolic".to_owned(),
        modal: true,
    };
    let mut question = Question::new(
        &text,
        Vec::new(),
        Extra::Shortcuts(shortcuts),
        parent_window,
    );
    question.answer().await.granted
}

fn asked_of((id, details): (String, Properties)) -> Asked {
    Asked {
        description: options::text(&details, "description"),
        preferred: accelerator_of(&options::text(&details, "preferred_trigger")),
        id,
    }
}

fn accelerator_of(trigger: &str) -> Option<String> {
    let text = if trigger.starts_with('<') {
        trigger.to_owned()
    } else {
        let mut parts: Vec<&str> = trigger.split('+').map(str::trim).collect();
        let key = parts.pop().filter(|key| !key.is_empty())?;
        let mut text = String::new();
        for modifier in parts {
            text.push_str(match modifier.to_ascii_uppercase().as_str() {
                "SHIFT" => "<Shift>",
                "CTRL" | "CONTROL" => "<Control>",
                "ALT" => "<Alt>",
                "LOGO" | "SUPER" => "<Super>",
                "NUM" => "",
                _ => return None,
            });
        }
        text.push_str(key);
        text
    };
    accelerator::canonical(&text)
}

fn open_settings() {
    let mut command = std::process::Command::new("meridian-settings");
    command.arg("shortcuts");
    for name in meridian_watchdog::VARIABLES {
        command.env_remove(name);
    }
    meridian_loop::unblock_signals(&mut command);
    if let Err(error) = async_process::Command::from(command).spawn() {
        tracing::warn!("cannot open Settings at the shortcuts: {error}");
    }
}
