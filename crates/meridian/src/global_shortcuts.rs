//! meridian-shortcuts-v1: keys held together taken from the session for
//! the global shortcuts portal, which tells the app it bound them for
//! when they are pressed, whatever window has the keyboard.

use smithay::{
    reexports::wayland_server::{
        Client, DataInit, DisplayHandle, New, Resource, backend::ClientId,
    },
    wayland::{Dispatch2, GlobalDispatch2},
};

use crate::seat::keyboard::{Keycode, Keysym};
use crate::{
    protocols::shortcuts::{
        meridian_shortcut_v1::{self, MeridianShortcutV1},
        meridian_shortcuts_v1::{self, MeridianShortcutsV1},
    },
    security::unsandboxed,
    settings::{Modifiers, parse_accelerator},
    state::State,
};

#[derive(Debug, Default)]
pub struct GlobalShortcuts {
    bound: Vec<Bound>,
    pressed: Vec<(Keycode, MeridianShortcutV1)>,
}

#[derive(Debug)]
struct Bound {
    resource: MeridianShortcutV1,
    modifiers: Modifiers,
    keysym: Keysym,
}

impl GlobalShortcuts {
    pub fn new(display: &DisplayHandle) -> Self {
        display.create_global::<State, MeridianShortcutsV1, _>(1, ManagerGlobal);
        Self::default()
    }

    /// The keys of every shortcut bound.
    pub fn keys(&self) -> impl Iterator<Item = (Modifiers, Keysym)> + '_ {
        self.bound
            .iter()
            .map(|bound| (bound.modifiers, bound.keysym))
    }

    /// The shortcut bound to `keysym` held with exactly `modifiers`.
    pub fn bound_to(&self, modifiers: Modifiers, keysym: Keysym) -> Option<&MeridianShortcutV1> {
        self.bound
            .iter()
            .find(|bound| bound.modifiers == modifiers && bound.keysym == keysym)
            .map(|bound| &bound.resource)
    }

    /// Tells the shortcut its keys went down with the key `code`.
    pub fn press(&mut self, code: Keycode, shortcut: MeridianShortcutV1, time: u32) {
        shortcut.pressed(time);
        self.pressed.push((code, shortcut));
    }

    /// Tells the shortcut the key `code` set off that it was let go; false
    /// when that key set none off.
    pub fn release(&mut self, code: Keycode, time: u32) -> bool {
        let Some(index) = self.pressed.iter().position(|(held, _)| *held == code) else {
            return false;
        };
        let (_, shortcut) = self.pressed.remove(index);
        shortcut.released(time);
        true
    }
}

impl State {
    fn bind_global_shortcut(&mut self, resource: MeridianShortcutV1, accelerator: &str) {
        let free =
            parse_accelerator(accelerator).filter(|&(modifiers, keysym)| {
                let typing = keysym.key_char().is_some()
                    && !(modifiers.ctrl || modifiers.alt || modifiers.logo);
                let meridian =
                    self.shell.desktop.input.shortcuts.iter().any(|shortcut| {
                        shortcut.modifiers == modifiers && shortcut.keysym == keysym
                    });
                !typing
                    && !meridian
                    && !kept_by_the_session(modifiers, keysym)
                    && self.global_shortcuts.bound_to(modifiers, keysym).is_none()
            });
        let Some((modifiers, keysym)) = free else {
            resource.refused();
            return;
        };
        resource.bound();
        self.global_shortcuts.bound.push(Bound {
            resource,
            modifiers,
            keysym,
        });
    }
}

fn kept_by_the_session(modifiers: Modifiers, keysym: Keysym) -> bool {
    let control_alt = Modifiers {
        ctrl: true,
        alt: true,
        ..Modifiers::default()
    };
    modifiers == control_alt
        && (keysym == Keysym::BackSpace
            || (Keysym::F1.raw()..=Keysym::F12.raw()).contains(&keysym.raw()))
}

#[derive(Debug)]
struct ManagerGlobal;

impl GlobalDispatch2<MeridianShortcutsV1, State> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<MeridianShortcutsV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct Manager;

impl Dispatch2<MeridianShortcutsV1, State> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &MeridianShortcutsV1,
        request: meridian_shortcuts_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let meridian_shortcuts_v1::Request::Bind { id, accelerator } = request {
            let resource = data_init.init(id, Shortcut);
            state.bind_global_shortcut(resource, &accelerator);
        }
    }
}

#[derive(Debug)]
struct Shortcut;

impl Dispatch2<MeridianShortcutV1, State> for Shortcut {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &MeridianShortcutV1,
        _request: meridian_shortcut_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &MeridianShortcutV1) {
        let shortcuts = &mut state.global_shortcuts;
        shortcuts
            .bound
            .retain(|bound| bound.resource.id() != resource.id());
        shortcuts
            .pressed
            .retain(|(_, pressed)| pressed.id() != resource.id());
    }
}
