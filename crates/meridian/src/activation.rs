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
    Client, DataInit, DisplayHandle, New, Resource, backend::ClientId,
    protocol::wl_surface::WlSurface,
};

use crate::{
    dispatch::{Binds, Requests},
    geometry::{Logical, Rectangle},
    seat::serials,
    security::unguessable_name,
    serial::Serial,
    state::State,
};

const VERSION: u32 = 1;
pub(crate) const TOKEN_LIFETIME: Duration = Duration::from_secs(10);
const KEPT: usize = 64;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, XdgActivationV1, _>(VERSION, Activation);
}

/// The tokens given out and not used yet, and where the newest press let
/// go on an icon was.
#[derive(Debug, Default)]
pub struct Tokens {
    given: VecDeque<Token>,
    launched: Option<Launched>,
}

#[derive(Debug)]
struct Token {
    name: String,
    made: Instant,
    for_input: bool,
    from: Option<Rectangle<i32, Logical>>,
}

#[derive(Debug)]
struct Launched {
    client: ClientId,
    serial: Serial,
    from: Rectangle<i32, Logical>,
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

    pub(crate) fn launch_from(
        &mut self,
        surface: &WlSurface,
        serial: Serial,
        icon: Rectangle<f64, Logical>,
    ) {
        let (Some(client), Some(origin)) = (surface.client(), self.shell.surface_origin(surface))
        else {
            return;
        };
        let from = Rectangle::new(icon.loc + origin.to_f64(), icon.size).to_i32_round();
        self.activation.launched = Some(Launched {
            client: client.id(),
            serial,
            from,
        });
    }

    fn activate(&mut self, name: &str, surface: &WlSurface) {
        let tokens = &mut self.activation.given;
        let Some(at) = tokens.iter().position(|token| token.name == name) else {
            return;
        };
        let token = tokens.remove(at).expect("the token found");
        let window = self
            .shell
            .windows
            .iter_mut()
            .find(|window| window.wl_surface() == surface);
        // Activated before it first maps, it opens out of the icon it was
        // started from, or over the card its launch showed.
        if let Some(window) = window.filter(|window| !window.placed) {
            window.launched_from = token.from;
            let id = window.id;
            self.launch_taken(&token.name, id, true);
        }
        // A window not mapped yet takes the focus when it maps anyway.
        let Some(id) = self
            .shell
            .window_by_surface(surface)
            .filter(|window| window.mapped)
            .map(|window| window.id)
        else {
            return;
        };
        if token.for_input && token.made.elapsed() < TOKEN_LIFETIME {
            // Brought back from home on a Mobile display, it grows out of the
            // card as it did opening.
            let home = self
                .shell
                .window(id)
                .is_some_and(|window| window.aside && self.on_mobile(window));
            // A launch sent home by a finger leaves the app there.
            if !self.launch_taken(&token.name, id, home) {
                self.focus(Some(id));
            }
        } else {
            self.launch_taken(&token.name, id, false);
            self.want_attention(id);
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
    app_id: Mutex<Option<String>>,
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
            xdg_activation_token_v1::Request::SetAppId { app_id } => {
                *self.app_id.lock().expect("the token's app") = Some(app_id);
            }
            xdg_activation_token_v1::Request::Commit => {
                self.given.store(true, Ordering::Relaxed);
                let serial = *self.serial.lock().expect("the token's serial");
                let for_input = serial.is_some_and(|serial| state.for_input(resource, serial));
                let client = resource.client().map(|client| client.id());
                let from = state
                    .activation
                    .launched
                    .take_if(|launched| {
                        Some(launched.serial) == serial && Some(&launched.client) == client.as_ref()
                    })
                    .map(|launched| launched.from);
                let name = unguessable_name();
                let tokens = &mut state.activation.given;
                if tokens.len() == KEPT {
                    tokens.pop_front();
                }
                tokens.push_back(Token {
                    name: name.clone(),
                    made: Instant::now(),
                    for_input,
                    from,
                });
                let app_id = self.app_id.lock().expect("the token's app").take();
                if let (Some(from), Some(app_id)) = (from, app_id) {
                    state.start_launch(&name, &app_id, from);
                }
                resource.done(name);
            }
            // The surface asking for it says nothing the serial does not.
            _ => {}
        }
    }
}
