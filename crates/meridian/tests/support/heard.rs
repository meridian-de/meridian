//! Test clients on threads of their own, and what they hear, handed to the
//! test as it comes.

use std::{
    cell::RefCell,
    fmt::Debug,
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use wayland_client::protocol::wl_surface::WlSurface;
use wayland_protocols::wp::idle_inhibit::zv1::client::zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1;
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;
use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;

/// A client running on a thread of its own.
pub struct Running<T = Heard> {
    killer: UnixStream,
    thread: Option<JoinHandle<()>>,
    listener: Listener<T>,
}

impl<T: Send + 'static> Running<T> {
    /// Runs a client over the stream, until it returns or is killed.
    pub fn spawn(
        stream: UnixStream,
        client: impl FnOnce(UnixStream, Sender<T>) + Send + 'static,
    ) -> Self {
        let killer = stream.try_clone().expect("a second handle on the stream");
        let closer = stream.try_clone().expect("a third handle on the stream");
        let (sender, receiver) = mpsc::channel();
        let thread = thread::spawn(move || {
            client(stream, sender);
            // The test's handle would keep the connection open otherwise.
            let _ = closer.shutdown(Shutdown::Both);
        });
        Self {
            killer,
            thread: Some(thread),
            listener: Listener::new(receiver),
        }
    }
}

impl<T> Running<T> {
    pub fn heard(&self) -> &Listener<T> {
        &self.listener
    }

    /// Drops the connection, the way a client that crashes does.
    pub fn kill(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        let _ = self.killer.shutdown(Shutdown::Both);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl<T> Drop for Running<T> {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Heard {
    /// An evdev key code.
    Key {
        code: u32,
        pressed: bool,
    },
    /// What a key press typed, by the client's own reading of the keymap.
    Text(String),
    Modifiers {
        depressed: u32,
        locked: u32,
        group: u32,
    },
    Repeat {
        rate: i32,
        delay: i32,
    },
    Focus(bool),
    /// Whether the client has the shortcuts to itself.
    ShortcutsInhibited(bool),
    /// The stream workspace its window was given, to set things on.
    StreamWorkspace(super::stream_workspace::MeridianStreamWorkspaceV1),
    /// Whether its stream's workspace is the one shown.
    StreamShown(bool),
    /// The user asked to end its stream.
    DisconnectAsked,
    /// The user pressed the button on its lost stream.
    ConnectAsked,
    /// The user ended its stream, answering its question.
    Ended,
    /// A window it opened, for asking things of the compositor about it
    /// over the client's own connection.
    Opened {
        surface: WlSurface,
        shell: Shell,
        activation: Option<XdgActivationV1>,
    },
    /// One of its surfaces was drawn for the first time.
    Drawn,
    /// The timeline its buffers' points are on, for explicit sync.
    Timeline(super::solid::SharedTimeline),
    /// Whether the compositor frames its window, as xdg-decoration tells.
    Decorated(bool),
    /// Whether the compositor said its window can be maximized.
    Maximizable(bool),
    /// Whether the compositor said its window can be minimized.
    Minimizable(bool),
    /// A popup it opened is shown.
    PopupShown,
    /// The compositor dismissed a popup it opened.
    PopupDismissed,
    /// The pointer came onto one of its windows.
    Hovered {
        serial: u32,
    },
    /// A pointer button went down on one of its windows.
    Pressed {
        serial: u32,
    },
    /// A finger came down on one of its windows.
    Touched {
        serial: u32,
    },
    /// It holds idle off, until the test lets go of this.
    HoldingIdle(ZwpIdleInhibitorV1),
    /// What the pointer did over its windows, when it listens for that.
    Pointer(Pointing),
    /// Text an input method typed into its text field, over text-input.
    Typed(String),
    /// Text an input method shows in its text field as being composed.
    Composing(String),
    /// Bytes an input method took out of its text field around the cursor.
    Deleted {
        before: u32,
        after: u32,
    },
    /// A touchpad gesture over its window, over pointer-gestures.
    Gesture(Gesturing),
    /// When the next timed event of a device of its happened, to the
    /// nanosecond, over input-timestamps: "pointer", "keyboard" or "touch".
    Stamped {
        device: &'static str,
        at: std::time::Duration,
    },
    /// The milliseconds a timed event of such a device came with, while
    /// it hears input-timestamps.
    Timed {
        device: &'static str,
        millis: u32,
    },
    /// How the pointer moved, over relative-pointer.
    Relative {
        dx: f64,
        dy: f64,
    },
    /// Whether its window holds the pointer, locked or confined.
    Held(bool),
    /// The compositor took up its asking to move the pointer.
    Warped,
    Touch(Touching),
    /// What a drawing tablet's pen did over its windows, over tablet-v2.
    Pen(Penning),
    /// What it last drew was shown, as presentation-time tells it, on an
    /// output showing a frame every `refresh` nanoseconds.
    Presented {
        refresh: u32,
    },
    /// It was told to draw its next frame, at a time in milliseconds.
    Framed(u32),
    /// The scale to draw its window at, in 120ths (wp-fractional-scale).
    PreferredScale(u32),
    /// The whole scale to draw its window's buffers at.
    BufferScale(i32),
    /// Its window came onto an output, or left one.
    Entered,
    Left,
    /// A toplevel configure size received from the compositor.
    Configured(i32, i32),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Gesturing {
    SwipeBegin { fingers: u32 },
    SwipeUpdate { dx: f64, dy: f64 },
    SwipeEnd { cancelled: bool },
    PinchBegin { fingers: u32 },
    PinchUpdate { scale: f64, rotation: f64 },
    PinchEnd { cancelled: bool },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Penning {
    In,
    Out,
    Down,
    Up,
    /// Where it moved to, in the surface.
    Motion(f64, f64),
    /// How hard it presses, from 0 to 65535.
    Pressure(u32),
    Button {
        button: u32,
        pressed: bool,
    },
}

/// Touch on its windows, positions in the surface the finger came down on.
#[derive(Debug, Clone, PartialEq)]
pub enum Touching {
    Down { id: i32, x: f64, y: f64 },
    Motion { id: i32, x: f64, y: f64 },
    Up { id: i32 },
    Cancel,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Pointing {
    /// Where it came in or moved to, in the surface.
    Motion(f64, f64),
    Left,
    Button {
        button: u32,
        pressed: bool,
    },
    Axis {
        vertical: bool,
        value: f64,
    },
    AxisStop {
        vertical: bool,
    },
    Axis120 {
        vertical: bool,
        value: i32,
    },
}

/// What a surface is to the compositor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shell {
    Toplevel(XdgToplevel),
    Layer(ZwlrLayerSurfaceV1),
}

/// Everything a client has heard, and what it hears next.
pub struct Listener<T = Heard> {
    receiver: Receiver<T>,
    heard: RefCell<Vec<T>>,
}

impl<T> Listener<T> {
    pub fn new(receiver: Receiver<T>) -> Self {
        Self {
            receiver,
            heard: RefCell::new(Vec::new()),
        }
    }
}

impl<T: Clone + Debug> Listener<T> {
    /// Where what is heard next starts, for [`Listener::wait_since`].
    pub fn mark(&self) -> usize {
        self.heard().len()
    }

    /// Waits for something heard, since it started listening.
    #[track_caller]
    pub fn wait_for(&self, what: &str, wanted: impl FnMut(&T) -> bool) -> T {
        self.wait_since(0, what, wanted)
    }

    /// Waits for something heard since a mark.
    #[track_caller]
    pub fn wait_since(&self, mark: usize, what: &str, mut wanted: impl FnMut(&T) -> bool) -> T {
        if let Some(heard) = self
            .heard()
            .into_iter()
            .skip(mark)
            .find(|heard| wanted(heard))
        {
            return heard;
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.receiver.recv_timeout(left) {
                Ok(heard) => {
                    self.heard.borrow_mut().push(heard.clone());
                    if wanted(&heard) {
                        return heard;
                    }
                }
                Err(RecvTimeoutError::Timeout) => panic!("never heard {what}: {:?}", self.heard()),
                Err(RecvTimeoutError::Disconnected) => {
                    panic!("the client stopped before {what}: {:?}", self.heard());
                }
            }
        }
    }

    /// All heard so far, including what arrived without being waited for.
    pub fn heard(&self) -> Vec<T> {
        let mut heard = self.heard.borrow_mut();
        heard.extend(self.receiver.try_iter());
        heard.clone()
    }
}

impl Listener<Heard> {
    /// The text of every key press heard so far.
    pub fn typed(&self) -> String {
        self.heard()
            .into_iter()
            .filter_map(|heard| match heard {
                Heard::Text(text) => Some(text),
                _ => None,
            })
            .collect()
    }
}
