//! xdg-activation: tokens a client hands another so that a window of the
//! other comes forward. Only input to the window with the keyboard, or the
//! newest press when it went to a surface that takes no keyboard (a bar, a
//! dock), earns a token that moves the focus; a window cannot take the
//! focus by itself, only ask for attention.

use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use wayland_protocols::xdg::activation::v1::server::{
    xdg_activation_token_v1::{self, XdgActivationTokenV1},
    xdg_activation_v1::{self, XdgActivationV1},
};
use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource, protocol::wl_surface::WlSurface,
};

use crate::{
    dispatch::{Binds, Requests},
    seat::serials,
    security::unguessable_name,
    serial::Serial,
    state::State,
    window::WindowId,
};

const VERSION: u32 = 1;
pub(crate) const TOKEN_LIFETIME: Duration = Duration::from_secs(10);
/// How long an unused token minted from a desktop layer press (such as a tray
/// icon or its menu) grants focus to an app that asks to activate without
/// forwarding the token; 2 s covers D-Bus delivery and slow app wakeup while
/// expiring quickly when a menu action does not raise a window.
const LAYER_GRANT_LIFETIME: Duration = Duration::from_secs(2);
const KEPT: usize = 64;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, XdgActivationV1, _>(VERSION, Activation);
}

/// The tokens given out and not used yet.
#[derive(Debug, Default)]
pub struct Tokens {
    given: VecDeque<Token>,
}

#[derive(Debug)]
struct Token {
    name: String,
    made: Instant,
    for_input: bool,
    layer_press: Option<Serial>,
}

impl State {
    /// Whether `serial`, which `token`'s client sent with it, is of input
    /// since the keyboard last moved: to the window with the keyboard, or
    /// the newest press, on a surface of the client.
    fn for_input(&self, token: &XdgActivationTokenV1, serial: Serial) -> bool {
        let keyboard = &self.seat.keyboard;
        let ours = |surface: &WlSurface| surface.id().same_client_as(&token.id());
        let since_entered = keyboard
            .last_enter()
            .is_none_or(|entered| serial.is_no_older_than(entered));
        let focused = keyboard.current_focus().is_some_and(ours);
        let pressed = self
            .newest_press()
            .is_some_and(|(pressed, surface)| pressed == serial && ours(surface));
        since_entered && (focused || pressed) && serials::sent(token, serial)
    }

    fn is_layer_surface(&self, surface: &WlSurface) -> bool {
        self.layer_of(surface).is_some()
            || crate::xdg::popup_of(surface)
                .and_then(|popup| popup.root())
                .is_some_and(|root| self.layer_of(&root).is_some())
    }

    fn layer_press(&self, token: &XdgActivationTokenV1, serial: Serial) -> Option<Serial> {
        let ours = |surface: &WlSurface| surface.id().same_client_as(&token.id());
        let from_layer = |surface: &WlSurface| ours(surface) && self.is_layer_surface(surface);
        let pressed = self
            .newest_press()
            .is_some_and(|(pressed, surface)| pressed == serial && from_layer(surface));
        let focused = self.seat.keyboard.current_focus().is_some_and(from_layer);
        (pressed || focused).then_some(serial)
    }

    pub(crate) fn take_layer_grant(&mut self) -> bool {
        let newest = self.newest_press().map(|(serial, _)| serial);
        let last_enter = self.seat.keyboard.last_enter();
        let tokens = &mut self.activation.given;
        let Some(at) = tokens.iter().rposition(|token| {
            token.for_input
                && token.made.elapsed() < LAYER_GRANT_LIFETIME
                && token.layer_press.is_some_and(|serial| {
                    newest == Some(serial)
                        && last_enter.is_none_or(|entered| serial.is_no_older_than(entered))
                })
        }) else {
            return false;
        };
        tokens.remove(at);
        true
    }

    pub(crate) fn activate_window(&mut self, id: WindowId) {
        if self.overview_active() {
            self.close_overview(Some(id));
        } else {
            self.focus(Some(id));
        }
    }

    fn activate(&mut self, name: &str, surface: &WlSurface) {
        let tokens = &mut self.activation.given;
        let token = tokens
            .iter()
            .position(|token| token.name == name)
            .map(|at| tokens.remove(at).expect("the token found"));
        // A window not mapped yet takes the focus when it maps anyway.
        let Some(id) = self
            .shell
            .window_by_surface(surface)
            .filter(|window| window.mapped)
            .map(|window| window.id)
        else {
            return;
        };
        match token {
            Some(token) if token.for_input && token.made.elapsed() < TOKEN_LIFETIME => {
                self.activate_window(id);
            }
            Some(_) => {
                if self.take_layer_grant() {
                    self.activate_window(id);
                } else {
                    self.want_attention(id);
                }
            }
            None if name.is_empty() && self.take_layer_grant() => {
                self.activate_window(id);
            }
            None => {}
        }
    }
}

#[derive(Debug)]
struct Activation;

impl Binds<XdgActivationV1> for Activation {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<XdgActivationV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Activation);
    }

    fn can_view(&self, _client: &Client) -> bool {
        true
    }
}

impl Requests<XdgActivationV1> for Activation {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &XdgActivationV1,
        request: xdg_activation_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            xdg_activation_v1::Request::GetActivationToken { id } => {
                data_init.init(id, Asking::default());
            }
            xdg_activation_v1::Request::Activate { token, surface } => {
                state.activate(&token, &surface);
            }
            _ => {}
        }
    }
}

#[derive(Debug, Default)]
struct Asking {
    serial: Mutex<Option<Serial>>,
    given: AtomicBool,
}

impl Requests<XdgActivationTokenV1> for Asking {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &XdgActivationTokenV1,
        request: xdg_activation_token_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        if matches!(request, xdg_activation_token_v1::Request::Destroy) {
            return;
        }
        if self.given.load(Ordering::Relaxed) {
            resource.post_error(
                xdg_activation_token_v1::Error::AlreadyUsed,
                "the token was already given",
            );
            return;
        }
        match request {
            xdg_activation_token_v1::Request::SetSerial { serial, .. } => {
                *self.serial.lock().expect("the token's serial") = Some(Serial::from(serial));
            }
            xdg_activation_token_v1::Request::Commit => {
                self.given.store(true, Ordering::Relaxed);
                let serial = *self.serial.lock().expect("the token's serial");
                let for_input = serial.is_some_and(|serial| state.for_input(resource, serial));
                let layer_press = for_input
                    .then_some(serial)
                    .flatten()
                    .and_then(|serial| state.layer_press(resource, serial));
                let name = unguessable_name();
                let tokens = &mut state.activation.given;
                if tokens.len() == KEPT {
                    tokens.pop_front();
                }
                tokens.push_back(Token {
                    name: name.clone(),
                    made: Instant::now(),
                    for_input,
                    layer_press,
                });
                resource.done(name);
            }
            // The surface asking for it says nothing the serial does not, nor
            // does the app it is for.
            _ => {}
        }
    }
}
