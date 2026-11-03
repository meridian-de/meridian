//! keyboard-shortcuts-inhibit: a window, as a remote desktop or a virtual
//! machine does, taking the keys the compositor's shortcuts would, for as
//! long as it has the keyboard and the user does not take them back.

use std::sync::atomic::{AtomicBool, Ordering};

use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::server::{
    zwp_keyboard_shortcuts_inhibit_manager_v1::{self, ZwpKeyboardShortcutsInhibitManagerV1},
    zwp_keyboard_shortcuts_inhibitor_v1::{self, ZwpKeyboardShortcutsInhibitorV1},
};
use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource, backend::ClientId,
    protocol::wl_surface::WlSurface,
};

use crate::{
    dispatch::{Binds, Requests},
    state::State,
};

const VERSION: u32 = 1;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ZwpKeyboardShortcutsInhibitManagerV1, _>(VERSION, ManagerGlobal);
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
}

#[derive(Debug)]
struct Manager;

impl Requests<ZwpKeyboardShortcutsInhibitManagerV1> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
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
        let inhibitor = data_init.init(
            id,
            Inhibitor {
                surface,
                active: AtomicBool::new(false),
            },
        );
        state.shortcut_inhibitors.push(inhibitor.clone());
        if state.keyboard_focus().as_ref() == Some(&inhibitor_of(&inhibitor).surface) {
            activate(&inhibitor);
        }
    }
}

/// Meridian has one seat, so an inhibitor keeps only its surface.
#[derive(Debug)]
struct Inhibitor {
    surface: WlSurface,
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
            .retain(|inhibitor| inhibitor != resource);
    }
}

fn inhibitor_of(resource: &ZwpKeyboardShortcutsInhibitorV1) -> &Inhibitor {
    resource
        .data::<Inhibitor>()
        .expect("an inhibitor has its surface")
}

fn activate(resource: &ZwpKeyboardShortcutsInhibitorV1) {
    if !inhibitor_of(resource).active.swap(true, Ordering::Relaxed) {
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
            .iter()
            .find(|inhibitor| inhibitor_of(inhibitor).surface == *surface)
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
        for inhibitor in &self.shortcut_inhibitors {
            if Some(&inhibitor_of(inhibitor).surface) == focused {
                activate(inhibitor);
            } else {
                deactivate(inhibitor);
            }
        }
    }
}
