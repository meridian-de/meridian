//! org.freedesktop.impl.portal.ScreenCast: outputs and windows as PipeWire
//! streams, for an app the user has picked them for.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use adw::prelude::*;
use gio::DBusConnection;
use glib::{Variant, VariantDict, variant::ObjectPath};
use meridian_i18n::{gettext, gettext_f};

use crate::{
    clipboard::SharedClipboard,
    options,
    pipewire::PipeWire,
    portal::{self, OBJECT_PATH, Registration, Response},
    question::{self, Question, Text},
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

enum Call {
    CreateSession {
        session: ObjectPath,
    },
    SelectSources {
        session: ObjectPath,
        options: VariantDict,
    },
    Start(Start),
}

pub struct Start {
    pub handle: ObjectPath,
    pub session: ObjectPath,
    pub app_id: String,
    pub parent_window: String,
}

impl DBusMethodCall for Call {
    fn parse_call(
        _: &str,
        _: Option<&str>,
        method: &str,
        parameters: Variant,
    ) -> Result<Self, glib::Error> {
        match method {
            "CreateSession" => {
                let (_, session, _, _): (ObjectPath, ObjectPath, String, VariantDict) =
                    portal::arguments(method, &parameters)?;
                Ok(Self::CreateSession { session })
            }
            "SelectSources" => {
                let (_, session, _, options): (ObjectPath, ObjectPath, String, VariantDict) =
                    portal::arguments(method, &parameters)?;
                Ok(Self::SelectSources { session, options })
            }
            "Start" => {
                let (handle, session, app_id, parent_window, _): (
                    ObjectPath,
                    ObjectPath,
                    String,
                    String,
                    VariantDict,
                ) = portal::arguments(method, &parameters)?;
                Ok(Self::Start(Start {
                    handle,
                    session,
                    app_id,
                    parent_window,
                }))
            }
            _ => Err(portal::unknown_method(method)),
        }
    }
}

pub fn succeeded() -> Variant {
    portal::response(Response::Success, &VariantDict::new(None))
}

pub fn not_waiting(path: &str, what: &str) -> glib::Error {
    glib::Error::new(
        gio::DBusError::AccessDenied,
        &format!("no session at {path} waiting {what}"),
    )
}

impl ScreenCast {
    pub fn export(
        connection: &DBusConnection,
        recorder: &Rc<Recorder>,
    ) -> Result<Self, glib::Error> {
        let recorder = Rc::clone(recorder);
        let id = connection
            .register_object(OBJECT_PATH, &portal::interface(INTERFACE, NAME))
            .typed_method_call::<Call>()
            .invoke_and_return_future_local(move |connection, _, call| {
                let recorder = Rc::clone(&recorder);
                async move {
                    match call {
                        Call::CreateSession { session } => {
                            recorder.sessions.create(&session, false)?;
                            Ok(Some(succeeded()))
                        }
                        Call::SelectSources { session, options } => {
                            recorder.select_sources(&session, &options)?;
                            Ok(Some(succeeded()))
                        }
                        Call::Start(start) => recorder.start(&connection, start).await,
                    }
                }
            })
            .property(|_, _, _, _, property| match property {
                "AvailableSourceTypes" => (SOURCE_MONITOR | SOURCE_WINDOW).to_variant(),
                "AvailableCursorModes" => {
                    (CURSOR_HIDDEN | CURSOR_EMBEDDED | CURSOR_METADATA).to_variant()
                }
                _ => VERSION.to_variant(),
            })
            .build()?;
        Ok(Self {
            _registration: Registration::new(connection, id),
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
pub fn restore_data<T: glib::variant::FromVariant>(options: &VariantDict) -> Option<T> {
    let (vendor, version, data) =
        options::option::<(String, u32, Variant)>(options, "restore_data")?;
    // Anything else was written by some other portal, or an older one.
    (vendor == RESTORE_VENDOR && version == RESTORE_VERSION)
        .then(|| data.get())
        .flatten()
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
pub fn persist_mode(options: &VariantDict) -> u32 {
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

    fn select_sources(&self, path: &str, options: &VariantDict) -> Result<(), glib::Error> {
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
    pub fn select_devices(&self, path: &str, options: &VariantDict) -> Result<(), glib::Error> {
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
    pub async fn start(
        &self,
        connection: &DBusConnection,
        start: Start,
    ) -> Result<Option<Variant>, glib::Error> {
        let session = self
            .sessions
            .find(&start.session)
            .filter(|session| session.waiting())
            .ok_or_else(|| not_waiting(&start.session, "to start"))?;
        let wayland = self
            .wayland
            .clone()
            .filter(|_| question::can_ask())
            .ok_or_else(|| {
                glib::Error::new(gio::DBusError::Failed, "there is no display to record")
            })?;
        let mut request = Request::export(connection, &start.handle)?;
        session.starting.set(true);
        let answer = request
            .unless_closed(self.answer_start(connection, &wayland, &session, &start))
            .await;
        session.starting.set(false);
        let (response, results) = match answer {
            Some(Ok((started, results))) => {
                self.sessions.start(&session, started);
                (Response::Success, results)
            }
            Some(Err(response)) => (response, VariantDict::new(None)),
            None => (Response::Other, VariantDict::new(None)),
        };
        Ok(Some(portal::response(response, &results)))
    }

    async fn answer_start(
        &self,
        connection: &DBusConnection,
        wayland: &Rc<Wayland>,
        session: &Session,
        start: &Start,
    ) -> Result<(Started, VariantDict), Response> {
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
        let results = VariantDict::new(None);
        results.insert_value("streams", &streams(&shared, session.remote));
        let mut entries = restore_entries(&shared).to_variant();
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
                .then(|| SharedClipboard::new(wayland, connection, &session.path))
                .flatten();
            let clipboard = started.clipboard.is_some();
            results.insert_value("devices", &devices.to_variant());
            results.insert_value("clipboard_enabled", &clipboard.to_variant());
            entries =
                Variant::tuple_from_iter([devices.to_variant(), clipboard.to_variant(), entries]);
        }
        if persist != PERSIST_NONE {
            // Said even when it is none, since saying nothing keeps what
            // the app asked for.
            results.insert_value("persist_mode", &persisted.to_variant());
        }
        if persisted != PERSIST_NONE {
            results.insert_value("restore_data", &restore(&entries));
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
        let picker = Picker::new(offered, multiple, persist, session.remote);
        let mut question = Question::new(
            &text,
            Vec::new(),
            picker.widget.as_ref(),
            &start.parent_window,
        );
        picker.follow(question.grant());
        let granted = question.answer().await.granted;
        let chosen = picker.chosen(offered);
        drop(question);
        if !granted || (!offered.is_empty() && chosen.is_empty()) {
            return Err(Response::Cancelled);
        }
        Ok((
            chosen,
            if picker.remembered() {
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
                mapping_id: glib::uuid_string_random().into(),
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

fn streams(shared: &[Shared], remote: bool) -> Variant {
    let streams: Vec<(u32, HashMap<&str, Variant>)> = shared
        .iter()
        .map(|shared| {
            let mut properties = HashMap::from([("source_type", shared.target.kind.to_variant())]);
            if let Some((x, y, width, height)) = shared.target.area {
                properties.insert("position", (x, y).to_variant());
                properties.insert("size", (width, height).to_variant());
            } else {
                properties.insert("size", shared.stream.size().to_variant());
            }
            if let Some(serial) = shared.stream.serial() {
                properties.insert("pipewire-serial", serial.to_variant());
            }
            if remote {
                properties.insert("mapping_id", shared.mapping_id.to_variant());
            }
            (shared.stream.node().unwrap_or(u32::MAX), properties)
        })
        .collect();
    streams.to_variant()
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
pub fn restore(data: &Variant) -> Variant {
    (RESTORE_VENDOR, RESTORE_VERSION, data.clone()).to_variant()
}

/// The sources on offer, a check button each, and whether to remember the
/// choice when the app asked to keep it.
pub struct Picker {
    /// None with nothing on offer and nothing to remember.
    pub widget: Option<gtk::Widget>,
    checks: Rc<Vec<gtk::CheckButton>>,
    remember: Option<adw::SwitchRow>,
}

impl Picker {
    pub fn new(offered: &[Target], multiple: bool, persist: u32, remote: bool) -> Self {
        let list = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            // Room for the edge of the last row, which the scroller would
            // clip.
            .margin_bottom(2)
            .build();
        let mut groups: Vec<(u32, adw::PreferencesGroup)> = Vec::new();
        let mut checks: Vec<gtk::CheckButton> = Vec::new();
        for target in offered {
            let group =
                if let Some((_, group)) = groups.iter().find(|(kind, _)| *kind == target.kind) {
                    group.clone()
                } else {
                    let group = adw::PreferencesGroup::builder()
                        .title(if target.kind == SOURCE_MONITOR {
                            gettext("Screens")
                        } else {
                            gettext("Windows")
                        })
                        .build();
                    list.append(&group);
                    groups.push((target.kind, group.clone()));
                    group
                };
            let check = gtk::CheckButton::new();
            if let Some(first) = checks.first() {
                if !multiple {
                    // One group makes them radio buttons.
                    check.set_group(Some(first));
                }
            } else {
                check.set_active(true);
            }
            let subtitle = match target.kind {
                SOURCE_WINDOW => question::app_name(&target.subtitle),
                // A screen named by its connector alone needs it only once.
                _ if target.title == target.subtitle => String::new(),
                _ => target.subtitle.clone(),
            };
            // Window titles are whatever the app says, not markup.
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(&target.title)
                .subtitle(&subtitle)
                .activatable_widget(&check)
                .build();
            row.add_prefix(&check);
            group.add(&row);
            checks.push(check);
        }
        let scrolled = (!offered.is_empty()).then(|| {
            gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .max_content_height(360)
                .child(&list)
                .build()
        });
        let remember = remember_row(persist, remote);
        let widget: Option<gtk::Widget> = match (scrolled, &remember) {
            (scrolled, None) => scrolled.map(Cast::upcast),
            (scrolled, Some(row)) => {
                let both = gtk::Box::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .spacing(12)
                    .build();
                if let Some(scrolled) = scrolled {
                    both.append(&scrolled);
                }
                let group = adw::PreferencesGroup::new();
                group.add(row);
                both.append(&group);
                Some(both.upcast())
            }
        };
        Self {
            widget,
            checks: Rc::new(checks),
            remember,
        }
    }

    /// Lets `grant` be pressed only while something is picked.
    pub fn follow(&self, grant: &gtk::Button) {
        for check in self.checks.iter() {
            let (checks, grant) = (Rc::downgrade(&self.checks), grant.downgrade());
            check.connect_toggled(move |_| {
                if let (Some(checks), Some(grant)) = (checks.upgrade(), grant.upgrade()) {
                    grant.set_sensitive(checks.iter().any(gtk::CheckButton::is_active));
                }
            });
        }
    }

    pub fn chosen(&self, offered: &[Target]) -> Vec<Target> {
        self.checks
            .iter()
            .zip(offered)
            .filter(|(check, _)| check.is_active())
            .map(|(_, target)| target.clone())
            .collect()
    }

    pub fn remembered(&self) -> bool {
        self.remember
            .as_ref()
            .is_some_and(adw::SwitchRow::is_active)
    }
}

/// Only when the app asked to keep the choice; `remote` for a remote
/// desktop session, which is allowed control rather than shared a screen.
pub fn remember_row(persist: u32, remote: bool) -> Option<adw::SwitchRow> {
    (persist != PERSIST_NONE).then(|| {
        let subtitle = match (persist == PERSIST_UNTIL_REVOKED, remote) {
            (true, false) => gettext("Share it again next time without asking"),
            (false, false) => gettext("Share it again without asking until the app quits"),
            (true, true) => gettext("Allow it again next time without asking"),
            (false, true) => gettext("Allow it again without asking until the app quits"),
        };
        adw::SwitchRow::builder()
            .title(gettext("Remember this selection"))
            .subtitle(subtitle)
            .build()
    })
}

#[cfg(test)]
mod tests {
    use super::screen_title;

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
