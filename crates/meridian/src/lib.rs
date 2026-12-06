//! Meridian, a Wayland compositor.

mod accent_icons;
mod activation;
mod alpha_modifier;
mod animation;
mod backend;
mod background_effect;
mod bar_reveal;
mod bell;
mod blackout;
mod buffers;
mod canvas;
mod capture;
mod clock;
mod color;
mod compositor;
pub mod config;
mod content_type;
pub mod control;
mod cpu;
mod cursor;
mod curtain;
mod dark_taps;
mod dialogs;
mod disk;
mod dispatch;
mod dmabuf;
mod eis;
mod events;
mod extension;
mod fonts;
mod foreign;
mod frames;
pub mod geometry;
mod gestures;
mod glass;
mod global_shortcuts;
mod grabs;
mod handlers;
mod haptics;
mod hdr;
mod held_pointer;
mod idle;
mod idle_dim;
mod input;
mod input_capture;
mod instance;
mod keyboard;
pub mod launcher;
mod layers;
mod light;
mod lock;
mod night_light;
mod on_screen_keyboard;
mod outputs;
mod overview;
mod pacing;
mod performance;
mod picking;
mod picture_in_picture;
mod pointer;
mod power_key;
mod presentation;
mod pressure;
mod priority;
mod protocols;
mod proximity;
mod render;
mod renderer;
mod requests;
mod rotation;
mod scales;
mod scene;
mod scratchpad;
mod screen_time;
mod seat;
mod security;
mod selection;
mod serial;
mod session;
pub mod settings;
mod shell;
mod shm;
mod show_desktop;
mod single_pixel;
mod snap_layouts;
mod sounds;
pub mod spawner;
mod state;
mod stream_session;
mod stream_workspaces;
mod swallowing;
mod switcher;
mod syncobj;
mod tablet;
mod tearing;
mod text_input;
mod text_loupe;
mod theme_fade;
mod tiling;
mod tint;
mod titlebar;
mod toplevel_drag;
mod toplevel_tag;
mod toplevels;
mod touch;
mod touch_gestures;
mod trail;
mod typeset;
mod user_data;
mod viewporter;
mod virtual_pointer;
mod vram;
mod waking;
mod wallpaper;
mod window;
mod window_menu;
mod window_rules;
mod window_sizes;
mod workspaces;
mod x11;
mod xdg;
mod xwayland;

use std::path::PathBuf;

use anyhow::Context;
use calloop::EventLoop;
use tracing::info;

pub use crate::{config::Config, instance::Instance, window::WindowId};
use crate::{control::ControlSocket, session::DesktopSession, state::State};

/// Where the compositor whose Wayland socket is `display` listens for
/// control, unless told: in the runtime directory, and nowhere without
/// one, as a name in a folder others can write to could be theirs.
pub fn control_socket(display: &std::ffi::OsStr) -> Option<PathBuf> {
    let runtime = meridian_dirs::runtime_dir()?;
    Some(runtime.join(format!("meridian-{}.sock", display.to_string_lossy())))
}

/// Runs Meridian until it is told to quit, or its startup command ends where
/// it ends with that: then the command's status, else 0.
///
/// # Errors
/// When the display, the backend or the control socket cannot be set up.
pub fn run(config: &Config) -> anyhow::Result<u8> {
    let mut event_loop = EventLoop::try_new().context("creating the event loop")?;
    let mut state = State::new(config, &mut event_loop, true)?;
    let socket = state.socket_name.clone().context("no Wayland socket")?;
    let control = config
        .control_socket
        .clone()
        .or_else(|| control_socket(&socket))
        .context("no runtime directory for the control socket")?;
    state.control = Some(
        ControlSocket::listen(&control, &event_loop.handle())
            .with_context(|| format!("listening on {}", control.display()))?,
    );
    info!(
        "running on WAYLAND_DISPLAY={} MERIDIAN_SOCKET={}",
        socket.to_string_lossy(),
        control.display()
    );
    state
        .environment
        .push(("WAYLAND_DISPLAY".into(), socket.clone()));
    state
        .environment
        .push(("MERIDIAN_SOCKET".into(), control.clone().into()));
    if config.x11 {
        state.open_x11();
    }
    state.session = config
        .desktop_session
        .then(|| DesktopSession::start(&mut state.environment, state.spawner.as_ref()));
    // The settings were first followed before there was a session.
    state.follow_accent();
    match &config.startup {
        Some(command) if config.ends_with_startup => state.spawn_to_end(command),
        Some(command) => state.spawn(command),
        None => {}
    }
    let ran = state.run(&mut event_loop);
    let goodbye =
        (state.sounds && ran.is_ok()).then(|| sounds::play(&state.environment, "desktop-logout"));
    if let Some(vt) = config.login_vt {
        state.go_under_curtain(&mut event_loop);
        state.leave_for(vt, &mut event_loop);
    }
    state.keep_screen_time();
    state.remember_window_sizes();
    if let Some(session) = state.session.take() {
        session.end();
    }
    if let Some(goodbye) = goodbye {
        let _ = goodbye.join();
    }
    ran.map(|()| state.startup_status())
}
