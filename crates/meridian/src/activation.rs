//! xdg-activation: tokens a client hands another so that a window of the
//! other comes forward. Only input to the window with the keyboard earns a
//! token that moves the focus; a window cannot take the focus by itself,
//! only ask for attention.

use std::{
    collections::VecDeque,
    fmt::Write,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use rustix::rand::{GetRandomFlags, getrandom};
use smithay::{
    reexports::{
        wayland_protocols::xdg::activation::v1::server::{
            xdg_activation_token_v1::{self, XdgActivationTokenV1},
            xdg_activation_v1::{self, XdgActivationV1},
        },
        wayland_server::{Client, DataInit, DisplayHandle, New, Resource},
    },
    utils::Serial,
    wayland::{Dispatch2, GlobalDispatch2},
};

use crate::{seat::serials, state::State};

const VERSION: u32 = 1;
const TOKEN_LIFETIME: Duration = Duration::from_secs(10);
const KEPT: usize = 64;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, XdgActivationV1, _>(VERSION, Activation);
}

/// The tokens given out and not used yet.
#[derive(Debug, Default)]
pub struct Tokens(VecDeque<Token>);

#[derive(Debug)]
struct Token {
    name: String,
    made: Instant,
    for_input: bool,
}

fn token_name() -> String {
    let mut bytes = [0u8; 16];
    let mut filled = 0;
    while filled < bytes.len() {
        filled += getrandom(&mut bytes[filled..], GetRandomFlags::empty())
            .expect("the kernel's random bytes");
    }
    bytes
        .iter()
        .fold(String::with_capacity(32), |mut name, byte| {
            let _ = write!(name, "{byte:02x}");
            name
        })
}

impl State {
    /// Whether `serial`, which `token`'s client sent with it, is of input to
    /// the window with the keyboard, since it came there.
    fn for_input(&self, token: &XdgActivationTokenV1, serial: Serial) -> bool {
        let keyboard = &self.seat.keyboard;
        let focused = keyboard
            .current_focus()
            .is_some_and(|focus| focus.id().same_client_as(&token.id()));
        focused
            && keyboard
                .last_enter()
                .is_some_and(|entered| serial.is_no_older_than(&entered))
            && serials::sent(token, serial)
    }

    fn activate(&mut self, name: &str, window: Option<crate::window::WindowId>) {
        let tokens = &mut self.activation.0;
        let Some(at) = tokens.iter().position(|token| token.name == name) else {
            return;
        };
        let token = tokens.remove(at).expect("the token found");
        // A window not mapped yet takes the focus when it maps anyway.
        let Some(id) = window else {
            return;
        };
        if token.for_input && token.made.elapsed() < TOKEN_LIFETIME {
            self.focus(Some(id));
        } else {
            self.want_attention(id);
        }
    }
}

#[derive(Debug)]
struct Activation;

impl GlobalDispatch2<XdgActivationV1, State> for Activation {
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

impl Dispatch2<XdgActivationV1, State> for Activation {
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
                let window = state
                    .shell
                    .window_by_surface(&surface)
                    .filter(|window| window.mapped)
                    .map(|window| window.id);
                state.activate(&token, window);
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

impl Dispatch2<XdgActivationTokenV1, State> for Asking {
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
                let name = token_name();
                let tokens = &mut state.activation.0;
                if tokens.len() == KEPT {
                    tokens.pop_front();
                }
                tokens.push_back(Token {
                    name: name.clone(),
                    made: Instant::now(),
                    for_input,
                });
                resource.done(name);
            }
            // The app the token is for and the surface asking for it say
            // nothing the serial does not.
            _ => {}
        }
    }
}
