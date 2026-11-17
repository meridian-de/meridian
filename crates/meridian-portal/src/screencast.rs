//! org.freedesktop.impl.portal.ScreenCast: outputs and windows as PipeWire
//! streams, for an app the user has picked them for.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use meridian_i18n::{gettext, gettext_f};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::{
    clipboard::SharedClipboard,
    options,
    pipewire::PipeWire,
    portal::{self, Bus, OBJECT_PATH, Properties, Refusal, Registration, Response, Return},
    question::{self, Extra, Question, Source, Sources, Text},
    remote_input::{self, RemoteInput},
    request::Request,
    session::{
        CURSOR_EMBEDDED, CURSOR_HIDDEN, CURSOR_METADATA, DEVICE_KEYBOARD, DEVICE_POINTER,
        DEVICE_TOUCHSCREEN, DEVICES_ALL, PERSIST_NONE, PERSIST_UNTIL_REVOKED, SOURCE_MONITOR,
        SOURCE_WINDOW, Selection, Session, Sessions, Shared, Started, Target,
    },
    stream::{CursorMode, Stream},
    wayland::Wayland,
};

const NAME: &str = "org.freedesktop.impl.portal.ScreenCast";
const INTERFACE: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.ScreenCast">
    <method name="CreateSession">
      <arg type="o" name="handle" direction="in"/>
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="SelectSources">
      <arg type="o" name="handle" direction="in"/>
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="Start">
      <arg type="o" name="handle" direction="in"/>
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <property name="AvailableSourceTypes" type="u" access="read"/>
    <property name="AvailableCursorModes" type="u" access="read"/>
    <property name="version" type="u" access="read"/>
  </interface>
</node>"#;
const VERSION: u32 = 6;

const RESTORE_VENDOR: &str = "meridian";
const RESTORE_VERSION: u32 = 1;
type RestoreEntry = (u32, String, String, String);

pub struct ScreenCast {
    _registration: Registration,
}

/// What recording needs, shared with remote desktop sessions, which record
/// the same way.
pub struct Recorder {
    pub sessions: Rc<Sessions>,
    wayland: Option<Rc<Wayland>>,
    pipewire: RefCell<Option<Rc<PipeWire>>>,
}

enum Asked {
    CreateSession {
        session: OwnedObjectPath,
    },
    SelectSources {
        session: OwnedObjectPath,
        options: Properties,
    },
    Start(Start),
}

pub struct Start {
    pub handle: OwnedObjectPath,
    pub session: OwnedObjectPath,
    pub app_id: String,
    pub parent_window: String,
}

impl Asked {
    fn parse(call: &portal::Call) -> Result<Self, Refusal> {
        match call.member().as_str() {
            "CreateSession" => {
                let (_, session, _, _): (OwnedObjectPath, OwnedObjectPath, String, Properties) =
                    call.args()?;
                Ok(Self::CreateSession { session })
            }
            "SelectSources" => {
                let (_, session, _, options): (
                    OwnedObjectPath,
                    OwnedObjectPath,
                    String,
                    Properties,
                ) = call.args()?;
                Ok(Self::SelectSources { session, options })
            }
            "Start" => {
                let (handle, session, app_id, parent_window, _): (
                    OwnedObjectPath,
                    OwnedObjectPath,
                    String,
                    String,
                    Properties,
                ) = call.args()?;
                Ok(Self::Start(Start {
                    handle,
                    session,
                    app_id,
                    parent_window,
                }))
            }
            method => Err(portal::unknown_method(method)),
        }
    }
}

pub fn succeeded() -> Return {
    portal::response(Response::Success, portal::Results::new())
}

pub fn not_waiting(path: &str, what: &str) -> Refusal {
    portal::denied(format!("no session at {path} waiting {what}"))
}

impl ScreenCast {
    pub fn export(bus: &Bus, recorder: &Rc<Recorder>) -> Result<Self, Refusal> {
        let recorder = Rc::clone(recorder);
        let registration = bus.register(
            OBJECT_PATH,
            (NAME, INTERFACE),
            |property| match property {
                "AvailableSourceTypes" => Some(portal::owned(SOURCE_MONITOR | SOURCE_WINDOW)),
                "AvailableCursorModes" => Some(portal::owned(
                    CURSOR_HIDDEN | CURSOR_EMBEDDED | CURSOR_METADATA,
                )),
                "version" => Some(portal::owned(VERSION)),
                _ => None,
            },
            move |call| {
                let asked = match Asked::parse(&call) {
                    Ok(asked) => asked,
                    Err(refused) => return call.reply(Err(refused)),
                };
                let recorder = Rc::clone(&recorder);
                glib::spawn_future_local(async move {
                    let answer = match asked {
                        Asked::CreateSession { session } => recorder
                            .sessions
                            .create(&session, false)
                            .map(|()| succeeded()),
                        Asked::SelectSources { session, options } => recorder
                            .select_sources(&session, &options)
                            .map(|()| succeeded()),
                        Asked::Start(start) => recorder.start(call.bus(), start).await,
                    };
                    call.reply(answer);
                });
            },
        )?;
        Ok(Self {
            _registration: registration,
        })
    }
}

#[derive(Clone, Copy)]
struct Grant {
    devices: u32,
    clipboard: bool,
}

fn device_names(devices: u32) -> Option<String> {
    let has = |device: u32| devices & device != 0;
    Some(
        match (
            has(DEVICE_KEYBOARD),
            has(DEVICE_POINTER),
            has(DEVICE_TOUCHSCREEN),
        ) {
            (true, false, false) => gettext("your keyboard"),
            (false, true, false) => gettext("your pointer"),
            (false, false, true) => gettext("your touchscreen"),
            (true, true, false) => gettext("your keyboard and pointer"),
            (true, false, true) => gettext("your keyboard and touchscreen"),
            (false, true, true) => gettext("your pointer and touchscreen"),
            (true, true, true) => gettext("your keyboard, pointer and touchscreen"),
            (false, false, false) => return None,
        },
    )
}

fn recording(who: &str, types: u32) -> String {
    let args = [("app", who)];
    match types {
        SOURCE_WINDOW => gettext_f("{app} wants to record a window.", &args),
        SOURCE_MONITOR => gettext_f("{app} wants to record the screen.", &args),
        _ => gettext_f("{app} wants to record the screen or a window.", &args),
    }
}

/// The data inside `restore_data`, if this portal wrote it as a `T`.
pub fn restore_data<T: TryFrom<OwnedValue>>(options: &Properties) -> Option<T> {
    let (vendor, version, data) =
        options::option::<(String, u32, OwnedValue)>(options, "restore_data")?;
    // Anything else was written by some other portal, or an older one.
    if vendor != RESTORE_VENDOR || version != RESTORE_VERSION {
        return None;
    }
    // The data is a variant within the token.
    let data = match &*data {
        Value::Value(inner) => inner.try_to_owned().ok()?,
        _ => data,
    };
    T::try_from(data).ok()
}

pub fn restore_targets(entries: Vec<RestoreEntry>) -> Vec<Target> {
    entries
        .into_iter()
        .map(|(kind, key, app_id, title)| Target {
            kind,
            key,
            title,
            subtitle: app_id,
            area: None,
        })
        .collect()
}

/// A persist mode as the app asked for it, when it is one there is.
pub fn persist_mode(options: &Properties) -> u32 {
    options::option::<u32>(options, "persist_mode")
        .filter(|&mode| mode <= PERSIST_UNTIL_REVOKED)
        .unwrap_or(PERSIST_NONE)
}

impl Recorder {
    pub fn new(sessions: Rc<Sessions>, wayland: Option<Rc<Wayland>>) -> Rc<Self> {
        Rc::new(Self {
            sessions,
            wayland,
            pipewire: RefCell::default(),
        })
    }

    fn select_sources(&self, path: &str, options: &Properties) -> Result<(), Refusal> {
        let session = self
            .sessions
            .find(path)
            .filter(|session| session.waiting())
            .ok_or_else(|| not_waiting(path, "for sources"))?;
        let mut selection = session.selection.borrow_mut();
        if let Some(types) = options::option::<u32>(options, "types") {
            selection.types = types & (SOURCE_MONITOR | SOURCE_WINDOW);
        }
        if selection.types == 0 {
            selection.types = SOURCE_MONITOR;
        }
        selection.multiple = options::flag(options, "multiple", false);
        if let Some(mode) = options::option::<u32>(options, "cursor_mode") {
            selection.cursor_mode = mode;
        }
        selection.sources_selected = true;
        // A remote desktop session persists through its devices instead.
        if !session.remote {
            selection.persist_mode = persist_mode(options);
            if let Some(entries) = restore_data::<Vec<RestoreEntry>>(options) {
                selection.restore = restore_targets(entries);
            }
        }
        Ok(())
    }

    /// Keeps the devices a remote desktop session asks for, and how long
    /// to keep the choice for.
    pub fn select_devices(&self, path: &str, options: &Properties) -> Result<(), Refusal> {
        let session = self.sessions.waiting_remote(path, "for devices")?;
        let mut selection = session.selection.borrow_mut();
        if let Some(types) = options::option::<u32>(options, "types") {
            selection.devices = types & DEVICES_ALL;
        }
        selection.persist_mode = persist_mode(options);
        if let Some((devices, clipboard, entries)) =
            restore_data::<(u32, bool, Vec<RestoreEntry>)>(options)
        {
            selection.restore_devices = Some(devices);
            selection.restore_clipboard = clipboard;
            selection.restore = restore_targets(entries);
        }
        Ok(())
    }

    /// Answers a Start: asks which sources to record unless the app was
    /// given them before, and hands their streams over once they are on
    /// the graph.
    pub async fn start(&self, bus: &Bus, start: Start) -> Result<Return, Refusal> {
        let session = self
            .sessions
            .find(&start.session)
            .filter(|session| session.waiting())
            .ok_or_else(|| not_waiting(&start.session, "to start"))?;
        let wayland = self
            .wayland
            .clone()
            .filter(|_| question::can_ask())
            .ok_or_else(|| portal::failed("there is no display to record"))?;
        let mut request = Request::export(bus, &start.handle)?;
        session.starting.set(true);
        let answer = request
            .unless_closed(self.answer_start(bus, &wayland, &session, &start))
            .await;
        session.starting.set(false);
        let (response, results) = match answer {
            Some(Ok((started, results))) => {
                self.sessions.start(&session, started);
                (Response::Success, results)
            }
            Some(Err(response)) => (response, portal::Results::new()),
            None => (Response::Other, portal::Results::new()),
        };
        Ok(portal::response(response, results))
    }

    async fn answer_start(
        &self,
        bus: &Bus,
        wayland: &Rc<Wayland>,
        session: &Session,
        start: &Start,
    ) -> Result<(Started, portal::Results), Response> {
        // A remote desktop session only records if sources were selected.
        let casting = !session.remote || session.selection.borrow().sources_selected;
        let offered = if casting {
            offered(wayland, &session.selection.borrow())
        } else {
            Vec::new()
        };
        if casting && offered.is_empty() {
            tracing::warn!("there is nothing of the kind asked for to record");
            return Err(Response::Other);
        }
        if session.remote && wayland.globals.eis.is_none() {
            tracing::warn!("the compositor offers no meridian_eis_v1 to emulate input with");
            return Err(Response::Other);
        }
        let (persist, devices, clipboard, restored) = {
            let selection = session.selection.borrow();
            let clipboard = session.remote
                && selection.clipboard_requested
                && wayland.globals.data_control.is_some();
            // An earlier remote desktop choice only stands for no more than
            // it granted.
            let granted = !session.remote
                || (selection
                    .restore_devices
                    .is_some_and(|devices| selection.devices & !devices == 0)
                    && (!clipboard || selection.restore_clipboard));
            let restored = granted
                .then(|| {
                    if casting {
                        Some(restorable(&selection.restore, &offered, selection.multiple))
                            .filter(|restored| !restored.is_empty())
                    } else {
                        Some(Vec::new())
                    }
                })
                .flatten();
            (
                selection.persist_mode,
                selection.devices,
                clipboard,
                restored,
            )
        };
        let (chosen, persisted) = match restored {
            Some(restored) => (restored, persist),
            None => {
                self.pick(session, &offered, start, Grant { devices, clipboard })
                    .await?
            }
        };
        let shared = self.share(wayland, session, &chosen).await?;
        let mut results = portal::Results::new();
        results.insert("streams".to_owned(), streams(&shared, session.remote));
        let entries = restore_entries(&shared);
        let mut data = Value::from(entries.clone());
        let mut started = Started::new(shared);
        if session.remote {
            let targets: Vec<_> = started
                .shared
                .iter()
                .map(|shared| remote_input::Target {
                    window: shared.target.kind == SOURCE_WINDOW,
                    key: shared.target.key.clone(),
                    mapping_id: shared.mapping_id.clone(),
                })
                .collect();
            started.input =
                Some(RemoteInput::new(wayland, devices, &targets).ok_or(Response::Other)?);
            started.devices = devices;
            started.clipboard = clipboard
                .then(|| SharedClipboard::new(wayland, bus, &session.path))
                .flatten();
            let clipboard = started.clipboard.is_some();
            results.insert("devices".to_owned(), portal::owned(devices));
            results.insert("clipboard_enabled".to_owned(), portal::owned(clipboard));
            data = Value::from((devices, clipboard, entries));
        }
        if persist != PERSIST_NONE {
            // Said even when it is none, since saying nothing keeps what
            // the app asked for.
            results.insert("persist_mode".to_owned(), portal::owned(persisted));
        }
        if persisted != PERSIST_NONE {
            results.insert("restore_data".to_owned(), restore(data));
        }
        Ok((started, results))
    }

    async fn pick(
        &self,
        session: &Session,
        offered: &[Target],
        start: &Start,
        grant: Grant,
    ) -> Result<(Vec<Target>, u32), Response> {
        let (types, multiple, persist) = {
            let selection = session.selection.borrow();
            (selection.types, selection.multiple, selection.persist_mode)
        };
        let who = question::app_name(&start.app_id);
        let text = if session.remote {
            let mut body = match device_names(grant.devices) {
                Some(devices) => {
                    let args = [("app", who.as_str()), ("devices", devices.as_str())];
                    match (offered.is_empty(), types) {
                        (true, _) => gettext_f("{app} wants to control {devices}.", &args),
                        (false, SOURCE_WINDOW) => gettext_f(
                            "{app} wants to control {devices}, and to see a window.",
                            &args,
                        ),
                        (false, SOURCE_MONITOR) => gettext_f(
                            "{app} wants to control {devices}, and to see the screen.",
                            &args,
                        ),
                        (false, _) => gettext_f(
                            "{app} wants to control {devices}, and to see the screen or a window.",
                            &args,
                        ),
                    }
                }
                None => recording(&who, types),
            };
            if grant.clipboard {
                body.push(' ');
                body.push_str(&gettext(
                    "It will also be able to read and change the clipboard.",
                ));
            }
            Text {
                title: gettext("Remote Desktop"),
                subtitle: gettext("Allow remote control?"),
                body,
                deny_label: gettext("Don't Allow"),
                grant_label: gettext("Allow"),
                icon: "preferences-desktop-remote-desktop-symbolic".to_owned(),
                modal: true,
            }
        } else {
            Text {
                title: gettext("Screen Sharing"),
                subtitle: gettext("Share your screen?"),
                body: recording(&who, types),
                deny_label: gettext("Cancel"),
                grant_label: gettext("Share"),
                icon: "video-display-symbolic".to_owned(),
                modal: true,
            }
        };
        let sources = Sources {
            offered: offered.iter().map(source).collect(),
            multiple,
            remember: remembering(persist, session.remote),
        };
        let mut question = Question::new(
            &text,
            Vec::new(),
            Extra::Sources(sources),
            &start.parent_window,
        );
        let answer = question.answer().await;
        drop(question);
        let chosen: Vec<Target> = answer
            .picked
            .iter()
            .filter_map(|&at| offered.get(at).cloned())
            .collect();
        if !answer.granted || (!offered.is_empty() && chosen.is_empty()) {
            return Err(Response::Cancelled);
        }
        Ok((
            chosen,
            if answer.remembered {
                persist
            } else {
                PERSIST_NONE
            },
        ))
    }

    fn pipewire(&self) -> Option<Rc<PipeWire>> {
        let mut pipewire = self.pipewire.borrow_mut();
        if pipewire
            .as_ref()
            .is_none_or(|pipewire| !pipewire.connected())
        {
            *pipewire = PipeWire::connect()
                .inspect_err(|error| {
                    tracing::warn!("cannot connect to PipeWire: {error}");
                })
                .ok()
                .map(Rc::new);
        }
        pipewire.clone()
    }

    async fn share(
        &self,
        wayland: &Rc<Wayland>,
        session: &Session,
        chosen: &[Target],
    ) -> Result<Vec<Shared>, Response> {
        if chosen.is_empty() {
            return Ok(Vec::new());
        }
        let pipewire = self.pipewire().ok_or(Response::Other)?;
        let cursor = match session.selection.borrow().cursor_mode {
            CURSOR_EMBEDDED => CursorMode::Embedded,
            CURSOR_METADATA => CursorMode::Metadata,
            _ => CursorMode::Hidden,
        };
        let mut shared = Vec::new();
        for target in chosen {
            let source = if target.kind == SOURCE_MONITOR {
                wayland.output_source(&target.key)
            } else {
                wayland.window_source(&target.key)
            };
            let Some(source) = source else {
                tracing::warn!("{} went away before it could be shared", target.key);
                return Err(Response::Other);
            };
            let stream = Stream::new(wayland, &pipewire, &source, cursor);
            // The sessions hold on to what they record; the source was
            // only a way to name it.
            source.destroy();
            shared.push(Shared {
                target: target.clone(),
                stream,
                mapping_id: uuid::Uuid::new_v4().to_string(),
            });
        }
        for each in &shared {
            if !each.stream.ready().await {
                return Err(Response::Other);
            }
        }
        Ok(shared)
    }
}

fn offered(wayland: &Wayland, selection: &Selection) -> Vec<Target> {
    let mut offered = Vec::new();
    if selection.types & SOURCE_MONITOR != 0 {
        offered.extend(wayland.outputs().into_iter().map(|output| Target {
            kind: SOURCE_MONITOR,
            title: screen_title(&output.description, &output.name),
            subtitle: output.name.clone(),
            key: output.name,
            area: Some((
                output.area.x,
                output.area.y,
                output.area.width,
                output.area.height,
            )),
        }));
    }
    if selection.types & SOURCE_WINDOW != 0 {
        offered.extend(wayland.windows().into_iter().map(|window| Target {
            kind: SOURCE_WINDOW,
            title: if window.title.is_empty() {
                window.app_id.clone()
            } else {
                window.title
            },
            subtitle: window.app_id,
            key: window.identifier,
            area: None,
        }));
    }
    offered
}

fn screen_title(description: &str, connector: &str) -> String {
    let named: Vec<&str> = description
        .split(" - ")
        .map(str::trim)
        .filter(|part| !part.is_empty() && *part != connector)
        .collect();
    if named.is_empty() {
        connector.to_owned()
    } else {
        named.join(" ")
    }
}

/// Every source of an earlier choice, as it is now, or nothing if any of
/// them cannot be found.
pub fn restorable(wanted: &[Target], offered: &[Target], multiple: bool) -> Vec<Target> {
    if wanted.is_empty() || (!multiple && wanted.len() > 1) {
        return Vec::new();
    }
    let mut found: Vec<Target> = Vec::new();
    for wanted in wanted {
        let candidates: Vec<&Target> = offered
            .iter()
            .filter(|offered| {
                offered.kind == wanted.kind && !found.iter().any(|held| held.key == offered.key)
            })
            .collect();
        let only = |matches: &dyn Fn(&Target) -> bool| -> Option<&Target> {
            let mut matching = candidates.iter().filter(|candidate| matches(candidate));
            let first = matching.next()?;
            matching.next().is_none().then_some(*first)
        };
        let matched = if wanted.kind == SOURCE_MONITOR {
            only(&|candidate| candidate.key == wanted.key)
        } else {
            // Window identifiers start over with the compositor, so one
            // only counts for the same app. After that: the same app with
            // the same title, or the app's only window.
            only(&|candidate| candidate.key == wanted.key && candidate.subtitle == wanted.subtitle)
                .or_else(|| {
                    only(&|candidate| {
                        candidate.subtitle == wanted.subtitle && candidate.title == wanted.title
                    })
                })
                .or_else(|| only(&|candidate| candidate.subtitle == wanted.subtitle))
        };
        let Some(matched) = matched else {
            return Vec::new();
        };
        found.push(matched.clone());
    }
    found
}

fn streams(shared: &[Shared], remote: bool) -> OwnedValue {
    let streams: Vec<(u32, HashMap<&str, Value<'_>>)> = shared
        .iter()
        .map(|shared| {
            let mut properties = HashMap::from([("source_type", Value::from(shared.target.kind))]);
            if let Some((x, y, width, height)) = shared.target.area {
                properties.insert("position", Value::from((x, y)));
                properties.insert("size", Value::from((width, height)));
            } else {
                properties.insert("size", Value::from(shared.stream.size()));
            }
            if let Some(serial) = shared.stream.serial() {
                properties.insert("pipewire-serial", Value::from(serial));
            }
            if remote {
                properties.insert("mapping_id", Value::from(shared.mapping_id.as_str()));
            }
            (shared.stream.node().unwrap_or(u32::MAX), properties)
        })
        .collect();
    portal::owned(streams)
}

pub fn restore_entries(shared: &[Shared]) -> Vec<RestoreEntry> {
    shared
        .iter()
        .map(|shared| {
            let target = &shared.target;
            (
                target.kind,
                target.key.clone(),
                target.subtitle.clone(),
                target.title.clone(),
            )
        })
        .collect()
}

/// `data` as restore data of this portal's.
pub fn restore(data: Value<'_>) -> OwnedValue {
    portal::owned((RESTORE_VENDOR, RESTORE_VERSION, data))
}

fn source(target: &Target) -> Source {
    let subtitle = match target.kind {
        SOURCE_WINDOW => question::app_name(&target.subtitle),
        // A screen named by its connector alone needs it only once.
        _ if target.title == target.subtitle => String::new(),
        _ => target.subtitle.clone(),
    };
    Source {
        group: if target.kind == SOURCE_MONITOR {
            gettext("Screens")
        } else {
            gettext("Windows")
        },
        title: target.title.clone(),
        subtitle,
    }
}

fn remembering(persist: u32, remote: bool) -> Option<String> {
    (persist != PERSIST_NONE).then(|| match (persist == PERSIST_UNTIL_REVOKED, remote) {
        (true, false) => gettext("Share it again next time without asking"),
        (false, false) => gettext("Share it again without asking until the app quits"),
        (true, true) => gettext("Allow it again next time without asking"),
        (false, true) => gettext("Allow it again without asking until the app quits"),
    })
}

#[cfg(test)]
mod tests {
    use super::{RestoreEntry, restore, restore_data, screen_title};
    use crate::portal::Properties;
    use zbus::zvariant::Value;

    #[test]
    fn restore_data_is_read_as_it_was_written() {
        let entries: Vec<RestoreEntry> =
            vec![(2, "7".into(), "org.example.App".into(), "Red".into())];
        let options = Properties::from([(
            "restore_data".to_owned(),
            restore(Value::from(entries.clone())),
        )]);
        assert_eq!(
            restore_data::<Vec<RestoreEntry>>(&options),
            Some(entries.clone())
        );
        let options = Properties::from([(
            "restore_data".to_owned(),
            restore(Value::from((3u32, true, entries.clone()))),
        )]);
        assert_eq!(
            restore_data::<(u32, bool, Vec<RestoreEntry>)>(&options),
            Some((3, true, entries))
        );
    }

    #[test]
    fn a_screen_goes_by_its_make_and_model_or_its_connector() {
        assert_eq!(
            screen_title("Dell Inc. - DELL U2720Q - DP-1", "DP-1"),
            "Dell Inc. DELL U2720Q"
        );
        assert_eq!(screen_title(" -  - HEADLESS-1", "HEADLESS-1"), "HEADLESS-1");
        assert_eq!(screen_title("", "eDP-1"), "eDP-1");
    }
}
