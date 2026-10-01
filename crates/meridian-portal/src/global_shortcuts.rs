//! org.freedesktop.impl.portal.GlobalShortcuts: shortcuts an app has work
//! whatever window has the keyboard. The user is asked once which an app
//! may have; what they allow is kept with Meridian's keybindings, where
//! Settings changes it, and the compositor takes the keys from the session.

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc, Weak},
    sync::{Arc, Mutex},
};

use adw::prelude::*;
use futures_channel::mpsc;
use futures_util::StreamExt;
use gio::{DBusConnection, DBusMethodInvocation};
use glib::{Variant, VariantDict, variant::ObjectPath};

use crate::{
    LOG_DOMAIN,
    portal::{self, OBJECT_PATH, Registration, Response},
    protocols::shortcuts::meridian_shortcut_v1::{self, MeridianShortcutV1},
    question::{self, Question, Text},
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
const SCHEMA: &str = "org.meridian.keybindings";
const KEY: &str = "app-shortcuts";

type Kept = (String, String, String, String);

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
    _registration: Registration,
    listening: glib::JoinHandle<()>,
}

impl Drop for AppSession {
    fn drop(&mut self) {
        self.listening.abort();
    }
}

impl AppSession {
    fn described(&self) -> Variant {
        let bound = self.bound.lock().expect("the bound shortcuts");
        let shortcuts: Vec<(String, VariantDict)> = self
            .held
            .borrow()
            .iter()
            .map(|held| {
                let details = VariantDict::new(None);
                details.insert("description", &held.description);
                let trigger = if bound.contains(&held.id) {
                    label(&held.accelerator)
                } else {
                    String::new()
                };
                details.insert("trigger_description", trigger);
                (held.id.clone(), details)
            })
            .collect();
        shortcuts.to_variant()
    }
}

pub struct GlobalShortcuts {
    _registration: Registration,
    _shortcuts: Rc<Shortcuts>,
}

struct Shortcuts {
    connection: DBusConnection,
    wayland: Option<Rc<Wayland>>,
    settings: Option<gio::Settings>,
    sessions: RefCell<HashMap<String, Rc<AppSession>>>,
    weak: Weak<Self>,
}

impl GlobalShortcuts {
    pub fn export(
        connection: &DBusConnection,
        wayland: Option<&Rc<Wayland>>,
    ) -> Result<Self, glib::Error> {
        let settings = gio::SettingsSchemaSource::default()
            .and_then(|source| source.lookup(SCHEMA, true))
            .filter(|schema| schema.has_key(KEY))
            .map(|_| gio::Settings::new(SCHEMA));
        let shortcuts = Rc::new_cyclic(|weak| Shortcuts {
            connection: connection.clone(),
            wayland: wayland.cloned(),
            settings,
            sessions: RefCell::default(),
            weak: weak.clone(),
        });
        if let Some(settings) = &shortcuts.settings {
            let weak = Rc::downgrade(&shortcuts);
            settings.connect_changed(Some(KEY), move |_, _| {
                if let Some(shortcuts) = weak.upgrade() {
                    shortcuts.follow_kept();
                }
            });
        }
        let answering = Rc::clone(&shortcuts);
        let id = connection
            .register_object(OBJECT_PATH, &portal::interface(INTERFACE, NAME))
            .method_call(move |_, _, _, _, method, parameters, invocation| {
                answering.answer(method, &parameters, invocation);
            })
            .property(|_, _, _, _, _| VERSION.to_variant())
            .build()?;
        Ok(Self {
            _registration: Registration::new(connection, id),
            _shortcuts: shortcuts,
        })
    }
}

impl Shortcuts {
    fn answer(&self, method: &str, parameters: &Variant, invocation: DBusMethodInvocation) {
        let answered = match method {
            "CreateSession" => portal::arguments::<(ObjectPath, ObjectPath, String, VariantDict)>(
                method, parameters,
            )
            .and_then(|(_, path, app_id, _)| self.create(&path, app_id))
            .map(|()| Some(portal::response(Response::Success, &VariantDict::new(None)))),
            "BindShortcuts" => {
                type Arguments = (
                    ObjectPath,
                    ObjectPath,
                    Vec<(String, VariantDict)>,
                    String,
                    VariantDict,
                );
                match portal::arguments::<Arguments>(method, parameters) {
                    Ok((handle, path, asked, parent_window, _)) => {
                        let Some(shortcuts) = self.weak.upgrade() else {
                            return;
                        };
                        let asked = asked.into_iter().map(asked_of).collect();
                        glib::spawn_future_local(async move {
                            match shortcuts.bind(&handle, &path, asked, &parent_window).await {
                                Ok(answer) => invocation.return_value(Some(&answer)),
                                Err(error) => invocation.return_gerror(error),
                            }
                        });
                        return;
                    }
                    Err(error) => Err(error),
                }
            }
            "ListShortcuts" => portal::arguments::<(ObjectPath, ObjectPath)>(method, parameters)
                .and_then(|(_, path)| self.session(&path))
                .map(|session| {
                    let results = VariantDict::new(None);
                    results.insert_value("shortcuts", &session.described());
                    Some(portal::response(Response::Success, &results))
                }),
            "ConfigureShortcuts" => {
                open_settings();
                Ok(None)
            }
            _ => Err(portal::unknown_method(method)),
        };
        match answered {
            Ok(answer) => invocation.return_value(answer.as_ref()),
            Err(error) => invocation.return_gerror(error),
        }
    }

    fn session(&self, path: &str) -> Result<Rc<AppSession>, glib::Error> {
        self.sessions.borrow().get(path).cloned().ok_or_else(|| {
            glib::Error::new(
                gio::DBusError::AccessDenied,
                &format!("no global shortcuts session at {path}"),
            )
        })
    }

    fn create(&self, path: &str, app_id: String) -> Result<(), glib::Error> {
        if self.sessions.borrow().contains_key(path) {
            return Err(glib::Error::new(
                gio::DBusError::InvalidArgs,
                &format!("there is already a session at {path}"),
            ));
        }
        let weak = self.weak.clone();
        let registration = session::export(&self.connection, path, move |path| {
            if let Some(shortcuts) = weak.upgrade() {
                shortcuts.sessions.borrow_mut().remove(path);
                if let Some(wayland) = &shortcuts.wayland {
                    wayland.flush();
                }
            }
        })?;
        let (presses, mut heard) = mpsc::unbounded::<(String, bool, u32)>();
        let (connection, signalled) = (self.connection.clone(), path.to_owned());
        let listening = glib::spawn_future_local(async move {
            while let Some((id, down, time)) = heard.next().await {
                let signal = if down { "Activated" } else { "Deactivated" };
                let parameters = (
                    ObjectPath::try_from(signalled.as_str()).expect("a session's path"),
                    id,
                    u64::from(time),
                    VariantDict::new(None),
                )
                    .to_variant();
                if let Err(error) =
                    connection.emit_signal(None, OBJECT_PATH, NAME, signal, Some(&parameters))
                {
                    glib::g_warning!(LOG_DOMAIN, "cannot say a shortcut was used: {error}");
                }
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
                _registration: registration,
                listening,
            }),
        );
        Ok(())
    }

    fn kept(&self) -> Vec<Kept> {
        self.settings
            .as_ref()
            .map(|settings| settings.get(KEY))
            .unwrap_or_default()
    }

    async fn bind(
        &self,
        handle: &str,
        path: &str,
        asked: Vec<Asked>,
        parent_window: &str,
    ) -> Result<Variant, glib::Error> {
        let session = self.session(path)?;
        let cancelled = || {
            Ok(portal::response(
                Response::Cancelled,
                &VariantDict::new(None),
            ))
        };
        let Some(wayland) = self.wayland.clone() else {
            return Ok(portal::response(Response::Other, &VariantDict::new(None)));
        };
        let kept = self.kept();
        let remembers = !session.app_id.is_empty() && self.settings.is_some();
        let mut chosen: HashMap<String, String> = kept
            .iter()
            .filter(|(app_id, ..)| remembers && *app_id == session.app_id)
            .map(|(_, id, _, accelerator)| (id.clone(), accelerator.clone()))
            .collect();
        let new: Vec<&Asked> = asked
            .iter()
            .filter(|asked| !chosen.contains_key(&asked.id))
            .collect();
        if !new.is_empty() {
            if !question::can_ask() {
                return Ok(portal::response(Response::Other, &VariantDict::new(None)));
            }
            let taken: Vec<&str> = kept
                .iter()
                .filter(|(app_id, ..)| *app_id != session.app_id)
                .map(|(.., accelerator)| accelerator.as_str())
                .collect();
            let proposed: Vec<(&Asked, String)> = new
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
            let mut request = Request::export(&self.connection, handle)?;
            let granted = request
                .unless_closed(ask(&session.app_id, &proposed, parent_window))
                .await;
            if granted != Some(true) {
                return cancelled();
            }
            if remembers && let Some(settings) = &self.settings {
                let mut kept = kept.clone();
                kept.extend(proposed.iter().map(|(asked, accelerator)| {
                    (
                        session.app_id.clone(),
                        asked.id.clone(),
                        asked.description.clone(),
                        accelerator.clone(),
                    )
                }));
                if let Err(error) = settings.set(KEY, kept) {
                    glib::g_warning!(LOG_DOMAIN, "cannot keep the shortcuts allowed: {error}");
                }
            }
            chosen.extend(
                proposed
                    .into_iter()
                    .map(|(asked, accelerator)| (asked.id.clone(), accelerator)),
            );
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
        let results = VariantDict::new(None);
        results.insert_value("shortcuts", &session.described());
        Ok(portal::response(Response::Success, &results))
    }

    fn follow_kept(&self) {
        let Some(wayland) = self.wayland.clone() else {
            return;
        };
        let kept = self.kept();
        let sessions: Vec<Rc<AppSession>> = self.sessions.borrow().values().cloned().collect();
        for session in sessions {
            let mut changed = Vec::new();
            for held in session.held.borrow_mut().iter_mut() {
                let accelerator = kept
                    .iter()
                    .find(|(app_id, id, ..)| *app_id == session.app_id && *id == held.id)
                    .map(|(.., accelerator)| accelerator);
                if let Some(accelerator) = accelerator.filter(|&kept| *kept != held.accelerator) {
                    held.accelerator.clone_from(accelerator);
                    changed.push(held.id.clone());
                }
            }
            if changed.is_empty() {
                continue;
            }
            let (connection, wayland) = (self.connection.clone(), Rc::clone(&wayland));
            glib::spawn_future_local(async move {
                take_keys(&wayland, &session, |id| {
                    changed.iter().any(|changed| changed == id)
                })
                .await;
                let parameters = Variant::tuple_from_iter([
                    ObjectPath::try_from(session.path.as_str())
                        .expect("a session's path")
                        .to_variant(),
                    session.described(),
                ]);
                if let Err(error) = connection.emit_signal(
                    None,
                    OBJECT_PATH,
                    NAME,
                    "ShortcutsChanged",
                    Some(&parameters),
                ) {
                    glib::g_warning!(LOG_DOMAIN, "cannot say the shortcuts changed: {error}");
                }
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

async fn ask(app_id: &str, proposed: &[(&Asked, String)], parent_window: &str) -> bool {
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    for (asked, accelerator) in proposed {
        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&asked.description))
            .build();
        let shortcut = if accelerator.is_empty() {
            gtk::Widget::from(
                gtk::Label::builder()
                    .label("No shortcut")
                    .css_classes(["dim-label"])
                    .build(),
            )
        } else {
            adw::ShortcutLabel::new(accelerator).upcast()
        };
        shortcut.set_valign(gtk::Align::Center);
        row.add_suffix(&shortcut);
        list.append(&row);
    }
    let text = Text {
        title: "Shortcuts".to_owned(),
        subtitle: "Allow shortcuts in every app?".to_owned(),
        body: format!(
            "{} wants these shortcuts to work whatever app is in use. They can be changed in Settings.",
            app_name(app_id)
        ),
        deny_label: "Don't Allow".to_owned(),
        grant_label: "Allow".to_owned(),
        icon: "preferences-desktop-keyboard-shortcuts-symbolic".to_owned(),
        modal: true,
    };
    let mut question = Question::new(&text, Vec::new(), Some(list.upcast_ref()), parent_window);
    question.answer().await.granted
}

/// The name an app goes by, from its desktop entry.
pub fn app_name(app_id: &str) -> String {
    if app_id.is_empty() {
        return "An application".to_owned();
    }
    gio_unix::DesktopAppInfo::new(&format!("{app_id}.desktop"))
        .map_or_else(|| app_id.to_owned(), |app| app.display_name().to_string())
}

fn asked_of((id, details): (String, VariantDict)) -> Asked {
    let text = |key: &str| {
        details
            .lookup::<String>(key)
            .ok()
            .flatten()
            .unwrap_or_default()
    };
    Asked {
        description: text("description"),
        preferred: accelerator_of(&text("preferred_trigger")),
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
    let (key, modifiers) = gtk::accelerator_parse(&text)?;
    Some(gtk::accelerator_name(key, modifiers).to_string())
}

/// How an accelerator is shown to the user.
pub fn label(accelerator: &str) -> String {
    gtk::accelerator_parse(accelerator)
        .map(|(key, modifiers)| gtk::accelerator_get_label(key, modifiers).to_string())
        .unwrap_or_default()
}

fn open_settings() {
    if let Err(error) = gio::Subprocess::newv(
        &["meridian-settings".as_ref(), "shortcuts".as_ref()],
        gio::SubprocessFlags::NONE,
    ) {
        glib::g_warning!(LOG_DOMAIN, "cannot open Settings at the shortcuts: {error}");
    }
}
