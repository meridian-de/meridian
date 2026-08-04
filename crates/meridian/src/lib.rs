//! Meridian, a Wayland compositor.

mod animation;
mod backend;
pub mod config;
pub mod control;
mod grabs;
mod handlers;
mod input;
mod instance;
mod render;
mod requests;
mod shell;
mod state;
mod titlebar;
mod window;

use std::{ffi::OsStr, path::PathBuf, process::Command};

use anyhow::Context;
use smithay::reexports::calloop::EventLoop;
use tracing::{info, warn};

pub use crate::{config::Config, instance::Instance, window::WindowId};
use crate::{control::ControlSocket, state::State};

/// Runs Meridian until it is told to quit.
///
/// # Errors
/// When the display, the backend or the control socket cannot be set up.
pub fn run(config: &Config) -> anyhow::Result<()> {
    let mut event_loop = EventLoop::try_new().context("creating the event loop")?;
    let mut state = State::new(config, &mut event_loop, true)?;
    let socket = state.socket_name.clone().context("no Wayland socket")?;
    let control = config.control_socket.clone().unwrap_or_else(|| {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
        runtime.join(format!("meridian-{}.sock", socket.to_string_lossy()))
    });
    state.control = Some(
        ControlSocket::listen(&control, &event_loop.handle())
            .with_context(|| format!("listening on {}", control.display()))?,
    );
    info!(
        "running on WAYLAND_DISPLAY={} MERIDIAN_SOCKET={}",
        socket.to_string_lossy(),
        control.display()
    );
    if let Some(command) = &config.startup {
        spawn(
            command,
            [
                ("WAYLAND_DISPLAY", socket.as_os_str()),
                ("MERIDIAN_SOCKET", control.as_os_str()),
            ],
        );
    }
    event_loop
        .run(None, &mut state, |_| {})
        .context("running the event loop")
}

fn spawn<'a>(command: &str, environment: impl IntoIterator<Item = (&'a str, &'a OsStr)>) {
    match Command::new("/bin/sh")
        .arg("-c")
        .arg(command)
        .envs(environment)
        .spawn()
    {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(error) => warn!("could not run {command}: {error}"),
    }
}
