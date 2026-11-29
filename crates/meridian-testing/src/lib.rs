//! A Meridian session of a test's own, for testing the programs that run in
//! one: the compositor in-process, private session and system buses, and
//! directories and settings no one else's, for the programs under test to
//! run in as children.

#![expect(
    clippy::missing_panics_doc,
    reason = "failing the test is what these do when something is not as it should be"
)]

mod access;
mod bus;
mod client;
mod clients;
mod compositor;
mod font;
pub mod hig;
mod modem;
mod player;
pub mod sandbox;
mod service;
mod session;
mod socket;
mod tailscale;

use std::{
    process::Child,
    thread,
    time::{Duration, Instant},
};

pub use self::{
    access::{Access, Role, View},
    bus::Bus,
    client::Client,
    clients::{Copier, Input, InputMethod, Keys, Locker, Locking, Paster, TextField, Window},
    compositor::{Compositor, Path},
    font::{FONT, FONT_FAMILY, register_font},
    modem::{ICCID, MODEM_PATH, ModemManager, NETWORKS, PIN, PUK},
    player::{PLAYER_PATH, Song, idle_player, player},
    service::{Answer, Call, FdAnswer, Properties, Reply, Service, ServiceBuilder},
    session::{Session, SessionBuilder},
    tailscale::Tailscaled,
};
pub use meridian::{
    WindowId,
    control::{
        Fake, Image, KeyAction, LayerInfo, OutputInfo, Rect, Request, Switch, TouchAction,
        WindowInfo,
    },
};
pub use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::ContentPurpose;

/// How long a test waits for what it expects before failing.
pub const PATIENCE: Duration = Duration::from_secs(20);

/// Waits until `done`, failing the test after [`PATIENCE`].
#[track_caller]
pub fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(50));
    }
}

/// Whether `pixel` is within `tolerance` of `color` on every channel.
pub fn close_to(pixel: [u8; 3], color: [u8; 3], tolerance: u8) -> bool {
    pixel
        .iter()
        .zip(color)
        .all(|(&channel, wanted)| channel.abs_diff(wanted) <= tolerance)
}

#[derive(Debug)]
struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
