//! Xwayland, run by Meridian and managed by it: the server, its window
//! manager, and its windows as the loop knows them. What Meridian does with
//! X11 windows is in `x11.rs`.

pub mod server;
pub mod shell;
mod window;
pub mod wm;

use std::cell::{Cell, OnceCell};

pub use self::window::{Opaque, X11Window};

/// What the loop's X11 windows share: the window manager's link, once it
/// runs, and the scale X11 apps draw at.
pub struct Shared {
    link: OnceCell<wm::Link>,
    scale: Cell<f64>,
}

impl Shared {
    pub fn new() -> Self {
        Self {
            link: OnceCell::new(),
            scale: Cell::new(1.0),
        }
    }

    pub fn ask(&self, asked: wm::Asked) {
        if let Some(link) = self.link.get() {
            link.ask(asked);
        }
    }

    /// Takes the window manager's link once it runs.
    pub fn connect(&self, link: wm::Link) {
        let _ = self.link.set(link);
    }

    pub fn scale(&self) -> f64 {
        self.scale.get()
    }

    pub fn set_scale(&self, scale: f64) {
        self.scale.set(scale);
    }
}
