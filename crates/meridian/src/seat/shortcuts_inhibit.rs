//! keyboard-shortcuts-inhibit: a window, as a remote desktop or a virtual
//! machine does, taking the keys the compositor's shortcuts would, for as
//! long as it has the keyboard and the user does not take them back.
//!
//! Unsandboxed clients are allowed directly. Sandboxed clients are checked
//! against the portal permission store (`meridian-shortcuts-inhibit` /
//! `inhibit`) and prompted once via `org.freedesktop.impl.portal.Access` when
//! no remembered answer exists.

use std::{
    collections::HashMap,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    thread,
};

use calloop::{LoopHandle, channel};
use meridian_locale::tr;
use tracing::warn;
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::server::{
    zwp_keyboard_shortcuts_inhibit_manager_v1::{self, ZwpKeyboardShortcutsInhibitManagerV1},
    zwp_keyboard_shortcuts_inhibitor_v1::{self, ZwpKeyboardShortcutsInhibitorV1},
};
use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource, backend::ClientId,
    protocol::wl_surface::WlSurface,
};
use zbus::zvariant::{ObjectPath, OwnedValue, Value};

use crate::{
    dispatch::{Binds, Requests},
    security,
    session::{self, BusType},
    state::State,
};

const VERSION: u32 = 1;
const PERMISSION_STORE: &str = "org.freedesktop.impl.portal.PermissionStore";
const PERMISSION_STORE_PATH: &str = "/org/freedesktop/impl/portal/PermissionStore";
const PERMISSION_TABLE: &str = "meridian-shortcuts-inhibit";
const PERMISSION_ID: &str = "inhibit";
const PORTAL_BACKEND: &str = "org.freedesktop.impl.portal.desktop.meridian";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const ACCESS_INTERFACE: &str = "org.freedesktop.impl.portal.Access";
const REQUEST_INTERFACE: &str = "org.freedesktop.impl.portal.Request";

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ZwpKeyboardShortcutsInhibitManagerV1, _>(VERSION, ManagerGlobal);
}

/// Active shortcut inhibitors and in-flight sandbox permission requests.
pub struct ShortcutInhibitors {
    inhibitors: Vec<ZwpKeyboardShortcutsInhibitorV1>,
    asking: HashMap<String, String>,
    grants: channel::Sender<(String, String, bool)>,
    next_prompt: AtomicU64,
}

impl ShortcutInhibitors {
    pub fn new(handle: &LoopHandle<'static, State>) -> Self {
        let (tx, rx) = channel::channel::<(String, String, bool)>();
        let _ = handle.insert_source(rx, |event, (), state| {
            if let channel::Event::Msg((app_id, request_path, allowed)) = event {
                state.shortcuts_inhibit_answered(&app_id, &request_path, allowed);
            }
        });
        Self {
            inhibitors: Vec::new(),
            asking: HashMap::new(),
            grants: tx,
            next_prompt: AtomicU64::new(1),
        }
    }
}

#[derive(Debug)]
struct ManagerGlobal;

impl Binds<ZwpKeyboardShortcutsInhibitManagerV1> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwpKeyboardShortcutsInhibitManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }

    fn can_view(&self, _client: &Client) -> bool {
        true
    }
}

#[derive(Debug)]
struct Manager;

impl Requests<ZwpKeyboardShortcutsInhibitManagerV1> for Manager {
    fn request(
        &self,
        state: &mut State,
        client: &Client,
        resource: &ZwpKeyboardShortcutsInhibitManagerV1,
        request: zwp_keyboard_shortcuts_inhibit_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let zwp_keyboard_shortcuts_inhibit_manager_v1::Request::InhibitShortcuts {
            id,
            surface,
            ..
        } = request
        else {
            return;
        };
        if state.shortcuts_inhibitor_of(&surface).is_some() {
            resource.post_error(
                zwp_keyboard_shortcuts_inhibit_manager_v1::Error::AlreadyInhibited,
                "the surface inhibits the shortcuts already",
            );
            return;
        }
        let sandbox = security::sandbox_of(client);
        let app_id = sandbox.and_then(|box_id| {
            box_id
                .app_id
                .as_deref()
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
        });
        let granted = sandbox.is_none();
        let inhibitor = data_init.init(
            id,
            Inhibitor {
                surface,
                app_id: app_id.clone(),
                granted: AtomicBool::new(granted),
                active: AtomicBool::new(false),
            },
        );
        state.shortcut_inhibitors.inhibitors.push(inhibitor.clone());
        if granted {
            if state.keyboard_focus().as_ref() == Some(&inhibitor_of(&inhibitor).surface) {
                activate(&inhibitor);
            }
        } else if let Some(app_id) = app_id.as_deref() {
            state.ask_shortcuts_inhibit_grant(app_id);
        }
    }
}

/// Meridian has one seat, so an inhibitor keeps only its surface and grant state.
#[derive(Debug)]
struct Inhibitor {
    surface: WlSurface,
    app_id: Option<String>,
    granted: AtomicBool,
    active: AtomicBool,
}

impl Requests<ZwpKeyboardShortcutsInhibitorV1> for Inhibitor {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwpKeyboardShortcutsInhibitorV1,
        _request: zwp_keyboard_shortcuts_inhibitor_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(
        &self,
        state: &mut State,
        _client: ClientId,
        resource: &ZwpKeyboardShortcutsInhibitorV1,
    ) {
        state
            .shortcut_inhibitors
            .inhibitors
            .retain(|inhibitor| inhibitor != resource);
        let Some(app_id) = self.app_id.as_deref() else {
            return;
        };
        let still_waiting = state
            .shortcut_inhibitors
            .inhibitors
            .iter()
            .any(|inhibitor| inhibitor_of(inhibitor).app_id.as_deref() == Some(app_id));
        if still_waiting {
            return;
        }
        if let Some(request_path) = state.shortcut_inhibitors.asking.remove(app_id) {
            state.close_shortcuts_inhibit_prompt(request_path);
        }
    }
}

fn inhibitor_of(resource: &ZwpKeyboardShortcutsInhibitorV1) -> &Inhibitor {
    resource
        .data::<Inhibitor>()
        .expect("an inhibitor has its surface")
}

fn activate(resource: &ZwpKeyboardShortcutsInhibitorV1) {
    let inhibitor = inhibitor_of(resource);
    if !inhibitor.granted.load(Ordering::Relaxed) {
        return;
    }
    if !inhibitor.active.swap(true, Ordering::Relaxed) {
        resource.active();
    }
}

fn deactivate(resource: &ZwpKeyboardShortcutsInhibitorV1) {
    if inhibitor_of(resource).active.swap(false, Ordering::Relaxed) {
        resource.inactive();
    }
}

impl State {
    fn shortcuts_inhibitor_of(
        &self,
        surface: &WlSurface,
    ) -> Option<&ZwpKeyboardShortcutsInhibitorV1> {
        self.shortcut_inhibitors
            .inhibitors
            .iter()
            .find(|inhibitor| inhibitor_of(inhibitor).surface == *surface)
    }

    fn ask_shortcuts_inhibit_grant(&mut self, app_id: &str) {
        if self.shortcut_inhibitors.asking.contains_key(app_id) {
            return;
        }
        let bus_address = session::bus_address(&self.environment, BusType::Session);
        let prompt_id = self
            .shortcut_inhibitors
            .next_prompt
            .fetch_add(1, Ordering::Relaxed);
        let request_path = format!(
            "/org/freedesktop/portal/desktop/request/meridian/shortcuts_inhibit_{prompt_id}"
        );
        self.shortcut_inhibitors
            .asking
            .insert(app_id.to_owned(), request_path.clone());
        let grants = self.shortcut_inhibitors.grants.clone();
        let thread_app_id = app_id.to_owned();
        let spawned = thread::Builder::new()
            .name("shortcuts-inhibit-grant".to_owned())
            .spawn(move || {
                let allowed =
                    resolve_sandbox_grant(bus_address.as_deref(), &thread_app_id, &request_path);
                let _ = grants.send((thread_app_id, request_path, allowed));
            });
        if let Err(error) = spawned {
            warn!("cannot check shortcut inhibition permission: {error}");
            self.shortcut_inhibitors.asking.remove(app_id);
        }
    }

    fn close_shortcuts_inhibit_prompt(&self, request_path: String) {
        let bus_address = session::bus_address(&self.environment, BusType::Session);
        let _ = thread::Builder::new()
            .name("shortcuts-inhibit-close".to_owned())
            .spawn(move || {
                close_portal_request(bus_address.as_deref(), &request_path);
            });
    }

    fn shortcuts_inhibit_answered(&mut self, app_id: &str, request_path: &str, allowed: bool) {
        if self
            .shortcut_inhibitors
            .asking
            .get(app_id)
            .map(String::as_str)
            == Some(request_path)
        {
            self.shortcut_inhibitors.asking.remove(app_id);
        }
        if !allowed {
            return;
        }
        for inhibitor in &self.shortcut_inhibitors.inhibitors {
            let data = inhibitor_of(inhibitor);
            if data.app_id.as_deref() == Some(app_id) {
                data.granted.store(true, Ordering::Relaxed);
            }
        }
        self.shortcuts_follow_focus(self.keyboard_focus().as_ref());
    }

    pub(crate) fn shortcuts_inhibited(&self) -> bool {
        self.keyboard_focus()
            .and_then(|surface| self.shortcuts_inhibitor_of(&surface))
            .is_some_and(|inhibitor| inhibitor_of(inhibitor).active.load(Ordering::Relaxed))
    }

    pub(crate) fn restore_shortcuts(&self) {
        if let Some(inhibitor) = self
            .keyboard_focus()
            .and_then(|surface| self.shortcuts_inhibitor_of(&surface))
        {
            if inhibitor_of(inhibitor).active.load(Ordering::Relaxed) {
                deactivate(inhibitor);
            } else {
                activate(inhibitor);
            }
        }
    }

    pub(crate) fn shortcuts_follow_focus(&self, focused: Option<&WlSurface>) {
        let focused = focused.filter(|_| !self.overview_active());
        for inhibitor in &self.shortcut_inhibitors.inhibitors {
            if Some(&inhibitor_of(inhibitor).surface) == focused {
                activate(inhibitor);
            } else {
                deactivate(inhibitor);
            }
        }
    }
}

fn connect_session_bus(bus_address: Option<&str>) -> zbus::Result<zbus::blocking::Connection> {
    match bus_address {
        Some(address) => zbus::blocking::connection::Builder::address(address)
            .and_then(zbus::blocking::connection::Builder::build),
        None => zbus::blocking::Connection::session(),
    }
}

fn close_portal_request(bus_address: Option<&str>, request_path: &str) {
    let Ok(bus) = connect_session_bus(bus_address) else {
        return;
    };
    let Ok(path) = ObjectPath::try_from(request_path) else {
        return;
    };
    if let Err(error) = bus.call_method(
        Some(PORTAL_BACKEND),
        path,
        Some(REQUEST_INTERFACE),
        "Close",
        &(),
    ) {
        warn!("cannot close orphaned shortcut inhibition prompt {request_path}: {error}");
    }
}

fn resolve_sandbox_grant(bus_address: Option<&str>, app_id: &str, request_path: &str) -> bool {
    let Ok(bus) = connect_session_bus(bus_address) else {
        warn!("no session bus for shortcut inhibition permission check");
        return false;
    };
    if let Some(remembered) = lookup_permission(&bus, app_id) {
        return remembered;
    }
    let Some(allowed) = prompt_user(&bus, app_id, request_path) else {
        return false;
    };
    store_permission(&bus, app_id, allowed);
    allowed
}

fn lookup_permission(bus: &zbus::blocking::Connection, app_id: &str) -> Option<bool> {
    let reply = bus
        .call_method(
            Some(PERMISSION_STORE),
            PERMISSION_STORE_PATH,
            Some(PERMISSION_STORE),
            "Lookup",
            &(PERMISSION_TABLE, PERMISSION_ID),
        )
        .ok()?;
    let (apps, _): (HashMap<String, Vec<String>>, OwnedValue) = reply.body().deserialize().ok()?;
    let perms = apps.get(app_id)?;
    if perms.iter().any(|p| p == "yes") {
        Some(true)
    } else if perms.iter().any(|p| p == "no") {
        Some(false)
    } else {
        None
    }
}

fn store_permission(bus: &zbus::blocking::Connection, app_id: &str, allowed: bool) {
    let value = if allowed { "yes" } else { "no" };
    if let Err(error) = bus.call_method(
        Some(PERMISSION_STORE),
        PERMISSION_STORE_PATH,
        Some(PERMISSION_STORE),
        "SetPermission",
        &(PERMISSION_TABLE, true, PERMISSION_ID, app_id, vec![value]),
    ) {
        warn!("cannot remember shortcut inhibition permission for {app_id}: {error}");
    }
}

fn prompt_user(bus: &zbus::blocking::Connection, app_id: &str, request_path: &str) -> Option<bool> {
    let handle = ObjectPath::try_from(request_path).ok()?;
    let app_name = meridian_desktop::apps::find(app_id)
        .map_or_else(|| app_id.to_owned(), |entry| entry.name());
    let title = tr!("allow-shortcuts-inhibit");
    let subtitle = tr!("app-wants-to-inhibit-shortcuts", app = &app_name);
    let body = tr!("shortcuts-inhibit-explanation");
    let allow = tr!("allow");
    let deny = tr!("deny");
    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("grant_label", Value::from(allow.as_str()));
    options.insert("deny_label", Value::from(deny.as_str()));
    options.insert("modal", Value::from(true));
    let reply = bus
        .call_method(
            Some(PORTAL_BACKEND),
            PORTAL_PATH,
            Some(ACCESS_INTERFACE),
            "AccessDialog",
            &(&handle, app_id, "", &title, &subtitle, &body, options),
        )
        .inspect_err(|error| warn!("shortcut inhibition prompt failed for {app_id}: {error}"))
        .ok()?;
    let (response, _): (u32, HashMap<String, OwnedValue>) = reply.body().deserialize().ok()?;
    match response {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}
